//! The `hexu` command, and moving this computer from another Paseo to the daemon of hexu. All of
//! it runs programs, so it belongs on a worker thread.

use crate::known_good::Skipped;
use crate::{cpu_limit, host, processes};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use std::collections::HashSet;
use std::ffi::OsStr;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use crate::time::{Duration, Instant};

/// Timeout for local inspection commands.
const CHECK: Duration = Duration::from_secs(30);
/// Also bound older launchers that wait 30 seconds per network request.
const UPDATE_CHECK: Duration = Duration::from_secs(15);
/// Short timeout for probing a binary's `--version` output.
const VERSION_CHECK: Duration = Duration::from_secs(5);
/// How long `hexu update` or `hexu install` may take to download and unpack a release.
const UPDATE: Duration = Duration::from_secs(10 * 60);
/// How long `hexu` may take to start a daemon, and to go back to the earlier one if that fails.
const START: Duration = Duration::from_secs(6 * 60);
/// How long a daemon may take to stop and start again. `hexu` gives the old one two minutes to stop.
const CHANGE: Duration = Duration::from_secs(180);
/// How long the daemon of a service may take until it answers.
const READY: Duration = Duration::from_secs(45);
/// The systemd service of hexu.
const UNIT: &str = "hexu.service";

/// What `hexu doctor` says about the installation and the daemon of this computer.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct Report {
    pub prefix: String,
    pub tag: Option<String>,
    pub home: String,
    pub endpoint: String,
    pub configured_endpoint: String,
    pub daemon: Option<Daemon>,
    pub executable: Option<String>,
    pub listener: String,
    pub issues: Vec<String>,
    /// The same issues and some notes with a severity. Empty from hexu 1.1.12 and older.
    #[serde(default)]
    pub findings: Vec<Finding>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Error,
    Info,
    /// Also for a severity that this version does not know.
    #[default]
    #[serde(other)]
    Warning,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Finding {
    pub id: String,
    pub severity: Severity,
    pub message: String,
    /// The shell command that fixes it.
    pub fix: Option<String>,
    /// What a click here can do about it.
    pub action: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct Daemon {
    pub pid: Option<u32>,
    pub listen: Option<String>,
}

impl Report {
    pub fn pid(&self) -> Option<u32> {
        self.daemon.as_ref()?.pid
    }

    /// Whether the daemon that runs came with hexu.
    pub fn runs_hexu(&self) -> bool {
        let releases = Path::new(&self.prefix).join("opt").join("hexu");
        let is_in = |folder: &Path| self.executable.as_ref().is_some_and(|file| Path::new(file).starts_with(folder));
        self.pid().is_some() && (is_in(&releases) || releases.canonicalize().is_ok_and(|folder| is_in(&folder)))
    }

    pub fn has_release(&self) -> bool {
        // hexu 1.1.10 and older say "Paseo".
        !self.issues.iter().any(|issue| matches!(issue.as_str(), "hexu-server is not installed" | "Paseo is not installed"))
    }

    /// Whether the running hexu daemon is still on an older release than `current`.
    pub fn daemon_needs_restart(&self) -> bool {
        self.runs_hexu()
            && self.issues.iter().any(|issue| {
                issue.contains("run hexu restart to switch releases")
                    || issue.contains("run hexu reload")
            })
    }

    fn explain_legacy_installation_issue(&mut self) {
        for issue in &mut self.issues {
            if issue == "daemon belongs to another installation" {
                let executable = self.executable.as_deref().unwrap_or("unknown");
                let releases = Path::new(&self.prefix).join("opt").join("hexu");
                *issue = format!(
                    "The daemon belongs to another installation. Its executable is {executable}. \
                     This hexu uses prefix {} and loads releases from {}. To restart when work can pause, \
                     stop the daemon with its current launcher or service, then run hexu start for the same home. \
                     A reload only replaces the worker.",
                    self.prefix, releases.display(),
                );
            }
        }
    }

    fn is_ready(&self) -> bool {
        self.daemon.as_ref().is_some_and(|daemon| daemon.pid.is_some() && daemon.listen.is_some())
    }
}

/// Result of checking GitHub releases against the local `hexu` / hexu-server / `hexu-ui` install.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct UpdateCheck {
    pub tag: String,
    pub hexu_ui_tag: Option<String>,
    pub current_tag: Option<String>,
    pub current_hexu_ui_tag: Option<String>,
    pub hexu_version: Option<String>,
    pub hexu_update_available: bool,
    pub paseo_update_available: bool,
    pub hexu_ui_update_available: bool,
    pub update_available: bool,
    pub hexu_tag: Option<String>,
    /// `None` from a `hexu` that does not go back to earlier versions.
    pub skipped: Option<SkippedReleases>,
}

/// The releases that `hexu update` leaves out because they did not start here.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct SkippedReleases {
    pub hexu: Option<Skipped>,
    #[serde(rename = "hexud")]
    pub daemon: Option<Skipped>,
    pub hexu_ui: Option<Skipped>,
}

impl UpdateCheck {
    /// Offers no release that `hexu update` leaves out.
    fn without_skipped(mut self) -> Self {
        let Some(skipped) = &self.skipped else { return self };
        let is_skipped = |release: &Option<Skipped>, tag: &str| release.as_ref().is_some_and(|skipped| skipped.tag == tag);
        self.hexu_update_available &= !is_skipped(&skipped.hexu, self.hexu_tag.as_deref().unwrap_or(&self.tag));
        self.paseo_update_available &= !is_skipped(&skipped.daemon, &self.tag);
        self.hexu_ui_update_available &= !is_skipped(&skipped.hexu_ui, self.effective_hexu_ui_tag());
        self.update_available = self.hexu_update_available || self.paseo_update_available || self.hexu_ui_update_available;
        self
    }

    /// Release tag for `hexu-ui`, falling back to `tag` for older `hexu` binaries.
    pub fn effective_hexu_ui_tag(&self) -> &str {
        self.hexu_ui_tag
            .as_deref()
            .filter(|tag| !tag.is_empty())
            .unwrap_or(&self.tag)
    }
}

/// Result of running `hexu update --json` or `hexu install --json`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct UpdateOutcome {
    pub tag: String,
    pub hexu_ui_tag: Option<String>,
    pub hexu_changed: bool,
    pub paseo_changed: bool,
    pub hexu_ui_changed: bool,
    pub changed: bool,
}

/// The installation override, or the folder of the Windows app started from a managed release.
pub(crate) fn custom_install_prefix() -> Option<PathBuf> {
    std::env::var_os("HEXU_PREFIX")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            #[cfg(windows)]
            {
                std::env::current_exe().ok().as_deref().and_then(managed_windows_prefix)
            }
            #[cfg(not(windows))]
            None
        })
}

#[cfg(any(windows, test))]
fn managed_windows_prefix(executable: &Path) -> Option<PathBuf> {
    let prefix = crate::releases::hexu_folder(executable)?.ancestors().nth(2)?;
    prefix.join("bin/hexu.exe").is_file().then(|| prefix.to_owned())
}

/// Where `hexu` is, or its name if it can only be on the PATH.
pub(crate) fn program() -> PathBuf {
    let name = if cfg!(windows) { "hexu.exe" } else { "hexu" };
    let in_folder = |folder: &Path| Some(folder.join("bin").join(name)).filter(|path| path.is_file());
    if let Some(folder) = custom_install_prefix() {
        return in_folder(&folder).unwrap_or_else(|| name.into());
    }
    let home = std::env::home_dir().unwrap_or_default();
    in_folder(&home.join(".local")).unwrap_or_else(|| name.into())
}

/// The `opt/hexu` folder that `hexu` installs its releases into.
pub(crate) fn releases_folder() -> PathBuf {
    custom_install_prefix()
        .unwrap_or_else(|| std::env::home_dir().unwrap_or_default().join(".local"))
        .join("opt/hexu")
}

#[cfg(not(test))]
pub(crate) fn bundled_skills(home: &Path) -> PathBuf {
    let prefix = custom_install_prefix().unwrap_or_else(|| home.join(".local"));
    let opt = prefix.join("opt/hexu");
    let current = opt.join("current");
    #[cfg(windows)]
    if let Ok(name) = std::fs::read_to_string(&current) {
        let name = name.trim();
        if Path::new(name).file_name().is_some_and(|file| file == name) {
            return opt.join(name).join("skills");
        }
    }
    current.join("skills")
}

/// Targets the inspected installation for a command the user can copy into a shell.
pub fn doctor_fix(report: &Report, command: &str) -> String {
    doctor_fix_in(Path::new(&report.prefix), &std::env::home_dir().unwrap_or_default(), command)
}

fn doctor_fix_in(folder: &Path, home: &Path, command: &str) -> String {
    if cfg!(windows) || folder.as_os_str().is_empty() || folder == home.join(".local") || !command.starts_with("hexu ") {
        return command.to_owned();
    }
    // Every step must use the inspected executable, even if another Hexu is on PATH.
    let prefix = crate::clipboard::shell_escape_path(&folder.to_string_lossy());
    let script = format!(r#"hexu() {{ "$HEXU_PREFIX/bin/hexu" "$@"; }}; {command}"#);
    let script = crate::clipboard::shell_escape_path(&script);
    format!("HEXU_PREFIX={prefix} sh -c {script}")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Trouble {
    /// `hexu` is not installed.
    Missing,
    Failed(String),
}

impl Trouble {
    pub fn display_message(&self) -> &str {
        match self {
            Self::Missing => "The hexu CLI is not installed on this computer.",
            Self::Failed(message) => message,
        }
    }
}

/// Active resource limits enforced on a running local daemon (`hexu status --json`).
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct DaemonLimits {
    #[serde(default)]
    pub group: Option<String>,
    #[serde(default)]
    pub memory_bytes: Option<u64>,
    #[serde(default)]
    pub memory_used_bytes: Option<u64>,
    #[serde(default)]
    pub swap_bytes: Option<u64>,
    #[serde(default)]
    pub cpu_cores: Option<f64>,
    #[serde(default)]
    pub tasks: Option<u64>,
    #[serde(default)]
    pub process_memory_bytes: Option<u64>,
    #[serde(default)]
    pub workspaces_active: Option<u64>,
    #[serde(default)]
    pub workspaces_memory_bytes: Option<u64>,
}

impl DaemonLimits {
    /// Name and value of each limit that is enforced.
    pub fn facts(&self) -> Vec<(&'static str, String)> {
        let mut facts = Vec::new();
        if let Some(most) = self.memory_bytes {
            let used = format_size_bytes(self.memory_used_bytes.unwrap_or(0));
            facts.push(("Memory", format!("{used} of {}", format_size_bytes(most))));
        }
        if let Some(most) = self.process_memory_bytes {
            facts.push(("Memory per process", format!("At most {}", format_size_bytes(most))));
        }
        if let Some(swap) = self.swap_bytes {
            facts.push(("Swap", if swap == 0 { "None".to_owned() } else { format!("At most {}", format_size_bytes(swap)) }));
        }
        if let Some(cores) = self.cpu_cores {
            facts.push(("CPU", format!("At most {}", format_cores(cores))));
        }
        if let Some(tasks) = self.tasks {
            facts.push(("Tasks", format!("At most {tasks}")));
        }
        if let Some(active) = self.workspaces_active.filter(|&n| n > 0) {
            let memory = self.workspaces_memory_bytes.map(|used| format!(", {}", format_size_bytes(used)));
            facts.push(("Workspaces", format!("{active} active{}", memory.unwrap_or_default())));
        }
        facts
    }
}

/// Format bytes as a compact binary unit (`0`, `145 MB`, `16.0 GB`).
pub fn format_size_bytes(bytes: u64) -> String {
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    if bytes == 0 {
        return "0".to_owned();
    }
    let val = bytes as f64;
    if val >= GIB {
        format!("{:.1} GB", val / GIB)
    } else {
        format!("{} MB", (val / MIB).round() as u64)
    }
}

fn format_cores(cores: f64) -> String {
    let unit = if (cores - 1.0).abs() < 1e-6 { "core" } else { "cores" };
    if (cores - cores.round()).abs() < 1e-6 {
        format!("{} {unit}", cores.round() as u64)
    } else {
        format!("{cores:.1} {unit}")
    }
}

/// Format uptime in seconds into a compact human string (`45s`, `12m 5s`, `3h 42m 10s`, `2d 4h 15m`).
pub fn format_uptime_seconds(seconds: u64) -> String {
    let days = seconds / 86_400;
    let hours = (seconds % 86_400) / 3_600;
    let minutes = (seconds % 3_600) / 60;
    let secs = seconds % 60;
    if days > 0 {
        format!("{days}d {hours}h {minutes}m")
    } else if hours > 0 {
        format!("{hours}h {minutes}m {secs}s")
    } else if minutes > 0 {
        format!("{minutes}m {secs}s")
    } else {
        format!("{secs}s")
    }
}

/// Daemon status object returned inside `hexu status --json`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct DaemonStatus {
    #[serde(default)]
    pub running: bool,
    #[serde(default)]
    pub pid: Option<u32>,
    #[serde(default)]
    pub listen: Option<String>,
    #[serde(default)]
    pub server_id: Option<String>,
    #[serde(default)]
    pub limits: Option<DaemonLimits>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub executable: Option<String>,
    #[serde(default)]
    pub worker_pid: Option<u32>,
    #[serde(default, alias = "uptimeSeconds")]
    pub uptime_seconds: Option<u64>,
    #[serde(default, alias = "startedAt")]
    pub started_at: Option<String>,
    #[serde(default, alias = "rssBytes")]
    pub rss_bytes: Option<u64>,
    #[serde(default)]
    pub swap_bytes: Option<u64>,
    #[serde(default)]
    pub cpu_seconds: Option<f64>,
    #[serde(default)]
    pub threads: Option<u64>,
    #[serde(default)]
    pub open_fds: Option<u64>,
    #[serde(default)]
    pub health_latency_ms: Option<u64>,
    #[serde(default)]
    pub health_error: Option<String>,
}

/// Output of `hexu status --json`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct StatusReport {
    #[serde(default)]
    pub home: String,
    #[serde(default)]
    pub configured_endpoint: String,
    #[serde(default)]
    pub hexu_version: String,
    #[serde(default)]
    pub tag: Option<String>,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub link: String,
    #[serde(default)]
    pub link_target: Option<String>,
    #[serde(default)]
    pub hexu_ui: Option<String>,
    #[serde(default)]
    pub daemon: Option<DaemonStatus>,
}

