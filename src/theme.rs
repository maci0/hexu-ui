use crate::config::{DEFAULT_UI_FONT_SIZE, TerminalTheme};
use crate::catppuccin;
use crate::gruvbox;
use crate::high_contrast;
use crate::eink;
use crate::macos9;
use crate::theme_list::ThemeGroup;
use crate::tokyo_night;
use crate::rose_pine;
use crate::nextstep;
use crate::win2k;
use crate::winxp;
use egui::{Color32, CornerRadius, FontId, Stroke, Visuals};
use fastframe_fonts::Weight;
use serde::{Deserialize, Serialize};
#[cfg(not(test))]
use std::sync::atomic::{AtomicU32, Ordering};

/// `AppConfig::ui_font_size` as `f32` bits, published once per frame by the shell.
/// Under `cfg(test)`, isolated per thread so parallel tests changing font size do not race.
#[cfg(not(test))]
static UI_FONT_SIZE: AtomicU32 = AtomicU32::new(DEFAULT_UI_FONT_SIZE.to_bits());

#[cfg(test)]
thread_local! {
    static TEST_UI_FONT_SIZE: std::cell::Cell<f32> = const { std::cell::Cell::new(DEFAULT_UI_FONT_SIZE) };
}

pub fn set_ui_font_size(size: f32) {
    #[cfg(not(test))]
    UI_FONT_SIZE.store(size.to_bits(), Ordering::Relaxed);
    #[cfg(test)]
    TEST_UI_FONT_SIZE.set(size);
}

fn ui_scale() -> f32 {
    #[cfg(not(test))]
    let size = f32::from_bits(UI_FONT_SIZE.load(Ordering::Relaxed));
    #[cfg(test)]
    let size = TEST_UI_FONT_SIZE.get();
    size / DEFAULT_UI_FONT_SIZE
}

/// UI text size scaled by font setting (0.5 pt steps).
pub fn ui_px(size: f32) -> f32 {
    (size * ui_scale() * 2.0).round() * 0.5
}

/// A row or control height that grows with larger interface text and never shrinks below `height`.
pub fn ui_row(height: f32) -> f32 {
    (height * ui_scale().max(1.0)).round()
}

/// The size of an icon beside interface text, in even steps that stay sharp. Icons keep to the
/// boxes and columns drawn for them, so they follow the text only part of the way.
pub fn icon_px(size: f32) -> f32 {
    scaled_icon(size, ui_scale())
}

fn scaled_icon(size: f32, scale: f32) -> f32 {
    (size * scale.clamp(0.85, 1.17) * 0.5).round() * 2.0
}

/// `color` as `0xRRGGBB`.
pub fn packed_rgb(color: Color32) -> u32 {
    let [r, g, b, _] = color.to_array();
    u32::from_be_bytes([0, r, g, b])
}

pub fn ui_font(weight: Weight, size: f32) -> FontId {
    weight.font_id(ui_px(size))
}

pub fn ui_mono(size: f32) -> FontId {
    FontId::monospace(ui_px(size))
}

/// Built-in themes, starting with Paseo's `THEME_OPTIONS`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ThemeKind {
    Light,
    #[default]
    #[serde(alias = "dark", alias = "paseo", alias = "paseo-dark")]
    PaseoDark,
    #[serde(alias = "system")]
    Auto,
    Zinc,
    Midnight,
    Claude,
    Ghostty,
    Nikus,
    #[serde(alias = "pure-black", alias = "black")]
    PureBlack,
    Antigravity,
    #[serde(alias = "antigravity-light")]
    AntigravityLight,
    Afterburner,
    #[serde(alias = "vista", alias = "aero", alias = "vista-aero", alias = "frutiger-aero")]
    VistaAero,
    #[serde(alias = "liquid-glass", alias = "glass", alias = "macos-liquid-glass")]
    LiquidGlass,
    #[serde(alias = "win2k")]
    Windows2000,
    #[serde(
        alias = "winxp",
        alias = "xp",
        alias = "win-xp",
        alias = "windows-xp",
        alias = "windowsXp",
        alias = "luna",
        alias = "winxp-luna"
    )]
    WinXp,
    #[serde(
        alias = "macos9",
        alias = "macos-9",
        alias = "mac-os-9",
        alias = "platinum",
        alias = "classic-mac",
        alias = "os9"
    )]
    MacOs9,
    #[serde(alias = "tokyo-night", alias = "tokyonight")]
    TokyoNight,
    #[serde(alias = "catppuccin-mocha")]
    CatppuccinMocha,
    #[serde(alias = "catppuccin-latte")]
    CatppuccinLatte,
    #[serde(alias = "gruvbox-dark", alias = "gruvbox")]
    GruvboxDark,
    #[serde(alias = "gruvbox-light")]
    GruvboxLight,
    #[serde(alias = "rose-pine", alias = "rosé-pine")]
    RosePine,
    #[serde(alias = "rose-pine-dawn", alias = "rosé-pine-dawn")]
    RosePineDawn,
    #[serde(alias = "high-contrast-dark", alias = "high-contrast")]
    HighContrastDark,
    #[serde(alias = "high-contrast-light")]
    HighContrastLight,
    #[serde(alias = "nextstep", alias = "next-step", alias = "next", alias = "openstep")]
    NextStep,
    #[serde(alias = "eink", alias = "e-ink", alias = "paper")]
    EInk,
}

impl ThemeKind {
    /// 9 official Paseo themes (`THEME_OPTIONS` order), then extras.
    pub const ALL: [Self; 28] = [
        Self::Auto,
        Self::Light,
        Self::PaseoDark,
        Self::Zinc,
        Self::Midnight,
        Self::Claude,
        Self::Ghostty,
        Self::Nikus,
        Self::PureBlack,
        Self::Antigravity,
        Self::AntigravityLight,
        Self::Afterburner,
        Self::VistaAero,
        Self::LiquidGlass,
        Self::Windows2000,
        Self::WinXp,
        Self::MacOs9,
        Self::TokyoNight,
        Self::CatppuccinMocha,
        Self::CatppuccinLatte,
        Self::GruvboxDark,
        Self::GruvboxLight,
        Self::RosePine,
        Self::RosePineDawn,
        Self::HighContrastDark,
        Self::HighContrastLight,
        Self::NextStep,
        Self::EInk,
    ];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Light => "Light",
            Self::PaseoDark => "Dark",
            Self::Auto => "Auto",
            Self::Zinc => "Zinc",
            Self::Midnight => "Midnight",
            Self::Claude => "Claude",
            Self::Ghostty => "Ghostty",
            Self::Nikus => "Nikus",
            Self::PureBlack => "Pure Black",
            Self::Antigravity => "Antigravity",
            Self::AntigravityLight => "Antigravity Light",
            Self::Afterburner => "Afterburner",
            Self::VistaAero => "Windows Vista Aero",
            Self::LiquidGlass => "macOS Liquid Glass",
            Self::Windows2000 => "Windows 2000",
            Self::WinXp => "Windows XP",
            Self::MacOs9 => "Mac OS 9",
            Self::TokyoNight => "Tokyo Night",
            Self::CatppuccinMocha => "Catppuccin Mocha",
            Self::CatppuccinLatte => "Catppuccin Latte",
            Self::GruvboxDark => "Gruvbox Dark",
            Self::GruvboxLight => "Gruvbox Light",
            Self::RosePine => "Rosé Pine",
            Self::RosePineDawn => "Rosé Pine Dawn",
            Self::HighContrastDark => "High Contrast Dark",
            Self::HighContrastLight => "High Contrast Light",
            Self::NextStep => "NeXTSTEP",
            Self::EInk => "E-ink",
        }
    }

    /// The theme after this one in [`Self::ALL`], which starts again after the last.
    pub fn next(self) -> Self {
        let at = Self::ALL.iter().position(|kind| *kind == self).unwrap_or(0);
        Self::ALL[(at + 1) % Self::ALL.len()]
    }

    pub fn from_name(s: &str) -> Option<Self> {
        let s = s.trim();
        match s.to_ascii_lowercase().as_str() {
            "light" => Some(Self::Light),
            "dark" | "paseo" | "paseo-dark" | "paseodark" => Some(Self::PaseoDark),
            "auto" | "system" => Some(Self::Auto),
            "zinc" => Some(Self::Zinc),
            "midnight" => Some(Self::Midnight),
            "claude" => Some(Self::Claude),
            "ghostty" => Some(Self::Ghostty),
            "nikus" => Some(Self::Nikus),
            "black" | "pure-black" | "pureblack" | "pure black" => Some(Self::PureBlack),
            "antigravity" => Some(Self::Antigravity),
            "antigravity-light" | "antigravitylight" | "antigravity light" => Some(Self::AntigravityLight),
            "afterburner" => Some(Self::Afterburner),
            "vista"
            | "aero"
            | "vista-aero"
            | "vistaaero"
            | "vista aero"
            | "windows-vista-aero"
            | "windows vista aero"
            | "frutiger-aero" => Some(Self::VistaAero),
            "liquid-glass"
            | "liquidglass"
            | "liquid glass"
            | "glass"
            | "macos-liquid-glass"
            | "macos liquid glass"
            | "tahoe" => Some(Self::LiquidGlass),
            "win2k" | "windows-2000" | "windows2000" | "windows 2000" => Some(Self::Windows2000),
            "mac os 9" | "macos9" | "macos-9" | "mac-os-9" | "platinum" | "classic-mac" | "os9" => Some(Self::MacOs9),
            "e-ink" | "eink" | "paper" => Some(Self::EInk),
            "winxp"
            | "xp"
            | "win-xp"
            | "windows-xp"
            | "windowsxp"
            | "windows xp"
            | "luna"
            | "winxp-luna"
            | "windows-xp-luna"
            | "windows xp luna" => Some(Self::WinXp),
            "nextstep" | "next-step" | "next" | "openstep" => Some(Self::NextStep),
            "high-contrast-dark" | "highcontrastdark" | "high contrast dark" | "high-contrast" | "high contrast" => {
                Some(Self::HighContrastDark)
            }
            "high-contrast-light" | "highcontrastlight" | "high contrast light" => Some(Self::HighContrastLight),
            "tokyo-night" | "tokyonight" | "tokyo night" | "tokyo_night" => Some(Self::TokyoNight),
            // Not "mocha" and "latte", which are the ids of the themes in Catppuccin plugins.
            "catppuccin mocha" | "catppuccin-mocha" | "catppuccinmocha" => Some(Self::CatppuccinMocha),
            "catppuccin latte" | "catppuccin-latte" | "catppuccinlatte" => Some(Self::CatppuccinLatte),
            "gruvbox" | "gruvbox-dark" | "gruvboxdark" | "gruvbox dark" => Some(Self::GruvboxDark),
            "gruvbox-light" | "gruvboxlight" | "gruvbox light" => Some(Self::GruvboxLight),
            _ => rose_pine::from_name(s),
        }
    }

    /// Whether the interface is set in the classic font, see [`fonts_of`].
    pub const fn has_classic_font(self) -> bool {
        matches!(self, Self::Windows2000 | Self::WinXp | Self::MacOs9)
    }

    /// Swatch color, matching `theme.ts` for Paseo themes.
    pub const fn swatch(self) -> Color32 {
        match self {
            Self::Light => Color32::from_rgb(0xFF, 0xFF, 0xFF),
            Self::PaseoDark => Color32::from_rgb(0x2D, 0x8B, 0x62),
            Self::Auto => Color32::from_rgb(0x71, 0x75, 0x74),
            Self::Zinc => Color32::from_rgb(0x80, 0x80, 0x80),
            Self::Midnight => Color32::from_rgb(0x4A, 0x6B, 0xA8),
            Self::Claude => Color32::from_rgb(0xD9, 0x77, 0x57),
            Self::Ghostty => Color32::from_rgb(0x8C, 0xAA, 0xEE),
            Self::Nikus => Color32::from_rgb(0xE1, 0xCD, 0x81),
            Self::PureBlack => Color32::from_rgb(0x00, 0x00, 0x00),
            Self::Antigravity => Color32::from_rgb(0x2F, 0x71, 0xE3),
            Self::AntigravityLight => Color32::from_rgb(0xD5, 0xE3, 0xF5),
            Self::Afterburner => Color32::from_rgb(0xFF, 0xAE, 0x42),
            Self::VistaAero => Color32::from_rgb(0x1E, 0xC2, 0xB0),
            Self::LiquidGlass => Color32::from_rgb(0x78, 0xB6, 0xFF),
            Self::Windows2000 => win2k::DESKTOP,
            Self::WinXp => winxp::LUNA_BLUE,
            Self::MacOs9 => macos9::THUMB,
            Self::TokyoNight => tokyo_night::BLUE,
            Self::CatppuccinMocha => catppuccin::MOCHA_MAUVE,
            Self::CatppuccinLatte => catppuccin::LATTE_MAUVE,
            Self::GruvboxDark => gruvbox::BRIGHT_ORANGE,
            Self::GruvboxLight => gruvbox::FADED_ORANGE,
            Self::RosePine => rose_pine::MAIN_SWATCH,
            Self::RosePineDawn => rose_pine::DAWN_SWATCH,
            Self::HighContrastDark => high_contrast::DARK_SWATCH,
            Self::HighContrastLight => high_contrast::LIGHT_SWATCH,
            Self::NextStep => nextstep::DESKTOP,
            Self::EInk => eink::PAPER,
        }
    }

    /// The default pair of Auto. The app resolves Auto with `AppConfig::auto_theme`, which knows the
    /// chosen pair.
    pub const fn resolve(self, system_dark: bool) -> Self {
        match self {
            Self::Auto => {
                if system_dark {
                    Self::PaseoDark
                } else {
                    Self::Light
                }
            }
            other => other,
        }
    }

    pub const fn is_dark(self) -> bool {
        !matches!(
            self,
            Self::Light
                | Self::AntigravityLight
                | Self::LiquidGlass
                | Self::Windows2000
                | Self::WinXp
                | Self::MacOs9
                | Self::CatppuccinLatte
                | Self::GruvboxLight
                | Self::RosePineDawn
                | Self::HighContrastLight
                | Self::NextStep
                | Self::EInk
        )
    }

    /// The heading that every picker lists the theme under. Auto stands above them without one.
    pub const fn group(self) -> Option<ThemeGroup> {
        match self {
            Self::Auto => None,
            Self::Light
            | Self::AntigravityLight
            | Self::LiquidGlass
            | Self::CatppuccinLatte
            | Self::GruvboxLight
            | Self::RosePineDawn
            | Self::EInk => Some(ThemeGroup::Light),
            Self::PaseoDark
            | Self::Zinc
            | Self::Midnight
            | Self::Claude
            | Self::Ghostty
            | Self::Nikus
            | Self::PureBlack
            | Self::Antigravity
            | Self::Afterburner
            | Self::TokyoNight
            | Self::CatppuccinMocha
            | Self::GruvboxDark
            | Self::RosePine => Some(ThemeGroup::Dark),
            Self::VistaAero | Self::Windows2000 | Self::WinXp | Self::MacOs9 | Self::NextStep => {
                Some(ThemeGroup::Retro)
            }
            Self::HighContrastDark | Self::HighContrastLight => Some(ThemeGroup::Accessibility),
        }
    }
}

const fn premul(c: u8, a: u8) -> u8 {
    ((c as u16 * a as u16 + 127) / 255) as u8
}

pub const fn rgba_translucent(r: u8, g: u8, b: u8, a: u8) -> Color32 {
    Color32::from_rgba_premultiplied(premul(r, a), premul(g, a), premul(b, a), a)
}

/// Visual rendering style of a translucent glass theme.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GlassKind {
    /// Windows Vista Aero: dark sapphire & emerald-cyan Aurora ribbons, diagonal glass streaks,
    /// and a glossy top-half gel cap.
    VistaAero,
    /// macOS Liquid Glass: luminous crystal-mist optical backdrop, continuous curved lens depth,
    /// iridescent edge refraction, and capsule glass controls.
    LiquidGlass,
}

/// Translucent glass material tokens shared by Windows Vista Aero and macOS Liquid Glass.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct GlassMaterial {
    /// Determines backdrop shader mode, lens shading profile, and capsule geometry.
    pub kind: GlassKind,
    /// Base tone of the shell glass backdrop.
    pub aurora_base: Color32,
    /// Primary mid-tone backdrop curtain / atmospheric azure hue.
    pub aurora_teal: Color32,
    /// Luminous upper specular highlight / glacier bloom hue.
    pub aurora_cyan: Color32,
    /// Secondary backdrop hue (Vista emerald ribbon or Liquid Glass iridescent lilac dispersion).
    pub aurora_emerald: Color32,
    /// Upper specular gloss cap peak (top of gel/glass controls).
    pub sheen_top: Color32,
    /// Midline gloss dropoff before the lower glass depth.
    pub sheen_mid: Color32,
    /// Crisp Fresnel top specular edge catch-light.
    pub rim_top: Color32,
    /// Soft refractive caustic bounce along bottom edges.
    pub rim_bottom: Color32,
    /// Outer bevel shadow ring separating glass from the backdrop.
    pub bevel_outer: Color32,
    /// Cool top translucent frost wash for cards/overlays.
    pub tint_top: Color32,
    /// Deep bottom frost wash for vertical lens depth.
    pub tint_bottom: Color32,
    /// Luminous accent glow for active/primary glass controls.
    pub glow_accent: Color32,
    /// Opacity (`0..=255`) of the frosted content card over the shell backdrop.
    pub card_alpha: u8,
}

