//! The last workspaces as cards, while Alt is held after Alt+Q.

use crate::display::relative_time;
use crate::markdown::{InlineSpan, preview_job};
use crate::motion;
use crate::render_cache::record_widget;
use crate::state::AppState;
use crate::theme::{Palette, icon_px, identity_color, ui_font, ui_px, ui_row};
use crate::ui::widgets::{
    cached_no_wrap_galley, hover_fill, key_hints, paint_project_icon, paint_status_badge,
    paint_truncated_text,
};
use egui::{Align2, CornerRadius, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};
use fastframe_fonts::Weight;

const COLUMNS: usize = 4;
const GAP: f32 = 10.0;
const PAD: f32 = 12.0;

fn switcher_grid_geometry(viewport: Rect, count: usize) -> (usize, Vec2, f32) {
    let inner_w = (viewport.width() - 64.0)
        .max((viewport.width() - 32.0).min(120.0))
        .max(80.0);
    let max_cols = (((inner_w + GAP) / (120.0 + GAP)).floor() as usize).clamp(1, COLUMNS);
    let columns = count.clamp(1, max_cols);
    let room = (inner_w - GAP * (columns - 1) as f32) / columns as f32;
    let card_w = room.clamp(120.0, 230.0).min(inner_w).max(80.0).floor();
    let max_grid_h = (viewport.height() - ui_row(104.0)).max(ui_row(112.0));
    (columns, Vec2::new(card_w, ui_row(112.0)), max_grid_h)
}

fn radius_for(p: &Palette, modern: u8) -> CornerRadius {
    if p.macos9 || p.win2k || p.nextstep {
        CornerRadius::ZERO
    } else if p.winxp {
        CornerRadius::same(4)
    } else {
        CornerRadius::same(modern)
    }
}

pub fn show(ctx: &egui::Context, state: &mut AppState) {
    if let Some(switcher) = &mut state.switcher {
        let before = switcher.ids.len();
        let selected_id = switcher.ids.get(switcher.at).cloned();
        switcher.ids.retain(|id| state.workspaces.contains_key(id));
        if switcher.ids.is_empty() {
            state.switcher = None;
            return;
        }
        if switcher.ids.len() != before {
            switcher.at = selected_id
                .and_then(|id| switcher.ids.iter().position(|other| *other == id))
                .unwrap_or_else(|| switcher.at.min(switcher.ids.len() - 1));
        }
    }
    let Some(switcher) = &state.switcher else {
        return;
    };
    let p = state.palette.on_own_surface();
    let screen = ctx.viewport_rect();
    let (columns, card, max_grid_h) = switcher_grid_geometry(screen, switcher.ids.len());
    let rows_count = switcher.ids.len().div_ceil(columns);
    let grid_w = columns as f32 * card.x + (columns - 1) as f32 * GAP;
    let grid_h = rows_count as f32 * card.y + rows_count.saturating_sub(1) as f32 * GAP;
    let scroll_sel_key = egui::Id::unique("workspace_switcher_sel");
    let pass = ctx.cumulative_pass_nr();
    let prev_sel: Option<(usize, usize, u64)> = ctx.data(|d| d.get_temp(scroll_sel_key));
    let sel_changed = prev_sel.is_none_or(|(at, cols, last_pass)| {
        at != switcher.at || cols != columns || pass.saturating_sub(last_pass) > 2
    });
    ctx.data_mut(|d| d.insert_temp(scroll_sel_key, (switcher.at, columns, pass)));
    let mut chosen = None;
    egui::Area::new(egui::Id::unique("workspace_switcher"))
        .order(egui::Order::Foreground)
        .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
        .show(ctx, |ui| {
            let frame = egui::Frame::new()
                .fill(p.surface0)
                .stroke(Stroke::new(1.0, p.border_accent))
                .corner_radius(radius_for(&p, 14))
                .shadow(p.shadow(ui.visuals().window_shadow))
                .inner_margin(egui::Margin::same(16))
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing = Vec2::splat(GAP);
                    if grid_h > max_grid_h {
                        let row_stride = card.y + GAP;
                        let selected_row = switcher.at / columns;
                        egui::ScrollArea::vertical()
                            .id_salt("workspace_switcher_scroll")
                            .max_height(max_grid_h)
                            .show_viewport(ui, |ui, viewport| {
                                let (area, _) = ui.allocate_exact_size(
                                    Vec2::new(grid_w, grid_h),
                                    Sense::hover(),
                                );
                                if sel_changed {
                                    let sel_rect = Rect::from_min_size(
                                        Pos2::new(
                                            area.left(),
                                            area.top() + selected_row as f32 * row_stride,
                                        ),
                                        Vec2::new(grid_w, card.y),
                                    );
                                    ui.scroll_to_rect(sel_rect, None);
                                }
                                let first_row = ((viewport.min.y / row_stride).floor().max(0.0) as usize)
                                    .min(rows_count);
                                let last_row = (((viewport.max.y + GAP) / row_stride).ceil().max(0.0) as usize)
                                    .min(rows_count);
                                for row in first_row..last_row {
                                    let start = row * columns;
                                    let end = (start + columns).min(switcher.ids.len());
                                    let row_y = area.top() + row as f32 * row_stride;
                                    for (column, id) in switcher.ids[start..end].iter().enumerate() {
                                        let at = start + column;
                                        let card_rect = Rect::from_min_size(
                                            Pos2::new(
                                                area.left() + column as f32 * (card.x + GAP),
                                                row_y,
                                            ),
                                            card,
                                        );
                                        let mut cell = ui.new_child(
                                            egui::UiBuilder::new().max_rect(card_rect),
                                        );
                                        if show_card(&mut cell, state, &p, id, card, at == switcher.at) {
                                            chosen = Some(id.clone());
                                        }
                                    }
                                }
                            });
                    } else {
                        for (row, ids) in switcher.ids.chunks(columns).enumerate() {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing = Vec2::splat(GAP);
                                for (column, id) in ids.iter().enumerate() {
                                    let at = row * columns + column;
                                    if show_card(ui, state, &p, id, card, at == switcher.at) {
                                        chosen = Some(id.clone());
                                    }
                                }
                            });
                        }
                    }
                    let alt = if cfg!(target_os = "macos") { "Opt" } else { "Alt" };
                    let hints = [("Q", "next"), ("↑↓←→", "move"), (alt, "release to open"), ("Esc", "cancel")];
                    ui.allocate_ui_with_layout(
                        Vec2::new(grid_w, ui_row(20.0)),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| key_hints(ui, &p, &hints),
                    );
                });
            if let Some(g) = p.glass {
                super::glass::paint_glass_overlay_chrome(ui.painter(), frame.response.rect, 14.0, g, 0.92);
            }
        });
    if let Some(id) = chosen {
        state.switcher = None;
        ctx.data_mut(|d| d.remove::<(usize, usize, u64)>(scroll_sel_key));
        state.select_workspace(id);
    }
}

