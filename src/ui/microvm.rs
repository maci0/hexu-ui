use super::detail_render::code_well_frame;
use super::plugins::PAGE_WIDTH;
use super::settings::{
    SettingsAction, field_label, row_rule, section_gap, section_heading, setting_row, setting_row_with, slider_row, status_row_with,
};
use super::widgets::{
    ButtonKind, CONTROL_HEIGHT, FieldStyle, FxHasher, IconButton, TextButton, Tone, badge,
    badge_width, busy_button, card, command_box, confirm_dialog, copy_button, fact_row, fold_row,
    frame_ctx_uid, frame_render_metrics, growing_field_with_id, label_at, loading_mark,
    loading_row, muted, notice, page, page_header, paint_icon, segmented_control, text_field,
    wrapped_galley,
};
use crate::display::home_relative;
use crate::icons::Icon;
use crate::microvm::smol::{self, Action, Status};
use crate::microvm::{self, Check, CheckStatus, DEFAULT_IMAGE, DEFAULT_IMAGE_VERSION, Job, Panel, Runtime, Settings, Setup};
use crate::state::{ActiveView, AppState, ConnectionState};
use crate::theme::{Palette, ui_font, ui_mono, ui_px, ui_row};
use crate::toast::Toast;
use egui::{Align, Id, Layout, Pos2, RichText, Sense, Ui, Vec2};
use fastframe_fonts::Weight;
use std::cell::RefCell;
use std::hash::Hasher as _;
use std::path::Path;
use std::sync::Arc;

const CHECKING_SMOLVM: &str = "Checking smolvm";
const GUIDE: &str = "https://github.com/hexuai/hexu/blob/main/docs/research/agent-microvms.md";
const LOGIN_GUIDE: &str = "https://github.com/hexuai/hexu/blob/main/docs/research/agent-microvms.md#log-in-inside-the-machine";
const LOCAL_BUILD: &str = "https://github.com/hexuai/hexu/blob/main/docs/research/agent-microvms.md#build-an-image-with-tools";
const ALPINE_NOTICE: &str = "The default image is Alpine Linux. Programs that need glibc do not run there, and Git, curl and ripgrep are missing.";

fn guide_link_button(ui: &mut Ui, p: &Palette, label: &str, url: &str) -> Option<String> {
    let err_id = ui.make_persistent_id(("guide-link-err", url));
    if TextButton::new(ButtonKind::Secondary, label).icon(Icon::ExternalLink).show(ui, p).clicked() {
        match crate::browser::open_link(ui.ctx(), url, None, false) {
            Ok(()) => ui.data_mut(|d| d.remove::<String>(err_id)),
            Err(reason) => ui.data_mut(|d| {
                d.insert_temp(err_id, reason);
            }),
        }
    }
    ui.data(|d| d.get_temp::<String>(err_id))
}

fn guide_button(ui: &mut Ui, p: &Palette, label: &str, url: &str) {
    if let Some(reason) = guide_link_button(ui, p, label, url) {
        ui.add_space(6.0);
        notice(ui, p, Icon::TriangleAlert, Tone::Warning, &reason);
    }
}

fn default_image_details(ui: &mut Ui, p: &Palette) {
    ui.add(
        egui::Label::new(muted(
            p,
            format!("OpenCode {DEFAULT_IMAGE_VERSION} under the MIT license, a download of about 141 MB:"),
        ))
        .wrap(),
    );
    ui.add_space(4.0);
    ui.add(egui::Label::new(RichText::new(DEFAULT_IMAGE).font(ui_mono(12.0)).color(p.foreground_muted))
        .wrap().selectable(true));
}

fn image_field(ui: &mut Ui, p: &Palette, cfg: &mut Settings) -> bool {
    let is_default = cfg.image == DEFAULT_IMAGE;
    field_label(ui, p, "Image");
    let mut custom = String::new();
    let value = if is_default { &mut custom } else { &mut cfg.image };
    let (changed, reset) = ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let reset = TextButton::new(ButtonKind::Secondary, "Reset to default").enabled(!is_default);
        let width = (ui.available_width() - reset.width(ui) - 8.0).max(80.0);
        let style = FieldStyle { mono: true, ..Default::default() };
        let changed = text_field(ui, p, "Image", value, "Default image", width, style).changed();
        let reset_clicked = reset
            .show(ui, p)
            .on_disabled_hover_text("Already using the default image")
            .clicked();
        (changed, reset_clicked)
    }).inner;
    if changed && is_default && !custom.trim().is_empty() {
        cfg.image = custom;
    }
    if reset || (changed && cfg.image.trim().is_empty()) {
        cfg.reset_image();
    }
    changed || reset
}

fn image_release(ui: &mut Ui, p: &Palette) {
    let id = ui.make_persistent_id("opencode-release");
    let job: Option<Job<Option<semver::Version>>> = ui.data(|d| d.get_temp(id));
    let busy = job.as_ref().is_some_and(|job| job.get().is_none());
    let found = job.as_ref().and_then(|job| job.get());
    let detail = match found {
        Some(Ok(Some(version))) => format!("OpenCode {version} is out. To use it, verify its OCI digest and enter the pinned reference as the image."),
        Some(Ok(None)) => format!("OpenCode {DEFAULT_IMAGE_VERSION} in the default image is the newest release."),
        Some(Err(reason)) => format!("Could not check for a newer release: {reason}"),
        None => format!("The default image contains OpenCode {DEFAULT_IMAGE_VERSION}."),
    };
    let color = if matches!(found, Some(Err(_))) {
        p.status_text(p.status_danger, p.surface1)
    } else {
        p.foreground_muted
    };
    let mut check = false;
    setting_row_with(ui, p, ("OpenCode release", &detail, color), |ui| {
        let button = TextButton::new(ButtonKind::Secondary, if busy { "Checking" } else { "Check for updates" });
        check = busy_button(button.enabled(!busy), busy).show(ui, p).clicked();
    });
    if check {
        let job = microvm::check_image_release(ui.ctx().clone());
        ui.data_mut(|d| d.insert_temp(id, job));
    }
    if let Some(Ok(Some(version))) = found {
        ui.add_space(8.0);
        guide_button(ui, p, &format!("OpenCode {version} release"),
            &format!("https://github.com/anomalyco/opencode/releases/tag/v{version}"));
    }
}

fn alpine_notice(ui: &mut Ui, p: &Palette) {
    notice(ui, p, Icon::TriangleAlert, Tone::Warning, ALPINE_NOTICE);
}

fn image_test(ui: &mut Ui, p: &Palette, cfg: &Settings) {
    let id = ui.make_persistent_id("opencode-test-run");
    let job: Option<Job<String>> = ui.data(|d| d.get_temp(id));
    let busy = job.as_ref().is_some_and(|job| job.get().is_none());
    let setup: Option<Job<Setup>> = ui.data(|d| d.get_temp(setup_id()));
    let runtime = setup.as_ref().and_then(|job| job.get())
        .and_then(|result| result.as_ref().ok()).and_then(|setup| setup.runtime().ok());
    let mut run = false;
    let detail = "Prints the OpenCode version in an empty project with Protect host. Needs no sign-in.";
    setting_row(ui, p, "Test run", detail, |ui| {
        let button = TextButton::new(ButtonKind::Secondary, if busy { "Running" } else { "Run test" });
        let button = busy_button(button.enabled(runtime.is_some() && !busy), busy).show(ui, p);
        run = button.on_disabled_hover_text(if busy { "Test is already running" } else { "smolvm has to pass the system checks first" }).clicked();
    });
    if run && let Some(runtime) = runtime {
        let job = microvm::test_run(ui.ctx().clone(), runtime.clone(), cfg.clone());
        ui.data_mut(|d| d.insert_temp(id, job));
    }
    if let Some(result) = job.as_ref().and_then(|job| job.get()) {
        ui.add_space(12.0);
        output_card(ui, p, result);
    }
}

