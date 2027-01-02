//! NeXTSTEP window chrome and controls.
//!
//! The four grays are those of a NeXT display: black, 1/3, 2/3 and white. Controls are raised out of
//! or sunk into light gray with lines of one pixel, and what is selected or held down turns white.
//! Borders use the pens of [`win2k`], which turns them into bevels in [`TONES`] at the end of a frame.

use crate::ui::titlebar::WindowButton;
use crate::win2k::{self, Edge, Tones, line, rgb};
use egui::emath::GuiRounding as _;
use egui::{Color32, Mesh, Painter, Pos2, Rect, Response, Shape, Stroke, StrokeKind, Vec2};
use std::cell::Cell;

pub const FACE: Color32 = rgb(0xAA_AA_AA);
pub const DARK: Color32 = rgb(0x55_55_55);
pub const INK: Color32 = Color32::BLACK;
pub const PAPER: Color32 = Color32::WHITE;
/// The background of the workspace.
pub const DESKTOP: Color32 = rgb(0x55_55_77);
/// What the pointer is on. NeXTSTEP has no such state.
pub const LIGHT: Color32 = rgb(0xC4_C4_C4);
/// A selected control that the pointer is on.
const PAPER_HOT: Color32 = rgb(0xE4_E4_E4);
/// A tab behind the active one.
pub const RECESSED: Color32 = rgb(0x99_99_99);
/// Links and marks that need a hue: [`DESKTOP`], dark enough for small text on [`FACE`].
pub const ACCENT: Color32 = rgb(0x2A_2A_72);

/// The track and the knob of a scroll bar, as egui paints them. No surface has these colors.
pub const TRACK_PEN: Color32 = rgb(0xAA_AA_A9);
pub const KNOB_PEN: Color32 = rgb(0xAA_AA_AB);
pub const HOT_PEN: Color32 = rgb(0xC4_C4_C5);
pub const DOWN_PEN: Color32 = rgb(0xE4_E4_E5);

pub const TONES: Tones = Tones {
    face: FACE,
    hilight: PAPER,
    shadow: DARK,
    dk_shadow: INK,
    window: PAPER,
    info: PAPER,
    frame: INK,
};

/// Height of the title bar.
pub const BAR_HEIGHT: f32 = 24.0;

/// Distance of the notches of the resize bar from its ends.
const NOTCH: f32 = 28.0;

thread_local! {
    static ACTIVE: Cell<bool> = const { Cell::new(false) };
}

pub fn set_active(active: bool) {
    ACTIVE.set(active);
}

/// Whether this frame is drawn in the NeXTSTEP theme, for code that has no palette at hand.
pub fn is_active() -> bool {
    ACTIVE.get()
}

/// What differs from the style of Windows 2000, which is applied before.
pub fn style(style: &mut egui::Style) {
    let v = &mut style.visuals;
    v.extreme_bg_color = TRACK_PEN;
    // White on dark gray, as the light gray of NeXTSTEP cannot be seen on its own panels.
    v.selection.bg_fill = DARK;
    v.selection.stroke = Stroke::new(1.0, PAPER);
    v.widgets.noninteractive.bg_fill = FACE;
    v.widgets.inactive.bg_fill = KNOB_PEN;
    v.widgets.hovered.bg_fill = HOT_PEN;
    v.widgets.active.bg_fill = DOWN_PEN;
    v.widgets.open.bg_fill = KNOB_PEN;
}

fn aligned(p: &Painter, r: Rect) -> Rect {
    r.round_to_pixels(p.ctx().pixels_per_point())
}

/// Paints `r` filled with `fill` inside `edge`.
pub fn frame(p: &Painter, r: Rect, fill: Color32, edge: Edge) {
    p.add(Shape::mesh(win2k::bevel_in(&TONES, r, fill, edge, p.ctx().pixels_per_point())));
}

/// A one-pixel frame that marks the keyboard focus on a control with the fill of [`FACE`] or white.
fn focus(p: &Painter, r: Rect) {
    p.rect_stroke(aligned(p, r), 0, Stroke::new(line(p.ctx().pixels_per_point()), INK), StrokeKind::Inside);
}

