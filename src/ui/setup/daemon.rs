//! Local discovery, startup and connection choices for first run.

use super::speech::{Computer, language_of};
use crate::config::DEFAULT_DAEMON_URL;
use crate::client::check_address;
use crate::state::{AppState, ConnectionState};
use crate::icons::Icon;
use crate::theme::Palette;
use crate::hexu_cli::{self, DaemonRuntime as Runtime, DetectedRuntimes, HexuCli};
use crate::ui::settings::{field_label, row_rule, setting_row};
use crate::ui::widgets::{ButtonKind, FieldStyle, TextButton, Tone, badge, card, confirm_dialog, loading_row, muted, notice, text_field};
use egui::Ui;
use std::sync::mpsc::{self, Receiver};
use crate::time::{Duration, Instant};

const START_FAILED: &str = "We couldn’t start the connection on this computer. Try again or choose another computer.";
const OFFLINE: &str = "The download didn’t finish. Check your internet connection and try again.";
const BUSY: &str = "Another app is using this connection, often an older Paseo service. Quit it and retry, or choose another computer.";

#[derive(Default)]
struct Survey {
    found: DetectedRuntimes,
    url: Option<String>,
    graphics: bool,
    launcher_missing: bool,
    switched: bool,
    pid: Option<u32>,
}

impl Survey {
    fn preferred(&self) -> Runtime {
        self.found.active.unwrap_or_else(|| {
            if self.found.standard_paseo.installed && !self.found.hexu.installed {
                Runtime::StandardPaseo
            } else {
                Runtime::Hexu
            }
        })
    }

    fn needs_install(&self) -> bool {
        !self.found.hexu.installed || self.launcher_missing && self.found.hexu.binary.is_none()
    }
}

fn local_url(listen: &str) -> Option<String> {
    let port = listen.rsplit(':').next()?.parse::<u16>().ok().filter(|n| *n != 0)?;
    Some(format!("ws://127.0.0.1:{port}/ws"))
}

fn lock_url() -> Option<String> {
    if cfg!(test) {
        return None;
    }
    let path = crate::places::paseo_home()?.join("paseo.pid");
    let lock: serde_json::Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    let listen = lock.get("listen")?.as_str()?;
    let port = listen.rsplit(':').next()?.parse::<u16>().ok()?;
    // A leftover lock must not send setup back to an unused port.
    if std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)).is_ok() {
        return None;
    }
    local_url(listen)
}

fn probe() -> Survey {
    if cfg!(test) {
        return Survey::default();
    }
    let cli = HexuCli::default();
    let status = cli.status();
    let launcher_missing = matches!(status, Err(hexu_cli::Trouble::Missing));
    let status = status.ok();
    let found = cli.detect_runtimes(status.as_ref(), None, None);
    let pid = status.as_ref().and_then(hexu_cli::StatusReport::pid);
    let url = status
        .as_ref()
        .filter(|s| s.is_running())
        .and_then(hexu_cli::StatusReport::listen)
        .and_then(local_url)
        .or_else(lock_url);
    let switched = found.active == Some(Runtime::Hexu) && hexu_cli::look().is_ok_and(|local| local.earlier.is_some());
    #[cfg(windows)]
    let mut sampler = crate::gpu::GpuSampler::new_portable();
    #[cfg(not(windows))]
    let mut sampler = crate::gpu::GpuSampler::new("/proc".into());
    let graphics = cfg!(all(target_os = "macos", target_arch = "aarch64"))
        || sampler
            .sample(&Default::default(), None)
            .gpus
            .iter()
            .any(|card| card.vram_total.is_some_and(|n| n >= 3 << 30));
    Survey {
        found,
        url,
        graphics,
        launcher_missing,
        switched,
        pid,
    }
}