impl GlassMaterial {
    pub const fn vista_aero() -> Self {
        Self {
            kind: GlassKind::VistaAero,
            aurora_base: Color32::from_rgb(0x07, 0x13, 0x21),
            aurora_teal: Color32::from_rgb(0x09, 0x4A, 0x5F),
            aurora_cyan: Color32::from_rgb(0x24, 0x80, 0x94),
            aurora_emerald: Color32::from_rgb(0x13, 0x7D, 0x63),
            sheen_top: rgba_translucent(0xEE, 0xFA, 0xFF, 72),
            sheen_mid: rgba_translucent(0xBE, 0xEA, 0xFF, 18),
            rim_top: rgba_translucent(0xE8, 0xF8, 0xFF, 172),
            rim_bottom: rgba_translucent(0x6E, 0xDC, 0xFF, 76),
            bevel_outer: rgba_translucent(0x03, 0x0B, 0x16, 152),
            tint_top: rgba_translucent(0x88, 0xD4, 0xFF, 28),
            tint_bottom: rgba_translucent(0x06, 0x14, 0x24, 52),
            glow_accent: Color32::from_rgb(0x4C, 0xD2, 0xFF),
            card_alpha: 224,
        }
    }

    pub const fn liquid_glass() -> Self {
        Self {
            kind: GlassKind::LiquidGlass,
            aurora_base: Color32::from_rgb(0xD2, 0xE0, 0xF2),
            aurora_teal: Color32::from_rgb(0x96, 0xC4, 0xFA),
            aurora_cyan: Color32::from_rgb(0xF8, 0xFB, 0xFF),
            aurora_emerald: Color32::from_rgb(0xCC, 0xBF, 0xFA),
            sheen_top: rgba_translucent(0xFF, 0xFF, 0xFF, 158),
            sheen_mid: rgba_translucent(0xF2, 0xF7, 0xFF, 60),
            rim_top: rgba_translucent(0xFF, 0xFF, 0xFF, 232),
            rim_bottom: rgba_translucent(0x8C, 0xC4, 0xFF, 96),
            bevel_outer: rgba_translucent(0x14, 0x28, 0x4A, 58),
            tint_top: rgba_translucent(0xFF, 0xFF, 0xFF, 84),
            tint_bottom: rgba_translucent(0xB4, 0xCA, 0xE8, 44),
            glow_accent: Color32::from_rgb(0x52, 0xA8, 0xFF),
            card_alpha: 204,
        }
    }
}

/// Complete semantic color palette matching Paseo's `src/styles/theme.ts` and `derive-colors.ts`.
#[derive(Clone, Copy, Debug, PartialEq, Hash)]
pub struct Palette {
    pub dark: bool,
    /// Draws bevels, square corners and pixel icons, see [`win2k`].
    pub win2k: bool,
    /// Draws Windows XP Luna chrome, rounded glossy buttons, orange-topped tabs and blue titlebars.
    pub winxp: bool,
    pub macos9: bool,
    /// Colors code and the matching terminal as Tokyo Night does, see [`tokyo_night`].
    pub tokyo_night: bool,
    /// Colors code, terminals and selected text as the Catppuccin style guide does, see [`catppuccin`].
    pub catppuccin: bool,
    /// Colors code and a matching terminal as Gruvbox does, see [`gruvbox`]. Never set for a plugin theme.
    pub gruvbox: bool,
    /// Colors code and terminals as [`rose_pine`] does.
    pub rose_pine: bool,
    /// Keeps text at a contrast of 7 and draws lines around what is hovered or selected, see [`high_contrast`].
    pub high_contrast: bool,
    /// Draws bevels in four grays, square corners and a black title bar, see [`nextstep`].
    pub nextstep: bool,
    /// Lies flat, marks a state with its shape and sets code in weights of grey, see [`eink`].
    pub eink: bool,
    pub swatch: Color32,
    /// Optional translucent frosted/glossy glass material finish.
    pub glass: Option<GlassMaterial>,
    // Surfaces
    pub surface0: Color32,
    pub surface_sidebar: Color32,
    pub surface1: Color32,
    pub surface2: Color32,
    pub surface3: Color32,
    pub surface4: Color32,
    pub surface_hover: Color32,
    pub surface_selected: Color32,
    pub surface_sidebar_hover: Color32,
    pub surface_sidebar_selected: Color32,
    // 3-rung translucent border ladder + tree guide
    pub border: Color32,
    pub border_accent: Color32,
    pub border_focus: Color32,
    pub tree_guide: Color32,
    // Text
    pub foreground: Color32,
    pub foreground_muted: Color32,
    pub foreground_extra_muted: Color32,
    // Accents
    pub accent: Color32,
    pub accent_hover: Color32,
    pub accent_bright: Color32,
    pub accent_foreground: Color32,
    pub destructive: Color32,
    // Inline status
    pub status_success: Color32,
    pub status_danger: Color32,
    pub status_warning: Color32,
    pub status_merged: Color32,
    // Sidebar status dots (higher chroma)
    pub dot_running: Color32,
    pub dot_warning: Color32,
    pub dot_rate_limit: Color32,
    pub dot_danger: Color32,
    pub dot_success: Color32,
    pub dot_idle: Color32,
    // Diff colors
    pub diff_add_text: Color32,
    pub diff_del_text: Color32,
    pub diff_add_bg: Color32,
    pub diff_del_bg: Color32,
}

impl Palette {
    pub const fn for_theme(kind: ThemeKind) -> Self {
        Self::for_theme_resolved(kind, true)
    }

    /// Whether this theme uses a dark terminal surface (all dark themes plus classic Windows
    /// Command Prompt themes).
    pub const fn has_dark_terminal(&self) -> bool {
        self.dark || self.win2k || self.winxp
    }

    /// Terminal viewport background color. Classic Windows themes use a dark `cmd.exe` backdrop.
    pub const fn terminal_bg(&self) -> Color32 {
        if self.win2k {
            Color32::from_rgb(0x00, 0x00, 0x00)
        } else if self.winxp {
            Color32::from_rgb(0x0C, 0x0C, 0x0C)
        } else {
            self.surface0
        }
    }

    /// Default terminal text color.
    pub const fn terminal_fg(&self) -> Color32 {
        if self.win2k {
            Color32::from_rgb(0xC0, 0xC0, 0xC0)
        } else if self.winxp {
            Color32::from_rgb(0xCC, 0xCC, 0xCC)
        } else {
            self.foreground
        }
    }

    /// Terminal cursor color for focused and unfocused states.
    pub const fn terminal_cursor(&self, focused: bool) -> Color32 {
        if self.win2k || self.winxp {
            if focused {
                Color32::from_rgb(0xE8, 0xE8, 0xE8)
            } else {
                Color32::from_rgb(0x80, 0x80, 0x80)
            }
        } else if focused {
            self.foreground
        } else {
            self.foreground_muted
        }
    }