fn inventory_id() -> Id {
    Id::unique("microvm/inventory")
}

fn inventory(ctx: &egui::Context, refresh: bool) -> Job<Runtime> {
    let id = inventory_id();
    if !refresh && let Some(job) = ctx.data(|d| d.get_temp(id)) {
        return job;
    }
    let job = microvm::check(ctx.clone());
    ctx.data_mut(|d| d.insert_temp(id, job.clone()));
    job
}

#[cfg(test)]
pub(super) fn set_inventory(ctx: &egui::Context, found: Result<Runtime, String>) {
    ctx.data_mut(|d| d.insert_temp(inventory_id(), Job::from(std::sync::OnceLock::from(found))));
}

fn resolve<'a>(job: &'a Job<Runtime>, cfg: &Settings) -> Result<&'a Runtime, &'a str> {
    let runtime = job.get().ok_or(CHECKING_SMOLVM)?.as_ref().map_err(String::as_str)?;
    runtime.policy(cfg)?;
    Ok(runtime)
}

fn limits(ui: &mut Ui, p: &Palette, limits: &mut smol::Limits) -> bool {
    use smol::Limits;
    let default = Limits::default();
    let mut changed = false;
    // Memory is kept in MiB and shown in GB. `size` is how much of the kept unit one of the shown makes.
    for (title, description, field, range, reset, size, step, unit) in [
        ("CPUs", "Processors that a new machine may use.", &mut limits.cpus, Limits::CPUS, default.cpus, 1.0, 1.0, ""),
        ("Memory", "Memory that a new machine may use.", &mut limits.memory_mib, Limits::MEMORY, default.memory_mib, 1024.0, 0.5, " GB"),
        ("Disk", "Room for the image and the files of a new machine.", &mut limits.disk_gib, Limits::DISK, default.disk_gib, 1.0, 1.0, " GB"),
    ] {
        row_rule(ui, p);
        let shown = |value: u32| value as f32 / size;
        let mut value = shown(*field);
        let range = shown(*range.start())..=shown(*range.end());
        if slider_row(ui, p, (title, description), &mut value, range, shown(reset), (step, unit)) {
            *field = (value * size) as u32;
            changed = true;
        }
    }
    changed
}

#[derive(Default)]
pub(crate) struct InstallView {
    pub unavailable: Option<&'static str>,
    pub running: bool,
    pub terminal: bool,
    pub status: Option<Result<(), String>>,
}

fn setup_id() -> Id {
    Id::unique("microvm/setup")
}

pub(crate) fn refresh_setup(ctx: &egui::Context) {
    let job = microvm::check_setup(ctx.clone());
    ctx.data_mut(|d| {
        d.insert_temp(setup_id(), job);
        d.remove::<Job<Runtime>>(inventory_id());
    });
}

/// The name of a check and what it found. `is_next` marks the one to fix first.
fn check_line(ui: &mut Ui, p: &Palette, check: &Check, is_next: bool) {
    const TEXT_LEFT: f32 = 24.0;
    let (icon, tone) = match check.status {
        CheckStatus::Done => (Icon::CircleCheck, Tone::Success),
        CheckStatus::Missing => (Icon::TriangleAlert, Tone::Warning),
        CheckStatus::Failed => (Icon::CircleX, Tone::Danger),
        CheckStatus::Unknown => (Icon::Info, Tone::Info),
    };
    let width = ui.available_width();
    let badge_room = if is_next { badge_width(ui, "Next step") + 12.0 } else { 0.0 };
    let mut job = egui::text::LayoutJob::default();
    job.wrap.max_width = (width - TEXT_LEFT - badge_room).max(40.0);
    for (text, weight, color) in [(check.label, Weight::Medium, p.foreground), ("  ", Weight::Regular, p.foreground), (check.detail, Weight::Regular, p.foreground_muted)] {
        job.append(text, 0.0, egui::TextFormat::simple(ui_font(weight, 13.0), color));
    }
    let galley = ui.painter().layout_job(job);
    let middle = galley.rows.first().map_or(18.0, |row| row.size.y) * 0.5;
    let height = if is_next {
        galley.size().y.max(ui_row(20.0))
    } else {
        galley.size().y
    };
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
    paint_icon(ui, icon, rect.min + egui::vec2(8.0, middle), 16.0, p.status_text(tone.color(p), p.surface1));
    label_at(ui, rect.min + egui::vec2(TEXT_LEFT, 0.0), galley);
    if is_next {
        let line = egui::Rect::from_center_size(egui::pos2(rect.center().x, rect.top() + middle), egui::vec2(width, ui_row(20.0)));
        let layout = Layout::right_to_left(Align::Center);
        badge(&mut ui.new_child(egui::UiBuilder::new().max_rect(line).layout(layout)), p, tone, "Next step");
    }
}

fn setup_checks(ui: &mut Ui, p: &Palette, cfg: &Settings, view: &InstallView, action: &mut SettingsAction) {
    let ctx = ui.ctx().clone();
    let mut job: Option<Job<Setup>> = ctx.data(|d| d.get_temp(setup_id()));
    if job.is_none() {
        refresh_setup(&ctx);
        job = ctx.data(|d| d.get_temp(setup_id()));
    }
    let answer = job.as_ref().and_then(|job| job.get());
    setting_row(ui, p, "System checks", "What microVMs need on this computer.", |ui| {
        if TextButton::new(ButtonKind::Secondary, "Recheck").icon(Icon::RefreshCw)
            .enabled(answer.is_some()).show(ui, p).clicked()
        {
            refresh_setup(&ctx);
        }
    });
    ui.add_space(12.0);
    let setup = match answer {
        Some(Ok(setup)) => Some(setup),
        Some(Err(error)) => {
            notice(ui, p, Icon::CircleAlert, Tone::Danger, error);
            None
        }
        None => {
            loading_row(ui, p, "Checking this computer");
            None
        }
    };
    if let Some(setup) = setup {
        show_checks(ui, p, cfg, setup);
    }
    show_install(ui, p, setup, view, action);
}

fn show_checks(ui: &mut Ui, p: &Palette, cfg: &Settings, setup: &Setup) {
    let next = setup.checks.iter().find(|check| matches!(check.status, CheckStatus::Missing | CheckStatus::Failed));
    for (at, check) in setup.checks.iter().enumerate() {
        ui.add_space(if at > 0 { 8.0 } else { 0.0 });
        check_line(ui, p, check, next.is_some_and(|next| next.id == check.id));
    }
    if let Ok(runtime) = setup.runtime()
        && let Err(reason) = runtime.policy(cfg)
    {
        ui.add_space(12.0);
        notice(ui, p, Icon::TriangleAlert, Tone::Warning, reason);
    }
}

