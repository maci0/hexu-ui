use crate::connection::Connection;
use crate::host_layout::host_key;
use crate::local_diff::is_local_daemon;
use crate::theme::ThemeKind;
use crate::theme_list::{ThemeChoice, read_auto_theme};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

pub const DEFAULT_DAEMON_URL: &str = "ws://127.0.0.1:6767/ws";
pub const DEFAULT_SPLIT_PANE_GAP: u8 = 2;
pub const MAX_SPLIT_PANE_GAP: u8 = 12;
pub const DEFAULT_UI_FONT_SIZE: f32 = 14.0;
pub const DEFAULT_CONTENT_FONT_SIZE: f32 = 15.0;
pub const DEFAULT_CODE_FONT_SIZE: f32 = 12.0;
pub const DEFAULT_TERMINAL_FONT_SIZE: f32 = 13.0;

/// Allowed range for a manual frame rate limit, in frames per second.
pub const MAX_FPS_RANGE: std::ops::RangeInclusive<u32> = 15..=1000;

/// Clamps a manual frame rate cap to [`MAX_FPS_RANGE`].
pub const fn clamp_max_fps(fps: u32) -> u32 {
    if fps < *MAX_FPS_RANGE.start() {
        *MAX_FPS_RANGE.start()
    } else if fps > *MAX_FPS_RANGE.end() {
        *MAX_FPS_RANGE.end()
    } else {
        fps
    }
}

pub const UI_FONT_RANGE: std::ops::RangeInclusive<f32> = 10.0..=21.0;
pub const CONTENT_FONT_RANGE: std::ops::RangeInclusive<f32> = 10.0..=21.0;
pub const CODE_FONT_RANGE: std::ops::RangeInclusive<f32> = 9.0..=22.0;

/// The widest a message of the user gets, in percent of the conversation's width.
pub const DEFAULT_USER_BUBBLE_PERCENT: u8 = 75;
pub const USER_BUBBLE_RANGE: std::ops::RangeInclusive<u8> = 40..=100;

/// Default maximum UTF-8 clipboard sync payload size, in KiB.
pub const DEFAULT_CLIPBOARD_SYNC_MAX_KIB: u32 = 256;
pub const CLIPBOARD_SYNC_MAX_KIB_RANGE: std::ops::RangeInclusive<u32> = 16..=1024;
pub const CLIPBOARD_SYNC_SIZE_PRESETS_KIB: [u32; 4] = [64, 256, 512, 1024];

/// Opt-in cross-host clipboard synchronization settings (disabled by default for privacy).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ClipboardSyncConfig {
    /// Whether copying text broadcasts to other opted-in clients on the connected daemon.
    pub enabled: bool,
    /// Maximum UTF-8 payload size to sync in KiB.
    pub max_kib: u32,
    /// Skip payloads that look like private keys, API tokens, or credentials.
    pub exclude_sensitive: bool,
}

impl Default for ClipboardSyncConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            max_kib: DEFAULT_CLIPBOARD_SYNC_MAX_KIB,
            exclude_sensitive: true,
        }
    }
}

impl ClipboardSyncConfig {
    pub const fn max_bytes(&self) -> usize {
        (self.max_kib as usize) * 1024
    }

    pub fn clamp(&mut self) {
        self.max_kib = self
            .max_kib
            .clamp(*CLIPBOARD_SYNC_MAX_KIB_RANGE.start(), *CLIPBOARD_SYNC_MAX_KIB_RANGE.end());
    }
}

/// How long Space must be held in an empty message box before dictation starts, in milliseconds.
pub const DEFAULT_SPACE_HOLD_DICTATION_DELAY_MS: u32 = 50;
pub const SPACE_HOLD_DICTATION_DELAY_MS_RANGE: std::ops::RangeInclusive<u32> = 0..=5000;
pub const SPACE_HOLD_DICTATION_DELAY_STEP_MS: u32 = 25;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ContentWidthPreset {
    Narrow,
    #[default]
    Default,
    Wide,
    Full,
}

impl ContentWidthPreset {
    pub const ALL: [Self; 4] = [Self::Narrow, Self::Default, Self::Wide, Self::Full];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Narrow => "Focus",
            Self::Default => "Default",
            Self::Wide => "Wide",
            Self::Full => "Full",
        }
    }

    pub const fn detail(self) -> &'static str {
        match self {
            Self::Narrow => "45% of the view.",
            Self::Default => "60% of the view.",
            Self::Wide => "80% of the view.",
            Self::Full => "100% of the view.",
        }
    }

    /// The share of its view that a conversation takes.
    pub const fn share(self) -> f32 {
        match self {
            Self::Narrow => 0.45,
            Self::Default => 0.60,
            Self::Wide => 0.80,
            Self::Full => 1.0,
        }
    }
}

/// Gmail / Simplify-style layout density presets controlling row heights, margins, and spacing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DensityPreset {
    #[default]
    Compact,
    Default,
    Comfortable,
}

impl DensityPreset {
    pub const ALL: [Self; 3] = [Self::Compact, Self::Default, Self::Comfortable];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Compact => "Compact",
            Self::Default => "Default",
            Self::Comfortable => "Comfortable",
        }
    }

    pub const fn description(self) -> &'static str {
        match self {
            Self::Compact => "Short rows and tight message gaps.",
            Self::Default => "Taller rows and wider message gaps.",
            Self::Comfortable => "Two-line rows and the widest message gaps.",
        }
    }

    pub const fn sidebar_row_height(self) -> f32 {
        match self {
            Self::Compact => 22.0,
            Self::Default => 32.0,
            Self::Comfortable => 44.0,
        }
    }

    pub const fn sidebar_nav_row_height(self) -> f32 {
        match self {
            Self::Compact => 22.0,
            Self::Default => 28.0,
            Self::Comfortable => 30.0,
        }
    }

    pub const fn sidebar_row_spacing(self) -> f32 {
        match self {
            Self::Compact => 0.0,
            Self::Default => 1.0,
            Self::Comfortable => 1.0,
        }
    }

    pub const fn sidebar_group_gap(self) -> f32 {
        match self {
            Self::Compact => 2.0,
            Self::Default => 8.0,
            Self::Comfortable => 8.0,
        }
    }

    pub const fn sidebar_section_gap(self) -> f32 {
        match self {
            Self::Compact => 4.0,
            Self::Default => 8.0,
            Self::Comfortable => 8.0,
        }
    }

    pub const fn message_gap(self) -> f32 {
        match self {
            Self::Compact => 12.0,
            Self::Default => 16.0,
            Self::Comfortable => 20.0,
        }
    }

    pub const fn tool_gap(self) -> f32 {
        match self {
            Self::Compact => 2.0,
            Self::Default => 4.0,
            Self::Comfortable => 6.0,
        }
    }

    pub const fn composer_pad_v(self) -> i8 {
        match self {
            Self::Compact => 10,
            Self::Default => 14,
            Self::Comfortable => 18,
        }
    }

    pub const fn is_two_line_sidebar(self) -> bool {
        matches!(self, Self::Comfortable)
    }
}

/// Where a new workspace of a project works.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkspaceIsolation {
    #[default]
    ProjectFolder,
    NewWorktree,
}

impl WorkspaceIsolation {
    pub const fn label(self) -> &'static str {
        match self {
            Self::ProjectFolder => "Project folder",
            Self::NewWorktree => "New worktree",
        }
    }
}

/// Layout of the Explorer Files tab.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FilesViewMode {
    #[default]
    Tree,
    Folder,
}

impl FilesViewMode {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Tree => "Tree",
            Self::Folder => "Folder",
        }
    }
}

/// Where web links open when clicked.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LinkOpenTarget {
    BuiltInBrowser,
    #[default]
    ExternalBrowser,
}

/// Independent color scheme for terminal canvases (tabs, split panes, and quick terminal).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TerminalTheme {
    #[serde(alias = "classic-console", alias = "cmd", alias = "vga")]
    ClassicConsole,
    #[serde(alias = "match-app", alias = "app")]
    MatchApp,
    #[serde(alias = "black-on-white", alias = "blackOnWhite")]
    Light,
    #[serde(alias = "tokyo-night")]
    TokyoNight,
    #[serde(alias = "gruvbox-dark", alias = "gruvbox")]
    GruvboxDark,
    #[serde(alias = "solarized-dark", alias = "solarized")]
    SolarizedDark,
    Nord,
    #[serde(alias = "catppuccin-mocha")]
    CatppuccinMocha,
    #[serde(alias = "catppuccin-latte")]
    CatppuccinLatte,
    #[serde(alias = "gruvbox-light")]
    GruvboxLight,
    #[serde(alias = "rose-pine", alias = "rosé-pine")]
    RosePine,
    #[serde(alias = "rose-pine-dawn", alias = "rosé-pine-dawn")]
    RosePineDawn,
    #[default]
    #[serde(other)]
    Dark,
}

impl TerminalTheme {
    pub const ALL: [Self; 13] = [
        Self::Dark,
        Self::ClassicConsole,
        Self::MatchApp,
        Self::Light,
        Self::TokyoNight,
        Self::GruvboxDark,
        Self::SolarizedDark,
        Self::Nord,
        Self::CatppuccinMocha,
        Self::CatppuccinLatte,
        Self::GruvboxLight,
        Self::RosePine,
        Self::RosePineDawn,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Dark => "White on Black",
            Self::ClassicConsole => "Classic Windows cmd.exe",
            Self::MatchApp => "Match app theme",
            Self::Light => "Light",
            Self::TokyoNight => "Tokyo Night",
            Self::GruvboxDark => "Gruvbox Dark",
            Self::SolarizedDark => "Solarized Dark",
            Self::Nord => "Nord",
            Self::CatppuccinMocha => "Catppuccin Mocha",
            Self::CatppuccinLatte => "Catppuccin Latte",
            Self::GruvboxLight => "Gruvbox Light",
            Self::RosePine => "Rosé Pine",
            Self::RosePineDawn => "Rosé Pine Dawn",
        }
    }

    pub const fn description(self) -> &'static str {
        match self {
            Self::Dark => "Crisp white text on a black terminal background.",
            Self::ClassicConsole => "Classic DOS and Windows command prompt VGA colors.",
            Self::MatchApp => "Follows the active hexu light or dark app theme.",
            Self::Light => "Dark text on a clean white terminal background.",
            Self::TokyoNight => "Deep indigo canvas with luminous Tokyo Night ANSI accents.",
            Self::GruvboxDark => "Warm retro dark canvas with earthy Gruvbox hues.",
            Self::SolarizedDark => "Precision low-glare teal canvas with Solarized accents.",
            Self::Nord => "Arctic slate canvas with crisp frosty Nord colors.",
            Self::CatppuccinMocha => "Pastel Catppuccin colors on a dark blue canvas.",
            Self::CatppuccinLatte => "Catppuccin colors on a pale gray canvas.",
            Self::GruvboxLight => "Warm paper canvas with earthy Gruvbox hues.",
            Self::RosePine => "Muted violet canvas with rose, gold and pine.",
            Self::RosePineDawn => "Warm cream canvas with rose, gold and pine.",
        }
    }
}

impl LinkOpenTarget {
    pub const ALL: [Self; 2] = [Self::BuiltInBrowser, Self::ExternalBrowser];

    pub const fn label(self) -> &'static str {
        match self {
            Self::BuiltInBrowser => "Built-in browser",
            Self::ExternalBrowser => "External browser",
        }
    }

    pub const fn description(self) -> &'static str {
        match self {
            Self::BuiltInBrowser => "Web links open in a browser tab of this window.",
            Self::ExternalBrowser => "Web links open in the browser of your system.",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SidebarSection {
    Manager,
    Tasks,
    Inbox,
    Working,
    Tools,
}

impl SidebarSection {
    pub const ALL: [Self; 5] = [Self::Manager, Self::Tasks, Self::Inbox, Self::Working, Self::Tools];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ToolCategory {
    Work,
    Skills,
    Views,
    System,
    Safety,
    Plugins,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SidebarStart {
    #[default]
    Remember,
    Expanded,
    Collapsed,
}

impl SidebarStart {
    pub const ALL: [Self; 3] = [Self::Remember, Self::Expanded, Self::Collapsed];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Remember => "Remember",
            Self::Expanded => "Expanded",
            Self::Collapsed => "Collapsed",
        }
    }

    pub fn open(self, previous: bool) -> bool {
        match self {
            Self::Remember => previous,
            Self::Expanded => true,
            Self::Collapsed => false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SidebarFold {
    pub visible: bool,
    pub start: SidebarStart,
}

impl Default for SidebarFold {
    fn default() -> Self {
        Self { visible: true, start: SidebarStart::Remember }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SidebarConfig {
    pub order: [SidebarSection; 5],
    pub inbox: SidebarFold,
    pub working: SidebarFold,
    pub tools: SidebarFold,
    pub show_badges: bool,
    pub hidden_categories: BTreeSet<ToolCategory>,
    pub hidden_tools: BTreeSet<String>,
    pub pinned_tools: BTreeSet<String>,
    /// Lists the workspaces of all saved hosts together.
    pub all_hosts: bool,
    /// The IDs of saved hosts that this list leaves out.
    pub hidden_hosts: BTreeSet<String>,
    /// The hosts that keep a project of their own, by the folder that the project is joined by.
    pub split_projects: BTreeMap<String, BTreeSet<String>>,
}

impl Default for SidebarConfig {
    fn default() -> Self {
        Self {
            order: SidebarSection::ALL,
            inbox: SidebarFold::default(),
            working: SidebarFold::default(),
            tools: SidebarFold::default(),
            show_badges: true,
            hidden_categories: BTreeSet::new(),
            hidden_tools: BTreeSet::new(),
            pinned_tools: BTreeSet::new(),
            all_hosts: false,
            hidden_hosts: BTreeSet::new(),
            split_projects: BTreeMap::new(),
        }
    }
}

impl SidebarConfig {
    pub fn initial_folds(&self, [inbox, working, tools]: [bool; 3]) -> [bool; 3] {
        [self.inbox.start.open(inbox), self.working.start.open(working), self.tools.start.open(tools)]
    }

    /// Hiding a category or tool preserves its pins for the next time it is shown.
    pub fn tool_visible(&self, category: ToolCategory, key: &str) -> bool {
        !self.hidden_categories.contains(&category) && !self.hidden_tools.contains(key)
    }

    pub fn set_tool_visible(&mut self, key: &str, visible: bool) {
        if visible {
            self.hidden_tools.remove(key);
        } else {
            self.hidden_tools.insert(key.to_owned());
        }
    }

    pub fn toggle_pin(&mut self, key: &str) {
        if !self.pinned_tools.remove(key) {
            self.set_tool_visible(key, true);
            self.pinned_tools.insert(key.to_owned());
        }
    }
}

/// Official Paseo workspace sort modes plus Alphabetical A–Z / Z–A.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SidebarSort {
    #[default]
    StatusPriority,
    UpdatedAt,
    CreatedAt,
    AlphabeticalAsc,
    AlphabeticalDesc,
}

impl SidebarSort {
    pub const ALL: [Self; 5] = [
        Self::StatusPriority,
        Self::UpdatedAt,
        Self::CreatedAt,
        Self::AlphabeticalAsc,
        Self::AlphabeticalDesc,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::StatusPriority => "Status",
            Self::UpdatedAt => "Recent",
            Self::CreatedAt => "Created",
            Self::AlphabeticalAsc => "A–Z",
            Self::AlphabeticalDesc => "Z–A",
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::StatusPriority => Self::UpdatedAt,
            Self::UpdatedAt => Self::CreatedAt,
            Self::CreatedAt => Self::AlphabeticalAsc,
            Self::AlphabeticalAsc => Self::AlphabeticalDesc,
            Self::AlphabeticalDesc => Self::StatusPriority,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SidebarTrailing {
    #[default]
    Timestamp,
    Changes,
    Provider,
    None,
}

impl SidebarTrailing {
    pub const ALL: [Self; 4] = [Self::Timestamp, Self::Changes, Self::Provider, Self::None];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Timestamp => "Timestamp",
            Self::Changes => "Changes",
            Self::Provider => "Provider",
            Self::None => "None",
        }
    }
}

pub use crate::protocol::WorkspaceNames;

impl WorkspaceNames {
    pub const ALL: [Self; 2] = [Self::Title, Self::Branch];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Title => "Title",
            Self::Branch => "Branch",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AlertMode {
    Standard,
    NeedsInput,
    Quiet,
}

impl AlertMode {
    pub const ALL: [Self; 3] = [Self::Standard, Self::NeedsInput, Self::Quiet];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Standard => "Standard",
            Self::NeedsInput => "Needs input",
            Self::Quiet => "Quiet",
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::Standard => Self::NeedsInput,
            Self::NeedsInput => Self::Quiet,
            Self::Quiet => Self::Standard,
        }
    }
}

/// Desktop notification preferences.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AlertsConfig {
    /// Overrides the event filters without changing Standard mode's saved choices.
    needs_input_only: bool,
    pub hide_previews: bool,
    pub permission: bool,
    pub error: bool,
    pub finished: bool,
    pub plugins: bool,
    pub sound: bool,
}

impl Default for AlertsConfig {
    fn default() -> Self {
        Self {
            needs_input_only: false,
            hide_previews: false,
            permission: true,
            error: true,
            finished: true,
            plugins: true,
            sound: true,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SendShortcut {
    #[default]
    Enter,
    ModEnter,
}

impl SendShortcut {
    pub const ALL: [Self; 2] = [Self::Enter, Self::ModEnter];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Enter => "Enter",
            Self::ModEnter => "Ctrl+Enter",
        }
    }

    pub const fn description(self) -> &'static str {
        match self {
            Self::Enter => "Enter sends, Shift+Enter inserts a newline.",
            Self::ModEnter => "Ctrl+Enter sends, Enter inserts a newline.",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SendBehavior {
    #[default]
    Steer,
    Queue,
    Interrupt,
}

impl SendBehavior {
    pub const ALL: [Self; 3] = [Self::Steer, Self::Queue, Self::Interrupt];

    /// What Ctrl+Enter does where Enter does this.
    pub const fn alternate(self) -> Self {
        match self {
            Self::Queue => Self::Steer,
            Self::Steer | Self::Interrupt => Self::Queue,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Steer => "Steer",
            Self::Queue => "Queue",
            Self::Interrupt => "Interrupt",
        }
    }

    /// `shortcut` is what sends a message. With Enter, Ctrl+Enter does the [`Self::alternate`].
    pub const fn description(self, shortcut: SendShortcut) -> &'static str {
        match (self, shortcut) {
            (Self::Steer, SendShortcut::Enter) => "Adds the message to the running turn. Ctrl+Enter queues it.",
            (Self::Queue, SendShortcut::Enter) => "Sends it once the current turn finishes. Ctrl+Enter steers.",
            (Self::Interrupt, SendShortcut::Enter) => "Cancels the running turn and sends it now. Ctrl+Enter queues it.",
            (Self::Steer, SendShortcut::ModEnter) => "Adds the message to the running turn.",
            (Self::Queue, SendShortcut::ModEnter) => "Sends it once the current turn finishes.",
            (Self::Interrupt, SendShortcut::ModEnter) => "Cancels the running turn and sends it now.",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChatDisplay {
    #[default]
    Full,
    CollapseToolCalls,
    CollapseTurns,
}

impl ChatDisplay {
    pub const ALL: [Self; 3] = [Self::Full, Self::CollapseToolCalls, Self::CollapseTurns];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Full => "Full",
            Self::CollapseToolCalls => "Collapse tools",
            Self::CollapseTurns => "Collapse turns",
        }
    }

    pub const fn description(self) -> &'static str {
        match self {
            Self::Full => "Every message and tool call inline.",
            Self::CollapseToolCalls => "Runs of tool calls fold into one row.",
            Self::CollapseTurns => "Each finished turn folds into one row.",
        }
    }

    /// The hint under the setting. Simple and standard agent steps fold or hide tool calls themselves.
    pub const fn hint(self, steps: Option<AgentStepsLevel>) -> &'static str {
        match (self, steps) {
            (Self::Full | Self::CollapseToolCalls, Some(AgentStepsLevel::Simple | AgentStepsLevel::Standard)) => {
                "The agent steps setting controls how tool calls appear."
            }
            _ => self.description(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AgentStepsLevel {
    Simple,
    #[default]
    Standard,
    Detailed,
}

impl AgentStepsLevel {
    pub const ALL: [Self; 3] = [Self::Simple, Self::Standard, Self::Detailed];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Simple => "Simple",
            Self::Standard => "Standard",
            Self::Detailed => "Detailed",
        }
    }

    pub const fn description(self) -> &'static str {
        match self {
            Self::Simple => "Only messages. Tool calls, reasoning and task lists are hidden.",
            Self::Standard => "Runs of tool calls fold into one card. Reasoning is hidden.",
            Self::Detailed => "Every tool call, thought and task list has a row.",
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::Simple => Self::Standard,
            Self::Standard => Self::Detailed,
            Self::Detailed => Self::Simple,
        }
    }
}

fn default_details_zoom() -> u16 {
    100
}

/// Timeline and Tasks board toggles.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TimelineTasksConfig {
    /// Master toggle for timeline and task enhancements.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Verbosity of per-turn tool activity.
    #[serde(default)]
    pub agent_steps: AgentStepsLevel,
    /// Show program and MCP service icons on shell and MCP tool rows.
    #[serde(default = "default_true")]
    pub tool_icons: bool,
    /// Automatically expand failed tool calls unless toggled closed.
    #[serde(default = "default_true")]
    pub open_failed_calls: bool,
    /// Open tool calls, work cards, and edited files in a side Block Details panel.
    #[serde(default = "default_true")]
    pub block_details_panel: bool,
    /// Show provider, model, thinking level, and token/cost details in reply footers.
    #[serde(default = "default_true")]
    pub rich_turn_footer: bool,
    /// Add Quote buttons on replies and tool rows to insert excerpts into the composer.
    #[serde(default = "default_true")]
    pub quote_actions: bool,
    /// Multi-lane Kanban Tasks board with details sidebar and keyboard shortcuts.
    #[serde(default = "default_true")]
    pub kanban_tasks_board: bool,
    /// Show the Tasks summary card at the top of the sidebar.
    #[serde(default = "default_true")]
    pub sidebar_tasks_card: bool,
    /// Automatically collapse empty lanes on the Kanban Tasks board.
    #[serde(default)]
    pub auto_collapse_empty_lanes: bool,
    /// Block Details text zoom percentage (60..=190).
    #[serde(default = "default_details_zoom")]
    pub details_zoom_percent: u16,
}

impl Default for TimelineTasksConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            agent_steps: AgentStepsLevel::Standard,
            tool_icons: true,
            open_failed_calls: true,
            block_details_panel: true,
            rich_turn_footer: true,
            quote_actions: true,
            kanban_tasks_board: true,
            sidebar_tasks_card: true,
            auto_collapse_empty_lanes: false,
            details_zoom_percent: 100,
        }
    }
}

impl TimelineTasksConfig {
    pub const fn use_agent_steps(&self) -> Option<AgentStepsLevel> {
        if self.enabled {
            Some(self.agent_steps)
        } else {
            None
        }
    }

    pub const fn use_tool_icons(&self) -> bool {
        self.enabled && self.tool_icons
    }

    pub const fn use_open_failed(&self) -> bool {
        self.enabled && self.open_failed_calls
    }

    pub const fn use_block_details(&self) -> bool {
        self.enabled && self.block_details_panel
    }

    pub const fn use_rich_footer(&self) -> bool {
        self.enabled && self.rich_turn_footer
    }

    pub const fn use_quote_actions(&self) -> bool {
        self.enabled && self.quote_actions
    }

    pub const fn use_kanban_board(&self) -> bool {
        self.enabled && self.kanban_tasks_board
    }

    pub const fn use_sidebar_tasks_card(&self) -> bool {
        self.enabled && self.sidebar_tasks_card
    }
}

/// Controls which built-in native Rust plugin UIs are active.
/// Disable individual entries (or all) to test AOT-compiled TSX plugins instead.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct BuiltinPluginUisConfig {
    /// Master toggle: when false, every built-in plugin UI below is disabled.
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_true")]
    pub subscriptions: bool,
    #[serde(default = "default_true")]
    pub aliases: bool,
    #[serde(default = "default_true")]
    pub cleanup: bool,
    #[serde(default = "default_true")]
    pub yolo: bool,
    #[serde(default = "default_true")]
    pub daybreak: bool,
    #[serde(default = "default_true")]
    pub nested_workspaces: bool,
    #[serde(default = "default_true", rename = "hive")]
    pub spydr: bool,
    #[serde(default = "default_true")]
    pub quick_terminal: bool,
    #[serde(default = "default_true")]
    pub statistics: bool,
    #[serde(default = "default_true")]
    pub skills: bool,
    #[serde(default = "default_true")]
    pub schedules: bool,
    #[serde(default = "default_true")]
    pub agent_graph: bool,
    #[serde(default = "default_true")]
    pub agent_arena: bool,
    #[serde(default = "default_true")]
    pub resources: bool,
    #[serde(default = "default_true")]
    pub map: bool,
    #[serde(default = "default_true")]
    pub sweep: bool,
    #[serde(default = "default_true")]
    pub import_sessions: bool,
    pub bug_reports: bool,
    #[serde(default = "default_true")]
    pub visual_ask: bool,
}

