//! Local daemon control (`hexu`) surface in Settings → Hosts → Local daemon.
//!
//! All `hexu` CLI invocations execute on named background worker threads and wake
//! the UI via `ctx.request_repaint()`. Destructive or disruptive actions
//! (`hexu stop`, `hexu restart`, `hexu rollback`, `hexu migrate --fix`) require
//! confirmation through [`confirm_dialog`].

mod shadows;

use super::{
    ButtonKind, LocalAgents, Palette, RichText, STACK_ROW_WIDTH, SettingsLevel, SettingsSection, TextButton, Ui,
    card, muted, row_rule, section_gap, section_heading, setting_row, slider, status_row,
};
use crate::display::{home_relative, plural};
use crate::icons::Icon;
use crate::theme::{ui_font, ui_mono, ui_row};
use crate::hexu_cli::{
    self, ConfigChange, ConfigList, ConfigSetting, DaemonLimits, DaemonRuntime, DaemonStatus,
    DetectedRuntimes, LifecycleResult, LogsResult, MigrateReport, ReleasesList,
    RollbackResult, RuntimeInfo, RuntimeProbePaths, StatusReport, SwitchRuntimeError,
    SwitchRuntimeOutcome, HexuCli, Trouble,
};
use crate::ui::widgets::{
    CONTROL_HEIGHT, FieldStyle, IconButton, MenuRow, SelectStyle, Tone, badge, badge_width, busy_button, command_box,
    confirm_dialog, copy_button, fact_row, field_fill, fold_row, loading_row, menu_row, notice, paint_cached_text,
    paint_focus_ring, paint_hover, paint_icon, paint_truncated_text, segmented_control, select, text_field, tooltip,
    truncated_galley,
};
use crossbeam_channel::{Receiver, Sender};
use egui::{Align2, Color32, CornerRadius, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2};
use fastframe_fonts::Weight;
use std::collections::HashMap;
use std::sync::Arc;

const LOG_LINE_CHOICES: &[(usize, &str)] = &[(100, "100"), (200, "200"), (500, "500")];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConfirmAction {
    Stop,
    Reload,
    Restart,
    Rollback {
        target_label: String,
        target_arg: Option<String>,
    },
    MigrateFix {
        fixable_count: usize,
        summaries: Vec<String>,
    },
    SwitchRuntime {
        target: DaemonRuntime,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BusyLifecycle {
    Start,
    Stop,
    Reload,
    Restart,
    Rollback,
    MigrateFix,
    SwitchRuntime(DaemonRuntime),
}

impl BusyLifecycle {
    const fn label(self) -> &'static str {
        match self {
            Self::Start => "Starting daemon",
            Self::Stop => "Stopping daemon",
            Self::Reload => "Reloading daemon",
            Self::Restart => "Restarting daemon",
            Self::Rollback => "Rolling back release",
            Self::MigrateFix => "Applying migration fixes",
            Self::SwitchRuntime(DaemonRuntime::Hexu) => "Switching to hexu",
            Self::SwitchRuntime(DaemonRuntime::StandardPaseo) => "Switching to Standard Paseo",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct FailedRuntimeSwitch {
    target: DaemonRuntime,
    previous: Option<DaemonRuntime>,
    stopped_previous: bool,
}

enum JobResult {
    Status(Result<StatusReport, Trouble>),
    Runtimes(DetectedRuntimes),
    Lifecycle {
        action: BusyLifecycle,
        result: Result<LifecycleResult, Trouble>,
    },
    SwitchRuntime {
        target: DaemonRuntime,
        previous: Option<DaemonRuntime>,
        result: Result<SwitchRuntimeOutcome, SwitchRuntimeError>,
    },
    ConfigList(Result<ConfigList, Trouble>),
    ConfigUpdate {
        name: String,
        previous_value: String,
        typed_draft: Option<String>,
        result: Result<ConfigChange, Trouble>,
    },
    Logs {
        lines: usize,
        result: Result<LogsResult, Trouble>,
    },
    Releases(Result<ReleasesList, Trouble>),
    Rollback {
        target_label: String,
        result: Result<RollbackResult, Trouble>,
    },
    MigrateCheck(Result<MigrateReport, Trouble>),
    MigrateFix(Result<MigrateReport, Trouble>),
}

/// Persistent in-memory state for **Settings → Local daemon (`hexu`)**.
pub struct DaemonControlState {
    cli: HexuCli,
    tx: Sender<JobResult>,
    rx: Receiver<JobResult>,
    initialized: bool,

    // Status & lifecycle
    status: Option<Result<StatusReport, Trouble>>,
    loading_status: bool,
    busy_lifecycle: Option<BusyLifecycle>,
    lifecycle_notice: Option<(Tone, String)>,

    // Runtime detection & switching
    probe_paths: Option<RuntimeProbePaths>,
    connected_local_runtime: Option<DaemonRuntime>,
    runtimes: Option<DetectedRuntimes>,
    loading_runtimes: bool,
    failed_switch: Option<FailedRuntimeSwitch>,

    // Config (`hexu config`)
    config: Option<Result<Arc<ConfigList>, Trouble>>,
    loading_config: bool,
    // Only unsaved custom text overrides the mode inferred from the saved value.
    config_drafts: HashMap<String, String>,
    // Each hexu config command replaces a whole file. Serialize saves across rows.
    saving_config: bool,
    config_errors: HashMap<String, String>,
    config_notice: Option<String>,
    show_more_config: bool,
    shadows: shadows::Editor,
    shadow_workspace: Option<(String, String)>,

    // Logs (`hexu logs`)
    logs_open: bool,
    log_lines: usize,
    logs: Option<Result<LogsResult, Trouble>>,
    /// Cached `(start, end)` byte ranges for each line in `logs.text`, keyed by `(len, first_ptr)`
    /// so scrolling 500-line logs only lays out visible rows.
    log_line_ranges: Vec<(usize, usize)>,
    log_lines_key: (usize, usize),
    loading_logs: bool,


    // Releases (`hexu releases` / `hexu rollback`)
    releases: Option<Result<ReleasesList, Trouble>>,
    loading_releases: bool,

    // Migration (`hexu migrate`)
    migrate: Option<Result<MigrateReport, Trouble>>,
    loading_migrate: bool,

    // Pending confirmation modal
    pending_confirm: Option<ConfirmAction>,
}

impl Default for DaemonControlState {
    fn default() -> Self {
        let (tx, rx) = crossbeam_channel::unbounded();
        Self {
            cli: HexuCli::default(),
            tx,
            rx,
            initialized: false,
            status: None,
            loading_status: false,
            busy_lifecycle: None,
            lifecycle_notice: None,
            probe_paths: None,
            connected_local_runtime: None,
            runtimes: None,
            loading_runtimes: false,
            failed_switch: None,
            config: None,
            loading_config: false,
            config_drafts: HashMap::new(),
            saving_config: false,
            config_errors: HashMap::new(),
            config_notice: None,
            show_more_config: false,
            shadows: Default::default(),
            shadow_workspace: None,
            logs_open: false,
            log_lines: 100,
            logs: None,
            log_line_ranges: Vec::new(),
            log_lines_key: (0, 0),
            loading_logs: false,
            releases: None,
            loading_releases: false,
            migrate: None,
            loading_migrate: false,
            pending_confirm: None,
        }
    }
}

impl DaemonControlState {
    /// Whether a confirmation dialog is currently open.
    pub fn has_modal(&self) -> bool {
        self.pending_confirm.is_some() || self.shadows.confirm_remove
    }

    /// Cached local hexu daemon detection from `hexu status --json`, if already loaded.
    pub(crate) fn running_hexu_daemon(&self) -> Option<Option<&str>> {
        let status = self.status.as_ref()?.as_ref().ok()?;
        if !status.is_running() {
            return None;
        }
        let runs_hexu = status
            .daemon
            .as_ref()
            .and_then(|daemon| daemon.executable.as_deref())
            .is_some_and(|exe| crate::releases::is_in_hexu_prefix(std::path::Path::new(exe)));
        if !runs_hexu {
            return None;
        }
        let tag = status
            .tag
            .as_deref()
            .map(str::trim)
            .filter(|tag| !tag.is_empty());
        Some(tag)
    }

    pub(crate) fn set_shadow_workspace(&mut self, current: Option<(&str, &str)>) {
        if self.shadow_workspace.as_ref().map(|(id, name)| (id.as_str(), name.as_str())) != current {
            self.shadow_workspace = current.map(|(id, name)| (id.to_owned(), name.to_owned()));
        }
    }

    /// Records the runtime of the currently connected local daemon (from `ServerInfo::is_hexu_daemon()`).
    pub fn set_connected_local_runtime(&mut self, runtime: Option<DaemonRuntime>) {
        self.connected_local_runtime = runtime;
    }

    /// Active local daemon runtime resolved from `hexu status`, detected runtimes, and the
    /// currently connected local daemon.
    pub(crate) fn effective_active_runtime(&self) -> Option<DaemonRuntime> {
        let status = self.status.as_ref().and_then(|res| res.as_ref().ok());
        let connected = self
            .connected_local_runtime
            .map(|rt| rt == DaemonRuntime::Hexu);
        hexu_cli::resolve_active_runtime(status, connected)
            .or_else(|| self.runtimes.as_ref().and_then(|r| r.active))
    }

    /// True if tests have injected a fake `hexu` binary or we are outside `cfg!(test)`.
    fn can_spawn(&self) -> bool {
        !cfg!(test) || self.cli.program.is_some()
    }

    /// True if runtime detection can run on a background worker thread.
    fn can_spawn_runtimes(&self) -> bool {
        !cfg!(test) || self.cli.program.is_some() || self.probe_paths.is_some()
    }

    #[cfg(test)]
    pub(crate) fn set_cli(&mut self, cli: HexuCli) {
        self.cli = cli;
    }

    #[cfg(test)]
    pub(crate) fn set_probe_paths(&mut self, paths: RuntimeProbePaths) {
        self.probe_paths = Some(paths);
    }

    pub(crate) fn cli_installed(&mut self) {
        self.initialized = false;
    }

    /// Triggers a refresh of status, runtimes, config, and releases on background threads.
    pub fn refresh_all(&mut self, ctx: &egui::Context) {
        self.initialized = true;
        self.refresh_status(ctx);
        self.refresh_runtimes(ctx);
        self.refresh_config(ctx);
        self.refresh_releases(ctx);
        if self.logs_open {
            self.refresh_logs(ctx);
        }
    }

    /// Detects installed local daemon runtimes on a background worker thread.
    pub fn refresh_runtimes(&mut self, ctx: &egui::Context) {
        if self.loading_runtimes || !self.can_spawn_runtimes() {
            return;
        }
        self.loading_runtimes = true;
        let cli = self.cli.clone();
        let status = self.status.as_ref().and_then(|res| res.as_ref().ok()).cloned();
        let connected = self
            .connected_local_runtime
            .map(|rt| rt == DaemonRuntime::Hexu);
        let probe_paths = self.probe_paths.clone();
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        spawn_worker("hexu-detect-runtimes", move || {
            let detected = cli.detect_runtimes(status.as_ref(), connected, probe_paths.as_ref());
            let _ = tx.send(JobResult::Runtimes(detected));
            ctx.request_repaint();
        });
    }

    /// Triggers `hexu start --json` on a background thread (safe/idempotent).
    pub fn request_start(&mut self, ctx: &egui::Context) {
        if self.busy_lifecycle.is_some() {
            return;
        }
        self.lifecycle_notice = None;
        self.initialized = true;
        self.spawn_lifecycle(ctx, BusyLifecycle::Start);
    }

    /// Queues a confirmation dialog before running a disruptive action.
    pub fn ask_confirm(&mut self, action: ConfirmAction) {
        self.pending_confirm = Some(action);
    }

    /// Expands the logs viewer and fetches recent daemon logs.
    pub fn open_logs(&mut self, ctx: &egui::Context) {
        self.initialized = true;
        self.logs_open = true;
        self.refresh_logs(ctx);
    }

    pub fn refresh_status(&mut self, ctx: &egui::Context) {
        if self.loading_status || !self.can_spawn() {
            return;
        }
        self.loading_status = true;
        let cli = self.cli.clone();
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        spawn_worker("hexu-status", move || {
            let _ = tx.send(JobResult::Status(cli.status()));
            ctx.request_repaint();
        });
    }

    fn refresh_config(&mut self, ctx: &egui::Context) {
        if self.loading_config || self.saving_config || !self.can_spawn() {
            return;
        }
        self.loading_config = true;
        let cli = self.cli.clone();
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        spawn_worker("hexu-config-list", move || {
            let _ = tx.send(JobResult::ConfigList(cli.config_list()));
            ctx.request_repaint();
        });
    }

    fn refresh_logs(&mut self, ctx: &egui::Context) {
        if self.loading_logs || !self.can_spawn() {
            return;
        }
        self.loading_logs = true;
        let lines = self.log_lines;
        let cli = self.cli.clone();
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        spawn_worker("hexu-logs", move || {
            let _ = tx.send(JobResult::Logs { lines, result: cli.logs(lines) });
            ctx.request_repaint();
        });
    }

    fn refresh_releases(&mut self, ctx: &egui::Context) {
        if self.loading_releases || !self.can_spawn() {
            return;
        }
        self.loading_releases = true;
        let cli = self.cli.clone();
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        spawn_worker("hexu-releases", move || {
            let _ = tx.send(JobResult::Releases(cli.releases()));
            ctx.request_repaint();
        });
    }

    fn run_migrate_check(&mut self, ctx: &egui::Context) {
        if self.loading_migrate || !self.can_spawn() {
            return;
        }
        self.loading_migrate = true;
        let cli = self.cli.clone();
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        spawn_worker("hexu-migrate-check", move || {
            let _ = tx.send(JobResult::MigrateCheck(cli.migrate_check()));
            ctx.request_repaint();
        });
    }

    fn spawn_lifecycle(&mut self, ctx: &egui::Context, action: BusyLifecycle) {
        if self.busy_lifecycle.is_some() || !self.can_spawn() {
            return;
        }
        self.busy_lifecycle = Some(action);
        self.lifecycle_notice = None;
        let cli = self.cli.clone();
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        let name = match action {
            BusyLifecycle::Start => "hexu-start",
            BusyLifecycle::Stop => "hexu-stop",
            BusyLifecycle::Reload => "hexu-reload",
            BusyLifecycle::Restart => "hexu-restart",
            BusyLifecycle::Rollback => "hexu-rollback",
            BusyLifecycle::MigrateFix => "hexu-migrate-fix",
            BusyLifecycle::SwitchRuntime(_) => "hexu-switch-runtime",
        };
        spawn_worker(name, move || {
            let result = match action {
                BusyLifecycle::Start => cli.start(),
                BusyLifecycle::Stop => cli.stop(),
                BusyLifecycle::Reload => cli.reload(),
                BusyLifecycle::Restart => cli.restart(),
                BusyLifecycle::Rollback
                | BusyLifecycle::MigrateFix
                | BusyLifecycle::SwitchRuntime(_) => {
                    unreachable!("rollback, migrate fix, and runtime switch use dedicated spawners")
                }
            };
            let _ = tx.send(JobResult::Lifecycle { action, result });
            ctx.request_repaint();
        });
    }

    fn spawn_switch_runtime(&mut self, ctx: &egui::Context, target: DaemonRuntime) {
        if self.busy_lifecycle.is_some() || !self.can_spawn_runtimes() {
            return;
        }
        let previous = self.effective_active_runtime();
        let standard_bin = self
            .runtimes
            .as_ref()
            .and_then(|r| r.standard_paseo.binary.clone());
        self.busy_lifecycle = Some(BusyLifecycle::SwitchRuntime(target));
        self.lifecycle_notice = None;
        self.failed_switch = None;
        let cli = self.cli.clone();
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        spawn_worker("hexu-switch-runtime", move || {
            let result = cli.switch_runtime(target, previous, standard_bin.as_deref());
            let _ = tx.send(JobResult::SwitchRuntime {
                target,
                previous,
                result,
            });
            ctx.request_repaint();
        });
    }

    fn spawn_rollback(&mut self, ctx: &egui::Context, target_label: String, target_arg: Option<String>) {
        if self.busy_lifecycle.is_some() || !self.can_spawn() {
            return;
        }
        self.busy_lifecycle = Some(BusyLifecycle::Rollback);
        self.lifecycle_notice = None;
        let cli = self.cli.clone();
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        spawn_worker("hexu-rollback", move || {
            let result = cli.rollback(target_arg.as_deref());
            let _ = tx.send(JobResult::Rollback { target_label, result });
            ctx.request_repaint();
        });
    }

    fn spawn_migrate_fix(&mut self, ctx: &egui::Context) {
        if self.busy_lifecycle.is_some() || !self.can_spawn() {
            return;
        }
        self.busy_lifecycle = Some(BusyLifecycle::MigrateFix);
        self.lifecycle_notice = None;
        let cli = self.cli.clone();
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        spawn_worker("hexu-migrate-fix", move || {
            let _ = tx.send(JobResult::MigrateFix(cli.migrate_fix()));
            ctx.request_repaint();
        });
    }

    fn apply_config(&mut self, ctx: &egui::Context, name: String, value: Option<String>) {
        if self.loading_config || self.saving_config || !self.can_spawn() {
            return;
        }
        let Some(setting) = self.find_setting_mut(&name) else { return };
        let next = value.as_ref().unwrap_or(&setting.default).clone();
        let previous_value = setting.value.clone();
        let typed_draft = self.config_drafts.get(&name).cloned();
        self.config_notice = None;

        let cli = self.cli.clone();
        let tx = self.tx.clone();
        let repaint = ctx.clone();
        let key = name.clone();
        let spawn = std::thread::Builder::new().name("hexu-config-update".into()).spawn(move || {
            let result = match value {
                Some(value) => cli.config_set(&name, &value),
                None => cli.config_unset(&name),
            };
            let _ = tx.send(JobResult::ConfigUpdate {
                name,
                previous_value,
                typed_draft,
                result,
            });
            repaint.request_repaint();
        });
        if let Err(error) = spawn {
            self.config_errors.insert(key, format!("Could not save the setting: {error}"));
        } else {
            self.saving_config = true;
            self.config_drafts.remove(&key);
            self.config_errors.remove(&key);
            if let Some(setting) = self.find_setting_mut(&key) {
                setting.value = next;
            }
        }
        ctx.request_repaint();
    }

    #[cfg(test)]
    fn find_setting(&self, name: &str) -> Option<&ConfigSetting> {
        let Ok(list) = self.config.as_ref()? else { return None };
        list.items.iter().find(|s| s.name == name)
    }

    fn find_setting_mut(&mut self, name: &str) -> Option<&mut ConfigSetting> {
        let Ok(list) = self.config.as_mut()? else { return None };
        Arc::make_mut(list).items.iter_mut().find(|s| s.name == name)
    }

    /// Adds what `hexu status` knows to the detected runtimes. Either answer can arrive first.
    fn add_status_to_runtimes(&mut self) {
        let (Some(Ok(st)), Some(runtimes)) = (&self.status, &mut self.runtimes) else { return };
        if st.is_installed() {
            runtimes.hexu.installed = true;
            if let Some(tag) = st.tag.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
                runtimes.hexu.version = Some(tag.to_owned());
            }
            if runtimes.hexu.binary.is_none() && !st.link.trim().is_empty() {
                runtimes.hexu.binary = Some(std::path::PathBuf::from(st.link.trim()));
            }
        }
        let connected = self.connected_local_runtime.map(|rt| rt == DaemonRuntime::Hexu);
        runtimes.active = hexu_cli::resolve_active_runtime(Some(st), connected);
    }

    /// Drains all completed background worker replies without blocking.
    pub fn poll(&mut self, ctx: &egui::Context) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                JobResult::Status(res) => {
                    self.loading_status = false;
                    self.status = Some(res);
                    self.add_status_to_runtimes();
                }
                JobResult::Runtimes(detected) => {
                    self.loading_runtimes = false;
                    self.runtimes = Some(detected);
                    self.add_status_to_runtimes();
                }
                JobResult::SwitchRuntime {
                    target,
                    previous,
                    result,
                } => {
                    self.busy_lifecycle = None;
                    match result {
                        Ok(outcome) => {
                            self.failed_switch = None;
                            if let Some(runtimes) = self.runtimes.as_mut() {
                                runtimes.active = Some(target);
                            }
                            if let Some(lifecycle) = outcome.lifecycle
                                && let Some(Ok(status)) = self.status.as_mut()
                            {
                                status.daemon = Some(DaemonStatus {
                                    running: lifecycle.running,
                                    pid: lifecycle.pid,
                                    listen: lifecycle.listen.clone(),
                                    limits: lifecycle.limits.clone(),
                                    ..Default::default()
                                });
                            }
                            self.lifecycle_notice = Some((
                                Tone::Success,
                                format!("Switched local daemon to {}.", target.label()),
                            ));
                            self.refresh_status(ctx);
                            self.refresh_runtimes(ctx);
                        }
                        Err(err) => {
                            self.lifecycle_notice = Some((Tone::Danger, err.message));
                            self.failed_switch = Some(FailedRuntimeSwitch {
                                target,
                                previous: previous.filter(|&prev| prev != target),
                                stopped_previous: err.stopped_previous,
                            });
                            self.refresh_status(ctx);
                            self.refresh_runtimes(ctx);
                        }
                    }
                }
                JobResult::Lifecycle { action, result } => {
                    self.busy_lifecycle = None;
                    match result {
                        Ok(outcome) => {
                            if let Some(Ok(status)) = self.status.as_mut() {
                                status.daemon = Some(DaemonStatus {
                                    running: outcome.running,
                                    pid: outcome.pid,
                                    listen: outcome.listen.clone(),
                                    limits: outcome.limits.clone(),
                                    ..Default::default()
                                });
                            }
                            let msg = match action {
                                BusyLifecycle::Start => match outcome.pid {
                                    Some(pid) if outcome.changed => {
                                        format!("Local daemon started (PID {pid}).")
                                    }
                                    Some(pid) => format!("Local daemon is already running (PID {pid})."),
                                    None => "Local daemon start completed.".to_owned(),
                                },
                                BusyLifecycle::Stop => {
                                    if outcome.changed {
                                        "Local daemon stopped.".to_owned()
                                    } else {
                                        "Local daemon was already stopped.".to_owned()
                                    }
                                }
                                BusyLifecycle::Reload => match outcome.pid {
                                    Some(pid) => format!("Local daemon reloaded (PID {pid})."),
                                    None => "Local daemon reloaded.".to_owned(),
                                },
                                BusyLifecycle::Restart => match outcome.pid {
                                    Some(pid) => format!("Local daemon restarted (PID {pid})."),
                                    None => "Local daemon restarted.".to_owned(),
                                },
                                _ => "Daemon action completed.".to_owned(),
                            };
                            self.lifecycle_notice = Some((Tone::Success, msg));
                            self.refresh_status(ctx);
                        }
                        Err(Trouble::Missing) => {
                            self.status = Some(Err(Trouble::Missing));
                        }
                        Err(trouble) => {
                            self.lifecycle_notice =
                                Some((Tone::Danger, trouble.display_message().to_owned()));
                        }
                    }
                }
                JobResult::ConfigList(res) => {
                    self.loading_config = false;
                    self.config = Some(res.map(Arc::new));
                }
                JobResult::ConfigUpdate {
                    name,
                    previous_value,
                    typed_draft,
                    result,
                } => {
                    self.saving_config = false;
                    match result {
                        Ok(change) => {
                            let hint = if let Some(setting) = self.find_setting_mut(&name) {
                                setting.value = change.value.clone();
                                if !change.default.is_empty() {
                                    setting.default = change.default.clone();
                                }
                                setting.apply_note()
                            } else {
                                "Changes apply on the next daemon start or restart."
                            };
                            self.config_errors.remove(&name);
                            self.config_notice = Some(if name == shadows::KEY {
                                self.shadows.dirty = false;
                                format!("Directory shadows saved. {hint}")
                            } else {
                                format!("Saved {} = {}. {hint}", change.name, change.value)
                            });
                        }
                        Err(trouble) => {
                            // Revert optimistic UI update, restore typed text, and display error.
                            if let Some(setting) = self.find_setting_mut(&name) {
                                setting.value = previous_value;
                            }
                            if let Some(text) = typed_draft {
                                self.config_drafts.insert(name.clone(), text);
                            }
                            self.config_errors
                                .insert(name, trouble.display_message().to_owned());
                        }
                    }
                }
                JobResult::Logs { lines, result } => {
                    self.loading_logs = false;
                    if lines == self.log_lines {
                        self.log_line_ranges.clear();
                        self.log_lines_key = (0, 0);
                        self.logs = Some(result);
                    }
                }
                JobResult::Releases(res) => {
                    self.loading_releases = false;
                    self.releases = Some(res);
                }
                JobResult::Rollback { target_label, result } => {
                    self.busy_lifecycle = None;
                    match result {
                        Ok(outcome) => {
                            let label = outcome
                                .tag
                                .as_deref()
                                .filter(|t| !t.is_empty())
                                .unwrap_or(&target_label);
                            self.lifecycle_notice = Some((
                                Tone::Success,
                                format!(
                                    "Active release switched to {label}. Restart the daemon to run it."
                                ),
                            ));
                            self.refresh_status(ctx);
                            self.refresh_releases(ctx);
                        }
                        Err(trouble) => {
                            self.lifecycle_notice =
                                Some((Tone::Danger, trouble.display_message().to_owned()));
                        }
                    }
                }
                JobResult::MigrateCheck(res) => {
                    self.loading_migrate = false;
                    self.migrate = Some(res);
                }
                JobResult::MigrateFix(res) => {
                    self.busy_lifecycle = None;
                    match res {
                        Ok(report) => {
                            let applied = plural(report.applied.len(), "safe migration fix");
                            let failed = report.skipped.iter().filter(|o| o.failure().is_some()).count();
                            self.lifecycle_notice = Some(if failed == 0 {
                                (Tone::Success, format!("Applied {applied}."))
                            } else {
                                (Tone::Danger, format!("Applied {applied}, {failed} failed. See the reasons under Migration check."))
                            });
                            self.migrate = Some(Ok(report));
                            self.refresh_status(ctx);
                        }
                        Err(trouble) => {
                            self.lifecycle_notice =
                                Some((Tone::Danger, trouble.display_message().to_owned()));
                        }
                    }
                }
            }
        }
    }
}

