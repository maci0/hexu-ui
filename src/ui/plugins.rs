//! Built-in and compiled plugin screens.

use crate::accounts::AccountTask;
use crate::display::{
    error_text, home_relative, plural, provider_label, provider_name, relative_time,
};
use crate::flow;
use crate::motion;
use crate::client::{NOT_CONNECTED, UiCommand};
use crate::icons::Icon;
use crate::plugin_aot::{AotLoadStatus, PluginUiEvent, render_plugin_ui_tree};
use crate::plugins::{
    AliasChange, ScanAgent, StuckAgent, StuckSubagent, SubscriptionAccount, UsageWindow, validate_alias_name,
};
use crate::processes::LongRunning;
use crate::protocol::AgentStatus;
use crate::session::{recall, remember, remember_flag};
use crate::state::AppState;
use crate::theme::{Palette, ui_font, ui_row};
use crate::toast::Toast;
use crate::ui::accounts::{account_menu, add_button, resets_line, usage_note};
use crate::ui::composer::{take_enter, usage_tone};
use crate::ui::processes::{end_button, paint_cpu_use, paint_name};
use crate::ui::timeline::{open_connection_settings, show_unconnected, unconnected_note};
use crate::ui::widgets::{
    CONTROL_HEIGHT, ButtonKind, FieldStyle, IconButton, TextButton, Tone, badge, busy_button,
    cached_no_wrap_galley, confirm_removal, copy_button_at, elided_galley,
    empty_state, growing_field, hairline, hover_fill, muted, notice, page, page_column, page_header,
    paint_cached_text, paint_hover, paint_icon, paint_meter, paint_path, paint_status_indicator, paint_truncated_text,
    pointer_in, row_galley_top, search_field, text_field, text_tooltip, toggle_switch, tooltip,
    wrapped_galley,
};
use crate::win2k;
use egui::{
    Align, Align2, Color32, CornerRadius, FontId, Key, Layout, Margin, Pos2, Rect, RichText, Sense,
    Stroke, Ui, Vec2,
};
use fastframe_fonts::Weight;
use serde_json::json;

pub const PAGE_WIDTH: f32 = 860.0;

pub(super) fn progress_icon(ui: &Ui, at: Pos2, tint: Color32) {
    if motion::is_on() {
        super::widgets::paint_spinner(ui.painter(), at, 5.5, tint, motion::now());
    } else {
        super::widgets::paint_waiting_ring(ui.painter(), at, 5.5, tint);
    }
}

pub(super) fn progress_label(ui: &mut Ui, p: &Palette, text: &str) {
    let (slot, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
    progress_icon(ui, slot.center(), p.accent_text());
    ui.label(
        RichText::new(text)
            .font(ui_font(Weight::Regular, 13.0))
            .color(p.foreground_muted),
    );
}

pub(super) fn compiling_page(ui: &mut Ui, p: &Palette, name: &str) {
    ui.add_space((ui.available_height() * 0.46 - 20.0).max(24.0));
    ui.vertical_centered(|ui| {
        let (slot, _) = ui.allocate_exact_size(Vec2::splat(20.0), Sense::hover());
        progress_icon(ui, slot.center(), p.accent_text());
        ui.add_space(8.0);
        ui.label(
            RichText::new(format!("Compiling {name}"))
                .font(ui_font(Weight::Medium, 14.0))
                .color(p.foreground),
        );
    });
}

pub fn show_yolo_screen(ui: &mut Ui, state: &mut AppState) {
    crate::ui::yolo::show_yolo_screen(ui, state);
}

/// A bordered list whose rows run edge to edge.
pub fn list_card(ui: &mut Ui, p: &Palette, content: impl FnOnce(&mut Ui)) {
    let radius = if p.win2k || p.macos9 || p.nextstep {
        0
    } else if p.winxp {
        4
    } else {
        8
    };
    let fill = if p.win2k {
        win2k::WINDOW
    } else if let Some(g) = p.glass {
        Color32::from_rgba_unmultiplied(p.surface1.r(), p.surface1.g(), p.surface1.b(), g.card_alpha)
    } else {
        p.surface1
    };
    let mut frame = egui::Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(radius));
    if p.win2k {
        frame = frame.inner_margin(1.0);
    }
    let shown = frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 0.0;
        content(ui);
    });
    if let Some(g) = p.glass {
        super::glass::paint_glass_overlay_chrome(ui.painter(), shown.response.rect, f32::from(radius), g, 0.78);
    }
}

pub fn section_title(ui: &mut Ui, p: &Palette, title: &str, count: Option<usize>) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.label(
            RichText::new(title)
                .font(ui_font(Weight::SemiBold, 13.0))
                .color(p.foreground),
        );
        if let Some(count) = count {
            ui.label(muted(p, count.to_string()));
        }
    });
    ui.add_space(6.0);
}

/// Minutes in the two largest units (e.g. "3h 10m" or "2d 4h").
fn format_minutes(minutes: i64) -> String {
    let (days, hours, mins) = (minutes / 1440, minutes / 60 % 24, minutes % 60);
    match (days, hours, mins) {
        (0, 0, mins) => format!("{mins}m"),
        (0, hours, 0) => format!("{hours}h"),
        (0, hours, mins) => format!("{hours}h {mins}m"),
        (days, 0, _) => format!("{days}d"),
        (days, hours, _) => format!("{days}d {hours}h"),
    }
}

/// Time remaining until ISO timestamp (`None` if past or invalid).
pub(crate) fn time_until(iso: &str) -> Option<String> {
    let at = iso.parse::<jiff::Timestamp>().ok()?.as_second();
    let seconds = at - jiff::Timestamp::now().as_second();
    if seconds > 0 {
        crate::pane::changes_in((seconds - 1) % 60 + 1);
    }
    (seconds > 0).then(|| format_minutes((seconds + 59) / 60))
}

// ---------------------------------------------------------------------------
// Task board
// ---------------------------------------------------------------------------

enum BoardAction {
    OpenWorkspace(String),
    OpenAgent(String),
    NewAgentInWorkspace(String),
    StopAgent(String),
    ArchiveWorkspace(String),
    ArchiveAgent(String),
    TerminalsWorkspace(String),
    TerminalsAgent(String),
}

/// A group heading that folds its rows. Returns whether they show. A filter opens every group, so
/// `fixed` headings cannot be folded.
fn group_heading(ui: &mut Ui, p: &Palette, title: &str, count: usize, fixed: bool) -> bool {
    let key = format!("tasks/fold/{title}");
    let folded = !fixed && recall::<bool>(&key).unwrap_or(false);
    let size = Vec2::new(ui.available_width(), ui_row(26.0));
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let cy = rect.center().y;
    let background = ui.painter().add(egui::Shape::Noop);
    let title_w = paint_truncated_text(
        ui.painter(),
        rect.left(),
        cy,
        (rect.width() - 60.0).max(0.0),
        title,
        ui_font(Weight::SemiBold, 13.0),
        p.foreground,
    );
    let count = paint_cached_text(
        ui.painter(),
        Pos2::new(rect.left() + title_w + 6.0, cy),
        Align2::LEFT_CENTER,
        count.to_string(),
        ui_font(Weight::Regular, 12.0),
        p.foreground_muted,
    );
    ui.add_space(4.0);
    if fixed {
        return true;
    }
    let chevron_at = Pos2::new(count.right() + 12.0, cy);
    let button = Rect::from_x_y_ranges(rect.left() - 8.0..=chevron_at.x + 12.0, rect.y_range());
    let resp = ui
        .interact(button, ui.scope_id().with(&key), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    let hot = resp.hovered() || resp.has_focus();
    let fill = hover_fill(p).gamma_multiply(motion::hover(resp.id, hot));
    let radius = if p.win2k || p.macos9 || p.nextstep {
        CornerRadius::ZERO
    } else if p.winxp {
        CornerRadius::same(3)
    } else {
        CornerRadius::same(6)
    };
    ui.painter().set(background, egui::Shape::rect_filled(button, radius, fill));
    crate::ui::widgets::paint_focus_ring(ui, p, button, &resp);
    let chevron = if folded { Icon::ChevronRight } else { Icon::ChevronDown };
    let tint = if hot { p.foreground } else { p.foreground_muted };
    paint_icon(ui, chevron, chevron_at, 12.0, tint);
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::DisclosureTriangle, ui.is_enabled(), !folded, title)
    });
    flow::opens(&resp);
    if resp.clicked() {
        remember_flag(&key, !folded);
    }
    !folded
}

/// The chevron after the title of a row that has more under it. Clicking it does not open the task.
/// Returns whether it was clicked.
fn row_chevron(ui: &Ui, p: &Palette, row: Rect, at: Pos2, open: bool, id: egui::Id) -> bool {
    let hit = Rect::from_center_size(at, Vec2::splat(22.0));
    let resp = ui
        .interact(hit, id, Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    let icon = if open { Icon::ChevronDown } else { Icon::ChevronRight };
    let hot = resp.hovered() || resp.has_focus();
    let tint = if hot { p.foreground } else { p.foreground_muted };
    paint_icon(ui, icon, at, 12.0, tint);
    crate::ui::widgets::paint_focus_ring(ui, p, hit, &resp);
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::DisclosureTriangle, true, open, "Agents in this row"));
    flow::opens_below(row, &resp);
    resp.clicked()
}

/// Mark and text offsets for a task row at `depth`.
fn row_columns(rect: Rect, depth: u8) -> (f32, f32) {
    let mark = rect.left() + 20.0 + f32::from(depth) * 22.0;
    (mark, mark + 16.0)
}

/// Room for the chevron after a title.
const ROW_CHEVRON_W: f32 = 24.0;

/// Every workspace in one list, grouped by what it needs, with expandable groups and rows.
pub fn show_tasks_list(ui: &mut Ui, state: &mut AppState) {
    let p = state.palette;
    let now = if state.frame_now_secs > 0 {
        state.frame_now_secs
    } else {
        jiff::Timestamp::now().as_second()
    };
    let mut filter = recall::<String>("tasks/filter").unwrap_or_default();
    let mut action = None;

    page(ui, "tasks_list", PAGE_WIDTH, |ui| {
        let subtitle = "Every workspace, grouped by what it needs from you.";
        page_header(ui, &p, "Tasks", subtitle, |ui| {
            let width = ui.available_width().min(220.0);
            search_field(ui, &p, "board_filter", &mut filter, "Filter tasks", width);
        });

        let query = filter.trim().to_ascii_lowercase();
        let use_workspaces = !state.workspaces.is_empty();

        if use_workspaces {
            let mut groups: [Vec<&str>; 4] = Default::default();
            for ws_id in &state.sorted_workspace_ids {
                let Some(ws) = state.workspaces.get(ws_id) else {
                    continue;
                };
                if !ws.matches(&query) && state.workspace_agents_matching(ws_id, &query).is_empty() {
                    continue;
                }
                let group = match state.workspace_status(ws_id) {
                    AgentStatus::NeedsInput | AgentStatus::Unread => 0,
                    AgentStatus::Failed | AgentStatus::RateLimited => 1,
                    AgentStatus::Running => 2,
                    AgentStatus::Idle => 3,
                };
                groups[group].push(ws_id);
            }
            if groups.iter().all(Vec::is_empty) {
                if query.is_empty() && show_unconnected(ui, state, &p) {
                    return;
                }
                let (title, detail) = if query.is_empty() {
                    ("No tasks yet", "Workspaces you start show up here.")
                } else {
                    ("No matching tasks", "Try a title, a project or a branch.")
                };
                let clear = (!query.is_empty())
                    .then(|| TextButton::new(ButtonKind::Secondary, "Clear filter"));
                if empty_state(ui, &p, Icon::SquareKanban, title, detail, clear) {
                    filter.clear();
                    ui.ctx().request_repaint();
                }
                return;
            }
            for (title, ids) in ["Needs attention", "Failed", "Running", "Idle"]
                .into_iter()
                .zip(&groups)
            {
                if ids.is_empty() {
                    continue;
                }
                let open = group_heading(ui, &p, title, ids.len(), !query.is_empty());
                if open {
                    list_card(ui, &p, |ui| {
                        for (i, ws_id) in ids.iter().enumerate() {
                            if i > 0 {
                                hairline(ui, &p);
                            }
                            if let Some(picked) = board_workspace_row(ui, state, &p, ws_id, &query, now) {
                                action = Some(picked);
                            }
                        }
                    });
                }
                ui.add_space(16.0);
            }
        } else {
            let mut groups: [Vec<&str>; 4] = Default::default();
            for id in &state.listed_agent_ids {
                let Some(entry) = state.agents.get(id) else {
                    continue;
                };
                if !entry.title_lower.contains(&query) {
                    continue;
                }
                let group = match state.agent_status(id) {
                    AgentStatus::NeedsInput | AgentStatus::Unread => 0,
                    AgentStatus::Failed | AgentStatus::RateLimited => 1,
                    AgentStatus::Running => 2,
                    AgentStatus::Idle => 3,
                };
                groups[group].push(id);
            }
            if groups.iter().all(Vec::is_empty) {
                if query.is_empty() && show_unconnected(ui, state, &p) {
                    return;
                }
                let (title, detail) = if query.is_empty() {
                    ("No tasks yet", "Workspaces you start show up here.")
                } else {
                    ("No matching tasks", "Try a different title.")
                };
                let clear = (!query.is_empty())
                    .then(|| TextButton::new(ButtonKind::Secondary, "Clear filter"));
                if empty_state(ui, &p, Icon::SquareKanban, title, detail, clear) {
                    filter.clear();
                    ui.ctx().request_repaint();
                }
                return;
            }
            for (title, ids) in ["Needs attention", "Failed", "Running", "Idle"]
                .into_iter()
                .zip(&groups)
            {
                if ids.is_empty() {
                    continue;
                }
                let open = group_heading(ui, &p, title, ids.len(), !query.is_empty());
                if open {
                    list_card(ui, &p, |ui| {
                        for (i, id) in ids.iter().enumerate() {
                            if i > 0 {
                                hairline(ui, &p);
                            }
                            if let Some(picked) = board_agent_row(ui, state, &p, id, 0, true, now) {
                                action = Some(picked);
                            }
                        }
                    });
                }
                ui.add_space(16.0);
            }
        }
    });

    remember("tasks/filter", filter);
    match action {
        Some(BoardAction::OpenWorkspace(ws_id)) => state.select_workspace(ws_id),
        Some(BoardAction::OpenAgent(id)) => state.select_agent(id),
        Some(BoardAction::NewAgentInWorkspace(ws_id)) => {
            state.open_new_agent_in_workspace(Some(ws_id));
        }
        Some(BoardAction::StopAgent(id)) => state.stop_agent(id),
        Some(BoardAction::ArchiveWorkspace(ws_id)) => {
            state.ask_to_archive_workspace(ws_id);
        }
        Some(BoardAction::ArchiveAgent(id)) => {
            state.ask_to_archive_agent(id);
        }
        Some(BoardAction::TerminalsWorkspace(ws_id)) => {
            state.select_workspace(ws_id);
            state.open_terminal_tabs();
        }
        Some(BoardAction::TerminalsAgent(id)) => {
            state.select_agent(id);
            state.open_terminal_tabs();
        }
        None => {}
    }
}

