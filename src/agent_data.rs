//! Read-only inventory of agent sessions, memories and other files by project in folders such as
//! `~/.claude` and `~/.codex`.

use crate::display::single_line_summary;
use crate::folder_sizes::Measured;
use crate::perf;
use crate::places::{self, Places};
#[cfg(not(target_arch = "wasm32"))]
use crate::scratch::History;
use crate::scratch::{encode_claude_cwd, own_use, size_of, spread, unix_secs};
use crate::session::{state_dir, write_private};
use crate::sidebar_tree::normalize_folder_path;
use crate::state::{AppState, ConnectionState};
use crossbeam_channel::{Receiver, Sender, TryRecvError};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::fs::{File, Metadata};
use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use crate::time::{Duration, Instant};

const INDEX_FILE: &str = "agent-data.json";
/// Raised when more is taken from files, so that they are read again.
const RULES: u32 = 1;
/// Rescan interval while the tab is visible.
const INTERVAL: Duration = Duration::from_secs(60);
/// How often a run shows what it has so far.
const REPORT: Duration = Duration::from_secs(1);
/// Checkpoint interval during a scan.
const SAVE: Duration = Duration::from_secs(10);
/// Smaller items other than sessions and memories share one row.
const NAMED_FROM: u64 = 10 << 20;
/// How many deleted folders in one folder share a group.
const FOLD_FROM: usize = 10;
/// How much of the start of a transcript is read, and how much when that has no folder.
const HEAD: usize = 64 << 10;
const LONG_HEAD: usize = 1 << 20;
const TAIL: usize = 64 << 10;
const TITLE_CHARS: usize = 160;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    Session,
    Memory,
    /// Databases, caches, logs and whatever else is in the folder of a provider.
    Other,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub kind: Kind,
    pub provider: &'static str,
    pub path: String,
    pub title: String,
    /// What a memory says about itself.
    pub detail: String,
    /// Where a session ran, or the project a memory is about.
    pub folder: Option<String>,
    /// Whether that folder no longer exists.
    pub gone: bool,
    /// Unix seconds.
    pub modified: i64,
    /// `None` if unmeasured or stored in a shared database.
    pub bytes: Option<u64>,
    pub archived: bool,
    /// How many subagents are counted in.
    pub subagents: usize,
    /// The agent on the server whose session it is.
    pub agent: Option<String>,
    /// The id that the provider gave a session. For [`Kind::Other`] the folder of the provider.
    pub id: String,
    /// The folder of Claude Code that it is in, which is named after where the session ran.
    encoded: Option<String>,
    /// What its files take, without `dirs`.
    files: Option<u64>,
    dirs: Vec<String>,
    /// Whether the title and the folder are in the file itself.
    is_text: bool,
}

impl Item {
    fn new(kind: Kind, provider: &'static str, id: &str, path: &Path) -> Self {
        Self {
            kind,
            provider,
            path: path.to_string_lossy().into_owned(),
            title: String::new(),
            detail: String::new(),
            folder: None,
            gone: false,
            modified: 0,
            bytes: None,
            archived: false,
            subagents: 0,
            agent: None,
            id: id.to_owned(),
            encoded: None,
            files: None,
            dirs: Vec::new(),
            is_text: false,
        }
    }
}

/// Whom items are from.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Owner {
    /// Project folder, or Claude Code's encoded name if only that is known.
    Project(String),
    /// Kept by a provider for all projects.
    Provider(&'static str),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    pub owner: Owner,
    pub gone: bool,
    /// Positions in the listing: sessions, then memories, then the rest, the largest first.
    pub items: Vec<usize>,
    pub bytes: u64,
}

/// Current scan phase and remaining count.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Progress {
    #[default]
    Idle,
    Listing,
    Reading(usize),
    Measuring(usize),
}

#[derive(Clone, Debug, Default)]
pub struct Listing {
    pub items: Vec<Item>,
    /// The largest first.
    pub groups: Vec<Group>,
    /// What each provider takes, the most first.
    pub totals: Vec<(&'static str, u64)>,
    pub progress: Progress,
    pub scan_failed: bool,
    pub history_issue: Option<&'static str>,
    pub unavailable_sessions: Vec<&'static str>,
}

struct Run {
    listings: Receiver<Listing>,
    stop: Arc<AtomicBool>,
}

#[derive(Default)]
pub struct AgentData {
    latest: Option<Listing>,
    /// Counts the listings.
    pub revision: u64,
    run: Option<Run>,
    ended: Option<Instant>,
    server: Option<String>,
    /// Held by the run.
    index: Arc<Mutex<Index>>,
}

impl AgentData {
    /// `None` before the first look.
    pub fn listing(&self) -> Option<&Listing> {
        self.latest.as_ref()
    }

    /// Takes the newest listing, and starts a run when the last one is old. Call it on every frame
    /// that shows the listing, and [`Self::stop`] on others.
    pub fn update(&mut self, state: &AppState, ctx: &egui::Context) {
        let server = match &state.connection {
            ConnectionState::Connected(info) => Some(info.server_id.as_str()),
            _ => None,
        };
        if self.server.as_deref() != server {
            self.reset_host();
            self.server = server.map(str::to_owned);
        }
        if let Some(run) = &self.run {
            loop {
                match run.listings.try_recv() {
                    Ok(listing) => {
                        self.latest = Some(listing);
                        self.revision += 1;
                    }
                    Err(TryRecvError::Empty) => return,
                    Err(TryRecvError::Disconnected) => break,
                }
            }
            let stopped = run.stop.load(Ordering::Relaxed);
            self.run = None;
            self.ended = (!stopped).then(Instant::now);
        }
        if let Some(rest) = self.ended.and_then(|at| INTERVAL.checked_sub(at.elapsed())) {
            ctx.request_repaint_after(rest);
            return;
        }
        let (tx, listings) = crossbeam_channel::bounded(1);
        let stop = Arc::new(AtomicBool::new(false));
        let worker = Worker {
            tx,
            untaken: listings.clone(),
            stop: Arc::clone(&stop),
            ctx: ctx.clone(),
            homes: homes(),
            is_first: self.latest.is_none(),
        };
        let places = places::places(state);
        let server = self.server.clone();
        let (index, ctx) = (Arc::clone(&self.index), ctx.clone());
        let spawned = std::thread::Builder::new().name("hexu-agent-data".into()).spawn(move || {
            let mut index = index.lock().unwrap_or_else(PoisonError::into_inner);
            if worker.stopped() {
                drop(worker);
                ctx.request_repaint();
                return;
            }
            if index.rules != RULES {
                *index = Index::load();
            }
            if !worker.is_first {
                perf::make_thread_idle();
            }
            let known = Known::load(places, server.as_deref());
            if worker.run(&mut index, &known) {
                index.save();
            }
            drop(worker);
            // The end of a run is noticed on a frame.
            ctx.request_repaint();
        });
        match spawned {
            Ok(_) => self.run = Some(Run { listings, stop }),
            Err(error) => {
                log::warn!("cannot list the data of agents: {error}");
                let listing = self.latest.get_or_insert_with(Listing::default);
                listing.scan_failed = true;
                listing.progress = Progress::Idle;
                self.revision += 1;
                self.ended = Some(Instant::now());
            }
        }
    }

    pub fn stop(&mut self) {
        if let Some(run) = &self.run {
            run.stop.store(true, Ordering::Relaxed);
        }
    }

    pub fn reset_host(&mut self) {
        self.stop();
        self.run = None;
        self.latest = None;
        self.ended = None;
        self.server = None;
        self.revision += 1;
    }

    #[cfg(test)]
    pub fn set(&mut self, items: Vec<Item>, known: &Known) {
        self.latest = Some(arrange(&items, &Index::default(), known, &mut Folders::default()));
        self.revision += 1;
    }
}

/// Extracted file metadata and its file version.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct About {
    bytes: u64,
    modified: i64,
    folder: Option<String>,
    title: String,
    detail: String,
}

/// What earlier runs found out. Titles can quote prompts, so the file is private.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Index {
    rules: u32,
    abouts: HashMap<String, About>,
    sizes: HashMap<String, Measured>,
}

impl Index {
    fn load() -> Self {
        let text = state_dir().and_then(|dir| std::fs::read(dir.join(INDEX_FILE)).ok());
        let index = text.and_then(|text| serde_json::from_slice::<Self>(&text).ok());
        let empty = || Self { rules: RULES, ..Self::default() };
        index.filter(|index| index.rules == RULES).unwrap_or_else(empty)
    }

    fn save(&self) {
        if cfg!(test) {
            return; // It would replace what the app of this user has saved.
        }
        let (Some(dir), Ok(text)) = (state_dir(), serde_json::to_vec(self)) else {
            return;
        };
        if let Err(error) = write_private(&dir, INDEX_FILE, &text) {
            log::warn!("cannot save what is known about the data of agents: {error}");
        }
    }

    /// Prunes entries for deleted files/folders.
    fn keep_only(&mut self, items: &[Item]) {
        let files: HashSet<&str> = items.iter().map(|item| item.path.as_str()).collect();
        let dirs: HashSet<&str> = items.iter().flat_map(|i| &i.dirs).map(String::as_str).collect();
        self.abouts.retain(|path, _| files.contains(path.as_str()));
        self.sizes.retain(|path, _| dirs.contains(path.as_str()));
    }
}

/// What the server knows about sessions and folders.
#[derive(Debug, Default)]
pub struct Known {
    /// Folders with the folder of their project.
    pub projects: Places,
    /// The agent of a session, and its title.
    pub agents: HashMap<String, (String, String)>,
    pub history_issue: Option<&'static str>,
}

