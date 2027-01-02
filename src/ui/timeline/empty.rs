use super::themed_radius;
use crate::display::plural;
use crate::icons::Icon;
use crate::protocol::WorkspaceDescriptor;
use crate::state::{ActiveView, AppState, ConnectionState};
use crate::theme::{Palette, ui_font, ui_row};
use crate::ui::settings;
use crate::ui::widgets::{
    ButtonKind, TextButton, cached_no_wrap_galley, empty_state, hairline, paint_focus_ring,
    paint_hover, paint_icon, paint_status_indicator, paint_truncated_text, tooltip,
};
use egui::{Align, Layout, Pos2, Sense, Ui, Vec2};
use fastframe_fonts::Weight;

fn latest_four(ids: &[String], mut updated: impl FnMut(&str) -> Option<i64>) -> [Option<&str>; 4] {
    let mut best: [Option<(&str, Option<i64>)>; 4] = [None; 4];
    for id in ids {
        let time = updated(id);
        // Insert after ties to preserve workspace order, including undated agents.
        if let Some(at) = best.iter().position(|item| item.is_none_or(|(_, t)| time > t)) {
            best[at..].rotate_right(1);
            best[at] = Some((id, time));
        }
    }
    best.map(|entry| entry.map(|(id, _)| id))
}

fn recent_agents(ui: &mut Ui, state: &mut AppState, p: &Palette, workspace: &str) {
    let ids = state.agents_in(workspace);
    let count = ids.len();
    let recent = latest_four(ids, |id| state.agents[id].updated_secs);
    let mut selected = None;
    let mut reopen = false;
    let anim_time = state.anim_time();
    let width = (ui.available_width() - 40.0).min(420.0).max(1.0);
    let height = ui_row(108.0 + 38.0 * count.min(recent.len()) as f32);
    ui.add_space(((ui.available_height() - height) * 0.45).max(0.0));
    ui.vertical_centered(|ui| {
        ui.allocate_ui_with_layout(Vec2::new(width, height), Layout::top_down(Align::Min), |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.label(egui::RichText::new("Recent agents")
                .font(ui_font(Weight::Medium, 16.0)).color(p.foreground));
            ui.add_space(10.0);
            for id in recent.into_iter().flatten() {
                let title = state.agents[id].snapshot.display_title();
                let (rect, response) = ui.allocate_exact_size(
                    Vec2::new(width, ui_row(38.0)), Sense::click(),
                );
                let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
                let hot = response.hovered() || response.has_focus();
                paint_hover(ui, p, response.id, rect, themed_radius(p, 6), hot);
                paint_focus_ring(ui, p, rect, &response);
                let cy = rect.center().y;
                paint_status_indicator(ui.painter(), Pos2::new(rect.left() + 14.0, cy),
                    state.agent_status(id), p, anim_time);
                let title_font = ui_font(Weight::Medium, 13.0);
                let title_room = (width - 62.0).max(0.0);
                let title_full_w =
                    cached_no_wrap_galley(ui.painter(), title, title_font.clone(), p.foreground)
                        .size()
                        .x;
                paint_truncated_text(
                    ui.painter(),
                    rect.left() + 30.0,
                    cy,
                    title_room,
                    title,
                    title_font,
                    p.foreground,
                );
                paint_icon(ui, Icon::ChevronRight, Pos2::new(rect.right() - 15.0, cy),
                    14.0, if hot { p.foreground } else { p.foreground_muted });
                response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, title));
                let response = if title_full_w > title_room + 0.5 {
                    tooltip(response, p, title, None)
                } else {
                    response
                };
                if response.clicked() {
                    selected = Some(id.to_owned());
                }
            }
            ui.add_space(8.0);
            hairline(ui, p);
            ui.add_space(12.0);
            let label = format!("Reopen all {count} tabs");
            reopen = TextButton::new(ButtonKind::Secondary, &label).show(ui, p).clicked();
        });
    });
    if let Some(id) = selected {
        state.select_agent(id);
    } else if reopen {
        state.reopen_tabs(workspace.to_owned());
    }
}

