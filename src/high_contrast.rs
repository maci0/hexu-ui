//! The High Contrast themes, for people with low vision.
//!
//! All text has a contrast of at least [`TEXT`] on the surfaces it is on, disabled text included.
//! What other themes tell by a faint tint has a line around it here: hover, selection, badges and
//! the tracks of meters. Those fills are colors of their own, and [`dress`] finds them by that, as
//! `win2k` finds its pens. It also makes the line around what has the keyboard focus thicker.

use crate::highlight::Token;
use crate::theme::{Palette, ThemeKind, contrast};
use egui::epaint::ClippedShape;
use egui::layers::ShapeIdx;
use egui::{Color32, Context, LayerId, Painter, Rect, Shape, Stroke, StrokeKind};
use std::cell::Cell;

/// The least contrast of text, as WCAG asks for in its level AAA.
pub const TEXT: f32 = 7.0;
/// How opaque a disabled control is. Text on it still reaches [`TEXT`], so it also has a dashed
/// outline, see [`paint_unavailable`].
pub const DISABLED_ALPHA: f32 = 0.9;
/// The width of the line around what has the keyboard focus, and around what is selected.
pub const FOCUS_WIDTH: f32 = 3.0;
const SELECTED_WIDTH: f32 = 2.0;
/// Bars and marks thinner than this get no line around them.
const LEAST_BOX: f32 = 5.0;

thread_local! {
    /// The theme in use, if it is one of these.
    static ACTIVE: Cell<Option<ThemeKind>> = const { Cell::new(None) };
}

pub fn is_active() -> bool {
    ACTIVE.get().is_some()
}

/// Follows the palette of the frame.
pub fn set_active(p: &Palette) {
    let kind = if p.dark { ThemeKind::HighContrastDark } else { ThemeKind::HighContrastLight };
    ACTIVE.set(p.high_contrast.then_some(kind));
}

const fn rgb(value: u32) -> Color32 {
    let [_, r, g, b] = value.to_be_bytes();
    Color32::from_rgb(r, g, b)
}

pub const DARK_SWATCH: Color32 = rgb(0x1A_EB_FF);
pub const LIGHT_SWATCH: Color32 = rgb(0x00_38_9E);

/// White on black, with cyan for actions and yellow for the keyboard focus.
pub const fn dark(base: Palette) -> Palette {
    Palette {
        dark: true,
        high_contrast: true,
        swatch: DARK_SWATCH,
        surface0: rgb(0x00_00_00),
        surface_sidebar: rgb(0x00_00_00),
        surface1: rgb(0x0D_0D_0D),
        surface2: rgb(0x1A_1A_1A),
        surface3: rgb(0x2B_2B_2B),
        surface4: rgb(0x40_40_40),
        surface_hover: rgb(0x2B_2B_2C),
        surface_sidebar_hover: rgb(0x2B_2B_2C),
        surface_selected: rgb(0x00_2E_6B),
        surface_sidebar_selected: rgb(0x00_2E_6B),
        border: rgb(0xB0_B0_B0),
        border_accent: rgb(0xFF_FF_FF),
        border_focus: rgb(0xFF_FF_00),
        tree_guide: rgb(0xB0_B0_B0),
        foreground: rgb(0xFF_FF_FF),
        foreground_muted: rgb(0xE6_E6_E6),
        foreground_extra_muted: rgb(0xD4_D4_D4),
        accent: DARK_SWATCH,
        accent_hover: rgb(0x8C_F5_FF),
        accent_bright: DARK_SWATCH,
        accent_foreground: rgb(0x00_00_00),
        destructive: rgb(0xA8_00_00),
        status_success: rgb(0x6B_FF_8F),
        status_danger: rgb(0xFF_B0_B0),
        status_warning: rgb(0xFF_C1_4D),
        status_merged: rgb(0xDC_B8_FF),
        dot_running: rgb(0x9C_CF_FF),
        dot_warning: rgb(0xFF_C1_4D),
        dot_rate_limit: rgb(0xFF_9C_F0),
        dot_danger: rgb(0xFF_B0_B0),
        dot_success: rgb(0x6B_FF_8F),
        dot_idle: rgb(0xC4_C4_C4),
        diff_add_text: rgb(0x6B_FF_8F),
        diff_del_text: rgb(0xFF_B0_B0),
        diff_add_bg: rgb(0x00_33_12),
        diff_del_bg: rgb(0x4A_00_0A),
        ..base
    }
}

