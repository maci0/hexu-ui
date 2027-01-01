//! Which workspace made what is in `/tmp`, `/var/tmp` and `~/.cache`, and in the scratch folders of
//! projects, sessions and the home folder. Files do not record it, so entries are linked through the
//! tool calls in the daemon's history that name them.

use crate::agent_data::session_id;
use crate::display::single_line_summary;
use crate::folder_sizes::Measured;
#[cfg(not(target_arch = "wasm32"))]
use crate::paseo_tables;
use crate::perf;
use crate::places::{self, Places};
use crate::protocol::WorkspaceDescriptor;
use crate::session::{state_dir, write_private};
use crate::sidebar_tree::normalize_folder_path;
use crate::state::{AppState, ConnectionState};
use crossbeam_channel::{Receiver, Sender};
#[cfg(not(target_arch = "wasm32"))]
use rusqlite::{Connection, OpenFlags, OptionalExtension as _, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use crate::time::{Duration, Instant};

const TMP: &str = "/tmp";
const VAR_TMP: &str = "/var/tmp";
const SCRATCH: &str = ".scratch";
const CACHE: &str = ".cache";
/// What the names of entries in the cache folder start with.
const SHOWN_CACHE: &str = "~/.cache/";
/// What tools that agents run keep in the cache folder for everyone. An agent that only looks at one
/// soon after it was made would pass for its maker.
const TOOL_CACHES: [&str; 16] = [
    "ccache", "deno", "go-build", "huggingface", "ms-playwright", "ms-playwright-mcp", "node-gyp", "pip",
    "pnpm", "pre-commit", "puppeteer", "sccache", "torch", "uv", "yarn", "zig",
];
/// Antigravity gives each session a folder `brain/<session>/scratch`.
const SHOWN_SESSION: &str = "Antigravity/scratch";
/// Where agents leave files, as [`Entry::shown`] starts.
pub const PLACES: [&str; 6] = [TMP, VAR_TMP, SCRATCH, "~/.scratch", "~/.cache", SHOWN_SESSION];
const INDEX_FILE: &str = "scratch-links.json";
/// Raised when more is recognised in the history, so that it is read again.
const RULES: u32 = 3;
/// How close in birth time two `/tmp` siblings must be to share a link by stem prefix.
const SIBLING_WINDOW_SECS: u64 = 600;
const SIBLING_PENALTY_SECS: u64 = 1800;
/// Rescan interval while view is visible.
const INTERVAL: Duration = Duration::from_secs(30);
/// The same while only those of one workspace are shown.
const WATCHED_INTERVAL: Duration = Duration::from_secs(60);
/// The same while none are. What is new by then is read quickly once they are.
const HIDDEN_INTERVAL: Duration = Duration::from_secs(300);
/// How often a run shows what it has so far.
const REPORT: Duration = Duration::from_secs(1);
/// How much work may be lost when the app ends. Saving each run would write megabytes for little.
const UNSAVED_WORK: Duration = Duration::from_secs(5);
/// The most threads that read the history or measure folders.
const MAX_THREADS: usize = 8;
/// Rows of the history per query, so that none holds the daemon's log open for long.
const PAGE: i64 = 4000;
/// Max lead time between command start and created entry.
const LEAD_SECS: i64 = 24 * 3600;
/// Reading a file says less about where it came from than a command that names it this much later.
const READ_PENALTY_SECS: u64 = 600;
/// A name with a placeholder, such as `/tmp/run-$i`, stands for entries made this soon after it.
const TEMPLATE_SECS: u64 = 3600;
const MIN_TEMPLATE_CHARS: usize = 4;
/// Most caches are from other programs. One is listed when an agent named it this close to when it was
/// made.
const CACHE_SECS: u64 = 3600;
/// The newest layout of each part of the daemon's database that this code was written for.
const KNOWN_LAYOUT: [(&str, i64); 5] = [
    ("timeline", 8),
    ("agent_catalog", 9),
    ("workspace_registry", 4),
    ("agents", 2),
    ("workspaces", 1),
];

/// Best-matching tool call for an entry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Link {
    pub agent: String,
    /// Subagent title or id when a subagent scope produced this link.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagent: Option<String>,
    /// Unix seconds.
    pub at: i64,
    /// What the agent did, in one line.
    pub action: String,
    distance: u64,
    /// When the entry was made.
    born: i64,
    /// Every other agent that named it.
    pub others: BTreeSet<String>,
}

impl Link {
    /// Of two that are equally close, the earlier one can have made the entry.
    fn rank(&self) -> (u64, i64, &str, &str) {
        (self.distance, self.at, &self.agent, &self.action)
    }

    /// Keeps the closer of two links of an entry, and the agents of both, in whatever order they
    /// are found.
    fn unite(&mut self, mut other: Self) {
        if other.rank() < self.rank() {
            std::mem::swap(self, &mut other);
        }
        self.others.append(&mut other.others);
        self.others.insert(other.agent);
        self.others.remove(&self.agent);
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub path: String,
    /// What the path is shown as. It starts with one of the [`PLACES`].
    pub shown: String,
    /// The workspace, worktree or project folder that holds the `.scratch` folder, or the home folder.
    pub folder: Option<String>,
    /// When it was made, in Unix seconds.
    pub born: i64,
    pub bytes: Option<u64>,
    pub link: Option<Link>,
    pub is_dir: bool,
    /// Goes before the path when the daemon has a filesystem of its own there.
    pub root: Option<Arc<str>>,
}

impl Entry {
    /// Where this process finds it. Agents know it by `path`.
    pub fn on_disk(&self) -> String {
        format!("{}{}", self.root.as_deref().unwrap_or_default(), self.path)
    }

    fn is_cache(&self) -> bool {
        self.shown.starts_with(SHOWN_CACHE)
    }

    /// The link to what made it. Agents also name the caches of other programs.
    fn made_by(&self) -> Option<&Link> {
        let link = self.link.as_ref()?;
        let name = self.path.rsplit('/').next().unwrap_or_default();
        let is_maker = !self.is_cache() || link.distance <= CACHE_SECS && !TOOL_CACHES.contains(&name);
        is_maker.then_some(link)
    }

    fn is_listed(&self) -> bool {
        !self.is_cache() || self.folder.is_some() || self.made_by().is_some()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AgentName {
    pub title: String,
    pub cwd: String,
    pub workspace: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkspaceName {
    pub title: String,
    pub cwd: String,
    pub archived: bool,
}

/// What a run is busy with.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Progress {
    #[default]
    Idle,
    /// Reading history back to this Unix timestamp.
    Reading(i64),
    Measuring(usize),
}

/// Whom entries are from.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Owner {
    Workspace(String),
    /// Where an agent without a workspace ran, or the folder that holds them.
    Folder(String),
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    pub owner: Owner,
    /// Entry indices, largest first (non-empty).
    pub entries: Vec<usize>,
    pub bytes: u64,
    /// The same entries by where they are, in the order of [`PLACES`].
    pub places: Vec<Place>,
}

/// What a group has in one of the [`PLACES`]. There is at least one entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub name: &'static str,
    /// Positions in the listing, the largest entry first.
    pub entries: Vec<usize>,
    pub bytes: u64,
    /// How many have no size yet and get one in this run.
    pub left: usize,
}

#[derive(Clone, Debug, Default)]
pub struct Listing {
    pub entries: Vec<Entry>,
    /// In no order. Sorting thousands of entries takes longer than drawing a frame, so it is done
    /// before they are passed on.
    pub groups: Vec<Group>,
    /// Linked agents (including archived) and their workspaces.
    pub agents: HashMap<String, AgentName>,
    pub workspaces: HashMap<String, WorkspaceName>,
    pub progress: Progress,
    /// Why nothing new can be linked.
    pub problem: Option<&'static str>,
}

impl Listing {
    /// What the entries of a group take together. A checkout in a scratch folder can have a scratch
    /// folder of its own, whose files the outer entry already counts.
    pub fn total_bytes(&self, group: &[usize]) -> u64 {
        let entries = || group.iter().map(|at| &self.entries[*at]);
        let paths: HashSet<&str> = entries().map(|entry| entry.path.as_str()).collect();
        let is_counted = |entry: &&Entry| {
            let path = entry.path.as_str();
            let can_be_inside = entry.folder.is_some()
                && (is_shared(path) || path.matches("/.scratch/").count() > 1);
            !can_be_inside || !path.match_indices('/').any(|(at, _)| paths.contains(&path[..at]))
        };
        entries().filter(is_counted).filter_map(|entry| entry.bytes).sum()
    }

    /// What `groups` have in one of the [`PLACES`].
    pub fn place(&self, name: &str, groups: &[&Group]) -> Option<Place> {
        let mut parts = groups.iter().flat_map(|group| &group.places).filter(|place| place.name == name);
        let mut place = parts.next()?.clone();
        let own = place.entries.len();
        for part in parts {
            place.entries.extend(&part.entries);
            place.left += part.left;
        }
        if place.entries.len() > own {
            place.entries.sort_by_key(|at| self.rank(*at));
            place.bytes = self.total_bytes(&place.entries);
        }
        Some(place)
    }

    fn places(&self, group: &[usize]) -> Vec<Place> {
        let in_place = |name: &'static str| {
            let is_here = |at: &usize| {
                self.entries[*at].shown.strip_prefix(name).is_some_and(|rest| rest.starts_with('/'))
            };
            let entries: Vec<usize> = group.iter().copied().filter(is_here).collect();
            let is_pending = |at: &&usize| self.progress != Progress::Idle && self.entries[**at].bytes.is_none();
            let left = entries.iter().filter(is_pending).count();
            Place { name, bytes: self.total_bytes(&entries), left, entries }
        };
        PLACES.into_iter().map(in_place).filter(|place| !place.entries.is_empty()).collect()
    }

    /// Sorts the largest entry first, then the newest.
    fn rank(&self, at: usize) -> impl Ord + use<> {
        let entry = &self.entries[at];
        std::cmp::Reverse((entry.bytes, entry.born))
    }

    fn owner_of(&self, entry: &Entry, worktrees: &HashMap<String, String>) -> Owner {
        if let Some(link) = entry.made_by() {
            let agent = self.agents.get(&link.agent);
            let workspace = agent.and_then(|agent| agent.workspace.as_ref());
            if let Some(id) = workspace.filter(|id| self.workspaces.contains_key(*id)) {
                return Owner::Workspace(id.clone());
            }
            if let Some(folder) = &entry.folder
                && let Some(id) = worktrees.get(folder)
            {
                return Owner::Workspace(id.clone());
            }
            if let Some(cwd) = agent.map(|a| normalize_folder_path(&a.cwd)).filter(|c| !c.is_empty()) {
                if let Some(id) = worktrees.get(&cwd) {
                    return Owner::Workspace(id.clone());
                }
                return Owner::Folder(cwd);
            }
            return Owner::Folder(entry.folder.clone().unwrap_or_default());
        }
        match &entry.folder {
            Some(folder) => match worktrees.get(folder) {
                Some(id) => Owner::Workspace(id.clone()),
                None => Owner::Folder(folder.clone()),
            },
            None => Owner::Unknown,
        }
    }

    /// Sorts the entries into groups. `worktrees` are those that one workspace has for itself.
    fn group(&mut self, worktrees: &HashMap<String, String>) {
        let mut groups: Vec<Group> = Vec::new();
        let mut by_owner: HashMap<Owner, usize> = HashMap::new();
        // Thousands of entries share a few agents and folders.
        let mut by_source: HashMap<(Option<&str>, Option<&str>), usize> = HashMap::new();
        for (at, entry) in self.entries.iter().enumerate() {
            let agent = entry.made_by().map(|link| link.agent.as_str());
            let folder = entry.folder.as_deref().filter(|_| agent.is_none());
            let group = *by_source.entry((agent, folder)).or_insert_with(|| {
                let owner = self.owner_of(entry, worktrees);
                *by_owner.entry(owner.clone()).or_insert_with(|| {
                    groups.push(Group { owner, entries: Vec::new(), bytes: 0, places: Vec::new() });
                    groups.len() - 1
                })
            });
            groups[group].entries.push(at);
        }
        for group in &mut groups {
            group.bytes = self.total_bytes(&group.entries);
            group.entries.sort_by_key(|at| self.rank(*at));
            group.places = self.places(&group.entries);
        }
        self.groups = groups;
    }
}

/// The worktrees that one workspace has for itself, with its id. What nothing links there is from
/// that workspace. In the folder of the project it can be from an earlier one.
fn own_worktrees(state: &AppState) -> HashMap<String, String> {
    let is_worktree = |workspace: &WorkspaceDescriptor| {
        let project = workspace.project_root_path.as_deref().map(normalize_folder_path);
        project.is_some_and(|project| project != normalize_folder_path(workspace.directory()))
    };
    let mut owners: HashMap<String, Option<&str>> = HashMap::new();
    for (id, workspace) in state.workspaces.iter().filter(|(_, w)| is_worktree(w)) {
        let owner = owners.entry(normalize_folder_path(workspace.directory()));
        owner.and_modify(|owner| *owner = None).or_insert(Some(id));
    }
    let owned = |(folder, id): (String, Option<&str>)| Some((folder, id?.to_owned()));
    owners.into_iter().filter_map(owned).collect()
}

