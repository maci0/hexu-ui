//! Rosé Pine and Rosé Pine Dawn, from the MIT-licensed palette at <https://rosepinetheme.com/palette>.
//!
//! Official colors keep their documented roles. A name ending in `_INK` is an official color moved
//! in lightness as far as small text needs to reach 4.5:1 on base, surface and overlay, and one in
//! `_MARK` is adjusted for status, which is drawn as dots, bars and small text.

use crate::highlight::Token;
use crate::theme::{Palette, TerminalPalette, ThemeKind};
use egui::Color32;

const fn rgb(rgb: u32) -> Color32 {
    let [_, r, g, b] = rgb.to_be_bytes();
    Color32::from_rgb(r, g, b)
}

const fn see_through(rgb: u32, alpha: u8) -> Color32 {
    const fn premul(c: u8, a: u8) -> u8 {
        ((c as u16 * a as u16 + 127) / 255) as u8
    }
    let [_, r, g, b] = rgb.to_be_bytes();
    Color32::from_rgba_premultiplied(premul(r, alpha), premul(g, alpha), premul(b, alpha), alpha)
}

mod main {
    pub const BASE: u32 = 0x19_17_24;
    pub const SURFACE: u32 = 0x1F_1D_2E;
    pub const OVERLAY: u32 = 0x26_23_3A;
    pub const MUTED: u32 = 0x6E_6A_86;
    pub const SUBTLE: u32 = 0x90_8C_AA;
    pub const TEXT: u32 = 0xE0_DE_F4;
    pub const LOVE: u32 = 0xEB_6F_92;
    pub const GOLD: u32 = 0xF6_C1_77;
    pub const ROSE: u32 = 0xEB_BC_BA;
    pub const PINE: u32 = 0x31_74_8F;
    pub const FOAM: u32 = 0x9C_CF_D8;
    pub const IRIS: u32 = 0xC4_A7_E7;
    pub const HIGHLIGHT_LOW: u32 = 0x21_20_2E;
    pub const HIGHLIGHT_MED: u32 = 0x40_3D_52;
    pub const HIGHLIGHT_HIGH: u32 = 0x52_4F_67;

    pub const SUBTLE_INK: u32 = 0xAB_A7_C6;
    pub const LOVE_INK: u32 = 0xF3_76_99;
    pub const PINE_INK: u32 = 0x5D_9F_BC;
    /// Far enough from foam, the color of running work, that a mix of both differs from either.
    pub const PINE_MARK: u32 = 0x5C_9E_BA;
}

mod dawn {
    pub const BASE: u32 = 0xFA_F4_ED;
    pub const SURFACE: u32 = 0xFF_FA_F3;
    pub const OVERLAY: u32 = 0xF2_E9_E1;
    pub const MUTED: u32 = 0x98_93_A5;
    pub const SUBTLE: u32 = 0x79_75_93;
    pub const TEXT: u32 = 0x46_42_61;
    /// The former text color, which the official terminal ports still use.
    pub const TERMINAL_TEXT: u32 = 0x57_52_79;
    pub const LOVE: u32 = 0xB4_63_7A;
    pub const GOLD: u32 = 0xEA_9D_34;
    pub const ROSE: u32 = 0xD7_82_7E;
    pub const PINE: u32 = 0x28_69_83;
    pub const FOAM: u32 = 0x56_94_9F;
    pub const IRIS: u32 = 0x90_7A_A9;
    pub const HIGHLIGHT_LOW: u32 = 0xF4_ED_E8;
    pub const HIGHLIGHT_MED: u32 = 0xDF_DA_D9;
    pub const HIGHLIGHT_HIGH: u32 = 0xCE_CA_CD;

    pub const SUBTLE_INK: u32 = 0x64_60_7D;
    pub const LOVE_INK: u32 = 0x93_46_5D;
    pub const GOLD_INK: u32 = 0x8D_58_02;
    pub const ROSE_INK: u32 = 0x9B_4C_4A;
    pub const PINE_INK: u32 = 0x21_63_7D;
    pub const FOAM_INK: u32 = 0x2D_6C_77;
    pub const IRIS_INK: u32 = 0x70_5B_88;
    // Status needs 4.5:1 also on a selected row, and colors that differ from each other and from
    // quiet text. Dark enough for that, pine and foam look alike, so success is the `leaf` that the
    // official Neovim port has for it.
    pub const LOVE_MARK: u32 = 0x9C_48_5B;
    pub const GOLD_MARK: u32 = 0x8B_57_01;
    pub const LEAF_MARK: u32 = 0x4C_67_5B;
    pub const FOAM_MARK: u32 = 0x08_6B_77;
    pub const IRIS_MARK: u32 = 0x6F_56_9F;
}

