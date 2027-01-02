//! The notice about updates of hexu-ui, `hexu` and hexu-server in the bottom left corner. A click updates
//! and restarts, and [`poll`] decides what there is to tell.

use crate::hexu_cli::UpdateCheck;
use crate::icons::Icon;
use crate::releases::{ReleaseStatus, is_newer};
use crate::state::{ActiveView, AppState};
use crate::theme::{Palette, ui_row};
use crate::toast::Kind;
use crate::ui::notifications::{
    MARK, TOAST_LEFT, TOAST_PAD, cached_lines_galley, card_frame, paint_card_glass,
    paint_card_interaction, paint_mark, problem_tone, toast_rect,
};
use crate::ui::settings::updates::HexuUpdatesState;
use crate::ui::widgets::{IconButton, paint_focus_ring};
use egui::accesskit::Live;
use egui::{Align2, CursorIcon, Id, Key, Pos2, Rect, Role, Sense, Ui, Vec2, WidgetInfo};
use fastframe_fonts::Weight;
use std::hash::{Hash as _, Hasher as _};

/// How many dismissed notices stay remembered.
const REMEMBERED: usize = 12;
const WIDTH: f32 = 320.0;
const CLOSE: f32 = 24.0;
const FADE: f64 = 0.15;
pub(super) const CARD: &str = "paseo_update_toast_card";
pub(super) const CLOSE_BUTTON: &str = "paseo_update_toast_close";

/// What a click on the notice does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Act {
    Nothing,
    Restart,
    /// Installs what is available: hexu-ui by itself, through `hexu`, or both.
    Update { own: bool, tools: bool },
    /// Asks before it reloads the daemon, which can stop agents.
    ReloadDaemon,
    Settings,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Notice {
    /// Names this notice once it is dismissed. Empty for one that goes by itself.
    id: String,
    kind: Kind,
    title: String,
    detail: String,
    act: Act,
}

/// The notice, and where it can be.
#[derive(Default)]
pub struct UpdateToast {
    notice: Option<Notice>,
    /// What `notice` was made from.
    key: u64,
    /// Changes with the notice.
    pub revision: u64,
    since: f64,
    /// The list of the sidebar, above its footer, where it was painted last. Most frames show it as
    /// it was before, or not at all.
    pub sidebar: Option<Rect>,
    /// How much of the end of that place belongs to the notice. The list ends above it.
    pub covers: f32,
    /// What went wrong with an update that the user asked for.
    failure: Option<String>,
    /// What the user has asked for: a release of hexu-ui by itself, and what `hexu` installs.
    asked: (bool, bool),
    /// `hexu update` has to start once a check is over.
    starts_tools: bool,
}

/// `hexu-ui-v1.4.0` and `hexu-v1.4.0` as `1.4.0`.
pub(super) fn number(tag: &str) -> &str {
    let tag = tag.trim();
    let tag = tag
        .strip_prefix("hexu-v")
        .or_else(|| tag.strip_prefix("hexu-server-v"))
        .or_else(|| tag.strip_prefix("hexu-packages-v"))
        .unwrap_or(tag);
    crate::releases::version_from_tag(tag).unwrap_or(tag)
}

fn app_version(check: &UpdateCheck) -> String {
    format!("hexu {}", number(check.effective_hexu_ui_tag()))
}

/// The names and versions of what `hexu` can install.
fn tools_available(updates: &HexuUpdatesState, with_ui: bool) -> Vec<String> {
    let Some(check) = updates.latest() else { return Vec::new() };
    // A build without a tag is someone's own.
    let is_new = |tag: &str, than: &Option<String>| than.as_deref().is_some_and(|than| is_newer(tag, than));
    let (ui, hexu) = (check.effective_hexu_ui_tag(), check.hexu_tag.as_deref().unwrap_or(&check.tag));
    let mut names = Vec::new();
    if with_ui && check.hexu_ui_update_available && is_new(ui, &check.current_hexu_ui_tag) {
        names.push(app_version(check));
    }
    if check.paseo_update_available && is_new(&check.tag, &check.current_tag) {
        names.push(format!("Daemon {}", number(&check.tag)));
    }
    if check.hexu_update_available {
        names.push(format!("hexu CLI {}", number(hexu)));
    }
    names
}

