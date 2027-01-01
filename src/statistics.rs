//! What coding agents have used on this computer: tokens, what those cost at list prices, and the
//! lines that they have written. It is counted from their own transcripts, and kept when those are
//! deleted. What the user has sent them is counted from the history of the server.

pub mod prices;
mod prompts;
#[cfg(not(target_arch = "wasm32"))]
pub mod readers;
pub mod report;
#[cfg(not(target_arch = "wasm32"))]
mod store;

#[cfg(not(target_arch = "wasm32"))]
use crate::agent_data::{self, Known};
#[cfg(not(target_arch = "wasm32"))]
use crate::perf;
#[cfg(not(target_arch = "wasm32"))]
use crate::places::{self, Places};
#[cfg(not(target_arch = "wasm32"))]
use crate::scratch::spread;
#[cfg(not(target_arch = "wasm32"))]
use crate::session::state_dir;
use crate::state::{AppState, ConnectionState};
use crossbeam_channel::{Receiver, TryRecvError};
use prices::Prices;
use prompts::Prompt;
#[cfg(not(target_arch = "wasm32"))]
use readers::{Mark, Shared};
use serde::{Deserialize, Serialize};
#[cfg(not(target_arch = "wasm32"))]
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::ops::AddAssign;
#[cfg(not(target_arch = "wasm32"))]
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use crate::time::{Duration, Instant};
#[cfg(not(target_arch = "wasm32"))]
use store::{Names, Store};

#[cfg(target_arch = "wasm32")]
#[derive(Default)]
struct Shared {
    stop: std::sync::atomic::AtomicBool,
    read: std::sync::atomic::AtomicU64,
    total: std::sync::atomic::AtomicU64,
}

const FILE: &str = "statistics.db";
/// Requests are added up for each quarter of an hour, because some time zones are apart by that.
pub const SLOT_SECS: i64 = 15 * 60;
/// Rescan interval while page is visible.
const INTERVAL: Duration = Duration::from_secs(60);
/// Rescan interval while hidden (kept short to capture transcripts before deletion).
const HIDDEN_INTERVAL: Duration = Duration::from_secs(300);
/// Startup delay before the first background scan while hidden.
const FIRST_DELAY: Duration = Duration::from_secs(60);
/// How often a run shows what it has so far.
const REPORT: Duration = Duration::from_secs(3);

/// Usage counters (disjoint except `reasoning`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Amount {
    /// Without what was read from or written to the cache.
    pub input: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    /// Written to the cache for an hour instead of 5 minutes.
    pub cache_write_hour: u64,
    /// With `reasoning`.
    pub output: u64,
    pub reasoning: u64,
    pub requests: u64,
    pub searches: u64,
    /// Agent-reported cost in microdollars.
    pub reported: u64,
    pub added: u64,
    pub removed: u64,
    pub edits: u64,
}

impl Amount {
    pub const fn tokens(&self) -> u64 {
        self.input + self.cache_read + self.cache_write + self.cache_write_hour + self.output
    }
}

impl AddAssign for Amount {
    fn add_assign(&mut self, other: Self) {
        self.input += other.input;
        self.cache_read += other.cache_read;
        self.cache_write += other.cache_write;
        self.cache_write_hour += other.cache_write_hour;
        self.output += other.output;
        self.reasoning += other.reasoning;
        self.requests += other.requests;
        self.searches += other.searches;
        self.reported += other.reported;
        self.added += other.added;
        self.removed += other.removed;
        self.edits += other.edits;
    }
}

/// Request/edit attribution metadata (empty if unknown).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct Context {
    /// The agent, such as `claude`.
    pub provider: String,
    /// Who sold the tokens, such as `anthropic`.
    pub vendor: String,
    pub model: String,
    /// How much the model was told to think.
    pub effort: String,
    /// For a subagent the session that started it.
    pub session: String,
    /// The type of a subagent.
    pub subagent: String,
    pub folder: String,
    pub fast: bool,
    pub us_only: bool,
}

/// One request, one edit or one prompt.
#[derive(Clone, Debug)]
pub struct Event {
    /// The same for copies of it.
    pub id: i64,
    /// Unix seconds.
    pub at: i64,
    pub size_class: u8,
    pub context: Arc<Context>,
    pub amount: Amount,
    /// What the user sent. The amount is empty then, and the model is not known.
    pub prompt: Option<Prompt>,
}

/// What was used in [`SLOT_SECS`] in one context.
#[derive(Clone, Copy, Debug)]
pub struct Row {
    /// Unix seconds, divided by [`SLOT_SECS`].
    pub slot: i64,
    /// A position in [`Data::contexts`].
    pub context: u32,
    pub size_class: u8,
    pub amount: Amount,
}