struct Run {
    listings: Receiver<Listing>,
    stop: Arc<AtomicBool>,
}

/// Lists and links entries early because the first scan reads the entire history.
#[derive(Default)]
pub struct Scratch {
    latest: Option<Listing>,
    /// Counts the listings.
    pub revision: u64,
    run: Option<Run>,
    ended: Option<Instant>,
    wants_run: bool,
    /// Held by the run.
    store: Arc<Mutex<Store>>,
}

impl Scratch {
    /// `None` before the first look.
    pub fn listing(&self) -> Option<&Listing> {
        self.latest.as_ref()
    }

    /// Takes the newest listing, and starts a run when the last one is old. Call it on every frame
    /// while the daemon runs on this computer, and [`Self::stop`] on others. `shown` tells whether all
    /// entries are, `watched` is the workspace whose entries are.
    pub fn update(&mut self, state: &AppState, ctx: &egui::Context, shown: bool, watched: Option<&str>) {
        if let Some(run) = &self.run {
            loop {
                match run.listings.try_recv() {
                    Ok(listing) => {
                        // Freeing thousands of entries takes longer than a frame.
                        let old = self.latest.replace(listing);
                        let _ = std::thread::Builder::new().spawn(move || drop(old));
                        self.revision += 1;
                    }
                    // Cancelled run still saves partial index.
                    Err(crossbeam_channel::TryRecvError::Empty) => return,
                    Err(crossbeam_channel::TryRecvError::Disconnected) => break,
                }
            }
            let stopped = run.stop.load(Ordering::Relaxed);
            self.run = None;
            self.ended = (!stopped).then(Instant::now);
        }
        if let Some(rest) = self.rest(shown, watched).filter(|_| !self.wants_run) {
            ctx.request_repaint_after(rest);
            return;
        }
        let shown = std::mem::take(&mut self.wants_run) || shown;
        let (tx, listings) = crossbeam_channel::bounded(1);
        let stop = Arc::new(AtomicBool::new(false));
        let live_refs = collect_live_process_scratch_refs(state);
        let worker = Worker {
            tx,
            untaken: listings.clone(),
            stop: Arc::clone(&stop),
            ctx: ctx.clone(),
            home: std::env::home_dir().unwrap_or_default(),
            worktrees: Mutex::new(own_worktrees(state)),
            live_refs,
            shown,
            watched: watched.map(|id| Owner::Workspace(id.to_owned())),
        };
        let places = places::places(state);
        let server = match &state.connection {
            ConnectionState::Connected(info) => Some(info.server_id.clone()),
            _ => None,
        };
        let (store, ctx) = (Arc::clone(&self.store), ctx.clone());
        let spawned = std::thread::Builder::new().name("hexu-scratch".into()).spawn(move || {
            let mut store = store.lock().unwrap_or_else(PoisonError::into_inner);
            worker.run(&mut store, places, server.as_deref());
            drop(worker);
            // The end of a run is noticed on a frame.
            ctx.request_repaint();
        });
        match spawned {
            Ok(_) => self.run = Some(Run { listings, stop }),
            Err(error) => {
                log::warn!("cannot list scratch files: {error}");
                self.ended = Some(Instant::now());
            }
        }
    }

    /// How long until the next run.
    fn rest(&self, shown: bool, watched: Option<&str>) -> Option<Duration> {
        let interval = match watched {
            _ if shown => INTERVAL,
            Some(_) => WATCHED_INTERVAL,
            None => HIDDEN_INTERVAL,
        };
        self.ended.and_then(|at| interval.checked_sub(at.elapsed()))
    }

    /// Looks again without waiting for the next run, and measures the folders whose size is old.
    pub fn refresh(&mut self) {
        self.wants_run = true;
    }

    pub fn stop(&mut self) {
        if let Some(run) = &self.run {
            run.stop.store(true, Ordering::Relaxed);
        }
    }

    #[cfg(test)]
    pub fn set(&mut self, mut listing: Listing, worktrees: &[(&str, &str)]) {
        let own = |(folder, id): &(&str, &str)| ((*folder).to_owned(), (*id).to_owned());
        listing.group(&worktrees.iter().map(own).collect());
        self.latest = Some(listing);
        self.revision += 1;
    }
}

/// Persisted scan index (private file since commands may contain secrets).
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Index {
    rules: u32,
    server: String,
    /// The rows that were read: those after `low`, up to `high`.
    low: i64,
    high: i64,
    /// When `high` was reached, in Unix seconds.
    read_at: i64,
    /// The `.scratch` folders that were listed by then.
    roots: BTreeSet<String>,
    links: HashMap<String, Link>,
    sizes: HashMap<String, Measured>,
}

impl Index {
    fn load(server: &str) -> Self {
        let text = state_dir().and_then(|dir| std::fs::read(dir.join(INDEX_FILE)).ok());
        let index = text.and_then(|text| serde_json::from_slice::<Self>(&text).ok());
        let is_usable = |index: &Self| index.server == server && index.rules == RULES;
        index.filter(is_usable).unwrap_or_else(|| Self {
            rules: RULES,
            server: server.to_owned(),
            ..Self::default()
        })
    }

    /// Drops what is about entries that are gone, or that another one with the same path replaced.
    fn keep_only(&mut self, entries: &[Entry]) {
        let born: HashMap<&str, i64> = entries.iter().map(|e| (e.path.as_str(), e.born)).collect();
        self.links.retain(|path, link| born.get(path.as_str()) == Some(&link.born));
        self.sizes.retain(|path, _| born.contains_key(path.as_str()));
    }

    fn save(&self) {
        if cfg!(test) {
            return;
        }
        // What is found out without a daemon must not replace what is known about the last one.
        if self.server.is_empty() {
            return;
        }
        let (Some(dir), Ok(text)) = (state_dir(), serde_json::to_vec(self)) else {
            return;
        };
        if let Err(error) = write_private(&dir, INDEX_FILE, &text) {
            log::warn!("cannot save which workspace made what: {error}");
        }
    }
}

/// What is known, kept from run to run.
#[derive(Default)]
struct Store {
    index: Index,
    /// Accumulated scan time since last save.
    unsaved: Duration,
}

impl Store {
    /// Loads the index of another daemon. Without one, the last index is kept for when it is back.
    fn turn_to(&mut self, server: Option<&str>) {
        let server = server.unwrap_or(&self.index.server);
        if self.index.rules != RULES || self.index.server != server {
            *self = Self { index: Index::load(server), unsaved: Duration::ZERO };
        }
    }

    /// Counts the time since `began`, and saves when much would be lost.
    fn worked(&mut self, began: &mut Instant) {
        self.unsaved += began.elapsed();
        *began = Instant::now();
        if self.unsaved >= UNSAVED_WORK {
            self.index.save();
            self.unsaved = Duration::ZERO;
        }
    }
}

/// Does `work` for each number below `count` on a few threads, each with a state of its own, and
/// passes the results on as they come, until `each` returns false.
pub(crate) fn spread<S, T: Send>(
    count: usize,
    state: impl Fn() -> S + Sync,
    work: impl Fn(&mut S, usize) -> T + Sync,
    mut each: impl FnMut(usize, T) -> bool,
) {
    let cores = std::thread::available_parallelism().map_or(1, usize::from);
    let threads = (cores / 4).clamp(1, MAX_THREADS).min(count);
    let next = AtomicUsize::new(0);
    let (tx, results) = crossbeam_channel::bounded(threads);
    std::thread::scope(|scope| {
        for _ in 0..threads {
            let (tx, next, state, work) = (tx.clone(), &next, &state, &work);
            let run = move || {
                let mut own = state();
                loop {
                    let at = next.fetch_add(1, Ordering::Relaxed);
                    if at >= count || tx.send((at, work(&mut own, at))).is_err() {
                        return;
                    }
                }
            };
            let thread = std::thread::Builder::new().name("hexu-scratch".into());
            if let Err(error) = thread.spawn_scoped(scope, run) {
                log::warn!("cannot start a thread for scratch files: {error}");
            }
        }
        drop(tx);
        // Leaving the loop drops the receiver, which ends the threads.
        for (at, result) in results {
            if !each(at, result) {
                break;
            }
        }
    });
}

/// Rows after the first number, up to the second.
type Page = (i64, i64);

struct Worker {
    tx: Sender<Listing>,
    /// Reclaims an unconsumed listing before sending a newer one.
    untaken: Receiver<Listing>,
    stop: Arc<AtomicBool>,
    ctx: egui::Context,
    home: PathBuf,
    worktrees: Mutex<HashMap<String, String>>,
    /// Live `(path_prefix, agent_id, process_name)` from active tracked processes' open FDs and cwds.
    live_refs: Vec<(String, String, String)>,
    /// Whether the entries were shown when the run started.
    shown: bool,
    /// Whose entries were shown then.
    watched: Option<Owner>,
}

impl Worker {
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    fn send(&self, listing: &Listing) {
        let mut listing = listing.clone();
        listing.entries.retain(Entry::is_listed);
        let worktrees = self.worktrees.lock().unwrap_or_else(PoisonError::into_inner);
        listing.group(&worktrees);
        drop(worktrees);
        let _ = self.untaken.try_recv();
        let _ = self.tx.try_send(listing);
        self.ctx.request_repaint();
    }

    fn run(&self, store: &mut Store, places: Places, server: Option<&str>) {
        perf::lower_worker_thread_priority();
        let mut began = Instant::now();
        store.turn_to(server);
        let expanded_places = places::with_worktrees(places);
        let daemon = server.and_then(|_| daemon_root());
        let mut listing = Listing {
            entries: list_entries(&expanded_places, &self.home, &session_folders(), daemon.as_deref()),
            ..Listing::default()
        };
        store.index.keep_only(&listing.entries);
        for entry in &mut listing.entries {
            entry.link = store.index.links.get(&entry.path).cloned();
            if entry.is_dir {
                entry.bytes = store.index.sizes.get(&entry.path).map(|size| size.bytes);
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        match History::open(server) {
            Ok(history) => {
                if let Err(error) = self.link(&history, &expanded_places, &mut store.index, &mut listing) {
                    log::warn!("cannot read the history of the daemon: {error}");
                    listing.problem = Some("The daemon’s history could not be read.");
                }
                store.worked(&mut began);
            }
            Err(problem) => {
                listing.problem = Some(problem);
                // The names of their agents and workspaces are in the history.
                listing.entries.iter_mut().for_each(|entry| entry.link = None);
                link_git_dirs(&mut listing.entries, &expanded_places);
                self.send(&listing);
            }
        }
        #[cfg(target_arch = "wasm32")]
        let _ = (server, &mut began);
        self.measure(store, &mut listing);
        listing.progress = Progress::Idle;
        self.send(&listing);
    }

    /// Reads what is new in the history, then what is older, as far back as the oldest entry.
    #[cfg(not(target_arch = "wasm32"))]
    fn link(
        &self,
        history: &History,
        places: &Places,
        index: &mut Index,
        listing: &mut Listing,
    ) -> rusqlite::Result<()> {
        {
            let mut wt = self.worktrees.lock().unwrap_or_else(PoisonError::into_inner);
            history.merge_historical_worktrees(&mut wt, listing)?;
        }
        history.link_direct(&mut listing.entries, places)?;
        link_live_process_refs(&mut listing.entries, &self.live_refs);
        link_git_dirs(&mut listing.entries, places);
        history.read_names(listing)?;
        self.send(listing);

        let newest = history.newest_row()?;
        let roots: BTreeSet<String> = listing.entries.iter().filter_map(|e| e.folder.clone()).collect();
        // What was already there in a folder that is new to the index has not been looked for.
        let missed = listing.entries.iter().any(|entry| {
            let root = entry.folder.as_ref().filter(|root| !index.roots.contains(*root));
            root.is_some() && entry.born < index.read_at
        });
        if newest < index.high || index.high == 0 {
            (index.low, index.high) = (newest, newest);
        } else if missed {
            index.low = index.high;
        }
        let started = jiff::Timestamp::now().as_second();
        let names = Names::new(&self.home, &listing.entries);
        // Commands of the last page may have gone on to make something since.
        let mut from = (index.high - PAGE).max(index.low);
        let mut newer: Vec<Page> = Vec::new();
        while from < newest {
            newer.push((from, (from + PAGE).min(newest)));
            from += PAGE;
        }
        self.read(history, &names, &newer, i64::MIN, index, listing)?;
        if self.stopped() {
            return Ok(());
        }
        (index.read_at, index.roots) = (started, roots);
        propagate_sibling_links(&mut listing.entries);
        history.read_names(listing)?;
        self.send(listing);

        let oldest = listing.entries.iter().map(|entry| entry.born).min().unwrap_or(started);
        let mut to = index.low;
        let mut older: Vec<Page> = Vec::new();
        while to > 0 {
            older.push(((to - PAGE).max(0), to));
            to -= PAGE;
        }
        self.read(history, &names, &older, oldest - LEAD_SECS, index, listing)?;
        propagate_sibling_links(&mut listing.entries);
        history.read_names(listing)
    }

    /// Reads contiguous `pages` until reaching a page older than `since`.
    #[cfg(not(target_arch = "wasm32"))]
    fn read<'a>(
        &self,
        history: &History,
        names: &'a Names,
        pages: &[Page],
        since: i64,
        index: &mut Index,
        listing: &mut Listing,
    ) -> rusqlite::Result<()> {
        let (file, enough) = (history.file.as_path(), AtomicBool::new(false));
        let read = |reader: &mut Option<Reader<'a>>, at: usize| {
            if self.stopped() || enough.load(Ordering::Relaxed) {
                return Ok(None);
            }
            let reader = match reader {
                Some(reader) => reader,
                none => none.insert(Reader::open(file, names)?),
            };
            let (from, to) = pages[at];
            let time = reader.history.time_of(to)?;
            if time.is_some_and(|time| time < since) {
                enough.store(true, Ordering::Relaxed);
                return Ok(None);
            }
            Ok(Some((time, reader.read(from, to)?)))
        };
        let mut done = vec![false; pages.len()];
        let (mut reached, mut reported, mut result) = (0, Instant::now(), Ok(()));
        spread(pages.len(), || None, read, |at, page| {
            let (time, links) = match page {
                Ok(Some(page)) => page,
                Ok(None) => return true,
                Err(error) => {
                    result = Err(error);
                    return false;
                }
            };
            for (entry, link) in links {
                let entry = &mut listing.entries[entry];
                let known = index.links.entry(entry.path.clone());
                known.and_modify(|old| old.unite(link.clone())).or_insert_with(|| link.clone());
                match &mut entry.link {
                    Some(old) => old.unite(link),
                    none => *none = Some(link),
                }
            }
            done[at] = true;
            // A run that is stopped goes on from here, so no page may be missing before it.
            while done.get(reached) == Some(&true) {
                index.low = index.low.min(pages[reached].0);
                index.high = index.high.max(pages[reached].1);
                reached += 1;
            }
            if reported.elapsed() >= REPORT {
                if let Some(time) = time {
                    listing.progress = Progress::Reading(time);
                }
                if let Err(error) = history.read_names(listing) {
                    result = Err(error);
                    return false;
                }
                self.send(listing);
                reported = Instant::now();
            }
            true
        });
        result
    }