/// Paints a push button. Held or `selected`, it is sunken and white. The main action has a black
/// frame around it.
pub fn button(p: &Painter, rect: Rect, resp: &Response, primary: bool, selected: bool) {
    let held = resp.is_pointer_button_down_on() && resp.hovered();
    let w = line(p.ctx().pixels_per_point());
    let mut r = aligned(p, rect);
    if primary {
        frame(p, r, FACE, Edge::Flat);
        r = r.shrink(w);
    }
    let fill = match (held || selected, resp.hovered()) {
        (true, true) if !held => PAPER_HOT,
        (true, _) => PAPER,
        (false, true) => LIGHT,
        (false, false) => FACE,
    };
    frame(p, r, fill, if held || selected { Edge::Pressed } else { Edge::Raised });
    if resp.has_focus() {
        let inner = r.shrink(3.0 * w);
        if inner.is_positive() {
            focus(p, inner);
        }
    }
}

/// Paints a white field for text.
pub fn field(p: &Painter, r: Rect, focused: bool, hot: bool) {
    frame(p, r, PAPER, Edge::Sunken);
    let w = line(p.ctx().pixels_per_point());
    if focused || hot {
        let stroke = if focused { Stroke::new(2.0 * w, INK) } else { Stroke::new(w, DARK) };
        p.rect_stroke(aligned(p, r), 0, stroke, StrokeKind::Inside);
    }
}

/// Paints a raised box with a check mark, or a round mark with a dot. `hot` is what has the pointer
/// or the focus.
pub fn choice(p: &Painter, center: Pos2, checked: bool, radio: bool, hot: bool, down: bool) {
    let ppp = p.ctx().pixels_per_point();
    let r = aligned(p, Rect::from_center_size(center, Vec2::splat(14.0)));
    if radio {
        p.add(win2k::round_mark(&TONES, r.center(), checked, ppp));
    } else {
        let fill = if down { PAPER } else if hot { LIGHT } else { FACE };
        frame(p, r, fill, if down { Edge::Pressed } else { Edge::Raised });
        if checked {
            win2k::paint_glyph(p, win2k::Glyph::Tick, r.center(), INK);
        }
    }
    if hot {
        focus(p, r.expand(2.0 * line(ppp)));
    }
}

/// Paints the tab of a sheet that starts at the bottom of `rect`. The active one covers its edge.
pub fn tab(p: &Painter, rect: Rect, active: bool, hot: bool) {
    let w = line(p.ctx().pixels_per_point());
    let top_inset = if active { 1.0 } else { 4.0 };
    let mut r = aligned(p, rect.with_min_y((rect.top() + top_inset).min(rect.bottom())));
    let fill = if active { FACE } else if hot { LIGHT } else { RECESSED };
    if active {
        r.max.y += w;
    }
    if r.width() < 3.0 * w || r.height() < 3.0 * w {
        return;
    }
    let mut mesh = Mesh::default();
    mesh.add_colored_rect(r, fill);
    mesh.add_colored_rect(Rect::from_min_max(r.min, Pos2::new(r.right() - w, r.top() + w)), PAPER);
    mesh.add_colored_rect(Rect::from_min_max(Pos2::new(r.left(), r.top() + w), Pos2::new(r.left() + w, r.bottom())), PAPER);
    mesh.add_colored_rect(
        Rect::from_min_max(Pos2::new(r.right() - 2.0 * w, r.top() + w), Pos2::new(r.right() - w, r.bottom())),
        DARK,
    );
    mesh.add_colored_rect(r.with_min_x(r.right() - w), INK);
    if hot {
        let mark = Rect::from_min_max(r.min + Vec2::splat(w), Pos2::new(r.right() - 2.0 * w, r.top() + 3.0 * w));
        if mark.is_positive() {
            mesh.add_colored_rect(mark, INK);
        }
    }
    p.add(Shape::mesh(mesh));
}

