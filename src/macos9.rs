//! Platinum window chrome and controls.
use crate::ui::titlebar::WindowButton;
use crate::win2k::rgb;
use egui::emath::GuiRounding as _;
use egui::{Color32, CornerRadius, Mesh, Painter, Pos2, Rect, Response, Shape, Stroke, StrokeKind, Vec2};
use std::cell::Cell;

pub const FACE: Color32 = rgb(0xDDDDDD);
pub const LIGHT: Color32 = rgb(0xEEEEEE);
pub const TRACK: Color32 = rgb(0xCCCCCC);
pub const MID: Color32 = rgb(0xBBBBBB);
pub const SHADOW: Color32 = rgb(0x999999);
pub const RIDGE: Color32 = rgb(0x777777);
const PRESSED: Color32 = rgb(0x666666);
pub const QUIET: Color32 = rgb(0x555555);
pub const TEXT: Color32 = rgb(0x222222);
pub const INK: Color32 = Color32::BLACK;
pub const PAPER: Color32 = Color32::WHITE;
pub const SELECTION: Color32 = rgb(0xCCCCFF);
const SELECTION_HOT: Color32 = rgb(0xDDDDFF);
pub const THUMB: Color32 = rgb(0x9999CC);
pub const ACCENT_EDGE: Color32 = rgb(0x666699);
pub const ACCENT: Color32 = rgb(0x333366);
/// The corner radius of boxes.
pub const RADIUS: u8 = 4;

// Unique pens keep the scrollbar pass from consuming ordinary Platinum surfaces.
pub const TRACK_PEN: Color32 = rgb(0xCCCCCB);
pub const THUMB_PEN: Color32 = rgb(0x9999CB);
pub const HOT_PEN: Color32 = rgb(0xCCCCFE);
pub const DOWN_PEN: Color32 = rgb(0x666698);

thread_local! {
    static ACTIVE: Cell<bool> = const { Cell::new(false) };
}

pub fn set_active(active: bool) {
    ACTIVE.set(active);
}

pub fn is_active() -> bool {
    ACTIVE.get()
}

pub fn style(style: &mut egui::Style) {
    let v = &mut style.visuals;
    v.window_fill = FACE;
    v.window_stroke = Stroke::new(1.0, INK);
    v.extreme_bg_color = TRACK_PEN;
    v.selection.bg_fill = SELECTION;
    v.selection.stroke = Stroke::new(1.0, INK);
    let w = &mut v.widgets;
    w.noninteractive.bg_fill = FACE;
    w.inactive.bg_fill = THUMB_PEN;
    w.hovered.bg_fill = HOT_PEN;
    w.active.bg_fill = DOWN_PEN;
    w.open.bg_fill = SELECTION;
}

fn pixel(p: &Painter) -> f32 {
    crate::win2k::line(p.ctx().pixels_per_point())
}

fn aligned(p: &Painter, r: Rect) -> Rect {
    r.round_to_pixels(p.ctx().pixels_per_point())
}

fn edge(m: &mut Mesh, r: Rect, w: f32, light: Color32, dark: Color32) {
    if r.width() < 2.0 * w || r.height() < 2.0 * w {
        return;
    }
    m.add_colored_rect(Rect::from_min_max(r.min, Pos2::new(r.right() - w, r.top() + w)), light);
    m.add_colored_rect(
        Rect::from_min_max(Pos2::new(r.left(), r.top() + w), Pos2::new(r.left() + w, r.bottom() - w)),
        light,
    );
    m.add_colored_rect(Rect::from_min_max(Pos2::new(r.left(), r.bottom() - w), r.max), dark);
    m.add_colored_rect(
        Rect::from_min_max(Pos2::new(r.right() - w, r.top()), Pos2::new(r.right(), r.bottom() - w)),
        dark,
    );
}

pub fn frame(p: &Painter, r: Rect, fill: Color32, inset: bool) {
    let r = aligned(p, r);
    let w = pixel(p);
    let mut m = Mesh::default();
    bevel(&mut m, r, fill, inset, w);
    p.add(Shape::mesh(m));
}

/// The etched box of a group of controls, with lines as thick as `w`.
pub fn group(r: Rect, fill: Color32, w: f32) -> Mesh {
    let mut m = Mesh::default();
    let r = if w > 0.0 { r.round_to_pixels(1.0 / w) } else { r };
    if !r.is_positive() {
        return m;
    }
    m.add_colored_rect(r, fill);
    edge(&mut m, r, w, SHADOW, SHADOW);
    edge(&mut m, r.shrink(w), w, PAPER, PAPER);
    m
}