fn spawn_worker(name: &str, work: impl FnOnce() + Send + 'static) {
    if let Err(error) = std::thread::Builder::new().name(name.into()).spawn(work) {
        log::warn!("could not spawn {name}: {error}");
    }
}

/// Renders the **Settings → Local daemon (`hexu`)** screen.
pub(super) fn show(
    ui: &mut Ui,
    p: &Palette,
    state: &mut DaemonControlState,
    installer: &mut crate::self_install::Installer,
    local_agents: LocalAgents,
    level: SettingsLevel,
    active: &mut SettingsSection,
) {
    state.poll(ui.ctx());
    if !state.initialized && !state.loading_status {
        state.refresh_all(ui.ctx());
    }

    show_status_card(ui, p, state, installer);

    section_gap(ui);
    show_runtime_card(ui, p, state);

    if matches!(state.status, Some(Err(Trouble::Missing))) {
        show_confirm_dialog(ui, p, state, local_agents);
        return;
    }

    section_gap(ui);
    show_logs_and_releases(ui, p, state, active);

    if level >= SettingsLevel::Expert {
        section_gap(ui);
        show_config_card(ui, p, state);

        section_gap(ui);
        show_migration(ui, p, state);
    }

    show_confirm_dialog(ui, p, state, local_agents);
}