/// Paints the mark of a button that opens a list: a small raised block with a shadow.
pub fn pop_up_mark(p: &Painter, center: Pos2) {
    let ppp = p.ctx().pixels_per_point();
    let w = line(ppp);
    let block = Rect::from_center_size(center, Vec2::new(9.0, 6.0) * w).round_to_pixels(ppp);
    let mut mesh = Mesh::default();
    mesh.add_colored_rect(block.translate(Vec2::splat(2.0 * w)), DARK);
    mesh.append(win2k::bevel_in(&TONES, block, FACE, Edge::RaisedThin, ppp));
    mesh.add_colored_rect(block.with_min_y(block.bottom() - w), INK);
    mesh.add_colored_rect(block.with_min_x(block.right() - w), INK);
    p.add(Shape::mesh(mesh));
}

pub fn meter(p: &Painter, r: Rect, fraction: f32, color: Color32) {
    if !p.clip_rect().intersects(r) {
        return;
    }
    let ppp = p.ctx().pixels_per_point();
    let r = aligned(p, r);
    let mut mesh = win2k::bevel_in(&TONES, r, PAPER, Edge::SunkenThin, ppp);
    let inside = if r.height() > 3.0 * line(ppp) { r.shrink(line(ppp)) } else { r };
    let end = inside.left() + inside.width() * fraction.clamp(0.0, 1.0);
    let bar = inside.with_max_x(end).round_to_pixels(ppp);
    if bar.is_positive() {
        mesh.add_colored_rect(bar, color);
    }
    p.add(Shape::mesh(mesh));
}

/// A slider along `rect` with its knob at `x`.
pub fn slider(p: &Painter, rect: Rect, x: f32, resp: &Response) {
    let groove = Rect::from_center_size(rect.center(), Vec2::new(rect.width(), 8.0));
    frame(p, groove, FACE, Edge::Sunken);
    win2k::paint_dither(p, aligned(p, groove).shrink(2.0 * line(p.ctx().pixels_per_point())), DARK);
    let fill = if resp.is_pointer_button_down_on() {
        PAPER_HOT
    } else if resp.hovered() {
        LIGHT
    } else {
        FACE
    };
    let mut mesh = Mesh::default();
    let at = Rect::from_center_size(Pos2::new(x, rect.center().y), Vec2::new(20.0, 16.0));
    add_knob(&mut mesh, aligned(p, at), fill, p.ctx().pixels_per_point());
    p.add(Shape::mesh(mesh));
    if resp.has_focus() {
        focus(p, rect.expand2(Vec2::new(2.0, 1.0)));
    }
}

/// The dimple of a knob: `#` black, `+` dark gray, `o` white.
const DIMPLE: [&str; 6] = [" ###+ ", "##+   ", "#+  o ", "#+ ooo", "+ oooo", "  ooo "];

fn add_knob(mesh: &mut Mesh, rect: Rect, fill: Color32, ppp: f32) {
    let w = line(ppp);
    mesh.append(win2k::bevel_in(&TONES, rect, fill, Edge::Raised, ppp));
    if rect.size().min_elem() < 12.0 * w {
        return;
    }
    let min = (rect.center() - Vec2::splat(3.0 * w)).round_to_pixels(ppp);
    for (mark, color) in [('#', INK), ('+', DARK), ('o', PAPER)] {
        win2k::add_rows(mesh, &DIMPLE, mark, min, color, w);
    }
}

const UP: [&str; 7] = ["    #    ", "    #    ", "   ###   ", "   ###   ", "  #####  ", "  #####  ", " ####### "];

