use crate::icons::Icon;
use crate::protocol::AgentStatus;
use crate::state::{ActiveView, AppState, CommandScope, ConnectionState};
use crate::theme::{Palette, icon_px, ui_font, ui_row};
use crate::ui::widgets::{
    paint_hairline, paint_icon, paint_spinner, paint_status_indicator, paint_truncated_text,
    tooltip,
};
use egui::{
    Color32, CornerRadius, Pos2, Rect, Role, Sense, Stroke, StrokeKind, Ui, Vec2, WidgetInfo,
};
use fastframe_fonts::Weight;
use std::borrow::Cow;

const TOUCH: f32 = 44.0;
const GUTTER: f32 = 16.0;
const OUTER_INSET: f32 = 8.0;
const BUTTON_GAP: f32 = 4.0;
const TEXT_GAP: f32 = 8.0;
const ICON_SIZE: f32 = 18.0;

#[derive(Clone, Copy)]
enum DetailIndicator {
    Agent(AgentStatus),
    Connecting(Color32),
    Offline(Color32),
    Idle(Color32),
}

#[derive(Clone, Copy)]
enum ConnectionBadge {
    Connected(Color32),
    Connecting(Color32),
    Offline(Color32),
    Idle(Color32),
}

pub fn show(ui: &mut Ui, state: &mut AppState, palette: &Palette) {
    let library = state.show_left_sidebar;
    let touch = ui_row(TOUCH);
    let height = ui_row(if library { 68.0 } else { 58.0 });
    let (bar, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::hover());
    paint_hairline(
        ui,
        palette,
        Rect::from_min_max(Pos2::new(bar.left(), bar.bottom() - 1.0), bar.max),
    );
    let content_bar = Rect::from_min_max(bar.min, Pos2::new(bar.right(), bar.bottom() - 1.0));

    let mut left = content_bar.left() + GUTTER;
    let min_button_left = content_bar.left() + OUTER_INSET;
    if !library {
        let back = button_slot(content_bar, min_button_left, touch);
        left = back.right() + TEXT_GAP;
        if button(
            ui,
            back,
            "back",
            Icon::ChevronLeft,
            "Back to workspaces",
            palette,
            false,
            None,
        ) {
            state.show_left_sidebar = true;
            ui.ctx().request_repaint();
        }
    }

    let (connection_label, connection_badge, connection_detail) =
        connection_feedback(state, palette);
    let connection_left = content_bar.right() - touch - OUTER_INSET;
    let min_right_left = if library {
        min_button_left
    } else {
        left + BUTTON_GAP
    };
    let mut right_edge = content_bar.right() - OUTER_INSET;
    if connection_left >= min_right_left {
        let connection = button_slot(content_bar, connection_left, touch);
        right_edge = connection.left();
        if button(
            ui,
            connection,
            "connection",
            Icon::Plug,
            &connection_label,
            palette,
            false,
            Some(connection_badge),
        ) {
            crate::ios_host::show_connection();
        }
    }

    if library {
        let new_left = right_edge - BUTTON_GAP - touch;
        if new_left >= min_button_left {
            let new = button_slot(content_bar, new_left, touch);
            right_edge = new.left();
            if button(
                ui,
                new,
                "new",
                Icon::SquarePen,
                "New workspace",
                palette,
                true,
                None,
            ) {
                state.open_new_agent_in_workspace(None);
                state.show_left_sidebar = false;
                ui.ctx().request_repaint();
            }
        }
        let search_left = right_edge - BUTTON_GAP - touch;
        if search_left >= min_button_left {
            let search = button_slot(content_bar, search_left, touch);
            right_edge = search.left();
            if button(
                ui,
                search,
                "search",
                Icon::Search,
                "Command palette",
                palette,
                false,
                None,
            ) {
                state.command_center.open_with_scope(CommandScope::All);
                ui.ctx().request_repaint();
            }
        }
        let resume_left = right_edge - BUTTON_GAP - touch;
        let has_selected_agent = state
            .selected_agent_id
            .as_deref()
            .is_some_and(|id| state.agents.contains_key(id));
        if has_selected_agent && (resume_left - TEXT_GAP - left) >= ui_row(148.0) {
            let resume = button_slot(content_bar, resume_left, touch);
            right_edge = resume.left();
            if button(
                ui,
                resume,
                "resume",
                Icon::MessageSquare,
                "Resume conversation",
                palette,
                false,
                None,
            ) {
                state.open_view(ActiveView::Conversation);
                state.show_left_sidebar = false;
                ui.ctx().request_repaint();
            }
        }
    }

    let text_right = right_edge - TEXT_GAP;
    let text_width = (text_right - left).max(0.0);
    if text_width <= 8.0 {
        return;
    }

    let anim_time = state.anim_time();
    let agent = (!library && state.active_view == ActiveView::Conversation)
        .then(|| state.selected_agent_id.as_deref())
        .flatten()
        .and_then(|id| state.agents.get(id).map(|agent| (id, agent)));
    let workspace_title = super::active_workspace(state)
        .map(|ws| ws.title_across_projects().trim())
        .filter(|title| !title.is_empty());
    let (title, detail): (Cow<'_, str>, Option<(Cow<'_, str>, DetailIndicator)>) = if library {
        (
            Cow::Borrowed("Workspaces"),
            connection_detail.map(|(text, indicator)| (Cow::Borrowed(text), indicator)),
        )
    } else if let Some((id, agent)) = agent {
        let status_kind = state.agent_status(id);
        let status_label = agent_status_label(status_kind);
        let project = agent.project_label.trim();
        let detail = if project.is_empty() {
            Cow::Borrowed(status_label)
        } else {
            Cow::Owned(format!("{status_label} · {project}"))
        };
        let agent_title = agent.snapshot.display_title().trim();
        let title = if !agent_title.is_empty() {
            agent_title
        } else {
            workspace_title.unwrap_or(super::APP_TITLE)
        };
        (
            Cow::Borrowed(title),
            Some((detail, DetailIndicator::Agent(status_kind))),
        )
    } else if let Some(label) = super::view_label(state)
        .map(str::trim)
        .filter(|label| !label.is_empty())
    {
        (
            Cow::Borrowed(label),
            connection_detail.map(|(text, indicator)| (Cow::Borrowed(text), indicator)),
        )
    } else if let Some(ws_title) = workspace_title {
        (
            Cow::Borrowed(ws_title),
            connection_detail.map(|(text, indicator)| (Cow::Borrowed(text), indicator)),
        )
    } else {
        (
            Cow::Borrowed(super::APP_TITLE),
            connection_detail.map(|(text, indicator)| (Cow::Borrowed(text), indicator)),
        )
    };

    let title_font = ui_font(Weight::SemiBold, if library { 24.0 } else { 17.0 });
    let painter = ui.painter();
    let center_y = content_bar.center().y;
    if let Some((detail_text, indicator)) = detail {
        let title_y = center_y - ui_row(if library { 10.5 } else { 9.5 });
        let detail_y = center_y + ui_row(if library { 15.5 } else { 11.5 });
        paint_truncated_text(
            painter,
            left,
            title_y,
            text_width,
            &title,
            title_font,
            palette.foreground,
        );
        let indicator_half = if palette.win2k { 8.0 } else { 6.0 };
        if text_width > indicator_half * 2.0 + 8.0 {
            let indicator_center = Pos2::new(left + indicator_half, detail_y);
            paint_detail_indicator(painter, indicator_center, indicator, palette, anim_time);
            let detail_x = left + indicator_half * 2.0 + 5.0;
            let detail_width = (text_right - detail_x).max(0.0);
            paint_truncated_text(
                painter,
                detail_x,
                detail_y,
                detail_width,
                &detail_text,
                ui_font(Weight::Regular, 12.0),
                palette.foreground_muted,
            );
        }
    } else {
        paint_truncated_text(
            painter,
            left,
            center_y,
            text_width,
            &title,
            title_font,
            palette.foreground,
        );
    }
}

