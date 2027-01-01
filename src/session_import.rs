//! Sessions that agent CLIs kept on the daemon's host and Paseo does not list, and bringing them in.

mod review;
pub use review::{Filters, Status, Totals};
use review::{Parsed, REVIEW_LIMIT, folder_key, reason, session_key};
use crate::ask::Ask;
use crate::display::{home_relative, parse_iso_secs, plural, single_line_summary};
use crate::protocol::{AgentSnapshot, ProviderSnapshotEntry};
use crate::state::{ActiveView, AppState, ConnectionState};
use crate::toast::Toast;
use serde::Deserialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::{Arc, mpsc};
use crate::time::{Duration, Instant};

/// Ordinary requests stay within the legacy limit. A host advertises larger reviews separately.
const LIMITS: [u32; 3] = [25, 75, 200];
/// How long typing has to pause before the daemon searches.
const TYPING: Duration = Duration::from_millis(200);
/// After this long without an answer, the next session gets its turn.
const PATIENCE: Duration = Duration::from_secs(120);
/// The longest title and message shown, in bytes.
const SHOWN: usize = 240;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Session {
    /// The provider and the id it gave the session.
    pub key: String,
    pub provider: String,
    pub handle: String,
    pub cwd: String,
    /// `cwd` as it is shown.
    pub folder: String,
    pub title: String,
    /// The last message, unless it is the title.
    pub preview: String,
    pub at: Option<i64>,
    pub partial: Option<String>,
    pub skipped: Option<String>,
    pub model: Option<String>,
    pub missing_folder: bool,
    pub already_imported: bool,
    tiny: bool,
    folder_key: String,
    /// It ran in a folder for temporary files, as the runs of scripts and tests do.
    is_temporary: bool,
    /// It was started from within Paseo (Paseo-managed folder or Paseo prompt marker).
    is_paseo: bool,
    /// What a search looks through, in lower case.
    text: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    provider_id: String,
    provider_handle_id: String,
    cwd: String,
    title: Option<String>,
    first_prompt_preview: Option<String>,
    last_prompt_preview: Option<String>,
    #[serde(default)]
    last_activity_at: String,
    partial: Option<String>,
    skipped: Option<String>,
    model: Option<String>,
    #[serde(default)]
    tiny: bool,
    #[serde(default)]
    missing_folder: bool,
    #[serde(default)]
    already_imported: bool,
}

impl From<Entry> for Session {
    fn from(entry: Entry) -> Self {
        let shown = |text: &Option<String>| single_line_summary(text.as_deref().unwrap_or_default(), SHOWN);
        let [title, first, last] = [&entry.title, &entry.first_prompt_preview, &entry.last_prompt_preview].map(shown);
        let raw = [&entry.title, &entry.first_prompt_preview, &entry.last_prompt_preview, &entry.model, &entry.skipped];
        let mut text = raw.into_iter().flatten().map(|text| text.to_lowercase()).collect::<Vec<_>>().join("\n");
        text.push('\n');
        text.push_str(&entry.cwd.to_lowercase());
        text.push('\n');
        text.push_str(&entry.provider_handle_id.to_lowercase());
        let folder_key = folder_key(&entry.cwd);
        text.push('\n');
        text.push_str(&folder_key.to_lowercase());
        let title = [title, first.clone()].into_iter().find(|text| !text.is_empty());
        let title = title.unwrap_or_else(|| "Untitled session".to_owned());
        let preview = [last, first].into_iter().find(|text| !text.is_empty() && *text != title).unwrap_or_default();
        let is_paseo = is_paseo_folder(&entry.cwd) || is_paseo_folder(&folder_key)
            || is_antigravity_swarm_worktree(&entry.cwd)
            || has_paseo_marker(
                entry.title.as_deref(),
                entry.first_prompt_preview.as_deref(),
                entry.last_prompt_preview.as_deref(),
            )
            || has_antigravity_swarm_worker_marker(
                entry.title.as_deref(),
                entry.first_prompt_preview.as_deref(),
                entry.last_prompt_preview.as_deref(),
            );
        Self {
            key: session_key(&entry.provider_id, &entry.provider_handle_id),
            folder: home_relative(Path::new(&entry.cwd)),
            at: parse_iso_secs(&entry.last_activity_at),
            is_temporary: is_temporary(&entry.cwd) || is_temporary(&folder_key),
            folder_key,
            partial: entry.partial.as_deref().map(reason),
            skipped: entry.skipped.as_deref().map(reason),
            model: entry.model.map(|name| single_line_summary(&name, 120)),
            missing_folder: entry.missing_folder,
            already_imported: entry.already_imported,
            tiny: entry.tiny,
            is_paseo,
            provider: entry.provider_id,
            handle: entry.provider_handle_id,
            cwd: entry.cwd,
            title,
            preview,
            text,
        }
    }
}