    /// Measures the folders whose size is not known, and of those that are shown also the ones whose
    /// size is old.
    fn measure(&self, store: &mut Store, listing: &mut Listing) {
        perf::make_thread_idle();
        let now = jiff::Timestamp::now().as_second();
        let worktrees = self.worktrees.lock().unwrap_or_else(PoisonError::into_inner);
        let is_shown = |entry: &Entry| {
            self.shown || self.watched.as_ref().is_some_and(|by| *by == listing.owner_of(entry, &worktrees))
        };
        let is_due = |entry: &&(usize, &Entry)| {
            let size = store.index.sizes.get(&entry.1.path);
            entry.1.is_dir
                && entry.1.is_listed()
                && size.is_none_or(|size| size.is_due(now) && is_shown(entry.1))
        };
        let mut due: Vec<_> = listing.entries.iter().enumerate().filter(|e| is_due(&e)).collect();
        drop(worktrees);
        // Sizes that are not known yet go first.
        due.sort_by_key(|(_, entry)| (entry.bytes.is_some(), std::cmp::Reverse(entry.born)));
        let due: Vec<_> =
            due.into_iter().map(|(at, entry)| (at, entry.path.clone(), entry.on_disk())).collect();
        let measure = |(): &mut (), at: usize| {
            let began = Instant::now();
            let bytes = size_of(Path::new(&due[at].2), &self.stop)?;
            Some((bytes, i64::try_from(began.elapsed().as_secs()).unwrap_or(i64::MAX)))
        };
        let (mut left, mut began, mut reported) = (due.len(), Instant::now(), Instant::now());
        spread(due.len(), || (), measure, |at, size| {
            let Some((bytes, took_secs)) = size else {
                return false;
            };
            let (entry, path, _) = &due[at];
            let at = jiff::Timestamp::now().as_second();
            store.index.sizes.insert(path.clone(), Measured { bytes, at, took_secs });
            listing.entries[*entry].bytes = Some(bytes);
            left -= 1;
            if reported.elapsed() >= REPORT {
                listing.progress = Progress::Measuring(left);
                self.send(listing);
                store.worked(&mut began);
                reported = Instant::now();
            }
            true
        });
        store.worked(&mut began);
    }
}

/// Disk usage and hard link identity (`None` if owned by another user).
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn own_use(meta: &std::fs::Metadata) -> Option<(u64, Option<(u64, u64)>)> {
    use std::os::unix::fs::MetadataExt as _;
    // SAFETY: the call takes nothing and cannot fail.
    let me = unsafe { libc::getuid() };
    let shared = !meta.is_dir() && meta.nlink() > 1;
    (meta.uid() == me).then(|| (meta.blocks() * 512, shared.then(|| (meta.dev(), meta.ino()))))
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(crate) fn own_use(meta: &std::fs::Metadata) -> Option<(u64, Option<(u64, u64)>)> {
    Some((meta.len(), None))
}

/// Recursive disk usage of `folder` (`None` if cancelled).
pub(crate) fn size_of(folder: &Path, stop: &AtomicBool) -> Option<u64> {
    let (mut bytes, mut counted, mut left) = (0, HashSet::new(), vec![folder.to_owned()]);
    while let Some(folder) = left.pop() {
        for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
            if stop.load(Ordering::Relaxed) {
                return None;
            }
            let Ok(meta) = entry.metadata() else { continue };
            if let Some((size, shared)) = own_use(&meta)
                && shared.is_none_or(|id| counted.insert(id))
            {
                bytes += size;
            }
            if meta.is_dir() {
                left.push(entry.path());
            }
        }
    }
    Some(bytes)
}

pub(crate) fn unix_secs(time: std::io::Result<std::time::SystemTime>) -> Option<i64> {
    let since = time.ok()?.duration_since(std::time::UNIX_EPOCH).ok()?;
    i64::try_from(since.as_secs()).ok()
}

/// Adds what `dir` holds, and shows it below `shown`. It is read below `root`.
fn list_into(
    entries: &mut Vec<Entry>,
    dir: &Path,
    shown: &str,
    folder: Option<&str>,
    root: Option<&Arc<str>>,
) {
    let read = root.map_or_else(|| dir.to_owned(), |root| below(root, dir));
    for entry in std::fs::read_dir(read).into_iter().flatten().flatten() {
        let path = dir.join(entry.file_name());
        let (Ok(meta), Some(name), Some(text)) =
            (entry.metadata(), path.file_name(), path.to_str())
        else {
            continue;
        };
        let Some((bytes, _)) = own_use(&meta) else {
            continue;
        };
        let born = unix_secs(meta.created()).or_else(|| unix_secs(meta.modified()));
        entries.push(Entry {
            shown: format!("{shown}/{}", name.to_string_lossy()),
            path: text.to_owned(),
            folder: folder.map(str::to_owned),
            born: born.unwrap_or_default(),
            bytes: (!meta.is_dir()).then_some(bytes),
            link: None,
            is_dir: meta.is_dir(),
            root: root.cloned(),
        });
    }
}

/// The absolute path `folder` inside `root`.
fn below(root: &str, folder: &Path) -> PathBuf {
    Path::new(root).join(folder.strip_prefix("/").unwrap_or(folder))
}

/// System temporary directory (`/tmp` on Unix, `%TEMP%` on Windows).
fn system_temp_dir() -> PathBuf {
    #[cfg(windows)]
    {
        std::env::temp_dir()
    }
    #[cfg(not(windows))]
    {
        PathBuf::from(TMP)
    }
}

/// The folders that agents of all projects share: as they are written, and with links followed.
fn shared_folders(home: &Path) -> [(PathBuf, PathBuf); 3] {
    [system_temp_dir(), VAR_TMP.into(), home.join(CACHE)].map(|folder: PathBuf| {
        let real = folder.canonicalize().unwrap_or_else(|_| folder.clone());
        (folder, real)
    })
}

/// Whether `path` is in a folder that agents of all projects share, or looks like it.
fn is_shared(path: &str) -> bool {
    path.starts_with("/tmp/") || path.starts_with("/var/tmp/") || path.contains("/.cache/")
}

/// The session of Antigravity that `path` is a scratch file of.
fn session_of(path: &str) -> Option<&str> {
    let (before, _) = path.split_once("/scratch/")?;
    let (folder, session) = before.rsplit_once('/')?;
    folder.ends_with("/brain").then_some(session)
}

/// Whether `path` can be an entry, or in one.
pub(crate) fn can_be_entry(path: &str) -> bool {
    is_shared(path) || path.contains("/.scratch/") || session_of(path).is_some()
}

/// The folders with a folder for each session of Antigravity, of all accounts.
fn session_folders() -> Vec<PathBuf> {
    let homes = crate::agent_data::homes().into_iter();
    homes.filter(|(provider, _)| *provider == "antigravity").map(|(_, home)| home.join("brain")).collect()
}

/// The root folder as the daemon sees it. It can have filesystems of its own for shared folders.
fn daemon_root() -> Option<String> {
    #[derive(Deserialize)]
    struct Running {
        pid: u32,
    }
    if !cfg!(target_os = "linux") {
        return None;
    }
    let text = std::fs::read(places::paseo_home()?.join("paseo.pid")).ok()?;
    let Running { pid } = serde_json::from_slice(&text).ok()?;
    Some(format!("/proc/{pid}/root"))
}

/// Whether `folder` is another one below `root`. Not when either cannot be read.
#[cfg(unix)]
fn is_replaced(root: &str, folder: &Path) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    let id = |path: &Path| std::fs::metadata(path).ok().map(|meta| (meta.dev(), meta.ino()));
    id(&below(root, folder)).zip(id(folder)).is_some_and(|(theirs, ours)| theirs != ours)
}

#[cfg(not(unix))]
fn is_replaced(_: &str, _: &Path) -> bool {
    false
}

/// Everything of this user in the shared folders as the daemon sees them, in `.scratch` of every place
/// and of the home folder, and in the scratch folders of `sessions`.
fn list_entries(places: &Places, home: &Path, sessions: &[PathBuf], daemon: Option<&str>) -> Vec<Entry> {
    let (mut entries, mut seen) = (Vec::new(), HashSet::new());
    for ((_, real), shown) in shared_folders(home).into_iter().zip([TMP, VAR_TMP, "~/.cache"]) {
        if seen.insert(real.clone()) {
            let root = daemon.filter(|root| is_replaced(root, &real)).map(Arc::from);
            list_into(&mut entries, &real, shown, None, root.as_ref());
        }
    }
    // Claude Code keeps one folder per session in `claude-<user>/<folder>/`.
    let is_claude = |entry: &Entry| {
        let user = entry.shown.strip_prefix("/tmp/claude-");
        entry.is_dir && user.is_some_and(|user| user.bytes().all(|b| b.is_ascii_digit()))
    };
    let (claude, mut entries): (Vec<_>, Vec<_>) = entries.into_iter().partition(is_claude);
    for claude in claude {
        let (mut folders, root) = (Vec::new(), claude.root.as_ref());
        list_into(&mut folders, Path::new(&claude.path), &claude.shown, None, root);
        for folder in folders {
            if folder.is_dir {
                list_into(&mut entries, Path::new(&folder.path), &folder.shown, None, root);
            } else {
                entries.push(folder);
            }
        }
    }
    for folder in places.keys() {
        if let Ok(dir) = Path::new(folder).join(SCRATCH).canonicalize()
            && seen.insert(dir.clone())
        {
            list_into(&mut entries, &dir, SCRATCH, Some(folder), None);
        }
    }
    if let Ok(dir) = home.join(SCRATCH).canonicalize()
        && seen.insert(dir.clone())
    {
        list_into(&mut entries, &dir, "~/.scratch", home.to_str(), None);
    }
    for folder in sessions {
        // Accounts can share it through a link.
        let Ok(folder) = folder.canonicalize() else { continue };
        if seen.insert(folder.clone()) {
            for session in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
                list_into(&mut entries, &session.path().join("scratch"), SHOWN_SESSION, None, None);
            }
        }
    }
    entries
}

