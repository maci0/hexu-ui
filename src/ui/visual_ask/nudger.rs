use super::card_radius;
use super::model::{NudgerState, WidgetAction, parse_hex_color};
use crate::icons::Icon;
use crate::theme::{Palette, ui_font, ui_mono, ui_row};
use crate::ui::widgets::{ButtonKind, TextButton, paint_focus_ring, paint_hover, tooltip};
use egui::{
    Align2, CornerRadius, CursorIcon, Key, Pos2, Rect, Role, Sense, Stroke, StrokeKind, Ui, Vec2,
    WidgetInfo,
};
use fastframe_fonts::Weight;

pub fn show(
    ui: &mut Ui,
    p: &Palette,
    state: &mut NudgerState,
    request_id: &str,
) -> WidgetAction {
    let mut action = WidgetAction::None;
    let total_w = ui.available_width().max(200.0);
    let split = total_w >= 540.0;
    let stage_r = card_radius(p, 10);
    let pill_r = card_radius(p, 12);

    let render_preview = |ui: &mut Ui, state: &mut NudgerState, width: f32, action: &mut WidgetAction| {
        let preview_h = 280.0;
        let (stage, stage_resp) = ui.allocate_exact_size(Vec2::new(width.floor(), preview_h), Sense::hover());
        stage_resp.widget_info(|| WidgetInfo::labeled(Role::Image, true, "Interactive layout preview canvas"));
        let painter = ui.painter_at(stage);
        painter.rect_filled(stage, stage_r, p.surface1);
        painter.rect_stroke(stage, stage_r, Stroke::new(1.0, p.border), StrokeKind::Inside);

        // Subtle alignment grid lines
        let step = 20.0;
        let grid_col = p.border.gamma_multiply(0.35);
        let mut gx = stage.left() + step;
        while gx < stage.right() {
            painter.line_segment([Pos2::new(gx, stage.top()), Pos2::new(gx, stage.bottom())], Stroke::new(1.0, grid_col));
            gx += step;
        }
        let mut gy = stage.top() + step;
        while gy < stage.bottom() {
            painter.line_segment([Pos2::new(stage.left(), gy), Pos2::new(stage.right(), gy)], Stroke::new(1.0, grid_col));
            gy += step;
        }

        let max_card_w = (stage.width() - 28.0).max(96.0);
        let card_w = state.token_value("width", 260.0).min(max_card_w).max(96.0);
        let padding = state.token_value("padding", 16.0).clamp(4.0, 44.0);
        let radius = state.token_value("cornerRadius", 12.0).clamp(0.0, 32.0);
        let gap = state.token_value("gap", 10.0).clamp(2.0, 28.0);
        let font_size = state.token_value("fontSize", 14.0).clamp(10.0, 22.0);
        let accent = parse_hex_color(&state.accent_hex).unwrap_or(p.accent);

        let card_h = (padding * 2.0 + font_size * 3.8 + gap * 2.0 + 30.0).clamp(110.0, stage.height() - 48.0);
        let card_rect = Rect::from_center_size(stage.center(), Vec2::new(card_w.round(), card_h.round()));

        // Card shell
        let cr = CornerRadius::same(radius.round() as u8);
        painter.rect_filled(card_rect, cr, p.surface2);
        painter.rect_stroke(card_rect, cr, Stroke::new(1.5, accent), StrokeKind::Inside);

        // Padding guide overlay (subtle dashed-like tint border)
        let inner = card_rect.shrink(padding);
        if inner.width() > 16.0 && inner.height() > 16.0 {
            painter.rect_stroke(
                inner,
                CornerRadius::same(4),
                Stroke::new(1.0, accent.gamma_multiply(0.45)),
                StrokeKind::Inside,
            );
            let inner_painter = ui.painter_at(inner);
            // Preview header + body + accent button
            let mut y = inner.top();
            inner_painter.text(
                Pos2::new(inner.left(), y),
                Align2::LEFT_TOP,
                &state.preview_title,
                ui_font(Weight::SemiBold, font_size),
                p.foreground,
            );
            y += font_size * 1.35 + gap;
            let body_galley = inner_painter.layout(
                state.preview_body.clone(),
                ui_font(Weight::Regular, (font_size - 2.0).max(10.5)),
                p.foreground_muted,
                inner.width().max(40.0),
            );
            let body_h = body_galley.size().y;
            inner_painter.galley(Pos2::new(inner.left(), y), body_galley, p.foreground_muted);
            y += body_h + gap;
            let pill_h = (inner.bottom() - y).clamp(18.0, 28.0);
            if y + 16.0 <= inner.bottom() + 2.0 {
                let pill = Rect::from_min_size(Pos2::new(inner.left(), y), Vec2::new(inner.width().min(116.0), pill_h));
                inner_painter.rect_filled(pill, CornerRadius::same((radius * 0.5).round() as u8), accent);
                inner_painter.text(
                    pill.center(),
                    Align2::CENTER_CENTER,
                    "Confirm",
                    ui_font(Weight::Medium, 11.5),
                    p.on_accent(accent),
                );
            }
        }

        // Dimension guide line along top of card
        let guide_y = (card_rect.top() - 14.0).max(stage.top() + 8.0);
        painter.line_segment(
            [Pos2::new(card_rect.left(), guide_y), Pos2::new(card_rect.right(), guide_y)],
            Stroke::new(1.0, p.foreground_muted),
        );
        let pct = (card_w / stage.width().max(1.0) * 100.0).round();
        let guide_text = if stage.width() < 235.0 {
            format!("{:.0}px · p{:.0} · r{:.0}", card_w, padding, radius)
        } else {
            format!("{:.0}px ({:.0}%) · pad {:.0}px · r {:.0}px", card_w, pct, padding, radius)
        };
        painter.text(
            Pos2::new(card_rect.center().x, guide_y - 2.0),
            Align2::CENTER_BOTTOM,
            guide_text,
            ui_mono(10.5),
            p.foreground_muted,
        );

        let has_width = state.tokens.iter().any(|t| t.key == "width");
        let has_padding = state.tokens.iter().any(|t| t.key == "padding");
        let has_radius = state.tokens.iter().any(|t| t.key == "cornerRadius");

        // Draggable right-edge width handle (only when width token is configured)
        if has_width {
            let width_handle_rect = Rect::from_center_size(
                Pos2::new(card_rect.right(), card_rect.center().y),
                Vec2::new(16.0, 44.0),
            );
            let width_id = ui.make_persistent_id(("nudger_width_handle", request_id));
            let width_resp = ui
                .interact(width_handle_rect, width_id, Sense::click_and_drag())
                .on_hover_cursor(CursorIcon::ResizeHorizontal);
            width_resp.widget_info(|| WidgetInfo::slider(true, f64::from(card_w), "Card width drag handle"));
            let w_hot = width_resp.hovered() || width_resp.dragged() || width_resp.has_focus();
            painter.rect_filled(
                Rect::from_center_size(width_handle_rect.center(), Vec2::new(6.0, 28.0)),
                CornerRadius::same(3),
                if w_hot { accent } else { p.foreground_muted },
            );
            paint_focus_ring(ui, p, width_handle_rect, &width_resp);
            let width_resp = tooltip(width_resp, p, "Drag or use Left/Right arrows to adjust card width", None);
            if width_resp.clicked() || width_resp.drag_started() {
                width_resp.request_focus();
            }
            if width_resp.dragged() {
                let delta = width_resp.drag_delta().x * 2.0;
                let current = state.token_value("width", 260.0);
                if state.set_token_value("width", current + delta) {
                    *action = WidgetAction::Changed;
                }
                ui.ctx().request_repaint();
            }
            if width_resp.has_focus() {
                let step = if ui.input(|i| i.key_pressed(Key::ArrowRight)) {
                    4.0
                } else if ui.input(|i| i.key_pressed(Key::ArrowLeft)) {
                    -4.0
                } else {
                    0.0
                };
                if step != 0.0 && state.set_token_value("width", card_w + step) {
                    *action = WidgetAction::Changed;
                }
            }
        }

        // Draggable top-left padding handle (only when padding token is configured)
        if has_padding {
            let pad_handle_center = Pos2::new(card_rect.left() + padding, card_rect.top() + padding);
            let pad_handle_rect = Rect::from_center_size(pad_handle_center, Vec2::splat(16.0));
            let pad_id = ui.make_persistent_id(("nudger_pad_handle", request_id));
            let pad_resp = ui
                .interact(pad_handle_rect, pad_id, Sense::click_and_drag())
                .on_hover_cursor(CursorIcon::ResizeNwSe);
            pad_resp.widget_info(|| WidgetInfo::slider(true, f64::from(padding), "Inner padding drag handle"));
            let p_hot = pad_resp.hovered() || pad_resp.dragged() || pad_resp.has_focus();
            painter.circle_filled(pad_handle_center, 5.0, if p_hot { accent } else { p.surface0 });
            painter.circle_stroke(pad_handle_center, 5.0, Stroke::new(1.5, accent));
            paint_focus_ring(ui, p, pad_handle_rect, &pad_resp);
            let pad_resp = tooltip(pad_resp, p, "Drag or use arrow keys to adjust inner padding", None);
            if pad_resp.clicked() || pad_resp.drag_started() {
                pad_resp.request_focus();
            }
            if pad_resp.dragged() {
                let delta = (pad_resp.drag_delta().x + pad_resp.drag_delta().y) * 0.5;
                if state.set_token_value("padding", padding + delta) {
                    *action = WidgetAction::Changed;
                }
                ui.ctx().request_repaint();
            }
            if pad_resp.has_focus() {
                let step = if ui.input(|i| i.key_pressed(Key::ArrowRight) || i.key_pressed(Key::ArrowDown)) {
                    2.0
                } else if ui.input(|i| i.key_pressed(Key::ArrowLeft) || i.key_pressed(Key::ArrowUp)) {
                    -2.0
                } else {
                    0.0
                };
                if step != 0.0 && state.set_token_value("padding", padding + step) {
                    *action = WidgetAction::Changed;
                }
            }
        }

        // Draggable top-right corner radius handle (only when cornerRadius token is configured)
        if has_radius {
            let rad_center = Pos2::new(card_rect.right() - radius.max(6.0), card_rect.top() + 8.0);
            let rad_rect = Rect::from_center_size(rad_center, Vec2::splat(16.0));
            let rad_id = ui.make_persistent_id(("nudger_radius_handle", request_id));
            let rad_resp = ui
                .interact(rad_rect, rad_id, Sense::click_and_drag())
                .on_hover_cursor(CursorIcon::ResizeHorizontal);
            rad_resp.widget_info(|| WidgetInfo::slider(true, f64::from(radius), "Corner radius drag handle"));
            let r_hot = rad_resp.hovered() || rad_resp.dragged() || rad_resp.has_focus();
            painter.rect_filled(
                Rect::from_center_size(rad_center, Vec2::splat(8.0)),
                CornerRadius::same(2),
                if r_hot { accent } else { p.foreground_muted },
            );
            paint_focus_ring(ui, p, rad_rect, &rad_resp);
            let rad_resp = tooltip(rad_resp, p, "Drag or use Left/Right arrows to adjust corner radius", None);
            if rad_resp.clicked() || rad_resp.drag_started() {
                rad_resp.request_focus();
            }
            if rad_resp.dragged() {
                let delta = -rad_resp.drag_delta().x;
                if state.set_token_value("cornerRadius", radius + delta) {
                    *action = WidgetAction::Changed;
                }
                ui.ctx().request_repaint();
            }
            if rad_resp.has_focus() {
                let step = if ui.input(|i| i.key_pressed(Key::ArrowLeft)) {
                    2.0
                } else if ui.input(|i| i.key_pressed(Key::ArrowRight)) {
                    -2.0
                } else {
                    0.0
                };
                if step != 0.0 && state.set_token_value("cornerRadius", radius + step) {
                    *action = WidgetAction::Changed;
                }
            }
        }
    };

    let render_controls = |ui: &mut Ui, state: &mut NudgerState, action: &mut WidgetAction| {
        if state.tokens.is_empty() {
            ui.label(
                egui::RichText::new("No layout tokens configured.")
                    .font(ui_font(Weight::Regular, 12.5))
                    .color(p.foreground_muted),
            );
        }
        for token in &mut state.tokens {
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new(&token.label)
                        .font(ui_font(Weight::Medium, 12.5))
                        .color(p.foreground),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let formatted = if (token.value - token.value.round()).abs() < 0.01 {
                        format!("{:.0}{}", token.value, token.unit)
                    } else {
                        format!("{:.1}{}", token.value, token.unit)
                    };
                    ui.label(
                        egui::RichText::new(formatted)
                            .font(ui_mono(11.5))
                            .color(p.foreground_muted),
                    );
                });
            });
            let slider = egui::Slider::new(&mut token.value, token.min..=token.max)
                .step_by(f64::from(token.step))
                .show_value(false);
            let resp = ui.add_sized([ui.available_width().max(120.0), ui_row(20.0)], slider);
            resp.widget_info(|| WidgetInfo::slider(true, f64::from(token.value), &token.label));
            if resp.changed() {
                *action = WidgetAction::Changed;
            }
            ui.add_space(4.0);
        }

        // Accent tint swatch pills
        ui.add_space(4.0);
        ui.label(
            egui::RichText::new("Accent tint")
                .font(ui_font(Weight::Medium, 12.5))
                .color(p.foreground),
        );
        ui.add_space(4.0);
        let pill_h = ui_row(24.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
            for (name, hex) in &state.accent_swatches {
                let selected = state.accent_hex.eq_ignore_ascii_case(hex);
                let row_p = p.in_row_on(selected, p.surface_selected);
                let swatch_color = parse_hex_color(hex).unwrap_or(p.accent);
                let galley = ui.painter().layout_no_wrap(
                    name.clone(),
                    ui_font(Weight::Medium, 11.5),
                    row_p.foreground,
                );
                let pill_w = (galley.size().x + 30.0).ceil().max(68.0);
                let (rect, resp) = ui.allocate_exact_size(Vec2::new(pill_w, pill_h), Sense::click());
                let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
                resp.widget_info(|| WidgetInfo::selected(Role::Button, true, selected, format!("Accent {name}")));
                if selected {
                    ui.painter().rect_filled(rect, pill_r, p.surface_selected);
                    ui.painter().rect_stroke(rect, pill_r, Stroke::new(1.5, swatch_color), StrokeKind::Inside);
                } else {
                    paint_hover(ui, p, resp.id, rect, pill_r, resp.hovered() || resp.has_focus());
                    ui.painter().rect_stroke(rect, pill_r, Stroke::new(1.0, p.border), StrokeKind::Inside);
                }
                ui.painter().circle_filled(Pos2::new(rect.left() + 12.0, rect.center().y), 5.0, swatch_color);
                ui.painter().galley(
                    Pos2::new(rect.left() + 22.0, rect.center().y - galley.size().y * 0.5),
                    galley,
                    row_p.foreground,
                );
                paint_focus_ring(ui, p, rect, &resp);
                if resp.clicked() {
                    state.accent_hex = hex.clone();
                    *action = WidgetAction::Changed;
                }
            }
        });
    };

    if split {
        let gap = 12.0;
        let left_w = (total_w * 0.56).floor();
        let right_w = (total_w - left_w - gap).max(180.0);
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            ui.vertical(|ui| {
                ui.set_width(left_w);
                render_preview(ui, state, left_w, &mut action);
            });
            ui.vertical(|ui| {
                ui.set_width(right_w);
                render_controls(ui, state, &mut action);
            });
        });
    } else {
        render_preview(ui, state, total_w, &mut action);
        ui.add_space(10.0);
        render_controls(ui, state, &mut action);
    }

    let is_modified = !state.accent_hex.eq_ignore_ascii_case(&state.default_accent_hex)
        || state
            .tokens
            .iter()
            .any(|t| (t.value - t.default_value).abs() > 0.01);

    ui.add_space(10.0);
    if ui.available_width() >= 300.0 {
        ui.horizontal(|ui| {
            if tooltip(
                TextButton::new(ButtonKind::Ghost, "Reset")
                    .icon(Icon::RotateCcw)
                    .enabled(is_modified)
                    .show(ui, p),
                p,
                "Reset layout tokens to defaults",
                None,
            )
            .clicked()
            {
                state.reset();
                action = WidgetAction::Changed;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if TextButton::new(ButtonKind::Primary, "Apply")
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
            if tooltip(
                TextButton::new(ButtonKind::Ghost, "Reset")
                    .icon(Icon::RotateCcw)
                    .enabled(is_modified)
                    .show(ui, p),
                p,
                "Reset layout tokens to defaults",
                None,
            )
            .clicked()
            {
                state.reset();
                action = WidgetAction::Changed;
            }
            if TextButton::new(ButtonKind::Ghost, "Cancel").show(ui, p).clicked() {
                action = WidgetAction::Cancel;
            }
            if TextButton::new(ButtonKind::Primary, "Apply")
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