/// How often the user has sent a prompt in [`SLOT_SECS`] in one context.
#[derive(Clone, Copy, Debug)]
pub struct Sent {
    pub slot: i64,
    /// A position in [`Data::contexts`].
    pub context: u32,
    /// A position in [`Prompts::texts`].
    pub text: u32,
    pub count: u64,
}

/// The prompts that the user has sent more than once. One that was sent once is no favorite.
#[derive(Clone, Debug, Default)]
pub struct Prompts {
    pub texts: Vec<String>,
    pub sent: Vec<Sent>,
}

/// Everything that is known.
#[derive(Clone, Debug, Default)]
pub struct Data {
    pub contexts: Vec<Context>,
    /// The project folder of each context.
    pub projects: Vec<String>,
    /// The oldest first.
    pub rows: Vec<Row>,
    pub prompts: Prompts,
    /// The agent on the server that had a session, and its title.
    pub agents: HashMap<String, (String, String)>,
}

impl Data {
    /// Names that are new are kept in the store, for when the server or a folder is gone.
    #[cfg(not(target_arch = "wasm32"))]
    fn load(store: &mut Store, known: &Known) -> rusqlite::Result<Self> {
        let (contexts, rows, prompts) = store.load()?;
        let Names { mut agents, projects: kept } = store.names()?;
        let mut new = Names::default();
        let mut folders: HashMap<&str, String> = HashMap::new();
        let mut projects = Vec::with_capacity(contexts.len());
        for context in &contexts {
            let folder = context.folder.as_str();
            let project = folders.entry(folder).or_insert_with(|| {
                let kept = kept.get(folder);
                let project = project_of(&known.projects, kept, folder);
                if let Some(project) = project.as_ref().filter(|project| kept != Some(project)) {
                    new.projects.insert(folder.to_owned(), project.clone());
                }
                project.unwrap_or_else(|| folder.to_owned())
            });
            projects.push(project.clone());
        }
        let sessions: HashSet<&str> = contexts.iter().map(|c| c.session.as_str()).collect();
        for (session, agent) in &known.agents {
            if sessions.contains(session.as_str()) && agents.get(session) != Some(agent) {
                new.agents.insert(session.clone(), agent.clone());
            }
        }
        store.keep_names(&new)?;
        agents.extend(new.agents);
        Ok(Self { contexts, projects, rows, prompts, agents })
    }
}

/// The project of a folder as the server knows it, else the one that was `kept`, else the repository that
/// the folder is in.
#[cfg(not(target_arch = "wasm32"))]
fn project_of(projects: &Places, kept: Option<&String>, folder: &str) -> Option<String> {
    let home = std::env::home_dir();
    let expanded = readers::expand_tilde(folder, home.as_deref());
    if let Some(project) = agent_data::project_of(projects, &expanded).or(kept.map(String::as_str)) {
        return Some(project.to_owned());
    }
    let mut above = Path::new(expanded.as_ref()).ancestors().filter(|above| above.is_absolute());
    above.find(|above| above.join(".git").exists())?.to_str().map(str::to_owned)
}

enum News {
    Data(Data),
    Failed(&'static str),
}

struct Run {
    news: Receiver<News>,
    shared: Arc<Shared>,
}

#[derive(Default)]
pub struct Statistics {
    data: Option<Arc<Data>>,
    prices: Option<Arc<Prices>>,
    /// Counts the changes of what is shown.
    pub revision: u64,
    pub issue: Option<&'static str>,
    run: Option<Run>,
    ended: Option<Instant>,
    download: Option<Receiver<Result<Prices, &'static str>>>,
    /// Whether the user asked for the download that runs.
    price_asked: bool,
    /// When a download was last started without the user.
    price_tried: Option<Instant>,
    pub price_issue: Option<&'static str>,
}

impl Statistics {
    /// `None` before anything was counted.
    pub fn data(&self) -> Option<&Arc<Data>> {
        self.data.as_ref()
    }

    pub fn prices(&mut self) -> Arc<Prices> {
        Arc::clone(self.prices.get_or_insert_with(|| Arc::new(Prices::load())))
    }

    /// How much of the transcripts that have changed is read, from 0 to 1, or `None` when no run
    /// is reading.
    pub fn progress(&self) -> Option<f32> {
        let shared = &self.run.as_ref()?.shared;
        let total = shared.total.load(Ordering::Relaxed);
        let read = shared.read.load(Ordering::Relaxed);
        Some(if total == 0 { 0.0 } else { (read as f32 / total as f32).min(1.0) })
    }