/// Whether `path` (normalized with `/` separators) is equal to or inside `prefix`.
fn is_in_folder(path: &str, prefix: &str) -> bool {
    let prefix = prefix.trim_end_matches('/');
    if prefix.is_empty() {
        return false;
    }
    path.strip_prefix(prefix).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// Whether `path` (with `/` separators) contains a path segment matching `pred`.
fn has_segment(path: &str, pred: impl Fn(&str) -> bool) -> bool {
    path.split('/').any(pred)
}

/// Whether `path` (with `/` separators) contains consecutive path segments `a` then `b`.
fn has_segment_pair(path: &str, a: &str, b: &str, case_insensitive: bool) -> bool {
    let eq = |x: &str, y: &str| if case_insensitive { x.eq_ignore_ascii_case(y) } else { x == y };
    let mut prev: Option<&str> = None;
    for seg in path.split('/') {
        if prev.is_some_and(|p| eq(p, a)) && eq(seg, b) {
            return true;
        }
        prev = Some(seg);
    }
    false
}

/// Whether `folder` is equal to or inside `base` (handling both Unix paths and Windows drive paths).
fn matches_base_folder(folder: &str, base: &str) -> bool {
    let base = base.trim();
    if base.is_empty() {
        return false;
    }
    if folder.as_bytes().get(1) == Some(&b':') {
        if base.as_bytes().get(1) != Some(&b':')
            || !folder.as_bytes()[0].eq_ignore_ascii_case(&base.as_bytes()[0])
        {
            return false;
        }
        let path = folder[2..].replace('\\', "/").to_lowercase();
        let prefix = base[2..].replace('\\', "/").to_lowercase();
        return is_in_folder(&path, &prefix);
    }
    base.starts_with('/') && is_in_folder(folder, base)
}

fn xdg_cache_home() -> Option<String> {
    if cfg!(test) {
        return None;
    }
    std::env::var("XDG_CACHE_HOME").ok().filter(|v| !v.is_empty())
}

fn local_paseo_home() -> Option<String> {
    if cfg!(test) {
        return None;
    }
    crate::places::paseo_home()?.into_os_string().into_string().ok()
}

/// Whether a folder of the daemon's host, which may run another system, is for temporary or cache files.
fn is_temporary(folder: &str) -> bool {
    is_temporary_in(folder, xdg_cache_home().as_deref())
}

fn is_temporary_in(folder: &str, xdg_cache: Option<&str>) -> bool {
    const FOLDERS: [&str; 8] = [
        "/tmp",
        "/var/tmp",
        "/var/cache",
        "/dev/shm",
        "/var/folders",
        "/private/tmp",
        "/private/var/tmp",
        "/private/var/folders",
    ];
    const ON_A_DRIVE: [&str; 3] = ["/temp", "/tmp", "/windows/temp"];
    if xdg_cache.is_some_and(|base| matches_base_folder(folder, base)) {
        return true;
    }
    if folder.as_bytes().get(1) != Some(&b':') {
        return FOLDERS.iter().any(|temporary| is_in_folder(folder, temporary))
            || has_segment(folder, |seg| seg == ".cache")
            || has_segment_pair(folder, "Library", "Caches", true);
    }
    let path = folder[2..].replace('\\', "/").to_lowercase();
    ON_A_DRIVE.iter().any(|temporary| is_in_folder(&path, temporary))
        || format!("{path}/").contains("/appdata/local/temp/")
        || has_segment(&path, |seg| seg == ".cache")
}

/// Whether a folder belongs to Paseo's own managed state (e.g. `~/.paseo/workspaces`, `~/.paseo/worktrees`, or `PASEO_HOME`).
fn is_paseo_folder(folder: &str) -> bool {
    is_paseo_folder_in(folder, local_paseo_home().as_deref())
}

fn is_paseo_folder_in(folder: &str, paseo_home: Option<&str>) -> bool {
    if paseo_home.is_some_and(|base| matches_base_folder(folder, base)) {
        return true;
    }
    if folder.as_bytes().get(1) != Some(&b':') {
        return has_segment(folder, |seg| seg == ".paseo");
    }
    let path = folder[2..].replace('\\', "/").to_lowercase();
    has_segment(&path, |seg| seg == ".paseo")
}

/// Whether `folder` is an Antigravity swarm worker worktree (`.../.gemini/antigravity-cli/worktrees/<id>/swarm-...`).
fn is_antigravity_swarm_worktree(folder: &str) -> bool {
    let normalized = folder.replace('\\', "/").to_lowercase();
    let Some(pos) = normalized.find("/.gemini/antigravity-cli/worktrees/") else {
        return false;
    };
    let rest = &normalized[pos + "/.gemini/antigravity-cli/worktrees/".len()..];
    rest.split('/').nth(1).is_some_and(|seg| seg.starts_with("swarm-"))
}

/// Whether raw session metadata carries an Antigravity internal swarm worker marker.
fn has_antigravity_swarm_worker_marker(
    title: Option<&str>,
    first: Option<&str>,
    last: Option<&str>,
) -> bool {
    [title, first, last].into_iter().flatten().any(|text| {
        text.contains("<swarm_worker") || text.contains("[swarm] new board message")
    })
}

/// Whether raw session metadata carries a Paseo-injected prompt or envelope marker.
fn has_paseo_marker(title: Option<&str>, first: Option<&str>, last: Option<&str>) -> bool {
    const METADATA_PROMPT: &str = "Generate metadata for a coding agent based on the user prompt.";
    const SYSTEM_BANNER: &str = "You are running in Paseo, a graphical user interface for agents.";
    [title, first, last].into_iter().flatten().any(|text| {
        text.contains("<paseo-message ")
            || text.trim_start().starts_with(METADATA_PROMPT)
            || text.contains(SYSTEM_BANNER)
    })
}

/// Extracts every `(provider, handle)` key known for an agent snapshot.
fn collect_snapshot_handles(snapshot: &AgentSnapshot, out: &mut HashSet<String>) {
    let mut add = |provider: &str, handle: &str| {
        if !provider.is_empty() && !handle.is_empty() {
            out.insert(session_key(provider, handle));
        }
    };
    if let Some(session_id) = snapshot.runtime_info.as_ref().and_then(|info| info.session_id.as_deref()) {
        add(&snapshot.provider, session_id);
    }
    if let Some(persistence) = snapshot.persistence.as_ref() {
        let p_provider = persistence.get("provider").and_then(Value::as_str);
        for field in ["sessionId", "nativeHandle"] {
            if let Some(handle) = persistence.get(field).and_then(Value::as_str) {
                add(&snapshot.provider, handle);
                if let Some(other) = p_provider
                    && other != snapshot.provider
                {
                    add(other, handle);
                }
            }
        }
    }
}

/// Reads all provider session handles recorded in a local Paseo daemon's `paseo.db` (read-only).
#[cfg(target_arch = "wasm32")]
pub(crate) fn read_paseo_db_handles(_db_path: &Path) -> HashSet<String> {
    HashSet::new()
}

/// Reads all provider session handles recorded in a local Paseo daemon's `paseo.db` (read-only).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn read_paseo_db_handles(db_path: &Path) -> HashSet<String> {
    let mut handles = HashSet::new();
    let flags = rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let Ok(db) = rusqlite::Connection::open_with_flags(db_path, flags) else {
        return handles;
    };
    let _ = db.busy_timeout(Duration::from_millis(500));
    crate::timeline_cache::configure_read_only_db(&db, 32_768, false);
    if crate::paseo_tables::create_views(&db).is_err() {
        return handles;
    }
    let Ok(mut stmt) = db.prepare(
        "SELECT provider, handle, json_extract(record, '$.provider') FROM paseo_sessions",
    ) else {
        return handles;
    };
    let Ok(rows) = stmt.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, Option<String>>(2)?,
        ))
    }) else {
        return handles;
    };
    for (provider, handle, agent_provider) in rows.flatten() {
        if handle.is_empty() {
            continue;
        }
        if !provider.is_empty() {
            handles.insert(session_key(&provider, &handle));
        }
        if let Some(other) = agent_provider
            && !other.is_empty()
            && other != provider
        {
            handles.insert(session_key(&other, &handle));
        }
    }
    handles
}

struct DbHandlesLoad {
    server_id: String,
    rx: Option<mpsc::Receiver<HashSet<String>>>,
}

/// What the lists were asked for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Search {
    cwd: Option<String>,
    query: String,
    limit: u32,
}

#[derive(Debug, PartialEq, Eq)]
enum Progress {
    Loading,
    Loaded,
    Failed(String),
}

/// The sessions of one provider. The last ones stay until new ones arrive.
struct Listing {
    provider: String,
    sessions: Vec<Arc<Session>>,
    /// How many the daemon left out because Paseo has them.
    in_paseo: usize,
    progress: Progress,
    pending: Option<mpsc::Receiver<Parsed>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Job {
    Waiting,
    Running,
    /// `asked` is the search that was current then. A later one that finds the session again says
    /// that its agent is gone.
    Done { agent_id: String, asked: u64 },
    Failed(String),
}

/// How far the sessions are that were chosen together, or while others were coming in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Batch {
    pub total: usize,
    pub done: usize,
    pub failed: usize,
    pub skipped: usize,
    /// Its only session is opened once it is in.
    opens: bool,
}

impl Batch {
    pub fn summary(self) -> String {
        if self.skipped > 0 {
            return format!("Imported {} · Skipped {} · Failed {}", self.done, self.skipped, self.failed);
        }
        match (self.done, self.failed) {
            (done, 0) => format!("{} imported", plural(done, "session")),
            (0, failed) => format!("{} not imported", plural(failed, "session")),
            (done, failed) => format!("{} imported, {failed} failed", plural(done, "session")),
        }
    }
}

#[derive(Default)]
pub struct SessionImport {
    pub query: String,
    pub filters: Filters,
    pub totals: Totals,
    pub can_review: bool,
    pub review: bool,
    pub details: bool,
    pub outcomes: Vec<String>,
    #[cfg(test)]
    arrangements: usize,
    now: i64,
    selected: HashSet<String>,
    /// Only sessions of the open workspace's folder.
    pub only_here: bool,
    /// Also sessions that ran in folders for temporary files.
    pub with_temporary: bool,
    /// The only provider whose sessions are listed.
    pub provider: Option<String>,
    /// The place in `rows` that the arrow keys move.
    pub cursor: Option<usize>,
    /// Ticked sessions, which stay so while the list shows others.
    pub ticked: Vec<Arc<Session>>,
    pub batch: Batch,
    pub search_field: Option<egui::Id>,
    /// Which of [`LIMITS`] applies.
    pages: usize,
    asked: Option<Search>,
    /// Counts the searches. An answer to an earlier one is dropped.
    pub generation: u64,
    typed_at: Option<Instant>,
    listings: Vec<Listing>,
    jobs: HashMap<String, Job>,
    waiting: VecDeque<Arc<Session>>,
    running: Option<(Arc<Session>, Instant)>,
    /// What `rows` and the counts were made for: the provider, the text, and whether temporary folders
    /// are left out. `None` if a list or known Paseo handles changed.
    arranged: Option<(Option<String>, String, bool, Filters, i64, bool)>,
    rows: Vec<Arc<Session>>,
    counts: Vec<(String, usize)>,
    temporary: usize,
    /// Sessions hidden client-side because they originated in Paseo.
    paseo_hidden: usize,
    /// Provider session keys (`provider\0handle`) from active Paseo agents.
    active_handles: HashSet<String>,
    active_revision: Option<u64>,
    /// Provider session keys (`provider\0handle`) from archived Paseo agents.
    archived_handles: HashSet<String>,
    archived_revision: Option<u64>,
    /// Provider session keys (`provider\0handle`) read asynchronously from the local `paseo.db`.
    db_handles: HashSet<String>,
    db_loader: Option<DbHandlesLoad>,
}

impl SessionImport {
    fn poll_lists(&mut self, ctx: &egui::Context) {
        for index in 0..self.listings.len() {
            let listing = &mut self.listings[index];
            let Some(rx) = &listing.pending else { continue };
            match rx.try_recv() {
                Ok(parsed) => {
                    let provider = listing.provider.clone();
                    self.apply_list(&provider, parsed);
                }
                Err(mpsc::TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(16)),
                Err(mpsc::TryRecvError::Disconnected) => {
                    listing.pending = None;
                    listing.progress = Progress::Failed("History reader stopped. Refresh to retry.".into());
                }
            }
        }
    }

