//! The Catppuccin Mocha and Latte themes, from palette 1.8.0 and its style guide (MIT):
//! <https://github.com/catppuccin/palette> and
//! <https://github.com/catppuccin/catppuccin/blob/main/docs/style-guide.md>.
//!
//! Colors marked "darkened" keep the hue of the official one, scaled down until text reaches 4.5:1
//! or a mark 3:1 on Crust, the darkest Latte surface that holds text. Status colors are also labels on
//! selected rows and on their own tint, so theirs reach 4.5:1 there too.

use crate::highlight::Token;
use crate::theme::{Palette, TerminalPalette, ThemeKind};
use crate::winxp::rgb;
use egui::Color32;

const fn veil(rgb: u32, alpha: u8) -> Color32 {
    let [_, r, g, b] = rgb.to_be_bytes();
    crate::theme::rgba_translucent(r, g, b, alpha)
}

pub const MOCHA_MAUVE: Color32 = rgb(0xCBA6F7);
pub const LATTE_MAUVE: Color32 = rgb(0x8839EF);

/// Overlay 2, as the style guide has it for selected text. The guide asks for 20% to 30%, but text
/// on Latte's Surface 0 stays readable only up to 15%.
pub const fn selection(dark: bool) -> Color32 {
    if dark { veil(0x9399B2, 64) } else { veil(0x7C7F93, 38) }
}

pub const fn mocha(base: Palette) -> Palette {
    Palette {
        catppuccin: true,
        swatch: ThemeKind::CatppuccinMocha.swatch(),
        surface0: rgb(0x1E1E2E),        // Base
        surface_sidebar: rgb(0x181825), // Mantle
        surface1: rgb(0x181825),        // Mantle
        surface2: rgb(0x313244),        // Surface 0
        surface3: rgb(0x45475A),        // Surface 1
        surface4: rgb(0x585B70),        // Surface 2
        surface_hover: rgb(0x282839),   // Halfway from Base to Surface 0
        surface_selected: rgb(0x313244),
        surface_sidebar_hover: rgb(0x252535), // Halfway from Mantle to Surface 0
        surface_sidebar_selected: rgb(0x313244),
        border: veil(0x6C7086, 90), // Overlay 0
        border_accent: veil(0x6C7086, 140),
        border_focus: rgb(0xB4BEFE), // Lavender
        tree_guide: veil(0x6C7086, 140),
        foreground: rgb(0xCDD6F4),             // Text
        foreground_muted: rgb(0xBAC2DE),       // Subtext 1
        foreground_extra_muted: rgb(0xA6ACC8), // Subtext 0, one step off to stand apart from a Spydr role
        accent: MOCHA_MAUVE,
        accent_hover: rgb(0xD5B8F9),      // Mauve, a fifth of the way to white
        accent_bright: rgb(0x89B4FA),     // Blue, for links
        accent_foreground: rgb(0x1E1E2E), // Base
        destructive: rgb(0xF38BA8),       // Red
        status_success: rgb(0xA6E3A1),    // Green
        status_danger: rgb(0xF38BA8),
        status_warning: rgb(0xF9E2AF), // Yellow
        status_merged: MOCHA_MAUVE,
        dot_running: rgb(0x89B4FA),
        dot_warning: rgb(0xF9E2AF),
        dot_rate_limit: MOCHA_MAUVE,
        dot_danger: rgb(0xF38BA8),
        dot_success: rgb(0xA6E3A1),
        dot_idle: rgb(0x6C7086), // Overlay 0
        diff_add_text: rgb(0xA6E3A1),
        diff_del_text: rgb(0xF38BA8),
        diff_add_bg: veil(0xA6E3A1, 38),
        diff_del_bg: veil(0xF38BA8, 38),
        ..base
    }
}