fn uuid_in(text: &str) -> Option<&str> {
    let is_uuid = |id: &&str| {
        id.bytes().enumerate().all(|(at, byte)| match at {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
    };
    (0..text.len()).filter_map(|at| text.get(at..at + 36)).find(is_uuid)
}

/// The id of a session in the handle that the server keeps. Plugins wrap theirs in JSON, and some
/// providers go by the path of the transcript.
pub(crate) fn session_id(handle: &str) -> Option<String> {
    if let Some(json) = handle.strip_prefix("plugin:") {
        let handle: Value = serde_json::from_str(json).ok()?;
        let ids = ["sessionId", "conversationId", "threadId"];
        let id = ids.iter().find_map(|key| handle["data"][key].as_str())?;
        return Some(id.to_owned());
    }
    let id = if handle.contains('/') { uuid_in(handle)? } else { handle };
    Some(id.to_owned())
}

impl Known {
    pub(crate) fn load(places: Places, server: Option<&str>) -> Self {
        let mut known = Self { projects: places::with_worktrees(places), ..Self::default() };
        #[cfg(not(target_arch = "wasm32"))]
        if server.is_some() {
            known.history_issue = History::open(server)
                .and_then(|history| {
                    known.read(&history).map_err(|_| "The daemon’s history could not be read.")
                })
                .err();
        }
        #[cfg(target_arch = "wasm32")]
        let _ = server;
        if let Some(home) = places::paseo_home() {
            known.adopt_siblings(&home.join("worktrees"));
        }
        known
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn read(&mut self, history: &History) -> rusqlite::Result<()> {
        let tx = history.db.unchecked_transaction()?;
        // Removed worktrees remain in the registry.
        {
            let mut query = tx.prepare(
                "SELECT cwd, json_extract(record, '$.worktreeRoot'), json_extract(record, '$.mainRepoRoot')
                 FROM paseo_workspaces WHERE json_extract(record, '$.mainRepoRoot') <> ''",
            )?;
            let mut rows = query.query([])?;
            while let Some(row) = rows.next()? {
                let main = normalize_folder_path(row.get_ref(2)?.as_str()?);
                let project = self.projects.get(&main).cloned().unwrap_or(main);
                for col in [0usize, 1] {
                    if let Ok(folder) = row.get_ref(col)?.as_str() {
                        let folder = normalize_folder_path(folder);
                        self.projects.entry(folder).or_insert_with(|| project.clone());
                    }
                }
            }
        }
        {
            let mut query = tx.prepare(
                "SELECT handle, agent_id, coalesce(json_extract(record, '$.title'), '')
                 FROM paseo_sessions ORDER BY previous",
            )?;
            let mut rows = query.query([])?;
            while let Some(row) = rows.next()? {
                if let Some(session) = session_id(row.get_ref(0)?.as_str()?) {
                    self.agents.entry(session).or_insert((row.get(1)?, row.get(2)?));
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// The server keeps the worktrees of a project in one folder, so one that is known tells whose the
    /// others there were.
    fn adopt_siblings(&mut self, worktrees: &Path) {
        let shared = self.projects.iter().filter_map(|(folder, project)| {
            let shared = Path::new(folder).parent()?;
            let is_shared = shared.parent() == Some(worktrees);
            Some((shared.to_str().filter(|_| is_shared)?.to_owned(), project.clone()))
        });
        for (folder, project) in shared.collect::<Vec<_>>() {
            self.projects.entry(folder).or_insert(project);
        }
    }
}

pub(crate) fn project_of<'a>(projects: &'a Places, folder: &str) -> Option<&'a str> {
    let mut above = Path::new(folder).ancestors().filter_map(Path::to_str);
    let project = above.find_map(|above| projects.get(above)).map(String::as_str);
    let is_temporary = ["/tmp/", "/private/tmp/"].iter().any(|tmp| folder.starts_with(tmp));
    project.or_else(|| is_temporary.then_some("/tmp"))
}

/// Where the folders are that sessions were in.
#[derive(Debug, Default)]
struct Folders {
    /// Canonical paths (`None` if deleted).
    real: HashMap<String, Option<String>>,
    /// Encoded project names before and after moves. Claude Code finds sessions via a symlink under the new
    /// name.
    renamed: Vec<(String, String)>,
    /// The old and new paths of folders that were moved.
    moved: HashMap<String, String>,
}

impl Folders {
    fn real(&mut self, folder: &str) -> Option<&str> {
        let real = self.real.entry(folder.to_owned()).or_insert_with_key(|folder| {
            let real = Path::new(folder).is_absolute().then(|| Path::new(folder).canonicalize().ok());
            let real = real.flatten()?.to_str().map(normalize_folder_path)?;
            Some(if real.is_empty() { "/".to_owned() } else { real })
        });
        real.as_deref()
    }

    /// Current folder path, or its expected path if deleted.
    fn locate(&mut self, folder: &str) -> String {
        for above in Path::new(folder).ancestors().filter_map(Path::to_str) {
            let moved = self.moved.get(above).cloned();
            if let Some(base) = moved.or_else(|| self.real(above).map(str::to_owned)) {
                let below = folder[above.len()..].trim_start_matches(['/', '\\']);
                return if below.is_empty() { base } else { format!("{}/{below}", base.trim_end_matches('/')) };
            }
        }
        folder.to_owned()
    }

    /// Nearest existing ancestor of a deleted folder and the missing path suffix.
    fn remains_of<'a>(&mut self, folder: &'a str) -> Option<(&'a str, &'a str)> {
        let mut missing = Path::new(folder);
        loop {
            let above = missing.parent()?;
            if self.real(above.to_str()?).is_some() {
                // Nothing is left of a path from another computer.
                above.parent()?;
                return Some((above.to_str()?, missing.to_str()?));
            }
            missing = above;
        }
    }
}

pub(crate) type Homes = Vec<(&'static str, PathBuf)>;

/// The folders in a home folder that providers keep their data in, whether they exist or not.
fn homes_in(home: &Path) -> Homes {
    let folders = [
        ("claude", ".claude"),
        ("codex", ".codex"),
        ("antigravity", ".gemini/antigravity"),
        ("antigravity", ".gemini/antigravity-cli"),
        ("gemini", ".gemini"),
        ("grok", ".grok"),
        ("cursor", ".cursor"),
        ("copilot", ".copilot"),
        ("pi", ".pi"),
        ("omp", ".omp"),
        ("kimi", ".kimi-code"),
        ("kiro", ".kiro"),
        ("qwen", ".qwen"),
        ("microagent", ".microagent"),
    ];
    folders.map(|(provider, folder)| (provider, home.join(folder))).into()
}

/// The accounts that the plugin for subscriptions knows.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Accounts {
    accounts: Vec<Account>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Account {
    family: String,
    home: Option<PathBuf>,
}

/// Each subscription account gets a home or data folder, depending on the provider, with links to shared
/// files.
fn homes_of_accounts(paseo: &Path) -> Homes {
    let mut homes = Vec::new();
    for folder_name in ["subscriptions", "paseo-subscriptions"] {
        let plugin = paseo.join(folder_name);
        let accounts = plugin.join("data/homes");
        let has_dir = plugin.exists();
        if !has_dir && folder_name == "paseo-subscriptions" {
            continue;
        }
        for (name, account, ..) in entries_of(&accounts) {
            let inside = homes_in(&account);
            let provider = name.rsplit_once('-').map_or(&*name, |(provider, _)| provider);
            let known = inside.iter().find(|(known, _)| *known == provider);
            let provider = known.map_or("paseo", |(known, _)| *known);
            homes.extend(inside);
            homes.push((provider, account));
        }
        // Those of Claude Code are elsewhere.
        let state = std::fs::read(plugin.join("data/state.json")).unwrap_or_default();
        let state: Accounts = serde_json::from_slice(&state).unwrap_or_default();
        for Account { family, home } in state.accounts {
            let provider = ["claude", "codex"].into_iter().find(|provider| *provider == family);
            let home = home.filter(|home| home.is_absolute() && !home.starts_with(&accounts));
            homes.extend(provider.zip(home));
        }
        if has_dir {
            homes.extend([plugin.join("data"), accounts, plugin].map(|folder| ("paseo", folder)));
        }
    }
    homes
}

pub(crate) fn homes() -> Homes {
    let home = std::env::home_dir().unwrap_or_default();
    let set = |name: &str| std::env::var_os(name).map(PathBuf::from).filter(|p| p.is_absolute());
    let data = crate::host::folder("XDG_DATA_HOME").unwrap_or_else(|| home.join(".local/share"));
    let mut homes = homes_in(&home);
    homes.extend(["opencode", "amp", "goose"].map(|provider| (provider, data.join(provider))));
    let moved = [
        ("claude", "CLAUDE_CONFIG_DIR"),
        ("codex", "CODEX_HOME"),
        ("microagent", "MICROAGENT_SESSION_DIR"),
    ];
    homes.extend(moved.iter().filter_map(|(provider, name)| Some((*provider, set(name)?))));
    if let Some(paseo) = places::paseo_home() {
        // A provider with another account has a folder of its own.
        let config = std::fs::read(paseo.join("config.json")).unwrap_or_default();
        let config: Value = serde_json::from_slice(&config).unwrap_or_default();
        for provider in config["agents"]["providers"].as_object().into_iter().flat_map(|p| p.values()) {
            homes.extend(moved.iter().filter_map(|(id, name)| {
                Some((*id, PathBuf::from(provider["env"][name].as_str()?)))
            }));
        }
        homes.extend(homes_of_accounts(&paseo));
        homes.push(("paseo", paseo));
    }
    homes
}

/// User-owned directory entries and their individual disk usage.
fn entries_of(dir: &Path) -> Vec<(String, PathBuf, Metadata, u64)> {
    let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
    let own = entries.filter_map(|entry| {
        let meta = entry.metadata().ok()?;
        let (bytes, _) = own_use(&meta)?;
        Some((entry.file_name().into_string().ok()?, entry.path(), meta, bytes))
    });
    own.collect()
}

fn modified(meta: &Metadata) -> i64 {
    unix_secs(meta.modified()).unwrap_or_default()
}

/// The folder in a `file:` address or an escaped name.
pub(crate) fn unescape(text: &str) -> String {
    let text = text.strip_prefix("file://").unwrap_or(text).as_bytes();
    let (mut out, mut at) = (Vec::with_capacity(text.len()), 0);
    while at < text.len() {
        let code = text.get(at + 1..at + 3).filter(|_| text[at] == b'%');
        let code = code.and_then(|code| u8::from_str_radix(std::str::from_utf8(code).ok()?, 16).ok());
        out.push(code.unwrap_or(text[at]));
        at += if code.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// What the database of a provider says about a session.
#[derive(Debug, Default)]
struct Row {
    title: String,
    folder: Option<String>,
    parent: Option<String>,
}

type Rows = HashMap<String, Row>;

/// Reads id, title, folder and parent of sessions with the first of `queries` that the database
/// knows. Their layout differs between versions.
#[cfg(target_arch = "wasm32")]
fn read_rows(
    _file: &Path,
    _queries: &[&str],
    _folder: impl Fn(String) -> Option<String>,
) -> Option<Rows> {
    Some(Rows::new())
}

#[cfg(not(target_arch = "wasm32"))]
fn read_rows(
    file: &Path,
    queries: &[&str],
    folder: impl Fn(String) -> Option<String>,
) -> Option<Rows> {
    let read = |query: &&str| -> rusqlite::Result<Rows> {
        let db = History::connect(file)?;
        let mut query = db.prepare(query)?;
        let mut rows = query.query([])?;
        let mut found = Rows::new();
        while let Some(row) = rows.next()? {
            let text = |at: usize| row.get::<_, Option<String>>(at).map(Option::unwrap_or_default);
            let known = Row {
                title: single_line_summary(&text(1)?, TITLE_CHARS),
                folder: folder(text(2)?).filter(|folder| !folder.is_empty()),
                parent: Some(text(3)?).filter(|parent| !parent.is_empty()),
            };
            found.insert(text(0)?, known);
        }
        Ok(found)
    };
    match file.metadata() {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Some(Rows::new()),
        Ok(meta) if meta.is_file() => {}
        _ => return None,
    }
    queries.iter().find_map(|query| read(query).ok())
}

/// A session, or a part of one that a subagent left.
struct Part {
    id: String,
    path: PathBuf,
    files: Option<u64>,
    dirs: Vec<String>,
    modified: i64,
    archived: bool,
    is_text: bool,
}

/// Reads `cwd` (expanding a leading `~`) and `model` from the first line of a Microagent session log.
fn read_microagent_session_head(
    path: &Path,
    home_root: Option<&Path>,
) -> (Option<String>, Option<String>) {
    #[derive(Default, Deserialize)]
    #[serde(default)]
    struct Head {
        cwd: String,
        model: String,
    }
    let Ok(file) = std::fs::File::open(path) else {
        return (None, None);
    };
    let mut buf = Vec::with_capacity(512);
    use std::io::{BufRead as _, Read as _};
    let mut reader = std::io::BufReader::new(file.take(8 * 1024));
    if reader.read_until(b'\n', &mut buf).is_err() || buf.is_empty() {
        return (None, None);
    }
    let Ok(head) = serde_json::from_slice::<Head>(&buf) else {
        return (None, None);
    };
    #[cfg(not(target_arch = "wasm32"))]
    let folder = (!head.cwd.is_empty()).then(|| {
        crate::statistics::readers::expand_tilde(&head.cwd, home_root).into_owned()
    });
    #[cfg(target_arch = "wasm32")]
    let folder = {
        let _ = home_root;
        (!head.cwd.is_empty()).then_some(head.cwd)
    };
    let model = (!head.model.is_empty()).then_some(head.model);
    (folder, model)
}

/// Goes through the folders of providers.
struct Collector<'a> {
    homes: &'a [(&'static str, PathBuf)],
    items: Vec<Item>,
    unavailable_sessions: Vec<&'static str>,
    /// Accounts can share a folder through links.
    seen: HashSet<PathBuf>,
    /// See [`Folders::renamed`].
    renamed: Vec<(String, String)>,
}

impl<'a> Collector<'a> {
    fn new(homes: &'a [(&'static str, PathBuf)]) -> Self {
        Self {
            homes,
            items: Vec::new(),
            unavailable_sessions: Vec::new(),
            seen: HashSet::new(),
            renamed: Vec::new(),
        }
    }

    fn session_rows(
        &mut self,
        provider: &'static str,
        file: &Path,
        queries: &[&str],
        folder: impl Fn(String) -> Option<String>,
    ) -> Rows {
        read_rows(file, queries, folder).unwrap_or_else(|| {
            if !self.unavailable_sessions.contains(&provider) {
                self.unavailable_sessions.push(provider);
            }
            Rows::new()
        })
    }

    /// Lazily canonicalized `dir`.
    fn enter(&mut self, dir: &Path) -> Option<PathBuf> {
        let dir = dir.canonicalize().ok().filter(|dir| dir.is_dir())?;
        self.seen.insert(dir.clone()).then_some(dir)
    }

    fn collect(&mut self, provider: &'static str, home: &Path) {
        let taken: &[&str] = match provider {
            "claude" => {
                self.claude(home);
                &["projects"]
            }
            "codex" => {
                self.codex(home);
                &["sessions", "archived_sessions", "memories"]
            }
            "antigravity" => {
                self.antigravity(home);
                &["conversations", "brain", "knowledge"]
            }
            "grok" => {
                self.grok(home);
                &["sessions", "memory-v2"]
            }
            "opencode" => {
                self.opencode(home);
                &[]
            }
            "microagent" => {
                if self.microagent(home) {
                    return;
                }
                &["sessions", "memory"]
            }
            _ => &[],
        };
        self.rest(provider, home, taken);
    }

    /// Everything but `taken`. Links lead to what is counted elsewhere, and worktrees are in the
    /// sizes of their projects.
    fn rest(&mut self, provider: &'static str, home: &Path, taken: &[&str]) {
        let Some(home) = self.enter(home) else {
            return;
        };
        let id = home.to_string_lossy().into_owned();
        let mut files: HashMap<String, Item> = HashMap::new();
        for (name, path, meta, bytes) in entries_of(&home) {
            let is_home = || self.homes.iter().any(|(_, home)| *home == path);
            if meta.is_symlink() || taken.contains(&&*name) || name == "worktrees" || is_home() {
                continue;
            }
            // SQLite keeps parts of a database in files beside it.
            let ends = ["-wal", "-shm", "-journal"];
            let whole = ends.iter().find_map(|end| name.strip_suffix(end)).unwrap_or(&name);
            let item = files.entry(whole.to_owned()).or_insert_with(|| {
                let title = whole.to_owned();
                Item { title, ..Item::new(Kind::Other, provider, &id, &home.join(whole)) }
            });
            item.modified = item.modified.max(modified(&meta));
            if meta.is_dir() {
                item.dirs.push(path.to_string_lossy().into_owned());
            } else {
                item.files = Some(item.files.unwrap_or(0) + bytes);
            }
        }
        self.items.extend(files.into_values());
    }

    fn add_sessions(&mut self, provider: &'static str, rows: &Rows, parts: Vec<Part>) {
        let root_of = |id: &str| {
            let mut root = id.to_owned();
            // Bounded, since nothing keeps a database from having a loop.
            for _ in 0..32 {
                match rows.get(&root).and_then(|row| row.parent.as_ref()) {
                    Some(parent) => root.clone_from(parent),
                    None => break,
                }
            }
            root
        };
        let mut sessions: HashMap<String, Item> = HashMap::new();
        for part in parts {
            let root = root_of(&part.id);
            let item = sessions.entry(root).or_insert_with_key(|root| {
                let mut item = Item::new(Kind::Session, provider, root, &part.path);
                if let Some(row) = rows.get(root) {
                    (item.title, item.folder) = (row.title.clone(), row.folder.clone());
                }
                item.archived = part.archived;
                item
            });
            if item.id == part.id {
                item.path = part.path.to_string_lossy().into_owned();
                (item.archived, item.is_text) = (part.archived, part.is_text);
            } else {
                item.subagents += 1;
            }
            if let Some(files) = part.files {
                item.files = Some(item.files.unwrap_or(0) + files);
            }
            item.dirs.extend(part.dirs);
            item.modified = item.modified.max(part.modified);
        }
        self.items.extend(sessions.into_values());
    }

    /// `projects/<encoded folder>` holds `<session>.jsonl`, what belongs to it in `<session>/`, and
    /// `memory/`.
    fn claude(&mut self, home: &Path) {
        let Some(projects) = self.enter(&home.join("projects")) else {
            return;
        };
        for (encoded, project, meta, _) in entries_of(&projects) {
            if meta.is_symlink()
                && let Ok(old) = std::fs::read_link(&project)
                && let Some(old) = old.file_name().and_then(|name| name.to_str())
            {
                self.renamed.push((old.to_owned(), encoded));
                continue;
            }
            if !meta.is_dir() {
                continue;
            }
            let mut sessions: HashMap<String, Item> = HashMap::new();
            for (name, path, meta, bytes) in entries_of(&project) {
                if name == "memory" && meta.is_dir() {
                    self.memories("claude", &path, Some(&encoded));
                    continue;
                }
                let id = name.strip_suffix(".jsonl").unwrap_or(&name);
                if !meta.is_dir() && id == name {
                    continue;
                }
                let item = sessions.entry(id.to_owned()).or_insert_with_key(|id| Item {
                    encoded: Some(encoded.clone()),
                    ..Item::new(Kind::Session, "claude", id, &path)
                });
                item.modified = item.modified.max(modified(&meta));
                if meta.is_dir() {
                    let subagents_dir = path.join("subagents");
                    if subagents_dir.is_dir() {
                        item.subagents += entries_of(&subagents_dir)
                            .into_iter()
                            .filter(|(sub_name, _, sub_meta, _)| {
                                sub_meta.is_file() && sub_name.ends_with(".jsonl")
                            })
                            .count();
                    }
                    item.dirs.push(path.to_string_lossy().into_owned());
                } else {
                    item.path = path.to_string_lossy().into_owned();
                    (item.files, item.is_text) = (Some(bytes), true);
                }
            }
            self.items.extend(sessions.into_values());
        }
    }

    /// One item for each file or folder in a folder of memories.
    fn memories(&mut self, provider: &'static str, dir: &Path, encoded: Option<&str>) {
        let Some(dir) = self.enter(dir) else {
            return;
        };
        for (name, path, meta, bytes) in entries_of(&dir) {
            let mut item = Item::new(Kind::Memory, provider, &name, &path);
            item.encoded = encoded.map(str::to_owned);
            item.modified = modified(&meta);
            item.is_text = name.ends_with(".md");
            item.title = name;
            if meta.is_dir() {
                item.dirs.push(item.path.clone());
            } else {
                item.files = Some(bytes);
            }
            self.items.push(item);
        }
    }

    /// `sessions/<year>/<month>/<day>/rollout-<time>-<thread>.jsonl`, later moved to
    /// `archived_sessions/`. Either can be compressed. The database has the titles.
    fn codex(&mut self, home: &Path) {
        let mut parts = Vec::new();
        for (name, archived) in [("sessions", false), ("archived_sessions", true)] {
            let mut left: Vec<PathBuf> = self.enter(&home.join(name)).into_iter().collect();
            while let Some(dir) = left.pop() {
                for (name, path, meta, bytes) in entries_of(&dir) {
                    if meta.is_dir() {
                        left.push(path);
                    } else if let Some((stem, ending)) = name.split_once(".jsonl") {
                        parts.push(Part {
                            id: uuid_in(stem).unwrap_or(stem).to_owned(),
                            files: Some(bytes),
                            dirs: Vec::new(),
                            modified: modified(&meta),
                            archived,
                            is_text: ending.is_empty(),
                            path,
                        });
                    }
                }
            }
        }
        if !parts.is_empty() {
            let version = |name: &str| {
                name.strip_prefix("state_")?.strip_suffix(".sqlite")?.parse::<u32>().ok()
            };
            let names = entries_of(home).into_iter().map(|(name, ..)| name);
            let newest = names
                .filter_map(|name| version(&name).map(|version| (version, name)))
                .max_by_key(|(version, _)| *version);
            let queries = [
                "SELECT id, substr(coalesce(nullif(name, ''), nullif(title, ''), first_user_message), 1, 400),
                        cwd,
                        coalesce(
                            nullif(parent_thread_id, ''),
                            nullif(attached_thread_parent_id, ''),
                            CASE WHEN source LIKE '{\"subagent\":%'
                                THEN nullif(json_extract(source, '$.subagent.thread_spawn.parent_thread_id'), '')
                            END
                        )
                 FROM threads LEFT JOIN thread_spawn_edges ON child_thread_id = id",
                "SELECT id, substr(coalesce(nullif(name, ''), nullif(title, ''), first_user_message), 1, 400),
                        cwd, parent_thread_id
                 FROM threads LEFT JOIN thread_spawn_edges ON child_thread_id = id",
                "SELECT id, substr(title, 1, 400), cwd,
                        CASE WHEN source LIKE '{\"subagent\":%'
                            THEN nullif(json_extract(source, '$.subagent.thread_spawn.parent_thread_id'), '')
                        END
                 FROM threads",
                "SELECT id, substr(title, 1, 400), cwd, NULL FROM threads",
            ];
            let mut rows = newest.map_or_else(Rows::new, |(_, name)| {
                self.session_rows("codex", &home.join(name), &queries, Some)
            });
            // Subagents without a thread_spawn_edges row (such as Codex guardian/review subagents)
            // still record their parent session_id in the first session_meta line of the rollout.
            for part in &parts {
                if !part.is_text
                    || rows.get(&part.id).and_then(|row| row.parent.as_deref()).is_some()
                {
                    continue;
                }
                if let Some(parent) = codex_rollout_subagent_parent(&part.path, &part.id) {
                    rows.entry(part.id.clone()).or_default().parent = Some(parent);
                }
            }
            self.add_sessions("codex", &rows, parts);
        }
        self.memories("codex", &home.join("memories"), None);
    }

    /// `conversations/<id>.db`, and what belongs to it in `brain/<id>/`.
    fn antigravity(&mut self, home: &Path) {
        let mut parts: HashMap<String, Part> = HashMap::new();
        for name in ["conversations", "brain"] {
            let Some(dir) = self.enter(&home.join(name)) else { continue };
            for (name, path, meta, bytes) in entries_of(&dir) {
                let Some(id) = uuid_in(&name) else { continue };
                let part = parts.entry(id.to_owned()).or_insert_with_key(|id| Part {
                    id: id.clone(),
                    path: path.clone(),
                    files: None,
                    dirs: Vec::new(),
                    modified: 0,
                    archived: false,
                    is_text: false,
                });
                part.modified = part.modified.max(modified(&meta));
                if meta.is_dir() {
                    part.dirs.push(path.to_string_lossy().into_owned());
                } else {
                    part.files = Some(part.files.unwrap_or(0) + bytes);
                    if name.ends_with(".db") {
                        part.path = path;
                    }
                }
            }
        }
        let folder = |uris: String| {
            let uris: Vec<String> = serde_json::from_str(&uris).ok()?;
            uris.first().map(|uri| unescape(uri))
        };
        let queries = [
            "SELECT cs.conversation_id, coalesce(nullif(cs.title, ''), cs.preview), cs.workspace_uris,
                    coalesce(
                        nullif(cs.parent_conversation_id, ''),
                        nullif(cs.spawner_conversation_id, ''),
                        nullif(cp.parent_id, '')
                    )
             FROM conversation_summaries cs
             LEFT JOIN conversation_parents cp ON cp.conversation_id = cs.conversation_id",
            "SELECT conversation_id, coalesce(nullif(title, ''), preview), workspace_uris,
                    coalesce(nullif(parent_conversation_id, ''), nullif(spawner_conversation_id, ''))
             FROM conversation_summaries",
            "SELECT conversation_id, coalesce(nullif(title, ''), preview), workspace_uris,
                    parent_conversation_id FROM conversation_summaries",
        ];
        let rows =
            self.session_rows("antigravity", &home.join("conversation_summaries.db"), &queries, folder);
        self.add_sessions("antigravity", &rows, parts.into_values().collect());
        self.memories("antigravity", &home.join("knowledge"), None);
    }

    /// `sessions/<escaped folder>/<session>/`, and memories for all projects and for each.
    fn grok(&mut self, home: &Path) {
        let id = home.canonicalize().unwrap_or_default().to_string_lossy().into_owned();
        // The memory folder uses the project basename.
        let mut named: HashMap<String, Option<String>> = HashMap::new();
        if let Some(sessions) = self.enter(&home.join("sessions")) {
            for (name, dir, meta, _) in entries_of(&sessions) {
                if !meta.is_dir() {
                    continue;
                }
                let folder = unescape(&name);
                let last = folder.rsplit('/').next().unwrap_or_default().to_lowercase();
                named.entry(last).and_modify(|known| *known = None).or_insert(Some(folder.clone()));
                for (name, path, meta, bytes) in entries_of(&dir) {
                    let mut item = if meta.is_dir() {
                        Item::new(Kind::Session, "grok", &name, &path)
                    } else {
                        let title = name;
                        Item { title, ..Item::new(Kind::Other, "grok", &id, &path) }
                    };
                    (item.folder, item.modified) = (Some(folder.clone()), modified(&meta));
                    if meta.is_dir() {
                        item.dirs.push(item.path.clone());
                    } else {
                        item.files = Some(bytes);
                    }
                    self.items.push(item);
                }
            }
        }
        let memory = home.join("memory-v2");
        self.memories("grok", &memory.join("global"), None);
        let Some(workspaces) = self.enter(&memory.join("workspaces")) else {
            return;
        };
        for (name, path, meta, _) in entries_of(&workspaces) {
            let last = name.rsplit_once('-').map_or(&*name, |(last, _)| last);
            let mut item = Item::new(Kind::Memory, "grok", &name, &path);
            item.folder = named.get(last).cloned().flatten();
            (item.modified, item.title) = (modified(&meta), name);
            item.dirs.push(item.path.clone());
            self.items.push(item);
        }
    }

    /// `sessions/<id>.jsonl` and `memory/<key>.md`. Returns true when `home` is a standalone
    /// `MICROAGENT_SESSION_DIR` rather than `.microagent`, so callers skip `rest()`.
    fn microagent(&mut self, home: &Path) -> bool {
        let is_default_home = home.file_name().and_then(|name| name.to_str()) == Some(".microagent");
        let sessions_dir = if is_default_home { home.join("sessions") } else { home.to_path_buf() };
        let home_root = if is_default_home {
            home.parent().map(Path::to_path_buf)
        } else {
            std::env::home_dir()
        };
        if let Some(sessions) = self.enter(&sessions_dir) {
            for (name, path, meta, bytes) in entries_of(&sessions) {
                if meta.is_dir() {
                    continue;
                }
                let Some(stem) = name.strip_suffix(".jsonl") else {
                    continue;
                };
                let (folder, model) = read_microagent_session_head(&path, home_root.as_deref());
                let mut item = Item::new(Kind::Session, "microagent", stem, &path);
                item.folder = folder;
                item.title = model.unwrap_or_default();
                item.files = Some(bytes);
                item.modified = modified(&meta);
                item.is_text = true;
                self.items.push(item);
            }
        }
        if is_default_home {
            self.memories("microagent", &home.join("memory"), None);
        }
        !is_default_home
    }

    /// Every session is in one database, so what each takes is not known.
    #[cfg(target_arch = "wasm32")]
    fn opencode(&mut self, _home: &Path) {}

    /// Every session is in one database, so what each takes is not known.
    #[cfg(not(target_arch = "wasm32"))]
    fn opencode(&mut self, home: &Path) {
        let file = home.join("opencode.db");
        let columns = "id, title, directory, parent_id";
        let queries = ["session_v2", "session"].map(|table| format!("SELECT {columns} FROM {table}"));
        let queries: Vec<&str> = queries.iter().map(String::as_str).collect();
        let rows = self.session_rows("opencode", &file, &queries, Some);
        let times = ["session_v2", "session"].map(|table| {
            format!("SELECT id, time_updated / 1000, time_archived IS NOT NULL FROM {table}")
        });
        let read = |query: &String| -> rusqlite::Result<HashMap<String, (i64, bool)>> {
            let db = History::connect(&file)?;
            let mut query = db.prepare(query)?;
            let rows = query.query_map([], |row| Ok((row.get(0)?, (row.get(1)?, row.get(2)?))))?;
            rows.collect()
        };
        let times = times.iter().filter(|_| !rows.is_empty()).find_map(|query| read(query).ok());
        let times = times.unwrap_or_default();
        let part = |id: &String| {
            let (modified, archived) = times.get(id).copied().unwrap_or_default();
            let (id, path, dirs) = (id.clone(), file.clone(), Vec::new());
            Part { id, path, files: None, dirs, modified, archived, is_text: false }
        };
        self.add_sessions("opencode", &rows, rows.keys().map(part).collect());
    }
}

/// Reads the parent session ID from a Codex subagent rollout's opening `session_meta` line.
/// Returns `None` for non-subagent sessions or when no distinct parent ID is recorded.
fn codex_rollout_subagent_parent(path: &Path, own_id: &str) -> Option<String> {
    let mut file = File::open(path).ok()?;
    let mut buf = [0u8; 8192];
    let n = file.read(&mut buf).ok()?;
    let first_line = buf[..n].split(|&b| b == b'\n').next()?;
    let line_str = std::str::from_utf8(first_line).ok()?;
    if !line_str.contains("\"subagent\"") {
        return None;
    }
    let record: Value = serde_json::from_str(line_str).ok()?;
    if record.get("type").and_then(Value::as_str) != Some("session_meta") {
        return None;
    }
    let payload = record.get("payload")?;
    let subagent = payload.get("source")?.get("subagent")?;
    let parent = payload
        .get("session_id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty() && *id != own_id)
        .or_else(|| {
            subagent
                .get("thread_spawn")
                .and_then(|ts| ts.get("parent_thread_id"))
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty() && *id != own_id)
        })?;
    Some(parent.to_owned())
}

/// Value of the first `"cwd"` key, including escaped quotes in strings.
fn folder_in(head: &str) -> Option<String> {
    const KEY: &str = "\"cwd\":";
    let value = &head[head.find(KEY)? + KEY.len()..];
    serde_json::Deserializer::from_str(value).into_iter::<String>().next()?.ok()
}

/// Latest Claude Code title, overridden by a user-chosen title.
fn title_in(tail: &str) -> Option<String> {
    let titles = [
        ("{\"type\":\"custom-title\"", "customTitle"),
        ("{\"type\":\"ai-title\"", "aiTitle"),
        ("{\"type\":\"summary\"", "summary"),
        ("{\"type\":\"last-prompt\"", "lastPrompt"),
    ];
    titles.iter().find_map(|(start, key)| {
        let line = tail.lines().rev().find(|line| line.starts_with(start))?;
        let line: Value = serde_json::from_str(line).ok()?;
        line[key].as_str().map(str::trim).filter(|title| !title.is_empty()).map(str::to_owned)
    })
}

/// The first thing that the user wrote. What starts with a tag is from the program.
fn prompt_in(head: &str) -> Option<String> {
    let lines = head.lines().filter(|line| line.contains("\"type\":\"user\""));
    lines.filter_map(|line| serde_json::from_str::<Value>(line).ok()).find_map(|line| {
        let content = &line["message"]["content"];
        let text = content.as_str().or_else(|| {
            content.as_array()?.iter().find_map(|part| part["text"].as_str())
        });
        text.map(str::trim).filter(|text| !text.is_empty() && !text.starts_with('<')).map(str::to_owned)
    })
}

/// The name and the description in the front matter of a memory, or its first line.
fn describe_memory(text: &str) -> (Option<String>, String) {
    let value = |line: &str, key: &str| {
        let value = line.strip_prefix(key)?.trim().trim_matches(['"', '\'']);
        (!value.is_empty()).then(|| value.to_owned())
    };
    if let Some((front, _)) = text.strip_prefix("---\n").and_then(|text| text.split_once("\n---")) {
        let find = |key: &str| front.lines().find_map(|line| value(line, key));
        return (find("name:"), find("description:").unwrap_or_default());
    }
    let first = text.lines().map(|line| line.trim_start_matches(['#', '>', '-', ' '])).find(|l| !l.is_empty());
    (None, first.unwrap_or_default().to_owned())
}

fn read_about(item: &Item) -> std::io::Result<About> {
    let mut file = File::open(&item.path)?;
    let mut read = |from: u64, most: usize| -> std::io::Result<String> {
        let mut bytes = Vec::new();
        file.seek(SeekFrom::Start(from))?;
        file.by_ref().take(most as u64).read_to_end(&mut bytes)?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    };
    let mut head = read(0, HEAD)?;
    let mut about = About::default();
    if item.kind == Kind::Memory {
        let (title, detail) = describe_memory(&head);
        about.title = title.unwrap_or_default();
        about.detail = single_line_summary(&detail, 2 * TITLE_CHARS);
        return Ok(about);
    }
    about.folder = folder_in(&head);
    if about.folder.is_none() && head.len() >= HEAD {
        head = read(0, LONG_HEAD)?;
        about.folder = folder_in(&head);
    }
    let end = std::fs::metadata(&item.path)?.len();
    let tail = read(end.saturating_sub(TAIL as u64), TAIL)?;
    let title = title_in(&tail).or_else(|| prompt_in(&head)).unwrap_or_default();
    about.title = single_line_summary(&title, TITLE_CHARS);
    Ok(about)
}

/// Completes the items with what is known about them, and sorts them into groups.
fn arrange(items: &[Item], index: &Index, known: &Known, folders: &mut Folders) -> Listing {
    let mut decoded: HashMap<String, String> = HashMap::new();
    for folder in known.projects.keys() {
        for folder in [folders.locate(folder), folder.clone()] {
            decoded.insert(encode_claude_cwd(&folder), folder);
        }
    }
    let mut rest: HashMap<&str, Item> = HashMap::new();
    let mut listed = Vec::with_capacity(items.len());
    for source in items {
        let sizes: Vec<_> = source.dirs.iter().filter_map(|dir| index.sizes.get(dir)).collect();
        let bytes = match (source.files, sizes.is_empty()) {
            (None, true) => None,
            (files, _) => Some(files.unwrap_or(0) + sizes.iter().map(|size| size.bytes).sum::<u64>()),
        };
        if source.kind == Kind::Other && bytes.is_none_or(|bytes| bytes < NAMED_FROM) {
            let Some(bytes) = bytes else { continue };
            let item = rest.entry(&source.id).or_insert_with(|| Item {
                title: "Other files".into(),
                ..Item::new(Kind::Other, source.provider, &source.id, Path::new(&source.id))
            });
            item.bytes = Some(item.bytes.unwrap_or(0) + bytes);
            item.modified = item.modified.max(source.modified);
            continue;
        }
        let mut item = Item { bytes, ..source.clone() };
        if let Some(about) = index.abouts.get(&item.path).filter(|_| item.is_text) {
            if !about.title.is_empty() && (item.title.is_empty() || item.kind == Kind::Memory) {
                item.title.clone_from(&about.title);
            }
            item.detail.clone_from(&about.detail);
            item.folder = item.folder.or_else(|| about.folder.clone());
        }
        if let Some((agent, title)) = known.agents.get(&item.id).filter(|_| item.kind == Kind::Session) {
            item.agent = Some(agent.clone());
            if !title.trim().is_empty() {
                item.title = single_line_summary(title, TITLE_CHARS);
            }
        }
        item.folder = item.folder.map(|folder| normalize_folder_path(&folder));
        if let Some(folder) = item.folder.as_ref().filter(|_| item.encoded.is_some()) {
            decoded.insert(encode_claude_cwd(folder), folder.clone());
        }
        listed.push(item);
    }
    listed.extend(rest.into_values().filter(|item| item.bytes != Some(0)));

    for (old, new) in &folders.renamed.clone() {
        let Some(new) = decoded.get(new).and_then(|new| folders.real(new)).map(str::to_owned) else {
            continue;
        };
        let old = decoded.entry(old.clone()).or_insert_with(|| new.clone());
        if folders.real(old).is_none() {
            folders.moved.insert(old.clone(), new);
        }
    }
    let projects = known.projects.iter();
    let projects: Places =
        projects.map(|(folder, project)| (folders.locate(folder), folders.locate(project))).collect();

    let mut missing: HashMap<String, HashSet<String>> = HashMap::new();
    for item in &mut listed {
        if let Some(encoded) = &item.encoded {
            // A session can continue elsewhere, but its files stay in the original folder.
            let folder = decoded.get(encoded).cloned().or(item.folder.take());
            item.folder = Some(folder.unwrap_or_else(|| encoded.clone()));
        }
        item.folder = item.folder.as_deref().map(|folder| folders.locate(folder));
        item.gone = item.folder.as_deref().is_some_and(|folder| folders.real(folder).is_none());
        if let Some(folder) = item.folder.as_deref().filter(|_| item.gone)
            && project_of(&projects, folder).is_none()
            && let Some((above, name)) = folders.remains_of(folder)
        {
            missing.entry(above.to_owned()).or_default().insert(name.to_owned());
        }
    }
    missing.retain(|_, names| names.len() >= FOLD_FROM);

    let mut groups: Vec<Group> = Vec::new();
    let mut by_owner: HashMap<Owner, usize> = HashMap::new();
    let mut totals: HashMap<&'static str, u64> = HashMap::new();
    for (at, item) in listed.iter().enumerate() {
        let owner = match item.folder.as_deref() {
            Some(folder) => Owner::Project(match project_of(&projects, folder) {
                Some(project) => project.to_owned(),
                None if item.gone => {
                    let above = folders.remains_of(folder).map(|(above, _)| above);
                    above.filter(|above| missing.contains_key(*above)).unwrap_or(folder).to_owned()
                }
                None => folder.to_owned(),
            }),
            None => Owner::Provider(item.provider),
        };
        let group = *by_owner.entry(owner.clone()).or_insert_with(|| {
            let gone = matches!(&owner, Owner::Project(folder) if folders.real(folder).is_none());
            groups.push(Group { owner, gone, items: Vec::new(), bytes: 0 });
            groups.len() - 1
        });
        let bytes = item.bytes.unwrap_or(0);
        groups[group].items.push(at);
        groups[group].bytes += bytes;
        *totals.entry(item.provider).or_default() += bytes;
    }
    for group in &mut groups {
        group.items.sort_by_key(|at| {
            let item = &listed[*at];
            (item.kind, Reverse(item.bytes), Reverse(item.modified))
        });
    }
    groups.sort_by_key(|group| Reverse(group.bytes));
    let mut totals: Vec<_> = totals.into_iter().filter(|(_, bytes)| *bytes > 0).collect();
    totals.sort_by_key(|(provider, bytes)| (Reverse(*bytes), *provider));
    Listing {
        items: listed,
        groups,
        totals,
        history_issue: known.history_issue,
        ..Listing::default()
    }
}

struct Worker {
    tx: Sender<Listing>,
    /// Reclaims an unconsumed listing before sending a newer one.
    untaken: Receiver<Listing>,
    stop: Arc<AtomicBool>,
    ctx: egui::Context,
    homes: Homes,
    /// Whether there is nothing to show until it has listed something.
    is_first: bool,
}

impl Worker {
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    fn send(&self, listing: Listing) {
        let _ = self.untaken.try_recv();
        let _ = self.tx.try_send(listing);
        self.ctx.request_repaint();
    }

    /// Lists everything, then reads and measures what is new. Returns whether the index changed.
    fn run(&self, index: &mut Index, known: &Known) -> bool {
        let homes = &self.homes;
        let mut collector = Collector::new(homes);
        let mut folders = Folders::default();
        let mut reported: Option<Instant> = None;
        for (provider, home) in homes {
            if self.stopped() {
                return false;
            }
            collector.collect(provider, home);
            // A part of the items would replace all of them on a later run.
            let is_due = self.is_first && reported.is_none_or(|at| at.elapsed() >= REPORT);
            if is_due && !collector.items.is_empty() {
                folders.renamed.clone_from(&collector.renamed);
                let listing = arrange(&collector.items, index, known, &mut folders);
                self.send(Listing {
                    progress: Progress::Listing,
                    unavailable_sessions: collector.unavailable_sessions.clone(),
                    ..listing
                });
                reported = Some(Instant::now());
            }
        }
        let items = collector.items;
        folders.renamed = collector.renamed;
        let mut report = |items: &[Item], index: &Index, progress: Progress| {
            self.send(Listing {
                progress,
                unavailable_sessions: collector.unavailable_sessions.clone(),
                ..arrange(items, index, known, &mut folders)
            });
        };
        index.keep_only(&items);
        if self.is_first {
            report(&items, index, Progress::Listing);
        }
        perf::make_thread_idle();
        let changed = self.read(&items, index, &mut report) | self.measure(&items, index, &mut report);
        if !self.stopped() {
            report(&items, index, Progress::Idle);
        }
        changed
    }

    /// Reads the files that are new or were changed. Returns whether there were any.
    fn read(
        &self,
        items: &[Item],
        index: &mut Index,
        report: &mut impl FnMut(&[Item], &Index, Progress),
    ) -> bool {
        let is_due = |item: &&Item| {
            let about = index.abouts.get(&item.path);
            let version = Some((item.files.unwrap_or(0), item.modified));
            item.is_text && about.map(|about| (about.bytes, about.modified)) != version
        };
        let mut due: Vec<&Item> = items.iter().filter(is_due).collect();
        due.sort_by_key(|item| (Reverse(item.kind), Reverse(item.modified)));
        if !due.is_empty() {
            report(items, index, Progress::Reading(due.len()));
        }
        let read = |(): &mut (), at: usize| {
            (!self.stopped()).then(|| read_about(due[at]))
        };
        let (mut left, mut reported, mut saved) = (due.len(), Instant::now(), Instant::now());
        spread(due.len(), || (), read, |at, about| {
            let Some(about) = about else { return false };
            let item = due[at];
            let about = about.unwrap_or_else(|error| {
                log::warn!("cannot read agent data file: {}", error.kind());
                About::default()
            });
            let (bytes, modified) = (item.files.unwrap_or(0), item.modified);
            index.abouts.insert(item.path.clone(), About { bytes, modified, ..about });
            left -= 1;
            if reported.elapsed() >= REPORT {
                report(items, index, Progress::Reading(left));
                reported = Instant::now();
            }
            if saved.elapsed() >= SAVE {
                index.save();
                saved = Instant::now();
            }
            true
        });
        !due.is_empty()
    }

    /// Measures the folders that are new or were changed. Returns whether there were any.
    fn measure(
        &self,
        items: &[Item],
        index: &mut Index,
        report: &mut impl FnMut(&[Item], &Index, Progress),
    ) -> bool {
        let now = jiff::Timestamp::now().as_second();
        let mut due: Vec<(&Item, &String)> = Vec::new();
        for item in items {
            due.extend(item.dirs.iter().map(|dir| (item, dir)).filter(|(item, dir)| {
                index.sizes.get(*dir).is_none_or(|size| match item.kind {
                    // Its folder only changes along with the session.
                    Kind::Session => item.modified >= size.at,
                    Kind::Memory | Kind::Other => size.is_due(now),
                })
            }));
        }
        due.sort_by_key(|(item, dir)| (index.sizes.contains_key(*dir), Reverse(item.modified)));
        let measure = |(): &mut (), at: usize| {
            let began = Instant::now();
            let bytes = size_of(Path::new(due[at].1), &self.stop)?;
            Some((bytes, i64::try_from(began.elapsed().as_secs()).unwrap_or(i64::MAX)))
        };
        let (mut left, mut reported, mut saved) = (due.len(), Instant::now(), Instant::now());
        spread(due.len(), || (), measure, |at, size| {
            let Some((bytes, took_secs)) = size else { return false };
            let at_secs = jiff::Timestamp::now().as_second();
            index.sizes.insert(due[at].1.clone(), Measured { bytes, at: at_secs, took_secs });
            left -= 1;
            if reported.elapsed() >= REPORT {
                report(items, index, Progress::Measuring(left));
                reported = Instant::now();
            }
            if saved.elapsed() >= SAVE {
                index.save();
                saved = Instant::now();
            }
            true
        });
        !due.is_empty()
    }
}

/// An item for tests of what shows them.
#[cfg(test)]
pub fn item(kind: Kind, provider: &'static str, id: &str, folder: Option<&str>, bytes: u64) -> Item {
    Item {
        title: format!("Title of {id}"),
        folder: folder.map(str::to_owned),
        files: Some(bytes),
        ..Item::new(kind, provider, id, Path::new(&format!("/data/{id}")))
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::paseo_tables::fixtures::{self, Layout};
    use rusqlite::Connection;

    const ONE: &str = "11111111-1111-4111-8111-111111111111";
    const TWO: &str = "22222222-2222-4222-8222-222222222222";
    const THREE: &str = "33333333-3333-4333-8333-333333333333";

    struct Temp(PathBuf);

    impl Temp {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("hexu-ui-agent-data-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir.canonicalize().unwrap())
        }

        fn write(&self, path: &str, text: impl AsRef<[u8]>) {
            let path = self.0.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }

        /// Lists the folders as a run does, and returns the last listing.
        fn list(&self, homes: &[(&'static str, &str)], known: Places, index: &mut Index) -> Listing {
            let (tx, listings) = crossbeam_channel::bounded(1);
            let worker = Worker {
                tx,
                untaken: listings.clone(),
                stop: Arc::default(),
                ctx: egui::Context::default(),
                homes: homes.iter().map(|(id, home)| (*id, self.0.join(home))).collect(),
                is_first: true,
            };
            let mut collector = Collector::new(&worker.homes);
            for (provider, home) in &worker.homes {
                collector.collect(provider, home);
            }
            let Collector { items, renamed, .. } = collector;
            let mut folders = Folders { renamed, ..Folders::default() };
            let known = Known { projects: known, ..Known::default() };
            let mut ignore = |_: &[Item], _: &Index, _: Progress| {};
            worker.read(&items, index, &mut ignore);
            worker.measure(&items, index, &mut ignore);
            arrange(&items, index, &known, &mut folders)
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn find<'a>(listing: &'a Listing, id: &str) -> &'a Item {
        listing.items.iter().find(|item| item.id == id).unwrap_or_else(|| panic!("no {id}"))
    }

    #[test]
    fn host_reset_discards_pending_listings() {
        let (tx, listings) = crossbeam_channel::bounded(1);
        let stop = Arc::new(AtomicBool::new(false));
        let mut state = AppState::new(
            "ws://127.0.0.1:1/ws".into(),
            None,
            crate::theme::ThemeKind::HexuDark,
            fastframe_text::detect(),
            None,
            crate::config::AppConfig::default(),
        );
        state.agent_data = AgentData {
            latest: Some(Listing::default()),
            revision: 5,
            run: Some(Run { listings, stop: Arc::clone(&stop) }),
            ended: Some(Instant::now()),
            server: Some("old-host".into()),
            ..AgentData::default()
        };
        tx.send(Listing::default()).unwrap();

        state.clear_host_state();

        let data = &state.agent_data;
        assert!(stop.load(Ordering::Relaxed));
        assert!(tx.try_send(Listing::default()).is_err());
        assert!(data.listing().is_none());
        assert!(data.ended.is_none());
        assert_eq!(data.revision, 6);
    }

    #[test]
    fn missing_and_unreadable_session_databases_are_distinct() {
        let temp = Temp::new("unreadable-sessions");
        let mut collector = Collector::new(&[]);
        collector.opencode(&temp.0);
        assert!(collector.unavailable_sessions.is_empty());

        temp.write("opencode.db", "invalid database");
        collector.opencode(&temp.0);
        assert_eq!(collector.unavailable_sessions, ["opencode"]);
        assert!(collector.items.is_empty());
    }

    #[test]
    fn claude_sessions_have_their_title_folder_and_subagent_files() {
        let temp = Temp::new("claude");
        let work = temp.0.join("my_app");
        std::fs::create_dir_all(&work).unwrap();
        let work = work.to_str().unwrap();
        let encoded = encode_claude_cwd(work);
        assert!(encoded.ends_with("-my-app"));
        let text = format!(
            "{{\"type\":\"mode\",\"note\":\"\\\"cwd\\\":\\\"/wrong\\\"\"}}\n\
             {{\"type\":\"user\",\"message\":{{\"content\":\"Fix it\"}},\"cwd\":\"{work}\"}}\n"
        );
        let titled = format!(
            "{text}{{\"type\":\"ai-title\",\"aiTitle\":\"Old\"}}\n{{\"type\":\"ai-title\",\"aiTitle\":\"New\"}}\n"
        );
        temp.write(&format!("claude/projects/{encoded}/{ONE}.jsonl"), titled);
        temp.write(&format!("claude/projects/{encoded}/{ONE}/subagents/a.jsonl"), vec![b'x'; 50_000]);
        temp.write(&format!("claude/projects/{encoded}/{TWO}.jsonl"), text);
        let memory = "---\nname: use-tabs\ndescription: \"Tabs, not spaces\"\n---\n\nBody";
        temp.write(&format!("claude/projects/{encoded}/memory/use_tabs.md"), memory);
        temp.write(&format!("claude/projects/{encoded}/memory/MEMORY.md"), "- [Tabs](use_tabs.md)\n");
        // Another account that shares the sessions.
        std::fs::create_dir_all(temp.0.join("other")).unwrap();
        std::os::unix::fs::symlink(temp.0.join("claude/projects"), temp.0.join("other/projects")).unwrap();

        let homes = [("claude", "claude"), ("claude", "other")];
        let mut index = Index::default();
        let listing = temp.list(&homes, Places::new(), &mut index);
        assert_eq!(listing.items.len(), 4);
        let one = find(&listing, ONE);
        assert_eq!((one.title.as_str(), one.folder.as_deref(), one.gone), ("New", Some(work), false));
        assert!(one.bytes.unwrap() >= 50_000);
        assert_eq!(find(&listing, TWO).title, "Fix it");
        let memory = find(&listing, "use_tabs.md");
        assert_eq!((memory.kind, memory.title.as_str()), (Kind::Memory, "use-tabs"));
        assert_eq!((memory.detail.as_str(), memory.folder.as_deref()), ("Tabs, not spaces", Some(work)));
        assert_eq!(find(&listing, "MEMORY.md").title, "MEMORY.md");
        assert_eq!(listing.groups.len(), 1);

        // Reread only what changed.
        let path = &find(&listing, TWO).path;
        index.abouts.get_mut(path).unwrap().title = "Kept".into();
        assert_eq!(find(&temp.list(&homes, Places::new(), &mut index), TWO).title, "Kept");
        temp.write(&format!("claude/projects/{encoded}/{TWO}.jsonl"), vec![b' '; 20_000]);
        assert_eq!(find(&temp.list(&homes, Places::new(), &mut index), TWO).title, "");
    }

    #[test]
    fn memories_without_a_session_go_to_the_project_with_that_name() {
        let temp = Temp::new("encoded");
        temp.write("claude/projects/-w-my-app/memory/a.md", "Text");
        temp.write("claude/projects/-w-gone/memory/b.md", "Text");
        let places = Places::from([("/w/my_app".to_owned(), "/w/my_app".to_owned())]);
        let listing = temp.list(&[("claude", "claude")], places, &mut Index::default());
        assert_eq!(find(&listing, "a.md").folder.as_deref(), Some("/w/my_app"));
        let b = find(&listing, "b.md");
        assert_eq!((b.folder.as_deref(), b.gone), (Some("-w-gone"), true));
    }

    #[test]
    fn codex_subagents_count_for_the_session_that_started_them() {
        let temp = Temp::new("codex");
        temp.write(&format!("codex/sessions/2026/12/01/rollout-2026-12-01T00-00-00-{ONE}.jsonl"), vec![b'x'; 9000]);
        temp.write(&format!("codex/sessions/2026/12/01/rollout-2026-12-01T00-00-01-{TWO}.jsonl.zst"), vec![b'x'; 9000]);
        let meta = "{\"type\":\"session_meta\",\"payload\":{\"cwd\":\"/w/new\"}}\n";
        temp.write(&format!("codex/archived_sessions/rollout-2026-12-01T00-00-02-{THREE}.jsonl"), meta);
        temp.write("codex/memories/notes.md", "# Notes\n");
        for (name, title) in [("state_4.sqlite", "Old"), ("state_10.sqlite", "Port\n it")] {
            let db = Connection::open(temp.0.join("codex").join(name)).unwrap();
            db.execute_batch(
                "CREATE TABLE threads (id TEXT, name TEXT, title TEXT, first_user_message TEXT, cwd TEXT);
                 CREATE TABLE thread_spawn_edges (parent_thread_id TEXT, child_thread_id TEXT);",
            )
            .unwrap();
            let insert = "INSERT INTO threads VALUES (?1, NULL, ?2, '', '/w/app')";
            db.execute(insert, [ONE, title]).unwrap();
            db.execute(insert, [TWO, ""]).unwrap();
            db.execute("INSERT INTO thread_spawn_edges VALUES (?1, ?2)", [ONE, TWO]).unwrap();
        }
        let listing = temp.list(&[("codex", "codex")], Places::new(), &mut Index::default());
        let sessions = listing.items.iter().filter(|item| item.kind == Kind::Session).count();
        assert_eq!(sessions, 2);
        let one = find(&listing, ONE);
        assert_eq!((one.title.as_str(), one.subagents, one.archived), ("Port it", 1, false));
        assert!(one.path.contains(ONE) && one.bytes.unwrap() >= 18_000);
        let three = find(&listing, THREE);
        assert_eq!((three.folder.as_deref(), three.archived), (Some("/w/new"), true));
        assert_eq!(find(&listing, "notes.md").kind, Kind::Memory);
        // Small databases count toward the "other" row.
        let other: Vec<_> = listing.items.iter().filter(|item| item.kind == Kind::Other).collect();
        assert_eq!((other.len(), other[0].title.as_str()), (1, "Other files"));
    }

    #[test]
    fn sessions_in_databases_and_escaped_folders_are_found() {
        let temp = Temp::new("rest");
        temp.write(&format!("agy/conversations/{ONE}.db"), vec![b'x'; 9000]);
        temp.write(&format!("agy/brain/{ONE}/plan.md"), vec![b'x'; 9000]);
        let db = Connection::open(temp.0.join("agy/conversation_summaries.db")).unwrap();
        db.execute_batch(&format!(
            "CREATE TABLE conversation_summaries (conversation_id, title, preview, workspace_uris, parent_conversation_id);
             INSERT INTO conversation_summaries VALUES ('{ONE}', '', 'Draw', '[\"file:///w/a%20b\"]', '');"
        ))
        .unwrap();
        temp.write("grok/sessions/%2Fw%2Fapp/s1/prompts/a", "x");
        temp.write("grok/memory-v2/workspaces/app-0a1b2c3d/MEMORY.md", "x");
        std::fs::create_dir_all(temp.0.join("opencode")).unwrap();
        let db = Connection::open(temp.0.join("opencode/opencode.db")).unwrap();
        db.execute_batch(
            "CREATE TABLE session (id, title, directory, parent_id, time_updated, time_archived);
             INSERT INTO session VALUES ('ses_1', 'Main', '/w/app', NULL, 5000, 7);
             INSERT INTO session VALUES ('ses_2', 'Below', '/w/app', 'ses_1', 9000, NULL);",
        )
        .unwrap();
        let homes = [("antigravity", "agy"), ("grok", "grok"), ("opencode", "opencode")];
        let listing = temp.list(&homes, Places::new(), &mut Index::default());
        let one = find(&listing, ONE);
        assert_eq!((one.title.as_str(), one.folder.as_deref()), ("Draw", Some("/w/a b")));
        assert!(one.bytes.unwrap() >= 18_000);
        assert_eq!(find(&listing, "s1").folder.as_deref(), Some("/w/app"));
        assert_eq!(find(&listing, "app-0a1b2c3d").folder.as_deref(), Some("/w/app"));
        let main = find(&listing, "ses_1");
        assert_eq!((main.bytes, main.modified, main.archived, main.subagents), (None, 9, true, 1));
    }

    #[test]
    fn microagent_sessions_and_memories_are_classified_with_tilde_expanded_folders() {
        let temp = Temp::new("microagent");
        let line = r#"{"ts":1796119200123,"turn":1,"cwd":"~/Projects/demo","model":"deepseek-v4-flash","usage":{"prompt_tokens":10,"completion_tokens":5}}"#;
        temp.write(".microagent/sessions/1796990372.jsonl", format!("{line}\n"));
        temp.write(".microagent/memory/notes.md", "remember this");
        temp.write(".microagent/config.toml", "model = \"deepseek-v4-flash\"\n");
        let listing = temp.list(&[("microagent", ".microagent")], Places::new(), &mut Index::default());
        let expected_folder = temp.0.join("Projects/demo").to_string_lossy().into_owned();
        let session = listing
            .items
            .iter()
            .find(|item| item.kind == Kind::Session && item.provider == "microagent")
            .expect("microagent session");
        assert_eq!(session.title, "deepseek-v4-flash");
        assert_eq!(session.folder.as_deref(), Some(expected_folder.as_str()));
        assert!(listing
            .items
            .iter()
            .any(|item| item.kind == Kind::Memory && item.provider == "microagent" && item.title == "notes.md"));
        assert!(listing
            .items
            .iter()
            .any(|item| item.kind == Kind::Other && item.provider == "microagent" && item.title == "Other files"));
    }

    #[test]
    fn folders_go_to_the_project_they_are_or_were_a_worktree_of() {
        let folders = [("/w/app", "/w/app"), ("/p/worktrees/k1/fix", "/w/app")];
        let mut known = Known {
            projects: folders.map(|(folder, project)| (folder.to_owned(), project.to_owned())).into(),
            ..Known::default()
        };
        known.adopt_siblings(Path::new("/p/worktrees"));
        assert_eq!(project_of(&known.projects, "/w/app/sub"), Some("/w/app"));
        assert_eq!(project_of(&known.projects, "/p/worktrees/k1/removed"), Some("/w/app"));
        assert_eq!(project_of(&known.projects, "/p/worktrees/k2/other"), None);
        assert_eq!(project_of(&known.projects, "/w/apple"), None);
        assert_eq!(project_of(&known.projects, "/tmp/test-1"), Some("/tmp"));
    }

    #[test]
    fn accounts_have_sessions_and_files_of_their_own() {
        let temp = Temp::new("accounts");
        let accounts = "paseo/paseo-subscriptions/data/homes";
        let agy = format!("{accounts}/antigravity-1a2b");
        temp.write(&format!("codex/sessions/rollout-1-{ONE}.jsonl"), "{}\n");
        temp.write(&format!("{agy}/.gemini/antigravity-cli/conversations/{TWO}.db"), vec![b'x'; 9000]);
        temp.write(&format!("{agy}/.cache/a"), vec![b'x'; 11 << 20]);
        temp.write(&format!("{accounts}/codex-3c4d/auth.json"), "{}");
        std::os::unix::fs::symlink(
            temp.0.join("codex/sessions"),
            temp.0.join(accounts).join("codex-3c4d/sessions"),
        )
        .unwrap();
        temp.write("paseo/paseo.db", vec![b'x'; 11 << 20]);

        let mut homes = vec![("codex", temp.0.join("codex"))];
        homes.extend(homes_of_accounts(&temp.0.join("paseo")));
        homes.push(("paseo", temp.0.join("paseo")));
        let homes: Vec<_> = homes.iter().map(|(id, home)| (*id, home.to_str().unwrap())).collect();
        let listing = temp.list(&homes, Places::new(), &mut Index::default());
        let of = |kind: Kind| -> Vec<_> {
            let items = listing.items.iter().filter(|item| item.kind == kind);
            let mut items: Vec<_> = items.map(|item| (item.provider, item.title.as_str())).collect();
            items.sort_unstable();
            items
        };
        assert_eq!(of(Kind::Session), [("antigravity", ""), ("codex", "")]);
        let other = [("antigravity", ".cache"), ("codex", "Other files"), ("paseo", "paseo.db")];
        assert_eq!(of(Kind::Other), other);
    }

    #[test]
    fn accounts_outside_the_folder_of_their_plugin_are_found() {
        let temp = Temp::new("account-homes");
        let paseo = temp.0.join("paseo");
        let inside = paseo.join("paseo-subscriptions/data/homes/codex-1a2b");
        let state = serde_json::json!({ "accounts": [
            { "family": "claude", "home": "/h/.claude-config/claude-a", "auth": "x" },
            { "family": "claude" },
            { "family": "claude", "home": "relative" },
            { "family": "codex", "home": inside },
            { "family": "grok", "home": "/h/grok" },
        ] });
        temp.write("paseo/paseo-subscriptions/data/state.json", state.to_string());
        let homes = homes_of_accounts(&paseo);
        let of_agents: Vec<_> = homes.iter().filter(|(provider, _)| *provider != "paseo").collect();
        assert_eq!(of_agents, [&("claude", PathBuf::from("/h/.claude-config/claude-a"))]);
        temp.write("paseo/paseo-subscriptions/data/state.json", "no JSON");
        assert_eq!(homes_of_accounts(&paseo).len(), 3);
    }

    #[test]
    fn only_the_first_run_shows_a_part_of_the_items() {
        let temp = Temp::new("runs");
        temp.write(&format!("one/projects/-w-app/{ONE}.jsonl"), "{}\n");
        temp.write(&format!("two/projects/-w-app/{TWO}.jsonl"), "{}\n");
        let mut index = Index { rules: RULES, ..Index::default() };
        for (is_first, expected) in [(true, (1, Progress::Listing)), (false, (2, Progress::Idle))] {
            let (tx, listings) = crossbeam_channel::bounded(1);
            let worker = Worker {
                tx,
                // The first listing stays, since the worker cannot take it back.
                untaken: crossbeam_channel::never(),
                stop: Arc::default(),
                ctx: egui::Context::default(),
                homes: ["one", "two"].map(|home| ("claude", temp.0.join(home))).into(),
                is_first,
            };
            assert_eq!(worker.run(&mut index, &Known::default()), is_first);
            let first = listings.try_recv().unwrap();
            assert_eq!((first.items.len(), first.progress), expected);
        }
    }

    #[test]
    fn a_project_that_was_moved_or_linked_is_one_project() {
        let temp = Temp::new("moved");
        let path = |name: &str| temp.0.join(name).to_str().unwrap().to_owned();
        let (old, new) = (path("old/app"), path("new/app"));
        std::fs::create_dir_all(&new).unwrap();
        std::os::unix::fs::symlink(path("new"), path("link")).unwrap();
        let projects = temp.0.join("claude/projects");
        let session = |folder: &str| format!("{{\"type\":\"user\",\"cwd\":\"{folder}\"}}\n");
        temp.write(&format!("claude/projects/{}/{ONE}.jsonl", encode_claude_cwd(&old)), session(&old));
        temp.write(&format!("claude/projects/{}/memory/a.md", encode_claude_cwd(&old)), "Text");
        temp.write(&format!("codex/sessions/rollout-1-{TWO}.jsonl"), session(&format!("{old}/src")));
        temp.write(&format!("codex/sessions/rollout-1-{THREE}.jsonl"), session(&path("link/app")));
        std::os::unix::fs::symlink(encode_claude_cwd(&old), projects.join(encode_claude_cwd(&new))).unwrap();
        let places = Places::from([(path("link/app"), path("link/app"))]);
        let homes = [("claude", "claude"), ("codex", "codex")];
        let listing = temp.list(&homes, places, &mut Index::default());
        assert_eq!(listing.groups.len(), 1);
        assert_eq!(listing.groups[0].owner, Owner::Project(new.clone()));
        for id in [ONE, "a.md", THREE] {
            let item = find(&listing, id);
            assert_eq!((item.folder.as_deref(), item.gone), (Some(new.as_str()), false), "{id}");
        }
        let below = find(&listing, TWO);
        assert_eq!((below.folder.clone(), below.gone), (Some(format!("{new}/src")), true));
    }

    #[test]
    fn many_deleted_folders_go_to_the_folder_they_were_in() {
        let exists = |folder: &str| (folder.to_owned(), Some(folder.to_owned()));
        let real = HashMap::from(["/", "/w", "/w/runs", "/w/few"].map(exists));
        let mut folders = Folders { real, ..Folders::default() };
        let many = (0..FOLD_FROM).map(|at| format!("/w/runs/{at}/src"));
        let paths = many.chain(["/w/runs", "/w/few/a", "/other/b"].map(str::to_owned));
        let items: Vec<_> = paths
            .map(|folder| item(Kind::Session, "codex", &folder, Some(&folder), 1))
            .collect();
        let listing = arrange(&items, &Index::default(), &Known::default(), &mut folders);
        let groups: Vec<_> = listing.groups.iter().map(|g| (&g.owner, g.gone, g.items.len())).collect();
        let project = |folder: &str| Owner::Project(folder.to_owned());
        let expected = [
            (&project("/w/runs"), false, FOLD_FROM + 1),
            (&project("/w/few/a"), true, 1),
            (&project("/other/b"), true, 1),
        ];
        assert_eq!(groups, expected);
    }

    #[test]
    fn handles_of_plugins_and_paths_hold_the_session_id() {
        let plugin = format!("plugin:{{\"version\":1,\"data\":{{\"conversationId\":\"{ONE}\"}}}}");
        assert_eq!(session_id(&plugin).as_deref(), Some(ONE));
        assert_eq!(session_id(&format!("/h/s/2026_{ONE}.jsonl")).as_deref(), Some(ONE));
        assert_eq!(session_id("ses_1").as_deref(), Some("ses_1"));
        assert_eq!(session_id("plugin:{"), None);
        assert_eq!(session_id("/h/s/é_notes.jsonl"), None);
    }

    #[test]
    fn a_session_takes_the_title_of_its_agent() {
        let agents = HashMap::from([("s".to_owned(), ("a1".to_owned(), "Named in hexu".to_owned()))]);
        let known = Known { projects: Places::new(), agents, ..Known::default() };
        let items = [item(Kind::Session, "codex", "s", Some("/w/none"), 5), item(Kind::Memory, "codex", "s", None, 1)];
        let listing = arrange(&items, &Index::default(), &known, &mut Folders::default());
        let one = &listing.items[0];
        assert_eq!((one.agent.as_deref(), one.title.as_str(), one.gone), (Some("a1"), "Named in hexu", true));
        assert_eq!(listing.items[1].agent, None);
        assert_eq!(listing.groups[1].owner, Owner::Provider("codex"));
        assert_eq!(listing.totals, [("codex", 6)]);
    }

    /// Lists local agent data (counts and timings only).
    #[test]
    #[ignore = "reads the home folder"]
    fn bench_this_computer() {
        let (tx, listings) = crossbeam_channel::bounded(1);
        let worker = Worker {
            tx,
            untaken: listings.clone(),
            stop: Arc::default(),
            ctx: egui::Context::default(),
            homes: homes(),
            is_first: true,
        };
        let mut index = Index { rules: RULES, ..Index::default() };
        let began = Instant::now();
        let mut collector = Collector::new(&worker.homes);
        for (provider, home) in &worker.homes {
            let (began, before) = (Instant::now(), collector.items.len());
            collector.collect(provider, home);
            eprintln!("{provider}: {} items in {:?}", collector.items.len() - before, began.elapsed());
        }
        let Collector { items, renamed, .. } = collector;
        eprintln!("listed {} items in {:?}", items.len(), began.elapsed());
        let known = Known::load(Places::new(), std::fs::read_to_string(
            places::paseo_home().unwrap().join("server-id")).ok().as_deref().map(str::trim));
        eprintln!("{} agents, {} folders", known.agents.len(), known.projects.len());
        let stop = Arc::clone(&worker.stop);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(40));
            stop.store(true, Ordering::Relaxed);
        });
        let mut ignore = |_: &[Item], _: &Index, _: Progress| {};
        let began = Instant::now();
        worker.read(&items, &mut index, &mut ignore);
        eprintln!("read {} files in {:?}", index.abouts.len(), began.elapsed());
        let began = Instant::now();
        worker.measure(&items, &mut index, &mut ignore);
        eprintln!("measured {} folders in {:?}", index.sizes.len(), began.elapsed());
        let began = Instant::now();
        let listing = arrange(&items, &index, &known, &mut Folders { renamed, ..Folders::default() });
        eprintln!("arranged into {} groups in {:?}", listing.groups.len(), began.elapsed());
        eprintln!("totals: {:?}", listing.totals);
        let count = |test: &dyn Fn(&&Item) -> bool| listing.items.iter().filter(test).count();
        eprintln!(
            "sessions {}, untitled {}, no folder {}, gone {}, with agent {}",
            count(&|i| i.kind == Kind::Session),
            count(&|i| i.kind == Kind::Session && i.title.is_empty()),
            count(&|i| i.kind == Kind::Session && i.folder.is_none()),
            count(&|i| i.kind == Kind::Session && i.gone),
            count(&|i| i.agent.is_some()),
        );
    }

    #[test]
    fn every_layout_of_the_tables_knows_the_same_sessions() {
        for layout in fixtures::WITH_DATA.into_iter().chain([Layout::Empty]) {
            let home = fixtures::home(layout);
            let mut known = Known::default();
            known.read(&History::open_file(&home.file).unwrap()).unwrap();
            let mut agents: Vec<_> = known.agents.iter().map(|(session, (id, title))| {
                format!("{session} {id} {title}")
            }).collect();
            agents.sort();
            let mut projects: Vec<_> = known.projects.iter().map(|(at, of)| format!("{at} {of}")).collect();
            projects.sort();
            if layout == Layout::Empty {
                assert!(agents.is_empty() && projects.is_empty());
                continue;
            }
            assert_eq!(
                agents,
                ["previous-session-b1 b Task b", "shared-session-0001 a Task a"],
                "{layout:?}"
            );
            assert_eq!(projects, ["/w/app /w/app-main", "/w/app-tree /w/app-main"], "{layout:?}");
        }
    }

    #[test]
    fn internal_subagents_are_counted_for_claude_codex_guardian_and_antigravity_spawner() {
        let temp = Temp::new("internal-subagents");

        // Claude: <session>/subagents/agent-*.jsonl counted in item.subagents
        let encoded = encode_claude_cwd("/w/app");
        temp.write(
            &format!("claude/projects/{encoded}/{ONE}.jsonl"),
            r#"{"type":"user","cwd":"/w/app","message":{"content":"Audit subagents"}}"#,
        );
        temp.write(&format!("claude/projects/{encoded}/{ONE}/subagents/agent-a1.jsonl"), "{}\n");
        temp.write(&format!("claude/projects/{encoded}/{ONE}/subagents/agent-a2.jsonl"), "{}\n");
        temp.write(&format!("claude/projects/{encoded}/{ONE}/subagents/agent-a1.meta.json"), "{}");

        // Codex: guardian subagent without thread_spawn_edges rolls up via rollout session_meta.session_id
        temp.write(
            &format!("codex/sessions/2026/12/29/rollout-1-{ONE}.jsonl"),
            format!("{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{ONE}\",\"cwd\":\"/w/app\",\"source\":\"cli\"}}}}\n"),
        );
        temp.write(
            &format!("codex/sessions/2026/12/29/rollout-2-{TWO}.jsonl"),
            format!(
                "{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{TWO}\",\"session_id\":\"{ONE}\",\"cwd\":\"/w/app\",\"source\":{{\"subagent\":{{\"other\":\"guardian\"}}}}}}}}\n"
            ),
        );
        let codex_db = Connection::open(temp.0.join("codex/state_5.sqlite")).unwrap();
        codex_db
            .execute_batch(&format!(
                "CREATE TABLE threads (id TEXT PRIMARY KEY, name TEXT, title TEXT, first_user_message TEXT, cwd TEXT, source TEXT, attached_thread_parent_id TEXT);
                 CREATE TABLE thread_spawn_edges (parent_thread_id TEXT, child_thread_id TEXT PRIMARY KEY);
                 INSERT INTO threads VALUES ('{ONE}', '', 'Main codex', '', '/w/app', 'cli', NULL);
                 INSERT INTO threads VALUES ('{TWO}', '', 'Guardian check', '', '/w/app', '{{\"subagent\":{{\"other\":\"guardian\"}}}}', NULL);"
            ))
            .unwrap();

        // Antigravity: child linked via spawner_conversation_id rolls up into parent
        temp.write(&format!("agy/conversations/{ONE}.db"), vec![b'x'; 2000]);
        temp.write(&format!("agy/conversations/{THREE}.db"), vec![b'x'; 3000]);
        let agy_db = Connection::open(temp.0.join("agy/conversation_summaries.db")).unwrap();
        agy_db
            .execute_batch(&format!(
                "CREATE TABLE conversation_summaries (
                    conversation_id TEXT PRIMARY KEY, title TEXT, preview TEXT,
                    workspace_uris TEXT, parent_conversation_id TEXT, spawner_conversation_id TEXT
                );
                CREATE TABLE conversation_parents (conversation_id TEXT PRIMARY KEY, parent_id TEXT);
                INSERT INTO conversation_summaries VALUES ('{ONE}', 'Main agy', '', '[\"file:///w/app\"]', '', '');
                INSERT INTO conversation_summaries VALUES ('{THREE}', 'Worker', '', '[\"file:///w/app\"]', '', '{ONE}');"
            ))
            .unwrap();

        let homes = [("claude", "claude"), ("codex", "codex"), ("antigravity", "agy")];
        let listing = temp.list(&homes, Places::new(), &mut Index::default());
        let claude = listing
            .items
            .iter()
            .find(|item| item.provider == "claude" && item.id == ONE)
            .expect("claude session");
        assert_eq!(claude.subagents, 2);

        let codex = listing
            .items
            .iter()
            .find(|item| item.provider == "codex" && item.id == ONE)
            .expect("codex session");
        assert_eq!(codex.subagents, 1);
        assert!(
            !listing.items.iter().any(|item| item.provider == "codex" && item.id == TWO),
            "guardian subagent should roll up into its parent session"
        );

        let agy = listing
            .items
            .iter()
            .find(|item| item.provider == "antigravity" && item.id == ONE)
            .expect("agy session");
        assert_eq!(agy.subagents, 1);
        assert!(
            !listing.items.iter().any(|item| item.provider == "antigravity" && item.id == THREE),
            "spawner child should roll up into its parent conversation"
        );
    }
}