/// The theme `name` stands for, with or without the accent and with any separators.
pub fn from_name(name: &str) -> Option<ThemeKind> {
    let plain: String = name
        .chars()
        .flat_map(char::to_lowercase)
        .filter(|c| !matches!(c, ' ' | '-' | '_' | '\u{301}'))
        .map(|c| if c == 'é' { 'e' } else { c })
        .collect();
    match plain.as_str() {
        "rosepine" => Some(ThemeKind::RosePine),
        "rosepinedawn" => Some(ThemeKind::RosePineDawn),
        _ => None,
    }
}

/// The color of `token` in the theme `is_dark` tells.
pub const fn token_color(token: Token, is_dark: bool) -> Color32 {
    rgb(if is_dark {
        match token {
            Token::Plain => main::TEXT,
            Token::Comment => main::SUBTLE,
            Token::Keyword | Token::Added => main::PINE_INK,
            Token::Text => main::GOLD,
            Token::Constant => main::IRIS,
            Token::Function => main::ROSE,
            Token::Class | Token::Tag => main::FOAM,
            Token::Removed => main::LOVE_INK,
        }
    } else {
        match token {
            Token::Plain => dawn::TEXT,
            Token::Comment => dawn::SUBTLE_INK,
            Token::Keyword | Token::Added => dawn::PINE_INK,
            Token::Text => dawn::GOLD_INK,
            Token::Constant => dawn::IRIS_INK,
            Token::Function => dawn::ROSE_INK,
            Token::Class | Token::Tag => dawn::FOAM_INK,
            Token::Removed => dawn::LOVE_INK,
        }
    })
}

/// Fills in the main variant over a dark palette.
pub const fn main(base: Palette) -> Palette {
    use main::*;
    Palette {
        dark: true,
        rose_pine: true,
        swatch: ThemeKind::RosePine.swatch(),
        surface0: rgb(BASE),
        surface_sidebar: rgb(BASE),
        surface1: rgb(SURFACE),
        surface2: rgb(OVERLAY),
        surface3: rgb(HIGHLIGHT_MED),
        surface4: rgb(HIGHLIGHT_HIGH),
        surface_hover: rgb(HIGHLIGHT_LOW),
        surface_selected: rgb(OVERLAY),
        surface_sidebar_hover: rgb(HIGHLIGHT_LOW),
        surface_sidebar_selected: rgb(OVERLAY),
        border: see_through(MUTED, 0x33),
        border_accent: see_through(MUTED, 0x66),
        border_focus: see_through(ROSE, 0xC0),
        tree_guide: see_through(MUTED, 0x66),
        foreground: rgb(TEXT),
        foreground_muted: rgb(SUBTLE_INK),
        foreground_extra_muted: rgb(SUBTLE),
        accent: rgb(ROSE),
        // The official button on hover: rose at 90% over base.
        accent_hover: rgb(0xD6_AC_AB),
        accent_bright: rgb(ROSE),
        accent_foreground: rgb(BASE),
        // Love, a little darker for the white icon on it.
        destructive: rgb(0xE6_6A_8D),
        status_success: rgb(PINE_INK),
        status_danger: rgb(LOVE_INK),
        status_warning: rgb(GOLD),
        status_merged: rgb(IRIS),
        dot_running: rgb(FOAM),
        dot_warning: rgb(GOLD),
        dot_rate_limit: rgb(IRIS),
        dot_danger: rgb(LOVE),
        dot_success: rgb(PINE_MARK),
        dot_idle: rgb(MUTED),
        diff_add_text: rgb(PINE_INK),
        diff_del_text: rgb(LOVE_INK),
        diff_add_bg: see_through(PINE, 0x26),
        diff_del_bg: see_through(LOVE, 0x26),
        ..base
    }
}