    pub const fn is_downloading(&self) -> bool {
        self.download.is_some()
    }

    /// Asks models.dev for the current prices, for the user.
    pub fn download_prices(&mut self, ctx: &egui::Context) {
        if self.download.is_some() {
            return;
        }
        self.price_issue = None;
        self.start_download(ctx, true);
    }

    /// Auto-downloads prices when stale.
    fn refresh_prices(&mut self, ctx: &egui::Context) {
        if self.download.is_some() {
            return;
        }
        let today = jiff::ZonedDateTime::now().date();
        let now = Instant::now();
        if prices::is_refresh_due(&self.prices().date, today, self.price_tried, now) {
            self.price_tried = Some(now);
            self.start_download(ctx, false);
        }
    }

    fn start_download(&mut self, ctx: &egui::Context, asked: bool) {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (ctx, asked);
            self.price_asked = asked;
            self.price_failed("Price list downloads are unavailable in the browser.");
            self.revision += 1;
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
        let old = self.prices();
        let (tx, download) = crossbeam_channel::bounded(1);
        let ctx = ctx.clone();
        let today = jiff::ZonedDateTime::now().date().to_string();
        let spawned = std::thread::Builder::new().name("hexu-prices".into()).spawn(move || {
            let _ = tx.send(Prices::download(today, &old));
            ctx.request_repaint();
        });
        self.price_asked = asked;
        match spawned {
            Ok(_) => self.download = Some(download),
            Err(_) => self.price_failed("The price list could not be downloaded."),
        }
        self.revision += 1;
        }
    }

    /// Only a failure of what the user asked for is shown.
    fn price_failed(&mut self, issue: &'static str) {
        if self.price_asked {
            self.price_issue = Some(issue);
        } else {
            log::warn!("cannot refresh the price list: {issue}");
        }
    }

    /// Time until next scan (`None` if due).
    fn rest(&self, shown: bool) -> Option<Duration> {
        // What is known is shown at once when the page is opened for the first time. A run that has
        // failed waits, or each frame would start another one.
        if shown && self.data.is_none() && self.issue.is_none() {
            return None;
        }
        let interval = if shown { INTERVAL } else { HIDDEN_INTERVAL };
        interval.checked_sub(self.ended?.elapsed())
    }

    /// Requests a fresh transcript scan on the next update when no scan is running.
    pub fn refresh(&mut self) {
        if self.run.is_none() {
            self.ended = None;
            self.issue = None;
        }
    }

    /// Takes what is new, and starts a run when the last one is old. The first one waits until the
    /// page is `shown`, because it reads all transcripts there are.
    pub fn update(&mut self, state: &AppState, ctx: &egui::Context, shown: bool) {
        match self.download.as_ref().map(Receiver::try_recv) {
            None | Some(Err(TryRecvError::Empty)) => {}
            Some(answer) => {
                self.download = None;
                self.revision += 1;
                match answer {
                    Ok(Ok(prices)) => {
                        self.prices = Some(Arc::new(prices));
                        self.price_issue = None;
                    }
                    Ok(Err(issue)) => self.price_failed(issue),
                    Err(_) => self.price_failed("The price list could not be downloaded."),
                }
            }
        }
        // Before the run, which returns early while it reads. Tests stay off the network.
        if shown && !cfg!(test) {
            self.refresh_prices(ctx);
        }
        if let Some(run) = &self.run {
            loop {
                match run.news.try_recv() {
                    Ok(News::Data(data)) => {
                        self.data = Some(Arc::new(data));
                        self.issue = None;
                    }
                    Ok(News::Failed(issue)) => self.issue = Some(issue),
                    Err(TryRecvError::Empty) => return,
                    Err(TryRecvError::Disconnected) => break,
                }
                self.revision += 1;
            }
            self.run = None;
            self.revision += 1;
            self.ended = Some(Instant::now());
        }
        if !shown && self.ended.is_none() {
            let now = Instant::now();
            self.ended = now.checked_sub(HIDDEN_INTERVAL - FIRST_DELAY).or(Some(now));
        }
        if let Some(rest) = self.rest(shown) {
            ctx.request_repaint_after(rest);
            return;
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (state, ctx, shown);
            self.ended = Some(Instant::now());
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
        let Some(dir) = state_dir().filter(|_| !cfg!(test)) else {
            return;
        };
        let file = dir.join(FILE);
        if !shown && !file.exists() {
            self.ended = Some(Instant::now());
            return;
        }
        let server = match &state.connection {
            ConnectionState::Connected(info) => Some(info.server_id.clone()),
            _ => None,
        };
        let (tx, news) = crossbeam_channel::bounded(1);
        let untaken = news.clone();
        let shared = Arc::new(Shared::default());
        let (places, for_run) = (places::places(state), Arc::clone(&shared));
        let ctx = ctx.clone();
        let spawned = std::thread::Builder::new().name("hexu-statistics".into()).spawn(move || {
            perf::make_thread_idle();
            let homes = agent_data::homes();
            let mut send = |news| {
                // One that no frame has picked up is replaced.
                let _ = untaken.try_recv();
                let _ = tx.try_send(news);
                ctx.request_repaint();
            };
            let known = Known::load(places, server.as_deref());
            if let Err(error) = std::fs::create_dir_all(&dir)
                .map_err(|error| error.to_string())
                .and_then(|()| run(&file, &homes, &known, shown, &for_run, &mut send))
            {
                log::warn!("cannot count what agents have used: {error}");
                send(News::Failed("The statistics could not be updated."));
            }
            drop(tx);
            // The end of a run is noticed on a frame.
            ctx.request_repaint();
        });
        match spawned {
            Ok(_) => self.run = Some(Run { news, shared }),
            Err(error) => {
                log::warn!("cannot start to count what agents have used: {error}");
                self.issue = Some("The statistics could not be updated.");
                self.ended = Some(Instant::now());
            }
        }
        self.revision += 1;
        }
    }

