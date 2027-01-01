use crate::icons::Icon;
use crate::protocol::AgentStatus;
use crate::state::{ActiveView, AppState, CommandScope, ConnectionState};
use crate::theme::{Palette, ui_font};
use crate::ui::widgets::{paint_icon, tooltip};
use egui::{
    Align, Color32, CornerRadius, Layout, Pos2, Rect, RichText, Sense, Stroke, Ui, UiBuilder, Vec2,
};
use fastframe_fonts::Weight;

const TOUCH: f32 = 44.0;
const GUTTER: f32 = 16.0;

pub fn show(ui: &mut Ui, state: &mut AppState, palette: &Palette) {
    let library = state.show_left_sidebar;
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
        crate::ios::show_connection();
    }
    ui.painter().circle_filled(
        connection.center() + Vec2::new(11.0, -10.0),
        3.0,
        connection_color,
    );

    if library {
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
            state.open_new_agent_in_workspace(None);
            state.show_left_sidebar = false;
            ui.ctx().request_repaint();
        }
        let search = button_slot(bar, right - TOUCH);
        right = search.left() - 4.0;
        if button(
            ui,
            search,
            "search",
            Icon::Search,
            "Command palette",
            palette,
            None,
        ) {
            state.command_center.open_with_scope(CommandScope::All);
        }
        if state.selected_agent_id.is_some() && bar.width() >= 370.0 {
            let resume = button_slot(bar, right - TOUCH);
            right = resume.left() - 4.0;
            if button(
                ui,
                resume,
                "resume",
                Icon::MessageSquare,
                "Resume conversation",
                palette,
                None,
            ) {
                state.open_view(ActiveView::Conversation);
                state.show_left_sidebar = false;
                ui.ctx().request_repaint();
            }
        }
    } else {
        let back = button_slot(bar, bar.left() + 4.0);
        left = back.right() + 3.0;
        if button(
            ui,
            back,
            "back",
            Icon::ChevronLeft,
            "Workspaces",
            palette,
            None,
        ) {
            state.show_left_sidebar = true;
            ui.ctx().request_repaint();
        }
    }

    let agent = (!library && state.active_view == ActiveView::Conversation)
        .then(|| state.selected_agent_id.as_deref())
        .flatten()
        .and_then(|id| state.agents.get(id).map(|agent| (id, agent)));
    let (title, detail) = if library {
        ("Workspaces".to_owned(), None)
    } else if let Some((id, agent)) = agent {
        let (status, color) = agent_status(state.agent_status(id), palette);
        let detail = if agent.project_label.is_empty() {
            status.to_owned()
        } else {
            format!("{status} · {}", agent.project_label)
        };
        (agent.snapshot.display_title().to_owned(), Some((detail, color)))
    } else if let Some(label) = super::view_label(state) {
        (label.to_owned(), None)
    } else if let Some(ws) = super::active_workspace(state) {
        (ws.title_across_projects().to_owned(), None)
    } else {
        (super::APP_TITLE.to_owned(), None)
    };
    let text_box = Rect::from_min_max(
        Pos2::new(left, bar.top() + if detail.is_some() { 8.0 } else { 13.0 }),
        Pos2::new(right.max(left), bar.bottom() - 3.0),
    );
    let mut labels = ui.new_child(
        UiBuilder::new()
            .max_rect(text_box)
            .layout(Layout::top_down(Align::Min)),
    );
    labels.set_clip_rect(text_box.intersect(ui.clip_rect()));
    labels.spacing_mut().item_spacing.y = 1.0;
    labels.add(
        egui::Label::new(
            RichText::new(title)
                .font(ui_font(Weight::SemiBold, if library { 26.0 } else { 17.0 }))
                .color(palette.foreground),
        )
        .truncate(),
    );
    if let Some((detail, color)) = detail {
        labels.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            let (dot, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
            ui.painter().circle_filled(dot.center(), 2.5, color);
            ui.add(
                egui::Label::new(
                    RichText::new(detail)
                        .font(ui_font(Weight::Regular, 12.0))
                        .color(palette.foreground_muted),
                )
                .truncate(),
            );
        });
    }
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