/// Black on white, with dark blue for actions and magenta for the keyboard focus.
pub const fn light(base: Palette) -> Palette {
    Palette {
        dark: false,
        high_contrast: true,
        swatch: LIGHT_SWATCH,
        surface0: rgb(0xFF_FF_FF),
        surface_sidebar: rgb(0xFF_FF_FF),
        surface1: rgb(0xFF_FF_FF),
        surface2: rgb(0xF2_F2_F2),
        surface3: rgb(0xE0_E0_E0),
        surface4: rgb(0xCC_CC_CC),
        surface_hover: rgb(0xE4_E4_E5),
        surface_sidebar_hover: rgb(0xE4_E4_E5),
        surface_selected: rgb(0xCC_E4_FF),
        surface_sidebar_selected: rgb(0xCC_E4_FF),
        border: rgb(0x4D_4D_4D),
        border_accent: rgb(0x00_00_00),
        border_focus: rgb(0xB0_00_8A),
        tree_guide: rgb(0x4D_4D_4D),
        foreground: rgb(0x00_00_00),
        foreground_muted: rgb(0x1F_1F_1F),
        foreground_extra_muted: rgb(0x33_33_33),
        accent: LIGHT_SWATCH,
        accent_hover: rgb(0x00_26_70),
        accent_bright: LIGHT_SWATCH,
        accent_foreground: rgb(0xFF_FF_FF),
        destructive: rgb(0xA8_00_00),
        status_success: rgb(0x00_4B_18),
        status_danger: rgb(0x91_00_00),
        status_warning: rgb(0x66_33_00),
        status_merged: rgb(0x5A_1A_9E),
        dot_running: rgb(0x00_3D_8F),
        dot_warning: rgb(0x66_33_00),
        dot_rate_limit: rgb(0x85_00_6B),
        dot_danger: rgb(0x91_00_00),
        dot_success: rgb(0x00_4B_18),
        dot_idle: rgb(0x3D_3D_3D),
        diff_add_text: rgb(0x00_4B_18),
        diff_del_text: rgb(0x91_00_00),
        diff_add_bg: rgb(0xCF_F5_D8),
        diff_del_bg: rgb(0xFF_DE_DE),
        ..base
    }
}

/// The fill behind selected text.
pub const fn text_selection(p: &Palette) -> Color32 {
    rgb(if p.dark { 0x00_50_A0 } else { 0x8C_C4_FF })
}

/// The fill of neutral badges and the tracks of meters.
pub const fn neutral(p: &Palette) -> Color32 {
    rgb(if p.dark { 0x1A_1A_1B } else { 0xF2_F2_F3 })
}

pub const fn token(token: Token, p: &Palette) -> Color32 {
    let (dark, light) = match token {
        Token::Plain => return p.foreground,
        Token::Comment => return p.foreground_extra_muted,
        Token::Added => return p.diff_add_text,
        Token::Removed => return p.diff_del_text,
        Token::Keyword => (0xFF_AA_A5, 0x8F_00_14),
        Token::Text => (0xA5_D6_FF, 0x0A_30_69),
        Token::Constant => (0x85_C5_FF, 0x00_3E_8C),
        Token::Function => (0xD9_B8_FF, 0x52_1A_9E),
        Token::Class => (0xFF_B3_6B, 0x6E_2A_00),
        Token::Tag => (0x7E_E7_87, 0x0B_4A_1D),
    };
    rgb(if p.dark { dark } else { light })
}

/// The terminal's 16 colors where it follows the theme. Black is for backgrounds.
pub const fn terminal_ansi(p: &Palette) -> [Color32; 16] {
    if p.dark {
        [
            p.surface3, rgb(0xFF_8F_8F), rgb(0x6B_FF_8F), rgb(0xFF_E0_4D), rgb(0x8F_BC_FF), rgb(0xF0_A3_FF),
            rgb(0x1A_EB_FF), rgb(0xE6_E6_E6), rgb(0xC4_C4_C4), rgb(0xFF_B0_B0), rgb(0xA8_FF_BD), rgb(0xFF_EE_99),
            rgb(0xB8_D6_FF), rgb(0xF7_C9_FF), rgb(0x99_F6_FF), rgb(0xFF_FF_FF),
        ]
    } else {
        [
            rgb(0x00_00_00), rgb(0x91_00_00), rgb(0x00_4B_18), rgb(0x66_33_00), rgb(0x00_38_9E), rgb(0x6E_00_8A),
            rgb(0x00_47_57), rgb(0x40_40_40), rgb(0x4D_4D_4D), rgb(0xA8_00_00), rgb(0x00_57_1C), rgb(0x75_3B_00),
            rgb(0x00_47_C2), rgb(0x85_00_A8), rgb(0x00_50_61), rgb(0x33_33_33),
        ]
    }
}

