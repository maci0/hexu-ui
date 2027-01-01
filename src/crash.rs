//! Keeps a log of each crash of the app. A panic is written down where it happens. A signal such as
//! a segmentation fault leaves a few raw lines in a file that is open already, and the next start
//! makes a log of them. Daemon crashes come from its log, and the hexu CLI writes its own records.
//!
//! The logs are as private as the app's other files. `redact` cleans them before they go anywhere.

use crate::diff_cache::{FNV_OFFSET, fnv_bytes};
use crate::session::write_private;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU8, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock, PoisonError};
use crate::time::Instant;

pub const FOLDER: &str = "crashes";
const CLI_FOLDER: &str = "hexu";
const MOST_CLI_BYTES: u64 = 4096;
/// The commit that this build was made from. Empty for builds that are not releases.
pub const REVISION: &str = env!("HEXU_UI_REVISION");
/// What a crash that the user asks for in the settings says.
pub const TEST_MESSAGE: &str = "This is a test crash from the settings of Bug reports";
const MOST_FRAMES: usize = 48;
const MOST_LOGS: usize = 60;
/// Times of one crash that are kept, for the chart.
const MOST_TIMES: usize = 200;
const MOST_MESSAGE: usize = 4000;

/// The pages by the number of their [`crate::state::ActiveView`].
const PAGES: [&str; 25] = [
    "Conversation",
    "NewWorkspace",
    "Tasks",
    "Schedules",
    "Processes",
    "Skills",
    "Subscriptions",
    "Aliases",
    "Cleanup",
    "Yolo",
    "AotPlugin",
    "Settings",
    "AgentGraph",
    "Arena",
    "Spydr",
    "Terminal",
    "Browser",
    "Cua",
    "Statistics",
    "Map",
    "Sweep",
    "ImportSessions",
    "BugReports",
    "VisualAsk",
    "",
];

static RECORDER: OnceLock<Recorder> = OnceLock::new();
static GPU: Mutex<String> = Mutex::new(String::new());
static PAGE: AtomicU8 = AtomicU8::new(PAGES.len() as u8 - 1);
/// Whether a crash was written down that nobody has looked at.
static NEWS: AtomicBool = AtomicBool::new(false);
/// The thread that panicked last. A second panic on it ends the app with a signal.
static PANICKED: AtomicI32 = AtomicI32::new(0);

struct Recorder {
    dir: PathBuf,
    started: Instant,
    /// What each log of this run has in common.
    template: CrashLog,
    /// The file for signals.
    native: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    #[default]
    Panic,
    Signal,
    /// Of the daemon on this computer.
    Daemon,
    Cli,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Component {
    #[default]
    HexuUi,
    #[serde(rename = "hexud")]
    Paseo,
    Hexu,
}

impl Component {
    pub const fn label(self) -> &'static str {
        match self {
            Self::HexuUi => "hexu",
            Self::Paseo => "hexu-server",
            Self::Hexu => "hexu CLI",
        }
    }

    const fn id_prefix(self) -> &'static str {
        match self {
            Self::HexuUi => "hexu-ui",
            Self::Paseo => "paseo",
            Self::Hexu => "hexu-cli",
        }
    }
}

/// One crash, or the same one several times. Times are in Unix seconds.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CrashLog {
    pub kind: Kind,
    pub message: String,
    /// The file, line and column.
    pub location: String,
    pub thread: String,
    /// The innermost first.
    pub frames: Vec<String>,
    pub version: String,
    /// The commit of the build that crashed, if it is known.
    pub revision: String,
    /// When the build that crashed was made.
    pub built: i64,
    pub system: String,
    pub gpu: String,
    pub page: String,
    /// How long the app had run, in seconds.
    pub uptime: u64,
    /// Whether the app ended.
    pub ended: bool,
    pub times: Vec<i64>,
    /// With those whose time is no longer kept.
    pub count: u32,
}

impl CrashLog {
    pub const fn component(&self) -> Component {
        match self.kind {
            Kind::Panic | Kind::Signal => Component::HexuUi,
            Kind::Daemon => Component::Paseo,
            Kind::Cli => Component::Hexu,
        }
    }

