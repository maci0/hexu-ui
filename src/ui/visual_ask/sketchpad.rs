use super::card_radius;
use super::model::{SketchTool, SketchpadState, WidgetAction};
use crate::display::plural;
use crate::icons::Icon;
use crate::theme::{Palette, ui_font, ui_mono, ui_row};
use crate::ui::widgets::{
    ButtonKind, FieldStyle, TextButton, Tone, badge, paint_focus_ring, paint_hover,
    paint_truncated_text, text_field, tool_chip, tooltip,
};
use egui::{
    Align2, CursorIcon, Key, Modifiers, Pos2, Rect, Role, Sense, Stroke, StrokeKind, Ui, Vec2,
    WidgetInfo,
};
use fastframe_fonts::Weight;

const CANVAS_H: f32 = 290.0;
const NODE_W: f32 = 122.0;
const NODE_H: f32 = 42.0;

fn paint_curved_arrow(painter: &egui::Painter, p: &Palette, from: Pos2, to: Pos2, label: &str) {
    let mid_x = (from.x + to.x) * 0.5;
    let c1 = Pos2::new(mid_x, from.y);
    let c2 = Pos2::new(mid_x, to.y);
    let mut pts = Vec::with_capacity(21);
    for i in 0..=20 {
        let t = i as f32 / 20.0;
        let inv = 1.0 - t;
        let x = inv.powi(3) * from.x
            + 3.0 * inv.powi(2) * t * c1.x
            + 3.0 * inv * t.powi(2) * c2.x
            + t.powi(3) * to.x;
        let y = inv.powi(3) * from.y
            + 3.0 * inv.powi(2) * t * c1.y
            + 3.0 * inv * t.powi(2) * c2.y
            + t.powi(3) * to.y;
        pts.push(Pos2::new(x, y));
    }
    let stroke = Stroke::new(2.0, p.accent.gamma_multiply(0.85));
    painter.add(egui::Shape::line(pts.clone(), stroke));

    // Arrowhead at end tangent
    if pts.len() >= 2 {
        let prev = pts[pts.len() - 2];
        let end = pts[pts.len() - 1];
        let dir = end - prev;
        let len = dir.length();
        if len > 0.5 {
            let u = dir / len;
            let perp = Vec2::new(-u.y, u.x);
            let head = 9.0;
            painter.line_segment([end, end - u * head + perp * 4.5], stroke);
            painter.line_segment([end, end - u * head - perp * 4.5], stroke);
        }
    }

    if !label.is_empty() && pts.len() > 10 {
        let mid = pts[10];
        let galley = painter.layout_no_wrap(label.to_owned(), ui_mono(10.0), p.foreground_muted);
        let bg = Rect::from_center_size(mid, galley.size() + Vec2::new(8.0, 4.0));
        painter.rect_filled(bg, card_radius(p, 4), p.surface0.gamma_multiply(0.92));
        painter.galley(bg.min + Vec2::new(4.0, 2.0), galley, p.foreground_muted);
    }
}