pub fn ridges(p: &Painter, span: Rect, center: f32, gap: f32) {
    let w = pixel(p);
    let mut m = Mesh::default();
    for side in [span.with_max_x(center - gap), span.with_min_x(center + gap)] {
        let side = aligned(p, side);
        if !side.is_positive() {
            continue;
        }
        for i in 0..6 {
            let y = side.center().y + (i as f32 - 2.5) * 3.0 - w;
            let line = aligned(p, Rect::from_min_size(Pos2::new(side.left(), y), Vec2::new(side.width(), w)));
            let shine = line.translate(Vec2::new(0.0, w));
            if line.top() >= side.top() && shine.bottom() <= side.bottom() {
                m.add_colored_rect(line, RIDGE);
                m.add_colored_rect(shine, PAPER);
            }
        }
    }
    if !m.is_empty() {
        p.add(Shape::mesh(m));
    }
}

pub fn caption(p: &Painter, rect: Rect, kind: WindowButton, hot: bool, held: bool, focus: bool) {
    let r = aligned(p, rect);
    let w = pixel(p);
    let mut m = Mesh::default();
    bevel(&mut m, r, FACE, true, w);
    let inner = r.shrink(2.0 * w);
    bevel(
        &mut m,
        inner,
        if held {
            SHADOW
        } else if hot {
            SELECTION
        } else {
            FACE
        },
        held,
        w,
    );
    match kind {
        WindowButton::Close => {}
        WindowButton::MaximizeRestore => {
            let nested = aligned(p, Rect::from_min_max(inner.min, inner.center() + Vec2::splat(w)));
            edge(&mut m, nested, w, INK, INK);
        }
        WindowButton::Minimize => {
            let bar = aligned(
                p,
                Rect::from_center_size(r.center(), Vec2::new((inner.width() - 2.0 * w).max(0.0), 3.0 * w)),
            );
            if bar.is_positive() {
                m.add_colored_rect(bar, PAPER);
                edge(&mut m, bar, w, INK, INK);
            }
        }
    }
    p.add(Shape::mesh(m));
    if focus {
        p.rect_stroke(r.expand(w), 0, Stroke::new(w, ACCENT), StrokeKind::Outside);
    }
}

pub fn button(p: &Painter, rect: Rect, resp: &Response, primary: bool, selected: bool) -> Color32 {
    let held = resp.is_pointer_button_down_on() && resp.hovered();
    let w = pixel(p);
    let mut r = aligned(p, rect);
    if (primary || resp.has_focus()) && r.width() > 8.0 * w && r.height() > 8.0 * w {
        let ring = if resp.has_focus() { ACCENT } else { INK };
        p.rect_stroke(r, 5, Stroke::new(2.0 * w, ring), StrokeKind::Inside);
        r = r.shrink(3.0 * w);
    }
    let fill = if held {
        PRESSED
    } else if selected && resp.hovered() {
        SELECTION_HOT
    } else if selected {
        SELECTION
    } else if resp.hovered() {
        LIGHT
    } else {
        FACE
    };
    p.rect(r, 2, fill, Stroke::new(w, INK), StrokeKind::Inside);
    let mut m = Mesh::default();
    let (a, b) = if held { (TEXT, MID) } else { (PAPER, SHADOW) };
    edge(&mut m, r.shrink(w), w, a, b);
    p.add(Shape::mesh(m));
    if held { PAPER } else { INK }
}

pub fn field(p: &Painter, r: Rect, focused: bool, hot: bool) {
    frame(p, r, PAPER, true);
    if focused || hot {
        let w = pixel(p);
        p.rect_stroke(
            aligned(p, r),
            0,
            Stroke::new(if focused { 2.0 * w } else { w }, if focused { ACCENT } else { ACCENT_EDGE }),
            StrokeKind::Inside,
        );
    }
}

pub fn choice(p: &Painter, center: Pos2, checked: bool, radio: bool, hot: bool, down: bool) {
    let r = aligned(p, Rect::from_center_size(center, Vec2::splat(14.0)));
    let w = pixel(p);
    let fill = if down {
        THUMB
    } else if hot {
        SELECTION
    } else {
        PAPER
    };
    if radio {
        let c = r.center();
        p.circle_filled(c, 7.0, INK);
        p.circle_filled(c, 7.0 - w, SHADOW);
        p.circle_filled(c + Vec2::splat(w * 0.5), 7.0 - 2.0 * w, fill);
        if checked {
            p.circle_filled(c, 3.5, INK);
        }
    } else {
        frame(p, r, fill, true);
        if checked {
            let a = r.min;
            p.add(Shape::line(
                vec![a + Vec2::new(3.0, 6.5), a + Vec2::new(6.0, 10.0), a + Vec2::new(11.2, 3.5)],
                Stroke::new((2.0 * w).max(1.75), INK),
            ));
        }
    }
    if hot {
        if radio {
            p.circle_stroke(r.center(), 7.0 + w * 1.5, Stroke::new(w, ACCENT));
        } else {
            p.rect_stroke(r.expand(w), 0, Stroke::new(w, ACCENT), StrokeKind::Outside);
        }
    }
}