fn show_install(ui: &mut Ui, p: &Palette, setup: Option<&Setup>, view: &InstallView, action: &mut SettingsAction) {
    let install = setup.and_then(|setup| setup.install.as_ref());
    let is_missing = setup.is_some_and(|setup| setup.checks.first().is_some_and(|c| c.status == CheckStatus::Missing));
    if install.is_none() && !is_missing && !view.running && !view.terminal && view.status.is_none() {
        return;
    }
    row_rule(ui, p);
    let confirmation = ui.make_persistent_id("confirm-smolvm-install");
    let available = view.unavailable.is_none() && !view.running;
    let (detail, color) = match (&view.status, view.unavailable) {
        _ if view.running => ("Installation is running in the terminal.", p.foreground_muted),
        (Some(Err(error)), _) => (error.as_str(), p.status_text(p.status_danger, p.surface1)),
        (Some(Ok(())), _) => ("The command finished.", p.foreground_muted),
        _ if install.is_none() => ("There is no guided install for this system and processor.", p.foreground_muted),
        (None, Some(reason)) => (reason, p.foreground_muted),
        (None, None) => ("Runs the command below in a local terminal.", p.foreground_muted),
    };
    setting_row_with(ui, p, ("Install smolvm", detail, color), |ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        if install.is_some() {
            let label = if view.running { "Installing" } else if view.status.is_some() { "Try again" } else { "Install" };
            let button = busy_button(TextButton::new(ButtonKind::Primary, label).enabled(available), view.running).show(ui, p);
            if button.on_disabled_hover_text(view.unavailable.unwrap_or("Installation is running in the terminal")).clicked() {
                ui.data_mut(|d| d.insert_temp(confirmation, true));
            }
        }
        if view.terminal && TextButton::new(ButtonKind::Secondary, "Show terminal").show(ui, p).clicked() {
            action.view_microvm_terminal = true;
        }
    });
    let Some(install) = install else { return };
    ui.add_space(8.0);
    let id = ui.make_persistent_id("smolvm-install-command");
    let mut open = ui.data(|d| d.get_temp(id)).unwrap_or(false);
    fold_row(ui, p, &format!("Command for {}", install.shell), &mut open, |_| {});
    ui.data_mut(|d| d.insert_temp(id, open));
    if open {
        ui.add_space(6.0);
        command_box(ui, p, &install.command);
    }
    if ui.data(|d| d.get_temp(confirmation)).unwrap_or(false) {
        if !available {
            ui.data_mut(|d| d.remove::<bool>(confirmation));
            return;
        }
        let answer = confirm_dialog(
            ui.ctx(), p, "microvm/confirm-install", ui_row(440.0), "Install smolvm?",
            |ui| {
                ui.add(
                    egui::Label::new(muted(
                        p,
                        "Hexu opens a local terminal and runs the command shown on this page. If it asks for your password, enter it in that terminal.",
                    ))
                    .wrap(),
                );
            },
            TextButton::new(ButtonKind::Primary, "Run in terminal"),
        );
        if answer.is_some() {
            ui.data_mut(|d| d.remove::<bool>(confirmation));
        }
        if answer == Some(true) {
            action.install_microvm = Some(install.clone());
        }
    }
}

pub(super) fn settings(ui: &mut Ui, p: &Palette, cfg: &mut Settings, view: &InstallView, action: &mut SettingsAction) {
    row_rule(ui, p);
    setup_checks(ui, p, cfg, view, action);
    row_rule(ui, p);
    let detail = "One-shot uses a new machine for each task. Persistent keeps one for the workspace.";
    setting_row(ui, p, "Default session", detail, |ui| {
        if let Some(mode) = segmented_control(ui, p, &[(false, "One-shot"), (true, "Persistent")], cfg.persistent) {
            cfg.persistent = mode;
            action.config_changed = true;
        }
    });
    row_rule(ui, p);
    let detail = "Protect host shares files read-only. Guests can see hidden files.";
    setting_row(ui, p, "Workspace", detail, |ui| {
        if let Some(value) = segmented_control(ui, p, &[(false, "Protect host"), (true, "Read-write")], cfg.writable) {
            cfg.writable = value;
            action.config_changed = true;
        }
    });
    row_rule(ui, p);
    let detail = "Allow gives guests a network with private addresses blocked.";
    setting_row(ui, p, "Network", detail, |ui| {
        if let Some(value) = segmented_control(ui, p, &[(false, "Allow"), (true, "Offline")], cfg.offline) {
            cfg.offline = value;
            action.config_changed = true;
        }
    });
    if !cfg.offline {
        ui.add_space(12.0);
        let text = "Agents can read hidden workspace files such as .env and send their contents over the network.";
        notice(ui, p, Icon::TriangleAlert, Tone::Warning, text);
    }
    action.config_changed |= limits(ui, p, &mut cfg.limits);
    row_rule(ui, p);
    let mut field = |label: &str, value: &mut String, hint: &str| {
        field_label(ui, p, label);
        action.config_changed |= text_field(
            ui,
            p,
            label,
            value,
            hint,
            ui.available_width(),
            FieldStyle {
                mono: true,
                ..Default::default()
            },
        )
        .changed();
        ui.add_space(12.0);
    };
    field(
        "Command as a JSON list, with the task added at its end",
        &mut cfg.harness,
        "Non-interactive command",
    );
    match serde_json::from_str::<Vec<String>>(&cfg.harness) {
        Ok(argv) if !argv.is_empty() => {}
        Ok(_) => {
            notice(ui, p, Icon::TriangleAlert, Tone::Warning, "Command must include at least one argument.");
            ui.add_space(12.0);
        }
        Err(_) => {
            notice(ui, p, Icon::CircleAlert, Tone::Danger, "Command must be a valid JSON array of strings, e.g. [\"opencode\", \"run\"].");
            ui.add_space(12.0);
        }
    }
    action.config_changed |= image_field(ui, p, cfg);
    if cfg.image == DEFAULT_IMAGE {
        ui.add_space(8.0);
        default_image_details(ui, p);
        ui.add_space(12.0);
        alpine_notice(ui, p);
        row_rule(ui, p);
        image_test(ui, p, cfg);
        row_rule(ui, p);
        image_release(ui, p);
    }
    row_rule(ui, p);
    let mut link_errors = Vec::new();
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = egui::Vec2::splat(8.0);
        for (label, url) in [
            ("Login guide", LOGIN_GUIDE),
            ("Optional local build", LOCAL_BUILD),
            ("Setup and isolation limits", GUIDE),
        ] {
            if let Some(reason) = guide_link_button(ui, p, label, url) {
                link_errors.push(reason);
            }
        }
    });
    for reason in link_errors {
        ui.add_space(6.0);
        notice(ui, p, Icon::TriangleAlert, Tone::Warning, &reason);
    }
}

fn local_workspace(state: &AppState) -> bool {
    state.config.microvm.enabled
        && state.new_workspace.workspace_id.is_some()
        && matches!(state.connection, ConnectionState::Connected(_))
        && state.is_local_host()
        && !state.new_agent_folder().is_empty()
}

/// Why the draft cannot run in a microVM.
pub(super) enum Blocked {
    /// smolvm is not ready, which the MicroVM settings help with.
    Setup(String),
    Other(String),
}

impl Blocked {
    pub(super) fn reason(&self) -> &str {
        match self {
            Blocked::Setup(reason) | Blocked::Other(reason) => reason,
        }
    }
}