enum Event {
    Found(Survey),
    Status(&'static str),
    CliInstalled,
    Started(String),
    Failed(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Connect,
    Start(Runtime),
    Switch(Runtime),
    Remote,
}

#[derive(Default)]
pub(super) struct Daemon {
    survey: Option<Survey>,
    worker: Option<Receiver<Event>>,
    status: Option<&'static str>,
    connected: Option<Runtime>,
    selected: Option<Runtime>,
    remote: bool,
    address: String,
    password: String,
    error: Option<String>,
    waiting: Option<Instant>,
    confirm: Option<Runtime>,
    remote_connected: bool,
}

impl Daemon {
    fn spawn(&mut self, ctx: &egui::Context, work: impl FnOnce(&dyn Fn(Event)) + Send + 'static) {
        let (send, recv) = mpsc::channel();
        let ctx = ctx.clone();
        self.worker = Some(recv);
        let job = move || {
            work(&|msg| {
                let _ = send.send(msg);
                ctx.request_repaint();
            })
        };
        if cfg!(test) {
            job();
        } else if std::thread::Builder::new()
            .name("hexu-ui-setup".into())
            .spawn(job)
            .is_err()
        {
            self.worker = None;
            self.error = Some(START_FAILED.to_owned());
            self.status = None;
        }
    }

    pub(super) fn poll(&mut self, ctx: &egui::Context, state: &mut AppState) {
        if self.survey.is_none() && self.worker.is_none() && self.error.is_none() {
            self.spawn(ctx, |send| send(Event::Found(probe())));
        }
        while let Some(rx) = &self.worker {
            match rx.try_recv() {
                Ok(Event::Status(text)) => self.status = Some(text),
                Ok(Event::CliInstalled) => {
                    state.hexu_updates.cli_installed();
                    state.daemon_control.cli_installed();
                    state.changes.everything();
                }
                Ok(Event::Found(survey)) => {
                    self.survey = Some(survey);
                    self.worker = None;
                    self.status = None;
                }
                Ok(Event::Started(url)) => {
                    self.worker = None;
                    self.status = None;
                    self.survey = None;
                    self.selected = None;
                    if state.is_remote_host() || !matches!(state.connection, ConnectionState::Connected(_)) {
                        self.connect(ctx, state, url, None);
                    }
                }
                Err(mpsc::TryRecvError::Empty) => break,
                failed => {
                    self.worker = None;
                    self.status = None;
                    self.error = Some(if let Ok(Event::Failed(text)) = failed {
                        text
                    } else {
                        START_FAILED.to_owned()
                    });
                }
            }
        }
        let connected = matches!(state.connection, ConnectionState::Connected(_));
        self.remote_connected = connected && state.is_remote_host();
        self.connected = match &state.connection {
            ConnectionState::Connected(info) if !self.remote_connected => Some(if info.is_hexu_daemon() {
                Runtime::Hexu
            } else {
                Runtime::StandardPaseo
            }),
            _ => None,
        };
        if connected && self.action().is_none() && !self.offers_cli_install() {
            self.error = None;
        }
        if let Some(deadline) = self.waiting {
            if connected {
                self.waiting = None;
                self.remote = false;
                self.error = None;
            } else if Instant::now() >= deadline || matches!(state.connection, ConnectionState::Disconnected(_)) {
                self.waiting = None;
                self.error = Some("We couldn’t connect. Check the address and password, then try again.".to_owned());
            } else {
                ctx.request_repaint_after(deadline.saturating_duration_since(Instant::now()));
            }
        }
    }

    fn connect(&mut self, ctx: &egui::Context, state: &mut AppState, url: String, password: Option<String>) {
        if url == state.daemon_url && password.is_none() {
            state.refresh();
        } else {
            state.connect_to(url, password);
        }
        self.waiting = Some(Instant::now() + Duration::from_secs(15));
        ctx.request_repaint();
    }

    fn active(&self) -> Option<Runtime> {
        self.connected.or_else(|| self.survey.as_ref()?.found.active)
    }

    fn chosen(&self) -> Runtime {
        self.selected
            .or(self.connected)
            .or_else(|| self.survey.as_ref().map(Survey::preferred))
            .unwrap_or(Runtime::Hexu)
    }

    fn action(&self) -> Option<Action> {
        if self.remote {
            return Some(Action::Remote);
        }
        if self.remote_connected && self.selected.is_none() {
            return None;
        }
        let chosen = self.chosen();
        if self.connected == Some(chosen) {
            None
        } else if self.active().is_some_and(|current| current != chosen) {
            Some(Action::Switch(chosen))
        } else if self.active().is_some() || self.survey.as_ref().is_some_and(|s| s.url.is_some()) {
            Some(Action::Connect)
        } else {
            Some(Action::Start(chosen))
        }
    }

    fn offers_cli_install(&self) -> bool {
        !self.remote && !self.remote_connected
            && self.survey.as_ref().is_some_and(|survey| survey.launcher_missing)
            && matches!(self.action(), None | Some(Action::Connect))
    }

    fn install_cli(&mut self, ctx: &egui::Context) {
        self.error = None;
        self.status = Some(crate::self_install::CLI_DOWNLOAD_PROGRESS);
        self.spawn(ctx, |send| {
            match crate::self_install::install_local_cli() {
                Ok(()) => {
                    send(Event::CliInstalled);
                    send(Event::Found(probe()));
                }
                Err(detail) => send(Event::Failed(cli_install_error(&detail))),
            }
        });
    }

    pub(super) fn busy(&self) -> bool {
        self.working() || self.confirm.is_some()
    }

    pub(super) fn working(&self) -> bool {
        self.worker.is_some() || self.waiting.is_some()
    }

    pub(super) fn can_skip(&self) -> bool {
        self.confirm.is_none() && self.status.is_none()
    }

    pub(super) fn primary(&self) -> Option<&'static str> {
        if self.error.is_some() && !self.remote && self.action().is_some() {
            return Some("Retry");
        }
        if self.working() {
            return Some("Please wait");
        }
        Some(match self.action()? {
            Action::Remote | Action::Connect => "Connect",
            Action::Switch(_) => "Review switch",
            Action::Start(Runtime::Hexu)
                if self.survey.as_ref().is_some_and(|survey| survey.needs_install() || survey.launcher_missing) =>
            {
                "Install and start"
            }
            Action::Start(_) => "Start",
        })
    }

    pub(super) fn run(&mut self, ctx: &egui::Context, state: &mut AppState) {
        self.error = None;
        if self.survey.is_none() && !self.remote {
            ctx.request_repaint();
            return;
        }
        match self.action() {
            Some(Action::Connect) => {
                let url = self
                    .survey
                    .as_ref()
                    .and_then(|s| s.url.clone())
                    .unwrap_or_else(|| DEFAULT_DAEMON_URL.into());
                self.connect(ctx, state, url, None);
            }
            Some(Action::Remote) => {
                let url = self.address.trim().to_owned();
                if check_address(&url).is_err() {
                    self.error = Some("Paste a pairing link or an address starting with ws:// or wss://.".to_owned());
                    return;
                }
                let password = (!self.password.is_empty()).then(|| self.password.clone());
                self.connect(ctx, state, url, password);
            }
            Some(Action::Switch(choice)) => self.confirm = Some(choice),
            Some(Action::Start(choice)) => self.start(ctx, choice, false),
            None => {}
        }
    }

    fn start(&mut self, ctx: &egui::Context, choice: Runtime, confirmed: bool) {
        if cfg!(test) {
            return;
        }
        let pid = self.survey.as_ref().and_then(|s| s.pid);
        self.status = Some("Checking this computer");
        self.spawn(ctx, move |send| match start(choice, confirmed, pid, send) {
            Ok(url) => send(Event::Started(url)),
            Err(text) => send(Event::Failed(text)),
        });
    }

    pub(super) fn computer(&self, state: &AppState) -> Computer {
        let language = ["LC_ALL", "LC_MESSAGES", "LANG"]
            .iter()
            .find_map(|name| language_of(&std::env::var(name).ok()?));
        Computer {
            language: language.unwrap_or_else(|| "en".to_owned()),
            graphics: !state.is_remote_host() && self.survey.as_ref().is_some_and(|s| s.graphics),
        }
    }

    pub(super) fn summary(&self) -> String {
        if self.remote_connected {
            "Another computer · Connected".into()
        } else if let Some(current) = self.connected {
            format!("{} · Connected", current.short_label())
        } else {
            "Offline · Connect in Settings".into()
        }
    }

    pub(super) fn show(&mut self, ui: &mut Ui, p: &Palette, state: &AppState) {
        card(ui, p, |ui| {
            if self.waiting.is_some() || self.worker.is_some() {
                let text = self.status.unwrap_or(if self.waiting.is_some() {
                    "Connecting"
                } else {
                    "Checking this computer"
                });
                loading_row(ui, p, text);
                return;
            }
            let current = self.chosen();
            let choose = |ui: &mut Ui, label: &str| TextButton::new(ButtonKind::Secondary, label).show(ui, p).clicked();
            if self.remote {
                field_label(ui, p, "Address or pairing link");
                text_field(
                    ui,
                    p,
                    "setup_address",
                    &mut self.address,
                    "Paste the link here",
                    ui.available_width(),
                    FieldStyle::default(),
                );
                if !self.address.trim().is_empty() {
                    ui.add_space(8.0);
                    crate::ui::settings::connect::show_preview(ui, p, &self.address, None);
                }
                ui.add_space(14.0);
                field_label(ui, p, "Password (optional)");
                text_field(
                    ui,
                    p,
                    "setup_password",
                    &mut self.password,
                    "Leave empty if there is none",
                    ui.available_width(),
                    FieldStyle {
                        password: true,
                        ..Default::default()
                    },
                );
                row_rule(ui, p);
                if choose(ui, "Use this computer") {
                    self.remote = false;
                    if self.remote_connected {
                        self.selected = self.survey.as_ref().map(Survey::preferred);
                    }
                    self.error = None;
                }
            } else {
                let (title, detail, status) = match self.action() {
                    None if self.remote_connected => {
                        ("Another computer", "Your current connection stays in use.", "Connected")
                    }
                    None => (
                        current.short_label(),
                        "Your current connection stays in use.",
                        "Connected",
                    ),
                    Some(Action::Connect) => (
                        current.short_label(),
                        "A service is already running here. Connect to it without restarting.",
                        "Found",
                    ),
                    Some(Action::Switch(_)) => (
                        current.short_label(),
                        "Switching interrupts work. You’ll confirm before anything stops.",
                        "Switch",
                    ),
                    _ if current == Runtime::StandardPaseo => (
                        "Standard Paseo",
                        "Start the copy already installed on this computer.",
                        "Installed",
                    ),
                    _ if self.survey.as_ref().is_some_and(Survey::needs_install) => (
                        "hexu",
                        "Download and start the local service that runs your agents.",
                        "Recommended",
                    ),
                    _ => (
                        "hexu",
                        "Start the local service that runs your agents.",
                        "Installed",
                    ),
                };
                setting_row(ui, p, title, detail, |ui| {
                    badge(
                        ui,
                        p,
                        if self.action().is_none() {
                            Tone::Success
                        } else {
                            Tone::Info
                        },
                        status,
                    );
                });
                row_rule(ui, p);
                // The card above that installs the app brings the CLI along.
                let offered = !state.config.dismiss_self_install && state.hexu_updates.installer.plan.is_some();
                if self.offers_cli_install() && !offered {
                    let detail = "It installs and updates the hexu daemon.";
                    setting_row(ui, p, "The hexu CLI is not installed", detail, |ui| {
                        if choose(ui, "Install hexu CLI") {
                            self.install_cli(ui.ctx());
                        }
                    });
                    row_rule(ui, p);
                }
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(8.0, 6.0);
                    let desktop = matches!(&state.connection, ConnectionState::Connected(info) if info.desktop_managed);
                    if let Some(s) = &self.survey {
                        let other = if current == Runtime::StandardPaseo {
                            Runtime::Hexu
                        } else {
                            Runtime::StandardPaseo
                        };
                        if self.remote_connected && self.selected.is_none() && choose(ui, "Use this computer") {
                            self.selected = Some(s.preferred());
                        }
                        let can_use = self.active().is_none()
                            && (other == Runtime::Hexu || s.found.info(other).installed)
                            || self.active().is_some()
                                && s.pid.is_some()
                                && !desktop
                                && (s.switched || other == Runtime::Hexu && !s.needs_install())
                            || self.connected == Some(other);
                        if can_use && choose(ui, &format!("Use {}", other.short_label())) {
                            self.selected = Some(other);
                            self.error = None;
                        }
                    }
                    if choose(ui, "Connect to another computer") {
                        self.remote = true;
                        self.error = None;
                    }
                });
            }
        });
        ui.add_space(12.0);
        if let Some(error) = self.error.as_deref().filter(|_| self.action().is_some() || self.offers_cli_install()) {
            notice(ui, p, Icon::CircleAlert, Tone::Danger, error);
        } else if self.action().is_some() {
            ui.add(
                egui::Label::new(muted(
                    p,
                    "You can skip this step and connect later in Settings → Connection.",
                ))
                .wrap(),
            );
        }
        if let Some(choice) = self.confirm {
            let title = format!("Switch to {}?", choice.short_label());
            let content = |ui: &mut Ui| {
                ui.add(
                    egui::Label::new(muted(
                        p,
                        "This stops the current service and interrupts all agents working on this computer. Projects and conversations stay in place.",
                    ))
                    .wrap(),
                );
                if choice == Runtime::StandardPaseo {
                    ui.add_space(8.0);
                    notice(ui, p, Icon::TriangleAlert, Tone::Warning, hexu_cli::standard_paseo_notice());
                }
            };
            let ok = TextButton::new(ButtonKind::Danger, "Switch");
            if let Some(yes) = confirm_dialog(ui.ctx(), p, "setup_daemon", 420.0, &title, content, ok) {
                self.confirm = None;
                if yes {
                    self.start(ui.ctx(), choice, true);
                }
            }
        }
    }
}

