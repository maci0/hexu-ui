//! Porffor AOT plugin host: loads precompiled shared library plugin bundles (`.so`, `.dll`,
//! `.dylib`) dynamically with zero embedded JS engine and renders their declarative UI trees
//! natively in `egui`.

#![allow(dead_code)]

use crate::config::AppConfig;
use crate::icons::Icon;
use crate::theme::{Palette, ui_font, ui_mono, ui_row};
use crate::ui::widgets::{
    ButtonKind, CONTROL_HEIGHT, CONTROL_RADIUS, FIELD_PADDING, FieldStyle, IconButton, MenuRow, SelectStyle, TextButton, Tone,
    badge, cached_no_wrap_galley, dialog_backdrop, growing_field, hairline, hover_fill, menu_row, paint_icon,
    paint_spinner, paint_truncated_text, put_line_edit, row_galley_top, search_field, select,
    text_field, toggle_switch, tooltip, truncated_galley, wrapped_galley,
};
use crossbeam_channel::{Receiver, Sender};
use egui::{
    Align, Align2, Color32, CornerRadius, CursorIcon, FontId, Key, Layout, Margin, Modifiers, Pos2, Rect, Role,
    Sense, Stroke, StrokeKind, Ui, UiBuilder, Vec2, WidgetInfo,
};
use fastframe_fonts::Weight;
use serde::Deserialize;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use crate::time::{Duration, Instant};

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AotPluginOutput {
    #[serde(default)]
    pub screens: Vec<AotPluginScreen>,
    #[serde(default)]
    pub badges: Vec<AotPluginScreen>,
    #[serde(default)]
    pub chat_footers: Vec<AotPluginScreen>,
    #[serde(default)]
    pub sidebar_items: Vec<AotPluginScreen>,
    /// Buttons beside the app's own at the foot of the sidebar.
    #[serde(default)]
    pub footer_icons: Vec<AotPluginScreen>,
    #[serde(default)]
    pub composer_items: Vec<AotPluginScreen>,
    #[serde(default)]
    pub themes: Vec<AotPluginTheme>,
    #[serde(default)]
    pub commands: Vec<AotPluginCommand>,
    #[serde(default)]
    pub attachment_sources: Vec<AotAttachmentSource>,
    #[serde(default)]
    pub subscriptions: Vec<AotSubscription>,
    #[serde(default)]
    pub effects: Vec<PluginEffect>,
    /// Which run of the plugin this is. Its action IDs only mean something together with it.
    #[serde(default, rename = "gen")]
    pub run: u64,
    /// How long until a timer of the plugin is due, or less than 0 without one.
    #[serde(default = "no_timer")]
    pub wake_ms: f64,
}

/// What the plugin wants to hear from its server code.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct AotSubscription {
    pub id: u64,
    pub name: String,
    #[serde(default)]
    pub input: serde_json::Value,
}

const fn no_timer() -> f64 {
    -1.0
}

/// Side effect emitted by a plugin during interaction (`copyText`, `toast`, `settings.save`, `rpc`).
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum PluginEffect {
    Copy {
        #[serde(default)]
        text: String,
    },
    Toast {
        #[serde(default)]
        message: String,
        /// `success`, `warning`, `error`, `info` or nothing.
        #[serde(default)]
        variant: String,
    },
    Rpc {
        #[serde(default)]
        method: String,
        #[serde(default)]
        input: serde_json::Value,
        /// The number that the plugin wants the answer under.
        #[serde(default)]
        call: Option<u64>,
    },
    OpenUrl {
        #[serde(default)]
        url: String,
    },
    /// Opens a web page in the built-in browser, whatever the link setting says.
    OpenBrowser {
        #[serde(default)]
        url: String,
        #[serde(default, rename = "profileDir")]
        profile_dir: Option<String>,
        #[serde(default, rename = "profileLabel")]
        profile_label: Option<String>,
    },
    OpenScreen {
        #[serde(default, rename = "screenId")]
        screen_id: String,
    },
    SetComposerText {
        #[serde(default)]
        text: String,
    },
    ArchiveAgent {
        #[serde(default, rename = "agentId")]
        agent_id: String,
    },
    ArchiveWorkspace {
        #[serde(default, rename = "workspaceId")]
        workspace_id: String,
    },
    ReloadAgent {
        #[serde(default, rename = "agentId")]
        agent_id: String,
        call: u64,
    },
    SendMessage {
        #[serde(rename = "agentId")]
        agent_id: String,
        text: String,
        call: u64,
    },
    /// The answer to [`PluginUiEvent::Describe`] or [`PluginUiEvent::Act`].
    Answer {
        call: u64,
        #[serde(default)]
        output: serde_json::Value,
        #[serde(default)]
        error: Option<String>,
    },
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AotAttachmentSource {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AotPluginTheme {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub appearance: String,
    #[serde(default)]
    pub glass: bool,
    #[serde(default)]
    pub colors: std::collections::BTreeMap<String, String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AotPluginCommand {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub context: String,
    /// What a slash command takes after its name.
    #[serde(default)]
    pub hint: String,
}

impl AotPluginCommand {
    /// Whether it is typed into the message box, and not picked from the palette.
    pub fn is_slash(&self) -> bool {
        self.id.starts_with('/')
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AotPluginScreen {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub is_settings: bool,
    /// Workspace used to render an embedded screen, if any.
    #[serde(default)]
    pub workspace_id: Option<String>,
    /// Whether this screen supports being shown with a workspace scope.
    #[serde(default)]
    pub workspace_scoped: bool,
    /// Whether the plugin left its content as it was, because the screen is not open.
    #[serde(default)]
    pub asleep: bool,
    #[serde(default = "PluginUiNode::nothing")]
    pub tree: PluginUiNode,
    /// What an item above the message box or at the foot of the sidebar opened with `openPopover`.
    #[serde(default)]
    pub popover: Option<PluginUiNode>,
    /// The action that closes the popover.
    #[serde(default)]
    pub close_id: String,
}

/// A part of a text with a colour of its own.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct TextRun {
    pub text: String,
    #[serde(default)]
    pub color: Option<String>,
}

/// Flattened React Native style subset emitted by the Porffor TSX shim.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct PluginStyle {
    pub flex_direction: Option<String>,
    pub flex: Option<f32>,
    pub flex_grow: Option<f32>,
    pub flex_shrink: Option<f32>,
    pub flex_wrap: Option<String>,
    pub align_items: Option<String>,
    #[serde(default)]
    pub align_self: Option<String>,
    pub justify_content: Option<String>,
    pub hidden: bool,
    pub absolute: bool,
    pub top: Option<f32>,
    pub bottom: Option<f32>,
    pub left: Option<f32>,
    pub left_percent: Option<f32>,
    pub right: Option<f32>,
    pub overflow_hidden: bool,
    pub gap: Option<f32>,
    pub row_gap: Option<f32>,
    pub column_gap: Option<f32>,
    pub padding_top: Option<f32>,
    pub padding_bottom: Option<f32>,
    pub padding_left: Option<f32>,
    pub padding_right: Option<f32>,
    pub margin_top: Option<f32>,
    pub margin_top_auto: bool,
    pub margin_bottom: Option<f32>,
    pub margin_left: Option<f32>,
    pub margin_right: Option<f32>,
    pub margin_left_auto: bool,
    pub width: Option<f32>,
    pub width_percent: Option<f32>,
    pub height: Option<f32>,
    pub min_height: Option<f32>,
    pub max_width: Option<f32>,
    pub background_color: Option<String>,
    pub border_color: Option<String>,
    pub border_top_color: Option<String>,
    pub border_bottom_color: Option<String>,
    pub border_left_color: Option<String>,
    pub border_right_color: Option<String>,
    pub border_width: Option<f32>,
    pub border_top_width: Option<f32>,
    pub border_bottom_width: Option<f32>,
    pub border_left_width: Option<f32>,
    pub border_right_width: Option<f32>,
    pub border_radius: Option<f32>,
    pub border_top_left_radius: Option<f32>,
    pub border_top_right_radius: Option<f32>,
    pub border_bottom_left_radius: Option<f32>,
    pub border_bottom_right_radius: Option<f32>,
    pub opacity: Option<f32>,
    pub color: Option<String>,
    pub font_size: Option<f32>,
    pub line_height: Option<f32>,
    pub font_weight: Option<String>,
    pub text_align: Option<String>,
    pub mono: bool,
}

impl PluginStyle {
    fn has_box(&self) -> bool {
        self.background_color
            .as_deref()
            .and_then(parse_css_color)
            .is_some_and(|c| c.a() > 0)
            || self.border_width.unwrap_or(0.0) > 0.0
            || self.border_top_width.unwrap_or(0.0) > 0.0
            || self.border_bottom_width.unwrap_or(0.0) > 0.0
            || self.border_left_width.unwrap_or(0.0) > 0.0
            || self.border_right_width.unwrap_or(0.0) > 0.0
    }

    fn has_padding(&self) -> bool {
        self.padding_top.unwrap_or(0.0) > 0.0
            || self.padding_bottom.unwrap_or(0.0) > 0.0
            || self.padding_left.unwrap_or(0.0) > 0.0
            || self.padding_right.unwrap_or(0.0) > 0.0
    }

    fn margin_box(&self) -> Margin {
        Margin {
            left: self.padding_left.unwrap_or(0.0).round() as i8,
            right: self.padding_right.unwrap_or(0.0).round() as i8,
            top: self.padding_top.unwrap_or(0.0).round() as i8,
            bottom: self.padding_bottom.unwrap_or(0.0).round() as i8,
        }
    }

    /// The rounding of the corners, each up to `most`.
    fn corners(&self, most: f32) -> CornerRadius {
        let corner = |own: Option<f32>| {
            let asked = own.or(self.border_radius).unwrap_or(0.0);
            asked.clamp(0.0, most.max(0.0)).round() as u8
        };
        CornerRadius {
            nw: corner(self.border_top_left_radius),
            ne: corner(self.border_top_right_radius),
            sw: corner(self.border_bottom_left_radius),
            se: corner(self.border_bottom_right_radius),
        }
    }

    fn is_flex(&self) -> bool {
        self.flex.is_some_and(|f| f > 0.0) || self.flex_grow.is_some_and(|f| f > 0.0)
    }
}

fn find_icon_in_node(node: &PluginUiNode) -> Option<Icon> {
    match node {
        PluginUiNode::Icon { name, .. } => resolve_icon(name),
        PluginUiNode::Button { label, .. } => resolve_icon(label),
        PluginUiNode::Pill { icon, .. } => icon.as_deref().and_then(resolve_icon),
        PluginUiNode::Vstack { children, .. }
        | PluginUiNode::Hstack { children, .. }
        | PluginUiNode::Pressable { children, .. } => children.iter().find_map(find_icon_in_node),
        _ => None,
    }
}

fn find_trailing_count_in_node(node: &PluginUiNode) -> Option<usize> {
    match node {
        PluginUiNode::Badge { text, .. } => text.trim().parse::<usize>().ok(),
        PluginUiNode::Vstack { children, .. }
        | PluginUiNode::Hstack { children, .. }
        | PluginUiNode::Pressable { children, .. } => {
            children.iter().find_map(find_trailing_count_in_node)
        }
        _ => None,
    }
}

impl AotPluginOutput {
    /// The icon that the plugin gave its row in the navigation.
    pub fn nav_icon(&self) -> Icon {
        if let Some(icon) = self.sidebar_items.iter().chain(&self.footer_icons).find_map(|item| {
            item.icon
                .as_deref()
                .and_then(resolve_icon)
                .or_else(|| find_icon_in_node(&item.tree))
        }) {
            return icon;
        }
        if let Some(icon) = self
            .screens
            .iter()
            .find_map(|s| s.icon.as_deref().and_then(resolve_icon))
        {
            return icon;
        }
        if self.screens.first().is_some_and(|s| s.id == "tasks") {
            return Icon::SquareKanban;
        }
        Icon::Blocks
    }

    /// Trailing badge count reported by the plugin's sidebar item, if any.
    pub fn nav_trailing_count(&self) -> usize {
        self.sidebar_items
            .first()
            .and_then(|item| find_trailing_count_in_node(&item.tree))
            .unwrap_or(0)
    }
}

impl PluginUiNode {
    fn nothing() -> Self {
        Self::Vstack {
            children: Vec::new(),
            style: None,
        }
    }

    /// Whether the node produces no visible content (e.g. an empty `vstack`/`hstack`).
    pub fn is_effectively_empty(&self) -> bool {
        if self.is_hidden() {
            return true;
        }
        match self {
            Self::Vstack { children, style } | Self::Hstack { children, style } => {
                children.is_empty() && style.as_ref().is_none_or(|s| !s.has_box())
            }
            Self::Pill { icon, label, .. } => icon.is_none() && label.is_empty(),
            Self::Select {
                value,
                display,
                icon,
                options,
                ..
            } => {
                options.is_empty()
                    && value.is_empty()
                    && display.as_deref().is_none_or(str::is_empty)
                    && icon.is_none()
            }
            _ => false,
        }
    }

    /// Puts `text` into the input `id`. Returns whether the tree has it.
    fn type_into(&mut self, id: &str, text: &str) -> bool {
        match self {
            Self::Dialog { children, .. }
            | Self::Vstack { children, .. }
            | Self::Hstack { children, .. }
            | Self::Pressable { children, .. } => {
                children.iter_mut().any(|child| child.type_into(id, text))
            }
            Self::Input { input_id, value, .. } if input_id == id => {
                text.clone_into(value);
                true
            }
            _ => false,
        }
    }

    /// What went wrong, for a tree that stands in for one that the plugin failed to build.
    pub fn render_error(&self) -> Option<&str> {
        match self {
            Self::Text { text, .. } => text.strip_prefix("Plugin render error: "),
            _ => None,
        }
    }

    /// Preferred max page width requested by the screen's top-level container, if any.
    pub fn preferred_max_width(&self) -> Option<f32> {
        if let Some(w) = self.style().and_then(|s| s.max_width)
            && w > 0.0
        {
            return Some(w);
        }
        match self {
            Self::Vstack { children, .. } | Self::Hstack { children, .. } => children
                .iter()
                .take(2)
                .find_map(Self::preferred_max_width),
            _ => None,
        }
    }

    /// True if plugin renders its own top heading (`>= 18px`).
    pub fn has_own_header(&self) -> bool {
        fn check(node: &PluginUiNode, depth: usize) -> bool {
            if depth > 5 || node.is_hidden() {
                return false;
            }
            match node {
                PluginUiNode::Text { style, .. } => {
                    style.as_ref().and_then(|s| s.font_size).is_some_and(|sz| sz >= 18.0)
                }
                PluginUiNode::Vstack { children, .. } | PluginUiNode::Hstack { children, .. } => {
                    children.iter().take(4).any(|c| check(c, depth + 1))
                }
                _ => false,
            }
        }
        check(self, 0)
    }
}

/// Interactive event produced by `render_plugin_ui_tree` for the next AOT evaluation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PluginUiEvent {
    Press(String),
    /// Command ID and arguments following the slash command.
    Command { id: String, args: String },
    InputChanged { id: String, value: String },
    /// Asks for the plugin's actions. The answer is [`PluginEffect::Answer`] with the same number.
    Describe { call: u64 },
    /// Runs one of the plugin's actions.
    Act { id: String, input: serde_json::Value, call: u64 },
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum PluginUiNode {
    /// Modal overlay regardless of tree position.
    Dialog {
        #[serde(default)]
        title: String,
        #[serde(default, rename = "closeId")]
        close_id: String,
        #[serde(default)]
        children: Vec<PluginUiNode>,
    },
    Vstack {
        #[serde(default)]
        children: Vec<PluginUiNode>,
        #[serde(default)]
        style: Option<PluginStyle>,
    },
    Hstack {
        #[serde(default)]
        children: Vec<PluginUiNode>,
        #[serde(default)]
        style: Option<PluginStyle>,
    },
    Pressable {
        #[serde(default)]
        children: Vec<PluginUiNode>,
        #[serde(default)]
        style: Option<PluginStyle>,
        #[serde(default)]
        tooltip: String,
        #[serde(default)]
        disabled: bool,
        #[serde(default, rename = "actionId")]
        action_id: String,
    },
    Text {
        #[serde(default)]
        text: String,
        #[serde(default)]
        muted: bool,
        #[serde(default)]
        bold: bool,
        #[serde(default)]
        style: Option<PluginStyle>,
        #[serde(default, rename = "numberOfLines")]
        number_of_lines: Option<usize>,
        #[serde(default)]
        selectable: bool,
        /// The same text in the colours of its parts, when it has several.
        #[serde(default)]
        runs: Vec<TextRun>,
    },
    Icon {
        #[serde(default)]
        name: String,
        #[serde(default)]
        size: Option<f32>,
        #[serde(default)]
        color: Option<String>,
    },
    Spinner {
        #[serde(default)]
        size: Option<f32>,
        #[serde(default)]
        color: Option<String>,
    },
    Input {
        #[serde(default, rename = "inputId")]
        input_id: String,
        #[serde(default)]
        value: String,
        #[serde(default)]
        placeholder: String,
        #[serde(default)]
        multiline: bool,
        #[serde(default = "default_editable")]
        editable: bool,
        #[serde(default, rename = "autoFocus")]
        auto_focus: bool,
        #[serde(default)]
        style: Option<PluginStyle>,
    },
    Button {
        #[serde(default)]
        label: String,
        #[serde(default, rename = "actionId")]
        action_id: String,
        #[serde(default)]
        disabled: bool,
        #[serde(default)]
        style: Option<PluginStyle>,
    },
    Badge {
        #[serde(default)]
        text: String,
        #[serde(default, rename = "actionId")]
        action_id: String,
        #[serde(default)]
        style: Option<PluginStyle>,
    },
    Switch {
        #[serde(default)]
        value: bool,
        #[serde(default)]
        label: String,
        #[serde(default, rename = "actionId")]
        action_id: String,
        #[serde(default)]
        disabled: bool,
    },
    Select {
        /// Stable across action ID changes so open menus stay open.
        #[serde(default)]
        id: String,
        #[serde(default)]
        label: String,
        #[serde(default)]
        value: String,
        #[serde(default)]
        display: Option<String>,
        #[serde(default)]
        icon: Option<String>,
        #[serde(default)]
        options: Vec<PluginSelectOption>,
        #[serde(default)]
        disabled: bool,
    },
    Pill {
        #[serde(default)]
        icon: Option<String>,
        #[serde(default)]
        label: String,
        #[serde(default)]
        tooltip: String,
        #[serde(default, rename = "actionId")]
        action_id: String,
        #[serde(default)]
        disabled: bool,
        #[serde(default)]
        active: bool,
        /// A short text over a corner of the icon, in the colour of `tone`.
        #[serde(default)]
        badge: String,
        #[serde(default)]
        tone: String,
    },
    Divider,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PluginSelectOption {
    #[serde(default)]
    pub value: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub detail: String,
    #[serde(default)]
    pub action_id: String,
}

/// `Select`/`Combobox` extracted for composer toolbar.
pub struct ComposerSelect<'a> {
    pub label: &'a str,
    pub value: &'a str,
    pub shown: &'a str,
    pub icon: Option<Icon>,
    pub options: &'a [PluginSelectOption],
    pub disabled: bool,
}

impl PluginUiNode {
    /// Extracts a `Select` node from a composer item (unwrapping trivial single-child `View`s).
    pub fn as_select(&self) -> Option<ComposerSelect<'_>> {
        match self {
            Self::Select {
                label,
                value,
                display,
                icon,
                options,
                disabled,
                ..
            } => Some(ComposerSelect {
                label: label.as_str(),
                value: value.as_str(),
                shown: select_display_text(value, display.as_deref(), options),
                icon: icon.as_deref().and_then(resolve_icon),
                options: options.as_slice(),
                disabled: *disabled,
            }),
            Self::Vstack { children, .. } | Self::Hstack { children, .. }
                if children.len() == 1 =>
            {
                children[0].as_select()
            }
            _ => None,
        }
    }
}

fn default_editable() -> bool {
    true
}

impl PluginUiNode {
    fn style(&self) -> Option<&PluginStyle> {
        match self {
            Self::Vstack { style, .. }
            | Self::Hstack { style, .. }
            | Self::Pressable { style, .. }
            | Self::Text { style, .. }
            | Self::Input { style, .. }
            | Self::Button { style, .. }
            | Self::Badge { style, .. } => style.as_ref(),
            Self::Dialog { .. }
            | Self::Icon { .. }
            | Self::Spinner { .. }
            | Self::Switch { .. }
            | Self::Select { .. }
            | Self::Pill { .. }
            | Self::Divider => None,
        }
    }

    fn is_hidden(&self) -> bool {
        matches!(self, Self::Dialog { .. }) || self.style().is_some_and(|s| s.hidden)
    }

    /// Topmost open dialog in tree (nested dialog wins).
    fn open_dialog(&self) -> Option<&Self> {
        match self {
            Self::Dialog { children, .. } => children.iter().rev().find_map(Self::open_dialog).or(Some(self)),
            Self::Vstack { children, .. } | Self::Hstack { children, .. } if !self.is_hidden() => {
                children.iter().rev().find_map(Self::open_dialog)
            }
            _ => None,
        }
    }

    fn is_absolute(&self) -> bool {
        self.style().is_some_and(|s| s.absolute)
    }

    fn flex_weight(&self) -> f32 {
        match self {
            Self::Input { style, .. } => style
                .as_ref()
                .and_then(|s| s.flex.or(s.flex_grow))
                .unwrap_or(1.0),
            _ => self
                .style()
                .and_then(|s| s.flex.or(s.flex_grow))
                .unwrap_or(0.0),
        }
    }

    fn margin_left_auto(&self) -> bool {
        self.style().is_some_and(|s| s.margin_left_auto)
    }

    /// The left and right margin in whole points. A text draws its left margin itself.
    fn side_margins(&self) -> (f32, f32) {
        let Some(s) = self.style() else {
            return (0.0, 0.0);
        };
        let left = match self {
            Self::Text { .. } => 0.0,
            _ => s.margin_left.unwrap_or(0.0).ceil(),
        };
        (left, s.margin_right.unwrap_or(0.0).ceil())
    }

    /// How wide a box gets in a stack that leaves it `room`. 0 is as wide as what it holds.
    fn stretched(&self, room: f32) -> f32 {
        let style = self.style().filter(|s| self.is_stack() && s.has_box());
        style.map_or(0.0, |s| match s.align_self.as_deref() {
            None | Some("auto" | "stretch") => room.min(s.max_width.unwrap_or(f32::INFINITY)),
            _ => 0.0,
        })
    }

    /// The share of the free height that the node takes in a stack.
    fn growth(&self) -> f32 {
        self.style()
            .and_then(|s| s.flex.or(s.flex_grow))
            .unwrap_or(0.0)
    }

    fn is_stack(&self) -> bool {
        matches!(self, Self::Vstack { .. } | Self::Hstack { .. })
    }

    /// Whether a part of the node takes the width that the others leave.
    fn fills_width(&self) -> bool {
        match self {
            Self::Hstack { children, .. } => children.iter().any(|c| c.flex_weight() > 0.0 || c.fills_width()),
            Self::Vstack { children, .. } => children.iter().any(Self::fills_width),
            _ => false,
        }
    }

    /// True if node is or stretches a card to full row height.
    fn is_card(&self) -> bool {
        match self {
            Self::Vstack { children, style } | Self::Hstack { children, style } => {
                style.as_ref().is_some_and(|s| s.height.is_none() && s.has_box())
                    || children.iter().any(|c| c.growth() > 0.0 && c.is_card())
            }
            _ => false,
        }
    }

    /// True if node contains only bare boxes (e.g., usage bar).
    fn is_only_boxes(&self) -> bool {
        match self {
            Self::Vstack { children, .. } | Self::Hstack { children, .. } => {
                children.iter().all(Self::is_only_boxes)
            }
            _ => false,
        }
    }

    fn is_spacer(&self) -> Option<(f32, f32)> {
        match self {
            Self::Vstack { children, style } | Self::Hstack { children, style }
                if children.is_empty() =>
            {
                let s = style.as_ref()?;
                if s.has_box() || s.absolute || s.hidden {
                    return None;
                }
                Some((s.width.unwrap_or(0.0), s.height.unwrap_or(0.0)))
            }
            _ => None,
        }
    }
}

/// Parses `#rgb`, `#rrggbb`, `#rrggbbaa`, `rgb(...)`, `rgba(...)`, or `"transparent"`.
pub fn parse_css_color(raw: &str) -> Option<Color32> {
    let s = raw.trim();
    if s.eq_ignore_ascii_case("transparent") {
        return Some(Color32::TRANSPARENT);
    }
    if let Some(hex) = s.strip_prefix('#') {
        return match hex.len() {
            3 => {
                let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
                let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
                let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
                Some(Color32::from_rgb(r, g, b))
            }
            6 => {
                let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
                Some(Color32::from_rgb(r, g, b))
            }
            8 => {
                let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
                let a = u8::from_str_radix(&hex[6..8], 16).ok()?;
                Some(Color32::from_rgba_unmultiplied(r, g, b, a))
            }
            _ => None,
        };
    }
    if let Some(inner) = s
        .strip_prefix("rgba(")
        .or_else(|| s.strip_prefix("rgb("))
        .and_then(|v| v.strip_suffix(')'))
    {
        let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
        if parts.len() >= 3 {
            let r = parts[0].parse::<f32>().ok()?.clamp(0.0, 255.0) as u8;
            let g = parts[1].parse::<f32>().ok()?.clamp(0.0, 255.0) as u8;
            let b = parts[2].parse::<f32>().ok()?.clamp(0.0, 255.0) as u8;
            let a = if parts.len() >= 4 {
                (parts[3].parse::<f32>().ok()?.clamp(0.0, 1.0) * 255.0).round() as u8
            } else {
                255
            };
            return Some(Color32::from_rgba_unmultiplied(r, g, b, a));
        }
    }
    None
}

/// Maps Lucide icon names used by Paseo plugins to `hexu-ui`'s native SVG `Icon` enum.
fn resolve_icon(name: &str) -> Option<Icon> {
    if let Some(provider) = name.strip_prefix("provider:") {
        return Some(Icon::for_provider(provider));
    }
    match name {
        "Search" => Some(Icon::Search),
        "Plus" => Some(Icon::Plus),
        "Minus" => Some(Icon::Minus),
        "X" => Some(Icon::X),
        "Check" => Some(Icon::Check),
        "ChevronRight" => Some(Icon::ChevronRight),
        "ChevronDown" => Some(Icon::ChevronDown),
        "ChevronLeft" => Some(Icon::ChevronLeft),
        "ChevronUp" => Some(Icon::ChevronUp),
        "Copy" => Some(Icon::Copy),
        "Pencil" => Some(Icon::Pencil),
        "Edit" | "Edit2" | "Edit3" | "SquarePen" => Some(Icon::SquarePen),
        "Trash" | "Trash2" => Some(Icon::Trash),
        "RefreshCw" => Some(Icon::RefreshCw),
        "RotateCcw" => Some(Icon::RotateCcw),
        "TimerReset" => Some(Icon::TimerReset),
        "Undo2" => Some(Icon::Undo2),
        "ArrowLeftRight" => Some(Icon::ArrowLeftRight),
        "ArrowRightLeft" => Some(Icon::ArrowRightLeft),
        "ArrowUpDown" | "ChevronsUpDown" | "ListChevronsUpDown" => Some(Icon::ListChevronsUpDown),
        "ListCollapse" => Some(Icon::ListCollapse),
        "ChevronsDownUp" | "ListChevronsDownUp" | "FoldHorizontal" => {
            Some(Icon::ListChevronsDownUp)
        }
        "ArrowRight" => Some(Icon::ArrowRight),
        "ArrowLeft" => Some(Icon::ArrowLeft),
        "ArrowUp" => Some(Icon::ArrowUp),
        "ArrowDown" => Some(Icon::ArrowDown),
        "Eraser" | "BrushCleaning" => Some(Icon::BrushCleaning),
        "Sunrise" => Some(Icon::Sunrise),
        "Users" => Some(Icon::Users),
        "User" | "CircleUserRound" => Some(Icon::CircleUserRound),
        "Archive" => Some(Icon::Archive),
        "ExternalLink" | "ArrowUpRight" => Some(Icon::ExternalLink),
        "CircleAlert" | "AlertCircle" => Some(Icon::CircleAlert),
        "TriangleAlert" | "AlertTriangle" | "ShieldAlert" => Some(Icon::TriangleAlert),
        "CircleCheck" | "CheckCircle" | "CheckCircle2" => Some(Icon::CircleCheck),
        "CircleDot" => Some(Icon::CircleDot),
        "Target" => Some(Icon::Target),
        "CircleArrowUp" => Some(Icon::CircleArrowUp),
        "CirclePlay" => Some(Icon::CirclePlay),
        "Play" => Some(Icon::Play),
        "CirclePause" => Some(Icon::CirclePause),
        "Snowflake" => Some(Icon::Snowflake),
        "HardDrive" => Some(Icon::HardDrive),
        "Pause" => Some(Icon::Pause),
        "CircleStop" | "StopCircle" => Some(Icon::CircleStop),
        "CircleX" | "XCircle" => Some(Icon::CircleX),
        "Circle" => Some(Icon::Circle),
        "Info" => Some(Icon::Info),
        "MessageCircleQuestion" | "MessageCircleQuestionMark" | "HelpCircle" => {
            Some(Icon::MessageCircleQuestionMark)
        }
        "MessageSquare" => Some(Icon::MessageSquare),
        "ShieldQuestion" | "ShieldQuestionMark" => Some(Icon::ShieldQuestionMark),
        "Bot" => Some(Icon::Bot),
        "Globe" => Some(Icon::Globe),
        "Cloud" => Some(Icon::Cloud),
        "FileText" => Some(Icon::FileText),
        "File" | "FileCode" => Some(Icon::File),
        "FileDiff" => Some(Icon::FileDiff),
        "Folder" => Some(Icon::Folder),
        "FolderGit2" => Some(Icon::FolderGit2),
        "FolderPlus" => Some(Icon::FolderPlus),
        "FolderOpen" => Some(Icon::FolderOpen),
        "FolderPen" => Some(Icon::FolderPen),
        "FolderOutput" => Some(Icon::FolderOutput),
        "SquareTerminal" | "Terminal" => Some(Icon::SquareTerminal),
        "SquareKanban" | "Kanban" | "FolderKanban" => Some(Icon::SquareKanban),
        "SquarePlus" => Some(Icon::SquarePlus),
        "SquareMinus" => Some(Icon::SquareMinus),
        "SquareDot" => Some(Icon::SquareDot),
        "SquareSlash" => Some(Icon::SquareSlash),
        "Settings" => Some(Icon::Settings),
        "SlidersHorizontal" => Some(Icon::SlidersHorizontal),
        "Gauge" => Some(Icon::Gauge),
        "Wallet" => Some(Icon::Wallet),
        "GitBranch" => Some(Icon::GitBranch),
        "GitFork" => Some(Icon::GitFork),
        "Sparkles" => Some(Icon::Sparkles),
        "Star" => Some(Icon::Star),
        "Clock" | "Timer" => Some(Icon::Clock),
        "CalendarDays" | "Calendar" => Some(Icon::CalendarDays),
        "ListFilter" | "Filter" => Some(Icon::ListFilter),
        "ListOrdered" => Some(Icon::ListOrdered),
        "ListChecks" => Some(Icon::ListChecks),
        "Ellipsis" | "MoreHorizontal" | "MoreVertical" => Some(Icon::Ellipsis),
        "GripVertical" => Some(Icon::GripVertical),
        "Hourglass" => Some(Icon::Hourglass),
        "KeyRound" | "Key" => Some(Icon::KeyRound),
        "Link" | "Link2" => Some(Icon::Link),
        "Unlink" | "Link2Off" => Some(Icon::Unlink),
        "LogIn" => Some(Icon::LogIn),
        "LogOut" => Some(Icon::LogOut),
        "Route" | "Network" => Some(Icon::Route),
        "Server" => Some(Icon::Server),
        "Monitor" => Some(Icon::Monitor),
        "Smartphone" => Some(Icon::Smartphone),
        "Bell" => Some(Icon::Bell),
        "Pin" | "Tag" => Some(Icon::Pin),
        "PinOff" => Some(Icon::PinOff),
        "PanelLeft" => Some(Icon::PanelLeft),
        "PanelRight" | "PictureInPicture2" => Some(Icon::PanelRight),
        "Maximize2" => Some(Icon::Maximize2),
        "Minimize2" => Some(Icon::Minimize2),
        "WrapText" | "TextWrap" => Some(Icon::TextWrap),
        "Scissors" => Some(Icon::Scissors),
        "Quote" => Some(Icon::Quote),
        "Type" => Some(Icon::Type),
        "Image" => Some(Icon::Image),
        "ImageOff" => Some(Icon::ImageOff),
        "MicVocal" | "Mic" => Some(Icon::MicVocal),
        "Wrench" => Some(Icon::Wrench),
        "ShieldCheck" | "Shield" => Some(Icon::ShieldCheck),
        "Brain" => Some(Icon::Brain),
        "Cpu" => Some(Icon::Cpu),
        "Plug" => Some(Icon::Plug),
        "Palette" => Some(Icon::Palette),
        "Eye" => Some(Icon::Eye),
        "Lock" => Some(Icon::Lock),
        "Blocks" => Some(Icon::Blocks),
        "Activity" | "Radio" => Some(Icon::Activity),
        "Zap" | "ZapOff" => Some(Icon::Zap),
        _ => None,
    }
}

/// Blends `color` over page background for opaque-only plugins.
pub fn opaque(p: &Palette, color: Color32) -> Color32 {
    p.surface0.blend(color)
}

fn css(raw: Option<&str>) -> Option<Color32> {
    raw.and_then(parse_css_color)
}

fn text_font(style: Option<&PluginStyle>, bold: bool) -> FontId {
    // Plugins set their text for a phone, about a tenth larger than the app's.
    let size = style
        .and_then(|s| s.font_size)
        .map_or(13.0, |size| (size * 0.92).round().clamp(11.0, 22.0));
    if style.is_some_and(|s| s.mono) {
        return ui_mono(size - 1.0);
    }
    let weight = match style.and_then(|s| s.font_weight.as_deref()) {
        Some("700" | "bold") => Weight::Bold,
        Some("600") => Weight::SemiBold,
        Some("500") => Weight::Medium,
        _ if bold => Weight::SemiBold,
        _ => Weight::Regular,
    };
    ui_font(weight, size)
}

fn text_color(p: &Palette, style: Option<&PluginStyle>, muted: bool) -> Color32 {
    css(style.and_then(|s| s.color.as_deref())).unwrap_or(if muted {
        p.foreground_muted
    } else {
        p.foreground
    })
}

/// Unwraps trivial styleless single-child `View` wrappers around an `Icon`.
fn unwrap_icon(node: &PluginUiNode) -> Option<(&str, Option<&str>)> {
    match node {
        PluginUiNode::Icon { name, color, .. } => Some((name.as_str(), color.as_deref())),
        PluginUiNode::Vstack { children, style } | PluginUiNode::Hstack { children, style }
            if children.len() == 1
                && style
                    .as_ref()
                    .is_none_or(|s| !s.has_box() && !s.has_padding()) =>
        {
            unwrap_icon(&children[0])
        }
        _ => None,
    }
}

/// Native icon-only button and plugin tint. Small buttons use 14 pt icons.
fn icon_button<'a>(children: &[PluginUiNode], tip: &'a str) -> Option<(IconButton<'a>, Option<Color32>)> {
    let (icon, color) = lone_icon(children)?;
    let small = matches!(children, [PluginUiNode::Icon { size: Some(size), .. }] if *size <= 14.0);
    let button = IconButton::new(icon, tip);
    Some((if small { button.small_icon() } else { button }, color))
}

/// The icon and colour of a button that shows nothing else.
fn lone_icon(children: &[PluginUiNode]) -> Option<(Icon, Option<Color32>)> {
    match children {
        [only] => {
            let (name, color) = unwrap_icon(only)?;
            Some((resolve_icon(name).unwrap_or(Icon::Blocks), css(color)))
        }
        _ => None,
    }
}

fn plain_text_of(children: &[PluginUiNode]) -> String {
    let mut out = String::new();
    for c in children {
        match c {
            PluginUiNode::Text { text, .. } => {
                if !out.is_empty() && !text.is_empty() {
                    out.push(' ');
                }
                out.push_str(text);
            }
            PluginUiNode::Vstack { children, .. }
            | PluginUiNode::Hstack { children, .. }
            | PluginUiNode::Pressable { children, .. } => {
                let sub = plain_text_of(children);
                if !sub.is_empty() {
                    if !out.is_empty() {
                        out.push(' ');
                    }
                    out.push_str(&sub);
                }
            }
            _ => {}
        }
    }
    out
}

/// What a button has in front of its text.
#[derive(Debug, PartialEq)]
enum Lead {
    Icon(Icon),
    Spinner,
}

/// Maps text with an optional icon or spinner to a native button. Returns `None` for custom colors.
fn app_button<'a>(
    p: &Palette,
    children: &'a [PluginUiNode],
    style: Option<&PluginStyle>,
) -> Option<(ButtonKind, Option<Lead>, &'a str)> {
    let (lead, text, ink) = match children {
        [PluginUiNode::Text { text, style, .. }] => (None, text, style),
        [PluginUiNode::Spinner { .. }, PluginUiNode::Text { text, style, .. }] => {
            (Some(Lead::Spinner), text, style)
        }
        [first, PluginUiNode::Text { text, style, .. }] => {
            let (name, _) = unwrap_icon(first)?;
            (resolve_icon(name).map(Lead::Icon), text, style)
        }
        _ => return None,
    };
    let danger = css(ink.as_ref().and_then(|s| s.color.as_deref()))
        .is_some_and(|c| c == opaque(p, p.status_danger));
    let fill = css(style.and_then(|s| s.background_color.as_deref())).filter(|c| c.a() > 0);
    let outlined = style.and_then(|s| s.border_width).is_some_and(|w| w > 0.0);
    let kind = match fill {
        None => match (danger, outlined) {
            (true, true) => ButtonKind::Danger,
            (true, false) => ButtonKind::GhostDanger,
            (false, true) => ButtonKind::Secondary,
            (false, false) => ButtonKind::Ghost,
        },
        Some(c) if c == opaque(p, p.accent) => ButtonKind::Primary,
        Some(c) if c == opaque(p, p.status_danger) => ButtonKind::Danger,
        Some(c) if [p.surface0, p.surface1, p.surface2].contains(&c) => {
            if danger {
                ButtonKind::Danger
            } else {
                ButtonKind::Secondary
            }
        }
        Some(_) => return None,
    };
    Some((kind, lead, text))
}