/// A tool call as the daemon keeps it. Its output is left out, since what it shows need not be
/// what it made.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Call {
    timestamp: String,
    item: CallItem,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct CallItem {
    name: String,
    detail: Detail,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Detail {
    #[serde(rename = "type")]
    kind: String,
    command: Value,
    cwd: Value,
    workdir: Value,
    directory: Value,
    file_path: Value,
    path: Value,
    paths: Value,
    target: Value,
    /// What was written, or for a call that reads, what was read.
    content: Value,
    new_string: Value,
    input: Value,
}

fn push_strings<'a>(value: &'a Value, texts: &mut Vec<&'a str>) {
    match value {
        Value::String(text) => texts.push(text),
        Value::Array(values) => values.iter().for_each(|value| push_strings(value, texts)),
        Value::Object(values) => values.values().for_each(|value| push_strings(value, texts)),
        _ => {}
    }
}

impl Call {
    fn texts(&self) -> Vec<&str> {
        let detail = &self.item.detail;
        let mut texts = Vec::new();
        for value in [
            &detail.file_path,
            &detail.path,
            &detail.paths,
            &detail.target,
            &detail.command,
            &detail.cwd,
            &detail.workdir,
            &detail.directory,
            &detail.new_string,
            &detail.input,
        ] {
            push_strings(value, &mut texts);
        }
        if detail.kind != "read" {
            push_strings(&detail.content, &mut texts);
        }
        texts
    }

    /// What the agent did, in one line.
    fn action(&self) -> String {
        let mut texts = Vec::new();
        push_strings(&self.item.detail.command, &mut texts);
        let command = texts.join(" ");
        if !command.trim().is_empty() {
            // Where a command runs says less than what follows.
            let mut command = command.trim();
            if command.starts_with("cd ")
                && let Some((_, rest)) = command.split_once(['\n', ';']).into_iter()
                    .chain(command.split_once("&&"))
                    .min_by_key(|(folder, _)| folder.len())
                && !rest.trim().is_empty()
            {
                command = rest.trim();
            }
            return single_line_summary(command, 200);
        }
        let verb = match self.item.detail.kind.as_str() {
            "read" => "Read",
            "write" => "Write",
            "edit" => "Edit",
            _ => self.item.name.as_str(),
        };
        let file = self.item.detail.file_path.as_str().unwrap_or_default();
        single_line_summary(&format!("{verb} {file}"), 200)
    }
}

/// What the entries are called.
struct Names {
    home: String,
    /// The folders that agents of all projects share, as they are written and with links followed.
    shared: [(String, String); 3],
    /// The position of each entry and when it was made, by its path.
    entries: BTreeMap<String, (usize, i64)>,
}

impl Names {
    fn new(home: &Path, entries: &[Entry]) -> Self {
        let text = |path: PathBuf| path.to_string_lossy().into_owned();
        let entries = entries.iter().enumerate();
        Self {
            home: home.to_string_lossy().into_owned(),
            shared: shared_folders(home).map(|(folder, real)| (text(folder), text(real))),
            entries: entries.map(|(at, e)| (e.path.clone(), (at, e.born))).collect(),
        }
    }

    /// `word` as an absolute path.
    fn absolute(&self, word: &str, cwd: &str) -> String {
        let in_home = ["~/", "$HOME/", "${HOME}/"].iter().find_map(|home| word.strip_prefix(home));
        match in_home {
            Some(rest) => format!("{}/{rest}", self.home),
            None if word.starts_with('/') => format!("/{}", word.trim_start_matches('/')),
            None => format!("{cwd}/{word}"),
        }
    }

    /// Adds the entry that `path` is, or is in.
    fn find(&self, path: &str, at: i64, named: &mut BTreeMap<usize, i64>) {
        let placeholder = path.find(['$', '{', '*', '?']).into_iter().chain(path.find("XXX")).min();
        let Some(end) = placeholder else {
            let within = path.match_indices('/').map(|(at, _)| &path[..at]).chain([path]);
            named.extend(within.filter_map(|path| self.entries.get(path).copied()));
            return;
        };
        let start = &path[..end];
        let Some((folder, name)) = start.rsplit_once('/') else {
            return;
        };
        self.find(folder, at, named);
        // A pattern can only match what is already there.
        if path[end..].starts_with(['*', '?']) || name.len() < MIN_TEMPLATE_CHARS {
            return;
        }
        let from = (std::ops::Bound::Included(start), std::ops::Bound::Unbounded);
        let alike = self.entries.range::<str, _>(from);
        for (path, (entry, born)) in alike.take_while(|(path, _)| path.starts_with(start)) {
            if !path[end..].contains('/') && born.abs_diff(at) < TEMPLATE_SECS {
                named.insert(*entry, *born);
            }
        }
    }
}

/// Whether names without a folder are entries there.
fn holds_entries(cwd: &str) -> bool {
    [TMP, VAR_TMP].contains(&cwd) || cwd.ends_with("/.scratch") || cwd.ends_with("/.cache")
}

/// Whether `text` can name an entry from outside the folders that hold them.
fn can_name(text: &str) -> bool {
    ["/tmp", ".scratch", ".cache", "/scratch/"].iter().any(|part| text.contains(part))
}

/// Finds the entries that tool calls name.
struct Linker<'a> {
    names: &'a Names,
    /// `.scratch` folders as written, with links followed.
    resolved: HashMap<String, Option<String>>,
    /// By the position of the entry.
    links: HashMap<usize, Link>,
}

impl<'a> Linker<'a> {
    fn new(names: &'a Names) -> Self {
        Self { names, resolved: HashMap::new(), links: HashMap::new() }
    }

    /// `path` with the links to the folder that holds entries followed, when it is in one.
    fn resolve(&mut self, path: &str) -> Option<String> {
        if let Some((before, rest)) = path.split_once("/.scratch/") {
            let resolved = self.resolved.entry(before.to_owned()).or_insert_with_key(|folder| {
                let real = Path::new(folder).join(SCRATCH).canonicalize().ok()?;
                real.to_str().map(str::to_owned)
            });
            return Some(format!("{}/{rest}", resolved.as_ref()?));
        }
        // The home folder can be in `/tmp`, so the cache folder goes first.
        let mut shared = self.names.shared.iter().rev();
        let within = shared.find_map(|(folder, real)| {
            Some(format!("{real}/{}", path.strip_prefix(folder.as_str())?.strip_prefix('/')?))
        });
        within.or_else(|| session_of(path).map(|_| path.to_owned()))
    }

    /// Finds paths in `text` with shell parsing that tracks `cd`.
    fn find_all(&mut self, text: &str, cwd: &str, at: i64, named: &mut BTreeMap<usize, i64>) {
        if !holds_entries(cwd) && !can_name(text) {
            return;
        }
        let mut cwd = cwd.to_owned();
        let mut after_cd = false;
        let mut after_mktemp_t = false;
        let ends_word = |c: char| c.is_whitespace() || "\"'`=:;,|&<>()[]\\".contains(c);
        for word in text.split(ends_word) {
            let word = word.trim_start_matches(['@', '-']).trim_end_matches(['.', '/']);
            if word.is_empty() {
                continue;
            }
            if after_cd {
                cwd = self.names.absolute(word, &cwd);
            }
            if after_mktemp_t && !word.contains('/') {
                let candidate = format!("{}/{word}", self.names.shared[0].1);
                self.names.find(&candidate, at, named);
            }
            after_mktemp_t = word == "t" && text.contains("mktemp");
            after_cd = word == "cd" || word == "pushd";
            let is_name =
                holds_entries(&cwd) && word.len() >= 4 && word.contains(['.', '-', '_', '/']);
            let folders = ["tmp/", ".cache/", "scratch/"];
            if (is_name || folders.iter().any(|part| word.contains(part)))
                && let Some(path) = self.resolve(&self.names.absolute(word, &cwd))
            {
                self.names.find(&path, at, named);
            }
        }
    }

    fn add(&mut self, agent: &Agent, call: &Call) {
        let Ok(at) = call.timestamp.parse::<jiff::Timestamp>() else {
            return;
        };
        let at = at.as_second();
        let cwd = call
            .item
            .detail
            .cwd
            .as_str()
            .or_else(|| call.item.detail.workdir.as_str())
            .or_else(|| call.item.detail.directory.as_str())
            .filter(|cwd| cwd.starts_with('/'));
        let cwd = cwd.unwrap_or(&agent.cwd).trim_end_matches('/');
        let mut named = BTreeMap::new();
        for text in call.texts() {
            self.find_all(text, cwd, at, &mut named);
        }
        if named.is_empty() {
            return;
        }
        let penalty = if call.item.detail.kind == "read" { READ_PENALTY_SECS } else { 0 };
        let action = call.action();
        for (entry, born) in named {
            let link = Link {
                agent: agent.id.clone(),
                subagent: agent.subagent.clone(),
                at,
                action: action.clone(),
                distance: born.abs_diff(at).saturating_add(penalty),
                born,
                others: BTreeSet::new(),
            };
            match self.links.entry(entry) {
                std::collections::hash_map::Entry::Occupied(old) => old.into_mut().unite(link),
                std::collections::hash_map::Entry::Vacant(free) => {
                    free.insert(link);
                }
            }
        }
    }
}

struct Agent {
    id: String,
    cwd: String,
    subagent: Option<String>,
}

/// Finds links in the history on one thread.
#[cfg(not(target_arch = "wasm32"))]
mod native_history {
use super::*;

pub(super) struct Reader<'a> {
    pub(super) history: History,
    /// The agent of each scope of the timeline.
    agents: HashMap<i64, Option<Agent>>,
    linker: Linker<'a>,
}

impl<'a> Reader<'a> {
    pub(super) fn open(file: &Path, names: &'a Names) -> rusqlite::Result<Self> {
        let history = History::over(History::connect(file)?, file)?;
        Ok(Self { history, agents: HashMap::new(), linker: Linker::new(names) })
    }

    /// The links in the tool calls of the rows after `from`, up to `to`.
    pub(super) fn read(&mut self, from: i64, to: i64) -> rusqlite::Result<HashMap<usize, Link>> {
        let tx = self.history.db.unchecked_transaction()?;
        // Most of the time went to searching the rows in SQL, so that is done here.
        let mut query = tx.prepare_cached(
            "SELECT scope_id, row FROM timeline_rows
             WHERE rowid > ?1 AND rowid <= ?2 AND item_type = 'tool_call'",
        )?;
        let mut rows = query.query(params![from, to])?;
        while let Some(row) = rows.next()? {
            let scope = row.get(0)?;
            let agent = match self.agents.entry(scope) {
                std::collections::hash_map::Entry::Occupied(known) => known.into_mut(),
                std::collections::hash_map::Entry::Vacant(free) => {
                    free.insert(self.history.agent_of(scope)?)
                }
            };
            let Some(agent) = agent else { continue };
            let text = row.get_ref(1)?.as_str()?;
            if (can_name(text) || holds_entries(&agent.cwd))
                && let Ok(call) = serde_json::from_str(text)
            {
                self.linker.add(agent, &call);
            }
        }
        drop(rows);
        drop(query);
        tx.commit()?;
        Ok(std::mem::take(&mut self.linker.links))
    }
}

/// Local daemon SQLite database opened read-only.
pub(crate) struct History {
    pub(crate) db: Connection,
    pub(super) file: PathBuf,
    pub(crate) has_subagent_cols: bool,
}