    /// Translucent selection highlight fill for document text.
    pub fn text_selection_fill(&self) -> Color32 {
        if self.win2k || self.winxp {
            let c = self.surface_selected;
            return Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), 88);
        }
        if self.catppuccin {
            return catppuccin::selection(self.dark);
        }
        if self.high_contrast {
            return high_contrast::text_selection(self);
        }
        // An accent as bright as the text needs a fainter tint behind it.
        let accent = self.accent_tint(1.0);
        let tint = match (self.dark, contrast(accent, self.foreground) < 2.0) {
            (true, true) => 48,
            (true, false) => 105,
            (false, _) => 64,
        };
        Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), tint)
    }

    /// Terminal text selection highlight fill.
    pub fn terminal_selection(&self) -> Color32 {
        if self.win2k {
            Color32::from_rgba_unmultiplied(0xC0, 0xC0, 0xC0, 72)
        } else if self.winxp {
            Color32::from_rgba_unmultiplied(0x31, 0x6A, 0xC5, 110)
        } else if self.high_contrast {
            high_contrast::text_selection(self)
        } else {
            self.foreground.gamma_multiply(if self.dark { 0.2 } else { 0.15 })
        }
    }

    /// The terminal's 16 ANSI colours. Classic Windows themes use a readable dark Windows Console
    /// palette; other themes use the web app's hues with black and white derived from the theme.
    pub fn terminal_ansi(&self) -> [Color32; 16] {
        if self.tokyo_night {
            return tokyo_night::terminal_ansi();
        }
        if self.catppuccin {
            return if self.dark { catppuccin::MOCHA_TERMINAL.ansi } else { catppuccin::LATTE_TERMINAL.ansi };
        }
        if self.gruvbox {
            return if self.dark { TerminalPalette::gruvbox_dark().ansi } else { gruvbox::light_terminal().ansi };
        }
        if self.win2k || self.winxp {
            let fg = self.terminal_fg();
            return [
                Color32::from_rgb(0x38, 0x38, 0x38), // Black (readable dark grey on black)
                Color32::from_rgb(0xD9, 0x3B, 0x3B), // Red
                Color32::from_rgb(0x13, 0xA1, 0x0E), // Green
                Color32::from_rgb(0xC1, 0x9C, 0x00), // Yellow
                Color32::from_rgb(0x3B, 0x78, 0xFF), // Blue
                Color32::from_rgb(0xC8, 0x50, 0xC0), // Magenta
                Color32::from_rgb(0x3A, 0x96, 0xDD), // Cyan
                fg,                                  // White / light grey
                Color32::from_rgb(0x76, 0x76, 0x76), // Bright Black
                Color32::from_rgb(0xE7, 0x48, 0x56), // Bright Red
                Color32::from_rgb(0x16, 0xC6, 0x0C), // Bright Green
                Color32::from_rgb(0xF9, 0xF1, 0xA5), // Bright Yellow
                Color32::from_rgb(0x61, 0xA8, 0xFF), // Bright Blue
                Color32::from_rgb(0xE0, 0x6C, 0xE0), // Bright Magenta
                Color32::from_rgb(0x61, 0xD6, 0xD6), // Bright Cyan
                Color32::from_rgb(0xF2, 0xF2, 0xF2), // Bright White
            ];
        }
        if self.rose_pine {
            return rose_pine::ansi(self.dark);
        }
        if self.high_contrast {
            return high_contrast::terminal_ansi(self);
        }
        if self.eink {
            return eink::ANSI;
        }
        let (black, bright_black, white, bright_white) = if self.dark {
            let white = Color32::from_rgb(0xD4, 0xD4, 0xD8);
            (self.surface4, self.foreground_extra_muted, white, Color32::from_rgb(0xF0, 0xF0, 0xF2))
        } else {
            let [dark, light] = [self.foreground_muted, self.foreground_extra_muted];
            (self.foreground, dark, dark.lerp_to_gamma(light, 0.5), light)
        };
        let hues: [u32; 12] = if self.dark {
            [
                0xE07070, 0x5DBA80, 0xD4A44A, 0x6A9DE0, 0xB07AD0, 0x4AABB8, 0xE89090, 0x7ECF9A,
                0xE0BE6E, 0x8AB4E8, 0xC49AE0, 0x6EC2CC,
            ]
        } else {
            [
                0xDC2626, 0x16A34A, 0xCA8A04, 0x2563EB, 0x9333EA, 0x0891B2, 0xEF4444, 0x22C55E,
                0xF59E0B, 0x3B82F6, 0xA855F7, 0x06B6D4,
            ]
        };
        let mut hues = hues.map(|rgb| {
            let [_, r, g, b] = rgb.to_be_bytes();
            Color32::from_rgb(r, g, b)
        });
        let (normal, bright) = hues.split_at_mut(6);
        let mut colors = [black; 16];
        colors[1..7].copy_from_slice(normal);
        colors[7] = white;
        colors[8] = bright_black;
        colors[9..15].copy_from_slice(bright);
        colors[15] = bright_white;
        colors
    }

    pub const fn for_theme_resolved(kind: ThemeKind, system_dark: bool) -> Self {
        match kind.resolve(system_dark) {
            ThemeKind::Light => Self::light(),
            ThemeKind::PaseoDark | ThemeKind::Auto => Self::paseo_dark(),
            ThemeKind::Zinc => Self::zinc(),
            ThemeKind::Midnight => Self::midnight(),
            ThemeKind::Claude => Self::claude(),
            ThemeKind::Ghostty => Self::ghostty(),
            ThemeKind::Nikus => Self::nikus(),
            ThemeKind::PureBlack => Self::pure_black(),
            ThemeKind::Antigravity => Self::antigravity(),
            ThemeKind::AntigravityLight => Self::antigravity_light(),
            ThemeKind::Afterburner => Self::afterburner(),
            ThemeKind::VistaAero => Self::vista_aero(),
            ThemeKind::LiquidGlass => Self::liquid_glass(),
            ThemeKind::Windows2000 => Self::windows_2000(),
            ThemeKind::WinXp => Self::windows_xp(),
            ThemeKind::MacOs9 => Self::platinum(),
            ThemeKind::TokyoNight => tokyo_night::palette(Self::dark_base()),
            ThemeKind::CatppuccinMocha => catppuccin::mocha(Self::dark_base()),
            ThemeKind::CatppuccinLatte => catppuccin::latte(Self::light()),
            ThemeKind::GruvboxDark => gruvbox::dark(Self::dark_base()),
            ThemeKind::GruvboxLight => gruvbox::light(Self::light()),
            ThemeKind::RosePine => rose_pine::main(Self::dark_base()),
            ThemeKind::RosePineDawn => rose_pine::dawn(Self::light()),
            ThemeKind::HighContrastDark => high_contrast::dark(Self::dark_base()),
            ThemeKind::HighContrastLight => high_contrast::light(Self::light()),
            ThemeKind::NextStep => Self::nextstep(),
            ThemeKind::EInk => eink::palette(Self::light()),
        }
    }

    /// Uses the window face for pages of controls in classic themes.
    pub const fn on_face(self) -> Self {
        if self.macos9 {
            Self { surface0: macos9::FACE, ..self }
        } else if self.win2k {
            Self { surface0: win2k::FACE, ..self }
        } else if self.winxp {
            Self { surface0: winxp::FACE, ..self }
        } else if self.nextstep {
            Self { surface0: nextstep::FACE, ..self }
        } else {
            self
        }
    }

    /// Colors for the contents of a selected row.
    pub const fn on_selection(self) -> Self {
        if self.macos9 {
            return Self {
                surface_sidebar: macos9::SELECTION,
                surface1: macos9::SELECTION,
                foreground_extra_muted: macos9::TEXT,
                ..self
            };
        }
        if self.win2k {
            const WHITE: Color32 = Color32::WHITE;
            const QUIET: Color32 = Color32::from_rgb(0xC6, 0xCF, 0xE6);
            const SUCCESS: Color32 = Color32::from_rgb(0x9C, 0xE8, 0xA6);
            const DANGER: Color32 = Color32::from_rgb(0xFF, 0xB3, 0xAB);
            const WARNING: Color32 = Color32::from_rgb(0xFF, 0xD9, 0x8A);
            const MERGED: Color32 = Color32::from_rgb(0xDF, 0xB8, 0xFF);
            return Self {
                foreground: WHITE,
                foreground_muted: WHITE,
                foreground_extra_muted: QUIET,
                accent: Color32::from_rgb(0xA6, 0xCA, 0xF0),
                accent_bright: WHITE,
                surface_sidebar: win2k::SELECTION,
                surface1: win2k::SELECTION,
                status_success: SUCCESS,
                status_danger: DANGER,
                status_warning: WARNING,
                status_merged: MERGED,
                dot_running: Color32::from_rgb(0xA6, 0xCA, 0xF0),
                dot_rate_limit: MERGED,
                dot_warning: WARNING,
                dot_danger: DANGER,
                dot_success: SUCCESS,
                dot_idle: QUIET,
                diff_add_text: SUCCESS,
                diff_del_text: DANGER,
                ..self
            };
        }
        if self.winxp {
            const WHITE: Color32 = Color32::WHITE;
            const QUIET: Color32 = Color32::from_rgb(0xE2, 0xEC, 0xFF);
            const SUCCESS: Color32 = Color32::from_rgb(0xCE, 0xFC, 0xD4);
            const DANGER: Color32 = Color32::from_rgb(0xFF, 0xEC, 0xEA);
            const WARNING: Color32 = Color32::from_rgb(0xFF, 0xE8, 0xAD);
            const MERGED: Color32 = Color32::from_rgb(0xF4, 0xE4, 0xFF);
            const RUNNING: Color32 = Color32::from_rgb(0xDF, 0xEC, 0xFF);
            return Self {
                foreground: WHITE,
                foreground_muted: WHITE,
                foreground_extra_muted: QUIET,
                accent: RUNNING,
                accent_bright: WHITE,
                surface_sidebar: winxp::SELECTION,
                surface1: winxp::SELECTION,
                surface2: Color32::from_rgb(0x1B, 0x49, 0xAE),
                status_success: SUCCESS,
                status_danger: DANGER,
                status_warning: WARNING,
                status_merged: MERGED,
                dot_running: RUNNING,
                dot_rate_limit: MERGED,
                dot_warning: WARNING,
                dot_danger: DANGER,
                dot_success: SUCCESS,
                dot_idle: QUIET,
                diff_add_text: SUCCESS,
                diff_del_text: DANGER,
                ..self
            };
        }
        if self.nextstep {
            return Self { surface_sidebar: nextstep::PAPER, surface1: nextstep::PAPER, ..self };
        }
        self
    }

    /// [`Self::on_selection`] for a row, a chip or a tile that is `selected`.
    pub const fn when_selected(self, selected: bool) -> Self {
        if selected { self.on_selection() } else { self }
    }

    /// The palette for a menu, a tooltip or a raised button, whose surface stays the same on a
    /// selected row.
    pub const fn on_own_surface(self) -> Self {
        if self.macos9 {
            Self::platinum()
        } else if self.win2k {
            Self::windows_2000()
        } else if self.winxp {
            Self::windows_xp()
        } else if self.nextstep {
            Self::nextstep()
        } else {
            self
        }
    }

    /// The palette for Markdown and code on a card. In Windows 2000 and NeXTSTEP the card is as gray
    /// as the fill behind code, so that fill is white there.
    pub const fn on_card(self) -> Self {
        if self.win2k || self.nextstep { Self { surface2: win2k::WINDOW, ..self } } else { self }
    }

    /// What a block of code or a diagram is drawn on.
    pub const fn block_fill(&self) -> Color32 {
        if self.win2k || self.nextstep { win2k::WINDOW } else { self.surface1 }
    }

    /// Builds a full `Palette` from a plugin-contributed theme (such as `win2k-theme`).
    pub fn from_plugin_theme(theme: &crate::plugin_aot::AotPluginTheme) -> Self {
        let dark = !theme.appearance.eq_ignore_ascii_case("light");
        let mut p = if dark { Self::dark_base() } else { Self::light() };
        let pick = |keys: &[&str]| {
            keys.iter().find_map(|k| {
                theme
                    .colors
                    .get(*k)
                    .and_then(|v| crate::plugin_aot::parse_css_color(v))
            })
        };
        if let Some(c) = pick(&["background", "surface0"]) {
            p.surface0 = c;
            p.swatch = c;
        }
        if let Some(c) = pick(&["raised", "surface1"]) {
            p.surface1 = c;
        }
        if let Some(c) = pick(&["control", "surface2"]) {
            p.surface2 = c;
        }
        if let Some(c) = pick(&["surface3"]) {
            p.surface3 = c;
        }
        if let Some(c) = pick(&["surface4"]) {
            p.surface4 = c;
        }
        if let Some(c) = pick(&["sidebar", "surfaceSidebar"]) {
            p.surface_sidebar = c;
        }
        if let Some(c) = pick(&["sidebarHover", "surfaceSidebarHover"]) {
            p.surface_sidebar_hover = c;
            p.surface_hover = c;
        }
        if let Some(c) = pick(&["sidebarSelected", "surfaceSidebarSelected"]) {
            p.surface_sidebar_selected = c;
            p.surface_selected = c;
        }
        if let Some(c) = pick(&["border"]) {
            p.border = c;
            p.border_accent = c;
        }
        if let Some(c) = pick(&["ring", "borderFocus"]) {
            p.border_focus = c;
        }
        if let Some(c) = pick(&["foreground"]) {
            p.foreground = c;
        }
        if let Some(c) = pick(&["mutedForeground", "foregroundMuted"]) {
            p.foreground_muted = c;
        }
        if let Some(c) = pick(&["foregroundExtraMuted"]) {
            p.foreground_extra_muted = c;
        }
        if let Some(c) = pick(&["accent"]) {
            p.accent = c;
            p.accent_hover = c;
            p.accent_bright = c;
        }
        if let Some(c) = pick(&["accentForeground"]) {
            p.accent_foreground = c;
        } else {
            p.accent_foreground = p.on_accent(p.accent);
        }
        // Cards pair bright accent checkmarks with `surface3` discs.
        let toward_text = |c: Color32, share: f32| c.lerp_to_gamma(p.foreground, share);
        for step in 1..=10 {
            if contrast(p.accent_bright, p.surface1) >= 3.0 {
                break;
            }
            p.accent_bright = toward_text(p.accent, step as f32 * 0.1);
        }
        if contrast(p.surface3, p.surface1) < 1.1 {
            p.surface3 = toward_text(p.surface1, 0.12);
        }
        if theme.glass {
            let mut g = if dark {
                GlassMaterial::vista_aero()
            } else {
                GlassMaterial::liquid_glass()
            };
            if let Some(c) = pick(&["auroraBase"]) {
                g.aurora_base = c;
            }
            if let Some(c) = pick(&["auroraTeal"]) {
                g.aurora_teal = c;
            }
            if let Some(c) = pick(&["auroraCyan"]) {
                g.aurora_cyan = c;
            }
            if let Some(c) = pick(&["auroraEmerald"]) {
                g.aurora_emerald = c;
            }
            g.glow_accent = p.accent_bright;
            p.glass = Some(g);
        }
        p
    }

    /// The fill of a meter that is far from its limit: the accent, unless that reads as a warning.
    pub fn meter(&self) -> Color32 {
        if self.is_accent_alarming() { self.foreground_muted } else { self.accent_bright }
    }

    /// The color of work in a chart that also marks failures: the accent, or blue where that reads as one.
    pub fn work(&self) -> Color32 {
        if self.is_accent_alarming() { self.dot_running } else { self.accent_bright }
    }

    fn is_accent_alarming(&self) -> bool {
        let close = |to: Color32| {
            let pairs = self.accent_bright.to_array().into_iter().zip(to.to_array());
            pairs.into_iter().all(|(a, b)| a.abs_diff(b) < 48)
        };
        close(self.dot_danger) || close(self.dot_warning)
    }

    pub const fn classic_controls(&self) -> bool {
        self.win2k || self.winxp || self.macos9 || self.nextstep
    }

    /// NeXTSTEP was set in Helvetica, which the standard interface font is closer to.
    pub const fn has_classic_font(&self) -> bool {
        self.classic_controls() && !self.nextstep
    }

    /// `shadow` as this theme casts it.
    pub const fn shadow(&self, shadow: egui::Shadow) -> egui::Shadow {
        if self.eink { egui::Shadow::NONE } else { shadow }
    }

    /// Whether states differ in shape and not only in color.
    pub fn has_shaped_states(&self) -> bool {
        self.eink || crate::motion::is_calm()
    }

    /// Whether buttons and thin marks have different hues, as the amber and blue of Afterburner.
    pub const fn has_two_accents(&self) -> bool {
        let [r, _, b, _] = self.accent.to_array();
        let [bright_r, _, bright_b, _] = self.accent_bright.to_array();
        (r > b) != (bright_r > bright_b)
    }

    /// A faint fill of the accent, in the hue of the marks drawn on it.
    pub fn accent_tint(&self, share: f32) -> Color32 {
        let ink = if self.has_two_accents() { self.accent_bright } else { self.accent };
        ink.gamma_multiply(share)
    }

    /// The least contrast of text in this theme.
    pub const fn least_contrast(&self) -> f32 {
        if self.high_contrast { high_contrast::TEXT } else { 4.5 }
    }

    /// The outline of a control under the pointer. Where the focus has a color of its own, hover does not use it.
    pub fn hover_border(&self) -> Color32 {
        if self.high_contrast { self.border_accent } else { self.border_focus }
    }

    /// `ink` for less important text, `share` as strong where the theme may dim text.
    pub fn dimmed(&self, ink: Color32, share: f32) -> Color32 {
        if self.high_contrast { ink } else { ink.gamma_multiply(share) }
    }

    /// Link/text accent (bright accent is too pale on white).
    pub fn accent_text(&self) -> Color32 {
        if contrast(self.accent_bright, self.surface1) >= self.least_contrast() { self.accent_bright } else { self.accent }
    }

    /// One of [`PROFILE_COLORS`] by its name.
    pub fn profile_color(&self, name: &str) -> Option<Color32> {
        let (_, dark, light) = PROFILE_COLORS.into_iter().find(|(known, ..)| *known == name)?;
        Some(if self.high_contrast {
            self.status_text(if self.dark { dark } else { light }, self.surface1)
        } else if self.macos9 || self.nextstep { self.status_text(light, self.surface1) } else if self.dark { dark } else { light })
    }

    /// Keeps small text readable against its painted background.
    pub fn status_text(&self, color: Color32, background: Color32) -> Color32 {
        let least = self.least_contrast();
        if contrast(color, background) >= least {
            return color;
        }
        let anchor = if contrast(Color32::BLACK, background) >= contrast(Color32::WHITE, background) {
            Color32::BLACK
        } else {
            Color32::WHITE
        };
        let (mut low, mut high) = (0, 32);
        while high - low > 1 {
            let mid = (low + high) / 2;
            if contrast(color.lerp_to_gamma(anchor, mid as f32 / 32.0), background) >= least {
                high = mid;
            } else {
                low = mid;
            }
        }
        color.lerp_to_gamma(anchor, high as f32 / 32.0)
    }

    /// Ink for text and icons on a solid accent fill.
    pub fn on_accent(&self, fill: Color32) -> Color32 {
        if contrast(self.accent_foreground, fill) >= self.least_contrast() {
            self.accent_foreground
        } else if contrast(Color32::BLACK, fill) >= contrast(Color32::WHITE, fill) {
            Color32::BLACK
        } else {
            Color32::WHITE
        }
    }

    /// The colours for a row that may be selected. Its fill needs stronger quiet text.
    pub fn in_row(&self, selected: bool) -> Self {
        self.in_row_on(selected, self.surface_sidebar.blend(crate::ui::widgets::selected_fill(self)))
    }

    /// Like [`Self::in_row`], for a row with the opaque fill `under`.
    pub fn in_row_on(&self, selected: bool, under: Color32) -> Self {
        if selected
            && ((self.macos9 && under == macos9::SELECTION)
                || (self.win2k && under == win2k::SELECTION)
                || (self.winxp && under == winxp::SELECTION)
                || (self.nextstep && under == nextstep::PAPER))
        {
            return self.on_selection();
        }
        let mut row = *self;
        if selected {
            row.status_success = self.status_text(self.status_success, under);
            row.status_warning = self.status_text(self.status_warning, under);
            row.status_danger = self.status_text(self.status_danger, under);
            row.status_merged = self.status_text(self.status_merged, under);
            row.foreground_muted = self.status_text(self.foreground_muted, under);
            row.foreground_extra_muted = row.foreground_muted;
            if self.glass.is_some() {
                // The glass of the row lies over the lines of the tree.
                row.tree_guide = Color32::TRANSPARENT;
            }
        }
        row
    }

    /// Whether links need an underline because their colour is close to that of the text.
    pub fn underlines_links(&self) -> bool {
        if self.win2k || self.high_contrast {
            return true;
        }
        let (link, text) = (self.accent_text().to_array(), self.foreground.to_array());
        link.iter().zip(text).all(|(a, b)| a.abs_diff(b) < 48)
    }

    const fn dark_base() -> Self {
        Self {
            dark: true,
            win2k: false,
            winxp: false,
            macos9: false,
            tokyo_night: false,
            catppuccin: false,
            gruvbox: false,
            rose_pine: false,
            high_contrast: false,
            nextstep: false,
            eink: false,
            swatch: ThemeKind::PaseoDark.swatch(),
            glass: None,
            surface0: Color32::from_rgb(0x18, 0x1B, 0x1A),
            surface_sidebar: Color32::from_rgb(0x14, 0x17, 0x16),
            surface1: Color32::from_rgb(0x1E, 0x21, 0x20),
            surface2: Color32::from_rgb(0x27, 0x2A, 0x29),
            surface3: Color32::from_rgb(0x43, 0x46, 0x45),
            surface4: Color32::from_rgb(0x59, 0x5B, 0x5B),
            surface_hover: Color32::from_rgb(0x22, 0x24, 0x23),
            surface_selected: Color32::from_rgb(0x2B, 0x2D, 0x2C),
            surface_sidebar_hover: Color32::from_rgb(0x1F, 0x21, 0x20),
            surface_sidebar_selected: Color32::from_rgb(0x28, 0x2A, 0x29),
            border: rgba_translucent(0xFA, 0xFA, 0xFA, 18),
            border_accent: rgba_translucent(0xFA, 0xFA, 0xFA, 30),
            border_focus: rgba_translucent(0xFA, 0xFA, 0xFA, 100),
            tree_guide: rgba_translucent(0xFA, 0xFA, 0xFA, 28),
            foreground: Color32::from_rgb(0xFA, 0xFA, 0xFA),
            foreground_muted: Color32::from_rgb(0xA1, 0xA5, 0xA4),
            foreground_extra_muted: Color32::from_rgb(0x92, 0x96, 0x95),
            accent: Color32::from_rgb(0x20, 0x74, 0x4A),
            accent_hover: Color32::from_rgb(0x25, 0x84, 0x55),
            accent_bright: Color32::from_rgb(0x7C, 0xCB, 0xA0),
            accent_foreground: Color32::from_rgb(0xFF, 0xFF, 0xFF),
            destructive: Color32::from_rgb(0xC6, 0x4F, 0x43),
            status_success: Color32::from_rgb(0x6C, 0xB1, 0x7B),
            status_danger: Color32::from_rgb(0xD8, 0x84, 0x7B),
            status_warning: Color32::from_rgb(0xC0, 0x96, 0x64),
            status_merged: Color32::from_rgb(0xA8, 0x90, 0xD5),
            dot_running: Color32::from_rgb(0x5C, 0xAA, 0xF6),
            dot_rate_limit: Color32::from_rgb(0xB0, 0x8B, 0xFF),
            dot_warning: Color32::from_rgb(0xDB, 0x93, 0x2E),
            dot_danger: Color32::from_rgb(0xF7, 0x79, 0x6D),
            dot_success: Color32::from_rgb(0x35, 0xC2, 0x64),
            dot_idle: Color32::from_rgb(0x5B, 0x5E, 0x5D),
            diff_add_text: Color32::from_rgb(0x4A, 0xDE, 0x80),
            diff_del_text: Color32::from_rgb(0xF8, 0x71, 0x71),
            diff_add_bg: Color32::from_rgba_premultiplied(7, 24, 10, 38),
            diff_del_bg: Color32::from_rgba_premultiplied(27, 9, 8, 28),
        }
    }

    /// Paseo Dark: subtle teal-green tint (default).
    const fn paseo_dark() -> Self {
        Self::dark_base()
    }

    /// Zinc: neutral gray, no tint.
    const fn zinc() -> Self {
        let mut p = Self::dark_base();
        p.swatch = ThemeKind::Zinc.swatch();
        p.surface0 = Color32::from_rgb(0x18, 0x18, 0x1B);
        p.surface_sidebar = Color32::from_rgb(0x13, 0x13, 0x16);
        p.surface1 = Color32::from_rgb(0x1F, 0x1F, 0x22);
        p.surface2 = Color32::from_rgb(0x27, 0x27, 0x2A);
        p.surface3 = Color32::from_rgb(0x3F, 0x3F, 0x46);
        p.surface4 = Color32::from_rgb(0x52, 0x52, 0x5B);
        p.surface_hover = Color32::from_rgb(0x22, 0x22, 0x24);
        p.surface_selected = Color32::from_rgb(0x2B, 0x2B, 0x2C);
        p.surface_sidebar_hover = Color32::from_rgb(0x1E, 0x1E, 0x20);
        p.surface_sidebar_selected = Color32::from_rgb(0x27, 0x27, 0x29);
        p.tree_guide = rgba_translucent(0xFA, 0xFA, 0xFA, 29);
        p.foreground_muted = Color32::from_rgb(0xA1, 0xA1, 0xAA);
        p.foreground_extra_muted = Color32::from_rgb(0x91, 0x91, 0x9A);
        p.accent = Color32::from_rgb(0xE4, 0xE4, 0xE7);
        p.accent_hover = Color32::from_rgb(0xF4, 0xF4, 0xF5);
        p.accent_bright = Color32::from_rgb(0xFA, 0xFA, 0xFA);
        p.accent_foreground = Color32::from_rgb(0x18, 0x18, 0x1B);
        p.destructive = Color32::from_rgb(0xC4, 0x4A, 0x4A);
        p.dot_idle = Color32::from_rgb(0x5B, 0x5B, 0x65);
        p
    }

    /// Midnight: subtle blue tint.
    const fn midnight() -> Self {
        let mut p = Self::dark_base();
        p.swatch = ThemeKind::Midnight.swatch();
        p.surface0 = Color32::from_rgb(0x16, 0x18, 0x20);
        p.surface_sidebar = Color32::from_rgb(0x12, 0x14, 0x20);
        p.surface1 = Color32::from_rgb(0x1C, 0x1E, 0x27);
        p.surface2 = Color32::from_rgb(0x25, 0x27, 0x31);
        p.surface3 = Color32::from_rgb(0x3C, 0x3E, 0x4C);
        p.surface4 = Color32::from_rgb(0x53, 0x55, 0x64);
        p.surface_hover = Color32::from_rgb(0x1F, 0x22, 0x2C);
        p.surface_selected = Color32::from_rgb(0x27, 0x2A, 0x35);
        p.surface_sidebar_hover = Color32::from_rgb(0x1C, 0x1E, 0x2B);
        p.surface_sidebar_selected = Color32::from_rgb(0x25, 0x28, 0x37);
        p.tree_guide = rgba_translucent(0xFA, 0xFA, 0xFA, 29);
        p.foreground_muted = Color32::from_rgb(0x9A, 0x9D, 0xB0);
        p.foreground_extra_muted = Color32::from_rgb(0x8E, 0x92, 0xA8);
        p.accent = Color32::from_rgb(0x3B, 0x6F, 0xCF);
        p.accent_hover = Color32::from_rgb(0x33, 0x60, 0xB8);
        p.accent_bright = Color32::from_rgb(0x7E, 0xAA, 0xEB);
        p.accent_foreground = Color32::from_rgb(0xFF, 0xFF, 0xFF);
        p.destructive = Color32::from_rgb(0xC4, 0x4A, 0x52);
        p.dot_idle = Color32::from_rgb(0x58, 0x5C, 0x71);
        p
    }

    const fn afterburner() -> Self {
        let mut p = Self::dark_base();
        p.swatch = ThemeKind::Afterburner.swatch();
        p.surface_sidebar = Color32::from_rgb(0x0B, 0x10, 0x1C);
        p.surface0 = Color32::from_rgb(0x10, 0x17, 0x26);
        p.surface1 = Color32::from_rgb(0x17, 0x21, 0x34);
        p.surface2 = Color32::from_rgb(0x20, 0x2D, 0x44);
        p.surface3 = Color32::from_rgb(0x30, 0x41, 0x5A);
        p.surface4 = Color32::from_rgb(0x45, 0x59, 0x73);
        p.surface_hover = Color32::from_rgb(0x1C, 0x2A, 0x41);
        p.surface_selected = Color32::from_rgb(0x24, 0x39, 0x54);
        p.surface_sidebar_hover = p.surface1;
        p.surface_sidebar_selected = Color32::from_rgb(0x1C, 0x30, 0x49);
        p.foreground = Color32::from_rgb(0xF3, 0xF7, 0xFF);
        p.foreground_muted = Color32::from_rgb(0xB4, 0xC4, 0xDC);
        p.foreground_extra_muted = Color32::from_rgb(0x90, 0xA4, 0xC0);
        p.border = rgba_translucent(0xAE, 0xD4, 0xFF, 28);
        p.border_accent = rgba_translucent(0xAE, 0xD4, 0xFF, 51);
        p.border_focus = rgba_translucent(0x6D, 0xCB, 0xFF, 184);
        p.tree_guide = p.border_accent;
        p.accent = p.swatch;
        p.accent_hover = Color32::from_rgb(0xFF, 0xC7, 0x6E);
        p.accent_foreground = p.surface_sidebar;
        p.accent_bright = Color32::from_rgb(0x72, 0xD3, 0xFF);
        p.dot_running = p.accent_bright;
        p.dot_idle = Color32::from_rgb(0x61, 0x76, 0x93);
        p.dot_warning = Color32::from_rgb(0xFF, 0xD9, 0x69);
        p.status_warning = p.dot_warning;
        p.status_success = Color32::from_rgb(0x62, 0xDC, 0xB0);
        p.status_danger = Color32::from_rgb(0xFF, 0x87, 0x91);
        p.status_merged = Color32::from_rgb(0xB6, 0xA0, 0xE0);
        p.diff_add_text = p.status_success;
        p.diff_del_text = p.status_danger;
        p
    }

    /// Windows Vista Aero: deep sapphire ocean, emerald-cyan Aurora ribbons, and glossy glass chrome.
    const fn vista_aero() -> Self {
        let mut p = Self::dark_base();
        p.swatch = ThemeKind::VistaAero.swatch();
        p.glass = Some(GlassMaterial::vista_aero());
        p.surface_sidebar = Color32::from_rgb(0x09, 0x15, 0x24);
        p.surface0 = Color32::from_rgb(0x0C, 0x19, 0x29);
        p.surface1 = Color32::from_rgb(0x12, 0x23, 0x37);
        p.surface2 = Color32::from_rgb(0x19, 0x2F, 0x47);
        p.surface3 = Color32::from_rgb(0x27, 0x44, 0x62);
        p.surface4 = Color32::from_rgb(0x3B, 0x5B, 0x7A);
        p.surface_hover = Color32::from_rgb(0x17, 0x2D, 0x45);
        p.surface_selected = Color32::from_rgb(0x1E, 0x3B, 0x59);
        p.surface_sidebar_hover = Color32::from_rgb(0x13, 0x28, 0x3E);
        p.surface_sidebar_selected = Color32::from_rgb(0x1B, 0x39, 0x56);
        p.border = rgba_translucent(0xC8, 0xEC, 0xFF, 44);
        p.border_accent = rgba_translucent(0xD8, 0xF3, 0xFF, 82);
        p.border_focus = rgba_translucent(0x7C, 0xDC, 0xFF, 200);
        p.tree_guide = rgba_translucent(0xC8, 0xEC, 0xFF, 48);
        p.foreground = Color32::from_rgb(0xF2, 0xF9, 0xFF);
        p.foreground_muted = Color32::from_rgb(0xC6, 0xDD, 0xEC);
        p.foreground_extra_muted = Color32::from_rgb(0xA5, 0xC5, 0xDB);
        p.accent = Color32::from_rgb(0x14, 0x6C, 0xB8);
        p.accent_hover = Color32::from_rgb(0x1A, 0x79, 0xCA);
        p.accent_bright = Color32::from_rgb(0x74, 0xDB, 0xFF);
        p.accent_foreground = Color32::from_rgb(0xFF, 0xFF, 0xFF);
        p.destructive = Color32::from_rgb(0xCC, 0x44, 0x52);
        p.status_success = Color32::from_rgb(0x5A, 0xE0, 0xA8);
        p.status_danger = Color32::from_rgb(0xFF, 0xA8, 0xB1);
        p.status_warning = Color32::from_rgb(0xFF, 0xD2, 0x6A);
        p.status_merged = Color32::from_rgb(0xCA, 0xB8, 0xFF);
        p.dot_running = Color32::from_rgb(0x66, 0xD8, 0xFF);
        p.dot_rate_limit = Color32::from_rgb(0xB8, 0x98, 0xFF);
        p.dot_warning = Color32::from_rgb(0xFF, 0xC8, 0x4A);
        p.dot_danger = Color32::from_rgb(0xFF, 0x72, 0x80);
        p.dot_success = Color32::from_rgb(0x3E, 0xDB, 0x96);
        p.dot_idle = Color32::from_rgb(0x6A, 0x8C, 0xAB);
        p.diff_add_text = Color32::from_rgb(0x5A, 0xE8, 0xAC);
        p.diff_del_text = Color32::from_rgb(0xFF, 0xA8, 0xB1);
        p.diff_add_bg = rgba_translucent(0x28, 0xD8, 0x90, 34);
        p.diff_del_bg = rgba_translucent(0xFF, 0x68, 0x78, 30);
        p
    }

    /// macOS Liquid Glass: luminous frosted crystal surfaces, iridescent specular edges, and capsule controls.
    const fn liquid_glass() -> Self {
        let mut p = Self::light();
        p.swatch = ThemeKind::LiquidGlass.swatch();
        p.glass = Some(GlassMaterial::liquid_glass());
        p.surface_sidebar = Color32::from_rgb(0xDC, 0xE6, 0xF3);
        p.surface0 = Color32::from_rgb(0xF7, 0xFA, 0xFF);
        p.surface1 = Color32::from_rgb(0xF3, 0xF7, 0xFD);
        p.surface2 = Color32::from_rgb(0xE4, 0xEC, 0xF7);
        p.surface3 = Color32::from_rgb(0xCC, 0xD8, 0xEA);
        p.surface4 = Color32::from_rgb(0xB4, 0xC3, 0xDA);
        p.surface_hover = Color32::from_rgb(0xE9, 0xF1, 0xFB);
        p.surface_selected = Color32::from_rgb(0xDA, 0xE8, 0xFA);
        p.surface_sidebar_hover = Color32::from_rgb(0xE6, 0xEF, 0xFA);
        p.surface_sidebar_selected = Color32::from_rgb(0xF3, 0xF8, 0xFF);
        p.border = rgba_translucent(0x10, 0x24, 0x44, 30);
        p.border_accent = rgba_translucent(0x10, 0x24, 0x44, 52);
        p.border_focus = rgba_translucent(0x09, 0x5A, 0xC8, 224);
        p.tree_guide = rgba_translucent(0x1D, 0x35, 0x58, 48);
        p.foreground = Color32::from_rgb(0x0F, 0x17, 0x2A);
        p.foreground_muted = Color32::from_rgb(0x3B, 0x47, 0x5E);
        p.foreground_extra_muted = Color32::from_rgb(0x4B, 0x57, 0x6E);
        p.accent = Color32::from_rgb(0x09, 0x5A, 0xC8);
        p.accent_hover = Color32::from_rgb(0x07, 0x4D, 0xAE);
        p.accent_bright = Color32::from_rgb(0x08, 0x54, 0xBC);
        p.accent_foreground = Color32::from_rgb(0xFF, 0xFF, 0xFF);
        p.destructive = Color32::from_rgb(0xC2, 0x2A, 0x36);
        p.status_success = Color32::from_rgb(0x10, 0x66, 0x3A);
        p.status_danger = Color32::from_rgb(0xAA, 0x22, 0x2E);
        p.status_warning = Color32::from_rgb(0x7A, 0x4A, 0x08);
        p.status_merged = Color32::from_rgb(0x68, 0x3C, 0xBF);
        p.dot_running = Color32::from_rgb(0x0E, 0x78, 0xE6);
        p.dot_rate_limit = Color32::from_rgb(0x78, 0x4A, 0xDE);
        p.dot_warning = Color32::from_rgb(0xC4, 0x7B, 0x10);
        p.dot_danger = Color32::from_rgb(0xDF, 0x32, 0x3E);
        p.dot_success = Color32::from_rgb(0x1F, 0x9C, 0x56);
        p.dot_idle = Color32::from_rgb(0x62, 0x70, 0x88);
        p.diff_add_text = Color32::from_rgb(0x0F, 0x65, 0x34);
        p.diff_del_text = Color32::from_rgb(0xA8, 0x1C, 0x28);
        p.diff_add_bg = rgba_translucent(0x1A, 0xA4, 0x54, 28);
        p.diff_del_bg = rgba_translucent(0xDE, 0x2B, 0x37, 24);
        p
    }

    /// Claude: warm neutral with subtle orange undertone.
    const fn claude() -> Self {
        let mut p = Self::dark_base();
        p.swatch = ThemeKind::Claude.swatch();
        p.surface0 = Color32::from_rgb(0x1F, 0x1F, 0x1E);
        p.surface_sidebar = Color32::from_rgb(0x1A, 0x19, 0x18);
        p.surface1 = Color32::from_rgb(0x26, 0x25, 0x23);
        p.surface2 = Color32::from_rgb(0x2F, 0x2D, 0x2B);
        p.surface3 = Color32::from_rgb(0x4A, 0x47, 0x45);
        p.surface4 = Color32::from_rgb(0x60, 0x5D, 0x5B);
        p.surface_hover = Color32::from_rgb(0x27, 0x27, 0x27);
        p.surface_selected = Color32::from_rgb(0x30, 0x30, 0x2F);
        p.surface_sidebar_hover = Color32::from_rgb(0x23, 0x22, 0x22);
        p.surface_sidebar_selected = Color32::from_rgb(0x2C, 0x2B, 0x2B);
        p.tree_guide = rgba_translucent(0xFA, 0xFA, 0xFA, 27);
        p.foreground_muted = Color32::from_rgb(0xAD, 0xA9, 0xA5);
        p.foreground_extra_muted = Color32::from_rgb(0x9C, 0x98, 0x93);
        p.accent = Color32::from_rgb(0xD9, 0x77, 0x57);
        p.accent_hover = Color32::from_rgb(0xE2, 0x88, 0x6B);
        p.accent_bright = Color32::from_rgb(0xE8, 0x9A, 0x7F);
        p.accent_foreground = Color32::from_rgb(0x1A, 0x19, 0x18);
        p.destructive = Color32::from_rgb(0xCF, 0x51, 0x3E);
        p.dot_idle = Color32::from_rgb(0x64, 0x60, 0x5C);
        p
    }

    /// Ghostty: blue-tinted dark based on Ghostty default background.
    const fn ghostty() -> Self {
        let mut p = Self::dark_base();
        p.swatch = ThemeKind::Ghostty.swatch();
        p.surface0 = Color32::from_rgb(0x28, 0x2C, 0x34);
        p.surface_sidebar = Color32::from_rgb(0x21, 0x25, 0x2D);
        p.surface1 = Color32::from_rgb(0x2F, 0x33, 0x3D);
        p.surface2 = Color32::from_rgb(0x38, 0x3C, 0x48);
        p.surface3 = Color32::from_rgb(0x4A, 0x4F, 0x5E);
        p.surface4 = Color32::from_rgb(0x5B, 0x61, 0x75);
        p.surface_hover = Color32::from_rgb(0x2F, 0x34, 0x3F);
        p.surface_selected = Color32::from_rgb(0x36, 0x3B, 0x47);
        p.surface_sidebar_hover = Color32::from_rgb(0x29, 0x2D, 0x37);
        p.surface_sidebar_selected = Color32::from_rgb(0x30, 0x35, 0x40);
        p.tree_guide = rgba_translucent(0xFA, 0xFA, 0xFA, 26);
        p.foreground_muted = Color32::from_rgb(0xC8, 0xCC, 0xD8);
        p.foreground_extra_muted = Color32::from_rgb(0xA4, 0xA8, 0xB6);
        p.accent = Color32::from_rgb(0x35, 0x70, 0xE0);
        p.accent_hover = Color32::from_rgb(0x2D, 0x61, 0xC6);
        p.accent_bright = Color32::from_rgb(0xB4, 0xD0, 0xFC);
        p.accent_foreground = Color32::from_rgb(0xFF, 0xFF, 0xFF);
        p.destructive = Color32::from_rgb(0xC4, 0x4A, 0x55);
        p.status_success = Color32::from_rgb(0x76, 0xC0, 0x86);
        p.status_danger = Color32::from_rgb(0xE8, 0x95, 0x8C);
        p.status_warning = Color32::from_rgb(0xD4, 0xA9, 0x74);
        p.status_merged = Color32::from_rgb(0xBB, 0xA5, 0xE6);
        p.diff_del_text = Color32::from_rgb(0xFF, 0x8A, 0x8A);
        p.dot_idle = Color32::from_rgb(0x68, 0x6F, 0x86);
        p
    }

    /// Nikus: warm charcoal with warm cream text and muted gold accent.
    const fn nikus() -> Self {
        let mut p = Self::dark_base();
        p.swatch = ThemeKind::Nikus.swatch();
        p.surface0 = Color32::from_rgb(0x22, 0x22, 0x22);
        p.surface_sidebar = Color32::from_rgb(0x22, 0x22, 0x22);
        p.surface1 = Color32::from_rgb(0x26, 0x26, 0x26);
        p.surface2 = Color32::from_rgb(0x2F, 0x2E, 0x2C);
        p.surface3 = Color32::from_rgb(0x42, 0x40, 0x3C);
        p.surface4 = Color32::from_rgb(0x58, 0x55, 0x4F);
        p.surface_hover = Color32::from_rgb(0x2A, 0x2A, 0x29);
        p.surface_selected = Color32::from_rgb(0x33, 0x32, 0x31);
        p.surface_sidebar_hover = Color32::from_rgb(0x2A, 0x2A, 0x29);
        p.surface_sidebar_selected = Color32::from_rgb(0x33, 0x32, 0x31);
        p.border = rgba_translucent(0xDA, 0xD7, 0xCB, 18);
        p.border_accent = rgba_translucent(0xDA, 0xD7, 0xCB, 30);
        p.border_focus = rgba_translucent(0xDA, 0xD7, 0xCB, 112);
        p.tree_guide = rgba_translucent(0xDA, 0xD7, 0xCB, 31);
        p.foreground = Color32::from_rgb(0xDA, 0xD7, 0xCB);
        p.foreground_muted = Color32::from_rgb(0xA8, 0xA3, 0x99);
        p.foreground_extra_muted = Color32::from_rgb(0x9E, 0x99, 0x90);
        p.accent = Color32::from_rgb(0xE1, 0xCD, 0x81);
        p.accent_hover = Color32::from_rgb(0xEC, 0xDC, 0xA0);
        p.accent_bright = Color32::from_rgb(0xEC, 0xDC, 0xA0);
        p.accent_foreground = Color32::from_rgb(0x1E, 0x1D, 0x1B);
        p.destructive = Color32::from_rgb(0xC7, 0x50, 0x44);
        p.dot_idle = Color32::from_rgb(0x68, 0x65, 0x5E);
        p
    }

    /// Pure Black: zero-luminance OLED background with high-contrast surfaces.
    const fn pure_black() -> Self {
        let mut p = Self::dark_base();
        p.swatch = ThemeKind::PureBlack.swatch();
        p.surface0 = Color32::from_rgb(0x00, 0x00, 0x00);
        p.surface_sidebar = Color32::from_rgb(0x00, 0x00, 0x00);
        p.surface1 = Color32::from_rgb(0x0A, 0x0A, 0x0A);
        p.surface2 = Color32::from_rgb(0x18, 0x18, 0x18);
        p.surface3 = Color32::from_rgb(0x30, 0x30, 0x30);
        p.surface4 = Color32::from_rgb(0x45, 0x45, 0x45);
        p.surface_hover = Color32::from_rgb(0x11, 0x11, 0x11);
        p.surface_selected = Color32::from_rgb(0x1D, 0x1D, 0x1D);
        p.surface_sidebar_hover = Color32::from_rgb(0x11, 0x11, 0x11);
        p.surface_sidebar_selected = Color32::from_rgb(0x1D, 0x1D, 0x1D);
        p.border = rgba_translucent(0xFA, 0xFA, 0xFA, 24);
        p.border_accent = rgba_translucent(0xFA, 0xFA, 0xFA, 38);
        p.border_focus = rgba_translucent(0xFA, 0xFA, 0xFA, 100);
        p.tree_guide = rgba_translucent(0xFA, 0xFA, 0xFA, 37);
        p.foreground_muted = Color32::from_rgb(0xA1, 0xA1, 0xAA);
        p.foreground_extra_muted = Color32::from_rgb(0x85, 0x85, 0x8E);
        p.accent = Color32::from_rgb(0x20, 0x74, 0x4A);
        p.accent_hover = Color32::from_rgb(0x25, 0x84, 0x55);
        p.accent_bright = Color32::from_rgb(0x7C, 0xCB, 0xA0);
        p.accent_foreground = Color32::from_rgb(0xFF, 0xFF, 0xFF);
        p.destructive = Color32::from_rgb(0xC4, 0x4A, 0x4A);
        p.dot_idle = Color32::from_rgb(0x54, 0x54, 0x54);
        p
    }

    /// The Onyx dark palette of Google Antigravity: a near-black page in a lighter shell.
    const fn antigravity() -> Self {
        let mut p = Self::dark_base();
        p.swatch = ThemeKind::Antigravity.swatch();
        p.surface0 = Color32::from_rgb(0x07, 0x07, 0x08);
        p.surface_sidebar = Color32::from_rgb(0x11, 0x11, 0x14);
        p.surface1 = Color32::from_rgb(0x13, 0x13, 0x17);
        p.surface2 = Color32::from_rgb(0x1C, 0x1C, 0x20);
        p.surface3 = Color32::from_rgb(0x2A, 0x2A, 0x30);
        p.surface4 = Color32::from_rgb(0x42, 0x42, 0x4B);
        p.surface_hover = Color32::from_rgb(0x15, 0x15, 0x18);
        p.surface_selected = Color32::from_rgb(0x22, 0x22, 0x27);
        p.surface_sidebar_hover = Color32::from_rgb(0x1B, 0x1B, 0x1F);
        p.surface_sidebar_selected = Color32::from_rgb(0x26, 0x26, 0x2B);
        p.foreground = Color32::from_rgb(0xFF, 0xFF, 0xFF);
        p.foreground_muted = Color32::from_rgb(0xB0, 0xB1, 0xBA);
        p.foreground_extra_muted = Color32::from_rgb(0x8B, 0x8C, 0x96);
        p.accent = Color32::from_rgb(0x2F, 0x71, 0xE3);
        p.accent_hover = Color32::from_rgb(0x28, 0x62, 0xC9);
        p.accent_bright = Color32::from_rgb(0x7F, 0xB0, 0xF0);
        p.accent_foreground = Color32::from_rgb(0xFF, 0xFF, 0xFF);
        p.destructive = Color32::from_rgb(0xC9, 0x48, 0x48);
        p.status_success = Color32::from_rgb(0x7A, 0xAE, 0x66);
        p.status_danger = Color32::from_rgb(0xF0, 0x81, 0x81);
        p.status_warning = Color32::from_rgb(0xF3, 0xC9, 0x49);
        p.dot_running = Color32::from_rgb(0x5C, 0x9D, 0xF6);
        p.dot_warning = Color32::from_rgb(0xF3, 0xC9, 0x49);
        p.dot_idle = Color32::from_rgb(0x59, 0x5A, 0x64);
        p
    }

    /// The Onyx light palette of Google Antigravity.
    const fn antigravity_light() -> Self {
        let mut p = Self::light();
        p.swatch = ThemeKind::AntigravityLight.swatch();
        p.surface0 = Color32::from_rgb(0xFF, 0xFF, 0xFF);
        p.surface_sidebar = Color32::from_rgb(0xF7, 0xF7, 0xF8);
        p.surface1 = Color32::from_rgb(0xFC, 0xFC, 0xFD);
        p.surface2 = Color32::from_rgb(0xF3, 0xF3, 0xF5);
        p.surface3 = Color32::from_rgb(0xEA, 0xEA, 0xED);
        p.surface4 = Color32::from_rgb(0xD6, 0xD6, 0xDB);
        p.surface_hover = Color32::from_rgb(0xF5, 0xF5, 0xF6);
        p.surface_selected = Color32::from_rgb(0xEA, 0xEA, 0xEC);
        p.surface_sidebar_hover = Color32::from_rgb(0xEE, 0xEE, 0xF0);
        p.surface_sidebar_selected = Color32::from_rgb(0xE4, 0xE4, 0xE7);
        p.foreground = Color32::from_rgb(0x0A, 0x0A, 0x0C);
        p.foreground_muted = Color32::from_rgb(0x52, 0x52, 0x5B);
        p.foreground_extra_muted = Color32::from_rgb(0x61, 0x61, 0x6A);
        p.accent = Color32::from_rgb(0x2F, 0x75, 0xC3);
        p.accent_hover = Color32::from_rgb(0x26, 0x64, 0xAC);
        p.accent_bright = Color32::from_rgb(0x1F, 0x63, 0xB5);
        p.accent_foreground = Color32::from_rgb(0xFF, 0xFF, 0xFF);
        p
    }

    /// The Windows Standard scheme of Windows 2000, with win2kcss's darker greys for text.
    const fn windows_2000() -> Self {
        let mut p = Self::light();
        p.win2k = true;
        p.swatch = ThemeKind::Windows2000.swatch();
        p.surface0 = win2k::WINDOW;
        p.surface_sidebar = win2k::FACE;
        p.surface1 = win2k::FACE;
        p.surface2 = win2k::FACE;
        p.surface3 = Color32::from_rgb(0xBE, 0xB9, 0xAF);
        p.surface4 = Color32::from_rgb(0xA9, 0xA4, 0x9A);
        p.surface_hover = Color32::from_rgb(0xEC, 0xEA, 0xE5);
        p.surface_selected = win2k::SELECTION;
        p.surface_sidebar_hover = Color32::from_rgb(0xEC, 0xEA, 0xE5);
        p.surface_sidebar_selected = win2k::SELECTION;
        p.border = win2k::PEN;
        p.border_accent = win2k::PEN_WINDOW;
        p.border_focus = win2k::PEN_FOCUS;
        p.tree_guide = win2k::PEN_TREE;
        p.foreground = Color32::from_rgb(0x00, 0x00, 0x00);
        p.foreground_muted = Color32::from_rgb(0x40, 0x40, 0x40);
        p.foreground_extra_muted = Color32::from_rgb(0x58, 0x58, 0x58);
        p.accent = win2k::SELECTION;
        p.accent_hover = Color32::from_rgb(0x1C, 0x3A, 0x8A);
        p.accent_bright = Color32::from_rgb(0x00, 0x00, 0xC0);
        p.accent_foreground = Color32::from_rgb(0xFF, 0xFF, 0xFF);
        p.destructive = Color32::from_rgb(0x9E, 0x00, 0x00);
        p.status_success = Color32::from_rgb(0x00, 0x5E, 0x0F);
        p.status_danger = Color32::from_rgb(0x9E, 0x00, 0x00);
        p.status_warning = Color32::from_rgb(0x6E, 0x48, 0x00);
        p.status_merged = Color32::from_rgb(0x66, 0x00, 0x99);
        p.dot_running = Color32::from_rgb(0x00, 0x40, 0xD0);
        p.dot_warning = Color32::from_rgb(0xE0, 0x9A, 0x00);
        p.dot_danger = Color32::from_rgb(0xD8, 0x18, 0x08);
        p.dot_success = Color32::from_rgb(0x00, 0x98, 0x20);
        p.dot_idle = Color32::from_rgb(0x80, 0x80, 0x80);
        p.diff_add_text = Color32::from_rgb(0x00, 0x5E, 0x0F);
        p.diff_del_text = Color32::from_rgb(0x9E, 0x00, 0x00);
        p.diff_add_bg = rgba_translucent(0x20, 0xB0, 0x40, 44);
        p.diff_del_bg = rgba_translucent(0xE0, 0x30, 0x20, 36);
        p
    }

    const fn platinum() -> Self {
        Self {
            macos9: true,
            win2k: false,
            swatch: ThemeKind::MacOs9.swatch(),
            surface_sidebar: macos9::FACE,
            surface1: macos9::FACE,
            surface2: macos9::FACE,
            surface3: macos9::TRACK,
            surface4: macos9::MID,
            surface_hover: macos9::LIGHT,
            surface_sidebar_hover: macos9::LIGHT,
            surface_selected: macos9::SELECTION,
            surface_sidebar_selected: macos9::SELECTION,
            border: macos9::SHADOW,
            border_accent: macos9::INK,
            border_focus: macos9::ACCENT,
            tree_guide: macos9::RIDGE,
            foreground_muted: macos9::TEXT,
            foreground_extra_muted: macos9::QUIET,
            accent: macos9::ACCENT,
            accent_hover: macos9::ACCENT_EDGE,
            accent_bright: macos9::ACCENT,
            dot_running: macos9::ACCENT,
            ..Self::windows_2000()
        }
    }

    /// NeXTSTEP: the four grays of its display, with status colors dark enough for its panels.
    const fn nextstep() -> Self {
        Self {
            nextstep: true,
            win2k: false,
            swatch: ThemeKind::NextStep.swatch(),
            surface_sidebar: nextstep::FACE,
            surface1: nextstep::FACE,
            surface2: nextstep::FACE,
            surface3: nextstep::RECESSED,
            surface4: Color32::from_rgb(0x88, 0x88, 0x88),
            surface_hover: nextstep::LIGHT,
            surface_sidebar_hover: nextstep::LIGHT,
            surface_selected: nextstep::PAPER,
            surface_sidebar_selected: nextstep::PAPER,
            foreground_muted: Color32::from_rgb(0x30, 0x30, 0x30),
            foreground_extra_muted: Color32::from_rgb(0x3C, 0x3C, 0x3C),
            accent: nextstep::ACCENT,
            accent_hover: Color32::from_rgb(0x44, 0x44, 0x90),
            accent_bright: nextstep::ACCENT,
            destructive: Color32::from_rgb(0x84, 0x00, 0x00),
            status_success: Color32::from_rgb(0x00, 0x4A, 0x00),
            status_danger: Color32::from_rgb(0x84, 0x00, 0x00),
            status_warning: Color32::from_rgb(0x56, 0x36, 0x00),
            status_merged: Color32::from_rgb(0x70, 0x10, 0x6E),
            dot_running: Color32::from_rgb(0x00, 0x40, 0xC0),
            dot_rate_limit: Color32::from_rgb(0x6A, 0x30, 0xB0),
            dot_warning: Color32::from_rgb(0x8A, 0x46, 0x00),
            dot_danger: Color32::from_rgb(0xB0, 0x00, 0x00),
            dot_success: Color32::from_rgb(0x00, 0x68, 0x18),
            dot_idle: nextstep::DARK,
            diff_add_text: Color32::from_rgb(0x00, 0x4A, 0x00),
            diff_del_text: Color32::from_rgb(0x84, 0x00, 0x00),
            // Lighter than the panels, so that text on them does not lose contrast.
            diff_add_bg: rgba_translucent(0xC8, 0xF0, 0xC8, 160),
            diff_del_bg: rgba_translucent(0xFF, 0xCC, 0xC8, 160),
            ..Self::windows_2000()
        }
    }

    /// Windows XP Luna: warm cream chrome, crisp white panes, royal Luna blue accents, warm
    /// amber hover highlights, Luna green primary accents, and crisp blue-grey borders.
    const fn windows_xp() -> Self {
        let mut p = Self::light();
        p.winxp = true;
        p.swatch = ThemeKind::WinXp.swatch();
        p.surface0 = winxp::WINDOW;
        p.surface_sidebar = winxp::FACE;
        p.surface1 = winxp::SURFACE_SOFT;
        p.surface2 = winxp::FACE;
        p.surface3 = Color32::from_rgb(0xDD, 0xD8, 0xC6);
        p.surface4 = Color32::from_rgb(0xC8, 0xC2, 0xAE);
        p.surface_hover = Color32::from_rgb(0xF8, 0xF1, 0xDC);
        p.surface_selected = winxp::SELECTION;
        p.surface_sidebar_hover = Color32::from_rgb(0xF8, 0xF1, 0xDC);
        p.surface_sidebar_selected = winxp::SELECTION;
        p.border = winxp::BORDER;
        p.border_accent = winxp::BORDER_DARK;
        p.border_focus = winxp::BORDER_DARK;
        p.tree_guide = winxp::BORDER_SOFT;
        p.foreground = Color32::from_rgb(0x00, 0x00, 0x00);
        p.foreground_muted = Color32::from_rgb(0x3D, 0x3B, 0x35);
        p.foreground_extra_muted = Color32::from_rgb(0x59, 0x56, 0x4E);
        p.accent = winxp::LUNA_BLUE;
        p.accent_hover = Color32::from_rgb(0x1B, 0x4E, 0xC4);
        p.accent_bright = Color32::from_rgb(0x1B, 0x4E, 0xC4);
        p.accent_foreground = Color32::from_rgb(0xFF, 0xFF, 0xFF);
        p.destructive = Color32::from_rgb(0xB8, 0x28, 0x1A);
        p.status_success = Color32::from_rgb(0x1F, 0x6E, 0x25);
        p.status_danger = Color32::from_rgb(0xA8, 0x20, 0x16);
        p.status_warning = Color32::from_rgb(0x7D, 0x4D, 0x00);
        p.status_merged = Color32::from_rgb(0x5E, 0x38, 0x9E);
        p.dot_running = winxp::LUNA_BLUE;
        p.dot_rate_limit = Color32::from_rgb(0x70, 0x44, 0xBA);
        p.dot_warning = winxp::HOVER_AMBER;
        p.dot_danger = Color32::from_rgb(0xD9, 0x3B, 0x2B);
        p.dot_success = winxp::START_GREEN_MID;
        p.dot_idle = Color32::from_rgb(0xA4, 0xA0, 0x96);
        p.diff_add_text = Color32::from_rgb(0x1A, 0x68, 0x20);
        p.diff_del_text = Color32::from_rgb(0xA8, 0x20, 0x16);
        p.diff_add_bg = rgba_translucent(0x3C, 0x9A, 0x3C, 36);
        p.diff_del_bg = rgba_translucent(0xD9, 0x3B, 0x2B, 30);
        p
    }

    /// Light: crisp white surfaces with forest green accent.
    const fn light() -> Self {
        Self {
            dark: false,
            win2k: false,
            winxp: false,
            macos9: false,
            tokyo_night: false,
            catppuccin: false,
            gruvbox: false,
            rose_pine: false,
            high_contrast: false,
            nextstep: false,
            eink: false,
            swatch: ThemeKind::Light.swatch(),
            glass: None,
            surface0: Color32::from_rgb(0xFF, 0xFF, 0xFF),
            surface_sidebar: Color32::from_rgb(0xF4, 0xF4, 0xF5),
            surface1: Color32::from_rgb(0xFA, 0xFA, 0xFA),
            surface2: Color32::from_rgb(0xF4, 0xF4, 0xF5),
            surface3: Color32::from_rgb(0xE4, 0xE4, 0xE7),
            surface4: Color32::from_rgb(0xD4, 0xD4, 0xD8),
            surface_hover: Color32::from_rgb(0xF3, 0xF3, 0xF3),
            surface_selected: Color32::from_rgb(0xE9, 0xE9, 0xE9),
            surface_sidebar_hover: Color32::from_rgb(0xE5, 0xE5, 0xE6),
            surface_sidebar_selected: Color32::from_rgb(0xD4, 0xD4, 0xD5),
            border: rgba_translucent(0x1A, 0x1A, 0x1E, 22),
            border_accent: rgba_translucent(0x1A, 0x1A, 0x1E, 36),
            border_focus: rgba_translucent(0x1A, 0x1A, 0x1E, 124),
            tree_guide: rgba_translucent(0x1A, 0x1A, 0x1E, 48),
            foreground: Color32::from_rgb(0x1A, 0x1A, 0x1E),
            foreground_muted: Color32::from_rgb(0x56, 0x56, 0x5F),
            foreground_extra_muted: Color32::from_rgb(0x61, 0x61, 0x6A),
            accent: Color32::from_rgb(0x20, 0x74, 0x4A),
            accent_hover: Color32::from_rgb(0x1B, 0x62, 0x3E),
            accent_bright: Color32::from_rgb(0x23, 0x99, 0x56),
            accent_foreground: Color32::from_rgb(0xFF, 0xFF, 0xFF),
            destructive: Color32::from_rgb(0xB0, 0x41, 0x38),
            status_success: Color32::from_rgb(0x3E, 0x70, 0x4A),
            status_danger: Color32::from_rgb(0x9D, 0x43, 0x3B),
            status_warning: Color32::from_rgb(0x7B, 0x5D, 0x39),
            status_merged: Color32::from_rgb(0x73, 0x47, 0xAF),
            dot_running: Color32::from_rgb(0x26, 0x8A, 0xE0),
            dot_rate_limit: Color32::from_rgb(0x73, 0x46, 0xC4),
            dot_warning: Color32::from_rgb(0xB3, 0x78, 0x24),
            dot_danger: Color32::from_rgb(0xF1, 0x2E, 0x2F),
            dot_success: Color32::from_rgb(0x29, 0x9F, 0x51),
            dot_idle: Color32::from_rgb(0x94, 0x94, 0x9D),
            diff_add_text: Color32::from_rgb(0x12, 0x73, 0x36),
            diff_del_text: Color32::from_rgb(0xB9, 0x1C, 0x1C),
            diff_add_bg: Color32::from_rgba_premultiplied(5, 18, 7, 28),
            diff_del_bg: Color32::from_rgba_premultiplied(23, 8, 7, 24),
        }
    }
}