/// All there is to tell now, the most important first.
fn notices(state: &AppState, failure: Option<&str>) -> Vec<Notice> {
    let mut all = Vec::new();
    let updates = &state.hexu_updates;
    let version = |tag: &str| if tag.is_empty() { "The new build".to_owned() } else { format!("hexu {}", number(tag)) };
    if state.update_wanted {
        let detail = match &state.update_status {
            ReleaseStatus::Downloading(tag) => Some(format!("Downloading hexu {}", number(tag))),
            ReleaseStatus::Checking => Some("Checking the release".into()),
            _ => updates.progress.clone().or_else(|| state.install_update_requested.then(|| "Starting update".into())),
        };
        if let Some(detail) = detail {
            all.push(Notice { id: String::new(), kind: Kind::Working, title: "Updating".into(), detail, act: Act::Nothing });
        }
    }
    if let Some(error) = failure {
        let trimmed = error.trim().trim_end_matches('.');
        let detail = if trimmed.is_empty() {
            "Click for details.".into()
        } else {
            format!("{trimmed}. Click for details.")
        };
        all.push(Notice {
            id: "failure".into(),
            kind: Kind::Failed,
            title: "Update failed".into(),
            detail,
            act: Act::Settings,
        });
    }
    let skipped = updates.latest().and_then(|check| check.skipped.clone()).unwrap_or_default();
    let failed = [
        ("hexu", state.update_skipped.as_ref()),
        ("Daemon", skipped.daemon.as_ref()),
        ("hexu CLI", skipped.hexu.as_ref()),
    ];
    for (name, skipped) in failed {
        let Some(skipped) = skipped.filter(|skipped| !skipped.is_by_hand()) else { continue };
        let back = skipped
            .restored
            .as_deref()
            .filter(|restored| !restored.trim().is_empty())
            .map_or("The earlier version", number);
        all.push(Notice {
            id: format!("skipped:{name}:{}", skipped.tag),
            kind: Kind::Warning,
            title: format!("{name} {} did not start", number(&skipped.tag)),
            detail: format!("{back} is back. Click for details."),
            act: Act::Settings,
        });
    }
    if state.update_ready {
        let tag = state.update_version.as_deref().unwrap_or_default();
        let detail = if state.restarts_by_itself() {
            "Restarts when you pause. Click to restart now."
        } else {
            "Click to restart into it."
        };
        all.push(Notice {
            id: format!("ready:{tag}"),
            kind: Kind::Note,
            title: format!("{} is ready", version(tag)),
            detail: detail.into(),
            act: Act::Restart,
        });
    }
    let own = match &state.update_status {
        ReleaseStatus::Available { latest } if state.updates_itself => Some(latest),
        _ => None,
    };
    let own = own
        .filter(|tag| state.update_skipped.as_ref().is_none_or(|skipped| skipped.tag != **tag))
        .filter(|tag| !(state.update_ready && state.update_version.as_deref() == Some(tag.as_str())));
    // One that `hexu` installed is updated without a click when that is automatic.
    let with_ui = state.managed_by_hexu && !state.update_ready && !updates.installs_hexu_ui(state.config.updates_automatically());
    let tools = tools_available(updates, with_ui);
    let restarts = own.is_some() || with_ui && updates.latest().is_some_and(|check| tools.contains(&app_version(check)));
    if (own.is_some() || !tools.is_empty()) && !updates.is_updating() {
        let act = Act::Update { own: own.is_some(), tools: !tools.is_empty() };
        let end = if restarts { "Click to update and restart." } else { "Click to update." };
        let names: Vec<String> = own.map(|tag| version(tag)).into_iter().chain(tools).collect();
        let names = names.join(", ");
        all.push(Notice {
            id: format!("available:{names}"),
            kind: Kind::Note,
            title: "Update available".into(),
            detail: format!("{names}. {end}"),
            act,
        });
    }
    if updates.daemon_needs_restart() && !updates.is_restarting_daemon() {
        let tag = updates.installed_tag().unwrap_or_default().trim();
        let title = if tag.is_empty() {
            "Daemon update is ready".into()
        } else {
            format!("Daemon {} is ready", number(tag))
        };
        all.push(Notice {
            id: format!("daemon:{tag}"),
            kind: Kind::Note,
            title,
            detail: "Click to reload the daemon.".into(),
            act: Act::ReloadDaemon,
        });
    }
    all
}

