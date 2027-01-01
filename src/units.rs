//! The systemd units that agents leave behind. Nothing records who wrote a unit file, so a unit
//! counts when its files name a folder that agents work in.

use crate::host;
use crate::perf;
use crate::places::{self, Places};
use crate::state::AppState;
use crossbeam_channel::Receiver;
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use crate::time::{Duration, Instant};

const INTERVAL: Duration = Duration::from_secs(5);
/// How long `systemctl` may take to answer.
const TIMEOUT: Duration = Duration::from_secs(5);
const MAX_FILE_BYTES: u64 = 256 * 1024;
const PROPERTIES: &str = "--property=Id,Description,LoadState,ActiveState,SubState,\
                          UnitFileState,MemoryCurrent,CPUUsageNSec";
const KINDS: [&str; 10] = [
    "service", "timer", "socket", "path", "target", "slice", "mount", "automount", "swap", "scope",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnitState {
    Running,
    /// Active without a process: a timer, a socket or a finished one-shot service.
    Waiting,
    Done,
    Restarting,
    Failed,
    Stopped,
    /// Its files cannot be loaded.
    Broken,
    /// Only drop-in files remain.
    Missing,
    /// Runs only under names that fill in the part after the `@`.
    Template,
    Unknown,
}

impl UnitState {
    fn parse(load: &str, active: &str, sub: &str) -> Self {
        match (load, active, sub) {
            (_, "failed", _) => Self::Failed,
            (_, "activating", "auto-restart" | "auto-restart-queued") => Self::Restarting,
            (_, "active", "waiting" | "listening") => Self::Waiting,
            (_, "active", "exited" | "elapsed") => Self::Done,
            (_, "active" | "activating" | "deactivating" | "reloading" | "refreshing", _) => {
                Self::Running
            }
            ("bad-setting" | "error", _, _) => Self::Broken,
            ("not-found", _, _) => Self::Missing,
            (_, "inactive", _) => Self::Stopped,
            _ => Self::Unknown,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Running => "Running",
            Self::Waiting => "Waiting",
            Self::Done => "Done",
            Self::Restarting => "Restarting",
            Self::Failed => "Failed",
            Self::Stopped => "Stopped",
            Self::Broken => "Not loadable",
            Self::Missing => "No unit file",
            Self::Template => "Template",
            Self::Unknown => "Unknown",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Unit {
    pub name: String,
    /// Whether it belongs to the system and not to the user.
    pub system: bool,
    pub description: String,
    /// The file that names the folder.
    pub file: PathBuf,
    /// The folder of the project.
    pub project: String,
    /// Referenced workspace, worktree, or project folder.
    pub folder: String,
    /// Whether that folder no longer exists.
    pub gone: bool,
    pub state: UnitState,
    /// What systemd says about starting it: "enabled", "static" and so on.
    pub startup: String,
    pub memory: Option<u64>,
    /// Percent of one core since the previous look.
    pub cpu: Option<f32>,
    cpu_time_ns: Option<u64>,
}

struct Scan {
    units: Vec<Unit>,
    at: Instant,
}

/// Looks for units while something shows them.
#[derive(Default)]
pub struct Units {
    latest: Option<Scan>,
    run: Option<Receiver<Scan>>,
}

impl Units {
    /// Units by name (`None` before first scan).
    pub fn list(&self) -> Option<&[Unit]> {
        self.latest.as_ref().map(|scan| scan.units.as_slice())
    }

    #[cfg(test)]
    pub fn set(&mut self, units: Vec<Unit>) {
        self.latest = Some(Scan {
            units,
            at: Instant::now(),
        });
    }

    /// Takes what the last look found, and looks again when that is old. Call it on every frame
    /// that shows units.
    pub fn update(&mut self, state: &AppState, ctx: &egui::Context) {
        if let Some(run) = &self.run {
            match run.try_recv() {
                Ok(mut scan) => {
                    if let Some(before) = &self.latest {
                        measure_cpu(&mut scan, before);
                    }
                    self.latest = Some(scan);
                }
                Err(crossbeam_channel::TryRecvError::Empty) => return,
                Err(crossbeam_channel::TryRecvError::Disconnected) => {}
            }
            self.run = None;
        }
        ctx.request_repaint_after(INTERVAL);
        if self.latest.as_ref().is_some_and(|scan| scan.at.elapsed() < INTERVAL) {
            return;
        }
        let (tx, rx) = crossbeam_channel::bounded(1);
        let (places, ctx) = (places::places(state), ctx.clone());
        let spawned = std::thread::Builder::new()
            .name("hexu-units".into())
            .spawn(move || {
                perf::lower_worker_thread_priority();
                let units = scan(places::with_worktrees(places));
                let _ = tx.send(Scan { units, at: Instant::now() });
                ctx.request_repaint();
            });
        match spawned {
            Ok(_) => self.run = Some(rx),
            Err(error) => log::warn!("cannot look for units: {error}"),
        }
    }
}

fn measure_cpu(scan: &mut Scan, before: &Scan) {
    let elapsed = (scan.at - before.at).as_nanos() as f64;
    for unit in &mut scan.units {
        let mut old = before.units.iter();
        let old = old.find(|old| old.name == unit.name && old.system == unit.system);
        let used = old.and_then(|old| unit.cpu_time_ns?.checked_sub(old.cpu_time_ns?));
        unit.cpu = used.map(|used| (used as f64 / elapsed * 100.0) as f32);
    }
}

/// The files of a unit, the main one first when it is among them.
#[derive(Debug, Default)]
struct Source {
    files: Vec<(PathBuf, String)>,
}

/// By whether they belong to the system, and by name.
type Sources = BTreeMap<(bool, String), Source>;

/// Where units are written by hand or made with `systemd-run`, and whether for the system. What
/// packages install is not among them.
fn unit_dirs() -> Vec<(PathBuf, bool)> {
    let home = std::env::home_dir().unwrap_or_default();
    let base = |name: &str, fallback: &str| host::folder(name).unwrap_or_else(|| home.join(fallback));
    let mut dirs = vec![
        (base("XDG_CONFIG_HOME", ".config").join("systemd/user"), false),
        (base("XDG_DATA_HOME", ".local/share").join("systemd/user"), false),
        (host::path(Path::new("/etc/systemd/user")), false),
        (host::path(Path::new("/etc/systemd/system")), true),
        ("/run/systemd/system".into(), true),
        ("/run/systemd/transient".into(), true),
    ];
    if let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from) {
        dirs.push((runtime.join("systemd/user"), false));
        dirs.push((runtime.join("systemd/transient"), false));
    }
    dirs
}

fn is_unit_name(name: &str) -> bool {
    let stem = name.rsplit_once('.').filter(|(_, kind)| KINDS.contains(kind));
    stem.is_some_and(|(stem, _)| {
        let allowed = |c: char| c.is_ascii_alphanumeric() || ":-_.\\@".contains(c);
        !stem.is_empty() && stem.chars().all(allowed)
    })
}

fn read_text(path: &Path) -> Option<String> {
    // A masked unit links to a device.
    if !path.metadata().ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    let file = std::fs::File::open(path).ok()?;
    file.take(MAX_FILE_BYTES).read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

fn read_sources(dirs: &[(PathBuf, bool)]) -> Sources {
    let mut sources = Sources::new();
    for (dir, system) in dirs {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let (path, name) = (entry.path(), entry.file_name());
            let Some(name) = name.to_str() else { continue };
            if let Some(name) = name.strip_suffix(".d").filter(|name| is_unit_name(name)) {
                for file in std::fs::read_dir(&path).into_iter().flatten().flatten() {
                    let file = file.path();
                    if file.extension().is_some_and(|kind| kind == "conf")
                        && let Some(text) = read_text(&file)
                    {
                        let source = sources.entry((*system, name.to_owned())).or_default();
                        source.files.push((file, text));
                    }
                }
                continue;
            }
            if !is_unit_name(name) {
                continue;
            }
            // A link to a unit of another name is an alias of it.
            let is_alias = entry
                .file_type()
                .ok()
                .is_some_and(|ft| ft.is_symlink())
                && path
                    .canonicalize()
                    .ok()
                    .is_some_and(|real| real.file_name() != Some(name.as_ref()));
            if !is_alias
                && let Some(text) = read_text(&path)
            {
                let source = sources.entry((*system, name.to_owned())).or_default();
                source.files.insert(0, (path, text));
            }
        }
    }
    sources
}

/// The value of the first line that sets `key`.
fn setting<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    let mut lines = text.lines().filter_map(|line| line.trim().split_once('='));
    lines.find_map(|(name, value)| (name.trim_end() == key).then(|| value.trim()))
}

/// The unit that a timer, socket or path unit starts.
fn started_unit(name: &str, source: &Source) -> Option<String> {
    let (stem, kind) = name.rsplit_once('.')?;
    let key = match kind {
        "timer" | "path" => "Unit",
        "socket" => "Service",
        _ => return None,
    };
    let named = source.files.iter().find_map(|(_, text)| setting(text, key));
    Some(named.map_or_else(|| format!("{stem}.service"), str::to_owned))
}

/// First workspace folder referenced in text.
struct Finder {
    home: String,
    /// hexu worktrees (may be deleted with the workspace).
    worktrees: Option<PathBuf>,
    /// As written, with links followed, and the project.
    places: Vec<(PathBuf, PathBuf, String)>,
    /// Per-scan cache of `Path::canonicalize` results to avoid repeated syscalls on shared prefixes.
    canonical_cache: RefCell<HashMap<PathBuf, Option<PathBuf>>>,
}

struct Found {
    folder: PathBuf,
    project: String,
}

impl Finder {
    fn new(places: Places, home: &Path, worktrees: Option<PathBuf>) -> Self {
        let resolved = |(folder, project): (String, String)| {
            let folder = PathBuf::from(folder);
            (folder.clone(), places::resolve(&folder), project)
        };
        Self {
            home: home.to_string_lossy().into_owned(),
            worktrees,
            places: places.into_iter().map(resolved).collect(),
            canonical_cache: RefCell::new(HashMap::new()),
        }
    }

    fn canonicalize_cached(&self, path: &Path) -> Option<PathBuf> {
        if let Some(hit) = self.canonical_cache.borrow().get(path) {
            return hit.clone();
        }
        let resolved = path.canonicalize().ok();
        self.canonical_cache
            .borrow_mut()
            .insert(path.to_path_buf(), resolved.clone());
        resolved
    }

    fn find_path(&self, path: &Path) -> Option<Found> {
        // Every folder on the way counts: the last part of `project/bin/python` can link away.
        let real: Vec<PathBuf> = path
            .ancestors()
            .filter_map(|p| self.canonicalize_cached(p))
            .collect();
        let holds = |(written, resolved, _): &&(PathBuf, PathBuf, String)| {
            path.starts_with(written) || real.iter().any(|real| real.starts_with(resolved))
        };
        let innermost = self.places.iter().filter(holds);
        if let Some((folder, _, project)) = innermost.max_by_key(|(_, r, _)| r.components().count())
        {
            return Some(Found { folder: folder.clone(), project: project.clone() });
        }
        // `<worktrees>/<id>/<name>`
        let base = self.worktrees.as_ref()?;
        let mut rest = path.strip_prefix(base).ok()?.components();
        let folder = base.join(rest.next()?).join(rest.next()?);
        let project = folder.to_string_lossy().into_owned();
        Some(Found { folder, project })
    }

    fn find(&self, text: &str) -> Option<Found> {
        let mut text = Cow::Borrowed(text);
        if text.contains("%h") {
            text = Cow::Owned(text.replace("%h", &self.home));
        }
        if text.contains("${HOME}") {
            text = Cow::Owned(text.replace("${HOME}", &self.home));
        }
        if text.contains("$HOME") {
            text = Cow::Owned(text.replace("$HOME", &self.home));
        }
        // Words end at spaces, so a folder that has some is looked for as a whole.
        let spaced = self.places.iter().find(|(folder, _, _)| {
            let folder = folder.to_string_lossy();
            folder.contains(' ') && text.contains(&*folder)
        });
        if let Some((folder, _, project)) = spaced {
            return Some(Found { folder: folder.clone(), project: project.clone() });
        }
        // Direct case-insensitive substring match for Windows drive paths (e.g. `C:\Users\...`).
        let win_match = self.places.iter().find(|(folder, _, _)| {
            let s = folder.to_string_lossy();
            s.as_bytes().get(1) == Some(&b':')
                && text.to_ascii_lowercase().contains(&s.to_ascii_lowercase())
        });
        if let Some((folder, _, project)) = win_match {
            return Some(Found { folder: folder.clone(), project: project.clone() });
        }
        let ends_word = |c: char| c.is_whitespace() || "\"'`=:;,|&<>()!".contains(c);
        text.split(ends_word)
            .filter_map(|word| word.find('/').map(|at| &word[at..]))
            .find_map(|path| self.find_path(Path::new(path)))
    }
}

/// Units referencing agent folders and their triggers (without runtime state).
fn find_units(sources: &Sources, finder: &Finder) -> Vec<Unit> {
    let mut units: BTreeMap<(bool, String), Unit> = BTreeMap::new();
    let unit = |(system, name): &(bool, String), source: &Source, file: &Path, found: Found| Unit {
        name: name.clone(),
        system: *system,
        description: {
            let mut texts = source.files.iter();
            let text = texts.find_map(|(_, text)| setting(text, "Description"));
            text.unwrap_or_default().to_owned()
        },
        file: file.to_owned(),
        folder: found.folder.to_string_lossy().into_owned(),
        gone: !found.folder.exists(),
        project: found.project,
        state: if name.contains("@.") { UnitState::Template } else { UnitState::Unknown },
        startup: String::new(),
        memory: None,
        cpu: None,
        cpu_time_ns: None,
    };
    for (key, source) in sources {
        // The desktop makes a unit for every app it starts, with the folder it was started in.
        let from_desktop = |(_, text): &(PathBuf, String)| {
            setting(text, "SourcePath").is_some_and(|path| path.ends_with(".desktop"))
        };
        if source.files.iter().any(from_desktop) {
            continue;
        }
        let found = source.files.iter().find_map(|(file, text)| {
            let real = file.canonicalize().ok();
            let lives_there = real.and_then(|real| finder.find_path(&real));
            Some((file, lives_there.or_else(|| finder.find(text))?))
        });
        if let Some((file, found)) = found {
            units.insert(key.clone(), unit(key, source, file, found));
        }
    }
    for (key, source) in sources {
        let starts = started_unit(&key.1, source).and_then(|name| units.get(&(key.0, name)));
        if let (Some(started), Some((file, _))) = (starts, source.files.first())
            && !units.contains_key(key)
        {
            let folder = PathBuf::from(&started.folder);
            let found = Found { folder, project: started.project.clone() };
            units.insert(key.clone(), unit(key, source, file, found));
        }
    }
    units.into_values().collect()
}

/// `systemctl show` output for `names` (empty on failure).
fn systemctl_show(system: bool, names: &[String]) -> String {
    let mut command = host::command("systemctl", &[]);
    if !system {
        command.arg("--user");
    }
    command.args(["show", PROPERTIES, "--"]).args(names);
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            log::warn!("cannot run systemctl: {error}");
            return String::new();
        }
    };
    let (tx, rx) = crossbeam_channel::bounded(1);
    if let Some(mut stdout) = child.stdout.take() {
        std::thread::spawn(move || {
            let mut text = String::new();
            let _ = stdout.read_to_string(&mut text);
            let _ = tx.send(text);
        });
    }
    let text = rx.recv_timeout(TIMEOUT).unwrap_or_else(|_| {
        log::warn!("systemctl did not answer");
        let _ = child.kill();
        String::new()
    });
    let _ = child.wait();
    text
}