impl Default for BuiltinPluginUisConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            subscriptions: true,
            aliases: true,
            cleanup: true,
            yolo: true,
            daybreak: true,
            nested_workspaces: true,
            spydr: true,
            quick_terminal: true,
            statistics: true,
            skills: true,
            schedules: true,
            agent_graph: true,
            agent_arena: true,
            resources: true,
            map: true,
            sweep: true,
            import_sessions: true,
            bug_reports: true,
            visual_ask: true,
        }
    }
}

impl BuiltinPluginUisConfig {
    pub const fn use_subscriptions(&self) -> bool {
        self.enabled && self.subscriptions
    }

    pub const fn use_aliases(&self) -> bool {
        self.enabled && self.aliases
    }

    pub const fn use_cleanup(&self) -> bool {
        self.enabled && self.cleanup
    }

    pub const fn use_yolo(&self) -> bool {
        self.enabled && self.yolo
    }

    pub const fn use_daybreak(&self) -> bool {
        self.enabled && self.daybreak
    }

    pub const fn use_nested_workspaces(&self) -> bool {
        self.enabled && self.nested_workspaces
    }

    pub const fn use_spydr(&self) -> bool {
        self.enabled && self.spydr
    }

    pub const fn use_statistics(&self) -> bool {
        self.enabled && self.statistics
    }

    pub const fn use_skills(&self) -> bool {
        self.enabled && self.skills
    }

    pub const fn use_schedules(&self) -> bool {
        self.enabled && self.schedules
    }

    pub const fn use_agent_graph(&self) -> bool {
        self.enabled && self.agent_graph
    }

    pub const fn use_agent_arena(&self) -> bool {
        self.enabled && self.agent_arena
    }

    pub const fn use_resources(&self) -> bool {
        self.enabled && self.resources
    }

    pub const fn use_map(&self) -> bool {
        self.enabled && self.map
    }

    pub const fn use_sweep(&self) -> bool {
        self.enabled && self.sweep
    }

    pub const fn use_import_sessions(&self) -> bool {
        self.enabled && self.import_sessions
    }

    pub const fn use_bug_reports(&self) -> bool {
        self.enabled && self.bug_reports
    }

    pub const fn use_visual_ask(&self) -> bool {
        self.enabled && self.visual_ask
    }

    pub fn has_builtin(plugin_id: &str) -> bool {
        matches!(
            crate::plugins::canonical_plugin_id(plugin_id),
            "subscriptions"
                | "alias"
                | "cleanup"
                | "yolo"
                | "daybreak"
                | "nested-workspaces"
                | "hive"
                | "quick-terminal"
                | "paseo-statistics"
                | "hexu-ui-skills"
                | "hexu-ui-schedules"
                | "hexu-ui-agent-graph"
                | "hexu-ui-agent-arena"
                | "hexu-ui-resources"
                | "hexu-ui-map"
                | "hexu-ui-sweep"
                | "hexu-ui-import-sessions"
                | "hexu-ui-bug-reports"
                | "visual-ask"
        )
    }

    pub fn uses_builtin_for(&self, plugin_id: &str) -> bool {
        match crate::plugins::canonical_plugin_id(plugin_id) {
            "subscriptions" => self.use_subscriptions(),
            "alias" => self.use_aliases(),
            "cleanup" => self.use_cleanup(),
            "yolo" => self.use_yolo(),
            "daybreak" => self.use_daybreak(),
            "nested-workspaces" => self.use_nested_workspaces(),
            "hive" => self.use_spydr(),
            "quick-terminal" => self.enabled && self.quick_terminal,
            "paseo-statistics" => self.use_statistics(),
            "hexu-ui-skills" => self.use_skills(),
            "hexu-ui-schedules" => self.use_schedules(),
            "hexu-ui-agent-graph" => self.use_agent_graph(),
            "hexu-ui-agent-arena" => self.use_agent_arena(),
            "hexu-ui-resources" => self.use_resources(),
            "hexu-ui-map" => self.use_map(),
            "hexu-ui-sweep" => self.use_sweep(),
            "hexu-ui-import-sessions" => self.use_import_sessions(),
            "hexu-ui-bug-reports" => self.use_bug_reports(),
            "visual-ask" => self.use_visual_ask(),
            _ => false,
        }
    }

    pub fn set_builtin_for(&mut self, plugin_id: &str, enabled: bool) -> bool {
        match crate::plugins::canonical_plugin_id(plugin_id) {
            "subscriptions" => self.subscriptions = enabled,
            "alias" => self.aliases = enabled,
            "cleanup" => self.cleanup = enabled,
            "yolo" => self.yolo = enabled,
            "daybreak" => self.daybreak = enabled,
            "nested-workspaces" => self.nested_workspaces = enabled,
            "hive" => self.spydr = enabled,
            "quick-terminal" => self.quick_terminal = enabled,
            "paseo-statistics" => self.statistics = enabled,
            "hexu-ui-skills" => self.skills = enabled,
            "hexu-ui-schedules" => self.schedules = enabled,
            "hexu-ui-agent-graph" => self.agent_graph = enabled,
            "hexu-ui-agent-arena" => self.agent_arena = enabled,
            "hexu-ui-resources" => self.resources = enabled,
            "hexu-ui-map" => self.map = enabled,
            "hexu-ui-sweep" => self.sweep = enabled,
            "hexu-ui-import-sessions" => self.import_sessions = enabled,
            "hexu-ui-bug-reports" => self.bug_reports = enabled,
            "visual-ask" => self.visual_ask = enabled,
            _ => return false,
        }
        true
    }
}

/// How client UI components for an installed plugin are rendered (independent of daemon enablement).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PluginUiMode {
    /// Use hexu-ui's built-in Rust UI; suppress the plugin's own compiled UI components.
    BuiltIn,
    /// Use the plugin's own compiled UI components.
    Plugin,
    /// Disable all client UI components while keeping the daemon plugin running.
    Off,
}

impl PluginUiMode {
    pub const fn label(self) -> &'static str {
        match self {
            Self::BuiltIn => "Built-in UI",
            Self::Plugin => "Plugin UI",
            Self::Off => "No UI",
        }
    }
}

const fn default_split_pane_gap() -> u8 {
    DEFAULT_SPLIT_PANE_GAP
}

fn default_ui_font_size() -> f32 {
    DEFAULT_UI_FONT_SIZE
}

fn default_content_font_size() -> f32 {
    DEFAULT_CONTENT_FONT_SIZE
}

fn default_code_font_size() -> f32 {
    DEFAULT_CODE_FONT_SIZE
}

fn default_terminal_font_size() -> f32 {
    DEFAULT_TERMINAL_FONT_SIZE
}

fn default_mono_font() -> String {
    crate::mono_font::INCLUDED.to_owned()
}

fn default_user_bubble_percent() -> u8 {
    DEFAULT_USER_BUBBLE_PERCENT
}

fn default_space_hold_dictation_delay_ms() -> u32 {
    DEFAULT_SPACE_HOLD_DICTATION_DELAY_MS
}

fn default_true() -> bool {
    true
}

fn default_daemon_url() -> String {
    DEFAULT_DAEMON_URL.to_owned()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", from = "SettingsLevelWire")]
pub enum SettingsLevel {
    Simple,
    #[default]
    Standard,
    Expert,
    Experimental,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum SettingsLevelWire {
    Simple,
    #[serde(alias = "advanced")]
    Expert,
    #[serde(alias = "labs", alias = "preview")]
    Experimental,
    #[serde(other)]
    Standard,
}

impl From<SettingsLevelWire> for SettingsLevel {
    fn from(wire: SettingsLevelWire) -> Self {
        match wire {
            SettingsLevelWire::Simple => Self::Simple,
            SettingsLevelWire::Standard => Self::Standard,
            SettingsLevelWire::Expert => Self::Expert,
            SettingsLevelWire::Experimental => Self::Experimental,
        }
    }
}

impl SettingsLevel {
    pub const ALL: [Self; 4] = [Self::Simple, Self::Standard, Self::Expert, Self::Experimental];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Simple => "Simple",
            Self::Standard => "Standard",
            Self::Expert => "Expert",
            Self::Experimental => "Experimental",
        }
    }

    /// What this level shows beyond the one before it.
    pub const fn description(self) -> &'static str {
        match self {
            Self::Simple => "Everyday essentials: appearance, text, new chats, notifications and updates.",
            Self::Standard => "Adds the sidebar, shortcuts, voice, agents, plugins, hosts and bug reports.",
            Self::Expert => "Adds tuning, diagnostics and low-level options.",
            Self::Experimental => "Adds opt-in features that can change, break or be removed.",
        }
    }
}

/// Starting feature visibility preset offered during onboarding.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", from = "OnboardingPresetWire")]
pub enum OnboardingPreset {
    /// Calm, uncluttered setup with core chat, workspaces, files, and tasks.
    Focused,
    /// Balanced setup for everyday coding and agent workflows.
    #[default]
    Standard,
    /// Full toolkit with every stable sidebar tool, graph, and telemetry panel enabled.
    Everything,
    /// Everything in `Everything` plus all opt-in experimental feature flags (never arms YOLO mode).
    Daredevil,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum OnboardingPresetWire {
    Focused,
    Everything,
    Daredevil,
    #[serde(other)]
    Standard,
}

impl From<OnboardingPresetWire> for OnboardingPreset {
    fn from(wire: OnboardingPresetWire) -> Self {
        match wire {
            OnboardingPresetWire::Focused => Self::Focused,
            OnboardingPresetWire::Standard => Self::Standard,
            OnboardingPresetWire::Everything => Self::Everything,
            OnboardingPresetWire::Daredevil => Self::Daredevil,
        }
    }
}

impl OnboardingPreset {
    pub const ALL: [Self; 4] = [Self::Focused, Self::Standard, Self::Everything, Self::Daredevil];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Focused => "Just getting started",
            Self::Standard => "Daily builder",
            Self::Everything => "Orchestrating a fleet",
            Self::Daredevil => "Daredevil",
        }
    }

    pub const fn description(self) -> &'static str {
        match self {
            Self::Focused => "A calm workspace with chat, files, and tasks",
            Self::Standard => "Everyday coding with schedules, skills, subscriptions, and resources",
            Self::Everything => "Parallel agents and automation with the full stable toolkit and telemetry",
            Self::Daredevil => "The full toolkit plus opt-in experimental features",
        }
    }

    pub const fn settings_level(self) -> SettingsLevel {
        match self {
            Self::Focused => SettingsLevel::Simple,
            Self::Standard => SettingsLevel::Standard,
            Self::Everything => SettingsLevel::Expert,
            Self::Daredevil => SettingsLevel::Experimental,
        }
    }

    /// `(show_cpu_use, show_fps_hud)` defaults for this preset.
    pub const fn telemetry_flags(self) -> (bool, bool) {
        match self {
            Self::Focused => (false, false),
            Self::Standard => (true, false),
            Self::Everything | Self::Daredevil => (true, true),
        }
    }

    /// Whether this preset enables all opt-in experimental feature flags.
    pub const fn enables_experimental(self) -> bool {
        matches!(self, Self::Daredevil)
    }

    /// Short human-readable summary chips for included tools.
    pub const fn included_labels(self) -> &'static [&'static str] {
        match self {
            Self::Focused => &["Chat", "Files & Changes", "Tasks", "Quick terminal"],
            Self::Standard => &["Tasks", "Schedules", "Skills", "Subscriptions", "Aliases", "Resources"],
            Self::Everything => &["Full toolkit", "CPU activity", "FPS HUD", "Expert settings"],
            Self::Daredevil => &[
                "Full toolkit",
                "AOT plugins",
                "Plugin catalog",
                "Resource QoS",
                "microVMs",
            ],
        }
    }

    /// Short human-readable summary chips for tucked-away tools.
    pub const fn hidden_labels(self) -> &'static [&'static str] {
        match self {
            Self::Focused => &["Hive", "Agent Arena", "Agent graph", "Resources", "Statistics", "YOLO mode"],
            Self::Standard => &["Hive", "Agent Arena", "Agent graph", "YOLO mode", "Sweep", "Cleanup"],
            Self::Everything | Self::Daredevil => &[],
        }
    }

    const fn tool_mode(enabled: bool) -> PluginUiMode {
        if enabled { PluginUiMode::BuiltIn } else { PluginUiMode::Off }
    }

    /// Built-in plugin UI visibility for this preset as `(plugin_id, enabled)`.
    pub const fn builtin_tool_states(self) -> [(&'static str, bool); 19] {
        let standard = matches!(self, Self::Standard | Self::Everything | Self::Daredevil);
        let power = matches!(self, Self::Everything | Self::Daredevil);
        [
            ("quick-terminal", true),
            ("nested-workspaces", true),
            ("daybreak", true),
            ("hexu-ui-schedules", standard),
            ("hexu-ui-skills", standard),
            ("subscriptions", standard),
            ("alias", standard),
            ("hexu-ui-resources", standard),
            ("paseo-statistics", power),
            ("hexu-ui-agent-graph", power),
            ("hexu-ui-agent-arena", power),
            ("hive", power),
            ("hexu-ui-map", power),
            ("hexu-ui-sweep", power),
            ("cleanup", power),
            ("yolo", power),
            ("hexu-ui-import-sessions", power),
            ("hexu-ui-bug-reports", power),
            ("visual-ask", power),
        ]
    }
}