fn paint_detail_indicator(
    painter: &egui::Painter,
    center: Pos2,
    indicator: DetailIndicator,
    palette: &Palette,
    anim_time: f64,
) {
    let shaped = palette.has_shaped_states() || palette.high_contrast;
    match indicator {
        DetailIndicator::Agent(status) => {
            paint_status_indicator(painter, center, status, palette, anim_time);
        }
        DetailIndicator::Connecting(color) => {
            paint_spinner(painter, center, 4.5, color, anim_time);
        }
        DetailIndicator::Offline(color) if shaped => {
            let ink = if palette.has_shaped_states() {
                palette.foreground
            } else {
                color
            };
            let stroke = Stroke::new(1.75, ink);
            for reach in [Vec2::splat(3.0), Vec2::new(3.0, -3.0)] {
                painter.line_segment([center - reach, center + reach], stroke);
            }
        }
        DetailIndicator::Offline(color) => {
            painter.circle_filled(center, 3.5, color);
        }
        DetailIndicator::Idle(color) if shaped => {
            let ink = if palette.has_shaped_states() {
                palette.foreground_muted
            } else {
                color
            };
            painter.circle_stroke(center, 2.5, Stroke::new(1.0, ink));
        }
        DetailIndicator::Idle(color) => {
            painter.circle_filled(center, 3.0, color);
        }
    }
}

