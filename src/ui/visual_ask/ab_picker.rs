use super::{annotator, card_radius};
use super::model::{AbPickerMode, AbPickerState, AbVariant, WidgetAction, parse_hex_color};
use crate::icons::Icon;
use crate::theme::{Palette, ui_font, ui_mono, ui_row};
use crate::ui::widgets::{
    ButtonKind, FieldStyle, TextButton, Tone, badge, paint_focus_ring, paint_hover, paint_icon,
    paint_truncated_text, text_field, tool_chip, tooltip,
};
use egui::{
    CursorIcon, Key, Pos2, Rect, Role, Sense, Stroke, StrokeKind, Ui, Vec2, WidgetInfo,
};
use fastframe_fonts::Weight;

fn paint_variant_mockup(painter: &egui::Painter, p: &Palette, rect: Rect, variant: &AbVariant, zoom: f32) {
    let accent = parse_hex_color(&variant.accent_hex).unwrap_or(p.accent);
    let outer_r = card_radius(p, 8);
    let header_r = card_radius(p, 6);
    painter.rect_filled(rect, outer_r, p.surface1);

    let pad = (14.0 * zoom).clamp(8.0, 26.0);
    // Reserve top strip clearance so corner badges (Before/After, Selected, Star) never overlap the header.
    let inner = Rect::from_min_max(
        Pos2::new(rect.left() + pad, rect.top() + pad.max(34.0)),
        Pos2::new(rect.right() - pad, rect.bottom() - pad),
    );
    if inner.width() < 24.0 || inner.height() < 24.0 {
        return;
    }

    // Top badge + title
    let header_h = (28.0 * zoom).clamp(20.0, 42.0);
    let header = Rect::from_min_size(inner.min, Vec2::new(inner.width(), header_h));
    painter.rect_filled(header, header_r, accent.gamma_multiply(0.18));
    painter.rect_stroke(header, header_r, Stroke::new(1.0, accent), StrokeKind::Inside);
    paint_truncated_text(
        painter,
        header.left() + 10.0,
        header.center().y,
        (header.width() - 20.0).max(16.0),
        &variant.label,
        ui_font(Weight::SemiBold, (12.5 * zoom).clamp(10.0, 18.0)),
        p.foreground,
    );

    // Simulated rows reflecting visual style difference between variants
    let row_h = (24.0 * zoom).clamp(16.0, 38.0);
    let row_gap = (6.0 * zoom).clamp(4.0, 12.0);
    let mut y = header.bottom() + row_gap * 1.5;
    for row in 0..4 {
        if y + row_h > inner.bottom() - 22.0 {
            break;
        }
        let row_rect = Rect::from_min_size(Pos2::new(inner.left(), y), Vec2::new(inner.width(), row_h));
        let is_pill = variant.id.contains('b');
        let cr = card_radius(p, if is_pill { (row_h * 0.45).round() as u8 } else { 5 });
        let fill = if row == 0 { accent.gamma_multiply(0.14) } else { p.surface2 };
        painter.rect_filled(row_rect, cr, fill);
        painter.rect_stroke(row_rect, cr, Stroke::new(1.0, if row == 0 { accent } else { p.border }), StrokeKind::Inside);
        painter.circle_filled(
            Pos2::new(row_rect.left() + 12.0, row_rect.center().y),
            4.0,
            if row == 0 { accent } else { p.foreground_extra_muted },
        );
        let label = variant
            .metrics
            .get(row)
            .map(String::as_str)
            .unwrap_or(if row == 0 { "Active thread" } else { "Workspace item" });
        paint_truncated_text(
            painter,
            row_rect.left() + 24.0,
            row_rect.center().y,
            (row_rect.width() - 32.0).max(16.0),
            label,
            ui_font(Weight::Regular, (11.5 * zoom).clamp(9.5, 16.0)),
            p.foreground,
        );
        y += row_h + row_gap;
    }

    // Bottom summary strip (wrapped to inner width so it never clips awkwardly)
    if y + 12.0 <= inner.bottom() {
        let summary_galley = painter.layout(
            variant.summary.clone(),
            ui_font(Weight::Regular, 11.0),
            p.foreground_muted,
            inner.width(),
        );
        let summary_y = (inner.bottom() - summary_galley.size().y).max(y + 2.0);
        painter.galley(Pos2::new(inner.left(), summary_y), summary_galley, p.foreground_muted);
    }
}