fn draft_runtime(ctx: &egui::Context, state: &AppState) -> Result<Runtime, Blocked> {
    let old = || state.microvm.target.as_ref().map(|(_, _, folder)| home_relative(Path::new(folder)));
    let other = |reason: &str| Err(Blocked::Other(reason.to_owned()));
    if !local_workspace(state) {
        return other("Open a workspace on this computer first");
    }
    if state.microvm.busy() {
        let folder = old().unwrap_or_else(|| "another workspace".to_owned());
        return other(&format!("A microVM agent is still running in {folder}"));
    }
    if state.composer_microvm.busy() || state.manager_microvm_busy() {
        return other("A workspace machine is already busy");
    }
    if !state.new_workspace_images.is_empty() {
        return other("MicroVM agents do not support image attachments");
    }
    if state.new_workspace.fork_context.is_some() {
        return other("MicroVM agents cannot continue a fork");
    }
    let job = inventory(ctx, false);
    if job.get().is_none() {
        return other(CHECKING_SMOLVM);
    }
    resolve(&job, &state.config.microvm)
        .cloned()
        .map_err(|reason| Blocked::Setup(reason.to_owned()))
}

pub(super) fn draft_blocked(ctx: &egui::Context, state: &AppState) -> Option<Blocked> {
    draft_runtime(ctx, state).err()
}

/// Starts the message of the New workspace page as a microVM job and shows its page.
/// It never falls back to an agent on the host.
pub(crate) fn run_draft(ctx: &egui::Context, state: &mut AppState, prompt: String) {
    let runtime = match draft_runtime(ctx, state) {
        Ok(runtime) => runtime,
        Err(blocked) => return state.show_toast(Toast::warning(blocked.reason())),
    };
    if let Err(reason) = microvm::validate_prompt(&prompt) {
        return state.show_toast(Toast::warning(reason));
    }
    let Some(workspace) = state.new_workspace.workspace_id.clone() else {
        return;
    };
    let folder = state.new_agent_folder().to_owned();
    let cfg = &state.config.microvm;
    let mut panel = Panel {
        target: Some((state.daemon_url.clone(), workspace, folder.clone())),
        persistent: cfg.persistent,
        run_when_ready: cfg.persistent,
        prompt: prompt.clone(),
        ..Default::default()
    };
    if !cfg.persistent {
        panel.result = Some(microvm::launch(ctx.clone(), runtime, cfg.clone(), folder, prompt));
    }
    state.microvm = panel;
    state.new_workspace.prompt.clear();
    ctx.request_repaint();
}

pub(super) fn confirm_destroy(ctx: &egui::Context, p: &Palette, pending: &mut Option<String>, name: &str) -> bool {
    if pending.as_deref() != Some(name) {
        *pending = None;
        return false;
    }
    let answer = confirm_dialog(
        ctx,
        p,
        "microvm/destroy",
        ui_row(440.0),
        "Destroy workspace machine?",
        |ui| {
            ui.add(
                egui::Label::new(muted(
                    p,
                    format!(
                        "This stops {name} and deletes its disks and saved RAM. Changes to shared host files remain."
                    ),
                ))
                .wrap(),
            );
        },
        TextButton::new(ButtonKind::Danger, "Destroy machine"),
    );
    if answer.is_some() {
        *pending = None;
    }
    answer == Some(true)
}

/// What the machine of a workspace is asked to do, with the words shown meanwhile.
fn doing(action: &Action) -> &'static str {
    match action {
        Action::Refresh => CHECKING,
        Action::Create => "Creating the machine",
        Action::Start => "Starting the machine",
        Action::Run(_) => "Running the task",
        Action::Suspend => "Suspending the machine",
        Action::Resume => "Resuming the machine",
        Action::Destroy => "Destroying the machine",
    }
}

const CHECKING: &str = "Checking the machine";

/// Takes the answer of a finished job. Returns whether the machine has to be looked up, which is so
/// at first and after an action that failed.
fn settle(panel: &mut Panel) -> bool {
    let Some(job) = &panel.session else {
        return true;
    };
    let Some(result) = job.get().filter(|_| !panel.settled) else {
        return false;
    };
    panel.settled = true;
    match result {
        Ok(session) => {
            if let Some(text) = &session.output {
                panel.output = Some(Ok(text.clone()));
            }
            panel.machine = Some(job.clone());
            false
        }
        Err(reason) => {
            panel.output = Some(Err(reason.clone()));
            panel.machine = None;
            panel.doing != CHECKING
        }
    }
}

/// The machine of the workspace with its controls. Returns what to do with it, and its name.
fn session_card(ui: &mut Ui, p: &Palette, panel: &mut Panel, rt: &Runtime, cfg: &Settings) -> Option<(Action, Option<String>)> {
    let busy = panel.session.as_ref().is_none_or(|job| job.get().is_none());
    let known = panel.machine.clone();
    let known = known.as_ref().and_then(|job| job.get()).and_then(|result| result.as_ref().ok());
    let machine = known.and_then(|session| session.machine.as_ref());
    let mut action = None;
    let (title, dot) = match machine {
        _ if busy => (panel.doing, p.dot_running),
        Some(machine) => match machine.status {
            Status::Running => ("Running", p.dot_success),
            Status::Suspended => ("Suspended", p.dot_warning),
            Status::Stopped => ("Stopped", p.dot_idle),
        },
        None if known.is_some() => ("No machine yet", p.dot_idle),
        None => ("Machine unknown", p.dot_danger),
    };
    let detail = match machine {
        Some(machine) => format!("{} · {}", machine.name(), machine.limits),
        None if known.is_some() || busy => "It keeps its files from one task to the next.".to_owned(),
        None => "Recheck to continue.".to_owned(),
    };
    let matches = machine.is_none_or(|machine| machine.matches(cfg));
    card(ui, p, |ui| {
        status_row_with(ui, p, (title, &detail, p.foreground_muted, dot), |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            if busy {
                loading_mark(ui, p);
                return;
            }
            if IconButton::new(Icon::RefreshCw, "Recheck machine").show(ui, p).clicked() {
                action = Some(Action::Refresh);
            }
            let Some(machine) = machine else {
                let create = TextButton::new(ButtonKind::Primary, "Create and start");
                if known.is_some() && create.show(ui, p).clicked() {
                    action = Some(Action::Create);
                }
                return;
            };
            let (label, icon, enabled, next) = match machine.status {
                Status::Running => ("Suspend", Icon::Pause, rt.smol.ram && machine.branchable, Action::Suspend),
                Status::Suspended => ("Resume", Icon::Play, rt.smol.ram, Action::Resume),
                Status::Stopped => ("Start", Icon::Play, true, Action::Start),
            };
            let button = TextButton::new(ButtonKind::Secondary, label).icon(icon).enabled(matches && enabled);
            let button = button.show(ui, p).on_disabled_hover_text(if matches {
                "Needs a smolvm that can save RAM, and a machine started by it"
            } else {
                "Its settings differ from the current ones"
            });
            if button.clicked() {
                action = Some(next);
            }
            // Not where "Create and start" was.
            if TextButton::new(ButtonKind::Danger, "Destroy").icon(Icon::Trash).show(ui, p).clicked() {
                panel.confirm_destroy = Some(machine.name().to_owned());
            }
        });
        if let Some(machine) = machine.filter(|_| !matches) {
            ui.add_space(12.0);
            let made = machine.configuration();
            let text = format!("This machine was made with other settings: {made}. Restore them or destroy the machine.");
            notice(ui, p, Icon::TriangleAlert, Tone::Warning, &text);
        }
        if !busy && known.is_some() && !rt.smol.ram {
            ui.add_space(8.0);
            ui.add(
                egui::Label::new(muted(
                    p,
                    "This smolvm keeps files only. A newer one can also suspend to RAM.",
                ))
                .wrap(),
            );
        }
    });
    let name = machine.map(|machine| machine.name().to_owned());
    if let Some(name) = &name
        && confirm_destroy(ui.ctx(), p, &mut panel.confirm_destroy, name)
    {
        action = Some(Action::Destroy);
    }
    action.map(|action| (action, name))
}