/// Populates `systemctl show` data (expands templates into running instances).
fn apply_show(units: &mut Vec<Unit>, system: bool, text: &str) {
    for block in text.split("\n\n") {
        let values: HashMap<&str, &str> =
            block.lines().filter_map(|line| line.split_once('=')).collect();
        let get = |key: &str| values.get(key).copied().unwrap_or_default();
        let id = get("Id");
        let named = |unit: &Unit, name: &str| unit.system == system && unit.name == name;
        let at = units.iter().position(|unit| named(unit, id)).or_else(|| {
            let (stem, rest) = id.split_once('@')?;
            let template = format!("{stem}@.{}", rest.rsplit_once('.')?.1);
            let template = units.iter().find(|unit| named(unit, &template))?;
            units.push(Unit { name: id.to_owned(), ..template.clone() });
            Some(units.len() - 1)
        });
        let Some(unit) = at.and_then(|at| units.get_mut(at)) else {
            continue;
        };
        unit.state = UnitState::parse(get("LoadState"), get("ActiveState"), get("SubState"));
        unit.startup = get("UnitFileState").to_owned();
        let number = |key: &str| get(key).parse::<u64>().ok().filter(|n| *n != u64::MAX);
        unit.memory = number("MemoryCurrent");
        unit.cpu_time_ns = number("CPUUsageNSec");
        // For a unit without files of its own, systemd repeats the name.
        if !matches!(get("Description"), "" | "[not set]") && get("Description") != id {
            unit.description = get("Description").to_owned();
        }
    }
}