fn board_workspace_row(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    ws_id: &str,
    query: &str,
    now: i64,
) -> Option<BoardAction> {
    let ws = state.workspaces.get(ws_id)?;
    let agents = state.workspace_agents(ws_id);
    let agent_in_row = state.agent_in_row(ws, &agents);
    let mut below = state.agents_below(ws, &agents, true);
    let expandable = !below.is_empty();
    let open_key = format!("tasks/open/{ws_id}");
    let mut expanded = expandable && recall::<bool>(&open_key).unwrap_or(false);
    // Only its agents match the filter, so show which.
    let revealed = !ws.matches(query);
    let matching = if revealed {
        state.workspace_agents_matching(ws_id, query)
    } else {
        Vec::new()
    };
    if revealed {
        below = &matching;
    }

    let size = Vec2::new(ui.available_width(), ui_row(48.0));
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, ws.title_across_projects()));
    let mut action = None;
    let mut toggled = false;
    if ui.is_rect_visible(rect) {
        let hovered = resp.has_focus() || pointer_in(ui, rect);
        let row_radius = CornerRadius::same(if p.win2k || p.macos9 || p.nextstep {
            0
        } else if p.winxp {
            3
        } else {
            7
        });
        paint_hover(ui, p, resp.id, rect, row_radius, hovered);
        crate::ui::widgets::paint_focus_ring(ui, p, rect, &resp);
        let cy = rect.center().y;
        let id = ui.scope_id().with(("board_ws", ws_id));
        let (dot_x, left) = row_columns(rect, 0);
        let dot_at = Pos2::new(dot_x, cy);
        let status = state.workspace_status(ws_id);
        paint_status_indicator(ui.painter(), dot_at, status, p, state.anim_time());

        let mut right = rect.right() - 14.0;
        if hovered {
            let mut buttons = vec![(
                IconButton::new(Icon::Archive, "Archive workspace").danger(),
                BoardAction::ArchiveWorkspace(ws_id.to_owned()),
            )];
            if let Some(id) = agent_in_row.filter(|id| state.agents[*id].snapshot.is_running()) {
                buttons.push((
                    IconButton::new(Icon::CircleStop, "Stop the agent"),
                    BoardAction::StopAgent(id.to_owned()),
                ));
            }
            buttons.push((
                IconButton::new(Icon::SquareTerminal, "Open terminals"),
                BoardAction::TerminalsWorkspace(ws_id.to_owned()),
            ));
            buttons.push((
                IconButton::new(Icon::Plus, "New agent in workspace"),
                BoardAction::NewAgentInWorkspace(ws_id.to_owned()),
            ));
            right += 4.0;
            for (i, (button, on_click)) in buttons.into_iter().enumerate() {
                let at = Pos2::new(right - 14.0, cy);
                if button.show_at(ui, p, at, id.with(i)).clicked() {
                    action = Some(on_click);
                }
                right -= 30.0;
            }
            right -= 6.0;
        } else {
            if let Some(secs) = state.workspace_updated_secs(ws_id) {
                let text = relative_time(secs, now);
                let font = ui_font(Weight::Regular, 12.0);
                let at = Pos2::new(right, cy);
                let painted = paint_cached_text(
                    ui.painter(),
                    at,
                    Align2::RIGHT_CENTER,
                    text,
                    font,
                    p.foreground_extra_muted,
                );
                right -= painted.width().max(ui_row(32.0)) + 12.0;
            }
            if let Some(cpu) = state.busy_workspaces.get(ws_id) {
                let cores = state.processes.snapshot.cores;
                right -= paint_cpu_use(ui, p, right, cy, *cpu, cores) + 12.0;
            }
        }

        let line = ui_row(9.0);
        let folds = expandable && !revealed;
        let title_w = paint_truncated_text(
            ui.painter(),
            left,
            cy - line,
            (right - left - if folds { ROW_CHEVRON_W } else { 0.0 }).max(0.0),
            ws.title_across_projects(),
            ui_font(Weight::Medium, 13.0),
            p.foreground,
        );
        let chevron_at = Pos2::new(left + title_w + 12.0, cy - line);
        if folds && row_chevron(ui, p, rect, chevron_at, expanded, id.with("toggle")) {
            expanded = !expanded;
            remember_flag(&open_key, expanded);
            toggled = true;
        }
        let mut parts = vec![ws.name_beside_title().to_owned()];
        parts.extend(ws.telling_branch().map(ToOwned::to_owned));
        parts.extend(state.agents_summary(&agents));
        if agent_in_row.is_some() && expandable {
            parts.push(plural(below.len(), "subagent"));
        }
        let mut detail = parts.join(" · ");
        if status == AgentStatus::NeedsInput {
            detail = format!("Waiting for permission · {detail}");
        }
        paint_truncated_text(
            ui.painter(),
            left,
            cy + line,
            (right - left).max(0.0),
            &detail,
            ui_font(Weight::Regular, 12.0),
            p.foreground_muted,
        );
        if resp.clicked() && !toggled && action.is_none() {
            action = Some(BoardAction::OpenWorkspace(ws_id.to_owned()));
        }
    }

    if expanded || revealed {
        for agent_id in below {
            hairline(ui, p);
            if let Some(picked) = board_agent_row(ui, state, p, agent_id, 1, false, now) {
                action = Some(picked);
            }
        }
    }
    action
}

fn board_agent_row(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    agent_id: &str,
    depth: u8,
    show_project: bool,
    now: i64,
) -> Option<BoardAction> {
    let entry = state.agents.get(agent_id)?;
    let snap = &entry.snapshot;
    let children = state.subagents.of(agent_id);
    let open_key = format!("tasks/open_agent/{agent_id}");
    let mut expanded = recall::<bool>(&open_key).unwrap_or(false);

    let row_h = if depth == 0 { 48.0 } else { 40.0 };
    let size = Vec2::new(ui.available_width(), ui_row(row_h));
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, snap.display_title()));
    let mut action = None;
    let mut toggled = false;
    if ui.is_rect_visible(rect) {
        let hovered = resp.has_focus() || pointer_in(ui, rect);
        let row_radius = CornerRadius::same(if p.win2k || p.macos9 || p.nextstep {
            0
        } else if p.winxp {
            3
        } else {
            7
        });
        paint_hover(ui, p, resp.id, rect, row_radius, hovered);
        crate::ui::widgets::paint_focus_ring(ui, p, rect, &resp);
        let cy = rect.center().y;
        let id = ui.scope_id().with(("board_row", agent_id));

        let (dot_x, left) = row_columns(rect, depth);
        let dot_at = Pos2::new(dot_x, cy);
        let status = state.agent_status(agent_id);
        paint_status_indicator(ui.painter(), dot_at, status, p, state.anim_time());

        let mut right = rect.right() - 14.0;
        if hovered {
            let mut buttons = vec![(
                IconButton::new(Icon::Archive, "Archive").danger(),
                BoardAction::ArchiveAgent(agent_id.to_owned()),
            )];
            if snap.is_running() {
                buttons.push((
                    IconButton::new(Icon::CircleStop, "Stop the agent"),
                    BoardAction::StopAgent(agent_id.to_owned()),
                ));
            }
            if depth == 0 {
                buttons.push((
                    IconButton::new(Icon::SquareTerminal, "Open terminals"),
                    BoardAction::TerminalsAgent(agent_id.to_owned()),
                ));
            }
            right += 4.0;
            for (i, (button, on_click)) in buttons.into_iter().enumerate() {
                let at = Pos2::new(right - 14.0, cy);
                if button.show_at(ui, p, at, id.with(i)).clicked() {
                    action = Some(on_click);
                }
                right -= 30.0;
            }
            right -= 6.0;
        } else {
            if let Some(secs) = entry.updated_secs {
                let text = relative_time(secs, now);
                let font = ui_font(Weight::Regular, 12.0);
                let at = Pos2::new(right, cy);
                let painted = paint_cached_text(
                    ui.painter(),
                    at,
                    Align2::RIGHT_CENTER,
                    text,
                    font,
                    p.foreground_extra_muted,
                );
                right -= painted.width().max(ui_row(32.0)) + 12.0;
            }
            if let Some(cpu) = state.busy_agents.get(agent_id) {
                let cores = state.processes.snapshot.cores;
                right -= paint_cpu_use(ui, p, right, cy, *cpu, cores) + 12.0;
            }
        }

        let line = ui_row(if depth == 0 { 9.0 } else { 8.0 });
        let folds = !children.is_empty();
        let title_w = paint_truncated_text(
            ui.painter(),
            left,
            cy - line,
            (right - left - if folds { ROW_CHEVRON_W } else { 0.0 }).max(0.0),
            snap.display_title(),
            ui_font(if depth == 0 { Weight::Medium } else { Weight::Regular }, 13.0),
            p.foreground,
        );
        let chevron_at = Pos2::new(left + title_w + 12.0, cy - line);
        if folds && row_chevron(ui, p, rect, chevron_at, expanded, id.with("toggle")) {
            expanded = !expanded;
            remember_flag(&open_key, expanded);
            toggled = true;
        }
        let provider = provider_name(&state.providers, &snap.provider);
        let mut detail = if show_project {
            format!("{} · {provider}", entry.project_label)
        } else {
            provider
        };
        if !children.is_empty() {
            detail = format!("{detail} · {}", plural(children.len(), "subagent"));
        }
        if status == AgentStatus::NeedsInput {
            detail = format!("Waiting for permission · {detail}");
        }
        paint_truncated_text(
            ui.painter(),
            left,
            cy + line,
            (right - left).max(0.0),
            &detail,
            ui_font(Weight::Regular, 12.0),
            p.foreground_muted,
        );
        if resp.clicked() && !toggled && action.is_none() {
            action = Some(BoardAction::OpenAgent(agent_id.to_owned()));
        }
    }

    if expanded && !children.is_empty() {
        for child_id in children {
            hairline(ui, p);
            if let Some(picked) = board_agent_row(ui, state, p, child_id, depth.saturating_add(1), false, now) {
                action = Some(picked);
            }
        }
    }
    action
}

// ---------------------------------------------------------------------------
// Subscriptions
// ---------------------------------------------------------------------------

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub(super) enum AccountAction {
    Refresh,
    SetDefault,
    SetEnabled(bool),
    SetNext(bool),
    ClearLimit,
    OpenBrowserProfile,
    Ask(AccountTask),
}

mod dashboard;
pub use dashboard::{Dashboard, show_subscriptions_screen};

/// The width of a column for `texts`, at least `min` and at most `max`.
fn column_width<'a>(
    ui: &Ui,
    texts: impl Iterator<Item = &'a str>,
    font: &FontId,
    color: Color32,
    min: f32,
    max: f32,
) -> f32 {
    let width = |text: &str| {
        cached_no_wrap_galley(ui.painter(), text, font.clone(), color)
            .size()
            .x
            .ceil()
    };
    texts.map(width).fold(min, f32::max).min(max.max(min))
}

/// Nominal span in seconds of a named usage window (`"5-hour"`, `"Weekly"`, `"3-day"`, etc.).
fn window_span_secs(label: &str) -> Option<i64> {
    let trimmed = label.trim();
    if trimmed.eq_ignore_ascii_case("weekly")
        || trimmed.to_ascii_lowercase().starts_with("weekly ")
    {
        return Some(7 * 86_400);
    }
    let (count, rest) = trimmed.split_once('-')?;
    let n: i64 = count.parse().ok()?;
    if n <= 0 {
        return None;
    }
    let unit = rest.split_whitespace().next()?;
    if unit.eq_ignore_ascii_case("hour") || unit.eq_ignore_ascii_case("hours") {
        Some(n * 3_600)
    } else if unit.eq_ignore_ascii_case("day") || unit.eq_ignore_ascii_case("days") {
        Some(n * 86_400)
    } else if unit.eq_ignore_ascii_case("minute") || unit.eq_ignore_ascii_case("minutes") {
        Some(n * 60)
    } else {
        None
    }
}