    /// Names the crash, the same for each time and each computer it happens on.
    pub fn id(&self) -> String {
        let kind: &[u8] = match self.kind {
            Kind::Panic => b"panic",
            Kind::Signal => b"signal",
            Kind::Daemon => b"daemon",
            Kind::Cli => b"cli",
        };
        let mut hash = fnv_bytes(FNV_OFFSET, kind);
        let mut add = |text: &str| hash = fnv_bytes(fnv_bytes(hash, text.as_bytes()), &[0xff]);
        let (file, line) = split_location(&self.location);
        // Windows writes it another way.
        add(&file.replace('\\', "/"));
        add(&essence(&self.message));
        let own_function = if self.kind == Kind::Daemon { daemon::own_function } else { own_function };
        let own: Vec<&str> = self.frames.iter().filter_map(|frame| own_function(frame)).take(4).collect();
        if own.is_empty() {
            // Nothing else tells two crashes in one file apart. The line moves with each version, and
            // then the user is asked once more.
            add(line);
            if self.kind == Kind::Cli {
                self.frames.iter().take(4).for_each(|frame| add(frame));
            }
            if self.kind == Kind::Signal {
                add(&self.version);
                self.frames.iter().take(4).for_each(|frame| add(frame.split('[').next().unwrap_or(frame)));
            }
        }
        own.into_iter().for_each(&mut add);
        format!("{}-{hash:016x}", self.component().id_prefix())
    }

    pub fn is_of_daemon(&self) -> bool {
        self.kind == Kind::Daemon
    }

    pub fn is_test(&self) -> bool {
        self.component() == Component::HexuUi && self.message == TEST_MESSAGE
    }

    pub fn last(&self) -> i64 {
        self.times.last().copied().unwrap_or(0)
    }

    /// One line for a list.
    pub fn title(&self) -> String {
        let message = crate::display::single_line_summary(&self.message, 160);
        if message.is_empty() { "Crash without a message".to_owned() } else { message }
    }

    /// The log without texts in quotes, which can come from anywhere.
    pub fn without_quotes(&self) -> Self {
        Self { message: remove_quotes(&self.message, "<text>"), ..self.clone() }
    }

    /// The log as the agent and an issue get it, before it is cleaned.
    pub fn report(&self) -> String {
        let mut text = lines(&[
            ("Message", &self.message),
            ("Location", &self.location),
            ("Thread", &self.thread),
            ("Component", self.component().label()),
            ("Kind", match self.kind {
                Kind::Panic => "panic",
                Kind::Signal => "signal",
                Kind::Daemon => "end of the daemon",
                Kind::Cli => "uncaught CLI error",
            }),
            ("The app", match (self.kind, self.ended) {
                (Kind::Daemon, _) => "",
                (_, true) => "ended",
                (_, false) => "went on",
            }),
            ("Open page", &self.page),
            ("Last seen", &time_text(self.last())),
            ("Times seen", &self.count.to_string()),
        ]);
        text.push_str(&self.environment());
        text.push_str("\nBacktrace:\n");
        for (at, frame) in self.frames.iter().enumerate() {
            text.push_str(&format!("{at:>4}: {frame}\n"));
        }
        if self.frames.is_empty() {
            text.push_str("  (none)\n");
        }
        text
    }

    fn environment(&self) -> String {
        // The log of the daemon does not say how long it had run.
        let uptime = if self.is_of_daemon() { String::new() } else { crate::display::format_duration_secs(self.uptime.cast_signed()) };
        lines(&[
            ("Version", &self.version),
            ("Commit", &self.revision),
            ("Built", &time_text(self.built)),
            ("System", &self.system),
            ("Graphics", &self.gpu),
            ("Running for", &uptime),
        ])
    }
}

fn lines(values: &[(&str, &str)]) -> String {
    values.iter().filter(|(_, value)| !value.is_empty()).map(|(name, value)| format!("{name}: {value}\n")).collect()
}

/// In UTC, so that it does not tell where the user is.
fn time_text(secs: i64) -> String {
    let at = jiff::Timestamp::from_second(secs).ok().filter(|_| secs > 0);
    at.map(|at| at.strftime("%Y-%m-%d %H:%M UTC").to_string()).unwrap_or_default()
}