impl UpdateToast {
    fn key_of(&self, state: &AppState) -> u64 {
        let mut hash = std::hash::DefaultHasher::new();
        state.update_ready.hash(&mut hash);
        state.update_version.hash(&mut hash);
        state.update_wanted.hash(&mut hash);
        state.install_update_requested.hash(&mut hash);
        state.update_status.hash(&mut hash);
        state
            .update_skipped
            .as_ref()
            .map(|skipped| (&skipped.tag, &skipped.restored, skipped.is_by_hand()))
            .hash(&mut hash);
        (state.updates_itself, state.managed_by_hexu, state.config.updates_automatically()).hash(&mut hash);
        state.restarts_by_itself().hash(&mut hash);
        state.hexu_updates.revision.hash(&mut hash);
        state.config.dismissed_updates.hash(&mut hash);
        self.failure.hash(&mut hash);
        hash.finish()
    }
}

/// Follows an update that the user asked for, and starts one of a hexu-ui that `hexu` installed if updates
/// are automatic. Call it on every frame, after the news of the background threads.
pub fn poll(ctx: &egui::Context, state: &mut AppState) {
    let updates = &mut state.hexu_updates;
    if std::mem::take(&mut state.update_toast.starts_tools) {
        if updates.is_checking() || updates.is_restarting_daemon() {
            state.update_toast.starts_tools = true;
        } else {
            updates.start_update(ctx, None);
        }
    } else if state.managed_by_hexu && updates.installs_hexu_ui(state.config.updates_automatically()) {
        updates.install_hexu_ui(ctx);
    }
    if state.update_wanted {
        follow(state);
    }
    refresh(ctx, state);
}

/// Ends the wait for an update when it has failed or there is nothing left to restart into.
fn follow(state: &mut AppState) {
    let (own, tools) = state.update_toast.asked;
    let is_busy = state.install_update_requested
        || own && state.update_status.is_busy()
        || state.update_toast.starts_tools
        || state.hexu_updates.is_updating();
    if is_busy {
        return;
    }
    let own_error = match &state.update_status {
        ReleaseStatus::Failed(error) if own => Some(error),
        _ => None,
    };
    let outcome = state.hexu_updates.last_outcome.as_ref().filter(|_| tools);
    let error = own_error.or(outcome.and_then(|outcome| outcome.as_ref().err()));
    state.update_toast.failure = error.cloned();
    let is_installed = own && matches!(state.update_status, ReleaseStatus::Installed { .. })
        || state.managed_by_hexu && outcome.is_some_and(|outcome| outcome.as_ref().is_ok_and(|done| done.hexu_ui_changed));
    state.update_wanted = state.update_ready || is_installed;
}

/// Makes the notice anew if anything that it tells has changed.
fn refresh(ctx: &egui::Context, state: &mut AppState) {
    let key = state.update_toast.key_of(state);
    if key == state.update_toast.key {
        return;
    }
    let dismissed = &state.config.dismissed_updates;
    let all = notices(state, state.update_toast.failure.as_deref());
    let notice = all.into_iter().find(|notice| !dismissed.contains(&notice.id));
    let toast = &mut state.update_toast;
    toast.key = key;
    if toast.notice != notice {
        if toast.notice.is_none() {
            toast.since = ctx.input(|i| i.time);
        }
        toast.notice = notice;
        toast.revision += 1;
        ctx.request_repaint();
    }
}

/// The bottom left corner of the notice, and its width.
fn place(sidebar: Option<Rect>, content: Rect, above_composer: f32) -> (Pos2, f32) {
    match sidebar.filter(|list| list.width() >= 180.0 && list.height() >= 160.0) {
        Some(list) => (list.left_bottom() + Vec2::new(8.0, -8.0), (list.width() - 16.0).min(WIDTH)),
        None => {
            let margin = 20.0_f32.min((content.width() * 0.1).max(8.0));
            let left = content.left() + margin;
            let max_width = (content.right() - margin - left).max(0.0);
            (Pos2::new(left, above_composer), WIDTH.min(max_width).max(160.0_f32.min(max_width)))
        }
    }
}