/// Fraction `0.0..=1.0` of `window`'s billing period that has elapsed at `now_secs`.
fn window_elapsed_fraction(window: &UsageWindow, now_secs: i64) -> Option<f32> {
    let span = window.minutes.map(|m| (m * 60.0) as i64).or_else(|| window_span_secs(&window.label))?;
    let resets = window.resets_at.as_deref()?.parse::<jiff::Timestamp>().ok()?.as_second();
    let remaining = resets - now_secs;
    if remaining <= 0 || remaining >= span {
        return None;
    }
    Some(((span - remaining) as f64 / span as f64).clamp(0.0, 1.0) as f32)
}

pub(super) fn account_actions(account: &SubscriptionAccount) -> Vec<(&'static str, AccountAction)> {
    let is_next = account.next_agent_until.is_some();
    let signed_out = account.status == "signed_out";
    let limited = account.status == "limited" || account.limited_until.is_some();
    let mut buttons = Vec::new();
    if signed_out && account.can_sign_in() {
        buttons.push(("Sign in", AccountAction::Ask(AccountTask::SignIn)));
    }
    if limited && account.usable_reset().is_some() {
        buttons.push(("Use a banked reset", AccountAction::Ask(AccountTask::Redeem)));
    }
    if limited && !account.ceiling_hit {
        buttons.push(("Clear limit", AccountAction::ClearLimit));
    }
    if account.selectable(false) && !account.is_default {
        buttons.push(("Make default", AccountAction::SetDefault));
    }
    if is_next {
        buttons.push(("Clear next agent", AccountAction::SetNext(false)));
    } else if account.selectable(false) && !limited {
        buttons.push(("Use for next agent", AccountAction::SetNext(true)));
    }
    buttons
}

#[cfg(test)]
#[test]
fn signed_out_accounts_can_clear_but_cannot_be_selected() {
    let mut account: SubscriptionAccount = serde_json::from_value(serde_json::json!({
        "id": "work", "family": "claude", "status": "signed_out"
    })).unwrap();
    let sign_in = ("Sign in", AccountAction::Ask(AccountTask::SignIn));
    assert_eq!(account_actions(&account), [sign_in]);
    account.auth = "api".into();
    assert!(account_actions(&account).is_empty());
    account.next_agent_until = Some("later".into());
    assert_eq!(account_actions(&account), [("Clear next agent", AccountAction::SetNext(false))]);
    account.status = "limited".into();
    account.limited_until = Some("later".into());
    assert_eq!(account_actions(&account), [
        ("Clear limit", AccountAction::ClearLimit),
        ("Make default", AccountAction::SetDefault),
        ("Clear next agent", AccountAction::SetNext(false)),
    ]);
    account.next_agent_until = None;
    assert_eq!(account_actions(&account), [
        ("Clear limit", AccountAction::ClearLimit),
        ("Make default", AccountAction::SetDefault),
    ]);
    account.status = "ready".into();
    account.limited_until = None;
    assert!(account_actions(&account).contains(&("Use for next agent", AccountAction::SetNext(true))));
}

/// Shows the change at once and asks the plugin to make it.
pub(super) fn apply_account_action(state: &mut AppState, account_id: String, action: &AccountAction) {
    if *action == AccountAction::Refresh {
        state.refresh_usage_for(json!({"accountId":account_id}));
        return;
    }
    if *action == AccountAction::OpenBrowserProfile {
        state.open_account_browser_profile(&account_id);
        return;
    }
    if let AccountAction::Ask(task) = action {
        let account = state.subscriptions.accounts.iter().find(|account| account.id == account_id).cloned();
        if let Some(account) = account {
            state.open_account_dialog(*task, account.family.clone(), Some(&account));
            state.changes.everything();
        }
        return;
    }
    if !matches!(state.connection, crate::state::ConnectionState::Connected(_)) {
        state.show_toast(Toast::warning(NOT_CONNECTED));
        return;
    }
    if state.account_changes.in_flight_mutations > 0 {
        state.show_toast(Toast::warning("Another account is being changed").detail("Try again in a moment"));
        return;
    }
    if !state.subscriptions.accounts.iter().any(|a| a.id == account_id) {
        return;
    }
    state.keep_accounts();
    let accounts = &mut state.subscriptions.accounts;
    let Some(index) = accounts.iter().position(|a| a.id == account_id) else {
        return;
    };
    let (method, input) = match action {
        AccountAction::Refresh | AccountAction::OpenBrowserProfile | AccountAction::Ask(_) => return,
        AccountAction::SetDefault => {
            let family = accounts[index].family.clone();
            for account in accounts.iter_mut().filter(|a| a.family == family) {
                account.is_default = account.id == account_id;
            }
            ("default", json!({ "accountId": account_id }))
        }
        AccountAction::SetEnabled(enabled) => {
            accounts[index].disabled = !enabled;
            if *enabled && accounts[index].status == "disabled" {
                accounts[index].status = "ready".into();
            }
            ("enabled", json!({ "accountId": account_id, "enabled": enabled }))
        }
        AccountAction::SetNext(enabled) => {
            let family = accounts[index].family.clone();
            if *enabled {
                for account in accounts.iter_mut().filter(|a| a.family == family) {
                    account.next_agent_until = (account.id == account_id).then(|| "pending".to_owned());
                }
            } else {
                accounts[index].next_agent_until = None;
            }
            (
                "next_agent",
                json!({ "accountId": account_id, "enabled": enabled }),
            )
        }
        AccountAction::ClearLimit => {
            accounts[index].limited_until = None;
            if accounts[index].status == "limited" {
                accounts[index].status = "ready".to_owned();
            }
            ("available", json!({ "accountId": account_id }))
        }
    };
    state.account_changes.in_flight_mutations += 1;
    state.subscriptions_revision = state.subscriptions_revision.wrapping_add(1);
    state.send_cmd(UiCommand::PluginRpc {
        plugin_id: state.resolve_plugin_id("subscriptions"),
        method: format!("subscriptions.accounts.{method}"),
        input,
    });
}

// ---------------------------------------------------------------------------
// Aliases
// ---------------------------------------------------------------------------

/// Slash commands that expand to longer prompts.
pub fn show_aliases_screen(ui: &mut Ui, state: &mut AppState) {
    let p = state.palette;
    let mut change = None;
    let mut action = None;
    let mut reload = false;
    let mut compress = false;
    let available = state.alias_compression_available();
    let compressing = state.aliases.is_compressing();
    let can_compress = available && state.aliases.can_compress();
    let compress_tip = if !available {
        "Needs a connected host that runs the Manager plugin".to_owned()
    } else if state.aliases.aliases.is_empty() {
        "Add an alias first".to_owned()
    } else {
        format!(
            "Ask {} to shorten the aliases without losing meaning",
            state.manager_display_name()
        )
    };

    page(ui, "paseo_aliases_screen", PAGE_WIDTH, |ui| {
        let subtitle = "Turn slash commands into prompts. Use {args} to insert the text after the command.";
        page_header(ui, &p, "Aliases", subtitle, |ui| {
            let label = if compressing { "Compressing" } else { "Compress" };
            let button = busy_button(
                TextButton::new(ButtonKind::Secondary, label).icon(Icon::Sparkles),
                compressing,
            );
            let response = button.enabled(can_compress).show(ui, &p);
            compress = tooltip(response, &p, &compress_tip, None).clicked();
        });
        crate::ui::widgets::card(ui, &p, |ui| change = alias_form(ui, &p, state));
        ui.add_space(20.0);

        if let Some(error) = &state.aliases.load_error {
            notice(ui, &p, Icon::CircleAlert, Tone::Danger, &format!("Could not load the aliases: {error}"));
            ui.add_space(8.0);
            reload = TextButton::new(ButtonKind::Secondary, "Try again").show(ui, &p).clicked();
            ui.add_space(16.0);
        }

        if state.aliases.aliases.is_empty() && state.aliases.revision.is_empty() {
            if state.aliases.load_error.is_none() && !show_unconnected(ui, state, &p) {
                empty_state(ui, &p, Icon::SquareSlash, "Loading aliases", "Reading them from the daemon.", None);
            }
            return;
        }
        if state.aliases.aliases.is_empty() {
            let detail = "Add one above, then type it in a message.";
            empty_state(ui, &p, Icon::SquareSlash, "No aliases yet", detail, None);
            return;
        }
        section_title(ui, &p, "Your aliases", Some(state.aliases.aliases.len()));
        if state.aliases.aliases.len() > UNSEARCHED_ALIASES || !state.aliases.filter.is_empty() {
            let width = ui.available_width();
            search_field(ui, &p, "alias_search", &mut state.aliases.filter, "Search aliases", width);
            ui.add_space(8.0);
        }
        let found = state.aliases.found();
        if found.is_empty() {
            let detail = "No command or text contains this.";
            let clear = TextButton::new(ButtonKind::Secondary, "Clear filter");
            if empty_state(ui, &p, Icon::Search, "No matching aliases", detail, Some(clear)) {
                state.aliases.filter.clear();
                ui.ctx().request_repaint();
            }
            return;
        }
        list_card(ui, &p, |ui| {
            let width = ui.available_width();
            let layout = alias_list_layout(ui, &p, &state.aliases, &found, width);
            let top = ui.cursor().top();
            let clip = ui.clip_rect();
            let first = layout.rows.partition_point(|r| top + r.y + r.height < clip.top());
            let end = layout.rows.partition_point(|r| top + r.y <= clip.bottom()).max(first);
            if first == end {
                ui.add_space(layout.total_height);
                #[cfg(test)]
                ALIAS_VISIBLE_ROWS_DRAWN.set(0);
                return;
            }
            if first > 0 {
                let skip = (layout.rows[first].y - 1.0).max(0.0);
                if skip > 0.0 {
                    ui.add_space(skip);
                }
            }
            for i in first..end {
                if i > 0 {
                    hairline(ui, &p);
                }
                let name = found[i];
                let expansion = &state.aliases.aliases[name];
                let asks = state.aliases.removing.as_deref() == Some(name);
                if let Some(chosen) = alias_row(ui, &p, name, expansion, layout.name_w, asks) {
                    action = Some((chosen, name.to_owned()));
                }
            }
            #[cfg(test)]
            ALIAS_VISIBLE_ROWS_DRAWN.set(end - first);
            if end < layout.rows.len() {
                let used = layout.rows[end - 1].y + layout.rows[end - 1].height;
                let rem = (layout.total_height - used).max(0.0);
                if rem > 0.0 {
                    ui.add_space(rem);
                }
            }
        });
    });

    let aliases = &mut state.aliases;
    if let Some((action, name)) = action {
        aliases.removing = None;
        match action {
            AliasAction::Edit => {
                aliases.new_expansion = aliases.aliases.get(&name).cloned().unwrap_or_default();
                aliases.new_name = format!("/{name}");
                aliases.error = None;
                aliases.focus_text = true;
            }
            AliasAction::Ask => aliases.removing = Some(name),
            AliasAction::Keep => {}
            AliasAction::Remove => change = Some(AliasChange { name, text: None }),
        }
    }
    if let Some(change) = change {
        state.save_alias(change);
    }
    if compress {
        state.compress_aliases();
    }
    if reload {
        state.read_aliases();
    }
}

/// Aliases that a page shows without a search field.
const UNSEARCHED_ALIASES: usize = 5;