/// 10 deterministic project/host identity colors from `src/styles/identity-colors.ts`.
pub const IDENTITY_SQUARE_FILLS: [Color32; 10] = [
    Color32::from_rgb(0x7A, 0x6A, 0xA8), // violet
    Color32::from_rgb(0x3D, 0x7E, 0xA6), // sky
    Color32::from_rgb(0x38, 0x80, 0x68), // emerald
    Color32::from_rgb(0xA4, 0x67, 0x3A), // orange
    Color32::from_rgb(0xB0, 0x5C, 0x80), // pink
    Color32::from_rgb(0x6A, 0x70, 0xB8), // indigo
    Color32::from_rgb(0x36, 0x80, 0x80), // teal
    Color32::from_rgb(0xB0, 0x62, 0x60), // red
    Color32::from_rgb(0x8F, 0x78, 0x38), // amber
    Color32::from_rgb(0x51, 0x79, 0xB0), // blue
];

/// The colors an agent profile can have, by their names in the settings of a daemon, for icons and
/// dots on a dark and on a light surface.
pub const PROFILE_COLORS: [(&str, Color32, Color32); 10] = [
    ("violet", Color32::from_rgb(0xA7, 0x8B, 0xFA), Color32::from_rgb(0x7C, 0x3A, 0xED)),
    ("sky", Color32::from_rgb(0x38, 0xBD, 0xF8), Color32::from_rgb(0x02, 0x84, 0xC7)),
    ("emerald", Color32::from_rgb(0x34, 0xD3, 0x99), Color32::from_rgb(0x05, 0x8A, 0x60)),
    ("orange", Color32::from_rgb(0xFB, 0x92, 0x3C), Color32::from_rgb(0xD9, 0x50, 0x0A)),
    ("pink", Color32::from_rgb(0xF4, 0x72, 0xB6), Color32::from_rgb(0xDB, 0x27, 0x77)),
    ("indigo", Color32::from_rgb(0x81, 0x8C, 0xF8), Color32::from_rgb(0x4F, 0x46, 0xE5)),
    ("teal", Color32::from_rgb(0x2D, 0xD4, 0xBF), Color32::from_rgb(0x0C, 0x87, 0x7C)),
    ("red", Color32::from_rgb(0xF8, 0x71, 0x71), Color32::from_rgb(0xDC, 0x26, 0x26)),
    ("amber", Color32::from_rgb(0xFB, 0xBF, 0x24), Color32::from_rgb(0xBD, 0x6A, 0x05)),
    ("blue", Color32::from_rgb(0x60, 0xA5, 0xFA), Color32::from_rgb(0x25, 0x63, 0xEB)),
];

