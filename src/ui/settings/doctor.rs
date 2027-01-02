use super::{
    ButtonKind, Palette, RichText, TextButton, Ui, card, muted, row_rule, section_gap,
    section_heading, status_row,
};
use crate::display::plural;
use crate::theme::{ui_font, ui_mono, ui_row};
use crate::config::{AppConfig, SavedHost};
use crate::hexu_cli::{self, Daemon, Report, Severity, Trouble};
use crate::ui::widgets::{FxHasher, busy_button, fact_row, loading_row};
use egui::{Rect, Sense, Vec2};
use fastframe_fonts::Weight;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

mod findings;
use findings::{Action, Item};

static NEXT_SNAPSHOT_ID: AtomicU64 = AtomicU64::new(1);

fn next_snapshot_id() -> u64 {
    NEXT_SNAPSHOT_ID.fetch_add(1, Ordering::Relaxed)
}

/// What the checks on the worker thread found.
struct Snapshot {
    id: u64,
    report: Result<Report, Trouble>,
    json: String,
    checked: String,
    /// Hosts that the daemon and other apps know, which can have the key that a saved one lacks.
    known_hosts: Vec<SavedHost>,
    /// Recent crashes by component.
    crashes: Vec<(&'static str, usize)>,
}

type Check = Arc<OnceLock<Snapshot>>;
type Install = Arc<OnceLock<Result<(), String>>>;

#[derive(Clone)]
struct FindingsCache {
    key: (u64, u64),
    items: Arc<Vec<Item>>,
    layout_key: (u32, u32),
    heights: Vec<f32>,
}

fn findings_cache_id() -> egui::Id {
    egui::Id::unique("settings/doctor/findings-cache")
}

fn hosts_fingerprint(hosts: &[SavedHost]) -> u64 {
    let mut hasher = FxHasher::default();
    hosts.len().hash(&mut hasher);
    for host in hosts {
        (
            host.id.as_str(),
            host.label.as_str(),
            host.ws_url.as_str(),
            host.relay_url.as_deref(),
            host.server_id.as_deref(),
            host.is_relay,
        )
            .hash(&mut hasher);
    }
    hasher.finish()
}

fn estimated_item_height(item: &Item) -> f32 {
    let base = ui_row(38.0);
    if item.fix.is_some() || item.action.is_some() {
        base + ui_row(32.0)
    } else {
        base
    }
}

impl Snapshot {
    fn take() -> Self {
        let (report, json) = match hexu_cli::doctor() {
            Ok((report, json)) => (Ok(report), json),
            Err(trouble) => (Err(trouble), String::new()),
        };
        // Tests must not read the files of the user.
        let state = crate::session::state_dir().filter(|_| !cfg!(test));
        Self {
            id: next_snapshot_id(),
            report,
            json,
            checked: jiff::Timestamp::now()
                .to_zoned_datetime(jiff::tz::TimeZone::system())
                .strftime("Checked %b %-d, %H:%M")
                .to_string(),
            known_hosts: state.as_ref().map(|_| AppConfig::discover_hosts("")).unwrap_or_default(),
            crashes: state.map(|dir| findings::crashes(&dir, jiff::Timestamp::now().as_second())).unwrap_or_default(),
        }
    }
}

/// Runs `work` on a thread of its own. The result of a thread that did not start is `failed`.
fn in_background<T: Send + Sync + 'static>(
    ctx: &egui::Context,
    work: impl FnOnce() -> T + Send + 'static,
    failed: impl FnOnce(String) -> T,
) -> Arc<OnceLock<T>> {
    let slot = Arc::new(OnceLock::new());
    let (result, ctx) = (slot.clone(), ctx.clone());
    if let Err(error) = std::thread::Builder::new().name("hexu-doctor".into()).spawn(move || {
        let _ = result.set(work());
        ctx.request_repaint();
    }) {
        let _ = slot.set(failed(error.to_string()));
    }
    slot
}

fn start(ctx: &egui::Context) -> Check {
    in_background(ctx, Snapshot::take, |error| Snapshot {
        id: next_snapshot_id(),
        report: Err(Trouble::Failed(error)),
        json: String::new(),
        checked: String::new(),
        known_hosts: Vec::new(),
        crashes: Vec::new(),
    })
}

fn check_id() -> egui::Id {
    egui::Id::unique("settings/doctor")
}

fn install_id() -> egui::Id {
    egui::Id::unique("settings/doctor/install-service")
}

/// Runs the checks in the background. The page shows that it is busy until they finish.
pub(super) fn check_again(ctx: &egui::Context) {
    super::skills::refresh(ctx);
    let next = start(ctx);
    ctx.data_mut(|data| data.insert_temp(check_id(), next));
    ctx.request_repaint();
}