/// Draws the fields for adding or replacing an alias. Returns the one to store.
fn alias_form(ui: &mut Ui, p: &Palette, state: &mut AppState) -> Option<AliasChange> {
    const NAME_W: f32 = 184.0;
    let aliases = &mut state.aliases;
    let mut submit = false;
    let label = |ui: &mut Ui, text: &str| {
        ui.label(
            RichText::new(text)
                .font(ui_font(Weight::Medium, 12.0))
                .color(p.foreground_muted),
        );
    };
    let stacked = ui.available_width() < 480.0;
    let typed = aliases.new_name.trim().trim_start_matches('/');
    let replaced = aliases.aliases.get(typed).filter(|text| *text != aliases.new_expansion.trim());
    let replaced = replaced.map(|_| typed.to_owned());
    let is_saving = aliases.is_saving();
    let ready = !is_saving && !aliases.new_name.trim().is_empty() && !aliases.new_expansion.trim().is_empty();
    let focus_text = std::mem::take(&mut aliases.focus_text);
    let save_button = |ui: &mut Ui| {
        let label = match (is_saving, &replaced) {
            (true, _) => "Saving",
            (false, Some(_)) => "Replace",
            (false, None) => "Save alias",
        };
        let button = TextButton::new(ButtonKind::Primary, label);
        let button = if is_saving { button.busy() } else { button };
        let resp = ui.add_enabled_ui(ready, |ui| button.show(ui, p)).inner;
        let resp = if !is_saving && !ready {
            resp.on_disabled_hover_text("Enter a command and expansion text")
        } else {
            resp
        };
        resp.clicked()
    };
    let entered = |ui: &Ui, resp: &egui::Response| {
        resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter))
    };
    let mono = FieldStyle {
        mono: true,
        ..Default::default()
    };
    // Enter saves, Shift+Enter inserts newline (matches composer).
    let expands_to = |ui: &mut Ui, text: &mut String, hint: &str| {
        let width = ui.available_width();
        let id = ui.make_persistent_id("alias_text");
        let enter = ui.memory(|m| m.has_focus(id))
            && ui.input_mut(|i| take_enter(&mut i.events, |m| !m.shift));
        let field = growing_field(ui, p, "alias_text", text, hint, width);
        if focus_text {
            ui.memory_mut(|m| m.request_focus(id));
            field.scroll_to_me(Some(Align::Center));
        }
        enter
    };
    if stacked {
        let width = ui.available_width();
        ui.spacing_mut().item_spacing.y = 6.0;
        label(ui, "Command");
        let name = &mut aliases.new_name;
        let resp = text_field(ui, p, "alias_name", name, "/fix", width, mono);
        submit |= entered(ui, &resp);
        ui.add_space(4.0);
        label(ui, "Expands to");
        submit |= expands_to(ui, &mut aliases.new_expansion, "Fix {args}");
        ui.add_space(6.0);
        submit |= save_button(ui);
    } else {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 12.0;
            ui.vertical(|ui| {
                ui.set_width(NAME_W);
                ui.spacing_mut().item_spacing.y = 6.0;
                label(ui, "Command");
                let name = &mut aliases.new_name;
                let resp = text_field(ui, p, "alias_name", name, "/fix", NAME_W, mono);
                submit |= entered(ui, &resp);
            });
            ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                let save_label = match (is_saving, &replaced) {
                    (true, _) => "Saving",
                    (false, Some(_)) => "Replace",
                    (false, None) => "Save alias",
                };
                let probe = TextButton::new(ButtonKind::Primary, save_label);
                let probe = if is_saving { probe.busy() } else { probe };
                let column = Vec2::new(probe.width(ui).max(ui_row(88.0)), 0.0);
                ui.allocate_ui_with_layout(column, Layout::top_down(Align::Max), |ui| {
                    ui.spacing_mut().item_spacing.y = 6.0;
                    // Align button with field's first line.
                    label(ui, "");
                    submit |= save_button(ui);
                });
                ui.with_layout(Layout::top_down(Align::Min), |ui| {
                    ui.spacing_mut().item_spacing.y = 6.0;
                    label(ui, "Expands to");
                    let hint = "Find the root cause of {args} and fix it";
                    submit |= expands_to(ui, &mut aliases.new_expansion, hint);
                });
            });
        });
    }
    let mut change = None;
    if submit && !is_saving {
        let name = aliases.new_name.trim().trim_start_matches('/').to_owned();
        let expansion = aliases.new_expansion.trim().to_owned();
        aliases.error = match validate_alias_name(&name) {
            Err(error) => Some(error),
            Ok(()) if expansion.is_empty() => Some("Enter the text it expands to.".to_owned()),
            Ok(()) => {
                change = Some(AliasChange { name, text: Some(expansion) });
                None
            }
        };
    }
    let line = match (&aliases.error, replaced) {
        (Some(error), _) => Some((error.clone(), p.status_text(p.status_danger, p.surface1))),
        (None, Some(name)) if !is_saving => {
            Some((format!("/{name} exists. Saving replaces its text."), p.foreground_muted))
        }
        _ => None,
    };
    if let Some((text, color)) = line {
        ui.add_space(8.0);
        let text = RichText::new(text).font(ui_font(Weight::Regular, 12.0)).color(color);
        ui.add(egui::Label::new(text).selectable(true).wrap());
    }
    change
}

enum AliasAction {
    Edit,
    Ask,
    Keep,
    Remove,
}

fn alias_font() -> FontId {
    crate::theme::ui_mono(13.0)
}

#[derive(Clone, PartialEq, Eq)]
struct AliasLayoutKey {
    aliases_hash: u64,
    found_len: usize,
    filter: String,
    fold_gen: u64,
    width_q: u32,
    font_size_bits: u32,
    mono_size_bits: u32,
    row_height_bits: u32,
    classic_font: bool,
    ppp_bits: u32,
    atlas_generation: u32,
    ctx_uid: u64,
}

#[derive(Clone, Copy)]
struct AliasRowSpan {
    y: f32,
    height: f32,
}

struct AliasListLayout {
    name_w: f32,
    rows: Vec<AliasRowSpan>,
    total_height: f32,
}

const ALIAS_LAYOUT_CACHE_MAX: usize = 4;