/// How the window titlebar and frame decorations are drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TitlebarStyle {
    /// Client-side titlebar styled to match the active hexu-ui theme.
    #[default]
    #[serde(alias = "themed")]
    Custom,
    /// Native OS titlebar with dark/light window theme synced to the active hexu-ui theme.
    #[serde(alias = "native", alias = "os")]
    System,
}

impl TitlebarStyle {
    pub const ALL: [Self; 2] = [Self::Custom, Self::System];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Custom => "Custom",
            Self::System => "System",
        }
    }

    pub const fn description(self) -> &'static str {
        match self {
            Self::Custom => "Titlebar in the colors of the theme, drawn by hexu.",
            Self::System => "Titlebar of the operating system, light or dark like the theme.",
        }
    }

    pub fn from_name(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "custom" | "themed" | "csd" | "on" | "true" => Some(Self::Custom),
            "system" | "native" | "os" | "off" | "false" => Some(Self::System),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum GraphMode {
    Unix3d,
    Guild,
    Platinum,
    Sortie,
    #[serde(rename = "hive")]
    Spydr,
    #[default]
    #[serde(other)]
    Classic,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AnimationEffects {
    pub theme_transition: bool,
    pub zen_transition: bool,
    pub ui_transitions: bool,
    pub glass_lighting: bool,
    pub ambient_motion: bool,
    pub status_motion: bool,
    pub graph_and_arena: bool,
}

impl Default for AnimationEffects {
    fn default() -> Self {
        Self {
            theme_transition: true,
            zen_transition: true,
            ui_transitions: true,
            glass_lighting: true,
            ambient_motion: true,
            status_motion: true,
            graph_and_arena: true,
        }
    }
}

/// Persistent hexu-ui configuration stored at `~/.hexu/ui/config.json`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AppConfig {
    pub settings_level: SettingsLevel,
    #[serde(default)]
    pub onboarding_preset: OnboardingPreset,
    /// Keeps Custom selected until a preset is explicitly applied again.
    pub interface_preset_custom: bool,
    pub setup_pending: bool,
    /// Whether setup was last answered with Calm. See [`AppConfig::playful_extras`].
    pub setup_calm: bool,
    pub dismiss_self_install: bool,
    /// The notices about updates that the user closed, by the names that `ui::update_toast` gives them.
    pub dismissed_updates: Vec<String>,
    pub theme: ThemeKind,
    /// What Auto shows on a light system.
    #[serde(deserialize_with = "read_auto_theme::<false, _>")]
    pub auto_light_theme: ThemeChoice,
    /// What Auto shows on a dark system.
    #[serde(deserialize_with = "read_auto_theme::<true, _>")]
    pub auto_dark_theme: ThemeChoice,
    #[serde(default)]
    pub agent_graph_mode: GraphMode,
    /// Window titlebar and frame decoration style.
    #[serde(default)]
    pub titlebar_style: TitlebarStyle,
    /// Optional active theme ID contributed by a loaded AOT plugin (e.g. `"windows-2000"`).
    #[serde(default)]
    pub active_plugin_theme: Option<String>,
    /// Independent color scheme for terminals (defaults to White on Black).
    #[serde(default)]
    pub terminal_theme: TerminalTheme,
    #[serde(default = "default_split_pane_gap")]
    pub split_pane_gap: u8,
    #[serde(default = "default_ui_font_size")]
    pub ui_font_size: f32,
    #[serde(default = "default_true")]
    pub spellcheck: bool,
    #[serde(default = "default_content_font_size")]
    pub content_font_size: f32,
    #[serde(default = "default_code_font_size")]
    pub code_font_size: f32,
    #[serde(default = "default_terminal_font_size")]
    pub terminal_font_size: f32,
    /// The font of code and terminals.
    #[serde(default = "default_mono_font")]
    pub mono_font: String,
    pub content_width: ContentWidthPreset,
    #[serde(default = "default_user_bubble_percent")]
    pub user_bubble_percent: u8,
    #[serde(default)]
    pub density: DensityPreset,
    #[serde(default = "default_true")]
    pub nested_workspaces: bool,
    #[serde(default)]
    pub sidebar: SidebarConfig,
    #[serde(default)]
    pub sidebar_sort: SidebarSort,
    pub sidebar_trailing: SidebarTrailing,
    #[serde(default)]
    pub workspace_names: WorkspaceNames,
    /// Leaves changes of whitespace out of the diffs.
    #[serde(default)]
    pub hide_whitespace: bool,
    /// Layout of the Explorer Files tab (inline tree or single-folder drill-down).
    #[serde(default)]
    pub explorer_files_view: FilesViewMode,
    /// Lists agents under each workspace in the sidebar.
    #[serde(default)]
    pub sidebar_show_agents: bool,
    /// Pins the persistent Manager chat row at the very top of the left sidebar.
    #[serde(default = "default_true")]
    pub manager_pinned: bool,
    /// If Manager disappears after being listed on this daemon, treat it as removed.
    #[serde(default)]
    pub manager_seen_on: BTreeSet<String>,
    /// Optional custom display name for the persistent Manager assistant (empty falls back to "Manager").
    #[serde(default)]
    pub manager_name: String,
    /// Shows workspaces with one kind of name, such as "Films: Shore", as one row.
    #[serde(default = "default_true")]
    pub bundle_workspaces: bool,
    #[serde(default)]
    pub focus_sets: Vec<crate::navigate::FocusSet>,
    #[serde(default)]
    pub tabs_on_left: bool,
    /// Lists subagents below the agents that started them.
    #[serde(default)]
    pub list_subagents: bool,
    /// Marks workspaces and projects whose processes keep the processor busy.
    #[serde(default = "default_true")]
    pub show_cpu_use: bool,
    #[serde(default)]
    pub experimental_resource_qos: bool,
    #[serde(default)]
    pub auto_optimize: bool,
    #[serde(default)]
    pub agent_priorities: std::collections::BTreeMap<String, crate::processes::qos::Priority>,
    /// Lists sessions to import that ran in a folder for temporary files.
    #[serde(default)]
    pub import_temporary: bool,
    /// The last choice on the New workspace page.
    #[serde(default)]
    pub new_workspace_isolation: WorkspaceIsolation,
    /// Parent folder of last cloned/created project.
    #[serde(default)]
    pub project_location: String,
    /// These start new chats with what was last picked for the provider instead of its default.
    #[serde(default)]
    pub keep_last_model: bool,
    #[serde(default)]
    pub keep_last_thinking: bool,
    #[serde(default)]
    pub keep_last_mode: bool,
    #[serde(default)]
    pub keep_last_options: bool,
    /// The last picks by provider. One without an entry uses the default.
    #[serde(default)]
    pub last_model: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub last_thinking: std::collections::BTreeMap<String, String>,
    /// The permission mode.
    #[serde(default)]
    pub last_mode: std::collections::BTreeMap<String, String>,
    /// Values by the key of the option, such as `fast_mode`.
    #[serde(default)]
    pub last_options: std::collections::BTreeMap<String, serde_json::Map<String, serde_json::Value>>,
    pub send_shortcut: SendShortcut,
    pub send_behavior: SendBehavior,
    /// Lists every usage limit on the account pill of the composer, not only the highest.
    #[serde(default)]
    pub show_all_usage_limits: bool,
    /// Where web links open when clicked.
    #[serde(default)]
    pub link_open_target: LinkOpenTarget,
    /// Desktop notification when an unfocused agent needs attention.
    #[serde(default = "default_true")]
    pub desktop_alerts: bool,
    #[serde(default)]
    pub alerts: AlertsConfig,
    pub budgets: crate::budgets::BudgetSettings,
    #[serde(default)]
    pub bug_reports: crate::bug_reports::Settings,
    pub chat_display: ChatDisplay,
    /// How long Space must be held in an empty message box before dictation starts, in milliseconds.
    #[serde(default = "default_space_hold_dictation_delay_ms")]
    pub space_hold_dictation_delay_ms: u32,
    /// Temporarily mutes system audio output while dictation is recording and restores the prior
    /// mute state when recording ends.
    #[serde(default = "default_true")]
    pub mute_output_while_dictating: bool,
    /// Recognize dictation in this app instead of transmitting audio to the daemon.
    #[serde(default)]
    pub tinyasr: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dictation_input_device: Option<String>,
    /// Keeps Manager Ctrl+Space and chat hold-Space transcripts as drafts.
    #[serde(default)]
    pub review_manager_dictation_before_send: bool,
    /// Carries out interface commands said to the Manager without a turn of the agent.
    #[serde(default = "default_true")]
    pub instant_manager_commands: bool,
    /// Keeps a local log of what was asked of the Manager and how long each part took.
    #[serde(default = "default_true")]
    pub log_manager_requests: bool,
    /// Biases voice dictation transcripts using in-memory workspace, file, agent, and custom terms.
    #[serde(default = "default_true")]
    pub dictation_context_biasing: bool,
    /// Extra domain terms or phrases prioritized during voice dictation context biasing.
    #[serde(default)]
    pub dictation_custom_terms: Vec<String>,
    pub auto_expand_reasoning: bool,
    #[serde(default)]
    pub timeline_tasks: TimelineTasksConfig,
    /// Per-plugin switches for built-in Rust reimplementations of Paseo plugins.
    #[serde(default)]
    pub builtin_plugin_uis: BuiltinPluginUisConfig,
    /// Plugin IDs whose own client UI components are disabled (daemon plugin stays enabled;
    /// built-in UI is used instead if enabled/available).
    #[serde(default)]
    pub disabled_plugin_uis: BTreeSet<String>,
    #[serde(default = "default_true")]
    pub show_fps_hud: bool,
    /// Enables local probabilistic prefetch prediction and online workflow learning.
    #[serde(default = "default_true")]
    pub adaptive_prefetch: bool,
    /// Shows the overview card beside the conversation where there is room.
    #[serde(default = "default_true")]
    pub show_overview: bool,
    /// Shows the app in the E-ink theme and in shades of grey, without animations and effects. The
    /// chosen theme stays saved.
    #[serde(default)]
    pub zen_mode: bool,
    /// Lets selections, pages, panels and menus move to their place. See [`AppConfig::animates_interface`].
    #[serde(default = "default_true")]
    pub animate_interface: bool,
    pub animation_effects: AnimationEffects,
    /// Moves the dust and the mark on the empty page of a new conversation.
    #[serde(default = "default_true")]
    pub animate_home: bool,
    /// Shows the duel stage in Agent Arena. See [`AppConfig::show_arena_visualizations`].
    #[serde(default = "default_true")]
    pub arena_visualizations: bool,
    /// Draws no more frames than the display shows. Off, motion is drawn as fast as it can be.
    #[serde(default = "default_true")]
    pub vsync: bool,
    /// Optional manual frame rate cap, in frames per second. `None` leaves animated repaints uncapped.
    #[serde(default)]
    pub max_fps: Option<u32>,
    /// Downloads and installs new releases, in a build that updates itself.
    #[serde(default = "default_true")]
    pub download_updates: bool,
    /// Restarts into a new build of the app without asking.
    #[serde(default = "default_true")]
    pub restart_on_update: bool,
    /// Experimental: fetch the official daemon plugin catalog.
    #[serde(default)]
    pub experimental_plugin_catalog: bool,
    #[serde(default)]
    pub microvm: crate::microvm::Settings,
    /// Experimental: compile real plugin `.tsx`/`.ts` sources to `.so` via Porffor and load them.
    #[serde(default)]
    pub experimental_aot_plugins: bool,
    #[serde(default = "default_daemon_url")]
    pub daemon_url: String,
    #[serde(default)]
    pub hosts: Vec<SavedHost>,
    /// Opt-in cross-host clipboard sync (OFF by default).
    #[serde(default)]
    pub clipboard_sync: ClipboardSyncConfig,
    /// Owner's avatar preference for the Workspace Board (default JRPG, custom seed, or image).
    #[serde(default)]
    pub owner_avatar: OwnerAvatarConfig,
    /// User-customized keyboard shortcuts and multi-key chords.
    #[serde(default)]
    pub keybindings: crate::keybindings::KeybindingsConfig,
    /// First-class Connectors catalog state and secret references (never raw tokens).
    #[serde(default)]
    pub connectors: crate::connectors::ConnectorsConfig,
}

/// Persisted Owner avatar configuration for the Workspace Board.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum OwnerAvatarConfig {
    #[default]
    Default,
    /// Deterministic JRPG portrait derived from a user-chosen or rerolled seed.
    Seed { seed: String },
    /// Square downscaled PNG encoded as base64.
    Image { png_base64: String },
    #[serde(other)]
    Unknown,
}

impl OwnerAvatarConfig {
    /// Stable deterministic key used when generating a JRPG portrait for the Owner.
    pub fn jrpg_seed(&self) -> &str {
        match self {
            Self::Seed { seed } if !seed.trim().is_empty() => seed.trim(),
            _ => "owner",
        }
    }

    /// Custom PNG base64 bytes if the Owner configured a custom image.
    pub fn custom_png_base64(&self) -> Option<&str> {
        match self {
            Self::Image { png_base64 } if !png_base64.is_empty() => Some(png_base64.as_str()),
            _ => None,
        }
    }
}

/// The name of the `"local"` host until the user picks one.
pub const LOCAL_HOST_NAME: &str = "Local daemon";

/// A known Paseo host (imported from official Paseo client `@paseo:daemon-registry`,
/// `~/.paseo/hosts.json`, or added manually).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedHost {
    pub id: String,
    pub label: String,
    pub ws_url: String,
    #[serde(default)]
    pub relay_url: Option<String>,
    /// Pinned daemon `serverId` (verified on pairing and relay updates).
    #[serde(default)]
    pub server_id: Option<String>,
    /// Short fingerprint of the daemon's X25519 public key.
    #[serde(default)]
    pub key_fingerprint: Option<String>,
    #[serde(default)]
    pub password: Option<String>,
    #[serde(default)]
    pub is_relay: bool,
    #[serde(default)]
    pub status: String,
}

impl SavedHost {
    /// Whether `url` leads to this host. `localhost`, `127.0.0.1` and `::1` are one host, and so are
    /// a relay link and the bare WebSocket address of its route.
    pub fn is_at(&self, url: &str) -> bool {
        self.ws_url == url
            || is_local_daemon(&self.ws_url)
                && is_local_daemon(url)
                && host_key(&self.ws_url) == host_key(url)
            || is_same_relay_route(&self.ws_url, url)
    }

    /// Whether `other` is this host, by identity or address.
    fn is_same_host(&self, other: &Self) -> bool {
        self.id == other.id
            || self.server_id.is_some() && self.server_id == other.server_id
            || self.is_at(&other.ws_url)
    }

    /// The address of this host that holds its relay key, with the fingerprint of the key.
    fn relay_link(&self) -> Option<(&str, String)> {
        [self.relay_url.as_deref(), Some(self.ws_url.as_str())]
            .into_iter()
            .flatten()
            .find_map(|url| Some((url, relay_key_fingerprint(url)?)))
    }

    /// Replaces a relay address without a key, which cannot connect, by the relay link of `found`.
    /// Keeps a working address, and refuses a key other than the pinned one.
    fn take_relay_link(&mut self, found: &Self) -> bool {
        let Some((link, fingerprint)) = found.relay_link() else {
            return false;
        };
        if relay_key_fingerprint(&self.ws_url).is_some()
            || !(self.is_relay || is_same_relay_route(link, &self.ws_url))
        {
            return false;
        }
        if self.key_fingerprint.as_ref().is_some_and(|pinned| *pinned != fingerprint) {
            log::warn!("the relay key of {} differs from the pinned one", self.label);
            return false;
        }
        self.ws_url = link.to_owned();
        self.relay_url = Some(link.to_owned());
        self.key_fingerprint = Some(fingerprint);
        if found.server_id.is_some() {
            self.server_id.clone_from(&found.server_id);
        }
        self.is_relay = true;
        true
    }
}

fn is_same_relay_route(a: &str, b: &str) -> bool {
    let may_hold_key = |url: &str| url.starts_with("relay://") || url.contains('#');
    if !may_hold_key(a) && !may_hold_key(b) {
        return false;
    }
    let (Ok(a), Ok(b)) = (Connection::parse(a), Connection::parse(b)) else {
        return false;
    };
    a.url == b.url
        && match (a.relay, b.relay) {
            (Some(a), Some(b)) => a.key == b.key,
            _ => true,
        }
}

/// Short fingerprint of the daemon key in a relay link, or `None` if `url` holds no key.
pub(crate) fn relay_key_fingerprint(url: &str) -> Option<String> {
    let key = STANDARD.encode(Connection::parse(url).ok()?.relay?.key);
    let digest = Sha256::digest(key.as_bytes());
    Some(digest[..8].iter().map(|byte| format!("{byte:02x}")).collect())
}