pub fn show(
    ui: &mut Ui,
    p: &Palette,
    state: &mut AbPickerState,
    request_id: &str,
) -> WidgetAction {
    // Inline handoff to Widget #1 (Annotator)
    if let Some(mut ann) = state.annotating.take() {
        let mut keep_open = true;
        let mut result_action = WidgetAction::None;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 4.0);
            badge(ui, p, Tone::Accent, "Annotate handoff");
            ui.add(
                egui::Label::new(
                    egui::RichText::new("Mark up the selected variant, then return to A/B picker.")
                        .font(ui_font(Weight::Regular, 12.0))
                        .color(p.foreground_muted),
                )
                .wrap(),
            );
        });
        ui.add_space(6.0);
        match annotator::show(ui, p, &mut ann, &format!("{request_id}_handoff"), "Attach annotations") {
            WidgetAction::Submit(json) => {
                state.annotations = Some(json);
                keep_open = false;
                result_action = WidgetAction::Changed;
            }
            WidgetAction::Cancel => {
                keep_open = false;
            }
            WidgetAction::Changed => {
                result_action = WidgetAction::Changed;
            }
            WidgetAction::None => {}
        }
        if keep_open {
            state.annotating = Some(ann);
        }
        return result_action;
    }

    let outer_r = card_radius(p, 8);
    let pill_r = card_radius(p, 10);
    if state.variants.is_empty() {
        egui::Frame::new()
            .fill(p.surface1)
            .stroke(Stroke::new(1.0, p.border))
            .corner_radius(outer_r)
            .inner_margin(egui::Margin::same(16))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(
                    egui::RichText::new("No variants available to compare.")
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
    let avail_w = ui.available_width().max(200.0).floor();

    // Mode segmented bar + Zoom controls (avoid right_to_left inside horizontal_wrapped)
    let show_modes = |ui: &mut Ui, state: &mut AbPickerState, action: &mut WidgetAction| {
        for mode in AbPickerMode::ALL {
            let on = state.mode == mode;
            let resp = tool_chip(ui, p, None, mode.label(), on, mode.label());
            resp.widget_info(|| WidgetInfo::selected(Role::Button, true, on, mode.label()));
            if resp.clicked() {
                state.mode = mode;
                *action = WidgetAction::Changed;
            }
        }
    };
    let show_zoom = |ui: &mut Ui, state: &mut AbPickerState, action: &mut WidgetAction, rtl: bool| {
        let pct = format!("{:.0}%", state.zoom * 100.0);
        let zoom_out_btn = |ui: &mut Ui, state: &mut AbPickerState, action: &mut WidgetAction| {
            let resp = tooltip(
                TextButton::new(ButtonKind::Ghost, "−")
                    .enabled(state.zoom > 0.71)
                    .show(ui, p),
                p,
                "Zoom out",
                None,
            );
            if resp.clicked() {
                state.zoom = (state.zoom - 0.15).max(0.7);
                *action = WidgetAction::Changed;
            }
        };
        let reset_btn = |ui: &mut Ui, state: &mut AbPickerState, action: &mut WidgetAction| {
            let resp = tooltip(
                TextButton::new(ButtonKind::Ghost, &pct).show(ui, p),
                p,
                "Reset zoom to 100%",
                None,
            );
            if resp.clicked() && (state.zoom - 1.0).abs() > f32::EPSILON {
                state.zoom = 1.0;
                *action = WidgetAction::Changed;
            }
        };
        let zoom_in_btn = |ui: &mut Ui, state: &mut AbPickerState, action: &mut WidgetAction| {
            let resp = tooltip(
                TextButton::new(ButtonKind::Ghost, "+")
                    .enabled(state.zoom < 1.59)
                    .show(ui, p),
                p,
                "Zoom in",
                None,
            );
            if resp.clicked() {
                state.zoom = (state.zoom + 0.15).min(1.6);
                *action = WidgetAction::Changed;
            }
        };
        if rtl {
            zoom_in_btn(ui, state, action);
            reset_btn(ui, state, action);
            zoom_out_btn(ui, state, action);
        } else {
            zoom_out_btn(ui, state, action);
            reset_btn(ui, state, action);
            zoom_in_btn(ui, state, action);
        }
    };

    if avail_w >= 430.0 {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            show_modes(ui, state, &mut action);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                show_zoom(ui, state, &mut action, true);
            });
        });
    } else {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
            show_modes(ui, state, &mut action);
            show_zoom(ui, state, &mut action, false);
        });
    }

    ui.add_space(8.0);

    let stage_h = 250.0;

    match state.mode {
        AbPickerMode::Swipe | AbPickerMode::Unknown => {
            let first = state.variants.first().cloned();
            let second = state.variants.get(1).cloned().or_else(|| first.clone());
            if let (Some(a), Some(b)) = (first, second) {
                let id = ui.make_persistent_id(("ab_swipe", request_id));
                let (rect, _) = ui.allocate_exact_size(Vec2::new(avail_w, stage_h), Sense::hover());
                let resp = ui
                    .interact(rect, id, Sense::click_and_drag())
                    .on_hover_cursor(CursorIcon::ResizeHorizontal);
                resp.widget_info(|| {
                    WidgetInfo::slider(
                        true,
                        f64::from((state.split * 100.0).round()),
                        "Before and after swipe divider percentage",
                    )
                });

                if (resp.dragged() || resp.clicked())
                    && let Some(pos) = resp.interact_pointer_pos()
                {
                    resp.request_focus();
                    state.split = ((pos.x - rect.left()) / rect.width().max(1.0)).clamp(0.08, 0.92);
                    action = WidgetAction::Changed;
                    ui.ctx().request_repaint();
                }
                if resp.has_focus() {
                    let step = if ui.input(|i| i.modifiers.shift) { 0.01 } else { 0.05 };
                    if ui.input(|i| i.key_pressed(Key::ArrowLeft)) {
                        state.split = (state.split - step).clamp(0.08, 0.92);
                        action = WidgetAction::Changed;
                    }
                    if ui.input(|i| i.key_pressed(Key::ArrowRight)) {
                        state.split = (state.split + step).clamp(0.08, 0.92);
                        action = WidgetAction::Changed;
                    }
                }

                let split_x = (rect.left() + rect.width() * state.split).round();
                let left_clip = Rect::from_min_max(rect.min, Pos2::new(split_x, rect.bottom()));
                let right_clip = Rect::from_min_max(Pos2::new(split_x, rect.top()), rect.max);

                paint_variant_mockup(&ui.painter_at(left_clip), p, rect, &a, state.zoom);
                paint_variant_mockup(&ui.painter_at(right_clip), p, rect, &b, state.zoom);

                let painter = ui.painter_at(rect);
                painter.rect_stroke(
                    rect,
                    outer_r,
                    Stroke::new(1.0, if resp.has_focus() { p.border_focus } else { p.border }),
                    StrokeKind::Inside,
                );
                // Curtain divider line & draggable handle knob
                painter.line_segment(
                    [Pos2::new(split_x, rect.top()), Pos2::new(split_x, rect.bottom())],
                    Stroke::new(2.0, p.accent),
                );
                let knob = Pos2::new(split_x, rect.center().y);
                let knob_hot = resp.hovered() || resp.dragged() || resp.has_focus();
                if knob_hot {
                    painter.circle_filled(knob, 17.0, p.accent.gamma_multiply(0.18));
                }
                painter.circle_filled(knob, 13.0, p.surface0);
                painter.circle_stroke(knob, 13.0, Stroke::new(2.0, p.accent));
                paint_icon(ui, Icon::ArrowLeftRight, knob, 13.0, p.accent);

                // Before / After corner pills sized to their badge text and clamped to avoid overlap
                let max_pill_w = (rect.width() * 0.44).max(40.0);
                let pill_h = ui_row(20.0);
                let pill_font = ui_font(Weight::Medium, 11.0);

                let galley_a = painter.layout_no_wrap(a.badge.clone(), pill_font.clone(), p.foreground);
                let pill_a_w = (galley_a.size().x + 16.0).clamp(48.0, max_pill_w);
                let pill_a = Rect::from_min_size(rect.min + Vec2::new(8.0, 8.0), Vec2::new(pill_a_w, pill_h));
                painter.rect_filled(pill_a, pill_r, p.surface0.gamma_multiply(0.92));
                painter.rect_stroke(pill_a, pill_r, Stroke::new(1.0, p.border), StrokeKind::Inside);
                if galley_a.size().x <= pill_a_w - 12.0 {
                    painter.galley(
                        Pos2::new(pill_a.center().x - galley_a.size().x * 0.5, pill_a.center().y - galley_a.size().y * 0.5),
                        galley_a,
                        p.foreground,
                    );
                } else {
                    paint_truncated_text(&painter, pill_a.left() + 6.0, pill_a.center().y, pill_a_w - 12.0, &a.badge, pill_font.clone(), p.foreground);
                }

                let galley_b = painter.layout_no_wrap(b.badge.clone(), pill_font.clone(), p.foreground);
                let pill_b_w = (galley_b.size().x + 16.0).clamp(48.0, max_pill_w);
                let pill_b = Rect::from_min_size(Pos2::new(rect.right() - pill_b_w - 8.0, rect.top() + 8.0), Vec2::new(pill_b_w, pill_h));
                painter.rect_filled(pill_b, pill_r, p.surface0.gamma_multiply(0.92));
                painter.rect_stroke(pill_b, pill_r, Stroke::new(1.0, p.border), StrokeKind::Inside);
                if galley_b.size().x <= pill_b_w - 12.0 {
                    painter.galley(
                        Pos2::new(pill_b.center().x - galley_b.size().x * 0.5, pill_b.center().y - galley_b.size().y * 0.5),
                        galley_b,
                        p.foreground,
                    );
                } else {
                    paint_truncated_text(&painter, pill_b.left() + 6.0, pill_b.center().y, pill_b_w - 12.0, &b.badge, pill_font, p.foreground);
                }

                paint_focus_ring(ui, p, rect, &resp);
            }
        }
        AbPickerMode::SideBySide => {
            let gap = 10.0;
            let stacked = avail_w < 340.0;
            let card_w = if stacked {
                avail_w
            } else {
                ((avail_w - gap) * 0.5).floor().max(120.0)
            };
            let card_h = if stacked { 190.0 } else { stage_h };
            let render_side_card = |ui: &mut Ui, variant: &AbVariant, selected_id: &mut String, action: &mut WidgetAction| {
                let selected = *selected_id == variant.id;
                let (rect, resp) = ui.allocate_exact_size(Vec2::new(card_w, card_h), Sense::click());
                let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
                resp.widget_info(|| WidgetInfo::selected(Role::Button, true, selected, &variant.label));
                paint_variant_mockup(&ui.painter_at(rect), p, rect, variant, state.zoom);
                let hot = resp.hovered() || resp.has_focus();
                if !selected {
                    paint_hover(ui, p, resp.id, rect, outer_r, hot);
                }
                let stroke_col = if selected {
                    p.accent
                } else if hot {
                    p.border_accent
                } else {
                    p.border
                };
                ui.painter().rect_stroke(
                    rect,
                    outer_r,
                    Stroke::new(if selected { 2.0 } else { 1.0 }, stroke_col),
                    StrokeKind::Inside,
                );
                if selected {
                    let sel_galley = ui.painter().layout_no_wrap(
                        "Selected".to_owned(),
                        ui_font(Weight::SemiBold, 10.5),
                        p.accent_foreground,
                    );
                    let sel_w = (sel_galley.size().x + 14.0).max(58.0);
                    let sel_h = ui_row(20.0);
                    let sel_pill = Rect::from_min_size(
                        Pos2::new(rect.right() - sel_w - 8.0, rect.top() + 8.0),
                        Vec2::new(sel_w, sel_h),
                    );
                    ui.painter().rect_filled(sel_pill, pill_r, p.accent);
                    ui.painter().galley(
                        Pos2::new(
                            sel_pill.center().x - sel_galley.size().x * 0.5,
                            sel_pill.center().y - sel_galley.size().y * 0.5,
                        ),
                        sel_galley,
                        p.accent_foreground,
                    );
                }
                paint_focus_ring(ui, p, rect, &resp);
                if resp.clicked() {
                    *selected_id = variant.id.clone();
                    *action = WidgetAction::Changed;
                }
            };
            let pair: Vec<AbVariant> = state.variants.iter().take(2).cloned().collect();
            if stacked {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = gap;
                    for variant in &pair {
                        render_side_card(ui, variant, &mut state.selected_id, &mut action);
                    }
                });
            } else {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    for variant in &pair {
                        render_side_card(ui, variant, &mut state.selected_id, &mut action);
                    }
                });
            }
        }
        AbPickerMode::Variants => {
            let gap = 10.0;
            let max_cols = state.variants.len().clamp(1, 4);
            let cols = ((avail_w + gap) / (155.0 + gap))
                .floor()
                .clamp(1.0, max_cols as f32) as usize;
            let card_w = ((avail_w - gap * (cols as f32 - 1.0)) / cols as f32)
                .floor()
                .max(130.0);
            let star_side = ui_row(22.0).min(28.0);
            let star_r = card_radius(p, 6);
            let variants = state.variants.clone();
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(gap, gap);
                for variant in &variants {
                    let selected = state.selected_id == variant.id;
                    let starred = state.starred_id.as_deref() == Some(variant.id.as_str());
                    let (rect, resp) = ui.allocate_exact_size(Vec2::new(card_w, 180.0), Sense::click());
                    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
                    resp.widget_info(|| WidgetInfo::selected(Role::Button, true, selected, &variant.label));
                    paint_variant_mockup(&ui.painter_at(rect), p, rect, variant, (state.zoom * 0.85).clamp(0.65, 1.2));
                    let hot = resp.hovered() || resp.has_focus();
                    if !selected {
                        paint_hover(ui, p, resp.id, rect, outer_r, hot);
                    }
                    let stroke_col = if selected {
                        p.accent
                    } else if hot {
                        p.border_accent
                    } else {
                        p.border
                    };
                    ui.painter().rect_stroke(
                        rect,
                        outer_r,
                        Stroke::new(if selected { 2.0 } else { 1.0 }, stroke_col),
                        StrokeKind::Inside,
                    );
                    // Star button in top-right corner
                    let star_rect = Rect::from_min_size(
                        Pos2::new(rect.right() - star_side - 6.0, rect.top() + 6.0),
                        Vec2::splat(star_side),
                    );
                    let star_resp = ui
                        .interact(
                            star_rect,
                            ui.make_persistent_id(("ab_star", request_id, &variant.id)),
                            Sense::click(),
                        )
                        .on_hover_cursor(CursorIcon::PointingHand);
                    star_resp.widget_info(|| WidgetInfo::selected(Role::Button, true, starred, format!("Star {}", variant.label)));
                    paint_hover(
                        ui,
                        p,
                        star_resp.id,
                        star_rect,
                        star_r,
                        star_resp.hovered() || star_resp.has_focus(),
                    );
                    paint_icon(
                        ui,
                        Icon::Star,
                        star_rect.center(),
                        14.0,
                        if starred { p.status_warning } else { p.foreground_muted },
                    );
                    paint_focus_ring(ui, p, star_rect, &star_resp);
                    let star_resp = tooltip(
                        star_resp,
                        p,
                        if starred { "Unstar variant" } else { "Star variant" },
                        None,
                    );
                    paint_focus_ring(ui, p, rect, &resp);
                    if star_resp.clicked() {
                        state.starred_id = if starred { None } else { Some(variant.id.clone()) };
                        state.selected_id = variant.id.clone();
                        action = WidgetAction::Changed;
                    } else if resp.clicked() {
                        state.selected_id = variant.id.clone();
                        action = WidgetAction::Changed;
                    }
                }
            });
        }
    }

    // Optional note + annotations badge
    ui.add_space(8.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
        let reserve = if state.annotations.is_some() { 110.0 } else { 0.0 };
        let field_w = (avail_w - reserve).clamp(130.0, 420.0);
        if text_field(
            ui,
            p,
            ("ab_note", request_id),
            &mut state.note,
            "Optional feedback note…",
            field_w,
            FieldStyle::default(),
        )
        .changed()
        {
            action = WidgetAction::Changed;
        }
        if state.annotations.is_some() {
            badge(ui, p, Tone::Success, "Annotated");
        }
    });

    // Action row: Pick A, Pick B, Annotate..., Selected readout, Cancel, Approve
    ui.add_space(10.0);
    let id_a = state.variants.first().map(|v| v.id.clone());
    let id_b = state.variants.get(1).map(|v| v.id.clone());
    let selected_label = state
        .variants
        .iter()
        .find(|v| v.id == state.selected_id)
        .map(|v| v.label.clone())
        .unwrap_or_else(|| state.selected_id.clone());

    let show_quick_picks = |ui: &mut Ui, state: &mut AbPickerState, action: &mut WidgetAction| {
        if let Some(a) = &id_a {
            let mut btn = TextButton::new(ButtonKind::Secondary, "Pick A");
            if state.selected_id == *a {
                btn = btn.icon(Icon::Check);
            }
            if tooltip(btn.show(ui, p), p, "Select and approve variant A", None).clicked() {
                state.selected_id = a.clone();
                *action = WidgetAction::Submit(state.to_response_json());
            }
        }
        if let Some(b) = &id_b {
            let mut btn = TextButton::new(ButtonKind::Secondary, "Pick B");
            if state.selected_id == *b {
                btn = btn.icon(Icon::Check);
            }
            if tooltip(btn.show(ui, p), p, "Select and approve variant B", None).clicked() {
                state.selected_id = b.clone();
                *action = WidgetAction::Submit(state.to_response_json());
            }
        }
        if tooltip(
            TextButton::new(ButtonKind::Secondary, "Annotate…")
                .icon(Icon::Pencil)
                .show(ui, p),
            p,
            "Mark up the selected variant",
            None,
        )
        .clicked()
        {
            state.start_annotating();
            *action = WidgetAction::Changed;
        }
    };

    if avail_w >= 540.0 {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            show_quick_picks(ui, state, &mut action);
            ui.add(
                egui::Label::new(
                    egui::RichText::new(format!("Selected: {selected_label}"))
                        .font(ui_mono(11.0))
                        .color(p.foreground_muted),
                )
                .truncate(),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if TextButton::new(ButtonKind::Primary, "Approve")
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
            show_quick_picks(ui, state, &mut action);
            ui.add(
                egui::Label::new(
                    egui::RichText::new(format!("Selected: {selected_label}"))
                        .font(ui_mono(11.0))
                        .color(p.foreground_muted),
                )
                .wrap(),
            );
            if TextButton::new(ButtonKind::Ghost, "Cancel").show(ui, p).clicked() {
                action = WidgetAction::Cancel;
            }
            if TextButton::new(ButtonKind::Primary, "Approve")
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