impl StatusReport {
    pub fn is_installed(&self) -> bool {
        self.tag.is_some() || self.path.is_some()
    }

    pub fn is_running(&self) -> bool {
        self.daemon.as_ref().is_some_and(|d| d.running || d.pid.is_some())
    }

    pub fn pid(&self) -> Option<u32> {
        self.daemon.as_ref()?.pid
    }

    pub fn listen(&self) -> Option<&str> {
        self.daemon.as_ref()?.listen.as_deref()
    }
}

/// Output of `hexu start --json`, `hexu stop --json`, and `hexu restart --json`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct LifecycleResult {
    #[serde(default)]
    pub running: bool,
    #[serde(default)]
    pub pid: Option<u32>,
    #[serde(default)]
    pub listen: Option<String>,
    #[serde(default)]
    pub limits: Option<DaemonLimits>,
    #[serde(default)]
    pub home: String,
    #[serde(default)]
    pub endpoint: String,
    #[serde(default)]
    pub changed: bool,
}

/// Output of `hexu logs --lines N --json`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct LogsResult {
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub text: String,
}

/// One setting row from `hexu config list --json`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct ConfigSetting {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub value: String,
    #[serde(default)]
    pub default: String,
    #[serde(default)]
    pub description: String,
}

impl ConfigSetting {
    pub fn is_default(&self) -> bool {
        self.value == self.default
    }

    pub fn is_primary_limit(&self) -> bool {
        matches!(self.name.as_str(), "memory" | "cpu" | "swap" | "tasks" | "sandbox")
    }

    pub fn is_mount(&self) -> bool {
        self.name == "directory-shadows" || self.name.ends_with("-mount")
    }

    pub fn requires_restart(&self) -> bool {
        self.is_mount() || self.is_primary_limit() || self.name == "worktrees-root"
    }

    pub fn apply_note(&self) -> &'static str {
        if self.is_mount() {
            "Stop and start the daemon to apply mounts. Stopping closes agents and terminals."
        } else if self.requires_restart() {
            "Changes apply on the next daemon start or restart."
        } else if self.name.starts_with("workspace-") {
            "The daemon reloads workspace settings automatically. Caps require a compatible sandbox."
        } else {
            "Saved to daemon configuration."
        }
    }
}

/// Output of `hexu config list --json`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct ConfigList {
    #[serde(default)]
    pub items: Vec<ConfigSetting>,
    #[serde(default)]
    pub path: Option<String>,
}

/// Output of `hexu config set` / `hexu config unset`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct ConfigChange {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub value: String,
    #[serde(default)]
    pub default: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub changed: bool,
}

/// One retained release from `hexu releases --json`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct ReleaseEntry {
    #[serde(default)]
    pub directory: String,
    #[serde(default)]
    pub tag: Option<String>,
    #[serde(default)]
    pub active: bool,
    #[serde(default)]
    pub rollback: bool,
}

impl ReleaseEntry {
    pub fn display_label(&self) -> &str {
        self.tag.as_deref().filter(|t| !t.is_empty()).unwrap_or(&self.directory)
    }
}

/// Output of `hexu releases --json`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct ReleasesList {
    #[serde(default)]
    pub items: Vec<ReleaseEntry>,
}

impl ReleasesList {
    pub fn rollback_target(&self) -> Option<&ReleaseEntry> {
        self.items.iter().find(|item| item.rollback)
    }
}

/// Output of `hexu rollback --json`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct RollbackResult {
    #[serde(default)]
    pub directory: String,
    #[serde(default)]
    pub tag: Option<String>,
    #[serde(default)]
    pub active: bool,
    #[serde(default)]
    pub rollback: bool,
    #[serde(default)]
    pub changed: bool,
}

/// Summary counts from `hexu migrate --json`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct MigrateCounts {
    #[serde(default)]
    pub blockers: usize,
    #[serde(default)]
    pub warnings: usize,
    #[serde(default)]
    pub info: usize,
    #[serde(default)]
    pub fixable: usize,
}

/// One audit finding from `hexu migrate --json`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct MigrateFinding {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub severity: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub detail: String,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub fixable: bool,
    #[serde(default)]
    pub action_id: Option<String>,
    #[serde(default)]
    pub manual_command: Option<String>,
}

/// Planned migration action from `hexu migrate --json`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct MigrateAction {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub finding_id: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub backup_path: Option<String>,
    #[serde(default)]
    pub interrupts_daemon: bool,
    #[serde(default)]
    pub reversible: bool,
}

/// Applied or skipped action outcome from `hexu migrate --fix --yes --json`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct MigrateOutcome {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub backup_path: Option<String>,
    #[serde(default)]
    pub detail: Option<String>,
}

impl MigrateOutcome {
    /// Why `hexu migrate --fix` could not apply this one. It lists it as skipped and exits 0.
    pub fn failure(&self) -> Option<&str> {
        self.detail.as_deref()?.strip_prefix("failed: ")
    }
}

/// Output of `hexu migrate --dry-run --json` and `hexu migrate --fix --yes --json`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct MigrateReport {
    #[serde(default)]
    pub prefix: String,
    #[serde(default)]
    pub home: String,
    #[serde(default)]
    pub dry_run: bool,
    #[serde(default)]
    pub fix_requested: bool,
    #[serde(default)]
    pub include_daemon: bool,
    #[serde(default)]
    pub install_service: bool,
    #[serde(default)]
    pub changed: bool,
    #[serde(default)]
    pub counts: MigrateCounts,
    #[serde(default)]
    pub findings: Vec<MigrateFinding>,
    #[serde(default)]
    pub actions: Vec<MigrateAction>,
    #[serde(default)]
    pub applied: Vec<MigrateOutcome>,
    #[serde(default)]
    pub skipped: Vec<MigrateOutcome>,
    #[serde(default)]
    pub manual_steps: Vec<String>,
}

impl MigrateReport {
    /// Non-daemon reversible actions that `hexu migrate --fix --yes` can apply safely.
    pub fn safe_fix_actions(&self) -> Vec<&MigrateAction> {
        self.actions.iter().filter(|action| !action.interrupts_daemon).collect()
    }
}

pub fn standard_paseo_notice() -> &'static str {
    include_str!("../standard-paseo.ts")
        .split('`')
        .nth(1)
        .expect("the shared Standard Paseo notice is a template literal")
}

/// Which local daemon implementation is installed or active on this computer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DaemonRuntime {
    StandardPaseo,
    Hexu,
}

impl DaemonRuntime {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Hexu => "hexu (native)",
            Self::StandardPaseo => "Standard Paseo",
        }
    }

    pub const fn short_label(self) -> &'static str {
        match self {
            Self::Hexu => "hexu",
            Self::StandardPaseo => "Standard Paseo",
        }
    }
}

/// Detection details for one local daemon runtime.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RuntimeInfo {
    pub installed: bool,
    pub binary: Option<PathBuf>,
    pub version: Option<String>,
}

/// Installed and active local daemon runtimes detected on a background thread.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DetectedRuntimes {
    pub hexu: RuntimeInfo,
    pub standard_paseo: RuntimeInfo,
    pub active: Option<DaemonRuntime>,
}

impl DetectedRuntimes {
    pub fn info(&self, runtime: DaemonRuntime) -> &RuntimeInfo {
        match runtime {
            DaemonRuntime::Hexu => &self.hexu,
            DaemonRuntime::StandardPaseo => &self.standard_paseo,
        }
    }
}

/// File names of the hexu server, the former one last.
const HEXU_SERVER_NAMES: [&str; 2] =
    if cfg!(windows) { ["hexu-server.exe", "hexud.exe"] } else { ["hexu-server", "hexud"] };

/// Candidate binary locations for local daemon runtime detection.
/// Production code populates this from `PATH` and standard install directories;
/// unit tests inject isolated temporary paths.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RuntimeProbePaths {
    pub hexu_candidates: Vec<PathBuf>,
    pub standard_paseo_candidates: Vec<PathBuf>,
}

impl RuntimeProbePaths {
    /// Collects host `PATH` and standard install locations for hexu and Standard Paseo.
    pub fn host() -> Self {
        let home = std::env::home_dir();
        let path_dirs: Vec<PathBuf> = std::env::var_os("PATH")
            .map(|raw| std::env::split_paths(&raw).collect())
            .unwrap_or_default();

        let hexu_names = HEXU_SERVER_NAMES;
        let paseo_names: &[&str] = if cfg!(windows) { &["paseo.cmd", "paseo.exe"] } else { &["paseo"] };

        let mut hexu_candidates = Vec::new();
        if let Some(prefix) = custom_install_prefix() {
            for name in hexu_names {
                hexu_candidates.push(prefix.join("bin").join(name));
                hexu_candidates.push(prefix.join("opt").join("hexu").join("current").join(name));
            }
        }
        if let Some(home) = &home {
            let prefix = home.join(".local");
            for name in hexu_names {
                hexu_candidates.push(prefix.join("bin").join(name));
                hexu_candidates.push(prefix.join("opt").join("hexu").join("current").join(name));
            }
        }
        for dir in &path_dirs {
            for name in hexu_names {
                hexu_candidates.push(dir.join(name));
            }
        }

        let mut standard_paseo_candidates = Vec::new();
        for dir in &path_dirs {
            for name in paseo_names {
                standard_paseo_candidates.push(dir.join(name));
            }
        }
        if let Some(home) = &home {
            for name in paseo_names {
                standard_paseo_candidates.push(home.join(".local").join("bin").join(name));
            }
        }
        #[cfg(not(windows))]
        {
            for dir in ["/usr/local/bin", "/opt/homebrew/bin"] {
                for name in paseo_names {
                    standard_paseo_candidates.push(Path::new(dir).join(name));
                }
            }
        }
        if let Some(npm_prefix) = std::env::var_os("NPM_CONFIG_PREFIX").map(PathBuf::from) {
            for name in paseo_names {
                if cfg!(windows) {
                    standard_paseo_candidates.push(npm_prefix.join(name));
                } else {
                    standard_paseo_candidates.push(npm_prefix.join("bin").join(name));
                }
            }
        }
        if let Some(bun_install) = std::env::var_os("BUN_INSTALL").map(PathBuf::from) {
            for name in paseo_names {
                standard_paseo_candidates.push(bun_install.join("bin").join(name));
            }
        }
        if let Some(pnpm_home) = std::env::var_os("PNPM_HOME").map(PathBuf::from) {
            for name in paseo_names {
                standard_paseo_candidates.push(pnpm_home.join(name));
            }
        }
        if let Some(home) = &home {
            for rel in [
                ".npm-global/bin",
                ".npm-packages/bin",
                ".npm/bin",
                ".bun/bin",
                ".local/share/pnpm",
                ".volta/bin",
            ] {
                let dir = home.join(rel);
                for name in paseo_names {
                    standard_paseo_candidates.push(dir.join(name));
                }
            }
        }
        #[cfg(windows)]
        if let Some(appdata) = std::env::var_os("APPDATA").map(PathBuf::from) {
            let npm_dir = appdata.join("npm");
            for name in paseo_names {
                standard_paseo_candidates.push(npm_dir.join(name));
            }
        }

        Self { hexu_candidates, standard_paseo_candidates }
    }
}

/// Outcome of a completed local daemon runtime switch.
#[derive(Clone, Debug, PartialEq)]
pub struct SwitchRuntimeOutcome {
    pub target: DaemonRuntime,
    pub lifecycle: Option<LifecycleResult>,
}