/// Extracts input from a plugin search-field row (clear button handled natively).
fn search_input<'a>(
    children: &'a [PluginUiNode],
    style: Option<&PluginStyle>,
) -> Option<&'a PluginUiNode> {
    let (icon, input) = match children {
        [icon, input] => (icon, input),
        [icon, input, PluginUiNode::Pressable { children, .. }]
            if lone_icon(children).is_some_and(|(icon, _)| icon == Icon::X) =>
        {
            (icon, input)
        }
        _ => return None,
    };
    let search = matches!(icon, PluginUiNode::Icon { name, .. } if name == "Search");
    let line = matches!(input, PluginUiNode::Input { multiline: false, .. });
    (search && line && style.is_some_and(PluginStyle::has_box)).then_some(input)
}

/// The single-line input that is all a node holds.
fn only_input(node: &PluginUiNode) -> Option<&PluginUiNode> {
    match node {
        PluginUiNode::Input { multiline: false, .. } => Some(node),
        PluginUiNode::Vstack { children, .. } if children.len() == 1 => only_input(&children[0]),
        _ => None,
    }
}

/// Left padding reserved inside a field for plugin overlays (e.g., slash prefix).
fn field_inset(style: Option<&PluginStyle>) -> f32 {
    let Some(style) = style else { return 0.0 };
    let (left, right) = (style.padding_left.unwrap_or(0.0), style.padding_right.unwrap_or(0.0));
    (left - right).max(0.0)
}

/// Horizontal offset for leading field overlays accounting for native field padding.
fn field_shift(children: &[PluginUiNode]) -> f32 {
    let mut flow = children.iter().filter(|c| !c.is_hidden() && !c.is_absolute());
    let style = flow.next().and_then(only_input).and_then(PluginUiNode::style);
    style.filter(|s| field_inset(Some(s)) > 0.0).map_or(0.0, |s| {
        FIELD_PADDING - s.padding_right.unwrap_or(0.0) - s.border_width.unwrap_or(0.0)
    })
}

/// The input of a search field that has its icon laid over it.
fn overlaid_search_input(children: &[PluginUiNode]) -> Option<&PluginUiNode> {
    let is_search = |node: &PluginUiNode| {
        node.is_absolute()
            && matches!(node, PluginUiNode::Vstack { children, .. }
                if children.iter().any(|c| unwrap_icon(c).is_some_and(|(name, _)| name == "Search")))
    };
    let mut flow = children.iter().filter(|c| !c.is_hidden() && !c.is_absolute());
    let input = flow.next().and_then(only_input)?;
    (flow.next().is_none() && children.iter().any(is_search)).then_some(input)
}

/// Scales plugin touch targets down to desktop control height.
fn control_height(asked: f32) -> f32 {
    if asked <= 48.0 {
        ui_row(asked.min(CONTROL_HEIGHT))
    } else {
        asked
    }
}

fn text_size(ui: &Ui, text: &str, font: FontId) -> Vec2 {
    cached_no_wrap_galley(ui.painter(), text, font, Color32::PLACEHOLDER).size()
}

/// Padding and border of a box on both sides.
fn box_edges(style: Option<&PluginStyle>) -> Vec2 {
    style.map_or(Vec2::ZERO, |s| {
        let margin = s.margin_box();
        let border = 2.0 * box_stroke_width(s);
        Vec2::new(
            f32::from(margin.left + margin.right) + border,
            f32::from(margin.top + margin.bottom) + border,
        )
    })
}

/// Minimum stack height. Bars need no touch target, keeping them closer to their own label than to the
/// next.
fn asked_height(s: &PluginStyle, children: &[PluginUiNode]) -> f32 {
    const BAR: f32 = 18.0;
    let asked = s.min_height.map_or(0.0, control_height);
    if !children.is_empty() && children.iter().all(PluginUiNode::is_only_boxes) {
        asked.min(BAR)
    } else {
        asked
    }
}

/// The least height inside the padding and border of a stack that is at least `least` high.
fn box_inner_height(style: Option<&PluginStyle>, children: &[PluginUiNode], least: f32) -> f32 {
    let own = style.map_or(0.0, |s| {
        s.height.unwrap_or_else(|| asked_height(s, children))
    });
    (own.max(least) - box_edges(style).y).max(0.0)
}

fn box_stroke_width(s: &PluginStyle) -> f32 {
    s.border_width.unwrap_or(0.0).clamp(0.0, 2.0)
}

/// A node by its address, the width it may take, and the gap of the stack around it.
type SizeKey = (usize, u32, u32);

thread_local! {
    /// Cache the visible tree’s node sizes to avoid remeasuring each node once per enclosing stack.
    static SIZES: RefCell<Option<HashMap<SizeKey, Vec2>>> = const { RefCell::new(None) };
}

/// The size of a node that may be up to `avail` wide, with its margins.
fn node_size(ui: &Ui, p: &Palette, node: &PluginUiNode, avail: f32, fragment_gap: f32) -> Vec2 {
    if node.is_hidden() || node.is_absolute() {
        return Vec2::ZERO;
    }
    if let Some((w, h)) = node.is_spacer() {
        return Vec2::new(w, h);
    }
    let key = (std::ptr::from_ref(node).addr(), avail.to_bits(), fragment_gap.to_bits());
    let known = SIZES.with_borrow(|sizes| sizes.as_ref().and_then(|s| s.get(&key).copied()));
    if let Some(size) = known {
        return size;
    }
    let size = measure_node(ui, p, node, avail, fragment_gap);
    SIZES.with_borrow_mut(|sizes| {
        if let Some(sizes) = sizes {
            sizes.insert(key, size);
        }
    });
    size
}

fn measure_node(ui: &Ui, p: &Palette, node: &PluginUiNode, avail: f32, fragment_gap: f32) -> Vec2 {
    let style = node.style();
    let margins = style.map_or(0.0, |s| {
        s.margin_top.unwrap_or(0.0) + s.margin_bottom.unwrap_or(0.0)
    });
    let (left, right) = node.side_margins();
    let avail = (avail - left - right).max(1.0);
    let size = match node {
        PluginUiNode::Dialog { .. } => Vec2::ZERO,
        PluginUiNode::Vstack { children, style } => {
            let style = style.as_ref();
            if overlaid_search_input(children).is_some() {
                Vec2::new(avail, ui_row(CONTROL_HEIGHT))
            } else {
                let gap = stack_gap(style, fragment_gap);
                stack_size(ui, p, children, style, gap, false, avail)
            }
        }
        PluginUiNode::Hstack { children, style } => {
            let style = style.as_ref();
            if search_input(children, style).is_some() {
                Vec2::new(avail, ui_row(CONTROL_HEIGHT))
            } else {
                stack_size(ui, p, children, style, row_gap(style), true, avail)
            }
        }
        PluginUiNode::Pressable {
            children, style, ..
        } => {
            let style = style.as_ref();
            if lone_icon(children).is_some() {
                Vec2::splat(CONTROL_HEIGHT)
            } else if is_row_button(p, children, style) {
                stack_size(ui, p, children, style, row_gap(style), is_row(style), avail)
            } else if let Some((kind, lead, label)) = app_button(p, children, style) {
                let icon_w = if lead.is_some() { 20.0 } else { 0.0 };
                let pad = 2.0 * kind.padding();
                let text = text_size(ui, label, ui_font(Weight::Medium, 13.0));
                Vec2::new((text.x + icon_w + pad).ceil(), ui_row(CONTROL_HEIGHT))
            } else {
                let pad = own_button_padding(style);
                let height = style
                    .and_then(|s| s.height.or(s.min_height))
                    .map_or_else(|| ui_row(CONTROL_HEIGHT), |h| ui_row(h.clamp(24.0, CONTROL_HEIGHT)));
                let content = row_content_width(ui, p, children, row_gap(style), avail);
                Vec2::new((content + 2.0 * pad).ceil(), height)
            }
        }
        PluginUiNode::Text {
            text,
            bold,
            style,
            number_of_lines,
            ..
        } => {
            let font = text_font(style.as_ref(), *bold);
            let indent = style.as_ref().and_then(|s| s.margin_left).unwrap_or(0.0);
            let lh = text_line_height(ui, style.as_ref(), &font);
            let width = style.as_ref().and_then(|s| s.width);
            let avail = width.map_or(avail, |width| width.min(avail));
            let mut size = if *number_of_lines == Some(1) {
                let line = text.lines().next().unwrap_or_default();
                let natural = text_size(ui, line, font).x.ceil() + indent;
                Vec2::new(natural.min(avail), lh)
            } else if !text.contains('\n') {
                let single_w = text_size(ui, text, font.clone()).x.ceil() + indent;
                if single_w <= avail {
                    Vec2::new(single_w, lh)
                } else {
                    let galley = wrapped_galley(ui, text, font, Color32::PLACEHOLDER, (avail - indent).max(1.0));
                    Vec2::new(galley.size().x.ceil() + indent, galley.size().y.ceil())
                }
            } else {
                let galley = wrapped_galley(ui, text, font, Color32::PLACEHOLDER, (avail - indent).max(1.0));
                Vec2::new(galley.size().x.ceil() + indent, galley.size().y.ceil())
            };
            if width.is_some() {
                size.x = avail;
            }
            size
        }
        PluginUiNode::Icon { size, .. } => Vec2::splat(icon_size(*size)),
        PluginUiNode::Spinner { size, .. } => Vec2::splat(spinner_size(*size)),
        PluginUiNode::Input {
            multiline, style, ..
        } => {
            let framed = *multiline || style.as_ref().is_some_and(PluginStyle::has_box);
            let height = if framed {
                ui_row(CONTROL_HEIGHT)
            } else {
                line_height(ui, &ui_font(Weight::Regular, 13.0))
            };
            Vec2::new(avail, height)
        }
        PluginUiNode::Button { label, .. } => {
            let text = text_size(ui, label, ui_font(Weight::Medium, 13.0));
            Vec2::new((text.x + 24.0).ceil(), ui_row(CONTROL_HEIGHT))
        }
        PluginUiNode::Badge { text, .. } => {
            let text = text_size(ui, text, ui_font(Weight::Medium, 11.0));
            Vec2::new((text.x + 12.0).ceil(), ui_row(18.0))
        }
        PluginUiNode::Switch { .. } => Vec2::new(34.0, ui_row(22.0)),
        PluginUiNode::Select {
            value,
            display,
            icon,
            options,
            ..
        } => {
            let shown = select_display_text(value, display.as_deref(), options);
            let text = text_size(ui, shown, ui_font(Weight::Regular, 13.0));
            let icon_w = if icon.as_deref().and_then(resolve_icon).is_some() {
                20.0
            } else {
                0.0
            };
            // As `select` draws it, or the pill for one without options.
            let around = if options.is_empty() { 20.0 } else { 32.0 };
            Vec2::new(
                (text.x + icon_w + around).min(avail).ceil(),
                ui_row(CONTROL_HEIGHT),
            )
        }
        PluginUiNode::Pill { icon, label, .. } => {
            let text = text_size(ui, label, ui_font(Weight::Medium, 12.0));
            let icon_w = if icon.as_deref().and_then(resolve_icon).is_some() {
                if label.is_empty() { 14.0 } else { 20.0 }
            } else {
                0.0
            };
            Vec2::new(
                (text.x + icon_w + 20.0).min(avail).ceil(),
                ui_row(CONTROL_HEIGHT),
            )
        }
        PluginUiNode::Divider => Vec2::new(avail, 1.0),
    };
    Vec2::new(size.x + left + right, (size.y + margins).ceil())
}

fn select_display_text<'a>(
    value: &'a str,
    display: Option<&'a str>,
    options: &'a [PluginSelectOption],
) -> &'a str {
    // Combobox value objects pass a custom display label (e.g. "work · 50%") distinct from the id.
    if let Some(text) = display
        && !text.is_empty()
        && text != value
    {
        return text;
    }
    if let Some(opt) = options.iter().find(|o| o.value == value)
        && !opt.label.is_empty()
    {
        return opt.label.as_str();
    }
    if let Some(text) = display
        && !text.is_empty()
    {
        return text;
    }
    if value.starts_with("[object ") {
        ""
    } else {
        value
    }
}

fn icon_size(asked: Option<f32>) -> f32 {
    asked.unwrap_or(16.0).clamp(12.0, 22.0)
}

fn spinner_size(asked: Option<f32>) -> f32 {
    asked.unwrap_or(16.0).clamp(10.0, 36.0)
}

fn line_height(ui: &Ui, font: &FontId) -> f32 {
    ui.fonts_mut(|f| f.row_height(font)).ceil()
}

/// The height of a line of text. A plugin sets it much taller than the text beside something of
/// that height, such as the number of a step; other lines keep the app's.
fn text_line_height(ui: &Ui, style: Option<&PluginStyle>, font: &FontId) -> f32 {
    let own = line_height(ui, font);
    let asked = style.and_then(|s| s.line_height.filter(|asked| *asked >= 1.5 * s.font_size.unwrap_or(14.0)));
    asked.map_or(own, |asked| asked.clamp(own, 2.0 * CONTROL_HEIGHT))
}

fn is_row(style: Option<&PluginStyle>) -> bool {
    style.and_then(|s| s.flex_direction.as_deref()) == Some("row")
}

/// Whether a pressable is a button that fills its share of a row, such as one of several choices.
fn is_wide_button(children: &[PluginUiNode], style: Option<&PluginStyle>) -> bool {
    matches!(children, [PluginUiNode::Text { .. }])
        && style.is_some_and(|s| s.is_flex() && s.has_box() && s.align_items.as_deref() == Some("center"))
}

/// Whether a pressable is a whole row of a list or card, and not a button in one.
fn is_row_button(p: &Palette, children: &[PluginUiNode], style: Option<&PluginStyle>) -> bool {
    if is_wide_button(children, style) {
        return false;
    }
    let fill = css(style.and_then(|s| s.background_color.as_deref()));
    let transparent_or_page = fill.is_none_or(|c| c.a() == 0 || c == p.surface0);
    let grows = style.is_some_and(PluginStyle::is_flex)
        || is_row(style) && children.iter().any(|c| c.flex_weight() > 0.0);
    let flex_row = grows && transparent_or_page;
    // Such as a choice with a line under its title, or a row of a table.
    let boxed_row = is_row(style) && children.iter().any(|c| c.is_stack() && c.flex_weight() > 0.0)
        || children.iter().any(PluginUiNode::fills_width);
    let bleed_nav_row = style.is_some_and(|s| {
        s.margin_left.is_some_and(|m| m < 0.0) && s.margin_right.is_some_and(|m| m < 0.0)
    }) && transparent_or_page;
    flex_row || boxed_row || bleed_nav_row
}

/// A stack without a style is a fragment, whose children belong to the stack around it.
fn stack_gap(style: Option<&PluginStyle>, fragment_gap: f32) -> f32 {
    style.map_or(fragment_gap, |s| s.row_gap.or(s.gap).unwrap_or(0.0))
}

fn row_gap(style: Option<&PluginStyle>) -> f32 {
    style
        .and_then(|s| s.column_gap.or(s.gap))
        .unwrap_or(0.0)
}

/// The size of a stack or row with its padding and border.
fn stack_size(
    ui: &Ui,
    p: &Palette,
    children: &[PluginUiNode],
    style: Option<&PluginStyle>,
    gap: f32,
    row: bool,
    avail: f32,
) -> Vec2 {
    let edges = box_edges(style);
    let width = style.and_then(|s| {
        s.width
            .or(s.width_percent.map(|pct| avail * pct.clamp(0.0, 100.0) / 100.0))
    });
    let inner = (width.unwrap_or(avail) - edges.x).max(1.0);
    let flow: Vec<&PluginUiNode> = children
        .iter()
        .filter(|c| !c.is_hidden() && !c.is_absolute())
        .collect();
    let gaps = gap * flow.len().saturating_sub(1) as f32;
    let mut content = Vec2::ZERO;
    if row {
        let widths = row_widths_slice(ui, p, &flow, gap, inner);
        let vgap = style
            .and_then(|s| s.row_gap.or(s.gap))
            .unwrap_or(gap);
        let mut line = Vec2::ZERO;
        for (child, w) in flow.iter().zip(widths) {
            let height = node_size(ui, p, child, w, 0.0).y;
            if line.x > 0.0 && line.x + gap + w > inner + 0.5 {
                content.y += line.y + vgap;
                line = Vec2::ZERO;
            }
            line.x += if line.x > 0.0 { gap + w } else { w };
            line.y = line.y.max(height);
            content.x = content.x.max(line.x);
        }
        content.y += line.y;
    } else {
        content.y = gaps;
        for child in &flow {
            let size = node_size(ui, p, child, inner, gap);
            content.x = content.x.max(size.x);
            content.y += size.y;
        }
        // Negative margin pulls next sibling up without shrinking parent stack.
        let last = flow.last().and_then(|c| c.style()?.margin_bottom).unwrap_or(0.0);
        content.y -= last.min(0.0);
    }
    let mut size = content + edges;
    if let Some(width) = width {
        size.x = width;
    }
    if let Some(s) = style {
        if let Some(h) = s.height {
            size.y = size.y.max(h);
        }
        size.y = size.y.max(asked_height(s, children));
    }
    size
}

/// The widths of the children of a row: their own, and for the flexible ones a share of the rest.
fn row_widths(ui: &Ui, p: &Palette, children: &[PluginUiNode], gap: f32, avail: f32) -> Vec<f32> {
    let refs: Vec<&PluginUiNode> = children.iter().collect();
    row_widths_slice(ui, p, &refs, gap, avail)
}

fn row_widths_slice(
    ui: &Ui,
    p: &Palette,
    children: &[&PluginUiNode],
    gap: f32,
    avail: f32,
) -> Vec<f32> {
    const SMALLEST: f32 = 60.0;
    let flex: f32 = children.iter().map(|c| c.flex_weight()).sum();
    let mut widths: Vec<f32> = children
        .iter()
        .map(|c| {
            if c.flex_weight() > 0.0 {
                0.0
            } else {
                let width = node_size(ui, p, c, avail, 0.0).x;
                match c.style() {
                    // Cards of a third of the page would not fit on their line if they were rounded.
                    Some(s) if s.width.is_some() => width,
                    // Nor would two halves of an odd width.
                    Some(s) if s.width_percent.is_some() => width.floor(),
                    _ => width.ceil(),
                }
            }
        })
        .collect();
    let gaps = gap * children.len().saturating_sub(1) as f32;
    let rest = (avail - widths.iter().sum::<f32>() - gaps).max(0.0);
    for (child, width) in children.iter().zip(&mut widths) {
        let weight = child.flex_weight();
        if weight > 0.0 {
            let share = (rest * weight / flex).min(avail).floor();
            *width = if rest >= SMALLEST {
                share.max(SMALLEST.min(rest))
            } else {
                share
            };
        }
    }
    widths
}

