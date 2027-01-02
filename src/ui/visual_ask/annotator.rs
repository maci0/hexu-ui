use super::card_radius;
use super::model::{
    AnnotationEntry, AnnotatorState, AnnotatorTool, ArrowAnnotation, AsyncImageSlot, BoxAnnotation,
    INK_SWATCHES, NormPoint, PinAnnotation, StrokeAnnotation, WidgetAction, ink_color_from_hex,
};
use crate::display::plural;
use crate::icons::Icon;
use crate::motion::{self, Effect};
use crate::theme::{Palette, ui_font, ui_mono, ui_row};
use crate::ui::widgets::{
    ButtonKind, FieldStyle, TextButton, Tone, badge, confirm_removal, paint_focus_ring,
    paint_hover, paint_spinner, paint_truncated_text, paint_waiting_ring, text_field, tool_chip,
    tooltip,
};
use egui::{
    Align2, Color32, CornerRadius, CursorIcon, Key, Modifiers, Pos2, Rect, Role, Sense, Stroke,
    StrokeKind, Ui, Vec2, WidgetInfo,
};
use fastframe_fonts::Weight;
use std::sync::{Arc, Mutex};

const CANVAS_HEIGHT: f32 = 300.0;

fn start_background_image_load(ctx: &egui::Context, state: &mut AnnotatorState) {
    if state.source_loaded {
        return;
    }
    state.source_loaded = true;
    let path = state.image_path.clone();
    let b64 = state.image_base64.clone();
    if path.is_none() && b64.is_none() {
        return;
    }
    let slot = Arc::new(Mutex::new(None));
    state.image_slot = AsyncImageSlot::Loading(Arc::clone(&slot));
    let ctx = ctx.clone();
    std::thread::Builder::new()
        .name("visual-ask-img".into())
        .spawn(move || {
            let decoded = decode_image_source(path.as_deref(), b64.as_deref());
            if let Ok(mut guard) = slot.lock() {
                *guard = Some(decoded);
            }
            ctx.request_repaint();
        })
        .ok();
}

fn decode_image_source(path: Option<&str>, b64: Option<&str>) -> Result<egui::ColorImage, String> {
    use base64::Engine as _;
    let bytes = if let Some(raw) = b64 {
        let payload = raw
            .split_once(',')
            .map_or(raw, |(_, data)| data)
            .trim();
        base64::engine::general_purpose::STANDARD
            .decode(payload)
            .map_err(|e| format!("Invalid base64 image: {e}"))?
    } else if let Some(path) = path {
        std::fs::read(path).map_err(|e| format!("Could not read image: {e}"))?
    } else {
        return Err("No image source".to_owned());
    };
    let img = image::load_from_memory(&bytes)
        .map_err(|e| format!("Unsupported image format: {e}"))?
        .to_rgba8();
    let size = [img.width() as usize, img.height() as usize];
    Ok(egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw()))
}

fn poll_image_slot(ctx: &egui::Context, state: &mut AnnotatorState, request_id: &str) {
    let finished = match &state.image_slot {
        AsyncImageSlot::Loading(slot) => slot.lock().ok().and_then(|mut g| g.take()),
        _ => None,
    };
    if let Some(result) = finished {
        state.image_slot = match result {
            Ok(color_img) => {
                let size = color_img.resolution();
                let tex = ctx.load_texture(
                    format!("visual_ask_annotator_{request_id}"),
                    color_img,
                    egui::TextureOptions::LINEAR,
                );
                AsyncImageSlot::Ready(tex, size)
            }
            Err(err) => AsyncImageSlot::Failed(err),
        };
    }
}

fn to_norm(rect: Rect, pos: Pos2) -> NormPoint {
    let w = rect.width().max(1.0);
    let h = rect.height().max(1.0);
    NormPoint::clamped((pos.x - rect.left()) / w, (pos.y - rect.top()) / h)
}

fn from_norm(rect: Rect, pt: NormPoint) -> Pos2 {
    Pos2::new(
        rect.left() + pt.x.clamp(0.0, 1.0) * rect.width(),
        rect.top() + pt.y.clamp(0.0, 1.0) * rect.height(),
    )
}