/// Deterministic hash matching project/host name to one of the 10 Paseo identity colors.
pub fn identity_color(key: &str) -> Color32 {
    let mut hash: u32 = 2166136261;
    for b in key.bytes() {
        hash ^= u32::from(b);
        hash = hash.wrapping_mul(16777619);
    }
    IDENTITY_SQUARE_FILLS[(hash as usize) % IDENTITY_SQUARE_FILLS.len()]
}

/// Applies the Paseo palette to `egui::Context` and `fastframe_ui`.
/// Resolves `ThemeKind::Auto` against the OS theme reported by `egui::Context`.
pub fn apply_theme(
    ctx: &egui::Context,
    kind: ThemeKind,
    text_rendering: &fastframe_text::TextRendering,
) {
    let system_dark = !matches!(ctx.system_theme(), Some(egui::Theme::Light));
    apply_theme_resolved(ctx, kind, system_dark, text_rendering);
}

/// Applies the Paseo palette with an explicit `system_dark` resolution for `ThemeKind::Auto`.
pub fn apply_theme_resolved(
    ctx: &egui::Context,
    kind: ThemeKind,
    system_dark: bool,
    text_rendering: &fastframe_text::TextRendering,
) {
    let p = Palette::for_theme_resolved(kind, system_dark);
    apply_palette(ctx, kind.name(), p, text_rendering);
}