fn show_status_card(
    ui: &mut Ui,
    p: &Palette,
    state: &mut DaemonControlState,
    installer: &mut crate::self_install::Installer,
) {
    super::group_heading(
        ui,
        p,
        Icon::SquareTerminal,
        "Local daemon",
        "Manage the daemon on this computer with the hexu CLI.",
    );
    card(ui, p, |ui| {
        if matches!(state.status, Some(Err(Trouble::Missing))) {
            status_row(
                ui,
                p,
                (
                    "The hexu CLI is not installed",
                    "Install it to manage the local hexu daemon from here.",
                    p.dot_warning,
                ),
                |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let installing = installer.progress.is_some();
                    let enabled = !state.loading_status && !installing;
                    let label = installer.progress.unwrap_or("Install hexu CLI");
                    let install_btn = busy_button(TextButton::new(ButtonKind::Primary, label), installing);
                    if ui.add_enabled_ui(enabled, |ui| install_btn.show(ui, p)).inner.clicked() {
                        installer.install_missing_cli(ui.ctx());
                    }
                    let check_btn = busy_button(
                        TextButton::new(ButtonKind::Secondary, "Check again"),
                        state.loading_status,
                    );
                    if ui.add_enabled_ui(enabled, |ui| check_btn.show(ui, p)).inner.clicked() {
                        state.refresh_all(ui.ctx());
                    }
                },
            );
            if let Some(error) = &installer.cli_error {
                ui.add_space(10.0);
                notice(ui, p, Icon::CircleAlert, Tone::Danger, &format!("Could not install hexu. {error}"));
            }
            return;
        }

        let standard = state.effective_active_runtime() == Some(DaemonRuntime::StandardPaseo);
        let (title, detail, dot_color) = match &state.status {
            None => ("Checking local daemon", "Running hexu status".to_owned(), p.dot_warning),
            Some(Err(trouble)) => {
                ("Could not read status", trouble.display_message().to_owned(), p.dot_danger)
            }
            Some(Ok(st)) if st.is_running() => {
                let listen = st.listen().unwrap_or("Starting");
                let daemon = st.daemon.as_ref();
                let unresponsive = daemon.and_then(|d| d.status.as_deref()) == Some("unresponsive");
                let mut detail = st
                    .pid()
                    .map_or_else(|| listen.to_owned(), |pid| format!("{listen}, PID {pid}"));
                if unresponsive {
                    if let Some(err) = daemon.and_then(|d| d.health_error.as_deref()).filter(|e| !e.is_empty()) {
                        detail.push_str(&format!(" ({err})"));
                    }
                    ("Unresponsive", detail, p.dot_warning)
                } else {
                    ("Running", detail, p.dot_success)
                }
            }
            Some(Ok(_)) if standard => ("Running", "Standard Paseo".to_owned(), p.dot_success),
            Some(Ok(st)) if st.is_installed() => ("Stopped", "Ready to start".to_owned(), p.dot_danger),
            Some(Ok(_)) => (
                "Daemon not installed",
                "Run hexu install to download the local daemon.".to_owned(),
                p.dot_warning,
            ),
        };
        let is_running = matches!(&state.status, Some(Ok(st)) if st.is_running());
        let is_installed = matches!(&state.status, Some(Ok(st)) if st.is_installed());
        let busy = state.busy_lifecycle;
        let title = busy.map_or(title, BusyLifecycle::label);

        status_row(ui, p, (title, &detail, dot_color), |ui| {
            // Row runs right to left.
            ui.spacing_mut().item_spacing.x = 8.0;
            let refresh = ui.add_enabled_ui(!state.loading_status, |ui| {
                IconButton::new(Icon::RefreshCw, "Refresh").show(ui, p)
            });
            if refresh.inner.clicked() {
                state.refresh_all(ui.ctx());
            }
            let mut button = |kind, label, action| {
                let button = busy_button(TextButton::new(kind, label), busy == Some(action));
                ui.add_enabled_ui(busy.is_none(), |ui| button.show(ui, p)).inner.clicked()
            };
            let (mut start, mut stop, mut reload, mut restart) = (false, false, false, false);
            if standard {
                ui.label(muted(p, "Manage with paseo daemon"));
            } else if is_running {
                stop = button(ButtonKind::Danger, "Stop", BusyLifecycle::Stop);
                restart = button(ButtonKind::Secondary, "Restart", BusyLifecycle::Restart);
                reload = button(ButtonKind::Secondary, "Reload", BusyLifecycle::Reload);
            } else if is_installed {
                start = button(ButtonKind::Primary, "Start", BusyLifecycle::Start);
            }
            if start {
                state.request_start(ui.ctx());
            } else if stop {
                state.ask_confirm(ConfirmAction::Stop);
            } else if reload {
                state.ask_confirm(ConfirmAction::Reload);
            } else if restart {
                state.ask_confirm(ConfirmAction::Restart);
            }
        });

        show_lifecycle_notice(ui, p, state);

        if let Some(Ok(st)) = &state.status {
            row_rule(ui, p);
            let release = st.tag.as_deref().unwrap_or("Not installed");
            let hexu_version = if st.hexu_version.is_empty() { "Unknown" } else { st.hexu_version.as_str() };
            fact_row(ui, p, "hexu release", release);
            fact_row(ui, p, "hexu version", hexu_version);
            if !st.home.is_empty() {
                fact_row(ui, p, "Daemon home", &st.home);
            }
            if !st.configured_endpoint.is_empty() && st.listen() != Some(st.configured_endpoint.as_str()) {
                fact_row(ui, p, "Configured endpoint", &st.configured_endpoint);
            }
            if let Some(daemon) = st.daemon.as_ref().filter(|d| d.running || d.pid.is_some()) {
                if let Some(uptime) = daemon.uptime_seconds {
                    fact_row(ui, p, "Uptime", &hexu_cli::format_uptime_seconds(uptime));
                }
                if let Some(rss) = daemon.rss_bytes {
                    let mem = match daemon.threads.filter(|&t| t > 0) {
                        Some(threads) => format!("{} ({})", hexu_cli::format_size_bytes(rss), plural(threads as usize, "thread")),
                        None => hexu_cli::format_size_bytes(rss),
                    };
                    fact_row(ui, p, "Daemon memory", &mem);
                }
            }
            let limits = st.daemon.as_ref().and_then(|d| d.limits.as_ref());
            match limits.map(DaemonLimits::facts) {
                Some(facts) if facts.is_empty() => fact_row(ui, p, "Limits", "None"),
                Some(facts) => facts.iter().for_each(|(name, value)| fact_row(ui, p, name, value)),
                None if st.is_running() => fact_row(ui, p, "Limits", "Unavailable"),
                None => fact_row(ui, p, "Limits", "Inactive while stopped"),
            }
            if let Some(group) = limits.and_then(|limits| limits.group.as_deref()).filter(|group| !group.is_empty()) {
                fact_row(ui, p, "Control group", group);
            }
        }
    });
}

fn show_lifecycle_notice(ui: &mut Ui, p: &Palette, state: &mut DaemonControlState) {
    let Some((tone, message)) = state.lifecycle_notice.clone() else {
        return;
    };
    ui.add_space(10.0);
    let icon = match tone {
        Tone::Danger => Icon::CircleAlert,
        Tone::Success => Icon::CircleCheck,
        _ => Icon::Info,
    };
    notice(ui, p, icon, tone, &message);

    let Some(failed) = state.failed_switch.clone() else {
        return;
    };
    let busy = state.busy_lifecycle.is_some();
    let runtimes = state.runtimes.clone();
    let can_restore = failed.previous.is_some_and(|prev| {
        runtimes
            .as_ref()
            .is_some_and(|r| r.info(prev).installed)
    });
    let mut trigger_target: Option<(DaemonRuntime, bool)> = None;
    ui.add_space(8.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
        let retry_label = format!("Retry {}", failed.target.short_label());
        if ui
            .add_enabled_ui(!busy, |ui| {
                TextButton::new(ButtonKind::Primary, &retry_label)
                    .icon(Icon::RefreshCw)
                    .show(ui, p)
            })
            .inner
            .clicked()
        {
            trigger_target = Some((failed.target, failed.stopped_previous));
        }
        if can_restore && let Some(prev) = failed.previous {
            let restore_label = format!("Restore {}", prev.short_label());
            if ui
                .add_enabled_ui(!busy, |ui| {
                    TextButton::new(ButtonKind::Secondary, &restore_label)
                        .icon(Icon::RotateCcw)
                        .show(ui, p)
                })
                .inner
                .clicked()
            {
                trigger_target = Some((prev, failed.stopped_previous));
            }
        }
    });
    if let Some((target, already_stopped)) = trigger_target {
        if already_stopped {
            state.spawn_switch_runtime(ui.ctx(), target);
        } else {
            state.ask_confirm(ConfirmAction::SwitchRuntime { target });
        }
    }
}

fn show_runtime_card(ui: &mut Ui, p: &Palette, state: &mut DaemonControlState) {
    section_heading(
        ui,
        p,
        "Daemon runtime",
        "Switch port 6767 between hexu and Standard Paseo.",
    );
    card(ui, p, |ui| {
        let active = state.effective_active_runtime();
        if active == Some(DaemonRuntime::StandardPaseo) && state.pending_confirm.is_none() {
            notice(ui, p, Icon::Info, Tone::Info, hexu_cli::standard_paseo_notice());
            ui.add_space(12.0);
        }
        if state.loading_runtimes && state.runtimes.is_none() {
            loading_row(ui, p, "Checking installed daemon runtimes");
            return;
        }

        let detected = state.runtimes.clone().unwrap_or_default();
        let busy = state.busy_lifecycle;
        let width = ui.available_width();
        let mut clicked_target: Option<DaemonRuntime> = None;
        let runtimes = [DaemonRuntime::Hexu, DaemonRuntime::StandardPaseo];
        // Both cards have the lines that at least one of them fills.
        let lines = CardLines {
            path: runtimes.iter().any(|runtime| detected.info(*runtime).installed),
            footer: runtimes.iter().any(|runtime| {
                busy == Some(BusyLifecycle::SwitchRuntime(*runtime))
                    || (detected.info(*runtime).installed && active != Some(*runtime))
            }),
        };

        if width >= ui_row(STACK_ROW_WIDTH) {
            let gap = 10.0;
            let tile_w = ((width - gap) * 0.5).floor().max(160.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for runtime in runtimes {
                    let info = detected.info(runtime);
                    let is_active = active == Some(runtime);
                    let is_switching_to = busy == Some(BusyLifecycle::SwitchRuntime(runtime));
                    if runtime_option_card(
                        ui,
                        p,
                        runtime,
                        info,
                        is_active,
                        is_switching_to,
                        busy.is_some(),
                        lines,
                        tile_w,
                    ) && !is_active
                    {
                        clicked_target = Some(runtime);
                    }
                }
            });
        } else {
            let tile_w = width.floor().max(160.0);
            for (index, runtime) in runtimes.into_iter().enumerate() {
                if index > 0 {
                    ui.add_space(10.0);
                }
                let info = detected.info(runtime);
                let is_active = active == Some(runtime);
                let is_switching_to = busy == Some(BusyLifecycle::SwitchRuntime(runtime));
                if runtime_option_card(
                    ui,
                    p,
                    runtime,
                    info,
                    is_active,
                    is_switching_to,
                    busy.is_some(),
                    lines,
                    tile_w,
                ) && !is_active
                {
                    clicked_target = Some(runtime);
                }
            }
        }

        if let Some(target) = clicked_target {
            state.ask_confirm(ConfirmAction::SwitchRuntime { target });
        }

        // When `hexu` is missing, `show_status_card` returns early before rendering `lifecycle_notice`.
        if matches!(state.status, Some(Err(Trouble::Missing))) {
            show_lifecycle_notice(ui, p, state);
        }
    });
}

/// The optional lines of the runtime cards.
#[derive(Clone, Copy)]
struct CardLines {
    path: bool,
    footer: bool,
}