/// The relay link of a `relay` connection in `@paseo:daemon-registry`, if it has a usable key.
fn registry_relay_link(connection: &serde_json::Value, server_id: &str) -> Option<String> {
    let text = |name: &str| connection.get(name).and_then(|v| v.as_str());
    let encode = |value: &str| utf8_percent_encode(value, NON_ALPHANUMERIC).to_string();
    let endpoint = text("relayEndpoint")?;
    let tls = connection
        .get("useTls")
        .and_then(|v| v.as_bool())
        .unwrap_or_else(|| endpoint.ends_with(":443"));
    let mut link = format!(
        "relay://{endpoint}/{}?key={}&ssl={tls}",
        encode(server_id),
        encode(text("daemonPublicKeyB64")?),
    );
    if let Some(route) = text("routeId") {
        link.push_str("&route=");
        link.push_str(&encode(route));
    }
    Connection::parse(&link).is_ok().then_some(link)
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            setup_pending: false,
            setup_calm: false,
            dismiss_self_install: false,
            dismissed_updates: Vec::new(),
            theme: ThemeKind::HexuDark,
            auto_light_theme: ThemeChoice::auto_default(false),
            auto_dark_theme: ThemeChoice::auto_default(true),
            titlebar_style: TitlebarStyle::Custom,
            active_plugin_theme: None,
            terminal_theme: TerminalTheme::Dark,
            split_pane_gap: DEFAULT_SPLIT_PANE_GAP,
            ui_font_size: DEFAULT_UI_FONT_SIZE,
            spellcheck: true,
            content_font_size: DEFAULT_CONTENT_FONT_SIZE,
            code_font_size: DEFAULT_CODE_FONT_SIZE,
            terminal_font_size: DEFAULT_TERMINAL_FONT_SIZE,
            mono_font: default_mono_font(),
            content_width: ContentWidthPreset::Default,
            user_bubble_percent: DEFAULT_USER_BUBBLE_PERCENT,
            settings_level: SettingsLevel::default(),
            onboarding_preset: OnboardingPreset::default(),
            interface_preset_custom: false,
            density: DensityPreset::Compact,
            nested_workspaces: true,
            sidebar: SidebarConfig::default(),
            sidebar_sort: SidebarSort::StatusPriority,
            sidebar_trailing: SidebarTrailing::Timestamp,
            workspace_names: WorkspaceNames::Title,
            hide_whitespace: false,
            explorer_files_view: FilesViewMode::Tree,
            sidebar_show_agents: false,
            manager_pinned: true,
            manager_seen_on: BTreeSet::new(),
            manager_name: String::new(),
            bundle_workspaces: true,
            focus_sets: Vec::new(),
            tabs_on_left: false,
            list_subagents: false,
            show_cpu_use: true,
            experimental_resource_qos: false,
            auto_optimize: false,
            agent_priorities: Default::default(),
            import_temporary: false,
            new_workspace_isolation: WorkspaceIsolation::default(),
            project_location: String::new(),
            keep_last_model: false,
            keep_last_thinking: false,
            keep_last_mode: false,
            keep_last_options: false,
            last_model: Default::default(),
            last_thinking: Default::default(),
            last_mode: Default::default(),
            last_options: Default::default(),
            send_shortcut: SendShortcut::Enter,
            send_behavior: SendBehavior::Steer,
            show_all_usage_limits: false,
            link_open_target: LinkOpenTarget::default(),
            desktop_alerts: true,
            alerts: AlertsConfig::default(),
            budgets: crate::budgets::BudgetSettings::default(),
            bug_reports: crate::bug_reports::Settings::default(),
            chat_display: ChatDisplay::Full,
            space_hold_dictation_delay_ms: DEFAULT_SPACE_HOLD_DICTATION_DELAY_MS,
            mute_output_while_dictating: true,
            tinyasr: false,
            dictation_input_device: None,
            review_manager_dictation_before_send: false,
            instant_manager_commands: true,
            log_manager_requests: true,
            dictation_context_biasing: true,
            dictation_custom_terms: Vec::new(),
            auto_expand_reasoning: false,
            timeline_tasks: TimelineTasksConfig::default(),
            builtin_plugin_uis: BuiltinPluginUisConfig::default(),
            disabled_plugin_uis: BTreeSet::new(),
            show_fps_hud: true,
            adaptive_prefetch: true,
            show_overview: true,
            zen_mode: false,
            agent_graph_mode: GraphMode::default(),
            animate_interface: true,
            animation_effects: AnimationEffects::default(),
            animate_home: true,
            arena_visualizations: true,
            vsync: true,
            max_fps: None,
            download_updates: true,
            restart_on_update: true,
            experimental_plugin_catalog: false,
            microvm: Default::default(),
            experimental_aot_plugins: false,
            daemon_url: DEFAULT_DAEMON_URL.to_owned(),
            hosts: vec![SavedHost {
                id: "local".into(),
                label: LOCAL_HOST_NAME.into(),
                ws_url: DEFAULT_DAEMON_URL.to_owned(),
                relay_url: None,
                server_id: None,
                key_fingerprint: None,
                password: None,
                is_relay: false,
                status: "local".into(),
            }],
            clipboard_sync: ClipboardSyncConfig::default(),
            owner_avatar: OwnerAvatarConfig::Default,
            keybindings: crate::keybindings::KeybindingsConfig::default(),
            connectors: crate::connectors::ConnectorsConfig::default(),
        }
    }
}

impl AppConfig {
    /// Reset only the controls in Settings > Sidebar. Leave plugin modes and workspace pins alone.
    pub fn reset_sidebar(&mut self) {
        let defaults = Self::default();
        self.sidebar = defaults.sidebar;
        self.sidebar_sort = defaults.sidebar_sort;
        self.workspace_names = defaults.workspace_names;
        self.sidebar_trailing = defaults.sidebar_trailing;
        self.manager_pinned = defaults.manager_pinned;
        self.timeline_tasks.sidebar_tasks_card = defaults.timeline_tasks.sidebar_tasks_card;
        self.sidebar_show_agents = defaults.sidebar_show_agents;
        self.list_subagents = defaults.list_subagents;
        self.show_cpu_use = defaults.show_cpu_use;
        self.nested_workspaces = defaults.nested_workspaces;
    }

    /// Whether new releases are installed and restarted into without a click.
    pub const fn updates_automatically(&self) -> bool {
        self.download_updates && self.restart_on_update
    }

    /// Enables or disables all opt-in experimental feature flags (never arms YOLO mode).
    pub fn set_experimental_features(&mut self, enabled: bool) {
        self.experimental_aot_plugins = enabled;
        self.experimental_plugin_catalog = enabled;
        self.experimental_resource_qos = enabled;
        if !enabled {
            self.auto_optimize = false;
        }
        self.microvm.enabled = enabled;
    }

    /// Applies an onboarding feature preset, updating settings level, telemetry, experimental flags, and tool UI modes.
    pub fn apply_onboarding_preset(&mut self, preset: OnboardingPreset) {
        self.onboarding_preset = preset;
        self.interface_preset_custom = false;
        self.settings_level = preset.settings_level();
        let (show_cpu_use, show_fps_hud) = preset.telemetry_flags();
        self.show_cpu_use = show_cpu_use;
        self.show_fps_hud = show_fps_hud;
        self.set_experimental_features(preset.enables_experimental());
        self.auto_optimize = false;
        for (plugin_id, enabled) in preset.builtin_tool_states() {
            self.set_plugin_ui_mode(plugin_id, OnboardingPreset::tool_mode(enabled));
        }
    }

    /// A preset is active only while all its settings still match.
    pub(crate) fn active_interface_preset(&self) -> Option<OnboardingPreset> {
        let preset = self.onboarding_preset;
        let experimental = preset.enables_experimental();
        (!self.interface_preset_custom
            && self.settings_level == preset.settings_level()
            && (self.show_cpu_use, self.show_fps_hud) == preset.telemetry_flags()
            && self.experimental_aot_plugins == experimental
            && self.experimental_plugin_catalog == experimental
            && self.experimental_resource_qos == experimental
            && !self.auto_optimize
            && self.microvm.enabled == experimental
            && preset.builtin_tool_states().into_iter().all(|(id, enabled)| {
                self.plugin_ui_mode(id) == OnboardingPreset::tool_mode(enabled)
            }))
        .then_some(preset)
    }

    pub(crate) fn retain_custom_interface_preset(&mut self) {
        self.interface_preset_custom = self.active_interface_preset().is_none();
    }

    /// Apply only the preferences edited in setup so background updates survive.
    pub(crate) fn apply_setup(&mut self, draft: &Self) {
        self.apply_setup_with_preset(draft, false);
    }

    /// Apply setup preferences, copying preset-owned tool, telemetry, and experimental fields only when `preset_changed`.
    pub(crate) fn apply_setup_with_preset(&mut self, draft: &Self, preset_changed: bool) {
        self.settings_level = draft.settings_level;
        self.density = draft.density;
        self.tabs_on_left = draft.tabs_on_left;
        self.sidebar_show_agents = draft.sidebar_show_agents;
        self.list_subagents = draft.list_subagents;
        self.show_cpu_use = draft.show_cpu_use;
        self.show_overview = draft.show_overview;
        self.animate_interface = draft.animate_interface;
        self.animate_home = draft.animate_home;
        // Setup changes these only with its answer, so a change made elsewhere meanwhile stays.
        if self.setup_calm != draft.setup_calm {
            self.setup_calm = draft.setup_calm;
            self.arena_visualizations = draft.arena_visualizations;
        }
        self.animation_effects = draft.animation_effects;
        self.auto_expand_reasoning = draft.auto_expand_reasoning;
        self.send_shortcut = draft.send_shortcut;
        self.set_alert_mode(draft.alert_mode());
        self.alerts.sound = draft.alerts.sound;
        if preset_changed {
            self.onboarding_preset = draft.onboarding_preset;
            self.interface_preset_custom = draft.interface_preset_custom;
            self.show_fps_hud = draft.show_fps_hud;
            self.builtin_plugin_uis = draft.builtin_plugin_uis.clone();
            self.disabled_plugin_uis = draft.disabled_plugin_uis.clone();
            self.experimental_aot_plugins = draft.experimental_aot_plugins;
            self.experimental_plugin_catalog = draft.experimental_plugin_catalog;
            self.experimental_resource_qos = draft.experimental_resource_qos;
            self.auto_optimize = draft.auto_optimize;
            self.microvm.enabled = draft.microvm.enabled;
        }
    }

    /// The settings that Calm in setup turns off. They only serve to entertain.
    pub(crate) const fn playful_extras(&mut self) -> [&mut bool; 2] {
        [&mut self.arena_visualizations, &mut self.animate_home]
    }

    /// Whether the interface moves: Zen Mode overrides the setting without changing it.
    pub const fn animates_interface(&self) -> bool {
        self.animate_interface && !self.zen_mode
    }

    /// Whether Agent Arena shows its duel stage: Zen Mode overrides the setting without changing it.
    pub const fn show_arena_visualizations(&self) -> bool {
        self.arena_visualizations && !self.zen_mode
    }

    /// Clamped hold-Space dictation delay for empty message boxes.
    pub fn space_hold_dictation_delay(&self) -> std::time::Duration {
        let ms = self.space_hold_dictation_delay_ms.clamp(
            *SPACE_HOLD_DICTATION_DELAY_MS_RANGE.start(),
            *SPACE_HOLD_DICTATION_DELAY_MS_RANGE.end(),
        );
        std::time::Duration::from_millis(u64::from(ms))
    }

    pub fn alert_mode(&self) -> AlertMode {
        if !self.desktop_alerts {
            AlertMode::Quiet
        } else if self.alerts.needs_input_only {
            AlertMode::NeedsInput
        } else {
            AlertMode::Standard
        }
    }

    pub fn set_alert_mode(&mut self, mode: AlertMode) {
        self.desktop_alerts = mode != AlertMode::Quiet;
        self.alerts.needs_input_only = mode == AlertMode::NeedsInput;
    }

    pub const fn effective_nested_workspaces(&self) -> bool {
        self.builtin_plugin_uis.use_nested_workspaces() && self.nested_workspaces
    }

    /// Display name for the persistent Manager assistant, falling back to `"Manager"` when unset.
    pub fn manager_display_name(&self) -> &str {
        let trimmed = self.manager_name.trim();
        if trimmed.is_empty() {
            "Manager"
        } else {
            trimmed
        }
    }

    pub fn is_plugin_ui_disabled(&self, plugin_id: &str) -> bool {
        let canonical = crate::plugins::canonical_plugin_id(plugin_id);
        self.disabled_plugin_uis.contains(canonical)
            || crate::plugins::legacy_plugin_id(canonical)
                .is_some_and(|legacy| self.disabled_plugin_uis.contains(legacy))
    }

    fn clear_disabled_plugin_ui(&mut self, plugin_id: &str) {
        let canonical = crate::plugins::canonical_plugin_id(plugin_id);
        self.disabled_plugin_uis.remove(canonical);
        if let Some(legacy) = crate::plugins::legacy_plugin_id(canonical) {
            self.disabled_plugin_uis.remove(legacy);
        }
    }

    /// Whether `plugin_id`'s compiled client UI components should load and render.
    /// Returns `false` when compiled plugins are off, the plugin's UI is disabled, or a built-in UI is active for it.
    pub fn uses_compiled_plugin_ui(&self, plugin_id: &str) -> bool {
        self.experimental_aot_plugins
            && !self.is_plugin_ui_disabled(plugin_id)
            && !self.builtin_plugin_uis.uses_builtin_for(plugin_id)
    }

    /// Current client UI mode for `plugin_id`.
    pub fn plugin_ui_mode(&self, plugin_id: &str) -> PluginUiMode {
        if self.builtin_plugin_uis.uses_builtin_for(plugin_id) {
            PluginUiMode::BuiltIn
        } else if self.is_plugin_ui_disabled(plugin_id) {
            PluginUiMode::Off
        } else {
            PluginUiMode::Plugin
        }
    }

    /// Sets the client UI mode for `plugin_id` without changing its daemon enabled state.
    pub fn set_plugin_ui_mode(&mut self, plugin_id: &str, mode: PluginUiMode) {
        let canonical = crate::plugins::canonical_plugin_id(plugin_id);
        match mode {
            PluginUiMode::BuiltIn if BuiltinPluginUisConfig::has_builtin(canonical) => {
                if !self.builtin_plugin_uis.enabled {
                    // The switch for all of them kept the others off, so they stay off.
                    self.builtin_plugin_uis = BuiltinPluginUisConfig {
                        enabled: true,
                        subscriptions: false,
                        aliases: false,
                        cleanup: false,
                        yolo: false,
                        daybreak: false,
                        nested_workspaces: false,
                        spydr: false,
                        quick_terminal: false,
                        statistics: false,
                        skills: false,
                        schedules: false,
                        agent_graph: false,
                        agent_arena: false,
                        resources: false,
                        map: false,
                        sweep: false,
                        import_sessions: false,
                        bug_reports: false,
                        visual_ask: false,
                    };
                }
                self.builtin_plugin_uis.set_builtin_for(canonical, true);
                self.clear_disabled_plugin_ui(canonical);
            }
            PluginUiMode::BuiltIn | PluginUiMode::Off => {
                self.clear_disabled_plugin_ui(canonical);
                self.disabled_plugin_uis.insert(canonical.to_owned());
                self.builtin_plugin_uis.set_builtin_for(canonical, false);
            }
            PluginUiMode::Plugin => {
                self.clear_disabled_plugin_ui(canonical);
                self.builtin_plugin_uis.set_builtin_for(canonical, false);
            }
        }
    }

    /// Resolves `$XDG_CACHE_HOME/hexu-ui/aot-plugins`, `%LOCALAPPDATA%\hexu-ui\aot-plugins` on Windows,
    /// or `~/.cache/hexu-ui/aot-plugins`. Returns `None` if no absolute base directory is known.
    pub(crate) fn aot_cache_dir_opt() -> Option<PathBuf> {
        let home = crate::plugins::real_user_home();
        resolve_aot_cache_dir_with(
            cfg!(windows),
            std::env::var_os("XDG_CACHE_HOME").as_deref(),
            std::env::var_os("LOCALAPPDATA").as_deref(),
            (!home.as_os_str().is_empty()).then_some(home.as_path()),
        )
    }

    /// Resolves `$XDG_CACHE_HOME/hexu-ui/aot-plugins` for Porffor-compiled plugin `.so` artifacts.
    pub fn aot_cache_dir() -> PathBuf {
        Self::aot_cache_dir_opt().unwrap_or_default()
    }

    /// Resolves `~/.hexu/ui/config.json`. Returns `None` if no absolute base directory is known.
    pub(crate) fn config_path_opt() -> Option<PathBuf> {
        crate::session::state_dir().map(|dir| dir.join("config.json"))
    }

    /// Resolves the local `config.json` path (empty when no absolute directory is known).
    pub fn config_path() -> PathBuf {
        Self::config_path_opt().unwrap_or_default()
    }

    /// Manual frame rate cap clamped to [`MAX_FPS_RANGE`], or `None` when uncapped.
    pub const fn effective_max_fps(&self) -> Option<u32> {
        match self.max_fps {
            Some(fps) => Some(clamp_max_fps(fps)),
            None => None,
        }
    }

    /// Clamps numeric fields to valid bounds.
    pub fn clamp(&mut self) {
        if !SidebarSection::ALL.iter().all(|section| self.sidebar.order.contains(section)) {
            self.sidebar.order = SidebarSection::ALL;
        }
        self.max_fps = self.max_fps.map(clamp_max_fps);
        self.split_pane_gap = self.split_pane_gap.min(MAX_SPLIT_PANE_GAP);
        self.ui_font_size = self
            .ui_font_size
            .clamp(*UI_FONT_RANGE.start(), *UI_FONT_RANGE.end());
        self.content_font_size = self
            .content_font_size
            .clamp(*CONTENT_FONT_RANGE.start(), *CONTENT_FONT_RANGE.end());
        self.code_font_size = self
            .code_font_size
            .clamp(*CODE_FONT_RANGE.start(), *CODE_FONT_RANGE.end());
        self.terminal_font_size = self
            .terminal_font_size
            .clamp(*CODE_FONT_RANGE.start(), *CODE_FONT_RANGE.end());
        self.user_bubble_percent = self
            .user_bubble_percent
            .clamp(*USER_BUBBLE_RANGE.start(), *USER_BUBBLE_RANGE.end());
        self.space_hold_dictation_delay_ms = self.space_hold_dictation_delay_ms.clamp(
            *SPACE_HOLD_DICTATION_DELAY_MS_RANGE.start(),
            *SPACE_HOLD_DICTATION_DELAY_MS_RANGE.end(),
        );
        self.dictation_custom_terms =
            crate::dictation::context_bias::sanitize_custom_terms(&self.dictation_custom_terms);
        self.timeline_tasks.details_zoom_percent =
            self.timeline_tasks.details_zoom_percent.clamp(60, 190);
        self.bug_reports.clamp();
        self.clipboard_sync.clamp();
        self.microvm.limits.clamp();
        if self.daemon_url.trim().is_empty() {
            self.daemon_url = DEFAULT_DAEMON_URL.to_owned();
        }
    }

    /// Loads config from disk. If no `hexu-ui` config exists yet, automatically imports
    /// settings from the official Paseo client UI (`@paseo:app-settings`), and always
    /// merges discovered hosts from `@paseo:daemon-registry` and `~/.paseo/hosts.json`.
    #[allow(dead_code)]
    pub fn load() -> Self {
        let mut cfg = Self::load_fast();
        cfg.merge_discovered_hosts();
        cfg.clamp();
        cfg
    }

    /// Loads `config.json` without scanning external host registries (call `merge_discovered_hosts`
    /// or `merge_hosts` asynchronously off the startup critical path).
    pub fn load_fast() -> Self {
        let mut cfg = Self::config_path_opt()
            .and_then(|path| Self::read(&path, Self::save_path().is_some()))
            .unwrap_or_else(|| {
            let mut imported = Self::default();
            imported.import_official_paseo_settings();
            if cfg!(any(target_os = "linux", target_os = "macos", target_os = "windows"))
                && crate::plugin_aot::has_source_compiler()
            {
                imported.experimental_aot_plugins = true;
                imported.builtin_plugin_uis.subscriptions = false;
                imported.builtin_plugin_uis.aliases = false;
                imported.builtin_plugin_uis.cleanup = false;
                imported.builtin_plugin_uis.yolo = false;
                imported.builtin_plugin_uis.daybreak = false;
                imported.builtin_plugin_uis.nested_workspaces = false;
            }
            imported.setup_pending = true;
            imported
        });
        if cfg.hosts.is_empty() {
            cfg.hosts.push(SavedHost {
                id: "local".into(),
                label: LOCAL_HOST_NAME.into(),
                ws_url: cfg.daemon_url.clone(),
                relay_url: None,
                server_id: None,
                key_fingerprint: None,
                password: None,
                is_relay: false,
                status: "local".into(),
            });
        }
        cfg.join_hosts();
        cfg.clamp();
        if Self::save_path().is_some()
            && let Ok(serde_json::Value::Object(map)) = serde_json::to_value(&cfg)
        {
            *LAST_CONFIG_BASE.lock().unwrap_or_else(|e| e.into_inner()) = Some(map);
        }
        cfg
    }