pub(super) fn warning(ui: &Ui, hosts: &[SavedHost]) -> bool {
    super::skills::warning(ui.ctx())
        || hosts.iter().any(findings::lacks_key)
        || ui
            .data(|d| d.get_temp::<Check>(check_id()))
            .is_some_and(|check| check.get().is_some_and(|snapshot| findings::has_warning(snapshot, hosts)))
}

pub(super) fn show(
    ui: &mut Ui,
    config: &mut AppConfig,
    p: &Palette,
    active: &mut super::SettingsSection,
    action: &mut super::SettingsAction,
) {
    super::group_heading(
        ui,
        p,
        super::Icon::Activity,
        "Doctor",
        "Check the local installation, daemon, service, hosts and plugins.",
    );
    let install = ui.data(|data| data.get_temp::<Install>(install_id()));
    if install.as_ref().is_some_and(|job| matches!(job.get(), Some(Ok(())))) {
        ui.data_mut(|data| data.remove::<Install>(install_id()));
        check_again(ui.ctx());
    }
    let check = ui
        .data(|data| data.get_temp::<Check>(check_id()))
        .unwrap_or_else(|| {
            let check = start(ui.ctx());
            ui.data_mut(|data| data.insert_temp(check_id(), check.clone()));
            check
        });
    let Some(snapshot) = check.get() else {
        card(ui, p, |ui| {
            loading_row(ui, p, "Checking the local installation");
        });
        return;
    };
    let cache_key = (snapshot.id, hosts_fingerprint(&config.hosts));
    let mut cache_dirty = false;
    let mut cache = ui
        .data(|d| d.get_temp::<FindingsCache>(findings_cache_id()))
        .filter(|cached| cached.key == cache_key)
        .unwrap_or_else(|| {
            cache_dirty = true;
            let items = Arc::new(findings::list(snapshot, &config.hosts));
            let heights = vec![0.0; items.len()];
            FindingsCache {
                key: cache_key,
                items,
                layout_key: (0, 0),
                heights,
            }
        });
    let items = Arc::clone(&cache.items);
    let has_outdated_skills = super::skills::warning(ui.ctx());
    let count = items.iter().filter(|item| item.severity != Severity::Info).count() + usize::from(has_outdated_skills);
    let detail = match &snapshot.report {
        Err(_) => "hexu doctor did not run, so some checks are missing.".to_owned(),
        Ok(report) => match &report.daemon {
            Some(Daemon { pid: Some(pid), listen }) => {
                format!("PID {pid} · {}", listen.as_deref().unwrap_or("Not ready"))
            }
            Some(_) => "Daemon stopped".into(),
            None => "Daemon status unavailable".into(),
        },
    };
    let (title, color) = if count == 0 {
        ("No issues found".to_owned(), p.dot_success)
    } else if items.iter().any(|item| item.severity == Severity::Error) {
        (format!("{} found", plural(count, "issue")), p.dot_danger)
    } else {
        (format!("{} found", plural(count, "issue")), p.dot_warning)
    };
    let mut clicked = None;
    card(ui, p, |ui| {
        status_row(ui, p, (&title, &detail, color), |ui| {
            if TextButton::new(ButtonKind::Secondary, "Run again").icon(super::Icon::RefreshCw)
                .show(ui, p)
                .clicked()
            {
                check_again(ui.ctx());
            }
        });
        if !items.is_empty() || has_outdated_skills {
            row_rule(ui, p);
        }
        let card_width = ui.available_width();
        let layout_key = (card_width.round().to_bits(), ui_row(18.0).to_bits());
        if cache.layout_key != layout_key {
            cache.layout_key = layout_key;
            cache.heights.fill(0.0);
            cache_dirty = true;
        }
        let mut first_group = true;
        for severity in [Severity::Error, Severity::Warning, Severity::Info] {
            let has_items = items.iter().any(|item| item.severity == severity);
            let skills = severity == Severity::Warning && has_outdated_skills;
            if !has_items && !skills {
                continue;
            }
            if !std::mem::take(&mut first_group) {
                ui.add_space(12.0);
            }
            let name = match severity {
                Severity::Error => "Errors",
                Severity::Warning => "Warnings",
                Severity::Info => "Info",
            };
            ui.label(
                RichText::new(name)
                    .font(ui_font(Weight::Medium, 12.0))
                    .color(p.foreground_muted),
            );
            ui.add_space(4.0);
            let mut shown_in_group = 0usize;
            for (idx, item) in items.iter().enumerate() {
                if item.severity != severity {
                    continue;
                }
                if shown_in_group > 0 {
                    ui.add_space(8.0);
                }
                shown_in_group += 1;
                let cached_h = cache.heights.get(idx).copied().unwrap_or(0.0);
                let est_h = if cached_h > 0.0 {
                    cached_h
                } else {
                    estimated_item_height(item)
                };
                let probe = Rect::from_min_size(ui.cursor().min, Vec2::new(card_width, est_h));
                let has_install_status = matches!(item.action, Some(Action::InstallService)) && install.is_some();
                if !has_install_status && !ui.is_rect_visible(probe.expand(48.0)) {
                    ui.allocate_exact_size(Vec2::new(card_width, est_h), Sense::hover());
                    continue;
                }
                let start_y = ui.cursor().min.y;
                show_item(ui, p, item, install.as_ref(), &mut clicked);
                let measured = (ui.cursor().min.y - start_y).max(1.0);
                if let Some(slot) = cache.heights.get_mut(idx)
                    && (*slot - measured).abs() > 0.5
                {
                    *slot = measured;
                    cache_dirty = true;
                }
            }
            if skills {
                if shown_in_group > 0 {
                    ui.add_space(8.0);
                }
                super::skills::issues(ui, p, active);
            }
        }
    });
    if cache_dirty {
        ui.data_mut(|d| d.insert_temp(findings_cache_id(), cache));
    }
    match clicked {
        Some(Action::Open(section, _)) => {
            super::go_to(active, section);
            ui.ctx().request_repaint();
        }
        Some(Action::InstallService) => {
            let install = || hexu_cli::install_service().map_err(|trouble| trouble.display_message().to_owned());
            let job: Install = in_background(ui.ctx(), install, Err);
            ui.data_mut(|data| data.insert_temp(install_id(), job));
        }
        Some(Action::RepairRelay(host)) => {
            action.config_changed = true;
            // A key other than the pinned one is refused, and then only pairing again helps.
            if !config.merge_hosts(vec![host]) {
                super::go_to(active, super::SettingsSection::Connection);
            }
            ui.ctx().request_repaint();
        }
        None => {}
    }
    let Ok(report) = &snapshot.report else {
        return;
    };
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.label(muted(p, snapshot.checked.as_str()));
        if !snapshot.json.is_empty() {
            crate::ui::widgets::copy_button(ui, p, "Copy the report as JSON", &snapshot.json);
        }
    });
    let listener = match report.listener.as_str() {
        "daemon" => "Owned by the daemon",
        "no_listener" => "No listener",
        "occupied" => "Port occupied",
        "unverified" => "Ownership unverified",
        "unknown" => "Unknown",
        other => other,
    };
    let executable = report.executable.as_deref().unwrap_or("Unknown");
    let release = report.tag.as_deref().unwrap_or("Unknown");
    section_gap(ui);
    section_heading(ui, p, "Daemon", "Where the local daemon is expected and what answers there.");
    card(ui, p, |ui| {
        fact_row(ui, p, "Target endpoint", &report.endpoint);
        fact_row(ui, p, "Configured endpoint", &report.configured_endpoint);
        fact_row(ui, p, "Listener", listener);
        fact_row(ui, p, "Running executable", executable);
    });
    section_gap(ui);
    section_heading(ui, p, "Installation", "The release and the folders it uses.");
    card(ui, p, |ui| {
        fact_row(ui, p, "Release", release);
        fact_row(ui, p, "Installation prefix", &report.prefix);
        fact_row(ui, p, "Daemon home", &report.home);
    });
}