fn paint_arrow(painter: &egui::Painter, start: Pos2, end: Pos2, color: Color32) {
    let stroke = Stroke::new(2.5, color);
    painter.line_segment([start, end], stroke);
    let dir = end - start;
    let len = dir.length();
    if len < 4.0 {
        return;
    }
    let u = dir / len;
    let perp = Vec2::new(-u.y, u.x);
    let head = 11.0;
    let left = end - u * head + perp * (head * 0.45);
    let right = end - u * head - perp * (head * 0.45);
    painter.line_segment([end, left], stroke);
    painter.line_segment([end, right], stroke);
}

fn paint_fallback_mockup(
    ui: &Ui,
    p: &Palette,
    rect: Rect,
    status_label: Option<&str>,
    has_leading_spinner: bool,
) {
    let painter = ui.painter();
    let outer_r = card_radius(p, 8);
    let card_r = card_radius(p, 6);
    let bar_r = card_radius(p, 4);
    painter.rect_filled(rect, outer_r, p.surface1);
    let top_bar = Rect::from_min_max(rect.min, Pos2::new(rect.right(), rect.top() + 34.0));
    painter.rect_filled(
        top_bar,
        CornerRadius { nw: outer_r.nw, ne: outer_r.ne, sw: 0, se: 0 },
        p.surface2,
    );
    painter.line_segment(
        [Pos2::new(rect.left(), top_bar.bottom()), Pos2::new(rect.right(), top_bar.bottom())],
        Stroke::new(1.0, p.border),
    );
    let label_left = if has_leading_spinner { top_bar.left() + 32.0 } else { top_bar.left() + 14.0 };
    paint_truncated_text(
        painter,
        label_left,
        top_bar.center().y,
        (top_bar.right() - label_left - 12.0).max(20.0),
        status_label.unwrap_or("Preview Canvas · Checkout Summary"),
        ui_font(Weight::Medium, 12.0),
        p.foreground_muted,
    );

    // Subtle wireframe cards inside fallback preview so annotations have concrete targets
    let inner = Rect::from_min_max(
        Pos2::new(rect.left() + 18.0, top_bar.bottom() + 16.0),
        Pos2::new(rect.right() - 18.0, rect.bottom() - 16.0),
    );
    if inner.width() < 48.0 || inner.height() < 48.0 {
        return;
    }
    let left_col = Rect::from_min_max(
        inner.min,
        Pos2::new(inner.left() + inner.width() * 0.52, inner.bottom()),
    );
    let right_col = Rect::from_min_max(
        Pos2::new(left_col.right() + 14.0, inner.top()),
        inner.max,
    );
    painter.rect_filled(left_col, card_r, p.surface2);
    painter.rect_stroke(left_col, card_r, Stroke::new(1.0, p.border), StrokeKind::Inside);
    for row in 0..4 {
        let y = left_col.top() + 18.0 + row as f32 * 36.0;
        if y + 12.0 > left_col.bottom() - 8.0 {
            break;
        }
        let line_w = (left_col.width() - 28.0).max(16.0) * if row == 0 { 0.62 } else { 0.88 };
        let bar = Rect::from_min_size(Pos2::new(left_col.left() + 14.0, y), Vec2::new(line_w, 12.0));
        painter.rect_filled(bar, bar_r, p.surface3);
    }

    if right_col.width() < 36.0 {
        return;
    }
    let cta_card = Rect::from_min_size(right_col.min, Vec2::new(right_col.width(), 72.0));
    painter.rect_filled(cta_card, card_r, p.surface2);
    painter.rect_stroke(cta_card, card_r, Stroke::new(1.0, p.border_accent), StrokeKind::Inside);
    let cta_btn = Rect::from_min_size(
        Pos2::new(cta_card.left() + 12.0, cta_card.top() + 20.0),
        Vec2::new((cta_card.width() - 24.0).max(24.0), 30.0),
    );
    painter.rect_filled(cta_btn, card_r, p.accent.gamma_multiply(0.25));
    painter.rect_stroke(cta_btn, card_r, Stroke::new(1.0, p.accent), StrokeKind::Inside);
    let cta_painter = ui.painter_at(cta_btn.shrink2(Vec2::new(6.0, 0.0)));
    let cta_text = "Place order · $48.00";
    let cta_font = ui_font(Weight::Medium, 12.0);
    let cta_galley = cta_painter.layout_no_wrap(cta_text.to_owned(), cta_font.clone(), p.foreground);
    let cta_avail = (cta_btn.width() - 12.0).max(12.0);
    if cta_galley.size().x <= cta_avail {
        cta_painter.galley(
            Pos2::new(
                cta_btn.center().x - cta_galley.size().x * 0.5,
                cta_btn.center().y - cta_galley.size().y * 0.5,
            ),
            cta_galley,
            p.foreground,
        );
    } else {
        paint_truncated_text(
            &cta_painter,
            cta_btn.left() + 6.0,
            cta_btn.center().y,
            cta_avail,
            cta_text,
            cta_font,
            p.foreground,
        );
    }

    let lower_card = Rect::from_min_max(
        Pos2::new(right_col.left(), cta_card.bottom() + 12.0),
        right_col.max,
    );
    if lower_card.height() > 24.0 {
        painter.rect_filled(lower_card, card_r, p.surface2);
        painter.rect_stroke(lower_card, card_r, Stroke::new(1.0, p.border), StrokeKind::Inside);
    }
}

