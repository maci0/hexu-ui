use super::card_radius;
use super::model::{EASING_PRESETS, MotionCurveState, WidgetAction};
use crate::icons::Icon;
use crate::motion;
use crate::theme::{Palette, ui_font, ui_mono, ui_row};
use crate::ui::widgets::{
    ButtonKind, TextButton, Tone, badge, paint_focus_ring, paint_truncated_text, tool_chip, tooltip,
};
use egui::{
    Align2, CornerRadius, CursorIcon, Key, Modifiers, Pos2, Rect, Role, Sense, Stroke, StrokeKind,
    Ui, Vec2, WidgetInfo,
};
use fastframe_fonts::Weight;

pub fn show(
    ui: &mut Ui,
    p: &Palette,
    state: &mut MotionCurveState,
    request_id: &str,
) -> WidgetAction {
    let mut action = WidgetAction::None;
    let motion_on = motion::is_on();
    let now_secs = ui.input(|i| i.time);
    let t = state.progress(now_secs, motion_on);
    let eased = state.evaluate(t);

    // Space toggles Play/Pause when motion is enabled and no control holds keyboard focus.
    if motion_on
        && !ui.ctx().egui_wants_keyboard_input()
        && ui.memory(|m| m.focused().is_none())
        && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Space))
    {
        state.playing = !state.playing;
        if state.playing {
            state.last_frame_time = None;
        }
        ui.ctx().request_repaint();
    }

    // Repaint ONLY while actively looping AND Settings -> Motion is on
    if motion_on && state.playing {
        ui.ctx().request_repaint();
    }

    let total_w = ui.available_width().max(200.0);
    let split = total_w >= 540.0;
    let card_r = card_radius(p, 10);
    let puck_r = card_radius(p, 8);

    let render_curve = |ui: &mut Ui, state: &mut MotionCurveState, width: f32, action: &mut WidgetAction| {
        let graph_h = 260.0;
        let (outer, graph_resp) = ui.allocate_exact_size(Vec2::new(width.floor(), graph_h), Sense::hover());
        graph_resp.widget_info(|| {
            WidgetInfo::labeled(
                Role::Image,
                true,
                format!(
                    "Cubic bezier curve ({:.2}, {:.2}, {:.2}, {:.2}), {} ms",
                    state.bezier[0], state.bezier[1], state.bezier[2], state.bezier[3], state.duration_ms
                ),
            )
        });
        let painter = ui.painter_at(outer);
        painter.rect_filled(outer, card_r, p.surface1);
        painter.rect_stroke(outer, card_r, Stroke::new(1.0, p.border), StrokeKind::Inside);

        // Inner plot box leaving vertical margin for spring overshoot (-0.4..=1.4)
        let plot = Rect::from_min_max(
            Pos2::new(outer.left() + 28.0, outer.top() + 44.0),
            Pos2::new(outer.right() - 28.0, outer.bottom() - 44.0),
        );
        let to_screen = |nx: f32, ny: f32| -> Pos2 {
            Pos2::new(
                plot.left() + nx * plot.width(),
                plot.bottom() - ny * plot.height(),
            )
        };
        let from_screen = |pos: Pos2| -> (f32, f32) {
            let nx = ((pos.x - plot.left()) / plot.width().max(1.0)).clamp(0.0, 1.0);
            let ny = ((plot.bottom() - pos.y) / plot.height().max(1.0)).clamp(-0.45, 1.45);
            (nx, ny)
        };

        // Unit box & diagonal reference line
        painter.rect_stroke(plot, CornerRadius::ZERO, Stroke::new(1.0, p.border_accent), StrokeKind::Inside);
        painter.line_segment([to_screen(0.0, 0.0), to_screen(1.0, 1.0)], Stroke::new(1.0, p.border));
        painter.text(
            Pos2::new(plot.left() + 4.0, plot.top() + 3.0),
            Align2::LEFT_TOP,
            "Progress",
            ui_font(Weight::Regular, 9.5),
            p.foreground_extra_muted,
        );
        painter.text(
            Pos2::new(plot.right() - 4.0, plot.bottom() - 3.0),
            Align2::RIGHT_BOTTOM,
            "Time →",
            ui_font(Weight::Regular, 9.5),
            p.foreground_extra_muted,
        );

        // Sample cubic-bezier path
        let [x1, y1, x2, y2] = state.bezier;
        let mut curve_pts = Vec::with_capacity(49);
        for i in 0..=48 {
            let u = i as f32 / 48.0;
            let inv = 1.0 - u;
            let cx = 3.0 * inv * inv * u * x1 + 3.0 * inv * u * u * x2 + u * u * u;
            let cy = 3.0 * inv * inv * u * y1 + 3.0 * inv * u * u * y2 + u * u * u;
            curve_pts.push(to_screen(cx, cy));
        }
        painter.add(egui::Shape::line(curve_pts, Stroke::new(2.5, p.accent)));

        // Tangent lines to handles
        let p0 = to_screen(0.0, 0.0);
        let p1 = to_screen(x1, y1);
        let p2 = to_screen(x2, y2);
        let p3 = to_screen(1.0, 1.0);
        painter.line_segment([p0, p1], Stroke::new(1.25, p.foreground_muted));
        painter.line_segment([p3, p2], Stroke::new(1.25, p.foreground_muted));

        // Live progress dot along curve
        let live_pt = to_screen(t, eased);
        painter.circle_filled(live_pt, 5.0, p.status_success);

        // Endpoints
        painter.circle_filled(p0, 4.0, p.foreground_muted);
        painter.circle_filled(p3, 4.0, p.foreground_muted);

        // Draggable handle 1 & handle 2
        for (handle_idx, pos) in [(0usize, p1), (1usize, p2)] {
            let h_rect = Rect::from_center_size(pos, Vec2::splat(22.0));
            let resp = ui.interact(
                h_rect,
                ui.make_persistent_id(("bezier_handle", request_id, handle_idx)),
                Sense::click_and_drag(),
            );
            let cursor = if resp.dragged() {
                CursorIcon::Grabbing
            } else {
                CursorIcon::Grab
            };
            let resp = resp.on_hover_cursor(cursor);
            let label = if handle_idx == 0 { "Control handle P1" } else { "Control handle P2" };
            let hx = state.bezier[handle_idx * 2];
            let hy = state.bezier[handle_idx * 2 + 1];
            resp.widget_info(|| {
                WidgetInfo::labeled(
                    Role::Slider,
                    true,
                    format!("{label} ({hx:.2}, {hy:.2})"),
                )
            });
            let hot = resp.hovered() || resp.dragged() || resp.has_focus();
            if hot {
                painter.circle_filled(pos, 13.0, p.accent.gamma_multiply(0.22));
            }
            painter.circle_filled(pos, if hot { 8.0 } else { 6.5 }, p.accent);
            painter.circle_stroke(pos, if hot { 8.0 } else { 6.5 }, Stroke::new(2.0, p.surface0));
            paint_focus_ring(ui, p, h_rect, &resp);
            let resp = tooltip(
                resp,
                p,
                &format!("{label} ({hx:.2}, {hy:.2}): drag or focus and use arrow keys"),
                None,
            );

            if resp.clicked() || resp.drag_started() {
                resp.request_focus();
            }
            if resp.dragged()
                && let Some(pointer) = resp.interact_pointer_pos()
            {
                let (nx, ny) = from_screen(pointer);
                state.bezier[handle_idx * 2] = nx;
                state.bezier[handle_idx * 2 + 1] = ny;
                state.preset = "Custom".to_owned();
                *action = WidgetAction::Changed;
                ui.ctx().request_repaint();
            }
            if resp.has_focus() {
                let step = if ui.input(|i| i.modifiers.shift) { 0.01 } else { 0.04 };
                let mut changed = false;
                if ui.input(|i| i.key_pressed(Key::ArrowLeft)) { state.bezier[handle_idx * 2] = (state.bezier[handle_idx * 2] - step).clamp(0.0, 1.0); changed = true; }
                if ui.input(|i| i.key_pressed(Key::ArrowRight)) { state.bezier[handle_idx * 2] = (state.bezier[handle_idx * 2] + step).clamp(0.0, 1.0); changed = true; }
                if ui.input(|i| i.key_pressed(Key::ArrowUp)) { state.bezier[handle_idx * 2 + 1] = (state.bezier[handle_idx * 2 + 1] + step).clamp(-0.45, 1.45); changed = true; }
                if ui.input(|i| i.key_pressed(Key::ArrowDown)) { state.bezier[handle_idx * 2 + 1] = (state.bezier[handle_idx * 2 + 1] - step).clamp(-0.45, 1.45); changed = true; }
                if changed {
                    state.preset = "Custom".to_owned();
                    *action = WidgetAction::Changed;
                }
            }
        }

        // CSS cubic-bezier readout at bottom
        let css_text = format!(
            "cubic-bezier({:.2}, {:.2}, {:.2}, {:.2})",
            state.bezier[0], state.bezier[1], state.bezier[2], state.bezier[3]
        );
        let css_font = ui_mono(if outer.width() < 245.0 { 10.0 } else { 11.0 });
        let css_galley = painter.layout_no_wrap(css_text.clone(), css_font.clone(), p.foreground_muted);
        let css_avail = (outer.width() - 16.0).max(40.0);
        if css_galley.size().x <= css_avail {
            painter.galley(
                Pos2::new(
                    outer.center().x - css_galley.size().x * 0.5,
                    outer.bottom() - 12.0 - css_galley.size().y,
                ),
                css_galley,
                p.foreground_muted,
            );
        } else {
            paint_truncated_text(
                &painter,
                outer.left() + 8.0,
                outer.bottom() - 18.0,
                css_avail,
                &css_text,
                css_font,
                p.foreground_muted,
            );
        }
    };

    let render_controls = |ui: &mut Ui, state: &mut MotionCurveState, action: &mut WidgetAction| {
        // Live animation preview box
        let preview_w = ui.available_width().max(160.0).floor();
        let (track_box, track_resp) = ui.allocate_exact_size(Vec2::new(preview_w, 84.0), Sense::hover());
        track_resp.widget_info(|| WidgetInfo::labeled(Role::Image, true, "Easing motion preview"));
        let painter = ui.painter_at(track_box);
        painter.rect_filled(track_box, card_r, p.surface1);
        painter.rect_stroke(track_box, card_r, Stroke::new(1.0, p.border), StrokeKind::Inside);

        let track_left = track_box.left() + 26.0;
        let track_right = track_box.right() - 26.0;
        let track_y = track_box.center().y;
        painter.line_segment([Pos2::new(track_left, track_y), Pos2::new(track_right, track_y)], Stroke::new(2.0, p.border_accent));
        // Subtle 0% and 100% tick marks so spring overshoot past 1.0 is clearly visible
        for tick_x in [track_left, track_right] {
            painter.line_segment(
                [Pos2::new(tick_x, track_y - 8.0), Pos2::new(tick_x, track_y + 8.0)],
                Stroke::new(1.5, p.foreground_extra_muted),
            );
        }
        let puck_x = track_left + (track_right - track_left) * eased.clamp(-0.12, 1.12);
        let puck = Rect::from_center_size(Pos2::new(puck_x, track_y), Vec2::new(28.0, 28.0));
        painter.rect_filled(puck, puck_r, p.accent);
        painter.text(
            Pos2::new(track_box.left() + 10.0, track_box.top() + 8.0),
            Align2::LEFT_TOP,
            format!("t = {:.2} · ease = {:.2}", t, eased),
            ui_mono(10.5),
            p.foreground_muted,
        );

        ui.add_space(8.0);

        // Motion gating: Play/Pause when Motion is on; manual scrub fallback when Motion is off!
        if motion_on {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
                let label = if state.playing { "Pause" } else { "Play" };
                let icon = if state.playing { Icon::Pause } else { Icon::Play };
                if tooltip(
                    TextButton::new(ButtonKind::Secondary, label)
                        .icon(icon)
                        .show(ui, p),
                    p,
                    if state.playing { "Pause animation" } else { "Play animation" },
                    Some("Space"),
                )
                .clicked()
                {
                    state.playing = !state.playing;
                    if state.playing {
                        state.last_frame_time = None;
                        ui.ctx().request_repaint();
                    }
                }
                if !state.playing {
                    let scrub = egui::Slider::new(&mut state.scrub_t, 0.0..=1.0).text("Scrub");
                    let resp = ui.add(scrub);
                    resp.widget_info(|| WidgetInfo::slider(true, f64::from(state.scrub_t), "Manual animation progress scrub"));
                    if resp.changed() {
                        *action = WidgetAction::Changed;
                    }
                }
            });
        } else {
            ui.horizontal_wrapped(|ui| {
                badge(ui, p, Tone::Warning, "Motion off");
                ui.label(
                    egui::RichText::new("Manual scrub active")
                        .font(ui_font(Weight::Regular, 11.5))
                        .color(p.foreground_muted),
                );
            });
            ui.add_space(4.0);
            let scrub = egui::Slider::new(&mut state.scrub_t, 0.0..=1.0).text("Progress");
            let resp = ui.add_sized([preview_w, ui_row(20.0)], scrub);
            resp.widget_info(|| WidgetInfo::slider(true, f64::from(state.scrub_t), "Manual animation progress scrub"));
            if resp.changed() {
                *action = WidgetAction::Changed;
            }
        }

        ui.add_space(8.0);

        // Duration slider (ms)
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new("Duration")
                    .font(ui_font(Weight::Medium, 12.5))
                    .color(p.foreground),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(
                    egui::RichText::new(format!("{} ms", state.duration_ms))
                        .font(ui_mono(11.5))
                        .color(p.foreground_muted),
                );
            });
        });
        let dur_slider = egui::Slider::new(&mut state.duration_ms, 80..=2000).show_value(false);
        let dur_resp = ui.add_sized([preview_w, ui_row(20.0)], dur_slider);
        dur_resp.widget_info(|| WidgetInfo::slider(true, f64::from(state.duration_ms), "Animation duration in milliseconds"));
        if dur_resp.changed() {
            *action = WidgetAction::Changed;
        }

        ui.add_space(8.0);

        // Presets
        ui.label(
            egui::RichText::new("Presets")
                .font(ui_font(Weight::Medium, 12.5))
                .color(p.foreground),
        );
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
            for preset in EASING_PRESETS {
                let on = state.preset.eq_ignore_ascii_case(preset.name);
                let resp = tool_chip(ui, p, None, preset.name, on, preset.name);
                resp.widget_info(|| WidgetInfo::selected(Role::Button, true, on, format!("Preset {}", preset.name)));
                if resp.clicked() {
                    state.apply_preset(preset);
                    *action = WidgetAction::Changed;
                }
            }
        });
    };

    if split {
        let gap = 12.0;
        let left_w = (total_w * 0.52).floor();
        let right_w = (total_w - left_w - gap).max(180.0);
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            ui.vertical(|ui| {
                ui.set_width(left_w);
                render_curve(ui, state, left_w, &mut action);
            });
            ui.vertical(|ui| {
                ui.set_width(right_w);
                render_controls(ui, state, &mut action);
            });
        });
    } else {
        render_curve(ui, state, total_w, &mut action);
        ui.add_space(10.0);
        render_controls(ui, state, &mut action);
    }

    ui.add_space(10.0);
    if ui.available_width() >= 300.0 {
        ui.horizontal(|ui| {
            badge(ui, p, Tone::Accent, &state.preset);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if TextButton::new(ButtonKind::Primary, "Use curve")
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
            badge(ui, p, Tone::Accent, &state.preset);
            if TextButton::new(ButtonKind::Ghost, "Cancel").show(ui, p).clicked() {
                action = WidgetAction::Cancel;
            }
            if TextButton::new(ButtonKind::Primary, "Use curve")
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