impl History {
    pub(crate) fn open(server: Option<&str>) -> Result<Self, &'static str> {
        const MISSING: &str = "This daemon keeps no history on this computer.";
        let home = places::paseo_home().ok_or(MISSING)?;
        let id = std::fs::read_to_string(home.join("server-id")).map_err(|_| MISSING)?;
        if server != Some(id.trim()) {
            return Err(MISSING);
        }
        Self::open_file(&home.join("paseo.db"))
    }

    pub(crate) fn open_file(path: &Path) -> Result<Self, &'static str> {
        const UNREADABLE: &str = "The daemon’s history could not be read.";
        let unreadable = |error: rusqlite::Error| {
            log::warn!("cannot open the history of the daemon: {error}");
            UNREADABLE
        };
        let db = Self::connect(path).map_err(unreadable)?;
        for (module, known) in KNOWN_LAYOUT {
            let query = "SELECT min_reader_version FROM schema_versions WHERE module = ?1";
            let needed = db.query_row(query, [module], |row| row.get::<_, i64>(0));
            if needed.optional().map_err(unreadable)?.is_some_and(|needed| needed > known) {
                return Err("This version of the daemon keeps its history in a form that is not known here.");
            }
        }
        Self::over(db, path).map_err(unreadable)
    }

    /// The history that `db`, a connection to `path`, reads.
    fn over(db: Connection, path: &Path) -> rusqlite::Result<Self> {
        paseo_tables::create_views(&db)?;
        let has_subagent_cols = Self::detect_subagent_cols(&db);
        Ok(Self { db, file: path.to_owned(), has_subagent_cols })
    }

    fn detect_subagent_cols(db: &Connection) -> bool {
        let Ok(mut stmt) = db.prepare("PRAGMA table_info(timeline_scopes)") else {
            return false;
        };
        let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(1)) else {
            return false;
        };
        let cols: HashSet<String> = rows.flatten().collect();
        cols.contains("subagent_id") && cols.contains("descriptor")
    }

    pub(crate) fn connect(path: &Path) -> rusqlite::Result<Connection> {
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let db = Connection::open_with_flags(path, flags)?;
        db.busy_timeout(Duration::from_secs(5))?;
        crate::timeline_cache::configure_read_only_db(&db, 32_768, false);
        Ok(db)
    }

    pub(crate) fn newest_row(&self) -> rusqlite::Result<i64> {
        self.db.query_row("SELECT coalesce(max(rowid), 0) FROM timeline_rows", [], |row| row.get(0))
    }

    /// The time of the first row from `row` on, in Unix seconds.
    pub(super) fn time_of(&self, row: i64) -> rusqlite::Result<Option<i64>> {
        let query = "SELECT json_extract(row, '$.timestamp') FROM timeline_rows
                     WHERE rowid >= ?1 ORDER BY rowid LIMIT 1";
        let time = self.db.query_row(query, [row], |row| row.get::<_, Option<String>>(0));
        let time = time.optional()?.flatten();
        Ok(time.and_then(|time| Some(time.parse::<jiff::Timestamp>().ok()?.as_second())))
    }

    /// Agent (and optional subagent) for a timeline scope.
    pub(super) fn agent_of(&self, scope: i64) -> rusqlite::Result<Option<Agent>> {
        if self.has_subagent_cols {
            let mut query = self.db.prepare_cached(
                "SELECT s.agent_id,
                        s.subagent_id,
                        coalesce(nullif(json_extract(s.descriptor, '$.title'), ''),
                                 nullif(json_extract(s.descriptor, '$.role'), ''),
                                 s.subagent_id),
                        coalesce(nullif(json_extract(s.descriptor, '$.cwd'), ''),
                                 nullif(json_extract(s.descriptor, '$.worktreePath'), ''),
                                 json_extract(a.record, '$.cwd'))
                 FROM timeline_scopes s
                 LEFT JOIN paseo_agents a ON a.id = s.agent_id
                 WHERE s.id = ?1",
            )?;
            let agent = query.query_row([scope], |row| {
                let sub_id: Option<String> = row.get(1)?;
                let sub_label: Option<String> = row.get(2)?;
                let cwd: Option<String> = row.get(3)?;
                Ok(Agent {
                    id: row.get(0)?,
                    cwd: cwd.unwrap_or_default(),
                    subagent: sub_id.and(sub_label),
                })
            });
            return agent.optional();
        }
        let mut query = self.db.prepare_cached(
            "SELECT s.agent_id, json_extract(a.record, '$.cwd') FROM timeline_scopes s
             LEFT JOIN paseo_agents a ON a.id = s.agent_id WHERE s.id = ?1",
        )?;
        let agent = query.query_row([scope], |row| {
            let cwd: Option<String> = row.get(1)?;
            Ok(Agent { id: row.get(0)?, cwd: cwd.unwrap_or_default(), subagent: None })
        });
        agent.optional()
    }

    /// Adds archived/historical workspace worktree paths so `.scratch` entries inside them
    /// resolve to their workspace instead of falling back to a plain folder.
    pub(super) fn merge_historical_worktrees(
        &self,
        worktrees: &mut HashMap<String, String>,
        listing: &mut Listing,
    ) -> rusqlite::Result<()> {
        let mut stmt = self.db.prepare_cached(
            "SELECT id, cwd,
                    coalesce(json_extract(record, '$.title'), json_extract(record, '$.displayName')),
                    json_extract(record, '$.worktreeRoot'),
                    json_extract(record, '$.mainRepoRoot'),
                    coalesce(json_extract(record, '$.archivedAt'), '') <> ''
             FROM paseo_workspaces",
        )?;
        let mut candidates: HashMap<String, Option<(String, WorkspaceName)>> = HashMap::new();
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let id: String = row.get(0)?;
            let cwd = normalize_folder_path(&row.get::<_, String>(1)?);
            let title: String = row.get::<_, Option<String>>(2)?.unwrap_or_default();
            let wt_root: Option<String> = row.get(3)?;
            let main_root: Option<String> = row.get(4)?;
            let archived: bool = row.get(5)?;
            let ws_name = WorkspaceName { title, cwd: cwd.clone(), archived };
            let main_norm = main_root.as_deref().map(normalize_folder_path);
            for path in std::iter::once(cwd).chain(wt_root.map(|w| normalize_folder_path(&w))) {
                if path.is_empty() || main_norm.as_deref() == Some(path.as_str()) {
                    continue;
                }
                if worktrees.contains_key(&path) {
                    continue;
                }
                candidates
                    .entry(path)
                    .and_modify(|slot| *slot = None)
                    .or_insert(Some((id.clone(), ws_name.clone())));
            }
        }
        for (path, owner) in candidates {
            if let Some((id, ws_name)) = owner {
                worktrees.insert(path, id.clone());
                listing.workspaces.entry(id).or_insert(ws_name);
            }
        }
        Ok(())
    }

    /// Fast O(1) catalog matching before scanning the timeline:
    /// - Provider session handles (Claude, Codex, Antigravity, OpenCode, Cursor, Grok, etc.)
    /// - Agent IDs, workspace IDs, and subagent IDs embedded in filenames/paths
    /// - Claude `/tmp/claude-<uid>/<encoded-cwd>/*` directory mapping
    /// - Direct `/tmp` directory matches against workspace/agent/subagent cwds
    pub(super) fn link_direct(&self, entries: &mut [Entry], places: &Places) -> rusqlite::Result<()> {
        // Load lightweight O(1) maps from small catalog tables.
        let mut by_token: HashMap<String, (String, Option<String>, String)> = HashMap::new();
        let mut by_cwd: HashMap<String, (String, Option<String>, String)> = HashMap::new();
        let mut claude_cwd_map: HashMap<String, (String, String)> = HashMap::new();

        // 1. Agents by id and cwd.
        let mut agent_stmt = self.db.prepare_cached(
            "SELECT id, coalesce(json_extract(record, '$.cwd'), ''), workspace_id
             FROM paseo_agents",
        )?;
        let mut agent_rows = agent_stmt.query([])?;
        while let Some(row) = agent_rows.next()? {
            let id: String = row.get(0)?;
            let cwd = normalize_folder_path(&row.get::<_, String>(1)?);
            let _ws: String = row.get(2)?;
            by_token
                .entry(id.clone())
                .or_insert_with(|| (id.clone(), None, "Agent ID in path".into()));
            if !cwd.is_empty() {
                by_cwd
                    .entry(cwd.clone())
                    .or_insert_with(|| (id.clone(), None, "Agent working directory".into()));
                claude_cwd_map
                    .entry(encode_claude_cwd(&cwd))
                    .or_insert_with(|| (id, cwd));
            }
        }

        // 2. Provider handles across ALL providers (Claude, Codex, Antigravity, OpenCode, etc.).
        let mut handle_stmt = self.db.prepare_cached(
            "SELECT handle, provider, agent_id FROM paseo_sessions ORDER BY previous",
        )?;
        let mut handle_rows = handle_stmt.query([])?;
        while let Some(row) = handle_rows.next()? {
            let handle: String = row.get(0)?;
            let provider: String = row.get(1)?;
            let agent_id: String = row.get(2)?;
            let Some(handle) = session_id(&handle).filter(|id| id.len() >= 4) else {
                continue;
            };
            let action = if provider == "claude" {
                "Session files of Claude Code".to_owned()
            } else {
                format!("Session files of {provider}")
            };
            by_token.entry(handle).or_insert((agent_id, None, action));
        }

        // 3. Subagent scopes (subagent_id & worktree cwd).
        if self.has_subagent_cols {
            let mut sub_stmt = self.db.prepare_cached(
                "SELECT agent_id, subagent_id,
                        coalesce(nullif(json_extract(descriptor, '$.title'), ''),
                                 nullif(json_extract(descriptor, '$.role'), ''),
                                 subagent_id),
                        coalesce(nullif(json_extract(descriptor, '$.cwd'), ''),
                                 json_extract(descriptor, '$.worktreePath'), '')
                 FROM timeline_scopes
                 WHERE subagent_id IS NOT NULL",
            )?;
            let mut sub_rows = sub_stmt.query([])?;
            while let Some(row) = sub_rows.next()? {
                let agent_id: String = row.get(0)?;
                let sub_id: String = row.get(1)?;
                let sub_label: String = row.get(2)?;
                let sub_cwd = normalize_folder_path(&row.get::<_, String>(3)?);
                if sub_id.len() >= 8 {
                    by_token.entry(sub_id).or_insert_with(|| {
                        (agent_id.clone(), Some(sub_label.clone()), "Subagent ID in path".into())
                    });
                }
                if !sub_cwd.is_empty() {
                    by_cwd.entry(sub_cwd).or_insert_with(|| {
                        (agent_id, Some(sub_label), "Subagent worktree".into())
                    });
                }
            }
        }

        // Also index known project folders for Claude encoded-cwd fallback.
        let mut claude_place_map: HashMap<String, String> = HashMap::new();
        for folder in places.keys() {
            claude_place_map.insert(encode_claude_cwd(folder), folder.clone());
        }

        for entry in entries.iter_mut() {
            let mut matched: Option<(String, Option<String>, String, u64)> = None;

            // A. Direct path match (e.g. an agent/subagent ran directly in `/tmp/<dir>`).
            let norm = normalize_folder_path(&entry.path);
            if let Some((agent, subagent, action)) = by_cwd.get(&norm) {
                matched = Some((agent.clone(), subagent.clone(), action.clone(), 0));
            }

            // B. Scratch folder of a session.
            if matched.is_none()
                && let Some((agent, subagent, action)) =
                    session_of(&entry.path).and_then(|session| by_token.get(session))
            {
                matched = Some((agent.clone(), subagent.clone(), action.clone(), 0));
            }

            // C. Direct token match on basename or embedded UUID/subagent/provider handle.
            if matched.is_none() {
                let base = entry.path.rsplit('/').next().unwrap_or_default();
                if let Some((agent, subagent, action)) = by_token.get(base) {
                    matched = Some((agent.clone(), subagent.clone(), action.clone(), 0));
                } else if let Some(uuid) = crate::fs_stats::extract_uuid_token(base)
                    && let Some((agent, subagent, action)) = by_token.get(uuid)
                {
                    matched = Some((agent.clone(), subagent.clone(), action.clone(), 0));
                } else if base.len() >= 10 {
                    // Check dash/underscore-delimited tokens (e.g. `codex-<handle>.log`).
                    let stem = base.split('.').next().unwrap_or(base);
                    for part in stem.split(['-', '_']) {
                        if part.len() >= 12
                            && let Some((agent, subagent, action)) = by_token.get(part)
                        {
                            matched = Some((agent.clone(), subagent.clone(), action.clone(), 60));
                            break;
                        }
                    }
                }
            }

            // D. Claude Code `/tmp/claude-<uid>/<encoded-cwd>/<item>` fallback when session handle isn't known.
            if matched.is_none()
                && let Some(rest) = entry.shown.strip_prefix("/tmp/claude-")
                && let Some((_, after_uid)) = rest.split_once('/')
                && let Some((encoded_cwd, _)) = after_uid.split_once('/')
            {
                if let Some((agent, _cwd)) = claude_cwd_map.get(encoded_cwd) {
                    matched = Some((agent.clone(), None, "Claude Code project scratch".into(), 120));
                } else if let Some(folder) = claude_place_map.get(encoded_cwd)
                    && entry.folder.is_none()
                {
                    entry.folder = Some(folder.clone());
                }
            }

            if let Some((agent, subagent, action, distance)) = matched {
                let mut link = Link {
                    agent,
                    subagent,
                    at: entry.born,
                    action,
                    distance,
                    born: entry.born,
                    others: BTreeSet::new(),
                };
                if let Some(named) = entry.link.take() {
                    link.unite(named);
                }
                entry.link = Some(link);
            }
        }
        Ok(())
    }

    /// Looks up the agents in the links, and their workspaces.
    pub(super) fn read_names(&self, listing: &mut Listing) -> rusqlite::Result<()> {
        let mut agent_query = self.db.prepare_cached(
            "SELECT json_extract(record, '$.title'), json_extract(record, '$.cwd'), workspace_id
             FROM paseo_agents WHERE id = ?1",
        )?;
        let mut workspace_query = self.db.prepare_cached(
            "SELECT coalesce(json_extract(record, '$.title'), json_extract(record, '$.displayName')),
                    cwd, coalesce(json_extract(record, '$.archivedAt'), '') <> ''
             FROM paseo_workspaces WHERE id = ?1",
        )?;
        let text = |row: &rusqlite::Row<'_>, at: usize| {
            row.get::<_, Option<String>>(at).map(Option::unwrap_or_default)
        };
        for link in listing.entries.iter().filter_map(|entry| entry.link.as_ref()) {
            for id in link.others.iter().chain([&link.agent]) {
                if listing.agents.contains_key(id) {
                    continue;
                }
                let name = agent_query.query_row([id], |row| {
                    let workspace = Some(text(row, 2)?).filter(|id| !id.is_empty());
                    Ok(AgentName { title: text(row, 0)?, cwd: text(row, 1)?, workspace })
                });
                let name = name.optional()?.unwrap_or_default();
                if let Some(id) = &name.workspace
                    && !listing.workspaces.contains_key(id)
                {
                    let workspace = workspace_query.query_row([id], |row| {
                        Ok(WorkspaceName { title: text(row, 0)?, cwd: text(row, 1)?, archived: row.get(2)? })
                    });
                    if let Some(workspace) = workspace.optional()? {
                        listing.workspaces.insert(id.clone(), workspace);
                    }
                }
                listing.agents.insert(id.clone(), name);
            }
        }
        Ok(())
    }
}
} // mod native_history

