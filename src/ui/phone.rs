pub(super) mod navigation;
mod tools;

#[cfg(all(target_os = "android", hexu_ui_ghostty))]
pub(super) fn tools_open(ctx: &egui::Context) -> bool {
    tools::is_open(ctx)
}

use crate::icons::Icon;
use crate::protocol::AgentStatus;
use crate::state::{ActiveView, AppState, ConnectionState};
use crate::theme::{Palette, ui_font};
use crate::ui::widgets::{paint_icon, paint_truncated_text, tooltip};
use egui::{Color32, CornerRadius, Pos2, Rect, Sense, Stroke, Ui, Vec2};
use fastframe_fonts::Weight;

const TOUCH: f32 = 44.0;
const GUTTER: f32 = 16.0;

pub fn show(ui: &mut Ui, state: &mut AppState, palette: &Palette) {
    let pane = super::app_frame::phone_pane(state);
    let library = pane == hexu_navigation_api::PhonePane::Workspaces;
    let explorer = pane == hexu_navigation_api::PhonePane::Explorer;
    let height = if library { 68.0 } else { 58.0 };
    let (bar, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::hover());
    ui.painter().line_segment(
        [bar.left_bottom(), bar.right_bottom()],
        Stroke::new(1.0, palette.border),
    );

    let mut left = bar.left() + GUTTER;
    let connection = button_slot(bar, bar.right() - TOUCH - 8.0);
    let mut right = connection.left() - 4.0;
    let (connection_label, connection_color) = match &state.connection {
        ConnectionState::Connected(_) => ("Change connection", palette.dot_success),
        ConnectionState::Connecting(_) => ("Connecting · Change connection", palette.dot_running),
        ConnectionState::Disconnected(_) => ("Connect to daemon", palette.foreground_muted),
    };
    if button(
        ui,
        connection,
        "connection",
        Icon::Plug,
        connection_label,
        palette,
        None,
    ) {
        navigation::activate(
            ui.ctx(),
            state,
            navigation::DestinationId::Action(navigation::Action::Connection),
        );
    }
    ui.painter().circle_filled(
        connection.center() + Vec2::new(11.0, -10.0),
        3.0,
        connection_color,
    );

    let tools_slot = button_slot(bar, right - TOUCH);
    right = tools_slot.left() - 4.0;
    if button(
        ui,
        tools_slot,
        "tools",
        Icon::LayoutGrid,
        "Tools",
        palette,
        None,
    ) {
        tools::open(ui.ctx());
    }

    if library && bar.width() >= 340.0 && matches!(state.connection, ConnectionState::Connected(_))
    {
        let new = button_slot(bar, right - TOUCH);
        right = new.left() - 4.0;
        if button(
            ui,
            new,
            "new",
            Icon::SquarePen,
            "New workspace",
            palette,
            Some((palette.accent, palette.on_accent(palette.accent))),
        ) {
            navigation::activate(
                ui.ctx(),
                state,
                navigation::DestinationId::View(navigation::View::NewWorkspace),
            );
        }
    } else if !library {
        let back = button_slot(bar, bar.left() + 4.0);
        left = back.right() + 3.0;
        let label = if explorer {
            "Back to page"
        } else {
            "Workspaces"
        };
        if button(ui, back, "back", Icon::ChevronLeft, label, palette, None) {
            if explorer {
                state.show_right_explorer = false;
                ui.ctx().request_discard("close phone explorer");
            } else {
                navigation::activate(
                    ui.ctx(),
                    state,
                    navigation::DestinationId::Action(navigation::Action::Workspaces),
                );
            }
        }
    }

    let agent = (!library && !explorer && state.active_view == ActiveView::Conversation)
        .then(|| state.selected_agent_id.as_deref())
        .flatten()
        .and_then(|id| state.agents.get(id).map(|agent| (id, agent)));
    let (title, detail) = if library {
        ("Workspaces", None)
    } else if explorer {
        (navigation::explorer_title(state.explorer.active_tab), None)
    } else if let Some((id, agent)) = agent {
        let (status, color) = agent_status(state.agent_status(id), palette);
        (
            agent.snapshot.display_title(),
            Some((status, agent.project_label.as_str(), color)),
        )
    } else if let Some(label) = super::view_label(state) {
        (label, None)
    } else if let Some(ws) = super::active_workspace(state) {
        (ws.title_across_projects(), None)
    } else {
        (super::APP_TITLE, None)
    };
    let text_box = Rect::from_min_max(
        Pos2::new(left, bar.top() + 3.0),
        Pos2::new(right.max(left), bar.bottom() - 3.0),
    );
    let title_response = ui.interact(
        text_box,
        ui.make_persistent_id("phone_title"),
        Sense::hover(),
    );
    title_response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, title));
    let painter = ui.painter().with_clip_rect(text_box);
    let title_y = bar.center().y - if detail.is_some() { 8.0 } else { 0.0 };
    paint_truncated_text(
        &painter,
        left,
        title_y,
        text_box.width(),
        title,
        ui_font(Weight::SemiBold, if library { 26.0 } else { 17.0 }),
        palette.foreground,
    );
    if let Some((status, project, color)) = detail {
        let y = title_y + 20.0;
        painter.circle_filled(Pos2::new(left + 3.0, y), 2.5, color);
        let x = left + 12.0;
        let font = ui_font(Weight::Regular, 12.0);
        let used = paint_truncated_text(
            &painter,
            x,
            y,
            right - x,
            status,
            font.clone(),
            palette.foreground_muted,
        );
        let x = x + used + 5.0;
        if !project.is_empty() && right - x > 24.0 {
            painter.circle_filled(Pos2::new(x + 1.5, y), 1.2, palette.foreground_muted);
            let x = x + 7.0;
            paint_truncated_text(
                &painter,
                x,
                y,
                right - x,
                project,
                font,
                palette.foreground_muted,
            );
        }
    }
    tools::show(ui.ctx(), state, palette);
}