pub fn tab(p: &Painter, rect: Rect, active: bool, hot: bool) {
    let top_inset = if active { 1.0 } else { 4.0 };
    let r = aligned(p, rect.with_min_y((rect.top() + top_inset).min(rect.bottom())));
    if !r.is_positive() {
        return;
    }
    let w = pixel(p);
    let fill = if active {
        FACE
    } else if hot {
        LIGHT
    } else {
        TRACK
    };
    let corners = CornerRadius { nw: 4, ne: 4, sw: 0, se: 0 };
    p.rect(r, corners, fill, Stroke::new(w, INK), StrokeKind::Inside);
    let mut m = Mesh::default();
    edge(&mut m, r.shrink(w), w, PAPER, SHADOW);
    if hot && r.width() > 6.0 * w && r.height() > 4.0 * w {
        m.add_colored_rect(
            Rect::from_min_max(
                Pos2::new(r.left() + 3.0 * w, r.top() + w),
                Pos2::new(r.right() - 3.0 * w, r.top() + 3.0 * w),
            ),
            ACCENT,
        );
    }
    if active && r.width() > 2.0 * w && r.height() > 2.0 * w {
        m.add_colored_rect(r.shrink2(Vec2::new(w, 0.0)).with_min_y(r.bottom() - 2.0 * w), fill);
    }
    if !m.is_empty() {
        p.add(Shape::mesh(m));
    }
}

pub fn bevel(m: &mut Mesh, r: Rect, fill: Color32, inset: bool, w: f32) {
    if !r.is_positive() {
        return;
    }
    m.add_colored_rect(r, fill);
    edge(m, r, w, INK, INK);
    let (a, b) = if inset { (SHADOW, PAPER) } else { (PAPER, SHADOW) };
    edge(m, r.shrink(w), w, a, b);
}

pub fn thumb(m: &mut Mesh, rect: Rect, vertical: bool, pen: Color32, ppp: f32) {
    let w = crate::win2k::line(ppp);
    let fill = if pen == HOT_PEN {
        SELECTION
    } else if pen == DOWN_PEN {
        ACCENT_EDGE
    } else {
        THUMB
    };
    bevel(m, rect, fill, false, w);
    let inner = rect.shrink(2.0 * w);
    if !inner.is_positive() {
        return;
    }
    edge(m, inner, w, SELECTION, ACCENT_EDGE);
    let axis = |x, y| {
        if vertical { Vec2::new(x, y) } else { Vec2::new(y, x) }
    };
    for i in 0..4 {
        let line = Rect::from_center_size(rect.center() + axis(0.0, (i as f32 - 1.5) * 3.0 - w * 0.5), axis(8.0, w))
            .round_to_pixels(ppp);
        let shine = line.translate(axis(0.0, w));
        if inner.contains_rect(line) && inner.contains_rect(shine) {
            m.add_colored_rect(line, ACCENT);
            m.add_colored_rect(shine, PAPER);
        }
    }
}

/// A slider along `rect` with its thumb at `x`.
pub fn slider(p: &Painter, rect: Rect, x: f32, resp: &Response) {
    let ppp = p.ctx().pixels_per_point();
    let w = pixel(p);
    let mut m = Mesh::default();
    let groove = Rect::from_center_size(rect.center(), Vec2::new(rect.width(), 6.0));
    bevel(&mut m, aligned(p, groove), TRACK, true, w);
    let pen = if resp.is_pointer_button_down_on() {
        DOWN_PEN
    } else if resp.hovered() || resp.has_focus() {
        HOT_PEN
    } else {
        THUMB_PEN
    };
    let knob = Rect::from_center_size(Pos2::new(x, rect.center().y), Vec2::new(12.0, 18.0));
    thumb(&mut m, aligned(p, knob), false, pen, ppp);
    p.add(Shape::mesh(m));
    if resp.has_focus() {
        p.rect_stroke(
            aligned(p, rect.expand2(Vec2::new(2.0, 1.0))),
            0,
            Stroke::new(2.0 * w, ACCENT),
            StrokeKind::Inside,
        );
    }
}