/// Fills in Dawn over a light palette. Its accent is pine, since rose dark enough for text looks
/// like love, the color of errors.
pub const fn dawn(base: Palette) -> Palette {
    use dawn::*;
    Palette {
        dark: false,
        rose_pine: true,
        swatch: ThemeKind::RosePineDawn.swatch(),
        surface0: rgb(BASE),
        surface_sidebar: rgb(BASE),
        surface1: rgb(SURFACE),
        surface2: rgb(OVERLAY),
        surface3: rgb(HIGHLIGHT_MED),
        surface4: rgb(HIGHLIGHT_HIGH),
        surface_hover: rgb(HIGHLIGHT_LOW),
        surface_selected: rgb(OVERLAY),
        // Between highlight low and overlay: the former is too faint under a window button.
        surface_sidebar_hover: rgb(0xF3_EB_E4),
        surface_sidebar_selected: rgb(OVERLAY),
        border: see_through(main::MUTED, 0x26),
        border_accent: see_through(main::MUTED, 0x4D),
        border_focus: see_through(PINE, 0xE0),
        tree_guide: see_through(main::MUTED, 0x4D),
        foreground: rgb(TEXT),
        foreground_muted: rgb(TERMINAL_TEXT),
        foreground_extra_muted: rgb(SUBTLE_INK),
        accent: rgb(PINE),
        accent_hover: rgb(0x23_5D_75),
        accent_bright: rgb(PINE),
        accent_foreground: rgb(BASE),
        destructive: rgb(LOVE_INK),
        status_success: rgb(LEAF_MARK),
        status_danger: rgb(LOVE_INK),
        status_warning: rgb(GOLD_INK),
        status_merged: rgb(IRIS_INK),
        dot_running: rgb(FOAM_MARK),
        dot_warning: rgb(GOLD_MARK),
        dot_rate_limit: rgb(IRIS_MARK),
        dot_danger: rgb(LOVE_MARK),
        dot_success: rgb(LEAF_MARK),
        dot_idle: rgb(MUTED),
        diff_add_text: rgb(PINE_INK),
        diff_del_text: rgb(LOVE_INK),
        diff_add_bg: see_through(PINE, 0x26),
        diff_del_bg: see_through(LOVE, 0x26),
        ..base
    }
}

/// The 16 colors of the official terminal ports, <https://github.com/rose-pine/alacritty>. The
/// terminal itself lifts text that is too faint on what is behind it.
pub const fn ansi(is_dark: bool) -> [Color32; 16] {
    let [black, red, green, yellow, blue, magenta, cyan, white, bright_black] = if is_dark {
        use main::*;
        [OVERLAY, LOVE, PINE, GOLD, FOAM, IRIS, ROSE, TEXT, MUTED]
    } else {
        use dawn::*;
        [OVERLAY, LOVE, PINE, GOLD, FOAM, IRIS, ROSE, TERMINAL_TEXT, MUTED]
    };
    [
        rgb(black),
        rgb(red),
        rgb(green),
        rgb(yellow),
        rgb(blue),
        rgb(magenta),
        rgb(cyan),
        rgb(white),
        rgb(bright_black),
        rgb(red),
        rgb(green),
        rgb(yellow),
        rgb(blue),
        rgb(magenta),
        rgb(cyan),
        rgb(white),
    ]
}