#[cfg(not(target_arch = "wasm32"))]
pub(crate) use native_history::History;
#[cfg(not(target_arch = "wasm32"))]
use native_history::Reader;

#[cfg(test)]
pub fn unlinked(path: &str, bytes: u64, folder: Option<&str>) -> Entry {
    Entry {
        path: path.into(),
        shown: path.into(),
        folder: folder.map(str::to_owned),
        born: 0,
        bytes: Some(bytes),
        link: None,
        is_dir: false,
        root: None,
    }
}

#[cfg(test)]
pub fn linked(path: &str, bytes: u64, agent: &str, action: &str) -> Entry {
    let (agent, action) = (agent.to_owned(), action.to_owned());
    let link = Link {
        agent,
        subagent: None,
        at: 0,
        action,
        distance: 0,
        born: 0,
        others: BTreeSet::new(),
    };
    Entry { link: Some(link), ..unlinked(path, bytes, None) }
}

/// Extracts live references to scratch files + cwds held by currently running tracked agent
/// processes, catching temp files created by child tools (e.g. rustc, vitest, ffmpeg).
fn collect_live_process_scratch_refs(state: &AppState) -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    for proc in &state.processes.snapshot.processes {
        let Some(agent_id) = state.agent_of(&proc.owner) else {
            continue;
        };
        if let Some(cwd) = proc.live_cwd.as_deref()
            && can_be_entry(cwd)
        {
            out.push((cwd.to_owned(), agent_id.to_owned(), format!("Live cwd of {}", proc.name)));
        }
        for path in &proc.open_scratch_paths {
            out.push((path.clone(), agent_id.to_owned(), format!("Open in {}", proc.name)));
        }
    }
    out
}

/// Links entries directly matched (or containing) a live tracked process's open FD or cwd.
fn link_live_process_refs(entries: &mut [Entry], live_refs: &[(String, String, String)]) {
    if live_refs.is_empty() {
        return;
    }
    let now = jiff::Timestamp::now().as_second();
    for entry in entries.iter_mut() {
        // A process that has a file of a cache open need not have made the cache.
        let age = if entry.is_cache() { now.abs_diff(entry.born) } else { 0 };
        let ep = entry.path.as_str();
        for (path, agent_id, action) in live_refs {
            let matches = path == ep
                || path
                    .strip_prefix(ep)
                    .is_some_and(|rest| rest.starts_with('/'));
            if !matches {
                continue;
            }
            let mut link = Link {
                agent: agent_id.clone(),
                subagent: None,
                at: entry.born,
                action: action.clone(),
                distance: age.max(15),
                born: entry.born,
                others: BTreeSet::new(),
            };
            if let Some(old) = entry.link.take() {
                link.unite(old);
            }
            entry.link = Some(link);
            break;
        }
    }
}

/// Encodes a path the way Claude Code names per-project directories under `/tmp/claude-<uid>/` and
/// `~/.claude/projects/`.
pub(crate) fn encode_claude_cwd(path: &str) -> String {
    path.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect()
}

/// Zero-walk O(1) linking for directories outside projects that are git worktrees (`.git`
/// back-pointer) or local clones (`.git/config` pointing at a known project path).
fn link_git_dirs(entries: &mut [Entry], places: &Places) {
    let known_projects: HashSet<&str> = places.values().map(String::as_str).collect();
    for entry in entries.iter_mut() {
        if !entry.is_dir || entry.folder.is_some() {
            continue;
        }
        let on_disk = entry.on_disk();
        let dir = Path::new(&on_disk);
        let dot_git = dir.join(".git");
        let Ok(meta) = std::fs::symlink_metadata(&dot_git) else {
            continue;
        };
        if meta.is_file() && meta.len() <= 512 {
            // Git worktree `.git` file: `gitdir: <repo>/.git/worktrees/<name>`
            if let Ok(text) = std::fs::read_to_string(&dot_git)
                && let Some(gd_raw) = text.lines().next().and_then(|l| l.strip_prefix("gitdir:"))
            {
                let gd = gd_raw.trim();
                let gd_path = if Path::new(gd).is_absolute() {
                    PathBuf::from(gd)
                } else {
                    dir.join(gd)
                };
                if let Some(wt_parent) = gd_path.parent()
                    && wt_parent.file_name().and_then(|n| n.to_str()) == Some("worktrees")
                    && let Some(git_dir) = wt_parent.parent()
                {
                    let repo = if git_dir.file_name().and_then(|n| n.to_str()) == Some(".git") {
                        git_dir.parent().unwrap_or(git_dir)
                    } else {
                        git_dir
                    };
                    let canon = std::fs::canonicalize(repo).unwrap_or_else(|_| repo.to_path_buf());
                    if let Some(repo_str) = canon.to_str() {
                        entry.folder = Some(normalize_folder_path(repo_str));
                    }
                }
            }
        } else if meta.is_dir() {
            // Local clone: inspect `.git/config` `url = ...` (max 4 KiB).
            let cfg_path = dot_git.join("config");
            if let Ok(cfg_meta) = std::fs::metadata(&cfg_path)
                && cfg_meta.len() <= 4096
                && let Ok(cfg) = std::fs::read_to_string(&cfg_path)
            {
                for line in cfg.lines() {
                    if let Some(raw_url) = line.trim().strip_prefix("url =") {
                        let url = raw_url.trim().trim_start_matches("file://");
                        let norm = normalize_folder_path(url.trim_end_matches("/.git"));
                        if known_projects.contains(norm.as_str()) {
                            entry.folder = Some(norm);
                            break;
                        }
                    }
                }
            }
        }
    }
}

/// Extracts a distinguishing stem prefix for `/tmp` sibling batch propagation
/// (e.g. `ab-mix-14.mp3` -> `ab-mix-`, `agent-manager-archive-9JUxmI` -> `agent-manager-archive-`).
fn sibling_stem_prefix(name: &str) -> Option<&str> {
    const GENERIC: &[&str] = &[
        "tmp-", "temp-", "test-", "file-", "out-", "log-", "run-", "build-", "cache-", "data-",
        "tmp_", "temp_", "test_", "file_", "out_", "log_",
    ];
    let base = name.rsplit('/').next().unwrap_or(name);
    let stem = base.rsplit_once('.').map_or(base, |(s, _)| s);
    let split_at = stem.rfind(['-', '_'])?;
    let prefix = &stem[..=split_at];
    if prefix.len() < 6 || GENERIC.contains(&prefix) {
        return None;
    }
    // Require a letter so numeric prefixes don't cross-link.
    if !prefix.bytes().any(|b| b.is_ascii_alphabetic()) {
        return None;
    }
    Some(prefix)
}