#[allow(clippy::too_many_arguments)]
fn runtime_option_card(
    ui: &mut Ui,
    p: &Palette,
    runtime: DaemonRuntime,
    info: &RuntimeInfo,
    is_active: bool,
    is_switching_to: bool,
    busy: bool,
    lines: CardLines,
    width: f32,
) -> bool {
    let enabled = (info.installed || is_active) && !busy;
    // Only an offer that has to wait looks disabled. The other cards state facts.
    let waits = busy && info.installed && !is_active && !is_switching_to;
    let icon = match runtime {
        DaemonRuntime::Hexu => Icon::Zap,
        DaemonRuntime::StandardPaseo => Icon::Server,
    };
    let (badge_tone, badge_text) = if is_switching_to {
        (Tone::Warning, "Switching")
    } else if is_active {
        (Tone::Success, "Active")
    } else if info.installed {
        (Tone::Neutral, "Installed")
    } else {
        (Tone::Neutral, "Not installed")
    };

    let version_line = if info.installed {
        info.version
            .as_deref()
            .filter(|v| !v.is_empty())
            .map_or_else(|| "Installed".to_owned(), str::to_owned)
    } else {
        match runtime {
            DaemonRuntime::Hexu => "Install the hexu CLI to use the native daemon.".to_owned(),
            DaemonRuntime::StandardPaseo if is_active => "Runs from a folder hexu does not know.".to_owned(),
            DaemonRuntime::StandardPaseo => "Not on PATH or in a usual folder.".to_owned(),
        }
    };
    let path_line = info
        .installed
        .then(|| info.binary.as_deref().map(home_relative))
        .flatten();
    let card_fill = if is_active { p.surface2 } else { p.surface1 };
    let footer_text = if is_switching_to {
        Some((
            format!("Switching to {}", runtime.short_label()),
            p.status_text(p.status_warning, card_fill),
            None,
        ))
    } else if info.installed && !is_active {
        Some((
            format!("Switch to {}", runtime.short_label()),
            p.accent_text(),
            Some(Icon::ArrowRight),
        ))
    } else {
        None
    };

    let pad = 12.0;
    let header_h = ui_row(22.0);
    let version_h = ui_row(18.0);
    let path_h = ui_row(16.0);
    let footer_h = ui_row(18.0);
    let mut total_h = pad + header_h + 6.0 + version_h + pad;
    if lines.path {
        total_h += 2.0 + path_h;
    }
    if lines.footer {
        total_h += 8.0 + footer_h;
    }
    let total_h = total_h.ceil();
    let size = Vec2::new(width.floor(), total_h);

    let opacity = ui.opacity();
    let resp = ui
        .add_enabled_ui(enabled, |ui| {
            if !waits {
                ui.set_opacity(opacity);
            }
            let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
            if resp.gained_focus() {
                resp.scroll_to_me(None);
            }
            let radius = CornerRadius::same(8);
            let fill = if is_active { p.surface2 } else { p.surface1 };
            ui.painter().rect_filled(rect, radius, fill);
            if enabled && !is_active {
                paint_hover(ui, p, resp.id, rect, radius, resp.hovered());
            }
            let stroke = if is_active {
                Stroke::new(2.0, p.accent_text())
            } else if enabled && (resp.hovered() || resp.has_focus()) {
                Stroke::new(1.5, p.border_focus)
            } else {
                Stroke::new(1.0, p.border)
            };
            ui.painter()
                .rect_stroke(rect, radius, stroke, StrokeKind::Inside);
            if enabled {
                paint_focus_ring(ui, p, rect.expand(2.0), &resp);
            }

            let left = rect.left() + pad;
            let right = rect.right() - pad;
            let inner_w = (right - left).max(1.0);
            let header_cy = rect.top() + pad + header_h * 0.5;

            let icon_tint = if is_active {
                p.accent_text()
            } else if info.installed {
                p.foreground
            } else {
                p.foreground_muted
            };
            paint_icon(ui, icon, Pos2::new(left + 8.0, header_cy), 16.0, icon_tint);

            let b_w = badge_width(ui, badge_text);
            let b_h = ui_row(18.0);
            let badge_rect = Rect::from_min_size(
                Pos2::new((right - b_w).round(), (header_cy - b_h * 0.5).round()),
                Vec2::new(b_w, b_h),
            );
            paint_inline_badge(ui, p, badge_rect, badge_tone, badge_text);

            let title_x = left + 22.0;
            let title_max_w = (badge_rect.left() - title_x - 8.0).max(1.0);
            let title_color = if info.installed || is_active {
                p.foreground
            } else {
                p.foreground_muted
            };
            paint_truncated_text(
                ui.painter(),
                title_x,
                header_cy,
                title_max_w,
                runtime.label(),
                ui_font(Weight::Medium, 13.0),
                title_color,
            );

            let version_cy = rect.top() + pad + header_h + 6.0 + version_h * 0.5;
            paint_truncated_text(
                ui.painter(),
                left,
                version_cy,
                inner_w,
                &version_line,
                ui_font(Weight::Regular, 12.0),
                if info.installed {
                    p.foreground
                } else {
                    p.foreground_muted
                },
            );

            let mut path_elided = false;
            if let Some(path) = &path_line {
                let path_cy = rect.top() + pad + header_h + 6.0 + version_h + 2.0 + path_h * 0.5;
                let galley = truncated_galley(ui.painter(), path, ui_mono(11.0), p.foreground_muted, inner_w);
                path_elided = galley.elided;
                let top = super::row_galley_top(ui.painter(), path_cy, &galley);
                ui.painter().galley(Pos2::new(left, top), galley, p.foreground_muted);
            }

            if let Some((footer, color, footer_icon)) = &footer_text {
                let footer_cy = rect.bottom() - pad - footer_h * 0.5;
                let text_x = if let Some(ic) = footer_icon {
                    paint_icon(ui, *ic, Pos2::new(left + 6.0, footer_cy), 13.0, *color);
                    left + 18.0
                } else {
                    left
                };
                paint_truncated_text(
                    ui.painter(),
                    text_x,
                    footer_cy,
                    (right - text_x).max(1.0),
                    footer,
                    ui_font(Weight::Medium, 12.0),
                    *color,
                );
            }

            let accessible_name = format!("{}, {badge_text}", runtime.label());
            resp.widget_info(|| {
                egui::WidgetInfo::selected(
                    egui::Role::RadioButton,
                    ui.is_enabled(),
                    is_active,
                    accessible_name.clone(),
                )
            });
            if path_elided && let Some(path) = path_line.as_deref() {
                tooltip(resp, p, path, None)
            } else {
                resp
            }
        })
        .inner;

    enabled && resp.clicked()
}

fn paint_inline_badge(ui: &Ui, p: &Palette, rect: Rect, tone: Tone, text: &str) {
    let fill = tone.badge_fill(p);
    let color = p.status_text(tone.color(p), p.surface1.blend(fill));
    if p.win2k {
        let fill = if tone == Tone::Neutral {
            crate::win2k::FACE
        } else {
            crate::win2k::WINDOW.blend(fill)
        };
        let frame = Stroke::new(1.0, crate::win2k::SHADOW);
        ui.painter()
            .rect(rect, CornerRadius::ZERO, fill, frame, StrokeKind::Inside);
    } else if let Some(g) = p.glass
        && g.kind == crate::theme::GlassKind::LiquidGlass
    {
        let r = (rect.height() * 0.5).round() as u8;
        ui.painter().rect(
            rect,
            CornerRadius::same(r),
            fill,
            Stroke::new(1.0, g.bevel_outer),
            StrokeKind::Inside,
        );
        crate::ui::glass::paint_top_specular_rim(
            ui.painter(),
            rect,
            f32::from(r),
            g.rim_top.gamma_multiply(0.70),
        );
    } else {
        let radius = if p.macos9 || p.nextstep {
            CornerRadius::ZERO
        } else if p.winxp {
            CornerRadius::same(3)
        } else {
            CornerRadius::same(5)
        };
        ui.painter().rect_filled(rect, radius, fill);
        if let Some(g) = p.glass {
            crate::ui::glass::paint_top_specular_rim(
                ui.painter(),
                rect,
                5.0,
                g.rim_top.gamma_multiply(0.55),
            );
        }
    }
    paint_cached_text(
        ui.painter(),
        rect.center(),
        Align2::CENTER_CENTER,
        text,
        ui_font(Weight::Medium, 11.0),
        color,
    );
}

fn show_config_card(ui: &mut Ui, p: &Palette, state: &mut DaemonControlState) {
    let heading = "Resource limits and hexu config";
    if super::search::targeting(ui, heading) {
        state.show_more_config = true;
    }
    section_heading(
        ui,
        p,
        heading,
        "Restart a daemon started by hexu to apply Linux limits. Mount changes require a full stop and start, which closes terminals.",
    );
    card(ui, p, |ui| {
        if state.loading_config && state.config.is_none() {
            loading_row(ui, p, "Loading hexu configuration");
            return;
        }
        let list = match &state.config {
            None => {
                ui.label(muted(p, "Configuration has not been loaded yet."));
                return;
            }
            Some(Err(trouble)) => {
                notice(ui, p, Icon::CircleAlert, Tone::Danger, trouble.display_message());
                return;
            }
            Some(Ok(list)) => Arc::clone(list),
        };

        if let Some(note) = &state.config_notice {
            notice(ui, p, Icon::CircleCheck, Tone::Success, note);
            ui.add_space(10.0);
        }

        let primary_count = list.items.iter().filter(|s| s.is_primary_limit()).count();
        let more_count = list.items.len() - primary_count;

        let mut shown_primary = 0usize;
        for setting in list.items.iter().filter(|s| s.is_primary_limit()) {
            if shown_primary > 0 {
                row_rule(ui, p);
            }
            shown_primary += 1;
            show_config_row(ui, p, state, setting);
        }

        if more_count > 0 {
            if primary_count > 0 {
                row_rule(ui, p);
            }
            fold_row(ui, p, "Mounts and daemon settings", &mut state.show_more_config, |ui| {
                ui.label(muted(p, &more_count.to_string()));
            });
            if state.show_more_config {
                for setting in list.items.iter().filter(|s| !s.is_primary_limit()) {
                    row_rule(ui, p);
                    show_config_row(ui, p, state, setting);
                }
            }
        }
    });
}

/// The words for a setting of `hexu config`.
fn setting_title(name: &str) -> String {
    let title = match name {
        "ugit" => "Use ugit",
        "worktrees-root" => "Worktree directory",
        "cpu" => "CPU",
        "workspace-cpu" => "Workspace CPU",
        "tmp-mount" => "Mount for /tmp",
        "var-tmp-mount" => "Mount for /var/tmp",
        "cache-mount" => "Mount for ~/.cache",
        "scratch-mount" => "Mount for ~/.scratch",
        "npm-mount" => "Mount for ~/.npm",
        _ => return capitalized(&name.replace('-', " ")),
    };
    title.to_owned()
}

fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ConfigMode {
    Value(&'static str),
    Percent,
    Custom,
}

type ConfigChoice = (ConfigMode, &'static str);

fn config_choices(setting: &ConfigSetting) -> &'static [ConfigChoice] {
    use ConfigMode::{Custom, Percent, Value};
    const UNLIMITED: ConfigChoice = (Value("none"), "Unlimited");
    match setting.name.as_str() {
        "memory" | "workspace-memory" => &[UNLIMITED, (Percent, "Percent"), (Custom, "Custom size")],
        "cpu" | "workspace-cpu" => &[UNLIMITED, (Percent, "Percent"), (Custom, "Custom cores")],
        "swap" | "workspace-swap" => &[
            UNLIMITED, (Value("0"), "Off"), (Percent, "Percent"), (Custom, "Custom size"),
        ],
        "tasks" | "workspace-tasks" => &[
            UNLIMITED, (Value("512"), "512"), (Value("1024"), "1024"),
            (Value("2048"), "2048"), (Value("4096"), "4096"), (Value("8192"), "8192"),
            (Value("16384"), "16384"), (Value("32768"), "32768"), (Custom, "Custom"),
        ],
        "sandbox" => &[
            (Value("auto"), "Auto"), (Value("systemd"), "systemd"), (Value("cgroup"), "cgroup"),
            (Value("ulimit"), "ulimit"), (Value("none"), "None"),
        ],
        "workspace-sandbox" => &[
            (Value("none"), "None"), (Value("auto"), "Auto"), (Value("cgroup"), "cgroup"),
            (Value("systemd"), "systemd"), (Value("job"), "job"),
            (Value("process-group"), "process-group"),
        ],
        "ugit" => &[(Value("auto"), "Auto"), (Value("true"), "On"), (Value("false"), "Off")],
        "worktrees-root" => &[(Value("auto"), "Auto"), (Custom, "Custom path")],
        _ if setting.is_mount() => &[
            (Value("none"), "None"), (Value("tmpfs"), "tmpfs"), (Custom, "Custom path"),
        ],
        _ => &[],
    }
}

fn percent(value: &str) -> Option<u8> {
    let digits = value.strip_suffix('%')?;
    let n = digits.parse::<u8>().ok()?;
    (!digits.starts_with(['0', '+']) && (1..=100).contains(&n)).then_some(n)
}

fn starting_percent(setting: &ConfigSetting) -> &str {
    if percent(&setting.value).is_some() {
        &setting.value
    } else if percent(&setting.default).is_some() {
        &setting.default
    } else {
        "50%"
    }
}

fn config_mode(choices: &[ConfigChoice], value: &str) -> ConfigMode {
    choices.iter().find_map(|&(mode, _)| match mode {
        ConfigMode::Value(v) if v == value => Some(mode),
        ConfigMode::Percent if percent(value).is_some() => Some(mode),
        _ => None,
    }).unwrap_or(ConfigMode::Custom)
}

fn config_picker(
    ui: &mut Ui,
    p: &Palette,
    setting: &ConfigSetting,
    choices: &[ConfigChoice],
    current: ConfigMode,
    title: &str,
) -> Option<ConfigMode> {
    if setting.name == "ugit" {
        return segmented_control(ui, p, choices, current);
    }
    if choices.is_empty() {
        return None;
    }
    let label = choices.iter().find(|c| c.0 == current).map_or(setting.value.as_str(), |c| c.1);
    let style = SelectStyle {
        width: Some(ui_row(140.0).min(ui.available_width())),
        menu_width: ui_row(184.0),
        tooltip: title,
        ..Default::default()
    };
    let mut picked = None;
    select(ui, p, ("hexu_mode", &setting.name), label, style, |ui| {
        for &(mode, label) in choices {
            let selected = mode == current;
            let detail = match mode {
                ConfigMode::Percent => starting_percent(setting),
                ConfigMode::Value("none") if label == "Unlimited" => "none",
                ConfigMode::Value("0") => "0",
                _ => "",
            };
            let row = MenuRow { label, detail, selected, ..Default::default() };
            if menu_row(ui, p, row).clicked() && !selected {
                picked = Some(mode);
            }
        }
    });
    picked
}

fn percent_slider(ui: &mut Ui, p: &Palette, title: &str, saved: u8) -> Option<String> {
    let id = ui.make_persistent_id(("hexu_percent", title));
    let mut value = ui.data_mut(|data| data.remove_temp::<f32>(id)).unwrap_or(f32::from(saved));
    let before = value;
    let response = slider(ui, p, &mut value, 1.0..=100.0, 1.0, title);
    let text = format!("{value}%");
    let (readout, _) = ui.allocate_exact_size(Vec2::new(ui_row(44.0), ui_row(24.0)), Sense::hover());
    paint_cached_text(ui.painter(), readout.left_center(), Align2::LEFT_CENTER, &text, ui_font(Weight::Medium, 13.0), p.foreground);
    if response.is_pointer_button_down_on() {
        ui.data_mut(|data| data.insert_temp(id, value));
        return None;
    }
    let commit = response.drag_stopped() || response.clicked() || before != value;
    (commit && value != f32::from(saved)).then_some(text)
}

fn custom_config_field(
    ui: &mut Ui,
    p: &Palette,
    setting: &ConfigSetting,
    drafts: &mut HashMap<String, String>,
    saved: ConfigMode,
) -> Option<String> {
    let mut draft = drafts.get(&setting.name).unwrap_or(&setting.value).clone();
    let changed = |text: &str| !text.trim().is_empty() && text != setting.value && text.trim() != setting.value;
    let hint = match setting.name.as_str() {
        "memory" | "swap" | "workspace-memory" | "workspace-swap" => "16G",
        "cpu" | "workspace-cpu" => "2.5",
        "tasks" | "workspace-tasks" => "4096",
        "worktrees-root" => "Directory",
        _ if setting.is_mount() => "/mnt/tmp",
        _ => &setting.default,
    };
    let apply_button = TextButton::new(ButtonKind::Primary, "Apply").enabled(changed(&draft));
    let field_w = ui_row(200.0).min((ui.available_width() - apply_button.width(ui) - 8.0).max(80.0));
    let field = text_field(
        ui, p, ("hexu_cfg", &setting.name), &mut draft, hint,
        field_w,
        FieldStyle { mono: true, ..Default::default() },
    );
    field.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::TextInput, ui.is_enabled(), setting_title(&setting.name))
    });
    let apply = apply_button.show(ui, p);
    let commit = ((apply.clicked() || is_entered(ui, &field)) && changed(&draft))
        .then(|| draft.trim().to_owned());
    if field.changed() {
        if saved == ConfigMode::Custom && draft == setting.value {
            drafts.remove(&setting.name);
        } else {
            drafts.insert(setting.name.clone(), draft);
        }
    }
    commit
}