thread_local! {
    static ALIAS_FOLD_GEN: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static ALIAS_LAYOUT_CACHE: std::cell::RefCell<Vec<(AliasLayoutKey, std::sync::Arc<AliasListLayout>)>> =
        const { std::cell::RefCell::new(Vec::new()) };
    #[cfg(test)]
    static ALIAS_LAYOUT_BUILDS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    #[cfg(test)]
    static ALIAS_VISIBLE_ROWS_DRAWN: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The narrowest text column that still fits beside the name.
const ALIAS_MIN_TEXT_W: f32 = 200.0;
const ALIAS_BUTTONS_W: f32 = 132.0;
/// Lines of a long expansion that a folded row shows.
const ALIAS_FOLDED_LINES: usize = 3;

fn alias_row_height(ui: &Ui, p: &Palette, name: &str, expansion: &str, name_w: f32, width: f32) -> f32 {
    let name_col = name_w + 16.0;
    let stacked = width - 16.0 - name_col - ALIAS_BUTTONS_W < ALIAS_MIN_TEXT_W;
    let (left, above) = if stacked {
        (16.0, ui_row(20.0))
    } else {
        (16.0 + name_col, 0.0)
    };
    let text_w = (width - left - ALIAS_BUTTONS_W).max(40.0);
    let font = ui_font(Weight::Regular, 13.0);
    let mut text = wrapped_galley(ui, expansion, font.clone(), p.foreground_muted, text_w);
    let key = format!("alias/{name}");
    let long = text.rows.len() > ALIAS_FOLDED_LINES;
    let open = recall(&key).unwrap_or(false);
    if long && !open {
        let lines = expansion.lines().filter(|line| !line.trim().is_empty());
        let start = lines.take(ALIAS_FOLDED_LINES + 1).collect::<Vec<_>>().join("\n");
        text = wrapped_galley(ui, &start, font, p.foreground_muted, text_w);
        let mut job = (*text.job).clone();
        job.wrap.max_rows = ALIAS_FOLDED_LINES;
        text = elided_galley(ui.painter(), job);
    }
    (above + text.size().y + 20.0).max(ui_row(40.0))
}

fn alias_list_layout(
    ui: &Ui,
    p: &Palette,
    aliases: &crate::plugins::AliasesState,
    found: &[&str],
    width: f32,
) -> std::sync::Arc<AliasListLayout> {
    use std::hash::{Hash as _, Hasher as _};
    let mut hasher = crate::ui::widgets::FxHasher::default();
    aliases.revision.hash(&mut hasher);
    aliases.aliases.len().hash(&mut hasher);
    for (k, v) in &aliases.aliases {
        k.hash(&mut hasher);
        v.hash(&mut hasher);
    }
    let (ppp_bits, atlas_generation) = crate::ui::widgets::frame_render_metrics(ui.ctx());
    let key = AliasLayoutKey {
        aliases_hash: hasher.finish(),
        found_len: found.len(),
        filter: aliases.filter.clone(),
        fold_gen: ALIAS_FOLD_GEN.get(),
        width_q: (width.max(0.0) * 2.0).round() as u32,
        font_size_bits: crate::theme::ui_px(13.0).to_bits(),
        mono_size_bits: alias_font().size.to_bits(),
        row_height_bits: ui_row(40.0).to_bits(),
        classic_font: p.has_classic_font(),
        ppp_bits,
        atlas_generation,
        ctx_uid: crate::ui::widgets::frame_ctx_uid(),
    };
    if let Some(hit) = ALIAS_LAYOUT_CACHE.with_borrow(|cache| {
        cache.iter().find(|(k, _)| *k == key).map(|(_, layout)| std::sync::Arc::clone(layout))
    }) {
        return hit;
    }
    #[cfg(test)]
    ALIAS_LAYOUT_BUILDS.set(ALIAS_LAYOUT_BUILDS.get() + 1);

    // Of all aliases, so that a search does not move the texts.
    let names: Vec<_> = aliases.aliases.keys().map(|name| format!("/{name}")).collect();
    let font = alias_font();
    let name_w = column_width(
        ui,
        names.iter().map(String::as_str),
        &font,
        p.foreground,
        ui_row(132.0),
        width * 0.3,
    );
    let mut rows = Vec::with_capacity(found.len());
    let mut y = 0.0_f32;
    for (i, &name) in found.iter().enumerate() {
        if i > 0 {
            y += 1.0;
        }
        let expansion = &aliases.aliases[name];
        let height = alias_row_height(ui, p, name, expansion, name_w, width);
        rows.push(AliasRowSpan { y, height });
        y += height;
    }
    let layout = std::sync::Arc::new(AliasListLayout { name_w, rows, total_height: y });
    ALIAS_LAYOUT_CACHE.with_borrow_mut(|cache| {
        if cache.len() >= ALIAS_LAYOUT_CACHE_MAX {
            cache.remove(0);
        }
        cache.push((key, std::sync::Arc::clone(&layout)));
    });
    layout
}

fn alias_row(
    ui: &mut Ui,
    p: &Palette,
    name: &str,
    expansion: &str,
    name_w: f32,
    asks: bool,
) -> Option<AliasAction> {
    let question_w = ui_row(160.0);
    let name_col = name_w + 16.0;
    let width = ui.available_width();
    let stacked = width - 16.0 - name_col - ALIAS_BUTTONS_W < ALIAS_MIN_TEXT_W;
    let (left, above) = if stacked {
        (16.0, ui_row(20.0))
    } else {
        (16.0 + name_col, 0.0)
    };
    let text_w = (width - left - ALIAS_BUTTONS_W).max(40.0);
    let max_name_w = if stacked { text_w } else { name_w };
    let font = ui_font(Weight::Regular, 13.0);
    let mut text = wrapped_galley(ui, expansion, font.clone(), p.foreground_muted, text_w);
    let key = format!("alias/{name}");
    let long = text.rows.len() > ALIAS_FOLDED_LINES;
    let open = recall(&key).unwrap_or(false);
    if long && !open {
        // Blank lines would use up the space.
        let lines = expansion.lines().filter(|line| !line.trim().is_empty());
        let start = lines.take(ALIAS_FOLDED_LINES + 1).collect::<Vec<_>>().join("\n");
        text = wrapped_galley(ui, &start, font, p.foreground_muted, text_w);
        let mut job = (*text.job).clone();
        job.wrap.max_rows = ALIAS_FOLDED_LINES;
        text = elided_galley(ui.painter(), job);
    }
    let content_h = above + text.size().y;
    let height = (content_h + 20.0).max(ui_row(40.0));
    if asks {
        // Keeps the height of the row.
        let mut job = (*text.job).clone();
        job.wrap.max_width = (width - left - question_w).max(40.0);
        job.wrap.max_rows = text.rows.len();
        text = elided_galley(ui.painter(), job);
    }
    let (row, slot) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    if !ui.is_rect_visible(row) {
        return None;
    }
    let top = row.top() + (height - content_h) * 0.5;
    let line_h = if stacked {
        ui_row(18.0)
    } else {
        text.rows.first().map_or(0.0, |row| row.height())
    };
    let first_line = top + line_h * 0.5;
    let name_w = paint_truncated_text(
        ui.painter(),
        row.left() + 16.0,
        first_line,
        max_name_w,
        &format!("/{name}"),
        alias_font(),
        p.foreground,
    );
    let name_rect = egui::Rect::from_min_size(
        Pos2::new(row.left() + 16.0, first_line - ui_row(9.0)),
        Vec2::new(name_w, ui_row(18.0)),
    );
    if name_w >= max_name_w - 2.0 {
        let hover = ui.interact(name_rect, slot.id.with("name"), Sense::hover());
        tooltip(hover, p, &format!("/{name}"), None);
    }
    let text_top = if stacked {
        top + above
    } else {
        row_galley_top(ui.painter(), first_line, &text)
    };
    let at = Pos2::new(row.left() + left, text_top);
    ui.painter().galley(at, text, p.foreground_muted);

    let mut action = None;
    if asks {
        let half = ui_row(CONTROL_HEIGHT) * 0.5;
        let line = egui::Rect::from_x_y_ranges(row.x_range(), first_line - half..=first_line + half);
        let question = egui::UiBuilder::new()
            .id_salt(name)
            .max_rect(line.with_max_x(row.right() - 10.0))
            .layout(Layout::right_to_left(Align::Center));
        let remove = confirm_removal(&mut ui.new_child(question), p, "Remove")?;
        return Some(if remove { AliasAction::Remove } else { AliasAction::Keep });
    }
    let edit_tip = format!("Edit /{name}");
    let remove_tip = format!("Remove /{name}");
    let edit = IconButton::new(Icon::Pencil, &edit_tip).small();
    let remove = IconButton::new(Icon::Trash, &remove_tip).small().danger();
    let remove_at = Pos2::new(row.right() - 22.0, first_line);
    if long {
        let (icon, label) = if open {
            (Icon::ListChevronsDownUp, "Show less")
        } else {
            (Icon::ListChevronsUpDown, "Show all")
        };
        let at = remove_at - Vec2::new(78.0, 0.0);
        let fold = IconButton::new(icon, label).small();
        if fold.show_at(ui, p, at, slot.id.with("fold")).clicked() {
            remember_flag(&key, !open);
            ALIAS_FOLD_GEN.set(ALIAS_FOLD_GEN.get().wrapping_add(1));
        }
    }
    let copy = Rect::from_center_size(remove_at - Vec2::new(52.0, 0.0), Vec2::splat(24.0));
    copy_button_at(ui, p, copy, slot.id.with("copy"), &format!("Copy the text of /{name}"), expansion);
    if edit
        .show_at(ui, p, remove_at - Vec2::new(26.0, 0.0), slot.id.with("edit"))
        .clicked()
    {
        action = Some(AliasAction::Edit);
    }
    if remove
        .show_at(ui, p, remove_at, slot.id.with("remove"))
        .clicked()
    {
        action = Some(AliasAction::Ask);
    }
    action
}

// ---------------------------------------------------------------------------
// Cleanup
// ---------------------------------------------------------------------------

enum CleanupAction {
    /// Opens the chat of an agent, or that of its subagent.
    Open(String, Option<StuckSubagent>),
    EndSubagents(String),
    EndProcesses(String, Vec<u32>),
}

/// Scan coverage, and subagents and subprocesses that need attention.
pub fn show_cleanup_screen(ui: &mut Ui, state: &mut AppState) {
    let p = state.palette;
    let mut scan = false;
    let mut action = None;
    let mut clean = None;
    let now = state.frame_now_secs;
    let sample = (state.processes.revision, now.div_euclid(60));
    if state.cleanup.long_running.0 != sample {
        state.cleanup.long_running = (sample, state.processes.snapshot.long_running(now));
    }
    let versions = (state.agents_version, state.workspaces_version, now.div_euclid(60));
    if state.cleanup.stale.0 != versions {
        state.cleanup.stale = (versions, state.find_stale());
    }
    let cleanup = &mut state.cleanup;
    if let Some(deadline) = cleanup.scan_deadline
        && (cleanup.scanning || !cleanup.provider_pending.is_empty())
    {
        let remaining = deadline.saturating_duration_since(crate::time::Instant::now());
        if remaining.is_zero() {
            cleanup.provider_failed += cleanup.provider_pending.len();
            cleanup.provider_pending.clear();
            cleanup.claude_scan_failed |= std::mem::take(&mut cleanup.scanning);
        } else {
            ui.ctx().request_repaint_after(remaining);
        }
    }
    let cleanup = &state.cleanup;
    let scanning = cleanup.scanning || !cleanup.provider_pending.is_empty();
    let provider_candidates = state.cleanup_provider_candidates();
    let review_count: usize = provider_candidates.iter().map(|agent| agent.subagents.len()).sum();
    let stuck_count = cleanup.total_stuck_count();
    let (transcript_status, transcript_tone) = if cleanup.scanning {
        ("Checking transcripts".to_owned(), Tone::Info)
    } else if cleanup.claude_scan_failed {
        ("Scan failed".to_owned(), Tone::Warning)
    } else if cleanup.unresolved > 0 {
        (format!("{} without a transcript", plural(cleanup.unresolved as usize, "session")), Tone::Warning)
    } else if stuck_count > 0 {
        ("Went silent before they finished".to_owned(), Tone::Neutral)
    } else {
        ("None went silent".to_owned(), Tone::Neutral)
    };
    let checked = cleanup.provider_checked.len();
    let finished = checked + cleanup.provider_failed;
    let total = finished + cleanup.provider_pending.len();
    let (provider_status, provider_tone) = if !cleanup.provider_pending.is_empty() {
        (format!("{finished} of {total} finished"), Tone::Info)
    } else if cleanup.provider_failed > 0 {
        (format!("{checked} checked · {} unavailable", cleanup.provider_failed), Tone::Warning)
    } else {
        (format!("{} checked", plural(checked, "agent")), Tone::Neutral)
    };

    let mut to_connection = false;
    page(ui, "paseo_cleanup_screen", PAGE_WIDTH, |ui| {
        let subtitle = "End stuck subagents, and archive what was quiet for a week.";
        page_header(ui, &p, "Cleanup", subtitle, |ui| {
            let label = if scanning { "Scanning" } else { "Rescan" };
            let button = busy_button(
                TextButton::new(ButtonKind::Secondary, label).icon(Icon::RefreshCw),
                scanning,
            );
            ui.add_enabled_ui(!scanning, |ui| {
                scan = button.show(ui, &p).clicked();
            });
        });
        if let Some(error) = &cleanup.error {
            notice(ui, &p, Icon::CircleAlert, Tone::Danger, error);
            ui.add_space(16.0);
        }
        if let Some(message) = &cleanup.last_message {
            notice(ui, &p, Icon::CircleCheck, Tone::Success, message);
            ui.add_space(16.0);
        }
        let transcript = |ui: &mut Ui| {
            cleanup_overview(
                ui,
                &p,
                Icon::FileText,
                "Claude transcripts",
                stuck_count,
                "stuck",
                &transcript_status,
                transcript_tone,
                None,
            );
        };
        let provider = |ui: &mut Ui| {
            cleanup_overview(
                ui,
                &p,
                Icon::Clock,
                "Provider status",
                review_count,
                "to review",
                &provider_status,
                provider_tone,
                (!cleanup.provider_pending.is_empty()).then(|| finished as f32 / total as f32),
            );
        };
        if ui.available_width() >= 480.0 {
            ui.scope(|ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                ui.columns(2, |columns| {
                    transcript(&mut columns[0]);
                    provider(&mut columns[1]);
                });
            });
        } else {
            transcript(ui);
            ui.add_space(8.0);
            provider(ui);
        }
        const SECTION_GAP: f32 = 20.0;
        const CARD_GAP: f32 = 8.0;
        let long_running = &cleanup.long_running.1;
        let stale = &cleanup.stale.1;
        let is_stuck = !cleanup.stuck_agents.is_empty() || !provider_candidates.is_empty() || !long_running.is_empty();
        if !is_stuck && stale.is_empty() {
            ui.add_space(SECTION_GAP);
            if let Some(clicked) = unconnected_note(ui, &p, &state.connection) {
                to_connection = clicked;
                return;
            }
            let sampling = state.sees_processes() && state.processes.snapshot.cores == 0;
            let (title, detail) = if scanning || sampling {
                ("Scanning", "Checking transcripts, provider subagent status and subprocesses.")
            } else {
                ("Nothing to clean up", "Stuck subagents, subprocesses older than an hour and what was quiet for a week show up here.")
            };
            empty_state(ui, &p, Icon::BrushCleaning, title, detail, None);
            return;
        }
        if !provider_candidates.is_empty() {
            ui.add_space(SECTION_GAP);
            section_title(ui, &p, "Still reported running after an hour", None);
            for (i, agent) in cleanup_oldest_first(&provider_candidates).into_iter().enumerate() {
                if i > 0 {
                    ui.add_space(CARD_GAP);
                }
                action = stuck_agent_card(ui, &p, agent, true, true, None).or(action.take());
            }
        }
        if !cleanup.stuck_agents.is_empty() {
            ui.add_space(SECTION_GAP);
            section_title(ui, &p, "Stuck Claude subagents", None);
            for (i, agent) in cleanup_oldest_first(&cleanup.stuck_agents).into_iter().enumerate() {
                if i > 0 {
                    ui.add_space(CARD_GAP);
                }
                let can_end = cleanup.purging.is_none();
                action = stuck_agent_card(ui, &p, agent, false, can_end, cleanup.scan_deadline).or(action.take());
            }
        }
        if !long_running.is_empty() {
            ui.add_space(SECTION_GAP);
            section_title(ui, &p, "Subprocesses older than an hour", None);
            crate::pane::changes_in(60 - now.rem_euclid(60));
            let mut agents: Vec<&str> = Vec::new();
            for entry in long_running {
                if !agents.contains(&entry.agent_id.as_str()) {
                    agents.push(&entry.agent_id);
                }
            }
            for (i, id) in agents.into_iter().enumerate() {
                if i > 0 {
                    ui.add_space(CARD_GAP);
                }
                action = long_running_card(ui, &p, state, id).or(action.take());
            }
        }
        clean = super::stale::show(ui, &p, stale);
    });

    if to_connection {
        open_connection_settings(state);
    }
    if let Some(clean) = clean {
        super::stale::apply(state, clean);
    }
    if scan {
        state.trigger_cleanup_scan();
    }
    match action {
        Some(CleanupAction::Open(agent_id, stuck)) => {
            let child_id = stuck.and_then(|stuck| state.stuck_subagent_id(&agent_id, &stuck));
            state.select_agent(agent_id.clone());
            if let Some(child_id) = child_id {
                state.open_provider_subagent(agent_id, child_id);
            }
        }
        Some(CleanupAction::EndSubagents(agent_id)) => purge_agent(state, &agent_id),
        Some(CleanupAction::EndProcesses(name, pids)) => {
            let mut failed = None;
            for pid in pids {
                match state.processes.end_tree(pid) {
                    // It ended by itself since the last sample.
                    Err(error) if error.kind() != std::io::ErrorKind::NotFound => failed = Some(error),
                    _ => {}
                }
            }
            let message = match failed {
                None => Toast::done(format!("Ended {name}")),
                Some(error) => Toast::failed(format!("Could not end {name}")).detail(error_text(&error)),
            };
            state.show_toast(message);
        }
        None => {}
    }
}

fn cleanup_overview(
    ui: &mut Ui,
    p: &Palette,
    icon: Icon,
    title: &str,
    count: usize,
    unit: &str,
    status: &str,
    tone: Tone,
    progress: Option<f32>,
) {
    let radius = if p.win2k || p.macos9 || p.nextstep {
        0
    } else if p.winxp {
        4
    } else {
        8
    };
    let fill = if p.win2k {
        win2k::WINDOW
    } else if let Some(g) = p.glass {
        Color32::from_rgba_unmultiplied(p.surface1.r(), p.surface1.g(), p.surface1.b(), g.card_alpha)
    } else {
        p.surface1
    };
    let shown = egui::Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(radius))
        .inner_margin(Margin::same(14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.horizontal(|ui| {
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(25.0), Sense::hover());
                let icon_radius = if p.win2k || p.macos9 || p.nextstep {
                    0
                } else if p.winxp {
                    3
                } else {
                    6
                };
                ui.painter().rect_filled(rect, CornerRadius::same(icon_radius), p.surface3);
                paint_icon(ui, icon, rect.center(), 14.0, p.foreground_muted);
                ui.label(RichText::new(title).font(ui_font(Weight::SemiBold, 13.0)).color(p.foreground));
            });
            ui.horizontal(|ui| {
                let color = if count > 0 {
                    p.status_text(p.status_warning, p.surface1)
                } else {
                    p.foreground
                };
                ui.label(RichText::new(count.to_string()).font(ui_font(Weight::SemiBold, 26.0)).color(color));
                ui.label(muted(p, unit));
            });
            let (line, line_resp) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), ui_row(17.0)), Sense::hover());
            let font = ui_font(Weight::Regular, 12.0);
            let (cy, color) = (line.center().y, p.status_text(tone.color(p), p.surface1));
            let used_w = paint_truncated_text(ui.painter(), line.left(), cy, line.width(), status, font, color);
            if used_w >= line.width() - 2.0 {
                tooltip(line_resp, p, status, None);
            }
            // Placed in margin so metered and unmetered cards match height.
            if let Some(progress) = progress {
                let meter = Rect::from_x_y_ranges(line.x_range(), line.bottom() + 5.0..=line.bottom() + 8.0);
                paint_meter(ui, p, meter, progress, p.dot_running);
            }
        });
    if let Some(g) = p.glass {
        super::glass::paint_glass_overlay_chrome(ui.painter(), shown.response.rect, f32::from(radius), g, 0.78);
    }
}

fn cleanup_oldest_first(agents: &[StuckAgent]) -> Vec<&StuckAgent> {
    let mut ordered: Vec<_> = agents
        .iter()
        .map(|agent| {
            let longest = agent.subagents.iter().map(|child| child.idle_ms).fold(0.0, f64::max);
            (longest, agent)
        })
        .collect();
    ordered.sort_by(|(a, _), (b, _)| b.total_cmp(a));
    ordered.into_iter().map(|(_, agent)| agent).collect()
}

/// Room for the chevron at the end of a row that opens a chat.
pub(super) const OPENS_W: f32 = 30.0;

/// Makes `row` a button that opens a chat, with a chevron at its end.
pub(super) fn opening_row(ui: &Ui, p: &Palette, row: Rect, id: egui::Id, label: &str, radius: CornerRadius) -> egui::Response {
    let resp = ui.interact(row, id, Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
    crate::render_cache::record_widget(&resp);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label));
    let hot = resp.hovered() || resp.has_focus();
    paint_hover(ui, p, id, row, radius, hot);
    crate::ui::widgets::paint_focus_ring(ui, p, row, &resp);
    let at = Pos2::new(row.right() - 15.0, row.center().y);
    paint_icon(ui, Icon::ChevronRight, at, 13.0, if hot { p.foreground } else { p.foreground_muted });
    resp
}