fn install_error(err: &hexu_cli::Trouble) -> String {
    match err {
        hexu_cli::Trouble::Missing => err.display_message().to_owned(),
        hexu_cli::Trouble::Failed(raw) => {
            let (message, hint) = hexu_cli::split_hint(raw.trim());
            let detail = message
                .strip_prefix("hexu update failed: ")
                .unwrap_or(message)
                .trim_end_matches('.');
            if detail.is_empty() {
                return OFFLINE.to_owned();
            }
            let lower = detail.to_ascii_lowercase();
            if lower.contains("cannot reach")
                || lower.contains("timed out")
                || lower.contains("no answer")
                || lower.contains("connection broke")
            {
                format!("{OFFLINE} ({detail}){hint}")
            } else {
                format!("We couldn’t install hexu: {detail}.{hint}")
            }
        }
    }
}

/// The first line of `detail`, short enough for a notice.
fn reason(detail: &str) -> String {
    let line = detail.trim().lines().next().unwrap_or_default();
    line.trim_end_matches('.').chars().take(200).collect()
}

/// A release, network or disk problem. The caller cannot tell them apart, so the reason is shown.
fn cli_install_error(detail: &str) -> String {
    format!(
        "We couldn’t install the hexu CLI: {}. Check your internet connection and free disk space, then retry.",
        reason(detail)
    )
}