/// `fill` dark enough for the white letter on a project's square.
pub fn under_white(fill: Color32) -> Color32 {
    (0..=20)
        .map(|step| fill.lerp_to_gamma(Color32::BLACK, step as f32 * 0.05))
        .find(|fill| contrast(*fill, Color32::WHITE) >= TEXT)
        .unwrap_or(Color32::BLACK)
}

/// The dashed outline of a control that cannot be used now.
pub fn paint_unavailable(painter: &Painter, p: &Palette, rect: Rect) {
    let r = rect.shrink(0.5);
    let path = [r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom(), r.left_top()];
    painter.extend(Shape::dashed_line(&path, Stroke::new(1.0, p.border_accent), 4.0, 3.0));
}

pub fn style(style: &mut egui::Style, p: &Palette) {
    let v = &mut style.visuals;
    v.disabled_alpha = DISABLED_ALPHA;
    v.window_stroke = Stroke::new(1.0, p.border_accent);
    let scroll = &mut style.spacing.scroll;
    scroll.dormant_handle_opacity = 0.75;
    scroll.active_handle_opacity = 0.9;
    scroll.interact_handle_opacity = 1.0;
}

/// The line that `fill` needs around it. Fills that are no sign of a state need none.
fn edge_of(fill: Color32, p: &Palette) -> Option<Stroke> {
    if fill == p.surface_selected {
        Some(Stroke::new(SELECTED_WIDTH, p.accent_bright))
    } else if fill == p.surface_hover {
        Some(Stroke::new(1.0, p.foreground))
    } else if fill == neutral(p) {
        Some(Stroke::new(1.0, p.border))
    } else {
        None
    }
}

/// Draws the lines of this theme on `shape`. Doing so again changes nothing.
fn dress_shape(shape: &mut Shape, p: &Palette) {
    match shape {
        Shape::Vec(shapes) => shapes.iter_mut().for_each(|shape| dress_shape(shape, p)),
        Shape::Rect(rect) if rect.blur_width == 0.0 => {
            if rect.stroke.width > 0.0 {
                if rect.stroke.color == p.border_focus {
                    rect.stroke.width = rect.stroke.width.max(FOCUS_WIDTH);
                }
            } else if rect.rect.size().min_elem() >= LEAST_BOX
                && let Some(edge) = edge_of(rect.fill, p)
            {
                rect.stroke = edge;
                rect.stroke_kind = StrokeKind::Inside;
            }
        }
        Shape::Circle(circle) if circle.stroke.width > 0.0 => {
            if circle.stroke.color == p.border_focus {
                circle.stroke.width = circle.stroke.width.max(FOCUS_WIDTH);
            }
        }
        Shape::Circle(circle) if circle.stroke.width == 0.0 && 2.0 * circle.radius >= LEAST_BOX => {
            if let Some(edge) = edge_of(circle.fill, p) {
                circle.stroke = edge;
            }
        }
        _ => {}
    }
}

/// The line around the round buttons of the composer.
pub fn disc_edge(p: &Palette) -> Stroke {
    if p.high_contrast { Stroke::new(1.0, p.border_accent) } else { Stroke::NONE }
}

/// Draws a ring around the control that has the keyboard focus. Many controls show the focus as
/// they show hover, which would not tell where the keyboard is. Text fields draw their own line.
fn ring_focus(ctx: &Context, p: &Palette) {
    let Some(focused) = ctx.memory(|m| m.focused()) else {
        return;
    };
    if ctx.text_edit_focused() {
        return;
    }
    // A control that is scrolled out of view has an empty `interact_rect`.
    let Some(at) = ctx.read_response(focused).filter(|at| at.interact_rect.is_positive()) else {
        return;
    };
    let ring = at.rect.expand(FOCUS_WIDTH).intersect(ctx.content_rect());
    if !ring.is_positive() {
        return;
    }
    ctx.layer_painter(at.layer_id).with_clip_rect(at.interact_rect.expand(FOCUS_WIDTH)).rect_stroke(
        ring,
        6.0,
        Stroke::new(FOCUS_WIDTH, p.border_focus),
        StrokeKind::Inside,
    );
}