/// The width of a button's content, each part of which gets at most `avail`.
fn row_content_width(ui: &Ui, p: &Palette, children: &[PluginUiNode], gap: f32, avail: f32) -> f32 {
    children
        .iter()
        .map(|c| node_size(ui, p, c, avail, 0.0).x)
        .sum::<f32>()
        + gap * children.len().saturating_sub(1) as f32
}

/// Renders a declarative `PluginUiNode` tree with the app's own controls.
pub fn render_plugin_ui_tree(
    ui: &mut Ui,
    p: &Palette,
    node: &PluginUiNode,
) -> Option<PluginUiEvent> {
    let mut event = None;
    SIZES.set(Some(HashMap::new()));
    ui.scope(|ui| {
        // The smallest height of an egui row, which would set small texts apart.
        ui.spacing_mut().interact_size.y = 0.0;
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        event = render_node(ui, p, node, 0.0, Vec2::ZERO);
    });
    if let Some(dialog) = node.open_dialog() {
        event = show_dialog(ui.ctx(), p, dialog).or(event);
    }
    SIZES.set(None);
    event
}

fn dialog_seen_id() -> egui::Id {
    egui::Id::unique("aot_dialog_seen")
}

/// Whether a plugin dialog captures the window’s keys.
pub fn is_dialog_open(ctx: &egui::Context) -> bool {
    let now = ctx.cumulative_pass_nr();
    ctx.data(|d| d.get_temp::<u64>(dialog_seen_id())).is_some_and(|seen| seen + 1 >= now)
}

/// Shows a modal until the plugin handles the close action.
fn show_dialog(ctx: &egui::Context, p: &Palette, dialog: &PluginUiNode) -> Option<PluginUiEvent> {
    const WIDTH: f32 = 520.0;
    const PAD: f32 = 20.0;
    const EDGE: f32 = 16.0;
    const GAP: f32 = 16.0;
    // Keep scrollbar inside padding, clear of fields.
    const BAR: f32 = 14.0;
    let PluginUiNode::Dialog { title, close_id, children } = dialog else {
        return None;
    };
    let now = ctx.cumulative_pass_nr();
    ctx.data_mut(|d| d.insert_temp(dialog_seen_id(), now));
    // The first click or Escape closes only the open menu of a dialog.
    let menu = egui::Popup::is_any_open(ctx);
    let escape = !menu && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
    let panel = egui::Id::unique(("aot_dialog", title));
    let mut close = dialog_backdrop(ctx, p, panel) && !menu || escape;
    let mut event = None;
    let screen = ctx.viewport_rect();
    let width = (screen.width() - 2.0 * EDGE).min(WIDTH).floor() - 2.0 * PAD;
    let height = (screen.height() - 2.0 * (EDGE + PAD) - CONTROL_HEIGHT - GAP).max(120.0);
    egui::Area::new(panel)
        .order(egui::Order::Foreground)
        .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(p.surface1)
                .stroke(Stroke::new(1.0, p.surface1.blend(p.border_accent)))
                .corner_radius(CornerRadius::same(12))
                .shadow(ui.visuals().window_shadow)
                .inner_margin(Margin { right: (PAD - BAR) as i8, ..Margin::same(PAD as i8) })
                .show(ui, |ui| {
                    ui.set_width(width + BAR);
                    ui.spacing_mut().interact_size.y = 0.0;
                    ui.spacing_mut().item_spacing = Vec2::ZERO;
                    let size = Vec2::new(width, CONTROL_HEIGHT);
                    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
                    let font = ui_font(Weight::SemiBold, 15.0);
                    let room = width - CONTROL_HEIGHT - GAP;
                    paint_truncated_text(ui.painter(), rect.left(), rect.center().y, room, title, font, p.foreground);
                    if !close_id.is_empty() {
                        // Align close icon with right edge of body.
                        let at = Rect::from_min_size(rect.right_top() - Vec2::new(22.0, 0.0), Vec2::splat(CONTROL_HEIGHT));
                        let mut corner = ui.new_child(UiBuilder::new().max_rect(at));
                        close |= IconButton::new(Icon::X, "Close").show(&mut corner, p).clicked();
                    }
                    ui.add_space(GAP);
                    // Without the least height it would stay as low as what it held before.
                    let scroll = egui::ScrollArea::vertical()
                        .auto_shrink([false, true])
                        .max_height(height)
                        .min_scrolled_height(height);
                    scroll.show(ui, |ui| {
                        ui.set_width(width);
                        render_stack(ui, p, children, None, GAP, 0.0, &mut event);
                    });
                });
        });
    event.or_else(|| close.then(|| press_event(close_id)).flatten())
}

/// Shows a node. A stack is at least `least` in size.
fn render_node(
    ui: &mut Ui,
    p: &Palette,
    node: &PluginUiNode,
    fragment_gap: f32,
    least: Vec2,
) -> Option<PluginUiEvent> {
    if node.is_hidden() || node.is_absolute() {
        return None;
    }
    if let Some((w, h)) = node.is_spacer() {
        ui.add_space(if ui.layout().is_horizontal() { w } else { h });
        return None;
    }

    let style = node.style();
    // The app fades what is disabled by itself.
    let disabled = matches!(
        node,
        PluginUiNode::Pressable { disabled: true, .. }
            | PluginUiNode::Input {
                editable: false,
                ..
            }
    );
    if let Some(opacity) = style.and_then(|s| s.opacity)
        && opacity < 1.0
        && !disabled
        && ui.is_enabled()
    {
        let mut event = None;
        ui.scope(|ui| {
            ui.multiply_opacity(opacity.max(0.0));
            // What is disabled in here is faded already.
            ui.visuals_mut().disabled_alpha = 1.0;
            event = render_opaque_node(ui, p, node, fragment_gap, least);
        });
        return event;
    }
    render_opaque_node(ui, p, node, fragment_gap, least)
}

fn render_opaque_node(
    ui: &mut Ui,
    p: &Palette,
    node: &PluginUiNode,
    fragment_gap: f32,
    least: Vec2,
) -> Option<PluginUiEvent> {
    let style = node.style();
    if let Some(space) = style.and_then(|s| s.margin_top)
        && space != 0.0
    {
        ui.add_space(space);
    }

    let mut event = None;
    match node {
        PluginUiNode::Dialog { .. } => {}
        PluginUiNode::Vstack { children, style } => {
            let style = style.as_ref();
            if children.is_empty() {
                paint_bar(ui, style);
            } else if let Some(input) = overlaid_search_input(children) {
                event = show_search_input(ui, p, input);
            } else {
                let gap = stack_gap(style, fragment_gap);
                let height = box_inner_height(style, children, least.y);
                let rect = in_box(ui, p, style, least.x, height, |ui| {
                    render_stack(ui, p, children, style, gap, height, &mut event);
                });
                show_absolute_children(ui, p, rect, children, &mut event);
            }
        }
        PluginUiNode::Hstack { children, style } => {
            let style = style.as_ref();
            if let Some(input) = search_input(children, style) {
                event = show_search_input(ui, p, input);
            } else {
                let height = box_inner_height(style, children, least.y);
                let rect = in_box(ui, p, style, least.x, height, |ui| {
                    render_row(ui, p, children, style, row_gap(style), height, &mut event);
                });
                show_absolute_children(ui, p, rect, children, &mut event);
            }
        }
        PluginUiNode::Pressable {
            children,
            style,
            tooltip,
            disabled,
            action_id,
        } => {
            ui.add_enabled_ui(!disabled, |ui| {
                event = render_pressable(ui, p, children, style.as_ref(), tooltip, action_id);
            });
        }
        PluginUiNode::Text {
            text,
            muted,
            bold,
            style,
            number_of_lines,
            selectable,
            runs,
        } => {
            let font = text_font(style.as_ref(), *bold);
            let color = text_color(p, style.as_ref(), *muted);
            let indent = style.as_ref().and_then(|s| s.margin_left).unwrap_or(0.0);
            let right_aligned =
                style.as_ref().and_then(|s| s.text_align.as_deref()) == Some("right");
            let avail = ui.available_width();
            let lh = text_line_height(ui, style.as_ref(), &font);
            if !runs.is_empty() && !right_aligned && !*selectable {
                let one_line = *number_of_lines == Some(1);
                show_text_runs(ui, runs, &font, color, indent, one_line);
            } else if *number_of_lines == Some(1) || right_aligned {
                let line = text.lines().next().unwrap_or_default();
                let width = style.as_ref().and_then(|s| s.width).unwrap_or_else(|| {
                    if right_aligned {
                        avail
                    } else {
                        (text_size(ui, line, font.clone()).x.ceil() + indent + 1.0).min(avail)
                    }
                });
                let (rect, _) =
                    ui.allocate_exact_size(Vec2::new(width.min(avail), lh), Sense::hover());
                if right_aligned {
                    let galley = cached_no_wrap_galley(ui.painter(), line, font, color);
                    let top = row_galley_top(ui.painter(), rect.center().y, &galley);
                    let left = (rect.right() - galley.size().x).round();
                    ui.painter().galley(Pos2::new(left, top), galley, color);
                } else {
                    paint_truncated_text(
                        ui.painter(),
                        rect.left() + indent,
                        rect.center().y,
                        rect.width() - indent,
                        line,
                        font,
                        color,
                    );
                }
            } else if !text.contains('\n')
                && !*selectable
                && text_size(ui, text, font.clone()).x.ceil() + indent <= avail + 2.0
            {
                let single_w = text_size(ui, text, font.clone()).x.ceil();
                let (rect, _) = ui.allocate_exact_size(
                    Vec2::new((single_w + indent).min(avail.max(single_w)), lh),
                    Sense::hover(),
                );
                let galley = cached_no_wrap_galley(ui.painter(), text, font, color);
                let top = row_galley_top(ui.painter(), rect.center().y, &galley);
                ui.painter().galley(Pos2::new((rect.left() + indent).round(), top), galley, color);
            } else {
                let width = tidy_width(ui, text, &font, (avail - indent).max(1.0));
                let galley = wrapped_galley(ui, text, font, color, width);
                let label = egui::Label::new(galley).selectable(*selectable);
                let resp = if indent > 0.0 {
                    egui::Frame::new()
                        .inner_margin(Margin {
                            left: indent.min(120.0) as i8,
                            ..Margin::ZERO
                        })
                        .show(ui, |ui| ui.add(label))
                        .response
                } else {
                    ui.add(label)
                };
                let rest = resp.rect.height().ceil().max(lh) - resp.rect.height();
                if rest > 0.001 && !ui.layout().is_horizontal() {
                    ui.add_space(rest);
                }
            }
        }
        PluginUiNode::Icon { name, size, color } => {
            let icon = resolve_icon(name).unwrap_or(Icon::Blocks);
            let size = icon_size(*size);
            let tint = css(color.as_deref()).unwrap_or(p.foreground_muted);
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
            paint_icon(ui, icon, rect.center(), size, tint);
        }
        PluginUiNode::Spinner { size, color } => {
            let size = spinner_size(*size);
            let tint = css(color.as_deref()).unwrap_or(p.foreground_muted);
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
            if ui.is_rect_visible(rect) {
                let time = ui.input(|i| i.time);
                paint_spinner(ui.painter(), rect.center(), size * 0.5 - 1.5, tint, time);
            }
        }
        PluginUiNode::Input {
            input_id,
            value,
            placeholder,
            multiline,
            editable,
            auto_focus,
            style,
        } => {
            let mut text = value.clone();
            let width = ui.available_width();
            let field = in_field_scope(ui, input_id, *editable, |ui| {
                if *auto_focus {
                    focus_when_new(ui, ui.make_persistent_id(FIELD_ID));
                }
                if *multiline {
                    growing_field(ui, p, FIELD_ID, &mut text, placeholder, width)
                } else if style.as_ref().is_some_and(PluginStyle::has_box) {
                    let style = FieldStyle {
                        mono: style.as_ref().is_some_and(|s| s.mono),
                        inset: field_inset(style.as_ref()),
                        ..Default::default()
                    };
                    text_field(ui, p, FIELD_ID, &mut text, placeholder, width, style)
                } else {
                    let font = ui_font(Weight::Regular, 13.0);
                    let size = Vec2::new(width, line_height(ui, &font));
                    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
                    let id = ui.make_persistent_id(FIELD_ID);
                    put_line_edit(ui, p, rect, id, &mut text, placeholder, font, false)
                }
            });
            let border = css(style.as_ref().and_then(|s| s.border_color.as_deref()));
            if border == Some(opaque(p, p.status_danger)) {
                let stroke = Stroke::new(1.0, p.status_danger);
                ui.painter().rect_stroke(field.response.rect, CONTROL_RADIUS, stroke, StrokeKind::Inside);
            }
            event = input_event(&field.inner, input_id, text);
        }
        PluginUiNode::Button {
            label,
            action_id,
            disabled,
            ..
        } => {
            ui.add_enabled_ui(!*disabled, |ui| {
                if TextButton::new(ButtonKind::Secondary, label)
                    .show(ui, p)
                    .clicked()
                {
                    event = press_event(action_id);
                }
            });
        }
        PluginUiNode::Badge {
            text,
            action_id,
            style,
        } => {
            let tone = badge_tone(p, style.as_ref());
            let resp = badge(ui, p, tone, text);
            if !action_id.is_empty() {
                let click_resp = resp
                    .interact(Sense::click())
                    .on_hover_cursor(CursorIcon::PointingHand);
                let hot = click_resp.hovered() || click_resp.has_focus();
                let glow = crate::motion::hover(click_resp.id, hot);
                if glow > 0.0 {
                    ui.painter().rect_filled(
                        click_resp.rect,
                        CornerRadius::same(4),
                        hover_fill(p).gamma_multiply(glow),
                    );
                }
                if click_resp.has_focus() {
                    ui.painter().rect_stroke(
                        click_resp.rect,
                        CornerRadius::same(4),
                        Stroke::new(1.5, p.border_focus),
                        StrokeKind::Inside,
                    );
                }
                if click_resp.clicked() {
                    event = press_event(action_id);
                }
            }
        }
        PluginUiNode::Switch {
            value,
            label,
            action_id,
            disabled,
        } => {
            ui.add_enabled_ui(!*disabled, |ui| {
                let mut on = *value;
                if toggle_switch(ui, p, &mut on, label) {
                    event = press_event(action_id);
                }
            });
        }
        PluginUiNode::Select {
            id,
            label,
            value,
            display,
            icon,
            options,
            disabled,
        } => {
            let current_label = select_display_text(value, display.as_deref(), options);
            let resolved_icon = icon.as_deref().and_then(resolve_icon);
            if options.is_empty() {
                if !current_label.is_empty() || resolved_icon.is_some() {
                    paint_composer_pill(
                        ui,
                        p,
                        resolved_icon,
                        current_label,
                        label,
                        "",
                        *disabled,
                    );
                }
            } else {
                let mut picked_action: Option<String> = None;
                ui.add_enabled_ui(!*disabled, |ui| {
                    let style = SelectStyle {
                        icon: resolved_icon,
                        tooltip: label,
                        max_text_width: 180.0,
                        menu_width: 220.0,
                        ..Default::default()
                    };
                    select(
                        ui,
                        p,
                        ("aot_select", id.as_str(), label.as_str()),
                        current_label,
                        style,
                        |ui| {
                            for opt in options {
                                let row = MenuRow {
                                    label: &opt.label,
                                    detail: &opt.detail,
                                    selected: opt.value == *value,
                                    ..Default::default()
                                };
                                if menu_row(ui, p, row).clicked() && opt.value != *value {
                                    picked_action = Some(opt.action_id.clone());
                                }
                            }
                        },
                    );
                });
                if let Some(aid) = picked_action {
                    event = press_event(&aid);
                }
            }
        }
        PluginUiNode::Pill {
            icon,
            label,
            tooltip: tip,
            action_id,
            disabled,
            ..
        } => {
            let resolved_icon = icon.as_deref().and_then(resolve_icon);
            event = paint_composer_pill(ui, p, resolved_icon, label, tip, action_id, *disabled).1;
        }
        PluginUiNode::Divider => {
            hairline(ui, p);
        }
    }

    if let Some(space) = style.and_then(|s| s.margin_bottom)
        && space != 0.0
    {
        ui.add_space(space);
    }
    event
}

fn press_event(action_id: &str) -> Option<PluginUiEvent> {
    (!action_id.is_empty()).then(|| PluginUiEvent::Press(action_id.to_owned()))
}

/// Renders composer strip item and its popover.
pub fn show_composer_item(ui: &mut Ui, p: &Palette, item: &AotPluginScreen) -> Option<PluginUiEvent> {
    let (rect, event) = if let PluginUiNode::Pill {
        icon,
        label,
        tooltip: tip,
        action_id,
        disabled,
        ..
    } = &item.tree
    {
        let icon = icon.as_deref().and_then(resolve_icon);
        paint_composer_pill(ui, p, icon, label, tip, action_id, *disabled)
    } else {
        let height = ui_row(CONTROL_HEIGHT);
        let row = egui::Layout::left_to_right(egui::Align::Center);
        let shown = ui.allocate_ui_with_layout(Vec2::new(0.0, height), row, |ui| {
            ui.set_min_height(height);
            render_plugin_ui_tree(ui, p, &item.tree)
        });
        (shown.response.rect, shown.inner)
    };
    // Avoid reopening popover on the pill click that closed it.
    show_popover(ui, p, rect, item).or(event)
}

/// Shows a button at the foot of the sidebar, with the popover it opened.
pub fn show_footer_icon(
    ui: &Ui,
    p: &Palette,
    item: &AotPluginScreen,
    center: Pos2,
    id: egui::Id,
) -> Option<PluginUiEvent> {
    let PluginUiNode::Pill { icon, tooltip, action_id, active, badge, tone, .. } = &item.tree else {
        return None;
    };
    let icon = icon.as_deref().and_then(resolve_icon).unwrap_or(Icon::Blocks);
    let tip = if tooltip.is_empty() { &item.title } else { tooltip };
    let warns = *active && tone == "warning";
    let resp = IconButton::new(icon, tip)
        .small()
        .active(*active)
        .warning(warns)
        .pulse(warns)
        .show_at(ui, p, center, id);
    if !badge.is_empty() {
        paint_footer_badge(ui, p, resp.rect, badge, tone);
    }
    // The click on the button that closes its popover would open another one.
    show_popover(ui, p, resp.rect, item).or_else(|| resp.clicked().then(|| press_event(action_id)).flatten())
}

/// Paints a short text over the upper right corner of a button.
fn paint_footer_badge(ui: &Ui, p: &Palette, button: Rect, text: &str, tone: &str) {
    const MAX_TEXT: f32 = 26.0;
    let (fill, color) = match tone {
        "warning" => (p.status_warning, p.surface0),
        "danger" => (p.status_danger, p.surface0),
        "default" => (p.surface2, p.foreground),
        _ => (p.accent, p.accent_foreground),
    };
    let galley = truncated_galley(ui.painter(), text, ui_font(Weight::SemiBold, 8.0), color, MAX_TEXT);
    let size = Vec2::new((galley.size().x + 5.0).ceil().max(11.0), 11.0);
    let corner = button.right_top() + Vec2::new(4.0, -5.0);
    let rect = Rect::from_min_size(Pos2::new(corner.x - size.x, corner.y), size);
    ui.painter().rect_filled(rect, CornerRadius::same(5), opaque(p, fill));
    let at = Pos2::new(rect.center().x - galley.size().x * 0.5, row_galley_top(ui.painter(), rect.center().y, &galley));
    ui.painter().galley(at, galley, color);
}

/// The width at which a wrapped text does not end in a line of a single short word, or `width`.
fn tidy_width(ui: &Ui, text: &str, font: &FontId, width: f32) -> f32 {
    let lines = |width: f32| {
        let galley = wrapped_galley(ui, text, font.clone(), Color32::PLACEHOLDER, width);
        (galley.rows.len(), galley.rows.last().map_or(0.0, |row| row.size.x))
    };
    let short = width * 0.12;
    let (count, last) = lines(width);
    if count < 2 || last >= short {
        return width;
    }
    let narrower = [0.96, 0.92, 0.88, 0.84].map(|part| (width * part).floor());
    let fits = |width: &f32| {
        let (rows, last) = lines(*width);
        rows == count && last >= short
    };
    narrower.into_iter().find(fits).unwrap_or(width)
}

/// Shows a text in the colours of its parts, wrapped or cut off at the available width.
fn show_text_runs(ui: &mut Ui, runs: &[TextRun], font: &FontId, color: Color32, indent: f32, one_line: bool) {
    let mut job = egui::text::LayoutJob::default();
    for run in runs {
        let color = css(run.color.as_deref()).unwrap_or(color);
        let mut format = egui::TextFormat::simple(font.clone(), color);
        format.line_height = (!one_line).then(|| crate::markdown::line_height(font.size, 1.4));
        job.append(&run.text, 0.0, format);
    }
    let avail = ui.available_width();
    // A text that was measured to fit is not wrapped over a fraction of a pixel.
    job.wrap.max_width = (avail - indent).max(1.0) + 1.0;
    if one_line {
        job.wrap.max_rows = 1;
        job.wrap.break_anywhere = true;
    }
    let galley = ui.painter().layout_job(job);
    let height = if galley.rows.len() == 1 { line_height(ui, font) } else { galley.size().y.ceil() };
    let width = (galley.size().x.ceil() + indent).min(avail);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    let top = if galley.rows.len() == 1 { row_galley_top(ui.painter(), rect.center().y, &galley) } else { rect.top() };
    ui.painter().galley(Pos2::new((rect.left() + indent).round(), top), galley, color);
}

/// Shows the popover of an item above `anchor`. It stays until the plugin has run its close action.
fn show_popover(ui: &Ui, p: &Palette, anchor: Rect, item: &AotPluginScreen) -> Option<PluginUiEvent> {
    const WIDTH: f32 = 320.0;
    const GAP: f32 = 6.0;
    let content = item.popover.as_ref()?;
    let id = egui::Id::unique(("aot_popover", &item.id));
    let room = anchor.top() - ui.ctx().viewport_rect().top() - 4.0 * GAP;
    let mut open = true;
    let mut event = None;
    egui::Popup::new(id, ui.ctx().clone(), anchor, ui.layer_id())
        .kind(egui::PopupKind::Menu)
        .align(egui::RectAlign::TOP_START)
        .gap(GAP)
        .open_bool(&mut open)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            ui.set_width(WIDTH.min(ui.ctx().viewport_rect().width() - 4.0 * GAP));
            egui::ScrollArea::vertical()
                .max_height(room.max(120.0))
                .min_scrolled_height(room.max(120.0))
                .show(ui, |ui| event = render_plugin_ui_tree(ui, p, content));
        });
    event.or_else(|| if open { None } else { press_event(&item.close_id) })
}

/// Paints a 28 px pill matching `subagents::pill` in the composer status row.
fn paint_composer_pill(
    ui: &mut Ui,
    p: &Palette,
    icon: Option<Icon>,
    label: &str,
    tip: &str,
    action_id: &str,
    disabled: bool,
) -> (Rect, Option<PluginUiEvent>) {
    const PAD: f32 = 10.0;
    const GAP: f32 = 6.0;
    const MAX_TITLE: f32 = 240.0;
    let font = ui_font(Weight::Regular, 12.0);
    let galley = (!label.is_empty())
        .then(|| truncated_galley(ui.painter(), label, font, Color32::PLACEHOLDER, MAX_TITLE));
    let icon_w = if icon.is_some() { 14.0 } else { 0.0 };
    let text_w = galley.as_ref().map_or(0.0, |g| g.size().x);
    let gap = if icon.is_some() && galley.is_some() { GAP } else { 0.0 };
    let width = (2.0 * PAD + icon_w + gap + text_w).ceil();
    let height = ui_row(CONTROL_HEIGHT);
    let sense = if action_id.is_empty() || disabled {
        Sense::hover()
    } else {
        Sense::click()
    };
    let (rect, mut resp) = ui.allocate_exact_size(Vec2::new(width, height), sense);
    let interactive = !disabled && !action_id.is_empty();
    if interactive {
        resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    }
    let hot = interactive && (resp.hovered() || resp.has_focus());
    let glow = crate::motion::hover(resp.id, hot);
    let fill = p.surface1.blend(hover_fill(p).gamma_multiply(glow));
    let border_color = if resp.has_focus() {
        p.border_focus
    } else {
        p.border_accent
    };
    let stroke_w = if resp.has_focus() { 1.5 } else { 1.0 };
    let radius = CornerRadius::same((rect.height() * 0.5) as u8);
    let fg = if hot { p.foreground } else { p.foreground_muted };
    let paint_pill = || {
        ui.painter().rect(
            rect,
            radius,
            fill,
            Stroke::new(stroke_w, border_color),
            StrokeKind::Inside,
        );
        let cy = rect.center().y;
        let mut x = rect.left() + PAD;
        if let Some(ic) = icon {
            paint_icon(ui, ic, Pos2::new(x + 7.0, cy), 14.0, fg);
            x += 14.0 + gap;
        }
        if let Some(galley) = galley {
            let pos = Pos2::new(x, row_galley_top(ui.painter(), cy, &galley));
            ui.painter().galley_with_override_text_color(pos, galley, fg);
        }
    };
    if interactive {
        crate::motion::pressable(ui, &resp, paint_pill);
    } else {
        paint_pill();
    }
    let clicked = !disabled && resp.clicked();
    if !tip.is_empty() && tip != label {
        tooltip(resp, p, tip, None);
    }
    (rect, clicked.then(|| press_event(action_id)).flatten())
}

/// Focus on the first eligible frame. A new dialog is not topmost on its first frame, so egui clears focus
/// then.
fn focus_when_new(ui: &Ui, id: egui::Id) {
    if !ui.is_enabled() || !ui.memory(|m| m.allows_interaction(ui.layer_id())) {
        return;
    }
    let now = ui.ctx().cumulative_pass_nr();
    let key = id.with("shown");
    let before = ui.data_mut(|d| {
        let before = d.get_temp::<u64>(key);
        d.insert_temp(key, now);
        before
    });
    if before.is_none_or(|pass| pass + 1 < now) {
        ui.memory_mut(|m| m.request_focus(id));
    }
}

fn input_event(resp: &egui::Response, input_id: &str, value: String) -> Option<PluginUiEvent> {
    resp.changed().then(|| PluginUiEvent::InputChanged {
        id: input_id.to_owned(),
        value,
    })
}

fn show_search_input(ui: &mut Ui, p: &Palette, input: &PluginUiNode) -> Option<PluginUiEvent> {
    let PluginUiNode::Input {
        input_id,
        value,
        placeholder,
        editable,
        ..
    } = input
    else {
        return None;
    };
    let mut text = value.clone();
    let width = ui.available_width();
    let resp = in_field_scope(ui, input_id, *editable, |ui| {
        search_field(ui, p, FIELD_ID, &mut text, placeholder, width)
    });
    input_event(&resp.inner, input_id, text)
}

const FIELD_ID: &str = "aot_input";

/// Keep the field ID independent of its surroundings so focus survives changes such as typing that empties
/// a list.
fn in_field_scope<R>(
    ui: &mut Ui,
    input_id: &str,
    editable: bool,
    show: impl FnOnce(&mut Ui) -> R,
) -> egui::InnerResponse<R> {
    let scope = ui.layer_id().id.with((FIELD_ID, input_id));
    ui.scope_builder(UiBuilder::new().scope_id(scope), |ui| {
        if !editable {
            ui.disable();
        }
        show(ui)
    })
}

/// Maps explicit badge style colors to the closest semantic `Tone`.
fn badge_tone(p: &Palette, style: Option<&PluginStyle>) -> Tone {
    let Some(s) = style else {
        return Tone::Info;
    };
    let color = css(s.background_color.as_deref())
        .filter(|c| c.a() > 0)
        .or_else(|| css(s.color.as_deref()));
    let Some(c) = color else {
        return Tone::Info;
    };
    if c == opaque(p, p.status_danger) || c == p.status_danger {
        Tone::Danger
    } else if c == opaque(p, p.status_warning) || c == p.status_warning {
        Tone::Warning
    } else if c == opaque(p, p.status_success) || c == p.status_success {
        Tone::Success
    } else if [p.surface0, p.surface1, p.surface2, p.foreground_muted].contains(&c) {
        Tone::Neutral
    } else {
        Tone::Info
    }
}