/// Adds what lies on the track of a scroll bar: two arrow buttons, of which `down` is held, and the
/// knob, which egui painted in `pen`.
pub fn add_scroller(mesh: &mut Mesh, bar: &win2k::Bar, down: Option<bool>, pen: Color32, ppp: f32) {
    let w = line(ppp);
    for (rect, on) in [(bar.back(), false), (bar.on(), true)] {
        let held = down == Some(on);
        let (fill, edge) = if held { (PAPER, Edge::Pressed) } else { (FACE, Edge::Raised) };
        mesh.append(win2k::bevel_in(&TONES, rect, fill, edge, ppp));
        let (columns, rows) = (UP[0].len() as f32, UP.len() as f32);
        let size = if bar.vertical() { Vec2::new(columns, rows) } else { Vec2::new(rows, columns) } * w;
        let min = (rect.center() - size * 0.5).round_to_pixels(ppp);
        for (y, row) in UP.iter().enumerate() {
            let y = if on { UP.len() - 1 - y } else { y } as f32;
            let (from, len) = (row.len() - row.trim_start().len(), row.trim().len());
            let (at, size) = (Vec2::new(from as f32, y), Vec2::new(len as f32, 1.0));
            let turn = |v: Vec2| if bar.vertical() { v } else { v.yx() };
            mesh.add_colored_rect(Rect::from_min_size(min + turn(at) * w, turn(size) * w), INK);
        }
    }
    let fill = match pen {
        HOT_PEN => LIGHT,
        DOWN_PEN => PAPER_HOT,
        _ => FACE,
    };
    if bar.thumb().is_positive() {
        add_knob(mesh, bar.thumb(), fill, ppp);
    }
}

const MINIATURIZE: [&str; 8] =
    ["#########", "#########", "#       #", "#       #", "#       #", "#       #", "#       #", "#########"];
const ZOOM: [&str; 9] = [
    "####     ", "##       ", "# #      ", "#  #     ", "         ", "     #  #", "      # #", "       ##", "     ####",
];
const RESTORE: [&str; 9] = [
    "#        ", " #  #    ", "  # #    ", " ####    ", "         ", "    #### ", "    # #  ", "    #  # ", "        #",
];
const CLOSE: [&str; 9] = [
    "#       #", "##     ##", " ##   ## ", "  ## ##  ", "   ###   ", "  ## ##  ", " ##   ## ", "##     ##", "#       #",
];

/// Paints a square button of the title bar.
pub fn caption(p: &Painter, rect: Rect, kind: WindowButton, maximized: bool, hot: bool, held: bool, focused: bool) {
    let ppp = p.ctx().pixels_per_point();
    let w = line(ppp);
    let r = aligned(p, rect);
    let fill = if held { PAPER } else if hot { LIGHT } else { FACE };
    let mut mesh = win2k::bevel_in(&TONES, r, fill, if held { Edge::Pressed } else { Edge::Raised }, ppp);
    let rows: &[&str] = match kind {
        WindowButton::Minimize => &MINIATURIZE,
        WindowButton::MaximizeRestore if maximized => &RESTORE,
        WindowButton::MaximizeRestore => &ZOOM,
        WindowButton::Close => &CLOSE,
    };
    let min = (r.center() - Vec2::new(rows[0].len() as f32, rows.len() as f32) * 0.5 * w)
        .round_to_pixels(ppp);
    win2k::add_rows(&mut mesh, rows, '#', min, INK, w);
    p.add(Shape::mesh(mesh));
    if focused {
        // White, as the bar around the button is black while the window has the focus.
        p.rect_stroke(r.expand(2.0 * w), 0, Stroke::new(w, INK), StrokeKind::Inside);
        p.rect_stroke(r.expand(w), 0, Stroke::new(w, PAPER), StrokeKind::Inside);
    }
}

/// Paints the title bar: black while the window is active, light gray otherwise.
pub fn title_bar(p: &Painter, bar: Rect, active: bool) {
    let w = line(p.ctx().pixels_per_point());
    let r = aligned(p, bar);
    if !r.is_positive() {
        return;
    }
    let (fill, light) = if active { (INK, FACE) } else { (FACE, PAPER) };
    let mut mesh = Mesh::default();
    mesh.add_colored_rect(r, INK);
    if r.width() >= 4.0 * w && r.height() >= 4.0 * w {
        let inner = r.shrink(w);
        mesh.add_colored_rect(inner, DARK);
        mesh.add_colored_rect(Rect::from_min_max(inner.min, inner.max - Vec2::splat(w)), light);
        mesh.add_colored_rect(inner.shrink(w), fill);
    }
    p.add(Shape::mesh(mesh));
}