pub fn meter(p: &Painter, r: Rect, fraction: f32, color: Color32) {
    if !p.clip_rect().intersects(r) {
        return;
    }
    let (base, stripe, rim) = if color == ACCENT {
        (THUMB, ACCENT_EDGE, ACCENT)
    } else {
        (color.lerp_to_gamma(PAPER, 0.3), color, color.lerp_to_gamma(INK, 0.25))
    };
    let w = pixel(p);
    let mut m = Mesh::default();
    let r = aligned(p, r);
    m.add_colored_rect(r, TRACK);
    edge(&mut m, r, w, INK, INK);
    let inside = if r.height() > 2.0 * w { r.shrink(w) } else { r };
    let bar = aligned(p, inside.with_max_x(inside.left() + inside.width() * fraction.clamp(0.0, 1.0)));
    if bar.is_positive() {
        m.add_colored_rect(bar, base);
        let mut x = bar.left();
        let step = (2.0 / w).round().max(1.0) * w;
        while x < bar.right() {
            m.add_colored_rect(bar.with_min_x(x).with_max_x((x + step).min(bar.right())), stripe);
            x += 2.0 * step;
        }
        if bar.height() > 2.0 * w {
            edge(&mut m, bar, w, SELECTION, rim);
        }
    }
    p.add(Shape::mesh(m));
}

pub fn preview_bar(p: &Painter, r: Rect) {
    frame(p, r, FACE, false);
    let span = r.with_min_x(r.left() + 20.0).with_max_x(r.right() - 36.0);
    let gap = if r.width() >= 164.0 {
        let label = p.text(
            r.center(),
            egui::Align2::CENTER_CENTER,
            "hexu",
            crate::theme::ui_font(fastframe_fonts::Weight::Bold, 11.0),
            INK,
        );
        label.width() * 0.5 + 4.0
    } else {
        0.0
    };
    ridges(p, span, r.center().x, gap);
    for (x, kind) in [
        (r.left() + 11.0, WindowButton::Close),
        (r.right() - 27.0, WindowButton::MaximizeRestore),
        (r.right() - 11.0, WindowButton::Minimize),
    ] {
        caption(p, Rect::from_center_size(Pos2::new(x, r.center().y), Vec2::splat(14.0)), kind, false, false, false);
    }
}

pub fn preview(p: &Painter, r: Rect) {
    p.rect_filled(r, 0, ACCENT_EDGE);
    let window = r.shrink(6.0);
    frame(p, window, FACE, false);
    let bar = window.with_max_y(window.top() + 20.0);
    preview_bar(p, bar);
    let body = window.with_min_y(bar.bottom()).shrink(4.0);
    if body.height() > 10.0 {
        field(p, body, false, false);
        let row = body.shrink(3.0);
        p.rect_filled(row.with_max_y(row.top() + 6.0), 0, SELECTION);
        for i in 0..3 {
            let y = row.top() + 2.0 + i as f32 * 8.0;
            if y + 2.0 < row.bottom() {
                p.rect_filled(
                    Rect::from_min_size(Pos2::new(row.left() + 3.0, y), Vec2::new(row.width() * 0.5, 2.0)),
                    0,
                    TEXT,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caption_batches_bevels_into_single_mesh() {
        let ctx = egui::Context::default();
        for kind in [WindowButton::Close, WindowButton::MaximizeRestore, WindowButton::Minimize] {
            for (hot, held) in [(false, false), (true, false), (true, true)] {
                let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                    let r = Rect::from_min_size(Pos2::new(10.0, 10.0), Vec2::splat(16.0));
                    caption(ui.painter(), r, kind, hot, held, false);
                });
                out.textures_delta.clear();
                assert_eq!(out.shapes.len(), 1, "{kind:?} caption must emit one batched mesh");
                let Shape::Mesh(mesh) = &out.shapes[0].shape else {
                    panic!("expected batched mesh for {kind:?} caption");
                };
                assert!(mesh.is_valid() && !mesh.is_empty());
            }
        }
    }

    #[test]
    fn no_platinum_surface_collides_with_scrollbar_pens() {
        let p = crate::theme::Palette::for_theme(crate::theme::ThemeKind::MacOs9);
        let surfaces = [
            p.surface0,
            p.surface1,
            p.surface2,
            p.surface3,
            p.surface4,
            p.surface_sidebar,
            p.surface_hover,
            p.surface_selected,
            p.border,
            p.border_accent,
            p.border_focus,
        ];
        for pen in [TRACK_PEN, THUMB_PEN, HOT_PEN, DOWN_PEN] {
            assert!(!surfaces.contains(&pen), "surface collides with pen {pen:?}");
        }
    }

    #[test]
    fn platinum_controls_stay_valid_across_dpi_scales_and_tiny_rects() {
        for ppp in [1.0_f32, 1.25, 1.5, 2.0] {
            let w = crate::win2k::line(ppp);
            let tiny = Rect::from_min_size(Pos2::new(5.0, 5.0), Vec2::splat(1.0));
            assert!(group(tiny, FACE, w).is_valid());
            let mut m = Mesh::default();
            thumb(&mut m, Rect::from_min_size(Pos2::ZERO, Vec2::new(16.0, 40.0)), true, THUMB_PEN, ppp);
            assert!(m.is_valid() && !m.is_empty());
        }
    }
}