/// The file and the line of `src/a.rs:12:3`.
fn split_location(location: &str) -> (&str, &str) {
    let mut parts = location.rsplitn(3, ':');
    match (parts.next(), parts.next(), parts.next()) {
        (Some(_), Some(line), Some(file)) => (file, line),
        _ => (location, ""),
    }
}

/// `text` with `mark` in place of what stands in quotes.
fn remove_quotes(text: &str, mark: &str) -> String {
    let mut out = String::new();
    let mut quote = None;
    let mut last = ' ';
    for c in text.chars() {
        match quote {
            Some(open) if c == open => {
                quote = None;
                out.push(c);
            }
            Some(_) => {}
            // An apostrophe within a word is not a quote.
            None if matches!(c, '"' | '`') || (c == '\'' && !last.is_alphanumeric()) => {
                quote = Some(c);
                out.push(c);
                out.push_str(mark);
            }
            None => out.push(c),
        }
        last = c;
    }
    out
}

/// A message without what differs from time to time: numbers and quoted texts.
fn essence(message: &str) -> String {
    let line: String = message.lines().next().unwrap_or_default().chars().take(400).collect();
    let mut out = String::new();
    let mut rest = remove_quotes(&line, "");
    while let Some(at) = rest.find(|c: char| c.is_ascii_digit()) {
        out.push_str(&rest[..at]);
        out.push('#');
        let number = &rest[at..];
        let length = match number.strip_prefix("0x") {
            Some(hex) => 2 + hex.find(|c: char| !c.is_ascii_hexdigit()).unwrap_or(hex.len()),
            None => number.find(|c: char| !c.is_ascii_digit()).unwrap_or(number.len()),
        };
        rest = number[length..].to_owned();
    }
    out + &rest
}

/// The function of a frame if it belongs to this app.
fn own_function(frame: &str) -> Option<&str> {
    let name = frame.split(" at ").next().unwrap_or(frame).trim();
    let is_own = name.starts_with("hexu_ui::") || name.starts_with("<hexu_ui::");
    let is_plumbing = name.contains("::crash::");
    let end = name.rfind("::h").filter(|at| name.len() - at == 19).unwrap_or(name.len());
    (is_own && !is_plumbing).then(|| &name[..end])
}

/// Starts to keep logs in a folder in `state`.
pub fn install(state: &Path) {
    let dir = state.join(FOLDER);
    let template = CrashLog {
        version: crate::releases::version().to_owned(),
        revision: REVISION.to_owned(),
        built: crate::update::built_at().unwrap_or(0),
        system: system(),
        ..CrashLog::default()
    };
    let native = signals::open(&dir, &template);
    if RECORDER.set(Recorder { dir, started: Instant::now(), template, native }).is_err() {
        return;
    }
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        before(info);
        write_panic(info);
    }));
}

/// What a report about something that did not crash says about the app.
pub fn environment() -> String {
    let log = RECORDER.get().map(|recorder| CrashLog {
        gpu: GPU.lock().unwrap_or_else(PoisonError::into_inner).clone(),
        uptime: recorder.started.elapsed().as_secs(),
        ..recorder.template.clone()
    });
    log.map(|log| log.environment()).unwrap_or_default()
}

fn system() -> String {
    let release = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
    let name = release.lines().find_map(|line| line.strip_prefix("PRETTY_NAME=")).map(|name| name.trim_matches('"'));
    let desktop = ["XDG_CURRENT_DESKTOP", "XDG_SESSION_TYPE"].into_iter().filter_map(|name| std::env::var(name).ok());
    let mut parts = vec![format!("{} {}", std::env::consts::OS, std::env::consts::ARCH)];
    parts.extend(name.map(str::to_owned));
    parts.extend(desktop.filter(|value| !value.is_empty()));
    parts.join(", ")
}

pub fn set_gpu(name: &str) {
    GPU.lock().unwrap_or_else(PoisonError::into_inner).clone_from(&name.to_owned());
    signals::note("gpu", name);
}

/// Notes which page is open. Called for every frame.
pub fn set_page(page: crate::state::ActiveView) {
    PAGE.store(page as u8, Relaxed);
}

fn page() -> &'static str {
    PAGES.get(usize::from(PAGE.load(Relaxed))).copied().unwrap_or_default()
}