/// Propagates links across `/tmp` sibling entries sharing a distinguishing stem prefix and born
/// within `SIBLING_WINDOW_SECS` of a linked entry. Pure in-memory O(N), zero I/O.
fn propagate_sibling_links(entries: &mut [Entry]) {
    let mut by_prefix: HashMap<String, Vec<(i64, Link, String)>> = HashMap::new();
    for entry in entries.iter() {
        if entry.folder.is_some() || !entry.path.starts_with("/tmp/") {
            continue;
        }
        let Some(link) = &entry.link else { continue };
        let Some(prefix) = sibling_stem_prefix(&entry.path) else { continue };
        let base = entry.path.rsplit('/').next().unwrap_or(&entry.path);
        by_prefix
            .entry(prefix.to_owned())
            .or_default()
            .push((entry.born, link.clone(), base.to_owned()));
    }
    if by_prefix.is_empty() {
        return;
    }
    for entry in entries.iter_mut() {
        if entry.link.is_some() || entry.folder.is_some() || !entry.path.starts_with("/tmp/") {
            continue;
        }
        let Some(prefix) = sibling_stem_prefix(&entry.path) else { continue };
        let Some(siblings) = by_prefix.get(prefix) else { continue };
        let best = siblings
            .iter()
            .filter_map(|(born, link, name)| {
                let diff = entry.born.abs_diff(*born);
                (diff <= SIBLING_WINDOW_SECS).then_some((diff, link, name))
            })
            .min_by_key(|(diff, _, _)| *diff);
        if let Some((diff, link, name)) = best {
            entry.link = Some(Link {
                agent: link.agent.clone(),
                subagent: link.subagent.clone(),
                at: link.at,
                action: format!("Same batch as {name}"),
                distance: diff.saturating_add(SIBLING_PENALTY_SECS),
                born: entry.born,
                others: BTreeSet::new(),
            });
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::paseo_tables::fixtures::{self, Layout};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("hexu-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn entry(path: &str, born: i64) -> Entry {
        Entry { born, ..unlinked(path, 0, None) }
    }

    fn call(at: i64, detail: Value) -> Call {
        let timestamp = jiff::Timestamp::from_second(at).unwrap().to_string();
        let row = serde_json::json!({
            "timestamp": timestamp, "item": { "name": "tool", "detail": detail },
        });
        serde_json::from_value(row).unwrap()
    }

    fn shell(at: i64, command: &str) -> Call {
        call(at, serde_json::json!({ "type": "shell", "command": command }))
    }

    fn agent(id: &str, cwd: &Path) -> Agent {
        Agent { id: id.into(), cwd: cwd.to_str().unwrap().into(), subagent: None }
    }

    #[test]
    fn the_command_closest_to_the_birth_of_an_entry_made_it() {
        let entries = [entry("/tmp/out.png", 1000), entry("/tmp/other", 1000)];
        let names = Names::new(Path::new("/h"), &entries);
        let mut linker = Linker::new(&names);
        let (a, b) = (agent("a", Path::new("/w")), agent("b", Path::new("/w")));
        linker.add(&a, &shell(5000, "ls -l /tmp/out.png"));
        linker.add(&b, &shell(990, "cd /w && shot --to=/tmp/out.png; true"));
        linker.add(&a, &call(1001, serde_json::json!({ "type": "read", "filePath": "/tmp/out.png" })));
        linker.add(&a, &call(1000, serde_json::json!({
            "type": "read", "filePath": "/w/log", "content": "saved /tmp/other",
        })));
        linker.add(&a, &call(1000, serde_json::json!({
            "type": "shell", "command": "make", "output": "saved /tmp/other",
        })));
        let link = &linker.links[&0];
        assert_eq!((link.agent.as_str(), link.at), ("b", 990));
        assert_eq!(link.action, "shot --to=/tmp/out.png; true");
        assert_eq!(link.others, BTreeSet::from(["a".to_owned()]));
        assert!(!linker.links.contains_key(&1));
    }

    #[test]
    fn names_are_found_however_they_are_written() {
        let root = TempDir::new("scratch-names");
        let home = root.0.canonicalize().unwrap();
        for folder in ["app/.scratch/run", "app/sub", "lib/.scratch"] {
            std::fs::create_dir_all(home.join(folder)).unwrap();
        }
        std::os::unix::fs::symlink(home.join("app"), home.join("link")).unwrap();
        let run = home.join("app/.scratch/run").to_str().unwrap().to_owned();
        let note = home.join("lib/.scratch/note.md").to_str().unwrap().to_owned();
        let shots = home.join(".cache/app-shots").to_str().unwrap().to_owned();
        let session = home.join(".gemini/antigravity-cli/brain/one/scratch/wt");
        let session = session.to_str().unwrap().to_owned();
        let entries = [
            entry("/tmp/build-1", 100),
            entry("/tmp/build-2", 9000),
            entry("/tmp/build-3/session", 100),
            entry("/tmp/a.txt", 100),
            entry(&run, 100),
            entry(&note, 100),
            entry(&shots, 100),
            entry("/var/tmp/batch.log", 100),
            entry(&session, 100),
        ];
        let names = Names::new(&home, &entries);
        let named = |text: &str| {
            let mut named = BTreeMap::new();
            let cwd = home.join("app").to_str().unwrap().to_owned();
            Linker::new(&names).find_all(text, &cwd, 100, &mut named);
            named.into_keys().map(|at| entries[at].path.as_str()).collect::<Vec<_>>()
        };
        for text in [
            "mkdir -p .scratch/run/deep",
            "python3 ./.scratch/run/x.py",
            "cat ../app/.scratch/run",
            "(cd sub; ls ../.scratch/run)",
            "OUT=$HOME/link/.scratch/run/$i.log",
            "cat ~/app/.scratch/run/*.log.",
        ] {
            assert_eq!(named(text), [run.as_str()], "{text}");
        }
        for text in [
            "mkdir -p ~/.cache/app-shots/deep",
            "OUT=${HOME}/.cache/app-shots; make",
            "cd ~/.cache && mkdir app-shots",
            "mktemp -d $HOME/.cache/app-XXXX",
        ] {
            assert_eq!(named(text), [shots.as_str()], "{text}");
        }
        assert_eq!(named("ls app/.cache/app-shots .cache/app-shots"), Vec::<&str>::new());
        assert_eq!(named("make 2> /var/tmp/batch.log"), ["/var/tmp/batch.log"]);
        assert_eq!(named(&format!("cd {session}/src && make")), [session.as_str()]);
        assert_eq!(named("cd ~/lib/.scratch && touch note.md"), [note.as_str()]);
        assert_eq!(named("cd /tmp && curl -o a.txt x.org"), ["/tmp/a.txt"]);
        assert_eq!(named("open file:///tmp/a.txt"), ["/tmp/a.txt"]);
        assert_eq!(named("for i in 1 2; do mkdir /tmp/build-$i; done"), ["/tmp/build-1"]);
        assert_eq!(named("rm -rf /tmp/build-*"), Vec::<&str>::new());
        assert_eq!(named("ls /var/tmp/a.txt /tmp/a.txt2 tmp/a.txt"), Vec::<&str>::new());
    }

    /// The tables of the daemon that are read, with three calls of two agents.
    fn daemon_database(path: &Path, version: i64) {
        let db = Connection::open(path).unwrap();
        db.execute_batch(
            "CREATE TABLE schema_versions (module TEXT, version INTEGER, min_reader_version INTEGER);
             CREATE TABLE timeline_scopes (id INTEGER PRIMARY KEY, agent_id TEXT);
             CREATE TABLE timeline_rows (scope_id INTEGER, item_type TEXT, row TEXT);
             CREATE TABLE agent_catalog_records
                 (position INTEGER PRIMARY KEY, id TEXT, record TEXT, workspace_id TEXT);
             CREATE TABLE agent_catalog_provider_handles
                 (provider TEXT, handle TEXT, position INTEGER, previous INTEGER);
             CREATE TABLE workspace_registry_records (id TEXT, cwd TEXT, record TEXT);
             INSERT INTO timeline_scopes VALUES (1, 'a'), (2, 'b');
             INSERT INTO agent_catalog_records VALUES
                 (1, 'a', '{\"title\":\"Task a\",\"cwd\":\"/w/app\"}', 'w1'),
                 (2, 'b', '{\"title\":null,\"cwd\":\"/w/lib\"}', '');
             INSERT INTO agent_catalog_provider_handles VALUES ('claude', 'session', 2, 0),
                 ('antigravity', 'plugin:{\"version\":1,\"data\":{\"conversationId\":\"talk\"}}', 1, 0);
             INSERT INTO workspace_registry_records VALUES
                 ('w1', '/w/app', '{\"title\":null,\"displayName\":\"app\",\"archivedAt\":\"x\"}');",
        )
        .unwrap();
        for (module, _) in KNOWN_LAYOUT {
            let insert = "INSERT INTO schema_versions VALUES (?1, ?2, ?2)";
            db.execute(insert, params![module, version]).unwrap();
        }
        for (scope, kind, command) in [
            (1, "tool_call", "touch /tmp/one"),
            (2, "tool_call", "true"),
            (2, "user_message", "see /tmp/one"),
        ] {
            let row = serde_json::json!({
                "timestamp": "2026-01-02T03:04:05.000Z",
                "item": { "name": "Bash", "detail": { "type": "shell", "command": command } },
            });
            let insert = "INSERT INTO timeline_rows VALUES (?1, ?2, ?3)";
            db.execute(insert, params![scope, kind, row.to_string()]).unwrap();
        }
    }

    fn worker() -> Worker {
        let (tx, untaken) = crossbeam_channel::bounded(1);
        Worker {
            tx,
            untaken,
            stop: Arc::default(),
            ctx: egui::Context::default(),
            home: "/h".into(),
            worktrees: Mutex::new(HashMap::new()),
            live_refs: Vec::new(),
            shown: true,
            watched: None,
        }
    }

    #[test]
    fn the_history_links_entries_to_workspaces() {
        let root = TempDir::new("scratch-history");
        let file = root.0.join("paseo.db");
        daemon_database(&file, 1);
        let history = History::open_file(&file).unwrap();
        assert_eq!(history.newest_row(), Ok(3));
        assert_eq!(history.time_of(1), Ok(Some(1_767_323_045)));
        assert_eq!(history.time_of(4), Ok(None));

        let mut listing = Listing {
            entries: vec![
                entry("/tmp/one", 5),
                entry("/tmp/claude-1/w/session", 7),
                entry("/h/.gemini/antigravity-cli/brain/talk/scratch/wt", 9),
            ],
            ..Listing::default()
        };
        let worker = worker();
        let mut index = Index::default();
        worker.link(&history, &Places::new(), &mut index, &mut listing).unwrap();
        assert_eq!((index.low, index.high), (0, 3));
        let links: Vec<_> = listing.entries.iter().map(|e| e.link.as_ref().unwrap()).collect();
        assert_eq!((links[0].agent.as_str(), links[0].action.as_str()), ("a", "touch /tmp/one"));
        assert_eq!(index.links.get("/tmp/one"), Some(links[0]));
        assert_eq!((links[1].agent.as_str(), links[1].at), ("b", 7));
        assert_eq!((links[2].agent.as_str(), links[2].at), ("a", 9));
        assert_eq!(listing.agents["a"].workspace.as_deref(), Some("w1"));
        assert_eq!(listing.agents["b"], AgentName { cwd: "/w/lib".into(), ..AgentName::default() });
        let app = WorkspaceName { title: "app".into(), cwd: "/w/app".into(), archived: true };
        assert_eq!(listing.workspaces["w1"], app);
    }

    #[test]
    fn a_link_is_dropped_when_another_entry_took_the_path() {
        let entries = [linked("/tmp/one", 1, "a", "touch /tmp/one")];
        let size = Measured { bytes: 1, at: 0, took_secs: 0 };
        let mut index = Index {
            links: [("/tmp/one".to_owned(), entries[0].link.clone().unwrap())].into(),
            sizes: ["/tmp/one", "/tmp/gone"].map(|path| (path.to_owned(), size)).into(),
            ..Index::default()
        };
        index.keep_only(&entries);
        assert_eq!((index.links.len(), index.sizes.len()), (1, 1));
        index.keep_only(&[entry("/tmp/one", 6)]);
        assert_eq!((index.links.len(), index.sizes.len()), (0, 1));
    }

    #[test]
    fn what_is_known_outlasts_a_daemon_that_is_away() {
        let index = |server: &str| Index {
            rules: RULES,
            server: server.into(),
            high: 7,
            ..Index::default()
        };
        let mut store = Store { index: index("this"), unsaved: Duration::from_secs(1) };
        for server in [None, Some("this")] {
            store.turn_to(server);
            assert_eq!((store.index.high, store.unsaved), (7, Duration::from_secs(1)));
        }
        store.turn_to(Some("a daemon that was never seen"));
        assert_eq!((store.index.high, store.unsaved), (0, Duration::ZERO));
        assert_eq!(store.index.server, "a daemon that was never seen");
    }

    #[test]
    fn a_history_of_many_pages_is_read_once_and_from_where_a_run_stopped() {
        let root = TempDir::new("scratch-pages");
        let file = root.0.join("paseo.db");
        daemon_database(&file, 1);
        let db = Connection::open(&file).unwrap();
        // Agent `a` names the entry late and `b` when it is made, many pages apart.
        let insert = "WITH RECURSIVE n(i) AS (SELECT 4 UNION ALL SELECT i + 1 FROM n WHERE i < ?1)
             INSERT INTO timeline_rows
             SELECT 1 + (i % 2), 'tool_call', json_object('timestamp',
                 strftime('%Y-%m-%dT%H:%M:%SZ', i, 'unixepoch'), 'item', json_object('detail',
                 json_object('type', 'shell', 'command',
                 CASE WHEN i % 5000 < 2 THEN 'cd /tmp && touch many.txt' ELSE 'true' END)))
             FROM n";
        let rows = 10 * PAGE + 7;
        db.execute(insert, [rows]).unwrap();
        let history = History::open_file(&file).unwrap();
        let read = |index: &mut Index, worker: &Worker| {
            let entries = vec![entry("/tmp/many.txt", 5001)];
            let mut listing = Listing { entries, ..Listing::default() };
            worker.link(&history, &Places::new(), index, &mut listing).unwrap();
            listing.entries.remove(0).link
        };
        let mut index = Index::default();
        let link = read(&mut index, &worker()).unwrap();
        assert_eq!((index.low, index.high), (0, rows));
        assert_eq!((link.agent.as_str(), link.at, link.distance), ("b", 5001, 0));
        assert_eq!(link.others, BTreeSet::from(["a".to_owned()]));

        let stopped = worker();
        stopped.stop.store(true, Ordering::Relaxed);
        let mut partial = Index { low: rows - PAGE, high: rows, ..Index::default() };
        assert_eq!(read(&mut partial, &stopped), None);
        assert_eq!((partial.low, partial.high), (rows - PAGE, rows));
        assert_eq!(read(&mut partial, &worker()), Some(link));
        assert_eq!((partial.low, partial.high), (0, rows));
    }

    #[test]
    fn links_unite_the_same_way_in_any_order() {
        let link = |agent: &str, at: i64, distance: u64| Link {
            agent: agent.into(),
            subagent: None,
            at,
            action: "x".into(),
            distance,
            born: 10,
            others: BTreeSet::new(),
        };
        let links = [link("a", 11, 1), link("b", 9, 1), link("c", 30, 20), link("a", 12, 2)];
        for order in [[0, 1, 2, 3], [3, 2, 1, 0], [2, 0, 3, 1], [1, 3, 0, 2]] {
            let mut order = order.map(|at| links[at].clone()).into_iter();
            let mut all = order.next().unwrap();
            order.for_each(|link| all.unite(link));
            assert_eq!((all.agent.as_str(), all.at), ("b", 9));
            assert_eq!(all.others, BTreeSet::from(["a".to_owned(), "c".to_owned()]));
        }
    }

    #[test]
    fn the_first_run_does_not_wait_until_the_entries_are_shown() {
        let mut scratch = Scratch::default();
        assert_eq!(scratch.rest(false, None), None);
        scratch.ended = Some(Instant::now());
        assert!(scratch.rest(true, None).is_some_and(|rest| rest <= INTERVAL));
        assert!(scratch.rest(false, Some("w1")).is_some_and(|rest| rest > INTERVAL && rest <= WATCHED_INTERVAL));
        assert!(scratch.rest(false, None).is_some_and(|rest| rest > WATCHED_INTERVAL));
        scratch.ended = Instant::now().checked_sub(INTERVAL);
        assert_eq!(scratch.rest(true, Some("w1")), None);
        assert!(scratch.rest(false, None).is_some());
    }

    #[test]
    fn a_scratch_folder_inside_another_counts_once() {
        let listing = Listing {
            entries: vec![
                unlinked("/w/app/.scratch/clone", 100, Some("/w/app")),
                unlinked("/w/app/.scratch/clone/.scratch/run", 40, Some("/w/app/.scratch/clone")),
                unlinked("/tmp/x/.scratch/log", 3, Some("/tmp/x")),
            ],
            ..Listing::default()
        };
        assert_eq!(listing.total_bytes(&[0, 1, 2]), 103);
        assert_eq!(listing.total_bytes(&[1, 2]), 43);
    }

    #[test]
    fn a_worktree_belongs_to_the_only_workspace_in_it() {
        let text = fastframe_text::detect();
        let url = "ws://127.0.0.1:1/ws".to_owned();
        let config = crate::config::AppConfig::default();
        let theme = crate::theme::ThemeKind::HexuDark;
        let mut state = AppState::new(url, None, theme, text, None, config);
        for (id, folder) in [("a", "/w/app"), ("b", "/w/one/"), ("c", "/w/two"), ("d", "/w/two")] {
            let workspace = WorkspaceDescriptor {
                id: id.into(),
                workspace_directory: Some(folder.into()),
                project_root_path: Some("/w/app".into()),
                ..Default::default()
            };
            state.workspaces.insert(id.into(), workspace);
        }
        assert_eq!(own_worktrees(&state), HashMap::from([("/w/one".to_owned(), "b".to_owned())]));
    }

    #[test]
    fn a_newer_listing_replaces_one_that_was_not_picked_up() {
        let worker = worker();
        for count in 1..4 {
            worker.send(&Listing { entries: vec![entry("/tmp/x", 0); count], ..Listing::default() });
        }
        let picked: Vec<_> = worker.untaken.try_iter().map(|l| l.entries.len()).collect();
        assert_eq!(picked, [3]);
    }

    #[test]
    fn a_history_in_a_newer_form_is_left_alone() {
        let root = TempDir::new("scratch-newer");
        let file = root.0.join("paseo.db");
        daemon_database(&file, 99);
        assert!(History::open_file(&file).is_err());
        assert!(History::open_file(&root.0.join("missing.db")).is_err());
        assert!(!root.0.join("missing.db").exists());
    }

    #[test]
    fn scratch_folders_are_listed_once_and_measured() {
        let root = TempDir::new("scratch-list");
        let app = root.0.canonicalize().unwrap().join("app");
        std::fs::create_dir_all(app.join(".scratch/run/deep")).unwrap();
        std::fs::write(app.join(".scratch/run/deep/a"), [0; 10_000]).unwrap();
        std::fs::hard_link(app.join(".scratch/run/deep/a"), app.join(".scratch/run/b")).unwrap();
        std::os::unix::fs::symlink(&app, root.0.join("link")).unwrap();
        let folder = |path: &Path| path.to_str().unwrap().to_owned();
        let places = Places::from([&app, &root.0.join("link")].map(|f| (folder(f), folder(&app))));
        let home = root.0.join("home");
        std::fs::create_dir_all(home.join(".scratch/notes")).unwrap();
        let entries = list_entries(&places, &home, &[], None);
        let shown = |of: &Path| {
            let mine = entries.iter().filter(|e| e.folder.as_deref() == of.to_str());
            mine.map(|e| e.shown.as_str()).collect::<Vec<_>>()
        };
        assert_eq!(shown(&home), ["~/.scratch/notes"]);
        assert_eq!(shown(&app), [".scratch/run"]);
        let own: Vec<_> = entries.iter().filter(|e| e.folder.as_deref() == app.to_str()).collect();
        assert_eq!(own[0].shown, ".scratch/run");
        assert_eq!(own[0].path, folder(&app.join(".scratch/run")));
        let bytes = size_of(Path::new(&own[0].path), &AtomicBool::new(false)).unwrap();
        assert!((10_000..20_000 + 3 * 4096).contains(&bytes), "{bytes}");
        assert_eq!(size_of(Path::new(&own[0].path), &AtomicBool::new(true)), None);
    }

    #[test]
    fn old_sizes_are_measured_again_only_for_what_is_shown() {
        let root = TempDir::new("scratch-watched");
        let path = |name: &str| root.0.join(name).to_str().unwrap().to_owned();
        let made_by = |agent: &str, name: &str| {
            std::fs::create_dir(path(name)).unwrap();
            std::fs::write(root.0.join(name).join("file"), [1; 9000]).unwrap();
            Entry { is_dir: true, bytes: Some(1), ..linked(&path(name), 0, agent, "make it") }
        };
        let agent = |workspace: &str| AgentName { workspace: Some(workspace.into()), ..AgentName::default() };
        let listing = Listing {
            entries: vec![made_by("a", "mine"), made_by("b", "other"), made_by("b", "new")],
            agents: [("a", "w1"), ("b", "w2")].map(|(id, w)| (id.to_owned(), agent(w))).into(),
            workspaces: ["w1", "w2"].map(|id| (id.to_owned(), WorkspaceName::default())).into(),
            ..Listing::default()
        };
        let old = |name: &str| (path(name), Measured { bytes: 1, at: 0, took_secs: 0 });
        for (shown, watched, measured) in [
            (false, None, [false, false, true]),
            (false, Some("w1"), [true, false, true]),
            (true, None, [true, true, true]),
        ] {
            let mut listing = listing.clone();
            let mut store = Store::default();
            store.index.sizes = HashMap::from([old("mine"), old("other")]);
            let watched = watched.map(|id| Owner::Workspace(id.into()));
            Worker { shown, watched, ..worker() }.measure(&mut store, &mut listing);
            let sizes = listing.entries.iter().map(|entry| entry.bytes.unwrap() >= 9000);
            assert_eq!(sizes.collect::<Vec<_>>(), measured);
        }
    }

    #[test]
    fn caches_are_listed_when_an_agent_made_them() {
        let root = TempDir::new("scratch-caches");
        let home = root.0.canonicalize().unwrap();
        std::fs::create_dir_all(home.join("disk/caches")).unwrap();
        std::os::unix::fs::symlink(home.join("disk/caches"), home.join(".cache")).unwrap();
        let cache = |name: &str, born: i64| Entry {
            shown: format!("{SHOWN_CACHE}{name}"),
            is_dir: true,
            ..entry(home.join("disk/caches").join(name).to_str().unwrap(), born)
        };
        let mut entries = vec![
            cache("build-one", 9000),
            cache("two_x", 9000),
            cache("fontconfig", 100),
            cache("other", 9000),
            cache("uv", 9000),
            Entry { folder: Some("/w".into()), ..cache("worktree", 9000) },
        ];
        let names = Names::new(&home, &entries);
        let mut linker = Linker::new(&names);
        let by = agent("a", Path::new("/w"));
        linker.add(&by, &shell(8990, "W=~/.cache/build-one; mkdir -p $W/target"));
        linker.add(&by, &shell(9001, "cd $HOME/.cache && git clone x two_x"));
        // It was there long before.
        linker.add(&by, &shell(9000, "ls ~/.cache/fontconfig"));
        linker.add(&by, &shell(9000, "du -sh ~/.cache/uv"));
        let links = std::mem::take(&mut linker.links);
        for (at, link) in links {
            entries[at].link = Some(link);
        }
        // The agent of a process that uses an old cache did not make it.
        let used = home.join("disk/caches/other/data").to_str().unwrap().to_owned();
        link_live_process_refs(&mut entries, &[(used, "a".into(), "Open".into())]);
        assert!(entries[2..5].iter().all(|entry| entry.link.is_some()));
        let worker = worker();
        worker.send(&Listing { entries, ..Listing::default() });
        let sent = worker.untaken.try_recv().unwrap();
        let shown: Vec<&str> = sent.entries.iter().map(|entry| entry.shown.as_str()).collect();
        assert_eq!(shown, ["~/.cache/build-one", "~/.cache/two_x", "~/.cache/worktree"]);
        assert_eq!(sent.groups.iter().map(|group| group.entries.len()).sum::<usize>(), 3);
    }

    #[test]
    fn caches_and_scratch_folders_of_sessions_are_listed_as_the_daemon_sees_them() {
        let root = TempDir::new("scratch-shared");
        let base = root.0.canonicalize().unwrap();
        let (home, daemon) = (base.join("home"), base.join("daemon"));
        let brain = home.join("brain");
        let inside = below(daemon.to_str().unwrap(), &home.join(".cache"));
        for folder in [home.join(".cache/ours"), inside.join("theirs"), brain.join("one/scratch/wt")] {
            std::fs::create_dir_all(folder).unwrap();
        }
        let own = |daemon: Option<&str>| {
            let entries = list_entries(&Places::new(), &home, &[brain.clone(), brain.clone()], daemon);
            let own = entries.into_iter().filter(|entry| Path::new(&entry.path).starts_with(&home));
            own.map(|entry| (entry.shown.clone(), entry.on_disk())).collect::<Vec<_>>()
        };
        let text = |path: &Path| path.to_str().unwrap().to_owned();
        let session = ("Antigravity/scratch/wt".to_owned(), text(&brain.join("one/scratch/wt")));
        let ours = ("~/.cache/ours".to_owned(), text(&home.join(".cache/ours")));
        let theirs = ("~/.cache/theirs".to_owned(), text(&inside.join("theirs")));
        assert_eq!(own(None), [ours.clone(), session.clone()]);
        assert_eq!(own(Some("/")), [ours, session.clone()]);
        assert_eq!(own(daemon.to_str()), [theirs, session]);
    }

    #[test]
    fn sibling_prefix_and_tmp_git_worktree_heuristics_link_entries() {
        let mut entries = vec![
            Entry { born: 1000, ..linked("/tmp/ab-mix-9.mp3", 10, "a", "ffmpeg /tmp/ab-mix-9.mp3") },
            entry("/tmp/ab-mix-14.mp3", 1120),
            entry("/tmp/ab-mix-99.mp3", 5000),
            entry("/tmp/tmp-1.txt", 1005),
        ];
        propagate_sibling_links(&mut entries);
        assert_eq!(entries[1].link.as_ref().map(|l| l.agent.as_str()), Some("a"));
        assert_eq!(entries[1].link.as_ref().map(|l| l.action.as_str()), Some("Same batch as ab-mix-9.mp3"));
        assert!(entries[2].link.is_none());
        assert!(entries[3].link.is_none());

        let root = TempDir::new("scratch-git-wt");
        let repo = root.0.join("myrepo");
        let wt_meta = repo.join(".git/worktrees/wt1");
        let tmp_wt = std::env::temp_dir().join(format!("hexu-wt-dir-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp_wt);
        std::fs::create_dir_all(&wt_meta).unwrap();
        std::fs::create_dir_all(&tmp_wt).unwrap();
        std::fs::write(tmp_wt.join(".git"), format!("gitdir: {}\n", wt_meta.display())).unwrap();
        let mut dir_entries = vec![Entry {
            path: tmp_wt.to_string_lossy().into_owned(),
            shown: tmp_wt.to_string_lossy().into_owned(),
            folder: None,
            born: 100,
            bytes: None,
            link: None,
            is_dir: true,
            root: None,
        }];
        link_git_dirs(&mut dir_entries, &Places::new());
        let expected = repo.canonicalize().unwrap().to_string_lossy().into_owned();
        assert_eq!(dir_entries[0].folder.as_deref(), Some(expected.as_str()));
        let _ = std::fs::remove_dir_all(&tmp_wt);
    }

    /// What the history of a home says about its agents and workspaces.
    fn named(layout: Layout) -> (Vec<String>, Vec<String>, Listing) {
        let home = fixtures::home(layout);
        let history = History::open_file(&home.file).unwrap();
        let mut listing = Listing {
            entries: ["/w/lib", "/tmp/shared-session-0001", "/tmp/previous-session-b1"]
                .map(|path| entry(path, 5))
                .into(),
            ..Listing::default()
        };
        let mut worktrees = HashMap::new();
        history.merge_historical_worktrees(&mut worktrees, &mut listing).unwrap();
        history.link_direct(&mut listing.entries, &Places::new()).unwrap();
        history.read_names(&mut listing).unwrap();
        let mut worktrees: Vec<_> = worktrees.into_iter().map(|(at, id)| format!("{at} {id}")).collect();
        worktrees.sort();
        let links = listing.entries.iter().filter_map(|entry| entry.link.as_ref());
        let mut links: Vec<_> = links.map(|link| format!("{} {}", link.agent, link.action)).collect();
        links.extend([1, 2].map(|scope| {
            let agent = history.agent_of(scope).unwrap().unwrap();
            format!("{} {}", agent.id, agent.cwd)
        }));
        (worktrees, links, listing)
    }

    #[test]
    fn every_layout_of_the_tables_names_the_same_agents_and_workspaces() {
        for layout in fixtures::WITH_DATA {
            let (worktrees, links, listing) = named(layout);
            assert_eq!(worktrees, ["/w/app w1", "/w/app-tree w1"], "{layout:?}");
            assert_eq!(
                links,
                [
                    "b Agent working directory",
                    "a Session files of Claude Code",
                    "b Session files of codex",
                    "a /w/app",
                    "b /w/lib",
                ],
                "{layout:?}"
            );
            let a = AgentName { title: "Task a".into(), cwd: "/w/app".into(), workspace: Some("w1".into()) };
            let b = AgentName { title: "Task b".into(), cwd: "/w/lib".into(), workspace: None };
            assert_eq!((&listing.agents["a"], &listing.agents["b"]), (&a, &b), "{layout:?}");
            let app = WorkspaceName { title: "app".into(), cwd: "/w/app".into(), archived: true };
            assert_eq!(listing.workspaces["w1"], app, "{layout:?}");
        }
        let (worktrees, links, listing) = named(Layout::Empty);
        assert!(worktrees.is_empty() && listing.agents.is_empty());
        assert_eq!(links, ["a ", "b "]);
    }

    #[test]
    fn newer_tables_of_agents_and_workspaces_are_left_alone() {
        for (module, known) in [("agents", 2), ("workspaces", 1)] {
            let home = fixtures::home(Layout::Fresh);
            let needs = |version: i64| {
                let db = Connection::open(&home.file).unwrap();
                let update = "UPDATE schema_versions SET min_reader_version = ?2 WHERE module = ?1";
                assert_eq!(db.execute(update, params![module, version]), Ok(1));
                History::open_file(&home.file).is_ok()
            };
            assert!(needs(known), "{module}");
            assert!(!needs(known + 1), "{module}");
        }
    }
}