/// Shows the notice in the list of the `sidebar`, or at the left of `content` above the composer when
/// there is no sidebar. It goes above a toast in its way, so `show_toast` runs first.
pub(super) fn show(ctx: &egui::Context, state: &mut AppState, sidebar: Option<Rect>, content: Rect, above_composer: f32) {
    // Settings tells the same in full, and Zen keeps the window calm.
    let is_hidden = state.active_view == ActiveView::Settings || crate::motion::is_calm();
    let Some(notice) = state.update_toast.notice.clone().filter(|_| !is_hidden) else {
        cover(ctx, state, 0.0);
        return;
    };
    let p = state.palette;
    let (mut corner, width) = place(sidebar, content, above_composer);
    let in_list = sidebar.filter(|list| list.contains(corner));
    if let Some(toast) = toast_rect(ctx, state).filter(|toast| toast.left() < corner.x + width + 8.0) {
        corner.y = corner.y.min((toast.top() - 8.0).floor());
    }
    let mut opacity = 1.0;
    if crate::motion::is_on() {
        let age = ctx.input(|i| i.time) - state.update_toast.since;
        opacity = (age / FADE).clamp(0.0, 1.0) as f32;
        if opacity < 1.0 {
            crate::render_cache::mark_dynamic_animation();
            ctx.request_repaint();
        }
    }
    let anim_time = state.anim_time();
    let (mut is_clicked, mut is_closed) = (false, false);
    let area = egui::Area::new(Id::unique("paseo_update_toast"))
        .order(egui::Order::Middle)
        .movable(false)
        .pivot(Align2::LEFT_BOTTOM)
        .fixed_pos(corner)
        .show(ctx, |ui| {
            ui.set_opacity(opacity);
            (is_clicked, is_closed) = paint(ui, &p, &notice, width, anim_time);
        });
    cover(ctx, state, in_list.map_or(0.0, |_| area.response.rect.height() + 14.0));
    if is_closed {
        state.dismiss_update(notice.id);
    } else if is_clicked {
        act(ctx, state, notice);
    }
}

/// Has the list of the sidebar end `height` earlier.
fn cover(ctx: &egui::Context, state: &mut AppState, height: f32) {
    if state.update_toast.covers != height {
        state.update_toast.covers = height;
        state.changes.pane(crate::pane::Pane::Sidebar);
        ctx.request_repaint();
    }
}