/// Whether there is a crash that was not looked at since the last call.
pub fn take_news() -> bool {
    NEWS.load(Relaxed) && NEWS.swap(false, Relaxed)
}

/// Makes a thread panic, to try what happens then. The app goes on.
pub fn test() {
    let _ = std::thread::Builder::new().name("hexu-ui-test-crash".into()).spawn(|| panic!("{TEST_MESSAGE}"));
}

/// Forgets the file for signals when the app ends as it should.
pub fn finish() {
    if let Some(recorder) = RECORDER.get()
        && let Some(native) = &recorder.native
    {
        let _ = std::fs::remove_file(recorder.dir.join(native));
    }
}

fn write_panic(info: &std::panic::PanicHookInfo<'_>) {
    let Some(recorder) = RECORDER.get() else { return };
    PANICKED.store(signals::thread_id(), Relaxed);
    let thread = std::thread::current();
    let thread = thread.name().unwrap_or("unnamed").to_owned();
    let mut frames = read_backtrace(&std::backtrace::Backtrace::force_capture().to_string());
    if frames.is_empty() {
        frames = signals::capture_own_frames();
    }
    let log = CrashLog {
        kind: Kind::Panic,
        message: info.payload_as_str().unwrap_or("The panic has no message").chars().take(MOST_MESSAGE).collect(),
        location: info.location().map(ToString::to_string).unwrap_or_default(),
        frames,
        // The thread that panics may hold the lock.
        gpu: GPU.try_lock().map(|gpu| gpu.clone()).unwrap_or_default(),
        page: page().to_owned(),
        uptime: recorder.started.elapsed().as_secs(),
        ended: thread == "main",
        thread,
        ..recorder.template.clone()
    };
    match add(&recorder.dir, log, jiff::Timestamp::now().as_second()) {
        Ok(()) => NEWS.store(true, Relaxed),
        Err(error) => eprintln!("hexu-ui: could not keep the crash log: {error}"),
    }
}

/// Writes a crash down, or counts it if it is known.
fn add(dir: &Path, mut log: CrashLog, at: i64) -> std::io::Result<()> {
    // Two threads can panic at once.
    static WRITING: Mutex<()> = Mutex::new(());
    let _writing = WRITING.lock().unwrap_or_else(PoisonError::into_inner);
    let id = log.id();
    let name = format!("{id}.json");
    if let Some(known) = read(&dir.join(&name)) {
        log.times = known.times;
        log.count = known.count;
    }
    log.count = log.count.saturating_add(1);
    log.times.push(at);
    let old = log.times.len().saturating_sub(MOST_TIMES);
    log.times.drain(..old);
    write_private(dir, &name, &serde_json::to_vec_pretty(&log)?)
}

fn read(path: &Path) -> Option<CrashLog> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

/// Removes what is known about a crash.
pub fn forget(state: &Path, id: &str) {
    let dir = state.join(FOLDER);
    if id.starts_with("hexu-cli-") {
        for (path, log) in cli_records(&dir) {
            if log.id() == id {
                let _ = std::fs::remove_file(path);
            }
        }
    } else {
        let _ = std::fs::remove_file(dir.join(format!("{id}.json")));
    }
}

fn cli_records(dir: &Path) -> impl Iterator<Item = (PathBuf, CrashLog)> {
    std::fs::read_dir(dir.join(CLI_FOLDER)).into_iter().flatten().flatten().filter_map(|entry| {
        let path = entry.path();
        if path.extension()? != "json" || !entry.file_type().ok()?.is_file() {
            return None;
        }
        let mut bytes = Vec::new();
        std::fs::File::open(&path).ok()?.take(MOST_CLI_BYTES + 1).read_to_end(&mut bytes).ok()?;
        if bytes.len() as u64 > MOST_CLI_BYTES {
            return None;
        }
        let log: CrashLog = serde_json::from_slice(&bytes).ok()?;
        (log.kind == Kind::Cli && log.count == 1 && log.times.len() == 1).then_some((path, log))
    })
}