    /// Whether [`Self::load_fast`] found settings that it could not read, asked once.
    pub(crate) fn take_unreadable() -> bool {
        UNREADABLE.swap(false, std::sync::atomic::Ordering::Relaxed)
    }

    /// The settings in `path`, or `None` without the file. One that cannot be read gives the
    /// defaults, and with `keep` it stays as `config.json.broken`.
    fn read(path: &std::path::Path, keep: bool) -> Option<Self> {
        let raw = match std::fs::read(path) {
            Ok(raw) => raw,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return None,
            Err(err) => {
                if keep {
                    UNREADABLE.store(true, std::sync::atomic::Ordering::Relaxed);
                    crate::session::set_aside(path, &err);
                }
                return Some(Self::default());
            }
        };
        Some(serde_json::from_slice(&raw).unwrap_or_else(|err| {
            log::warn!("cannot read the settings in {}: {err}", path.display());
            if keep {
                UNREADABLE.store(true, std::sync::atomic::Ordering::Relaxed);
                keep_unreadable(path, &raw);
            }
            Self::default()
        }))
    }

    /// Joins the entries of one host into the first of them.
    fn join_hosts(&mut self) {
        let mut joined: Vec<SavedHost> = Vec::with_capacity(self.hosts.len());
        for host in std::mem::take(&mut self.hosts) {
            match joined.iter_mut().find(|known| known.is_at(&host.ws_url)) {
                Some(known) => {
                    known.take_relay_link(&host);
                    known.password = known.password.take().or(host.password);
                }
                None => joined.push(host),
            }
        }
        self.hosts = joined;
        self.upgrade_daemon_url();
    }

    /// Gives a bare relay `daemon_url` the key of the saved host it leads to.
    fn upgrade_daemon_url(&mut self) -> bool {
        if relay_key_fingerprint(&self.daemon_url).is_some() {
            return false;
        }
        let Some(host) = self.hosts.iter().find(|host| {
            host.is_at(&self.daemon_url) && relay_key_fingerprint(&host.ws_url).is_some()
        }) else {
            return false;
        };
        self.daemon_url.clone_from(&host.ws_url);
        true
    }

    /// Gives the saved entries of `found`, and `daemon_url`, the relay key they lack.
    fn upgrade_relay(&mut self, found: &SavedHost) -> bool {
        let mut upgraded = false;
        for known in self.hosts.iter_mut().filter(|known| known.is_same_host(found)) {
            let old = known.ws_url.clone();
            if known.take_relay_link(found) {
                upgraded = true;
                if self.daemon_url == old {
                    self.daemon_url.clone_from(&known.ws_url);
                }
            }
        }
        self.upgrade_daemon_url() || upgraded
    }

    /// `url`, or the relay link of its host if `url` is a relay address without a key. Looks in the
    /// saved hosts, then in the external registries, and saves what it repairs.
    pub fn with_relay_key(&mut self, url: String) -> String {
        self.with_relay_key_from(url, |config| {
            if !cfg!(test) {
                config.merge_discovered_hosts();
            }
        })
    }

    fn with_relay_key_from(&mut self, url: String, discover: impl FnOnce(&mut Self)) -> String {
        let Some(server_id) = Connection::parse(&url).ok().and_then(|target| target.keyless_relay_server()) else {
            return url;
        };
        let find = |config: &Self| {
            config.hosts.iter().find_map(|host| {
                let is_named = host.id == server_id || host.server_id.as_ref() == Some(&server_id);
                let (link, _) = host.relay_link().filter(|_| is_named || host.is_at(&url))?;
                Some((link.to_owned(), host.clone()))
            })
        };
        let found = find(self).or_else(|| {
            discover(self);
            find(self)
        });
        let Some((link, host)) = found else {
            return url;
        };
        self.upgrade_relay(&host);
        self.save();
        link
    }

    /// Adds a host, unless the list has it. A listed one gets the relay key it lacks.
    fn add_host(&mut self, host: SavedHost) -> bool {
        let is_new = !self.hosts.iter().any(|known| known.is_same_host(&host));
        self.upgrade_relay(&host);
        if is_new {
            self.hosts.push(host);
            self.upgrade_daemon_url();
        }
        is_new
    }

    /// Discovers external hosts from `@paseo:daemon-registry` and `~/.paseo/hosts.json`.
    pub fn discover_hosts(daemon_url: &str) -> Vec<SavedHost> {
        let mut tmp = Self {
            daemon_url: daemon_url.to_owned(),
            ..Self::default()
        };
        tmp.merge_discovered_hosts();
        tmp.hosts
    }

    /// Adds or updates a saved remote host by `server_id`, `id`, or `ws_url`.
    pub fn upsert_saved_host(&mut self, host: SavedHost) {
        if let Some(existing) = self.hosts.iter_mut().find(|h| {
            (host.server_id.is_some() && h.server_id == host.server_id)
                || h.id == host.id
                || h.ws_url == host.ws_url
        }) {
            existing.label = host.label;
            existing.ws_url = host.ws_url;
            if host.relay_url.is_some() {
                existing.relay_url = host.relay_url;
            }
            if host.server_id.is_some() {
                existing.server_id = host.server_id;
            }
            if host.key_fingerprint.is_some() {
                existing.key_fingerprint = host.key_fingerprint;
            }
            if host.password.is_some() {
                existing.password = host.password;
            }
            existing.is_relay = host.is_relay;
            existing.status = host.status;
            return;
        }
        self.hosts.push(host);
    }

    /// Attaches a relay pairing URL to an existing saved host.
    pub fn set_host_relay_url(
        &mut self,
        host_id: &str,
        relay_url: String,
        server_id: Option<String>,
        key_fingerprint: Option<String>,
    ) -> bool {
        let Some(host) = self.hosts.iter_mut().find(|h| h.id == host_id) else {
            return false;
        };
        host.relay_url = Some(relay_url);
        if server_id.is_some() && host.server_id.is_none() {
            host.server_id = server_id;
        }
        if key_fingerprint.is_some() && host.key_fingerprint.is_none() {
            host.key_fingerprint = key_fingerprint;
        }
        true
    }

    /// Removes a saved remote host (never removes the built-in `"local"` entry).
    pub fn remove_saved_host(&mut self, host_id: &str) -> bool {
        if host_id == "local" {
            return false;
        }
        let before = self.hosts.len();
        self.hosts.retain(|h| h.id != host_id);
        self.sidebar.hidden_hosts.remove(host_id);
        self.sidebar.split_projects.retain(|_, hosts| {
            hosts.remove(host_id);
            !hosts.is_empty()
        });
        self.hosts.len() != before
    }

    /// Merges asynchronously discovered hosts into `self.hosts` without duplicating entries.
    /// Returns whether a saved address got the relay key it lacked.
    pub fn merge_hosts(&mut self, discovered: Vec<SavedHost>) -> bool {
        let mut upgraded = false;
        for host in discovered {
            upgraded |= self.upgrade_relay(&host);
            if let Some(existing) = self.hosts.iter_mut().find(|known| known.is_same_host(&host)) {
                if existing.status == "saved" && host.status != "saved" {
                    existing.status = host.status;
                }
                continue;
            }
            self.hosts.push(host);
        }
        self.upgrade_daemon_url() || upgraded
    }

    /// Reads `@paseo:app-settings` from the official Paseo GPUI client storage directory.
    pub fn import_official_paseo_settings(&mut self) -> bool {
        let Some(settings) = read_official_storage_key("@paseo:app-settings") else {
            return false;
        };
        self.apply_official_settings(&settings);
        let changes = read_official_storage_key("@paseo:changes-preferences");
        if let Some(hide) = changes.and_then(|v| v.get("hideWhitespace")?.as_bool()) {
            self.hide_whitespace = hide;
        }
        true
    }

    fn apply_official_settings(&mut self, val: &serde_json::Value) {
        if let Some(t) = val.get("theme").and_then(|v| v.as_str())
            && let Some(kind) = ThemeKind::from_name(t)
        {
            self.theme = kind;
        }
        if let Some(n) = val.get("uiBaseFontSize").and_then(|v| v.as_f64()) {
            self.ui_font_size = n as f32;
        }
        if let Some(n) = val.get("contentFontSize").and_then(|v| v.as_f64()) {
            self.content_font_size = n as f32;
        }
        if let Some(n) = val.get("codeFontSize").and_then(|v| v.as_f64()) {
            self.code_font_size = n as f32;
        }
        if let Some(cw) = val.get("contentWidth").and_then(|v| v.as_str()) {
            self.content_width = match cw {
                "wide" => ContentWidthPreset::Wide,
                "full" => ContentWidthPreset::Full,
                _ => ContentWidthPreset::Default,
            };
        }
        if let Some(sc) = val.get("sendShortcut").and_then(|v| v.as_str()) {
            self.send_shortcut = if sc == "mod-enter" {
                SendShortcut::ModEnter
            } else {
                SendShortcut::Enter
            };
        }
        if let Some(sb) = val.get("sendBehavior").and_then(|v| v.as_str()) {
            self.send_behavior = match sb {
                "queue" => SendBehavior::Queue,
                "interrupt" => SendBehavior::Interrupt,
                _ => SendBehavior::Steer,
            };
        }
        if let Some(cd) = val.get("chatDisplay").and_then(|v| v.as_str()) {
            self.chat_display = match cd {
                "collapseToolCalls" => ChatDisplay::CollapseToolCalls,
                "collapseTurns" => ChatDisplay::CollapseTurns,
                _ => ChatDisplay::Full,
            };
        }
        if let Some(ae) = val.get("autoExpandReasoning").and_then(|v| v.as_bool()) {
            self.auto_expand_reasoning = ae;
        }
        if let Some(tr) = val.get("sidebarWorkspaceTrailing").and_then(|v| v.as_str()) {
            self.sidebar_trailing = match tr {
                "none" => SidebarTrailing::None,
                "diff" => SidebarTrailing::Changes,
                _ => SidebarTrailing::Timestamp,
            };
        }
        if let Some(source) = val.get("workspaceTitleSource").and_then(|v| v.as_str()) {
            self.workspace_names = match source {
                "branch" => WorkspaceNames::Branch,
                _ => WorkspaceNames::Title,
            };
        }
        let alerts = &mut self.alerts;
        for (path, on) in [
            ("/notifications/enabled", &mut self.desktop_alerts),
            ("/notifications/hidePreviews", &mut alerts.hide_previews),
            ("/notifications/events/agentPermission", &mut alerts.permission),
            ("/notifications/events/agentError", &mut alerts.error),
            ("/notifications/events/agentFinished", &mut alerts.finished),
            ("/notifications/plugins/enabled", &mut alerts.plugins),
        ] {
            if let Some(chosen) = val.pointer(path).and_then(|v| v.as_bool()) {
                *on = chosen;
            }
        }
    }

    /// Merges hosts from official Paseo client `@paseo:daemon-registry` and `~/.paseo/hosts.json`.
    pub fn merge_discovered_hosts(&mut self) {
        let registry = read_official_storage_key("@paseo:daemon-registry")
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default();
        let daemon_hosts = crate::places::paseo_home()
            .and_then(|home| std::fs::read_to_string(home.join("hosts.json")).ok())
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();
        self.merge_host_entries(registry, daemon_hosts);
    }

    /// Merges the entries of `@paseo:daemon-registry` and of `hosts.json`.
    fn merge_host_entries(&mut self, registry: Vec<serde_json::Value>, daemon_hosts: Vec<serde_json::Value>) {
        if self.hosts.is_empty() {
            self.hosts.push(SavedHost {
                id: "local".into(),
                label: LOCAL_HOST_NAME.into(),
                ws_url: self.daemon_url.clone(),
                relay_url: None,
                server_id: None,
                key_fingerprint: None,
                password: None,
                is_relay: false,
                status: "local".into(),
            });
        }
        // The hosts of the registry that the list has under another id.
        let mut listed = Vec::new();
        // 1. Official client `@paseo:daemon-registry`
        for entry in registry {
            let server_id = entry
                .get("serverId")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_owned();
            let label = entry
                .get("label")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or(&server_id)
                .to_owned();
            if server_id.is_empty() {
                continue;
            }
            let mut ws_url = String::new();
            let mut is_relay = false;
            let mut relay_url = None;
            if let Some(conns) = entry.get("connections").and_then(|v| v.as_array()) {
                for c in conns {
                    let ctype = c.get("type").and_then(|v| v.as_str()).unwrap_or("");
                    if ctype == "directTcp"
                        && let Some(ep) = c.get("endpoint").and_then(|v| v.as_str())
                    {
                        ws_url = format!("ws://{ep}/ws");
                        is_relay = false;
                        relay_url = None;
                        break;
                    } else if ctype == "relay"
                        && ws_url.is_empty()
                        && let Some(ep) = c.get("relayEndpoint").and_then(|v| v.as_str())
                    {
                        relay_url = registry_relay_link(c, &server_id);
                        ws_url = relay_url.clone().unwrap_or_else(|| {
                            format!("wss://{ep}/ws?serverId={server_id}&role=client&v=2")
                        });
                        is_relay = true;
                    }
                }
            }
            if ws_url.is_empty() {
                continue;
            }
            let is_new = self.add_host(SavedHost {
                id: server_id.clone(),
                label,
                ws_url,
                key_fingerprint: relay_url.as_deref().and_then(relay_key_fingerprint),
                relay_url,
                server_id: Some(server_id.clone()),
                password: None,
                is_relay,
                status: "saved".into(),
            });
            if !is_new {
                listed.push(server_id);
            }
        }
        // 2. Daemon `~/.paseo/hosts.json`
        for entry in daemon_hosts {
            let server_id = entry
                .get("serverId")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_owned();
            let label = entry
                .get("label")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or(&server_id)
                .to_owned();
            let status = entry
                .get("status")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown")
                .to_owned();
            let target = entry
                .get("targetDescription")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if server_id.is_empty() {
                continue;
            }
            let known = self.hosts.iter_mut().find(|h| h.id == server_id);
            let is_listed = known.is_some() || listed.contains(&server_id);
            if let Some(existing) = known {
                existing.status.clone_from(&status);
            }
            let (relay_url, key_fingerprint) = entry
                .get("connection")
                .and_then(|v| v.as_str())
                .and_then(|link| Some((link.to_owned(), relay_key_fingerprint(link)?)))
                .unzip();
            let is_relay = relay_url.is_some() || target.starts_with("relay://");
            let ws_url = if let Some(link) = &relay_url {
                link.clone()
            } else if is_relay {
                let rest = target.trim_start_matches("relay://");
                let ep = rest.split('/').next().unwrap_or("relay.paseo.sh:443");
                format!("wss://{ep}/ws?serverId={server_id}&role=client&v=2")
            } else if !target.is_empty() {
                format!("ws://{target}/ws")
            } else {
                continue;
            };
            let host = SavedHost {
                id: server_id.clone(),
                label,
                ws_url,
                relay_url,
                server_id: Some(server_id),
                key_fingerprint,
                password: None,
                is_relay,
                status,
            };
            if is_listed {
                self.upgrade_relay(&host);
            } else {
                self.add_host(host);
            }
        }
    }

    /// Queues the latest config for an atomic write on a background thread.
    pub fn save(&self) {
        if let Some(path) = Self::save_path() {
            self.queue_save(path);
        }
    }

    /// Where [`Self::save`] writes. Tests get `None`: they run as the user and would replace the
    /// user's settings with their own.
    fn save_path() -> Option<PathBuf> {
        (!cfg!(test)).then(Self::config_path_opt).flatten()
    }

    fn queue_save(&self, path: PathBuf) {
        let Ok(json) = serde_json::to_string_pretty(self) else {
            return;
        };
        if let Some(writer) = CONFIG_WRITER.get_or_init(ConfigWriter::spawn) {
            let (lock, ready) = &**writer;
            lock.lock().unwrap().pending = Some((path, json));
            ready.notify_all();
        } else {
            write_config_atomic(&path, &json);
        }
    }

    /// Waits for pending and in-flight settings writes.
    pub fn flush_saves() {
        if let Some(Some(writer)) = CONFIG_WRITER.get() {
            let (lock, ready) = &**writer;
            drop(
                ready
                    .wait_while(lock.lock().unwrap(), |state| {
                        state.writing || state.pending.is_some()
                    })
                    .unwrap(),
            );
        }
    }
}

type ConfigWriterSlot = std::sync::Arc<(std::sync::Mutex<ConfigWriter>, std::sync::Condvar)>;

static UNREADABLE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

static CONFIG_WRITER: std::sync::OnceLock<Option<ConfigWriterSlot>> = std::sync::OnceLock::new();

#[derive(Default)]
struct ConfigWriter {
    pending: Option<(PathBuf, String)>,
    writing: bool,
}

impl ConfigWriter {
    fn spawn() -> Option<ConfigWriterSlot> {
        use std::sync::{Arc, Condvar, Mutex};

        let writer = Arc::new((Mutex::new(Self::default()), Condvar::new()));
        let worker = Arc::clone(&writer);
        std::thread::Builder::new()
            .name("hexu-config-save".into())
            .spawn(move || {
                crate::perf::make_thread_idle();
                let (lock, ready) = &*worker;
                let mut state = lock.lock().unwrap();
                loop {
                    state = ready.wait_while(state, |state| state.pending.is_none()).unwrap();
                    let (path, json) = state.pending.take().unwrap();
                    state.writing = true;
                    drop(state);
                    write_config_atomic(&path, &json);
                    state = lock.lock().unwrap();
                    state.writing = false;
                    ready.notify_all();
                }
            })
            .ok()?;
        Some(writer)
    }
}

static LAST_CONFIG_BASE: std::sync::Mutex<Option<serde_json::Map<String, serde_json::Value>>> =
    std::sync::Mutex::new(None);