fn agent_status(status: AgentStatus, palette: &Palette) -> (&'static str, Color32) {
    match status {
        AgentStatus::NeedsInput => ("Needs input", palette.dot_warning),
        AgentStatus::Running => ("Working", palette.dot_running),
        AgentStatus::Failed => ("Failed", palette.dot_danger),
        AgentStatus::RateLimited => ("Rate limited", palette.dot_rate_limit),
        AgentStatus::Unread => ("Unread", palette.dot_success),
        AgentStatus::Idle => ("Ready", palette.dot_idle),
    }
}

fn button_slot(bar: Rect, left: f32) -> Rect {
    Rect::from_min_size(
        Pos2::new(left, bar.center().y - TOUCH * 0.5),
        Vec2::splat(TOUCH),
    )
}

fn button(
    ui: &mut Ui,
    rect: Rect,
    id: &str,
    icon: Icon,
    label: &str,
    palette: &Palette,
    emphasis: Option<(Color32, Color32)>,
) -> bool {
    let response = ui.interact(
        rect,
        ui.make_persistent_id(("phone_toolbar", id)),
        Sense::click(),
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    let (fill, tint) = emphasis.unwrap_or((
        if response.hovered() || response.has_focus() {
            palette.surface_hover
        } else {
            palette.surface1
        },
        palette.foreground,
    ));
    let face = rect.shrink(3.0);
    let radius = CornerRadius::same(12);
    ui.painter().rect_filled(face, radius, fill);
    if response.has_focus() {
        ui.painter().rect_stroke(
            face,
            radius,
            Stroke::new(1.0, palette.border_focus),
            egui::StrokeKind::Inside,
        );
    }
    paint_icon(ui, icon, rect.center(), 19.0, tint);
    tooltip(response, palette, label, None).clicked()
}