/// Paints empty styled box (e.g., usage bar fill).
fn paint_bar(ui: &mut Ui, style: Option<&PluginStyle>) {
    let Some(s) = style else {
        return;
    };
    let avail = ui.available_width();
    let width = match s.width_percent {
        Some(pct) => (avail * pct.clamp(0.0, 100.0) / 100.0).round(),
        None => s.width.unwrap_or(avail),
    };
    let height = s.height.unwrap_or(6.0).max(1.0);
    let radius = s.border_radius.unwrap_or(0.0).clamp(0.0, height * 0.5).round() as u8;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width.max(0.0), height), Sense::hover());
    let fill = css(s.background_color.as_deref()).unwrap_or(Color32::TRANSPARENT);
    let drawn = if let Some(pct) = s.width_percent {
        crate::motion::settle(resp.id.with("bar"), u64::from(pct.to_bits()), rect)
    } else {
        rect
    };
    ui.painter()
        .rect_filled(drawn, CornerRadius::same(radius), fill);
}

/// Shows `position: "absolute"` children over `container_rect`.
fn show_absolute_children(
    ui: &mut Ui,
    p: &Palette,
    container_rect: Rect,
    children: &[PluginUiNode],
    event: &mut Option<PluginUiEvent>,
) {
    let shift = field_shift(children);
    // Stacks beside each other have the same scope, and would move each other's boxes.
    let motion_id = ui.next_auto_id();
    for (index, child) in children.iter().enumerate() {
        if child.is_hidden() || !child.is_absolute() {
            continue;
        }
        if child.is_only_boxes() {
            paint_absolute_box(ui, p, container_rect, child, motion_id.with(("abs", index)));
        } else if let Some(mut rect) = absolute_rect(ui, p, container_rect, child) {
            if child.style().is_some_and(|s| s.left.is_some() && s.right.is_none()) {
                rect = rect.translate(Vec2::new(shift, 0.0));
            }
            let area = UiBuilder::new()
                .id_salt(("aot_over", index))
                .max_rect(rect)
                .layout(Layout::top_down(Align::Center));
            let shown = render_opaque_node(&mut ui.new_child(area), p, child, 0.0, rect.size() * Vec2::Y);
            if shown.is_some() {
                *event = shown;
            }
        }
    }
}

/// Position an overlay in `parent`. Without an explicit width, use the content width or widest child
/// request.
fn absolute_rect(ui: &Ui, p: &Palette, parent: Rect, node: &PluginUiNode) -> Option<Rect> {
    let s = node.style()?;
    let natural = match node {
        PluginUiNode::Vstack { children, .. } | PluginUiNode::Hstack { children, .. } => {
            let row = matches!(node, PluginUiNode::Hstack { .. });
            let gap = if row { row_gap(Some(s)) } else { stack_gap(Some(s), 0.0) };
            let mut size = stack_size(ui, p, children, Some(s), gap, row, parent.width());
            if !row {
                let asked = children.iter().filter_map(|c| c.style()?.width);
                size.x = asked.fold(size.x, f32::max);
            }
            size
        }
        _ => measure_node(ui, p, node, parent.width(), 0.0),
    };
    let sides = |start: Option<f32>, end: Option<f32>| Some((start?, end?));
    let (x, width) = match sides(s.left, s.right) {
        Some((left, right)) => (parent.left() + left, parent.width() - left - right),
        None => {
            let width = s.width.unwrap_or(natural.x).min(parent.width());
            let x = match (s.left, s.right) {
                (None, Some(right)) => parent.right() - right - width,
                (left, _) => parent.left() + left.unwrap_or(0.0),
            };
            (x, width)
        }
    };
    let (y, height) = match sides(s.top, s.bottom) {
        Some((top, bottom)) => (parent.top() + top, parent.height() - top - bottom),
        None => {
            let height = s.height.unwrap_or(natural.y);
            let y = match (s.top, s.bottom) {
                (None, Some(bottom)) => parent.bottom() - bottom - height,
                (top, _) => parent.top() + top.unwrap_or(0.0),
            };
            (y, height)
        }
    };
    let size = Vec2::new(width.max(0.0).ceil(), height.max(0.0).round());
    Some(Rect::from_min_size(Pos2::new(x.round(), y.round()), size))
}

fn paint_absolute_box(
    ui: &mut Ui,
    p: &Palette,
    parent: Rect,
    node: &PluginUiNode,
    motion_id: egui::Id,
) {
    let Some(s) = node.style() else {
        return;
    };
    let margin_left = s.margin_left.unwrap_or(0.0);
    let margin_top = s.margin_top.unwrap_or(0.0);
    let width = if let Some(w) = s.width {
        w
    } else if let Some(pct) = s.width_percent {
        (parent.width() * pct.clamp(0.0, 100.0) / 100.0).round()
    } else if s.left.is_some() && s.right.is_some() {
        (parent.width() - s.left.unwrap_or(0.0) - s.right.unwrap_or(0.0)).max(0.0)
    } else {
        parent.width()
    };
    let height = if let Some(h) = s.height {
        h
    } else if s.top.is_some() && s.bottom.is_some() {
        (parent.height() - s.top.unwrap_or(0.0) - s.bottom.unwrap_or(0.0)).max(0.0)
    } else {
        parent.height()
    };
    let x = if let Some(pct) = s.left_percent {
        parent.left() + parent.width() * (pct.clamp(0.0, 100.0) / 100.0) + margin_left
    } else if let Some(l) = s.left {
        parent.left() + l + margin_left
    } else if let Some(r) = s.right {
        parent.right() - r - width + margin_left
    } else {
        parent.left() + margin_left
    };
    let y = if let Some(t) = s.top {
        parent.top() + t + margin_top
    } else if let Some(b) = s.bottom {
        parent.bottom() - b - height + margin_top
    } else {
        parent.top() + margin_top
    };
    let rect = Rect::from_min_size(
        Pos2::new(x.round(), y.round()),
        Vec2::new(width.max(0.0).round(), height.max(0.0).round()),
    );
    let drawn = if s.width_percent.is_some() || s.left_percent.is_some() {
        let key = (u64::from(s.width_percent.unwrap_or(-1.0).to_bits()) << 32)
            | u64::from(s.left_percent.unwrap_or(-1.0).to_bits());
        crate::motion::settle(motion_id, key, rect)
    } else {
        rect
    };
    let opacity = s.opacity.unwrap_or(1.0).clamp(0.0, 1.0);
    let fill = css(s.background_color.as_deref())
        .map(|c| c.gamma_multiply(opacity))
        .unwrap_or(Color32::TRANSPARENT);
    let border_w = box_stroke_width(s);
    let stroke = if border_w > 0.0 {
        let color = css(s.border_color.as_deref())
            .unwrap_or(p.border)
            .gamma_multiply(opacity);
        Stroke::new(border_w, color)
    } else {
        Stroke::NONE
    };
    if fill.a() > 0 || border_w > 0.0 {
        let radius = s.corners(drawn.width().min(drawn.height()) * 0.5);
        ui.painter()
            .rect(drawn, radius, fill, stroke, StrokeKind::Inside);
    }
    if let PluginUiNode::Vstack { children, .. } | PluginUiNode::Hstack { children, .. } = node {
        for (idx, child) in children
            .iter()
            .enumerate()
            .filter(|(_, c)| !c.is_hidden() && c.is_absolute())
        {
            paint_absolute_box(ui, p, drawn, child, motion_id.with(idx));
        }
    }
}

/// Shows the content of a stack in its background, border and padding, returning its outer rect.
/// `height` is the least height of the content.
fn in_box(
    ui: &mut Ui,
    p: &Palette,
    style: Option<&PluginStyle>,
    least_width: f32,
    height: f32,
    content: impl FnOnce(&mut Ui),
) -> Rect {
    let Some(s) = style else {
        return ui.scope(content).response.rect;
    };
    let avail = ui.available_width();
    let width = s
        .width
        .or(s.width_percent.map(|pct| avail * pct.clamp(0.0, 100.0) / 100.0));
    if !s.has_box() && !s.has_padding() && width.is_none() && height == 0.0 {
        return ui.scope(content).response.rect;
    }
    let border = box_stroke_width(s);
    let stroke = if border > 0.0 {
        Stroke::new(border, css(s.border_color.as_deref()).unwrap_or(p.border))
    } else {
        Stroke::NONE
    };
    let edges = box_edges(style);
    let inner_max_w = (width.unwrap_or(avail).min(avail) - edges.x).max(1.0).floor();
    let rect = egui::Frame::new()
        .fill(css(s.background_color.as_deref()).unwrap_or(Color32::TRANSPARENT))
        .stroke(stroke)
        .corner_radius(s.corners(24.0))
        .inner_margin(s.margin_box())
        .show(ui, |ui| {
            ui.set_max_width(inner_max_w);
            if width.is_some() {
                ui.set_width(inner_max_w);
            } else if least_width > 0.0 {
                ui.set_width((least_width - edges.x).clamp(1.0, inner_max_w).floor());
            }
            ui.set_min_height(height.ceil());
            if s.overflow_hidden {
                let clip_w = width
                    .map(|_| inner_max_w)
                    .or((least_width > 0.0).then(|| (least_width - edges.x).clamp(1.0, inner_max_w)))
                    .unwrap_or(inner_max_w);
                let origin = ui.cursor().min;
                // Auto-height boxes grow with content without bottom clipping.
                let bottom = s.height.map_or(f32::INFINITY, |_| origin.y + height.ceil());
                let inner_clip =
                    Rect::from_min_max(origin, Pos2::new(origin.x + clip_w, bottom));
                ui.set_clip_rect(ui.clip_rect().intersect(inner_clip));
            }
            content(ui);
        })
        .response
        .rect;
    if s.border_top_width.unwrap_or(0.0) > 0.0 {
        let color = css(s.border_top_color.as_deref().or(s.border_color.as_deref()))
            .unwrap_or(p.border);
        ui.painter().hline(
            rect.x_range(),
            rect.top() + 0.5,
            Stroke::new(s.border_top_width.unwrap_or(1.0).clamp(1.0, 4.0), color),
        );
    }
    if s.border_bottom_width.unwrap_or(0.0) > 0.0 {
        let color = css(s
            .border_bottom_color
            .as_deref()
            .or(s.border_color.as_deref()))
            .unwrap_or(p.border);
        ui.painter().hline(
            rect.x_range(),
            rect.bottom() - 0.5,
            Stroke::new(s.border_bottom_width.unwrap_or(1.0).clamp(1.0, 4.0), color),
        );
    }
    if s.border_left_width.unwrap_or(0.0) > 0.0 {
        let w = s.border_left_width.unwrap_or(1.0).clamp(1.0, 4.0);
        let color = css(s.border_left_color.as_deref().or(s.border_color.as_deref()))
            .unwrap_or(p.border);
        ui.painter().vline(rect.left() + w * 0.5, rect.y_range(), Stroke::new(w, color));
    }
    if s.border_right_width.unwrap_or(0.0) > 0.0 {
        let w = s.border_right_width.unwrap_or(1.0).clamp(1.0, 4.0);
        let color = css(s
            .border_right_color
            .as_deref()
            .or(s.border_color.as_deref()))
            .unwrap_or(p.border);
        ui.painter().vline(rect.right() - w * 0.5, rect.y_range(), Stroke::new(w, color));
    }
    rect
}

fn render_stack(
    ui: &mut Ui,
    p: &Palette,
    children: &[PluginUiNode],
    style: Option<&PluginStyle>,
    gap: f32,
    min_h: f32,
    event: &mut Option<PluginUiEvent>,
) {
    let flow: Vec<&PluginUiNode> = children
        .iter()
        .filter(|c| !c.is_hidden() && !c.is_absolute())
        .collect();
    let align = match style.and_then(|s| s.align_items.as_deref()) {
        Some("center") => Align::Center,
        Some("flex-end") => Align::Max,
        _ => Align::Min,
    };
    let stretch = style.and_then(|s| s.align_items.as_deref()).is_none_or(|a| a == "stretch");
    let width = ui.available_width();
    let content: f32 = flow
        .iter()
        .map(|c| node_size(ui, p, c, width, gap).y)
        .sum::<f32>()
        + gap * flow.len().saturating_sub(1) as f32;
    if flow.is_empty() && min_h > 0.0 {
        ui.allocate_exact_size(Vec2::new(width, min_h), Sense::hover());
        return;
    }
    // A box taller than its content, such as an avatar with a letter or card with a pinned footer.
    let slack = (min_h - content).max(0.0);
    let growth: f32 = flow.iter().map(|c| c.growth()).sum();
    let free = if growth > 0.0 { 0.0 } else { slack };
    let push_bottom = flow
        .iter()
        .position(|c| c.style().is_some_and(|s| s.margin_top_auto))
        .filter(|_| free > 0.0);
    ui.with_layout(Layout::top_down(align), |ui| {
        if push_bottom.is_none()
            && style.and_then(|s| s.justify_content.as_deref()) == Some("center")
        {
            ui.add_space((free * 0.5).round());
        }
        for (index, child) in flow.iter().enumerate() {
            if index > 0 {
                ui.add_space(gap.round());
            }
            if push_bottom == Some(index) {
                ui.add_space(free.round());
            }
            let share = if slack > 0.0 && growth > 0.0 {
                (slack * child.growth() / growth).floor()
            } else {
                0.0
            };
            let least_height = if share > 0.0 && child.is_stack() {
                node_size(ui, p, child, width, gap).y + share
            } else {
                0.0
            };
            let (left, right) = child.side_margins();
            let least = Vec2::new(
                if stretch { child.stretched(width - left - right) } else { 0.0 },
                least_height,
            );
            let shown = match child.side_margins() {
                (0.0, 0.0) => render_node(ui, p, child, gap, least),
                (left, right) => {
                    let mut area = ui.available_rect_before_wrap();
                    area.min.x += left;
                    area.max.x -= right;
                    let mut inner = ui.new_child(
                        UiBuilder::new()
                            .id_salt(index)
                            .max_rect(area)
                            .layout(*ui.layout()),
                    );
                    let shown = render_node(&mut inner, p, child, gap, least);
                    ui.allocate_space(Vec2::new(width, inner.min_rect().height()));
                    shown
                }
            };
            if shown.is_some() {
                *event = shown;
            }
            if least_height == 0.0 && share > 0.0 {
                ui.add_space(share);
            }
        }
    });
}

/// Renders row child inside its margins (`size` includes margins).
fn render_row_item(
    ui: &mut Ui,
    p: &Palette,
    child: &PluginUiNode,
    size: Vec2,
    least_height: f32,
) -> Option<PluginUiEvent> {
    let (left, right) = child.side_margins();
    let share = if child.flex_weight() > 0.0 { size.x - left - right } else { 0.0 };
    let least = Vec2::new(child.stretched(share), least_height);
    if left < 0.0 || right < 0.0 {
        // What hangs over the edge must not widen the row.
        let (_, area) = ui.allocate_space(size);
        let width = size.x - left - right;
        let area = Rect::from_min_size(area.min + Vec2::new(left, 0.0), Vec2::new(width, size.y));
        let mut inner = ui.new_child(UiBuilder::new().max_rect(area).layout(*ui.layout()));
        return render_node(&mut inner, p, child, 0.0, least);
    }
    ui.add_space(left);
    let bounded = child.flex_weight() > 0.0
        || child.is_stack() && child.is_spacer().is_none()
        || child
            .style()
            .is_some_and(|s| s.width.is_some() || s.width_percent.is_some());
    let shown = if bounded {
        let size = Vec2::new((size.x - left - right).max(1.0), size.y);
        ui.allocate_ui_with_layout(size, Layout::top_down(Align::Min), |ui| {
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            ui.set_width(size.x);
            render_node(ui, p, child, 0.0, least)
        })
        .inner
    } else {
        render_node(ui, p, child, 0.0, least)
    };
    ui.add_space(right);
    shown
}

fn render_row(
    ui: &mut Ui,
    p: &Palette,
    children: &[PluginUiNode],
    style: Option<&PluginStyle>,
    gap: f32,
    min_h: f32,
    event: &mut Option<PluginUiEvent>,
) {
    let flow: Vec<&PluginUiNode> = children
        .iter()
        .filter(|c| !c.is_hidden() && !c.is_absolute())
        .collect();
    if flow.is_empty() {
        if min_h > 0.0 {
            ui.allocate_exact_size(Vec2::new(ui.available_width(), min_h), Sense::hover());
        }
        return;
    }
    let avail = ui.available_width();
    let widths = row_widths_slice(ui, p, &flow, gap, avail);
    let sizes: Vec<Vec2> = flow
        .iter()
        .zip(&widths)
        .map(|(c, w)| Vec2::new(*w, node_size(ui, p, c, *w, 0.0).y))
        .collect();
    let content = widths.iter().sum::<f32>() + gap * flow.len().saturating_sub(1) as f32;
    let free = avail - content;
    let explicit_wrap = style.and_then(|s| s.flex_wrap.as_deref()) == Some("wrap");
    let has_flex = flow.iter().any(|c| c.flex_weight() > 0.0);
    let wraps = free < -2.0 && (explicit_wrap || !has_flex);
    let align = match style.and_then(|s| s.align_items.as_deref()) {
        Some("flex-start") => Align::Min,
        Some("flex-end") => Align::Max,
        Some("center") => Align::Center,
        _ if explicit_wrap => Align::Min,
        // Beside several lines, a number or icon belongs to the first one.
        _ if sizes.iter().any(|size| size.y > 2.0 * CONTROL_HEIGHT) => Align::Min,
        _ => Align::Center,
    };
    let stretch = style
        .and_then(|s| s.align_items.as_deref())
        .is_none_or(|a| a == "stretch");
    let least = |child: &PluginUiNode, line: f32| {
        if stretch && child.is_card() { line } else { 0.0 }
    };

    if wraps {
        let vgap = style.and_then(|s| s.row_gap.or(s.gap)).unwrap_or(gap);
        let mut lines: Vec<Vec<usize>> = Vec::new();
        let mut cur_line: Vec<usize> = Vec::new();
        let mut cur_w = 0.0f32;
        for (idx, w) in widths.iter().copied().enumerate() {
            let needed = if cur_line.is_empty() { w } else { gap + w };
            if !cur_line.is_empty() && cur_w + needed > avail + 0.5 {
                lines.push(std::mem::take(&mut cur_line));
                cur_w = 0.0;
            }
            cur_w += if cur_line.is_empty() { w } else { gap + w };
            cur_line.push(idx);
        }
        if !cur_line.is_empty() {
            lines.push(cur_line);
        }
        for (line_idx, line) in lines.iter().enumerate() {
            if line_idx > 0 {
                ui.add_space(vgap);
            }
            let line_h = line
                .iter()
                .map(|&i| sizes[i].y)
                .fold(0.0f32, f32::max)
                .ceil();
            ui.allocate_ui_with_layout(
                Vec2::new(avail, line_h),
                Layout::left_to_right(align),
                |ui| {
                    ui.spacing_mut().item_spacing = Vec2::ZERO;
                    for (pos, &i) in line.iter().enumerate() {
                        if pos > 0 {
                            ui.add_space(gap);
                        }
                        let size = Vec2::new(sizes[i].x, line_h);
                        let least = least(flow[i], line_h);
                        let shown = render_row_item(ui, p, flow[i], size, least);
                        if shown.is_some() {
                            *event = shown;
                        }
                    }
                },
            );
        }
        return;
    }

    let height = sizes
        .iter()
        .map(|size| size.y)
        .fold(min_h, f32::max)
        .ceil();
    let push = flow
        .iter()
        .position(|c| c.margin_left_auto())
        .filter(|_| free > 0.0);
    let (lead, between) = match style.and_then(|s| s.justify_content.as_deref()) {
        _ if free <= 0.0 || push.is_some() => (0.0, 0.0),
        Some("center") => ((free * 0.5).round(), 0.0),
        Some("flex-end") => (free.round(), 0.0),
        Some("space-between") if flow.len() > 1 => {
            (0.0, (free / (flow.len() - 1) as f32).floor())
        }
        _ => (0.0, 0.0),
    };
    let spread = push.is_some() || lead > 0.0 || between > 0.0;
    let layout = Layout::left_to_right(align);
    let width = if spread { avail } else { content.min(avail) };
    let seg = segmented_active(p, &flow, style);
    ui.allocate_ui_with_layout(Vec2::new(width, height), layout, |ui| {
        let seg_pill = seg.map(|_| crate::motion::Pill::new(ui, ui.scope_id().with("aot_seg")));
        ui.add_space(lead);
        for (index, (child, size)) in flow.iter().zip(&sizes).enumerate() {
            if index > 0 {
                ui.add_space(gap + between);
            }
            if push == Some(index) {
                ui.add_space(free);
            }
            let shown = if let (Some((active_idx, _, _)), Some(pill)) = (seg, &seg_pill)
                && (index == active_idx || child.flex_weight() > 0.0)
                && let PluginUiNode::Pressable {
                    children,
                    style: btn_style,
                    tooltip: tip,
                    disabled,
                    action_id,
                } = child
            {
                let mut ev = None;
                let min_w = if child.flex_weight() > 0.0 { size.x } else { 0.0 };
                ui.add_enabled_ui(!disabled, |ui| {
                    let resp =
                        paint_own_button_styled(ui, p, children, btn_style.as_ref(), true, min_w);
                    if index == active_idx {
                        pill.select(ui, egui::Id::unique(("aot_seg_tab", index)), resp.rect);
                    }
                    let clicked = resp.clicked();
                    if !tip.is_empty() && !tip.eq_ignore_ascii_case(plain_text_of(children).trim())
                    {
                        tooltip(resp, p, tip, None);
                    }
                    ev = clicked.then(|| press_event(action_id)).flatten();
                });
                ev
            } else {
                render_row_item(ui, p, child, *size, least(child, height))
            };
            if shown.is_some() {
                *event = shown;
            }
        }
        if let (Some((_, active_fill, radius)), Some(pill)) = (seg, seg_pill) {
            pill.paint(ui, radius, active_fill);
        }
    });
}

/// Detects a horizontal segmented tab strip (2+ pressables where exactly one carries an active fill)
/// so the active pill can glide between tabs with `crate::motion::Pill`.
fn segmented_active(
    p: &Palette,
    flow: &[&PluginUiNode],
    container_style: Option<&PluginStyle>,
) -> Option<(usize, Color32, u8)> {
    let boxed_track = container_style.is_some_and(PluginStyle::has_box);
    if flow.len() < 2 || flow.len() > 12 || (!boxed_track && flow.len() < 3) {
        return None;
    }
    let container_fill = css(container_style.and_then(|s| s.background_color.as_deref()));
    let mut active: Option<(usize, Color32, u8)> = None;
    for (idx, node) in flow.iter().enumerate() {
        let PluginUiNode::Pressable {
            children,
            style,
            action_id,
            ..
        } = node
        else {
            return None;
        };
        let label_only = matches!(children.as_slice(), [PluginUiNode::Text { .. }]);
        if action_id.is_empty()
            || icon_button(children, "").is_some()
            || !(boxed_track && label_only)
                && (is_row_button(p, children, style.as_ref()) || is_wide_button(children, style.as_ref()))
        {
            return None;
        }
        let fill = css(style.as_ref().and_then(|s| s.background_color.as_deref()))
            .filter(|c| c.a() > 0 && Some(*c) != container_fill);
        if let Some(fill) = fill {
            if active.is_some() {
                return None;
            }
            let radius = style
                .as_ref()
                .and_then(|s| s.border_radius)
                .map_or(CONTROL_RADIUS.nw, |r| r.clamp(0.0, 12.0).round() as u8);
            active = Some((idx, fill, radius));
        }
    }
    active
}

fn render_pressable(
    ui: &mut Ui,
    p: &Palette,
    children: &[PluginUiNode],
    style: Option<&PluginStyle>,
    tip: &str,
    action_id: &str,
) -> Option<PluginUiEvent> {
    if let Some((button, color)) = icon_button(children, tip) {
        let button = if color == Some(opaque(p, p.status_danger)) {
            button.danger()
        } else {
            button
        };
        return button
            .show(ui, p)
            .clicked()
            .then(|| press_event(action_id))
            .flatten();
    }
    if is_row_button(p, children, style) {
        return render_row_button(ui, p, children, style, tip, action_id);
    }
    let resp = if is_wide_button(children, style) {
        let width = ui.available_width();
        paint_own_button_styled(ui, p, children, style, false, width)
    } else if let Some((kind, lead, label)) = app_button(p, children, style) {
        let button = TextButton::new(kind, label);
        match lead {
            Some(Lead::Icon(icon)) => button.icon(icon),
            Some(Lead::Spinner) => button.busy(),
            None => button,
        }
        .show(ui, p)
    } else {
        paint_own_button(ui, p, children, style)
    };
    let clicked = resp.clicked();
    if !tip.is_empty() && !tip.eq_ignore_ascii_case(plain_text_of(children).trim()) {
        tooltip(resp, p, tip, None);
    }
    clicked.then(|| press_event(action_id)).flatten()
}

/// Full-row clickable button (e.g., collapsible card header).
fn render_row_button(
    ui: &mut Ui,
    p: &Palette,
    children: &[PluginUiNode],
    style: Option<&PluginStyle>,
    label: &str,
    action_id: &str,
) -> Option<PluginUiEvent> {
    let mut inner = None;
    let resp = ui
        .scope_builder(
            UiBuilder::new()
                .id_salt(("aot_row", action_id))
                .sense(Sense::click()),
            |ui| {
                let resp = ui.response();
                let mut frame = egui::Frame::new().inner_margin(style.map_or(Margin::ZERO, PluginStyle::margin_box));
                let boxed = style.filter(|s| s.has_box());
                if let Some(s) = boxed {
                    let border = Stroke::new(box_stroke_width(s), css(s.border_color.as_deref()).unwrap_or(p.border));
                    frame = frame
                        .fill(css(s.background_color.as_deref()).unwrap_or(Color32::TRANSPARENT))
                        .stroke(border)
                        .corner_radius(s.corners(24.0));
                }
                let mut fill = None;
                let rect = frame
                    .show(ui, |ui| {
                        fill = Some(ui.painter().add(egui::Shape::Noop));
                        ui.set_width(ui.available_width());
                        let height = box_inner_height(style, children, 0.0);
                        if is_row(style) {
                            let gap = row_gap(style);
                            render_row(ui, p, children, style, gap, height, &mut inner);
                        } else {
                            let gap = stack_gap(style, 0.0);
                            render_stack(ui, p, children, style, gap, height, &mut inner);
                        }
                    })
                    .response
                    .rect;
                let hot = ui.is_enabled() && (resp.contains_pointer() || resp.has_focus());
                let glow = crate::motion::hover(resp.id, hot);
                // Clear of the border and corners of the card around it, or its own.
                let (rect, radius) = boxed.map_or((rect.shrink(4.0), CornerRadius::same(6)), |s| {
                    (rect.shrink(1.0), s.corners(24.0) - 1)
                });
                if let Some(fill) = fill.filter(|_| glow > 0.0) {
                    let hover = hover_fill(p).gamma_multiply(glow);
                    ui.painter().set(fill, egui::Shape::rect_filled(rect, radius, hover));
                }
                if ui.is_enabled() && resp.has_focus() {
                    ui.painter().rect_stroke(
                        rect,
                        radius,
                        Stroke::new(1.5, p.border_focus),
                        StrokeKind::Inside,
                    );
                }
            },
        )
        .response;
    let resp = if ui.is_enabled() {
        resp.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        resp
    };
    let label = if label.is_empty() {
        plain_text_of(children)
    } else {
        label.to_owned()
    };
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, &label));
    if inner.is_some() {
        return inner;
    }
    resp.clicked().then(|| press_event(action_id)).flatten()
}

/// Between the edge of a button in the plugin's own colours and what it shows.
fn own_button_padding(style: Option<&PluginStyle>) -> f32 {
    style.and_then(|s| s.padding_left.or(s.padding_right)).map_or(12.0, |v| v.clamp(6.0, 12.0))
}