/// Fills the conversation area when there is no conversation to show.
pub(super) fn show_no_selection(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    match &state.connection {
        ConnectionState::Connected(_) => {
            if let Some(ws_id) = state.selected_workspace_id.clone() {
                let ws_name = state
                    .workspaces
                    .get(&ws_id)
                    .map_or("this workspace", WorkspaceDescriptor::title_across_projects);
                let agents = state.agents_in(&ws_id).len();
                if agents > 1 && ui.available_width() >= 340.0 && ui.available_height() >= ui_row(300.0) {
                    recent_agents(ui, state, p, &ws_id);
                    return;
                }
                if agents > 0 {
                    let hint = format!("{ws_name} still has {}. Press / to search.", plural(agents, "agent"));
                    let label = if agents == 1 { "Reopen tab" } else { "Reopen tabs" };
                    let reopen = TextButton::new(ButtonKind::Primary, label);
                    if empty_state(ui, p, Icon::MessageSquare, "No open tabs", &hint, Some(reopen)) {
                        state.reopen_tabs(ws_id);
                    }
                    return;
                }
                let new = TextButton::new(ButtonKind::Primary, "New agent").icon(Icon::Plus);
                let hint = format!("Start an agent in {ws_name}, or press / to search.");
                if empty_state(ui, p, Icon::MessageSquare, "No agents in workspace", &hint, Some(new)) {
                    state.open_new_agent_in_workspace(Some(ws_id));
                }
            } else {
                let hint = if state.agents.is_empty() && state.workspaces.is_empty() {
                    "Start one to give an agent its first task."
                } else {
                    "Pick one from the sidebar, press / to search, or start a new one."
                };
                let new = TextButton::new(ButtonKind::Primary, "New workspace").icon(Icon::Plus);
                let icon = Icon::MessageSquare;
                if empty_state(ui, p, icon, "No workspace open", hint, Some(new)) {
                    state.open_new_agent_in_workspace(None);
                }
                if state.config.builtin_plugin_uis.use_import_sessions() {
                    ui.add_space(8.0);
                    ui.vertical_centered(|ui| crate::ui::session_import::entrance(ui, state, p));
                }
            }
        }
        _ => {
            show_unconnected(ui, state, p);
        }
    }
}

/// Placeholder before daemon data arrives. Returns false, and shows nothing, while connected.
pub fn show_unconnected(ui: &mut Ui, state: &mut AppState, p: &Palette) -> bool {
    let clicked = unconnected_note(ui, p, &state.connection);
    if clicked == Some(true) {
        open_connection_settings(state);
    }
    clicked.is_some()
}

pub fn open_connection_settings(state: &mut AppState) {
    settings::open_connection_section();
    state.active_view = ActiveView::Settings;
}

/// Says that there is no connection, and why. Returns whether its button was clicked, or `None`
/// while connected.
pub fn unconnected_note(ui: &mut Ui, p: &Palette, connection: &ConnectionState) -> Option<bool> {
    match connection {
        ConnectionState::Connected(_) => None,
        ConnectionState::Connecting(url) => Some(empty_state(ui, p, Icon::Plug, "Connecting", url, None)),
        ConnectionState::Disconnected(reason) => {
            let settings = TextButton::new(ButtonKind::Secondary, "Connection settings");
            Some(empty_state(ui, p, Icon::Plug, "Not connected", reason, Some(settings)))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::AgentEntry;
    use egui::{Rect, Shape};

    #[test]
    fn latest_four_reads_each_time_once_and_preserves_ties() {
        let ids: Vec<_> = (0..10_000).map(|i| i.to_string()).collect();
        let updated = |id: &str| match id.parse::<usize>().unwrap() {
            0 | 1 => None,
            i => Some((i % 17) as i64),
        };
        for n in [0, 1, 3, 4, 5, ids.len()] {
            let mut reads = 0;
            let recent = latest_four(&ids[..n], |id| {
                reads += 1;
                updated(id)
            });
            assert_eq!(reads, n);
            let mut expected: Vec<_> = ids[..n].iter().map(String::as_str).collect();
            expected.sort_by_key(|id| std::cmp::Reverse(updated(id)));
            expected.truncate(4);
            assert_eq!(recent.into_iter().flatten().collect::<Vec<_>>(), expected);
        }
    }

    #[test]
    fn recent_agents_show_the_four_latest_in_order() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        for i in 1..=5 {
            let snapshot = crate::protocol::AgentSnapshot {
                id: format!("recent-{i}"),
                title: Some(format!("Task {i}")),
                workspace_id: Some("recent".into()),
                ..Default::default()
            };
            let mut entry = AgentEntry::from_snapshot(snapshot, None);
            entry.updated_secs = Some(i);
            state.agents.insert(entry.snapshot.id.clone(), entry);
        }
        state.rebuild_sorted_agents();
        for theme in [crate::theme::ThemeKind::Light, crate::theme::ThemeKind::PaseoDark] {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(360.0, 320.0))),
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                recent_agents(ui, &mut state, &Palette::for_theme(theme), "recent");
            });
            output.textures_delta.clear();
            let titles = output.shapes.iter().filter_map(|shape| match &shape.shape {
                Shape::Text(t) if t.galley.text().starts_with("Task ") => Some(t.galley.text()),
                _ => None,
            });
            assert_eq!(titles.collect::<Vec<_>>(), ["Task 5", "Task 4", "Task 3", "Task 2"]);
        }
    }
}