/// Error returned when switching local daemon runtimes fails.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SwitchRuntimeError {
    pub message: String,
    /// True when the previous daemon was stopped before the target failed to start.
    pub stopped_previous: bool,
}

fn path_looks_like_hexu(path: &Path) -> bool {
    if crate::releases::is_in_hexu_prefix(path) {
        return true;
    }
    path.file_name()
        .and_then(OsStr::to_str)
        .is_some_and(|name| {
            let lower = name.to_ascii_lowercase();
            lower == "hexud"
                || lower.starts_with("hexud.")
                || lower.starts_with("hexud-")
                || lower == "hexu-server"
                || lower.starts_with("hexu-server.")
                || lower.starts_with("hexu-server-")
        })
}

/// Returns whether `path` or its resolved symlink target belongs to hexu
/// (inside `opt/hexu/` or named `hexud*`).
pub(crate) fn is_hexu_binary(path: &Path) -> bool {
    if path_looks_like_hexu(path) {
        return true;
    }
    if let Ok(target) = std::fs::read_link(path) {
        let resolved = if target.is_relative() {
            path.parent().map_or_else(|| target.clone(), |dir| dir.join(&target))
        } else {
            target
        };
        if path_looks_like_hexu(&resolved) {
            return true;
        }
    }
    std::fs::canonicalize(path).is_ok_and(|canon| path_looks_like_hexu(&canon))
}

fn version_looks_like_hexu(version: &str) -> bool {
    version.to_ascii_lowercase().contains("hexu")
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn probe_binary_version(binary: &Path, direct: bool) -> Option<String> {
    let mut cmd = if direct {
        Command::new(binary)
    } else {
        host::command(binary, &[])
    };
    cmd.arg("--version");
    let out = cpu_limit::run_within(&mut cmd, VERSION_CHECK).ok()?;
    out.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(str::to_owned)
}

fn detect_standard_paseo(candidates: &[PathBuf], direct: bool) -> RuntimeInfo {
    let mut seen = HashSet::new();
    for candidate in candidates {
        if !is_executable_file(candidate) {
            continue;
        }
        if is_hexu_binary(candidate) {
            continue;
        }
        let key = std::fs::canonicalize(candidate).unwrap_or_else(|_| candidate.clone());
        if !seen.insert(key) {
            continue;
        }
        let Some(version) = probe_binary_version(candidate, direct) else {
            continue;
        };
        if version_looks_like_hexu(&version) {
            continue;
        }
        return RuntimeInfo {
            installed: true,
            binary: Some(candidate.clone()),
            version: Some(version),
        };
    }
    RuntimeInfo::default()
}

fn detect_hexu(
    status: Option<&StatusReport>,
    candidates: &[PathBuf],
    direct: bool,
) -> RuntimeInfo {
    let mut seen = HashSet::new();
    let mut found_candidate: Option<PathBuf> = None;
    for candidate in candidates {
        if !is_executable_file(candidate) {
            continue;
        }
        let key = std::fs::canonicalize(candidate).unwrap_or_else(|_| candidate.clone());
        if seen.insert(key) {
            found_candidate = Some(candidate.clone());
            break;
        }
    }

    if let Some(st) = status.filter(|s| s.is_installed()) {
        let binary = found_candidate
            .or_else(|| {
                let link = st.link.trim();
                (!link.is_empty()).then(|| PathBuf::from(link))
            })
            .or_else(|| st.link_target.as_deref().filter(|s| !s.trim().is_empty()).map(PathBuf::from))
            .or_else(|| st.path.as_deref().filter(|s| !s.trim().is_empty()).map(PathBuf::from));
        let version = st
            .tag
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                st.daemon
                    .as_ref()
                    .and_then(|d| d.version.as_deref())
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .map(str::to_owned)
            })
            .or_else(|| {
                binary
                    .as_deref()
                    .filter(|path| is_executable_file(path))
                    .and_then(|path| probe_binary_version(path, direct))
            });
        return RuntimeInfo { installed: true, binary, version };
    }

    if let Some(candidate) = found_candidate {
        let version = probe_binary_version(&candidate, direct);
        return RuntimeInfo {
            installed: true,
            binary: Some(candidate),
            version,
        };
    }

    RuntimeInfo::default()
}

/// Determines which local daemon runtime is currently active from `hexu status` and the
/// connected local `ServerInfo::is_hexu_daemon()`.
pub fn resolve_active_runtime(
    status: Option<&StatusReport>,
    connected_is_hexu: Option<bool>,
) -> Option<DaemonRuntime> {
    if let Some(st) = status.filter(|s| s.is_running()) {
        if let Some(exe) = st
            .daemon
            .as_ref()
            .and_then(|d| d.executable.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(if path_looks_like_hexu(Path::new(exe)) {
                DaemonRuntime::Hexu
            } else {
                DaemonRuntime::StandardPaseo
            });
        }
        if let Some(is_hexu) = connected_is_hexu {
            return Some(if is_hexu {
                DaemonRuntime::Hexu
            } else {
                DaemonRuntime::StandardPaseo
            });
        }
        if st
            .daemon
            .as_ref()
            .and_then(|d| d.version.as_deref())
            .is_some_and(version_looks_like_hexu)
            || st.is_installed()
        {
            return Some(DaemonRuntime::Hexu);
        }
    }
    connected_is_hexu.map(|is_hexu| {
        if is_hexu {
            DaemonRuntime::Hexu
        } else {
            DaemonRuntime::StandardPaseo
        }
    })
}

fn is_keep_terminals_unsupported(detail: &str) -> bool {
    let lower = detail.to_ascii_lowercase();
    lower.contains("keep-terminals")
        && (lower.contains("unknown option")
            || lower.contains("unrecognized option")
            || lower.contains("unexpected argument")
            || lower.contains("unknown flag"))
}

fn is_already_stopped_error(detail: &str) -> bool {
    let lower = detail.to_ascii_lowercase();
    lower.contains("not running")
        || lower.contains("no daemon")
        || lower.contains("already stopped")
}

/// Runner for `hexu` CLI subcommands. Defaults to auto-detected `hexu` (`HEXU_PREFIX`, `~/.local` or
/// `PATH`); tests inject a fake executable via [`HexuCli::with_program`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HexuCli {
    pub program: Option<PathBuf>,
    pub prefix: Option<PathBuf>,
    pub home: Option<PathBuf>,
}

impl HexuCli {
    pub fn with_program(program: impl Into<PathBuf>) -> Self {
        Self { program: Some(program.into()), prefix: None, home: None }
    }

    #[allow(dead_code)]
    pub fn with_prefix(mut self, prefix: impl Into<PathBuf>) -> Self {
        self.prefix = Some(prefix.into());
        self
    }

    pub fn with_home(mut self, home: impl Into<PathBuf>) -> Self {
        self.home = Some(home.into());
        self
    }

    /// Runs `hexu doctor --json`.
    pub fn doctor(&self) -> Result<(Report, String), Trouble> {
        let mut args = vec!["doctor".to_owned(), "--json".to_owned()];
        self.push_home_arg(&mut args);
        let text = self.run_raw(&args, CHECK, false)?;
        let mut report: Report = parse_json(&text, "hexu doctor")?;
        report.explain_legacy_installation_issue();
        Ok((report, text))
    }

    /// Runs `hexu service install`. It starts from a login shell, whose PATH the service gets.
    pub fn install_service(&self) -> Result<(), Trouble> {
        let mut args = vec!["service".to_owned(), "install".to_owned(), "--json".to_owned()];
        self.push_home_arg(&mut args);
        self.run_raw(&args, CHANGE, true).map(drop)
    }

    /// Runs `hexu status --json`.
    pub fn status(&self) -> Result<StatusReport, Trouble> {
        let mut args = vec!["status".to_owned(), "--json".to_owned()];
        self.push_home_arg(&mut args);
        let text = self.run_raw(&args, CHECK, false)?;
        parse_json(&text, "hexu status")
    }

    /// Runs `hexu start --json`.
    pub fn start(&self) -> Result<LifecycleResult, Trouble> {
        let mut args = vec!["start".to_owned(), "--json".to_owned()];
        self.push_home_arg(&mut args);
        let text = self.run_raw(&args, CHANGE, true)?;
        parse_json(&text, "hexu start")
    }

    /// Runs `hexu stop --json`. Callers MUST confirm with the user before invoking.
    pub fn stop(&self) -> Result<LifecycleResult, Trouble> {
        let mut args = vec!["stop".to_owned(), "--json".to_owned()];
        self.push_home_arg(&mut args);
        let text = self.run_raw(&args, CHANGE, false)?;
        parse_json(&text, "hexu stop")
    }

    /// Reload only the worker. Restart requires separate confirmation.
    pub fn reload(&self) -> Result<LifecycleResult, Trouble> {
        let mut args = vec!["reload".to_owned(), "--json".to_owned()];
        self.push_home_arg(&mut args);
        let text = self.run_raw(&args, CHANGE, true).map_err(|error| match error {
            Trouble::Failed(message) => Trouble::Failed(reload_error(message)),
            other => other,
        })?;
        parse_json(&text, "hexu reload")
    }

    /// Runs `hexu restart --json`. Callers MUST confirm with the user before invoking.
    pub fn restart(&self) -> Result<LifecycleResult, Trouble> {
        let mut args = vec!["restart".to_owned(), "--json".to_owned()];
        self.push_home_arg(&mut args);
        let text = self.run_raw(&args, CHANGE, true)?;
        parse_json(&text, "hexu restart")
    }

    /// Runs `hexu logs --lines N --json`.
    pub fn logs(&self, lines: usize) -> Result<LogsResult, Trouble> {
        let mut args = vec![
            "logs".to_owned(),
            "--lines".to_owned(),
            lines.to_string(),
            "--json".to_owned(),
        ];
        self.push_home_arg(&mut args);
        let text = self.run_raw(&args, CHECK, false)?;
        parse_json(&text, "hexu logs")
    }

    /// Runs `hexu config list --json`.
    pub fn config_list(&self) -> Result<ConfigList, Trouble> {
        let mut args = vec!["config".to_owned(), "list".to_owned(), "--json".to_owned()];
        self.push_home_arg(&mut args);
        let text = self.run_raw(&args, CHECK, false)?;
        parse_json(&text, "hexu config list")
    }

    /// Runs `hexu config set <name> <value> --json`.
    pub fn config_set(&self, name: &str, value: &str) -> Result<ConfigChange, Trouble> {
        let mut args = vec![
            "config".to_owned(),
            "set".to_owned(),
            name.to_owned(),
            value.to_owned(),
            "--json".to_owned(),
        ];
        self.push_home_arg(&mut args);
        let text = self.run_raw(&args, CHECK, false)?;
        parse_json(&text, "hexu config set")
    }

    /// Runs `hexu config unset <name> --json`.
    pub fn config_unset(&self, name: &str) -> Result<ConfigChange, Trouble> {
        let mut args = vec![
            "config".to_owned(),
            "unset".to_owned(),
            name.to_owned(),
            "--json".to_owned(),
        ];
        self.push_home_arg(&mut args);
        let text = self.run_raw(&args, CHECK, false)?;
        parse_json(&text, "hexu config unset")
    }

    /// Runs `hexu releases --json`.
    pub fn releases(&self) -> Result<ReleasesList, Trouble> {
        let args = ["releases".to_owned(), "--json".to_owned()];
        let text = self.run_raw(&args, CHECK, false)?;
        parse_json(&text, "hexu releases")
    }

    /// Runs `hexu rollback [tag] --json`. Callers MUST confirm with the user before invoking.
    pub fn rollback(&self, tag: Option<&str>) -> Result<RollbackResult, Trouble> {
        let mut args = vec!["rollback".to_owned()];
        if let Some(tag) = tag.filter(|t| !t.trim().is_empty()) {
            args.push(tag.to_owned());
        }
        args.push("--json".to_owned());
        let text = self.run_raw(&args, CHANGE, false)?;
        parse_json(&text, "hexu rollback")
    }

    /// Runs `hexu migrate --dry-run --json`.
    pub fn migrate_check(&self) -> Result<MigrateReport, Trouble> {
        let mut args = vec!["migrate".to_owned(), "--dry-run".to_owned(), "--json".to_owned()];
        self.push_home_arg(&mut args);
        let text = self.run_raw(&args, CHECK, false)?;
        parse_json(&text, "hexu migrate")
    }

    /// Runs `hexu migrate --fix --yes --json` (never passes `--include-daemon`).
    /// Callers MUST confirm with the user before invoking.
    pub fn migrate_fix(&self) -> Result<MigrateReport, Trouble> {
        let mut args = vec![
            "migrate".to_owned(),
            "--fix".to_owned(),
            "--yes".to_owned(),
            "--json".to_owned(),
        ];
        self.push_home_arg(&mut args);
        let text = self.run_raw(&args, CHANGE, false)?;
        parse_json(&text, "hexu migrate --fix")
    }