    fn apply_list(&mut self, provider: &str, parsed: Parsed) {
        let Some(listing) = self.listings.iter_mut().find(|list| list.provider == provider) else { return };
        listing.pending = None;
        self.can_review |= parsed.can_review;
        self.arranged = None;
        listing.progress = parsed.warning.map_or(Progress::Loaded, Progress::Failed);
        if parsed.sessions.is_empty() && matches!(listing.progress, Progress::Failed(_)) {
            return;
        }
        listing.sessions = parsed.sessions;
        listing.in_paseo = parsed.hidden;
        for session in &listing.sessions {
            if matches!(self.jobs.get(&session.key), Some(Job::Done { asked, .. }) if *asked < self.generation)
                && !session.already_imported
            {
                self.jobs.remove(&session.key);
            }
        }
        // Revalidate selections after refresh, including lost folders and newly held handles.
        if !self.ticked.is_empty() {
            let replacements: HashMap<_, _> = listing.sessions.iter().map(|s| (&s.key, s)).collect();
            self.ticked.retain_mut(|s| {
                if s.provider != provider { return true; }
                if let Some(next) = replacements.get(&s.key) {
                    if next.already_imported || next.missing_folder || next.skipped.is_some() || next.folder_key != s.folder_key {
                        self.selected.remove(&s.key);
                        return false;
                    }
                    *s = Arc::clone(next);
                }
                true
            });
        }
    }

    /// The sessions to show, latest first.
    pub fn rows(&self) -> &[Arc<Session>] {
        &self.rows
    }

    /// How many sessions of each provider the search finds, most first.
    pub fn counts(&self) -> &[(String, usize)] {
        &self.counts
    }

    /// How many sessions the search finds in folders for temporary files, listed or not.
    pub fn temporary(&self) -> usize {
        self.temporary
    }

    /// Whether sessions in folders for temporary files are left out. Someone who works in one and
    /// asks for its sessions gets them.
    pub fn hides_temporary(&self) -> bool {
        !self.with_temporary && !self.only_here
    }

    /// Whether `session` originated from within Paseo and should be excluded from import.
    fn is_from_paseo(&self, session: &Session) -> bool {
        if matches!(self.jobs.get(&session.key), Some(Job::Done { .. })) {
            return false;
        }
        session.is_paseo
            || self.active_handles.contains(&session.key)
            || self.archived_handles.contains(&session.key)
            || self.db_handles.contains(&session.key)
    }

    /// Asks for more if so many sessions are left out that little is listed.
    fn fill_up(&mut self) {
        if !self.has_more() || self.is_loading() {
            return;
        }
        let hides_temp = self.hides_temporary();
        let mut listed = 0usize;
        let mut skipped = false;
        for session in self.listings.iter().flat_map(|listing| &listing.sessions) {
            if listed >= LIMITS[0] as usize {
                return;
            }
            if self.is_from_paseo(session) || (hides_temp && session.is_temporary) {
                skipped = true;
            } else {
                listed += 1;
            }
        }
        if skipped && listed < LIMITS[0] as usize && self.has_more() && !self.is_loading() {
            self.show_more();
        }
    }

    pub fn job(&self, session: &Session) -> Option<&Job> {
        self.jobs.get(&session.key)
    }

    pub fn is_ticked(&self, session: &Session) -> bool {
        self.selected.contains(&session.key)
    }

    /// Ticks a session or takes the tick away. One that is in already, or on its way, has none.
    pub fn toggle(&mut self, session: &Arc<Session>) {
        if self.is_ticked(session) {
            self.selected.remove(&session.key);
            self.ticked.retain(|ticked| ticked.key != session.key);
        } else if self.selectable(session) {
            self.selected.insert(session.key.clone());
            self.ticked.push(session.clone());
        }
    }

    pub fn clear_selection(&mut self) {
        self.selected.clear();
        self.ticked.clear();
    }

    pub fn status(&self, session: &Session) -> Status {
        if session.skipped.is_some() {
            Status::Skipped
        } else if session.already_imported || matches!(self.job(session), Some(Job::Done { .. }))
            || self.is_from_paseo(session)
        {
            Status::Imported
        } else if session.missing_folder {
            Status::Missing
        } else if session.partial.is_some() {
            Status::Partial
        } else {
            Status::Ready
        }
    }

    pub fn selectable(&self, session: &Session) -> bool {
        matches!(self.status(session), Status::Ready | Status::Partial)
            && matches!(self.job(session), None | Some(Job::Failed(_)))
    }

    /// Provider pills, search and status all narrow the set before a bulk action.
    pub fn select_matching(&mut self, project_only: bool) {
        let folder = self.cursor.and_then(|i| self.rows.get(i)).map(|s| &s.folder_key);
        for session in &self.rows {
            if (!project_only || folder == Some(&session.folder_key)) && self.selectable(session)
                && self.selected.insert(session.key.clone())
            {
                self.ticked.push(session.clone());
            }
        }
    }

    pub fn is_loading(&self) -> bool {
        self.asked.is_none() || self.listings.iter().any(|listing| listing.progress == Progress::Loading)
    }

    pub fn is_importing(&self) -> bool {
        self.running.is_some() || !self.waiting.is_empty()
    }

    pub fn has_waiting(&self) -> bool {
        !self.waiting.is_empty()
    }

    /// The providers whose sessions could not be read, and why.
    pub fn failures(&self) -> impl Iterator<Item = (&str, &str)> {
        self.listings.iter().filter_map(|listing| match &listing.progress {
            Progress::Failed(reason) => Some((listing.provider.as_str(), reason.as_str())),
            _ => None,
        })
    }

    pub fn in_paseo(&self) -> usize {
        self.listings.iter().map(|listing| listing.in_paseo).sum::<usize>() + self.paseo_hidden
    }

    /// Whether a provider filled its page, so that it may have more.
    pub fn has_more(&self) -> bool {
        let limit = LIMITS[self.pages] as usize;
        !self.review && self.pages + 1 < LIMITS.len() && self.listings.iter().any(|listing| listing.sessions.len() >= limit)
    }

    pub fn show_more(&mut self) {
        self.pages = (self.pages + 1).min(LIMITS.len() - 1);
    }

    /// Call it when the text of the search changed.
    pub fn typed(&mut self) {
        self.typed_at = Some(Instant::now());
        self.cursor = None;
    }

    /// Reads the lists again. They stay on screen until the new ones are there.
    pub fn refresh(&mut self) {
        self.asked = None;
        self.typed_at = None;
        self.db_loader = None;
    }

    /// Forgets everything of a daemon. Its late answers must not match a search of the next one.
    pub fn reset(&mut self) {
        *self = Self { generation: self.generation + 1, ..Self::default() };
    }

    /// Takes the sessions that wait off the queue and ticks them again.
    pub fn stop(&mut self) {
        for session in std::mem::take(&mut self.waiting) {
            self.jobs.remove(&session.key);
            self.batch.skipped += 1;
            self.outcomes.push(format!("Cancelled · {}", session.title));
            self.selected.insert(session.key.clone());
            self.ticked.push(session);
        }
    }

    /// The connection dropped, and with it every answer that was due.
    pub fn disconnected(&mut self) {
        self.stop();
        if let Some((session, _)) = self.running.take() {
            self.fail(&session.key, "The connection dropped before the daemon answered".to_owned());
        }
        self.generation += 1;
        for listing in &mut self.listings {
            listing.pending = None;
        }
        self.can_review = false;
        self.review = false;
        self.filters = Filters::default();
        self.refresh();
    }

    fn fail(&mut self, key: &str, reason: String) {
        self.outcomes.push(format!("Failed · {} · {reason}", key.rsplit('\0').next().unwrap_or(key)));
        self.jobs.insert(key.to_owned(), Job::Failed(reason));
        self.batch.failed += 1;
    }