pub fn show(
    ui: &mut Ui,
    p: &Palette,
    state: &mut SketchpadState,
    request_id: &str,
) -> WidgetAction {
    let mut action = WidgetAction::None;
    let canvas_r = card_radius(p, 10);
    let node_r = card_radius(p, 8);
    let note_r = card_radius(p, 4);
    let node_h = ui_row(NODE_H);

    // Mini toolbar
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
        if TextButton::new(ButtonKind::Secondary, "Add node")
            .icon(Icon::Plus)
            .show(ui, p)
            .clicked()
        {
            state.add_node();
            action = WidgetAction::Changed;
        }

        let tools = [
            (SketchTool::Move, Icon::GripVertical, "Move"),
            (SketchTool::Connect, Icon::Link, "Connect"),
            (SketchTool::Sticky, Icon::SquarePen, "Sticky note"),
            (SketchTool::CrossOut, Icon::X, "Cross out"),
        ];
        for (tool, icon, label) in tools {
            let on = state.tool == tool;
            let resp = tool_chip(ui, p, Some(icon), label, on, label);
            resp.widget_info(|| WidgetInfo::selected(Role::Button, true, on, label));
            if resp.clicked() {
                state.tool = tool;
                if tool != SketchTool::Connect {
                    state.connect_from = None;
                }
                action = WidgetAction::Changed;
            }
        }

        let undo_shortcut = if cfg!(target_os = "macos") { "⌘Z" } else { "Ctrl+Z" };
        let undo_resp = tooltip(
            TextButton::new(ButtonKind::Ghost, "Undo")
                .icon(Icon::Undo2)
                .enabled(!state.undo_stack.is_empty())
                .show(ui, p),
            p,
            "Undo last change",
            Some(undo_shortcut),
        );
        if undo_resp.clicked() && state.undo() {
            action = WidgetAction::Changed;
        }
    });

    // Global Ctrl/Cmd+Z undo when no text field holds focus, Escape cancels in-progress connect
    if !ui.ctx().egui_wants_keyboard_input()
        && !state.undo_stack.is_empty()
        && ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Z))
        && state.undo()
    {
        action = WidgetAction::Changed;
    }
    if state.connect_from.is_some() && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
    {
        state.connect_from = None;
    }

    if state.tool == SketchTool::Connect {
        ui.add_space(4.0);
        let hint = match &state.connect_from {
            Some(from) => {
                let from_label = state
                    .nodes
                    .iter()
                    .find(|n| n.id == *from)
                    .map(|n| n.label.as_str())
                    .unwrap_or(from.as_str());
                format!("Connecting from \"{from_label}\": click a target node to wire (Esc to cancel).")
            }
            None => "Click a source node, then a target node to connect them.".to_owned(),
        };
        ui.add(
            egui::Label::new(
                egui::RichText::new(hint)
                    .font(ui_font(Weight::Regular, 11.5))
                    .color(p.accent),
            )
            .wrap(),
        );
    }

    ui.add_space(6.0);

    // Dot-grid canvas
    let canvas_w = ui.available_width().max(200.0).floor();
    let (canvas, _) = ui.allocate_exact_size(Vec2::new(canvas_w, CANVAS_H), Sense::hover());
    let bg_painter = ui.painter_at(canvas);
    bg_painter.rect_filled(canvas, canvas_r, p.surface1);

    let dot_step = 20.0;
    let dot_col = p.border.gamma_multiply(0.6);
    let mut dy = canvas.top() + dot_step;
    while dy < canvas.bottom() - 4.0 {
        let mut dx = canvas.left() + dot_step;
        while dx < canvas.right() - 4.0 {
            bg_painter.circle_filled(Pos2::new(dx, dy), 1.0, dot_col);
            dx += dot_step;
        }
        dy += dot_step;
    }
    bg_painter.rect_stroke(canvas, canvas_r, Stroke::new(1.0, p.border), StrokeKind::Inside);

    if state.nodes.is_empty() {
        bg_painter.text(
            canvas.center(),
            Align2::CENTER_CENTER,
            "Click \"Add node\" to start sketching",
            ui_font(Weight::Regular, 12.5),
            p.foreground_extra_muted,
        );
    }

    // Compute node centers and draw curved arrows first
    let centers: std::collections::HashMap<String, Pos2> = state
        .nodes
        .iter()
        .map(|n| {
            let cx = canvas.left() + n.x * canvas.width();
            let cy = canvas.top() + n.y * canvas.height();
            (n.id.clone(), Pos2::new(cx, cy))
        })
        .collect();

    for edge in &state.edges {
        if let (Some(&a), Some(&b)) = (centers.get(&edge.from), centers.get(&edge.to)) {
            let dir = (b - a).normalized();
            let start = a + Vec2::new(dir.x * (NODE_W * 0.48), dir.y * (node_h * 0.42));
            let end = b - Vec2::new(dir.x * (NODE_W * 0.48), dir.y * (node_h * 0.42));
            paint_curved_arrow(&bg_painter, p, start, end, &edge.label);
        }
    }

    // Live connection preview line while wiring two nodes
    if state.tool == SketchTool::Connect
        && let Some(from_id) = state.connect_from.as_deref()
        && let Some(&from_center) = centers.get(from_id)
        && let Some(pointer) = ui.input(|i| i.pointer.hover_pos())
        && canvas.contains(pointer)
    {
        let dir = (pointer - from_center).normalized();
        let start = from_center + Vec2::new(dir.x * (NODE_W * 0.48), dir.y * (node_h * 0.42));
        paint_curved_arrow(&bg_painter, p, start, pointer, "");
    }

    // Draw interactive draggable nodes
    let mut clicked_for_connect: Option<String> = None;
    let mut toggle_cross: Option<String> = None;
    let mut focus_sticky_for: Option<String> = None;
    let mut drag_started = false;
    let mut kbd_move: Option<(usize, f32, f32)> = None;

    for idx in 0..state.nodes.len() {
        let node_id = state.nodes[idx].id.clone();
        let node_label = state.nodes[idx].label.clone();
        let crossed = state.nodes[idx].crossed_out;
        let sticky = state.nodes[idx].sticky_note.clone();
        let center = Pos2::new(
            (canvas.left() + state.nodes[idx].x * canvas.width()).round(),
            (canvas.top() + state.nodes[idx].y * canvas.height()).round(),
        );
        let rect = Rect::from_center_size(center, Vec2::new(NODE_W, node_h));
        let selected = state.selected_node.as_deref() == Some(node_id.as_str());
        let is_connect_src = state.connect_from.as_deref() == Some(node_id.as_str());

        let resp = ui.interact(
            rect,
            ui.make_persistent_id(("sketch_node", request_id, &node_id)),
            Sense::click_and_drag(),
        );
        let cursor = match state.tool {
            SketchTool::Move => {
                if resp.dragged() {
                    CursorIcon::Grabbing
                } else {
                    CursorIcon::Grab
                }
            }
            SketchTool::Connect | SketchTool::CrossOut | SketchTool::Sticky => {
                CursorIcon::PointingHand
            }
        };
        let resp = resp.on_hover_cursor(cursor);
        resp.widget_info(|| {
            WidgetInfo::selected(
                Role::Button,
                true,
                selected,
                format!(
                    "Node {}{}",
                    node_label,
                    if crossed { " (crossed out)" } else { "" }
                ),
            )
        });

        let painter = ui.painter_at(canvas);
        let fill = if crossed {
            p.surface2.gamma_multiply(0.6)
        } else if selected {
            p.surface_selected
        } else {
            p.surface2
        };
        let node_p = p.in_row_on(selected && !crossed, p.surface_selected);
        let hot = resp.hovered() || resp.has_focus();
        let border_col = if is_connect_src {
            p.status_warning
        } else if crossed {
            p.status_danger
        } else if selected {
            p.accent
        } else if hot {
            p.accent.gamma_multiply(0.75)
        } else {
            p.border_accent
        };

        painter.rect_filled(rect, node_r, fill);
        if !selected && !crossed {
            paint_hover(ui, p, resp.id, rect, node_r, hot);
        }
        painter.rect_stroke(
            rect,
            node_r,
            Stroke::new(if selected || is_connect_src { 2.0 } else { 1.0 }, border_col),
            StrokeKind::Inside,
        );
        let label_color = if crossed { p.foreground_muted } else { node_p.foreground };
        let label_font = ui_font(Weight::Medium, 12.0);
        let label_max_w = (rect.width() - 12.0).max(20.0);
        let label_galley = painter.layout_no_wrap(node_label.clone(), label_font.clone(), label_color);
        if label_galley.size().x <= label_max_w {
            painter.galley(
                Pos2::new(
                    rect.center().x - label_galley.size().x * 0.5,
                    rect.center().y - label_galley.size().y * 0.5,
                ),
                label_galley,
                label_color,
            );
        } else {
            paint_truncated_text(
                &painter,
                rect.left() + 6.0,
                rect.center().y,
                label_max_w,
                &node_label,
                label_font,
                label_color,
            );
        }
        if crossed {
            painter.line_segment([rect.left_top() + Vec2::splat(6.0), rect.right_bottom() - Vec2::splat(6.0)], Stroke::new(1.5, p.status_danger));
            painter.line_segment([rect.left_bottom() + Vec2::new(6.0, -6.0), rect.right_top() + Vec2::new(-6.0, 6.0)], Stroke::new(1.5, p.status_danger));
        }

        // Attached sticky note badge (placed above node, or below if too close to top edge)
        if !sticky.trim().is_empty() {
            let note_galley = painter.layout(sticky.clone(), ui_font(Weight::Medium, 10.5), p.foreground, 160.0);
            let note_size = note_galley.size() + Vec2::new(10.0, 5.0);
            let safe = canvas.shrink(4.0);
            let note_x = rect
                .left()
                .clamp(safe.left(), (safe.right() - note_size.x).max(safe.left()));
            let above_y = rect.top() - note_size.y - 6.0;
            let note_y = if above_y >= safe.top() {
                above_y
            } else {
                (rect.bottom() + 6.0).min((safe.bottom() - note_size.y).max(safe.top()))
            };
            let note_rect = Rect::from_min_size(Pos2::new(note_x, note_y), note_size);
            painter.rect_filled(note_rect, note_r, p.status_warning.gamma_multiply(0.24));
            painter.rect_stroke(note_rect, note_r, Stroke::new(1.0, p.status_warning), StrokeKind::Inside);
            painter.galley(note_rect.min + Vec2::new(5.0, 2.5), note_galley, p.foreground);
        }

        paint_focus_ring(ui, p, rect, &resp);

        if resp.drag_started() && state.tool == SketchTool::Move {
            drag_started = true;
            state.selected_node = Some(node_id.clone());
        }
        if resp.dragged() && state.tool == SketchTool::Move {
            let delta = resp.drag_delta();
            state.nodes[idx].x = (state.nodes[idx].x + delta.x / canvas.width().max(1.0)).clamp(0.08, 0.92);
            state.nodes[idx].y = (state.nodes[idx].y + delta.y / canvas.height().max(1.0)).clamp(0.10, 0.90);
            action = WidgetAction::Changed;
            ui.ctx().request_repaint();
        }
        if resp.clicked() {
            state.selected_node = Some(node_id.clone());
            match state.tool {
                SketchTool::Connect => clicked_for_connect = Some(node_id.clone()),
                SketchTool::CrossOut => toggle_cross = Some(node_id.clone()),
                SketchTool::Sticky => focus_sticky_for = Some(node_id.clone()),
                SketchTool::Move => resp.request_focus(),
            }
        }
        if resp.has_focus() {
            let step = if ui.input(|i| i.modifiers.shift) { 0.01 } else { 0.03 };
            let mut dx = 0.0;
            let mut dy = 0.0;
            if ui.input(|i| i.key_pressed(Key::ArrowLeft)) { dx -= step; }
            if ui.input(|i| i.key_pressed(Key::ArrowRight)) { dx += step; }
            if ui.input(|i| i.key_pressed(Key::ArrowUp)) { dy -= step; }
            if ui.input(|i| i.key_pressed(Key::ArrowDown)) { dy += step; }
            if dx != 0.0 || dy != 0.0 {
                kbd_move = Some((idx, dx, dy));
            }
        }
    }

    if drag_started {
        state.push_undo();
    }
    if let Some((idx, dx, dy)) = kbd_move
        && idx < state.nodes.len()
    {
        state.push_undo();
        state.nodes[idx].x = (state.nodes[idx].x + dx).clamp(0.08, 0.92);
        state.nodes[idx].y = (state.nodes[idx].y + dy).clamp(0.10, 0.90);
        action = WidgetAction::Changed;
    }
    if let Some(target_id) = clicked_for_connect {
        if let Some(from_id) = state.connect_from.take() {
            if state.connect_nodes(&from_id, &target_id) {
                action = WidgetAction::Changed;
            }
        } else {
            state.connect_from = Some(target_id);
        }
    }
    if let Some(cross_id) = toggle_cross {
        state.toggle_cross_out(&cross_id);
        action = WidgetAction::Changed;
    }

    // Selected node inspector (rename label + sticky note + toggle cross-out)
    let mut toggle_cross_from_inspector = false;
    if let Some(sel_id) = state.selected_node.clone()
        && let Some(node) = state.nodes.iter_mut().find(|n| n.id == sel_id)
    {
        ui.add_space(8.0);
        let avail_w = ui.available_width();
        let label_w = avail_w.min(140.0);
        let sticky_w = avail_w.min(190.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
            ui.label(
                egui::RichText::new("Node:")
                    .font(ui_font(Weight::Medium, 12.0))
                    .color(p.foreground_muted),
            );
            if text_field(
                ui,
                p,
                ("sketch_node_label", request_id, &sel_id),
                &mut node.label,
                "Node label",
                label_w,
                FieldStyle::default(),
            )
            .changed()
            {
                action = WidgetAction::Changed;
            }
            ui.label(
                egui::RichText::new("Sticky note:")
                    .font(ui_font(Weight::Medium, 12.0))
                    .color(p.foreground_muted),
            );
            let sticky_resp = text_field(
                ui,
                p,
                ("sketch_node_sticky", request_id, &sel_id),
                &mut node.sticky_note,
                "Attach a sticky note…",
                sticky_w,
                FieldStyle::default(),
            );
            if focus_sticky_for.as_deref() == Some(sel_id.as_str()) {
                sticky_resp.request_focus();
            }
            if sticky_resp.changed() {
                action = WidgetAction::Changed;
            }
            let cross_label = if node.crossed_out { "Restore" } else { "Cross out" };
            if TextButton::new(ButtonKind::Ghost, cross_label)
                .icon(if node.crossed_out { Icon::RotateCcw } else { Icon::X })
                .show(ui, p)
                .clicked()
            {
                toggle_cross_from_inspector = true;
            }
        });
        if toggle_cross_from_inspector {
            state.toggle_cross_out(&sel_id);
            action = WidgetAction::Changed;
        }
    }

    ui.add_space(10.0);
    let counts = format!(
        "{} · {}",
        plural(state.nodes.len(), "node"),
        plural(state.edges.len(), "wire")
    );
    if ui.available_width() >= 320.0 {
        ui.horizontal(|ui| {
            badge(ui, p, Tone::Neutral, &counts);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if TextButton::new(ButtonKind::Primary, "Send sketch")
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
    } else {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
            badge(ui, p, Tone::Neutral, &counts);
            if TextButton::new(ButtonKind::Ghost, "Cancel").show(ui, p).clicked() {
                action = WidgetAction::Cancel;
            }
            if TextButton::new(ButtonKind::Primary, "Send sketch")
                .icon(Icon::Check)
                .show(ui, p)
                .clicked()
            {
                action = WidgetAction::Submit(state.to_response_json());
            }
        });
    }

    action
}