/// The task with the button that starts it. Returns whether to start.
fn task_card(ui: &mut Ui, p: &Palette, panel: &mut Panel, running: bool, ready: bool) -> bool {
    let prompt = &mut panel.prompt;
    let mut start = false;
    card(ui, p, |ui| {
        ui.add_enabled_ui(!running, |ui| {
            field_label(ui, p, "Task");
            let id = Id::unique("microvm/prompt");
            let field = growing_field_with_id(ui, p, id, prompt, "Describe the task", ui.available_width());
            if std::mem::take(&mut panel.starts_typing) {
                field.request_focus();
            }
        });
        ui.add_space(12.0);
        let enabled = ready && !running && !prompt.trim().is_empty();
        let button_label = if running { "Running" } else { "Run in microVM" };
        let button = busy_button(TextButton::new(ButtonKind::Primary, button_label), running).enabled(enabled);
        let disabled_reason = if running {
            "A task is currently running"
        } else if !ready {
            "Start the workspace machine first"
        } else {
            "Enter a task description first"
        };
        let hint = "The output appears when the task ends. It can take 30 minutes at most.";
        if ui.available_width() < ui_row(420.0) {
            start = button.show(ui, p).on_disabled_hover_text(disabled_reason).clicked();
            ui.add_space(6.0);
            ui.add(egui::Label::new(muted(p, hint)).wrap());
        } else {
            ui.horizontal(|ui| {
                ui.set_min_height(ui_row(CONTROL_HEIGHT));
                ui.spacing_mut().item_spacing.x = 12.0;
                start = button.show(ui, p).on_disabled_hover_text(disabled_reason).clicked();
                ui.add(egui::Label::new(muted(p, hint)).wrap());
            });
        }
    });
    start
}

/// The rules and the size of the machine. Returns whether a limit has changed.
fn machine_card(ui: &mut Ui, p: &Palette, cfg: &mut Settings, running: bool) -> bool {
    let mut changed = false;
    card(ui, p, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        fact_row(ui, p, "Workspace", if cfg.writable { "Agents can edit its files" } else { "Read-only" });
        fact_row(ui, p, "Network", if cfg.offline { "Offline" } else { "Allowed, private addresses blocked" });
        fact_row(ui, p, "Image", if cfg.image == DEFAULT_IMAGE { "Default image" } else { &cfg.image });
        let argv = serde_json::from_str::<Vec<String>>(&cfg.harness);
        fact_row(ui, p, "Command", &argv.map_or_else(|_| cfg.harness.clone(), |argv| argv.join(" ")));
        ui.add_space(6.0);
        let id = ui.make_persistent_id("smolvm-limits");
        let mut open = ui.data(|d| d.get_temp(id)).unwrap_or(false);
        let size = cfg.limits.to_string();
        fold_row(ui, p, "Size of new machines", &mut open, |ui| {
            ui.label(muted(p, size));
        });
        ui.data_mut(|d| d.insert_temp(id, open));
        if open {
            ui.add_enabled_ui(!running, |ui| changed |= limits(ui, p, &mut cfg.limits));
        }
    });
    changed
}

fn image_download_error(error: &str) -> bool {
    let error = error.to_ascii_lowercase();
    ["fetch image:", "pull image:", "image not found in the registry"]
        .iter().any(|marker| error.contains(marker))
}

const OUTPUT_DIRECT_MAX_LINES: usize = 24;
const OUTPUT_DIRECT_MAX_BYTES: usize = 4096;
const OUTPUT_LAYOUT_CACHE_MAX: usize = 4;

#[derive(Clone, Copy, PartialEq, Eq)]
struct OutputLayoutKey {
    text_hash: u64,
    text_len: usize,
    width_q: u32,
    font_size_bits: u32,
    classic_font: bool,
    ctx_uid: u64,
    ppp_bits: u32,
    atlas_generation: u32,
}

#[derive(Clone, Copy)]
struct OutputLineLayout {
    start: usize,
    end: usize,
    y: f32,
    height: f32,
}

struct OutputLayout {
    lines: Vec<OutputLineLayout>,
    total_height: f32,
}