fn connection_feedback(
    state: &AppState,
    palette: &Palette,
) -> (
    Cow<'static, str>,
    ConnectionBadge,
    Option<(&'static str, DetailIndicator)>,
) {
    match &state.connection {
        ConnectionState::Connected(info) => {
            let host = info.hostname.trim();
            let label = if host.is_empty() {
                Cow::Borrowed("Connected · Change connection")
            } else {
                Cow::Owned(format!("Connected to {host} · Change connection"))
            };
            (label, ConnectionBadge::Connected(palette.dot_success), None)
        }
        ConnectionState::Connecting(_) if !state.daemon_url.is_empty() => (
            Cow::Borrowed("Connecting · Change connection"),
            ConnectionBadge::Connecting(palette.dot_warning),
            Some((
                "Connecting…",
                DetailIndicator::Connecting(palette.dot_warning),
            )),
        ),
        ConnectionState::Disconnected(_) if state.reconnecting => (
            Cow::Borrowed("Reconnecting · Change connection"),
            ConnectionBadge::Connecting(palette.dot_warning),
            Some((
                "Reconnecting…",
                DetailIndicator::Connecting(palette.dot_warning),
            )),
        ),
        ConnectionState::Disconnected(_) if !state.daemon_url.is_empty() => (
            Cow::Borrowed("Offline · Change connection"),
            ConnectionBadge::Offline(palette.dot_danger),
            Some(("Offline", DetailIndicator::Offline(palette.dot_danger))),
        ),
        ConnectionState::Connecting(_) | ConnectionState::Disconnected(_) => (
            Cow::Borrowed("Connect to daemon"),
            ConnectionBadge::Idle(palette.dot_idle),
            Some(("Not connected", DetailIndicator::Idle(palette.dot_idle))),
        ),
    }
}

fn agent_status_label(status: AgentStatus) -> &'static str {
    match status {
        AgentStatus::NeedsInput => "Needs input",
        AgentStatus::Running => "Working",
        AgentStatus::Failed => "Failed",
        AgentStatus::RateLimited => "Rate limited",
        AgentStatus::Unread => "Unread",
        AgentStatus::Idle => "Ready",
    }
}

fn button_slot(bar: Rect, left: f32, size: f32) -> Rect {
    Rect::from_min_size(
        Pos2::new(left, bar.center().y - size * 0.5),
        Vec2::splat(size),
    )
}