    /// Detects installed local daemon runtimes (hexu native and Standard Paseo) and which
    /// runtime is currently active. Runs external `--version` probes, so call on a worker thread.
    pub fn detect_runtimes(
        &self,
        status: Option<&StatusReport>,
        connected_is_hexu: Option<bool>,
        probe_paths: Option<&RuntimeProbePaths>,
    ) -> DetectedRuntimes {
        let active = resolve_active_runtime(status, connected_is_hexu);
        let (paths, direct) = match probe_paths {
            Some(paths) => (paths.clone(), true),
            None if cfg!(test) => {
                // Under tests, never probe host PATH or standard install directories.
                let hexu = detect_hexu(status, &[], true);
                return DetectedRuntimes {
                    hexu,
                    standard_paseo: RuntimeInfo::default(),
                    active,
                };
            }
            None => (RuntimeProbePaths::host(), false),
        };
        let mut hexu_candidates = paths.hexu_candidates;
        if let Some(prefix) = &self.prefix {
            let current = prefix.join("opt").join("hexu").join("current");
            let own = HEXU_SERVER_NAMES.iter().flat_map(|name| [prefix.join("bin").join(name), current.join(name)]);
            hexu_candidates.splice(0..0, own);
        }
        let hexu = detect_hexu(status, &hexu_candidates, direct);
        let standard_paseo = detect_standard_paseo(&paths.standard_paseo_candidates, direct);
        DetectedRuntimes {
            hexu,
            standard_paseo,
            active,
        }
    }

    /// Switches the active local daemon runtime to `target`. Callers MUST confirm with the user
    /// before invoking and run this on a background worker thread.
    pub fn switch_runtime(
        &self,
        target: DaemonRuntime,
        current_active: Option<DaemonRuntime>,
        standard_paseo_bin: Option<&Path>,
    ) -> Result<SwitchRuntimeOutcome, SwitchRuntimeError> {
        match target {
            DaemonRuntime::Hexu => {
                let mut stopped_previous = false;
                if current_active != Some(DaemonRuntime::Hexu)
                    && let Some(paseo_bin) = standard_paseo_bin
                {
                    let stop_res = self
                        .run_standard_paseo(paseo_bin, &["stop", "--keep-terminals"], false)
                        .or_else(|detail| {
                            if is_keep_terminals_unsupported(&detail) {
                                self.run_standard_paseo(paseo_bin, &["stop"], false)
                            } else {
                                Err(detail)
                            }
                        });
                    match stop_res {
                        Ok(_) => stopped_previous = true,
                        Err(detail) if is_already_stopped_error(&detail) => {}
                        Err(detail) => {
                            return Err(SwitchRuntimeError {
                                message: format!("Could not stop Standard Paseo: {detail}"),
                                stopped_previous: false,
                            });
                        }
                    }
                }
                match self.start() {
                    Ok(lifecycle) => Ok(SwitchRuntimeOutcome {
                        target,
                        lifecycle: Some(lifecycle),
                    }),
                    Err(trouble) => Err(SwitchRuntimeError {
                        message: format!(
                            "hexu failed to start: {}",
                            trouble.display_message()
                        ),
                        stopped_previous,
                    }),
                }
            }
            DaemonRuntime::StandardPaseo => {
                let Some(paseo_bin) = standard_paseo_bin else {
                    return Err(SwitchRuntimeError {
                        message: "Standard Paseo is not installed.".to_owned(),
                        stopped_previous: false,
                    });
                };
                let mut stopped_previous = false;
                if current_active != Some(DaemonRuntime::StandardPaseo) {
                    match self.stop() {
                        Ok(res) => {
                            stopped_previous =
                                res.changed || current_active == Some(DaemonRuntime::Hexu);
                        }
                        Err(Trouble::Missing) => {}
                        Err(Trouble::Failed(detail)) if is_already_stopped_error(&detail) => {}
                        Err(Trouble::Failed(detail)) => {
                            return Err(SwitchRuntimeError {
                                message: format!("Could not stop hexu: {detail}"),
                                stopped_previous: false,
                            });
                        }
                    }
                }
                match self.run_standard_paseo(paseo_bin, &["start"], true) {
                    Ok(_) => Ok(SwitchRuntimeOutcome {
                        target,
                        lifecycle: None,
                    }),
                    Err(detail) => Err(SwitchRuntimeError {
                        message: format!("Standard Paseo failed to start: {detail}"),
                        stopped_previous,
                    }),
                }
            }
        }
    }

    pub(crate) fn run_standard_paseo(
        &self,
        bin: &Path,
        subargs: &[&str],
        prefer_shell: bool,
    ) -> Result<String, String> {
        let mut args: Vec<String> = Vec::with_capacity(subargs.len() + 3);
        args.push("daemon".to_owned());
        args.extend(subargs.iter().map(|s| (*s).to_owned()));
        self.push_home_arg(&mut args);

        let direct = self.program.is_some() || cfg!(test);
        let mut command = if direct {
            let mut cmd = Command::new(bin);
            cmd.args(&args);
            cmd
        } else if prefer_shell && bin.is_file() {
            let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
            in_shell_optional_env(bin.as_os_str(), None, &arg_refs)
        } else {
            let mut cmd = host::command(bin, &[]);
            cmd.args(&args);
            cmd
        };
        cpu_limit::run_within(&mut command, CHANGE).map_err(|error| {
            let raw = crate::display::error_text(&error);
            error_detail(&raw)
        })
    }

    fn push_home_arg(&self, args: &mut Vec<String>) {
        if let Some(home) = &self.home {
            args.push("--home".to_owned());
            args.push(home.to_string_lossy().into_owned());
        }
    }

    fn run_raw(&self, args: &[String], timeout: Duration, prefer_shell: bool) -> Result<String, Trouble> {
        let (bin, prefix) = match &self.program {
            Some(bin) => (bin.clone(), self.prefix.clone()),
            None => {
                // Under tests, never touch the host's real `hexu` or live daemon.
                if cfg!(test) {
                    return Err(Trouble::Missing);
                }
                (program(), self.prefix.clone().or_else(custom_install_prefix))
            }
        };
        let label = args.first().map_or("hexu", String::as_str);
        let mut command = if self.program.is_some() {
            let mut cmd = Command::new(&bin);
            if let Some(dir) = &prefix {
                cmd.env("HEXU_PREFIX", dir);
            }
            cmd.args(args);
            cmd
        } else if prefer_shell && bin.is_file() {
            let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
            in_shell_optional_env(bin.as_os_str(), prefix.as_deref(), &arg_refs)
        } else {
            let folder = prefix.map(|folder| folder.to_string_lossy().into_owned());
            let envs = folder.as_deref().map(|folder| [("HEXU_PREFIX", folder)]);
            let envs = envs.as_ref().map_or(&[][..], |envs| &envs[..]);
            let mut cmd = if host::is_flatpak() && !bin.is_absolute() {
                // A missing host program otherwise looks like a failure of flatpak-spawn.
                let mut cmd = host::command("/bin/sh", envs);
                cmd.args([
                    "-c",
                    r#"command -v "$1" >/dev/null || { echo HEXU_UI_HOST_HEXU_MISSING >&2; exit 127; }; exec "$@""#,
                    "sh",
                ]);
                cmd.arg(&bin);
                cmd
            } else {
                host::command(&bin, envs)
            };
            cmd.args(args);
            cmd
        };
        cpu_limit::run_within(&mut command, timeout).map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => Trouble::Missing,
            _ => {
                let raw = crate::display::error_text(&error);
                let detail = error_detail(&raw);
                if host::is_flatpak() && detail == "HEXU_UI_HOST_HEXU_MISSING" {
                    return Trouble::Missing;
                }
                Trouble::Failed(format!("hexu {label} failed: {detail}"))
            }
        })
    }
}

fn parse_json<T: DeserializeOwned>(text: &str, label: &str) -> Result<T, Trouble> {
    let trimmed = text.trim();
    if let Ok(parsed) = serde_json::from_str::<T>(trimmed) {
        return Ok(parsed);
    }
    if let Some(last) = trimmed.lines().rev().find(|line| !line.trim().is_empty())
        && let Ok(parsed) = serde_json::from_str::<T>(last.trim())
    {
        return Ok(parsed);
    }
    let error = serde_json::from_str::<T>(trimmed).err().unwrap();
    Err(Trouble::Failed(format!("Could not read the {label} reply. {error}")))
}

/// Begins the line of an [`error_detail`] that holds the hint of `hexu`.
const HINT: &str = "\nHint: ";

/// An [`error_detail`] apart from its hint line, which is empty if `hexu` gave none.
pub(crate) fn split_hint(detail: &str) -> (&str, &str) {
    detail.split_at(detail.find(HINT).unwrap_or(detail.len()))
}

/// What `hexu` says went wrong. It writes notes, and the error as JSON on the last line. A hint goes
/// on a line of its own.
pub(crate) fn error_detail(text: &str) -> String {
    let text = text.rsplit_once(STARTED).map_or(text, |(_, text)| text.trim());
    if text.is_empty() {
        return "hexu ended without a message".to_owned();
    }
    let reply: Option<serde_json::Value> = text
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .and_then(|line| serde_json::from_str(line.trim()).ok());
    if let Some(err) = reply.as_ref().and_then(|v| v.get("error"))
        && let Some(message) = err.get("message").and_then(|m| m.as_str())
    {
        return match err.get("hint").and_then(|h| h.as_str()).filter(|h| !h.is_empty()) {
            Some(hint) => format!("{message}{HINT}{hint}"),
            None => message.to_owned(),
        };
    }
    text.to_owned()
}

/// Runs `hexu doctor`. Returns its report, and the text of it.
pub fn doctor() -> Result<(Report, String), Trouble> {
    HexuCli::default().doctor()
}

/// Runs `hexu service install`.
pub fn install_service() -> Result<(), Trouble> {
    HexuCli::default().install_service()
}

/// Runs `hexu status --json`.
#[allow(dead_code)]
pub fn status() -> Result<StatusReport, Trouble> {
    HexuCli::default().status()
}

/// Runs `hexu start --json`.
#[allow(dead_code)]
pub fn start() -> Result<LifecycleResult, Trouble> {
    HexuCli::default().start()
}

/// Runs `hexu stop --json`. Callers MUST confirm with the user before invoking.
#[allow(dead_code)]
pub fn stop() -> Result<LifecycleResult, Trouble> {
    HexuCli::default().stop()
}

/// Runs `hexu reload --json`. Callers MUST confirm with the user before invoking.
#[allow(dead_code)]
pub fn reload() -> Result<LifecycleResult, Trouble> {
    HexuCli::default().reload()
}

/// Runs `hexu restart --json`. Callers MUST confirm with the user before invoking.
#[allow(dead_code)]
pub fn restart() -> Result<LifecycleResult, Trouble> {
    HexuCli::default().restart()
}

/// Runs `hexu logs --lines N --json`.
#[allow(dead_code)]
pub fn logs(lines: usize) -> Result<LogsResult, Trouble> {
    HexuCli::default().logs(lines)
}

/// Runs `hexu config list --json`.
#[allow(dead_code)]
pub fn config_list() -> Result<ConfigList, Trouble> {
    HexuCli::default().config_list()
}

/// Runs `hexu config set <name> <value> --json`.
#[allow(dead_code)]
pub fn config_set(name: &str, value: &str) -> Result<ConfigChange, Trouble> {
    HexuCli::default().config_set(name, value)
}

/// Runs `hexu config unset <name> --json`.
#[allow(dead_code)]
pub fn config_unset(name: &str) -> Result<ConfigChange, Trouble> {
    HexuCli::default().config_unset(name)
}

/// Runs `hexu releases --json`.
#[allow(dead_code)]
pub fn releases() -> Result<ReleasesList, Trouble> {
    HexuCli::default().releases()
}

/// Runs `hexu rollback [tag] --json`. Callers MUST confirm with the user before invoking.
#[allow(dead_code)]
pub fn rollback(tag: Option<&str>) -> Result<RollbackResult, Trouble> {
    HexuCli::default().rollback(tag)
}

/// Runs `hexu migrate --dry-run --json`.
#[allow(dead_code)]
pub fn migrate_check() -> Result<MigrateReport, Trouble> {
    HexuCli::default().migrate_check()
}

/// Runs `hexu migrate --fix --yes --json` (never passes `--include-daemon`).
/// Callers MUST confirm with the user before invoking.
#[allow(dead_code)]
pub fn migrate_fix() -> Result<MigrateReport, Trouble> {
    HexuCli::default().migrate_fix()
}

/// The daemon of this computer and how it was started.
#[derive(Clone, Debug, Default)]
pub struct Local {
    pub report: Report,
    /// The systemd service of this user that runs the daemon.
    pub service: Option<String>,
    /// The Paseo service that `hexu.service` took over from, for [`go_back`].
    pub earlier: Option<String>,
}

pub fn look() -> Result<Local, Trouble> {
    let (report, _) = doctor()?;
    let service = report.pid().and_then(|pid| service_of(Path::new("/proc"), pid));
    let earlier = service.as_deref().and_then(|unit| {
        earlier_of(unit, |name, field| systemctl(&["show", "--value", "-p", field, "--", name]).ok())
    });
    Ok(Local { report, service, earlier })
}