    /// Stops a run after the files that it is reading.
    pub fn stop(&mut self) {
        if let Some(run) = &self.run {
            run.shared.stop.store(true, Ordering::Relaxed);
        }
    }

    #[cfg(test)]
    pub fn set(&mut self, data: Data) {
        self.data = Some(Arc::new(data));
        self.revision += 1;
    }
}

/// Reads what is new in the transcripts of all agents, the newest first. For a page that is hidden it
/// keeps the names in `known` and sends no data.
#[cfg(not(target_arch = "wasm32"))]
fn run(
    file: &Path,
    homes: &agent_data::Homes,
    known: &Known,
    is_shown: bool,
    shared: &Shared,
    send: &mut impl FnMut(News),
) -> Result<(), String> {
    let fail = |error: rusqlite::Error| error.to_string();
    let mut store = Store::open(file)?;
    let marks = store.marks().map_err(fail)?;
    let mut show = |store: &mut Store| -> rusqlite::Result<()> {
        let data = Data::load(store, known)?;
        if is_shown {
            send(News::Data(data));
        }
        Ok(())
    };
    if is_shown && !marks.is_empty() {
        show(&mut store).map_err(fail)?;
    }
    let mut sources = readers::sources(homes);
    let mark_of = |path: &Path| path.to_str().and_then(|path| marks.get(path));
    sources.retain(|source| match mark_of(&source.path) {
        Some(mark) => (mark.size, mark.modified) != (source.size, source.modified),
        // The first look at the history of the server reads all of it, so it waits for the page.
        None => is_shown || source.format != readers::Format::Paseo,
    });
    if sources.is_empty() {
        return if marks.is_empty() { show(&mut store).map_err(fail) } else { Ok(()) };
    }
    sources.sort_by_key(|source| Reverse(source.modified));
    let none = Mark::default();
    let left = |source| readers::left(source, mark_of(&source.path).unwrap_or(&none));
    shared.total.store(sources.iter().map(left).sum(), Ordering::Relaxed);
    let conversations = readers::conversations(homes);
    let (mut shown, mut result) = (Instant::now(), Ok(()));
    spread(
        sources.len(),
        || (),
        |(), at| {
            let source = &sources[at];
            readers::read(source, mark_of(&source.path).unwrap_or(&none), &conversations, shared)
        },
        |at, read| {
            let path = &sources[at].path;
            let added = match read {
                Ok(Some((events, after))) => path.to_str().map_or(Ok(false), |name| {
                    store.add(name, mark_of(path).unwrap_or(&none), &events, &after)
                }),
                Ok(None) => return false,
                Err(error) => {
                    log::warn!("cannot count what is in {}: {error}", path.display());
                    return true;
                }
            };
            if let Err(error) = added {
                result = Err(error);
                return false;
            }
            if is_shown && shown.elapsed() >= REPORT {
                result = show(&mut store);
                shown = Instant::now();
            }
            result.is_ok()
        },
    );
    result.map_err(fail)?;
    show(&mut store).map_err(fail)
}

#[cfg(test)]
mod tests;