fn show_config_row(ui: &mut Ui, p: &Palette, state: &mut DaemonControlState, setting: &ConfigSetting) {
    if setting.name == shadows::KEY {
        shadows::show(ui, p, state, setting);
        return;
    }
    let name = &setting.name;
    let choices = config_choices(setting);
    let saved = config_mode(choices, &setting.value);
    let editing = state.config_drafts.contains_key(name);
    let mode = if editing { ConfigMode::Custom } else { saved };
    let title = setting_title(name);
    let mut detail = capitalized(&setting.description);
    if !detail.is_empty() {
        if !detail.ends_with('.') {
            detail.push('.');
        }
        detail.push(' ');
    }
    detail.push_str(&format!("Default: {}", setting.default));
    let mut reset = false;
    let mut picked = None;
    let mut commit = None;
    let enabled = !state.loading_config && !state.saving_config;
    ui.add_enabled_ui(enabled, |ui| {
        setting_row(ui, p, &title, &detail, |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            reset = ui.add_enabled_ui(!setting.is_default() || editing, |ui| {
                IconButton::new(Icon::Undo2, &format!("Reset {title} to default")).show(ui, p)
            }).inner.clicked();
            picked = config_picker(ui, p, setting, choices, mode, &title);
        });
        if matches!(mode, ConfigMode::Value(_)) {
            return;
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.set_min_height(ui_row(24.0));
            ui.spacing_mut().item_spacing.x = 8.0;
            commit = if mode == ConfigMode::Percent {
                percent_slider(ui, p, &title, percent(&setting.value).unwrap_or(50))
            } else {
                custom_config_field(ui, p, setting, &mut state.config_drafts, saved)
            };
        });
    });
    if reset && setting.is_default() {
        state.config_drafts.remove(name);
        state.config_errors.remove(name);
    } else if reset {
        state.apply_config(ui.ctx(), name.clone(), None);
    } else if picked == Some(ConfigMode::Custom) {
        state.config_drafts.insert(name.clone(), String::new());
    } else {
        let value = match picked {
            Some(ConfigMode::Value(v)) => Some(v.to_owned()),
            Some(ConfigMode::Percent) => Some(starting_percent(setting).to_owned()),
            _ => commit,
        };
        if let Some(value) = value {
            if value == setting.value {
                state.config_drafts.remove(name);
                state.config_errors.remove(name);
            } else {
                state.apply_config(ui.ctx(), name.clone(), Some(value));
            }
        }
    }
    if name == "ugit" {
        super::show_ugit_warning(
            ui, p, state.find_setting_mut(name).is_some_and(|setting| setting.value == "true"),
        );
    }
    if let Some(err) = state.config_errors.get(name) {
        ui.add_space(6.0);
        notice(ui, p, Icon::CircleAlert, Tone::Danger, err);
    }
}

/// The migration audit: `hexu migrate --dry-run`, and `hexu migrate --fix --yes` once confirmed.
fn show_migration(ui: &mut Ui, p: &Palette, state: &mut DaemonControlState) {
    section_heading(ui, p, "Migration check", "Find what is left of other installations.");
    card(ui, p, |ui| {
        let (title, detail, color) = match &state.migrate {
            None => (
                "Migration check".to_owned(),
                "Look for other installations, PATH entries and services that get in the way. Changes nothing."
                    .to_owned(),
                None,
            ),
            Some(Err(trouble)) => (
                "Migration check failed".to_owned(),
                trouble.display_message().to_owned(),
                Some(p.dot_danger),
            ),
            Some(Ok(report)) => {
                let c = &report.counts;
                let summary = format!(
                    "{} · {} · {} · {} fixable",
                    plural(c.blockers, "blocker"),
                    plural(c.warnings, "warning"),
                    plural(c.info, "info item"),
                    c.fixable
                );
                let tone_color = if c.blockers > 0 {
                    p.dot_danger
                } else if c.warnings > 0 {
                    p.dot_warning
                } else {
                    p.dot_success
                };
                ("Migration check".to_owned(), summary, Some(tone_color))
            }
        };

        let mut ask_migrate_fix = None;
        result_row(ui, p, (&title, &detail, color), |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let btn = busy_button(
                TextButton::new(ButtonKind::Secondary, "Run migration check").icon(Icon::ShieldCheck),
                state.loading_migrate,
            );
            if ui
                .add_enabled_ui(!state.loading_migrate, |ui| btn.show(ui, p))
                .inner
                .clicked()
            {
                state.run_migrate_check(ui.ctx());
            }
            if let Some(Ok(report)) = &state.migrate {
                let safe_actions = report.safe_fix_actions();
                if !safe_actions.is_empty() {
                    let fix_btn = busy_button(
                        TextButton::new(ButtonKind::Secondary, "Apply safe fixes").icon(Icon::Wrench),
                        state.busy_lifecycle == Some(BusyLifecycle::MigrateFix),
                    );
                    if ui
                        .add_enabled_ui(state.busy_lifecycle.is_none(), |ui| fix_btn.show(ui, p))
                        .inner
                        .clicked()
                    {
                        ask_migrate_fix = Some(ConfirmAction::MigrateFix {
                            fixable_count: safe_actions.len(),
                            summaries: safe_actions
                                .iter()
                                .take(5)
                                .map(|a| a.summary.clone())
                                .collect(),
                        });
                    }
                }
            }
        });
        if let Some(confirm) = ask_migrate_fix {
            state.ask_confirm(confirm);
        }

        if let Some(Ok(report)) = &state.migrate {
            if report.findings.is_empty() && report.applied.is_empty() {
                row_rule(ui, p);
                ui.label(muted(p, "No migration conflicts found."));
            }
            for finding in &report.findings {
                row_rule(ui, p);
                let (tone, sev_label) = match finding.severity.as_str() {
                    "blocker" => (Tone::Danger, "Blocker"),
                    "warning" => (Tone::Warning, "Warning"),
                    _ => (Tone::Neutral, "Info"),
                };
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(8.0, 4.0);
                    badge(ui, p, tone, sev_label);
                    ui.label(
                        RichText::new(&finding.summary)
                            .font(ui_font(Weight::Medium, 13.0))
                            .color(p.foreground),
                    );
                });
                if !finding.detail.is_empty() {
                    ui.add_space(4.0);
                    ui.label(muted(p, &finding.detail));
                }
                if let Some(cmd) = finding.manual_command.as_deref().filter(|c| !c.is_empty()) {
                    ui.add_space(6.0);
                    command_box(ui, p, cmd);
                    ui.add_space(4.0);
                }
            }
            for outcome in &report.applied {
                row_rule(ui, p);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(8.0, 4.0);
                    badge(ui, p, Tone::Success, "Applied");
                    ui.label(
                        RichText::new(&outcome.summary)
                            .font(ui_font(Weight::Regular, 13.0))
                            .color(p.foreground),
                    );
                });
            }
            for (outcome, reason) in report.skipped.iter().filter_map(|o| Some((o, o.failure()?))) {
                row_rule(ui, p);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(8.0, 4.0);
                    badge(ui, p, Tone::Danger, "Failed");
                    ui.label(
                        RichText::new(&outcome.summary)
                            .font(ui_font(Weight::Regular, 13.0))
                            .color(p.foreground),
                    );
                });
                ui.add_space(4.0);
                ui.label(muted(p, reason));
            }
        }
    });
}

fn show_logs_and_releases(ui: &mut Ui, p: &Palette, state: &mut DaemonControlState, active: &mut SettingsSection) {
    section_heading(
        ui,
        p,
        "Logs",
        "What the daemon wrote, and whether it is healthy.",
    );

    // 1. Daemon logs (`hexu logs`)
    card(ui, p, |ui| {
        let log_detail = match &state.logs {
            Some(Ok(logs)) if !logs.path.is_empty() => logs.path.clone(),
            _ => "Recent lines from the local daemon log file.".to_owned(),
        };
        setting_row(ui, p, "Daemon logs", &log_detail, |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let toggle_label = if state.logs_open { "Hide" } else { "Show logs" };
            let toggle_icon = if state.logs_open {
                Icon::ChevronDown
            } else {
                Icon::ChevronRight
            };
            if TextButton::new(ButtonKind::Secondary, toggle_label)
                .icon(toggle_icon)
                .show(ui, p)
                .clicked()
            {
                state.logs_open = !state.logs_open;
                if state.logs_open && state.logs.is_none() {
                    state.refresh_logs(ui.ctx());
                }
            }
            if state.logs_open {
                let refresh_btn = busy_button(
                    TextButton::new(ButtonKind::Secondary, "Refresh").icon(Icon::RefreshCw),
                    state.loading_logs,
                );
                if ui
                    .add_enabled_ui(!state.loading_logs, |ui| refresh_btn.show(ui, p))
                    .inner
                    .clicked()
                {
                    state.refresh_logs(ui.ctx());
                }
            }
        });

        if state.logs_open {
            row_rule(ui, p);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
                ui.set_min_height(ui_row(CONTROL_HEIGHT));
                ui.label(muted(p, "Lines"));
                if let Some(next_lines) = segmented_control(ui, p, LOG_LINE_CHOICES, state.log_lines) {
                    state.log_lines = next_lines;
                    state.refresh_logs(ui.ctx());
                }
                if let Some(Ok(logs)) = &state.logs
                    && !logs.text.is_empty()
                {
                    copy_button(ui, p, "Copy daemon logs", &logs.text);
                }
            });
            ui.add_space(8.0);
            if state.loading_logs && state.logs.is_none() {
                loading_row(ui, p, "Reading daemon logs");
            } else {
                match &state.logs {
                    None => {
                        ui.label(muted(p, "Click Refresh to load daemon logs."));
                    }
                    Some(Err(trouble)) => {
                        notice(ui, p, Icon::CircleAlert, Tone::Danger, trouble.display_message());
                    }
                    Some(Ok(logs)) if logs.text.trim().is_empty() => {
                        ui.label(muted(p, "The daemon log is empty."));
                    }
                    Some(Ok(logs)) => {
                        let key = (logs.text.len(), logs.text.as_ptr() as usize);
                        if state.log_lines_key != key {
                            state.log_line_ranges.clear();
                            let base = logs.text.as_ptr() as usize;
                            for line in logs.text.lines() {
                                let start = line.as_ptr() as usize - base;
                                state.log_line_ranges.push((start, start + line.len()));
                            }
                            state.log_lines_key = key;
                        }
                        let font = ui_mono(11.5);
                        let row_h = ui.fonts_mut(|f| f.row_height(&font)).max(ui_row(15.0));
                        let total = state.log_line_ranges.len();
                        let text = logs.text.as_str();
                        let ranges = &state.log_line_ranges;
                        let log_radius = if p.win2k || p.macos9 || p.nextstep {
                            0
                        } else if p.winxp {
                            4
                        } else {
                            6
                        };
                        egui::Frame::new()
                            .fill(field_fill(p))
                            .stroke(Stroke::new(1.0, p.border))
                            .corner_radius(log_radius)
                            .inner_margin(egui::Margin::same(1))
                            .show(ui, |ui| {
                                egui::Frame::new().inner_margin(egui::Margin::same(9)).show(ui, |ui| {
                                    egui::ScrollArea::both()
                                        .id_salt("hexu_daemon_logs_scroll")
                                        .max_height(ui_row(240.0))
                                        .auto_shrink([false, true])
                                        .stick_to_bottom(true)
                                        .show_rows(ui, row_h, total, |ui, visible| {
                                            ui.spacing_mut().item_spacing.y = 0.0;
                                            for &(start, end) in &ranges[visible] {
                                                let line = &text[start..end];
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(line)
                                                            .font(font.clone())
                                                            .color(p.foreground),
                                                    )
                                                    .extend()
                                                    .selectable(true),
                                                );
                                            }
                                        });
                                });
                            });
                    }
                }
            }
        }
    });

    ui.add_space(12.0);

    card(ui, p, |ui| {
        setting_row(ui, p, "Health check", "Doctor checks the installation, the port and the daemon.", |ui| {
            let button = TextButton::new(ButtonKind::Secondary, "Open Doctor").icon(Icon::Activity);
            if button.show(ui, p).clicked() {
                super::go_to(active, SettingsSection::Doctor);
            }
        });
    });

    section_gap(ui);
    section_heading(ui, p, "Installed releases", "Review local versions and roll back to a previous release.");
    card(ui, p, |ui| {
        let mut ask_rollback = None;
        let detail = match &state.releases {
            None => "Local releases that hexu keeps.".to_owned(),
            Some(Err(trouble)) => trouble.display_message().to_owned(),
            Some(Ok(list)) if list.items.is_empty() => "hexu keeps no releases.".to_owned(),
            Some(Ok(list)) => format!("{} kept", plural(list.items.len(), "release")),
        };
        setting_row(ui, p, "Release history", &detail, |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if let Some(Ok(list)) = &state.releases
                && let Some(target) = list.rollback_target()
            {
                let rb_btn = busy_button(
                    TextButton::new(ButtonKind::Danger, "Roll back").icon(Icon::Undo2),
                    state.busy_lifecycle == Some(BusyLifecycle::Rollback),
                );
                if ui
                    .add_enabled_ui(state.busy_lifecycle.is_none(), |ui| rb_btn.show(ui, p))
                    .inner
                    .clicked()
                {
                    ask_rollback = Some(ConfirmAction::Rollback {
                        target_label: target.display_label().to_owned(),
                        target_arg: None,
                    });
                }
            }
            let refresh_btn = busy_button(
                TextButton::new(ButtonKind::Secondary, "Refresh").icon(Icon::RefreshCw),
                state.loading_releases,
            );
            if ui
                .add_enabled_ui(!state.loading_releases, |ui| refresh_btn.show(ui, p))
                .inner
                .clicked()
            {
                state.refresh_releases(ui.ctx());
            }
        });
        if let Some(confirm) = ask_rollback {
            state.ask_confirm(confirm);
        }

        if let Some(Ok(list)) = &state.releases {
            let wide = ui.available_width() >= ui_row(STACK_ROW_WIDTH);
            let row_h = ui_row(36.0);
            for release in &list.items {
                row_rule(ui, p);
                if wide {
                    let probe = Rect::from_min_size(ui.cursor().min, Vec2::new(ui.available_width(), row_h));
                    if !ui.is_rect_visible(probe.expand(6.0)) {
                        ui.allocate_exact_size(Vec2::new(ui.available_width(), row_h), Sense::hover());
                        continue;
                    }
                }
                let label = release.display_label();
                let subtitle = match release.tag.as_deref() {
                    None => "Local build",
                    Some(tag) if tag == release.directory => "",
                    Some(_) => release.directory.as_str(),
                };
                setting_row(ui, p, label, subtitle, |ui| {
                    if release.active {
                        badge(ui, p, Tone::Success, "Active");
                    } else if release.rollback {
                        badge(ui, p, Tone::Neutral, "Rollback target");
                    }
                });
            }
        }
    });
}