/// Extracts `<key>name</key><string>value</string>` from an XML launchd plist.
#[cfg(any(target_os = "macos", test))]
fn plist_string<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    let needle = format!("<key>{key}</key>");
    let after = text.split_once(&needle)?.1;
    let start = after.find("<string>")? + "<string>".len();
    let rest = &after[start..];
    let end = rest.find("</string>")?;
    Some(rest[..end].trim())
}

#[cfg(any(target_os = "macos", test))]
fn plist_bool(text: &str, key: &str) -> bool {
    let needle = format!("<key>{key}</key>");
    let Some((_, after)) = text.split_once(&needle) else {
        return false;
    };
    let trimmed = after.trim_start();
    trimmed.starts_with("<true/>") || trimmed.starts_with("<true />")
}

/// Parses `launchctl list` (`PID\tStatus\tLabel`) into `label -> UnitState`.
#[cfg(any(target_os = "macos", test))]
fn parse_launchctl_list(text: &str) -> HashMap<String, UnitState> {
    let mut out = HashMap::new();
    for line in text.lines().skip(1) {
        let mut parts = line.splitn(3, '\t');
        let (Some(pid), Some(status), Some(label)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let state = if pid.trim() != "-" && pid.trim().parse::<u32>().is_ok() {
            UnitState::Running
        } else if status.trim().parse::<i32>().is_ok_and(|code| code != 0) {
            UnitState::Failed
        } else {
            UnitState::Waiting
        };
        out.insert(label.trim().to_owned(), state);
    }
    out
}

/// Parses locale-independent JSON emitted by PowerShell for Windows Scheduled Tasks and Services.
#[cfg(any(windows, test))]
fn parse_windows_units_json(text: &str, finder: &Finder) -> Vec<Unit> {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(text.trim()) else {
        return Vec::new();
    };
    fn as_list(v: Option<&serde_json::Value>) -> Vec<&serde_json::Value> {
        match v {
            Some(serde_json::Value::Array(arr)) => arr.iter().collect(),
            Some(obj @ serde_json::Value::Object(_)) => vec![obj],
            _ => Vec::new(),
        }
    }
    let mut units = Vec::new();
    let mut seen = BTreeMap::new();

    for task in as_list(val.get("tasks")) {
        let name = task.get("Name").and_then(|v| v.as_str()).unwrap_or("").trim();
        if name.is_empty() {
            continue;
        }
        let task_path = task.get("Path").and_then(|v| v.as_str()).unwrap_or("\\");
        let cmd = task.get("Cmd").and_then(|v| v.as_str()).unwrap_or("").trim();
        let cwd = task.get("Cwd").and_then(|v| v.as_str()).unwrap_or("").trim();
        let combined = format!("{cmd} {cwd}");
        let Some(found) = finder.find(&combined) else {
            continue;
        };
        let full_name = format!("{}{}", task_path.trim_start_matches('\\'), name);
        if seen.insert((false, full_name.clone()), ()).is_some() {
            continue;
        }
        // ScheduledTask State enum: 1=Disabled, 2=Queued, 3=Ready, 4=Running.
        let state_num = task.get("State").and_then(|v| v.as_u64());
        let state_str = task.get("State").and_then(|v| v.as_str()).unwrap_or("");
        let (state, startup) = match state_num {
            Some(4) => (UnitState::Running, "enabled".to_owned()),
            Some(2 | 3) => (UnitState::Waiting, "enabled".to_owned()),
            Some(1) => (UnitState::Stopped, "disabled".to_owned()),
            _ if state_str.eq_ignore_ascii_case("running") => (UnitState::Running, "enabled".to_owned()),
            _ if state_str.eq_ignore_ascii_case("ready") || state_str.eq_ignore_ascii_case("queued") => {
                (UnitState::Waiting, "enabled".to_owned())
            }
            _ if state_str.eq_ignore_ascii_case("disabled") => (UnitState::Stopped, "disabled".to_owned()),
            _ => (UnitState::Unknown, String::new()),
        };
        units.push(Unit {
            name: full_name,
            system: false,
            description: cmd.to_owned(),
            file: PathBuf::from(format!("{task_path}{name}")),
            folder: found.folder.to_string_lossy().into_owned(),
            gone: !found.folder.exists(),
            project: found.project,
            state,
            startup,
            memory: None,
            cpu: None,
            cpu_time_ns: None,
        });
    }

    for svc in as_list(val.get("services")) {
        let name = svc.get("Name").and_then(|v| v.as_str()).unwrap_or("").trim();
        let path_name = svc.get("PathName").and_then(|v| v.as_str()).unwrap_or("").trim();
        if name.is_empty() || path_name.is_empty() {
            continue;
        }
        let Some(found) = finder.find(path_name) else {
            continue;
        };
        if seen.insert((true, name.to_owned()), ()).is_some() {
            continue;
        }
        let display = svc.get("DisplayName").and_then(|v| v.as_str()).unwrap_or("").trim();
        let state_str = svc.get("State").and_then(|v| v.as_str()).unwrap_or("");
        let start_mode = svc.get("StartMode").and_then(|v| v.as_str()).unwrap_or("");
        let state = if state_str.eq_ignore_ascii_case("running") {
            UnitState::Running
        } else if state_str.eq_ignore_ascii_case("start pending")
            || state_str.eq_ignore_ascii_case("continue pending")
        {
            UnitState::Restarting
        } else if state_str.eq_ignore_ascii_case("stopped") || state_str.eq_ignore_ascii_case("paused") {
            UnitState::Stopped
        } else {
            UnitState::Unknown
        };
        let startup = match start_mode.to_ascii_lowercase().as_str() {
            "auto" => "auto".to_owned(),
            "manual" => "manual".to_owned(),
            "disabled" => "disabled".to_owned(),
            other => other.to_owned(),
        };
        units.push(Unit {
            name: name.to_owned(),
            system: true,
            description: if !display.is_empty() && display != name {
                display.to_owned()
            } else {
                path_name.to_owned()
            },
            file: PathBuf::from(path_name),
            folder: found.folder.to_string_lossy().into_owned(),
            gone: !found.folder.exists(),
            project: found.project,
            state,
            startup,
            memory: None,
            cpu: None,
            cpu_time_ns: None,
        });
    }

    units
}

#[cfg(any(target_os = "macos", windows))]
fn run_with_timeout(mut command: std::process::Command) -> String {
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    let Ok(mut child) = command.spawn() else {
        return String::new();
    };
    let (tx, rx) = crossbeam_channel::bounded(1);
    if let Some(mut stdout) = child.stdout.take() {
        std::thread::spawn(move || {
            let mut text = String::new();
            let _ = stdout.read_to_string(&mut text);
            let _ = tx.send(text);
        });
    }
    let text = rx.recv_timeout(TIMEOUT).unwrap_or_else(|_| {
        let _ = child.kill();
        String::new()
    });
    let _ = child.wait();
    text
}

#[cfg(target_os = "macos")]
fn scan(places: Places) -> Vec<Unit> {
    let home = std::env::home_dir().unwrap_or_default();
    let worktrees = places::paseo_home().map(|home| home.join("worktrees"));
    let finder = Finder::new(places, &home, worktrees);
    let dirs = [
        (false, home.join("Library/LaunchAgents")),
        (true, PathBuf::from("/Library/LaunchAgents")),
        (true, PathBuf::from("/Library/LaunchDaemons")),
    ];
    let live = parse_launchctl_list(&run_with_timeout({
        let mut cmd = std::process::Command::new("launchctl");
        cmd.arg("list");
        cmd
    }));
    let mut units = Vec::new();
    for (system, dir) in dirs {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("plist") {
                continue;
            }
            let Ok(meta) = std::fs::metadata(&path) else {
                continue;
            };
            if meta.len() > MAX_FILE_BYTES {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            let Some(found) = finder.find(&text) else {
                continue;
            };
            let label = plist_string(&text, "Label")
                .map(str::to_owned)
                .unwrap_or_else(|| {
                    path.file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("launchd")
                        .to_owned()
                });
            let disabled = plist_bool(&text, "Disabled");
            let state = live.get(&label).copied().unwrap_or(if disabled {
                UnitState::Stopped
            } else {
                UnitState::Unknown
            });
            let startup = if disabled {
                "disabled"
            } else if plist_bool(&text, "RunAtLoad") {
                "run-at-load"
            } else if plist_bool(&text, "KeepAlive") {
                "keep-alive"
            } else {
                "loaded"
            }
            .to_owned();
            let description = plist_string(&text, "Program")
                .or_else(|| plist_string(&text, "WorkingDirectory"))
                .unwrap_or("")
                .to_owned();
            units.push(Unit {
                name: label,
                system,
                description,
                file: path,
                folder: found.folder.to_string_lossy().into_owned(),
                gone: !found.folder.exists(),
                project: found.project,
                state,
                startup,
                memory: None,
                cpu: None,
                cpu_time_ns: None,
            });
        }
    }
    units.sort_by(|a, b| a.name.cmp(&b.name).then(a.system.cmp(&b.system)));
    units
}

#[cfg(windows)]
fn scan(places: Places) -> Vec<Unit> {
    let home = std::env::home_dir().unwrap_or_default();
    let worktrees = places::paseo_home().map(|home| home.join("worktrees"));
    let finder = Finder::new(places, &home, worktrees);
    let ps_script = concat!(
        "$tasks = Get-ScheduledTask -ErrorAction SilentlyContinue | ForEach-Object { ",
        "$a = $_.Actions | Select-Object -First 1; ",
        "[pscustomobject]@{ Name=$_.TaskName; Path=$_.TaskPath; State=[int]$_.State; ",
        "Cmd=($a.Execute + ' ' + $a.Arguments).Trim(); Cwd=$a.WorkingDirectory } }; ",
        "$services = Get-CimInstance Win32_Service -ErrorAction SilentlyContinue | ",
        "Select-Object Name,DisplayName,State,StartMode,PathName; ",
        "@{ tasks=$tasks; services=$services } | ConvertTo-Json -Depth 3 -Compress"
    );
    let mut cmd = std::process::Command::new("powershell.exe");
    cmd.args(["-NoProfile", "-NonInteractive", "-Command", ps_script]);
    let text = run_with_timeout(cmd);
    let mut units = parse_windows_units_json(&text, &finder);
    units.sort_by(|a, b| a.name.cmp(&b.name).then(a.system.cmp(&b.system)));
    units
}

#[cfg(not(any(target_os = "macos", windows)))]
fn scan(places: Places) -> Vec<Unit> {
    let home = std::env::home_dir().unwrap_or_default();
    let worktrees = places::paseo_home().map(|home| home.join("worktrees"));
    let finder = Finder::new(places, &home, worktrees);
    let mut units = find_units(&read_sources(&unit_dirs()), &finder);
    for system in [false, true] {
        // systemd takes no template, but a pattern for the units made from one.
        let of_scope = units.iter().filter(|unit| unit.system == system);
        let names: Vec<_> = of_scope.map(|unit| unit.name.replace("@.", "@*.")).collect();
        if !names.is_empty() {
            apply_show(&mut units, system, &systemctl_show(system, &names));
        }
    }
    units.sort_by(|a, b| a.name.cmp(&b.name).then(a.system.cmp(&b.system)));
    units
}

#[cfg(test)]
pub fn unit(name: &str, project: &str, state: UnitState) -> Unit {
    Unit {
        name: name.into(),
        system: false,
        description: String::new(),
        file: PathBuf::from("/u").join(name),
        project: project.into(),
        folder: project.into(),
        gone: false,
        state,
        startup: String::new(),
        memory: None,
        cpu: None,
        cpu_time_ns: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[cfg(unix)]
    #[test]
    fn units_that_name_a_workspace_are_found_with_what_starts_them() {
        let root = std::env::temp_dir().join(format!("hexu-units-{}", std::process::id()));
        let root = TempDir(root);
        let _ = std::fs::remove_dir_all(&root.0);
        let (home, dir) = (root.0.join("home"), root.0.join("units"));
        for folder in ["app/bin", "app/units", "my lib", "links"] {
            std::fs::create_dir_all(home.join(folder)).unwrap();
        }
        std::fs::create_dir_all(dir.join("packaged.service.d")).unwrap();
        std::os::unix::fs::symlink("/bin/sh", home.join("app/bin/python")).unwrap();
        std::os::unix::fs::symlink(home.join("app"), home.join("links/app")).unwrap();
        let write = |name: &str, text: &str| {
            let text = text.replace("HOME_DIR", home.to_str().unwrap());
            std::fs::write(dir.join(name), text).unwrap();
        };
        write("direct.service", "[Service]\nExecStart=-%h/app/bin/python \"x\"\nDescription=Sync");
        write("tick.timer", "[Timer]\nOnCalendar=daily\nUnit=direct.service");
        write("linked.service", "[Service]\nWorkingDirectory=HOME_DIR/links/app/deep");
        write("spaced.service", "[Service]\nWorkingDirectory=HOME_DIR/my lib");
        write("gone.service", "[Service]\nExecStart=/bin/sh -c 'cd HOME_DIR/trees/a1/fix/x; ls'");
        write("packaged.service.d/local.conf", "[Service]\nEnvironment=DATA=HOME_DIR/app/data");
        write("other.service", "[Service]\nExecStart=/usr/bin/true HOME_DIR/apple");
        write("other.timer", "[Timer]\nOnCalendar=daily");
        write("app-x@1.service", "[Unit]\nSourcePath=/a/x.desktop\n[Service]\nWorkingDirectory=%h/app");
        write("notes.txt", "HOME_DIR/app");
        std::fs::write(home.join("app/units/own.service"), "[Service]\nExecStart=/bin/true").unwrap();
        std::os::unix::fs::symlink(home.join("app/units/own.service"), dir.join("own.service"))
            .unwrap();
        std::os::unix::fs::symlink(dir.join("direct.service"), dir.join("alias.service")).unwrap();
        std::os::unix::fs::symlink("/dev/null", dir.join("masked.service")).unwrap();

        let folder = |name: &str| home.join(name).to_str().unwrap().to_owned();
        let places = Places::from([
            (folder("app"), folder("app")),
            (folder("my lib"), folder("my lib")),
        ]);
        let finder = Finder::new(places, &home, Some(home.join("trees")));
        let units = find_units(&read_sources(&[(dir.clone(), false)]), &finder);
        let found: Vec<_> = units
            .iter()
            .map(|unit| (unit.name.as_str(), unit.project.clone(), unit.gone))
            .collect();
        let expected = [
            ("direct.service", folder("app"), false),
            ("gone.service", folder("trees/a1/fix"), true),
            ("linked.service", folder("app"), false),
            ("own.service", folder("app"), false),
            ("packaged.service", folder("app"), false),
            ("spaced.service", folder("my lib"), false),
            ("tick.timer", folder("app"), false),
        ];
        assert_eq!(found, expected);
        assert_eq!(units[0].description, "Sync");
        assert_eq!(units[4].file, dir.join("packaged.service.d/local.conf"));
    }

    #[test]
    fn what_systemctl_says_is_filled_in() {
        let mut units = vec![
            unit("a.service", "/w/a", UnitState::Unknown),
            unit("b@.service", "/w/b", UnitState::Template),
        ];
        let text = "Id=a.service\nDescription=Sync = all\nLoadState=loaded\nActiveState=active\n\
                    SubState=running\nUnitFileState=enabled\nMemoryCurrent=2048\n\
                    CPUUsageNSec=1000000000\n\n\
                    Id=b@1.service\nDescription=b@1.service\nLoadState=loaded\n\
                    ActiveState=failed\nSubState=failed\nMemoryCurrent=[not set]\n\
                    CPUUsageNSec=18446744073709551615\n";
        apply_show(&mut units, false, text);
        assert_eq!(units[0].description, "Sync = all");
        assert_eq!((units[0].state, units[0].memory), (UnitState::Running, Some(2048)));
        assert_eq!(units[1].state, UnitState::Template);
        assert_eq!((units[2].name.as_str(), units[2].state), ("b@1.service", UnitState::Failed));
        assert_eq!((units[2].memory, units[2].cpu_time_ns), (None, None));

        let at = Instant::now();
        let before = Scan { units: units.clone(), at };
        units[0].cpu_time_ns = Some(2_000_000_000);
        let mut after = Scan { units, at: at + Duration::from_secs(4) };
        measure_cpu(&mut after, &before);
        assert_eq!(after.units[0].cpu, Some(25.0));
        assert_eq!(after.units[2].cpu, None);
    }

    #[test]
    fn states_read_like_what_they_mean() {
        let parse = UnitState::parse;
        assert_eq!(parse("loaded", "active", "running"), UnitState::Running);
        assert_eq!(parse("loaded", "activating", "start"), UnitState::Running);
        assert_eq!(parse("loaded", "activating", "auto-restart"), UnitState::Restarting);
        assert_eq!(parse("loaded", "active", "waiting"), UnitState::Waiting);
        assert_eq!(parse("loaded", "active", "exited"), UnitState::Done);
        assert_eq!(parse("loaded", "inactive", "dead"), UnitState::Stopped);
        assert_eq!(parse("not-found", "inactive", "dead"), UnitState::Missing);
        assert_eq!(parse("bad-setting", "inactive", "dead"), UnitState::Broken);
        assert_eq!(parse("not-found", "active", "running"), UnitState::Running);
    }

    #[test]
    fn parses_macos_launchd_plist_and_launchctl_list() {
        let plist = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>com.example.worker</string>
  <key>Program</key><string>/Users/dev/app/bin/worker</string>
  <key>RunAtLoad</key><true/>
</dict></plist>"#;
        assert_eq!(plist_string(plist, "Label"), Some("com.example.worker"));
        assert_eq!(plist_string(plist, "Program"), Some("/Users/dev/app/bin/worker"));
        assert!(plist_bool(plist, "RunAtLoad"));
        assert!(!plist_bool(plist, "Disabled"));

        let list = "PID\tStatus\tLabel\n1234\t0\tcom.example.worker\n-\t1\tcom.example.failed\n-\t0\tcom.example.idle\n";
        let states = parse_launchctl_list(list);
        assert_eq!(states.get("com.example.worker"), Some(&UnitState::Running));
        assert_eq!(states.get("com.example.failed"), Some(&UnitState::Failed));
        assert_eq!(states.get("com.example.idle"), Some(&UnitState::Waiting));
    }

    #[test]
    fn parses_windows_tasks_and_services_json() {
        let places = Places::from([(
            "C:\\Users\\dev\\myapp".to_owned(),
            "C:\\Users\\dev\\myapp".to_owned(),
        )]);
        let finder = Finder::new(places, Path::new("C:\\Users\\dev"), None);
        let json = r#"{
            "tasks": [
                {"Name": "SyncWorker", "Path": "\\", "State": 4, "Cmd": "node.exe C:\\Users\\dev\\myapp\\sync.js", "Cwd": "C:\\Users\\dev\\myapp"},
                {"Name": "OtherTask", "Path": "\\", "State": 3, "Cmd": "notepad.exe", "Cwd": "C:\\Windows"}
            ],
            "services": [
                {"Name": "MyAppSvc", "DisplayName": "My App Daemon", "State": "Running", "StartMode": "Auto", "PathName": "\"C:\\Users\\dev\\myapp\\daemon.exe\" --serve"},
                {"Name": "Spooler", "DisplayName": "Print Spooler", "State": "Running", "StartMode": "Auto", "PathName": "C:\\Windows\\System32\\spoolsv.exe"}
            ]
        }"#;
        let units = parse_windows_units_json(json, &finder);
        assert_eq!(units.len(), 2);
        assert_eq!(units[0].name, "SyncWorker");
        assert!(!units[0].system);
        assert_eq!(units[0].state, UnitState::Running);
        assert_eq!(units[0].startup, "enabled");
        assert_eq!(units[1].name, "MyAppSvc");
        assert!(units[1].system);
        assert_eq!(units[1].description, "My App Daemon");
        assert_eq!(units[1].state, UnitState::Running);
        assert_eq!(units[1].startup, "auto");
    }
}