fn show_card(ui: &mut Ui, state: &AppState, p: &Palette, id: &str, size: Vec2, selected: bool) -> bool {
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    record_widget(&response);
    let Some(ws) = state.workspaces.get(id) else {
        return false;
    };
    let hovered = response.hovered();
    let held = response.is_pointer_button_down_on() && hovered;
    let hover = motion::hover(response.id, hovered);
    let base_fill = if selected { p.surface2 } else { p.surface1 };
    let fill = if held {
        base_fill.blend(hover_fill(p)).blend(hover_fill(p))
    } else if hover > 0.01 {
        base_fill.lerp_to_gamma(base_fill.blend(hover_fill(p)), hover)
    } else {
        base_fill
    };
    let edge = if selected {
        if p.high_contrast { p.border_focus } else { p.accent_text() }
    } else if hovered {
        p.border_accent
    } else {
        p.border
    };
    let width = if selected { 2.0 } else { 1.0 };
    let card_radius = radius_for(p, 10);
    let card_p = p.in_row_on(selected, fill);
    ui.painter().rect(rect, card_radius, fill, Stroke::new(width, edge), StrokeKind::Inside);
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect,
            card_radius,
            Stroke::new(1.5, p.border_focus),
            StrokeKind::Inside,
        );
    }

    let project = super::workspace_project_name(state, ws);
    let left = rect.left() + PAD;
    let icon_size = icon_px(18.0);
    let title_y = rect.top() + PAD + ui_row(8.0);
    let icon_y = title_y.max(rect.top() + PAD + icon_size * 0.5);
    let icon = Pos2::new(left + icon_size * 0.5, icon_y);
    let image = super::workspace_project_icon(state, ws);
    let fallback = (identity_color(project), crate::sidebar_tree::identity_initial(project));
    paint_project_icon(ui, icon, 18.0, image, fallback);
    let status = state.workspace_status(id);
    paint_status_badge(
        ui.painter(),
        icon + Vec2::splat((icon_size * 0.44).round()),
        status,
        p,
        fill,
        state.anim_time(),
    );

    let right = rect.right() - PAD;
    let text_left = left + icon_size + 10.0;
    let text_room = (right - text_left).max(0.0);
    let font = ui_font(Weight::Medium, 13.0);
    paint_truncated_text(ui.painter(), text_left, title_y, text_room, ws.title_across_projects(), font, card_p.foreground);
    let second_y = title_y + ui_row(17.0);
    let small = ui_font(Weight::Regular, 11.0);
    let age_text = state.workspace_updated_secs(id).map(|secs| relative_time(secs, state.frame_now_secs)).unwrap_or_default();
    let room = if age_text.is_empty() || text_room <= 0.0 {
        text_room
    } else {
        let age_galley = cached_no_wrap_galley(ui.painter(), &age_text, small.clone(), card_p.foreground_extra_muted);
        let age_w = age_galley.size().x;
        if age_w <= text_room {
            let age_pos = Pos2::new(right - age_w, second_y - age_galley.size().y * 0.5).round();
            ui.painter().galley(age_pos, age_galley, card_p.foreground_extra_muted);
            (right - age_w - 8.0 - text_left).max(0.0)
        } else {
            text_room
        }
    };
    if room >= 4.0 {
        paint_truncated_text(ui.painter(), text_left, second_y, room, ws.name_beside_title(), small, card_p.foreground_muted);
    }

    let body_min = Pos2::new(left, second_y + ui_row(14.0));
    let body_max = Pos2::new(right, rect.bottom() - (PAD - 2.0)).max(body_min);
    let body = Rect::from_min_max(body_min, body_max);
    paint_last_message(ui, state, &card_p, id, body, 160, false);
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, true, selected, format!("{}, {project}", ws.display_name()))
    });
    response.clicked()
}