/// Selects the shared classic or standard interface fonts.
pub fn fonts_of(is_classic: bool) -> egui::FontDefinitions {
    if is_classic {
        win2k::fonts()
    } else {
        #[cfg(target_arch = "wasm32")]
        {
            fastframe_fonts::FontSetup::default()
                .primary(fastframe_fonts::Primary::Inter)
                .system_fallbacks(false)
                .definitions()
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            fastframe_fonts::FontSetup::default().definitions()
        }
    }
}

/// Draws text as the desktop does, after a change of that.
pub fn apply_text_rendering(ctx: &egui::Context, desktop: &fastframe_text::TextRendering, is_classic: bool) {
    let rendering = if is_classic { win2k::text_rendering(desktop) } else { *desktop };
    ctx.all_styles_mut(|style| rendering.apply_to_visuals(&mut style.visuals));
}

/// Applies an arbitrary resolved `Palette` (built-in or plugin-contributed) to the egui context.
pub fn apply_palette(
    ctx: &egui::Context,
    name: &str,
    p: Palette,
    text_rendering: &fastframe_text::TextRendering,
) {
    let rendering =
        if p.has_classic_font() { win2k::text_rendering(text_rendering) } else { *text_rendering };
    // Sync fastframe-ui look + theme appearance.
    let ff_theme = fastframe_ui::Theme::new(
        name,
        fastframe_ui::Theme::neutral().light,
        fastframe_ui::Theme::studio().dark,
    );
    fastframe_ui::set_look(ctx, fastframe_ui::Look::fastframe().with_theme(ff_theme));
    ctx.set_theme(if p.dark {
        egui::Theme::Dark
    } else {
        egui::Theme::Light
    });

    ctx.all_styles_mut(|style| {
        let mut v = if p.dark {
            Visuals::dark()
        } else {
            Visuals::light()
        };

        v.panel_fill = p.surface0;
        v.window_fill = p.surface1;
        v.extreme_bg_color = p.surface_sidebar;
        v.faint_bg_color = p.surface1;
        v.override_text_color = Some(p.foreground);

        // Opaque so content behind menu edges doesn't bleed through.
        let glass_kind = p.glass.map(|g| g.kind);
        v.window_stroke = Stroke::new(
            1.0,
            match p.glass {
                Some(g) if g.kind == GlassKind::VistaAero => {
                    p.surface1.blend(g.rim_top.gamma_multiply(0.75))
                }
                Some(_) => p.surface1.blend(p.border_accent),
                None => p.surface1.blend(p.border),
            },
        );
        let corner = match glass_kind {
            Some(GlassKind::LiquidGlass) => 14,
            Some(GlassKind::VistaAero) => 10,
            None => 8,
        };
        v.window_corner_radius = CornerRadius::same(corner);
        v.menu_corner_radius = CornerRadius::same(corner);
        let shadow = egui::Shadow {
            offset: [0, if glass_kind.is_some() { 10 } else { 6 }],
            blur: if glass_kind.is_some() { 28 } else { 20 },
            spread: if glass_kind == Some(GlassKind::VistaAero) { 1 } else { 0 },
            color: Color32::from_black_alpha(match glass_kind {
                Some(GlassKind::VistaAero) => 150,
                Some(GlassKind::LiquidGlass) => 44,
                None if p.dark => 110,
                None => 36,
            }),
        };
        v.window_shadow = shadow;
        v.popup_shadow = shadow;

        v.widgets.noninteractive.bg_fill = p.surface0;
        v.widgets.noninteractive.weak_bg_fill = p.surface1;
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, p.border);
        v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, p.foreground);
        v.widgets.noninteractive.corner_radius = CornerRadius::same(6);

        v.widgets.inactive.bg_fill = p.surface1;
        v.widgets.inactive.weak_bg_fill = p.surface1;
        v.widgets.inactive.bg_stroke = Stroke::new(1.0, p.border);
        v.widgets.inactive.fg_stroke = Stroke::new(1.0, p.foreground_muted);
        v.widgets.inactive.corner_radius = CornerRadius::same(6);

        v.widgets.hovered.bg_fill = p.surface2;
        v.widgets.hovered.weak_bg_fill = p.surface_hover;
        v.widgets.hovered.bg_stroke = Stroke::new(1.0, p.border_accent);
        v.widgets.hovered.fg_stroke = Stroke::new(1.0, p.foreground);
        v.widgets.hovered.corner_radius = CornerRadius::same(6);

        v.widgets.active.bg_fill = p.surface3;
        v.widgets.active.weak_bg_fill = p.surface_selected;
        v.widgets.active.bg_stroke = Stroke::new(1.0, p.border_focus);
        v.widgets.active.fg_stroke = Stroke::new(1.0, p.foreground);
        v.widgets.active.corner_radius = CornerRadius::same(6);

        v.selection.bg_fill = p.text_selection_fill();
        // The colour of selected text.
        v.selection.stroke = Stroke::new(1.0, p.foreground);
        v.text_cursor.stroke = Stroke::new(1.0, p.foreground);
        v.hyperlink_color = p.accent_text();
        v.warn_fg_color = p.status_warning;
        v.error_fg_color = p.status_danger;

        rendering.apply_to_visuals(&mut v);
        style.visuals = v;

        style.spacing.item_spacing = egui::vec2(6.0, 6.0);
        style.spacing.button_padding = egui::vec2(8.0, 4.0);
        style.spacing.menu_margin = egui::Margin::same(4);
        // Floating scrollbars keep row positions stable when scrolling starts.
        style.spacing.scroll = egui::style::ScrollStyle {
            floating_allocated_width: 0.0,
            // Leaves a panel's resize edge free to grab.
            bar_outer_margin: 3.0,
            // A translucent handle without a track shows on every surface.
            foreground_color: true,
            dormant_background_opacity: 0.0,
            active_background_opacity: 0.0,
            interact_background_opacity: 0.0,
            dormant_handle_opacity: 0.2,
            active_handle_opacity: 0.3,
            interact_handle_opacity: 0.35,
            ..egui::style::ScrollStyle::thin()
        };
        style.interaction.tooltip_delay = 0.25;
        // Only text worth copying opts in, so a selection leaves out times and headings.
        style.interaction.selectable_labels = false;
        // Overlays open opaque on frame 0; zero also prevents delayed_highlight
        // from resetting hovered scrollbars to 0 after retained frames.
        style.animation_time = 0.0;
        if p.win2k || p.macos9 || p.nextstep {
            apply_classic_style(style);
            if p.nextstep {
                nextstep::style(style);
            }
            if p.macos9 {
                macos9::style(style);
            }
        } else if p.winxp {
            apply_winxp_style(style);
        } else if p.high_contrast {
            high_contrast::style(style, &p);
        } else if p.eink {
            eink::style(style, &p);
        }
    });
    apply_calm(ctx);
}

/// Lets views jump to their place and the text cursor stand still in Zen Mode.
pub fn apply_calm(ctx: &egui::Context) {
    let calm = crate::motion::is_calm();
    ctx.all_styles_mut(|style| {
        style.visuals.text_cursor.blink = !calm;
        style.scroll_animation = if calm {
            egui::style::ScrollAnimation::none()
        } else {
            egui::style::ScrollAnimation::new(2800.0, egui::Rangef::new(0.08, 0.18))
        };
    });
}

/// Hard edges, solid scroll bars and no fades. The pens reach egui's own frames through this.
fn apply_classic_style(style: &mut egui::Style) {
    let v = &mut style.visuals;
    v.window_stroke = Stroke::new(1.0, win2k::PEN_WINDOW);
    v.window_corner_radius = CornerRadius::ZERO;
    v.menu_corner_radius = CornerRadius::ZERO;
    v.window_shadow = egui::Shadow::NONE;
    v.popup_shadow = egui::Shadow::NONE;
    v.extreme_bg_color = win2k::TRACK;
    v.selection.bg_fill = win2k::SELECTION;
    v.selection.stroke = Stroke::new(1.0, Color32::WHITE);
    let widgets = &mut v.widgets;
    for state in [
        &mut widgets.noninteractive,
        &mut widgets.inactive,
        &mut widgets.hovered,
        &mut widgets.active,
        &mut widgets.open,
    ] {
        state.corner_radius = CornerRadius::ZERO;
        state.bg_fill = win2k::THUMB;
    }
    style.spacing.menu_margin = egui::Margin::same(2);
    style.spacing.scroll = egui::style::ScrollStyle {
        floating: false,
        bar_width: win2k::SCROLL_BAR,
        handle_min_length: 24.0,
        bar_inner_margin: 0.0,
        bar_outer_margin: 0.0,
        foreground_color: false,
        ..egui::style::ScrollStyle::solid()
    };
    style.spacing.scroll.fade.strength = 0.0;
    style.interaction.tooltip_delay = 0.4;
    style.animation_time = 0.0;
}

/// Crisp XP Luna chrome: subtle 4 px corners, royal Luna blue text selection, and classic
/// sky-blue solid scrollbars over a warm cream track.
fn apply_winxp_style(style: &mut egui::Style) {
    let v = &mut style.visuals;
    v.window_fill = winxp::SURFACE_SOFT;
    v.window_stroke = Stroke::new(1.0, winxp::BORDER);
    v.window_corner_radius = CornerRadius::same(4);
    v.menu_corner_radius = CornerRadius::same(3);
    v.window_shadow = egui::Shadow {
        offset: [2, 3],
        blur: 8,
        spread: 0,
        color: Color32::from_black_alpha(64),
    };
    v.popup_shadow = v.window_shadow;
    v.extreme_bg_color = winxp::SCROLL_TRACK;
    v.selection.bg_fill = winxp::SELECTION;
    v.selection.stroke = Stroke::new(1.0, Color32::WHITE);

    let widgets = &mut v.widgets;
    widgets.noninteractive.corner_radius = CornerRadius::same(3);
    widgets.inactive.corner_radius = CornerRadius::same(3);
    widgets.inactive.bg_fill = winxp::SCROLL_THUMB;
    widgets.inactive.bg_stroke = Stroke::new(1.0, winxp::SCROLL_BORDER);
    widgets.hovered.corner_radius = CornerRadius::same(3);
    widgets.hovered.bg_fill = winxp::SCROLL_THUMB_HOVER;
    widgets.hovered.bg_stroke = Stroke::new(1.0, winxp::LUNA_HIGHLIGHT);
    widgets.active.corner_radius = CornerRadius::same(3);
    widgets.active.bg_fill = winxp::SCROLL_THUMB_ACTIVE;
    widgets.active.bg_stroke = Stroke::new(1.0, winxp::BORDER_DARK);
    widgets.open.corner_radius = CornerRadius::same(3);

    style.spacing.menu_margin = egui::Margin::same(3);
    style.spacing.scroll = egui::style::ScrollStyle {
        floating: false,
        bar_width: win2k::SCROLL_BAR,
        handle_min_length: 24.0,
        bar_inner_margin: 0.0,
        bar_outer_margin: 0.0,
        foreground_color: false,
        ..egui::style::ScrollStyle::solid()
    };
    style.spacing.scroll.fade.strength = 0.0;
    style.interaction.tooltip_delay = 0.35;
    style.animation_time = 0.0;
}