fn service_of(proc: &Path, pid: u32) -> Option<String> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let (path, _) = cpu_limit::read(proc, pid)?;
    // The service can run a supervisor, of which the daemon is a child.
    let group = cpu_limit::find_group(&path, |main| main == pid || processes::is_daemon(proc, main));
    service_from(&path, group)
}

fn service_from(path: &str, group: std::io::Result<Option<cpu_limit::Group>>) -> Option<String> {
    match group {
        Ok(group) => group?.service().map(str::to_owned),
        // systemd does not answer. The change then fails there, while a daemon that is taken for one
        // without a service would be stopped, and its service with it.
        Err(_) => cpu_limit::service_in(path).map(str::to_owned),
    }
}

/// Builds a `hexu` command targeting the prefix of a known `Report`.
fn command_in_prefix(prefix: &str) -> Command {
    let name = if cfg!(windows) { "hexu.exe" } else { "hexu" };
    let candidate = Path::new(prefix).join("bin").join(name);
    let program = if candidate.is_file() { candidate } else { PathBuf::from(name) };
    host::command(program, &[("HEXU_PREFIX", prefix)])
}

/// The release of hexu-server that `hexu rollback` goes back to.
pub fn earlier_server(prefix: &str) -> Option<String> {
    let mut command = command_in_prefix(prefix);
    command.args(["releases", "--json"]);
    let text = cpu_limit::run_within(&mut command, CHECK).ok()?;
    let releases: ReleasesList = serde_json::from_str(text.trim()).ok()?;
    releases.rollback_target().map(|release| release.display_label().to_owned())
}

/// The version that `hexu rollback --only hexu` goes back to. `src/versions.rs` of hexu-cli describes the files.
pub fn earlier_cli(prefix: &str, current: &str) -> Option<String> {
    let kept = std::fs::read_dir(Path::new(prefix).join("opt/hexu/versions/hexu")).ok()?;
    kept.flatten()
        .filter_map(|item| {
            let version = item.file_name().into_string().ok()?;
            let at: u128 = std::fs::read_to_string(item.path().join("kept")).ok()?.trim().parse().ok()?;
            (version != current && !version.starts_with('.')).then_some((at, version))
        })
        .max()
        .map(|(_, version)| version)
}

/// Runs `hexu rollback --json`, for hexu-server unless `only` names another component. Callers MUST confirm
/// with the user before invoking.
pub fn rollback_in(prefix: &str, only: Option<&str>) -> Result<RollbackResult, String> {
    let mut command = command_in_prefix(prefix);
    command.arg("rollback");
    if let Some(only) = only {
        command.args(["--only", only]);
    }
    command.arg("--json");
    let text = cpu_limit::run_within(&mut command, CHANGE)
        .map_err(|error| error_detail(&crate::display::error_text(&error)))?;
    serde_json::from_str(text.trim()).map_err(|error| format!("Could not read hexu rollback output: {error}"))
}

/// Checks whether newer releases of `hexu`, hexu-server, or `hexu-ui` are available.
/// Falls back to comparing `local.report.tag` against GitHub's latest release tag if the installed
/// `hexu` predates `hexu update --check`.
pub fn check_updates(local: &Local) -> Result<UpdateCheck, String> {
    let mut command = command_in_prefix(&local.report.prefix);
    command.args(["update", "--check", "--json"]);
    match cpu_limit::run_within(&mut command, UPDATE_CHECK) {
        Ok(text) => parse_update_check(&text),
        Err(error) => {
            let text = crate::display::error_text(&error);
            if text.contains("unknown option --check") || text.contains("takes no --check") {
                let latest = crate::releases::latest_tag(&crate::releases::github_base())?;
                Ok(fallback_update_check(local, &latest))
            } else {
                Err(error_detail(&text))
            }
        }
    }
}

fn parse_update_check(text: &str) -> Result<UpdateCheck, String> {
    let line = text
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .unwrap_or(text);
    serde_json::from_str(line)
        .map(UpdateCheck::without_skipped)
        .map_err(|error| format!("Could not read hexu update --check output: {error}"))
}

fn fallback_update_check(local: &Local, latest: &str) -> UpdateCheck {
    let current = local.report.tag.clone();
    let paseo_update = !local.report.has_release()
        || current.as_deref().is_none_or(|tag| crate::releases::is_newer(latest, tag));
    UpdateCheck {
        tag: latest.to_owned(),
        hexu_ui_tag: None,
        current_tag: current,
        current_hexu_ui_tag: None,
        hexu_version: None,
        hexu_update_available: paseo_update,
        paseo_update_available: paseo_update,
        hexu_ui_update_available: paseo_update,
        update_available: paseo_update,
        ..Default::default()
    }
}

/// Runs `hexu update --json` (or `hexu install --json` when hexu-server is not installed yet),
/// forwarding non-empty progress lines from stderr to `on_progress`.
pub fn run_update(
    prefix: &str,
    install_missing: bool,
    only: Option<&str>,
    mut on_progress: impl FnMut(&str),
) -> Result<UpdateOutcome, String> {
    let run_once = |args: &[&str], on_progress: &mut dyn FnMut(&str)| -> Result<String, String> {
        let mut command = command_in_prefix(prefix);
        command.args(args);
        run_streaming(&mut command, UPDATE, on_progress)
    };
    let stdout = if install_missing && only.is_none() {
        run_once(&["install", "--json"], &mut on_progress)?
    } else if let Some(target) = only {
        match run_once(&["update", "--only", target, "--json"], &mut on_progress) {
            Ok(out) => out,
            Err(err) if err.contains("unknown option --only") || err.contains("takes no --only") => {
                // Older `hexu` binaries do not know `--only`; run a full update instead.
                run_once(&["update", "--json"], &mut on_progress)?
            }
            Err(err) => return Err(err),
        }
    } else {
        run_once(&["update", "--json"], &mut on_progress)?
    };
    parse_update_outcome(&stdout, install_missing)
}

fn parse_update_outcome(text: &str, from_install: bool) -> Result<UpdateOutcome, String> {
    let line = text
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .unwrap_or(text);
    let mut outcome: UpdateOutcome = serde_json::from_str(line)
        .map_err(|error| format!("Could not read hexu update output: {error}"))?;
    if from_install && outcome.changed && !outcome.paseo_changed {
        outcome.paseo_changed = true;
    }
    Ok(outcome)
}

/// Runs `command` with a deadline, streaming stderr lines to `on_progress` and returning stdout.
fn run_streaming(
    command: &mut Command,
    timeout: Duration,
    on_progress: &mut dyn FnMut(&str),
) -> Result<String, String> {
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|error| format!("Could not start hexu: {error}"))?;
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    let (err_tx, err_rx) = crossbeam_channel::unbounded::<String>();
    let stderr_thread = std::thread::spawn(move || {
        let mut all = String::new();
        if let Some(pipe) = stderr_pipe {
            let reader = BufReader::new(pipe);
            for line in reader.lines().map_while(Result::ok) {
                let trimmed = line.trim();
                if !trimmed.is_empty() {
                    if !all.is_empty() {
                        all.push('\n');
                    }
                    all.push_str(trimmed);
                    // Skip structured JSON error payloads from progress display.
                    if !trimmed.starts_with('{') {
                        let _ = err_tx.send(trimmed.to_owned());
                    }
                }
            }
        }
        all
    });
    let stdout_thread = std::thread::spawn(move || {
        let mut out = String::new();
        if let Some(mut pipe) = stdout_pipe {
            let _ = pipe.read_to_string(&mut out);
        }
        out
    });

    let deadline = Instant::now() + timeout;
    let status = loop {
        while let Ok(line) = err_rx.try_recv() {
            on_progress(&line);
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = stdout_thread.join();
                let _ = stderr_thread.join();
                return Err("hexu update timed out".to_owned());
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(80)),
            Err(error) => {
                let _ = stdout_thread.join();
                let _ = stderr_thread.join();
                return Err(format!("Could not wait for hexu: {error}"));
            }
        }
    };
    let stdout = stdout_thread.join().unwrap_or_default();
    let stderr = stderr_thread.join().unwrap_or_default();
    while let Ok(line) = err_rx.try_recv() {
        on_progress(&line);
    }
    if status.success() {
        Ok(stdout)
    } else {
        Err(error_detail(if stderr.trim().is_empty() { &stdout } else { &stderr }))
    }
}

fn reload_error(message: String) -> String {
    if message.contains("unknown command") || message.contains("no command") {
        "This hexu version cannot reload the worker. Update hexu or choose Restart in Local daemon.".into()
    } else {
        message
    }
}

/// Reload the local worker after confirmation. Never escalate a reload to a full restart.
pub fn reload_daemon(local: &Local) -> Result<(), String> {
    let folder = format!("HEXU_PREFIX={}", local.report.prefix);
    let hexu = Path::new(&local.report.prefix)
        .join("bin")
        .join(if cfg!(windows) { "hexu.exe" } else { "hexu" });
    let words = ["reload", "--home", local.report.home.as_str(), "--json"];
    let mut command = in_shell(hexu.as_os_str(), &folder, &words);
    cpu_limit::run_within(&mut command, START)
        .map_err(|error| reload_error(error_detail(&crate::display::error_text(&error))))?;
    wait_until_ready(Report::runs_hexu)
}

/// Has the daemon of hexu take over from the one that runs, or start if none does. Returns once
/// it answers. `hexu migrate` moves a service to `hexu.service`, and the earlier one runs again if
/// that fails.
pub fn switch(local: &Local) -> Result<(), String> {
    let home = local.report.home.as_str();
    let words: &[&str] = if local.service.is_some() {
        &["migrate", "--fix", "--yes", "--include-daemon", "--home", home, "--json"]
    } else if local.report.pid().is_some() {
        &["restart", "--force", "--home", home, "--json"]
    } else {
        &["start", "--home", home, "--json"]
    };
    // The folder is that of the report, whatever the user's shell sets.
    let folder = format!("HEXU_PREFIX={}", local.report.prefix);
    let hexu = Path::new(&local.report.prefix).join("bin").join(if cfg!(windows) { "hexu.exe" } else { "hexu" });
    let mut command = in_shell(hexu.as_os_str(), &folder, words);
    let done = cpu_limit::run_within(&mut command, START)
        .map_err(|error| error_detail(&crate::display::error_text(&error)));
    let Some(unit) = &local.service else {
        done?;
        return wait_until_ready(Report::runs_hexu);
    };
    done.and_then(|text| service_change(&text)).and_then(|()| wait_until_ready(Report::runs_hexu)).map_err(|error| {
        if unit == UNIT {
            return error;
        }
        let (error, hint) = split_hint(&error);
        match go_back(unit) {
            Ok(()) => format!("{error}. {unit} runs again{hint}"),
            Err(back) => format!("{error}. Going back failed too: {back}{hint}"),
        }
    })
}

/// Whether `hexu migrate` could change the service, from its report.
fn service_change(text: &str) -> Result<(), String> {
    let report: MigrateReport = parse_json(text, "hexu migrate").map_err(|error| error.display_message().to_owned())?;
    let failed = report.skipped.iter().filter(|outcome| outcome.id.starts_with("service.")).find_map(MigrateOutcome::failure);
    failed.map_or(Ok(()), |reason| Err(reason.to_owned()))
}

/// Runs the service `earlier` in place of `hexu.service`, also on login if that one started there.
/// Returns once its daemon answers.
pub fn go_back(earlier: &str) -> Result<(), String> {
    if systemctl(&["is-enabled", "--quiet", "--", UNIT]).is_ok() {
        systemctl(&["disable", "--", UNIT])?;
        systemctl(&["enable", "--", earlier])?;
    }
    // The units conflict, so systemd stops the other one.
    systemctl(&["start", "--", earlier])?;
    wait_until_ready(|_| true)
}

fn systemctl(words: &[&str]) -> Result<String, String> {
    let mut command = host::command("systemctl", &[]);
    command.arg("--user").args(words);
    cpu_limit::run_within(&mut command, CHANGE)
        .map_err(|error| format!("systemctl failed: {}", crate::display::error_text(&error)))
}

/// The service that `unit` took over from, if it is still there and does not run hexu itself.
fn earlier_of(unit: &str, field: impl Fn(&str, &str) -> Option<String>) -> Option<String> {
    let conflicts = (unit == UNIT).then(|| field(unit, "Conflicts"))??;
    let mut services = conflicts.split_whitespace().filter(|name| name.ends_with(".service"));
    services
        .find(|name| {
            field(name, "LoadState").is_some_and(|state| state.trim() == "loaded")
                && field(name, "ExecStart").is_some_and(|command| !command.contains("hexud") && !command.contains("hexu-server"))
        })
        .map(str::to_owned)
}

fn wait_until_ready(is_wanted: impl Fn(&Report) -> bool) -> Result<(), String> {
    let until = Instant::now() + READY;
    loop {
        match doctor() {
            Ok((report, _)) if report.is_ready() && is_wanted(&report) => return Ok(()),
            Err(Trouble::Failed(error)) if Instant::now() >= until => return Err(error),
            _ if Instant::now() >= until => return Err("The daemon did not answer in time".to_owned()),
            _ => std::thread::sleep(Duration::from_millis(500)),
        }
    }
}