/// Merges fields changed relative to `base` into the current on-disk `config.json`
/// under an exclusive lock so two concurrent hexu-ui windows do not overwrite each other's
/// unrelated settings or saved hosts.
pub(crate) fn save_config_merged(
    path: &std::path::Path,
    json: &str,
    base: Option<&serde_json::Map<String, serde_json::Value>>,
) -> std::io::Result<serde_json::Map<String, serde_json::Value>> {
    let parent = path.parent().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "config path has no parent")
    })?;
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("config.json");
    let _lock = crate::session::lock_private(parent, ".config.lock")?;
    let new_obj = match serde_json::from_str::<serde_json::Value>(json) {
        Ok(serde_json::Value::Object(map)) => map,
        _ => {
            crate::session::write_private(parent, name, json.as_bytes())?;
            return Ok(serde_json::Map::new());
        }
    };
    let merged = if let Some(base_obj) = base
        && let Ok(disk_bytes) = std::fs::read(path)
        && let Ok(serde_json::Value::Object(mut disk_obj)) = serde_json::from_slice(&disk_bytes)
    {
        for (key, value) in &new_obj {
            if base_obj.get(key) != Some(value) {
                let value = if key == "hosts" {
                    merge_saved_hosts(base_obj.get(key), value, disk_obj.get(key))
                } else {
                    value.clone()
                };
                disk_obj.insert(key.clone(), value);
            }
        }
        for key in base_obj.keys() {
            if !new_obj.contains_key(key) {
                disk_obj.remove(key);
            }
        }
        disk_obj
    } else {
        new_obj.clone()
    };
    let out = serde_json::to_string_pretty(&merged)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    crate::session::write_private(parent, name, out.as_bytes())?;
    Ok(new_obj)
}

fn merge_saved_hosts(
    base: Option<&serde_json::Value>,
    own: &serde_json::Value,
    disk: Option<&serde_json::Value>,
) -> serde_json::Value {
    use serde_json::Value;
    let index = |value: Option<&Value>| -> Option<Vec<(String, Value)>> {
        value?
            .as_array()?
            .iter()
            .map(|host| Some((host.get("id")?.as_str()?.to_owned(), host.clone())))
            .collect()
    };
    let Some(own_hosts) = index(Some(own)) else {
        return own.clone();
    };
    let base_hosts = index(base).unwrap_or_default();
    let mut merged = index(disk).unwrap_or_default();
    merged.retain(|(id, _)| {
        !base_hosts.iter().any(|(old, _)| old == id)
            || own_hosts.iter().any(|(current, _)| current == id)
    });
    for (id, host) in own_hosts {
        if base_hosts
            .iter()
            .any(|(old_id, old)| *old_id == id && *old == host)
        {
            continue;
        }
        if let Some((_, current)) = merged.iter_mut().find(|(other, _)| *other == id) {
            *current = host;
        } else {
            merged.push((id, host));
        }
    }
    Value::Array(merged.into_iter().map(|(_, host)| host).collect())
}

/// Readable by the user only, since a saved host can have a password.
fn write_config_atomic(path: &std::path::Path, json: &str) {
    let base = LAST_CONFIG_BASE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    match save_config_merged(path, json, base.as_ref()) {
        Ok(written) if !written.is_empty() => {
            *LAST_CONFIG_BASE.lock().unwrap_or_else(|e| e.into_inner()) = Some(written);
        }
        Ok(_) => {}
        Err(err) => {
            log::warn!("could not save settings to {}: {err}", path.display());
        }
    }
}

/// Checks whether `path` is absolute for the target platform.
/// Recognizes Windows drive (`C:\...`) and UNC (`\\server\...`) paths on Unix, and POSIX leading
/// `/` paths on Windows, so cross-platform path resolution tests run on every OS.
fn is_absolute_for_platform(path: &std::path::Path, is_windows: bool) -> bool {
    if is_windows == cfg!(windows) {
        return path.is_absolute();
    }
    let bytes = path.as_os_str().as_encoded_bytes();
    if is_windows {
        let has_drive = bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && matches!(bytes[2], b'\\' | b'/');
        let is_unc = bytes.len() >= 2 && bytes[0] == b'\\' && bytes[1] == b'\\';
        has_drive || is_unc
    } else {
        bytes.starts_with(b"/")
    }
}

fn absolute_dir_var(raw: Option<&std::ffi::OsStr>, is_windows: bool, ignore_subs: bool) -> Option<PathBuf> {
    let raw = raw?;
    if let Some(text) = raw.to_str()
        && (text.trim().is_empty()
            || (ignore_subs
                && (text.contains("paseo-subscriptions")
                    || text.contains("subscriptions/data/homes")
                    || text.contains("subscriptions\\data\\homes"))))
    {
        return None;
    }
    let path = PathBuf::from(raw);
    is_absolute_for_platform(&path, is_windows).then_some(path)
}

fn resolve_aot_cache_dir_with(
    is_windows: bool,
    xdg_cache: Option<&std::ffi::OsStr>,
    local_appdata: Option<&std::ffi::OsStr>,
    home: Option<&std::path::Path>,
) -> Option<PathBuf> {
    if let Some(xdg) = absolute_dir_var(xdg_cache, is_windows, true) {
        return Some(xdg.join("hexu-ui").join("aot-plugins"));
    }
    if is_windows
        && let Some(base) = absolute_dir_var(local_appdata, true, false)
    {
        return Some(base.join("hexu-ui").join("aot-plugins"));
    }
    let home = home.filter(|h| is_absolute_for_platform(h, is_windows))?;
    Some(home.join(".cache").join("hexu-ui").join("aot-plugins"))
}

/// Copies settings that cannot be read to `config.json.broken`, because the next save replaces them.
fn keep_unreadable(path: &std::path::Path, raw: &[u8]) {
    let Some(parent) = path.parent() else {
        return;
    };
    if let Err(err) = crate::session::write_private(parent, "config.json.broken", raw) {
        log::warn!("could not keep a copy of the unreadable settings: {err}");
    }
}

