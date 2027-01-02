use super::card_radius;
use super::model::{PriorityBoardState, PriorityItem, WidgetAction};
use crate::display::single_line_summary;
use crate::icons::Icon;
use crate::theme::{Palette, ui_font, ui_mono, ui_row};
use crate::ui::widgets::{
    ButtonKind, TextButton, Tone, badge, paint_focus_ring, paint_hover, paint_icon,
    paint_truncated_text,
};
use egui::{
    CursorIcon, Key, Modifiers, Pos2, Rect, Role, Sense, Stroke, StrokeKind, Ui, Vec2, WidgetInfo,
};
use fastframe_fonts::Weight;
use std::collections::HashMap;

const MAX_COLUMN_SCROLL_H: f32 = 320.0;

pub fn show(
    ui: &mut Ui,
    p: &Palette,
    state: &mut PriorityBoardState,
    request_id: &str,
) -> WidgetAction {
    let col_r = card_radius(p, 10);
    let card_r = card_radius(p, 8);
    let tag_r = card_radius(p, 4);

    if state.columns.is_empty() {
        egui::Frame::new()
            .fill(p.surface1)
            .stroke(Stroke::new(1.0, p.border))
            .corner_radius(card_r)
            .inner_margin(egui::Margin::same(16))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(
                    egui::RichText::new("No priority columns configured.")
                        .font(ui_font(Weight::Regular, 13.0))
                        .color(p.foreground_muted),
                );
            });
        ui.add_space(10.0);
        let mut act = WidgetAction::None;
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if TextButton::new(ButtonKind::Ghost, "Cancel").show(ui, p).clicked() {
                act = WidgetAction::Cancel;
            }
        });
        return act;
    }

    let mut action = WidgetAction::None;
    if state.dragging_item.is_some()
        && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
    {
        state.dragging_item = None;
    }
    let total_w = ui.available_width().max(200.0);
    let col_count = state.columns.len();
    let gap = 10.0;
    let min_col_w = 148.0;
    let col_w = ((total_w - gap * (col_count as f32 - 1.0)) / col_count as f32)
        .floor()
        .max(min_col_w);

    let mut drop_target: Option<(String, Option<String>)> = None;
    let mut pending_kbd_move: Option<(String, isize, isize)> = None;
    let pointer_pos = ui.input(|i| i.pointer.interact_pos());
    let pointer_released = ui.input(|i| i.pointer.any_released());
    let columns = state.columns.clone();

    // Group items by column in a single O(N) pass so column rendering scales with visible rows.
    let mut col_buckets: HashMap<&str, Vec<&PriorityItem>> = HashMap::with_capacity(columns.len());
    for item in &state.items {
        col_buckets.entry(item.column.as_str()).or_default().push(item);
    }
    let card_h = ui_row(46.0);
    let card_gap = 6.0;
    let row_h = card_h + card_gap;

    egui::ScrollArea::horizontal()
        .id_salt(("priority_board_hscroll", request_id))
        .show(ui, |ui| {
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        for (col_idx, col) in columns.iter().enumerate() {
            let items = col_buckets.get(col.id.as_str()).map(Vec::as_slice).unwrap_or(&[]);

            let col_frame = egui::Frame::new()
                .fill(p.surface1)
                .stroke(Stroke::new(1.0, p.border))
                .corner_radius(col_r)
                .inner_margin(egui::Margin::same(10));

            let col_resp = col_frame.show(ui, |ui| {
                ui.set_width((col_w - 22.0).max(120.0));
                ui.set_min_height(210.0);

                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let tone = match col_idx {
                            0 => Tone::Accent,
                            1 => Tone::Neutral,
                            _ => Tone::Warning,
                        };
                        badge(ui, p, tone, &items.len().to_string());
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(&col.title)
                                        .font(ui_font(Weight::SemiBold, 13.0))
                                        .color(p.foreground),
                                )
                                .truncate(),
                            );
                        });
                    });
                });
                ui.add_space(6.0);

                if items.is_empty() {
                    egui::Frame::new()
                        .fill(p.surface0.gamma_multiply(0.5))
                        .stroke(Stroke::new(1.0, p.border))
                        .corner_radius(card_r)
                        .inner_margin(egui::Margin::symmetric(10, 14))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.label(
                                egui::RichText::new("Drop a card here")
                                    .font(ui_font(Weight::Regular, 11.5))
                                    .color(p.foreground_extra_muted),
                            );
                        });
                } else {
                    egui::ScrollArea::vertical()
                        .id_salt(("priority_col_scroll", request_id, &col.id))
                        .max_height(MAX_COLUMN_SCROLL_H)
                        .auto_shrink([false, true])
                        .show_rows(ui, row_h, items.len(), |ui, row_range| {
                            ui.spacing_mut().item_spacing.y = card_gap;
                            let card_w = ui.available_width().max(104.0).floor();
                            for row_idx in row_range {
                                let item = items[row_idx];
                                let selected = state.selected_item.as_deref() == Some(item.id.as_str());
                                let dragging = state.dragging_item.as_deref() == Some(item.id.as_str());
                                let (rect, _) = ui.allocate_exact_size(Vec2::new(card_w, card_h), Sense::hover());
                                let resp = ui.interact(
                                    rect,
                                    ui.make_persistent_id(("priority_card", request_id, &item.id)),
                                    Sense::click_and_drag(),
                                );
                                let cursor = if dragging || resp.dragged() {
                                    CursorIcon::Grabbing
                                } else {
                                    CursorIcon::Grab
                                };
                                let resp = resp.on_hover_cursor(cursor);
                                resp.widget_info(|| {
                                    WidgetInfo::selected(
                                        Role::Button,
                                        true,
                                        selected,
                                        format!(
                                            "{}, column {}, position {} of {}. Use arrow keys to reorder.",
                                            item.title,
                                            col.title,
                                            row_idx + 1,
                                            items.len()
                                        ),
                                    )
                                });

                                // Detect drop target over this card
                                if let (Some(drag_id), Some(pos)) = (state.dragging_item.as_deref(), pointer_pos)
                                    && drag_id != item.id
                                    && rect.contains(pos)
                                {
                                    drop_target = Some((col.id.clone(), Some(item.id.clone())));
                                    let bar_y = rect.top() - 2.0;
                                    let left_pt = Pos2::new(rect.left() + 5.0, bar_y);
                                    let right_pt = Pos2::new(rect.right() - 5.0, bar_y);
                                    ui.painter().line_segment([left_pt, right_pt], Stroke::new(2.5, p.accent));
                                    ui.painter().circle_filled(left_pt, 3.0, p.accent);
                                    ui.painter().circle_filled(right_pt, 3.0, p.accent);
                                }

                                let fill = if dragging {
                                    p.surface2.gamma_multiply(0.55)
                                } else if selected {
                                    p.surface_selected
                                } else {
                                    p.surface2
                                };
                                let row_p = p.in_row_on(selected && !dragging, p.surface_selected);
                                let hot = resp.hovered() || resp.has_focus();
                                let border = if selected || dragging {
                                    p.accent
                                } else if hot {
                                    p.border_accent
                                } else {
                                    p.border
                                };
                                ui.painter().rect_filled(rect, card_r, fill);
                                if !selected && !dragging {
                                    paint_hover(ui, p, resp.id, rect, card_r, hot);
                                }
                                ui.painter().rect_stroke(
                                    rect,
                                    card_r,
                                    Stroke::new(if selected { 1.5 } else { 1.0 }, border),
                                    StrokeKind::Inside,
                                );

                                // Drag grip icon
                                paint_icon(
                                    ui,
                                    Icon::GripVertical,
                                    Pos2::new(rect.left() + 12.0, rect.center().y),
                                    13.0,
                                    row_p.foreground_muted,
                                );

                                // Card title (ellipsized cleanly to card width) + optional tag pill
                                let text_left = rect.left() + 24.0;
                                let text_max_w = (rect.right() - 8.0 - text_left).max(20.0);
                                let painter = ui.painter();
                                if item.tag.is_empty() {
                                    paint_truncated_text(
                                        painter,
                                        text_left,
                                        rect.center().y,
                                        text_max_w,
                                        &item.title,
                                        ui_font(Weight::Medium, 12.5),
                                        row_p.foreground,
                                    );
                                } else {
                                    paint_truncated_text(
                                        painter,
                                        text_left,
                                        rect.top() + card_h * 0.34,
                                        text_max_w,
                                        &item.title,
                                        ui_font(Weight::Medium, 12.5),
                                        row_p.foreground,
                                    );
                                    let tag_font = ui_mono(10.0);
                                    let tag_galley = painter.layout_no_wrap(item.tag.clone(), tag_font.clone(), p.foreground_muted);
                                    let tag_w = (tag_galley.size().x + 8.0).min(text_max_w);
                                    let tag_h = tag_galley.size().y + 2.0;
                                    let tag_rect = Rect::from_min_size(
                                        Pos2::new(text_left, rect.bottom() - tag_h - 6.0),
                                        Vec2::new(tag_w, tag_h),
                                    );
                                    painter.rect_filled(tag_rect, tag_r, p.surface3);
                                    paint_truncated_text(
                                        painter,
                                        tag_rect.left() + 4.0,
                                        tag_rect.center().y,
                                        (tag_w - 8.0).max(8.0),
                                        &item.tag,
                                        tag_font,
                                        p.foreground_muted,
                                    );
                                }

                                paint_focus_ring(ui, p, rect, &resp);

                                if resp.clicked() {
                                    state.selected_item = Some(item.id.clone());
                                    resp.request_focus();
                                }
                                if resp.drag_started() {
                                    state.selected_item = Some(item.id.clone());
                                    state.dragging_item = Some(item.id.clone());
                                }
                                if resp.dragged() {
                                    ui.ctx().request_repaint();
                                }

                                // Full keyboard reordering when card is focused
                                if resp.has_focus() {
                                    if ui.input(|i| i.key_pressed(Key::ArrowUp)) {
                                        pending_kbd_move = Some((item.id.clone(), 0, -1));
                                    } else if ui.input(|i| i.key_pressed(Key::ArrowDown)) {
                                        pending_kbd_move = Some((item.id.clone(), 0, 1));
                                    } else if ui.input(|i| i.key_pressed(Key::ArrowLeft)) {
                                        pending_kbd_move = Some((item.id.clone(), -1, 0));
                                    } else if ui.input(|i| i.key_pressed(Key::ArrowRight)) {
                                        pending_kbd_move = Some((item.id.clone(), 1, 0));
                                    }
                                }
                            }
                        });
                }
            });

            // Highlight column drop zone if dragging into empty area of column
            if state.dragging_item.is_some()
                && let Some(pos) = pointer_pos
                && col_resp.response.rect.contains(pos)
                && drop_target.is_none()
            {
                drop_target = Some((col.id.clone(), None));
                ui.painter().rect_filled(
                    col_resp.response.rect,
                    col_r,
                    p.accent.gamma_multiply(0.08),
                );
                ui.painter().rect_stroke(
                    col_resp.response.rect,
                    col_r,
                    Stroke::new(2.0, p.accent),
                    StrokeKind::Inside,
                );
            }
        }
    });
    });

    // Paint floating drag ghost following pointer
    if let (Some(drag_id), Some(pos)) = (state.dragging_item.as_deref(), pointer_pos)
        && let Some(item) = state.items.iter().find(|i| i.id == drag_id)
    {
        let ghost = Rect::from_center_size(pos + Vec2::new(12.0, 12.0), Vec2::new(176.0, ui_row(32.0)));
        let ghost_p = p.in_row_on(true, p.surface_selected);
        let fg = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Tooltip, ui.make_persistent_id("priority_drag_ghost")));
        fg.rect_filled(ghost, card_r, p.surface_selected);
        fg.rect_stroke(ghost, card_r, Stroke::new(1.5, p.accent), StrokeKind::Inside);
        paint_truncated_text(
            &fg,
            ghost.left() + 10.0,
            ghost.center().y,
            (ghost.width() - 20.0).max(24.0),
            &item.title,
            ui_font(Weight::Medium, 12.0),
            ghost_p.foreground,
        );
    }

    // Complete drag-and-drop on pointer release
    if pointer_released
        && let Some(drag_id) = state.dragging_item.take()
        && let Some((target_col, before_id)) = drop_target
        && state.move_item_to_column(&drag_id, &target_col, before_id.as_deref())
    {
        action = WidgetAction::Changed;
    }

    // Apply keyboard reorder
    if let Some((item_id, col_delta, row_delta)) = pending_kbd_move {
        let moved = if col_delta != 0 {
            state.move_across_columns(&item_id, col_delta)
        } else {
            state.move_within_column(&item_id, row_delta)
        };
        if moved {
            action = WidgetAction::Changed;
        }
    }

    // Accessible quick-reorder toolbar for selected card
    ui.add_space(8.0);
    if let Some(sel_id) = state.selected_item.clone()
        && let Some(sel_item) = state.items.iter().find(|i| i.id == sel_id)
    {
        let sel_title = sel_item.title.clone();
        let sel_col = sel_item.column.clone();
        let col_idx = state.columns.iter().position(|c| c.id == sel_col);
        let col_items: Vec<&str> = state
            .items
            .iter()
            .filter(|i| i.column == sel_col)
            .map(|i| i.id.as_str())
            .collect();
        let row_idx = col_items.iter().position(|id| *id == sel_id.as_str());
        let can_up = row_idx.is_some_and(|r| r > 0);
        let can_down = row_idx.is_some_and(|r| r + 1 < col_items.len());
        let can_left = col_idx.is_some_and(|c| c > 0);
        let can_right = col_idx.is_some_and(|c| c + 1 < state.columns.len());

        let short_title = single_line_summary(&sel_title, 28);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
            ui.label(
                egui::RichText::new(format!("Move \"{short_title}\":"))
                    .font(ui_font(Weight::Regular, 11.5))
                    .color(p.foreground_muted),
            );
            if TextButton::new(ButtonKind::Ghost, "Up")
                .icon(Icon::ArrowUp)
                .enabled(can_up)
                .show(ui, p)
                .clicked()
                && state.move_within_column(&sel_id, -1)
            {
                action = WidgetAction::Changed;
            }
            if TextButton::new(ButtonKind::Ghost, "Down")
                .icon(Icon::ArrowDown)
                .enabled(can_down)
                .show(ui, p)
                .clicked()
                && state.move_within_column(&sel_id, 1)
            {
                action = WidgetAction::Changed;
            }
            if TextButton::new(ButtonKind::Ghost, "Left")
                .icon(Icon::ArrowLeft)
                .enabled(can_left)
                .show(ui, p)
                .clicked()
                && state.move_across_columns(&sel_id, -1)
            {
                action = WidgetAction::Changed;
            }
            if TextButton::new(ButtonKind::Ghost, "Right")
                .icon(Icon::ArrowRight)
                .enabled(can_right)
                .show(ui, p)
                .clicked()
                && state.move_across_columns(&sel_id, 1)
            {
                action = WidgetAction::Changed;
            }
        });
    }

    ui.add_space(10.0);
    let avail_w = ui.available_width();
    let show_hint = avail_w >= 440.0;
    ui.horizontal(|ui| {
        if show_hint {
            ui.label(
                egui::RichText::new("Drag cards or click a card and use arrow keys.")
                    .font(ui_mono(10.5))
                    .color(p.foreground_muted),
            );
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if TextButton::new(ButtonKind::Primary, "Confirm order")
                .icon(Icon::Check)
                .show(ui, p)
                .clicked()
            {
                action = WidgetAction::Submit(state.to_response_json());
            }
            if TextButton::new(ButtonKind::Ghost, "Cancel").show(ui, p).clicked() {
                action = WidgetAction::Cancel;
            }
        });
    });

    action
}