pub const fn latte(base: Palette) -> Palette {
    Palette {
        catppuccin: true,
        swatch: ThemeKind::CatppuccinLatte.swatch(),
        surface0: rgb(0xEFF1F5),        // Base
        surface_sidebar: rgb(0xE6E9EF), // Mantle
        surface1: rgb(0xE6E9EF),        // Mantle
        surface2: rgb(0xDCE0E8),        // Crust
        surface3: rgb(0xCCD0DA),        // Surface 0
        surface4: rgb(0xBCC0CC),        // Surface 1
        surface_hover: rgb(0xDCE0E8),
        surface_selected: rgb(0xD4D8E1), // Halfway from Crust to Surface 0
        surface_sidebar_hover: rgb(0xDCE0E8),
        surface_sidebar_selected: rgb(0xD4D8E1),
        border: veil(0x9CA0B0, 110), // Overlay 0
        border_accent: veil(0x9CA0B0, 170),
        border_focus: rgb(0x6476DE), // Lavender, darkened
        tree_guide: veil(0x9CA0B0, 170),
        foreground: rgb(0x4C4F69),             // Text
        foreground_muted: rgb(0x5C5F77),       // Subtext 1
        foreground_extra_muted: rgb(0x5F6175), // Subtext 0, darkened
        accent: LATTE_MAUVE,
        accent_hover: rgb(0x7F35E0),      // Mauve, darkened
        accent_bright: rgb(0x1A5AD7),     // Blue, darkened, for links
        accent_foreground: rgb(0xEFF1F5), // Base
        destructive: rgb(0xD20F39),       // Red
        status_success: rgb(0x29651B),    // Green, darkened
        status_danger: rgb(0xB20D30),     // Red, darkened
        status_warning: rgb(0x7C4F10),    // Yellow, darkened
        status_merged: rgb(0x7330CA),     // Mauve, darkened
        dot_running: rgb(0x1851C3),       // Blue, darkened
        dot_warning: rgb(0x7C4F10),
        dot_rate_limit: rgb(0x7330CA),
        dot_danger: rgb(0xB20D30),
        dot_success: rgb(0x29651B),
        dot_idle: rgb(0x7C7F93),    // Overlay 2
        diff_add_text: rgb(0x29651B),
        diff_del_text: rgb(0xB20D30),
        diff_add_bg: veil(0x40A02B, 38),
        diff_del_bg: veil(0xD20F39, 30),
        ..base
    }
}

/// The colors the style guide has for code. Latte's are darkened.
pub const fn code(token: Token, p: &Palette) -> Color32 {
    let (mocha, latte) = match token {
        Token::Plain => return p.foreground,
        Token::Added => return p.diff_add_text,
        Token::Removed => return p.diff_del_text,
        Token::Comment => (0x9399B2, 0x5F6175),
        Token::Keyword => (0xCBA6F7, 0x7F35E0),
        Token::Text => (0xA6E3A1, 0x2D701E),
        Token::Constant => (0xFAB387, 0xA94207),
        Token::Function | Token::Tag => (0x89B4FA, 0x1A5AD7),
        Token::Class => (0xF9E2AF, 0x8A5812),
    };
    rgb(if p.dark { mocha } else { latte })
}

pub const MOCHA_TERMINAL: TerminalPalette = TerminalPalette {
    dark: true,
    background: rgb(0x1E1E2E),
    foreground: rgb(0xCDD6F4),
    cursor: rgb(0xF5E0DC),           // Rosewater
    cursor_unfocused: rgb(0x9399B2), // Overlay 2
    selection: selection(true),
    ansi: [
        rgb(0x45475A),
        rgb(0xF38BA8),
        rgb(0xA6E3A1),
        rgb(0xF9E2AF),
        rgb(0x89B4FA),
        rgb(0xF5C2E7),
        rgb(0x94E2D5),
        rgb(0xA6ADC8),
        rgb(0x585B70),
        rgb(0xF37799),
        rgb(0x89D88B),
        rgb(0xEBD391),
        rgb(0x74A8FC),
        rgb(0xF2AEDE),
        rgb(0x6BD7CA),
        rgb(0xBAC2DE),
    ],
};