/// Why the service did not start, with the hint of `hexu` on a line of its own.
fn start_error(detail: &str) -> String {
    let (message, hint) = hexu_cli::split_hint(detail);
    let text = message.to_lowercase();
    if ["in use", "eaddrinuse", "already used"].iter().any(|busy| text.contains(busy)) {
        return format!("{BUSY}{hint}");
    }
    match reason(message.strip_prefix("hexu start failed: ").unwrap_or(message)) {
        why if why.is_empty() => format!("{START_FAILED}{hint}"),
        why => format!("{START_FAILED} ({why}){hint}"),
    }
}

fn start(
    choice: Runtime,
    confirmed: bool,
    expected_pid: Option<u32>,
    send: &dyn Fn(Event),
) -> Result<String, String> {
    if cfg!(test) {
        return Err(START_FAILED.to_owned());
    }
    let survey = probe();
    let cli = HexuCli::default();
    let starting_local = survey.found.active.is_none() && survey.url.is_none();
    if survey.launcher_missing && (confirmed || starting_local && choice == Runtime::Hexu) {
        send(Event::Status(crate::self_install::CLI_DOWNLOAD_PROGRESS));
        crate::self_install::install_local_cli().map_err(|detail| cli_install_error(&detail))?;
        send(Event::CliInstalled);
    }
    if confirmed {
        let local = hexu_cli::look().map_err(|_| START_FAILED.to_owned())?;
        if expected_pid.is_none() || local.report.pid() != expected_pid || survey.pid != expected_pid {
            return Err(START_FAILED.to_owned());
        }
        send(Event::Status("Switching services"));
        match choice {
            Runtime::Hexu if !local.report.runs_hexu() => hexu_cli::switch(&local),
            Runtime::StandardPaseo => hexu_cli::go_back(local.earlier.as_deref().ok_or_else(|| START_FAILED.to_owned())?),
            _ => return Err(START_FAILED.to_owned()),
        }
        .map_err(|detail| start_error(&detail))?;
    } else if starting_local {
        if choice == Runtime::Hexu && survey.needs_install() {
            send(Event::Status("Downloading and verifying hexu"));
            hexu_cli::install_for_setup(&cli).map_err(|err| install_error(&err))?;
        }
        send(Event::Status("Starting the local service"));
        if choice == Runtime::StandardPaseo || survey.launcher_missing && !survey.needs_install() {
            let bin = survey.found.info(choice).binary.as_deref().ok_or_else(|| START_FAILED.to_owned())?;
            cli.run_standard_paseo(bin, &["start"], true)
                .map_err(|detail| start_error(&detail))?;
        } else {
            let started = cli.start().map_err(|e| start_error(e.display_message()))?;
            if let Some(url) = local_url(started.listen.as_deref().unwrap_or(&started.endpoint)) {
                return Ok(url);
            }
        }
    }
    Ok(lock_url().or(survey.url).unwrap_or_else(|| DEFAULT_DAEMON_URL.into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fresh_machines_offer_native_install_even_without_paseo_data() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        let mut daemon = Daemon::default();
        daemon.poll(&ctx, &mut state);
        assert_eq!(daemon.chosen(), Runtime::Hexu);
        assert_eq!(daemon.primary(), Some("Install and start"));
        daemon.run(&ctx, &mut state);
        assert!(!daemon.busy());
        assert_eq!(
            start(Runtime::Hexu, false, None, &|_| panic!()),
            Err(START_FAILED.to_owned())
        );
        assert_eq!(local_url("0.0.0.0:7791").as_deref(), Some("ws://127.0.0.1:7791/ws"));
        assert_eq!(local_url("bad"), None);
    }

    #[test]
    fn install_error_surfaces_cli_reason_without_blaming_network() {
        let missing_release = hexu_cli::Trouble::Failed("hexu update failed: no release found for windows-x64".into());
        let text = install_error(&missing_release);
        assert!(text.contains("no release found for windows-x64"), "{text}");
        assert!(!text.contains("internet connection"), "{text}");

        let unreachable = hexu_cli::Trouble::Failed("hexu update failed: cannot reach github.com (check the network and try again)".into());
        let text = install_error(&unreachable);
        assert!(text.starts_with(OFFLINE), "{text}");
        assert!(text.contains("cannot reach github.com"), "{text}");

        assert_eq!(
            install_error(&hexu_cli::Trouble::Missing),
            "The hexu CLI is not installed on this computer."
        );
    }

    #[test]
    fn start_errors_name_a_taken_port_and_keep_other_reasons() {
        let taken = "hexud daemon start failed; 127.0.0.1:6767 is already used by another program";
        assert_eq!(start_error(taken), BUSY);
        assert_eq!(start_error("listen EADDRINUSE: address already in use"), BUSY);
        assert_eq!(start_error(""), START_FAILED);
        let text = start_error("sandbox none needs Linux.\nmore");
        assert_eq!(text, format!("{START_FAILED} (sandbox none needs Linux)"));
    }

    #[test]
    fn the_hint_of_hexu_stays_with_a_shortened_error() {
        let long = "x".repeat(300);
        let text = start_error(&format!("hexu start failed: {long}\nHint: run hexu doctor"));
        assert_eq!(text, format!("{START_FAILED} ({})\nHint: run hexu doctor", "x".repeat(200)));
        let taken = "hexu start failed: 127.0.0.1:6767 is already used by another program\nHint: stop paseo.service";
        assert_eq!(start_error(taken), format!("{BUSY}\nHint: stop paseo.service"));

        let untrusted = hexu_cli::Trouble::Failed(
            "hexu update failed: the certificate of github.com is not trusted\nHint: set SSL_CERT_FILE".into(),
        );
        assert_eq!(
            install_error(&untrusted),
            "We couldn’t install hexu: the certificate of github.com is not trusted.\nHint: set SSL_CERT_FILE"
        );

        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        let mut daemon = Daemon::default();
        daemon.poll(&ctx, &mut state);
        let (tx, rx) = mpsc::channel();
        daemon.worker = Some(rx);
        assert!(tx.send(Event::Failed(text.clone())).is_ok());
        daemon.poll(&ctx, &mut state);
        assert_eq!(daemon.error.as_deref(), Some(text.as_str()));
    }

    #[test]
    fn installation_shows_progress_and_recovers_without_starting_a_service() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        let mut daemon = Daemon::default();
        daemon.poll(&ctx, &mut state);
        let (tx, rx) = mpsc::channel();
        daemon.worker = Some(rx);
        assert!(tx.send(Event::Status("Downloading")).is_ok());
        daemon.poll(&ctx, &mut state);
        assert_eq!(daemon.status, Some("Downloading"));
        assert!(daemon.busy());
        assert!(tx.send(Event::Failed(BUSY.to_owned())).is_ok());
        daemon.poll(&ctx, &mut state);
        assert!(!daemon.busy() && daemon.can_skip());
        assert_eq!(daemon.primary(), Some("Retry"));
        assert_eq!(daemon.error.as_deref(), Some(BUSY));
        daemon.remote = true;
        daemon.address = "bad address".into();
        daemon.run(&ctx, &mut state);
        assert!(daemon.error.is_some());
        assert_eq!(daemon.primary(), Some("Connect"));
        assert_eq!(daemon.address, "bad address");
    }

    #[test]
    fn connected_local_setup_offers_cli_install_and_keeps_offline_error() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        state.connection = ConnectionState::Connected(Default::default());
        let mut daemon = Daemon::default();
        daemon.poll(&ctx, &mut state);
        daemon.survey.as_mut().unwrap().launcher_missing = true;
        assert!(daemon.offers_cli_install());
        assert_eq!(daemon.primary(), None);

        daemon.install_cli(&ctx);
        assert_eq!(daemon.status, Some(crate::self_install::CLI_DOWNLOAD_PROGRESS));
        daemon.poll(&ctx, &mut state);
        let error = daemon.error.as_deref().unwrap();
        assert!(error.contains("disabled in tests"), "{error}");
        assert!(daemon.offers_cli_install());
        daemon.remote = true;
        assert!(!daemon.offers_cli_install());
    }

    #[test]
    fn existing_service_is_kept_and_switches_require_confirmation() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        let mut daemon = Daemon::default();
        state.connection = ConnectionState::Connected(Default::default());
        daemon.poll(&ctx, &mut state);
        assert_eq!(daemon.primary(), None);
        assert_eq!(daemon.chosen(), Runtime::StandardPaseo);
        daemon.selected = Some(Runtime::Hexu);
        daemon.run(&ctx, &mut state);
        assert_eq!(daemon.confirm, Some(Runtime::Hexu));
        assert!(daemon.worker.is_none());
    }
}