/// A finding with its command and its button.
fn show_item(ui: &mut Ui, p: &Palette, item: &Item, install: Option<&Install>, clicked: &mut Option<Action>) {
    let (icon, tone) = match item.severity {
        Severity::Error => (super::Icon::CircleAlert, super::Tone::Danger),
        Severity::Warning => (super::Icon::TriangleAlert, super::Tone::Warning),
        Severity::Info => (super::Icon::Info, super::Tone::Info),
    };
    super::notice(ui, p, icon, tone, &item.message);
    if item.fix.is_none() && item.action.is_none() {
        return;
    }
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
        if let Some(action) = &item.action {
            let installing = matches!(action, Action::InstallService) && install.is_some_and(|job| job.get().is_none());
            let button = TextButton::new(ButtonKind::Secondary, action.label());
            if busy_button(button, installing).show(ui, p).clicked() && !installing {
                *clicked = Some(action.clone());
            }
        }
        if let Some(fix) = &item.fix {
            ui.add(egui::Label::new(RichText::new(fix).font(ui_mono(12.0)).color(p.foreground_muted)).wrap());
            crate::ui::widgets::copy_button(ui, p, "Copy the command", fix);
        }
    });
    if matches!(item.action, Some(Action::InstallService))
        && let Some(Err(error)) = install.and_then(|job| job.get())
    {
        ui.add_space(4.0);
        super::notice(ui, p, super::Icon::CircleAlert, super::Tone::Danger, error);
    }
}

#[cfg(test)]
pub(super) fn healthy(ctx: &egui::Context) {
    findings::tests::put(ctx, findings::tests::snapshot(Ok(Report::default())));
}