/// The first row of a card: an agent above its folder, and a button to end what the card lists.
/// Returns whether each was clicked. Only a row that `opens` leads to the chat of the agent.
fn cleanup_card_head(
    ui: &mut Ui,
    p: &Palette,
    (title, cwd): (&str, Option<&str>),
    opens: bool,
    end: Option<&str>,
) -> (bool, bool) {
    let size = Vec2::new(ui.available_width(), ui_row(52.0));
    let (head, slot) = ui.allocate_exact_size(size, Sense::hover());
    let mut right = head.right() - 16.0;
    let mut open = false;
    if opens {
        let top = if p.win2k || p.macos9 || p.nextstep {
            0
        } else if p.winxp {
            3
        } else {
            7
        };
        let radius = CornerRadius { nw: top, ne: top, sw: 0, se: 0 };
        let resp = opening_row(ui, p, head, slot.id.with("open"), title, radius);
        open = resp.clicked();
        tooltip(resp, p, "Open the agent’s chat", None);
        right = head.right() - OPENS_W;
    }
    let mut ended = false;
    if let Some(end) = end {
        let place = egui::UiBuilder::new()
            .id_salt("end")
            .max_rect(head.with_max_x(right))
            .layout(Layout::right_to_left(Align::Center));
        ui.scope_builder(place, |ui| {
            let button = TextButton::new(ButtonKind::Danger, end).show(ui, p);
            ended = button.clicked();
            right = button.rect.left() - 12.0;
        });
    }
    let left = head.left() + 16.0;
    let (line, cy, width) = (ui_row(9.0), head.center().y, (right - left).max(0.0));
    let font = ui_font(Weight::Medium, 13.0);
    paint_truncated_text(ui.painter(), left, cy - line, width, title, font, p.foreground);
    let folder = home_relative(cwd.unwrap_or_default().as_ref());
    let font = ui_font(Weight::Regular, 12.0);
    paint_path(ui.painter(), left, cy + line, width, &folder, font, p.foreground_muted);
    (open && !ended, ended)
}

/// What one agent started long ago and still runs.
fn long_running_card(ui: &mut Ui, p: &Palette, state: &AppState, agent_id: &str) -> Option<CleanupAction> {
    let entries: Vec<&LongRunning> =
        state.cleanup.long_running.1.iter().filter(|entry| entry.agent_id == agent_id).collect();
    let agent = state.agents.get(agent_id).map(|entry| &entry.snapshot);
    let title = agent.map_or("Archived agent", |agent| agent.display_title());
    let cwd = agent.map(|agent| agent.cwd.as_str()).or(entries.first()?.cwd.as_deref());
    let asked_id = ui.make_persistent_id(("cleanup_end_process", state.cleanup.scan_deadline));
    let mut action = None;
    list_card(ui, p, |ui| {
        if cleanup_card_head(ui, p, (title, cwd), agent.is_some(), None).0 {
            action = Some(CleanupAction::Open(agent_id.to_owned(), None));
        }
        for entry in entries {
            hairline(ui, p);
            let size = Vec2::new(ui.available_width(), ui_row(38.0));
            let (row, _) = ui.allocate_exact_size(size, Sense::hover());
            if !ui.is_rect_visible(row) {
                continue;
            }
            let id = asked_id.with((agent_id, &entry.name, &entry.args));
            let count = entry.pids.len();
            let name = if count > 1 { format!("{count} × {}", entry.name) } else { entry.name.clone() };
            let resp = ui.interact(row, id, Sense::hover());
            let cmd = if entry.args.is_empty() {
                entry.name.clone()
            } else {
                format!("{} {}", entry.name, entry.args)
            };
            text_tooltip(resp, p, &cmd, ui_font(Weight::Regular, 12.0));

            let cy = row.center().y;
            let icon_at = Pos2::new(row.left() + 24.0, cy);
            paint_icon(ui, Icon::SquareTerminal, icon_at, 16.0, p.foreground_muted);
            let asked = ui.data(|data| data.get_temp::<egui::Id>(asked_id)) == Some(id);
            let end = id.with("end");
            let mut right = row.right() - 36.0;
            if asked {
                let several = count > 1 || entry.has_children;
                if end_button(ui, p, row, true, several, end) {
                    ui.data_mut(|data| data.remove::<egui::Id>(asked_id));
                    action = Some(CleanupAction::EndProcesses(name.clone(), entry.pids.clone()));
                } else if ui.input(|i| i.pointer.any_click()) && !pointer_in(ui, row) {
                    ui.data_mut(|data| data.remove::<egui::Id>(asked_id));
                }
                let end_label = if several { "End all" } else { "End" };
                let end_w = cached_no_wrap_galley(ui.painter(), end_label, ui_font(Weight::Medium, 12.0), p.foreground)
                    .size()
                    .x
                    .ceil()
                    + 22.0;
                right = (row.right() - end_w).min(right - ui_row(40.0));
            } else {
                let tip = match (count, entry.has_children) {
                    (1, false) => "End this process",
                    (1, true) => "End this process and everything under it",
                    _ => "End these processes and everything under them",
                };
                let button = IconButton::new(Icon::X, tip).small().danger();
                if button.show_at(ui, p, Pos2::new(row.right() - 18.0, cy), end).clicked() {
                    ui.data_mut(|data| data.insert_temp(asked_id, id));
                }
                let age = format_minutes((state.frame_now_secs - entry.started_at) / 60);
                let font = ui_font(Weight::Regular, 12.0);
                let color = p.foreground_extra_muted;
                let at = Pos2::new(right, cy);
                right = paint_cached_text(ui.painter(), at, Align2::RIGHT_CENTER, age, font, color).left();
            }
            let names = (name.as_str(), entry.args.as_str());
            paint_name(ui, p, row.left() + 40.0, cy, right - 12.0, names, Weight::Regular);
        }
    });
    action
}

/// `review` is for subagents that the provider reports. The others can be ended here.
fn stuck_agent_card(
    ui: &mut Ui,
    p: &Palette,
    agent: &StuckAgent,
    review: bool,
    can_end: bool,
    scan: Option<crate::time::Instant>,
) -> Option<CleanupAction> {
    let mut action = None;
    let confirm_id = ui.make_persistent_id(("cleanup_confirm", &agent.agent_id, scan));
    let mut confirming = ui.data(|data| data.get_temp::<bool>(confirm_id)).unwrap_or(false);
    list_card(ui, p, |ui| {
        let title = agent.title.as_deref().filter(|s| !s.is_empty()).unwrap_or(&agent.agent_id);
        let end = match agent.subagents.len() {
            1 => "End subagent".to_owned(),
            count => format!("End {count} subagents"),
        };
        let names = (title, agent.cwd.as_deref());
        let (open, ended) = cleanup_card_head(ui, p, names, true, (!review && can_end).then_some(end.as_str()));
        confirming |= ended;
        if open {
            action = Some(CleanupAction::Open(agent.agent_id.clone(), None));
        }
        let mut subagents: Vec<_> = agent.subagents.iter().collect();
        subagents.sort_by(|a, b| b.idle_ms.total_cmp(&a.idle_ms));
        for sub in subagents {
            hairline(ui, p);
            let size = Vec2::new(ui.available_width(), ui_row(38.0));
            let (row, _) = ui.allocate_exact_size(size, Sense::hover());
            if !ui.is_rect_visible(row) {
                continue;
            }
            let id = confirm_id.with(&sub.task_id);
            let sub_radius = CornerRadius::same(if p.win2k || p.macos9 || p.nextstep {
                0
            } else if p.winxp {
                3
            } else {
                5
            });
            let resp = opening_row(ui, p, row, id, &sub.title, sub_radius);
            if resp.clicked() {
                action = Some(CleanupAction::Open(agent.agent_id.clone(), Some(sub.clone())));
            }
            let cy = row.center().y;
            let icon_at = Pos2::new(row.left() + 24.0, cy);
            paint_icon(ui, Icon::Bot, icon_at, 16.0, p.foreground_muted);
            let elapsed = format_minutes((sub.idle_ms / 60_000.0) as i64);
            let idle = if review { format!("{elapsed} ago") } else { format!("Idle {elapsed}") };
            let font = ui_font(Weight::Regular, 12.0);
            let at = Pos2::new(row.right() - OPENS_W, cy);
            let idle_w = paint_cached_text(
                ui.painter(),
                at,
                Align2::RIGHT_CENTER,
                idle,
                font,
                p.foreground_extra_muted,
            )
            .width();
            let left = row.left() + 40.0;
            paint_truncated_text(
                ui.painter(),
                left,
                cy,
                (at.x - idle_w - 12.0 - left).max(0.0),
                &sub.title,
                ui_font(Weight::Regular, 13.0),
                p.foreground,
            );
            tooltip(resp, p, sub.description.as_deref().unwrap_or(&sub.title), None);
        }
        if confirming {
            hairline(ui, p);
            egui::Frame::new().inner_margin(Margin::same(10)).show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::splat(6.0);
                    ui.set_min_height(ui_row(CONTROL_HEIGHT));
                    ui.label(muted(p, format!("End {}?", plural(agent.subagents.len(), "subagent"))));
                    if let Some(end) = confirm_removal(ui, p, "End") {
                        if end {
                            action = Some(CleanupAction::EndSubagents(agent.agent_id.clone()));
                        }
                        confirming = false;
                    }
                });
            });
        }
    });
    if confirming {
        ui.data_mut(|data| data.insert_temp(confirm_id, true));
    } else {
        ui.data_mut(|data| data.remove::<bool>(confirm_id));
    }
    action
}

/// Drops the agent from the list at once and asks the plugin to end its subagents.
fn purge_agent(state: &mut AppState, agent_id: &str) {
    // One at a time, as an answer does not say which agent it is about.
    if state.cleanup.purging.is_some() {
        return;
    }
    let stuck = &mut state.cleanup.stuck_agents;
    let Some(index) = stuck.iter().position(|a| a.agent_id == agent_id) else {
        return;
    };
    let agent = stuck.remove(index);
    state.cleanup.purging = Some(agent.clone());
    let task_ids: Vec<String> = agent.subagents.into_iter().map(|s| s.task_id).collect();
    let scan = ScanAgent {
        agent_id: agent.agent_id,
        session_id: agent.session_id,
        title: agent.title,
        cwd: agent.cwd,
        running: agent.running,
    };
    state.send_cmd(UiCommand::PluginRpc {
        plugin_id: state.resolve_plugin_id("cleanup"),
        method: "stuck.purge".into(),
        input: json!({ "agent": scan, "taskIds": task_ids }),
    });
}

// ---------------------------------------------------------------------------
// Screens of compiled plugins
// ---------------------------------------------------------------------------