/// The user's shell, if it takes commands like `sh` does.
fn shell() -> String {
    let set = std::env::var("SHELL").unwrap_or_default();
    let name = Path::new(&set).file_name().and_then(OsStr::to_str);
    let is_known = matches!(name, Some("bash" | "zsh" | "ksh" | "dash" | "sh"));
    if is_known { set } else { "/bin/sh".to_owned() }
}

/// Runs the program after it with its arguments in place of the shell.
const EXEC: &str = r#"exec "$0" "$@""#;

/// Goes before the error output of the program. Shells and their startup files write there too.
const STARTED: &str = "shell ready";

/// `program` with the variables of a terminal, and `set` like `NAME=value`. The daemon hands its PATH
/// to the agents, and a window that the desktop started can lack folders of it.
fn in_shell(program: &OsStr, set: &str, words: &[&str]) -> Command {
    if cfg!(windows) {
        let mut command = Command::new(program);
        command.args(words).envs(set.split_once('='));
        return command;
    }
    let mut command = host::command(shell(), &[]);
    let script = format!("echo {STARTED} >&2; {EXEC}");
    command.args(["-ilc", &script, "env", set]).arg(program).args(words);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // An interactive shell takes the terminal that hexu-ui was started from, and waits for it if hexu-ui
        // runs in the background. A new session has none.
        // SAFETY: setsid is async-signal-safe and only changes the new process.
        unsafe { command.pre_exec(|| { libc::setsid(); Ok(()) }) };
    }
    command
}