    /// Makes `rows` and `counts` again if anything they show changed.
    pub fn arrange(&mut self) {
        let query = self.query.trim();
        let hides = self.hides_temporary();
        let cutoff = if self.filters.days == 0 { 0 } else { self.now / 60 * 60 - self.filters.days * 86400 };
        if let Some((provider, text, hid, filters, since, review)) = &self.arranged
            && *provider == self.provider && text == query && *hid == hides
            && *filters == self.filters && *since == cutoff && *review == self.review
        {
            return;
        }
        let text = query.to_lowercase().replace('\\', "/");
        let finds = |session: &&Arc<Session>| text.is_empty() || session.text.contains(&text);
        #[cfg(test)]
        {
            self.arrangements += 1;
        }
        self.totals = Totals::default();
        self.counts.clear();
        self.rows.clear();
        self.temporary = 0;
        self.paseo_hidden = 0;
        for listing in &self.listings {
            let before = self.rows.len();
            for session in listing.sessions.iter().filter(finds) {
                if session.is_paseo || (!self.review && self.is_from_paseo(session)) {
                    self.paseo_hidden += 1;
                    continue;
                }
                self.temporary += usize::from(session.is_temporary);
                if (hides && session.is_temporary)
                    || (self.filters.hide_tiny && (session.tiny || session.skipped.as_deref() == Some("Empty file.")))
                    || (cutoff != 0 && session.at.is_none_or(|at| at < cutoff))
                {
                    continue;
                }
                let status = self.status(session);
                if self.provider.as_ref().is_none_or(|only| *only == listing.provider) {
                    self.totals.add(status);
                }
                if self.filters.status == Status::All || status == self.filters.status {
                    self.rows.push(session.clone());
                }
            }
            let count = self.rows.len() - before;
            if count > 0 {
                self.counts.push((listing.provider.clone(), count));
            }
            if self.provider.as_ref().is_some_and(|only| *only != listing.provider) {
                self.rows.truncate(before);
            }
        }
        self.counts.sort_by(|(a, more), (b, less)| less.cmp(more).then_with(|| a.cmp(b)));
        self.rows.sort_by(|a, b| {
            let group = if self.filters.by_folder { a.folder_key.cmp(&b.folder_key) } else { std::cmp::Ordering::Equal };
            group.then_with(|| b.at.cmp(&a.at)).then_with(|| a.key.cmp(&b.key))
        });
        self.cursor = self.cursor.filter(|at| *at < self.rows.len());
        self.arranged = Some((self.provider.clone(), query.to_owned(), hides, self.filters, cutoff, self.review));
    }
}

fn is_enabled(provider: &&ProviderSnapshotEntry) -> bool {
    provider.enabled != Some(false)
}

impl AppState {
    /// Gives up on an import that takes too long, for the ones after it. Call it whatever page is open.
    pub fn watch_import(&mut self, ctx: &egui::Context) {
        let Some((session, since)) = &self.session_import.running else {
            return;
        };
        let left = PATIENCE.saturating_sub(since.elapsed());
        if left.is_zero() {
            let key = session.key.clone();
            self.take_import(&key, Err("The daemon did not answer in two minutes".to_owned()));
            self.changes.everything();
        }
        if self.session_import.running.is_some() {
            ctx.request_repaint_after(if left.is_zero() { PATIENCE } else { left });
        }
    }