/// Paints the notice in the card of a toast. Returns whether it and its close button were clicked.
fn paint(ui: &mut Ui, p: &Palette, notice: &Notice, width: f32, anim_time: f64) -> (bool, bool) {
    let pad = f32::from(TOAST_PAD);
    let text_left = f32::from(TOAST_LEFT) + MARK;
    let can_close = !notice.id.is_empty();
    let text_width = (width - text_left - if can_close { CLOSE + 11.0 } else { 14.0 }).max(40.0);
    let title = cached_lines_galley(ui, &notice.title, Weight::Medium, 13.0, p.foreground, text_width, 3);
    let detail = (!notice.detail.is_empty())
        .then(|| cached_lines_galley(ui, &notice.detail, Weight::Regular, 12.5, p.foreground_muted, text_width, 4));
    let body_h = title.size().y + detail.as_ref().map_or(0.0, |d| 2.0 + d.size().y);
    let height = (pad + body_h.max(22.0) + pad).ceil();
    let can_click = notice.act != Act::Nothing;
    let sense = if can_click { Sense::click() } else { Sense::hover() };
    let (_, rect) = ui.allocate_space(Vec2::new(width.floor().max(text_left + 40.0), height));
    let resp = ui.interact(rect, Id::unique(CARD), sense);
    crate::render_cache::record_widget(&resp);
    let first = rect.top() + pad + title.rows.first().map_or_else(|| ui_row(18.0), |row| row.height()) / 2.0;
    let close_center = Pos2::new(rect.right() - 7.0 - CLOSE / 2.0, first);
    let close_rect = Rect::from_center_size(close_center, Vec2::splat(CLOSE));
    let over_close = can_close && ui.rect_contains_pointer(close_rect);
    // A frame paints its edge around the rect it is given.
    ui.painter().add(card_frame(ui, p, problem_tone(notice.kind)).paint(rect.shrink(1.0)));
    if can_click {
        let hot = (resp.contains_pointer() && !over_close) || resp.has_focus();
        let pressed = resp.is_pointer_button_down_on() && resp.contains_pointer() && !over_close;
        paint_card_interaction(ui, p, resp.id, rect.shrink(1.0), hot, pressed);
    }
    paint_card_glass(ui, p, rect);
    if can_click {
        paint_focus_ring(ui, p, rect.shrink(3.0), &resp);
    }
    let icon = match (notice.kind, notice.act) {
        (Kind::Failed, _) => Icon::CircleAlert,
        (Kind::Warning, _) => Icon::TriangleAlert,
        (_, Act::ReloadDaemon) => Icon::RefreshCw,
        _ => Icon::CircleArrowUp,
    };
    paint_mark(ui, p, Pos2::new(rect.left() + f32::from(TOAST_LEFT) + 11.0, first), notice.kind, icon, anim_time);
    let title_h = title.size().y;
    ui.painter().galley(rect.min + Vec2::new(text_left, pad), title, p.foreground);
    if let Some(detail) = detail {
        let below = rect.min + Vec2::new(text_left, pad + title_h + 2.0);
        ui.painter().galley(below, detail, p.foreground_muted);
    }
    let text = if notice.detail.is_empty() {
        notice.title.clone()
    } else {
        format!("{}. {}", notice.title.trim_end_matches('.'), notice.detail)
    };
    let role = if can_click { Role::Button } else { Role::Status };
    resp.widget_info(|| WidgetInfo::labeled(role, ui.is_enabled(), &text));
    let is_problem = matches!(notice.kind, Kind::Warning | Kind::Failed);
    ui.ctx().accesskit_node_builder(resp.id, |node| {
        node.set_live(if is_problem { Live::Assertive } else { Live::Polite });
    });
    let resp = if can_click && !over_close { resp.on_hover_cursor(CursorIcon::PointingHand) } else { resp };
    let mut is_closed = can_close && {
        IconButton::new(Icon::X, "Dismiss").small().show_at(ui, p, close_center, Id::unique(CLOSE_BUTTON)).clicked()
    };
    if can_close && resp.has_focus() && ui.input(|i| i.key_pressed(Key::Escape)) {
        is_closed = true;
    }
    (resp.clicked() && !over_close, is_closed)
}

fn act(ctx: &egui::Context, state: &mut AppState, notice: Notice) {
    match notice.act {
        Act::Nothing => {}
        Act::Restart => state.restart_requested = true,
        Act::Update { own, tools } => {
            state.update_toast.failure = None;
            state.update_toast.asked = (own, tools);
            state.update_toast.starts_tools = tools;
            state.update_wanted = true;
            state.install_update_requested |= own;
        }
        Act::ReloadDaemon => {
            open_settings(state);
            state.hexu_updates.request_daemon_restart();
        }
        Act::Settings => {
            open_settings(state);
            state.dismiss_update(notice.id);
        }
    }
    ctx.request_repaint();
}

fn open_settings(state: &mut AppState) {
    super::settings::open_section_by_name("updates", &mut state.config.settings_level);
    state.open_view(ActiveView::Settings);
}

impl AppState {
    /// Whether the app restarts into a new build without a click.
    pub fn restarts_by_itself(&self) -> bool {
        self.config.restart_on_update || self.update_wanted
    }

    /// Hides a notice for good. One about another version comes up again.
    fn dismiss_update(&mut self, id: String) {
        if id.is_empty() {
            return;
        }
        if id == "failure" {
            self.update_toast.failure = None;
            return;
        }
        let dismissed = &mut self.config.dismissed_updates;
        dismissed.retain(|existing| existing != &id);
        dismissed.push(id);
        let extra = dismissed.len().saturating_sub(REMEMBERED);
        dismissed.drain(..extra);
        self.config.save();
    }
}