/// Like [`in_shell`], with an optional `HEXU_PREFIX` override.
fn in_shell_optional_env(program: &OsStr, prefix: Option<&Path>, words: &[&str]) -> Command {
    if let Some(dir) = prefix {
        let set = format!("HEXU_PREFIX={}", dir.to_string_lossy());
        return in_shell(program, &set, words);
    }
    if cfg!(windows) {
        let mut command = Command::new(program);
        command.args(words);
        return command;
    }
    let mut command = host::command(shell(), &[]);
    let script = format!("echo {STARTED} >&2; {EXEC}");
    command.args(["-ilc", &script]).arg(program).args(words);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: setsid is async-signal-safe and only changes the new process.
        unsafe { command.pre_exec(|| { libc::setsid(); Ok(()) }) };
    }
    command
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_release_that_hexu_leaves_out_is_not_offered() {
        let text = |tool: &str, tag: &str| {
            format!(
                r#"{{"tag":"v2","hexu_tag":"hexu-v2","hexu_ui_tag":"hexu-ui-v2","hexu_update_available":true,"paseo_update_available":true,
                "hexu_ui_update_available":true,"update_available":true,"skipped":{{"{tool}":{{"tag":"{tag}","reason":"it stopped"}}}}}}"#
            )
            .replace('\n', " ")
        };
        let offers = |tool, tag| {
            let check = parse_update_check(&text(tool, tag)).expect("a check");
            assert!(check.update_available, "the other two");
            (check.hexu_update_available, check.paseo_update_available, check.hexu_ui_update_available)
        };
        assert_eq!(offers("hexu", "hexu-v2"), (false, true, true));
        assert_eq!(offers("hexud", "v2"), (true, false, true));
        assert_eq!(offers("hexu_ui", "hexu-ui-v2"), (true, true, false));
        assert_eq!(offers("hexu_ui", "hexu-ui-v1"), (true, true, true), "a later release");
        let old = parse_update_check(r#"{"tag":"v2","update_available":true}"#).expect("a check of an older hexu");
        assert!(old.update_available && old.skipped.is_none());
    }

    #[test]
    fn a_daemon_belongs_to_hexu_by_its_folder() {
        let report = |executable: &str| Report {
            prefix: "/home/me/.local".into(),
            daemon: Some(Daemon { pid: Some(7), listen: None }),
            executable: Some(executable.into()),
            ..Report::default()
        };
        assert!(report("/home/me/.local/opt/hexu/v1/paseo-daemon").runs_hexu());
        assert!(!report("/usr/bin/node").runs_hexu());
        assert!(!report("/home/me/.local/opt/hexu-old/paseo").runs_hexu());
        let stopped = Report { daemon: Some(Daemon::default()), ..report("/home/me/.local/opt/hexu/v1/paseo") };
        assert!(!stopped.runs_hexu());
    }

    #[cfg(unix)]
    #[test]
    fn a_switch_names_the_change_of_the_service_that_failed() {
        let report = |skipped: &str| format!(r#"{{"applied":[],"skipped":[{skipped}]}}"#);
        let other = r#"{"id":"home.fix_permissions","detail":"failed: not yours"}"#;
        let service = r#"{"id":"service.start_hexu_service","detail":"failed: the unit is masked"}"#;
        let declined = r#"{"id":"service.take_over_paseo","detail":"declined by user"}"#;
        assert_eq!(service_change(&report("")), Ok(()));
        assert_eq!(service_change(&report(other)), Ok(()), "the daemon can still move");
        assert_eq!(service_change(&report(declined)), Ok(()));
        assert_eq!(service_change(&report(&format!("{other},{service}"))), Err("the unit is masked".to_owned()));
        assert!(service_change("no report").is_err());
    }

    #[test]
    fn the_way_back_is_the_service_that_hexu_took_over() {
        let units = |name: &str, field: &str| match (name, field) {
            ("hexu.service", "Conflicts") => Some("shutdown.target gone.service paseo.service".to_owned()),
            ("paseo.service", "LoadState") => Some("loaded".to_owned()),
            ("paseo.service", "ExecStart") => Some("{ path=/usr/bin/paseo ; argv[]=/usr/bin/paseo start }".to_owned()),
            ("gone.service", "LoadState") => Some("not-found".to_owned()),
            _ => None,
        };
        assert_eq!(earlier_of("hexu.service", units).as_deref(), Some("paseo.service"));
        assert_eq!(earlier_of("paseo.service", units), None, "nothing was taken over");
        for program in ["hexu-server", "hexud"] {
            let fork = |name: &str, field: &str| match field {
                "ExecStart" => Some(format!("{{ path=/home/me/.local/bin/{program} ; }}")),
                _ => units(name, field),
            };
            assert_eq!(earlier_of("hexu.service", fork), None, "{program} runs hexu too");
        }
    }

    #[test]
    fn a_service_counts_even_if_systemd_does_not_answer() {
        let path = "/user.slice/user-1000.slice/user@1000.service/app.slice/paseo.service";
        let silent = || Err(std::io::ErrorKind::TimedOut.into());
        assert_eq!(service_from(path, silent()).as_deref(), Some("paseo.service"));
        assert_eq!(service_from("/user.slice/user-1000.slice/session-2.scope", silent()), None);
        assert_eq!(service_from(path, Ok(None)), None, "the unit is that of a terminal");
    }

    #[test]
    fn windows_apps_find_the_cli_in_their_own_installation() {
        let prefix = std::env::temp_dir().join(format!("hexu Windows install {}", std::process::id()));
        let managed = prefix.join("opt/hexu/example-release/hexu-ui.exe");
        let standalone = prefix.join("Downloads/hexu-ui.exe");
        assert_eq!(managed_windows_prefix(&managed), None);
        std::fs::create_dir_all(prefix.join("bin")).unwrap();
        std::fs::write(prefix.join("bin/hexu.exe"), "test binary").unwrap();
        assert_eq!(managed_windows_prefix(&managed), Some(prefix.clone()));
        assert_eq!(managed_windows_prefix(&standalone), None);
        std::fs::remove_dir_all(prefix).unwrap();
    }

    #[cfg(not(windows))]
    #[test]
    fn a_copied_doctor_fix_preserves_the_prefix_for_every_step() {
        let home = Path::new("/home/me");
        let typed = |folder: &Path, command| doctor_fix_in(folder, home, command);
        assert_eq!(typed(&home.join(".local"), "hexu stop"), "hexu stop");
        assert_eq!(typed(Path::new(""), "hexu stop"), "hexu stop");
        assert_eq!(typed(Path::new("/opt/hexu"), "cargo install x"), "cargo install x");

        let folder = std::env::temp_dir().join(format!("hexu doctor's files $ - {}", std::process::id()));
        let bin = folder.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let program = bin.join("hexu");
        std::fs::write(&program, "#!/bin/sh\nprintf '%s\\t%s\\n' \"$HEXU_PREFIX\" \"$*\"\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let fix = typed(&folder, "hexu stop; hexu service install && hexu service start");
        let result = std::process::Command::new("sh").args(["-c", &fix]).output();
        std::fs::remove_dir_all(&folder).unwrap();
        let result = result.unwrap();
        assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
        let expected = ["stop", "service install", "service start"]
            .map(|step| format!("{}\t{step}\n", folder.display()))
            .concat();
        assert_eq!(String::from_utf8(result.stdout).unwrap(), expected);
    }

    #[test]
    fn an_error_of_hexu_is_the_message_in_its_reply() {
        let text = "target: ~/.paseo\n{\"error\":{\"code\":\"conflict\",\"message\":\"the port is in use\"}}";
        assert_eq!(error_detail(text), "the port is in use");
        assert_eq!(error_detail("no such file"), "no such file");
        let hinted = "note\n{\"error\":{\"message\":\"the port is in use\",\"hint\":\"stop paseo.service\"}}\n";
        let detail = error_detail(hinted);
        assert_eq!(detail, "the port is in use\nHint: stop paseo.service");
        assert_eq!(split_hint(&detail), ("the port is in use", "\nHint: stop paseo.service"));
        assert_eq!(split_hint("no such file\nmore"), ("no such file\nmore", ""));
    }

    #[cfg(unix)]
    #[test]
    fn what_the_shell_writes_is_not_the_error() {
        let words = ["-c", "echo 'the port is in use' >&2; exit 1"];
        let mut command = in_shell(OsStr::new("/bin/sh"), "HEXU_PREFIX=/tools", &words);
        let error = cpu_limit::run_within(&mut command, CHECK).unwrap_err().to_string();
        assert_eq!(error_detail(&error), "the port is in use");
        let mut command = in_shell(OsStr::new("/bin/sh"), "HEXU_PREFIX=/tools", &["-c", "exit 3"]);
        let error = cpu_limit::run_within(&mut command, CHECK).unwrap_err().to_string();
        assert_eq!(error_detail(&error), "hexu ended without a message");
        assert_eq!(error_detail(&format!("bash: no job control in this shell\n{STARTED}\nno such file")), "no such file");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_program_in_the_shell_has_no_terminal() {
        let mut command = in_shell(OsStr::new("/bin/sh"), "HEXU_PREFIX=/tools", &["-c", "cut -d' ' -f6 /proc/$$/stat; echo $$"]);
        let text = cpu_limit::run_within(&mut command, CHECK).unwrap();
        let [.., session, own] = text.lines().collect::<Vec<_>>()[..] else { panic!("{text}") };
        assert_eq!(session, own);
    }

    #[cfg(unix)]
    #[test]
    fn a_program_in_the_shell_gets_its_arguments_as_they_are() {
        let print = "echo \"$HEXU_PREFIX\" \"$0\" \"$1\"";
        let words = ["-c", print, "two words", "$HOME \"x\""];
        let mut command = in_shell(OsStr::new("/bin/sh"), "HEXU_PREFIX=/my tools", &words);
        let text = cpu_limit::run_within(&mut command, CHECK).unwrap();
        assert_eq!(text.lines().last(), Some("/my tools two words $HOME \"x\""));
    }

    #[test]
    fn legacy_doctor_explains_the_running_executable_and_current_prefix() {
        let mut report = Report {
            prefix: "/home/me/.local".into(),
            executable: Some("/home/me/.local/hexu/opt/hexu/v1/paseo-daemon".into()),
            issues: vec!["daemon belongs to another installation".into(), "other issue".into()],
            ..Report::default()
        };
        report.explain_legacy_installation_issue();
        let message = &report.issues[0];
        assert!(message.contains(report.executable.as_deref().unwrap()));
        assert!(message.contains("prefix /home/me/.local "));
        assert!(message.contains("hexu start"));
        assert_eq!(report.issues[1], "other issue");
        assert!(!report.daemon_needs_restart());
    }

    #[test]
    fn a_missing_release_is_known_by_its_new_and_old_text() {
        for issue in ["hexu-server is not installed", "Paseo is not installed"] {
            assert!(!Report { issues: vec![issue.into()], ..Report::default() }.has_release(), "{issue}");
        }
        assert!(Report::default().has_release());
    }

    #[test]
    fn daemon_needs_restart_detects_older_running_release() {
        let mut report = Report {
            prefix: "/home/me/.local".into(),
            daemon: Some(Daemon { pid: Some(42), listen: Some("127.0.0.1:6767".into()) }),
            executable: Some("/home/me/.local/opt/hexu/paseo-1/paseo-daemon".into()),
            issues: vec!["daemon is running paseo-1; run hexu restart to switch releases".into()],
            ..Report::default()
        };
        assert!(report.daemon_needs_restart());
        report.issues.clear();
        assert!(!report.daemon_needs_restart());
        report.executable = Some("/usr/bin/node".into());
        report.issues.push("daemon is running paseo-1; run hexu restart to switch releases".into());
        assert!(!report.daemon_needs_restart(), "never restart a non-hexu daemon");
    }

    #[test]
    fn update_check_and_outcome_json_parse_cleanly() {
        let check = parse_update_check(
            r#"{"tag":"v0.23.0-hexu-9","current_tag":"v0.23.0-hexu-8","hexu_version":"v0.23.0-hexu-8","hexu_update_available":true,"paseo_update_available":true,"hexu_ui_update_available":true,"update_available":true}"#,
        )
        .unwrap();
        assert!(check.update_available && check.paseo_update_available && check.hexu_ui_update_available);
        assert_eq!(check.tag, "v0.23.0-hexu-9");

        // Older `hexu update --json` without `hexu_ui_changed` defaults cleanly.
        let old = parse_update_outcome(
            r#"{"tag":"v0.23.0-hexu-9","hexu_changed":false,"paseo_changed":true,"changed":true}"#,
            false,
        )
        .unwrap();
        assert!(old.paseo_changed && !old.hexu_ui_changed && old.changed);

        // `hexu install --json` maps `changed` to `paseo_changed`.
        let installed = parse_update_outcome(
            r#"{"tag":"v0.23.0-hexu-9","path":"/opt/x","changed":true}"#,
            true,
        )
        .unwrap();
        assert!(installed.paseo_changed && installed.changed);

        let local = Local {
            report: Report { tag: Some("v0.23.0-hexu-8".into()), ..Report::default() },
            ..Local::default()
        };
        assert!(fallback_update_check(&local, "v0.23.0-hexu-9").update_available);
        assert!(!fallback_update_check(&local, "v0.23.0-hexu-8").update_available);
    }

    #[test]
    fn parses_status_config_releases_and_migrate_json_with_missing_or_unknown_fields() {
        let status: StatusReport = parse_json(
            r#"{
                "hexu_version": "0.1.0",
                "tag": "v0.23.0-hexu-2",
                "path": "/home/me/.local/opt/hexu/paseo-0.23.0",
                "link": "/home/me/.local/bin/hexud",
                "link_target": "/home/me/.local/opt/hexu/current/hexud",
                "hexu_ui": null,
                "future_field": true,
                "daemon": {
                    "running": true,
                    "pid": 4242,
                    "listen": "127.0.0.1:6767",
                    "limits": {
                        "group": "hexu-4242",
                        "memory_bytes": 17179869184,
                        "memory_used_bytes": 152043520,
                        "swap_bytes": 0,
                        "cpu_cores": 4.0,
                        "tasks": 4096,
                        "workspaces_active": 2,
                        "workspaces_memory_bytes": 67108864,
                        "extra_limit": 99
                    }
                }
            }"#,
            "hexu status",
        )
        .unwrap();
        assert!(status.is_installed());
        assert!(status.is_running());
        assert_eq!(status.pid(), Some(4242));
        assert_eq!(status.listen(), Some("127.0.0.1:6767"));
        let limits = status.daemon.as_ref().unwrap().limits.as_ref().unwrap();
        let facts: Vec<_> = limits.facts().into_iter().map(|(name, value)| format!("{name}: {value}")).collect();
        let expected = [
            "Memory: 145 MB of 16.0 GB",
            "Swap: None",
            "CPU: At most 4 cores",
            "Tasks: At most 4096",
            "Workspaces: 2 active, 64 MB",
        ];
        assert_eq!(facts, expected);
        assert!(DaemonLimits::default().facts().is_empty());

        // Minimal / empty status payload still parses via defaults.
        let minimal: StatusReport = parse_json(r#"{}"#, "hexu status").unwrap();
        assert!(!minimal.is_installed());
        assert!(!minimal.is_running());

        // New rich `hexu status --json` telemetry fields parse cleanly alongside legacy fields.
        let rich: StatusReport = parse_json(
            r#"{
                "hexu_version": "v0.23.0-hexu-12",
                "tag": "v0.23.0-hexu-12",
                "version": "0.23.0",
                "path": "/home/me/.local/opt/hexu/paseo-0.23.0",
                "link": "/home/me/.local/bin/hexud",
                "link_target": "/home/me/.local/opt/hexu/current/hexud",
                "hexu_ui": null,
                "home": "/home/me/.paseo",
                "configured_endpoint": "127.0.0.1:6767",
                "daemon": {
                    "running": true,
                    "pid": 4242,
                    "worker_pid": 4243,
                    "listen": "127.0.0.1:6767",
                    "status": "healthy",
                    "version": "0.23.0",
                    "executable": "/home/me/.local/opt/hexu/paseo-0.23.0/paseo-daemon",
                    "uptime_seconds": 13330,
                    "started_at": "2026-12-29T15:30:00.000Z",
                    "rss_bytes": 152043520,
                    "swap_bytes": 0,
                    "cpu_seconds": 18.5,
                    "threads": 14,
                    "open_fds": 64,
                    "health_latency_ms": 3,
                    "health_error": null,
                    "limits": null
                }
            }"#,
            "hexu status",
        )
        .unwrap();
        let d = rich.daemon.as_ref().unwrap();
        assert_eq!(d.status.as_deref(), Some("healthy"));
        assert_eq!(d.worker_pid, Some(4243));
        assert_eq!(d.uptime_seconds, Some(13330));
        assert_eq!(d.started_at.as_deref(), Some("2026-12-29T15:30:00.000Z"));
        assert_eq!(d.rss_bytes, Some(152043520));
        assert_eq!(d.threads, Some(14));
        assert_eq!(d.open_fds, Some(64));
        assert_eq!(d.health_latency_ms, Some(3));
        assert_eq!(format_uptime_seconds(0), "0s");
        assert_eq!(format_uptime_seconds(45), "45s");
        assert_eq!(format_uptime_seconds(125), "2m 5s");
        assert_eq!(format_uptime_seconds(13330), "3h 42m 10s");
        assert_eq!(format_uptime_seconds(90061), "1d 1h 1m");

        let config: ConfigList = parse_json(
            r#"{
                "items": [
                    {"name": "memory", "value": "16G", "default": "80%", "description": "total memory", "extra": 1},
                    {"name": "cpu", "value": "95%", "default": "95%", "description": "total cpu"}
                ],
                "path": "/home/me/.config/hexu/config.json"
            }"#,
            "hexu config list",
        )
        .unwrap();
        assert_eq!(config.items.len(), 2);
        assert!(!config.items[0].is_default());
        assert!(config.items[1].is_default());

        let releases: ReleasesList = parse_json(
            r#"{
                "items": [
                    {"directory": "paseo-0.23.0-porffor-linux-x64", "tag": "v0.23.0-hexu-2", "active": true, "rollback": false},
                    {"directory": "paseo-0.22.4-porffor-linux-x64", "tag": null, "active": false, "rollback": true}
                ],
                "unknown": "ok"
            }"#,
            "hexu releases",
        )
        .unwrap();
        let target = releases.rollback_target().unwrap();
        assert_eq!(target.display_label(), "paseo-0.22.4-porffor-linux-x64");

        let migrate: MigrateReport = parse_json(
            r#"{
                "dry_run": true,
                "counts": {"blockers": 0, "warnings": 1, "info": 0, "fixable": 1},
                "findings": [
                    {"id": "f1", "category": "links", "severity": "warning", "summary": "Broken symlink", "detail": "Re-link hexud", "fixable": true, "action_id": "a1"}
                ],
                "actions": [
                    {"id": "a1", "finding_id": "f1", "kind": "relink", "summary": "Fix symlink", "interrupts_daemon": false, "reversible": true},
                    {"id": "a2", "finding_id": "f2", "kind": "daemon", "summary": "Restart daemon", "interrupts_daemon": true, "reversible": true}
                ],
                "extra_section": []
            }"#,
            "hexu migrate",
        )
        .unwrap();
        assert_eq!(migrate.counts.warnings, 1);
        assert_eq!(migrate.safe_fix_actions().len(), 1);
        assert_eq!(migrate.safe_fix_actions()[0].id, "a1");
    }

    #[test]
    fn the_cli_goes_back_to_the_latest_kept_version_other_than_its_own() {
        let prefix = std::env::temp_dir().join(format!("hexu-ui-kept-cli-{}", std::process::id()));
        let folder = prefix.join("opt/hexu/versions/hexu");
        for (version, at) in [("1.1.9", "9"), ("1.1.10", "10"), ("1.1.11", "11")] {
            std::fs::create_dir_all(folder.join(version)).unwrap();
            std::fs::write(folder.join(version).join("kept"), format!("{at}\n")).unwrap();
        }
        let prefix_text = prefix.to_str().unwrap();
        assert_eq!(earlier_cli(prefix_text, "1.1.11").as_deref(), Some("1.1.10"));
        assert_eq!(earlier_cli("/no/such/prefix", "1.1.11"), None);
        std::fs::remove_dir_all(&prefix).unwrap();
    }

    #[test]
    fn error_detail_reads_hexu_json_error_and_hint() {
        let stderr = "target: ~/.paseo\n{\"error\":{\"kind\":\"usage\",\"message\":\"bad value \\\"1M\\\"\",\"hint\":\"memory is at least 256M\"}}";
        assert_eq!(error_detail(stderr), "bad value \"1M\"\nHint: memory is at least 256M");
    }

    #[test]
    fn default_cli_refuses_host_hexu_under_tests() {
        assert_eq!(status(), Err(Trouble::Missing));
        assert_eq!(config_list(), Err(Trouble::Missing));
    }

    #[cfg(unix)]
    #[test]
    fn run_streaming_forwards_progress_and_extracts_errors() {
        let mut ok_cmd = Command::new("/bin/sh");
        ok_cmd.args([
            "-c",
            "echo 'downloading hexud' >&2; echo 'unpacking hexud' >&2; echo '{\"tag\":\"v9\",\"paseo_changed\":true,\"changed\":true}'",
        ]);
        let mut lines = Vec::new();
        let out = run_streaming(&mut ok_cmd, CHECK, &mut |line| lines.push(line.to_owned())).unwrap();
        assert_eq!(lines, ["downloading hexud", "unpacking hexud"]);
        assert!(parse_update_outcome(&out, false).unwrap().paseo_changed);

        let mut err_cmd = Command::new("/bin/sh");
        err_cmd.args([
            "-c",
            "echo 'downloading hexud' >&2; echo '{\"error\":{\"kind\":\"checksum\",\"message\":\"checksum mismatch\"}}' >&2; exit 6",
        ]);
        let mut err_lines = Vec::new();
        let err = run_streaming(&mut err_cmd, CHECK, &mut |line| err_lines.push(line.to_owned())).unwrap_err();
        assert_eq!(err_lines, ["downloading hexud"]);
        assert_eq!(err, "checksum mismatch");
    }

    #[cfg(unix)]
    #[test]
    fn fake_hexu_round_trip_covers_all_commands_and_errors() {
        use std::fs;
        use std::os::unix::fs::PermissionsExt;

        let dir = std::env::temp_dir().join(format!(
            "hexu-ui-fake-hexu-{}-{}",
            std::process::id(),
            crate::time::SystemTime::now()
                .duration_since(crate::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let script = dir.join("hexu");
        let log_file = dir.join("invocations.log");
        let body = format!(
            r#"#!/bin/sh
echo "$@" >> "{log}"
case "$1" in
  status)
    printf '{{"hexu_version":"0.2.0","tag":"v0.23.0-hexu-2","path":"/opt/hexu/cur","link":"/bin/hexud","daemon":{{"running":true,"pid":777,"listen":"127.0.0.1:6767","limits":{{"group":"hexu-777","memory_bytes":1073741824,"memory_used_bytes":104857600}}}}}}\n'
    ;;
  start)
    printf '{{"running":true,"pid":888,"listen":"127.0.0.1:6767","home":"/tmp/home","endpoint":"127.0.0.1:6767","changed":true}}\n'
    ;;
  stop)
    printf '{{"running":false,"pid":null,"listen":null,"home":"/tmp/home","endpoint":"127.0.0.1:6767","changed":true}}\n'
    ;;
  restart)
    printf '{{"running":true,"pid":999,"listen":"127.0.0.1:6767","home":"/tmp/home","endpoint":"127.0.0.1:6767","changed":true}}\n'
    ;;
  logs)
    printf '{{"path":"/tmp/home/daemon.log","text":"line 1\\nline 2\\n"}}\n'
    ;;
  config)
    case "$2" in
      list)
        printf '%s\n' '{{"items":[{{"name":"memory","value":"80%","default":"80%","description":"memory cap"}}],"path":"/tmp/config.json"}}'
        ;;
      set)
        if [ "$4" = "bad" ]; then
          printf '%s\n' '{{"error":{{"kind":"usage","message":"bad value \"bad\"","hint":"use 16G or 80%"}}}}' >&2
          exit 2
        fi
        printf '{{"name":"%s","value":"%s","default":"80%%","description":"memory cap","changed":true}}\n' "$3" "$4"
        ;;
      unset)
        printf '{{"name":"%s","value":"80%%","default":"80%%","description":"memory cap","changed":true}}\n' "$3"
        ;;
    esac
    ;;
  releases)
    printf '{{"items":[{{"directory":"rel-2","tag":"v2","active":true,"rollback":false}},{{"directory":"rel-1","tag":"v1","active":false,"rollback":true}}]}}\n'
    ;;
  rollback)
    printf '{{"directory":"rel-1","tag":"v1","active":true,"rollback":false,"changed":true}}\n'
    ;;
  migrate)
    printf '{{"dry_run":true,"changed":false,"counts":{{"blockers":0,"warnings":1,"info":0,"fixable":1}},"findings":[{{"id":"f1","category":"links","severity":"warning","summary":"stale link","detail":"relink","fixable":true,"action_id":"a1"}}],"actions":[{{"id":"a1","finding_id":"f1","kind":"relink","summary":"relink","interrupts_daemon":false,"reversible":true}}]}}\n'
    ;;
  *)
    printf '{{"error":{{"kind":"usage","message":"unknown command"}}}}\n' >&2
    exit 2
    ;;