pub fn show(
    ui: &mut Ui,
    p: &Palette,
    state: &mut AnnotatorState,
    request_id: &str,
    submit_label: &str,
) -> WidgetAction {
    start_background_image_load(ui.ctx(), state);
    poll_image_slot(ui.ctx(), state, request_id);

    if state.entries.is_empty() {
        state.confirm_clear = false;
        state.confirm_remove_pin = None;
    }

    let mut action = WidgetAction::None;

    // Toolbar row: drawing tools + ink swatches + Undo/Clear
    let swatch_side = ui_row(22.0).min(28.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
        for tool in AnnotatorTool::ALL {
            let icon = match tool {
                AnnotatorTool::Freehand => Icon::Pencil,
                AnnotatorTool::Arrow => Icon::ArrowRight,
                AnnotatorTool::Box => Icon::SquareDot,
                AnnotatorTool::Pin => Icon::Pin,
                AnnotatorTool::Unknown => Icon::Pencil,
            };
            let on = state.tool == tool;
            let resp = tool_chip(ui, p, Some(icon), tool.label(), on, tool.label());
            resp.widget_info(|| WidgetInfo::selected(Role::Button, true, on, tool.label()));
            if resp.clicked() {
                state.tool = tool;
                action = WidgetAction::Changed;
            }
        }

        ui.add_space(4.0);

        // Curated ink color swatches
        for (idx, swatch) in INK_SWATCHES.iter().enumerate() {
            let selected = state.ink_index == idx;
            let (rect, resp) = ui.allocate_exact_size(Vec2::splat(swatch_side), Sense::click());
            let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
            resp.widget_info(|| WidgetInfo::selected(Role::Button, true, selected, format!("Ink color {}", swatch.name)));
            paint_hover(
                ui,
                p,
                resp.id,
                rect,
                CornerRadius::same((swatch_side * 0.5).round() as u8),
                resp.hovered() || resp.has_focus(),
            );
            ui.painter().circle_filled(rect.center(), 7.0, swatch.color);
            if selected {
                ui.painter().circle_stroke(rect.center(), 9.5, Stroke::new(1.5, p.foreground));
            }
            paint_focus_ring(ui, p, rect, &resp);
            let resp = tooltip(resp, p, swatch.name, None);
            if resp.clicked() {
                state.ink_index = idx;
                action = WidgetAction::Changed;
            }
        }

        ui.add_space(4.0);
        let undo_shortcut = if cfg!(target_os = "macos") { "⌘Z" } else { "Ctrl+Z" };
        let undo_resp = tooltip(
            TextButton::new(ButtonKind::Ghost, "Undo")
                .icon(Icon::Undo2)
                .enabled(!state.entries.is_empty())
                .show(ui, p),
            p,
            "Undo last mark",
            Some(undo_shortcut),
        );
        if undo_resp.clicked() {
            state.undo();
            action = WidgetAction::Changed;
        }
        if state.confirm_clear {
            if let Some(confirmed) = confirm_removal(ui, p, "Clear all") {
                if confirmed {
                    state.clear();
                    action = WidgetAction::Changed;
                } else {
                    state.confirm_clear = false;
                }
            }
        } else if tooltip(
            TextButton::new(ButtonKind::Ghost, "Clear")
                .icon(Icon::Trash)
                .enabled(!state.entries.is_empty())
                .show(ui, p),
            p,
            "Clear all annotations",
            None,
        )
        .clicked()
        {
            state.confirm_clear = true;
            state.confirm_remove_pin = None;
        }
    });

    if !state.caption.is_empty() {
        ui.add_space(4.0);
        ui.add(
            egui::Label::new(
                egui::RichText::new(&state.caption)
                    .font(ui_font(Weight::Regular, 12.0))
                    .color(p.foreground_muted),
            )
            .wrap(),
        );
    }

    ui.add_space(6.0);

    // Global undo (Ctrl/Cmd+Z) when no text field holds focus, and Escape cancels active drag or inline confirm
    if !ui.ctx().egui_wants_keyboard_input()
        && !state.entries.is_empty()
        && ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Z))
    {
        state.undo();
        action = WidgetAction::Changed;
    }
    if (state.active_stroke.is_some()
        || state.drag_start.is_some()
        || state.confirm_clear
        || state.confirm_remove_pin.is_some())
        && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
    {
        state.active_stroke = None;
        state.drag_start = None;
        state.drag_current = None;
        state.confirm_clear = false;
        state.confirm_remove_pin = None;
    }

    // Interactive annotation canvas
    let canvas_w = ui.available_width().max(200.0).floor();
    let canvas_h = match &state.image_slot {
        AsyncImageSlot::Ready(_, [w, h]) if *w > 0 && *h > 0 => {
            (canvas_w * (*h as f32 / *w as f32)).clamp(220.0, 380.0).floor()
        }
        _ => CANVAS_HEIGHT,
    };
    let (canvas_rect, resp) = ui.allocate_exact_size(Vec2::new(canvas_w, canvas_h), Sense::click_and_drag());
    let hovering_pin = state.tool == AnnotatorTool::Pin
        && resp.hover_pos().is_some_and(|pos| {
            state.entries.iter().any(|e| {
                matches!(e, AnnotationEntry::Pin(pin) if from_norm(canvas_rect, pin.position).distance(pos) <= 14.0)
            })
        });
    let resp = resp.on_hover_cursor(if hovering_pin {
        CursorIcon::PointingHand
    } else {
        CursorIcon::Crosshair
    });
    resp.widget_info(|| {
        WidgetInfo::labeled(
            Role::Image,
            true,
            format!(
                "Annotation canvas, tool {}, {} marks",
                state.tool.label(),
                state.entries.len()
            ),
        )
    });

    let canvas_r = card_radius(p, 8);
    let box_r = card_radius(p, 4);
    let bubble_r = card_radius(p, 5);
    match &state.image_slot {
        AsyncImageSlot::Ready(tex, _) => {
            ui.painter().rect_filled(canvas_rect, canvas_r, p.surface1);
            ui.painter().image(
                tex.id(),
                canvas_rect,
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                Color32::WHITE,
            );
        }
        AsyncImageSlot::Loading(_) => {
            paint_fallback_mockup(ui, p, canvas_rect, Some("Loading screenshot…"), true);
            let spinner_center = Pos2::new(canvas_rect.left() + 18.0, canvas_rect.top() + 17.0);
            if motion::effect(Effect::StatusMotion) {
                paint_spinner(
                    ui.painter(),
                    spinner_center,
                    5.5,
                    p.accent_bright,
                    ui.input(|i| i.time),
                );
                ui.ctx().request_repaint();
            } else {
                paint_waiting_ring(ui.painter(), spinner_center, 5.5, p.foreground_muted);
            }
        }
        AsyncImageSlot::Failed(err) => {
            paint_fallback_mockup(ui, p, canvas_rect, Some("Fallback canvas (image unavailable)"), false);
            let banner = Rect::from_min_size(
                Pos2::new(canvas_rect.left() + 12.0, canvas_rect.bottom() - 32.0),
                Vec2::new((canvas_rect.width() - 24.0).max(80.0), ui_row(22.0)),
            );
            let painter = ui.painter_at(banner);
            painter.rect_filled(banner, bubble_r, p.surface0.gamma_multiply(0.94));
            painter.rect_stroke(
                banner,
                bubble_r,
                Stroke::new(1.0, p.status_warning.gamma_multiply(0.7)),
                StrokeKind::Inside,
            );
            paint_truncated_text(
                &painter,
                banner.left() + 8.0,
                banner.center().y,
                (banner.width() - 16.0).max(24.0),
                err,
                ui_font(Weight::Regular, 11.0),
                p.status_warning,
            );
        }
        AsyncImageSlot::None => {
            paint_fallback_mockup(ui, p, canvas_rect, None, false);
        }
    }
    ui.painter().rect_stroke(
        canvas_rect,
        canvas_r,
        Stroke::new(1.0, if resp.has_focus() { p.border_focus } else { p.border }),
        StrokeKind::Inside,
    );
    paint_focus_ring(ui, p, canvas_rect, &resp);

    // Keyboard shortcut on focused canvas: Enter drops a pin at center, Backspace undoes
    if resp.has_focus() {
        if !state.entries.is_empty() && ui.input(|i| i.key_pressed(Key::Backspace)) {
            state.undo();
            action = WidgetAction::Changed;
        } else if ui.input(|i| i.key_pressed(Key::Enter)) {
            let number = state.next_pin_number();
            let color = state.active_ink().hex.to_owned();
            state.entries.push(AnnotationEntry::Pin(PinAnnotation {
                number,
                color,
                position: NormPoint::clamped(0.5, 0.5),
                note: String::new(),
            }));
            state.selected_pin = Some(state.entries.len() - 1);
            action = WidgetAction::Changed;
        }
    }

    // Pointer interaction
    let ink_hex = state.active_ink().hex.to_owned();
    match state.tool {
        AnnotatorTool::Freehand | AnnotatorTool::Unknown => {
            if resp.drag_started()
                && let Some(pos) = resp.interact_pointer_pos()
            {
                state.active_stroke = Some(StrokeAnnotation {
                    color: ink_hex,
                    points: vec![to_norm(canvas_rect, pos)],
                });
            }
            if resp.dragged()
                && let Some(pos) = resp.interact_pointer_pos()
                && let Some(stroke) = state.active_stroke.as_mut()
            {
                let pt = to_norm(canvas_rect, pos);
                let push = stroke.points.last().is_none_or(|last| {
                    (last.x - pt.x).hypot(last.y - pt.y) >= 0.004
                });
                if push {
                    stroke.points.push(pt);
                    ui.ctx().request_repaint();
                }
            }
            if resp.drag_stopped()
                && let Some(stroke) = state.active_stroke.take()
                && stroke.points.len() >= 2
            {
                state.entries.push(AnnotationEntry::Stroke(stroke));
                action = WidgetAction::Changed;
            }
        }
        AnnotatorTool::Arrow | AnnotatorTool::Box => {
            if resp.drag_started()
                && let Some(pos) = resp.interact_pointer_pos()
            {
                let pt = to_norm(canvas_rect, pos);
                state.drag_start = Some(pt);
                state.drag_current = Some(pt);
            }
            if resp.dragged()
                && let Some(pos) = resp.interact_pointer_pos()
            {
                state.drag_current = Some(to_norm(canvas_rect, pos));
                ui.ctx().request_repaint();
            }
            if resp.drag_stopped()
                && let (Some(start), Some(end)) = (state.drag_start.take(), state.drag_current.take())
                && (start.x - end.x).hypot(start.y - end.y) >= 0.01
            {
                let entry = if state.tool == AnnotatorTool::Arrow {
                    AnnotationEntry::Arrow(ArrowAnnotation { color: ink_hex, start, end })
                } else {
                    AnnotationEntry::Box(BoxAnnotation {
                        color: ink_hex,
                        min: NormPoint::clamped(start.x.min(end.x), start.y.min(end.y)),
                        max: NormPoint::clamped(start.x.max(end.x), start.y.max(end.y)),
                    })
                };
                state.entries.push(entry);
                action = WidgetAction::Changed;
            }
        }
        AnnotatorTool::Pin => {
            if resp.clicked()
                && let Some(pos) = resp.interact_pointer_pos()
            {
                let pt = to_norm(canvas_rect, pos);
                // Check if clicking an existing pin selects it
                let hit = state.entries.iter().enumerate().rev().find_map(|(idx, e)| {
                    if let AnnotationEntry::Pin(pin) = e {
                        let pin_pos = from_norm(canvas_rect, pin.position);
                        (pin_pos.distance(pos) <= 14.0).then_some(idx)
                    } else {
                        None
                    }
                });
                if let Some(idx) = hit {
                    state.selected_pin = Some(idx);
                } else {
                    let number = state.next_pin_number();
                    state.entries.push(AnnotationEntry::Pin(PinAnnotation {
                        number,
                        color: ink_hex,
                        position: pt,
                        note: String::new(),
                    }));
                    state.selected_pin = Some(state.entries.len() - 1);
                    action = WidgetAction::Changed;
                }
            }
        }
    }

    // Paint committed annotations
    let painter = ui.painter_at(canvas_rect);
    for (idx, entry) in state.entries.iter().enumerate() {
        match entry {
            AnnotationEntry::Stroke(s) => {
                let color = ink_color_from_hex(&s.color);
                let pts: Vec<Pos2> = s.points.iter().map(|&pt| from_norm(canvas_rect, pt)).collect();
                if pts.len() >= 2 {
                    painter.add(egui::Shape::line(pts, Stroke::new(2.5, color)));
                }
            }
            AnnotationEntry::Arrow(a) => {
                paint_arrow(
                    &painter,
                    from_norm(canvas_rect, a.start),
                    from_norm(canvas_rect, a.end),
                    ink_color_from_hex(&a.color),
                );
            }
            AnnotationEntry::Box(b) => {
                let c = ink_color_from_hex(&b.color);
                let r = Rect::from_two_pos(from_norm(canvas_rect, b.min), from_norm(canvas_rect, b.max));
                painter.rect_filled(r, box_r, c.gamma_multiply(0.12));
                painter.rect_stroke(r, box_r, Stroke::new(2.0, c), StrokeKind::Inside);
            }
            AnnotationEntry::Pin(pin) => {
                let c = ink_color_from_hex(&pin.color);
                let center = from_norm(canvas_rect, pin.position);
                let selected = state.selected_pin == Some(idx);
                if selected {
                    painter.circle_stroke(center, 14.0, Stroke::new(2.0, p.foreground));
                }
                let (fill, ring, num_color) = if p.high_contrast {
                    (p.surface0, Stroke::new(2.0, c), p.foreground)
                } else {
                    (c, Stroke::NONE, p.on_accent(c))
                };
                painter.circle(center, 11.0, fill, ring);
                painter.text(
                    center,
                    Align2::CENTER_CENTER,
                    pin.number.to_string(),
                    ui_font(Weight::Bold, 11.0),
                    num_color,
                );
                if !pin.note.trim().is_empty() {
                    let galley = painter.layout(
                        pin.note.clone(),
                        ui_font(Weight::Medium, 11.0),
                        p.foreground,
                        180.0,
                    );
                    let bg_size = galley.size() + Vec2::new(10.0, 6.0);
                    let safe = canvas_rect.shrink(6.0);
                    let raw_x = if center.x + 15.0 + bg_size.x <= safe.right() {
                        center.x + 15.0
                    } else {
                        center.x - 15.0 - bg_size.x
                    };
                    let cx = raw_x.clamp(safe.left(), (safe.right() - bg_size.x).max(safe.left()));
                    let cy = (center.y - bg_size.y * 0.5)
                        .clamp(safe.top(), (safe.bottom() - bg_size.y).max(safe.top()));
                    let bg = Rect::from_min_size(Pos2::new(cx, cy), bg_size);
                    painter.rect_filled(bg, bubble_r, p.surface0.gamma_multiply(0.94));
                    painter.rect_stroke(bg, bubble_r, Stroke::new(1.0, c), StrokeKind::Inside);
                    painter.galley(bg.min + Vec2::new(5.0, 3.0), galley, p.foreground);
                }
            }
        }
    }

    // Paint live in-progress mark
    if let Some(stroke) = &state.active_stroke {
        let color = ink_color_from_hex(&stroke.color);
        let pts: Vec<Pos2> = stroke.points.iter().map(|&pt| from_norm(canvas_rect, pt)).collect();
        if pts.len() >= 2 {
            painter.add(egui::Shape::line(pts, Stroke::new(2.5, color)));
        }
    }
    if let (Some(start), Some(end)) = (state.drag_start, state.drag_current) {
        let color = state.active_ink().color;
        let a = from_norm(canvas_rect, start);
        let b = from_norm(canvas_rect, end);
        if state.tool == AnnotatorTool::Arrow {
            paint_arrow(&painter, a, b, color);
        } else if state.tool == AnnotatorTool::Box {
            let r = Rect::from_two_pos(a, b);
            painter.rect_filled(r, box_r, color.gamma_multiply(0.12));
            painter.rect_stroke(r, box_r, Stroke::new(2.0, color), StrokeKind::Inside);
        }
    }

    // Inline pin callout editor for active pin
    let pin_indices: Vec<usize> = state
        .entries
        .iter()
        .enumerate()
        .filter_map(|(i, e)| matches!(e, AnnotationEntry::Pin(_)).then_some(i))
        .collect();
    if !pin_indices.is_empty() {
        ui.add_space(8.0);
        let active_idx = state
            .selected_pin
            .filter(|i| pin_indices.contains(i))
            .unwrap_or(*pin_indices.last().unwrap());
        state.selected_pin = Some(active_idx);

        ui.horizontal_wrapped(|ui| {
            ui.label(
                egui::RichText::new("Pin notes:")
                    .font(ui_font(Weight::Medium, 12.0))
                    .color(p.foreground_muted),
            );
            for &idx in &pin_indices {
                if let AnnotationEntry::Pin(pin) = &state.entries[idx] {
                    let on = state.selected_pin == Some(idx);
                    if tool_chip(ui, p, None, &format!("#{}", pin.number), on, "Edit pin callout").clicked() {
                        state.selected_pin = Some(idx);
                        state.confirm_remove_pin = None;
                    }
                }
            }
        });
        let mut remove_pin = false;
        let mut confirm_this_pin = state.confirm_remove_pin == Some(active_idx);
        let mut clear_confirm_pin = false;
        if let Some(AnnotationEntry::Pin(pin)) = state.entries.get_mut(active_idx) {
            ui.add_space(4.0);
            let reserve = if confirm_this_pin { 160.0 } else { 96.0 };
            let field_w = (ui.available_width() - reserve).clamp(130.0, 420.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                let field_resp = text_field(
                    ui,
                    p,
                    ("visual_ask_pin_note", request_id, pin.number),
                    &mut pin.note,
                    &format!("Callout note for pin #{}…", pin.number),
                    field_w,
                    FieldStyle::default(),
                );
                if field_resp.changed() {
                    action = WidgetAction::Changed;
                }
                if confirm_this_pin {
                    if let Some(confirmed) = confirm_removal(ui, p, "Remove") {
                        if confirmed {
                            remove_pin = true;
                        } else {
                            clear_confirm_pin = true;
                        }
                    }
                } else if tooltip(
                    TextButton::new(ButtonKind::Ghost, "Remove")
                        .icon(Icon::Trash)
                        .show(ui, p),
                    p,
                    "Remove this pin",
                    None,
                )
                .clicked()
                {
                    confirm_this_pin = true;
                }
            });
        }
        if remove_pin {
            state.entries.remove(active_idx);
            state.selected_pin = state
                .entries
                .iter()
                .rposition(|e| matches!(e, AnnotationEntry::Pin(_)));
            state.confirm_remove_pin = None;
            action = WidgetAction::Changed;
        } else if clear_confirm_pin {
            state.confirm_remove_pin = None;
        } else if confirm_this_pin {
            state.confirm_remove_pin = Some(active_idx);
            state.confirm_clear = false;
        }
    }

    // Footer summary + Submit / Cancel
    ui.add_space(10.0);
    let marks_label = plural(state.entries.len(), "mark");
    let avail_w = ui.available_width();
    let show_note = avail_w >= 420.0;
    if avail_w >= 340.0 {
        ui.horizontal(|ui| {
            badge(ui, p, Tone::Neutral, &marks_label);
            if show_note {
                let footer_note = if state.entries.is_empty() {
                    "Click or drag on canvas to annotate"
                } else {
                    "Normalized [0.0..1.0]"
                };
                ui.label(
                    egui::RichText::new(footer_note)
                        .font(ui_mono(11.0))
                        .color(p.foreground_muted),
                );
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if TextButton::new(ButtonKind::Primary, submit_label)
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
            badge(ui, p, Tone::Neutral, &marks_label);
            if TextButton::new(ButtonKind::Ghost, "Cancel").show(ui, p).clicked() {
                action = WidgetAction::Cancel;
            }
            if TextButton::new(ButtonKind::Primary, submit_label)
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