/// Paints the frame of the window. A window that can be resized has a bar with two notches along its
/// bottom edge, `strip` high.
pub fn window(p: &Painter, window: Rect, strip: Option<f32>) {
    let ppp = p.ctx().pixels_per_point();
    let w = line(ppp);
    let r = aligned(p, window);
    let mut mesh = win2k::bevel_in(&TONES, r, FACE, Edge::Flat, ppp);
    if let Some(height) = strip {
        let bar = r.shrink(w).with_min_y(r.bottom() - height).round_to_pixels(ppp);
        if bar.width() > 2.0 * w && bar.height() >= w {
            mesh.add_colored_rect(bar.with_max_y(bar.top() + w), PAPER);
            let inset = NOTCH.min((r.width() * 0.25).floor());
            if inset >= 3.0 * w {
                for x in [r.left() + inset, r.right() - inset] {
                    let notch = Rect::from_min_max(Pos2::new(x, bar.top()), Pos2::new(x + w, bar.bottom())).round_to_pixels(ppp);
                    mesh.add_colored_rect(notch, DARK);
                    mesh.add_colored_rect(notch.translate(Vec2::new(w, 0.0)), PAPER);
                }
            }
        }
    }
    p.add(Shape::mesh(mesh));
}

pub fn preview_bar(p: &Painter, r: Rect) {
    title_bar(p, r, true);
    if r.width() >= 164.0 {
        let font = crate::theme::ui_font(fastframe_fonts::Weight::Bold, 11.0);
        p.text(r.center(), egui::Align2::CENTER_CENTER, "hexu", font, PAPER);
    }
    for (x, kind) in [
        (r.left() + 12.0, WindowButton::Minimize),
        (r.left() + 29.0, WindowButton::MaximizeRestore),
        (r.right() - 12.0, WindowButton::Close),
    ] {
        let button = Rect::from_center_size(Pos2::new(x, r.center().y), Vec2::splat(15.0));
        caption(p, button, kind, false, false, false, false);
    }
}