/// The official terminal scheme. Its cursor is `Highlight High`, too faint for a cursor that the
/// letter below shows through, so the text color takes its place.
pub const fn terminal(is_dark: bool) -> TerminalPalette {
    let [background, foreground, quiet, selection] = if is_dark {
        [main::BASE, main::TEXT, main::SUBTLE, main::HIGHLIGHT_MED]
    } else {
        [dawn::BASE, dawn::TERMINAL_TEXT, dawn::SUBTLE, dawn::HIGHLIGHT_MED]
    };
    TerminalPalette {
        dark: is_dark,
        background: rgb(background),
        foreground: rgb(foreground),
        cursor: rgb(foreground),
        cursor_unfocused: rgb(quiet),
        selection: rgb(selection),
        ansi: ansi(is_dark),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::TerminalTheme;
    use crate::theme::contrast;
    use crate::ui::widgets::{hover_fill, selected_fill};

    const KINDS: [ThemeKind; 2] = [ThemeKind::RosePine, ThemeKind::RosePineDawn];

    #[test]
    fn names_work_with_and_without_the_accent() {
        for (names, kind, terminal) in [
            (
                ["rose-pine", "rosé-pine", "Rosé Pine", "ROSÉ PINE", "Rose\u{301} Pine", "rosePine"],
                ThemeKind::RosePine,
                TerminalTheme::RosePine,
            ),
            (
                [
                    "rose-pine-dawn",
                    "rosé-pine-dawn",
                    "Rosé Pine Dawn",
                    "Rosé-Pine-Dawn",
                    "rose_pine_dawn",
                    "rosePineDawn",
                ],
                ThemeKind::RosePineDawn,
                TerminalTheme::RosePineDawn,
            ),
        ] {
            for name in names {
                assert_eq!(ThemeKind::from_name(name), Some(kind), "{name}");
            }
            let plain = names[0];
            let accented = names[1];
            for name in [plain, accented, names[5]] {
                assert_eq!(serde_json::from_value::<ThemeKind>(name.into()).unwrap(), kind, "{name}");
                assert_eq!(serde_json::from_value::<TerminalTheme>(name.into()).unwrap(), terminal, "{name}");
            }
            assert_eq!(serde_json::to_value(kind).unwrap(), names[5]);
            assert_eq!(kind.name(), terminal.label());
        }
        for name in ["rose", "rose-pine-moon", "pine", ""] {
            assert_eq!(ThemeKind::from_name(name), None, "{name}");
        }
    }

    #[test]
    fn the_interface_font_has_the_accent() {
        let ctx = egui::Context::default();
        ctx.set_fonts(crate::theme::fonts_of(false));
        ctx.run_ui(egui::RawInput::default(), |_| {}).textures_delta.clear();
        for weight in [fastframe_fonts::Weight::Regular, fastframe_fonts::Weight::Medium] {
            let font = crate::theme::ui_font(weight, 13.0);
            for kind in KINDS {
                assert!(ctx.fonts_mut(|fonts| fonts.has_glyphs(&font, kind.name())), "{weight:?} {kind:?}");
            }
        }
    }

    #[test]
    fn text_marks_and_rings_are_readable_on_every_surface() {
        for kind in KINDS {
            let p = Palette::for_theme(kind);
            assert_eq!(p.dark, kind.is_dark());
            for surface in [p.surface0, p.surface1, p.surface2, p.surface_hover, p.surface_selected] {
                let texts = [
                    p.foreground,
                    p.foreground_muted,
                    p.foreground_extra_muted,
                    p.accent_text(),
                    p.status_success,
                    p.status_danger,
                    p.status_warning,
                    p.status_merged,
                    // Labels and counts have the colors of the dots beside them.
                    p.dot_running,
                    p.dot_warning,
                    p.dot_rate_limit,
                    p.dot_danger,
                    p.dot_success,
                ];
                for color in texts.into_iter().chain(Token::ALL.map(|token| token.color(&p))) {
                    let ratio = contrast(color, surface);
                    assert!(ratio >= 4.5, "{kind:?} {color:?} on {surface:?}: {ratio:.2}");
                }
                let ratio = contrast(surface.blend(p.border_focus), surface);
                assert!(ratio >= 3.0, "{kind:?} focus ring on {surface:?}: {ratio:.2}");
                for (text, fill) in [(p.diff_add_text, p.diff_add_bg), (p.diff_del_text, p.diff_del_bg)] {
                    let ratio = contrast(text, surface.blend(fill));
                    assert!(ratio >= 4.5, "{kind:?} diff {text:?} on {surface:?}: {ratio:.2}");
                }
            }
            for surface in [p.surface0, p.surface1] {
                let under = surface.blend(hover_fill(&p));
                for color in [p.foreground, p.foreground_muted, p.foreground_extra_muted] {
                    let ratio = contrast(color, under);
                    assert!(ratio >= 4.5, "{kind:?} {color:?} on a row under the pointer: {ratio:.2}");
                }
            }
            let row = p.in_row(true);
            for fill in [hover_fill(&p), selected_fill(&p)] {
                let under = p.surface_sidebar.blend(fill);
                let status = [row.dot_running, row.dot_warning, row.dot_rate_limit, row.dot_danger, row.dot_success];
                for color in status {
                    let ratio = contrast(color, under);
                    assert!(ratio >= 4.5, "{kind:?} status {color:?} on a sidebar row: {ratio:.2}");
                }
            }
            for fill in [p.accent, p.accent_hover, p.destructive] {
                assert!(contrast(p.accent_foreground, fill) >= 4.5, "{kind:?} {fill:?}");
            }
        }
    }

    #[test]
    fn a_terminal_that_matches_the_app_has_the_official_colors() {
        for (kind, preset) in KINDS.into_iter().zip([TerminalTheme::RosePine, TerminalTheme::RosePineDawn]) {
            let app = Palette::for_theme(kind);
            let matched = TerminalPalette::resolve(TerminalTheme::MatchApp, &app);
            let own = TerminalPalette::resolve(preset, &Palette::for_theme(ThemeKind::HexuDark));
            assert_eq!(matched.ansi, own.ansi);
            assert_eq!(matched.background, own.background);
            assert_eq!(own.dark, kind.is_dark());
        }
    }
}