    /// Keeps `session_import` in sync with active/archived Paseo agents and local `paseo.db` handles.
    fn sync_import_known_paseo(&mut self, ctx: &egui::Context) {
        self.ensure_archived_agents_listed(ctx);
        let server_id = match &self.connection {
            ConnectionState::Connected(info) => info.server_id.clone(),
            _ => return,
        };
        let graph_rev = self.graph.revision();
        let is_local = crate::local_diff::is_local_daemon(&self.daemon_url);
        let import = &mut self.session_import;

        // 1. Poll background local paseo.db read (if in flight).
        if let Some(loader) = import.db_loader.as_mut()
            && let Some(rx) = loader.rx.as_ref()
        {
            match rx.try_recv() {
                Ok(handles) => {
                    if handles != import.db_handles {
                        import.db_handles = handles;
                        import.arranged = None;
                    }
                    loader.rx = None;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    loader.rx = None;
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }

        // 2. Spawn background read of local paseo.db once per connection/refresh (off the UI thread).
        if !cfg!(test)
            && is_local
            && import.db_loader.as_ref().is_none_or(|loader| loader.server_id != server_id)
        {
            let (tx, rx) = mpsc::channel();
            let expected_server = server_id.clone();
            let repaint_ctx = ctx.clone();
            let started = std::thread::Builder::new()
                .name("import-paseo-db".into())
                .spawn(move || {
                    let Some(home) = crate::places::paseo_home() else {
                        return;
                    };
                    if !expected_server.is_empty() {
                        let actual = std::fs::read_to_string(home.join("server-id")).unwrap_or_default();
                        if actual.trim() != expected_server {
                            return;
                        }
                    }
                    let handles = read_paseo_db_handles(&home.join("paseo.db"));
                    if tx.send(handles).is_ok() {
                        repaint_ctx.request_repaint();
                    }
                })
                .is_ok();
            import.db_loader = Some(DbHandlesLoad { server_id, rx: started.then_some(rx) });
        }

        // 3. Sync archived agent handles when the archive set changes.
        if import.archived_revision != Some(graph_rev) {
            let mut next = HashSet::new();
            for entry in self.graph.archived.values() {
                collect_snapshot_handles(&entry.snapshot, &mut next);
            }
            if next != import.archived_handles {
                import.archived_handles = next;
                import.arranged = None;
            }
            import.archived_revision = Some(graph_rev);
        }

        // A paint with no agent changes must not walk the entire agent map.
        let revision = self.agents.revision();
        if import.active_revision != Some(revision) {
            let mut next = HashSet::new();
            for entry in self.agents.values() {
                collect_snapshot_handles(&entry.snapshot, &mut next);
            }
            if next != import.active_handles {
                import.active_handles = next;
                import.arranged = None;
            }
            import.active_revision = Some(revision);
        }
    }

    /// Asks for the sessions that the page is set to.
    pub fn follow_session_import(&mut self, ctx: &egui::Context) {
        if !matches!(self.connection, ConnectionState::Connected(_)) {
            return;
        }
        self.sync_import_known_paseo(ctx);
        let searches = self.features().import_session_search;
        let here = self.selected_directory().filter(|_| self.session_import.only_here).map(str::to_owned);
        let import = &mut self.session_import;
        import.now = self.frame_now_secs;
        import.poll_lists(ctx);
        import.fill_up();
        let review = import.can_review && import.review && here.is_none();
        let wanted = Search {
            cwd: here,
            query: if searches && !review { import.query.trim().to_owned() } else { String::new() },
            limit: if review { REVIEW_LIMIT } else { LIMITS[import.pages] },
        };
        let providers = self.providers.iter().filter(is_enabled);
        let same_providers = providers.clone().map(|entry| &entry.provider).eq(import.listings.iter().map(|l| &l.provider));
        if same_providers && import.asked.as_ref() == Some(&wanted) {
            return;
        }
        if let Some(left) = import.typed_at.map(|at| TYPING.saturating_sub(at.elapsed()))
            && !left.is_zero()
        {
            ctx.request_repaint_after(left);
            return;
        }
        let moved = import.asked.as_ref().is_some_and(|asked| asked.cwd != wanted.cwd);
        let mut before = std::mem::take(&mut import.listings);
        import.generation += 1;
        import.listings = providers
            .map(|entry| {
                let old = before.iter().position(|listing| listing.provider == entry.provider).filter(|_| !moved);
                let old = old.map(|at| before.swap_remove(at));
                let (sessions, in_paseo) = old.map_or_else(Default::default, |old| (old.sessions, old.in_paseo));
                Listing { provider: entry.provider.clone(), sessions, in_paseo, progress: Progress::Loading, pending: None }
            })
            .collect();
        import.arranged = None;
        import.asked = Some(wanted.clone());
        // One request each, so that a slow provider does not keep the others back.
        let asks: Vec<_> = import.listings.iter().map(|listing| Ask::ImportableSessions {
            provider: listing.provider.clone(),
            cwd: wanted.cwd.clone(),
            query: wanted.query.clone(),
            limit: wanted.limit,
            generation: import.generation,
        }).collect();
        for ask in asks {
            self.ask(ask);
        }
    }

    pub(crate) fn take_importable(&mut self, provider: &str, generation: u64, output: Result<Value, String>) {
        let import = &mut self.session_import;
        if generation != import.generation {
            return;
        }
        let Some(listing) = import.listings.iter_mut().find(|listing| listing.provider == provider) else {
            return;
        };
        import.arranged = None;
        let answer = match output {
            Ok(answer) => answer,
            Err(reason) => {
                listing.progress = Progress::Failed(review::reason(&reason));
                return;
            }
        };
        // Decode and index on a worker. Replacing the listing drops its receiver,
        // so a slow reply can never overwrite a newer search or another host.
        #[cfg(not(any(test, feature = "bench", target_arch = "wasm32")))]
        {
            let (tx, rx) = mpsc::channel();
            let name = provider.to_owned();
            if std::thread::Builder::new().name("session-review".into()).spawn(move || {
                let _ = tx.send(review::parse(&name, answer));
            }).is_ok() {
                listing.pending = Some(rx);
            } else {
                listing.progress = Progress::Failed("Could not start the history reader".into());
            }
        }
        #[cfg(any(test, feature = "bench", target_arch = "wasm32"))]
        import.apply_list(provider, review::parse(provider, answer));
    }

    /// Imports sessions one after the other, since the daemon starts the agent of each.
    pub fn import_sessions(&mut self, sessions: Vec<Arc<Session>>) {
        if !matches!(self.connection, ConnectionState::Connected(_)) {
            return self.show_toast(Toast::warning("Not imported").detail(crate::client::NOT_CONNECTED));
        }
        let import = &mut self.session_import;
        if !import.is_importing() {
            import.batch = Batch::default();
            import.outcomes.clear();
            import.details = false;
        }
        for session in sessions {
            import.selected.remove(&session.key);
            if import.selectable(&session) {
                import.jobs.insert(session.key.clone(), Job::Waiting);
                import.batch.total += 1;
                import.batch.opens = import.batch.total == 1;
                import.waiting.push_back(session);
            } else if !matches!(import.job(&session), Some(Job::Running | Job::Waiting)) {
                import.batch.total += 1;
                import.batch.skipped += 1;
                import.batch.opens = false;
                import.outcomes.push(format!("Skipped · {}", session.title));
            }
        }
        import.ticked.retain(|s| import.selected.contains(&s.key));
        self.import_next();
    }

    fn import_next(&mut self) {
        // Several workspaces can share a folder. The daemon refuses one of another folder.
        let open = self.selected_workspace_id.clone().zip(self.selected_directory().map(str::to_owned));
        let import = &mut self.session_import;
        if import.running.is_some() {
            return;
        }
        if let Some(session) = import.waiting.pop_front() {
            import.jobs.insert(session.key.clone(), Job::Running);
            import.running = Some((session.clone(), Instant::now()));
            self.ask(Ask::ImportSession {
                key: session.key.clone(),
                provider: session.provider.clone(),
                handle: session.handle.clone(),
                cwd: session.cwd.clone(),
                workspace_id: open.filter(|(_, folder)| folder_key(folder) == session.folder_key).map(|(id, _)| id),
            });
        }
    }

    pub(crate) fn take_import(&mut self, key: &str, output: Result<Value, String>) {
        let import = &mut self.session_import;
        let was_running = import.running.take_if(|(session, _)| session.key == key).is_some();
        if !was_running && !matches!(import.jobs.get(key), Some(Job::Failed(_))) {
            return;
        }
        let imported = output.and_then(|answer| {
            let agent = answer.get("agent").and_then(|agent| AgentSnapshot::deserialize(agent).ok());
            let id = answer.get("agentId").and_then(Value::as_str).map(str::to_owned);
            let id = id.or_else(|| agent.as_ref().map(|agent| agent.id.clone()));
            Ok((id.ok_or("The daemon did not say which agent it made")?, agent))
        });
        let agent_id = match imported {
            Ok((id, agent)) => {
                // It was given up on, and came in after all.
                if !was_running && matches!(import.jobs.get(key), Some(Job::Failed(_))) {
                    import.batch.failed = import.batch.failed.saturating_sub(1);
                    let prefix = format!("Failed · {} · ", key.rsplit('\0').next().unwrap_or(key));
                    import.outcomes.retain(|line| !line.starts_with(&prefix));
                }
                import.batch.done += 1;
                import.arranged = None;
                import.selected.remove(key);
                import.jobs.insert(key.to_owned(), Job::Done { agent_id: id.clone(), asked: import.generation });
                import.ticked.retain(|ticked| ticked.key != key);
                if let Some(agent) = agent.filter(|_| !self.agents.contains_key(&id)) {
                    let entry = self.agent_entry(agent, None);
                    self.agents.insert(id.clone(), entry);
                    self.rebuild_sorted_agents();
                    self.sidebar_tree.mark_dirty();
                }
                Some(id)
            }
            Err(reason) => {
                if was_running {
                    if reason.to_lowercase().contains("already imported") {
                        import.batch.skipped += 1;
                        import.outcomes.push(format!("Already imported · {}", key.rsplit('\0').next().unwrap_or(key)));
                        import.active_handles.insert(key.to_owned());
                        import.jobs.remove(key);
                        import.arranged = None;
                    } else {
                        import.fail(key, review::reason(&reason));
                    }
                }
                None
            }
        };
        if !was_running {
            return;
        }
        self.import_next();
        let import = &self.session_import;
        if import.is_importing() {
            return;
        }
        let (batch, on_page) = (import.batch, self.active_view == ActiveView::ImportSessions);
        match agent_id {
            // Whoever imports a single session wants to go on with it.
            Some(id) if batch.opens && on_page => self.select_agent(id),
            _ if !on_page => self.show_toast(if batch.failed == 0 { Toast::done(batch.summary()) } else { Toast::failed(batch.summary()) }),
            _ => {}
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::client::{DaemonClientHandle, UiCommand};
    use crate::config::AppConfig;
    use crate::protocol::WorkspaceDescriptor;
    use crate::theme::ThemeKind;
    use serde_json::json;
    use tokio::sync::mpsc::UnboundedReceiver;

    pub fn connected(providers: &[&str]) -> (AppState, UnboundedReceiver<UiCommand>) {
        let (cmd_tx, sent) = tokio::sync::mpsc::unbounded_channel();
        let (_, event_rx) = crossbeam_channel::unbounded();
        let client = Some(DaemonClientHandle { cmd_tx, event_rx });
        let text = fastframe_text::detect();
        let mut state = AppState::new(String::new(), None, ThemeKind::PaseoDark, text, client, AppConfig::default());
        let info = json!({ "features": { "importSessionSearch": true } });
        state.connection = ConnectionState::Connected(serde_json::from_value(info).unwrap());
        state.providers = providers
            .iter()
            .map(|id| ProviderSnapshotEntry { provider: (*id).into(), ..Default::default() })
            .collect();
        state.open_view(ActiveView::ImportSessions);
        (state, sent)
    }

    pub fn asks(sent: &mut UnboundedReceiver<UiCommand>) -> Vec<Ask> {
        std::iter::from_fn(|| sent.try_recv().ok())
            .filter_map(|command| match command {
                UiCommand::Ask(ask @ (Ask::ImportableSessions { .. } | Ask::ImportSession { .. })) => Some(ask),
                _ => None,
            })
            .collect()
    }

    pub fn entry(provider: &str, id: &str, minute: u32) -> Value {
        json!({
            "providerId": provider,
            "providerLabel": provider,
            "providerHandleId": id,
            "cwd": "/work/app",
            "title": format!("Session {id}"),
            "firstPromptPreview": "first",
            "lastPromptPreview": format!("last\nof {id}"),
            "lastActivityAt": format!("2026-12-28T10:{minute:02}:00.000Z"),
        })
    }

    pub fn follow(state: &mut AppState) {
        state.follow_session_import(&egui::Context::default());
    }

    /// Answers the current search of `provider`.
    pub fn answer(state: &mut AppState, provider: &str, entries: &[Value]) {
        let generation = state.session_import.generation;
        state.take_importable(provider, generation, Ok(json!({ "entries": entries })));
        state.session_import.arrange();
    }

    fn titles(state: &mut AppState) -> Vec<String> {
        state.session_import.arrange();
        state.session_import.rows().iter().map(|session| session.title.clone()).collect()
    }

    fn made(id: &str) -> Result<Value, String> {
        Ok(json!({ "status": "agent_resumed", "agentId": id, "agent": { "id": id, "cwd": "/work/app" } }))
    }

    fn row(state: &AppState, at: usize) -> Arc<Session> {
        state.session_import.rows()[at].clone()
    }

    #[test]
    fn a_session_is_shown_by_its_title_or_else_its_first_message() {
        let session = |title: Value, first: Value, last: Value| {
            let entry = json!({
                "providerId": "codex", "providerHandleId": "x", "cwd": "/w", "lastActivityAt": "",
                "title": title, "firstPromptPreview": first, "lastPromptPreview": last,
            });
            let session = Session::from(serde_json::from_value::<Entry>(entry).unwrap());
            (session.title, session.preview)
        };
        let is = |title: &str, preview: &str| (title.to_owned(), preview.to_owned());
        assert_eq!(session(json!("Fix"), json!("a\nb"), json!("c")), is("Fix", "c"));
        assert_eq!(session(json!(" "), json!("a\nb"), json!("a\nb")), is("a b", ""));
        assert_eq!(session(json!("Fix"), json!("a"), Value::Null), is("Fix", "a"));
        assert_eq!(session(Value::Null, Value::Null, Value::Null), is("Untitled session", ""));
    }

    #[test]
    fn each_enabled_provider_is_asked_once_and_the_answers_are_merged_by_time() {
        let (mut state, mut sent) = connected(&["claude", "codex", "off"]);
        state.providers[2].enabled = Some(false);
        follow(&mut state);
        follow(&mut state);
        let asked = asks(&mut sent);
        assert_eq!(asked.len(), 2, "{asked:?}");
        assert!(matches!(&asked[0], Ask::ImportableSessions { provider, limit: 25, cwd: None, .. } if provider == "claude"));
        answer(&mut state, "claude", &[entry("claude", "a", 1), entry("claude", "c", 3)]);
        assert!(state.session_import.is_loading(), "codex has not answered");
        answer(&mut state, "codex", &[entry("codex", "b", 2)]);
        assert!(!state.session_import.is_loading());
        assert_eq!(titles(&mut state), ["Session c", "Session b", "Session a"]);
        assert_eq!(state.session_import.counts(), [("claude".to_owned(), 2), ("codex".to_owned(), 1)]);
        state.session_import.provider = Some("codex".into());
        assert_eq!(titles(&mut state), ["Session b"]);
        assert_eq!(state.session_import.counts().len(), 2, "the other provider can still be chosen");
    }

    #[test]
    fn typing_filters_at_once_and_asks_the_daemon_after_a_pause() {
        let (mut state, mut sent) = connected(&["claude"]);
        follow(&mut state);
        let late = state.session_import.generation;
        answer(&mut state, "claude", &[entry("claude", "a", 1), entry("claude", "b", 2)]);
        asks(&mut sent);
        state.session_import.query = "SESSION B".into();
        state.session_import.typed();
        assert_eq!(titles(&mut state), ["Session b"]);
        follow(&mut state);
        assert!(asks(&mut sent).is_empty(), "the user still types");
        state.session_import.typed_at = Instant::now().checked_sub(TYPING);
        follow(&mut state);
        assert!(matches!(&asks(&mut sent)[..], [Ask::ImportableSessions { query, .. }] if query == "SESSION B"));
        // The answer to the search before this one.
        state.take_importable("claude", late, Ok(json!({ "entries": [] })));
        assert_eq!(titles(&mut state), ["Session b"]);
        assert!(state.session_import.is_loading());
    }

    #[test]
    fn a_daemon_that_cannot_search_is_not_asked_to() {
        let (mut state, mut sent) = connected(&["claude"]);
        state.connection = ConnectionState::Connected(serde_json::from_str("{}").unwrap());
        follow(&mut state);
        assert_eq!(asks(&mut sent).len(), 1);
        state.session_import.query = "b".into();
        follow(&mut state);
        assert!(asks(&mut sent).is_empty());
    }

    #[test]
    fn older_sessions_are_offered_until_the_daemon_has_no_more() {
        let (mut state, mut sent) = connected(&["claude"]);
        follow(&mut state);
        let many = |count: u32| (0..count).map(|n| entry("claude", &n.to_string(), n % 60)).collect::<Vec<_>>();
        answer(&mut state, "claude", &many(25));
        assert!(state.session_import.has_more());
        state.session_import.show_more();
        asks(&mut sent);
        follow(&mut state);
        assert!(matches!(asks(&mut sent)[..], [Ask::ImportableSessions { limit: 75, .. }]));
        assert_eq!(titles(&mut state).len(), 25, "the first page stays while the next one loads");
        answer(&mut state, "claude", &many(30));
        assert!(!state.session_import.has_more());
    }

    #[test]
    fn folders_for_temporary_files_are_known_on_every_system() {
        for folder in [
            "/tmp", "/tmp/run-1", "/var/tmp/x", "/var/cache/x", "/dev/shm/x", "/private/tmp/x", "/var/folders/ab/cd/T/x",
            "/home/dev/.cache", "/home/dev/.cache/paseo-cloud/agyw", "/home/dev/.cache/agy-listen/c0ae19ebdb",
            "~/.cache/agy-listen/c0ae19ebdb", "/Users/dev/Library/Caches/tool", "/Library/Caches/tool",
            "C:\\Users\\dev\\AppData\\Local\\Temp\\x", "c:/users/dev/appdata/local/temp", "C:\\Users\\dev\\.cache\\tool",
            "D:\\Temp\\x", "C:\\Windows\\Temp",
        ] {
            assert!(is_temporary(folder), "{folder}");
        }
        assert!(is_temporary_in("/custom/xdg-cache/agy-listen", Some("/custom/xdg-cache")));
        assert!(!is_temporary_in("/custom/xdg-cache-other/app", Some("/custom/xdg-cache")));
        assert!(is_temporary_in("D:\\CacheHome\\sub", Some("d:\\cachehome")));
        for folder in [
            "", "/", "/tmpfiles", "/home/dev/tmp", "/home/dev/.cache-backup", "/home/dev/my.cache/app",
            "/home/dev/cache-service", "/Users/dev/Library/CachesProject", "/work/app",
            "C:\\work\\temp", "C:\\Templates", "C:", "é:",
        ] {
            assert!(!is_temporary(folder), "{folder}");
        }
    }

    #[test]
    fn cache_folders_are_hidden_until_temporary_folders_is_ticked() {
        let (mut state, _sent) = connected(&["claude"]);
        follow(&mut state);
        let mut agy = entry("claude", "agy", 5);
        agy["cwd"] = "/home/dev/.cache/agy-listen/c0ae19ebdb".into();
        let mut cloud = entry("claude", "cloud", 4);
        cloud["cwd"] = "/home/dev/.cache/paseo-cloud/agyw".into();
        let mut project = entry("claude", "work", 3);
        project["cwd"] = "/home/dev/Projects/hexu".into();
        answer(&mut state, "claude", &[agy, cloud, project]);
        assert_eq!(titles(&mut state), ["Session work"]);
        assert_eq!(state.session_import.temporary(), 2);
        state.session_import.with_temporary = true;
        assert_eq!(titles(&mut state), ["Session agy", "Session cloud", "Session work"]);
    }

    #[test]
    fn paseo_folders_and_markers_are_detected_precisely() {
        for folder in [
            "/home/dev/.paseo",
            "/home/dev/.paseo/workspaces/wks_ed9117dc36201fce",
            "/home/dev/.paseo/worktrees/07p7us7j/catalog-dispatch",
            "~/.paseo/workspaces/wks_1",
            "C:\\Users\\dev\\.paseo\\workspaces\\wks_1",
        ] {
            assert!(is_paseo_folder(folder), "{folder}");
        }
        assert!(is_paseo_folder_in("/srv/paseo-data/workspaces/w1", Some("/srv/paseo-data")));
        assert!(!is_paseo_folder_in("/srv/paseo-data-2/app", Some("/srv/paseo-data")));
        for folder in [
            "/home/dev/Projects/hexu",
            "/home/dev/Projects/paseo",
            "/home/dev/.paseo-dev/app",
            "/work/app",
        ] {
            assert!(!is_paseo_folder(folder), "{folder}");
        }
        assert!(has_paseo_marker(None, Some("hello\n\n<paseo-message kind=\"agent-message\" message-id=\"1\"/>"), None));
        assert!(has_paseo_marker(None, Some("Generate metadata for a coding agent based on the user prompt."), None));
        assert!(has_paseo_marker(None, None, Some("You are running in Paseo, a graphical user interface for agents.")));
        assert!(!has_paseo_marker(Some("Fix bug"), Some("Please fix the import filter"), Some("Done")));
    }

    #[test]
    fn paseo_started_sessions_are_excluded_while_external_sessions_remain() {
        let (mut state, _sent) = connected(&["opencode", "claude"]);
        // Active Paseo agent with runtime session ID.
        let active: AgentSnapshot = serde_json::from_value(json!({
            "id": "agent-active",
            "provider": "claude",
            "cwd": "/home/dev/Projects/hexu",
            "runtimeInfo": { "sessionId": "active-handle" },
        })).unwrap();
        let listed = state.agent_entry(active, None);
        state.agents.insert(listed.snapshot.id.clone(), listed);
        // Archived Paseo agent (e.g. Agent Arena "Judge: hi") with persistence sessionId.
        let archived: AgentSnapshot = serde_json::from_value(json!({
            "id": "agent-judge",
            "provider": "opencode",
            "cwd": "/home/dev/Projects/hexu",
            "title": "Judge: hi",
            "archivedAt": "2026-12-29T09:28:51.962Z",
            "persistence": { "provider": "opencode", "sessionId": "ses_judge_hi" },
        })).unwrap();
        state.graph.add_archived([state.agent_entry(archived, None)]);

        // Local paseo.db with an archived/historical session handle.
        let db_home = crate::paseo_tables::fixtures::home(crate::paseo_tables::fixtures::Layout::Fresh);
        let db_handles = read_paseo_db_handles(&db_home.file);
        assert!(!db_handles.is_empty(), "fixture DB should yield Paseo session handles");
        state.session_import.db_handles = db_handles.clone();
        let db_key = db_handles.iter().next().unwrap().clone();
        let (db_provider, db_handle) = db_key.split_once('\0').unwrap();

        follow(&mut state);

        let mut in_paseo_ws = entry("opencode", "ws-sess", 10);
        in_paseo_ws["cwd"] = "/home/dev/.paseo/workspaces/wks_ed9117dc36201fce".into();
        in_paseo_ws["title"] = "Standalone design review · Astra retry".into();

        let mut in_paseo_wt = entry("claude", "wt-sess", 9);
        in_paseo_wt["cwd"] = "/home/dev/.paseo/worktrees/07p7us7j/branch".into();

        let mut archived_judge = entry("opencode", "ses_judge_hi", 8);
        archived_judge["cwd"] = "/home/dev/Projects/hexu".into();
        archived_judge["title"] = "Judge: hi".into();

        let mut active_sess = entry("claude", "active-handle", 7);
        active_sess["cwd"] = "/home/dev/Projects/hexu".into();

        let mut marked_sess = entry("claude", "marked-sess", 6);
        marked_sess["cwd"] = "/home/dev/Projects/hexu".into();
        marked_sess["firstPromptPreview"] = "Task\n\n<paseo-message kind=\"agent-message\" message-id=\"m1\"/>".into();

        let mut from_db = entry(db_provider, db_handle, 5);
        from_db["cwd"] = "/home/dev/Projects/hexu".into();

        let mut external_a = entry("claude", "ext-1", 4);
        external_a["cwd"] = "/home/dev/Projects/hexu".into();
        external_a["title"] = "External terminal session".into();

        let mut external_b = entry("opencode", "ext-2", 3);
        external_b["cwd"] = "/home/dev/Projects/paseo".into();
        external_b["title"] = "External paseo repo work".into();

        let mut claude_entries = vec![in_paseo_wt, active_sess, marked_sess, external_a];
        let mut opencode_entries = vec![in_paseo_ws, archived_judge, external_b];
        if db_provider == "claude" {
            claude_entries.push(from_db);
        } else if db_provider == "opencode" {
            opencode_entries.push(from_db);
        } else {
            state.providers.push(ProviderSnapshotEntry { provider: db_provider.into(), ..Default::default() });
            follow(&mut state);
            answer(&mut state, db_provider, &[from_db]);
        }
        answer(&mut state, "claude", &claude_entries);
        answer(&mut state, "opencode", &opencode_entries);

        assert_eq!(titles(&mut state), ["External terminal session", "External paseo repo work"]);
        assert_eq!(state.session_import.in_paseo(), 6);

        // Paseo sessions stay hidden even when Temporary folders is ticked.
        state.session_import.with_temporary = true;
        assert_eq!(titles(&mut state), ["External terminal session", "External paseo repo work"]);
    }

    #[test]
    fn older_sessions_fill_the_place_of_paseo_sessions_left_out() {
        let (mut state, mut sent) = connected(&["claude"]);
        let limits = |sent: &mut UnboundedReceiver<UiCommand>| -> Vec<u32> {
            asks(sent)
                .into_iter()
                .filter_map(|ask| match ask {
                    Ask::ImportableSessions { limit, .. } => Some(limit),
                    _ => None,
                })
                .collect()
        };
        let page: Vec<Value> = (0..25)
            .map(|n| {
                let mut e = entry("claude", &format!("p{n}"), 59 - n % 60);
                e["cwd"] = "/home/dev/.paseo/workspaces/wks_1".into();
                e
            })
            .collect();
        follow(&mut state);
        assert_eq!(limits(&mut sent), [25]);
        answer(&mut state, "claude", &page);
        follow(&mut state);
        assert_eq!(limits(&mut sent), [75]);
    }

    #[test]
    fn temporary_folders_are_listed_on_request_only() {
        let (mut state, _sent) = connected(&["claude", "codex"]);
        follow(&mut state);
        let mut script = entry("claude", "script", 5);
        script["cwd"] = "/tmp/run-1".into();
        answer(&mut state, "claude", &[entry("claude", "work", 1), script.clone()]);
        script["providerId"] = "codex".into();
        answer(&mut state, "codex", &[script]);
        assert_eq!(titles(&mut state), ["Session work"]);
        assert_eq!(state.session_import.counts(), [("claude".to_owned(), 1)]);
        assert_eq!(state.session_import.temporary(), 2);
        state.session_import.with_temporary = true;
        assert_eq!(titles(&mut state).len(), 3);
        assert_eq!(state.session_import.temporary(), 2);
        // In the workspace of such a folder they are what the user asked for.
        state.session_import.with_temporary = false;
        assert_eq!(titles(&mut state).len(), 1);
        state.session_import.only_here = true;
        assert_eq!(titles(&mut state).len(), 3);
    }

    #[test]
    fn older_sessions_fill_the_place_of_the_ones_left_out() {
        let (mut state, mut sent) = connected(&["claude"]);
        let limits = |sent: &mut UnboundedReceiver<UiCommand>| -> Vec<u32> {
            let limit = |ask| match ask {
                Ask::ImportableSessions { limit, .. } => limit,
                _ => 0,
            };
            asks(sent).into_iter().map(limit).collect()
        };
        let page = |count: u32, folder: &str| -> Vec<Value> {
            let one = |n: u32| {
                let mut entry = entry("claude", &n.to_string(), 59 - n % 60);
                entry["cwd"] = folder.into();
                entry
            };
            (0..count).map(one).collect()
        };
        follow(&mut state);
        assert_eq!(limits(&mut sent), [25]);
        answer(&mut state, "claude", &page(25, "/tmp/x"));
        follow(&mut state);
        assert_eq!(limits(&mut sent), [75]);
        follow(&mut state);
        assert!(limits(&mut sent).is_empty(), "it waits for the answer");
        let mut mixed = page(75, "/tmp/x");
        mixed[..30].clone_from_slice(&page(30, "/work/app"));
        answer(&mut state, "claude", &mixed);
        follow(&mut state);
        assert!(limits(&mut sent).is_empty(), "enough is listed");
        assert_eq!(titles(&mut state).len(), 30);
    }

    #[test]
    fn a_provider_that_fails_keeps_the_others_and_its_last_list() {
        let (mut state, _sent) = connected(&["claude", "codex"]);
        follow(&mut state);
        answer(&mut state, "claude", &[entry("claude", "a", 1)]);
        answer(&mut state, "codex", &[entry("codex", "b", 2)]);
        state.session_import.refresh();
        follow(&mut state);
        let generation = state.session_import.generation;
        let errors = json!({ "entries": [], "providerErrors": [{ "provider": "codex", "message": "timed out" }] });
        state.take_importable("codex", generation, Ok(errors));
        state.take_importable("claude", generation, Err("refused".into()));
        let failures: Vec<_> = state.session_import.failures().collect();
        assert_eq!(failures, [("claude", "refused"), ("codex", "timed out")]);
        assert_eq!(titles(&mut state), ["Session b", "Session a"]);
    }

    #[test]
    fn a_single_session_opens_and_leaves_the_draft_of_a_new_workspace_alone() {
        let (mut state, mut sent) = connected(&["claude"]);
        state.new_workspace.prompt = "half a thought".into();
        follow(&mut state);
        answer(&mut state, "claude", &[entry("claude", "a", 1)]);
        asks(&mut sent);
        let session = row(&state, 0);
        state.import_sessions(vec![session.clone()]);
        state.import_sessions(vec![session.clone()]);
        assert_eq!(asks(&mut sent).len(), 1, "a second click does not import it again");
        state.take_import(&session.key, made("agent-a"));
        assert_eq!(state.active_view, ActiveView::Conversation);
        assert_eq!(state.selected_agent_id.as_deref(), Some("agent-a"));
        assert_eq!(state.new_workspace.prompt, "half a thought");
        assert!(state.timelines.get("agent-a").is_none_or(|timeline| timeline.rows.is_empty()));
    }

    #[test]
    fn someone_who_went_elsewhere_stays_there() {
        let (mut state, _sent) = connected(&["claude"]);
        follow(&mut state);
        answer(&mut state, "claude", &[entry("claude", "a", 1)]);
        let session = row(&state, 0);
        state.import_sessions(vec![session.clone()]);
        state.open_view(ActiveView::Settings);
        state.take_import(&session.key, made("agent-a"));
        assert_eq!(state.active_view, ActiveView::Settings);
        assert_eq!(state.toast_text().unwrap(), "1 session imported");
    }

    #[test]
    fn several_sessions_come_in_one_after_the_other_and_a_failure_does_not_stop_them() {
        let (mut state, mut sent) = connected(&["claude"]);
        follow(&mut state);
        answer(&mut state, "claude", &[entry("claude", "a", 3), entry("claude", "b", 2), entry("claude", "c", 1)]);
        asks(&mut sent);
        let all = state.session_import.rows().to_vec();
        state.import_sessions(all.clone());
        for (at, output) in [made("agent-a"), Err("no such folder".into()), made("agent-c")].into_iter().enumerate() {
            let asked = asks(&mut sent);
            assert!(matches!(&asked[..], [Ask::ImportSession { key, .. }] if *key == all[at].key), "{at}: {asked:?}");
            state.take_import(&all[at].key, output);
        }
        assert_eq!(state.active_view, ActiveView::ImportSessions, "several sessions leave the page open");
        assert!(!state.session_import.is_importing());
        assert_eq!(state.session_import.batch.summary(), "2 sessions imported, 1 failed");
        assert_eq!(state.session_import.job(&all[1]), Some(&Job::Failed("no such folder".into())));
        assert!(state.agents.contains_key("agent-a") && state.agents.contains_key("agent-c"));
    }

    #[test]
    fn stopping_keeps_what_waits_ticked() {
        let (mut state, mut sent) = connected(&["claude"]);
        follow(&mut state);
        answer(&mut state, "claude", &[entry("claude", "a", 2), entry("claude", "b", 1)]);
        asks(&mut sent);
        let all = state.session_import.rows().to_vec();
        state.import_sessions(all.clone());
        state.session_import.stop();
        assert!(state.session_import.is_ticked(&all[1]) && !state.session_import.is_ticked(&all[0]));
        state.take_import(&all[0].key, made("agent-a"));
        assert_eq!(asks(&mut sent).len(), 1);
        assert_eq!(state.active_view, ActiveView::ImportSessions);
    }

    #[test]
    fn a_dropped_connection_fails_what_runs_and_reads_the_list_again() {
        let (mut state, mut sent) = connected(&["claude"]);
        follow(&mut state);
        answer(&mut state, "claude", &[entry("claude", "a", 2), entry("claude", "b", 1)]);
        let all = state.session_import.rows().to_vec();
        state.import_sessions(all.clone());
        asks(&mut sent);
        state.forget_requests();
        assert!(matches!(state.session_import.job(&all[0]), Some(Job::Failed(_))));
        assert!(state.session_import.is_ticked(&all[1]));
        assert!(!state.session_import.is_importing());
        assert!(state.toast.is_some());
        follow(&mut state);
        assert!(matches!(asks(&mut sent)[..], [Ask::ImportableSessions { .. }]));
    }

    #[test]
    fn a_daemon_that_does_not_answer_holds_up_the_others_for_two_minutes_at_most_on_any_page() {
        let (mut state, mut sent) = connected(&["claude"]);
        follow(&mut state);
        answer(&mut state, "claude", &[entry("claude", "a", 2), entry("claude", "b", 1)]);
        let all = state.session_import.rows().to_vec();
        state.import_sessions(all.clone());
        asks(&mut sent);
        state.open_view(ActiveView::Conversation);
        let ctx = egui::Context::default();
        state.work_while_hidden(&ctx);
        assert!(asks(&mut sent).is_empty());
        state.session_import.running.as_mut().unwrap().1 = Instant::now().checked_sub(PATIENCE).unwrap();
        state.work_while_hidden(&ctx);
        assert!(matches!(state.session_import.job(&all[0]), Some(Job::Failed(_))));
        assert!(matches!(&asks(&mut sent)[..], [Ask::ImportSession { key, .. }] if *key == all[1].key));
        // It came in after all.
        state.take_import(&all[0].key, made("agent-a"));
        assert!(matches!(state.session_import.job(&all[0]), Some(Job::Done { .. })));
        state.take_import(&all[1].key, made("agent-b"));
        assert_eq!(state.session_import.batch.summary(), "2 sessions imported");
    }

    #[test]
    fn an_imported_session_can_be_imported_again_once_the_daemon_lists_it_again() {
        let (mut state, _sent) = connected(&["claude"]);
        follow(&mut state);
        answer(&mut state, "claude", &[entry("claude", "a", 1)]);
        let session = row(&state, 0);
        state.import_sessions(vec![session.clone()]);
        state.take_import(&session.key, made("agent-a"));
        // An answer that was on its way does not know about the import.
        answer(&mut state, "claude", &[entry("claude", "a", 1)]);
        assert!(matches!(state.session_import.job(&session), Some(Job::Done { .. })));
        state.session_import.refresh();
        follow(&mut state);
        answer(&mut state, "claude", &[entry("claude", "a", 1)]);
        assert_eq!(state.session_import.job(&session), None);
    }

    #[test]
    fn another_daemon_starts_empty_and_takes_no_late_answer() {
        let (mut state, _sent) = connected(&["claude"]);
        follow(&mut state);
        let old = state.session_import.generation;
        answer(&mut state, "claude", &[entry("claude", "a", 1)]);
        state.clear_host_state();
        assert!(state.session_import.rows().is_empty());
        state.providers = vec![ProviderSnapshotEntry { provider: "claude".into(), ..Default::default() }];
        follow(&mut state);
        state.take_importable("claude", old, Ok(json!({ "entries": [entry("claude", "a", 1)] })));
        assert!(titles(&mut state).is_empty());
    }

    #[test]
    fn this_workspace_asks_for_its_folder_only() {
        let (mut state, mut sent) = connected(&["claude"]);
        let workspace = WorkspaceDescriptor {
            id: "w".into(),
            workspace_directory: Some("/work/app".into()),
            ..Default::default()
        };
        state.workspaces.insert("w".into(), workspace);
        state.selected_workspace_id = Some("w".into());
        follow(&mut state);
        answer(&mut state, "claude", &[entry("claude", "a", 1)]);
        asks(&mut sent);
        state.session_import.only_here = true;
        follow(&mut state);
        assert!(matches!(&asks(&mut sent)[..], [Ask::ImportableSessions { cwd: Some(cwd), .. }] if cwd == "/work/app"));
        assert!(titles(&mut state).is_empty(), "sessions of other folders do not stay");
        let mut elsewhere = entry("claude", "b", 1);
        elsewhere["cwd"] = json!("/work/other");
        answer(&mut state, "claude", &[entry("claude", "a", 2), elsewhere]);
        state.import_sessions(state.session_import.rows().to_vec());
        for expected in [Some("w".to_owned()), None] {
            let asked = asks(&mut sent);
            let [Ask::ImportSession { key, workspace_id, .. }] = &asked[..] else { panic!("{asked:?}") };
            assert_eq!(*workspace_id, expected);
            state.take_import(key, made(key));
        }
    }

    #[test]
    fn hides_antigravity_swarm_workers_from_import_list() {
        let (mut state, _) = connected(&["antigravity"]);
        follow(&mut state);
        let mut worktree_worker = entry("antigravity", "wt-1", 10);
        worktree_worker["cwd"] = json!("/home/user/.gemini/antigravity-cli/worktrees/abc/swarm-fixer-1234");
        let mut marker_worker = entry("antigravity", "mk-1", 9);
        marker_worker["firstPromptPreview"] = json!("<swarm_worker>You own parser.rs</swarm_worker>");
        let coordinator = entry("antigravity", "coord-1", 8);
        answer(&mut state, "antigravity", &[worktree_worker, marker_worker, coordinator]);
        assert_eq!(titles(&mut state), ["Session coord-1"]);
    }
}