/// A button in colours that the app has no button for.
fn paint_own_button(
    ui: &mut Ui,
    p: &Palette,
    children: &[PluginUiNode],
    style: Option<&PluginStyle>,
) -> egui::Response {
    paint_own_button_styled(ui, p, children, style, false, 0.0)
}

fn paint_own_button_styled(
    ui: &mut Ui,
    p: &Palette,
    children: &[PluginUiNode],
    style: Option<&PluginStyle>,
    gliding_bg: bool,
    min_width: f32,
) -> egui::Response {
    let pad = own_button_padding(style);
    let gap = row_gap(style);
    let content = row_content_width(ui, p, children, gap, ui.available_width());
    let height = style
        .and_then(|s| s.height.or(s.min_height))
        .map_or_else(|| ui_row(CONTROL_HEIGHT), |h| ui_row(h.clamp(24.0, CONTROL_HEIGHT)));
    let width = (content + 2.0 * pad).ceil().max(min_width);
    let pad = ((width - content) * 0.5).floor().max(pad);
    let size = Vec2::new(width, height);
    let (rect, mut resp) = ui.allocate_exact_size(size, Sense::click());
    if ui.is_enabled() {
        resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    }
    let radius = CornerRadius::same(
        style
            .and_then(|s| s.border_radius)
            // Standard-height pills inherit native button corners.
            .filter(|r| *r <= 12.0 || height < ui_row(CONTROL_HEIGHT))
            .map_or(CONTROL_RADIUS.nw, |r| r.clamp(0.0, 12.0).round() as u8),
    );
    let base = if gliding_bg {
        Color32::TRANSPARENT
    } else {
        css(style.and_then(|s| s.background_color.as_deref())).unwrap_or(Color32::TRANSPARENT)
    };
    let hot = ui.is_enabled() && (resp.hovered() || resp.has_focus());
    let glow = crate::motion::hover(resp.id, hot);
    let border = if ui.is_enabled() && resp.has_focus() {
        Stroke::new(1.5, p.border_focus)
    } else {
        style
            .filter(|s| box_stroke_width(s) > 0.0)
            .map_or(Stroke::NONE, |s| {
                let raw = css(s.border_color.as_deref()).unwrap_or(p.border);
                let tinted = if glow > 0.0 {
                    raw.blend(p.border_accent.gamma_multiply(glow * 0.5))
                } else {
                    raw
                };
                Stroke::new(1.0, tinted)
            })
    };
    let mut row = ui.new_child(
        UiBuilder::new()
            .max_rect(rect.shrink2(Vec2::new(pad, 0.0)))
            .layout(Layout::left_to_right(Align::Center)),
    );
    let mut paint_btn = || {
        ui.painter()
            .rect(rect, radius, base, border, StrokeKind::Inside);
        if glow > 0.0 {
            ui.painter()
                .rect_filled(rect, radius, hover_fill(p).gamma_multiply(glow));
        }
        for (index, child) in children.iter().enumerate() {
            if index > 0 {
                row.add_space(gap);
            }
            render_node(&mut row, p, child, 0.0, Vec2::ZERO);
        }
    };
    if ui.is_enabled() && !gliding_bg {
        crate::motion::pressable(ui, &resp, paint_btn);
    } else {
        paint_btn();
    }
    resp.widget_info(|| {
        WidgetInfo::labeled(Role::Button, true, plain_text_of(children))
    });
    resp
}

/// Escapes non-ASCII JSON characters because plugins read input bytes as Latin-1.
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
fn ascii_json(json: &str) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(json.len());
    for c in json.chars() {
        if c.is_ascii() {
            out.push(c);
        } else {
            for unit in c.encode_utf16(&mut [0; 2]) {
                let _ = write!(out, "\\u{unit:04x}");
            }
        }
    }
    out
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
type EvalFn = unsafe extern "C" fn(*const c_char, *mut *mut c_char, *mut usize) -> c_int;
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
type FreeFn = unsafe extern "C" fn(*mut c_char);

/// A Porffor-precompiled plugin shared library loaded into the process dynamically.
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub struct AotPlugin {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    handle: *mut c_void,
    #[cfg(target_os = "windows")]
    handle: windows_sys::Win32::Foundation::HMODULE,
    eval_fn: EvalFn,
    free_fn: FreeFn,
}

// SAFETY: the library keeps its state in globals of its own, and only the plugin thread runs it.
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
unsafe impl Send for AotPlugin {}
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
unsafe impl Sync for AotPlugin {}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
impl AotPlugin {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub fn load(lib_path: &Path) -> Result<Self, String> {
        let c_path = CString::new(lib_path.to_string_lossy().as_bytes())
            .map_err(|_| "invalid library path".to_owned())?;
        // RTLD_LOCAL isolates per-plugin symbols.
        let handle = unsafe { libc::dlopen(c_path.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
        if handle.is_null() {
            return Err(last_dlerror(lib_path, "dlopen failed"));
        }
        let eval_sym = unsafe { libc::dlsym(handle, c"paseo_plugin_eval".as_ptr()) };
        if eval_sym.is_null() {
            let err = last_dlerror(lib_path, "missing symbol paseo_plugin_eval");
            unsafe { libc::dlclose(handle) };
            return Err(err);
        }
        let free_sym = unsafe { libc::dlsym(handle, c"paseo_plugin_free".as_ptr()) };
        if free_sym.is_null() {
            let err = last_dlerror(lib_path, "missing symbol paseo_plugin_free");
            unsafe { libc::dlclose(handle) };
            return Err(err);
        }
        let eval_fn: EvalFn = unsafe { std::mem::transmute(eval_sym) };
        let free_fn: FreeFn = unsafe { std::mem::transmute(free_sym) };
        Ok(Self {
            handle,
            eval_fn,
            free_fn,
        })
    }

    #[cfg(target_os = "windows")]
    pub fn load(lib_path: &Path) -> Result<Self, String> {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Foundation::{FreeLibrary, GetLastError};
        use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

        let wide: Vec<u16> = lib_path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let handle = unsafe { LoadLibraryW(wide.as_ptr()) };
        if handle.is_null() {
            let code = unsafe { GetLastError() };
            return Err(format!("LoadLibraryW failed (error {code})"));
        }
        let Some(eval_sym) = (unsafe { GetProcAddress(handle, c"paseo_plugin_eval".as_ptr().cast()) }) else {
            let code = unsafe { GetLastError() };
            unsafe { FreeLibrary(handle) };
            return Err(format!("missing symbol paseo_plugin_eval (error {code})"));
        };
        let Some(free_sym) = (unsafe { GetProcAddress(handle, c"paseo_plugin_free".as_ptr().cast()) }) else {
            let code = unsafe { GetLastError() };
            unsafe { FreeLibrary(handle) };
            return Err(format!("missing symbol paseo_plugin_free (error {code})"));
        };
        let eval_fn: EvalFn = unsafe { std::mem::transmute(eval_sym) };
        let free_fn: FreeFn = unsafe { std::mem::transmute(free_sym) };
        Ok(Self {
            handle,
            eval_fn,
            free_fn,
        })
    }

    pub fn eval_raw(&self, input_json: &str) -> Result<String, String> {
        let c_in = CString::new(ascii_json(input_json)).map_err(|_| "NUL byte in input JSON".to_owned())?;
        let mut out_ptr: *mut c_char = std::ptr::null_mut();
        let mut out_len: usize = 0;
        let rc = unsafe { (self.eval_fn)(c_in.as_ptr(), &mut out_ptr, &mut out_len) };
        if rc != 0 {
            if !out_ptr.is_null() {
                unsafe { (self.free_fn)(out_ptr) };
            }
            return Err(format!("paseo_plugin_eval returned {rc}"));
        }
        if out_ptr.is_null() {
            return Ok(String::new());
        }
        let bytes = unsafe { std::slice::from_raw_parts(out_ptr.cast::<u8>(), out_len) };
        let text = String::from_utf8_lossy(bytes).into_owned();
        unsafe { (self.free_fn)(out_ptr) };
        Ok(text)
    }

    pub fn eval(&self, input_json: &str) -> Result<AotPluginOutput, String> {
        let raw = self.eval_raw(input_json)?;
        let line = raw
            .lines()
            .rev()
            .find(|l| l.trim_start().starts_with('{'))
            .unwrap_or(raw.trim());
        serde_json::from_str(line).map_err(|e| format!("invalid plugin output JSON: {e}: {line}"))
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
impl Drop for AotPlugin {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe { libc::dlclose(self.handle) };
        }
    }
}

#[cfg(target_os = "windows")]
impl Drop for AotPlugin {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe { windows_sys::Win32::Foundation::FreeLibrary(self.handle) };
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn last_dlerror(so_path: &Path, fallback: &str) -> String {
    let ptr = unsafe { libc::dlerror() };
    if ptr.is_null() {
        return fallback.to_owned();
    }
    let message = unsafe { CStr::from_ptr(ptr) }.to_string_lossy();
    // Strip leading path so error reason stays visible.
    message
        .strip_prefix(&*so_path.to_string_lossy())
        .and_then(|rest| rest.strip_prefix(": "))
        .unwrap_or(&message)
        .to_owned()
}

/// Lifecycle state of an AOT-compiled plugin inside [`AotPluginHost`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AotLoadStatus {
    Idle,
    Compiling,
    Loaded,
    Failed(String),
}

/// Read-only status snapshot for Settings → Plugins cards.
#[derive(Clone, Debug)]
pub struct AotPluginStatusView {
    pub plugin_id: String,
    pub status: AotLoadStatus,
    pub so_path: Option<PathBuf>,
    pub screen_count: usize,
    pub composer_count: usize,
    pub command_count: usize,
    pub theme_count: usize,
    pub first_screen_id: Option<String>,
    pub settings_screen_id: Option<String>,
}

struct AotPluginEntry {
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    plugin: Option<Arc<CompiledClient>>,
    so_path: Option<PathBuf>,
    status: AotLoadStatus,
    output: Option<Arc<AotPluginOutput>>,
    /// Library generation (drops stale results from prior loads).
    epoch: u64,
    /// The input that the plugin last ran with, or runs with now.
    last_input_hash: u64,
    /// Runs that the plugin thread still owes.
    running: usize,
    /// Whether the next run starts without a rest.
    hurry: bool,
    /// When a timer of the plugin is due.
    wake: Option<Instant>,
    last_run: Option<Instant>,
    /// Immediate replies delivered while hidden since last long rest.
    quick_answers: u8,
    /// How long the last run took.
    cost: Duration,
    /// Typed texts that the output does not show yet.
    typed: BTreeMap<String, String>,
    cached_checked: bool,
}

impl Default for AotPluginEntry {
    fn default() -> Self {
        Self {
            #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
            plugin: None,
            so_path: None,
            status: AotLoadStatus::Idle,
            output: None,
            epoch: 0,
            last_input_hash: 0,
            running: 0,
            hurry: false,
            wake: None,
            last_run: None,
            quick_answers: 0,
            cost: Duration::ZERO,
            typed: BTreeMap::new(),
            cached_checked: false,
        }
    }
}

impl AotPluginEntry {
    /// Unloads the library and pending runs but keeps the last output for the title.
    fn drop_library(&mut self) {
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
        {
            self.plugin = None;
        }
        self.so_path = None;
        self.epoch += 1;
        self.last_input_hash = 0;
        self.running = 0;
        self.wake = None;
        self.last_run = None;
        self.quick_answers = 0;
        self.typed.clear();
    }

    /// Shows what the user typed until the plugin has run with it.
    fn show_typed(&mut self) {
        let Some(output) = self.output.as_mut().map(Arc::make_mut) else {
            return;
        };
        let shown = output.screens.iter_mut().chain(&mut output.composer_items).chain(&mut output.footer_icons);
        for screen in shown {
            for (id, text) in &self.typed {
                screen.tree.type_into(id, text);
                if let Some(popover) = &mut screen.popover {
                    popover.type_into(id, text);
                }
            }
        }
    }