/// Fails when two of the named fills look alike in a theme: the parts of a bar or the dots of a legend.
#[cfg(test)]
pub fn assert_apart(colors: impl Fn(&Palette) -> Vec<(&'static str, Color32)>) {
    // Oklab, where equal distances look equal. Black and white are 1 apart.
    let lab = |c: Color32| {
        let c = egui::Rgba::from(c);
        let l = 0.412_22f32.mul_add(c.r(), 0.536_33f32.mul_add(c.g(), 0.051_45 * c.b())).cbrt();
        let m = 0.211_90f32.mul_add(c.r(), 0.680_70f32.mul_add(c.g(), 0.107_40 * c.b())).cbrt();
        let s = 0.088_30f32.mul_add(c.r(), 0.281_72f32.mul_add(c.g(), 0.629_98 * c.b())).cbrt();
        [
            0.210_45f32.mul_add(l, 0.793_62f32.mul_add(m, -0.004_07 * s)),
            1.978_00f32.mul_add(l, (-2.428_59f32).mul_add(m, 0.450_59 * s)),
            0.025_90f32.mul_add(l, 0.782_77f32.mul_add(m, -0.808_68 * s)),
        ]
    };
    let mut alike = Vec::new();
    for kind in ThemeKind::ALL {
        let colors = colors(&Palette::for_theme(kind));
        for (at, (name, color)) in colors.iter().enumerate() {
            for (other, beside) in &colors[at + 1..] {
                let apart = lab(*color).iter().zip(lab(*beside)).map(|(a, b)| (a - b).powi(2)).sum::<f32>().sqrt();
                if apart < 0.08 {
                    alike.push(format!("{kind:?}: {name} and {other}, {apart:.3} apart"));
                }
            }
        }
    }
    assert!(alike.is_empty(), "{alike:#?}");
}

/// The WCAG contrast ratio of two opaque colours.
pub fn contrast(a: Color32, b: Color32) -> f32 {
    let luminance = |c: Color32| {
        let c = egui::Rgba::from(c);
        0.2126 * c.r() + 0.7152 * c.g() + 0.0722 * c.b()
    };
    let (a, b) = (luminance(a) + 0.05, luminance(b) + 0.05);
    a.max(b) / a.min(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_status_text_meets_aa_on_theme_surfaces_and_tinted_badges() {
        use crate::ui::widgets::{Tone, hover_fill, selected_fill};
        for theme in ThemeKind::ALL {
            let p = Palette::for_theme(theme);
            for surface in [p.surface0, p.surface1, p.surface2, p.surface_sidebar] {
                for tone in [Tone::Neutral, Tone::Accent, Tone::Info, Tone::Success, Tone::Warning, Tone::Danger] {
                    for bg in [
                        surface,
                        surface.blend(hover_fill(&p)),
                        surface.blend(selected_fill(&p)),
                        surface.blend(tone.badge_fill(&p)),
                    ] {
                        for color in [tone.color(&p), tone.fill(&p)] {
                            assert!(contrast(p.status_text(color, bg), bg) >= 4.5, "{theme:?} {bg:?} {color:?}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn status_text_on_a_selected_row_meets_aa() {
        for theme in ThemeKind::ALL {
            let p = Palette::for_theme(theme);
            let row = p.in_row(true);
            let under = p.surface_sidebar.blend(crate::ui::widgets::selected_fill(&p));
            for color in [row.status_success, row.status_warning, row.status_danger, row.status_merged] {
                assert!(contrast(color, under) >= p.least_contrast(), "{theme:?} {color:?}");
            }
        }
    }

    #[test]
    fn what_is_on_a_dark_selection_is_readable_and_menus_keep_their_colours() {
        for theme in ThemeKind::ALL {
            let p = Palette::for_theme(theme);
            assert_eq!(p.when_selected(false), p, "{theme:?}");
            let on = p.when_selected(true);
            assert_eq!(on.on_own_surface(), p, "{theme:?}");
            let under = p.surface1.blend(crate::ui::widgets::selected_fill(&p));
            assert!(contrast(on.foreground, under) >= 4.5, "{theme:?}");
            if p.classic_controls() {
                let quiet = [on.foreground_muted, on.foreground_extra_muted, on.accent, on.accent_bright, on.meter()];
                let statuses = [
                    on.status_success,
                    on.status_warning,
                    on.status_danger,
                    on.status_merged,
                    on.diff_add_text,
                    on.diff_del_text,
                ];
                for color in quiet.into_iter().chain(statuses) {
                    assert!(contrast(color, under) >= 4.5, "{theme:?} {color:?}");
                }
                if p.win2k || p.winxp {
                    for dot in [on.dot_running, on.dot_rate_limit, on.dot_warning, on.dot_danger, on.dot_success] {
                        assert!(contrast(dot, under) >= 4.5, "{theme:?} dot {dot:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn every_theme_roundtrips_its_display_name_and_serde() {
        for kind in ThemeKind::ALL {
            assert_eq!(ThemeKind::from_name(kind.name()), Some(kind), "{}", kind.name());
            let encoded = serde_json::to_string(&kind).expect("serialize theme");
            let decoded: ThemeKind = serde_json::from_str(&encoded).expect("deserialize theme");
            assert_eq!(decoded, kind, "{kind:?}");
        }
        assert_eq!(ThemeKind::from_name("  Pure Black  "), Some(ThemeKind::PureBlack));
        assert_eq!(ThemeKind::from_name("Antigravity Light"), Some(ThemeKind::AntigravityLight));
        assert_eq!(
            serde_json::from_str::<ThemeKind>("\"antigravity-light\"").unwrap(),
            ThemeKind::AntigravityLight
        );
    }

    #[test]
    fn focus_rings_diff_lines_and_accent_foreground_meet_contrast_in_every_theme() {
        for kind in ThemeKind::ALL {
            let p = Palette::for_theme(kind);
            let least = p.least_contrast();
            for fill in [p.accent, p.accent_hover] {
                assert!(
                    contrast(p.accent_foreground, fill) >= least,
                    "{kind:?} accent_foreground on {fill:?}: {:.2}",
                    contrast(p.accent_foreground, fill)
                );
            }
            assert!(
                contrast(p.on_accent(p.destructive), p.destructive) >= least,
                "{kind:?} on_accent(destructive)"
            );
            for surface in [p.surface0, p.surface1] {
                for (text, bg) in [(p.diff_add_text, p.diff_add_bg), (p.diff_del_text, p.diff_del_bg)] {
                    let under = surface.blend(bg);
                    assert!(
                        contrast(text, under) >= least,
                        "{kind:?} diff {text:?} on {under:?}: {:.2}",
                        contrast(text, under)
                    );
                }
            }
            // Windows 2000 and NeXTSTEP use `win2k::PEN_FOCUS`, which `win2k::dress` replaces with a black frame.
            if !p.win2k && !p.nextstep {
                let min_ring = if p.high_contrast { 4.5 } else { 3.0 };
                for surface in [p.surface0, p.surface1, p.surface2, p.surface_sidebar] {
                    let ring = contrast(surface.blend(p.border_focus), surface);
                    assert!(ring >= min_ring, "{kind:?} border_focus on {surface:?}: {ring:.2}");
                }
            }
        }
        // Plugin themes without explicit `accentForeground` get a readable ink automatically.
        let bright_accent = crate::plugin_aot::AotPluginTheme {
            appearance: "dark".into(),
            colors: [("accent", "#FFEE55")].into_iter().map(|(k, v)| (k.into(), v.into())).collect(),
            ..Default::default()
        };
        let plugin = Palette::from_plugin_theme(&bright_accent);
        assert!(contrast(plugin.accent_foreground, plugin.accent) >= 4.5);
        for kind in [ThemeKind::CatppuccinMocha, ThemeKind::CatppuccinLatte] {
            let p = Palette::for_theme(kind);
            assert_eq!(p.terminal_ansi(), TerminalPalette::resolve(TerminalTheme::MatchApp, &p).ansi);
        }
    }

    #[test]
    fn a_plugin_theme_keeps_checks_and_discs_visible_on_cards() {
        let theme = |colors: &[(&str, &str)]| crate::plugin_aot::AotPluginTheme {
            appearance: "dark".into(),
            colors: colors
                .iter()
                .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
                .collect(),
            ..Default::default()
        };
        let p = Palette::from_plugin_theme(&theme(&[
            ("raised", "#1b1e22"),
            ("surface3", "#1b1e22"),
            ("accent", "#1c4f7c"),
            ("foreground", "#ffffff"),
        ]));
        assert_eq!(p.accent, Color32::from_rgb(0x1c, 0x4f, 0x7c));
        assert!(contrast(p.accent_bright, p.surface1) >= 3.0);
        assert!(contrast(p.surface3, p.surface1) >= 1.1);
    }

    #[test]
    fn solid_accent_ink_is_readable_and_stays_the_same_in_every_theme() {
        for kind in ThemeKind::ALL {
            let p = Palette::for_theme(kind);
            for step in 0..=32 {
                let fill = p.accent.lerp_to_gamma(p.accent_hover, step as f32 / 32.0);
                assert!(contrast(p.on_accent(fill), fill) >= 4.5, "{kind:?} at {step}");
                assert_eq!(p.on_accent(fill), p.on_accent(p.accent), "the label of {kind:?} changes at {step}");
            }
        }
    }

    #[test]
    fn profile_colors_are_visible_on_cards_in_every_theme() {
        // Windows 2000 draws its icons in colors of their own.
        for kind in ThemeKind::ALL.into_iter().filter(|kind| *kind != ThemeKind::Windows2000) {
            let p = Palette::for_theme(kind);
            for (name, ..) in PROFILE_COLORS {
                let color = p.profile_color(name).unwrap();
                for surface in [p.surface0, p.surface1] {
                    assert!(contrast(color, surface) >= 3.0, "{name} in {kind:?}");
                }
            }
            assert_eq!(p.profile_color("none"), None);
        }
    }

    #[test]
    fn afterburner_actions_and_links_are_readable() {
        let p = Palette::for_theme(ThemeKind::Afterburner);
        for fill in [p.accent, p.accent_hover] {
            assert!(contrast(p.accent_foreground, fill) >= 4.5);
        }
        for surface in [p.surface0, p.surface1, p.surface_selected, p.surface_sidebar] {
            assert!(contrast(p.accent_bright, surface) >= 4.5);
            assert!(contrast(surface.blend(p.border_focus), surface) >= 3.0);
        }
    }

    #[test]
    fn vista_aero_and_liquid_glass_actions_links_aliases_and_materials_are_valid() {
        for (kind, expected_glass, expected_dark) in [
            (ThemeKind::VistaAero, GlassKind::VistaAero, true),
            (ThemeKind::LiquidGlass, GlassKind::LiquidGlass, false),
        ] {
            let p = Palette::for_theme(kind);
            assert_eq!(p.dark, expected_dark, "{kind:?}");
            assert_eq!(kind.is_dark(), expected_dark, "{kind:?}");
            assert_eq!(p.glass.map(|g| g.kind), Some(expected_glass), "{kind:?}");
            for fill in [p.accent, p.accent_hover] {
                assert!(contrast(p.accent_foreground, fill) >= 4.5, "{kind:?}");
            }
            for surface in [p.surface0, p.surface1, p.surface_selected, p.surface_sidebar] {
                assert!(contrast(p.accent_bright, surface) >= 4.5, "{kind:?} {surface:?}");
                assert!(contrast(surface.blend(p.border_focus), surface) >= 3.0, "{kind:?} {surface:?}");
            }
        }
        for alias in ["vista", "aero", "vista-aero", "VistaAero", "windows-vista-aero"] {
            assert_eq!(ThemeKind::from_name(alias), Some(ThemeKind::VistaAero), "{alias}");
        }
        for alias in ["liquid-glass", "LiquidGlass", "glass", "macos-liquid-glass", "tahoe"] {
            assert_eq!(ThemeKind::from_name(alias), Some(ThemeKind::LiquidGlass), "{alias}");
        }
        for (raw, expected) in [
            ("\"vista\"", ThemeKind::VistaAero),
            ("\"aero\"", ThemeKind::VistaAero),
            ("\"vista-aero\"", ThemeKind::VistaAero),
            ("\"vistaAero\"", ThemeKind::VistaAero),
            ("\"liquid-glass\"", ThemeKind::LiquidGlass),
            ("\"glass\"", ThemeKind::LiquidGlass),
            ("\"macos-liquid-glass\"", ThemeKind::LiquidGlass),
            ("\"liquidGlass\"", ThemeKind::LiquidGlass),
        ] {
            let parsed: ThemeKind = serde_json::from_str(raw).expect(raw);
            assert_eq!(parsed, expected, "{raw}");
        }
        for kind in ThemeKind::ALL {
            assert_eq!(
                Palette::for_theme(kind).glass.is_some(),
                matches!(kind, ThemeKind::VistaAero | ThemeKind::LiquidGlass),
                "{kind:?}"
            );
        }
        let dark_plugin = crate::plugin_aot::AotPluginTheme {
            appearance: "dark".into(),
            glass: true,
            ..Default::default()
        };
        assert_eq!(
            Palette::from_plugin_theme(&dark_plugin).glass.map(|g| g.kind),
            Some(GlassKind::VistaAero)
        );
        let light_plugin = crate::plugin_aot::AotPluginTheme {
            appearance: "light".into(),
            glass: true,
            ..Default::default()
        };
        assert_eq!(
            Palette::from_plugin_theme(&light_plugin).glass.map(|g| g.kind),
            Some(GlassKind::LiquidGlass)
        );
    }

    #[test]
    fn text_is_readable_in_every_theme() {
        for kind in ThemeKind::ALL {
            let p = Palette::for_theme(kind);
            for surface in [p.surface0, p.surface1, p.surface_sidebar] {
                let quiet = contrast(p.foreground_extra_muted, surface);
                let muted = contrast(p.foreground_muted, surface);
                assert!(quiet >= 4.5, "{kind:?}: {quiet}");
                assert!(muted > quiet, "{kind:?}: {muted} is quieter than {quiet}");
            }
        }
    }

    #[test]
    fn links_and_selected_rows_are_readable_in_every_theme() {
        for kind in ThemeKind::ALL {
            let p = Palette::for_theme(kind);
            for surface in [p.surface0, p.surface1] {
                let link = contrast(p.accent_text(), surface);
                assert!(link >= 4.5, "{kind:?}: {link}");
            }
            let row = p.surface_sidebar.blend(p.surface_sidebar_selected);
            let quiet = contrast(p.in_row(true).foreground_extra_muted, row);
            assert!(quiet >= 4.4, "{kind:?}: {quiet}");
        }
    }

    #[test]
    fn links_are_underlined_where_their_colour_is_close_to_the_text() {
        let underlined: Vec<_> = ThemeKind::ALL
            .into_iter()
            .filter(|kind| Palette::for_theme(*kind).underlines_links())
            .collect();
        assert_eq!(underlined, [
            ThemeKind::Zinc,
            ThemeKind::Nikus,
            ThemeKind::Windows2000,
            ThemeKind::RosePineDawn,
            ThemeKind::HighContrastDark,
            ThemeKind::HighContrastLight,
            ThemeKind::EInk,
        ]);
    }

    #[test]
    fn faint_accents_have_the_hue_of_the_marks_on_them() {
        for theme in ThemeKind::ALL {
            let p = Palette::for_theme(theme);
            assert_eq!(p.has_two_accents(), theme == ThemeKind::Afterburner, "{theme:?}");
            let is_warm = |color: Color32| color.r() > color.b();
            assert_eq!(is_warm(p.accent_tint(1.0)), is_warm(p.accent_bright), "{theme:?}");
        }
    }

    #[test]
    fn a_calm_meter_does_not_look_like_a_warning() {
        for kind in ThemeKind::ALL {
            let p = Palette::for_theme(kind);
            for warning in [p.dot_danger, p.dot_warning] {
                let pairs = p.meter().to_array().into_iter().zip(warning.to_array());
                let apart = pairs.map(|(a, b)| a.abs_diff(b)).max();
                assert!(apart >= Some(48), "{kind:?}: {apart:?}");
            }
        }
    }

    #[test]
    fn the_parts_of_a_timeline_have_colors_of_their_own() {
        assert_apart(|p| {
            vec![
                ("work", p.work()),
                ("reasoning", p.status_merged),
                ("failed", p.status_danger),
                ("messages", p.dot_idle),
            ]
        });
    }

    #[test]
    fn icons_follow_the_text_in_even_steps() {
        let sizes = |scale| [12.0, 14.0, 16.0].map(|size| scaled_icon(size, scale));
        assert_eq!(sizes(1.0), [12.0, 14.0, 16.0]);
        assert_eq!(sizes(1.5), [14.0, 16.0, 18.0]);
        assert_eq!(sizes(0.7), [10.0, 12.0, 14.0]);
    }

    #[test]
    fn idle_dots_show_on_a_selected_row_and_on_a_card() {
        for kind in ThemeKind::ALL {
            let p = Palette::for_theme(kind);
            let selected = p.surface_sidebar.blend(p.surface_sidebar_selected);
            for surface in [selected, p.surface2] {
                let ratio = contrast(p.dot_idle, surface);
                assert!(ratio >= 2.0, "{kind:?}: {ratio}");
            }
        }
    }

    #[test]
    fn next_goes_through_every_theme_and_back() {
        let mut left = ThemeKind::ALL.to_vec();
        let mut kind = ThemeKind::Light;
        while !left.is_empty() {
            let count = left.len();
            left.retain(|other| *other != kind);
            assert_eq!(left.len(), count - 1, "{kind:?} comes twice, before {left:?}");
            kind = kind.next();
        }
        assert_eq!(kind, ThemeKind::Light);
    }

    #[test]
    fn macos9_aliases_and_contrast() {
        let kind = ThemeKind::MacOs9;
        assert_eq!(ThemeKind::WinXp.next(), kind);
        assert_eq!(serde_json::to_value(kind).unwrap(), "macOs9");
        for name in ["macos9", "macos-9", "mac-os-9", "platinum", "classic-mac", "os9", "macOs9"] {
            assert_eq!(ThemeKind::from_name(name), Some(kind));
            assert_eq!(serde_json::from_value::<ThemeKind>(name.into()).unwrap(), kind);
        }
        assert_eq!(ThemeKind::from_name(kind.name()), Some(kind));
        let p = Palette::for_theme(kind);
        assert!(p.macos9 && !p.dark && !p.win2k && !p.winxp);
        for bg in [p.surface0, p.surface1, p.surface_selected] {
            assert!(contrast(p.foreground, bg) >= 7.0);
            assert!(contrast(p.foreground_muted, bg) >= 4.5);
        }
    }

    #[test]
    fn winxp_aliases_palette_and_serde_roundtrip_are_valid() {
        let p = Palette::for_theme(ThemeKind::WinXp);
        assert!(!p.dark);
        assert!(!ThemeKind::WinXp.is_dark());
        assert!(p.winxp);
        assert!(!p.win2k);
        assert!(p.glass.is_none());
        for fill in [p.accent, p.accent_hover] {
            assert!(contrast(p.accent_foreground, fill) >= 4.5);
        }
        for surface in [p.surface0, p.surface1, p.surface_sidebar] {
            assert!(contrast(p.accent_bright, surface) >= 4.5, "{surface:?}");
            assert!(contrast(surface.blend(p.border_focus), surface) >= 3.0, "{surface:?}");
        }
        for alias in [
            "winxp",
            "WinXP",
            "xp",
            "win-xp",
            "windows-xp",
            "windowsxp",
            "windows xp",
            "luna",
            "winxp-luna",
        ] {
            assert_eq!(ThemeKind::from_name(alias), Some(ThemeKind::WinXp), "{alias}");
        }
        for raw in [
            "\"winXp\"",
            "\"winxp\"",
            "\"xp\"",
            "\"windows-xp\"",
            "\"windowsXp\"",
            "\"luna\"",
        ] {
            let parsed: ThemeKind = serde_json::from_str(raw).expect(raw);
            assert_eq!(parsed, ThemeKind::WinXp, "{raw}");
        }
        let encoded = serde_json::to_string(&ThemeKind::WinXp).expect("serialize winxp");
        let decoded: ThemeKind = serde_json::from_str(&encoded).expect("deserialize winxp");
        assert_eq!(decoded, ThemeKind::WinXp);
    }

    #[test]
    fn windows_themes_have_dark_command_prompt_terminals() {
        let relative_luma = |c: Color32| {
            let r = egui::Rgba::from(c);
            0.2126 * r.r() + 0.7152 * r.g() + 0.0722 * r.b()
        };
        for kind in [ThemeKind::Windows2000, ThemeKind::WinXp, ThemeKind::VistaAero] {
            let p = Palette::for_theme(kind);
            assert!(p.has_dark_terminal(), "{kind:?} must use a dark terminal");
            let bg = p.terminal_bg();
            let fg = p.terminal_fg();
            let luma = relative_luma(bg);
            assert!(luma < 0.15, "{kind:?} terminal bg luma too bright: {luma} ({bg:?})");
            let ratio = contrast(fg, bg);
            assert!(ratio >= 7.0, "{kind:?} terminal fg contrast too low: {ratio} ({fg:?} on {bg:?})");
            // Check on_face() too (Terminal view receives on_face() in classic Windows sheet).
            let face = p.on_face();
            assert_eq!(face.terminal_bg(), bg, "{kind:?} on_face must preserve dark terminal bg");
            assert_eq!(face.terminal_fg(), fg, "{kind:?} on_face must preserve terminal fg");
            // Protocol TerminalColors must carry the dark Command Prompt colors to the daemon.
            let wire = crate::protocol::TerminalColors::from(&face);
            assert_eq!(wire.background, packed_rgb(bg), "{kind:?} wire background");
            assert_eq!(wire.foreground, packed_rgb(fg), "{kind:?} wire foreground");
        }
        // Classic Win2k and WinXP ANSI colors 1..=15 must all be readable on their dark backdrop.
        for kind in [ThemeKind::Windows2000, ThemeKind::WinXp] {
            let p = Palette::for_theme(kind);
            let bg = p.terminal_bg();
            let ansi = p.terminal_ansi();
            for (idx, color) in ansi.iter().enumerate().skip(1) {
                assert!(
                    contrast(*color, bg) >= 4.0,
                    "{kind:?} ANSI[{idx}] {color:?} contrast on {bg:?} is {}",
                    contrast(*color, bg)
                );
            }
        }
    }

    #[test]
    fn selected_text_is_readable_in_every_theme() {
        let ctx = egui::Context::default();
        for kind in ThemeKind::ALL {
            apply_theme_resolved(&ctx, kind, true, &Default::default());
            let p = Palette::for_theme(kind);
            let selection = ctx.global_style().visuals.selection;
            for surface in [p.surface0, p.surface1, p.surface3, p.surface_sidebar] {
                let ratio = contrast(selection.stroke.color, surface.blend(selection.bg_fill));
                assert!(ratio >= 4.5, "{kind:?}: {ratio}");
            }
        }
    }

    #[test]
    fn default_terminal_theme_is_white_on_black_across_all_app_themes() {
        for kind in [
            ThemeKind::Light,
            ThemeKind::PaseoDark,
            ThemeKind::VistaAero,
            ThemeKind::LiquidGlass,
            ThemeKind::Windows2000,
            ThemeKind::WinXp,
            ThemeKind::MacOs9,
            ThemeKind::NextStep,
        ]
        .into_iter()
        .chain(ThemeKind::ALL)
        {
            let app = Palette::for_theme(kind);
            let term = TerminalPalette::resolve(TerminalTheme::default(), &app);
            assert!(term.dark, "{kind:?} default terminal must be dark");
            assert!(
                term.background.intensity() < 0.08,
                "{kind:?} default terminal background should be near-black: {:?}",
                term.background
            );
            assert!(
                term.foreground.intensity() > 0.85,
                "{kind:?} default terminal foreground should be bright white: {:?}",
                term.foreground
            );
            assert!(
                contrast(term.foreground, term.background) >= 15.0,
                "{kind:?} default terminal should have crisp white-on-black contrast"
            );
            assert!(
                contrast(term.cursor, term.background) >= 15.0,
                "{kind:?} default terminal cursor should be clear on black"
            );
            for (idx, color) in term.ansi.into_iter().enumerate().skip(1) {
                assert!(
                    contrast(color, term.background) >= 4.5,
                    "{kind:?} default ANSI {idx} ({color:?}) contrast too low on {:?}",
                    term.background
                );
            }
        }
    }

    #[test]
    fn terminal_theme_presets_have_valid_contrast_and_match_app_follows_app_theme() {
        for kind in [
            ThemeKind::Light,
            ThemeKind::PaseoDark,
            ThemeKind::VistaAero,
            ThemeKind::LiquidGlass,
            ThemeKind::Windows2000,
            ThemeKind::WinXp,
            ThemeKind::MacOs9,
            ThemeKind::NextStep,
        ] {
            let app = Palette::for_theme(kind);
            for preset in TerminalTheme::ALL {
                let term = TerminalPalette::resolve(preset, &app);
                assert!(
                    contrast(term.foreground, term.background) >= 4.5,
                    "{preset:?} on {kind:?}: fg/bg contrast too low"
                );
                assert!(
                    contrast(term.cursor, term.background) >= 4.5,
                    "{preset:?} on {kind:?}: cursor/bg contrast too low"
                );
                assert!(
                    contrast(term.muted_foreground(), term.background) >= 4.5,
                    "{preset:?} on {kind:?}: muted/bg contrast too low"
                );
                assert!(
                    term.selection.a() > 0,
                    "{preset:?} on {kind:?}: selection highlight must be visible"
                );
                let selected_bg = term.background.blend(term.selection);
                assert_ne!(
                    selected_bg, term.background,
                    "{preset:?} on {kind:?}: selection must visibly tint the background"
                );
                assert!(
                    contrast(term.foreground, selected_bg) >= 3.5,
                    "{preset:?} on {kind:?}: foreground on selection contrast too low"
                );
                assert_ne!(
                    term.ansi[1], term.ansi[2],
                    "{preset:?}: ANSI red and green should be distinct"
                );
                assert_ne!(
                    term.ansi[2], term.ansi[4],
                    "{preset:?}: ANSI green and blue should be distinct"
                );
            }

            // MatchApp follows the active app theme's terminal polarity and colors
            // (including classic dark cmd.exe terminals on Win2k and WinXP).
            let matched = TerminalPalette::resolve(TerminalTheme::MatchApp, &app);
            assert_eq!(matched.dark, app.has_dark_terminal(), "{kind:?}");
            assert_eq!(matched.background, app.terminal_bg(), "{kind:?}");
            assert_eq!(matched.foreground, app.terminal_fg(), "{kind:?}");

            // Light preset stays light even on dark app themes.
            let light = TerminalPalette::resolve(TerminalTheme::Light, &app);
            assert!(!light.dark, "{kind:?}");
            assert!(light.background.intensity() > 0.9, "{kind:?}");
            assert!(light.foreground.intensity() < 0.2, "{kind:?}");
        }
    }
}

const fn rgb_u32(rgb: u32) -> Color32 {
    let [_, r, g, b] = rgb.to_be_bytes();
    Color32::from_rgb(r, g, b)
}

/// Complete color scheme for a terminal canvas, independent of the app UI chrome.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TerminalPalette {
    pub dark: bool,
    pub background: Color32,
    pub foreground: Color32,
    pub cursor: Color32,
    pub cursor_unfocused: Color32,
    pub selection: Color32,
    pub ansi: [Color32; 16],
}

impl TerminalPalette {
    /// Resolves `theme` into concrete terminal colors, consulting `app` only for `MatchApp`.
    pub fn resolve(theme: TerminalTheme, app: &Palette) -> Self {
        match theme {
            TerminalTheme::Dark => Self::dark(),
            TerminalTheme::ClassicConsole => Self::classic_console(),
            TerminalTheme::MatchApp => Self::from_app(app),
            TerminalTheme::Light => Self::light(),
            TerminalTheme::TokyoNight => Self::tokyo_night(),
            TerminalTheme::GruvboxDark => Self::gruvbox_dark(),
            TerminalTheme::SolarizedDark => Self::solarized_dark(),
            TerminalTheme::Nord => Self::nord(),
            TerminalTheme::CatppuccinMocha => catppuccin::MOCHA_TERMINAL,
            TerminalTheme::CatppuccinLatte => catppuccin::LATTE_TERMINAL,
            TerminalTheme::GruvboxLight => gruvbox::light_terminal(),
            TerminalTheme::RosePine => rose_pine::terminal(true),
            TerminalTheme::RosePineDawn => rose_pine::terminal(false),
        }
    }

    /// Derives a terminal palette directly from the active hexu-ui app palette.
    pub fn from_app(app: &Palette) -> Self {
        if app.catppuccin {
            return if app.dark { catppuccin::MOCHA_TERMINAL } else { catppuccin::LATTE_TERMINAL };
        }
        Self {
            dark: app.has_dark_terminal(),
            background: app.terminal_bg(),
            foreground: app.terminal_fg(),
            cursor: app.terminal_cursor(true),
            cursor_unfocused: app.terminal_cursor(false),
            selection: app.terminal_selection(),
            ansi: app.terminal_ansi(),
        }
    }

    /// Default: crisp white text on a near-black canvas with a high-contrast 16-color ANSI palette.
    pub const fn dark() -> Self {
        Self {
            dark: true,
            background: Color32::from_rgb(0x0C, 0x0C, 0x0C),
            foreground: Color32::from_rgb(0xF0, 0xF0, 0xF0),
            cursor: Color32::from_rgb(0xFF, 0xFF, 0xFF),
            cursor_unfocused: Color32::from_rgb(0x9A, 0x9A, 0x9A),
            selection: rgba_translucent(0x78, 0xB4, 0xFF, 78),
            ansi: [
                rgb_u32(0x0C0C0C),
                rgb_u32(0xE55561),
                rgb_u32(0x4EC96B),
                rgb_u32(0xE5C04B),
                rgb_u32(0x5B9BF8),
                rgb_u32(0xC678DD),
                rgb_u32(0x4AC3C8),
                rgb_u32(0xD8D8D8),
                rgb_u32(0x7A7A7A),
                rgb_u32(0xFF7A85),
                rgb_u32(0x72E08B),
                rgb_u32(0xFFE073),
                rgb_u32(0x82B6FF),
                rgb_u32(0xDF9AF5),
                rgb_u32(0x76E2E6),
                rgb_u32(0xFFFFFF),
            ],
        }
    }

    /// Classic Windows cmd.exe: pure black canvas, light gray text, and authentic VGA ANSI colors.
    pub const fn classic_console() -> Self {
        Self {
            dark: true,
            background: Color32::from_rgb(0x00, 0x00, 0x00),
            foreground: Color32::from_rgb(0xC0, 0xC0, 0xC0),
            cursor: Color32::from_rgb(0xF0, 0xF0, 0xF0),
            cursor_unfocused: Color32::from_rgb(0x80, 0x80, 0x80),
            selection: rgba_translucent(0xFF, 0xFF, 0xFF, 76),
            ansi: [
                rgb_u32(0x000000),
                rgb_u32(0x800000),
                rgb_u32(0x008000),
                rgb_u32(0x808000),
                rgb_u32(0x000080),
                rgb_u32(0x800080),
                rgb_u32(0x008080),
                rgb_u32(0xC0C0C0),
                rgb_u32(0x808080),
                rgb_u32(0xFF0000),
                rgb_u32(0x00FF00),
                rgb_u32(0xFFFF00),
                rgb_u32(0x0000FF),
                rgb_u32(0xFF00FF),
                rgb_u32(0x00FFFF),
                rgb_u32(0xFFFFFF),
            ],
        }
    }

    /// Dark text on a crisp light terminal background.
    pub const fn light() -> Self {
        Self {
            dark: false,
            background: Color32::from_rgb(0xFF, 0xFF, 0xFF),
            foreground: Color32::from_rgb(0x18, 0x18, 0x1B),
            cursor: Color32::from_rgb(0x18, 0x18, 0x1B),
            cursor_unfocused: Color32::from_rgb(0x71, 0x71, 0x7A),
            selection: rgba_translucent(0x25, 0x63, 0xEB, 48),
            ansi: [
                rgb_u32(0x18181B),
                rgb_u32(0xDC2626),
                rgb_u32(0x15803D),
                rgb_u32(0xA16207),
                rgb_u32(0x2563EB),
                rgb_u32(0x9333EA),
                rgb_u32(0x0E7490),
                rgb_u32(0x52525B),
                rgb_u32(0x71717A),
                rgb_u32(0xB91C1C),
                rgb_u32(0x166534),
                rgb_u32(0x854D0E),
                rgb_u32(0x1D4ED8),
                rgb_u32(0x7E22CE),
                rgb_u32(0x155E75),
                rgb_u32(0x3F3F46),
            ],
        }
    }

    /// Tokyo Night terminal palette.
    pub const fn tokyo_night() -> Self {
        Self {
            dark: true,
            background: Color32::from_rgb(0x1A, 0x1B, 0x26),
            foreground: Color32::from_rgb(0xC0, 0xCA, 0xF5),
            cursor: Color32::from_rgb(0xC0, 0xCA, 0xF5),
            cursor_unfocused: Color32::from_rgb(0x56, 0x5F, 0x89),
            selection: rgba_translucent(0x51, 0x6E, 0xB8, 96),
            ansi: [
                rgb_u32(0x15161E),
                rgb_u32(0xF7768E),
                rgb_u32(0x9ECE6A),
                rgb_u32(0xE0AF68),
                rgb_u32(0x7AA2F7),
                rgb_u32(0xBB9AF7),
                rgb_u32(0x7DCFFF),
                rgb_u32(0xA9B1D6),
                rgb_u32(0x565F89),
                rgb_u32(0xFF7A93),
                rgb_u32(0xB9F27C),
                rgb_u32(0xFF9E64),
                rgb_u32(0x7DA6FF),
                rgb_u32(0xC0A3F7),
                rgb_u32(0x89DDFF),
                rgb_u32(0xC0CAF5),
            ],
        }
    }

    /// Gruvbox Dark terminal palette.
    pub const fn gruvbox_dark() -> Self {
        Self {
            dark: true,
            background: Color32::from_rgb(0x28, 0x28, 0x28),
            foreground: Color32::from_rgb(0xEB, 0xDB, 0xB2),
            cursor: Color32::from_rgb(0xEB, 0xDB, 0xB2),
            cursor_unfocused: Color32::from_rgb(0x92, 0x83, 0x74),
            selection: rgba_translucent(0xEB, 0xDB, 0xB2, 56),
            ansi: [
                rgb_u32(0x282828),
                rgb_u32(0xCC241D),
                rgb_u32(0x98971A),
                rgb_u32(0xD79921),
                rgb_u32(0x458588),
                rgb_u32(0xB16286),
                rgb_u32(0x689D6A),
                rgb_u32(0xA89984),
                rgb_u32(0x928374),
                rgb_u32(0xFB4934),
                rgb_u32(0xB8BB26),
                rgb_u32(0xFABD2F),
                rgb_u32(0x83A598),
                rgb_u32(0xD3869B),
                rgb_u32(0x8EC07C),
                rgb_u32(0xEBDBB2),
            ],
        }
    }

    /// Solarized Dark terminal palette.
    pub const fn solarized_dark() -> Self {
        Self {
            dark: true,
            background: Color32::from_rgb(0x00, 0x2B, 0x36),
            foreground: Color32::from_rgb(0x93, 0xA1, 0xA1),
            cursor: Color32::from_rgb(0x93, 0xA1, 0xA1),
            cursor_unfocused: Color32::from_rgb(0x58, 0x6E, 0x75),
            selection: rgba_translucent(0x2A, 0xA1, 0x98, 68),
            ansi: [
                rgb_u32(0x073642),
                rgb_u32(0xDC322F),
                rgb_u32(0x859900),
                rgb_u32(0xB58900),
                rgb_u32(0x268BD2),
                rgb_u32(0xD33682),
                rgb_u32(0x2AA198),
                rgb_u32(0xEEE8D5),
                rgb_u32(0x586E75),
                rgb_u32(0xCB4B16),
                rgb_u32(0x859900),
                rgb_u32(0xB58900),
                rgb_u32(0x839496),
                rgb_u32(0x6C71C4),
                rgb_u32(0x93A1A1),
                rgb_u32(0xFDF6E3),
            ],
        }
    }

    /// Nord terminal palette.
    pub const fn nord() -> Self {
        Self {
            dark: true,
            background: Color32::from_rgb(0x2E, 0x34, 0x40),
            foreground: Color32::from_rgb(0xEC, 0xEF, 0xF4),
            cursor: Color32::from_rgb(0xEC, 0xEF, 0xF4),
            cursor_unfocused: Color32::from_rgb(0x61, 0x6E, 0x88),
            selection: rgba_translucent(0x88, 0xC0, 0xD0, 68),
            ansi: [
                rgb_u32(0x3B4252),
                rgb_u32(0xBF616A),
                rgb_u32(0xA3BE8C),
                rgb_u32(0xEBCB8B),
                rgb_u32(0x81A1C1),
                rgb_u32(0xB48EAD),
                rgb_u32(0x88C0D0),
                rgb_u32(0xE5E9F0),
                rgb_u32(0x616E88),
                rgb_u32(0xBF616A),
                rgb_u32(0xA3BE8C),
                rgb_u32(0xEBCB8B),
                rgb_u32(0x81A1C1),
                rgb_u32(0xB48EAD),
                rgb_u32(0x8FBCBB),
                rgb_u32(0xECEFF4),
            ],
        }
    }

    /// Muted ink guaranteed readable on [`Self::background`] (used for placeholder messages).
    pub fn muted_foreground(&self) -> Color32 {
        let candidate = self.foreground.lerp_to_gamma(self.background, 0.35);
        if contrast(candidate, self.background) >= 4.5 {
            candidate
        } else {
            self.foreground
        }
    }
}

impl From<&Palette> for crate::protocol::TerminalColors {
    fn from(p: &Palette) -> Self {
        let packed = packed_rgb;
        Self { foreground: packed(p.terminal_fg()), background: packed(p.terminal_bg()) }
    }
}

impl From<&TerminalPalette> for crate::protocol::TerminalColors {
    fn from(t: &TerminalPalette) -> Self {
        Self {
            foreground: packed_rgb(t.foreground),
            background: packed_rgb(t.background),
        }
    }
}