thread_local! {
    static OUTPUT_LAYOUT_CACHE: RefCell<Vec<(OutputLayoutKey, Arc<OutputLayout>)>> =
        const { RefCell::new(Vec::new()) };
    #[cfg(test)]
    static OUTPUT_LAYOUT_BUILDS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    #[cfg(test)]
    static OUTPUT_VISIBLE_ROWS_DRAWN: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn output_hash(text: &str) -> u64 {
    let mut hasher = FxHasher::default();
    hasher.write(text.as_bytes());
    hasher.finish()
}

fn output_layout(ui: &Ui, p: &Palette, text: &str, text_hash: u64, width: f32) -> Arc<OutputLayout> {
    let (ppp_bits, atlas_generation) = frame_render_metrics(ui.ctx());
    let key = OutputLayoutKey {
        text_hash,
        text_len: text.len(),
        width_q: (width.max(0.0) * 2.0).round() as u32,
        font_size_bits: ui_px(12.0).to_bits(),
        classic_font: p.has_classic_font(),
        ctx_uid: frame_ctx_uid(),
        ppp_bits,
        atlas_generation,
    };
    if let Some(hit) = OUTPUT_LAYOUT_CACHE.with_borrow(|cache| {
        cache.iter().find(|(k, _)| *k == key).map(|(_, layout)| Arc::clone(layout))
    }) {
        return hit;
    }
    #[cfg(test)]
    OUTPUT_LAYOUT_BUILDS.set(OUTPUT_LAYOUT_BUILDS.get() + 1);

    let font = ui_mono(12.0);
    let line_h = ui.fonts(|f| f.row_height(&font));
    let wrap_w = width.max(40.0);
    let mut lines = Vec::new();
    let mut y = 0.0_f32;
    let mut offset = 0usize;
    for raw in text.split('\n') {
        let start = offset;
        let end = start + raw.len();
        offset = end + 1;
        let clean = raw.strip_suffix('\r').unwrap_or(raw);
        let height = if clean.is_empty() {
            line_h
        } else {
            let galley = wrapped_galley(ui, clean, font.clone(), p.foreground, wrap_w);
            galley.size().y.max(line_h)
        };
        lines.push(OutputLineLayout {
            start,
            end: start + clean.len(),
            y,
            height,
        });
        y += height;
    }
    let layout = Arc::new(OutputLayout {
        lines,
        total_height: y,
    });
    OUTPUT_LAYOUT_CACHE.with_borrow_mut(|cache| {
        if cache.len() >= OUTPUT_LAYOUT_CACHE_MAX {
            cache.remove(0);
        }
        cache.push((key, Arc::clone(&layout)));
    });
    layout
}

fn output_card(ui: &mut Ui, p: &Palette, result: &Result<String, String>) {
    let (tone, status, text) = match result {
        Ok(text) => (Tone::Success, "Completed", text),
        Err(text) if image_download_error(text) => (Tone::Danger, "Image download failed", text),
        Err(text) => (Tone::Danger, "Failed", text),
    };
    card(ui, p, |ui| {
        let trimmed = text.trim_end();
        let empty = trimmed.trim().is_empty();
        let line_count = if empty {
            0
        } else {
            trimmed.as_bytes().iter().filter(|&&b| b == b'\n').count() + 1
        };
        ui.horizontal(|ui| {
            ui.set_min_height(ui_row(24.0));
            badge(ui, p, tone, status);
            if line_count > OUTPUT_DIRECT_MAX_LINES {
                ui.label(muted(p, format!("{line_count} lines")));
            }
            if !empty {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    copy_button(ui, p, "Copy the output", text)
                });
            }
        });
        ui.add_space(8.0);
        code_well_frame(&p.on_card()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            if empty {
                let body = RichText::new("No output")
                    .font(ui_font(Weight::Regular, 12.0))
                    .color(p.foreground_muted);
                ui.add(egui::Label::new(body).wrap().selectable(false));
            } else if line_count <= OUTPUT_DIRECT_MAX_LINES && trimmed.len() <= OUTPUT_DIRECT_MAX_BYTES {
                let body = RichText::new(trimmed)
                    .font(ui_mono(12.0))
                    .color(p.foreground);
                ui.add(egui::Label::new(body).wrap().selectable(true));
            } else {
                let text_hash = output_hash(trimmed);
                egui::ScrollArea::vertical()
                    .id_salt(("microvm_output", status, text_hash, trimmed.len()))
                    .max_height(ui_row(420.0))
                    .auto_shrink([false, true])
                    .show_viewport(ui, |ui, viewport| {
                        let width = ui.available_width();
                        let layout = output_layout(ui, p, trimmed, text_hash, width);
                        let (area, _) = ui.allocate_exact_size(
                            Vec2::new(width, layout.total_height),
                            Sense::hover(),
                        );
                        let first = layout
                            .lines
                            .partition_point(|row| row.y + row.height < viewport.min.y);
                        let font = ui_mono(12.0);
                        let wrap_w = width.max(40.0);
                        #[cfg(test)]
                        let mut drawn = 0usize;
                        for row in &layout.lines[first..] {
                            if row.y > viewport.max.y {
                                break;
                            }
                            let line_text = &trimmed[row.start..row.end];
                            if !line_text.is_empty() {
                                let galley =
                                    wrapped_galley(ui, line_text, font.clone(), p.foreground, wrap_w);
                                label_at(ui, Pos2::new(area.left(), area.top() + row.y), galley);
                            }
                            #[cfg(test)]
                            {
                                drawn += 1;
                            }
                        }
                        #[cfg(test)]
                        OUTPUT_VISIBLE_ROWS_DRAWN.set(drawn);
                    });
            }
        });
        if status == "Image download failed" {
            ui.add_space(10.0);
            guide_button(ui, p, "Optional local build", LOCAL_BUILD);
        }
    });
}