/// The start of what was last said in a workspace, in as many rows as fit into `body`. `in_lines`
/// starts each block of an answer on a new one.
pub fn paint_last_message(ui: &Ui, state: &AppState, p: &Palette, id: &str, body: Rect, max_chars: usize, in_lines: bool) {
    paint_message(ui, p, body, state.last_message(id, max_chars, in_lines));
}

pub(super) fn paint_message(ui: &Ui, p: &Palette, body: Rect, message: Option<crate::navigate::LastMessage>) {
    if body.width() <= 4.0 || body.height() <= 4.0 {
        return;
    }
    let (spans, color) = match message {
        Some(mut last) => {
            if last.from_user {
                last.spans.insert(0, InlineSpan::Text("You: ".to_owned()));
            }
            (last.spans, p.foreground_muted)
        }
        None => (vec![InlineSpan::Text("No message loaded".to_owned())], p.foreground_extra_muted),
    };
    let mut job = preview_job(&spans, ui_px(12.0), color);
    let line = ui.ctx().fonts_mut(|fonts| fonts.row_height(&ui_font(Weight::Regular, 12.0)));
    job.wrap.max_width = body.width();
    job.wrap.max_rows = (((body.height() + 0.5) / line) as usize).max(1);
    let painter = ui.painter().with_clip_rect(body.intersect(ui.clip_rect()));
    painter.galley(body.min, painter.layout_job(job), color);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::TimelineItem;
    use crate::state::AgentTimeline;

    #[test]
    fn the_last_message_reads_as_text_and_ends_in_an_ellipsis_when_it_is_cut() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        let text = format!("## Done\n\n```sh\nls\n```\n\nThe **cache** {}", "holds more than before ".repeat(20));
        let mut timeline = AgentTimeline::new("agent-0");
        timeline.push_item(TimelineItem::AssistantMessage { text, message_id: None }, "2026-12-29T10:00:00Z", Some(1));
        state.timelines.insert("agent-0".into(), timeline);
        state.active_agent_by_workspace.insert("ws".into(), "agent-0".into());
        let body = Rect::from_min_size(Pos2::new(20.0, 20.0), Vec2::new(200.0, 62.0));
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            paint_last_message(ui, &state, &state.palette, "ws", body, 700, true);
        });
        out.textures_delta.clear();
        let galley = out.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) => Some(&text.galley),
            _ => None,
        });
        let galley = galley.expect("the message");
        assert!(galley.text().starts_with("Done\nCode\nThe cache holds"), "{}", galley.text());
        assert!(galley.elided && galley.rows.len() > 1 && galley.size().y <= body.height() + 0.5, "{:?}", galley.size());
    }

    #[test]
    fn switcher_grid_adapts_columns_to_narrow_viewports() {
        let wide = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0));
        let (cols, card, _) = switcher_grid_geometry(wide, 6);
        assert_eq!(cols, 4);
        assert!(cols as f32 * card.x + (cols - 1) as f32 * GAP <= wide.width());

        for width in [400.0, 320.0, 220.0] {
            let vp = Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 480.0));
            let (cols, card, _) = switcher_grid_geometry(vp, 6);
            assert!(cols >= 1 && cols <= COLUMNS);
            let total_w = cols as f32 * card.x + (cols - 1) as f32 * GAP + 32.0;
            assert!(total_w <= vp.width() + 1.0, "width={width}: cols={cols}, card={card:?}, total={total_w}");
        }
    }

    #[test]
    fn switcher_prunes_missing_workspaces_and_preserves_selection() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        for id in ["w0", "w1"] {
            let ws: crate::protocol::WorkspaceDescriptor = serde_json::from_value(serde_json::json!({
                "id": id,
                "name": id,
                "projectDisplayName": "hexu",
                "workspaceDirectory": format!("/tmp/{id}")
            }))
            .expect("workspace");
            state.workspaces.insert(id.into(), ws);
        }
        state.switcher = Some(crate::navigate::Switcher {
            ids: vec!["w0".into(), "gone".into(), "w1".into()],
            at: 2,
        });
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            show(ui.ctx(), &mut state);
        });
        out.textures_delta.clear();
        let sw = state.switcher.as_ref().expect("surviving workspaces stay open");
        assert_eq!(sw.ids, vec!["w0", "w1"]);
        assert_eq!(sw.at, 1, "selection should stay on w1");

        state.switcher = Some(crate::navigate::Switcher {
            ids: vec!["gone".into()],
            at: 0,
        });
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            show(ui.ctx(), &mut state);
        });
        out.textures_delta.clear();
        assert!(state.switcher.is_none(), "empty switcher closes cleanly");
    }

    #[test]
    fn switcher_scrolls_large_lists_with_visible_rows_only() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        let mut ids = Vec::new();
        for i in 0..40 {
            let id = format!("w{i}");
            let ws: crate::protocol::WorkspaceDescriptor = serde_json::from_value(serde_json::json!({
                "id": id,
                "name": format!("Workspace {i}"),
                "projectDisplayName": "hexu",
                "workspaceDirectory": format!("/tmp/w{i}")
            }))
            .expect("workspace");
            state.workspaces.insert(id.clone(), ws);
            ids.push(id);
        }
        state.switcher = Some(crate::navigate::Switcher { ids, at: 0 });
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(320.0, 320.0))),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            show(ui.ctx(), &mut state);
        });
        out.textures_delta.clear();
        let drawn_titles: Vec<_> = out
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text().starts_with("Workspace ") => {
                    Some(text.galley.text().to_owned())
                }
                _ => None,
            })
            .collect();
        assert!(
            !drawn_titles.is_empty() && drawn_titles.len() < 10,
            "expected only visible rows to be drawn, got {} ({drawn_titles:?})",
            drawn_titles.len()
        );
    }

    #[test]
    fn narrow_switcher_card_keeps_age_label_clear_of_project_icon() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        state.frame_now_secs = 1_750_000_000;
        let ws: crate::protocol::WorkspaceDescriptor = serde_json::from_value(serde_json::json!({
            "id": "w0",
            "name": "feature-branch",
            "projectDisplayName": "hexu",
            "workspaceDirectory": "/tmp/w0",
            "lastUserMessageAt": "2025-06-15T00:00:00Z"
        }))
        .expect("workspace");
        state.workspaces.insert("w0".into(), ws);
        let card_size = Vec2::new(92.0, ui_row(112.0));
        let icon_right = PAD + icon_px(18.0);
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_size(Pos2::ZERO, card_size)));
            show_card(&mut child, &state, &state.palette, "w0", card_size, true);
        });
        out.textures_delta.clear();
        for shape in &out.shapes {
            if let egui::Shape::Text(text) = &shape.shape {
                let bounds = text.visual_bounding_rect();
                if bounds.top() < PAD + ui_row(30.0) {
                    assert!(
                        bounds.left() >= icon_right,
                        "header text {:?} at {:?} overlapped project icon (right={icon_right})",
                        text.galley.text(),
                        bounds
                    );
                }
            }
        }
    }
}