#[allow(clippy::too_many_arguments)]
fn button(
    ui: &mut Ui,
    rect: Rect,
    id: &str,
    icon: Icon,
    label: &str,
    palette: &Palette,
    emphasis: bool,
    badge: Option<ConnectionBadge>,
) -> bool {
    let response = ui.interact(
        rect,
        ui.make_persistent_id(("phone_toolbar", id)),
        Sense::click(),
    );
    crate::render_cache::record_widget(&response);
    response.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), label));
    let pressed = response.is_pointer_button_down_on();
    let (fill, tint) = if emphasis {
        let fill = if pressed || response.hovered() || response.has_focus() {
            palette.accent_hover
        } else {
            palette.accent
        };
        (fill, palette.on_accent(fill))
    } else {
        let fill = if pressed {
            palette.surface_selected
        } else if response.hovered() || response.has_focus() {
            palette.surface_hover
        } else {
            palette.surface1
        };
        (fill, palette.foreground)
    };
    let face = rect.shrink(3.0);
    let radius = if palette.win2k || palette.nextstep {
        CornerRadius::ZERO
    } else if palette.winxp || palette.macos9 {
        CornerRadius::same(6)
    } else {
        CornerRadius::same(12)
    };
    let painter = ui.painter();
    painter.rect_filled(face, radius, fill);
    if response.has_focus() {
        painter.rect_stroke(
            face,
            radius,
            Stroke::new(1.5, palette.border_focus),
            StrokeKind::Inside,
        );
    } else if palette.high_contrast && response.hovered() {
        painter.rect_stroke(
            face,
            radius,
            Stroke::new(1.5, palette.hover_border()),
            StrokeKind::Inside,
        );
    } else if !emphasis || palette.high_contrast || palette.eink {
        painter.rect_stroke(
            face,
            radius,
            Stroke::new(1.0, palette.border),
            StrokeKind::Inside,
        );
    }
    paint_icon(ui, icon, rect.center(), ICON_SIZE, tint);
    if let Some(badge) = badge {
        let offset = (icon_px(ICON_SIZE) * 0.55).round();
        let inset = 5.5_f32.min(face.width() * 0.5).min(face.height() * 0.5);
        let raw_pos = rect.center() + Vec2::new(offset, -offset + 1.0);
        let dot_pos = Pos2::new(
            raw_pos.x.clamp(face.left() + inset, face.right() - inset),
            raw_pos.y.clamp(face.top() + inset, face.bottom() - inset),
        );
        paint_connection_badge(ui.painter(), dot_pos, fill, badge, palette);
    }
    tooltip(response, palette, label, None).clicked()
}

fn paint_connection_badge(
    painter: &egui::Painter,
    center: Pos2,
    halo: Color32,
    badge: ConnectionBadge,
    palette: &Palette,
) {
    let shaped = palette.has_shaped_states() || palette.high_contrast;
    painter.circle_filled(center, 4.5, halo);
    match badge {
        ConnectionBadge::Connected(color) => {
            let dot = if palette.has_shaped_states() {
                palette.foreground
            } else {
                color
            };
            painter.circle_filled(center, 3.0, dot);
            if palette.high_contrast {
                painter.circle_stroke(center, 3.0, Stroke::new(1.0, palette.foreground));
            }
        }
        ConnectionBadge::Connecting(color) if shaped => {
            let ink = if palette.has_shaped_states() {
                palette.foreground
            } else {
                color
            };
            painter.circle_stroke(center, 3.25, Stroke::new(1.25, ink));
            painter.circle_filled(center, 1.5, ink);
        }
        ConnectionBadge::Connecting(color) => {
            painter.circle_filled(center, 3.0, color);
        }
        ConnectionBadge::Offline(color) if shaped => {
            let ink = if palette.has_shaped_states() {
                palette.foreground
            } else {
                color
            };
            let stroke = Stroke::new(1.5, ink);
            for reach in [Vec2::splat(2.5), Vec2::new(2.5, -2.5)] {
                painter.line_segment([center - reach, center + reach], stroke);
            }
        }
        ConnectionBadge::Offline(color) => {
            painter.circle_filled(center, 3.0, color);
        }
        ConnectionBadge::Idle(color) if shaped => {
            let ink = if palette.has_shaped_states() {
                palette.foreground_muted
            } else {
                color
            };
            painter.circle_stroke(center, 2.75, Stroke::new(1.25, ink));
        }
        ConnectionBadge::Idle(color) => {
            painter.circle_filled(center, 3.0, color);
        }
    }
}