/// Shows the selected screen of a plugin that Porffor compiled into a library.
pub fn show_aot_plugin_screen(ui: &mut Ui, state: &mut AppState) {
    let p = state.palette;
    let Some((plugin_id, screen_id)) = state.selected_aot_screen.clone() else {
        return;
    };
    // A compiled page has no pictures and takes no mouse or keyboard input for the agent's desktop.
    if plugin_id == crate::cua::PLUGIN {
        super::cua::show_page(ui, state);
        return;
    }
    let output = state.aot_plugins.output_for(&plugin_id).cloned();
    let screen = output.as_ref().and_then(|out| {
        out.screens
            .iter()
            .find(|s| s.id == screen_id)
            .or_else(|| out.screens.first())
    });

    let mut switch_screen: Option<String> = None;
    let mut picked_screen: Option<String> = None;
    let mut ui_event: Option<PluginUiEvent> = None;

    let plugin_name = state.plugin_name(&plugin_id).to_owned();
    let subtitle = state.plugin_description(&plugin_id);
    let status = state.aot_plugins.status(&plugin_id).clone();
    let last_title = state.aot_plugins.last_title(&plugin_id, &screen_id);
    let last_title = last_title.unwrap_or(&plugin_name).to_owned();

    let page_width = screen
        .and_then(|s| s.tree.preferred_max_width())
        .map_or(PAGE_WIDTH, |w| w.clamp(PAGE_WIDTH, 1280.0));
    // Each new width costs an evaluation, so the plugin follows a drag in steps.
    let mut width = page_column(ui.available_width(), page_width);
    let width_id = egui::Id::unique("aot_page_width");
    let last = ui.data_mut(|d| std::mem::replace(d.get_temp_mut_or(width_id, width), width));
    if last != width {
        width = (width / 16.0).floor() * 16.0;
        ui.ctx().request_repaint();
    }
    if state.aot_viewport_width != width {
        state.aot_viewport_width = width;
        ui.ctx().request_repaint();
    }

    page(ui, "paseo_aot_plugin_screen", page_width, |ui| {
        let title = screen
            .map(|s| s.title.as_str())
            .filter(|t| !t.is_empty())
            .unwrap_or(&last_title);
        let own_header = output.is_some()
            && screen.is_some_and(|s| s.tree.render_error().is_none() && s.tree.has_own_header());
        let alt_settings = output.as_ref().and_then(|out| {
            let cur_is_settings = screen.is_some_and(|s| s.is_settings);
            if cur_is_settings {
                out.screens.iter().find(|s| !s.is_settings).map(|s| (s.id.clone(), false))
            } else {
                out.screens.iter().find(|s| s.is_settings).map(|s| (s.id.clone(), true))
            }
        });
        if !own_header {
            page_header(ui, &p, title, &subtitle, |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                if let Some((target_id, to_settings)) = &alt_settings {
                    let button = if *to_settings {
                        IconButton::new(Icon::Settings, "Settings")
                    } else {
                        IconButton::new(Icon::ArrowLeft, "Back")
                    };
                    if button.show(ui, &p).clicked() {
                        switch_screen = Some(target_id.clone());
                    }
                }
            });
        }

        let Some(out) = &output else {
            let (title, detail) = match &status {
                AotLoadStatus::Failed(err) => {
                    let message = format!("{plugin_name} failed: {err}");
                    notice(ui, &p, Icon::CircleAlert, Tone::Danger, &message);
                    return;
                }
                AotLoadStatus::Compiling => {
                    compiling_page(ui, &p, &plugin_name);
                    return;
                }
                AotLoadStatus::Loaded => ("Loading", "The plugin is starting."),
                AotLoadStatus::Idle if !state.aot_plugins.can_compile() => {
                    ("Not loaded", crate::plugin_aot::NO_COMPILER)
                }
                AotLoadStatus::Idle => ("Not loaded", "The plugin loads once the daemon has listed it."),
            };
            empty_state(ui, &p, Icon::Puzzle, title, detail, None);
            return;
        };

        let switcher_screens: Vec<_> = out.screens.iter().filter(|s| !s.is_settings).collect();
        if switcher_screens.len() > 1 {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::splat(6.0);
                for s in &switcher_screens {
                    let active = screen.is_some_and(|cur| cur.id == s.id);
                    let kind = if active {
                        ButtonKind::Primary
                    } else {
                        ButtonKind::Secondary
                    };
                    let label = if s.title.is_empty() { &s.id } else { &s.title };
                    if TextButton::new(kind, label).show(ui, &p).clicked() {
                        picked_screen = Some(s.id.clone());
                    }
                }
            });
            ui.add_space(12.0);
        }

        match screen {
            Some(screen) if screen.workspace_id.is_some() => {
                empty_state(ui, &p, Icon::Puzzle, "Loading", "Opening the plugin screen.", None);
            }
            Some(screen) => match screen.tree.render_error() {
                Some(err) => {
                    let message = format!("{plugin_name} could not draw this screen: {err}");
                    notice(ui, &p, Icon::CircleAlert, Tone::Danger, &message);
                }
                None => ui_event = render_plugin_ui_tree(ui, &p, &screen.tree),
            },
            None => {
                let detail = "The plugin has no screen.";
                empty_state(ui, &p, Icon::Puzzle, "Nothing to show", detail, None);
            }
        }
    });

    if let Some(next_id) = picked_screen.or(switch_screen) {
        state.selected_aot_screen = Some((plugin_id.clone(), next_id));
    }
    let ctx = ui.ctx().clone();
    if let Some(ev) = ui_event {
        state.dispatch_aot_event(&plugin_id, &ev, &ctx);
        ctx.request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::processes::{Owner, ProcessInfo};
    use crate::protocol::ProviderSubagentDescriptor;
    use crate::state::ActiveView;
    use crate::theme::ThemeKind;

    #[test]
    fn an_alias_row_keeps_its_height_while_it_asks() {
        let ctx = egui::Context::default();
        let p = Palette::for_theme(ThemeKind::Light);
        let long = "Read every changed file and list what is wrong with it. ".repeat(9);
        for width in [360.0, 520.0, 760.0] {
            for text in ["Fix {args}", &long] {
                let mut heights = Vec::new();
                for asks in [false, true] {
                    let output = ctx.run_ui(egui::RawInput::default(), |ui| {
                        ui.set_width(width);
                        let top = ui.cursor().top();
                        assert!(alias_row(ui, &p, "fix", text, 132.0, asks).is_none());
                        heights.push(ui.min_rect().bottom() - top);
                    });
                    output.drop_without_applying_deltas();
                }
                assert!(heights.windows(2).all(|pair| pair[0] == pair[1]), "{width}: {heights:?}");
            }
        }
    }

    /// Draws the Cleanup page after `events`. Returns where each text is.
    fn cleanup_pass(ctx: &egui::Context, state: &mut AppState, events: Vec<egui::Event>) -> Vec<(String, Pos2)> {
        let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 900.0)));
        let input = egui::RawInput { screen_rect, events, ..Default::default() };
        let output = ctx.run_ui(input, |ui| show_cleanup_screen(ui, state));
        let texts = output.shapes.iter().filter_map(|clipped| match &clipped.shape {
            egui::Shape::Text(text) => {
                let at = text.pos + text.galley.size() * 0.5;
                Some((text.galley.text().to_owned(), at))
            }
            _ => None,
        });
        let texts = texts.collect();
        output.drop_without_applying_deltas();
        texts
    }

    fn click(ctx: &egui::Context, state: &mut AppState, pos: Pos2) {
        cleanup_pass(ctx, state, vec![egui::Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            let (button, modifiers) = (egui::PointerButton::Primary, egui::Modifiers::NONE);
            let event = egui::Event::PointerButton { pos, button, pressed, modifiers };
            cleanup_pass(ctx, state, vec![event]);
        }
    }

    fn find(ctx: &egui::Context, state: &mut AppState, text: &str) -> Pos2 {
        cleanup_pass(ctx, state, Vec::new());
        let texts = cleanup_pass(ctx, state, Vec::new());
        let found = texts.iter().find(|(shown, _)| shown == text);
        found.unwrap_or_else(|| panic!("no {text:?} in {texts:?}")).1
    }

    #[test]
    fn a_stuck_claude_subagent_opens_its_chat_or_that_of_its_agent() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        let child = |id: &str, task: &str, status: &str| ProviderSubagentDescriptor {
            id: id.into(),
            title: Some("Explore".into()),
            description: Some(task.into()),
            status: status.into(),
            ..Default::default()
        };
        let children = vec![
            child("toolu_0", "Review the output", "completed"),
            child("toolu_1", "Review the output", "running"),
            child("toolu_2", "Search", "running"),
            child("toolu_3", "Search", "running"),
        ];
        state.provider_subagents.insert("agent-0".into(), children);
        let stuck = |task_id: &str, title: &str| StuckSubagent {
            task_id: task_id.into(),
            title: title.into(),
            ..Default::default()
        };
        state.cleanup.stuck_agents = vec![StuckAgent {
            agent_id: "agent-0".into(),
            title: Some("Brand redesign".into()),
            subagents: vec![stuck("a1", "Review the output"), stuck("a2", "Search")],
            ..Default::default()
        }];
        let opened = |id: &str| Some(("agent-0".to_owned(), id.to_owned()));
        for (text, child) in [
            ("Review the output", opened("toolu_1")),
            // Two have this task, so only their agent is certain.
            ("Search", None),
            ("Brand redesign", None),
        ] {
            state.active_view = ActiveView::Cleanup;
            state.selected_agent_id = None;
            let at = find(&ctx, &mut state, text);
            click(&ctx, &mut state, at);
            assert_eq!(state.active_view, ActiveView::Conversation, "{text}");
            assert_eq!(state.selected_agent_id.as_deref(), Some("agent-0"), "{text}");
            assert_eq!(state.viewing_provider_subagent, child, "{text}");
        }

        state.active_view = ActiveView::Cleanup;
        let end = find(&ctx, &mut state, "End 2 subagents");
        click(&ctx, &mut state, end);
        assert_eq!(state.active_view, ActiveView::Cleanup);
        find(&ctx, &mut state, "End 2 subagents?");
    }

    #[test]
    fn an_old_subprocess_opens_its_agent_and_ends_after_a_second_click() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        let now = state.frame_now_secs;
        // No process has these numbers, as if each had ended since the sample.
        let process = |pid: u32, agent: &str, name: &str, hours: i64| ProcessInfo {
            live_cwd: None,
            pid,
            parent: 1,
            started: 1,
            started_at: now - hours * 3600,
            name: name.into(),
            args: String::new(),
            owner: Owner::Agent { id: agent.into(), cwd: Some("/w/old".into()), workspace: None },
            cpu: 0.0,
            memory: 0,
            disk: Default::default(),
            net: Default::default(),
            gpu: 0.0,
            vram: 0,
            listening_ports: Vec::new(),
            active_connections: Vec::new(),
            open_scratch_paths: Vec::new(),
            threads: 0,
            open_fds: 0,
        };
        state.processes.snapshot.processes = vec![
            process(u32::MAX - 1, "agent-0", "vite", 3),
            process(u32::MAX - 2, "agent-0", "fresh", 0),
            process(u32::MAX - 3, "gone", "dbus-daemon", 5),
            process(u32::MAX - 4, "gone", "dbus-daemon", 4),
        ];
        state.processes.revision += 1;
        state.active_view = ActiveView::Cleanup;
        for text in ["Archived agent", "2 × dbus-daemon", "5h", "vite", "3h"] {
            find(&ctx, &mut state, text);
        }
        assert!(cleanup_pass(&ctx, &mut state, Vec::new()).iter().all(|(text, _)| text != "fresh"));

        let at = find(&ctx, &mut state, "Archived agent");
        click(&ctx, &mut state, at);
        assert_eq!(state.active_view, ActiveView::Cleanup);

        let cross = |ctx: &egui::Context, state: &mut AppState| {
            let age = find(ctx, state, "3h");
            Pos2::new(age.x + 24.0, age.y)
        };
        let at = cross(&ctx, &mut state);
        click(&ctx, &mut state, at);
        find(&ctx, &mut state, "End");
        assert!(state.toast.is_none());
        // A click elsewhere takes the question back.
        click(&ctx, &mut state, Pos2::new(5.0, 890.0));
        let at = cross(&ctx, &mut state);
        click(&ctx, &mut state, at);
        // Far enough from the first click to be no double click.
        let end = find(&ctx, &mut state, "End") + Vec2::new(-8.0, 6.0);
        click(&ctx, &mut state, end);
        assert_eq!(state.toast_text().as_deref(), Some("Ended vite"));

        let at = find(&ctx, &mut state, "Running task");
        click(&ctx, &mut state, at);
        assert_eq!(state.active_view, ActiveView::Conversation);
        assert_eq!(state.selected_agent_id.as_deref(), Some("agent-0"));
    }

    #[test]
    fn minutes_show_their_two_largest_units() {
        for (minutes, expected) in [
            (0, "0m"),
            (47, "47m"),
            (60, "1h"),
            (190, "3h 10m"),
            (1_440, "1d"),
            (1_470, "1d"),
            (3_000, "2d 2h"),
        ] {
            assert_eq!(format_minutes(minutes), expected);
        }
    }

    #[test]
    fn window_elapsed_fraction_tracks_billing_window_progress() {
        use super::{window_elapsed_fraction, window_span_secs};
        use crate::plugins::UsageWindow;

        assert_eq!(window_span_secs("5-hour"), Some(5 * 3_600));
        assert_eq!(window_span_secs("Weekly"), Some(7 * 86_400));
        assert_eq!(window_span_secs("Weekly · Opus"), Some(7 * 86_400));
        assert_eq!(window_span_secs("3-day"), Some(3 * 86_400));
        assert_eq!(window_span_secs("Usage"), None);

        let now = "2026-12-28T12:00:00Z".parse::<jiff::Timestamp>().unwrap().as_second();
        let half_5h = UsageWindow {
            id: "five_hour".into(),
            label: "5-hour".into(),
            used_percent: 40.0,
            resets_at: Some("2026-12-28T14:30:00Z".into()),
            ..Default::default()
        };
        let frac = window_elapsed_fraction(&half_5h, now).expect("half elapsed");
        assert!((frac - 0.5).abs() < 0.01, "expected ~0.5, got {frac}");

        let expired = UsageWindow {
            resets_at: Some("2026-12-28T11:00:00Z".into()),
            ..half_5h
        };
        assert_eq!(window_elapsed_fraction(&expired, now), None);
    }

    #[test]
    fn subscriptions_screen_animates_spinner_while_refreshing_usage() {
        use super::show_subscriptions_screen;
        use crate::config::AppConfig;
        use crate::state::{AppState, ConnectionState};
        use crate::ui::widgets::take_animated;

        let ctx = egui::Context::default();
        let mut state = AppState::new(
            "ws://127.0.0.1:6767/ws".into(),
            None,
            ThemeKind::Light,
            fastframe_text::detect(),
            None,
            AppConfig::default(),
        );
        state.connection = ConnectionState::Connected(crate::protocol::ServerInfo::default());
        state.plugins_listed = true;
        state.plugins.push(crate::plugins::PluginListItem {
            id: "subscriptions".into(),
            enabled: true,
            status: "running".into(),
            ..Default::default()
        });
        crate::motion::tick(0.0, true);

        let _ = take_animated();
        let out = ctx.run_ui(egui::RawInput::default(), |ui| {
            show_subscriptions_screen(ui, &mut state);
        });
        out.drop_without_applying_deltas();
        assert!(!take_animated(), "idle subscriptions screen should not animate");

        state.subscriptions_refreshing = true;
        let out = ctx.run_ui(egui::RawInput::default(), |ui| {
            show_subscriptions_screen(ui, &mut state);
        });
        out.drop_without_applying_deltas();
        assert!(take_animated(), "refreshing subscriptions screen should spin");
    }

    mod aliases {
        use super::*;
        use crate::client::{DaemonClientHandle, DaemonEvent};
        use crate::state::ConnectionState;
        use tokio::sync::mpsc::UnboundedReceiver;

        struct Page {
            ctx: egui::Context,
            state: AppState,
            sent: UnboundedReceiver<UiCommand>,
            events: crossbeam_channel::Sender<DaemonEvent>,
        }

        impl Page {
            fn new() -> Self {
                let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
                let (cmd_tx, sent) = tokio::sync::mpsc::unbounded_channel();
                let (events, event_rx) = crossbeam_channel::unbounded();
                state.client = Some(DaemonClientHandle { cmd_tx, event_rx });
                state.connection = ConnectionState::Connected(Default::default());
                let plugin = json!({ "id": "paseo-alias", "name": "Aliases", "path": "/p", "enabled": true, "status": "running" });
                state.plugins = vec![serde_json::from_value(plugin).unwrap()];
                state.active_view = ActiveView::Aliases;
                let mut page = Self { ctx, state, sent, events };
                page.answer("read", json!({ "status": "ready", "revision": "1", "values": { "aliases": { "fix": "Fix {args}", "rev": "Review it" } } }));
                page
            }

            fn answer(&mut self, call: &str, output: serde_json::Value) {
                let method = format!("settings.aliases.{call}");
                let event = DaemonEvent::PluginRpcResponse { plugin_id: "paseo-alias".into(), method, refresh_usage: false, output };
                self.events.send(event).unwrap();
                self.state.drain_daemon_events(&self.ctx);
            }

            /// The aliases of each write that was sent, and whether a read was.
            fn sent(&mut self) -> (Vec<serde_json::Value>, bool) {
                let (mut writes, mut reads) = (Vec::new(), false);
                while let Ok(command) = self.sent.try_recv() {
                    if let UiCommand::PluginRpc { method, input, .. } = command {
                        match method.as_str() {
                            "settings.aliases.write" => writes.push(input["values"]["aliases"].clone()),
                            "settings.aliases.read" => reads = true,
                            _ => {}
                        }
                    }
                }
                (writes, reads)
            }

            fn draw(&mut self) -> Vec<(String, Pos2)> {
                let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 900.0)));
                let state = &mut self.state;
                let output = self.ctx.run_ui(egui::RawInput { screen_rect, ..Default::default() }, |ui| show_aliases_screen(ui, state));
                let texts = output.shapes.iter().filter_map(|clipped| match &clipped.shape {
                    egui::Shape::Text(text) => Some((text.galley.text().to_owned(), text.pos + text.galley.size() * 0.5)),
                    _ => None,
                });
                let texts = texts.collect();
                output.drop_without_applying_deltas();
                texts
            }

            fn shows(&mut self, part: &str) -> bool {
                self.draw();
                self.draw().iter().any(|(text, _)| text.contains(part))
            }

            fn enable_manager(&mut self) {
                let manager = json!({ "id": crate::manager::PLUGIN, "name": "Manager", "path": "/m", "enabled": true, "status": "running" });
                self.state.plugins.push(serde_json::from_value(manager).unwrap());
                let mut info = crate::protocol::ServerInfo::default();
                info.features.plugin_subscriptions = true;
                self.state.connection = ConnectionState::Connected(info);
            }

            fn click_text(&mut self, label: &str) {
                let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 900.0)));
                let texts = self.draw();
                let pos = texts
                    .iter()
                    .find(|(text, _)| text == label)
                    .map(|(_, pos)| *pos)
                    .unwrap_or_else(|| panic!("button {label:?} not found in {texts:?}"));
                let state = &mut self.state;
                for pressed in [true, false] {
                    let input = egui::RawInput {
                        screen_rect,
                        events: vec![
                            egui::Event::PointerMoved(pos),
                            egui::Event::PointerButton {
                                pos,
                                button: egui::PointerButton::Primary,
                                pressed,
                                modifiers: egui::Modifiers::NONE,
                            },
                        ],
                        ..Default::default()
                    };
                    let output = self.ctx.run_ui(input, |ui| show_aliases_screen(ui, state));
                    output.drop_without_applying_deltas();
                }
            }

            fn save(&mut self, name: &str, text: &str) {
                self.state.aliases.new_name = format!("/{name}");
                self.state.aliases.new_expansion = text.into();
                self.state.save_alias(AliasChange { name: name.into(), text: Some(text.into()) });
            }
        }

        #[test]
        fn a_refused_alias_stays_in_the_form_and_out_of_the_list() {
            let conflict = json!({ "status": "conflict", "error": "Settings changed" });
            let invalid = json!({ "status": "invalid", "error": "too long" });
            for (output, reason, reads) in [(conflict, "changed in the meantime", true), (invalid, "too long", false)] {
                let mut page = Page::new();
                page.sent();
                page.save("new", "Do it");
                assert_eq!(page.sent().0, [json!({ "fix": "Fix {args}", "new": "Do it", "rev": "Review it" })]);
                assert!(!page.state.aliases.aliases.contains_key("new"));
                page.answer("write", output);
                assert!(!page.state.aliases.aliases.contains_key("new"));
                assert_eq!(page.state.aliases.new_expansion, "Do it");
                assert!(page.shows(reason));
                assert_eq!(page.sent().1, reads);
            }
        }

        #[test]
        fn a_failed_call_or_a_lost_connection_keeps_the_text_too() {
            let mut page = Page::new();
            page.save("new", "Do it");
            let method = "settings.aliases.write".to_owned();
            let failed = DaemonEvent::PluginRpcFailed { plugin_id: "paseo-alias".into(), method, refresh_usage: false, reason: "disk full".into() };
            page.events.send(failed).unwrap();
            page.state.drain_daemon_events(&page.ctx);
            assert!(page.shows("/new was not saved: disk full"));
            assert_eq!(page.state.aliases.new_expansion, "Do it");

            page.state.connection = ConnectionState::Disconnected("gone".into());
            page.sent();
            page.save("new", "Do it");
            assert!(page.sent().0.is_empty());
            assert!(page.shows("the daemon is not connected"));
        }

        #[test]
        fn a_saved_alias_clears_the_form_unless_it_was_edited_meanwhile() {
            for (typed, left) in [("Do it", ""), ("Do it now", "Do it now")] {
                let mut page = Page::new();
                page.save("new", "Do it");
                page.state.aliases.new_expansion = typed.into();
                page.answer("write", json!({ "status": "saved", "revision": "2", "values": { "aliases": { "new": "Do it" } } }));
                assert_eq!(page.state.aliases.new_expansion, left);
                assert_eq!(page.state.aliases.revision, "2");
                assert!(page.state.aliases.aliases.contains_key("new"));
            }
        }

        #[test]
        fn a_name_that_exists_is_announced_before_its_text_is_replaced() {
            let mut page = Page::new();
            page.state.aliases.new_name = "/fix".into();
            page.state.aliases.new_expansion = "Other".into();
            assert!(page.shows("/fix exists. Saving replaces its text.") && page.shows("Replace"));
            page.state.aliases.new_name = "/fix2".into();
            assert!(!page.shows("exists") && page.shows("Save alias"));
        }

        #[test]
        fn search_looks_in_names_and_texts() {
            let mut page = Page::new();
            for (filter, found) in [("", vec!["fix", "rev"]), ("/RE", vec!["rev"]), ("args", vec!["fix"]), ("zz", vec![])] {
                page.state.aliases.filter = filter.into();
                assert_eq!(page.state.aliases.found(), found, "{filter:?}");
            }
            assert!(page.shows("No matching aliases"));
        }

        #[test]
        fn the_alias_command_saves_and_gives_the_text_back_when_it_fails() {
            let mut page = Page::new();
            page.sent();
            let run = |page: &mut Page, text: &str| {
                page.state.composer_text = text.into();
                page.state.send_composer_message();
                page.state.composer_text.clone()
            };
            assert_eq!(run(&mut page, "/alias add /ship Ship {args} today"), "");
            assert_eq!(page.sent().0[0]["ship"], "Ship {args} today");
            page.answer("write", json!({ "status": "invalid", "error": "too long" }));
            assert_eq!(page.state.composer_text, "/alias add /ship Ship {args} today");
            assert_eq!(run(&mut page, "/alias remove nope"), "/alias remove nope");
            assert_eq!(run(&mut page, "/alias add Bad text"), "/alias add Bad text");
            assert!(page.sent().0.is_empty());
            assert_eq!(run(&mut page, "/alias remove fix"), "");
            assert!(page.sent().0[0].get("fix").is_none());
            page.answer("write", json!({ "status": "saved", "revision": "2", "values": { "aliases": {} } }));
            assert_eq!(run(&mut page, "/alias"), "");
            assert_eq!(page.state.active_view, ActiveView::Aliases);
        }

        #[test]
        fn compress_button_shortens_aliases_and_preserves_placeholders() {
            let mut page = Page::new();
            page.enable_manager();
            page.answer(
                "read",
                json!({
                    "status": "ready",
                    "revision": "1",
                    "values": {
                        "aliases": {
                            "fix": "Please investigate and find the root cause of {args} and fix it.",
                            "rev": "Please carefully review all of the current changes.",
                            "keep": "Keep {args} intact please."
                        }
                    }
                }),
            );
            page.sent();

            page.click_text("Compress");
            let mut sub = None;
            while let Ok(cmd) = page.sent.try_recv() {
                if let UiCommand::PluginRpcSubscribe { plugin_id, method, input, sub: id } = cmd {
                    assert_eq!(plugin_id, crate::manager::PLUGIN);
                    assert_eq!(method, "manager.aliases.compress");
                    assert_eq!(input["aliases"]["rev"], "Please carefully review all of the current changes.");
                    sub = Some(id);
                }
            }
            let sub = sub.expect("Compress should subscribe to manager.aliases.compress");
            assert!(page.shows("Compressing"));
            // Second click while in-flight is ignored.
            page.click_text("Compressing");
            assert!(page.sent.try_recv().is_err());

            page.events
                .send(DaemonEvent::PluginSubscription {
                    plugin_id: crate::manager::PLUGIN.into(),
                    sub,
                    news: crate::client::PluginNews::Event(json!({
                        "aliases": {
                            "fix": "Find root cause of {args} and fix it.",
                            "rev": "Review current changes.",
                            "keep": "Keep intact.",
                            "extra": "Should be ignored"
                        }
                    })),
                })
                .unwrap();
            page.state.drain_daemon_events(&page.ctx);

            let (writes, _) = page.sent();
            assert_eq!(writes.len(), 1);
            assert_eq!(writes[0]["fix"], "Find root cause of {args} and fix it.");
            assert_eq!(writes[0]["rev"], "Review current changes.");
            // Dropped {args} must be rejected, keeping the original.
            assert_eq!(writes[0]["keep"], "Keep {args} intact please.");
            // Unknown keys must not be added.
            assert!(writes[0].get("extra").is_none());

            page.answer(
                "write",
                json!({
                    "status": "saved",
                    "revision": "2",
                    "values": { "aliases": writes[0] }
                }),
            );
            assert!(!page.state.aliases.is_compressing());
            assert_eq!(page.state.aliases.aliases["rev"], "Review current changes.");
            let toast = page.state.toast_text().unwrap();
            assert!(toast.contains("Aliases compressed") && toast.contains("2 aliases"), "{toast}");
        }

        #[test]
        fn compress_ignores_stale_reply_and_reports_disconnect() {
            let mut page = Page::new();
            page.enable_manager();
            page.sent();

            page.click_text("Compress");
            let sub = match page.sent.try_recv() {
                Ok(UiCommand::PluginRpcSubscribe { sub, .. }) => sub,
                other => panic!("expected subscribe, got {other:?}"),
            };
            // Revision changed while compressing.
            page.answer(
                "read",
                json!({ "status": "ready", "revision": "2", "values": { "aliases": { "fix": "Fix {args}" } } }),
            );
            page.events
                .send(DaemonEvent::PluginSubscription {
                    plugin_id: crate::manager::PLUGIN.into(),
                    sub,
                    news: crate::client::PluginNews::Event(json!({ "aliases": { "fix": "F {args}" } })),
                })
                .unwrap();
            page.state.drain_daemon_events(&page.ctx);
            assert!(page.sent().0.is_empty(), "stale compression must not overwrite newer revision");
            assert!(
                page.state
                    .toast_text()
                    .is_some_and(|t| t.contains("Aliases changed while compressing"))
            );

            // Disconnect clears in-flight compression.
            page.click_text("Compress");
            assert!(page.state.aliases.is_compressing());
            page.events
                .send(DaemonEvent::Disconnected { reason: "lost".into() })
                .unwrap();
            page.state.drain_daemon_events(&page.ctx);
            assert!(!page.state.aliases.is_compressing());
            assert!(
                page.state
                    .toast_text()
                    .is_some_and(|t| t.contains("Could not compress aliases"))
            );
        }

        #[test]
        fn alias_list_caches_layout_and_virtualizes_visible_rows() {
            let mut page = Page::new();
            let mut map = serde_json::Map::new();
            for i in 0..400 {
                map.insert(format!("cmd-{i:03}"), json!(format!("Run task number {i} for {{args}}")));
            }
            page.answer(
                "read",
                json!({ "status": "ready", "revision": "10", "values": { "aliases": map } }),
            );
            ALIAS_LAYOUT_BUILDS.set(0);
            page.draw();
            assert_eq!(ALIAS_LAYOUT_BUILDS.get(), 1);
            let drawn = ALIAS_VISIBLE_ROWS_DRAWN.get();
            assert!(drawn > 0 && drawn < 40, "expected only visible rows drawn, got {drawn}");
            page.draw();
            assert_eq!(ALIAS_LAYOUT_BUILDS.get(), 1, "unchanged inputs must hit alias layout cache");
            page.state.aliases.filter = "cmd-01".into();
            page.draw();
            assert_eq!(ALIAS_LAYOUT_BUILDS.get(), 2, "filter change must rebuild alias layout cache");
        }
    }
}