pub const LATTE_TERMINAL: TerminalPalette = TerminalPalette {
    dark: false,
    background: rgb(0xEFF1F5),
    foreground: rgb(0x4C4F69),
    cursor: rgb(0x975F53),           // Rosewater, darkened
    cursor_unfocused: rgb(0x7C7F93), // Overlay 2
    selection: selection(false),
    // As published, although several are faint on Base: programs choose what to draw in them.
    ansi: [
        rgb(0x5C5F77),
        rgb(0xD20F39),
        rgb(0x40A02B),
        rgb(0xDF8E1D),
        rgb(0x1E66F5),
        rgb(0xEA76CB),
        rgb(0x179299),
        rgb(0xACB0BE),
        rgb(0x6C6F85),
        rgb(0xDE293E),
        rgb(0x49AF3D),
        rgb(0xEEA02D),
        rgb(0x456EFF),
        rgb(0xFE85D8),
        rgb(0x2D9FA8),
        rgb(0xBCC0CC),
    ],
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{AppConfig, TerminalTheme};
    use crate::state::AppState;
    use crate::theme::contrast;
    use crate::theme_list::ThemeChoice;
    use crate::ui::widgets::{hover_fill, selected_fill};
    use serde_json::json;

    const THEMES: [ThemeKind; 2] = [ThemeKind::CatppuccinMocha, ThemeKind::CatppuccinLatte];

    #[test]
    fn text_and_marks_are_readable_on_every_surface() {
        for kind in THEMES {
            let p = Palette::for_theme(kind);
            assert_eq!(p.dark, kind.is_dark());
            let surfaces = [p.surface0, p.surface1, p.surface2, p.surface_sidebar, p.surface_hover];
            for surface in surfaces {
                for text in [
                    p.foreground,
                    p.foreground_muted,
                    p.foreground_extra_muted,
                    p.accent_text(),
                    p.status_success,
                    p.status_danger,
                    p.status_warning,
                    p.status_merged,
                    p.diff_add_text,
                    p.diff_del_text,
                ] {
                    assert!(contrast(text, surface) >= 4.5, "{kind:?} {text:?} on {surface:?}");
                }
                for mark in [p.border_focus, p.accent] {
                    assert!(contrast(mark, surface) >= 3.0, "{kind:?} {mark:?} on {surface:?}");
                }
            }
            for surface in [p.surface0, p.surface1, p.surface_sidebar] {
                let hovered = surface.blend(hover_fill(&p));
                assert!(contrast(p.foreground, surface.blend(selected_fill(&p))) >= 4.5, "{kind:?}");
                assert!(contrast(p.foreground_muted, hovered) >= 4.5, "{kind:?} hover");
            }
            for surface in [p.surface0, p.surface1] {
                for (text, fill) in [(p.diff_add_text, p.diff_add_bg), (p.diff_del_text, p.diff_del_bg)] {
                    let under = surface.blend(fill);
                    assert!(contrast(text, under) >= 4.5, "{kind:?} diff {text:?} on {under:?}");
                }
            }
            for fill in [p.accent, p.accent_hover, p.destructive] {
                assert_eq!(p.on_accent(fill), p.accent_foreground, "{kind:?}");
            }
        }
    }

    #[test]
    fn status_colors_are_readable_as_labels_and_differ() {
        for kind in THEMES {
            let p = Palette::for_theme(kind);
            let row = p.in_row(true);
            let dots = |p: &Palette| [p.dot_running, p.dot_warning, p.dot_rate_limit, p.dot_danger, p.dot_success];
            let status = |p: &Palette| [p.status_success, p.status_danger, p.status_warning, p.status_merged];
            for (colors, palette) in [(dots(&p), &p), (dots(&row), &row)] {
                for color in colors.into_iter().chain(status(palette)) {
                    let panes = [p.surface0, p.surface1, p.surface_sidebar];
                    let rows = panes.into_iter().flat_map(|pane| {
                        // The tint of a badge is the strongest that a label has behind it.
                        [hover_fill(&p), selected_fill(&p), color.gamma_multiply(0.14)].map(|fill| pane.blend(fill))
                    });
                    let solid = [
                        p.surface2,
                        p.surface_hover,
                        p.surface_selected,
                        p.surface_sidebar_hover,
                        p.surface_sidebar_selected,
                        p.surface2.blend(hover_fill(&p)),
                    ];
                    for under in panes.into_iter().chain(solid).chain(rows) {
                        let ratio = contrast(color, under);
                        assert!(ratio >= 4.5, "{kind:?} {color:?} on {under:?}: {ratio:.2}");
                    }
                }
            }
            let dots = dots(&p);
            for (at, a) in dots.iter().enumerate() {
                for b in &dots[at + 1..] {
                    let apart = a.to_array().into_iter().zip(b.to_array()).map(|(a, b)| a.abs_diff(b)).max();
                    assert!(apart >= Some(48), "{kind:?}: {a:?} and {b:?}");
                }
            }
        }
    }

    #[test]
    fn code_and_a_matching_terminal_use_the_catppuccin_colors() {
        for (kind, preset, [mauve, green, yellow]) in [
            (ThemeKind::CatppuccinMocha, TerminalTheme::CatppuccinMocha, [0xCBA6F7, 0xA6E3A1, 0xF9E2AF]),
            (ThemeKind::CatppuccinLatte, TerminalTheme::CatppuccinLatte, [0x7F35E0, 0x2D701E, 0x8A5812]),
        ] {
            let p = Palette::for_theme(kind);
            let terminal = TerminalPalette::resolve(TerminalTheme::MatchApp, &p);
            assert_eq!(terminal, TerminalPalette::resolve(preset, &Palette::for_theme(ThemeKind::PaseoDark)));
            assert_eq!((terminal.background, terminal.foreground), (p.terminal_bg(), p.terminal_fg()));
            for (token, color) in [
                (Token::Keyword, rgb(mauve)),
                (Token::Text, rgb(green)),
                (Token::Function, p.accent_bright),
                (Token::Class, rgb(yellow)),
            ] {
                assert_eq!(token.color(&p), color, "{kind:?} {token:?}");
            }
        }
    }

    #[test]
    fn names_and_saved_values_find_the_built_in_themes() {
        for (kind, flag, saved) in [
            (ThemeKind::CatppuccinMocha, "catppuccin-mocha", "catppuccinMocha"),
            (ThemeKind::CatppuccinLatte, "catppuccin-latte", "catppuccinLatte"),
        ] {
            assert_eq!(serde_json::to_value(kind).unwrap(), saved);
            for name in [flag, saved, kind.name()] {
                assert_eq!(ThemeKind::from_name(name), Some(kind), "{name}");
            }
            for name in [flag, saved] {
                assert_eq!(serde_json::from_value::<ThemeKind>(name.into()).unwrap(), kind, "{name}");
            }
        }
        // Theme ids of Catppuccin plugins.
        assert_eq!([ThemeKind::from_name("mocha"), ThemeKind::from_name("latte")], [None, None]);
    }

    #[test]
    fn a_plugin_theme_of_the_same_name_stays_a_theme_of_its_own() {
        let theme = |id: &str| {
            json!({ "id": id, "name": "Catppuccin Mocha", "appearance": "dark", "colors": { "background": "#010203" } })
        };
        let ctx = egui::Context::default();
        let config = AppConfig { animate_interface: false, experimental_aot_plugins: true, ..Default::default() };
        let mut state =
            AppState::new(String::new(), None, ThemeKind::Light, fastframe_text::detect(), None, config);
        let built_in = Palette::for_theme(ThemeKind::CatppuccinMocha);
        let plugin_background = rgb(0x010203);

        for id in ["mocha", "catppuccin-mocha"] {
            state.aot_plugins.show_output("catppuccin", json!({ "themes": [theme(id)] }));

            // The shared name means the built-in theme, the id means the plugin's.
            assert_eq!(state.built_in_theme("Catppuccin Mocha"), Some(ThemeKind::CatppuccinMocha));
            assert_eq!(state.built_in_theme(id), None, "{id}");

            state.set_plugin_theme(&ctx, id.into());
            state.apply_next_look(&ctx);
            assert_eq!(state.palette.surface0, plugin_background);
            assert!(state.shows_plugin_theme(id) && !state.shows_theme(ThemeKind::CatppuccinMocha));
            let saved: AppConfig = serde_json::from_value(serde_json::to_value(&state.config).unwrap()).unwrap();
            assert_eq!(saved.active_plugin_theme.as_deref(), Some(id));

            state.preview_theme(&ctx, ThemeKind::CatppuccinMocha);
            state.apply_next_look(&ctx);
            assert_eq!(state.palette, built_in);
            assert_eq!(state.command_center.preview_theme, Some(ThemeChoice::Builtin(ThemeKind::CatppuccinMocha)));
            state.restore_theme_preview(&ctx);
            state.apply_next_look(&ctx);
            assert_eq!(state.palette.surface0, plugin_background);

            state.set_theme(&ctx, ThemeKind::CatppuccinMocha);
            state.apply_next_look(&ctx);
            assert_eq!(state.palette, built_in);
            assert!(state.shows_theme(ThemeKind::CatppuccinMocha) && !state.shows_plugin_theme(id));
            let saved: AppConfig = serde_json::from_value(serde_json::to_value(&state.config).unwrap()).unwrap();
            assert_eq!((saved.theme, saved.active_plugin_theme), (ThemeKind::CatppuccinMocha, None));
        }
    }
}