/// Scans the official Paseo GPUI client storage directory for a specific storage key
/// (e.g. `@paseo:app-settings` or `@paseo:daemon-registry`) and parses its JSON `value`.
fn read_official_storage_key(target_key: &str) -> Option<serde_json::Value> {
    let storage_dir = crate::plugins::real_user_home()
        .join(".local/share/react-native-gpui-paseo-gpui/paseo-gpui/storage");
    let entries = std::fs::read_dir(&storage_dir).ok()?;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Ok(raw) = std::fs::read_to_string(&p) else {
            continue;
        };
        if !raw.contains(target_key) {
            continue;
        }
        let Ok(wrapper) = serde_json::from_str::<serde_json::Value>(&raw) else {
            continue;
        };
        if wrapper.get("key").and_then(|v| v.as_str()) != Some(target_key) {
            continue;
        }
        if let Some(val_str) = wrapper.get("value").and_then(|v| v.as_str())
            && let Ok(parsed) = serde_json::from_str::<serde_json::Value>(val_str)
        {
            return Some(parsed);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    #[test]
    fn animation_effect_preferences_default_and_round_trip() {
        let legacy: super::AppConfig = serde_json::from_str(r#"{"animateInterface":false,"animateHome":false}"#).unwrap();
        assert!(!legacy.animate_interface);
        assert!(!legacy.animate_home);
        let defaults = super::AnimationEffects::default();
        assert_eq!(legacy.animation_effects, defaults);
        assert!(serde_json::to_value(defaults).unwrap().as_object().unwrap().values().all(|value| value == true));

        let partial: super::AppConfig = serde_json::from_str(r#"{"animationEffects":{"glassLighting":false}}"#).unwrap();
        assert_eq!(partial.animation_effects, super::AnimationEffects { glass_lighting: false, ..defaults });
        assert!(partial.animate_home && partial.animate_interface);
        let serialized = serde_json::to_string(&partial).unwrap();
        assert_eq!(serde_json::from_str::<super::AppConfig>(&serialized).unwrap(), partial);
    }

    use super::*;
    use serde_json::json;

    #[test]
    fn sidebar_defaults_preserve_existing_layout_and_restore_session_folds() {
        let legacy: AppConfig = serde_json::from_value(json!({"managerPinned": false, "sidebarShowAgents": true})).unwrap();
        assert!(!legacy.manager_pinned && legacy.sidebar_show_agents);
        assert_eq!(legacy.sidebar, SidebarConfig::default());
        assert_eq!(legacy.sidebar.initial_folds([true, false, true]), [true, false, true]);
        assert!(legacy.sidebar.show_badges && legacy.sidebar.tools.visible);
        let mut config: AppConfig = serde_json::from_value(json!({
            "sidebar": {"inbox": {"start": "collapsed"}, "tools": {"start": "expanded"}, "working": {"visible": false}}
        })).unwrap();
        assert_eq!(config.sidebar.initial_folds([true, true, false]), [false, true, true]);
        assert!(config.sidebar.inbox.visible && !config.sidebar.working.visible);
        config.sidebar.order.swap(0, 4);
        config.sidebar.show_badges = false;
        config.sidebar.hidden_categories.insert(ToolCategory::Safety);
        config.sidebar.toggle_pin("hexu-ui-map");
        config.sidebar.set_tool_visible("screen:4:demo:logs", false);
        let saved = serde_json::to_value(&config).unwrap();
        assert_eq!(saved["sidebar"]["order"][0], "tools");
        assert_eq!(serde_json::from_value::<AppConfig>(saved).unwrap(), config);
        config.sidebar.order = [SidebarSection::Inbox; 5];
        config.clamp();
        assert_eq!(config.sidebar.order, SidebarSection::ALL);
    }

    #[test]
    fn sidebar_visibility_keeps_pins_and_reset_preserves_non_sidebar_preferences() {
        let mut config = AppConfig::default();
        config.timeline_tasks.tool_icons = false;
        config.set_plugin_ui_mode("hexu-ui-skills", PluginUiMode::Off);
        config.settings_level = SettingsLevel::Expert;
        config.manager_name = "Team".to_owned();
        config.density = DensityPreset::Comfortable;
        let before = config.clone();
        let key = "hexu-ui-map";
        let category = ToolCategory::Views;
        let sidebar = &mut config.sidebar;
        sidebar.toggle_pin(key);
        sidebar.hidden_categories.insert(category);
        assert!(!sidebar.tool_visible(category, key));
        sidebar.hidden_categories.remove(&category);
        assert!(sidebar.tool_visible(category, key) && sidebar.pinned_tools.contains(key));
        sidebar.set_tool_visible(key, false);
        assert!(!sidebar.tool_visible(category, key));
        sidebar.toggle_pin(key);
        assert!(!sidebar.pinned_tools.contains(key) && !sidebar.tool_visible(category, key));
        sidebar.toggle_pin(key);
        assert!(sidebar.pinned_tools.contains(key) && sidebar.tool_visible(category, key));
        sidebar.order.reverse();
        sidebar.inbox.visible = false;
        sidebar.tools.start = SidebarStart::Expanded;
        sidebar.show_badges = false;
        sidebar.hidden_categories.insert(ToolCategory::Work);
        sidebar.set_tool_visible("cleanup", false);
        config.manager_pinned = false;
        config.timeline_tasks.sidebar_tasks_card = false;
        config.workspace_names = WorkspaceNames::Branch;
        config.sidebar_sort = SidebarSort::CreatedAt;
        config.sidebar_trailing = SidebarTrailing::None;
        config.sidebar_show_agents = true;
        config.list_subagents = true;
        config.nested_workspaces = false;
        config.show_cpu_use = false;
        config.reset_sidebar();
        assert_eq!(config, before);
    }

    #[test]
    fn microvm_default_image_is_pinned_and_saved_images_only_change_on_reset() {
        use crate::microvm::DEFAULT_IMAGE;

        let digest = DEFAULT_IMAGE.split_once("@sha256:").unwrap().1;
        assert_eq!(digest.len(), 64);
        assert!(digest.bytes().all(|byte| byte.is_ascii_hexdigit()));
        for json in [r#"{}"#, r#"{"microvm":{"image":""}}"#, r#"{"microvm":{"image":" "}}"#] {
            let config: AppConfig = serde_json::from_str(json).unwrap();
            assert_eq!(config.microvm.image, DEFAULT_IMAGE);
            assert_eq!(serde_json::to_value(config).unwrap()["microvm"]["image"], DEFAULT_IMAGE);
        }
        for image in ["/tmp/my-opencode.tar", "registry.example/guest:1", "ghcr.io/anomalyco/opencode:2.6.0@sha256:old"] {
            let saved = json!({"microvm": {"image": image, "harness": "[\"custom\"]"}});
            let mut config: AppConfig = serde_json::from_value(saved).unwrap();
            config.clamp();
            assert_eq!(serde_json::to_value(&config).unwrap()["microvm"]["image"], image);
            config.microvm.reset_image();
            assert_eq!(config.microvm.image, DEFAULT_IMAGE);
            assert_eq!(config.microvm.harness, r#"["custom"]"#);
        }
    }

    #[test]
    fn split_pane_gap_defaults_for_older_config_json() {
        let config: AppConfig = serde_json::from_str(r#"{ "uiFontSize": 16.0 }"#).unwrap();
        assert_eq!(config.ui_font_size, 16.0);
        assert_eq!(config.split_pane_gap, 2);
        assert_eq!(AppConfig::default().split_pane_gap, 2);
    }

    #[test]
    fn split_pane_gap_round_trips_and_clamps() {
        for gap in [0, 7, 12, 255] {
            let mut config: AppConfig =
                serde_json::from_value(json!({ "splitPaneGap": gap })).unwrap();
            config.clamp();
            let saved: AppConfig =
                serde_json::from_str(&serde_json::to_string(&config).unwrap()).unwrap();
            assert_eq!(saved.split_pane_gap, gap.min(12));
        }
    }

    fn host(id: &str, ws_url: &str) -> SavedHost {
        SavedHost { id: id.into(), label: id.into(), ws_url: ws_url.into(), ..SavedHost::default() }
    }

    fn ids(config: &AppConfig) -> Vec<&str> {
        config.hosts.iter().map(|host| host.id.as_str()).collect()
    }

    #[test]
    fn this_computer_is_one_host_under_all_its_addresses() {
        let relay = |id: &str| host(id, &format!("wss://relay.example/ws?serverId={id}"));
        let mut config = AppConfig {
            hosts: vec![
                host("local", "ws://127.0.0.1:6767/ws"),
                SavedHost { password: Some("p".into()), ..host("saved", "ws://localhost:6767/ws") },
                host("port", "ws://localhost:7000/ws"),
                relay("mac"),
                relay("book"),
            ],
            ..AppConfig::default()
        };
        config.join_hosts();
        assert_eq!(ids(&config), ["local", "port", "mac", "book"]);
        assert_eq!(config.hosts[0].password.as_deref(), Some("p"));
        assert!(config.hosts[0].is_at("ws://[::1]:6767/ws"));
        assert!(!config.hosts[0].is_at("ws://192.0.2.1:6767/ws"));

        config.merge_hosts(vec![host("srv", "ws://localhost:6767/ws"), host("lan", "ws://192.0.2.1:6767/ws")]);
        assert_eq!(ids(&config), ["local", "port", "mac", "book", "lan"]);
        assert!(!config.add_host(host("again", "ws://[::1]:6767/ws")));
        assert!(!config.add_host(host("mac", "wss://other.example/ws")));
        assert_eq!(config.hosts.len(), 5);
    }

    const BARE_RELAY: &str = "wss://relay.paseo.sh:443/ws?serverId=srv_b&role=client&v=2";

    fn relay_links(key: u8) -> [String; 2] {
        let key = STANDARD.encode([key; 32]);
        let offer = json!({
            "v": 2, "serverId": "srv_b", "daemonPublicKeyB64": key,
            "relay": { "endpoint": "relay.paseo.sh:443", "useTls": true },
        });
        let encoded = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(offer.to_string());
        let key = utf8_percent_encode(&key, NON_ALPHANUMERIC);
        [
            format!("relay://relay.paseo.sh:443/srv_b?key={key}&ssl=true&security=protected"),
            format!("https://app.paseo.sh/#offer={encoded}"),
        ]
    }

    fn daemon_host(connection: Option<&str>) -> serde_json::Value {
        json!({
            "serverId": "srv_b", "label": "Studio", "status": "online",
            "targetDescription": "relay://relay.paseo.sh:443/srv_b", "connection": connection,
        })
    }

    fn bare_relay_config() -> AppConfig {
        let bare = SavedHost {
            server_id: Some("srv_b".into()),
            is_relay: true,
            status: "saved".into(),
            ..host("srv_b", BARE_RELAY)
        };
        AppConfig {
            daemon_url: BARE_RELAY.into(),
            hosts: vec![host("local", DEFAULT_DAEMON_URL), bare],
            ..AppConfig::default()
        }
    }

    #[track_caller]
    fn assert_keyed(host: &SavedHost, link: &str) {
        assert_eq!((host.ws_url.as_str(), host.relay_url.as_deref()), (link, Some(link)));
        assert_eq!(host.server_id.as_deref(), Some("srv_b"));
        assert_eq!(host.key_fingerprint, relay_key_fingerprint(link));
        assert!(host.is_relay && host.key_fingerprint.is_some());
    }

    #[test]
    fn relay_key_fingerprints_hash_the_base64_key() {
        // First 8 bytes of `printf %s "$(head -c 32 /dev/zero | base64)" | sha256sum`.
        for link in relay_links(0) {
            assert_eq!(relay_key_fingerprint(&link).as_deref(), Some("51643eac9777b63a"));
        }
        assert_eq!(relay_key_fingerprint(BARE_RELAY), None);
    }

    #[test]
    fn imported_relay_hosts_keep_their_key() {
        for link in relay_links(17) {
            let mut config = AppConfig::default();
            config.merge_host_entries(vec![], vec![daemon_host(Some(&link))]);
            assert_eq!(ids(&config), ["local", "srv_b"]);
            assert_keyed(&config.hosts[1], &link);
            assert_eq!(config.hosts[1].status, "online");
        }
    }

    #[test]
    fn registry_relay_connections_become_keyed_links() {
        // Encodes to `+` and `/`, which a query has to escape.
        let key = STANDARD.encode([0xfb; 32]);
        let route = format!("rt-{}", "a".repeat(52));
        for (tls, route, url) in [
            (None, None, BARE_RELAY.replace(":443", "")),
            (Some(false), None, BARE_RELAY.replace("wss:", "ws:")),
            (Some(true), Some(&route), BARE_RELAY.replace(":443", "").replace("srv_b", &route)),
        ] {
            let mut connection = json!({
                "id": "relay", "type": "relay", "relayEndpoint": "relay.paseo.sh:443", "daemonPublicKeyB64": key,
            });
            if let Some(tls) = tls {
                connection["useTls"] = tls.into();
            }
            if let Some(route) = route {
                connection["routeId"] = route.as_str().into();
            }
            let mut config = AppConfig::default();
            config.merge_host_entries(
                vec![json!({ "serverId": "srv_b", "label": "Studio", "connections": [connection] })],
                vec![],
            );
            let link = config.hosts[1].ws_url.clone();
            assert!(link.starts_with("relay://relay.paseo.sh:443/"));
            assert_keyed(&config.hosts[1], &link);
            let parsed = Connection::parse(&link).unwrap();
            assert_eq!(parsed.relay.unwrap().key, [0xfb; 32]);
            assert_eq!(parsed.url.as_str(), url);
        }
    }

    #[test]
    fn bare_relay_hosts_get_their_key_from_discovery() {
        for link in relay_links(17) {
            let mut config = bare_relay_config();
            config.merge_host_entries(vec![], vec![daemon_host(Some(&link))]);
            assert_eq!(ids(&config), ["local", "srv_b"]);
            assert_keyed(&config.hosts[1], &link);
            assert_eq!(config.daemon_url, link);
            assert_eq!(config.hosts[0].ws_url, DEFAULT_DAEMON_URL);

            // As at startup, where the discovery starts from the saved daemon address.
            let mut found = AppConfig { daemon_url: BARE_RELAY.into(), ..AppConfig::default() };
            found.merge_host_entries(vec![], vec![daemon_host(Some(&link))]);
            let mut config = bare_relay_config();
            assert!(config.merge_hosts(found.hosts.clone()));
            assert_eq!(ids(&config), ["local", "srv_b"]);
            assert_keyed(&config.hosts[1], &link);
            assert_eq!(config.daemon_url, link);
            assert_eq!(config.hosts[0].ws_url, DEFAULT_DAEMON_URL);
            assert!(!config.merge_hosts(found.hosts.clone()));

            let mut unlisted = AppConfig { daemon_url: BARE_RELAY.into(), ..AppConfig::default() };
            assert!(unlisted.merge_hosts(found.hosts));
            assert_eq!(unlisted.daemon_url, link);
        }
    }

    #[test]
    fn paired_relay_hosts_keep_their_link() {
        let [link, offer] = relay_links(17);
        let mut config = bare_relay_config();
        config.merge_host_entries(vec![], vec![daemon_host(Some(&link))]);
        let paired = config.hosts[1].clone();

        config.merge_host_entries(vec![], vec![daemon_host(None)]);
        config.merge_host_entries(vec![], vec![daemon_host(Some(&offer))]);
        assert!(!config.merge_hosts(bare_relay_config().hosts));
        assert_eq!(config.hosts[1], paired);
        assert_eq!(config.daemon_url, link);

        // A direct address is not replaced either.
        let direct = SavedHost { server_id: Some("srv_b".into()), ..host("srv_b", "ws://192.0.2.1:6767/ws") };
        config.hosts[1] = direct.clone();
        assert!(!config.merge_hosts(vec![paired]));
        assert_eq!(config.hosts[1], direct);
    }

    #[test]
    fn a_bare_relay_address_gets_its_key_before_connecting() {
        let [link, _] = relay_links(17);
        let no_discovery = |_: &mut AppConfig| panic!("the saved hosts have the key");

        // From another entry of the host, which repairs the broken one.
        let mut config = bare_relay_config();
        config.hosts.push(SavedHost { is_relay: true, ..host("remote-1", &link) });
        assert_eq!(config.with_relay_key_from(BARE_RELAY.into(), no_discovery), link);
        assert_keyed(&config.hosts[1], &link);
        assert_eq!(config.daemon_url, link);

        // From the relay link beside a direct address, which stays.
        let direct = "ws://192.0.2.1:6767/ws";
        let mut config = AppConfig::default();
        config.hosts.push(SavedHost { relay_url: Some(link.clone()), ..host("srv_b", direct) });
        assert_eq!(config.with_relay_key_from(BARE_RELAY.into(), no_discovery), link);
        assert_eq!(config.hosts[1].ws_url, direct);

        // From `hosts.json`.
        let mut config = bare_relay_config();
        let found = config.with_relay_key_from(BARE_RELAY.into(), |config| {
            config.merge_host_entries(vec![], vec![daemon_host(Some(&link))]);
        });
        assert_eq!(found, link);
        assert_keyed(&config.hosts[1], &link);

        // Without a key anywhere, and for other addresses, the address stays.
        let mut config = bare_relay_config();
        assert_eq!(config.with_relay_key_from(BARE_RELAY.into(), |_| {}), BARE_RELAY);
        for url in [direct, link.as_str()] {
            assert_eq!(config.with_relay_key_from(url.into(), no_discovery), url);
        }
    }

    #[test]
    fn a_relay_key_other_than_the_pinned_one_is_refused() {
        let [pinned, _] = relay_links(17);
        let [other, _] = relay_links(18);
        let mut config = bare_relay_config();
        config.hosts[1].key_fingerprint = relay_key_fingerprint(&pinned);
        let before = config.hosts.clone();
        config.merge_host_entries(vec![], vec![daemon_host(Some(&other))]);
        assert_eq!(config.hosts[1].ws_url, before[1].ws_url);
        assert_eq!(config.daemon_url, BARE_RELAY);
    }

    #[test]
    fn a_bare_relay_entry_joins_the_paired_one() {
        let [link, offer] = relay_links(17);
        let paired = SavedHost { is_relay: true, ..host("remote-1", &link) };
        assert!(paired.is_at(BARE_RELAY) && paired.is_at(&offer));
        assert!(!paired.is_at(&relay_links(18)[0]));
        assert!(!paired.is_at(&BARE_RELAY.replace("srv_b", "srv_c")));
        for paired_first in [false, true] {
            let mut config = bare_relay_config();
            config.hosts.insert(if paired_first { 1 } else { 2 }, paired.clone());
            config.join_hosts();
            assert_eq!(config.hosts.len(), 2);
            assert_eq!((config.hosts[1].ws_url.as_str(), config.daemon_url.as_str()), (link.as_str(), link.as_str()));
        }
    }

    #[test]
    fn settings_of_the_official_app_carry_over() {
        let mut config = AppConfig::default();
        config.apply_official_settings(&json!({
            "sidebarWorkspaceTrailing": "diff",
            "workspaceTitleSource": "branch",
            "notifications": {
                "enabled": true,
                "hidePreviews": true,
                "events": { "agentPermission": true, "agentError": false, "agentFinished": false },
                "plugins": { "enabled": false, "muted": [] },
            },
        }));
        assert_eq!(config.sidebar_trailing, SidebarTrailing::Changes);
        assert_eq!(config.workspace_names, WorkspaceNames::Branch);
        let expected = AlertsConfig { hide_previews: true, error: false, finished: false, plugins: false, ..AlertsConfig::default() };
        assert_eq!((config.desktop_alerts, config.alerts), (true, expected));
        let saved = serde_json::to_value(config.alerts).unwrap();
        assert_eq!(saved["hidePreviews"], true);
        assert_eq!(serde_json::from_value::<AlertsConfig>(saved).unwrap(), expected);
        assert!(!serde_json::from_value::<AlertsConfig>(json!({})).unwrap().hide_previews);
    }

    #[test]
    fn tests_leave_the_settings_of_the_user_alone() {
        assert_eq!(AppConfig::save_path(), None);
    }

    #[cfg(unix)]
    #[test]
    fn settings_and_the_copy_of_unreadable_ones_are_private() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = std::env::temp_dir().join(format!("hexu-ui-private-settings-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");
        std::fs::write(&path, "{ \"hosts\": [").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();

        keep_unreadable(&path, &std::fs::read(&path).unwrap());
        write_config_atomic(&path, "{}");

        let broken = dir.join("config.json.broken");
        assert_eq!(std::fs::read_to_string(&broken).unwrap(), "{ \"hosts\": [");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{}");
        for file in [&path, &broken] {
            assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn settings_that_cannot_be_opened_are_moved_aside() {
        let dir = std::env::temp_dir().join(format!("hexu-ui-unread-settings-{}", std::process::id()));
        let path = dir.join("config.json");
        std::fs::create_dir_all(&dir).unwrap();
        assert!(AppConfig::read(&path, true).is_none());
        // Reading a folder fails for every user, unlike a file without permissions.
        std::fs::create_dir(&path).unwrap();
        assert!(AppConfig::read(&path, true).is_some());
        assert!(!path.exists() && dir.join("config.json.broken").is_dir());
        assert!(AppConfig::take_unreadable(), "startup says that defaults are in use");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn flushing_persists_the_latest_notification_setting() {
        let dir = std::env::temp_dir()
            .join(format!("hexu-ui-notification-settings-{}", std::process::id()));
        let path = dir.join("config.json");
        let mut config = AppConfig::default();
        config.queue_save(path.clone());
        for mode in [AlertMode::NeedsInput, AlertMode::Quiet, AlertMode::Standard] {
            config.set_alert_mode(mode);
            config.queue_save(path.clone());
            AppConfig::flush_saves();
            let saved = std::fs::read_to_string(&path).unwrap();
            assert_eq!(serde_json::from_str::<AppConfig>(&saved).unwrap().alert_mode(), mode);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_config_from_before_these_settings_still_loads() {
        let old = json!({ "sidebarTrailing": "provider", "desktopAlerts": false });
        let config: AppConfig = serde_json::from_value(old).unwrap();
        assert_eq!(config.alert_mode(), AlertMode::Quiet);
        assert_eq!(config.sidebar_trailing, SidebarTrailing::Provider);
        assert_eq!((config.desktop_alerts, config.alerts), (false, AlertsConfig::default()));
        assert!(!config.hide_whitespace);
        assert!(!config.show_all_usage_limits);
        assert_eq!(config.explorer_files_view, FilesViewMode::Tree);
        assert_eq!(config.user_bubble_percent, DEFAULT_USER_BUBBLE_PERCENT);
        assert_eq!(
            config.space_hold_dictation_delay_ms,
            DEFAULT_SPACE_HOLD_DICTATION_DELAY_MS
        );
    }

    #[test]
    fn space_hold_dictation_delay_defaults_roundtrips_and_clamps() {
        let default = AppConfig::default();
        assert_eq!(default.space_hold_dictation_delay_ms, 50);
        assert_eq!(
            default.space_hold_dictation_delay(),
            std::time::Duration::from_millis(50)
        );

        let custom = AppConfig {
            space_hold_dictation_delay_ms: 700,
            ..AppConfig::default()
        };
        let encoded = serde_json::to_string(&custom).unwrap();
        assert!(encoded.contains("\"spaceHoldDictationDelayMs\":700"));
        let decoded: AppConfig = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded.space_hold_dictation_delay_ms, 700);
        assert_eq!(
            decoded.space_hold_dictation_delay(),
            std::time::Duration::from_millis(700)
        );

        for (stored, expected) in [
            (0, 0),
            (50, 50),
            (200, 200),
            (1500, 1500),
            (5000, 5000),
            (5001, 5000),
            (u32::MAX, 5000),
        ] {
            let mut config = AppConfig {
                space_hold_dictation_delay_ms: stored,
                ..AppConfig::default()
            };
            assert_eq!(
                config.space_hold_dictation_delay(),
                std::time::Duration::from_millis(u64::from(expected))
            );
            config.clamp();
            assert_eq!(config.space_hold_dictation_delay_ms, expected);
        }
    }

    #[test]
    fn explorer_files_view_defaults_to_tree_and_roundtrips() {
        let default = AppConfig::default();
        assert_eq!(default.explorer_files_view, FilesViewMode::Tree);

        let folder = AppConfig {
            explorer_files_view: FilesViewMode::Folder,
            ..AppConfig::default()
        };
        let encoded = serde_json::to_string(&folder).unwrap();
        assert!(encoded.contains("\"explorerFilesView\":\"folder\""));
        let decoded: AppConfig = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded.explorer_files_view, FilesViewMode::Folder);
    }

    #[test]
    fn the_width_of_user_messages_stays_in_range() {
        assert_eq!(DEFAULT_USER_BUBBLE_PERCENT, 75);
        assert_eq!(AppConfig::default().user_bubble_percent, 75);
        for (stored, used) in [
            (0, 40),
            (39, 40),
            (40, 40),
            (75, 75),
            (100, 100),
            (101, 100),
            (255, 100),
        ] {
            let mut config = AppConfig { user_bubble_percent: stored, ..AppConfig::default() };
            config.clamp();
            assert_eq!(config.user_bubble_percent, used);
        }
    }

    #[test]
    fn the_tool_calls_hint_says_when_agent_steps_win() {
        let steps = Some(AgentStepsLevel::Standard);
        assert!(ChatDisplay::Full.hint(steps).contains("agent steps"));
        assert_eq!(ChatDisplay::CollapseTurns.hint(steps), ChatDisplay::CollapseTurns.description());
        for shown in [None, Some(AgentStepsLevel::Detailed)] {
            assert_eq!(ChatDisplay::Full.hint(shown), ChatDisplay::Full.description());
        }
    }

    #[test]
    fn saved_hosts_upsert_relay_attach_and_remove_preserve_local() {
        let mut config = AppConfig::default();
        config.upsert_saved_host(SavedHost {
            id: "srv_b".into(),
            label: "Studio".into(),
            ws_url: "relay://192.168.1.20:46768/srv_b?key=abc&ssl=false&security=protected".into(),
            relay_url: None,
            server_id: Some("srv_b".into()),
            key_fingerprint: Some("0123456789abcdef".into()),
            password: None,
            is_relay: false,
            status: "paired".into(),
        });
        assert!(config.set_host_relay_url(
            "srv_b",
            "https://app.paseo.sh/#offer=abc".into(),
            Some("srv_b".into()),
            None,
        ));
        let studio = config.hosts.iter().find(|h| h.id == "srv_b").unwrap();
        assert_eq!(studio.relay_url.as_deref(), Some("https://app.paseo.sh/#offer=abc"));
        assert_eq!(studio.key_fingerprint.as_deref(), Some("0123456789abcdef"));

        assert!(!config.remove_saved_host("local"));
        assert!(config.remove_saved_host("srv_b"));
        assert!(!config.hosts.iter().any(|h| h.id == "srv_b"));
    }

    #[test]
    fn max_fps_defaults_none_roundtrips_and_clamps() {
        assert_eq!(AppConfig::default().max_fps, None);
        assert_eq!(AppConfig::default().effective_max_fps(), None);

        // Missing field in older config files loads as None.
        let old: AppConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(old.max_fps, None);

        // Roundtrip None and Some(144).
        for cap in [None, Some(144)] {
            let config = AppConfig { max_fps: cap, ..AppConfig::default() };
            let encoded = serde_json::to_string(&config).unwrap();
            let decoded: AppConfig = serde_json::from_str(&encoded).unwrap();
            assert_eq!(decoded.max_fps, cap);
            assert_eq!(decoded.effective_max_fps(), cap);
        }

        // Clamping out-of-range values via clamp() and effective_max_fps().
        for (stored, expected) in [
            (None, None),
            (Some(0), Some(15)),
            (Some(10), Some(15)),
            (Some(15), Some(15)),
            (Some(144), Some(144)),
            (Some(1000), Some(1000)),
            (Some(2000), Some(1000)),
        ] {
            let mut config = AppConfig { max_fps: stored, ..AppConfig::default() };
            assert_eq!(config.effective_max_fps(), expected);
            config.clamp();
            assert_eq!(config.max_fps, expected);
        }
    }

    #[test]
    fn arena_visualizations_defaults_roundtrips_and_respects_zen_mode() {
        let default = AppConfig::default();
        assert!(default.arena_visualizations);
        assert!(default.show_arena_visualizations());

        // Missing field in older config files loads as true.
        let old: AppConfig = serde_json::from_str("{}").unwrap();
        assert!(old.arena_visualizations);
        assert!(old.show_arena_visualizations());

        for enabled in [false, true] {
            let config = AppConfig {
                arena_visualizations: enabled,
                ..AppConfig::default()
            };
            let encoded = serde_json::to_string(&config).unwrap();
            assert!(encoded.contains(&format!("\"arenaVisualizations\":{enabled}")));
            let decoded: AppConfig = serde_json::from_str(&encoded).unwrap();
            assert_eq!(decoded.arena_visualizations, enabled);
        }

        for (arena_visualizations, zen_mode, expected) in [
            (true, false, true),
            (false, false, false),
            (true, true, false),
            (false, true, false),
        ] {
            let config = AppConfig {
                arena_visualizations,
                zen_mode,
                ..AppConfig::default()
            };
            assert_eq!(
                config.show_arena_visualizations(),
                expected,
                "arena_visualizations={arena_visualizations}, zen_mode={zen_mode}"
            );
        }

        // Turning Zen Mode on and off leaves the saved preference untouched.
        let mut config = AppConfig::default();
        config.zen_mode = true;
        assert!(!config.show_arena_visualizations());
        assert!(config.arena_visualizations);
        config.zen_mode = false;
        assert!(config.show_arena_visualizations());
    }

    #[test]
    fn glass_theme_aliases_deserialize_backwards_compatibly() {
        for (raw, expected) in [
            ("vista", ThemeKind::VistaAero),
            ("aero", ThemeKind::VistaAero),
            ("vista-aero", ThemeKind::VistaAero),
            ("vistaAero", ThemeKind::VistaAero),
            ("liquid-glass", ThemeKind::LiquidGlass),
            ("glass", ThemeKind::LiquidGlass),
            ("macos-liquid-glass", ThemeKind::LiquidGlass),
            ("liquidGlass", ThemeKind::LiquidGlass),
            ("winxp", ThemeKind::WinXp),
            ("winXp", ThemeKind::WinXp),
            ("xp", ThemeKind::WinXp),
            ("windows-xp", ThemeKind::WinXp),
            ("windowsXp", ThemeKind::WinXp),
            ("luna", ThemeKind::WinXp),
        ] {
            let cfg: AppConfig =
                serde_json::from_str(&format!("{{\"theme\":\"{raw}\"}}")).expect(raw);
            assert_eq!(cfg.theme, expected, "{raw}");
        }
        let mut cfg = AppConfig::default();
        cfg.theme = ThemeKind::WinXp;
        let json = serde_json::to_string(&cfg).expect("serialize winxp config");
        let reparsed: AppConfig = serde_json::from_str(&json).expect("reparse winxp config");
        assert_eq!(reparsed.theme, ThemeKind::WinXp);
    }

    #[test]
    fn titlebar_style_defaults_to_custom_and_roundtrips() {
        assert_eq!(TitlebarStyle::default(), TitlebarStyle::Custom);
        let default_cfg = AppConfig::default();
        assert_eq!(default_cfg.titlebar_style, TitlebarStyle::Custom);

        let legacy: AppConfig = serde_json::from_str("{}").expect("legacy config");
        assert_eq!(legacy.titlebar_style, TitlebarStyle::Custom);

        for (raw, expected) in [
            ("custom", TitlebarStyle::Custom),
            ("themed", TitlebarStyle::Custom),
            ("system", TitlebarStyle::System),
            ("native", TitlebarStyle::System),
            ("os", TitlebarStyle::System),
        ] {
            let cfg: AppConfig =
                serde_json::from_str(&format!("{{\"titlebarStyle\":\"{raw}\"}}")).expect(raw);
            assert_eq!(cfg.titlebar_style, expected, "{raw}");
            let serialized = serde_json::to_string(&cfg).expect("serialize");
            let reparsed: AppConfig = serde_json::from_str(&serialized).expect("reparse");
            assert_eq!(reparsed.titlebar_style, expected, "roundtrip {raw}");
        }

        assert_eq!(TitlebarStyle::from_name("custom"), Some(TitlebarStyle::Custom));
        assert_eq!(TitlebarStyle::from_name("themed"), Some(TitlebarStyle::Custom));
        assert_eq!(TitlebarStyle::from_name("system"), Some(TitlebarStyle::System));
        assert_eq!(TitlebarStyle::from_name("native"), Some(TitlebarStyle::System));
        assert_eq!(TitlebarStyle::from_name("unknown"), None);
    }

    #[test]
    fn settings_level_orders_and_roundtrips_with_aliases_and_fallback() {
        assert!(SettingsLevel::Simple < SettingsLevel::Standard);
        assert!(SettingsLevel::Standard < SettingsLevel::Expert);
        assert!(SettingsLevel::Expert < SettingsLevel::Experimental);
        assert_eq!(SettingsLevel::default(), SettingsLevel::Standard);

        for level in SettingsLevel::ALL {
            let cfg = AppConfig {
                settings_level: level,
                ..AppConfig::default()
            };
            let encoded = serde_json::to_string(&cfg).expect("serialize settings_level");
            let decoded: AppConfig = serde_json::from_str(&encoded).expect("deserialize settings_level");
            assert_eq!(decoded.settings_level, level, "{level:?}");
        }

        for (raw, expected) in [
            ("simple", SettingsLevel::Simple),
            ("standard", SettingsLevel::Standard),
            ("expert", SettingsLevel::Expert),
            ("advanced", SettingsLevel::Expert),
            ("experimental", SettingsLevel::Experimental),
            ("labs", SettingsLevel::Experimental),
            ("preview", SettingsLevel::Experimental),
            ("futureUnknownLevel", SettingsLevel::Standard),
        ] {
            let json = format!(r#"{{"settingsLevel":"{raw}"}}"#);
            let cfg: AppConfig = serde_json::from_str(&json).expect(raw);
            assert_eq!(cfg.settings_level, expected, "{raw}");
        }
    }

    #[test]
    fn link_open_target_defaults_to_external_and_roundtrips() {
        let legacy: AppConfig = serde_json::from_str("{}").expect("legacy config");
        assert_eq!(legacy.link_open_target, LinkOpenTarget::ExternalBrowser);

        let built_in: AppConfig =
            serde_json::from_str(r#"{"linkOpenTarget":"builtInBrowser"}"#).expect("built-in");
        assert_eq!(built_in.link_open_target, LinkOpenTarget::BuiltInBrowser);
        let serialized = serde_json::to_string(&built_in).expect("serialize");
        let reparsed: AppConfig = serde_json::from_str(&serialized).expect("reparse");
        assert_eq!(reparsed.link_open_target, LinkOpenTarget::BuiltInBrowser);
    }

    #[test]
    fn terminal_theme_defaults_roundtrips_and_falls_back_on_unknown() {
        let default = AppConfig::default();
        assert_eq!(default.terminal_theme, TerminalTheme::Dark);
        assert_eq!(TerminalTheme::default(), TerminalTheme::Dark);
        assert_eq!(TerminalTheme::Dark.label(), "White on Black");

        // Missing field in older config files loads as White on Black (Dark).
        let legacy: AppConfig = serde_json::from_str("{}").expect("legacy config");
        assert_eq!(legacy.terminal_theme, TerminalTheme::Dark);

        // Unknown future values gracefully fall back to Dark via #[serde(other)].
        for unknown in ["\"futureTheme\"", "\"white-on-black\"", "\"monokaiPro\""] {
            let parsed: TerminalTheme = serde_json::from_str(unknown).expect(unknown);
            assert_eq!(parsed, TerminalTheme::Dark, "{unknown}");
            let cfg: AppConfig =
                serde_json::from_str(&format!("{{\"terminalTheme\":{unknown}}}")).expect(unknown);
            assert_eq!(cfg.terminal_theme, TerminalTheme::Dark, "{unknown}");
        }

        // Every preset round-trips cleanly through AppConfig JSON.
        for preset in TerminalTheme::ALL {
            let config = AppConfig {
                terminal_theme: preset,
                ..AppConfig::default()
            };
            let encoded = serde_json::to_string(&config).expect("serialize");
            let decoded: AppConfig = serde_json::from_str(&encoded).expect("deserialize");
            assert_eq!(decoded.terminal_theme, preset, "{preset:?}");
        }

        // Friendly aliases deserialize to the expected presets.
        for (raw, expected) in [
            ("classic-console", TerminalTheme::ClassicConsole),
            ("cmd", TerminalTheme::ClassicConsole),
            ("match-app", TerminalTheme::MatchApp),
            ("tokyo-night", TerminalTheme::TokyoNight),
            ("gruvbox-dark", TerminalTheme::GruvboxDark),
            ("solarized-dark", TerminalTheme::SolarizedDark),
            ("nord", TerminalTheme::Nord),
            ("catppuccin-mocha", TerminalTheme::CatppuccinMocha),
            ("catppuccin-latte", TerminalTheme::CatppuccinLatte),
            ("gruvbox-light", TerminalTheme::GruvboxLight),
            ("black-on-white", TerminalTheme::Light),
        ] {
            let cfg: AppConfig =
                serde_json::from_str(&format!("{{\"terminalTheme\":\"{raw}\"}}")).expect(raw);
            assert_eq!(cfg.terminal_theme, expected, "{raw}");
        }
    }

    #[test]
    fn cache_paths_use_appdata_on_windows_and_never_fall_back_to_relative_paths() {
        use std::ffi::OsStr;
        use std::path::Path;

        let local = OsStr::new(r"C:\Users\Alice\AppData\Local");
        let home = Path::new(r"C:\Users\Alice");

        // Windows AOT cache uses %LOCALAPPDATA%\hexu-ui\aot-plugins and rejects relative paths.
        assert_eq!(
            resolve_aot_cache_dir_with(true, None, Some(local), Some(home)),
            Some(PathBuf::from(r"C:\Users\Alice\AppData\Local").join("hexu-ui").join("aot-plugins"))
        );
        assert_eq!(
            resolve_aot_cache_dir_with(true, Some(OsStr::new("relative")), None, None),
            None
        );
    }

    #[test]
    fn two_windows_saving_config_merge_non_overlapping_changes_in_both_orders() {
        let dir = std::env::temp_dir().join(format!(
            "hexu-ui-config-merge-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");

        let base_cfg = AppConfig::default();
        let base_json = serde_json::to_string_pretty(&base_cfg).unwrap();
        let base_map = save_config_merged(&path, &base_json, None).unwrap();

        // Window 1 changes theme; Window 2 changes show_fps_hud from the same base.
        let mut w1 = base_cfg.clone();
        w1.theme = ThemeKind::Light;
        let mut w2 = base_cfg.clone();
        w2.show_fps_hud = !base_cfg.show_fps_hud;

        let host = |id: &str| SavedHost {
            id: id.into(),
            label: id.into(),
            password: Some(format!("secret-{id}")),
            ..Default::default()
        };
        w1.hosts.push(host("one"));
        w2.hosts.push(host("two"));
        let save = |cfg: &AppConfig, base| {
            save_config_merged(
                &path,
                &serde_json::to_string_pretty(cfg).unwrap(),
                Some(base),
            )
            .unwrap()
        };
        let w1_base = save(&w1, &base_map);
        let w2_base = save(&w2, &base_map);
        w2.max_fps = Some(30);
        w2.hosts[0].label = "two edited".into();
        let w2_base = save(&w2, &w2_base);
        w1.max_fps = Some(60);
        save(&w1, &w1_base);
        w2.hosts.clear();
        save(&w2, &w2_base);

        let final_cfg: AppConfig =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(final_cfg.theme, ThemeKind::Light, "window 1 theme change must survive");
        assert_eq!(final_cfg.hosts, vec![host("one")]);
        assert_eq!(final_cfg.max_fps, Some(60));
        assert_eq!(
            final_cfg.show_fps_hud,
            !base_cfg.show_fps_hud,
            "window 2 show_fps_hud change must survive"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn spellcheck_defaults_on_and_roundtrips() {
        let mut cfg: AppConfig = serde_json::from_str("{}").unwrap();
        assert!(cfg.spellcheck && AppConfig::default().spellcheck);
        cfg.spellcheck = false;
        let json = serde_json::to_string(&cfg).unwrap();
        assert!(!serde_json::from_str::<AppConfig>(&json).unwrap().spellcheck);
    }

    #[test]
    fn clipboard_sync_config_defaults_off_clamps_and_roundtrips() {
        let mut cfg = AppConfig::default();
        assert!(!cfg.clipboard_sync.enabled);
        assert_eq!(cfg.clipboard_sync.max_kib, DEFAULT_CLIPBOARD_SYNC_MAX_KIB);
        assert!(cfg.clipboard_sync.exclude_sensitive);

        // Missing field in legacy JSON stays OFF by default.
        let legacy: AppConfig = serde_json::from_str("{}").unwrap();
        assert!(!legacy.clipboard_sync.enabled);
        assert_eq!(legacy.clipboard_sync.max_kib, 256);

        cfg.clipboard_sync.enabled = true;
        cfg.clipboard_sync.max_kib = 99999;
        cfg.clipboard_sync.exclude_sensitive = false;
        cfg.clamp();
        assert_eq!(cfg.clipboard_sync.max_kib, *CLIPBOARD_SYNC_MAX_KIB_RANGE.end());

        let json = serde_json::to_string(&cfg).unwrap();
        let decoded: AppConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded.clipboard_sync, cfg.clipboard_sync);
    }

    #[test]
    fn dictation_review_defaults_off_and_preserves_the_serialized_key() {
        let defaults: AppConfig = serde_json::from_str("{}").unwrap();
        assert!(!defaults.review_manager_dictation_before_send);

        let config = AppConfig {
            review_manager_dictation_before_send: true,
            ..defaults
        };
        let json = serde_json::to_value(&config).unwrap();
        assert_eq!(json["reviewManagerDictationBeforeSend"], true);
        let reloaded: AppConfig = serde_json::from_value(json).unwrap();
        assert!(reloaded.review_manager_dictation_before_send);
    }

    #[test]
    fn mute_output_while_dictating_defaults_true_and_persists_false() {
        let from_empty: AppConfig = serde_json::from_str("{}").unwrap();
        assert!(from_empty.mute_output_while_dictating);

        let mut cfg = AppConfig::default();
        assert!(cfg.mute_output_while_dictating);
        cfg.mute_output_while_dictating = false;

        let json = serde_json::to_string(&cfg).unwrap();
        assert!(json.contains("\"muteOutputWhileDictating\":false"));
        let reloaded: AppConfig = serde_json::from_str(&json).unwrap();
        assert!(!reloaded.mute_output_while_dictating);
    }

    #[test]
    fn dictation_context_biasing_defaults_on_and_sanitizes_custom_terms() {
        let from_empty: AppConfig = serde_json::from_str("{}").unwrap();
        assert!(from_empty.dictation_context_biasing);
        assert!(from_empty.dictation_custom_terms.is_empty());

        let mut cfg = AppConfig::default();
        cfg.dictation_context_biasing = false;
        cfg.dictation_custom_terms = vec![
            "  hexu ".into(),
            "hexu".into(),
            "".into(),
            "x".into(),
            "SpacetimeDB".into(),
        ];
        cfg.clamp();
        assert_eq!(cfg.dictation_custom_terms, vec!["hexu", "SpacetimeDB"]);

        let json = serde_json::to_value(&cfg).unwrap();
        assert_eq!(json["dictationContextBiasing"], false);
        assert_eq!(json["dictationCustomTerms"], serde_json::json!(["hexu", "SpacetimeDB"]));
        let reloaded: AppConfig = serde_json::from_value(json).unwrap();
        assert!(!reloaded.dictation_context_biasing);
        assert_eq!(reloaded.dictation_custom_terms, vec!["hexu", "SpacetimeDB"]);
    }

    #[test]
    fn interface_presets_read_legacy_configs_without_applying_them() {
        for (wire, preset) in [
            ("focused", OnboardingPreset::Focused),
            ("standard", OnboardingPreset::Standard),
            ("everything", OnboardingPreset::Everything),
            ("daredevil", OnboardingPreset::Daredevil),
        ] {
            let mut config = AppConfig::default();
            config.apply_onboarding_preset(preset);
            let mut json = serde_json::to_value(&config).unwrap();
            assert_eq!(json["onboardingPreset"], wire);
            json.as_object_mut().unwrap().remove("interfacePresetCustom");
            let decoded: AppConfig = serde_json::from_value(json.clone()).unwrap();
            assert_eq!(decoded.active_interface_preset(), Some(preset));

            // Older configurations can name a preset and contain overrides.
            json["showFpsHud"] = serde_json::json!(!config.show_fps_hud);
            let decoded: AppConfig = serde_json::from_value(json).unwrap();
            assert_eq!(decoded.onboarding_preset, preset);
            assert_ne!(decoded.show_fps_hud, config.show_fps_hud);
            assert_eq!(decoded.active_interface_preset(), None);
        }
    }

    #[test]
    fn every_governed_edit_switches_the_interface_preset_to_custom() {
        let edits: [fn(&mut AppConfig); 8] = [
            |c| c.settings_level = if c.settings_level == SettingsLevel::Simple {
                SettingsLevel::Standard
            } else {
                SettingsLevel::Simple
            },
            |c| c.show_cpu_use ^= true,
            |c| c.show_fps_hud ^= true,
            |c| c.experimental_aot_plugins ^= true,
            |c| c.experimental_plugin_catalog ^= true,
            |c| c.experimental_resource_qos ^= true,
            |c| c.auto_optimize ^= true,
            |c| c.microvm.enabled ^= true,
        ];
        for preset in OnboardingPreset::ALL {
            let mut config = AppConfig::default();
            config.apply_onboarding_preset(preset);
            for edit in edits {
                edit(&mut config);
                assert_eq!(config.active_interface_preset(), None);
                config.retain_custom_interface_preset();
                assert!(config.interface_preset_custom);
                config.apply_onboarding_preset(preset);
                assert_eq!(config.active_interface_preset(), Some(preset));
            }
            for (id, enabled) in preset.builtin_tool_states() {
                config.set_plugin_ui_mode(id, OnboardingPreset::tool_mode(!enabled));
                assert_eq!(config.active_interface_preset(), None, "{id}");
                config.apply_onboarding_preset(preset);
                assert_eq!(config.active_interface_preset(), Some(preset), "{id}");
            }

            config.set_plugin_ui_mode("unrelated-plugin", PluginUiMode::Off);
            config.theme = ThemeKind::Light;
            assert_eq!(config.active_interface_preset(), Some(preset));
            config.interface_preset_custom = true;
            let mut decoded: AppConfig = serde_json::from_value(serde_json::to_value(config).unwrap()).unwrap();
            assert_eq!(decoded.active_interface_preset(), None);
            decoded.apply_onboarding_preset(preset);
            assert_eq!(decoded.active_interface_preset(), Some(preset));
            assert_eq!(decoded.plugin_ui_mode("unrelated-plugin"), PluginUiMode::Off);
            assert_eq!(decoded.theme, ThemeKind::Light);
        }
    }

    #[test]
    fn onboarding_preset_serde_and_apply_exact_defaults() {
        // Legacy configs missing onboardingPreset default cleanly to Standard.
        let legacy: AppConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(legacy.onboarding_preset, OnboardingPreset::Standard);
        assert!(legacy.builtin_plugin_uis.use_visual_ask());

        // Unknown future variant falls back cleanly to Standard.
        let future: OnboardingPreset = serde_json::from_str("\"futureUnknownPreset\"").unwrap();
        assert_eq!(future, OnboardingPreset::Standard);

        for preset in OnboardingPreset::ALL {
            let mut cfg = AppConfig::default();
            cfg.apply_onboarding_preset(preset);
            assert_eq!(cfg.onboarding_preset, preset);
            assert_eq!(cfg.settings_level, preset.settings_level());
            let (cpu, fps) = preset.telemetry_flags();
            assert_eq!(cfg.show_cpu_use, cpu, "{preset:?}");
            assert_eq!(cfg.show_fps_hud, fps, "{preset:?}");
            let exp = preset.enables_experimental();
            assert_eq!(cfg.experimental_aot_plugins, exp, "{preset:?}");
            assert_eq!(cfg.experimental_plugin_catalog, exp, "{preset:?}");
            assert_eq!(cfg.experimental_resource_qos, exp, "{preset:?}");
            assert_eq!(cfg.microvm.enabled, exp, "{preset:?}");
            for (plugin_id, expected_on) in preset.builtin_tool_states() {
                let expected = if expected_on {
                    PluginUiMode::BuiltIn
                } else {
                    PluginUiMode::Off
                };
                assert_eq!(cfg.plugin_ui_mode(plugin_id), expected, "{preset:?} {plugin_id}");
            }
            let encoded = serde_json::to_string(&cfg).unwrap();
            let decoded: AppConfig = serde_json::from_str(&encoded).unwrap();
            assert_eq!(decoded.onboarding_preset, preset);
        }

        // Switching Focused -> Everything -> Daredevil -> Standard updates experimental flags cleanly.
        let mut cfg = AppConfig::default();
        cfg.apply_onboarding_preset(OnboardingPreset::Focused);
        assert_eq!(cfg.settings_level, SettingsLevel::Simple);
        assert_eq!(cfg.plugin_ui_mode("hive"), PluginUiMode::Off);
        assert!(cfg.timeline_tasks.use_kanban_board());

        cfg.apply_onboarding_preset(OnboardingPreset::Everything);
        assert_eq!(cfg.settings_level, SettingsLevel::Expert);
        assert_eq!(cfg.plugin_ui_mode("hive"), PluginUiMode::BuiltIn);
        assert_eq!(cfg.plugin_ui_mode("paseo-yolo"), PluginUiMode::BuiltIn);
        assert_eq!(cfg.plugin_ui_mode("paseo-visual-ask"), PluginUiMode::BuiltIn);
        assert!(!cfg.experimental_aot_plugins);

        cfg.apply_onboarding_preset(OnboardingPreset::Daredevil);
        assert_eq!(cfg.settings_level, SettingsLevel::Experimental);
        assert!(cfg.experimental_aot_plugins);
        assert!(cfg.experimental_plugin_catalog);
        assert!(cfg.experimental_resource_qos);
        assert!(cfg.microvm.enabled);
        cfg.auto_optimize = true;

        cfg.apply_onboarding_preset(OnboardingPreset::Standard);
        assert_eq!(cfg.settings_level, SettingsLevel::Standard);
        assert!(!cfg.experimental_aot_plugins);
        assert!(!cfg.experimental_plugin_catalog);
        assert!(!cfg.experimental_resource_qos);
        assert!(!cfg.auto_optimize);
        assert!(!cfg.microvm.enabled);

        cfg.apply_onboarding_preset(OnboardingPreset::Focused);
        assert_eq!(cfg.plugin_ui_mode("hive"), PluginUiMode::Off);
        assert_eq!(cfg.plugin_ui_mode("paseo-visual-ask"), PluginUiMode::Off);
        assert!(cfg.timeline_tasks.use_kanban_board());
    }
}