/// A row for a check, with a dot once it has a result.
fn result_row(
    ui: &mut Ui,
    p: &Palette,
    (title, detail, dot): (&str, &str, Option<Color32>),
    control: impl FnOnce(&mut Ui),
) {
    match dot {
        Some(dot) => status_row(ui, p, (title, detail, dot), control),
        None => setting_row(ui, p, title, detail, control),
    }
}

fn show_confirm_dialog(
    ui: &Ui,
    p: &Palette,
    state: &mut DaemonControlState,
    local_agents: LocalAgents,
) {
    let Some(action) = state.pending_confirm.clone() else {
        return;
    };
    let (id, title, confirm_btn): (&'static str, String, TextButton<'static>) = match &action {
        ConfirmAction::Stop => (
            "hexu_confirm_stop",
            "Stop the local daemon?".to_owned(),
            TextButton::new(ButtonKind::Danger, "Stop daemon"),
        ),
        ConfirmAction::Reload => (
            "hexu_confirm_reload",
            "Reload the local daemon?".to_owned(),
            TextButton::new(local_agents.restart_button(), "Reload daemon"),
        ),
        ConfirmAction::Restart => (
            "hexu_confirm_restart",
            "Restart the local daemon?".to_owned(),
            TextButton::new(local_agents.restart_button(), "Restart daemon"),
        ),
        ConfirmAction::Rollback { target_label, .. } => (
            "hexu_confirm_rollback",
            format!("Roll back to {target_label}?"),
            TextButton::new(ButtonKind::Danger, "Roll back"),
        ),
        ConfirmAction::MigrateFix { .. } => (
            "hexu_confirm_migrate_fix",
            "Apply safe fixes?".to_owned(),
            TextButton::new(ButtonKind::Primary, "Apply fixes"),
        ),
        ConfirmAction::SwitchRuntime { target } => (
            "hexu_confirm_switch_runtime",
            format!("Switch daemon to {}?", target.label()),
            TextButton::new(
                if local_agents.working > 0 {
                    ButtonKind::Danger
                } else {
                    ButtonKind::Primary
                },
                match target {
                    DaemonRuntime::Hexu => "Switch to hexu",
                    DaemonRuntime::StandardPaseo => "Switch to Standard Paseo",
                },
            ),
        ),
    };

    let answer = confirm_dialog(
        ui.ctx(),
        p,
        id,
        440.0,
        &title,
        |ui| match &action {
            ConfirmAction::Stop => {
                ui.add(
                    egui::Label::new(muted(
                        p,
                        "Stopping the local daemon ends all running agents and terminals hosted on this computer.",
                    ))
                    .wrap(),
                );
                LocalAgents { survive_restart: false, ..local_agents }.show_notice(ui, p);
            }
            ConfirmAction::Reload => {
                let text = format!(
                    "Reloading switches to the active release. {} Changed resource limits need a restart.",
                    local_agents.fate(),
                );
                ui.add(egui::Label::new(muted(p, text)).wrap());
                local_agents.show_notice(ui, p);
            }
            ConfirmAction::Restart => {
                let text = format!(
                    "Restarting switches to the active release and applies saved resource limits. {}",
                    local_agents.fate(),
                );
                ui.add(egui::Label::new(muted(p, text)).wrap());
                local_agents.show_notice(ui, p);
            }
            ConfirmAction::Rollback { target_label, .. } => {
                ui.add(
                    egui::Label::new(muted(
                        p,
                        format!(
                            "Switches the installed release to {target_label} via hexu rollback. A running daemon keeps its current version until you restart it."
                        ),
                    ))
                    .wrap(),
                );
            }
            ConfirmAction::MigrateFix {
                fixable_count,
                summaries,
            } => {
                ui.add(
                    egui::Label::new(muted(
                        p,
                        format!(
                            "hexu makes {}. A running daemon is not restarted.",
                            plural(*fixable_count, "reversible fix")
                        ),
                    ))
                    .wrap(),
                );
                for summary in summaries {
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(format!("• {summary}"))
                            .font(ui_font(Weight::Regular, 12.0))
                            .color(p.foreground),
                    );
                }
                if *fixable_count > summaries.len() {
                    ui.add_space(4.0);
                    ui.label(muted(p, format!("… and {} more", fixable_count - summaries.len())));
                }
            }
            ConfirmAction::SwitchRuntime { target } => {
                let text = match target {
                    DaemonRuntime::Hexu => {
                        "Stops the running Standard Paseo daemon and starts hexu on port 6767. Your projects, conversations, and settings stay in ~/.paseo."
                    }
                    DaemonRuntime::StandardPaseo => {
                        "Stops the running hexu daemon and starts Standard Paseo on port 6767. Your projects, conversations, and settings stay in ~/.paseo."
                    }
                };
                ui.add(egui::Label::new(muted(p, text)).wrap());
                if *target == DaemonRuntime::StandardPaseo {
                    ui.add_space(8.0);
                    notice(ui, p, Icon::TriangleAlert, Tone::Warning, hexu_cli::standard_paseo_notice());
                }
                LocalAgents {
                    survive_restart: false,
                    ..local_agents
                }
                .show_notice(ui, p);
            }
        },
        confirm_btn,
    );

    if let Some(confirmed) = answer {
        state.pending_confirm = None;
        if confirmed {
            match action {
                ConfirmAction::Stop => state.spawn_lifecycle(ui.ctx(), BusyLifecycle::Stop),
                ConfirmAction::Reload => state.spawn_lifecycle(ui.ctx(), BusyLifecycle::Reload),
                ConfirmAction::Restart => state.spawn_lifecycle(ui.ctx(), BusyLifecycle::Restart),
                ConfirmAction::Rollback {
                    target_label,
                    target_arg,
                } => state.spawn_rollback(ui.ctx(), target_label, target_arg),
                ConfirmAction::MigrateFix { .. } => state.spawn_migrate_fix(ui.ctx()),
                ConfirmAction::SwitchRuntime { target } => {
                    state.spawn_switch_runtime(ui.ctx(), target)
                }
            }
        }
    }
}