/// Draws the lines of this theme on everything painted in this frame. Other themes stay as they are.
pub fn dress(ctx: &Context) {
    let Some(p) = &ACTIVE.get().map(Palette::for_theme) else {
        return;
    };
    let mut layers: Vec<LayerId> = ctx.memory(|m| m.layer_ids().collect());
    if !layers.contains(&LayerId::background()) {
        layers.push(LayerId::background());
    }
    ctx.graphics_mut(|graphics| {
        for layer in layers {
            let Some(list) = graphics.get_mut(layer) else {
                continue;
            };
            for i in 0..list.next_idx().0 {
                list.mutate_shape(ShapeIdx(i), |clipped| dress_shape(&mut clipped.shape, p));
            }
        }
    });
    ring_focus(ctx, p);
}

/// Does the work of [`dress`] for a part of the window that is kept as triangles ([`crate::pane`]).
pub fn dress_part(shapes: &mut [ClippedShape]) {
    if let Some(p) = &ACTIVE.get().map(Palette::for_theme) {
        shapes.iter_mut().for_each(|clipped| dress_shape(&mut clipped.shape, p));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(hexu_ui_ghostty)]
    use crate::config::TerminalTheme;
    use crate::highlight::DiffColors;
    #[cfg(hexu_ui_ghostty)]
    use crate::theme::TerminalPalette;
    use crate::theme::assert_apart;
    use crate::ui::widgets::Tone;
    use egui::epaint::RectShape;
    use egui::{CornerRadius, Vec2};

    const KINDS: [ThemeKind; 2] = [ThemeKind::HighContrastDark, ThemeKind::HighContrastLight];

    /// What text is on, by name.
    fn surfaces(p: &Palette) -> [(&'static str, Color32); 8] {
        [
            ("page", p.surface0),
            ("sidebar", p.surface_sidebar),
            ("card", p.surface1),
            ("control", p.surface2),
            ("raised", p.surface3),
            ("hover", p.surface_hover),
            ("selected", p.surface_selected),
            ("neutral", neutral(p)),
        ]
    }

    fn inks(p: &Palette) -> Vec<(&'static str, Color32)> {
        vec![
            ("text", p.foreground),
            ("muted", p.foreground_muted),
            ("placeholder", p.foreground_extra_muted),
            ("accent", p.accent),
            ("bright accent", p.accent_bright),
            ("link", p.accent_text()),
            ("success", p.status_success),
            ("danger", p.status_danger),
            ("warning", p.status_warning),
            ("merged", p.status_merged),
            ("running", p.dot_running),
            ("needs input", p.dot_warning),
            ("rate limit", p.dot_rate_limit),
            ("failed", p.dot_danger),
            ("unread", p.dot_success),
            ("idle", p.dot_idle),
            ("added", p.diff_add_text),
            ("removed", p.diff_del_text),
        ]
    }

    #[test]
    fn all_text_has_a_contrast_of_seven() {
        for kind in KINDS {
            let p = Palette::for_theme(kind);
            for (on, surface) in surfaces(&p) {
                for (name, ink) in inks(&p) {
                    let ratio = contrast(ink, surface);
                    assert!(ratio >= TEXT, "{kind:?}: {name} on {on} is {ratio:.2}");
                }
            }
            for fill in [p.accent, p.accent_hover, p.destructive] {
                assert!(contrast(p.on_accent(fill), fill) >= TEXT, "{kind:?}: text on {fill:?}");
            }
            assert!(contrast(p.foreground, text_selection(&p)) >= TEXT, "{kind:?}: selected text");
            for tone in [Tone::Neutral, Tone::Accent, Tone::Info, Tone::Success, Tone::Warning, Tone::Danger] {
                let under = p.surface1.blend(tone.badge_fill(&p));
                assert!(contrast(p.status_text(tone.color(&p), under), under) >= TEXT, "{kind:?}: badge {tone:?}");
            }
        }
    }

    #[test]
    fn disabled_text_has_a_contrast_of_seven() {
        for kind in KINDS {
            let p = Palette::for_theme(kind);
            for surface in [p.surface0, p.surface_sidebar, p.surface1, p.surface2] {
                for (name, ink) in inks(&p) {
                    let ratio = contrast(surface.blend(ink.gamma_multiply(DISABLED_ALPHA)), surface);
                    assert!(ratio >= TEXT, "{kind:?}: disabled {name} on {surface:?} is {ratio:.2}");
                }
            }
            assert_eq!(p.dimmed(p.foreground, 0.5), p.foreground, "{kind:?}");
        }
    }

    #[test]
    fn code_and_diffs_have_a_contrast_of_seven() {
        for kind in KINDS {
            let p = Palette::for_theme(kind);
            for surface in [p.surface0, p.surface1, p.surface2] {
                for token in Token::ALL {
                    assert!(contrast(token.color(&p), surface) >= TEXT, "{kind:?}: {token:?} on {surface:?}");
                }
                for (row, accent) in [(p.diff_add_bg, p.diff_add_text), (p.diff_del_bg, p.diff_del_text)] {
                    let colors = DiffColors::new(&p, surface, row, accent);
                    let under = surface.blend(row);
                    let word = under.blend(colors.word_bg);
                    for (at, token) in Token::ALL.into_iter().enumerate() {
                        assert!(contrast(colors.row[at], under) >= TEXT, "{kind:?}: {token:?} on {under:?}");
                        assert!(contrast(colors.word[at], word) >= TEXT, "{kind:?}: {token:?} on {word:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn outlines_selection_and_focus_stand_out() {
        for kind in KINDS {
            let p = Palette::for_theme(kind);
            for (on, surface) in surfaces(&p) {
                for (name, line) in [("border", p.border), ("strong border", p.border_accent), ("focus", p.border_focus)] {
                    let ratio = contrast(line, surface);
                    assert!(ratio >= 4.5, "{kind:?}: {name} on {on} is {ratio:.2}");
                }
            }
            assert!(contrast(p.accent_bright, p.surface_selected) >= 4.5, "{kind:?}: line around the selection");
        }
        // Nothing else has the color of the focus.
        assert_apart(|p| {
            if !p.high_contrast {
                return Vec::new();
            }
            vec![("focus", p.border_focus), ("strong border", p.border_accent), ("selection", p.accent_bright), ("warning", p.dot_warning)]
        });
    }

    #[test]
    fn status_colors_are_apart() {
        assert_apart(|p| {
            if !p.high_contrast {
                return Vec::new();
            }
            vec![
                ("running", p.dot_running),
                ("needs input", p.dot_warning),
                ("rate limit", p.dot_rate_limit),
                ("failed", p.dot_danger),
                ("unread", p.dot_success),
                ("idle", p.dot_idle),
            ]
        });
    }

    #[cfg(hexu_ui_ghostty)]
    #[test]
    fn terminal_text_has_a_contrast_of_seven_in_every_scheme() {
        for kind in KINDS {
            let p = Palette::for_theme(kind);
            set_active(&p);
            for scheme in TerminalTheme::ALL {
                let term = TerminalPalette::resolve(scheme, &p);
                for ink in term.ansi.into_iter().chain([term.foreground]).filter(|ink| *ink != term.background) {
                    let shown = crate::ui::terminal::legible(ink, term.background, &term);
                    assert!(contrast(shown, term.background) >= TEXT, "{kind:?} {scheme:?}: {ink:?} as {shown:?}");
                }
            }
            let own = TerminalPalette::from_app(&p);
            // The first color is the background of programs that paint one.
            for ink in &own.ansi[1..] {
                assert!(contrast(*ink, own.background) >= TEXT, "{kind:?}: {ink:?}");
            }
            assert!(contrast(own.muted_foreground(), own.background) >= TEXT, "{kind:?}");
        }
        set_active(&Palette::for_theme(ThemeKind::PaseoDark));
        assert!(!is_active());
    }

    #[test]
    fn letters_on_project_squares_have_a_contrast_of_seven() {
        for fill in crate::theme::IDENTITY_SQUARE_FILLS {
            let fill = under_white(fill);
            assert!(contrast(fill, Color32::WHITE) >= TEXT, "{fill:?}");
            assert!(contrast(fill, Color32::BLACK) >= 2.0, "{fill:?} shows on black");
        }
    }

    #[test]
    fn hover_selection_and_focus_get_lines() {
        let place = Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(80.0, 24.0));
        let filled = |fill| Shape::rect_filled(place, 4.0, fill);
        for kind in KINDS {
            let p = Palette::for_theme(kind);
            let line = |mut shape: Shape| {
                dress_shape(&mut shape, &p);
                let once = shape.clone();
                dress_shape(&mut shape, &p);
                assert_eq!(shape, once, "dressing twice changes nothing");
                match shape {
                    Shape::Rect(RectShape { stroke, .. }) => stroke,
                    other => panic!("{other:?}"),
                }
            };
            assert_eq!(line(filled(p.surface_selected)), Stroke::new(SELECTED_WIDTH, p.accent_bright), "{kind:?}");
            assert_eq!(line(filled(p.surface_hover)), Stroke::new(1.0, p.foreground), "{kind:?}");
            assert_eq!(line(filled(neutral(&p))), Stroke::new(1.0, p.border), "{kind:?}");
            assert_eq!(line(filled(p.surface1)).width, 0.0, "{kind:?}");
            let ring = |color| Shape::rect_stroke(place, CornerRadius::ZERO, Stroke::new(1.0, color), StrokeKind::Inside);
            assert_eq!(line(ring(p.border_focus)).width, FOCUS_WIDTH, "{kind:?}");
            assert_eq!(line(ring(p.border)).width, 1.0, "{kind:?}");
            let mut circle = Shape::circle_stroke(egui::Pos2::ZERO, 10.0, Stroke::new(1.0, p.border_focus));
            dress_shape(&mut circle, &p);
            match circle {
                Shape::Circle(c) => assert_eq!(c.stroke.width, FOCUS_WIDTH, "{kind:?} focused circle"),
                other => panic!("{other:?}"),
            }
        }
    }

    #[test]
    fn whatever_has_the_focus_gets_a_ring() {
        for kind in KINDS {
            let p = Palette::for_theme(kind);
            set_active(&p);
            let ctx = Context::default();
            let place = Rect::from_min_size(egui::pos2(40.0, 40.0), Vec2::new(80.0, 24.0));
            let id = egui::Id::unique("control");
            // The control paints nothing itself.
            let rings = |focus: bool| {
                let output = ctx.run_ui(egui::RawInput::default(), |ui| {
                    let control = ui.interact(place, id, egui::Sense::click());
                    if focus {
                        control.request_focus();
                    }
                    dress(ui.ctx());
                });
                let of_focus = |shape: &ClippedShape| match &shape.shape {
                    Shape::Rect(rect) if rect.stroke.color == p.border_focus => Some((rect.rect, rect.stroke.width)),
                    _ => None,
                };
                let found = output.shapes.iter().filter_map(of_focus).collect::<Vec<_>>();
                output.drop_without_applying_deltas();
                found
            };
            assert_eq!(rings(false), [], "{kind:?}");
            rings(true);
            assert_eq!(rings(false), [(place.expand(FOCUS_WIDTH), FOCUS_WIDTH)], "{kind:?}");
            assert_ne!(p.hover_border(), p.border_focus, "{kind:?}: hover looks like the focus");
        }
        set_active(&Palette::for_theme(ThemeKind::PaseoDark));
    }

    #[test]
    fn names_and_saved_settings_find_these_themes() {
        for (kind, names) in KINDS.into_iter().zip([
            ["high-contrast-dark", "highContrastDark", "high-contrast"],
            ["high-contrast-light", "highContrastLight", "High Contrast Light"],
        ]) {
            assert_eq!(ThemeKind::from_name(kind.name()), Some(kind));
            for name in names {
                assert_eq!(ThemeKind::from_name(name), Some(kind), "{name}");
            }
            assert_eq!(serde_json::from_value::<ThemeKind>(names[0].into()).unwrap(), kind);
            assert_eq!(serde_json::from_value::<ThemeKind>(serde_json::to_value(kind).unwrap()).unwrap(), kind);
            assert_eq!(kind.is_dark(), Palette::for_theme(kind).dark);
        }
    }
}