/// All crashes that are kept, the last one first. Reads files and may run a program, so it is not for
/// the UI thread.
pub fn load(state: &Path) -> Vec<(String, CrashLog)> {
    let dir = state.join(FOLDER);
    let own = RECORDER.get().and_then(|recorder| recorder.native.as_deref());
    signals::collect(&dir, own);
    let files = std::fs::read_dir(&dir).into_iter().flatten().flatten();
    let mut logs: Vec<(String, CrashLog, Vec<PathBuf>)> = files
        .filter_map(|file| {
            let name = file.file_name().into_string().ok()?;
            let id = name.strip_suffix(".json").filter(|id| id.starts_with("hexu-ui-") || id.starts_with("paseo-"))?;
            let path = file.path();
            Some((id.to_owned(), read(&path)?, vec![path]))
        })
        .collect();

    // Each CLI invocation publishes a separate record, so concurrent crashes cannot overwrite
    // each other. Group them by signature here.
    let mut cli = HashMap::<String, Vec<(PathBuf, CrashLog)>>::new();
    for (path, log) in cli_records(&dir) {
        cli.entry(log.id()).or_default().push((path, log));
    }
    for (id, mut records) in cli {
        records.sort_unstable_by(|(a, first), (b, next)| first.last().cmp(&next.last()).then_with(|| a.cmp(b)));
        let count = u32::try_from(records.len()).unwrap_or(u32::MAX);
        let (last_path, mut log) = records.pop().expect("a CLI crash group has a record");
        let older = records.len().saturating_sub(MOST_TIMES - 1);
        log.times.splice(..0, records[older..].iter().map(|(_, record)| record.last()));
        log.count = count;
        let paths = records.into_iter().map(|(path, _)| path).chain([last_path]).collect();
        logs.push((id, log, paths));
    }

    logs.sort_by(|(a, first, _), (b, next, _)| next.last().cmp(&first.last()).then_with(|| a.cmp(b)));
    for (_, _, paths) in logs.drain(logs.len().min(MOST_LOGS)..) {
        for path in paths {
            let _ = std::fs::remove_file(path);
        }
    }
    logs.into_iter().map(|(id, log, _)| (id, log)).collect()
}

/// Trims panic-hook and thread-start wrappers from resolved frames.
fn trim_frames(mut frames: Vec<String>) -> Vec<String> {
    // The standard library marks where the panic begins and where the thread did.
    if let Some(end) = frames.iter().position(|frame| frame.contains("__rust_end_short_backtrace")) {
        let is_report = |frame: &String| {
            ["std::panicking::", "__rustc::rust_begin_unwind", "core::panicking::", "core::option::", "core::result::", "core::str::", "core::slice::", "core::cell::"]
                .iter()
                .any(|start| frame.starts_with(start))
        };
        let reports = frames[end + 1..].iter().take_while(|frame| is_report(frame)).count();
        frames.drain(..=end + reports);
    }
    if let Some(end) = frames.iter().position(|frame| frame.contains("__rust_begin_short_backtrace")) {
        frames.truncate(end);
    }
    frames.truncate(MOST_FRAMES);
    if frames.iter().all(|frame| frame.contains("<unknown>")) { Vec::new() } else { frames }
}

/// The frames of a backtrace of the standard library, without those of the panic itself.
fn read_backtrace(text: &str) -> Vec<String> {
    let mut frames: Vec<String> = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if let Some(place) = line.strip_prefix("at ") {
            if let Some(frame) = frames.last_mut() {
                frame.push_str(" at ");
                frame.push_str(place);
            }
        } else if let Some((number, name)) = line.split_once(": ")
            && number.bytes().all(|b| b.is_ascii_digit())
        {
            frames.push(name.to_owned());
        }
    }
    trim_frames(frames)
}

pub mod daemon;
#[cfg(unix)]
mod signals;
#[cfg(unix)]
pub(crate) mod symbols;

#[cfg(not(unix))]
mod signals {
    use super::CrashLog;
    use std::path::Path;

    pub fn open(_: &Path, _: &CrashLog) -> Option<String> {
        None
    }
    pub fn note(_: &str, _: &str) {}
    pub fn collect(_: &Path, _: Option<&str>) {}
    pub fn capture_own_frames() -> Vec<String> {
        Vec::new()
    }
    pub const fn thread_id() -> i32 {
        0
    }
}

#[cfg(test)]
mod tests;