// A separate editor keeps send shortcuts and plugin commands out of the daemon composer.
pub(super) fn show_panel(ui: &mut Ui, state: &mut AppState) -> Option<f32> {
    let (host, workspace, folder) = state.microvm.target.as_ref()?;
    if host != &state.daemon_url || Some(workspace) != state.new_workspace.workspace_id.as_ref() {
        return None;
    }
    let folder = folder.clone();
    let p = &state.palette;
    let available = local_workspace(state) && folder == state.new_agent_folder();
    let cfg = &mut state.config.microvm;
    let mut changed = false;
    let panel = &mut state.microvm;
    let (mut back, mut open_settings, mut refresh_composer) = (false, false, false);
    let return_to_chat = panel.return_to_chat;
    let content = |ui: &mut Ui| {
        let running = panel.busy();
        page_header(ui, p, "MicroVM agent", &home_relative(Path::new(&folder)), |ui| {
            let button = TextButton::new(ButtonKind::Secondary, "Back to chat").icon(Icon::ArrowLeft).enabled(!running);
            back = button.show(ui, p).on_disabled_hover_text("Wait for the current task to finish").clicked();
        });
        let modes = [(false, "One-shot"), (true, "Persistent")];
        let picked = ui.add_enabled_ui(!running, |ui| segmented_control(ui, p, &modes, panel.persistent));
        if let Some(persistent) = picked.inner {
            panel.persistent = persistent;
            panel.run_when_ready = false;
            panel.session = None;
            panel.machine = None;
            panel.output = None;
            panel.confirm_destroy = None;
        }
        ui.add_space(4.0);
        ui.add(
            egui::Label::new(muted(
                p,
                if panel.persistent {
                    "Tasks run in one machine of this workspace, which stays as it is when you leave."
                } else {
                    "Each task runs in a new machine that is gone afterwards."
                },
            ))
            .wrap(),
        );
        ui.add_space(12.0);
        let check = available.then(|| inventory(ui.ctx(), false));
        if check.as_ref().is_some_and(|job| job.get().is_none()) {
            loading_row(ui, p, CHECKING_SMOLVM);
            return;
        }
        let runtime = check
            .as_ref()
            .ok_or("MicroVMs are disabled or the local workspace has changed.")
            .and_then(|job| resolve(job, cfg));
        let rt = match runtime {
            Ok(rt) => rt.clone(),
            Err(reason) => {
                notice(ui, p, Icon::TriangleAlert, Tone::Warning, reason);
                ui.add_space(12.0);
                let button = TextButton::new(ButtonKind::Secondary, "Open Experimental settings").icon(Icon::Settings);
                open_settings = button.show(ui, p).clicked();
                return;
            }
        };
        if cfg.image == DEFAULT_IMAGE {
            default_image_details(ui, p);
            ui.add_space(12.0);
        }
        if panel.persistent {
            let look_up = settle(panel);
            let mut todo = session_card(ui, p, panel, &rt, cfg);
            ui.add_space(12.0);
            let is_running = panel.doing == doing(&Action::Run(String::new())) && panel.busy();
            let known = panel.machine.as_ref().and_then(|job| job.get()).and_then(|result| result.as_ref().ok());
            let machine = known.and_then(|session| session.machine.as_ref());
            let ready = !panel.busy() && machine.is_some_and(|m| m.status == Status::Running && m.matches(cfg));
            let name = machine.map(|machine| machine.name().to_owned());
            let first_look_done = !look_up && !panel.busy() && std::mem::take(&mut panel.run_when_ready);
            if task_card(ui, p, panel, is_running, ready) || (first_look_done && ready) {
                todo = Some((Action::Run(panel.prompt.clone()), name));
            }
            if look_up {
                todo = Some((Action::Refresh, None));
            }
            if let Some((action, expected)) = todo {
                if !look_up {
                    panel.output = None;
                }
                panel.confirm_destroy = None;
                panel.settled = false;
                panel.doing = doing(&action);
                refresh_composer = true;
                panel.session = Some(smol::submit(ui.ctx().clone(), rt.clone(), cfg.clone(), folder.clone(), expected, action));
                ui.ctx().request_repaint();
            }
            if let Some(result) = &panel.output {
                ui.add_space(12.0);
                output_card(ui, p, result);
            }
        } else {
            if task_card(ui, p, panel, running, true) {
                let job = microvm::launch(ui.ctx().clone(), rt.clone(), cfg.clone(), folder.clone(), panel.prompt.clone());
                panel.result = Some(job);
            }
            if let Some(result) = panel.result.as_ref().and_then(|job| job.get()) {
                ui.add_space(12.0);
                output_card(ui, p, result);
            }
        }
        section_gap(ui);
        section_heading(ui, p, "Machine", "Change these in Settings → Experimental.");
        changed |= machine_card(ui, p, cfg, running);
    };
    let response = egui::CentralPanel::default()
        .frame(egui::Frame::new().fill(p.surface0))
        .show(ui, |ui| page(ui, "microvm", PAGE_WIDTH, content));
    if refresh_composer || back {
        state.composer_microvm.refresh();
    }
    if back {
        *panel = Default::default();
        if return_to_chat {
            state.open_view(ActiveView::Conversation);
        }
    }
    if changed {
        state.config.save();
    }
    if open_settings {
        super::settings::open_section_for_target("settings.microvm", &mut state.config.settings_level);
        state.active_view = ActiveView::Settings;
    }
    Some(response.response.rect.bottom())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_field_preserves_custom_value_until_reset_is_clicked() {
        let (ctx, state) = crate::ui::tests::test_ctx_and_state();
        let mut cfg = Settings { image: "registry.example/guest:v1".into(), ..Settings::default() };
        let frame = |events, cfg: &mut Settings| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 400.0))),
                events,
                ..Default::default()
            };
            let mut changed = false;
            let mut out = ctx.run_ui(input, |ui| changed |= image_field(ui, &state.palette, cfg));
            out.textures_delta.clear();
            (changed, out.shapes)
        };
        let (changed, shapes) = frame(vec![], &mut cfg);
        assert!(!changed);
        assert_eq!(cfg.image, "registry.example/guest:v1");
        let pos = shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.text() == "Reset to default" => {
                Some(text.visual_bounding_rect().center())
            }
            _ => None,
        }).unwrap();
        frame(vec![egui::Event::PointerMoved(pos)], &mut cfg);
        for pressed in [true, false] {
            let (changed, _) = frame(vec![egui::Event::PointerButton {
                pos, pressed, button: egui::PointerButton::Primary, modifiers: egui::Modifiers::NONE,
            }], &mut cfg);
            assert_eq!(changed, !pressed);
        }
        assert_eq!(cfg.image, DEFAULT_IMAGE);
        let (_, shapes) = frame(vec![], &mut cfg);
        assert!(shapes.iter().any(|shape| matches!(&shape.shape,
            egui::Shape::Text(text) if text.galley.text() == "Default image"
        )));
    }

    #[test]
    fn the_install_command_unfolds_and_is_asked_about_before_it_runs() {
        let (ctx, state) = crate::ui::tests::test_ctx_and_state();
        let mut setup = microvm::test_setup();
        setup.install = Some(microvm::install::Install { shell: "sh", command: "fetch smolvm".into() });
        let mut action = SettingsAction::default();
        let mut time = 0.0;
        let mut frame = |events, action: &mut SettingsAction| {
            time += 0.5;
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0))),
                time: Some(time),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| show_install(ui, &state.palette, Some(&setup), &InstallView::default(), action));
            out.textures_delta.clear();
            let texts = out.shapes.iter().filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some((text.galley.text().to_owned(), text.visual_bounding_rect().center())),
                _ => None,
            });
            texts.collect::<Vec<_>>()
        };
        let mut click = |label: &str, action: &mut SettingsAction| {
            let shown = frame(vec![], action);
            let pos = shown.iter().find(|(text, _)| text == label).unwrap_or_else(|| panic!("no {label:?} in {shown:?}")).1;
            let button = |pressed| egui::Event::PointerButton {
                pos, pressed, button: egui::PointerButton::Primary, modifiers: egui::Modifiers::NONE,
            };
            frame(vec![egui::Event::PointerMoved(pos), button(true)], action);
            frame(vec![button(false)], action);
            frame(vec![], action)
        };
        let shown = click("Command for sh", &mut action);
        assert!(shown.iter().any(|(text, _)| text == "fetch smolvm"), "{shown:?}");
        let shown = click("Command for sh", &mut action);
        assert!(!shown.iter().any(|(text, _)| text == "fetch smolvm"), "{shown:?}");
        click("Install", &mut action);
        assert!(action.install_microvm.is_none(), "it ran without the question");
        click("Run in terminal", &mut action);
        assert_eq!(action.install_microvm.map(|install| install.command).as_deref(), Some("fetch smolvm"));
    }

    #[test]
    fn settings_warn_about_alpine_and_show_download_recovery() {
        let (ctx, state) = crate::ui::tests::test_ctx_and_state();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 500.0))),
            ..Default::default()
        };
        let error = "Error: agent operation failed: fetch image: image not found in the registry";
        let mut out = ctx.run_ui(input, |ui| {
            alpine_notice(ui, &state.palette);
            output_card(ui, &state.palette, &Err(error.into()));
        });
        out.textures_delta.clear();
        let visible = |label| out.shapes.iter().any(|shape| matches!(&shape.shape,
            egui::Shape::Text(text) if text.galley.text().contains(label)
        ));
        assert!(visible("Programs that need glibc do not run there"));
        assert!(visible("Image download failed"));
        assert!(visible("Optional local build"));
        assert!(visible(error));
        assert!(!image_download_error("Pulling image example:1... done.\nGuest exited with status 1"));
    }

    #[test]
    fn destroy_needs_a_separate_click_for_the_same_machine() {
        let (ctx, state) = crate::ui::tests::test_ctx_and_state();
        let mut pending = Some("hexu-old".to_owned());
        let mut accepted = false;
        let mut frame = |time, events, pending: &mut Option<String>| {
            let input = egui::RawInput {
                time: Some(time),
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(700.0, 500.0))),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |_| {
                accepted |= confirm_destroy(&ctx, &state.palette, pending, "hexu-current");
            });
            output.textures_delta.clear();
            let position = output.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == "Destroy machine" => {
                    Some(text.visual_bounding_rect().center())
                }
                _ => None,
            });
            (accepted, position)
        };
        assert!(!frame(0.0, vec![], &mut pending).0);
        assert!(pending.is_none());
        pending = Some("hexu-current".into());
        frame(0.1, vec![], &mut pending);
        let at = frame(0.2, vec![], &mut pending).1.unwrap();
        let cancel = crate::ui::tests::key_press(egui::Key::Escape);
        assert!(!frame(0.3, cancel, &mut pending).0);
        assert!(pending.is_none());
        let click = |pressed| {
            vec![
                egui::Event::PointerMoved(at),
                egui::Event::PointerButton {
                    pos: at,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ]
        };
        frame(1.0, click(true), &mut pending);
        frame(1.03, click(false), &mut pending);
        pending = Some("hexu-current".into());
        frame(1.06, vec![], &mut pending);
        frame(1.09, click(true), &mut pending);
        assert!(!frame(1.12, click(false), &mut pending).0);
        assert!(pending.is_some());
        frame(2.0, click(true), &mut pending);
        assert!(frame(2.03, click(false), &mut pending).0);
        assert!(pending.is_none());
    }

    #[test]
    fn a_failed_action_keeps_its_reason_and_looks_the_machine_up_once() {
        let answer = |reason: &str| Some(Job::from(std::sync::OnceLock::from(Err(reason.to_owned()))));
        let mut panel = Panel::default();
        assert!(settle(&mut panel), "nothing is known at first");
        panel.session = answer("no model is configured");
        panel.doing = doing(&Action::Run(String::new()));
        assert!(settle(&mut panel));
        assert_eq!(panel.output, Some(Err("no model is configured".into())));
        panel.session = answer("smolvm is gone");
        panel.doing = doing(&Action::Refresh);
        panel.settled = false;
        assert!(!settle(&mut panel), "a failed check must not repeat itself");
        assert_eq!(panel.output, Some(Err("smolvm is gone".into())));
        assert!(!settle(&mut panel));
    }

    #[test]
    fn typing_starts_right_after_the_panel_is_opened() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        state.connection = ConnectionState::Connected(Default::default());
        state.daemon_url = "ws://localhost:6768/ws".into();
        state.new_workspace.workspace_id = Some("work".into());
        let workspace = crate::protocol::WorkspaceDescriptor {
            id: "work".into(),
            workspace_directory: Some("/repo".into()),
            ..Default::default()
        };
        state.workspaces.insert("work".into(), workspace);
        state.config.microvm.enabled = true;
        set_inventory(&ctx, Ok(Runtime::fixture()));
        state.microvm.target = Some((state.daemon_url.clone(), "work".into(), "/repo".into()));
        state.microvm.starts_typing = true;
        for events in [vec![], vec![], vec![egui::Event::Text("Fix the build".into())]] {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 700.0))),
                events,
                ..Default::default()
            };
            ctx.run_ui(input, |ui| assert!(show_panel(ui, &mut state).is_some())).textures_delta.clear();
        }
        assert_eq!(state.microvm.prompt, "Fix the build");
    }

    #[test]
    fn one_shot_panel_is_local_and_separate_from_normal_send() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        state.connection = ConnectionState::Connected(Default::default());
        state.new_workspace.workspace_id = Some("work".into());
        state.new_workspace.prompt = "normal chat".into();
        state.workspaces.insert(
            "work".into(),
            crate::protocol::WorkspaceDescriptor {
                id: "work".into(),
                workspace_directory: Some("/repo".into()),
                ..Default::default()
            },
        );
        assert!(!local_workspace(&state));
        state.config.microvm.enabled = true;
        assert!(local_workspace(&state));
        state.daemon_url = "wss://remote.test/ws".into();
        assert!(!local_workspace(&state));
        state.daemon_url = "ws://localhost:6768/ws".into();
        state.microvm.target = Some((state.daemon_url.clone(), "work".into(), "/repo".into()));
        state.microvm.prompt = "guest draft".into();
        let failure = Job::default();
        failure.set(Err("Launch failed".into())).unwrap();
        state.microvm.result = Some(failure);
        let mut input = egui::RawInput::default();
        input.events = crate::ui::tests::key_press(egui::Key::Enter);
        let mut out = ctx.run_ui(input, |ui| {
            assert!(show_panel(ui, &mut state).is_some());
        });
        out.textures_delta.clear();
        assert_eq!(state.microvm.prompt, "guest draft");
        assert_eq!(state.new_workspace.prompt, "normal chat");
        assert!(!state.creating);
        state.new_workspace.workspace_id = None;
        assert!(!local_workspace(&state));
        ctx.run_ui(Default::default(), |ui| assert!(show_panel(ui, &mut state).is_none()))
            .textures_delta
            .clear();
    }

    #[test]
    fn large_output_virtualizes_visible_rows_and_hits_bounded_layout_cache() {
        let (ctx, state) = crate::ui::tests::test_ctx_and_state();
        OUTPUT_LAYOUT_CACHE.with_borrow_mut(Vec::clear);
        OUTPUT_LAYOUT_BUILDS.set(0);
        OUTPUT_VISIBLE_ROWS_DRAWN.set(0);

        let lines: String = (0..1_500)
            .map(|i| format!("line {i:04}: build step completed"))
            .collect::<Vec<_>>()
            .join("\n");
        let output = Ok(lines);

        let draw = |width: f32, res: &Result<String, String>| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(width, 600.0),
                )),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| output_card(ui, &state.palette, res));
            out.textures_delta.clear();
        };

        draw(760.0, &output);
        let builds_after_first = OUTPUT_LAYOUT_BUILDS.get();
        let drawn_first = OUTPUT_VISIBLE_ROWS_DRAWN.get();
        assert_eq!(builds_after_first, 1, "initial frame builds output layout once");
        assert!(
            drawn_first > 0 && drawn_first < 80,
            "must render only visible rows out of 1,500 lines, drew {drawn_first}"
        );

        // Second frame at same width must hit the cross-frame cache.
        draw(760.0, &output);
        assert_eq!(
            OUTPUT_LAYOUT_BUILDS.get(),
            builds_after_first,
            "steady frame must hit output layout cache"
        );

        // Changing viewport width invalidates the key and rebuilds once.
        draw(520.0, &output);
        assert_eq!(
            OUTPUT_LAYOUT_BUILDS.get(),
            builds_after_first + 1,
            "width change must invalidate output layout cache"
        );

        // Cache remains strictly bounded at OUTPUT_LAYOUT_CACHE_MAX.
        for n in 0..(OUTPUT_LAYOUT_CACHE_MAX + 3) {
            let distinct = Ok((0..40).map(|i| format!("run-{n}-row-{i}")).collect::<Vec<_>>().join("\n"));
            draw(760.0, &distinct);
        }
        assert!(
            OUTPUT_LAYOUT_CACHE.with_borrow(Vec::len) <= OUTPUT_LAYOUT_CACHE_MAX,
            "output layout cache must stay bounded"
        );
    }

    #[test]
    fn next_step_check_line_clears_badge_height_and_narrow_task_card_stacks_hint() {
        let (ctx, state) = crate::ui::tests::test_ctx_and_state();
        let check = Check {
            id: "smolvm",
            label: "smolvm",
            detail: "Not installed",
            status: CheckStatus::Missing,
        };
        let mut line_h = 0.0;
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(640.0, 400.0),
                )),
                ..Default::default()
            },
            |ui| {
                let top = ui.cursor().top();
                check_line(ui, &state.palette, &check, true);
                line_h = ui.cursor().top() - top;
            },
        );
        out.textures_delta.clear();
        assert!(
            line_h >= ui_row(20.0),
            "next-step check line should allocate at least badge row height, got {line_h}"
        );

        let mut panel = Panel::default();
        let mut narrow_out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(340.0, 400.0),
                )),
                ..Default::default()
            },
            |ui| {
                let _ = task_card(ui, &state.palette, &mut panel, false, true);
            },
        );
        narrow_out.textures_delta.clear();
        let btn_rect = narrow_out.shapes.iter().find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == "Run in microVM" => Some(t.visual_bounding_rect()),
            _ => None,
        }).expect("Run in microVM button");
        let hint_rect = narrow_out.shapes.iter().find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text().contains("The output appears") => Some(t.visual_bounding_rect()),
            _ => None,
        }).expect("task hint");
        assert!(
            hint_rect.top() >= btn_rect.bottom(),
            "narrow task card should stack hint below button: btn={btn_rect:?}, hint={hint_rect:?}"
        );
    }
}