esac
"#,
            log = log_file.display()
        );
        fs::write(&script, body).unwrap();
        let mut perms = fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&script, perms).unwrap();

        let cli = HexuCli::with_program(&script).with_home(dir.join("paseo-home"));

        let st = cli.status().unwrap();
        assert_eq!(st.pid(), Some(777));
        assert_eq!(cli.start().unwrap().pid, Some(888));
        assert!(!cli.stop().unwrap().running);
        assert!(cli.reload().unwrap_err().display_message().contains("cannot reload"));
        assert!(!fs::read_to_string(&log_file).unwrap().contains("restart"));
        assert_eq!(cli.restart().unwrap().pid, Some(999));
        let logs = cli.logs(50).unwrap();
        assert_eq!(logs.text, "line 1\nline 2\n");
        assert_eq!(cli.config_list().unwrap().items[0].name, "memory");
        assert_eq!(cli.config_set("memory", "16G").unwrap().value, "16G");
        let err = cli.config_set("memory", "bad").unwrap_err();
        assert_eq!(
            err,
            Trouble::Failed("hexu config failed: bad value \"bad\"\nHint: use 16G or 80%".into())
        );
        assert_eq!(cli.config_unset("memory").unwrap().value, "80%");
        assert_eq!(cli.releases().unwrap().rollback_target().unwrap().directory, "rel-1");
        assert_eq!(cli.rollback(None).unwrap().directory, "rel-1");
        assert_eq!(cli.migrate_check().unwrap().counts.fixable, 1);
        assert!(cli.migrate_fix().is_ok());

        let invocations = fs::read_to_string(&log_file).unwrap();
        assert!(invocations.contains("logs --lines 50 --json"), "{invocations}");
        assert!(invocations.contains("migrate --fix --yes --json"), "{invocations}");
        assert!(!invocations.contains("--include-daemon"), "must never pass --include-daemon silently: {invocations}");

        let missing = HexuCli::with_program(dir.join("does-not-exist")).status();
        assert_eq!(missing, Err(Trouble::Missing));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn doctor_report_detects_reload_and_restart_release_mismatch() {
        let mut report = Report {
            prefix: "/home/me/.local".into(),
            daemon: Some(Daemon { pid: Some(42), listen: Some("127.0.0.1:6767".into()) }),
            executable: Some("/home/me/.local/opt/hexu/paseo-1/paseo-daemon".into()),
            issues: vec!["daemon worker is running paseo-1; run hexu reload to switch releases".into()],
            ..Report::default()
        };
        assert!(report.daemon_needs_restart());
        report.issues = vec!["daemon is running paseo-1; run hexu restart to switch releases".into()];
        assert!(report.daemon_needs_restart());
        report.issues.clear();
        assert!(!report.daemon_needs_restart());
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_paseo_to_hexu_is_excluded_while_real_paseo_is_detected() {
        use std::fs;
        use std::os::unix::fs::{PermissionsExt, symlink};

        let dir = std::env::temp_dir().join(format!(
            "hexu-ui-runtime-detect-{}-{}",
            std::process::id(),
            crate::time::SystemTime::now()
                .duration_since(crate::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let hexu_current = dir.join("opt/hexu/current");
        let local_bin = dir.join("local/bin");
        let std_bin = dir.join("usr/local/bin");
        fs::create_dir_all(&hexu_current).unwrap();
        fs::create_dir_all(&local_bin).unwrap();
        fs::create_dir_all(&std_bin).unwrap();

        let write_exec = |path: &Path, body: &str| {
            fs::write(path, body).unwrap();
            let mut perms = fs::metadata(path).unwrap().permissions();
            perms.set_mode(0o755);
            fs::set_permissions(path, perms).unwrap();
        };

        // Native hexu binary inside opt/hexu/current.
        let hexu_bin = hexu_current.join("hexud");
        write_exec(&hexu_bin, "#!/bin/sh\necho 'v0.23.0-hexu-12'\n");

        // Alias ~/.local/bin/paseo -> opt/hexu/current/hexud MUST NOT count as Standard Paseo.
        let alias_paseo = local_bin.join("paseo");
        symlink(&hexu_bin, &alias_paseo).unwrap();
        assert!(is_hexu_binary(&alias_paseo));

        let alias_only_paths = RuntimeProbePaths {
            hexu_candidates: vec![hexu_bin.clone()],
            standard_paseo_candidates: vec![alias_paseo.clone()],
        };
        let detected = HexuCli::default().detect_runtimes(None, Some(true), Some(&alias_only_paths));
        assert!(detected.hexu.installed);
        assert_eq!(detected.hexu.binary.as_deref(), Some(hexu_bin.as_path()));
        assert_eq!(detected.hexu.version.as_deref(), Some("v0.23.0-hexu-12"));
        assert!(!detected.standard_paseo.installed, "symlink to hexud must not be detected as Standard Paseo");
        assert_eq!(detected.active, Some(DaemonRuntime::Hexu));

        // Now add a real separate Standard Paseo binary in a later candidate folder.
        let real_paseo = std_bin.join("paseo");
        write_exec(&real_paseo, "#!/bin/sh\necho '0.23.0'\n");
        assert!(!is_hexu_binary(&real_paseo));

        let both_paths = RuntimeProbePaths {
            hexu_candidates: vec![hexu_bin.clone()],
            standard_paseo_candidates: vec![alias_paseo, real_paseo.clone()],
        };
        let detected = HexuCli::default().detect_runtimes(None, Some(false), Some(&both_paths));
        assert!(detected.hexu.installed);
        assert!(detected.standard_paseo.installed);
        assert_eq!(detected.standard_paseo.binary.as_deref(), Some(real_paseo.as_path()));
        assert_eq!(detected.standard_paseo.version.as_deref(), Some("0.23.0"));
        assert_eq!(detected.active, Some(DaemonRuntime::StandardPaseo));

        // Without a status, the prefix is searched for both names, the present one first.
        let found = || {
            let cli = HexuCli { prefix: Some(dir.join("own")), ..HexuCli::default() };
            let none = RuntimeProbePaths::default();
            cli.detect_runtimes(None, None, Some(&none)).hexu.binary
        };
        let own = dir.join("own/bin");
        fs::create_dir_all(&own).unwrap();
        for name in ["hexud", "hexu-server"] {
            write_exec(&own.join(name), "#!/bin/sh\necho 'v1.0.3'\n");
            assert_eq!(found(), Some(own.join(name)));
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_active_runtime_combines_status_report_and_connected_server_info() {
        let running_hexu = StatusReport {
            tag: Some("v0.23.0-hexu-12".into()),
            daemon: Some(DaemonStatus {
                running: true,
                pid: Some(100),
                executable: Some("/home/me/.local/opt/hexu/current/paseo-daemon".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(resolve_active_runtime(Some(&running_hexu), None), Some(DaemonRuntime::Hexu));

        let running_node = StatusReport {
            tag: Some("v0.23.0-hexu-12".into()),
            daemon: Some(DaemonStatus {
                running: true,
                pid: Some(200),
                executable: Some("/usr/bin/node".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(resolve_active_runtime(Some(&running_node), Some(true)), Some(DaemonRuntime::StandardPaseo));

        // When hexu is missing, connected ServerInfo::is_hexu_daemon() identifies the runtime.
        assert_eq!(resolve_active_runtime(None, Some(true)), Some(DaemonRuntime::Hexu));
        assert_eq!(resolve_active_runtime(None, Some(false)), Some(DaemonRuntime::StandardPaseo));
        assert_eq!(resolve_active_runtime(None, None), None);
    }

    #[cfg(unix)]
    #[test]
    fn switch_runtime_stops_old_and_starts_new_with_keep_terminals_fallback() {
        use std::fs;
        use std::os::unix::fs::PermissionsExt;

        let dir = std::env::temp_dir().join(format!(
            "hexu-ui-switch-runtime-{}-{}",
            std::process::id(),
            crate::time::SystemTime::now()
                .duration_since(crate::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let log_file = dir.join("switch.log");
        let fake_hexu = dir.join("hexu");
        let fake_paseo = dir.join("paseo");
        let fail_flag = dir.join("fail-hexu-start");

        let write_exec = |path: &Path, body: &str| {
            fs::write(path, body).unwrap();
            let mut perms = fs::metadata(path).unwrap().permissions();
            perms.set_mode(0o755);
            fs::set_permissions(path, perms).unwrap();
        };

        write_exec(
            &fake_hexu,
            &format!(
                r#"#!/bin/sh
echo "hexu $*" >> "{log}"
case "$1" in
  start)
    if [ -f "{fail}" ]; then
      echo '{{"error":{{"message":"port 6767 busy"}}}}' >&2
      exit 1
    fi
    echo '{{"running":true,"pid":3001,"listen":"127.0.0.1:6767","changed":true}}'
    ;;
  stop)
    echo '{{"running":false,"pid":null,"listen":null,"changed":true}}'
    ;;
esac
"#,
                log = log_file.display(),
                fail = fail_flag.display(),
            ),
        );

        // Fake standard `paseo` that rejects `--keep-terminals` to verify graceful fallback.
        write_exec(
            &fake_paseo,
            &format!(
                r#"#!/bin/sh
echo "paseo $*" >> "{log}"
case "$*" in
  *"--keep-terminals"*)
    echo "error: unknown option '--keep-terminals'" >&2
    exit 2
    ;;
esac
exit 0
"#,
                log = log_file.display(),
            ),
        );

        let cli = HexuCli::with_program(&fake_hexu);

        // 1. StandardPaseo -> hexu falls back from --keep-terminals and runs hexu start.
        let outcome = cli
            .switch_runtime(
                DaemonRuntime::Hexu,
                Some(DaemonRuntime::StandardPaseo),
                Some(&fake_paseo),
            )
            .unwrap();
        assert_eq!(outcome.target, DaemonRuntime::Hexu);
        assert_eq!(outcome.lifecycle.unwrap().pid, Some(3001));

        // 2. hexu -> StandardPaseo runs hexu stop then paseo daemon start.
        let outcome = cli
            .switch_runtime(
                DaemonRuntime::StandardPaseo,
                Some(DaemonRuntime::Hexu),
                Some(&fake_paseo),
            )
            .unwrap();
        assert_eq!(outcome.target, DaemonRuntime::StandardPaseo);

        // 3. Failure during start after stopping previous reports stopped_previous = true.
        fs::write(&fail_flag, "1").unwrap();
        let err = cli
            .switch_runtime(
                DaemonRuntime::Hexu,
                Some(DaemonRuntime::StandardPaseo),
                Some(&fake_paseo),
            )
            .unwrap_err();
        assert!(err.stopped_previous);
        assert!(err.message.contains("port 6767 busy"), "{}", err.message);

        let log = fs::read_to_string(&log_file).unwrap();
        assert!(log.contains("paseo daemon stop --keep-terminals"), "{log}");
        assert!(log.contains("paseo daemon stop\n"), "{log}");
        assert!(log.contains("hexu start --json"), "{log}");
        assert!(log.contains("hexu stop --json"), "{log}");
        assert!(log.contains("paseo daemon start"), "{log}");

        let _ = fs::remove_dir_all(&dir);
    }
}

/// Install only the local daemon runtime using an available launcher.
pub(crate) fn install_for_setup(cli: &HexuCli) -> Result<(), Trouble> {
    if cfg!(test) {
        return Err(Trouble::Missing);
    }
    // Only fetch the daemon. A standalone app may already own the desktop entry.
    let mut args = vec!["update".to_owned(), "--only".to_owned(), "hexud".to_owned(), "--json".to_owned()];
    cli.push_home_arg(&mut args);
    cli.run_raw(&args, UPDATE, false).map(|_| ())
}