    /// Cooldown between runs to bound CPU of slow plugins.
    fn rest(&self) -> Duration {
        (self.cost * 20).clamp(MIN_REST, MAX_REST)
    }
}

const MIN_REST: Duration = Duration::from_millis(250);
const MAX_REST: Duration = Duration::from_secs(60);
/// How often a plugin that nobody looks at gets the answers to its requests right away.
const QUICK_ANSWERS: u8 = 8;
/// Plugin thread stack size (large Porffor plugins recurse deeply).
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
const PLUGIN_STACK: usize = 64 * 1024 * 1024;

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
struct RunJob {
    plugin_id: String,
    epoch: u64,
    plugin: Arc<CompiledClient>,
    input: Arc<str>,
    ctx: egui::Context,
}

struct RunResult {
    plugin_id: String,
    epoch: u64,
    cost: Duration,
    output: Result<AotPluginOutput, String>,
}

struct CompileResult {
    epoch: u64,
    plugin_id: String,
    automatic: bool,
    result: Result<Option<LoadedPlugin>, String>,
}

/// Manages background Porffor plugin loading and compilation across Linux, macOS, and Windows.
pub struct AotPluginHost {
    entries: BTreeMap<String, AotPluginEntry>,
    compile_tx: Sender<CompileResult>,
    compile_rx: Receiver<CompileResult>,
    compiling: usize,
    /// To the plugin thread, which starts with the first run.
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    job_tx: Option<Sender<RunJob>>,
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    runner: Option<std::thread::JoinHandle<()>>,
    done_tx: Sender<RunResult>,
    done_rx: Receiver<RunResult>,
    #[cfg(test)]
    pub no_compiler: bool,
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
impl Drop for AotPluginHost {
    /// Waits for active run before unloading library.
    fn drop(&mut self) {
        self.job_tx = None;
        let started = Instant::now();
        while self.runner.as_ref().is_some_and(|thread| !thread.is_finished())
            && started.elapsed() < Duration::from_secs(1)
        {
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

impl Default for AotPluginHost {
    fn default() -> Self {
        let (compile_tx, compile_rx) = crossbeam_channel::unbounded();
        let (done_tx, done_rx) = crossbeam_channel::unbounded();
        Self {
            entries: BTreeMap::new(),
            compile_tx,
            compile_rx,
            compiling: 0,
            #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
            job_tx: None,
            #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
            runner: None,
            done_tx,
            done_rx,
            #[cfg(test)]
            no_compiler: false,
        }
    }
}

/// Locates what hexu-ui compiles of a plugin: a UI for hexu-ui itself, the one for Paseo, or the browser
/// half of a DSH plugin.
pub fn find_client_entry(plugin_dir: &Path) -> Option<PathBuf> {
    if let Some(entry) = wasm_entry(plugin_dir) {
        return entry;
    }
    for name in [
        "index.hexu.tsx",
        "index.hexu.ts",
        "index.client.tsx",
        "index.client.ts",
        "index.client.jsx",
        "index.client.js",
    ] {
        let candidate = plugin_dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    dsh_client_entry(plugin_dir).or_else(|| headless_action_entry(plugin_dir))
}

fn headless_action_entry(plugin_dir: &Path) -> Option<PathBuf> {
    if !plugin_dir.join("index.server.ts").is_file() {
        return None;
    }
    let path = plugin_dir.join("paseo-plugin.json");
    let manifest: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).ok()?).ok()?;
    let actions = manifest["managerActions"].as_object()?;
    actions.values().any(|action| action["rpc"] == true && action["hidden"] != true).then_some(path)
}

fn dsh_client_entry(plugin_dir: &Path) -> Option<PathBuf> {
    let package = std::fs::read(plugin_dir.join("package.json")).ok()?;
    let package: serde_json::Value = serde_json::from_slice(&package).ok()?;
    package["dsh"]["client"].as_object()?;
    let client = &package["exports"]["./client"];
    let name = Path::new(client.as_str().or_else(|| client["default"].as_str())?);
    let inside = name.components().all(|part| matches!(part, std::path::Component::CurDir | std::path::Component::Normal(_)));
    let entry = plugin_dir.join(name);
    (inside && entry.is_file()).then_some(entry)
}

const COMPILER_SCRIPT: &str = "build-porffor-plugin-so.mjs";
pub const NO_COMPILER: &str =
    "Plugin UI compiler is not installed on this computer. Install hexu-server or use the built-in UI.";

fn explicit_compiler() -> Option<PathBuf> {
    std::env::var_os("HEXU_UI_PLUGIN_COMPILER").map(PathBuf::from).filter(|path| path.is_file())
}

/// Locates the script that compiles plugins: the one of `HEXU_UI_PLUGIN_COMPILER`, of a source tree
/// or of the installed hexu-server.
pub fn find_compiler_script() -> Option<PathBuf> {
    find_compiler_script_with(&release_dirs())
}

/// Whether plugins compile from a source tree. An installed hexu-server does not count.
pub fn has_source_compiler() -> bool {
    find_compiler_script_with(&[]).is_some()
}

fn find_compiler_script_with(releases: &[PathBuf]) -> Option<PathBuf> {
    explicit_compiler().or_else(|| {
        compiler_script_in(
            std::env::current_exe().ok().as_deref(),
            releases,
            Path::new(env!("CARGO_MANIFEST_DIR")),
            std::env::current_dir().ok().as_deref(),
        )
    })
}

/// The tree around the executable comes before the one it was built from: a release can be built
/// from a copy of the tree, which has no Porffor.
fn compiler_script_in(
    exe: Option<&Path>,
    releases: &[PathBuf],
    manifest_dir: &Path,
    cwd: Option<&Path>,
) -> Option<PathBuf> {
    let in_tree = |root: &Path| root.join("scripts").join(COMPILER_SCRIPT);
    let source = manifest_dir.join("../..");
    exe.into_iter()
        .flat_map(Path::ancestors)
        .map(in_tree)
        .chain(releases.iter().map(|root| root.join("plugin-runtime").join(COMPILER_SCRIPT)))
        .chain([source.as_path()].into_iter().chain(cwd).map(in_tree))
        .find(|script| script.is_file())
}

fn sanitize_id(id: &str) -> String {
    id.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn hash_str(s: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    s.hash(&mut hasher);
    hasher.finish()
}

// A declared Wasm role always takes precedence over compatibility sources.
// Reading and validating the module itself happens only on the loader thread.
fn wasm_entry(dir: &Path) -> Option<Option<PathBuf>> {
    let manifest = dir.join("paseo-plugin.json");
    use std::io::Read;
    let meta = manifest.symlink_metadata().ok()?;
    if !meta.is_file() || meta.len() > 512 * 1024 {
        return Some(None);
    }
    let file = std::fs::File::open(&manifest).ok()?;
    let json: serde_json::Value = serde_json::from_reader(file.take(512 * 1024)).ok()?;
    let wasm = json.get("wasm")?;
    Some(wasm.get("ui").map(|_| manifest))
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
enum CompiledClient {
    Native(AotPlugin),
    #[cfg(feature = "wasm-plugins")]
    Wasm(std::sync::Mutex<crate::plugin_wasm::Client>),
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
impl CompiledClient {
    fn eval(&self, input: &str) -> Result<AotPluginOutput, String> {
        match self {
            Self::Native(lib) => lib.eval(input),
            #[cfg(feature = "wasm-plugins")]
            Self::Wasm(client) => client.lock().map_err(|_| "Plugin stopped")?.eval(input),
        }
    }
}

struct LoadedPlugin {
    path: PathBuf,
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    plugin: CompiledClient,
    built: bool,
}

fn load_library(path: PathBuf, built: bool) -> Result<LoadedPlugin, String> {
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    {
        let plugin = CompiledClient::Native(AotPlugin::load(&path)?);
        Ok(LoadedPlugin { path, plugin, built })
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        let _ = (path, built);
        Err("compiled plugins are only supported on desktop platforms".into())
    }
}

// Bump with the client ABI in scripts/precompile-bundled-plugins.ts.
fn library_name(id: &str, digest: &str) -> String {
    format!(
        "{}.v1-{}-{}-{digest}.{}",
        sanitize_id(id),
        std::env::consts::OS,
        std::env::consts::ARCH,
        std::env::consts::DLL_EXTENSION,
    )
}

fn library_hash(path: &Path) -> std::io::Result<String> {
    use sha2::{Digest, Sha256};
    let mut file = std::fs::File::open(path)?;
    let mut hash = Sha256::new();
    let mut buf = [0; 16384];
    loop {
        let n = std::io::Read::read(&mut file, &mut buf)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

fn verified_library(root: &Path, name: &str) -> Option<LoadedPlugin> {
    let path = root.join(name);
    let expected = std::fs::read_to_string(root.join(format!("{name}.sha256"))).ok()?;
    if expected.trim() != library_hash(&path).ok()? {
        return None;
    }
    load_library(path, false).ok()
}

fn managed_current_release_dir(opt: &Path) -> Option<PathBuf> {
    let current = opt.join("current");
    if current.is_dir() {
        return current.canonicalize().ok();
    }
    if current.is_file() {
        let raw = std::fs::read_to_string(&current).ok()?;
        let name = raw.trim();
        let mut components = Path::new(name).components();
        let Some(std::path::Component::Normal(_)) = components.next() else {
            return None;
        };
        if components.next().is_some() {
            return None;
        }
        let target = opt.join(name);
        return target.is_dir().then(|| target.canonicalize().ok()).flatten();
    }
    None
}

// Only load release code from trusted hexu release installations carrying `.hexu-tag`,
// never from an untrusted plugin directory.
fn release_dirs_from(
    exe: Option<&Path>,
    hexu_prefix: Option<&Path>,
    home: Option<&Path>,
) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let mut push_release = |root: PathBuf| {
        if root.join(".hexu-tag").is_file() && !dirs.contains(&root) {
            dirs.push(root);
        }
    };
    if let Some(root) = exe
        .and_then(|path| path.canonicalize().ok())
        .and_then(|path| path.parent().map(Path::to_owned))
    {
        push_release(root);
    }
    let prefix = hexu_prefix
        .filter(|path| path.is_absolute())
        .map(Path::to_owned)
        .or_else(|| home.filter(|path| path.is_absolute()).map(|h| h.join(".local")));
    if let Some(prefix) = prefix
        && let Some(root) = managed_current_release_dir(&prefix.join("opt").join("hexu"))
    {
        push_release(root);
    }
    dirs
}

fn release_dirs() -> Vec<PathBuf> {
    if cfg!(test) {
        return Vec::new();
    }
    let exe = crate::host::appimage().or_else(|| std::env::current_exe().ok());
    let prefix = std::env::var_os("HEXU_PREFIX")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    let home = crate::plugins::real_user_home();
    release_dirs_from(
        exe.as_deref(),
        prefix.as_deref(),
        (!home.as_os_str().is_empty()).then_some(home.as_path()),
    )
}

/// Serializes plugin JSON input with `versions` for unchanged-section checks.
pub fn input_with_versions(root: &serde_json::Value) -> String {
    const PARTS: [&str; 8] =
        ["agents", "host", "hosts", "projects", "settings", "settingsRevisions", "theme", "workspaces"];
    let mut versions = serde_json::Map::new();
    let mut text = String::from("{");
    for (key, value) in root.as_object().into_iter().flatten() {
        let value = value.to_string();
        if PARTS.contains(&key.as_str()) {
            versions.insert(key.clone(), format!("{:x}", hash_str(&value)).into());
        }
        text.push_str(&serde_json::Value::from(key.as_str()).to_string());
        text.push(':');
        text.push_str(&value);
        text.push(',');
    }
    text.push_str("\"versions\":");
    text.push_str(&serde_json::Value::from(versions).to_string());
    text.push('}');
    text
}

fn is_so_older_than_compiler(so_path: &Path) -> bool {
    let Some(script) = find_compiler_script() else {
        return false;
    };
    let Ok(so_t) = std::fs::metadata(so_path).and_then(|m| m.modified()) else {
        return false;
    };
    // The script bundles these files with the plugin.
    let host = std::fs::read_dir(script.with_file_name("plugin-host"));
    let host = host.into_iter().flatten().flatten().map(|file| file.path());
    host.chain([script])
        .filter_map(|file| std::fs::metadata(file).and_then(|m| m.modified()).ok())
        .any(|changed| so_t < changed)
}

fn prune_local_libraries(root: &Path, id: &str, keep: &str) {
    let prefix = format!("{}.v1-", sanitize_id(id));
    let suffix = format!(".{}", std::env::consts::DLL_EXTENSION);
    let Ok(files) = std::fs::read_dir(root) else { return };
    for file in files.flatten() {
        let Ok(name) = file.file_name().into_string() else { continue };
        if name != keep && name.starts_with(&prefix) && name.ends_with(&suffix) {
            let _ = std::fs::remove_file(file.path());
            let _ = std::fs::remove_file(root.join(format!("{name}.sha256")));
        }
    }
}

/// The shipped library for a Manager that hexu-ui installed. Its folder has other server files and
/// another manifest than the one in the release, so their digests differ. The library depends only on
/// the client entry, as long as that imports no other file of the plugin, and on `managerActions`.
fn release_manager_library(id: &str, dir: &Path, entry: &Path, release: &Path) -> Option<String> {
    const ID: &str = "manager";
    if crate::plugins::canonical_plugin_id(id) != ID {
        return None;
    }
    let shipped = release.join("plugins").join(ID);
    let client = std::fs::read_to_string(entry).ok()?;
    let actions = |dir: &Path| {
        let manifest = std::fs::read(dir.join("paseo-plugin.json")).ok()?;
        let manifest: serde_json::Value = serde_json::from_slice(&manifest).ok()?;
        Some(manifest["managerActions"].clone())
    };
    let same = !["\"./", "'./", "\"../", "'../"].iter().any(|import| client.contains(import))
        && find_client_entry(&shipped)? == shipped.join(entry.strip_prefix(dir).ok()?)
        && std::fs::read_to_string(shipped.join(entry.strip_prefix(dir).ok()?)).ok()? == client
        && actions(dir)? == actions(&shipped)?;
    same.then(|| crate::manager::plugin_digest(&shipped).ok())
        .flatten()
        .map(|digest| library_name(ID, &digest))
}

/// `releases` are the installed hexu releases. A library that they ship is used even when the user
/// asks to compile, as it was built from the same source.
fn resolve_plugin(
    id: &str,
    dir: &Path,
    releases: &[PathBuf],
    cache: Option<&Path>,
    automatic: bool,
    build: impl FnOnce(&Path, &Path) -> Result<(), String>,
) -> Result<Option<LoadedPlugin>, String> {
    if let Some(role) = wasm_entry(dir) {
        let Some(_manifest) = role else { return Ok(None) };
        #[cfg(all(feature = "wasm-plugins", any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        {
            let client = crate::plugin_wasm::Client::load(id, dir)?;
            return Ok(Some(LoadedPlugin {
                plugin: CompiledClient::Wasm(std::sync::Mutex::new(client)),
                path: _manifest,
                built: false,
            }));
        }
        #[cfg(not(all(feature = "wasm-plugins", any(target_os = "linux", target_os = "macos", target_os = "windows"))))]
        return Err("Wasm plugins are unavailable on this build".into());
    }
    let Some(entry) = find_client_entry(dir) else {
        return if automatic { Ok(None) } else { Err(format!("{} has no client entry", dir.display())) };
    };
    // Symlinks or unreadable inputs prevent reuse, but need not prevent a local build.
    let digest = crate::manager::plugin_digest(dir).ok();
    let name = library_name(id, digest.as_deref().unwrap_or("uncached"));
    if digest.is_some() {
        for release in releases {
            let root = release.join("aot-plugins");
            let found = verified_library(&root, &name).or_else(|| {
                verified_library(&root, &release_manager_library(id, dir, &entry, release)?)
            });
            if found.is_some() {
                return Ok(found);
            }
        }
        if automatic
            && let Some(root) = cache
            && !is_so_older_than_compiler(&root.join(&name))
            && let Some(found) = verified_library(root, &name)
        {
            return Ok(Some(found));
        }
    }

    let root = cache.ok_or("could not resolve an absolute plugin cache directory")?;
    std::fs::create_dir_all(root).map_err(|e| format!("{}: {e}", root.display()))?;
    let path = root.join(&name);
    let tmp = crate::session::write_beside(&path, &[], 0o600).map_err(|e| e.to_string())?;
    let result = (|| {
        build(&entry, &tmp)?;
        if digest.is_some() && crate::manager::plugin_digest(dir).ok() != digest {
            return Err("plugin changed during compilation".into());
        }
        let checksum = library_hash(&tmp).map_err(|e| e.to_string())?;
        #[cfg(target_os = "windows")]
        let loaded = {
            // Probe before publishing, then release the DLL handle so Windows allows rename.
            let _probe = load_library(tmp.clone(), true)?;
            drop(_probe);
            std::fs::File::open(&tmp)
                .and_then(|file| file.sync_all())
                .and_then(|()| std::fs::rename(&tmp, &path))
                .map_err(|e| format!("could not publish compiled plugin: {e}"))?;
            load_library(path.clone(), true)?
        };
        #[cfg(not(target_os = "windows"))]
        let loaded = {
            let mut loaded = load_library(tmp.clone(), true)?;
            std::fs::File::open(&tmp)
                .and_then(|file| file.sync_all())
                .and_then(|()| std::fs::rename(&tmp, &path))
                .map_err(|e| format!("could not publish compiled plugin: {e}"))?;
            loaded.path = path;
            loaded
        };
        crate::session::write_private(root, &format!("{name}.sha256"), checksum.as_bytes())
            .map_err(|e| e.to_string())?;
        prune_local_libraries(root, id, &name);
        Ok(Some(loaded))
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(tmp);
    }
    result
}

fn compile_client(entry: &Path, tmp: &Path) -> Result<(), String> {
    let script = find_compiler_script().ok_or(NO_COMPILER)?;
    let mut cmd = Command::new("node");
    cmd.arg(script).arg(entry).arg(tmp);
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let out = cmd.output().map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => "Compiling a plugin needs Node.js. Install it and try again.".to_owned(),
        _ => format!("Node.js did not start: {e}"),
    })?;
    if out.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&out.stderr);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let lines = || stderr.lines().chain(stdout.lines()).map(str::trim);
    Err(lines()
        .find(|line| line.contains("[ERROR]") || line.contains("error:") || line.contains("Error:"))
        .or_else(|| lines().find(|line| line.starts_with("Plugin build failed:")))
        .map(str::to_owned)
        .unwrap_or_else(|| format!("compiler finished with {}", out.status)))
}

impl AotPluginHost {
    pub fn status_views(&self) -> Vec<AotPluginStatusView> {
        self.entries.iter().map(|(id, entry)| Self::describe(id, entry)).collect()
    }

    pub fn status_view(&self, plugin_id: &str) -> Option<AotPluginStatusView> {
        self.entries.get(plugin_id).map(|entry| Self::describe(plugin_id, entry))
    }

    fn describe(plugin_id: &str, entry: &AotPluginEntry) -> AotPluginStatusView {
        let out = entry.output.as_deref();
        AotPluginStatusView {
            plugin_id: plugin_id.to_owned(),
            status: entry.status.clone(),
            so_path: entry.so_path.clone(),
            screen_count: out.map_or(0, |o| o.screens.len()),
            composer_count: out.map_or(0, |o| o.composer_items.len()),
            command_count: out.map_or(0, |o| o.commands.len()),
            theme_count: out.map_or(0, |o| o.themes.len()),
            first_screen_id: out.and_then(|o| {
                o.screens
                    .iter()
                    .find(|s| !s.is_settings)
                    .or_else(|| o.screens.first())
                    .map(|s| s.id.clone())
            }),
            settings_screen_id: out.and_then(|o| {
                o.screens
                    .iter()
                    .find(|s| s.is_settings)
                    .map(|s| s.id.clone())
            }),
        }
    }

    pub fn loaded_outputs(&self) -> impl Iterator<Item = (&str, &AotPluginOutput)> {
        self.entries.iter().filter_map(|(id, entry)| {
            (entry.status == AotLoadStatus::Loaded)
                .then(|| entry.output.as_deref().map(|o| (id.as_str(), o)))
                .flatten()
        })
    }

    /// Lists `output` as what the plugin drew, without its library.
    #[cfg(test)]
    pub fn show_output(&mut self, plugin_id: &str, output: serde_json::Value) {
        let entry = self.entries.entry(plugin_id.to_owned()).or_default();
        entry.status = AotLoadStatus::Loaded;
        entry.output = Some(Arc::new(serde_json::from_value(output).expect("output")));
    }

    pub fn any_loaded(&self) -> bool {
        self.entries.values().any(|entry| entry.status == AotLoadStatus::Loaded)
    }

    pub fn output_for(&self, plugin_id: &str) -> Option<&Arc<AotPluginOutput>> {
        self.entries
            .get(plugin_id)
            .and_then(|e| (e.status == AotLoadStatus::Loaded).then_some(e.output.as_ref()).flatten())
    }

    /// Last rendered screen title (shown during recompile).
    pub fn last_title(&self, plugin_id: &str, screen_id: &str) -> Option<&str> {
        let output = self.entries.get(plugin_id)?.output.as_ref()?;
        let screen = output.screens.iter().find(|s| s.id == screen_id)?;
        Some(screen.title.as_str()).filter(|title| !title.is_empty())
    }

    pub fn is_loaded(&self, plugin_id: &str) -> bool {
        self.entries
            .get(plugin_id)
            .is_some_and(|e| e.status == AotLoadStatus::Loaded)
    }

    pub fn status(&self, plugin_id: &str) -> &AotLoadStatus {
        self.entries
            .get(plugin_id)
            .map_or(&AotLoadStatus::Idle, |entry| &entry.status)
    }

    pub fn all_themes(&self) -> Vec<(String, AotPluginTheme)> {
        self.loaded_outputs()
            .flat_map(|(pid, out)| {
                out.themes
                    .iter()
                    .cloned()
                    .map(move |t| (pid.to_owned(), t))
            })
            .collect()
    }

    pub fn invalidate_changed(
        &mut self,
        old: &[crate::plugins::PluginListItem],
        new: &[crate::plugins::PluginListItem],
    ) {
        if self.entries.is_empty() {
            return;
        }
        let current: HashMap<_, _> = new.iter().filter(|p| p.enabled).map(|p| (&p.id, p)).collect();
        for p in old {
            if current.get(&p.id).is_none_or(|next| {
                p.path != next.path || p.commit != next.commit || p.metadata.version != next.metadata.version
                    || p.installation.as_ref().map(|i| &i.current_revision)
                        != next.installation.as_ref().map(|i| &i.current_revision)
            }) {
                self.unload(&p.id);
            }
        }
    }

    pub fn needs_load(&self, plugin_id: &str) -> bool {
        self.entries.get(plugin_id).is_none_or(|entry| {
            !entry.cached_checked && !matches!(entry.status, AotLoadStatus::Compiling | AotLoadStatus::Loaded)
        })
    }

    /// Whether a compiler is installed. Checked again after a few seconds, as views ask on every frame.
    pub fn can_compile(&self) -> bool {
        #[cfg(test)]
        return !self.no_compiler;
        #[cfg(not(test))]
        {
            static FOUND: std::sync::Mutex<Option<(Instant, bool)>> = std::sync::Mutex::new(None);
            let mut found = FOUND.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            match *found {
                Some((at, known)) if at.elapsed() < Duration::from_secs(5) => known,
                _ => found.insert((Instant::now(), find_compiler_script().is_some())).1,
            }
        }
    }

    pub fn compiling(&self) -> usize {
        self.compiling
    }

    /// Spawns a background compilation of a plugin's real client `.tsx`/`.ts` file via Porffor.
    pub fn start_compile(
        &mut self,
        plugin_id: String,
        plugin_dir: PathBuf,
        ctx: egui::Context,
    ) -> Result<(), String> {
        self.start_load(plugin_id, plugin_dir, ctx, false)
    }

    pub fn start_load(
        &mut self,
        plugin_id: String,
        plugin_dir: PathBuf,
        ctx: egui::Context,
        automatic: bool,
    ) -> Result<(), String> {
        let entry = self.entries.entry(plugin_id.clone()).or_default();
        if entry.status == AotLoadStatus::Compiling {
            return Err("Already compiling".into());
        }
        entry.drop_library();
        entry.status = AotLoadStatus::Compiling;
        entry.cached_checked = true;

        let epoch = entry.epoch;
        let tx = self.compile_tx.clone();
        let id = plugin_id.clone();

        let worker = std::thread::Builder::new()
            .name(format!("aot-build-{plugin_id}"))
            .spawn(move || {
                crate::perf::lower_worker_thread_priority();
                // Who sets a compiler wants to see what it builds.
                let releases =
                    if !automatic && explicit_compiler().is_some() { Vec::new() } else { release_dirs() };
                let result = resolve_plugin(
                    &id,
                    &plugin_dir,
                    &releases,
                    AppConfig::aot_cache_dir_opt().as_deref(),
                    automatic,
                    compile_client,
                );
                // Nobody asked to compile, and the plugin page tells what is missing.
                let result = match result {
                    Err(error) if automatic && error == NO_COMPILER => Ok(None),
                    result => result,
                };
                let _ = tx.send(CompileResult {
                    epoch,
                    plugin_id: id,
                    automatic,
                    result,
                });
                ctx.request_repaint();
            });
        match worker {
            Ok(_) => {
                self.compiling += 1;
                Ok(())
            }
            Err(error) => {
                let error = format!("the build thread did not start: {error}");
                entry.status = AotLoadStatus::Failed(error.clone());
                Err(error)
            }
        }
    }

    /// Finished loads, each with what to tell the user about it. Automatic loads that did not run the
    /// compiler stay silent.
    pub fn poll_compiles(&mut self, load: bool) -> Vec<(String, Result<Option<&'static str>, String>)> {
        let mut results = Vec::new();
        while let Ok(done) = self.compile_rx.try_recv() {
            self.compiling -= 1;
            let entry = self.entries.entry(done.plugin_id.clone()).or_default();
            if entry.epoch != done.epoch {
                continue;
            }
            let result = match done.result {
                Ok(_) if !load => {
                    self.unload(&done.plugin_id);
                    Ok(None)
                }
                Ok(None) => {
                    entry.status = AotLoadStatus::Idle;
                    Ok(None)
                }
                Ok(Some(loaded)) => {
                    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
                    {
                        entry.plugin = Some(Arc::new(loaded.plugin));
                    }
                    entry.so_path = Some(loaded.path);
                    entry.status = AotLoadStatus::Loaded;
                    entry.output = None;
                    Ok(if loaded.built {
                        Some("Compiled")
                    } else {
                        (!done.automatic).then_some("Loaded")
                    })
                }
                Err(err) => {
                    entry.status = AotLoadStatus::Failed(err.clone());
                    Err(err)
                }
            };
            results.push((done.plugin_id, result));
        }
        results
    }

    /// Runs the loaded plugins that have not seen `input` yet or have a timer due, each once it has
    /// rested, or at once when `urgent`. `open` is the plugin with a page on screen. Returns when to
    /// call again.
    pub fn run_due(
        &mut self,
        input: &Arc<str>,
        urgent: bool,
        open: Option<&str>,
        ctx: &egui::Context,
    ) -> Option<Duration> {
        /// The rest before a timer that nobody waits for.
        const HIDDEN_REST: Duration = Duration::from_secs(5);
        let hash = hash_str(input);
        let mut next: Option<Duration> = None;
        let mut due = Vec::new();
        for (plugin_id, entry) in &mut self.entries {
            if entry.status != AotLoadStatus::Loaded {
                continue;
            }
            let news = entry.last_input_hash != hash;
            entry.hurry |= urgent && news;
            // Its result wakes the window, which then asks again.
            if entry.running > 0 {
                continue;
            }
            let rested = entry.last_run.map_or(Duration::MAX, |at| at.elapsed());
            let mut wait = if entry.hurry {
                Duration::ZERO
            } else {
                entry.rest().saturating_sub(rested)
            };
            if !news {
                let Some(wake) = entry.wake else {
                    continue;
                };
                wait = wait.max(wake.saturating_duration_since(Instant::now()));
                if open != Some(plugin_id.as_str()) {
                    wait = wait.max(HIDDEN_REST.saturating_sub(rested));
                }
            }
            if wait > Duration::ZERO {
                next = Some(next.map_or(wait, |n| n.min(wait)));
                continue;
            }
            entry.last_input_hash = hash;
            entry.hurry = false;
            due.push(plugin_id.clone());
        }
        for plugin_id in due {
            self.start_run(&plugin_id, input.clone(), ctx);
        }
        next
    }

    /// Delay for plugin replies. The visible page and initial requests that populate any plugin’s pages
    /// receive replies immediately.
    pub fn answer_wait(&mut self, plugin_id: &str, open: bool) -> Duration {
        let Some(entry) = self.entries.get_mut(plugin_id) else {
            return Duration::ZERO;
        };
        let rested = entry.last_run.map_or(Duration::MAX, |at| at.elapsed());
        if open || rested >= MAX_REST {
            entry.quick_answers = 0;
        }
        if open || entry.quick_answers < QUICK_ANSWERS {
            entry.quick_answers += 1;
            return Duration::ZERO;
        }
        entry.rest().saturating_sub(rested)
    }

    /// Runs one loaded plugin with `input`, such as after a click or typed text.
    pub fn run_now(
        &mut self,
        plugin_id: &str,
        input: Arc<str>,
        event: Option<&PluginUiEvent>,
        ctx: &egui::Context,
    ) {
        if !self.is_loaded(plugin_id) {
            return;
        }
        if let Some(PluginUiEvent::InputChanged { id, value }) = event
            && let Some(entry) = self.entries.get_mut(plugin_id)
        {
            entry.typed.insert(id.clone(), value.clone());
            entry.show_typed();
        }
        self.start_run(plugin_id, input, ctx);
    }

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    fn start_run(&mut self, plugin_id: &str, input: Arc<str>, ctx: &egui::Context) {
        let Some(entry) = self.entries.get_mut(plugin_id) else {
            return;
        };
        let Some(plugin) = entry.plugin.clone() else {
            return;
        };
        let job_tx = self.job_tx.get_or_insert_with(|| {
            let (job_tx, jobs) = crossbeam_channel::unbounded::<RunJob>();
            let done_tx = self.done_tx.clone();
            self.runner = std::thread::Builder::new()
                .name("plugins".into())
                .stack_size(PLUGIN_STACK)
                .spawn(move || {
                    crate::perf::lower_worker_thread_priority();
                    for job in jobs {
                        let started = Instant::now();
                        let output = job.plugin.eval(&job.input);
                        let _ = done_tx.send(RunResult {
                            plugin_id: job.plugin_id,
                            epoch: job.epoch,
                            cost: started.elapsed(),
                            output,
                        });
                        job.ctx.request_repaint();
                    }
                })
                .ok();
            job_tx
        });
        let job = RunJob {
            plugin_id: plugin_id.to_owned(),
            epoch: entry.epoch,
            plugin,
            input,
            ctx: ctx.clone(),
        };
        if job_tx.send(job).is_ok() {
            entry.running += 1;
            entry.last_run = Some(Instant::now());
        } else {
            entry.status = AotLoadStatus::Failed("the plugin thread stopped".into());
        }
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    fn start_run(&mut self, _plugin_id: &str, _input: Arc<str>, _ctx: &egui::Context) {}

    /// Drains finished runs and returns emitted plugin effects.
    pub fn poll_runs(&mut self) -> Vec<(String, PluginEffect)> {
        let mut effects = Vec::new();
        while let Ok(done) = self.done_rx.try_recv() {
            let Some(entry) = self.entries.get_mut(&done.plugin_id) else {
                continue;
            };
            if entry.epoch != done.epoch {
                continue;
            }
            entry.running = entry.running.saturating_sub(1);
            entry.cost = done.cost;
            match done.output {
                Ok(mut output) => {
                    for effect in output.effects.drain(..) {
                        effects.push((done.plugin_id.clone(), effect));
                    }
                    entry.wake = (output.wake_ms >= 0.0)
                        .then(|| Instant::now() + Duration::from_secs_f64(output.wake_ms.min(3.6e6) / 1000.0));
                    if output.screens.iter().any(|s| s.asleep)
                        && let Some(last) = entry.output.take()
                    {
                        let mut last = Arc::unwrap_or_clone(last).screens;
                        for screen in output.screens.iter_mut().filter(|s| s.asleep) {
                            if let Some(at) = last.iter().position(|s| s.id == screen.id && s.workspace_id == screen.workspace_id) {
                                screen.tree = last.swap_remove(at).tree;
                            }
                        }
                    }
                    entry.output = Some(Arc::new(output));
                    if entry.running == 0 {
                        entry.typed.clear();
                    } else {
                        entry.show_typed();
                    }
                }
                Err(err) => {
                    entry.status = AotLoadStatus::Failed(err);
                    entry.output = None;
                }
            }
        }
        effects
    }

    pub fn unload(&mut self, plugin_id: &str) {
        if let Some(entry) = self.entries.get_mut(plugin_id) {
            entry.drop_library();
            entry.output = None;
            entry.status = AotLoadStatus::Idle;
            entry.cached_checked = false;
        }
    }

    pub fn unload_all(&mut self) {
        for entry in self.entries.values_mut() {
            entry.drop_library();
            entry.output = None;
            if entry.status == AotLoadStatus::Loaded {
                entry.status = AotLoadStatus::Idle;
            }
            entry.cached_checked = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(any(all(target_os = "linux", target_arch = "x86_64"), all(target_os = "macos", any(target_arch = "aarch64", target_arch = "x86_64"))))]
    #[test]
    fn bundled_library_matches_the_staged_tree_or_falls_back_to_a_local_build() {
        use std::fs;
        let root = std::env::temp_dir().join(format!("hexu-ui-aot-{}", std::process::id()));
        let dir = root.join("demo");
        let release = root.join("release");
        let cache = root.join("cache");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(dir.join("shared")).unwrap();
        fs::create_dir(&release).unwrap();
        fs::write(dir.join("index.client.ts"), "client").unwrap();
        let helper = dir.join("shared/util.ts");
        fs::write(&helper, "helper").unwrap();
        fs::write(dir.join(".hexu-bundled"), "installer marker").unwrap();
        let digest = crate::manager::plugin_digest(&dir).unwrap();
        assert_eq!(digest, "1009675ab3108ce8cb260baa7eb06ee242caf2ed7e9e9d70abccbef9f83d342d");
        let name = library_name("demo", &digest);
        let expected_tag = format!("v1-{}-{}", std::env::consts::OS, std::env::consts::ARCH);
        assert_eq!(name, format!("demo.{expected_tag}-{digest}.{}", std::env::consts::DLL_EXTENSION));
        let libraries = release.join("aot-plugins");
        fs::create_dir(&libraries).unwrap();
        let library = libraries.join(&name);
        let checksum = libraries.join(format!("{name}.sha256"));
        let c = root.join("plugin.c");
        fs::write(&c, "void paseo_plugin_eval(void) {} void paseo_plugin_free(void) {}").unwrap();
        let build = |out: &Path| {
            let shared_flag = if cfg!(target_os = "macos") { "-dynamiclib" } else { "-shared" };
            assert!(Command::new("cc").args([shared_flag, "-fPIC", "-o"]).arg(out).arg(&c)
                .status().expect("cc is required for the plugin fixture").success());
        };
        build(&library);
        fs::write(&checksum, library_hash(&library).unwrap()).unwrap();
        let releases = [release.clone()];
        let load = || resolve_plugin("demo", &dir, &releases, Some(&cache), true, |_, _| {
            Err("compile".into())
        });
        assert_eq!(load().unwrap().unwrap().path, library);
        let asked = resolve_plugin("demo", &dir, &releases, Some(&cache), false, |_, _| {
            panic!("the release has this library")
        });
        assert_eq!(asked.unwrap().unwrap().path, library);
        assert!(!cache.exists());
        fs::write(&helper, "modified").unwrap();
        assert_eq!(load().err().as_deref(), Some("compile"));
        fs::write(&helper, "helper").unwrap();
        for wrong in ["v2-linux-x86_64", "v1-linux-aarch64", "v1-windows-x86_64", "v1-macos-aarch64"] {
            if wrong == expected_tag {
                continue;
            }
            let other = name.replace(&expected_tag, wrong);
            let sum = libraries.join(format!("{other}.sha256"));
            fs::rename(&library, libraries.join(&other)).unwrap();
            fs::rename(&checksum, &sum).unwrap();
            assert_eq!(load().err().as_deref(), Some("compile"));
            fs::rename(libraries.join(other), &library).unwrap();
            fs::rename(sum, &checksum).unwrap();
        }
        fs::write(&checksum, "bad").unwrap();
        assert_eq!(load().err().as_deref(), Some("compile"));
        fs::write(&library, "invalid binary").unwrap();
        fs::write(&checksum, library_hash(&library).unwrap()).unwrap();
        assert_eq!(load().err().as_deref(), Some("compile"));
        fs::remove_file(&library).unwrap();
        assert_eq!(load().err().as_deref(), Some("compile"));
        assert_eq!(fs::read_dir(&cache).unwrap().count(), 0);
        let local = resolve_plugin("demo", &dir, &releases, Some(&cache), true, |_, tmp| {
            assert_eq!(tmp.parent(), Some(cache.as_path()));
            assert!(!cache.join(&name).exists());
            build(tmp);
            Ok(())
        }).unwrap().unwrap();
        assert!(local.built);
        assert_eq!(load().unwrap().unwrap().path, cache.join(name));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn release_dirs_discovers_colocated_and_managed_current_releases() {
        use std::fs;
        let root = std::env::temp_dir().join(format!("hexu-ui-rel-dirs-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let prefix = root.join("prefix");
        let opt = prefix.join("opt/hexu");
        let rel = opt.join("paseo-0.23.2-porffor-windows-x64");
        fs::create_dir_all(rel.join("aot-plugins")).unwrap();
        fs::write(rel.join(".hexu-tag"), "hexu-server-v0.23.2-1\n").unwrap();

        // Windows-style text file `current` pointing at sibling release dir.
        fs::write(opt.join("current"), "paseo-0.23.2-porffor-windows-x64\n").unwrap();
        let app_exe = root.join("Applications/hexu.app/Contents/MacOS/hexu-ui");
        fs::create_dir_all(app_exe.parent().unwrap()).unwrap();
        fs::write(&app_exe, "").unwrap();

        let found = release_dirs_from(Some(&app_exe), Some(&prefix), None);
        assert_eq!(found, vec![rel.canonicalize().unwrap()]);

        // Co-located exe beside `.hexu-tag` is returned first and deduplicated.
        let colocated_exe = rel.join("hexu-ui");
        fs::write(&colocated_exe, "").unwrap();
        let colocated = release_dirs_from(Some(&colocated_exe), Some(&prefix), None);
        assert_eq!(colocated, vec![rel.canonicalize().unwrap()]);

        // Reject path traversal inside `current`.
        fs::write(opt.join("current"), "../escape\n").unwrap();
        assert!(release_dirs_from(Some(&app_exe), Some(&prefix), None).is_empty());

        // Reject release directories missing `.hexu-tag`.
        fs::write(opt.join("current"), "paseo-0.23.2-porffor-windows-x64\n").unwrap();
        fs::remove_file(rel.join(".hexu-tag")).unwrap();
        assert!(release_dirs_from(Some(&app_exe), Some(&prefix), None).is_empty());

        fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    #[test]
    #[ignore = "requires HEXU_UI_TEST_RELEASE pointing to the precompiled release"]
    fn load_staged_plugins_without_porffor() {
        let root = PathBuf::from(std::env::var_os("HEXU_UI_TEST_RELEASE").unwrap());
        let releases = [root.clone()];
        let mut plugins = Vec::new();
        for dir in std::fs::read_dir(root.join("plugins")).unwrap() {
            let dir = dir.unwrap().path();
            if find_client_entry(&dir).is_none() {
                continue;
            }
            let id = dir.file_name().unwrap().to_str().unwrap();
            let loaded = resolve_plugin(id, &dir, &releases, None, true,
                |_, _| panic!("unexpected compilation of {id}")).unwrap().unwrap();
            assert!(!loaded.built);
            plugins.push((id.to_owned(), loaded.plugin));
        }
        assert!(!plugins.is_empty());
        std::thread::Builder::new().stack_size(PLUGIN_STACK).spawn(move || {
            for (id, plugin) in plugins {
                plugin.eval("{}").unwrap_or_else(|err| panic!("{id}: {err}"));
            }
        }).unwrap().join().unwrap();
    }

    #[test]
    fn a_plugin_folder_is_compiled_for_the_best_ui_it_has() {
        let root = std::env::temp_dir().join(format!("hexu-ui-entry-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("lib")).unwrap();
        let found = || find_client_entry(&root).map(|path| path.strip_prefix(&root).unwrap().to_owned());
        let package = |client: &str| {
            let text = format!(r#"{{"dsh":{{"client":{{}}}},"exports":{{"./client":{{"default":"{client}"}}}}}}"#);
            std::fs::write(root.join("package.json"), text).unwrap();
        };
        std::fs::write(root.join("lib/client.js"), "").unwrap();
        assert_eq!(found(), None);
        package("./lib/client.js");
        assert_eq!(found(), Some("lib/client.js".into()));
        for outside in ["../client.js", "/etc/hostname", "./lib/gone.js"] {
            package(outside);
            assert_eq!(found(), None, "{outside}");
        }
        std::fs::write(root.join("package.json"), r#"{"exports":{"./client":"./lib/client.js"}}"#).unwrap();
        assert_eq!(found(), None, "not a DSH plugin");
        std::fs::write(root.join("index.client.tsx"), "").unwrap();
        assert_eq!(found(), Some("index.client.tsx".into()));
        std::fs::write(root.join("index.hexu.tsx"), "").unwrap();
        assert_eq!(found(), Some("index.hexu.tsx".into()));
        std::fs::remove_file(root.join("index.hexu.tsx")).unwrap();
        std::fs::remove_file(root.join("index.client.tsx")).unwrap();
        let manifest = root.join("paseo-plugin.json");
        std::fs::write(&manifest, r#"{"managerActions":{"test":{"rpc":true}}}"#).unwrap();
        assert_eq!(found(), None, "requires a server entry");
        std::fs::write(root.join("index.server.ts"), "").unwrap();
        assert_eq!(found(), Some("paseo-plugin.json".into()));
        std::fs::write(&manifest, r#"{"managerActions":{"test":{"rpc":true,"hidden":true}}}"#).unwrap();
        assert_eq!(found(), None, "hidden RPCs do not require a bridge");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_replacement_discards_pending_build_results() {
        let mut host = AotPluginHost::default();
        let old: crate::plugins::PluginListItem = serde_json::from_value(serde_json::json!({
            "id": "demo", "enabled": true, "version": "1"
        })).unwrap();
        let mut new = old.clone();
        new.metadata.version = Some("2".into());
        host.entries.entry(old.id.clone()).or_default().status = AotLoadStatus::Compiling;
        host.compiling = 1;
        host.invalidate_changed(&[old], &[new]);
        host.compile_tx.send(CompileResult {
            epoch: 0,
            plugin_id: "demo".into(),
            automatic: true,
            result: Err("stale build".into()),
        }).unwrap();
        assert!(host.poll_compiles(true).is_empty());
        assert!(host.needs_load("demo"));
        assert_eq!(host.compiling(), 0);
    }

    #[test]
    fn a_build_that_finishes_after_plugins_are_disabled_clears_progress_without_loading() {
        use crate::pane::{Changes, Pane};
        let mut state = crate::state::AppState::new(
            String::new(), None, crate::theme::ThemeKind::PaseoDark,
            fastframe_text::detect(), None, AppConfig::default(),
        );
        state.config.experimental_aot_plugins = false;
        let host = &mut state.aot_plugins;
        host.entries.entry("demo".into()).or_default().status = AotLoadStatus::Compiling;
        host.compiling = 1;
        host.compile_tx.send(CompileResult {
            epoch: 0,
            plugin_id: "demo".into(),
            automatic: true,
            result: Ok(None),
        }).unwrap();
        let ctx = egui::Context::default();
        state.changes = Changes::default();
        state.poll_aot_plugins(&ctx, false);
        let mut changed = Changes::default();
        changed.pane(Pane::Conversation);
        assert_eq!(std::mem::take(&mut state.changes), changed);
        assert_eq!(state.aot_plugins.status("demo"), &AotLoadStatus::Idle);
        assert_eq!(state.aot_plugins.compiling(), 0);
        state.poll_aot_plugins(&ctx, false);
        assert_eq!(state.changes, Changes::default());
    }

    #[test]
    fn a_hidden_plugin_that_keeps_asking_waits_for_its_answers() {
        let mut registry = AotPluginHost::default();
        let entry = registry.entries.entry("a".into()).or_default();
        entry.cost = Duration::from_millis(200);
        entry.last_run = Some(Instant::now());
        for _ in 0..QUICK_ANSWERS {
            assert_eq!(registry.answer_wait("a", false), Duration::ZERO);
        }
        assert!(registry.answer_wait("a", false) > Duration::from_secs(3));
        assert_eq!(registry.answer_wait("a", true), Duration::ZERO, "its page is on screen");
        assert_eq!(registry.answer_wait("a", false), Duration::ZERO, "it was just looked at");
        assert_eq!(registry.answer_wait("unknown", false), Duration::ZERO);
    }

    #[test]
    fn a_release_built_from_a_copy_compiles_with_the_tree_it_is_installed_in() {
        let dir = std::env::temp_dir().join(format!("hexu-ui-compiler-script-{}", std::process::id()));
        let [installed, copy, cwd] = ["installed", "copy", "cwd"].map(|name| dir.join(name));
        let script = |root: &Path| root.join("scripts/build-porffor-plugin-so.mjs");
        for root in [&installed, &copy, &cwd] {
            std::fs::create_dir_all(root.join("scripts")).unwrap();
            std::fs::create_dir_all(root.join("native/hexu-ui")).unwrap();
            std::fs::write(script(root), "").unwrap();
        }
        let manifest_dir = copy.join("native/hexu-ui");
        let find = |exe: &Path| {
            let found = compiler_script_in(Some(exe), &[], &manifest_dir, Some(&cwd));
            found.map(|path| path.canonicalize().unwrap())
        };
        let real = |root: &Path| Some(script(root).canonicalize().unwrap());

        let exe = installed.join("native/hexu-ui/target/release/hexu-ui");
        assert_eq!(find(&exe), real(&installed));
        assert_eq!(find(Path::new("/usr/bin/hexu-ui")), real(&copy), "outside any tree");
        std::fs::remove_file(script(&copy)).unwrap();
        assert_eq!(find(Path::new("/usr/bin/hexu-ui")), real(&cwd), "the copy is gone");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_compiler_of_the_installed_hexu_server_is_found() {
        use std::fs;
        let root = std::env::temp_dir().join(format!("hexu-ui-runtime-compiler-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let release = root.join("opt/hexu/release-1");
        let runtime = release.join("plugin-runtime");
        fs::create_dir_all(&runtime).unwrap();
        fs::write(release.join(".hexu-tag"), "hexu-server-v1.0.4\n").unwrap();
        fs::write(root.join("opt/hexu/current"), "release-1\n").unwrap();
        let cwd = root.join("checkout");
        fs::create_dir_all(cwd.join("scripts")).unwrap();
        fs::write(cwd.join("scripts").join(COMPILER_SCRIPT), "").unwrap();
        let none = root.join("none");
        let find = |exe: &Path, cwd: Option<&Path>| {
            let releases = release_dirs_from(Some(exe), Some(&root), None);
            compiler_script_in(Some(exe), &releases, &none, cwd)
        };
        let beside = release.join("hexu-ui");
        fs::write(&beside, "").unwrap();
        let elsewhere = root.join("bin/hexu-ui");
        assert_eq!(find(&beside, None), None, "a server without the compiler");

        let script = runtime.join(COMPILER_SCRIPT);
        fs::write(&script, "").unwrap();
        let script = script.canonicalize().unwrap();
        assert_eq!(find(&beside, None), Some(script.clone()));
        assert_eq!(find(&elsewhere, None), Some(script.clone()), "hexu-ui is not in the release");
        assert_eq!(find(&beside, Some(&cwd)), Some(script), "the current folder comes last");
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(any(all(target_os = "linux", target_arch = "x86_64"), all(target_os = "macos", any(target_arch = "aarch64", target_arch = "x86_64"))))]
    #[test]
    fn the_manager_that_hexu_ui_installs_uses_the_library_of_the_release() {
        use std::fs;
        let root = std::env::temp_dir().join(format!("hexu-ui-manager-aot-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let bundled = Path::new(env!("CARGO_MANIFEST_DIR")).join("bundled-plugins/manager");
        let client = fs::read_to_string(bundled.join("index.client.tsx")).unwrap();
        let installed = root.join("plugins/.hexu-ui/manager");
        let release = root.join("release");
        let shipped = release.join("plugins/manager");
        for (dir, manifest) in [
            (&installed, r#"{"id":"manager","bundleVersion":10}"#),
            (&shipped, r#"{"id":"manager","bundleVersion":9,"media":["assets/a.png"]}"#),
        ] {
            fs::create_dir_all(dir.join("server")).unwrap();
            fs::write(dir.join("index.client.tsx"), &client).unwrap();
            fs::write(dir.join("paseo-plugin.json"), manifest).unwrap();
            fs::write(dir.join("server/settings.ts"), manifest).unwrap();
        }
        let digest = crate::manager::plugin_digest(&shipped).unwrap();
        assert_ne!(crate::manager::plugin_digest(&installed).unwrap(), digest);
        let libraries = release.join("aot-plugins");
        fs::create_dir(&libraries).unwrap();
        let name = library_name("manager", &digest);
        let library = libraries.join(&name);
        let c = root.join("plugin.c");
        fs::write(&c, "void paseo_plugin_eval(void) {} void paseo_plugin_free(void) {}").unwrap();
        let shared = if cfg!(target_os = "macos") { "-dynamiclib" } else { "-shared" };
        assert!(Command::new("cc").args([shared, "-fPIC", "-o"]).arg(&library).arg(&c)
            .status().expect("cc is required for the plugin fixture").success());
        fs::write(libraries.join(format!("{name}.sha256")), library_hash(&library).unwrap()).unwrap();

        let cache = root.join("cache");
        let load = |id: &str, automatic| {
            resolve_plugin(id, &installed, std::slice::from_ref(&release), Some(&cache), automatic,
                |_, _| Err(NO_COMPILER.into())).map(|found| found.unwrap().path)
        };
        for automatic in [true, false] {
            assert_eq!(load("manager", automatic).as_ref(), Ok(&library));
            assert_eq!(load("paseo-manager", automatic).as_ref(), Ok(&library));
        }
        assert!(!cache.exists());
        assert!(load("other", true).is_err(), "only the Manager has two publishers");

        let manifest = installed.join("paseo-plugin.json");
        fs::write(&manifest, r#"{"id":"manager","managerActions":{"a":{}}}"#).unwrap();
        assert!(load("manager", true).is_err(), "other actions");
        fs::write(&manifest, r#"{"id":"manager"}"#).unwrap();
        assert!(load("manager", true).is_ok());
        for source in ["export default () => 1;", "import { a } from \"./shared/a\"; export default a;"] {
            fs::write(installed.join("index.client.tsx"), source).unwrap();
            assert!(load("manager", true).is_err(), "another client");
        }
        fs::write(shipped.join("index.client.tsx"), "import { a } from \"./shared/a\"; export default a;").unwrap();
        assert!(load("manager", true).is_err(), "the imported file can differ");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn without_a_compiler_only_a_request_to_compile_fails_and_says_what_to_install() {
        if find_compiler_script().is_some() {
            return;
        }
        let root = std::env::temp_dir().join(format!("hexu-ui-no-compiler-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("index.client.tsx"), "export default () => {};").unwrap();
        let error = compile_client(&root.join("index.client.tsx"), &root.join("out")).unwrap_err();
        assert!(error.contains("Install hexu-server"), "{error}");
        assert!(!error.contains(".mjs"), "{error}");
        let ctx = egui::Context::default();
        for automatic in [true, false] {
            let mut host = AotPluginHost::default();
            host.start_load("demo".into(), root.clone(), ctx.clone(), automatic).unwrap();
            let started = Instant::now();
            let done = loop {
                let done = host.poll_compiles(true);
                if !done.is_empty() {
                    break done;
                }
                assert!(started.elapsed() < Duration::from_secs(5), "the load did not finish");
                std::thread::sleep(Duration::from_millis(5));
            };
            let expected = if automatic { Ok(None) } else { Err(NO_COMPILER.to_owned()) };
            assert_eq!(done, [("demo".to_owned(), expected)]);
            assert!(!host.needs_load("demo"), "it does not try again on every frame");
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn versions_change_only_with_their_part() {
        let read = |root: serde_json::Value| {
            serde_json::from_str::<serde_json::Value>(&input_with_versions(&root)).unwrap()
        };
        let before = read(serde_json::json!({"agents": [1], "theme": {"a": "\"x\""}, "now": 1}));
        let after = read(serde_json::json!({"agents": [2], "theme": {"a": "\"x\""}, "now": 2}));
        assert_eq!(before["theme"], serde_json::json!({"a": "\"x\""}));
        assert_eq!(before["versions"]["theme"], after["versions"]["theme"]);
        assert_ne!(before["versions"]["agents"], after["versions"]["agents"]);
        assert!(before["versions"].get("now").is_none());
        assert_eq!(read(serde_json::json!({})), serde_json::json!({"versions": {}}));
    }

    fn node(value: serde_json::Value) -> PluginUiNode {
        serde_json::from_value(value).expect("node")
    }

    fn measured(check: impl Fn(&mut Ui)) {
        let ctx = egui::Context::default();
        ctx.set_fonts(fastframe_fonts::FontSetup::default().definitions());
        ctx.run_ui(egui::RawInput::default(), |ui| check(ui))
            .drop_without_applying_deltas();
    }

    #[test]
    fn colours_reach_a_plugin_as_they_look() {
        let p = Palette::for_theme(crate::theme::ThemeKind::Light);
        assert!(p.border.a() < 255);
        let border = opaque(&p, p.border);
        assert_eq!(border.a(), 255);
        assert!(crate::theme::contrast(border, p.surface0) < 1.5, "{border:?}");
    }

    #[test]
    fn a_fragment_takes_the_gap_around_it() {
        let p = Palette::for_theme(crate::theme::ThemeKind::Light);
        let bar = serde_json::json!({
            "kind": "vstack", "style": { "height": 10.0, "backgroundColor": "#000000" }
        });
        let fragment = serde_json::json!({ "kind": "vstack", "children": [bar, bar] });
        let stack = node(serde_json::json!({
            "kind": "vstack", "style": { "gap": 16.0 }, "children": [bar, fragment]
        }));
        measured(|ui| {
            assert_eq!(node_size(ui, &p, &stack, 300.0, 0.0).y, 3.0 * 10.0 + 2.0 * 16.0);
        });
    }

    #[test]
    fn a_child_hanging_over_its_row_does_not_widen_it() {
        let p = Palette::for_theme(crate::theme::ThemeKind::Light);
        let card = |margin: f32| {
            serde_json::json!({
                "kind": "vstack",
                "style": {
                    "width": 100.0, "height": 20.0, "marginRight": margin, "backgroundColor": "#ff0000",
                },
            })
        };
        let row = |last: f32| {
            node(serde_json::json!({
                "kind": "hstack",
                "style": { "gap": 10.0 },
                "children": [card(0.0), card(last)],
            }))
        };
        measured(|ui| {
            let shown = |ui: &mut Ui, tree: &PluginUiNode| {
                let area = Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(400.0, 100.0));
                let mut ui = ui.new_child(UiBuilder::new().max_rect(area));
                render_plugin_ui_tree(&mut ui, &p, tree);
                ui.min_rect().width()
            };
            assert_eq!(shown(ui, &row(0.0)), 210.0);
            assert_eq!(shown(ui, &row(-10.0)), 200.0);
        });
    }

    #[test]
    fn cards_side_by_side_are_equally_high() {
        let p = Palette::for_theme(crate::theme::ThemeKind::Light);
        let card = |lines: usize| {
            serde_json::json!({
                "kind": "vstack",
                "style": { "width": 100.0, "backgroundColor": "#ff0000", "borderRadius": 8.0 },
                "children": vec![serde_json::json!({ "kind": "text", "text": "line" }); lines],
            })
        };
        let tree = node(serde_json::json!({
            "kind": "hstack", "style": { "gap": 10.0 }, "children": [card(1), card(4)],
        }));
        let ctx = egui::Context::default();
        ctx.set_fonts(fastframe_fonts::FontSetup::default().definitions());
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            render_plugin_ui_tree(ui, &p, &tree);
        });
        let heights: Vec<f32> = std::mem::take(&mut output.shapes)
            .into_iter()
            .filter_map(|shape| match shape.shape {
                egui::Shape::Rect(rect) if rect.fill == Color32::RED => Some(rect.rect.height()),
                _ => None,
            })
            .collect();
        output.drop_without_applying_deltas();
        assert_eq!(heights.len(), 2);
        assert_eq!(heights[0], heights[1]);
    }

    #[test]
    fn a_field_keeps_the_focus_when_what_is_around_it_changes() {
        let p = Palette::for_theme(crate::theme::ThemeKind::Light);
        let style = serde_json::json!({ "borderWidth": 1.0, "borderColor": "#ff0000" });
        let field = serde_json::json!({
            "kind": "input", "inputId": "i_0", "value": "", "style": style,
        });
        let line = serde_json::json!({ "kind": "text", "text": "line" });
        let part = serde_json::json!({ "kind": "vstack", "children": [field.clone(), line.clone()] });
        let trees = [
            serde_json::json!({ "kind": "vstack", "children": [part, line.clone()] }),
            serde_json::json!({ "kind": "vstack", "children": [line, field] }),
        ]
        .map(node);
        let ctx = egui::Context::default();
        ctx.set_fonts(fastframe_fonts::FontSetup::default().definitions());
        let frame = |tree: &PluginUiNode, events: Vec<egui::Event>| {
            let mut event = None;
            ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
                event = render_plugin_ui_tree(ui, &p, tree);
            })
            .drop_without_applying_deltas();
            event
        };
        let tab = egui::Event::Key {
            key: egui::Key::Tab,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        frame(&trees[0], vec![tab]);
        frame(&trees[0], Vec::new());
        for tree in [&trees[0], &trees[1], &trees[1]] {
            let typed = frame(tree, vec![egui::Event::Text("a".into())]);
            assert!(matches!(typed, Some(PluginUiEvent::InputChanged { value, .. }) if value == "a"));
        }
    }

    #[test]
    fn a_box_that_hides_overflow_shows_its_text_at_the_end_of_a_page() {
        let p = Palette::for_theme(crate::theme::ThemeKind::Light);
        let tree = |height: serde_json::Value| {
            node(serde_json::json!({
                "kind": "vstack",
                "style": { "overflowHidden": true, "height": height },
                "children": [{ "kind": "text", "text": "Nothing stale" }],
            }))
        };
        let is_whole = |height: serde_json::Value| {
            let tree = tree(height);
            let ctx = egui::Context::default();
            ctx.set_fonts(fastframe_fonts::FontSetup::default().definitions());
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                let area = Rect::from_min_size(Pos2::new(0.0, 100.0), Vec2::new(300.0, 4.0));
                let mut ui = ui.new_child(UiBuilder::new().max_rect(area));
                render_plugin_ui_tree(&mut ui, &p, &tree);
            });
            let whole = std::mem::take(&mut output.shapes).into_iter().find_map(|shape| {
                let rect = shape.shape.visual_bounding_rect();
                matches!(shape.shape, egui::Shape::Text(_))
                    .then(|| shape.clip_rect.contains_rect(rect))
            });
            output.drop_without_applying_deltas();
            whole.expect("text")
        };
        assert!(is_whole(serde_json::Value::Null));
        assert!(!is_whole(serde_json::json!(6.0)));
    }

    /// Test host with `running` in-flight runs and a completion helper.
    fn host_with_runs(running: usize) -> (AotPluginHost, impl Fn(&AotPluginHost, u64, &str)) {
        let mut host = AotPluginHost::default();
        let entry = host.entries.entry("p".into()).or_default();
        entry.status = AotLoadStatus::Loaded;
        entry.running = running;
        let end = |host: &AotPluginHost, epoch: u64, text: &str| {
            let output = serde_json::json!({
                "screens": [{ "id": "s", "title": "S", "tree": {
                    "kind": "input", "inputId": "i_0", "value": text,
                }}],
                "effects": [{ "kind": "toast", "message": text }],
            });
            let _ = host.done_tx.send(RunResult {
                plugin_id: "p".into(),
                epoch,
                cost: Duration::from_millis(50),
                output: Ok(serde_json::from_value(output).expect("output")),
            });
        };
        (host, end)
    }

    fn shown_text(host: &AotPluginHost) -> &str {
        match &host.output_for("p").expect("output").screens[0].tree {
            PluginUiNode::Input { value, .. } => value,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_result_of_an_earlier_library_is_dropped() {
        let (mut host, end) = host_with_runs(1);
        host.entries.get_mut("p").expect("entry").drop_library();
        end(&host, 0, "old");
        assert!(host.poll_runs().is_empty());
        assert!(host.output_for("p").is_none());
        end(&host, 1, "new");
        assert_eq!(host.poll_runs().len(), 1);
        assert_eq!(shown_text(&host), "new");
    }

    #[test]
    fn typed_text_stays_while_the_plugin_is_behind() {
        let (mut host, end) = host_with_runs(1);
        end(&host, 0, "");
        host.poll_runs();
        let ctx = egui::Context::default();
        let typed = |text: &str| PluginUiEvent::InputChanged { id: "i_0".into(), value: text.into() };
        host.run_now("p", "{}".into(), Some(&typed("ab")), &ctx);
        assert_eq!(shown_text(&host), "ab");
        // Two runs are out, and the first knows only the first letter.
        host.entries.get_mut("p").expect("entry").running = 2;
        end(&host, 0, "a");
        host.poll_runs();
        assert_eq!(shown_text(&host), "ab");
        end(&host, 0, "AB");
        host.poll_runs();
        assert_eq!(shown_text(&host), "AB");
    }

    #[test]
    fn a_slow_plugin_rests_unless_the_user_waits() {
        let (mut host, end) = host_with_runs(1);
        end(&host, 0, "");
        host.poll_runs();
        let ctx = egui::Context::default();
        let entry = host.entries.get_mut("p").expect("entry");
        entry.last_run = Some(Instant::now());
        assert_eq!(entry.rest(), Duration::from_secs(1));
        let input: Arc<str> = "{}".into();
        let wait = host.run_due(&input, false, None, &ctx).expect("a rest");
        assert!(wait > Duration::from_millis(500), "{wait:?}");
        assert_eq!(host.run_due(&input, true, None, &ctx), None);
        assert_eq!(host.entries["p"].last_input_hash, hash_str(&input));
    }

    #[test]
    fn a_screen_that_is_not_open_keeps_its_last_content() {
        let (mut host, end) = host_with_runs(1);
        end(&host, 0, "content");
        host.poll_runs();
        let output = serde_json::json!({ "screens": [
            { "id": "s", "title": "New title", "asleep": true },
            { "id": "t", "title": "T", "asleep": true },
        ] });
        let _ = host.done_tx.send(RunResult {
            plugin_id: "p".into(),
            epoch: 0,
            cost: Duration::ZERO,
            output: Ok(serde_json::from_value(output).expect("output")),
        });
        host.poll_runs();
        assert_eq!(shown_text(&host), "content");
        let screens = &host.output_for("p").expect("output").screens;
        assert_eq!(screens[0].title, "New title");
        assert!(screens[1].tree.is_effectively_empty());
    }

    #[test]
    fn a_timer_wakes_a_plugin_and_a_hidden_one_later() {
        let (mut host, _) = host_with_runs(0);
        let ctx = egui::Context::default();
        let input: Arc<str> = "{}".into();
        let entry = host.entries.get_mut("p").expect("entry");
        entry.last_input_hash = hash_str(&input);
        assert_eq!(host.run_due(&input, false, Some("p"), &ctx), None);
        let entry = host.entries.get_mut("p").expect("entry");
        entry.last_run = Some(Instant::now());
        entry.wake = Some(Instant::now() + Duration::from_secs(1));
        let open = host.run_due(&input, false, Some("p"), &ctx).expect("a wait");
        let hidden = host.run_due(&input, false, None, &ctx).expect("a wait");
        assert!(open <= Duration::from_secs(1), "{open:?}");
        assert!(hidden > Duration::from_secs(4), "{hidden:?}");
    }

    #[test]
    fn a_whole_row_and_what_lies_over_it_are_two_buttons() {
        let p = Palette::for_theme(crate::theme::ThemeKind::Light);
        let row = node(serde_json::json!({ "kind": "vstack", "style": {}, "children": [
            { "kind": "pressable", "actionId": "row", "style": {
                "flexDirection": "row", "paddingTop": 16.0, "paddingBottom": 16.0,
            }, "children": [
                { "kind": "vstack", "style": { "flex": 1.0, "gap": 4.0 }, "children": [
                    { "kind": "text", "text": "Name", "numberOfLines": 1 },
                    { "kind": "text", "text": "Text ".repeat(200), "numberOfLines": 1 },
                ] },
                { "kind": "vstack", "style": { "width": 32.0 } },
                { "kind": "vstack", "style": {}, "children": [{ "kind": "icon", "name": "ChevronRight" }] },
            ] },
            { "kind": "vstack", "style": {
                "absolute": true, "top": 0.0, "bottom": 0.0, "right": 20.0, "justifyContent": "center",
            }, "children": [
                { "kind": "pressable", "actionId": "copy", "style": { "width": 32.0, "height": 32.0 },
                  "children": [{ "kind": "icon", "name": "Copy" }] },
            ] },
        ] }));
        let ctx = egui::Context::default();
        ctx.set_fonts(fastframe_fonts::FontSetup::default().definitions());
        let area = Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(400.0, 300.0));
        let mut height = 0.0;
        let mut click = |at: Option<egui::Pos2>| {
            let mut shown = None;
            for pressed in [None, Some(true), Some(false)] {
                let mut input = egui::RawInput {
                    screen_rect: Some(area),
                    ..Default::default()
                };
                if let Some(pos) = at {
                    input.events.push(egui::Event::PointerMoved(pos));
                    input.events.extend(pressed.map(|pressed| egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    }));
                }
                ctx.run_ui(input, |ui| {
                    let mut ui = ui.new_child(UiBuilder::new().max_rect(area));
                    shown = render_plugin_ui_tree(&mut ui, &p, &row).or(shown.take());
                    assert_eq!(ui.min_rect().width(), 400.0);
                    height = ui.min_rect().height();
                    assert_eq!(height, node_size(&ui, &p, &row, 400.0, 0.0).y);
                })
                .drop_without_applying_deltas();
            }
            shown
        };
        click(None);
        let pressed = |id: &str| Some(PluginUiEvent::Press(id.to_owned()));
        assert_eq!(click(Some(egui::pos2(100.0, 20.0))), pressed("row"));
        // 32 wide and 20 from the right, half way down.
        assert_eq!(click(Some(egui::pos2(364.0, 34.0))), pressed("copy"));
        assert!(height > 60.0, "{height}");
    }

    #[test]
    fn a_search_icon_over_an_input_makes_a_search_field() {
        let input = serde_json::json!({ "kind": "input", "inputId": "i_0", "style": { "paddingLeft": 34.0 } });
        let icon = serde_json::json!({
            "kind": "vstack", "style": { "absolute": true, "left": 13.0 },
            "children": [{ "kind": "icon", "name": "Search" }],
        });
        let found = |children: serde_json::Value| {
            let children: Vec<PluginUiNode> = serde_json::from_value(children).expect("children");
            overlaid_search_input(&children).is_some()
        };
        let boxed = serde_json::json!({ "kind": "vstack", "children": [input] });
        assert!(found(serde_json::json!([input, icon])));
        assert!(found(serde_json::json!([boxed, icon])));
        assert!(!found(serde_json::json!([input])));
        assert!(!found(serde_json::json!([input, input, icon])));
    }

    #[test]
    fn a_flexible_child_gets_the_rest_of_its_row() {
        let p = Palette::for_theme(crate::theme::ThemeKind::Light);
        let row = [
            node(serde_json::json!({ "kind": "input", "inputId": "i", "style": { "flex": 1.0 } })),
            node(serde_json::json!({
                "kind": "pressable", "children": [{ "kind": "icon", "name": "Copy" }]
            })),
        ];
        measured(|ui| {
            let widths = row_widths(ui, &p, &row, 10.0, 300.0);
            assert_eq!(widths, [300.0 - CONTROL_HEIGHT - 10.0, CONTROL_HEIGHT]);
        });
    }

    #[test]
    fn a_plugin_button_becomes_one_of_the_app() {
        let p = Palette::for_theme(crate::theme::ThemeKind::Light);
        let kind = |fill: Option<&str>, ink: &str| {
            let children = [node(serde_json::json!({
                "kind": "text", "text": "Go", "style": { "color": ink }
            }))];
            let style = PluginStyle {
                background_color: fill.map(str::to_owned),
                ..Default::default()
            };
            app_button(&p, &children, Some(&style)).map(|(kind, ..)| kind)
        };
        let hex = |c: Color32| {
            let c = opaque(&p, c);
            format!("#{:02x}{:02x}{:02x}", c.r(), c.g(), c.b())
        };
        let danger = hex(p.status_danger);
        assert!(kind(Some(&hex(p.accent)), "#ffffff") == Some(ButtonKind::Primary));
        assert!(kind(Some(&hex(p.surface2)), "#000000") == Some(ButtonKind::Secondary));
        assert!(kind(None, &danger) == Some(ButtonKind::GhostDanger));
        assert!(kind(None, "#000000") == Some(ButtonKind::Ghost));
        assert!(kind(Some("#ff00ff"), "#000000").is_none());
    }

    /// The red boxes that `show` paints in a window of 800 by 600.
    fn red_boxes(ctx: &egui::Context, events: Vec<egui::Event>, mut show: impl FnMut(&mut Ui)) -> Vec<Rect> {
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0));
        let input = egui::RawInput { screen_rect: Some(screen), events, ..Default::default() };
        let mut output = ctx.run_ui(input, |ui| show(ui));
        let shapes = std::mem::take(&mut output.shapes);
        output.drop_without_applying_deltas();
        let red = |shape: egui::epaint::ClippedShape| match shape.shape {
            egui::Shape::Rect(rect) if rect.fill == Color32::RED => Some(rect.rect),
            _ => None,
        };
        shapes.into_iter().filter_map(red).collect()
    }

    #[test]
    fn bars_do_not_move_each_other() {
        let p = Palette::for_theme(crate::theme::ThemeKind::Light);
        let track = |percent: f32| {
            let fill = serde_json::json!({
                "absolute": true, "widthPercent": percent, "height": 6.0, "backgroundColor": "#ff0000",
            });
            serde_json::json!({
                "kind": "vstack", "style": { "height": 6.0 },
                "children": [{ "kind": "vstack", "children": [], "style": fill }],
            })
        };
        let bars = node(serde_json::json!({ "kind": "vstack", "children": [track(20.0), track(60.0)] }));
        let ctx = egui::Context::default();
        for frame in 0..3 {
            crate::motion::tick(f64::from(frame) * 0.016, true);
            let red = red_boxes(&ctx, Vec::new(), |ui| {
                render_plugin_ui_tree(ui, &p, &bars);
            });
            assert_eq!(red.len(), 2, "{red:?}");
            assert_eq!(red[0].left(), red[1].left(), "{red:?}");
            assert!((red[1].width() - 3.0 * red[0].width()).abs() <= 2.0, "{red:?}");
        }
    }

    #[test]
    fn a_dialog_lies_over_the_window_and_escape_closes_it() {
        let p = Palette::for_theme(crate::theme::ThemeKind::Light);
        let red = serde_json::json!({ "height": 40.0, "backgroundColor": "#ff0000" });
        let page = node(serde_json::json!({
            "kind": "vstack", "children": [{
                "kind": "dialog", "title": "Add account", "closeId": "p_1",
                "children": [{ "kind": "vstack", "style": red }],
            }],
        }));
        let ctx = egui::Context::default();
        ctx.set_fonts(fastframe_fonts::FontSetup::default().definitions());
        ctx.all_styles_mut(|style| style.animation_time = 0.0);
        let frame = |events: Vec<egui::Event>| {
            let mut event = None;
            let mut height = 0.0;
            let red = red_boxes(&ctx, events, |ui| {
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                let top = ui.cursor().top();
                event = render_plugin_ui_tree(ui, &p, &page);
                height = ui.cursor().top() - top;
            });
            assert_eq!(height, 0.0, "a dialog takes no room in the page");
            (event, red.first().copied())
        };
        assert!(!is_dialog_open(&ctx));
        for _ in 0..3 {
            assert_eq!(frame(Vec::new()).0, None);
        }
        assert!(is_dialog_open(&ctx));
        let content = frame(Vec::new()).1.expect("content");
        assert_eq!(content.width(), 480.0);
        assert!((content.center().x - 400.0).abs() <= 1.0, "{content:?}");
        assert!((content.center().y - 322.0).abs() <= 1.0, "{content:?}");
        let escape = egui::Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        assert_eq!(frame(vec![escape]).0, Some(PluginUiEvent::Press("p_1".into())));
    }

    #[test]
    fn the_first_field_of_a_dialog_has_the_focus_each_time_it_opens() {
        let p = Palette::for_theme(crate::theme::ThemeKind::Light);
        let dialog = |title: &str, children: serde_json::Value| {
            node(serde_json::json!({ "kind": "dialog", "title": title, "closeId": "p_1", "children": children }))
        };
        let choice = dialog("Add account", serde_json::json!([{ "kind": "text", "text": "API key" }]));
        let field = serde_json::json!([{ "kind": "input", "inputId": "i_name:1", "autoFocus": true }]);
        let form = dialog("Add API account", field);
        let ctx = egui::Context::default();
        ctx.set_fonts(fastframe_fonts::FontSetup::default().definitions());
        let show = |shown: Option<&PluginUiNode>| {
            for _ in 0..4 {
                red_boxes(&ctx, Vec::new(), |ui| {
                    if let Some(shown) = shown {
                        render_plugin_ui_tree(ui, &p, shown);
                    }
                });
            }
            ctx.memory(|m| m.focused()).is_some()
        };
        for _ in 0..2 {
            assert!(!show(Some(&choice)));
            assert!(show(Some(&form)));
            assert!(!show(None));
        }
    }

    #[test]
    fn a_choice_with_a_line_under_its_title_is_a_box_around_both() {
        let p = Palette::for_theme(crate::theme::ThemeKind::Light);
        let choice = node(serde_json::json!({
            "kind": "pressable", "actionId": "p_1",
            "style": {
                "flexDirection": "row", "paddingTop": 12.0, "paddingBottom": 12.0, "paddingLeft": 12.0,
                "paddingRight": 12.0, "borderWidth": 1.0, "backgroundColor": "#ff0000",
            },
            "children": [{
                "kind": "vstack", "style": { "flex": 1.0, "gap": 4.0 },
                "children": [{ "kind": "text", "text": "API key" }, { "kind": "text", "text": "Billed per use." }],
            }],
        }));
        let mut want = Vec2::ZERO;
        let red = red_boxes(&egui::Context::default(), Vec::new(), |ui| {
            let area = Rect::from_min_size(Pos2::ZERO, Vec2::new(480.0, 100.0));
            let mut ui = ui.new_child(UiBuilder::new().max_rect(area));
            want.y = node_size(&ui, &p, &choice, 480.0, 0.0).y;
            render_plugin_ui_tree(&mut ui, &p, &choice);
        });
        assert_eq!(red.len(), 1, "{red:?}");
        assert!((red[0].width() - 480.0).abs() <= 2.0, "{red:?}");
        assert!(red[0].height() > 50.0 && (red[0].height() - want.y).abs() <= 2.0, "{red:?} {want:?}");
    }

    #[test]
    fn a_wrapped_text_does_not_end_in_a_single_short_word() {
        let ctx = egui::Context::default();
        ctx.set_fonts(fastframe_fonts::FontSetup::default().definitions());
        let text = "Use a Google Cloud service account. Billed per use; used only when you choose it.";
        let output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let font = text_font(None, false);
            let whole = text_size(ui, text, font.clone()).x;
            let word = text_size(ui, " it.", font.clone()).x;
            // Only the last word falls off the first line.
            let width = whole - word * 0.5;
            let tidy = tidy_width(ui, text, &font, width);
            assert!(tidy < width);
            let galley = wrapped_galley(ui, text, font.clone(), Color32::RED, tidy);
            assert_eq!(galley.rows.len(), 2);
            assert!(galley.rows[1].size.x > 2.0 * word);
            assert_eq!(tidy_width(ui, text, &font, whole + 1.0), whole + 1.0);
            assert_eq!(tidy_width(ui, text, &font, whole * 0.7), whole * 0.7);
        });
        output.drop_without_applying_deltas();
    }

    #[test]
    fn a_table_row_is_as_wide_as_the_table() {
        let p = Palette::for_theme(crate::theme::ThemeKind::Light);
        let row = node(serde_json::json!({
            "kind": "pressable", "actionId": "p_1",
            "style": { "borderWidth": 1.0, "backgroundColor": "#ff0000", "paddingLeft": 12.0, "paddingRight": 12.0 },
            "children": [{
                "kind": "hstack", "style": { "flexDirection": "row", "alignItems": "center" },
                "children": [
                    { "kind": "text", "text": "Work", "numberOfLines": 1, "style": { "flex": 1.0 } },
                    { "kind": "text", "text": "Ready", "style": { "width": 74.0 } },
                    { "kind": "vstack", "style": { "width": 20.0, "height": 9.0, "backgroundColor": "#ff0000" } },
                ],
            }],
        }));
        let red = red_boxes(&egui::Context::default(), Vec::new(), |ui| {
            let area = Rect::from_min_size(Pos2::ZERO, Vec2::new(480.0, 100.0));
            render_plugin_ui_tree(&mut ui.new_child(UiBuilder::new().max_rect(area)), &p, &row);
        });
        assert_eq!(red.len(), 2, "{red:?}");
        assert!((red[0].width() - 480.0).abs() <= 2.0, "{red:?}");
        // The columns end at the right, whatever their texts are.
        assert!((red[1].right() - (480.0 - 13.0)).abs() <= 1.0, "{red:?}");
        assert_eq!(node_width_of_ready(&p), 74.0);
    }

    fn node_width_of_ready(p: &Palette) -> f32 {
        let ready = node(serde_json::json!({ "kind": "text", "text": "Ready", "style": { "width": 74.0 } }));
        let mut width = 0.0;
        let output = egui::Context::default().run_ui(egui::RawInput::default(), |ui| {
            width = node_size(ui, p, &ready, 480.0, 0.0).x;
        });
        output.drop_without_applying_deltas();
        width
    }

    #[test]
    fn a_line_set_much_taller_than_its_text_keeps_that_height() {
        let p = Palette::for_theme(crate::theme::ThemeKind::Light);
        let title = |line: serde_json::Value| {
            node(serde_json::json!({ "kind": "text", "text": "Title", "style": { "fontSize": 14.0, "lineHeight": line } }))
        };
        let output = egui::Context::default().run_ui(egui::RawInput::default(), |ui| {
            let height = |line| node_size(ui, &p, &title(line), 480.0, 0.0).y;
            assert_eq!(height(24.0.into()), 24.0);
            assert_eq!(height(19.0.into()), height(serde_json::Value::Null));
        });
        output.drop_without_applying_deltas();
    }

    #[test]
    fn a_number_stands_at_the_first_line_of_a_long_step() {
        let p = Palette::for_theme(crate::theme::ThemeKind::Light);
        let step = |height: f32| {
            let number = serde_json::json!({ "width": 24.0, "height": 24.0, "backgroundColor": "#ff0000" });
            node(serde_json::json!({
                "kind": "hstack", "style": { "flexDirection": "row" },
                "children": [
                    { "kind": "vstack", "style": number, "children": [{ "kind": "text", "text": "1" }] },
                    { "kind": "vstack", "style": { "height": height, "width": 100.0, "backgroundColor": "#00ff00" } },
                ],
            }))
        };
        let top = |height: f32| {
            let red = red_boxes(&egui::Context::default(), Vec::new(), |ui| {
                let area = Rect::from_min_size(Pos2::ZERO, Vec2::new(480.0, 300.0));
                render_plugin_ui_tree(&mut ui.new_child(UiBuilder::new().max_rect(area)), &p, &step(height));
            });
            red[0].top()
        };
        assert_eq!(top(100.0), 0.0);
        assert_eq!(top(32.0), 4.0);
    }

    #[test]
    fn two_halves_of_an_odd_width_share_a_line() {
        let p = Palette::for_theme(crate::theme::ThemeKind::Light);
        let half = serde_json::json!({
            "kind": "vstack", "style": { "widthPercent": 50.0, "height": 20.0, "backgroundColor": "#ff0000" },
        });
        let row = node(serde_json::json!({
            "kind": "hstack", "style": { "flexDirection": "row", "flexWrap": "wrap" }, "children": [half, half],
        }));
        let red = red_boxes(&egui::Context::default(), Vec::new(), |ui| {
            let area = Rect::from_min_size(Pos2::ZERO, Vec2::new(451.0, 100.0));
            render_plugin_ui_tree(&mut ui.new_child(UiBuilder::new().max_rect(area)), &p, &row);
        });
        assert_eq!(red.len(), 2, "{red:?}");
        assert_eq!(red[0].top(), red[1].top(), "{red:?}");
    }

    #[test]
    fn parts_of_a_text_keep_their_colours() {
        let p = Palette::for_theme(crate::theme::ThemeKind::Light);
        let text = node(serde_json::json!({
            "kind": "text", "text": "77% left", "style": { "color": "#0000ff" },
            "runs": [{ "text": "77%", "color": "#ff0000" }, { "text": " left" }],
        }));
        let ctx = egui::Context::default();
        ctx.set_fonts(fastframe_fonts::FontSetup::default().definitions());
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            render_plugin_ui_tree(ui, &p, &text);
        });
        let shapes = std::mem::take(&mut output.shapes);
        output.drop_without_applying_deltas();
        let shown: Vec<_> = shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some(&text.galley),
                _ => None,
            })
            .collect();
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].text(), "77% left");
        assert_eq!(shown[0].rows.len(), 1);
        let colors: Vec<_> = shown[0].job.sections.iter().map(|part| part.format.color).collect();
        assert_eq!(colors, [Color32::RED, Color32::BLUE]);
    }

    #[test]
    fn a_popover_is_shown_above_its_item_until_a_click_outside() {
        let p = Palette::for_theme(crate::theme::ThemeKind::Light);
        let item: AotPluginScreen = serde_json::from_value(serde_json::json!({
            "id": "account",
            "tree": { "kind": "pill", "label": "Work", "actionId": "p_0" },
            "popover": { "kind": "vstack", "style": { "height": 40.0, "backgroundColor": "#ff0000" } },
            "closeId": "p_1",
        }))
        .expect("item");
        let ctx = egui::Context::default();
        ctx.set_fonts(fastframe_fonts::FontSetup::default().definitions());
        // A popup that fades in has no plain red yet.
        ctx.all_styles_mut(|style| style.animation_time = 0.0);
        let pill = Pos2::new(120.0, 510.0);
        let frame = |events: Vec<egui::Event>| {
            let mut event = None;
            let red = red_boxes(&ctx, events, |ui| {
                let area = Rect::from_min_max(Pos2::new(100.0, 500.0), ui.max_rect().max);
                let mut ui = ui.new_child(UiBuilder::new().max_rect(area));
                event = show_composer_item(&mut ui, &p, &item);
            });
            (event, red.first().copied())
        };
        let button = |pressed| egui::Event::PointerButton {
            pos: pill,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        for _ in 0..3 {
            assert_eq!(frame(Vec::new()).0, None);
        }
        let popover = frame(vec![egui::Event::PointerMoved(pill)]).1.expect("popover");
        assert!(popover.bottom() < 500.0, "{popover:?}");
        assert!(popover.width() > 300.0, "{popover:?}");
        assert_eq!(frame(vec![button(true)]).0, None);
        // The pill's own action would open the popover again.
        assert_eq!(frame(vec![button(false)]).0, Some(PluginUiEvent::Press("p_1".into())));
    }

    #[test]
    fn a_footer_icon_runs_its_action_and_opens_its_popover_above() {
        let p = Palette::for_theme(crate::theme::ThemeKind::Light);
        let ctx = egui::Context::default();
        ctx.set_fonts(fastframe_fonts::FontSetup::default().definitions());
        ctx.all_styles_mut(|style| style.animation_time = 0.0);
        let at = Pos2::new(120.0, 510.0);
        let frame = |popover: bool, events: Vec<egui::Event>| {
            let mut item = serde_json::json!({
                "id": "yolo",
                "tree": { "kind": "pill", "icon": "Zap", "label": "YOLO", "actionId": "p_0", "active": true,
                    "badge": "ON", "tone": "warning" },
            });
            if popover {
                item["popover"] = serde_json::json!(
                    { "kind": "vstack", "style": { "height": 40.0, "backgroundColor": "#ff0000" } });
                item["closeId"] = "p_1".into();
            }
            let item: AotPluginScreen = serde_json::from_value(item).expect("item");
            let mut event = None;
            let red = red_boxes(&ctx, events, |ui| {
                event = show_footer_icon(ui, &p, &item, at, egui::Id::unique("icon"));
            });
            (event, red.first().copied())
        };
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let press = |id: &str| Some(PluginUiEvent::Press(id.into()));
        frame(false, Vec::new());
        frame(false, vec![egui::Event::PointerMoved(at)]);
        assert_eq!(frame(false, vec![button(true)]).0, None);
        assert_eq!(frame(false, vec![button(false)]).0, press("p_0"));
        for _ in 0..3 {
            assert_eq!(frame(true, Vec::new()).0, None);
        }
        let popover = frame(true, Vec::new()).1.expect("popover");
        assert!(popover.bottom() < at.y - 12.0, "{popover:?}");
        assert_eq!(frame(true, vec![button(true)]).0, None);
        assert_eq!(frame(true, vec![button(false)]).0, press("p_1"));
    }

    #[test]
    fn choices_that_share_a_row_have_the_same_size() {
        let p = Palette::for_theme(crate::theme::ThemeKind::PaseoDark);
        let ctx = egui::Context::default();
        ctx.set_fonts(fastframe_fonts::FontSetup::default().definitions());
        let choice = |label: &str, fill: &str| {
            serde_json::json!({ "kind": "pressable", "actionId": label, "style": {
                "flex": 1.0, "alignItems": "center", "minHeight": 34.0, "borderRadius": 999.0, "backgroundColor": fill,
            }, "children": [{ "kind": "text", "text": label }] })
        };
        let page = format!("#{:02x}{:02x}{:02x}", p.surface0.r(), p.surface0.g(), p.surface0.b());
        let selected = |index: usize| {
            let choices: Vec<_> = ["15m", "30m", "Always"].iter().enumerate()
                .map(|(i, label)| choice(label, if i == index { "#ff0000" } else { &page }))
                .collect();
            let row = node(serde_json::json!({ "kind": "hstack", "children": choices,
                "style": { "flexDirection": "row", "gap": 8.0 } }));
            let boxes = red_boxes(&ctx, Vec::new(), |ui| {
                ui.set_width(316.0);
                render_plugin_ui_tree(ui, &p, &row);
            });
            boxes.first().expect("the selected choice").size()
        };
        assert_eq!(selected(0), Vec2::new(100.0, ui_row(CONTROL_HEIGHT)));
        assert_eq!(selected(0), selected(2));
    }

    #[test]
    fn a_menu_stays_open_when_the_plugin_draws_again() {
        let p = Palette::for_theme(crate::theme::ThemeKind::Light);
        let layout = |action: &str| {
            node(serde_json::json!({
                "kind": "select", "id": "screen:0/layout", "label": "Layout", "value": "cards",
                "options": [
                    { "value": "cards", "label": "Cards", "actionId": action },
                    { "value": "table", "label": "Table", "actionId": "p_9" },
                ],
            }))
        };
        let ctx = egui::Context::default();
        ctx.set_fonts(fastframe_fonts::FontSetup::default().definitions());
        let frame = |action: &str, events: Vec<egui::Event>| {
            red_boxes(&ctx, events, |ui| {
                render_plugin_ui_tree(ui, &p, &layout(action));
            });
            egui::Popup::is_any_open(&ctx)
        };
        let pos = Pos2::new(20.0, 14.0);
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame("p_1", Vec::new());
        frame("p_1", vec![egui::Event::PointerMoved(pos), button(true)]);
        assert!(frame("p_1", vec![button(false)]));
        frame("p_2", Vec::new());
        assert!(frame("p_2", Vec::new()));
    }

    #[test]
    fn parses_declarative_plugin_ui_tree() {
        let raw = r#"{"screens":[{"id":"demo","title":"Demo","tree":{"kind":"vstack","children":[{"kind":"text","text":"Hi","bold":true},{"kind":"badge","text":"AOT"},{"kind":"button","label":"Run","actionId":"run"}]}}]}"#;
        let out: AotPluginOutput = serde_json::from_str(raw).expect("valid tree");
        assert_eq!(out.screens.len(), 1);
        assert_eq!(out.screens[0].id, "demo");
    }

    #[test]
    fn nav_icon_finds_nested_sidebar_row_icon_and_trailing_count() {
        let out: AotPluginOutput = serde_json::from_value(serde_json::json!({
            "sidebarItems": [{
                "id": "tasks",
                "title": "Tasks",
                "tree": {
                    "kind": "vstack",
                    "children": [{
                        "kind": "hstack",
                        "children": [
                            { "kind": "icon", "name": "SquareKanban" },
                            { "kind": "text", "text": "Tasks" },
                            { "kind": "badge", "text": "4" }
                        ]
                    }]
                }
            }]
        }))
        .expect("valid output");
        assert_eq!(out.nav_icon(), Icon::SquareKanban);
        assert_eq!(out.nav_trailing_count(), 4);
    }

    #[test]
    fn wrapped_icon_buttons_and_absolute_overlays_behave_like_react_native() {
        let p = Palette::for_theme(crate::theme::ThemeKind::Light);
        let wrapped_icon = [node(serde_json::json!({
            "kind": "vstack",
            "children": [{ "kind": "icon", "name": "ListFilter", "size": 15 }]
        }))];
        assert_eq!(lone_icon(&wrapped_icon), Some((Icon::ListFilter, None)));

        let wrapped_btn = [
            node(serde_json::json!({
                "kind": "vstack",
                "children": [{ "kind": "icon", "name": "CalendarDays", "size": 13 }]
            })),
            node(serde_json::json!({ "kind": "text", "text": "Plan" })),
        ];
        assert_eq!(
            app_button(&p, &wrapped_btn, None),
            Some((ButtonKind::Ghost, Some(Lead::Icon(Icon::CalendarDays)), "Plan"))
        );
        // A spinner takes the icon's place, so the button keeps its width.
        let busy = [
            node(serde_json::json!({ "kind": "spinner", "size": 14 })),
            node(serde_json::json!({ "kind": "text", "text": "Plan" })),
        ];
        assert_eq!(app_button(&p, &busy, None), Some((ButtonKind::Ghost, Some(Lead::Spinner), "Plan")));

        let track = node(serde_json::json!({
            "kind": "vstack",
            "style": { "height": 6.0, "borderRadius": 3.0 },
            "children": [
                { "kind": "vstack", "children": [], "style": { "absolute": true, "widthPercent": 100.0, "height": 6.0, "backgroundColor": "#666666", "opacity": 0.18 } },
                { "kind": "vstack", "children": [], "style": { "absolute": true, "widthPercent": 42.0, "height": 6.0, "backgroundColor": "#12659b" } }
            ]
        }));
        let hidden = node(serde_json::json!({
            "kind": "vstack",
            "style": { "hidden": true },
            "children": [{ "kind": "text", "text": "Should be hidden" }]
        }));
        measured(|ui| {
            assert_eq!(node_size(ui, &p, &track, 300.0, 0.0).y, 6.0);
            assert_eq!(node_size(ui, &p, &hidden, 300.0, 0.0), Vec2::ZERO);
        });
    }

    #[test]
    fn short_badges_pills_and_card_pitch_stay_on_whole_pixels() {
        let p = Palette::for_theme(crate::theme::ThemeKind::Light);
        let pill = node(serde_json::json!({
            "kind": "pill",
            "icon": "CircleUserRound",
            "label": "work · 12%"
        }));
        let select_obj = node(serde_json::json!({
            "kind": "select",
            "label": "Antigravity account",
            "value": "[object Object]",
            "display": "work · 12%",
            "icon": "CircleUserRound",
            "options": []
        }));
        assert_eq!(
            select_display_text("[object Object]", Some("work · 12%"), &[]),
            "work · 12%"
        );
        assert_eq!(select_display_text("[object Object]", None, &[]), "");

        let card = node(serde_json::json!({
            "kind": "vstack",
            "style": {
                "paddingTop": 14.0,
                "paddingBottom": 14.0,
                "paddingLeft": 14.0,
                "paddingRight": 14.0,
                "borderWidth": 1.0,
                "borderRadius": 10.0,
                "gap": 4.0
            },
            "children": [
                { "kind": "text", "text": "/fix", "bold": true, "numberOfLines": 1, "style": { "fontSize": 16.0 } },
                { "kind": "text", "text": "Fix all warnings", "muted": true, "numberOfLines": 1 }
            ]
        }));
        measured(|ui| {
            assert_eq!(node_size(ui, &p, &pill, 300.0, 0.0).y, ui_row(CONTROL_HEIGHT));
            assert_eq!(node_size(ui, &p, &select_obj, 300.0, 0.0).y, ui_row(CONTROL_HEIGHT));
            let card_h = node_size(ui, &p, &card, 600.0, 0.0).y;
            assert_eq!(card_h.fract(), 0.0, "card height must be whole pixels: {card_h}");
            for short in ["Max", "Default", "60%", "12%"] {
                let t = node(serde_json::json!({ "kind": "text", "text": short, "style": { "fontSize": 12.0 } }));
                let sz = node_size(ui, &p, &t, 120.0, 0.0);
                let lh = line_height(ui, &text_font(t.style(), false));
                assert_eq!(sz.y, lh, "{short} wrapped unexpectedly");
            }
        });
    }

    #[test]
    fn segmented_tab_strips_and_badge_tones_are_recognized() {
        let p = Palette::for_theme(crate::theme::ThemeKind::PaseoDark);
        let hex = |c: Color32| {
            let c = opaque(&p, c);
            format!("#{:02x}{:02x}{:02x}", c.r(), c.g(), c.b())
        };
        let danger = PluginStyle {
            background_color: Some(hex(p.status_danger)),
            ..Default::default()
        };
        let success = PluginStyle {
            color: Some(hex(p.status_success)),
            ..Default::default()
        };
        let warning = PluginStyle {
            background_color: Some(hex(p.status_warning)),
            ..Default::default()
        };
        let neutral = PluginStyle {
            background_color: Some(hex(p.surface2)),
            ..Default::default()
        };
        assert_eq!(badge_tone(&p, Some(&danger)), Tone::Danger);
        assert_eq!(badge_tone(&p, Some(&success)), Tone::Success);
        assert_eq!(badge_tone(&p, Some(&warning)), Tone::Warning);
        assert_eq!(badge_tone(&p, Some(&neutral)), Tone::Neutral);
        assert_eq!(badge_tone(&p, None), Tone::Info);

        let track_style = PluginStyle {
            background_color: Some(hex(p.surface1)),
            border_width: Some(1.0),
            ..Default::default()
        };
        let tab_a = node(serde_json::json!({
            "kind": "pressable",
            "actionId": "p_1",
            "style": { "backgroundColor": hex(p.surface2), "borderRadius": 6.0 },
            "children": [{ "kind": "text", "text": "Limits" }]
        }));
        let tab_b = node(serde_json::json!({
            "kind": "pressable",
            "actionId": "p_2",
            "children": [{ "kind": "text", "text": "Resume" }]
        }));
        let tabs = [&tab_a, &tab_b];
        assert!(segmented_active(&p, &tabs, Some(&track_style)).is_some());
        // Tabs that share the width of the strip.
        let mut wide = [tab_a.clone(), tab_b.clone()];
        for tab in &mut wide {
            let PluginUiNode::Pressable { style, .. } = tab else { unreachable!() };
            style.get_or_insert_default().flex_grow = Some(1.0);
        }
        let wide: Vec<_> = wide.iter().collect();
        assert!(segmented_active(&p, &wide, Some(&track_style)).is_some());
        // A bare 2-button form footer (e.g. Save + Cancel) is not a segmented strip.
        assert!(segmented_active(&p, &tabs, None).is_none());
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "experimental Porffor .so dlopen suite; build /tmp/paseo-aot-tests/*.so and run with --ignored --test-threads=1"]
    fn dlopens_all_8_real_paseo_plugins_simultaneously() {
        let dir = Path::new("/tmp/paseo-aot-tests");
        let load = |name: &str| {
            let p = dir.join(format!("{name}.so"));
            AotPlugin::load(&p).unwrap_or_else(|e| panic!("dlopen {name}.so: {e}"))
        };

        // Keep all 8 .so libraries loaded simultaneously to verify RTLD_LOCAL + arena isolation.
        let catppuccin = load("catppuccin");
        let diff_watch = load("diff-watch");
        let badges = load("workspace-row-badges");
        let footers = load("chat-footer-items");
        let sidebar = load("sidebar-footer-icons");
        let settings = load("settings");
        let buttons = load("buttons");
        let linear = load("linear");

        // 1. catppuccin
        let cat = catppuccin.eval("{}").expect("catppuccin");
        assert_eq!(cat.themes[0].name, "Catppuccin Mocha");
        assert_eq!(cat.themes[0].colors.get("background").map(String::as_str), Some("#1e1e2e"));

        // 2. diff-watch (Unicode ellipsis on call 1 + live diff subscription on call 2)
        let dw1 = diff_watch
            .eval(r#"{"workspaceId":"ws_1","workspaces":{"ws_1":{"id":"ws_1","directory":"/repo"}}}"#)
            .expect("diff-watch call 1");
        assert!(format!("{:?}", dw1.screens[0].tree).contains("Reading changes…"));
        let dw2 = diff_watch
            .eval(&serde_json::json!({
                "workspaceId": "ws_1",
                "workspaces": { "ws_1": { "id": "ws_1", "directory": "/repo" } },
                "subscriptionEvents": {
                    "diff.watch": [{
                        "type": "changes",
                        "files": [
                            { "path": "src/main.rs", "status": "modified" },
                            { "path": "src/plugin_aot.rs", "status": "added" }
                        ]
                    }]
                }
            }).to_string())
            .expect("diff-watch call 2");
        let dw2_tree = format!("{:?}", dw2.screens[0].tree);
        assert!(dw2_tree.contains("Changes against HEAD"));
        assert!(dw2_tree.contains("2 files changed"));
        assert!(dw2_tree.contains("src/plugin_aot.rs"));
        assert_eq!(dw2.commands[0].id, "open-changes");
        assert!(!dw2.subscriptions.is_empty());

        // 3. workspace-row-badges (3 sequential state transitions)
        let b1 = badges.eval(r#"{"workspaceId":"ws_1","workspaces":{"ws_1":{"status":"needs_input"}}}"#).expect("badges 1");
        assert_eq!(
            b1.badges[0].tree,
            PluginUiNode::Badge {
                text: "Needs input".into(),
                action_id: String::new(),
                style: None,
            }
        );
        let b2 = badges.eval(r#"{"workspaceId":"ws_1","workspaces":{"ws_1":{"status":"failed"}}}"#).expect("badges 2");
        assert_eq!(
            b2.badges[0].tree,
            PluginUiNode::Badge {
                text: "Failed".into(),
                action_id: String::new(),
                style: None,
            }
        );
        let b3 = badges.eval(r#"{"workspaceId":"ws_1","workspaces":{"ws_1":{"status":"done"}}}"#).expect("badges 3");
        assert!(b3.badges.is_empty());

        // 4. chat-footer-items (running -> idle)
        let f1 = footers.eval(r#"{"agentId":"ag_1","agents":{"ag_1":{"status":"running","title":"Fix bug"}}}"#).expect("footers 1");
        assert!(format!("{:?}", f1.chat_footers[0].tree).contains("Fix bug is running"));
        let f2 = footers.eval(r#"{"agentId":"ag_1","agents":{"ag_1":{"status":"idle","title":"Fix bug"}}}"#).expect("footers 2");
        assert!(f2.chat_footers.is_empty());

        // 5. sidebar-footer-icons
        let s1 = sidebar.eval("{}").expect("sidebar-footer-icons");
        assert!(format!("{:?}", s1.screens[0].tree).contains("3 reviews waiting"));
        assert!(!s1.footer_icons.is_empty());

        // 6. settings
        let st1 = settings
            .eval(r#"{"settings":{"display":{"title":"My Monitor","grouping":"project","compact":true}}}"#)
            .expect("settings");
        assert_eq!(st1.screens[0].id, "display");
        assert_eq!(st1.commands.len(), 1);

        // 7. buttons
        let bt1 = buttons.eval("{}").expect("buttons");
        assert!(bt1.commands.len() >= 5);

        // 8. linear
        let ln1 = linear.eval("{}").expect("linear");
        assert_eq!(ln1.attachment_sources.len(), 1);
        assert_eq!(ln1.attachment_sources[0].id, "issues");
        assert_eq!(ln1.attachment_sources[0].name, "Linear issue");
    }
}