fn is_entered(ui: &Ui, field: &egui::Response) -> bool {
    field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::theme::ThemeKind;
    use crate::hexu_cli::{ConfigSetting, ReleaseEntry};
    use egui::{Event, PointerButton, RawInput, Rect};

    const AT_WORK: LocalAgents = LocalAgents { working: 1, survive_restart: true };

    pub(in crate::ui::settings) fn seeded_state(running: bool) -> DaemonControlState {
        let mut state = DaemonControlState::default();
        state.initialized = true;
        state.status = Some(Ok(StatusReport {
            home: "/home/me/.paseo".into(),
            configured_endpoint: "127.0.0.1:6767".into(),
            hexu_version: "0.2.0".into(),
            tag: Some("v0.23.0-hexu-2".into()),
            path: Some("/opt/hexu/current".into()),
            link: "/home/me/.local/bin/hexud".into(),
            link_target: Some("/opt/hexu/current/hexud".into()),
            hexu_ui: None,
            daemon: Some(DaemonStatus {
                running,
                pid: running.then_some(4242),
                listen: running.then(|| "127.0.0.1:6767".into()),
                status: Some(if running { "healthy" } else { "stopped" }.into()),
                uptime_seconds: running.then_some(13_330),
                rss_bytes: running.then_some(152_043_520),
                threads: running.then_some(12),
                limits: running.then(|| DaemonLimits {
                    group: Some("hexu-4242".into()),
                    memory_bytes: Some(16 * 1024 * 1024 * 1024),
                    memory_used_bytes: Some(256 * 1024 * 1024),
                    cpu_cores: Some(4.0),
                    ..Default::default()
                }),
                ..Default::default()
            }),
        }));
        state.config = Some(Ok(Arc::new(ConfigList {
            items: vec![
                ConfigSetting {
                    name: "memory".into(),
                    value: "80%".into(),
                    default: "80%".into(),
                    description: "total memory for the daemon".into(),
                },
                ConfigSetting {
                    name: "cpu".into(),
                    value: "95%".into(),
                    default: "95%".into(),
                    description: "total CPU cores".into(),
                },
            ],
            path: Some("/tmp/config.json".into()),
        })));
        state.releases = Some(Ok(ReleasesList {
            items: vec![
                ReleaseEntry {
                    directory: "paseo-0.23.0-porffor-linux-x64".into(),
                    tag: Some("v0.23.0-hexu-2".into()),
                    active: true,
                    rollback: false,
                },
                ReleaseEntry {
                    directory: "paseo-0.22.4-porffor-linux-x64".into(),
                    tag: Some("v0.22.4-hexu-1".into()),
                    active: false,
                    rollback: true,
                },
            ],
        }));
        state
    }

    fn run_frame(
        ctx: &egui::Context,
        width: f32,
        events: Vec<Event>,
        state: &mut DaemonControlState,
        local_agents: LocalAgents,
    ) -> egui::FullOutput {
        let p = Palette::for_theme(ThemeKind::PaseoDark);
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 900.0))),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    let mut section = SettingsSection::LocalDaemon;
                    show(ui, &p, state, &mut Default::default(), local_agents, SettingsLevel::Expert, &mut section);
                });
            });
        });
        out.textures_delta.clear();
        out
    }

    fn button_center(output: &egui::FullOutput, label: &str) -> Option<Pos2> {
        let update = output.platform_output.accesskit_update.as_ref()?;
        update.nodes.iter().find_map(|(_, node)| {
            if node.role() == egui::accesskit::Role::Button && node.label() == Some(label) {
                let bounds = node.bounds()?;
                Some(Pos2::new(
                    ((bounds.x0 + bounds.x1) * 0.5) as f32,
                    ((bounds.y0 + bounds.y1) * 0.5) as f32,
                ))
            } else {
                None
            }
        })
    }

    fn click_at(pos: Pos2) -> Vec<Event> {
        vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ]
    }

    #[test]
    fn missing_hexu_offers_download_and_shows_install_errors() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let p = Palette::for_theme(ThemeKind::PaseoDark);
        let mut state = seeded_state(false);
        state.status = Some(Err(Trouble::Missing));
        let mut installer = crate::self_install::Installer::default();
        let frame = |events, state: &mut DaemonControlState, installer: &mut crate::self_install::Installer| {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(760.0, 500.0))),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| show_status_card(ui, &p, state, installer));
            output.textures_delta.clear();
            output
        };
        let label = "Install hexu CLI";
        let out = frame(vec![], &mut state, &mut installer);
        let button = button_center(&out, label).expect("missing hexu download button");
        frame(click_at(button), &mut state, &mut installer);
        assert_eq!(installer.progress, Some(crate::self_install::CLI_DOWNLOAD_PROGRESS));

        installer.progress = None;
        installer.cli_error = Some("Connection refused".into());
        let out = frame(vec![], &mut state, &mut installer);
        assert!(out.shapes.iter().any(|shape| matches!(
            &shape.shape, egui::Shape::Text(text) if text.galley.text().contains("Connection refused")
        )));
        assert!(button_center(&out, label).is_some());
    }

    #[test]
    fn stop_and_restart_require_confirmation_before_running() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut state = seeded_state(true);

        let out = run_frame(&ctx, 760.0, Vec::new(), &mut state, AT_WORK);
        let stop_pos = button_center(&out, "Stop").expect("Stop button present");

        // Clicking Stop opens the confirmation dialog and does NOT start stopping.
        let _ = run_frame(&ctx, 760.0, click_at(stop_pos), &mut state, AT_WORK);
        let out = run_frame(&ctx, 760.0, Vec::new(), &mut state, AT_WORK);
        assert_eq!(state.pending_confirm, Some(ConfirmAction::Stop));
        assert_eq!(state.busy_lifecycle, None);
        assert!(button_center(&out, "Stop daemon").is_some());

        // Clicking Cancel closes the dialog without invoking `hexu stop`.
        let cancel_pos = button_center(&out, "Cancel").expect("Cancel button present");
        let _ = run_frame(&ctx, 760.0, click_at(cancel_pos), &mut state, AT_WORK);
        assert_eq!(state.pending_confirm, None);
        assert_eq!(state.busy_lifecycle, None);

        // Let the closed modal layer clear, then click Restart.
        let out = run_frame(&ctx, 760.0, Vec::new(), &mut state, AT_WORK);
        let restart_pos = button_center(&out, "Restart").expect("Restart button present");
        let _ = run_frame(&ctx, 760.0, click_at(restart_pos), &mut state, AT_WORK);
        let out = run_frame(&ctx, 760.0, Vec::new(), &mut state, AT_WORK);
        assert_eq!(state.pending_confirm, Some(ConfirmAction::Restart));
        assert_eq!(state.busy_lifecycle, None);
        assert!(button_center(&out, "Restart daemon").is_some());
    }

    fn config_frame(
        ctx: &egui::Context,
        state: &mut DaemonControlState,
        width: f32,
        events: Vec<Event>,
    ) -> egui::FullOutput {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 1800.0))),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                show_config_card(ui, &Palette::for_theme(ThemeKind::PaseoDark), state);
            });
        });
        out.textures_delta.clear();
        out
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn directory_shadow_controls_offer_presets_and_select_local_workspace() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut state = seeded_state(true);
        state.show_more_config = true;
        state.set_shadow_workspace(Some(("wks_a", "Example workspace")));
        let setting = config_setting(shadows::KEY, "[]");
        assert!(setting.is_mount() && setting.requires_restart());
        Arc::make_mut(state.config.as_mut().unwrap().as_mut().unwrap()).items.push(setting);
        let out = config_frame(&ctx, &mut state, 520.0, vec![]);
        let nodes = &out.platform_output.accesskit_update.as_ref().unwrap().nodes;
        let bounds = nodes.iter().find(|(_, node)| node.label() == Some("+ Skills"))
            .expect("skills preset").1.bounds().unwrap();
        let center = Pos2::new((bounds.x0 + 6.0) as f32, (bounds.y0 + 6.0) as f32);
        let _ = config_frame(&ctx, &mut state, 520.0, click_at(center));
        assert!(state.shadows.dirty);
        let out = config_frame(&ctx, &mut state, 520.0, vec![]);
        let (pos, checked, _) = radio_node(&out, "Workspace").unwrap();
        assert!(!checked);
        let _ = config_frame(&ctx, &mut state, 520.0, click_at(pos));
        for width in [340.0, 520.0, 900.0] {
            let out = config_frame(&ctx, &mut state, width, vec![]);
            assert!(radio_node(&out, "Workspace").unwrap().1);
            for value in ["~/.agents/skills", "wks_a"] {
                assert!(out.shapes.iter().any(|s| matches!(&s.shape,
                    egui::Shape::Text(t) if t.galley.text() == value)), "missing {value} at {width}");
            }
        }
    }

    fn config_setting(name: &str, value: &str) -> ConfigSetting {
        ConfigSetting { name: name.into(), value: value.into(), default: "none".into(), ..Default::default() }
    }

    #[test]
    fn config_modes_match_hexu_values_and_preserve_custom_input() {
        use ConfigMode::{Custom, Percent, Value};
        for (name, value, expected) in [
            ("memory", "1%", Percent), ("cpu", "100%", Percent), ("swap", "0", Value("0")),
            ("swap", "none", Value("none")), ("workspace-memory", "25%", Percent),
            ("workspace-cpu", "2.5", Custom), ("workspace-swap", "512M", Custom),
            ("tasks", "4096", Value("4096")), ("workspace-tasks", "0175", Custom),
            ("memory", "16G", Custom), ("tmp-mount", "/mnt/tmp", Custom),
            ("worktrees-root", "50%", Custom), ("worktrees-root", "auto", Value("auto")),
            ("unknown", "80%", Custom),
        ] {
            let setting = config_setting(name, value);
            assert_eq!(config_mode(config_choices(&setting), value), expected, "{name} {value}");
        }
        for (name, values) in [
            ("sandbox", &["auto", "systemd", "cgroup", "ulimit", "none"][..]),
            ("workspace-sandbox", &["none", "auto", "cgroup", "systemd", "job", "process-group"]),
            ("ugit", &["auto", "true", "false"]),
        ] {
            let choices = config_choices(&config_setting(name, ""));
            assert_eq!(choices.len(), values.len());
            for &value in values {
                assert_eq!(config_mode(choices, value), Value(value));
            }
        }
    }

    #[test]
    fn config_card_renders_selects_sliders_segments_and_only_custom_fields() {
        use egui::accesskit::Role;
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut state = seeded_state(true);
        state.show_more_config = true;
        Arc::make_mut(state.config.as_mut().unwrap().as_mut().unwrap()).items.extend([
            config_setting("sandbox", "cgroup"), config_setting("ugit", "true"),
            config_setting("workspace-memory", "16G"), config_setting("tmp-mount", "/mnt/tmp"),
            config_setting("cache-mount", "tmpfs"), config_setting("worktrees-root", "auto"),
        ]);
        for width in [340.0, 520.0, 900.0] {
            let out = config_frame(&ctx, &mut state, width, vec![]);
            let nodes = &out.platform_output.accesskit_update.as_ref().unwrap().nodes;
            let count = |role| nodes.iter().filter(|(_, n)| n.role() == role).count();
            assert_eq!(count(Role::Slider), 2);
            assert_eq!(count(Role::ComboBox), 7);
            assert_eq!(count(Role::RadioButton), 3);
            assert!(radio_node(&out, "On").unwrap().1);
            assert_eq!(count(Role::TextInput), 2);
            for value in ["16G", "/mnt/tmp", "80%", "95%"] {
                assert!(out.shapes.iter().any(|s| matches!(&s.shape,
                    egui::Shape::Text(t) if t.galley.text() == value)), "missing {value} at {width}");
            }
            assert!(state.config_drafts.is_empty());
        }
    }

    #[test]
    fn custom_swap_stays_editable_when_the_first_digit_matches_off() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut state = seeded_state(true);
        Arc::make_mut(state.config.as_mut().unwrap().as_mut().unwrap()).items.push(config_setting("swap", "0"));
        state.config_drafts.insert("swap".into(), String::new());

        let out = config_frame(&ctx, &mut state, 900.0, vec![]);
        let bounds = out.platform_output.accesskit_update.unwrap().nodes.into_iter()
            .find(|(_, n)| n.role() == egui::accesskit::Role::TextInput)
            .unwrap().1.bounds().unwrap();
        let pos = Pos2::new((bounds.x0 + 5.0) as f32, (bounds.y0 + 5.0) as f32);
        let _ = config_frame(&ctx, &mut state, 900.0, click_at(pos));
        for text in ["0", ".5G"] {
            let _ = config_frame(&ctx, &mut state, 900.0, vec![Event::Text(text.into())]);
        }
        assert_eq!(state.config_drafts["swap"], "0.5G");
        assert_eq!(state.find_setting("swap").unwrap().value, "0");
    }

    #[test]
    fn slider_previews_each_drag_frame_and_commits_once_at_release() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let frame = |events, expected: Option<&str>| {
            let mut commits = Vec::new();
            let mut out = ctx.run_ui(RawInput { events, ..Default::default() }, |ui| {
                let p = Palette::for_theme(ThemeKind::PaseoDark);
                ui.horizontal(|ui| {
                    if let Some(value) = percent_slider(ui, &p, "Memory", 80) {
                        commits.push(value);
                    }
                });
            });
            out.textures_delta.clear();
            assert!(commits.iter().map(String::as_str).eq(expected), "{commits:?} vs {expected:?}");
            out
        };
        let out = frame(vec![], None);
        let (_, node) = out.platform_output.accesskit_update.as_ref().unwrap().nodes.iter()
            .find(|(_, n)| n.role() == egui::accesskit::Role::Slider).unwrap();
        let bounds = node.bounds().unwrap();
        let start = Pos2::new(bounds.x0 as f32 + 8.0, ((bounds.y0 + bounds.y1) / 2.0) as f32);
        let end = Pos2::new(bounds.x1 as f32 - 7.0, start.y);
        let _ = frame(click_at(start)[..2].to_vec(), None);
        let _ = frame(vec![Event::PointerMoved(start.lerp(end, 0.5))], None);
        let out = frame(vec![Event::PointerMoved(end)], None);
        assert!(out.shapes.iter().any(|s| matches!(&s.shape,
            egui::Shape::Text(t) if t.galley.text() == "100%")));
        let _ = frame(vec![], None);
        let _ = frame(click_at(end)[2..].to_vec(), Some("100%"));
        let _ = frame(vec![], None);
    }

    #[cfg(unix)]
    #[test]
    fn config_selections_send_cli_values_and_roll_back_on_failure() {
        use std::fs;
        use std::os::unix::fs::PermissionsExt;
        use crate::time::{Duration, Instant};

        let dir = std::env::temp_dir().join(format!("hexu-ui-config-ui-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let script = dir.join("hexu");
        fs::write(&script, r#"#!/bin/sh
echo "$@" >> "$0.log"
case "$3" in
  ugit) printf '{"name":"ugit","value":"%s"}\n' "$4" ;;
  sandbox) echo 'sandbox rejected' >&2; exit 2 ;;
esac
"#).unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();

        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut state = seeded_state(true);
        state.set_cli(HexuCli::with_program(&script));
        state.show_more_config = true;
        Arc::make_mut(state.config.as_mut().unwrap().as_mut().unwrap()).items.extend([
            config_setting("sandbox", "auto"), config_setting("ugit", "auto"),
        ]);
        let wait = |state: &mut DaemonControlState| {
            let deadline = Instant::now() + Duration::from_secs(5);
            while state.saving_config {
                assert!(Instant::now() < deadline, "hexu config did not finish");
                state.poll(&ctx);
                std::thread::sleep(Duration::from_millis(10));
            }
        };

        let out = config_frame(&ctx, &mut state, 900.0, vec![]);
        let on = radio_node(&out, "On").unwrap().0;
        let _ = config_frame(&ctx, &mut state, 900.0, click_at(on));
        assert_eq!(state.find_setting("ugit").unwrap().value, "true");
        state.apply_config(&ctx, "sandbox".into(), Some("systemd".into()));
        assert_eq!(state.find_setting("sandbox").unwrap().value, "auto");
        wait(&mut state);
        assert_eq!(state.find_setting("ugit").unwrap().value, "true");

        let out = config_frame(&ctx, &mut state, 900.0, vec![]);
        let bounds = out.platform_output.accesskit_update.unwrap().nodes.into_iter()
            .find(|(_, n)| n.role() == egui::accesskit::Role::ComboBox && n.label() == Some("Auto"))
            .unwrap().1.bounds().unwrap();
        let pos = Pos2::new((bounds.x0 + 12.0) as f32, (bounds.y0 + 12.0) as f32);
        let _ = config_frame(&ctx, &mut state, 900.0, click_at(pos));
        let out = config_frame(&ctx, &mut state, 900.0, vec![]);
        let target = button_center(&out, "systemd").unwrap();
        let _ = config_frame(&ctx, &mut state, 900.0, click_at(target));
        assert_eq!(state.find_setting("sandbox").unwrap().value, "systemd");
        wait(&mut state);
        assert_eq!(state.find_setting("sandbox").unwrap().value, "auto");
        assert!(!state.config_drafts.contains_key("sandbox"));
        assert!(state.config_errors["sandbox"].contains("sandbox rejected"));
        let calls = fs::read_to_string(dir.join("hexu.log")).unwrap();
        fs::remove_dir_all(dir).unwrap();
        assert_eq!(calls, "config set ugit true --json\nconfig set sandbox systemd --json\n");
    }

    #[test]
    fn config_edit_optimistically_updates_and_reverts_with_typed_text_on_error() {
        let ctx = egui::Context::default();
        let mut state = seeded_state(true);

        state.config_drafts.insert("memory".into(), "bad-val".into());
        state.find_setting_mut("memory").unwrap().value = "bad-val".into();
        state.saving_config = true;
        state
            .tx
            .send(JobResult::ConfigUpdate {
                name: "memory".into(),
                previous_value: "80%".into(),
                typed_draft: state.config_drafts.remove("memory"),
                result: Err(Trouble::Failed("hexu config failed: bad value \"bad-val\"".into())),
            })
            .unwrap();
        state.poll(&ctx);

        assert!(!state.saving_config);
        assert_eq!(state.find_setting("memory").unwrap().value, "80%");
        assert_eq!(
            state.config_drafts.get("memory").map(String::as_str),
            Some("bad-val"),
            "typed text must be restored after error"
        );
        assert!(
            state
                .config_errors
                .get("memory")
                .is_some_and(|e| e.contains("bad-val"))
        );
    }

    #[test]
    fn large_daemon_logs_only_paint_visible_rows_and_cache_line_ranges() {
        let ctx = egui::Context::default();
        let mut state = seeded_state(true);
        state.logs_open = true;
        let text = (0..500)
            .map(|i| format!("2027-01-02 line-{i:04} daemon log entry\n"))
            .collect::<String>();
        state.logs = Some(Ok(LogsResult {
            path: "/home/me/.paseo/daemon.log".into(),
            text,
        }));
        let out = run_frame(&ctx, 760.0, Vec::new(), &mut state, AT_WORK);
        assert_eq!(state.log_line_ranges.len(), 500);
        let key_after_first = state.log_lines_key;
        assert_ne!(key_after_first, (0, 0));

        let mut log_texts = 0usize;
        fn count_logs(shape: &egui::Shape, count: &mut usize) {
            match shape {
                egui::Shape::Text(text) if text.galley.text().contains("daemon log entry") => {
                    *count += 1;
                }
                egui::Shape::Vec(items) => items.iter().for_each(|s| count_logs(s, count)),
                _ => {}
            }
        }
        for clipped in &out.shapes {
            count_logs(&clipped.shape, &mut log_texts);
        }
        assert!(
            log_texts > 0 && log_texts < 40,
            "expected only visible rows to be painted from 500 log lines, got {log_texts}"
        );

        let _ = run_frame(&ctx, 760.0, Vec::new(), &mut state, AT_WORK);
        assert_eq!(state.log_lines_key, key_after_first);
    }

    #[test]
    fn renders_cleanly_at_narrow_and_wide_widths() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut state = seeded_state(true);
        state.logs_open = true;
        state.logs = Some(Ok(LogsResult {
            path: "/home/me/.paseo/daemon.log".into(),
            text: "2026-12-29 daemon listening on 127.0.0.1:6767\n".into(),
        }));

        for width in [340.0, 520.0, 900.0] {
            let out = run_frame(&ctx, width, Vec::new(), &mut state, AT_WORK);
            assert!(button_center(&out, "Stop").is_some(), "width {width}");
            assert!(button_center(&out, "Reload").is_some(), "width {width}");
            assert!(button_center(&out, "Restart").is_some(), "width {width}");
            assert!(button_center(&out, "Open Doctor").is_some(), "width {width}");
            assert!(button_center(&out, "Run migration check").is_some(), "width {width}");
        }
    }

    #[test]
    fn only_a_daemon_that_hands_its_agents_over_is_said_to_keep_them() {
        for (survive_restart, action) in [
            (true, ConfirmAction::Reload),
            (true, ConfirmAction::Restart),
            (false, ConfirmAction::Reload),
            (false, ConfirmAction::Restart),
        ] {
            let ctx = egui::Context::default();
            let mut state = seeded_state(true);
            state.ask_confirm(action.clone());
            let agents = LocalAgents { survive_restart, ..AT_WORK };
            run_frame(&ctx, 760.0, Vec::new(), &mut state, agents);
            let out = run_frame(&ctx, 760.0, Vec::new(), &mut state, agents);
            let texts: Vec<_> = out
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) => Some(text.galley.text()),
                    _ => None,
                })
                .collect();
            let is_told = |sentence: &str| texts.iter().any(|text| text.contains(sentence));
            let told = [
                is_told("Agents and terminals keep running."),
                is_told("1 agent is working and will keep running."),
                is_told("Agents at work can be interrupted, terminals stay open."),
                is_told("1 agent is working and will be interrupted."),
            ];
            assert_eq!(told, [survive_restart, survive_restart, !survive_restart, !survive_restart], "{action:?}: {texts:?}");
        }
    }

    fn radio_node(
        output: &egui::FullOutput,
        label_prefix: &str,
    ) -> Option<(Pos2, bool, bool)> {
        let update = output.platform_output.accesskit_update.as_ref()?;
        update.nodes.iter().find_map(|(_, node)| {
            if node.role() == egui::accesskit::Role::RadioButton
                && node
                    .label()
                    .is_some_and(|label| label.starts_with(label_prefix))
            {
                let bounds = node.bounds()?;
                let center = Pos2::new(
                    ((bounds.x0 + bounds.x1) * 0.5) as f32,
                    ((bounds.y0 + bounds.y1) * 0.5) as f32,
                );
                let checked = node.toggled() == Some(egui::accesskit::Toggled::True);
                Some((center, checked, node.is_disabled()))
            } else {
                None
            }
        })
    }

    fn seeded_runtimes(hexu_installed: bool, std_installed: bool, active: Option<DaemonRuntime>) -> DetectedRuntimes {
        DetectedRuntimes {
            hexu: RuntimeInfo {
                installed: hexu_installed,
                binary: hexu_installed.then(|| std::path::PathBuf::from("/home/me/.local/bin/hexud")),
                version: hexu_installed.then(|| "v0.23.0-hexu-12".into()),
            },
            standard_paseo: RuntimeInfo {
                installed: std_installed,
                binary: std_installed.then(|| std::path::PathBuf::from("/usr/local/bin/paseo")),
                version: std_installed.then(|| "0.23.0".into()),
            },
            active,
        }
    }

    #[test]
    fn an_installed_hexu_is_known_whichever_answer_comes_first() {
        let ctx = egui::Context::default();
        for status_first in [true, false] {
            let mut state = seeded_state(true);
            let status = state.status.take().unwrap();
            let mut answers =
                [JobResult::Status(status), JobResult::Runtimes(seeded_runtimes(false, true, None))];
            if !status_first {
                answers.reverse();
            }
            for answer in answers {
                state.tx.send(answer).unwrap();
            }
            state.poll(&ctx);
            let hexu = &state.runtimes.as_ref().unwrap().hexu;
            assert!(hexu.installed, "status first: {status_first}");
            assert_eq!(hexu.version.as_deref(), Some("v0.23.0-hexu-2"));
        }
    }

    #[test]
    fn clicking_inactive_runtime_opens_confirm_dialog_and_never_switches_immediately() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut state = seeded_state(true);
        state.runtimes = Some(seeded_runtimes(true, true, Some(DaemonRuntime::Hexu)));
        state.set_connected_local_runtime(Some(DaemonRuntime::Hexu));

        let out = run_frame(&ctx, 760.0, Vec::new(), &mut state, AT_WORK);
        let (hexu_pos, hexu_checked, hexu_disabled) =
            radio_node(&out, "hexu (native)").expect("hexu option rendered");
        let (std_pos, std_checked, std_disabled) =
            radio_node(&out, "Standard Paseo").expect("Standard Paseo option rendered");
        assert!(hexu_checked && !hexu_disabled);
        assert!(!std_checked && !std_disabled);

        // Clicking the already-active runtime does not open a confirmation modal.
        let _ = run_frame(&ctx, 760.0, click_at(hexu_pos), &mut state, AT_WORK);
        assert_eq!(state.pending_confirm, None);
        assert_eq!(state.busy_lifecycle, None);

        // Clicking the inactive installed runtime opens ConfirmAction::SwitchRuntime without starting.
        let _ = run_frame(&ctx, 760.0, click_at(std_pos), &mut state, AT_WORK);
        let out = run_frame(&ctx, 760.0, Vec::new(), &mut state, AT_WORK);
        assert_eq!(
            state.pending_confirm,
            Some(ConfirmAction::SwitchRuntime {
                target: DaemonRuntime::StandardPaseo
            })
        );
        assert_eq!(state.busy_lifecycle, None);
        assert!(button_center(&out, "Switch to Standard Paseo").is_some());

        // Confirmation dialog warns about port 6767 and active local agents.
        let texts: Vec<_> = out
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some(text.galley.text()),
                _ => None,
            })
            .collect();
        assert!(texts.contains(&hexu_cli::standard_paseo_notice()), "{texts:?}");
        assert!(texts.iter().any(|t| t.contains("port 6767")), "{texts:?}");
        assert!(
            texts.iter().any(|t| t.contains("1 agent is working and will be interrupted.")),
            "{texts:?}"
        );
    }

    #[test]
    fn standard_runtime_notice_is_visible_until_switching_back() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut state = seeded_state(true);
        state.runtimes = Some(seeded_runtimes(true, true, None));
        let shows_notice = |out: &egui::FullOutput| {
            out.shapes.iter().any(|shape| matches!(&shape.shape,
                egui::Shape::Text(text) if text.galley.text() == hexu_cli::standard_paseo_notice()))
        };
        state.set_connected_local_runtime(Some(DaemonRuntime::Hexu));
        assert!(!shows_notice(&run_frame(&ctx, 760.0, vec![], &mut state, AT_WORK)));
        state.set_connected_local_runtime(Some(DaemonRuntime::StandardPaseo));
        let out = run_frame(&ctx, 760.0, vec![], &mut state, AT_WORK);
        assert!(shows_notice(&out));
        assert!(button_center(&out, "Reload").is_none());
        state.ask_confirm(ConfirmAction::SwitchRuntime { target: DaemonRuntime::Hexu });
        let _ = run_frame(&ctx, 760.0, vec![], &mut state, AT_WORK);
        let out = run_frame(&ctx, 760.0, vec![], &mut state, AT_WORK);
        assert!(button_center(&out, "Switch to hexu").is_some());
        assert!(!shows_notice(&out));
    }

    #[test]
    fn missing_runtime_is_disabled_with_not_installed_status() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut state = seeded_state(true);
        state.runtimes = Some(seeded_runtimes(true, false, Some(DaemonRuntime::Hexu)));
        state.set_connected_local_runtime(Some(DaemonRuntime::Hexu));

        let out = run_frame(&ctx, 760.0, Vec::new(), &mut state, AT_WORK);
        let (std_pos, std_checked, std_disabled) =
            radio_node(&out, "Standard Paseo, Not installed").expect("disabled Standard Paseo option");
        assert!(!std_checked);
        assert!(std_disabled, "missing runtime must be disabled");

        // Clicking a missing runtime does nothing.
        let _ = run_frame(&ctx, 760.0, click_at(std_pos), &mut state, AT_WORK);
        assert_eq!(state.pending_confirm, None);
        assert_eq!(state.busy_lifecycle, None);
    }

    #[test]
    fn a_failed_migration_fix_is_reported_with_its_reason() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut state = seeded_state(true);
        let report = serde_json::from_value(serde_json::json!({
            "skipped": [
                { "id": "a", "summary": "Move the old link", "detail": "failed: permission denied" },
                { "id": "b", "summary": "Restart the daemon", "detail": "interrupts the daemon" },
            ],
        }))
        .unwrap();
        state.tx.send(JobResult::MigrateFix(Ok(report))).unwrap();
        state.poll(&ctx);
        assert!(matches!(&state.lifecycle_notice,
            Some((Tone::Danger, text)) if text.starts_with("Applied 0 safe migration fixes, 1 failed.")));

        let out = run_frame(&ctx, 760.0, Vec::new(), &mut state, AT_WORK);
        // The card is below the fold, so read the accessibility tree instead of painted shapes.
        let nodes = &out.platform_output.accesskit_update.as_ref().unwrap().nodes;
        let shows = |wanted: &str| nodes.iter().any(|(_, node)| node.value() == Some(wanted));
        assert!(shows("Move the old link") && shows("permission denied"));
        assert!(!shows("Restart the daemon"));
    }

    #[test]
    fn failed_runtime_switch_shows_error_notice_with_retry_and_restore_buttons() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut state = seeded_state(true);
        state.runtimes = Some(seeded_runtimes(true, true, Some(DaemonRuntime::Hexu)));
        state
            .tx
            .send(JobResult::SwitchRuntime {
                target: DaemonRuntime::StandardPaseo,
                previous: Some(DaemonRuntime::Hexu),
                result: Err(SwitchRuntimeError {
                    message: "Standard Paseo failed to start: port 6767 busy".into(),
                    stopped_previous: true,
                }),
            })
            .unwrap();
        state.poll(&ctx);

        let out = run_frame(&ctx, 760.0, Vec::new(), &mut state, AT_WORK);
        assert!(button_center(&out, "Retry Standard Paseo").is_some());
        assert!(button_center(&out, "Restore hexu").is_some());
    }

    #[cfg(unix)]
    #[test]
    fn confirmed_runtime_switch_invokes_fake_binaries_off_thread() {
        use std::fs;
        use std::os::unix::fs::PermissionsExt;
        use crate::time::{Duration, Instant};

        let dir = std::env::temp_dir().join(format!(
            "hexu-ui-runtime-switch-ui-{}-{}",
            std::process::id(),
            crate::time::SystemTime::now()
                .duration_since(crate::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let fake_hexu = dir.join("hexu");
        let fake_paseo = dir.join("paseo");
        let marker = dir.join("started-standard");

        let write_exec = |path: &std::path::Path, body: &str| {
            fs::write(path, body).unwrap();
            let mut perms = fs::metadata(path).unwrap().permissions();
            perms.set_mode(0o755);
            fs::set_permissions(path, perms).unwrap();
        };

        write_exec(
            &fake_hexu,
            r#"#!/bin/sh
case "$1" in
  stop)
    printf '{"running":false,"pid":null,"listen":null,"home":"/tmp/h","endpoint":"127.0.0.1:6767","changed":true}\n'
    ;;
  status)
    printf '{"hexu_version":"0.2.0","tag":"v0.23.0-hexu-12","path":"/opt/hexu","link":"/bin/hexud","daemon":{"running":true,"pid":505,"listen":"127.0.0.1:6767","executable":"/usr/bin/node"}}\n'
    ;;
  *)
    printf '{}\n'
    ;;
esac
"#,
        );
        write_exec(
            &fake_paseo,
            &format!(
                r#"#!/bin/sh
if [ "$1" = "--version" ]; then
  echo "0.23.0"
  exit 0
fi
if [ "$1" = "daemon" ] && [ "$2" = "start" ]; then
  touch "{marker}"
  exit 0
fi
exit 0
"#,
                marker = marker.display()
            ),
        );

        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut state = seeded_state(true);
        state.set_cli(HexuCli::with_program(&fake_hexu));
        state.set_probe_paths(RuntimeProbePaths {
            hexu_candidates: Vec::new(),
            standard_paseo_candidates: vec![fake_paseo.clone()],
        });
        state.set_connected_local_runtime(Some(DaemonRuntime::Hexu));
        state.refresh_runtimes(&ctx);

        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            state.poll(&ctx);
            if state.runtimes.is_some() && !state.loading_runtimes {
                break;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        assert!(state.runtimes.as_ref().unwrap().standard_paseo.installed);

        let out = run_frame(&ctx, 760.0, Vec::new(), &mut state, AT_WORK);
        let (std_pos, _, _) = radio_node(&out, "Standard Paseo").unwrap();
        let _ = run_frame(&ctx, 760.0, click_at(std_pos), &mut state, AT_WORK);
        let out = run_frame(&ctx, 760.0, Vec::new(), &mut state, AT_WORK);
        assert!(!marker.exists(), "must not switch before confirmation");

        let confirm_pos = button_center(&out, "Switch to Standard Paseo").unwrap();
        let _ = run_frame(&ctx, 760.0, click_at(confirm_pos), &mut state, AT_WORK);

        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            state.poll(&ctx);
            if state.busy_lifecycle.is_none() && marker.exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        assert!(marker.exists(), "confirmed switch must run standard paseo daemon start");
        assert!(matches!(state.lifecycle_notice, Some((Tone::Success, _))));

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn confirmed_stop_invokes_fake_hexu_off_thread_and_updates_status() {
        use std::fs;
        use std::os::unix::fs::PermissionsExt;
        use crate::time::{Duration, Instant};

        let dir = std::env::temp_dir().join(format!(
            "hexu-ui-daemon-ctrl-ui-{}-{}",
            std::process::id(),
            crate::time::SystemTime::now()
                .duration_since(crate::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let script = dir.join("hexu");
        let marker = dir.join("stopped");
        let body = format!(
            r#"#!/bin/sh
case "$1" in
  stop)
    touch "{marker}"
    printf '{{"running":false,"pid":null,"listen":null,"home":"/tmp/h","endpoint":"127.0.0.1:6767","changed":true}}\n'
    ;;
  status)
    printf '{{"hexu_version":"0.2.0","tag":"v0.23.0-hexu-2","path":"/opt/hexu","link":"/bin/hexud","daemon":{{"running":false,"pid":null,"listen":null}}}}\n'
    ;;
  *)
    printf '{{}}\n'
    ;;
esac
"#,
            marker = marker.display()
        );
        fs::write(&script, body).unwrap();
        let mut perms = fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&script, perms).unwrap();

        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut state = seeded_state(true);
        state.set_cli(HexuCli::with_program(&script));

        let out = run_frame(&ctx, 760.0, Vec::new(), &mut state, AT_WORK);
        let stop_pos = button_center(&out, "Stop").unwrap();
        let _ = run_frame(&ctx, 760.0, click_at(stop_pos), &mut state, AT_WORK);
        let out = run_frame(&ctx, 760.0, Vec::new(), &mut state, AT_WORK);
        assert!(!marker.exists(), "must not execute before confirmation");

        let confirm_pos = button_center(&out, "Stop daemon").unwrap();
        let _ = run_frame(&ctx, 760.0, click_at(confirm_pos), &mut state, AT_WORK);

        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            state.poll(&ctx);
            if state.busy_lifecycle.is_none()
                && matches!(&state.status, Some(Ok(st)) if !st.is_running())
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(15));
        }

        assert!(marker.exists(), "confirmed stop must run hexu stop");
        assert!(matches!(&state.status, Some(Ok(st)) if !st.is_running()));
        let _ = fs::remove_dir_all(&dir);
    }
}