/// A miniature of the window of this theme.
pub fn preview(p: &Painter, r: Rect) {
    p.rect_filled(r, 0, DESKTOP);
    let shape = r.shrink(6.0);
    window(p, shape, Some(4.0));
    let bar = shape.with_max_y(shape.top() + 20.0);
    preview_bar(p, bar);
    let body = Rect::from_min_max(Pos2::new(shape.left(), bar.bottom()), shape.max - Vec2::new(0.0, 4.0)).shrink(3.0);
    if body.height() < 10.0 {
        return;
    }
    let (list, page) = body.split_left_right_at_fraction(0.34);
    frame(p, list.with_max_x(list.right() - 2.0), FACE, Edge::Sunken);
    frame(p, page, PAPER, Edge::Sunken);
    let mut mesh = Mesh::default();
    mesh.add_colored_rect(Rect::from_min_size(list.min + Vec2::new(2.0, 9.0), Vec2::new(list.width() - 6.0, 8.0)), PAPER);
    for (part, share) in [(list, 0.5), (page, 0.7)] {
        for i in 0..3 {
            let min = part.min + Vec2::new(6.0, 4.0 + i as f32 * 8.0);
            let text = Rect::from_min_size(min, Vec2::new((part.width() * share).round(), 2.0));
            if text.bottom() < part.bottom() - 2.0 {
                mesh.add_colored_rect(text, INK);
            }
        }
    }
    p.add(Shape::mesh(mesh));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{Palette, ThemeKind, contrast};
    use crate::ui::titlebar::{TitlebarVisual, titlebar_layout};

    #[test]
    fn the_name_and_its_aliases_select_the_theme() {
        let kind = ThemeKind::NextStep;
        assert_eq!(serde_json::to_value(kind).unwrap(), "nextStep");
        for name in ["nextstep", "next-step", "next", "openstep", "nextStep"] {
            assert_eq!(ThemeKind::from_name(name), Some(kind), "{name}");
            assert_eq!(serde_json::from_value::<ThemeKind>(name.into()).unwrap(), kind, "{name}");
        }
        assert_eq!(ThemeKind::from_name(kind.name()), Some(kind));
    }

    #[test]
    fn everything_on_the_panels_is_readable() {
        let p = Palette::for_theme(ThemeKind::NextStep);
        assert!(p.nextstep && p.classic_controls() && !p.has_classic_font());
        assert!(!p.dark && !p.win2k && !p.winxp && !p.macos9);
        let text = [
            p.foreground, p.foreground_muted, p.foreground_extra_muted, p.accent, p.accent_bright, p.destructive,
            p.status_success, p.status_danger, p.status_warning, p.status_merged,
        ];
        for surface in [FACE, LIGHT, PAPER, PAPER_HOT] {
            for color in text {
                assert!(contrast(color, surface) >= 4.5, "{color:?} on {surface:?}");
            }
        }
        for token in crate::highlight::Token::ALL {
            for fill in [Color32::TRANSPARENT, p.diff_add_bg, p.diff_del_bg] {
                for surface in [FACE, PAPER] {
                    let ratio = contrast(token.color(&p), surface.blend(fill));
                    assert!(ratio >= 4.5, "{token:?} on {surface:?} with {fill:?}: {ratio}");
                }
            }
        }
        for dot in [p.dot_running, p.dot_rate_limit, p.dot_warning, p.dot_danger, p.dot_success, p.dot_idle] {
            assert!(contrast(dot, FACE) >= 3.0, "{dot:?}");
        }
        for (bar, ink) in [(INK, PAPER), (FACE, INK), (RECESSED, p.foreground_muted)] {
            assert!(contrast(bar, ink) >= 4.5, "{bar:?}");
        }
        assert!(contrast(INK, FACE) >= 3.0, "the focus frame");
    }

    #[test]
    fn miniaturize_is_at_the_left_and_close_at_the_right() {
        let window = Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 700.0));
        let layout = titlebar_layout(window, TitlebarVisual::NextStep, BAR_HEIGHT, true);
        let [miniaturize, zoom, close] = layout.buttons;
        assert_eq!((miniaturize.kind, close.kind), (WindowButton::Minimize, WindowButton::Close));
        assert!(miniaturize.rect.right() < zoom.rect.left() && zoom.rect.right() < layout.drag_rect.left());
        assert!(layout.drag_rect.right() < close.rect.left());
        assert_eq!(layout.title_rect.center().x, layout.bar.center().x);
        for button in layout.buttons {
            assert_eq!(button.rect.width(), button.rect.height());
        }
    }

    #[test]
    fn hover_focus_and_press_change_every_control() {
        let ctx = egui::Context::default();
        let rect = Rect::from_min_size(Pos2::new(20.0, 20.0), Vec2::new(120.0, 26.0));
        let id = egui::Id::unique("control");
        // Draws all controls in the state after `events`.
        let drawn = |time: f64, events: Vec<egui::Event>, focused: bool| {
            let input = egui::RawInput {
                time: Some(time),
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::splat(200.0))),
                events,
                ..Default::default()
            };
            let mut looks = Vec::new();
            let mut out = ctx.run_ui(input, |ui| {
                let resp = ui.interact(rect, id, egui::Sense::click());
                ui.memory_mut(|m| if focused { m.request_focus(id) } else { m.surrender_focus(id) });
                let (hot, focus) = (resp.hovered(), resp.has_focus());
                let held = resp.is_pointer_button_down_on();
                let p = ui.painter();
                let mut look = |draw: &dyn Fn(&Painter)| {
                    let count = || p.ctx().graphics(|g| g.get(p.layer_id()).map_or(0, |list| list.next_idx().0));
                    let from = count();
                    draw(p);
                    let shapes = p.ctx().graphics(|g| {
                        let list = g.get(p.layer_id()).unwrap();
                        list.all_entries().skip(from).map(|clipped| format!("{:?}", clipped.shape)).collect::<String>()
                    });
                    looks.push(shapes);
                };
                look(&|p| button(p, rect, &resp, false, false));
                look(&|p| button(p, rect, &resp, true, false));
                look(&|p| button(p, rect, &resp, false, true));
                look(&|p| slider(p, rect, 60.0, &resp));
                look(&|p| choice(p, rect.center(), true, false, hot || focus, held));
                look(&|p| choice(p, rect.center(), true, true, hot || focus, held));
                look(&|p| field(p, rect, focus, hot));
                look(&|p| caption(p, rect, WindowButton::Close, false, hot, held, focus));
            });
            out.textures_delta.clear();
            looks
        };
        let moved = |x: f32| egui::Event::PointerMoved(Pos2::new(x, 30.0));
        drawn(0.0, vec![moved(190.0)], false);
        let plain = drawn(0.1, Vec::new(), false);
        drawn(0.2, Vec::new(), true);
        let focused = drawn(0.3, Vec::new(), true);
        drawn(0.4, vec![moved(60.0)], false);
        let hovered = drawn(0.5, Vec::new(), false);
        for (i, plain) in plain.iter().enumerate() {
            assert_ne!(plain, &focused[i], "focus of control {i}");
            assert_ne!(plain, &hovered[i], "hover of control {i}");
        }
    }

    #[test]
    fn a_control_has_the_bevel_of_the_reference() {
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::splat(20.0));
        let color = |mesh: &Mesh, x: f32, y: f32| {
            let quads = mesh.vertices.as_chunks::<4>().0.iter().rev();
            let mut at = quads.filter(|q| Rect::from_two_pos(q[0].pos, q[3].pos).contains(Pos2::new(x, y)));
            at.next().map(|quad| quad[0].color).unwrap()
        };
        let diagonal = |edge| {
            let mesh = win2k::bevel_in(&TONES, rect, FACE, edge, 1.0);
            [0.5, 1.5, 10.0, 18.5, 19.5].map(|at| color(&mesh, at, at))
        };
        assert_eq!(diagonal(Edge::Raised), [PAPER, FACE, FACE, DARK, INK]);
        assert_eq!(diagonal(Edge::Sunken), [DARK, INK, FACE, FACE, PAPER]);
        assert_eq!(diagonal(Edge::Window), [INK, PAPER, FACE, DARK, INK]);
    }

    #[test]
    fn no_nextstep_surface_collides_with_scrollbar_pens() {
        let p = Palette::for_theme(ThemeKind::NextStep);
        let surfaces = [
            p.surface0,
            p.surface1,
            p.surface2,
            p.surface3,
            p.surface4,
            p.surface_sidebar,
            p.surface_hover,
            p.surface_selected,
        ];
        for pen in [TRACK_PEN, KNOB_PEN, HOT_PEN, DOWN_PEN] {
            assert!(!surfaces.contains(&pen), "surface collides with pen {pen:?}");
        }
    }

    #[test]
    fn narrow_window_and_tabs_keep_valid_geometry_across_dpi() {
        let ctx = egui::Context::default();
        for ppp in [1.0_f32, 1.25, 1.5, 2.0] {
            let input = egui::RawInput {
                viewports: [(
                    egui::ViewportId::ROOT,
                    egui::ViewportInfo { native_pixels_per_point: Some(ppp), ..Default::default() },
                )]
                .into_iter()
                .collect(),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                window(ui.painter(), Rect::from_min_size(Pos2::ZERO, Vec2::new(40.0, 30.0)), Some(4.0));
                title_bar(ui.painter(), Rect::from_min_size(Pos2::ZERO, Vec2::new(40.0, 20.0)), true);
                tab(ui.painter(), Rect::from_min_size(Pos2::new(0.0, 25.0), Vec2::new(60.0, 22.0)), true, true);
                tab(ui.painter(), Rect::from_min_size(Pos2::new(62.0, 25.0), Vec2::new(60.0, 22.0)), false, true);
            });
            out.textures_delta.clear();
            for clipped in &out.shapes {
                if let Shape::Mesh(mesh) = &clipped.shape {
                    assert!(mesh.is_valid(), "invalid mesh at ppp={ppp}");
                }
            }
        }
    }
}
