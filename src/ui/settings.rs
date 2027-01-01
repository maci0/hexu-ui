mod animations;
pub mod daemon_control;
mod doctor;
mod keybindings;
mod manager;
mod new_chat;
pub(crate) mod pairing;
mod performance;
mod preview;
mod search;
mod sidebar_options;
pub mod skills;
pub(super) use search::wants_escape as search_wants_escape;
pub mod updates;

use crate::display::{home_relative, plural};
use crate::motion::Pill;
use crate::alerts;
use crate::arena::ModelChoice;
use crate::config::{
    AgentStepsLevel, AlertMode, AppConfig, CODE_FONT_RANGE, CONTENT_FONT_RANGE, ChatDisplay,
    ContentWidthPreset, DEFAULT_CODE_FONT_SIZE, DEFAULT_CONTENT_FONT_SIZE,
    DEFAULT_DAEMON_URL, DEFAULT_TERMINAL_FONT_SIZE, DEFAULT_UI_FONT_SIZE, DEFAULT_USER_BUBBLE_PERCENT, DensityPreset, LinkOpenTarget, SavedHost, SendBehavior,
    SendShortcut, SettingsLevel, SidebarSort, SidebarTrailing, TerminalTheme, TitlebarStyle,
    UI_FONT_RANGE,
    USER_BUBBLE_RANGE, WorkspaceNames,
};
use crate::config::{
    DEFAULT_SPACE_HOLD_DICTATION_DELAY_MS, DEFAULT_SPLIT_PANE_GAP, MAX_SPLIT_PANE_GAP,
    SPACE_HOLD_DICTATION_DELAY_MS_RANGE,
    SPACE_HOLD_DICTATION_DELAY_STEP_MS,
};
use crate::icons::Icon;
use crate::keybindings::{ShortcutAction, ShortcutRecorder};
use crate::mono_font;
use crate::plugin_aot::{AotPluginHost, AotPluginTheme};
use crate::plugins::{PluginCatalogEntry, PluginListItem, PluginLogEntry};
use crate::protocol::{DaemonRelayStatus, WorktreeSettings};
use crate::session::{recall, remember};
use crate::state::{ActiveView, LanPairingState};
use crate::theme::{Palette, TerminalPalette, ThemeKind, ui_font, ui_row};
use crate::theme_list::ThemeRef;
use crate::ui::command_center::matching_themes;
use crate::ui::theme_rows::theme_menu;
use crate::ui::daemon_settings::{self, DaemonView};
use crate::ui::plugin_settings;
use crate::ui::plugins::PAGE_WIDTH;
use crate::ui::voice_settings::{self, VoiceAction, VoiceDrafts, VoiceModelsState, VoiceView};
use crate::win2k::{self, Edge};
use crate::ui::widgets::{
    ButtonKind, FieldStyle, IconButton, MenuRow, SelectStyle, TextButton, Tone, card, confirm_dialog, hairline,
    menu_note, menu_row,
    badge, muted, notice, page, page_header, paint_focus_ring, paint_hover, paint_icon, paint_truncated_text,
    row_galley_top, row_text_top, segmented_control, segmented_control_focus, select, selected_fill, text_field, toggle_switch,
    tooltip, truncated_galley, wrapped_galley,
};
use egui::{
    Align, Align2, Color32, CornerRadius, FontId, Pos2, Rect, RichText, Sense, Stroke, StrokeKind,
    Ui, Vec2,
};
use fastframe_fonts::Weight;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::ops::RangeInclusive;

const NAV_WIDTH: f32 = 192.0;
const NAV_ROW_HEIGHT: f32 = 32.0;
const NAV_ROW_GAP: f32 = 2.0;
/// Above the title of a group of names, but the first.
const NAV_GROUP_GAP: f32 = 8.0;
/// Least space above and below the names on the left while the page scrolls.
const NAV_MARGIN: f32 = 24.0;
const NAV_GAP: f32 = 32.0;
/// Below this column width the section list moves above the settings.
const STACK_WIDTH: f32 = 620.0;
/// Below this row width a control moves under its label.
pub(super) const STACK_ROW_WIDTH: f32 = 460.0;

/// The pages of Settings. The names are saved with the session, so a renamed one needs an alias.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
enum SettingsSection {
    #[default]
    Appearance,
    Animations,
    Typography,
    Chat,
    Notifications,
    TimelineTasks,
    Sidebar,
    Keybindings,
    Agents,
    Manager,
    Voice,
    Skills,
    Budgets,
    Git,
    BugReports,
    Plugins,
    Mcp,
    Connection,
    LocalDaemon,
    Performance,
    Doctor,
    Experimental,
    Updates,
}

impl SettingsSection {
    const ALL: [Self; 23] = [
        Self::Appearance,
        Self::Typography,
        Self::Animations,
        Self::Sidebar,
        Self::Keybindings,
        Self::Chat,
        Self::Notifications,
        Self::TimelineTasks,
        Self::Voice,
        Self::Agents,
        Self::Manager,
        Self::Skills,
        Self::Plugins,
        Self::Mcp,
        Self::Budgets,
        Self::Git,
        Self::Connection,
        Self::LocalDaemon,
        Self::Updates,
        Self::BugReports,
        Self::Performance,
        Self::Doctor,
        Self::Experimental,
    ];

    // Controls inherit their section's minimum unless a group requires a higher level.
    const fn minimum(self) -> SettingsLevel {
        match self {
            Self::Appearance | Self::Typography | Self::Chat | Self::Notifications | Self::Updates => SettingsLevel::Simple,
            Self::Animations | Self::Sidebar | Self::Keybindings | Self::TimelineTasks | Self::Voice | Self::Agents
            | Self::Manager | Self::Skills | Self::Plugins | Self::Mcp | Self::Budgets | Self::Connection | Self::LocalDaemon
            | Self::BugReports => SettingsLevel::Standard,
            Self::Git | Self::Performance | Self::Doctor => SettingsLevel::Expert,
            Self::Experimental => SettingsLevel::Experimental,
        }
    }

    fn visible(level: SettingsLevel) -> impl Iterator<Item = Self> {
        Self::ALL.into_iter().filter(move |item| item.minimum() <= level)
    }

    const fn category(self) -> (&'static str, &'static str) {
        match self {
            Self::Appearance | Self::Animations | Self::Typography | Self::Sidebar | Self::Keybindings => ("settings/layout/closed", "Display"),
            Self::Chat | Self::TimelineTasks | Self::Voice | Self::Notifications => ("settings/chat/closed", "Conversations"),
            Self::Agents | Self::Manager | Self::Skills | Self::Plugins | Self::Mcp | Self::Budgets | Self::Git => ("settings/work/closed", "Agent workflow"),
            Self::Connection | Self::LocalDaemon => ("settings/hosts/closed", "Hosts"),
            Self::Updates | Self::BugReports | Self::Performance | Self::Doctor | Self::Experimental => ("settings/system/closed", "System"),
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Appearance => "Appearance",
            Self::Animations => "Animations & effects",
            Self::Typography => "Text and layout",
            Self::Chat => "Chat",
            Self::Notifications => "Notifications",
            Self::TimelineTasks => "Timeline & tasks",
            Self::Sidebar => "Sidebar",
            Self::Keybindings => "Keyboard shortcuts",
            Self::Agents => "Agents",
            Self::Manager => "Manager",
            Self::Voice => "Voice",
            Self::Skills => "Skills",
            Self::Budgets => "Budgets",
            Self::Git => "Git",
            Self::BugReports => "Bug reports",
            Self::Plugins => "Plugins",
            Self::Mcp => "MCP",
            Self::Connection => "Connection",
            Self::LocalDaemon => "Local daemon",
            Self::Performance => "Performance",
            Self::Doctor => "Doctor",
            Self::Experimental => "Experimental",
            Self::Updates => "Updates",
        }
    }

    const fn icon(self) -> Icon {
        match self {
            Self::Appearance => Icon::Palette,
            Self::Animations => Icon::Play,
            Self::Typography => Icon::Type,
            Self::Chat => Icon::MessageSquare,
            Self::Notifications => Icon::Bell,
            Self::TimelineTasks => Icon::SquareKanban,
            Self::Sidebar => Icon::PanelLeft,
            Self::Keybindings => Icon::Keyboard,
            Self::Agents => Icon::Bot,
            Self::Manager => Icon::Route,
            Self::Voice => Icon::MicVocal,
            Self::Skills => Icon::Blocks,
            Self::Budgets => Icon::Gauge,
            Self::Git => Icon::GitBranch,
            Self::BugReports => Icon::Bug,
            Self::Plugins => Icon::Puzzle,
            Self::Mcp => Icon::Network,
            Self::Connection => Icon::Plug,
            Self::LocalDaemon => Icon::SquareTerminal,
            Self::Performance => Icon::Monitor,
            Self::Doctor => Icon::Activity,
            Self::Experimental => Icon::Sparkles,
            Self::Updates => Icon::CircleArrowUp,
        }
    }

    /// The section that the Manager, a spoken command or a link calls `name`: its label, or an older or shorter name.
    fn named(name: &str) -> Option<Self> {
        fn words(text: &str) -> String {
            let text = text.to_ascii_lowercase();
            let words = text.split(|c: char| !c.is_ascii_alphanumeric()).filter(|word| !word.is_empty());
            words.collect::<Vec<_>>().join("_")
        }
        let name = words(name);
        Some(match name.as_str() {
            "theme" => Self::Appearance,
            "animations" | "motion" => Self::Animations,
            "typography" | "fonts" | "text" => Self::Typography,
            "composer" => Self::Chat,
            "alerts" => Self::Notifications,
            "timeline_tasks" | "timeline" | "tasks" => Self::TimelineTasks,
            "keybindings" | "shortcuts" | "keyboard" => Self::Keybindings,
            "providers" | "agent_profiles" | "profiles" => Self::Agents,
            "dictation" => Self::Voice,
            "worktrees" => Self::Git,
            "hosts" => Self::Connection,
            "daemon" => Self::LocalDaemon,
            "frame_rate" => Self::Performance,
            "diagnostics" => Self::Doctor,
            "labs" | "preview" => Self::Experimental,
            name => return Self::ALL.into_iter().find(|section| words(section.label()) == name),
        })
    }
}

/// Controls that `settings.<name>` points at, each with its page and the level that shows it. The page marks them
/// with [`ping_row`]. Every other target names a section, a plugin or an experimental feature.
const CONTROLS: &[(&str, SettingsSection, SettingsLevel)] = {
    use SettingsLevel::{Expert, Simple, Standard};
    use SettingsSection::*;
    &[
        ("theme", Appearance, Simple),
        ("density", Appearance, Simple),
        ("terminal_style", Appearance, Simple),
        ("zen_mode", Appearance, Simple),
        ("window_titlebar", Appearance, Standard),
        ("titlebar", Appearance, Standard),
        ("ui_font_size", Typography, Simple),
        ("content_font_size", Typography, Simple),
        ("code_font_size", Typography, Simple),
        ("terminal_font_size", Typography, Simple),
        ("mono_font", Typography, Standard),
        ("terminal_font", Typography, Standard),
        ("content_width", Typography, Standard),
        ("split_pane_gap", Typography, Standard),
        ("motion", Animations, Standard),
        ("default_agent", Chat, Simple),
        ("send_shortcut", Chat, Simple),
        ("spellcheck", Chat, Simple),
        ("manager_pinned", Sidebar, Standard),
        ("manager_name", Manager, Standard),
        ("vsync", Performance, Expert),
        ("max_fps", Performance, Expert),
        ("fps_hud", Performance, Expert),
    ]
};

/// Where `target` leads and the level it needs.
fn find_target(target: &str) -> Option<(SettingsSection, SettingsLevel)> {
    let lower = target.trim().to_ascii_lowercase();
    let name = lower.strip_prefix("settings.")?;
    if let Some(&(_, section, level)) = CONTROLS.iter().find(|(id, ..)| *id == name) {
        return Some((section, level));
    }
    let section = if name.starts_with("plugin.") {
        SettingsSection::Plugins
    } else if EXPERIMENTAL_FEATURES.iter().any(|feature| feature.id == name) {
        SettingsSection::Experimental
    } else {
        SettingsSection::named(name)?
    };
    Some((section, section.minimum()))
}

/// Declarative descriptor for an experimental feature toggle.
/// Add future experimental flags here to expose them in Settings -> Experimental,
/// reset-all handling, and live pane invalidation.
struct ExperimentalFeature {
    id: &'static str,
    title: &'static str,
    description: &'static str,
    /// What can go wrong, shown beside the badge.
    risk: &'static str,
    get: fn(&AppConfig) -> bool,
    set: fn(&mut AppConfig, bool),
    on_toggle: fn(bool, &mut SettingsAction),
}

/// Agent features first, then those for plugins from [`EXPERIMENTAL_PLUGINS_AT`].
const EXPERIMENTAL_FEATURES: &[ExperimentalFeature] = &[
    ExperimentalFeature {
        id: "microvm",
        title: "Run agents in microVMs",
        description: "Offer disposable jobs and persistent smolvm sessions in local workspaces. Normal chats stay on the daemon.",
        risk: "Agents in a machine can read the whole workspace, including hidden files.",
        get: |config| config.microvm.enabled,
        set: |config, enabled| config.microvm.enabled = enabled,
        on_toggle: |_, _| {},
    },
    ExperimentalFeature {
        id: "experimental_resource_qos",
        title: "Auto-optimize",
        description: "Offer Auto-optimize and agent priorities in Resources. Under pressure, background agents yield CPU and disk time to focused work.",
        risk: "Background agents can take longer while the computer is busy.",
        get: |config| config.experimental_resource_qos,
        set: |config, enabled| {
            config.experimental_resource_qos = enabled;
            if !enabled {
                config.auto_optimize = false;
            }
        },
        on_toggle: |_, _| {},
    },
    ExperimentalFeature {
        id: "experimental_aot_plugins",
        title: "Compiled plugins",
        description: "Compile the client code of plugins to native libraries with Porffor and load them.",
        risk: "Plugin code runs inside this app, so a faulty plugin can crash it.",
        get: |config| config.experimental_aot_plugins,
        set: |config, enabled| config.experimental_aot_plugins = enabled,
        on_toggle: |_, _| {},
    },
    ExperimentalFeature {
        id: "experimental_plugin_catalog",
        title: "Plugin catalog",
        description: "List the client bundles of the connected daemon in Plugins.",
        risk: "Reads from the daemon and changes nothing there.",
        get: |config| config.experimental_plugin_catalog,
        set: |config, enabled| config.experimental_plugin_catalog = enabled,
        on_toggle: |enabled, action| {
            if enabled {
                action.plugin_action = Some(PluginAction::FetchCatalog);
            }
        },
    },
];
const EXPERIMENTAL_PLUGINS_AT: usize = 2;

/// Plugins of the daemon that hexu ships as experimental: ID, name, description and risk.
const EXPERIMENTAL_DAEMON_PLUGINS: &[(&str, &str, &str, &str)] = &[
    (
        "agent-freeze",
        "Agent Freeze",
        "Pause an agent in memory or suspend it to disk.",
        "Live connections can time out, a checkpoint ends running commands, and saved images can hold secrets.",
    ),
    (
        "shared-board",
        "Shared Board",
        "Share a message board with other people over Tailcat. Sharing stays off until you host or join one.",
        "Anyone with the Tailcat ID can read it and send untrusted text to you and your agents.",
    ),
];

/// Number of experimental feature flags currently enabled.
pub fn enabled_experimental_count(config: &AppConfig) -> usize {
    EXPERIMENTAL_FEATURES
        .iter()
        .filter(|feature| (feature.get)(config))
        .count()
}

/// Compact bitmask of all experimental flags so the shell can detect changes for pane invalidation.
pub fn experimental_state_fingerprint(config: &AppConfig) -> u64 {
    EXPERIMENTAL_FEATURES
        .iter()
        .enumerate()
        .fold(0_u64, |mask, (idx, feature)| {
            let bit = u64::from((feature.get)(config));
            mask | (bit << (idx.min(63)))
        })
}

fn reset_experimental_features(config: &mut AppConfig, action: &mut SettingsAction) {
    let mut changed = false;
    for feature in EXPERIMENTAL_FEATURES {
        if (feature.get)(config) {
            (feature.set)(config, false);
            (feature.on_toggle)(false, action);
            changed = true;
        }
    }
    action.config_changed |= changed;
}

#[derive(Clone, Debug)]
pub enum PluginAction {
    InstallManager,
    Browse,
    Install(String),
    EnableAndInstall(String),
    CheckUpdates,
    Update(String),
    UpdateAll,
    SetEnabled(String, bool),
    Reload(String),
    Remove(String),
    FetchLogs(String),
    FetchCatalog,
    CompileAot(String),
    CompileAllAot,
    OpenAotScreen(String, String),
    ConfigureComputerUse,
    OpenPage(ActiveView),
    ApplyPluginTheme(AotPluginTheme),
}

/// Read-only view of daemon plugin state passed into Settings → Plugins.
#[derive(Clone, Copy)]
pub struct PluginsView<'a> {
    pub connected: bool,
    pub manager_install: Option<bool>,
    pub repo_host: Option<&'a str>,
    pub workspace_folder: Option<&'a str>,
    pub gallery: &'a crate::plugins::Gallery,
    pub features: crate::protocol::ServerFeatures,
    pub plugins: &'a [PluginListItem],
    pub catalog: &'a [PluginCatalogEntry],
    pub logs: &'a HashMap<String, Vec<PluginLogEntry>>,
    pub aot: &'a AotPluginHost,
}

/// Voice state passed into Settings → Voice (borrows `DaemonConfig` via `DaemonView`).
pub struct VoiceParams<'a> {
    pub supported: bool,
    pub models: &'a mut VoiceModelsState,
    pub drafts: &'a mut VoiceDrafts,
}

/// Actions emitted by `show_settings_screen` for the host shell to apply.
#[derive(Clone, Debug, Default)]
pub struct SettingsAction {
    pub(crate) mcp_command: Option<crate::client::UiCommand>,
    pub start_setup: bool,
    pub start_tour: bool,
    pub theme_changed: Option<ThemeKind>,
    pub plugin_theme_changed: Option<AotPluginTheme>,
    pub reconnect: Option<(String, Option<String>)>,
    pub connect_host: Option<SavedHost>,
    pub pairing: Option<pairing::Action>,
    pub(super) remote_devices: Option<super::remote_devices::Action>,
    pub lan_action: Option<LanSettingsAction>,
    pub config_changed: bool,
    pub manager_name_changed: bool,
    pub sidebar_reset: bool,
    pub restart: bool,
    pub check_updates: bool,
    pub install_hexu_ui_update: bool,
    pub(crate) install_microvm: Option<crate::microvm::install::Install>,
    pub(crate) view_microvm_terminal: bool,
    /// Settings of the daemon to change.
    pub daemon_patch: Option<Value>,
    pub voice_action: Option<VoiceAction>,
    pub test_alert: bool,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub install_hexu_ui_skills: bool,
    pub install_hexu_skills: bool,
    pub plugin_action: Option<PluginAction>,
    pub bug_report: Option<crate::bug_reports::Action>,
    pub clipboard_sync_changed: bool,
    pub clipboard_sync_toggle_pause: bool,
    pub clipboard_sync_push_now: bool,
    pub(super) open_experimental: bool,
}

#[derive(Clone, Debug)]
pub enum LanSettingsAction {
    RefreshDiscovery,
    StartPairing {
        discovery_id: String,
        include_relay: bool,
    },
    SubmitPin {
        pairing_id: String,
        pin: String,
        include_relay: bool,
    },
    CancelPairing {
        pairing_id: String,
    },
    AddRelayToRemote {
        host_id: String,
    },
}

/// The agents of the daemon on this computer, for the questions asked before it is replaced.
#[derive(Clone, Copy, Debug, Default)]
pub struct LocalAgents {
    /// How many work now. Zero while the window shows another computer.
    pub working: usize,
    /// Whether the daemon hands them over. False when it is too old to, or not known.
    pub survive_restart: bool,
}

impl LocalAgents {
    fn fate(self) -> &'static str {
        if self.survive_restart {
            "Agents and terminals keep running."
        } else {
            "Agents at work can be interrupted, terminals stay open."
        }
    }

    fn restart_button(self) -> ButtonKind {
        if self.survive_restart { ButtonKind::Primary } else { ButtonKind::Danger }
    }

    fn show_notice(self, ui: &mut Ui, p: &Palette) {
        if self.working == 0 {
            return;
        }
        ui.add_space(8.0);
        let verb = if self.working == 1 { "is" } else { "are" };
        let who = format!("{} {verb} working", plural(self.working, "agent"));
        if self.survive_restart {
            notice(ui, p, Icon::Info, Tone::Neutral, &format!("{who} and will keep running."));
        } else {
            notice(ui, p, Icon::TriangleAlert, Tone::Warning, &format!("{who} and will be interrupted."));
        }
    }
}

pub struct LanConnectionView<'a> {
    pub standard_paseo: bool,
    pub supported: bool,
    pub current_daemon_url: &'a str,
    pub relay_status: Option<&'a DaemonRelayStatus>,
    pub pairing: &'a mut pairing::Pairing,
    pub(super) remote_devices: &'a mut super::remote_devices::RemoteDevices,
    pub pairing_supported: bool,
    pub(super) remote_devices_supported: bool,
    pub state: &'a mut LanPairingState,
    pub clipboard_sync_supported: bool,
    pub clipboard_sync_paused: bool,
    pub clipboard_sync_summary: String,
}

/// The connection state shown in the Connection section.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectionTone {
    Connected,
    Connecting,
    Offline,
}

const SECTION_KEY: &str = "settings/section";
/// Set by a link to a section, so that Settings raises its level instead of opening another page.
const REVEAL_KEY: &str = "settings/reveal";
const PENDING_OPEN_LINKS_SETTINGS_KEY: &str = "hexu_ui_pending_open_links_settings";
const PENDING_FOCUS_LINKS_SETTING_KEY: &str = "hexu_ui_pending_focus_links_setting";

/// Opens Settings on the Chat section and focuses the link opening preference.
pub fn request_open_links_settings(ctx: &egui::Context) {
    open_section(SettingsSection::Chat);
    ctx.data_mut(|data| {
        data.insert_temp(egui::Id::unique(PENDING_OPEN_LINKS_SETTINGS_KEY), true);
        data.insert_temp(egui::Id::unique(PENDING_FOCUS_LINKS_SETTING_KEY), true);
    });
    ctx.request_repaint();
}

/// Consumes a pending request from [`request_open_links_settings`] to switch to Settings.
pub fn take_open_links_settings(ctx: &egui::Context) -> bool {
    ctx.data_mut(|data| {
        data.remove_temp::<bool>(egui::Id::unique(PENDING_OPEN_LINKS_SETTINGS_KEY))
    })
    .unwrap_or(false)
}

fn has_focus_links_setting(ctx: &egui::Context) -> bool {
    ctx.data(|data| data.get_temp::<bool>(egui::Id::unique(PENDING_FOCUS_LINKS_SETTING_KEY)))
        .unwrap_or(false)
}

fn take_focus_links_setting(ctx: &egui::Context) -> bool {
    ctx.data_mut(|data| {
        data.remove_temp::<bool>(egui::Id::unique(PENDING_FOCUS_LINKS_SETTING_KEY))
    })
    .unwrap_or(false)
}

/// Makes `section` the one that Settings opens on, at any level, with its name unfolded on the left.
fn open_section(section: SettingsSection) {
    remember(SECTION_KEY, section);
    remember(REVEAL_KEY, true);
    crate::session::remember_flag(section.category().0, false);
}

/// Follows a link from one page of Settings to another.
fn go_to(active: &mut SettingsSection, section: SettingsSection) {
    *active = section;
    open_section(section);
}

pub fn open_plugins_section() {
    open_section(SettingsSection::Plugins);
}

/// Makes the Connection section the one the Settings screen opens on.
pub fn open_connection_section() {
    open_section(SettingsSection::Connection);
}

/// Makes the Local daemon (`hexu`) section the one the Settings screen opens on.
pub fn open_local_daemon_section() {
    open_section(SettingsSection::LocalDaemon);
}

/// Opens Doctor and runs its check again.
pub fn run_doctor(ctx: &egui::Context) {
    open_section(SettingsSection::Doctor);
    doctor::check_again(ctx);
}

pub fn open_agents_section() {
    open_section(SettingsSection::Agents);
}

pub fn open_bug_reports() {
    open_section(SettingsSection::BugReports);
}

pub fn open_budgets_section() {
    open_section(SettingsSection::Budgets);
}

/// Makes the Experimental section the one the Settings screen opens on.
pub fn open_experimental_section() {
    open_section(SettingsSection::Experimental);
}

/// Opens the target Settings section and ensures the required settings level is visible.
pub fn open_section_for_target(target: &str, level: &mut SettingsLevel) -> bool {
    let Some((section, minimum)) = find_target(target) else { return false };
    open_section(section);
    *level = (*level).max(minimum);
    true
}

fn ping_row<R>(ui: &mut Ui, target: &str, body: impl FnOnce(&mut Ui) -> R) -> R {
    let inner = ui.scope(body);
    super::ping::mark(ui, target, inner.response.rect);
    inner.inner
}

/// Selects a Settings section by its normalized name for `paseo-manager` UI navigation
/// and raises `level` when the target section requires a higher settings level.
pub fn open_section_by_name(name: &str, level: &mut SettingsLevel) -> bool {
    let Some(section) = SettingsSection::named(name) else { return false };
    open_section(section);
    *level = (*level).max(section.minimum());
    true
}

/// This build, and whether a new one waits.
#[derive(Clone, Copy)]
pub struct Build<'a> {
    pub time: Option<&'a str>,
    pub update_ready: bool,
    pub updates_itself: bool,
    pub managed_by_hexu: bool,
    pub package_label: &'a str,
    /// The release of hexu-ui that automatic updates leave out.
    pub skipped: Option<&'a crate::known_good::Skipped>,
    pub status: &'a crate::releases::ReleaseStatus,
}

/// Full-view structured Settings screen with left section navigation.
#[allow(clippy::too_many_arguments)]
pub(super) fn show_settings_screen(
    ui: &mut Ui,
    config: &mut AppConfig,
    palette: &Palette,
    connection: (ConnectionTone, &str),
    url_draft: &mut String,
    password_draft: &mut String,
    build: Build<'_>,
    hexu_updates: &mut updates::HexuUpdatesState,
    daemon: DaemonView<'_>,
    voice: VoiceParams<'_>,
    mcp: &mut super::mcp_settings::State,
    plugins_view: PluginsView<'_>,
    lan_view: LanConnectionView<'_>,
    hexu_skills_host: Option<&str>,
    bug_reports: super::bug_reports::SettingsView<'_>,
    daemon_control: &mut daemon_control::DaemonControlState,
    local_agents: LocalAgents,
    microvm_install: &super::microvm::InstallView,
    keybinding_recorder: &mut Option<ShortcutRecorder>,
    new_chat: &mut ModelChoice,
) -> SettingsAction {
    let mut action = SettingsAction::default();
    let p = *palette;

    let mut section = if has_focus_links_setting(ui.ctx()) {
        SettingsSection::Chat
    } else {
        recall::<SettingsSection>(SECTION_KEY).unwrap_or_default()
    };
    if recall::<bool>(REVEAL_KEY).unwrap_or(false) {
        crate::session::remember_flag(REVEAL_KEY, false);
        if config.settings_level < section.minimum() {
            config.settings_level = section.minimum();
            action.config_changed = true;
        }
    }

    page(ui, "hexu_settings_screen", PAGE_WIDTH, |ui| {
        let prev_spacing_y = ui.spacing().item_spacing.y;
        ui.spacing_mut().item_spacing.y = 0.0;
        let header_key = {
            use std::hash::{Hash, Hasher};
            let mut h = crate::ui::widgets::FxHasher::default();
            (config.settings_level as u8, config.ui_font_size.to_bits()).hash(&mut h);
            h.finish()
        };
        let header_part = crate::pane::Part {
            key: header_key,
            live: search::wants_escape(ui.ctx()),
            ..crate::pane::Part::new(crate::pane::Pane::Page, ui.scope_id().with("settings_top_header"))
        };
        crate::pane::row(ui, header_part, |ui| {
            ui.spacing_mut().item_spacing.y = prev_spacing_y;
            let path = format!("Local settings file · {}", home_relative(&AppConfig::config_path()));
            let mut actions = |ui: &mut Ui| {
                action.start_setup = TextButton::new(ButtonKind::Secondary, "Setup wizard")
                    .show(ui, &p).clicked();
                action.start_tour = TextButton::new(ButtonKind::Secondary, "Feature tour")
                    .icon(Icon::Sparkles)
                    .show(ui, &p).clicked();
            };
            if ui.available_width() < ui_row(380.0) {
                page_header(ui, &p, "Settings", &path, |_| {});
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
                    actions(ui);
                });
                ui.add_space(10.0);
            } else {
                page_header(ui, &p, "Settings", &path, actions);
            }
            action.config_changed |= search::show(ui, &p, &mut section, &mut config.settings_level);
            ui.add_space(12.0);
            let levels = SettingsLevel::ALL.map(|level| (level, level.label()));
            let hint = |level: SettingsLevel| format!("{} Search covers every level, and hidden settings keep their values.", level.description());
            setting_row(ui, &p, "Settings level", &hint(config.settings_level), |ui| {
                if let Some(level) = segmented_control(ui, &p, &levels, config.settings_level) {
                    config.settings_level = level;
                    action.config_changed = true;
                }
            });
            0.0
        });
        ui.spacing_mut().item_spacing.y = prev_spacing_y;
        ui.add_space(16.0);
        let level = config.settings_level;
        if section.minimum() > level {
            section = SettingsSection::Appearance;
        }
        if section != SettingsSection::Keybindings {
            *keybinding_recorder = None;
        }
        let signs = NavStatus {
            update: updates::available(build, hexu_updates),
            warning: doctor::warning(ui),
        };
        let width = ui.available_width();
        if width < STACK_WIDTH {
            show_section_select(ui, &mut section, &p, level, signs);
            ui.add_space(20.0);
            show_section_body(
                ui,
                section,
                config,
                &p,
                connection,
                url_draft,
                password_draft,
                build,
                hexu_updates,
                daemon,
                voice,
                mcp,
                plugins_view,
                lan_view,
                hexu_skills_host,
                bug_reports,
                daemon_control,
                local_agents,
                microvm_install,
                keybinding_recorder,
                new_chat,
                &mut section,
                &mut action,
            );
            return;
        }
        let area = ui.available_rect_before_wrap();
        let nav = Rect::from_min_size(area.min, Vec2::new(NAV_WIDTH, nav_height(level)));
        ui.expand_to_include_rect(nav);
        let view = ui.clip_rect();
        let top = nav_top(nav, view);
        crate::flow::keep_still(nav.x_range());
        let shown = section;
        let nav_rect = nav.translate(Vec2::new(0.0, top - nav.top()));
        let mut column = ui.new_child(egui::UiBuilder::new().max_rect(nav_rect));
        let nav_key = {
            use std::hash::{Hash, Hasher};
            let mut h = crate::ui::widgets::FxHasher::default();
            (section as u8, level as u8, signs.update, signs.warning, config.ui_font_size.to_bits()).hash(&mut h);
            h.finish()
        };
        let mut picked = None;
        let nav_part = crate::pane::Part {
            place: nav_rect,
            key: nav_key,
            ..crate::pane::Part::new(crate::pane::Pane::Page, ui.scope_id().with("settings_left_nav"))
        };
        crate::pane::area(&mut column, nav_part, |ui| {
            picked = show_left_nav(ui, &mut section, &p, level, signs);
        });
        if let Some(picked) = picked.filter(|_| section != shown) {
            let (target, align) = if top > nav.top() {
                // The new section starts beside the first name, not in the middle, unless that moves
                // the picked name out of view.
                let below = (picked.bottom() - top + 2.0 * NAV_MARGIN - view.height()).max(0.0);
                let start = nav.top() - NAV_MARGIN + ui.spacing().item_spacing.y + below;
                (Rect::from_min_size(Pos2::new(nav.left(), start), Vec2::splat(1.0)), Some(Align::Min))
            } else {
                (picked.expand2(Vec2::new(0.0, NAV_MARGIN)), None)
            };
            ui.scroll_to_rect_animation(target, align, egui::style::ScrollAnimation::none());
        }
        // The first heading stands level with the first name on the left.
        let heading_h = ui.fonts_mut(|f| f.row_height(&heading_font()));
        let down = ((ui_row(NAV_ROW_HEIGHT) - heading_h) * 0.5).round();
        let body = Rect::from_min_max(
            Pos2::new(area.left() + NAV_WIDTH + NAV_GAP, area.top() + down),
            area.max,
        );
        ui.scope_builder(egui::UiBuilder::new().max_rect(body), |ui| {
            ui.set_width(body.width());
            show_section_body(
                ui,
                section,
                config,
                &p,
                connection,
                url_draft,
                password_draft,
                build,
                hexu_updates,
                daemon,
                voice,
                mcp,
                plugins_view,
                lan_view,
                hexu_skills_host,
                bug_reports,
                daemon_control,
                local_agents,
                microvm_install,
                keybinding_recorder,
                new_chat,
                &mut section,
                &mut action,
            );
        });
    });

    if action.open_experimental {
        go_to(&mut section, SettingsSection::Experimental);
    }

    if section != SettingsSection::Keybindings {
        *keybinding_recorder = None;
    }

    if section != SettingsSection::Connection {
        action.pairing = Some(pairing::Action::Hide);
    }
    remember(SECTION_KEY, section);

    if action.config_changed {
        config.clamp();
    }

    action
}

fn nav_height(level: SettingsLevel) -> f32 {
    let mut height = 0.0;
    for items in SettingsSection::ALL.chunk_by(|a, b| a.category() == b.category()) {
        let count = items.iter().filter(|item| item.minimum() <= level).count();
        if count == 0 {
            continue;
        }
        height += NAV_GROUP_GAP + super::widgets::category_height() + NAV_ROW_GAP;
        if super::widgets::category_open(items[0].category().0) {
            height += count as f32 * (ui_row(NAV_ROW_HEIGHT) + NAV_ROW_GAP);
        }
    }
    height - NAV_GROUP_GAP - NAV_ROW_GAP
}

/// Where the names on the left start: at their place in the page, or once that has scrolled away, at
/// the top of the window. Names that do not all fit there stay with the last one at the bottom.
fn nav_top(place: Rect, view: Rect) -> f32 {
    let at_bottom = view.bottom() - NAV_MARGIN - place.height();
    place.top().max(at_bottom.min(view.top() + NAV_MARGIN))
}

#[derive(Clone, Copy)]
struct NavStatus {
    update: bool,
    warning: bool,
}

impl NavStatus {
    fn indicator(self, section: SettingsSection) -> Option<(Icon, &'static str)> {
        match section {
            SettingsSection::Updates if self.update => Some((Icon::CircleArrowUp, "Update available")),
            SettingsSection::Doctor if self.warning => Some((Icon::TriangleAlert, "Check needs attention")),
            _ => None,
        }
    }
}

/// Returns where the name is that was picked.
fn show_left_nav(ui: &mut Ui, active: &mut SettingsSection, p: &Palette, level: SettingsLevel, signs: NavStatus) -> Option<Rect> {
    let mut picked = None;
    ui.spacing_mut().item_spacing.y = NAV_ROW_GAP;
    let pill = Pill::new(ui, egui::Id::unique("settings_pill"));
    let mut last = None;
    let mut open = false;
    for item in SettingsSection::visible(level) {
        let (key, title) = item.category();
        if last != Some(key) {
            if last.replace(key).is_some() {
                ui.add_space(NAV_GROUP_GAP);
            }
            open = super::widgets::nav_category(ui, p, key, title, (0.0, 10.0, 11.0));
        }
        if !open {
            continue;
        }
        let selected = *active == item;
        let (rect, resp) =
            ui.allocate_exact_size(Vec2::new(NAV_WIDTH, ui_row(NAV_ROW_HEIGHT)), Sense::click());
        let bare = !selected || pill.select(ui, resp.id, rect);
        let hot = bare && (resp.hovered() || resp.has_focus());
        paint_hover(ui, p, resp.id, rect, CornerRadius::same(6), hot);
        paint_focus_ring(ui, p, rect, &resp);
        let indicator = signs.indicator(item);
        resp.widget_info(|| {
            let name = indicator.map_or_else(|| item.label().to_owned(), |(_, hint)| format!("{}, {hint}", item.label()));
            egui::WidgetInfo::selected(egui::Role::Tab, ui.is_enabled(), selected, name)
        });
        let tint = if selected {
            p.on_selection().foreground
        } else if hot || p.win2k {
            p.foreground
        } else {
            p.foreground_muted
        };
        let cy = rect.center().y;
        paint_icon(ui, item.icon(), Pos2::new(rect.left() + 18.0, cy), 16.0, tint);
        let end = if let Some((icon, _)) = indicator {
            paint_icon(ui, icon, Pos2::new(rect.right() - 14.0, cy), 14.0, tint);
            rect.right() - 28.0
        } else {
            rect.right() - 6.0
        };
        paint_truncated_text(
            ui.painter(), rect.left() + 34.0, cy, end - rect.left() - 34.0,
            item.label(), ui_font(Weight::Medium, 13.0), tint,
        );
        let resp = if let Some((_, hint)) = indicator { tooltip(resp, p, hint, None) } else { resp };
        if resp.clicked() {
            *active = item;
            picked = Some(rect);
        }
    }
    pill.paint_styled(ui, p, 6, selected_fill(p));
    picked
}

fn show_section_select(ui: &mut Ui, active: &mut SettingsSection, p: &Palette, level: SettingsLevel, signs: NavStatus) {
    let width = ui.available_width();
    let style = SelectStyle {
        icon: Some(active.icon()),
        width: Some(width),
        ..Default::default()
    };
    let current = *active;
    select(ui, p, "settings_section", current.label(), style, |ui| {
        let mut last = None;
        for item in SettingsSection::visible(level) {
            let (key, title) = item.category();
            if last.replace(key) != Some(key) {
                crate::ui::widgets::menu_caption(ui, p, title);
            }
            let row = MenuRow {
                icon: Some(item.icon()),
                label: item.label(),
                detail: signs.indicator(item).map_or("", |(_, hint)| hint),
                selected: item == current,
                ..Default::default()
            };
            if menu_row(ui, p, row).clicked() {
                *active = item;
            }
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn show_section_body(
    ui: &mut Ui,
    section: SettingsSection,
    config: &mut AppConfig,
    p: &Palette,
    connection: (ConnectionTone, &str),
    url_draft: &mut String,
    password_draft: &mut String,
    build: Build<'_>,
    hexu_updates: &mut updates::HexuUpdatesState,
    daemon: DaemonView<'_>,
    voice: VoiceParams<'_>,
    mcp: &mut super::mcp_settings::State,
    plugins_view: PluginsView<'_>,
    lan_view: LanConnectionView<'_>,
    hexu_skills_host: Option<&str>,
    bug_view: super::bug_reports::SettingsView<'_>,
    daemon_control_state: &mut daemon_control::DaemonControlState,
    local_agents: LocalAgents,
    microvm_install: &super::microvm::InstallView,
    keybinding_recorder: &mut Option<ShortcutRecorder>,
    new_chat: &mut ModelChoice,
    active_section: &mut SettingsSection,
    action: &mut SettingsAction,
) {
    ui.spacing_mut().item_spacing.y = 0.0;
    let title = Rect::from_min_size(ui.cursor().min, Vec2::new(ui.available_width(), ui_row(44.0)));
    let offer_connection = !daemon.connected
        && daemon.config.is_none()
        && matches!(section, SettingsSection::Agents | SettingsSection::Voice | SettingsSection::Git);
    match section {
        SettingsSection::Appearance => {
            let mut themes = plugins_view.aot.all_themes();
            themes.retain(|(id, _)| config.uses_compiled_plugin_ui(id));
            show_appearance_section(ui, config, p, &themes, action)
        }
        SettingsSection::Animations => action.config_changed |= animations::show(ui, config, p),
        SettingsSection::Typography => show_typography_section(ui, config, p, action),
        SettingsSection::Chat => {
            new_chat::show(ui, p, daemon.providers, new_chat);
            section_gap(ui);
            show_chat_section(ui, config, p, action);
        }
        SettingsSection::Notifications => show_notifications_section(ui, config, p, action),
        SettingsSection::TimelineTasks => show_timeline_tasks_section(ui, config, p, action),
        SettingsSection::Sidebar => show_sidebar_section(ui, config, p, plugins_view, action),
        SettingsSection::Keybindings => {
            action.config_changed |= keybindings::show(ui, &mut config.keybindings, p, keybinding_recorder);
        }
        SettingsSection::Manager => manager::show(ui, config, p, plugins_view, action),
        SettingsSection::Agents => action.daemon_patch = daemon_settings::show(ui, p, daemon, config.settings_level),
        SettingsSection::Voice => {
            show_voice_shortcuts_section(ui, config, p, action);
            section_gap(ui);
            if voice_settings::show_audio_settings(ui, config, p) {
                action.config_changed = true;
            }
            section_gap(ui);
            if voice_settings::show_context_biasing_settings(ui, config, voice.drafts, p) {
                action.config_changed = true;
            }
            section_gap(ui);
            let before = config.review_manager_dictation_before_send;
            let outcome = voice_settings::show(
                ui,
                p,
                config,
                VoiceView {
                    connected: daemon.connected,
                    supported: voice.supported,
                    config: daemon.config,
                    models: voice.models,
                    drafts: voice.drafts,
                },
            );
            action.config_changed |= before != config.review_manager_dictation_before_send;
            action.daemon_patch = outcome.daemon_patch;
            action.voice_action = outcome.action;
        }
        SettingsSection::Skills => {
            show_skills_section(ui, p, connection.0, hexu_skills_host, action)
        }
        SettingsSection::Budgets => show_budgets_section(ui, config, p, action),
        SettingsSection::Git => show_git_section(ui, p, &config.daemon_url, daemon, action),
        SettingsSection::BugReports => {
            let AppConfig { builtin_plugin_uis, bug_reports, .. } = config;
            let is_on = &mut builtin_plugin_uis.bug_reports;
            let (changed, todo) = super::bug_reports::show_settings(ui, p, is_on, bug_reports, daemon.providers, bug_view);
            action.config_changed |= changed;
            action.bug_report = todo;
        }
        SettingsSection::Plugins => plugin_settings::show(ui, config, p, plugins_view, action),
        SettingsSection::Mcp => {
            action.mcp_command = super::mcp_settings::show(
                ui, p, mcp, daemon.connected && daemon.features.mcp_lifecycle && !cfg!(target_arch = "wasm32"),
            );
        }
        SettingsSection::Connection => {
            show_connection_section(
                ui,
                config,
                p,
                connection,
                url_draft,
                password_draft,
                lan_view,
                active_section,
                action,
            );
        }
        SettingsSection::LocalDaemon => {
            updates::show_install(ui, config, p, hexu_updates);
            let level = config.settings_level;
            daemon_control::show(ui, p, daemon_control_state, &mut hexu_updates.installer, local_agents, level, active_section);
        }
        SettingsSection::Performance => action.config_changed |= performance::show(ui, config, p),
        SettingsSection::Doctor => doctor::show(ui, p, active_section),
        SettingsSection::Experimental => {
            show_experimental_section(ui, config, p, microvm_install, plugins_view, action);
        }
        SettingsSection::Updates => {
            updates::show(ui, config, p, build, hexu_updates, local_agents, action)
        }
    }
    mark_title(ui, p, section, title);
    if offer_connection {
        ui.add_space(10.0);
        if TextButton::new(ButtonKind::Secondary, "Open Connection").icon(Icon::Plug).show(ui, p).clicked() {
            go_to(active_section, SettingsSection::Connection);
        }
    }
    if let Some((next, hint)) = search::hidden_groups(section, config.settings_level).filter(|_| !offer_connection) {
        section_gap(ui);
        let button = TextButton::new(ButtonKind::Secondary, &hint).icon(Icon::SlidersHorizontal);
        let short = format!("Switch to {}", next.label());
        let button = if button.width(ui) > ui.available_width() {
            TextButton::new(ButtonKind::Secondary, &short)
        } else {
            button
        };
        if button.show(ui, p).clicked() {
            config.settings_level = next;
            action.config_changed = true;
        }
    }
}

/// Points at the title of the page for a target that names the section itself, and for a search result whose group
/// is not on the page now, because the daemon lacks it or still has to answer.
fn mark_title(ui: &mut Ui, p: &Palette, section: SettingsSection, title: Rect) {
    if let Some(target) = super::ping::active_target(ui.ctx())
        && let Some(name) = target.strip_prefix("settings.")
        && !CONTROLS.iter().any(|(id, ..)| *id == name)
        && SettingsSection::named(name) == Some(section)
    {
        super::ping::mark(ui, &target, title);
    }
    search::show_title_instead(ui, p, title);
}

fn show_experimental_section(
    ui: &mut Ui,
    config: &mut AppConfig,
    p: &Palette,
    microvm_install: &super::microvm::InstallView,
    plugins: PluginsView<'_>,
    action: &mut SettingsAction,
) {
    let detail = "Opt-in features under active development. They can change, have rough edges or be removed.";
    group_heading(ui, p, Icon::Sparkles, "Experimental", detail);
    ui.add_space(8.0);
    let (agents, for_plugins) = EXPERIMENTAL_FEATURES.split_at(EXPERIMENTAL_PLUGINS_AT);
    for (title, detail, features) in [
        ("Agents and resources", "How and where agents run.", agents),
        ("Plugin interfaces", "How hexu loads the interfaces of plugins.", for_plugins),
    ] {
        section_heading(ui, p, title, detail);
        card(ui, p, |ui| {
            for (idx, feature) in features.iter().enumerate() {
                if idx > 0 {
                    row_rule(ui, p);
                }
                show_experimental_feature(ui, config, p, feature, microvm_install, action);
            }
        });
        section_gap(ui);
    }
    show_experimental_plugins(ui, p, plugins, action);
    let enabled = enabled_experimental_count(config);
    let asking = egui::Id::unique("settings_experimental_reset");
    if enabled > 0 {
        ui.add_space(12.0);
        let button = TextButton::new(ButtonKind::Secondary, "Turn all off").icon(Icon::RotateCcw);
        if button.show(ui, p).clicked() {
            ui.data_mut(|d| d.insert_temp(asking, true));
        }
    }
    if ui.data(|d| d.get_temp::<bool>(asking)).unwrap_or(false) {
        let content = |ui: &mut Ui| {
            let kept = "Their options stay saved. Plugins of the daemon keep their state.";
            ui.label(muted(p, kept));
        };
        let title = format!("Turn off {}?", plural(enabled, "experimental feature"));
        let confirm = TextButton::new(ButtonKind::Danger, "Turn off");
        if let Some(confirmed) = confirm_dialog(ui.ctx(), p, "reset_experimental", 420.0, &title, content, confirm) {
            ui.data_mut(|d| d.remove::<bool>(asking));
            if confirmed {
                reset_experimental_features(config, action);
            }
        }
    }
}

fn show_experimental_feature(
    ui: &mut Ui,
    config: &mut AppConfig,
    p: &Palette,
    feature: &ExperimentalFeature,
    microvm_install: &super::microvm::InstallView,
    action: &mut SettingsAction,
) {
    let target = format!("settings.{}", feature.id);
    ping_row(ui, &target, |ui| {
        ui.push_id(feature.id, |ui| {
            let mut is_on = (feature.get)(config);
            setting_row(ui, p, feature.title, feature.description, |ui| {
                if toggle_switch(ui, p, &mut is_on, feature.title) {
                    (feature.set)(config, is_on);
                    (feature.on_toggle)(is_on, action);
                    action.config_changed = true;
                }
            });
            show_risk(ui, p, feature.risk);
            if feature.id == "microvm" && is_on {
                super::microvm::settings(ui, p, &mut config.microvm, microvm_install, action);
            }
        });
    });
}

fn show_risk(ui: &mut Ui, p: &Palette, risk: &str) {
    ui.add_space(6.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(8.0, 4.0);
        badge(ui, p, Tone::Warning, "Experimental");
        ui.label(muted(p, risk).font(ui_font(Weight::Regular, 12.0)));
    });
}

/// The experimental plugins of the daemon, which are turned on there and not in the settings file of this app.
fn show_experimental_plugins(ui: &mut Ui, p: &Palette, plugins: PluginsView<'_>, action: &mut SettingsAction) {
    section_heading(ui, p, "Daemon plugins", "Turning one on affects everyone using this daemon.");
    card(ui, p, |ui| {
        for (idx, &(id, title, description, risk)) in EXPERIMENTAL_DAEMON_PLUGINS.iter().enumerate() {
            if idx > 0 {
                row_rule(ui, p);
            }
            let plugin = plugins.plugins.iter().find(|plugin| crate::plugins::same_plugin_id(&plugin.id, id));
            ui.push_id(id, |ui| {
                setting_row(ui, p, title, description, |ui| match plugin {
                    Some(plugin) => {
                        let mut is_on = plugin.enabled;
                        ui.add_enabled_ui(plugins.connected, |ui| {
                            if toggle_switch(ui, p, &mut is_on, title) {
                                action.plugin_action = Some(PluginAction::SetEnabled(plugin.id.clone(), is_on));
                            }
                        });
                    }
                    None => {
                        ui.label(muted(p, if plugins.connected { "Not installed" } else { "Not connected" }));
                    }
                });
                show_risk(ui, p, risk);
            });
        }
    });
}

fn show_appearance_section(
    ui: &mut Ui,
    config: &mut AppConfig,
    p: &Palette,
    plugin_themes: &[(String, AotPluginTheme)],
    action: &mut SettingsAction,
) {
    let pointing = super::ping::active_target(ui.ctx()).is_some() || search::is_pointing(ui);
    let current = config.active_plugin_theme.is_none().then_some(config.theme);
    let themes_key = {
        use std::hash::{Hash, Hasher};
        let mut h = crate::ui::widgets::FxHasher::default();
        (config.theme as u8, config.active_plugin_theme.as_deref(), config.ui_font_size.to_bits()).hash(&mut h);
        for (id, theme) in plugin_themes {
            (id.as_str(), theme.id.as_str(), theme.name.as_str()).hash(&mut h);
        }
        h.finish()
    };
    let themes_part = crate::pane::Part {
        key: themes_key,
        // The menus of Auto stay up to date while open.
        live: pointing || current == Some(ThemeKind::Auto),
        exact_clip: true,
        ..crate::pane::Part::new(crate::pane::Pane::Page, ui.scope_id().with("settings_appearance_themes"))
    };
    crate::pane::row(ui, themes_part, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        ping_row(ui, "settings.theme", |ui| {
            let theme_name = plugin_themes.iter()
                .find(|(_, theme)| config.active_plugin_theme.as_deref() == Some(theme.id.as_str()))
                .map_or(ThemeRef::Builtin(config.theme), |(_, theme)| ThemeRef::Plugin(theme))
                .full_name();
            group_heading(ui, p, Icon::Palette, "Theme", &format!("Selected · {theme_name}. Auto follows the system appearance."));
        });
        let mut picked = None;
        for (group, themes) in crate::theme_list::sections(plugin_themes.iter().map(|(_, theme)| theme)) {
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            if let Some(group) = group {
                ui.add_space(18.0);
                field_label(ui, p, group.label());
                ui.add_space(2.0);
            }
            ui.spacing_mut().item_spacing = Vec2::splat(THEME_GAP);
            let widths = theme_columns(ui.available_width());
            for row in themes.chunks(widths.len()) {
                ui.horizontal(|ui| {
                    for (&width, &theme) in widths.iter().zip(row) {
                        let (selected, colors) = match theme {
                            ThemeRef::Builtin(ThemeKind::Auto) => (
                                current == Some(ThemeKind::Auto),
                                &[false, true].map(|dark| auto_theme(config, plugin_themes, dark).palette())[..],
                            ),
                            ThemeRef::Builtin(kind) => (current == Some(kind), &[theme.palette()][..]),
                            ThemeRef::Plugin(plugin) => (
                                config.active_plugin_theme.as_deref() == Some(plugin.id.as_str()),
                                &[theme.palette()][..],
                            ),
                        };
                        let card = ui.push_id(theme.key(), |ui| theme_card(ui, theme.name(), colors, selected, width, p)).inner;
                        card.widget_info(|| {
                            egui::WidgetInfo::selected(egui::Role::RadioButton, ui.is_enabled(), selected, theme.full_name())
                        });
                        if card.clicked() && !selected {
                            picked = Some(theme);
                        }
                    }
                });
            }
            if group.is_none() && current == Some(ThemeKind::Auto) {
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                ui.add_space(THEME_GAP);
                action.config_changed |= card(ui, p, |ui| auto_theme_rows(ui, p, config, plugin_themes));
            }
        }
        match picked {
            Some(ThemeRef::Builtin(kind)) => {
                config.theme = kind;
                config.active_plugin_theme = None;
                action.theme_changed = Some(kind);
                action.config_changed = true;
            }
            Some(ThemeRef::Plugin(theme)) => {
                config.active_plugin_theme = Some(theme.id.clone());
                action.plugin_theme_changed = Some(theme.clone());
                action.config_changed = true;
            }
            None => {}
        }
        0.0
    });
    let rest_key = {
        use std::hash::{Hash, Hasher};
        let mut h = crate::ui::widgets::FxHasher::default();
        (
            config.theme as u8,
            config.active_plugin_theme.as_deref(),
            config.titlebar_style as u8,
            config.density as u8,
            config.terminal_theme as u8,
            config.zen_mode,
            config.settings_level as u8,
            config.ui_font_size.to_bits(),
        )
            .hash(&mut h);
        for (id, theme) in plugin_themes {
            (id.as_str(), theme.id.as_str(), theme.name.as_str()).hash(&mut h);
        }
        h.finish()
    };
    let rest_part = crate::pane::Part {
        key: rest_key,
        live: pointing,
        exact_clip: true,
        ..crate::pane::Part::new(crate::pane::Pane::Page, ui.scope_id().with("settings_appearance_rest"))
    };
    crate::pane::row(ui, rest_part, |ui| {
    ui.spacing_mut().item_spacing = Vec2::ZERO;
    section_gap(ui);
    action.config_changed |= ping_row(ui, "settings.density", |ui| {
        section_heading(ui, p, "Density", "Spacing in the sidebar and between messages.");
        preview::density(ui, p, config)
    });
    section_gap(ui);
    ping_row(ui, "settings.terminal_style", |ui| {
        section_heading(
            ui,
            p,
            "Terminal style",
            &format!("{} applies to tabs, split panes and the quick terminal.", config.terminal_theme.label()),
        );
        ui.spacing_mut().item_spacing = Vec2::splat(THEME_GAP);
        let widths = theme_columns(ui.available_width());
        for row in TerminalTheme::ALL.chunks(widths.len()) {
            ui.horizontal(|ui| {
                for (&card_w, &preset) in widths.iter().zip(row) {
                    let selected = config.terminal_theme == preset;
                    if terminal_theme_card(ui, preset, selected, card_w, p).clicked()
                        && !selected
                    {
                        config.terminal_theme = preset;
                        action.config_changed = true;
                    }
                }
            });
        }
        ui.spacing_mut().item_spacing = Vec2::ZERO;
    });
    section_gap(ui);
    section_heading(ui, p, "Calm", "For fewer distractions.");
    card(ui, p, |ui| {
        let title = "Zen Mode";
        let detail = "The E-ink theme in shades of grey, with side panels tucked away. Your theme returns when you leave. With motion enabled, panels and incoming replies fade gently.";
        ping_row(ui, "settings.zen_mode", |ui| {
            setting_row(ui, p, title, detail, |ui| {
                action.config_changed |= toggle_switch(ui, p, &mut config.zen_mode, title);
            });
        });
    });
    #[cfg(not(target_os = "ios"))]
    if config.settings_level >= SettingsLevel::Standard {
        section_gap(ui);
        section_heading(ui, p, "Window", "How the window titlebar and frame are drawn.");
        card(ui, p, |ui| {
            preview::window(ui, p, config.titlebar_style);
            let detail = if p.classic_controls() {
                "Windows 2000, Windows XP, Mac OS 9 and NeXTSTEP always use their classic titlebars."
            } else {
                config.titlebar_style.description()
            };
            let choices = TitlebarStyle::ALL.map(|style| (style, style.label()));
            ping_row(ui, "settings.window_titlebar", |ui| ping_row(ui, "settings.titlebar", |ui| {
                setting_row(ui, p, "Window titlebar", detail, |ui| {
                    if let Some(style) = segmented_control(ui, p, &choices, config.titlebar_style)
                        && style != config.titlebar_style
                    {
                        config.titlebar_style = style;
                        action.config_changed = true;
                    }
                });
            }));
        });
    }
    0.0
    });
}

fn auto_theme<'a>(config: &AppConfig, plugins: &'a [(String, AotPluginTheme)], dark: bool) -> ThemeRef<'a> {
    config.auto_theme(dark, |id| plugins.iter().map(|(_, theme)| theme).find(|theme| theme.id == id))
}

/// The two themes that Auto switches between. Returns whether one was changed.
fn auto_theme_rows(ui: &mut Ui, p: &Palette, config: &mut AppConfig, plugins: &[(String, AotPluginTheme)]) -> bool {
    let mut changed = false;
    for (dark, title, detail) in [
        (false, "Light theme", "Auto uses it while the system is light."),
        (true, "Dark theme", "Auto uses it while the system is dark."),
    ] {
        if dark {
            row_rule(ui, p);
        }
        let shown = auto_theme(config, plugins, dark);
        setting_row(ui, p, title, detail, |ui| {
            let mut picked = None;
            let style = SelectStyle { width: Some(190.0), menu_width: 250.0, inner_scroll: true, ..Default::default() };
            let resp = select(ui, p, ("auto theme", dark), &shown.full_name(), style, |ui| {
                let find = |query: &str| {
                    matching_themes(plugins.iter().map(|(_, theme)| theme), query, |theme| theme.suits(dark))
                };
                picked = theme_menu(ui, p, find, |theme| theme == shown, || [*p; 2]).picked;
            });
            resp.widget_info(|| {
                let name = format!("{title}: {}", shown.full_name());
                egui::WidgetInfo::labeled(egui::Role::ComboBox, ui.is_enabled(), name)
            });
            if let Some(choice) = picked {
                *if dark { &mut config.auto_dark_theme } else { &mut config.auto_light_theme } = choice;
                changed = true;
            }
        });
    }
    changed
}

fn vsync_cap_hint(vsync: bool, max_fps: Option<u32>, refresh_hz: Option<u32>) -> Option<String> {
    if !vsync {
        return None;
    }
    match (max_fps, refresh_hz) {
        (Some(fps), Some(hz)) if fps <= hz => None,
        (None, Some(hz)) | (Some(_), Some(hz)) => Some(format!(
            "VSync limits output to the display refresh rate ({hz} Hz). Turn off VSync to exceed it."
        )),
        (Some(fps), None) if fps <= 60 => None,
        (None, None) | (Some(_), None) => Some(
            "VSync limits output to the display refresh rate. Turn off VSync to exceed it."
                .to_owned(),
        ),
    }
}

pub(super) const FPS_PRESETS: &[(Option<u32>, &str)] = &[
    (None, "Uncapped"),
    (Some(60), "60"),
    (Some(120), "120"),
    (Some(144), "144"),
    (Some(240), "240"),
    (Some(360), "360"),
];

/// How many frames a second are drawn at most: one of the usual rates, or any other by the slider.
fn show_max_fps_rows(ui: &mut Ui, p: &Palette, config: &mut AppConfig) -> bool {
    let before = config.effective_max_fps();
    let mut cap = before;
    setting_row(ui, p, "Max FPS", "Limit the frame rate of animations.", |ui| {
        cap = segmented_control(ui, p, FPS_PRESETS, cap).unwrap_or(cap);
    });
    if let Some(fps) = cap {
        row_rule(ui, p);
        cap = Some(custom_fps_row(ui, p, fps, "From 15 to 1000. Shift-click a button for steps of 10."));
    }
    config.max_fps = if cap == before { config.max_fps } else { cap };
    cap != before
}

pub(super) fn custom_fps_row(ui: &mut Ui, p: &Palette, fps: u32, subtitle: &str) -> u32 {
    let mut value = fps as f32;
    let range = *crate::config::MAX_FPS_RANGE.start() as f32..=*crate::config::MAX_FPS_RANGE.end() as f32;
    let step = if ui.input(|i| i.modifiers.shift) { 10.0 } else { 1.0 };
    slider_row(ui, p, ("Custom limit", subtitle), &mut value, range, 60.0, (step, " FPS"));
    value.round() as u32
}

const THEME_GAP: f32 = 12.0;

/// The widths of the cards beside each other in `width`.
fn theme_columns(width: f32) -> Vec<f32> {
    let cols = if width >= 460.0 { 3 } else { 2 };
    // Whole-point edges align the final card with the column.
    let left = |col: usize| ((width + THEME_GAP) * col as f32 / cols as f32).floor();
    (0..cols).map(|col| left(col + 1) - left(col) - THEME_GAP).collect()
}

/// Cards of `themes` in rows. Returns the one picked instead of `current`.
pub(super) fn theme_grid(
    ui: &mut Ui,
    p: &Palette,
    themes: &[ThemeKind],
    current: Option<ThemeKind>,
) -> Option<ThemeKind> {
    let mut picked = None;
    let widths = theme_columns(ui.available_width());
    ui.spacing_mut().item_spacing = Vec2::splat(THEME_GAP);
    for row in themes.chunks(widths.len()) {
        ui.horizontal(|ui| {
            for (&width, &kind) in widths.iter().zip(row) {
                let selected = current == Some(kind);
                let preview = |ui: &Ui, rect: Rect| kept_previews(ui, rect, kind.name(), &[Palette::for_theme(kind)]);
                if theme_choice(ui, kind.name(), selected, width, p, preview).clicked() && !selected {
                    picked = Some(kind);
                }
            }
        });
    }
    picked
}

/// A miniature of the app in the colours of a theme above its name. A theme that is light or dark
/// has both side by side.
pub(super) fn theme_card(
    ui: &mut Ui,
    name: &str,
    colors: &[Palette],
    selected: bool,
    width: f32,
    p: &Palette,
) -> egui::Response {
    theme_choice(ui, name, selected, width, p, |ui, rect| kept_previews(ui, rect, name, colors))
}

/// Paints the previews of the theme `name`, or shows them again while the place and the colours stay.
fn kept_previews(ui: &Ui, rect: Rect, name: &str, colors: &[Palette]) {
    let paint = || paint_previews(ui, rect, colors);
    // A moving clip can expose geometry culled at tessellation time.
    let pixels = rect.size() * ui.ctx().pixels_per_point();
    if !ui.clip_rect().contains_rect(rect) || pixels.x.fract() != 0.0 || pixels.y.fract() != 0.0 {
        return paint();
    }
    let mut key = crate::ui::widgets::FxHasher::default();
    (rect.left().to_bits(), rect.top().to_bits(), colors).hash(&mut key);
    let part = crate::pane::Part {
        place: rect,
        key: key.finish(),
        live: !ui.is_enabled() || ui.painter().opacity() != 1.0,
        ..crate::pane::Part::new(crate::pane::Pane::Appearance, ui.scope_id().with(("theme preview", name)))
    };
    crate::pane::slot(ui, part, paint);
}

fn paint_previews(ui: &Ui, preview: Rect, colors: &[Palette]) {
    let share = preview.width() / colors.len() as f32;
    for (index, colors) in colors.iter().enumerate() {
        let part = Rect::from_min_size(
            preview.min + Vec2::new(share * index as f32, 0.0),
            Vec2::new(share, preview.height()),
        );
        paint_theme_preview(&ui.painter_at(part), preview, colors);
    }
}

fn theme_choice(
    ui: &mut Ui,
    name: &str,
    selected: bool,
    width: f32,
    p: &Palette,
    paint: impl FnOnce(&Ui, Rect),
) -> egui::Response {
    const PREVIEW_H: f32 = 68.0;
    let label_h = ui_row(34.0);
    let (rect, resp) =
        ui.allocate_exact_size(Vec2::new(width, PREVIEW_H + label_h), Sense::click());
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::RadioButton, ui.is_enabled(), selected, name)
    });
    if resp.gained_focus() {
        resp.scroll_to_me(None);
    }
    // Keep the widget and its tab stop even when the card and focus ring are clipped.
    if !ui.is_rect_visible(rect.expand(6.0)) && !resp.has_focus() {
        return resp;
    }
    let radius = CornerRadius::same(8);
    ui.painter().rect_filled(rect, radius, if selected { p.surface2 } else { p.surface1 });
    paint_hover(ui, p, resp.id, rect, radius, resp.hovered());

    paint_focus_ring(ui, p, rect.expand(2.0), &resp);
    let preview = Rect::from_min_size(rect.min, Vec2::new(width, PREVIEW_H));
    if ui.is_rect_visible(preview) {
        paint(ui, preview);
    }
    ui.painter().hline(
        rect.x_range().shrink(1.0),
        preview.bottom() - 0.5,
        Stroke::new(1.0, p.border),
    );
    let stroke = if selected {
        Stroke::new(2.0, p.accent_bright)
    } else if resp.hovered() || resp.has_focus() {
        Stroke::new(1.0, p.hover_border())
    } else {
        Stroke::new(1.0, p.border)
    };
    ui.painter()
        .rect_stroke(rect, radius, stroke, StrokeKind::Inside);

    let cy = preview.bottom() + label_h * 0.5;
    let label_max_w = (rect.width() - if selected { 38.0 } else { 22.0 }).max(1.0);
    let color = if selected { p.foreground } else { p.foreground_muted };
    let label = truncated_galley(ui.painter(), name, ui_font(Weight::Medium, 13.0), color, label_max_w);
    let is_cut = label.elided;
    let label_top = row_galley_top(ui.painter(), cy, &label);
    ui.painter().galley(Pos2::new(rect.left() + 11.0, label_top), label, color);
    if selected {
        paint_icon(
            ui,
            Icon::Check,
            Pos2::new(rect.right() - 17.0, cy),
            14.0,
            p.accent_text(),
        );
    }
    if is_cut { tooltip(resp, p, name, None) } else { resp }
}

/// A miniature terminal canvas and ANSI color-swatch card for selecting a terminal color scheme.
fn terminal_theme_card(
    ui: &mut Ui,
    preset: TerminalTheme,
    selected: bool,
    width: f32,
    p: &Palette,
) -> egui::Response {
    const PREVIEW_H: f32 = 68.0;
    let label_h = ui_row(34.0);
    let (rect, resp) =
        ui.allocate_exact_size(Vec2::new(width, PREVIEW_H + label_h), Sense::click());
    let radius = CornerRadius::same(8);
    let hot = resp.hovered() || resp.has_focus();
    ui.painter().rect_filled(
        rect,
        radius,
        if selected { p.surface2 } else { p.surface1 },
    );
    paint_hover(ui, p, resp.id, rect, radius, resp.hovered());

    let preview = Rect::from_min_size(rect.min, Vec2::new(width, PREVIEW_H));
    if ui.is_rect_visible(preview) {
        paint_terminal_theme_preview(&ui.painter_at(preview), preview, &TerminalPalette::resolve(preset, p));
    }
    ui.painter().hline(
        rect.x_range().shrink(1.0),
        preview.bottom() - 0.5,
        Stroke::new(1.0, p.border),
    );

    let stroke = if selected {
        Stroke::new(2.0, p.accent_bright)
    } else if hot {
        Stroke::new(1.5, p.hover_border())
    } else {
        Stroke::new(1.0, p.border)
    };
    ui.painter()
        .rect_stroke(rect, radius, stroke, StrokeKind::Inside);
    if resp.has_focus() {
        if p.win2k {
            win2k::paint_focus(ui.painter(), rect.shrink(2.0), Color32::BLACK);
        } else if selected {
            ui.painter().rect_stroke(
                rect.expand(1.5),
                CornerRadius::same(9),
                Stroke::new(1.0, p.border_focus),
                StrokeKind::Outside,
            );
        }
    }

    let cy = preview.bottom() + label_h * 0.5;
    let label_max_w = (rect.width() - if selected { 38.0 } else { 22.0 }).max(1.0);
    paint_truncated_text(
        ui.painter(),
        rect.left() + 11.0,
        cy,
        label_max_w,
        preset.label(),
        ui_font(Weight::Medium, 13.0),
        if selected { p.foreground } else { p.foreground_muted },
    );
    if selected {
        paint_icon(
            ui,
            Icon::Check,
            Pos2::new(rect.right() - 17.0, cy),
            14.0,
            p.accent_text(),
        );
    }
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::RadioButton, ui.is_enabled(), selected, preset.label())
    });
    tooltip(resp, p, preset.description(), None)
}

fn paint_terminal_theme_preview(painter: &egui::Painter, rect: Rect, term: &TerminalPalette) {
    let top = CornerRadius {
        nw: 8,
        ne: 8,
        sw: 0,
        se: 0,
    };
    painter.rect_filled(rect, top, term.background);

    let pad_x = 11.0;
    let inner_w = (rect.width() - pad_x * 2.0).max(12.0);
    let left = rect.left() + pad_x;

    // Row 1: prompt accent + command bar + block cursor.
    let y1 = rect.top() + 12.0;
    let prompt_w = (inner_w * 0.18).min(22.0);
    let cmd_w = (inner_w * 0.44).min(64.0);
    painter.rect_filled(
        Rect::from_min_size(Pos2::new(left, y1), Vec2::new(prompt_w, 4.0)),
        CornerRadius::same(2),
        term.ansi[2],
    );
    let cmd_x = left + prompt_w + 5.0;
    painter.rect_filled(
        Rect::from_min_size(Pos2::new(cmd_x, y1), Vec2::new(cmd_w, 4.0)),
        CornerRadius::same(2),
        term.foreground,
    );
    painter.rect_filled(
        Rect::from_min_size(Pos2::new(cmd_x + cmd_w + 4.0, y1 - 2.0), Vec2::new(5.0, 8.0)),
        CornerRadius::same(1),
        term.cursor,
    );

    // Row 2: selected output highlight + primary text + blue accent output.
    let y2 = rect.top() + 26.0;
    let sel_w = (inner_w * 0.50).min(76.0);
    let sel_bg = term.background.blend(term.selection);
    painter.rect_filled(
        Rect::from_min_size(Pos2::new(left - 2.0, y2 - 2.0), Vec2::new(sel_w + 4.0, 8.0)),
        CornerRadius::same(2),
        sel_bg,
    );
    painter.rect_filled(
        Rect::from_min_size(Pos2::new(left, y2), Vec2::new(sel_w * 0.65, 4.0)),
        CornerRadius::same(2),
        term.foreground,
    );
    let accent_x = left + sel_w + 6.0;
    let accent_w = (rect.right() - pad_x - accent_x).max(0.0);
    if accent_w >= 8.0 {
        painter.rect_filled(
            Rect::from_min_size(Pos2::new(accent_x, y2), Vec2::new(accent_w, 4.0)),
            CornerRadius::same(2),
            term.ansi[4],
        );
    }

    // Row 3: ANSI color-swatch strip (red, green, yellow, blue, magenta, cyan, muted, bright white).
    let swatches = [
        term.ansi[1],
        term.ansi[2],
        term.ansi[3],
        term.ansi[4],
        term.ansi[5],
        term.ansi[6],
        term.ansi[8],
        term.ansi[15],
    ];
    let gap = 4.0;
    let count = swatches.len() as f32;
    let sw = ((inner_w - gap * (count - 1.0)) / count).max(4.0);
    let y3 = rect.bottom() - 16.0;
    for (i, color) in swatches.into_iter().enumerate() {
        let x = left + i as f32 * (sw + gap);
        let swatch_rect = Rect::from_min_size(Pos2::new(x, y3), Vec2::new(sw, 7.0));
        painter.rect_filled(swatch_rect, CornerRadius::same(2), color);
    }
}

/// A miniature of the window of the Windows 2000 theme.
fn paint_win2k_preview(painter: &egui::Painter, rect: Rect) {
    let part = |x: f32, y: f32, w: f32, h: f32| {
        Rect::from_min_size(rect.min + Vec2::new(x, y), Vec2::new(w, h))
    };
    painter.rect_filled(rect, 0.0, win2k::DESKTOP);
    let (w, h) = (rect.width() - 16.0, rect.height() - 8.0);
    let window = part(8.0, 8.0, w, h);
    win2k::paint_bevel(painter, window, win2k::FACE, Edge::Window);
    let caption = part(11.0, 11.0, w - 6.0, 9.0);
    win2k::paint_caption(painter, caption, win2k::CAPTION);
    for i in 0..3 {
        let button = part(w - 3.0 - 8.0 * i as f32, 12.0, 7.0, 7.0);
        win2k::paint_bevel(painter, button, win2k::FACE, Edge::RaisedThin);
    }
    let list_w = ((w - 6.0) * 0.3).round();
    let list = part(11.0, 22.0, list_w, h - 14.0);
    win2k::paint_bevel(painter, list, win2k::WINDOW, Edge::Sunken);
    let page = part(13.0 + list_w, 22.0, w - list_w - 8.0, h - 26.0);
    win2k::paint_bevel(painter, page, win2k::WINDOW, Edge::Sunken);
    painter.rect_filled(part(13.0, 32.0, list_w - 4.0, 8.0), 0.0, win2k::SELECTION);
    for (i, share) in [0.7_f32, 0.9, 0.6, 0.8].into_iter().enumerate() {
        let color = if i == 1 { Color32::WHITE } else { win2k::SHADOW };
        let width = ((list_w - 12.0) * share).round();
        painter.rect_filled(part(17.0, 27.0 + 8.0 * i as f32, width, 2.0), 0.0, color);
    }
    for (i, share) in [0.8_f32, 0.55, 0.7].into_iter().enumerate() {
        let width = ((page.width() - 14.0) * share).round();
        let line = part(20.0 + list_w, 28.0 + 6.0 * i as f32, width, 2.0);
        painter.rect_filled(line, 0.0, win2k::DK_SHADOW);
    }
    let button = part(w - 19.0, h - 2.0, 24.0, 8.0);
    win2k::paint_bevel(painter, button, win2k::FACE, Edge::RaisedThin);
}

fn paint_theme_preview(painter: &egui::Painter, rect: Rect, t: &Palette) {
    if t.win2k {
        return paint_win2k_preview(painter, rect);
    }
    if t.macos9 {
        return crate::macos9::preview(painter, rect);
    }
    if t.nextstep {
        return crate::nextstep::preview(painter, rect);
    }
    if t.winxp {
        return crate::winxp::paint_preview(painter, rect);
    }
    let top = CornerRadius {
        nw: 8,
        ne: 8,
        sw: 0,
        se: 0,
    };
    let sidebar = Rect::from_min_size(rect.min, Vec2::new((rect.width() * 0.3).round(), rect.height()));
    if let Some(g) = t.glass {
        crate::ui::glass::paint_preview_aurora(painter, rect, top, g);
        let card = Rect::from_min_max(Pos2::new(sidebar.right(), rect.top()), rect.max);
        painter.rect_filled(
            card,
            CornerRadius { ne: 8, nw: 0, sw: 0, se: 0 },
            Color32::from_rgba_unmultiplied(t.surface0.r(), t.surface0.g(), t.surface0.b(), g.card_alpha),
        );
    } else {
        painter.rect_filled(rect, top, t.surface0);
        painter.rect_filled(sidebar, CornerRadius { ne: 0, ..top }, t.surface_sidebar);
    }
    painter.vline(sidebar.right(), rect.y_range(), Stroke::new(1.0, t.border));
    let bar = |x: f32, y: f32, w: f32, color: Color32| {
        let r = Rect::from_min_size(Pos2::new(x, y), Vec2::new(w, 4.0));
        painter.rect_filled(r, CornerRadius::same(2), color);
    };
    let sx = rect.left() + 10.0;
    let row_w = sidebar.width() - 20.0;
    let sel_rect = Rect::from_min_size(
        Pos2::new(sx - 4.0, rect.top() + 21.0),
        Vec2::new(row_w + 8.0, 10.0),
    );
    if let Some(g) = t.glass {
        let pill_r = if g.kind == crate::theme::GlassKind::LiquidGlass {
            5.0
        } else {
            3.0
        };
        painter.add(crate::ui::glass::glass_pill_shape(sel_rect, pill_r, t.surface_sidebar_selected, g));
    } else {
        painter.rect_filled(sel_rect, CornerRadius::same(3), t.surface_sidebar_selected);
    }
    for (i, frac) in [0.7, 1.0, 0.8, 0.6].into_iter().enumerate() {
        let color = if i == 1 {
            t.foreground_muted
        } else {
            t.surface3
        };
        bar(sx, rect.top() + 12.0 + i as f32 * 12.0, row_w * frac, color);
    }
    let left = sidebar.right() + 12.0;
    let width = rect.right() - 12.0 - left;
    let bubble = Rect::from_min_size(
        Pos2::new(left + width * 0.5, rect.top() + 10.0),
        Vec2::new(width * 0.5, 10.0),
    );
    painter.rect_filled(bubble, CornerRadius::same(4), t.surface3);
    bar(left, rect.top() + 27.0, width * 0.8, t.foreground);
    bar(left, rect.top() + 35.0, width * 0.55, t.foreground_muted);
    let composer = Rect::from_min_size(
        Pos2::new(left, rect.bottom() - 21.0),
        Vec2::new(width, 13.0),
    );
    painter.rect(
        composer,
        CornerRadius::same(5),
        t.surface1,
        Stroke::new(1.0, t.border_accent),
        StrokeKind::Inside,
    );
    let orb = Pos2::new(composer.right() - 7.0, composer.center().y);
    if let Some(g) = t.glass {
        crate::ui::glass::paint_glass_orb(painter, orb, 3.8, t.accent, g, 0.7);
        crate::ui::glass::paint_glass_overlay_chrome(painter, rect, 8.0, g, 0.85);
    } else {
        painter.circle_filled(orb, 3.5, t.accent);
    }
}

fn show_typography_section(
    ui: &mut Ui,
    config: &mut AppConfig,
    p: &Palette,
    action: &mut SettingsAction,
) {
    group_heading(ui, p, Icon::Type, "Text size", "Select a sample to focus its size slider.");
    preview::specimens(ui, p, config);
    ui.add_space(12.0);
    let mut changed = false;
    card(ui, p, |ui| {
        changed |= ping_row(ui, "settings.ui_font_size", |ui| {
            font_size_row(
                ui,
                p,
                "Interface",
                "Sidebar, tabs, buttons and menus.",
                &mut config.ui_font_size,
                UI_FONT_RANGE,
                DEFAULT_UI_FONT_SIZE,
            )
        });
        row_rule(ui, p);
        changed |= ping_row(ui, "settings.content_font_size", |ui| {
            font_size_row(
                ui,
                p,
                "Conversation",
                "Your messages and the replies.",
                &mut config.content_font_size,
                CONTENT_FONT_RANGE,
                DEFAULT_CONTENT_FONT_SIZE,
            )
        });
        row_rule(ui, p);
        changed |= ping_row(ui, "settings.code_font_size", |ui| {
            font_size_row(
                ui,
                p,
                "Code",
                "Code blocks, inline code and diffs.",
                &mut config.code_font_size,
                CODE_FONT_RANGE,
                DEFAULT_CODE_FONT_SIZE,
            )
        });
        row_rule(ui, p);
        changed |= ping_row(ui, "settings.terminal_font_size", |ui| {
            font_size_row(
                ui,
                p,
                "Terminal",
                "Terminals, including the quick terminal.",
                &mut config.terminal_font_size,
                CODE_FONT_RANGE,
                DEFAULT_TERMINAL_FONT_SIZE,
            )
        });
    });

    if config.settings_level < SettingsLevel::Standard {
        action.config_changed |= changed;
        return;
    }
    section_gap(ui);
    section_heading(ui, p, "Code font", "Draws code and terminals.");
    card(ui, p, |ui| {
        let about = mono_font_note(ui.ctx(), &config.mono_font);
        ping_row(ui, "settings.mono_font", |ui| ping_row(ui, "settings.terminal_font", |ui| {
            setting_row(ui, p, "Font", about, |ui| changed |= mono_font_select(ui, p, &mut config.mono_font));
        }));
        row_rule(ui, p);
        ui.add_space(4.0);
        for (bold, italic, sample) in [
            (false, false, "0O 1lI| 5S 8B {}[]() <= != => -> &*@#"),
            (true, false, "fn main() { retry(3); }"),
            (false, true, "// Waits for the queue to drain."),
        ] {
            let font = mono_font::face(config.terminal_font_size, bold, italic);
            let slanted = italic && !mono_font::has_italic(ui.ctx());
            let text = RichText::new(sample).font(font).color(p.foreground);
            ui.label(if slanted { text.italics() } else { text });
        }
        ui.add_space(4.0);
    });

    section_gap(ui);
    section_heading(ui, p, "Reading width", "Set the conversation width and the maximum width of your messages.");
    preview::conversation(ui, p, config);
    ui.add_space(12.0);
    card(ui, p, |ui| {
        ping_row(ui, "settings.content_width", |ui| {
            setting_row(ui, p, "Conversation width", config.content_width.detail(), |ui| {
                let choices = ContentWidthPreset::ALL.map(|c| (c, c.label()));
                if let Some(next) = segmented_control(ui, p, &choices, config.content_width) {
                    config.content_width = next;
                    changed = true;
                }
            });
        });
        row_rule(ui, p);
        let mut percent = f32::from(config.user_bubble_percent);
        let range = f32::from(*USER_BUBBLE_RANGE.start())..=f32::from(*USER_BUBBLE_RANGE.end());
        let text = ("Your messages", "Percentage of the conversation width.");
        let default = f32::from(DEFAULT_USER_BUBBLE_PERCENT);
        if slider_row(ui, p, text, &mut percent, range, default, (5.0, "%")) {
            config.user_bubble_percent = percent.round() as u8;
            changed = true;
        }
    });
    changed |= split_view(ui, p, config);
    action.config_changed |= changed;
}

fn split_view(ui: &mut Ui, p: &Palette, config: &mut AppConfig) -> bool {
    section_gap(ui);
    section_heading(ui, p, "Split view", "Set how conversations, terminals and pages share the window.");
    card(ui, p, |ui| {
        ping_row(ui, "settings.split_pane_gap", |ui| {
            let mut gap = f32::from(config.split_pane_gap);
            let range = 0.0..=f32::from(MAX_SPLIT_PANE_GAP);
            let text = ("Split pane gap", "Space between split panes.");
            let changed = slider_row(ui, p, text, &mut gap, range, f32::from(DEFAULT_SPLIT_PANE_GAP), (1.0, " px"));
            if changed {
                config.split_pane_gap = gap as u8;
            }
            changed
        })
    })
}

fn mono_font_note(ctx: &egui::Context, name: &str) -> &'static str {
    // Asked first, so that the names are there once the menu opens.
    match mono_font::installed_names(ctx) {
        _ if name == mono_font::INCLUDED => "Comes with the app.",
        None => "Looking for installed fonts.",
        Some(names) if names.clone().any(|installed| installed == name) => "Installed on this computer.",
        Some(_) => "Not installed on this computer, so JetBrains Mono replaces it.",
    }
}

/// Offers the font that comes with the app, then the installed ones.
fn mono_font_select(ui: &mut Ui, p: &Palette, name: &mut String) -> bool {
    let mut picked = None;
    let style = SelectStyle { width: Some(ui_row(220.0).min(ui.available_width())), menu_width: ui_row(260.0), ..Default::default() };
    select(ui, p, "mono_font", name, style, |ui| {
        let installed = mono_font::installed_names(ui.ctx());
        let is_searching = installed.is_none();
        for font in std::iter::once(mono_font::INCLUDED).chain(installed.into_iter().flatten()) {
            let row = MenuRow { label: font, selected: font == name, ..Default::default() };
            if menu_row(ui, p, row).clicked() {
                picked = Some(font);
            }
        }
        if is_searching {
            menu_note(ui, p, "Looking for installed fonts");
        }
    });
    let Some(font) = picked.filter(|font| *font != name) else { return false };
    font.clone_into(name);
    true
}

fn font_size_row(
    ui: &mut Ui,
    p: &Palette,
    title: &str,
    subtitle: &str,
    value: &mut f32,
    range: RangeInclusive<f32>,
    default: f32,
) -> bool {
    slider_row(ui, p, (title, subtitle), value, range, default, (0.5, " px"))
}

/// A setting with a slider, buttons for one step and a reset.
pub(super) fn slider_row(
    ui: &mut Ui,
    p: &Palette,
    (title, subtitle): (&str, &str),
    value: &mut f32,
    range: RangeInclusive<f32>,
    default: f32,
    (step, unit): (f32, &str),
) -> bool {
    let before = *value;
    setting_row(ui, p, title, subtitle, |ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        // The row runs right to left. The reset slot stays reserved so the slider never shifts.
        let is_default = (*value - default).abs() < f32::EPSILON;
        ui.add_enabled_ui(!is_default, |ui| {
            let tip = format!("Reset to {default}{unit}");
            let reset = IconButton::new(Icon::Undo2, &tip).small();
            if reset.show(ui, p).clicked() {
                *value = default;
            }
        });
        if IconButton::new(Icon::Plus, "Larger")
            .small()
            .show(ui, p)
            .clicked()
        {
            *value += step;
        }
        let font = ui_font(Weight::Medium, 12.0);
        let longest = ui.painter().layout_no_wrap(format!("{}{unit}", range.end()), font.clone(), p.foreground);
        let width = ui_row(48.0).max(longest.size().x.ceil() + 4.0);
        let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 24.0), Sense::hover());
        let text = format!("{}{unit}", *value);
        ui.painter().text(rect.center(), Align2::CENTER_CENTER, text, font, p.foreground);
        if IconButton::new(Icon::Minus, "Smaller")
            .small()
            .show(ui, p)
            .clicked()
        {
            *value -= step;
        }
        ui.add_space(8.0);
        slider(ui, p, value, range.clone(), step, title);
        *value = value.clamp(*range.start(), *range.end());
    });
    (*value - before).abs() > f32::EPSILON
}

/// Thin stepped slider filled to current value.
pub(super) fn slider(
    ui: &mut Ui,
    p: &Palette,
    value: &mut f32,
    range: RangeInclusive<f32>,
    step: f32,
    label: &str,
) -> egui::Response {
    const KNOB: f32 = 7.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width().clamp(36.0, 128.0), 20.0), Sense::click_and_drag());
    preview::focus_specimen(ui, label, &resp);
    let track = rect.left() + KNOB..=rect.right() - KNOB;
    if let Some(pos) = resp.interact_pointer_pos() {
        let raw = egui::remap_clamp(pos.x, track.clone(), range.clone());
        *value = (raw / step).round() * step;
    } else if resp.has_focus() {
        let delta = ui.input(|i| {
            let dec = i.key_pressed(egui::Key::ArrowLeft) || i.key_pressed(egui::Key::ArrowDown);
            let inc = i.key_pressed(egui::Key::ArrowRight) || i.key_pressed(egui::Key::ArrowUp);
            match (dec, inc) {
                (true, false) => -step,
                (false, true) => step,
                _ => 0.0,
            }
        });
        if delta != 0.0 {
            *value = ((*value + delta) / step).round() * step;
        }
    }
    *value = value.clamp(*range.start(), *range.end());
    resp.widget_info(|| egui::WidgetInfo::slider(ui.is_enabled(), f64::from(*value), label));
    let x = egui::remap_clamp(*value, range, track);
    if p.win2k {
        let cy = rect.center().y;
        let groove = Rect::from_x_y_ranges(rect.x_range(), cy - 2.0..=cy + 2.0).round();
        win2k::paint_bevel(ui.painter(), groove, win2k::WINDOW, Edge::Sunken);
        let thumb = Rect::from_center_size(Pos2::new(x, cy), Vec2::new(11.0, 20.0));
        let thumb = Rect::from_min_size(thumb.min.round(), thumb.size());
        win2k::paint_bevel(ui.painter(), thumb, win2k::FACE, Edge::Raised);
        if resp.has_focus() {
            win2k::paint_focus(ui.painter(), rect, Color32::BLACK);
        }
        return resp;
    }
    if p.macos9 {
        crate::macos9::slider(ui.painter(), rect, x, &resp);
        return resp;
    }
    if p.nextstep {
        crate::nextstep::slider(ui.painter(), rect, x, &resp);
        return resp;
    }
    let rail = |from: f32, to: f32| {
        Rect::from_x_y_ranges(from..=to, rect.center().y - 2.0..=rect.center().y + 2.0)
    };
    ui.painter().rect_filled(
        rail(rect.left(), rect.right()),
        CornerRadius::same(2),
        if p.dark { p.surface3 } else { p.surface4 },
    );
    ui.painter()
        .rect_filled(rail(rect.left(), x), CornerRadius::same(2), p.accent);
    let center = Pos2::new(x, rect.center().y);
    if resp.has_focus() {
        ui.painter().circle_stroke(
            center,
            KNOB + 2.5,
            Stroke::new(1.5, p.accent_bright),
        );
    }
    ui.painter().circle(
        center,
        KNOB,
        Color32::WHITE,
        Stroke::new(
            1.0,
            if resp.hovered() || resp.dragged() || resp.has_focus() {
                p.accent_bright
            } else {
                Color32::from_black_alpha(60)
            },
        ),
    );
    resp
}

fn microphone_check(ui: &mut Ui, p: &Palette, device: Option<&str>) {
    type Test = std::sync::Arc<crate::dictation::MicrophoneTest>;
    let id = ui.make_persistent_id(("microphone_test", device));
    let test = ui.data(|d| d.get_temp::<Test>(id));
    let (hint, tone) = match test.as_ref().map(|t| t.result()) {
        None => ("Test input for 3 seconds. Audio stays on this computer.", Tone::Neutral),
        Some(None) => ("Listening locally. Speak into the microphone.", Tone::Info),
        Some(Some(Ok(peak))) if *peak > 0.0 => ("Sound detected.", Tone::Success),
        Some(Some(Ok(_))) => ("Only silence detected. Check the input level.", Tone::Warning),
        Some(Some(Err(reason))) => (reason.as_str(), Tone::Danger),
    };
    let busy = test.as_ref().is_some_and(|t| t.result().is_none());
    setting_row_with(ui, p, ("Microphone", hint, tone.color(p)), |ui| {
        let button = TextButton::new(ButtonKind::Secondary, "Test input").icon(Icon::MicVocal);
        if ui.add_enabled_ui(!busy, |ui| button.show(ui, p)).inner.clicked() {
            let test = crate::dictation::test_microphone(ui.ctx().clone(), device.map(str::to_owned));
            ui.data_mut(|d| d.insert_temp(id, test));
            ui.ctx().request_repaint();
        }
    });
    if busy && let Some(test) = test {
        let level = test.level();
        ui.add(egui::ProgressBar::new(level).fill(p.accent_bright)
            .text(format!("Input level {:.0}%", level * 100.0)));
    }
}

/// The title of the part of the Voice page that needs no daemon. The search looks for it.
const VOICE_INPUT: &str = "Microphone and keys";

fn show_voice_shortcuts_section(
    ui: &mut Ui,
    config: &mut AppConfig,
    p: &Palette,
    action: &mut SettingsAction,
) {
    let min_ms = *SPACE_HOLD_DICTATION_DELAY_MS_RANGE.start();
    let max_ms = *SPACE_HOLD_DICTATION_DELAY_MS_RANGE.end();
    let step_ms = SPACE_HOLD_DICTATION_DELAY_STEP_MS;
    let default_ms = DEFAULT_SPACE_HOLD_DICTATION_DELAY_MS;
    let before = config.space_hold_dictation_delay_ms;
    let mut delay_ms = before.clamp(min_ms, max_ms);

    group_heading(
        ui,
        p,
        Icon::MicVocal,
        VOICE_INPUT,
        "The microphone you speak into and the keys that start dictation.",
    );
    card(ui, p, |ui| {
        #[cfg(target_os = "linux")]
        {
            setting_row(ui, p, "Dictation input", "Used the next time the microphone opens.", |ui| {
                action.config_changed |= super::mic_picker::show(ui, p, &mut config.dictation_input_device);
            });
            row_rule(ui, p);
        }
        microphone_check(ui, p, config.dictation_input_device.as_deref());
        row_rule(ui, p);
        let shortcut = config.keybindings.display_for(ShortcutAction::ToggleDictation);
        setting_row(ui, p, "Dictation shortcut", "Starts and stops dictation.", |ui| match &*shortcut {
            "" => {
                ui.label(muted(p, "Not set"));
            }
            keys => crate::ui::widgets::key_cap(ui, p, keys),
        });
        row_rule(ui, p);
        setting_row(
            ui,
            p,
            "Hold Space to dictate",
            "How long to hold Space in an empty message box before dictation starts.",
            |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                // The row runs right to left. The reset slot stays reserved so the slider never shifts.
                let fmt_delay = |ms: u32| -> String {
                    if ms < 1000 {
                        format!("{ms} ms")
                    } else if ms % 100 == 0 {
                        format!("{:.1} s", f64::from(ms) / 1000.0)
                    } else {
                        format!("{:.2} s", f64::from(ms) / 1000.0)
                    }
                };
                ui.add_enabled_ui(delay_ms != default_ms, |ui| {
                    let tip = format!("Reset to {}", fmt_delay(default_ms));
                    if IconButton::new(Icon::Undo2, &tip)
                        .small()
                        .show(ui, p)
                        .clicked()
                    {
                        delay_ms = default_ms;
                    }
                });
                ui.add_enabled_ui(delay_ms < max_ms, |ui| {
                    if IconButton::new(Icon::Plus, "Longer")
                        .small()
                        .show(ui, p)
                        .clicked()
                    {
                        delay_ms = delay_ms.saturating_add(step_ms).min(max_ms);
                    }
                });
                let (rect, _) =
                    ui.allocate_exact_size(Vec2::new(ui_row(52.0), 24.0), Sense::hover());
                ui.painter().text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    fmt_delay(delay_ms),
                    ui_font(Weight::Medium, 12.0),
                    p.foreground,
                );
                ui.add_enabled_ui(delay_ms > min_ms, |ui| {
                    if IconButton::new(Icon::Minus, "Shorter")
                        .small()
                        .show(ui, p)
                        .clicked()
                    {
                        delay_ms = delay_ms.saturating_sub(step_ms).max(min_ms);
                    }
                });
                ui.add_space(8.0);
                let before_secs = delay_ms as f32 / 1000.0;
                let mut secs = before_secs;
                slider(
                    ui,
                    p,
                    &mut secs,
                    (min_ms as f32 / 1000.0)..=(max_ms as f32 / 1000.0),
                    step_ms as f32 / 1000.0,
                    "Hold Space to dictate",
                );
                if (secs - before_secs).abs() > 1e-4 {
                    let steps = (secs * 1000.0 / step_ms as f32).round().max(0.0) as u32;
                    delay_ms = steps.saturating_mul(step_ms).clamp(min_ms, max_ms);
                }
            },
        );
    });

    if delay_ms != before {
        config.space_hold_dictation_delay_ms = delay_ms;
        action.config_changed = true;
    }
}

fn show_chat_section(
    ui: &mut Ui,
    config: &mut AppConfig,
    p: &Palette,
    action: &mut SettingsAction,
) {
    let mut changed = false;
    section_heading(ui, p, "Composer", "How you write and send messages.");
    preview::conversation(ui, p, config);
    ui.add_space(12.0);
    card(ui, p, |ui| {
        ping_row(ui, "settings.send_shortcut", |ui| {
            setting_row(ui, p, "Send with", config.send_shortcut.description(), |ui| {
                let choices = SendShortcut::ALL.map(|c| (c, c.label()));
                if let Some(next) = segmented_control(ui, p, &choices, config.send_shortcut) {
                    config.send_shortcut = next;
                    changed = true;
                }
            });
        });
        #[cfg(not(target_arch = "wasm32"))]
        {
            row_rule(ui, p);
            let title = "Spellcheck";
            let detail = "Underline misspelled English words. Right-click a word for suggestions.";
            ping_row(ui, "settings.spellcheck", |ui| {
                setting_row(ui, p, title, detail, |ui| {
                    changed |= toggle_switch(ui, p, &mut config.spellcheck, title);
                });
            });
        }
        if config.settings_level < SettingsLevel::Standard {
            return;
        }
        row_rule(ui, p);
        let detail = config.send_behavior.description(config.send_shortcut);
        setting_row(ui, p, "While an agent is running", detail, |ui| {
            let choices = SendBehavior::ALL.map(|c| (c, c.label()));
            if let Some(next) = segmented_control(ui, p, &choices, config.send_behavior) {
                config.send_behavior = next;
                changed = true;
            }
        });
    });

    section_gap(ui);
    section_heading(ui, p, "Links", "Choose where web links open when you click them.");
    let focus_links = take_focus_links_setting(ui.ctx());
    card(ui, p, |ui| {
        setting_row(
            ui,
            p,
            "Open links in",
            config.link_open_target.description(),
            |ui| {
                let choices = LinkOpenTarget::ALL.map(|c| (c, c.label()));
                if let Some(next) = segmented_control_focus(
                    ui,
                    p,
                    &choices,
                    config.link_open_target,
                    focus_links,
                ) {
                    config.link_open_target = next;
                    changed = true;
                }
            },
        );
    });

    if config.settings_level < SettingsLevel::Standard {
        action.config_changed |= changed;
        return;
    }
    section_gap(ui);
    section_heading(ui, p, "Conversation", "Choose what appears alongside messages and tool calls.");
    card(ui, p, |ui| {
        setting_row(
            ui,
            p,
            "Tool calls",
            config.chat_display.hint(config.timeline_tasks.use_agent_steps()),
            |ui| {
                let choices = ChatDisplay::ALL.map(|c| (c, c.label()));
                if let Some(next) = segmented_control(ui, p, &choices, config.chat_display) {
                    config.chat_display = next;
                    changed = true;
                }
            },
        );
        row_rule(ui, p);
        setting_row(
            ui,
            p,
            "Expand reasoning",
            "Open thinking blocks as they stream.",
            |ui| {
                changed |= toggle_switch(
                    ui,
                    p,
                    &mut config.auto_expand_reasoning,
                    "Expand reasoning",
                );
            },
        );
        row_rule(ui, p);
        let title = "Overview card";
        let detail = "Show changes, context, tasks and subagents beside the chat. In a narrow view it opens from the bar above.";
        setting_row(ui, p, title, detail, |ui| {
            changed |= toggle_switch(ui, p, &mut config.show_overview, title);
        });
    });
    action.config_changed |= changed;
}

#[derive(Clone)]
struct BudgetDraft {
    saved: crate::budgets::BudgetSettings,
    tokens: String,
    usd: String,
    stop_running: bool,
}

impl BudgetDraft {
    fn new(saved: crate::budgets::BudgetSettings) -> Self {
        Self {
            saved,
            tokens: (saved.tokens > 0).then(|| saved.tokens.to_string()).unwrap_or_default(),
            usd: (saved.usd > 0.0).then(|| saved.usd.to_string()).unwrap_or_default(),
            stop_running: saved.stop_running,
        }
    }

    fn settings(&self) -> Option<crate::budgets::BudgetSettings> {
        let tokens = self.tokens.trim();
        let usd = self.usd.trim();
        let tokens = if tokens.is_empty() { 0 } else { tokens.parse().ok()? };
        let usd = if usd.is_empty() { 0.0 } else { usd.parse::<f64>().ok()? };
        (usd.is_finite() && usd >= 0.0).then_some(crate::budgets::BudgetSettings {
            tokens,
            usd,
            stop_running: self.stop_running,
        })
    }
}

fn show_skills_section(
    ui: &mut Ui,
    p: &Palette,
    connection: ConnectionTone,
    hexu_skills_host: Option<&str>,
    action: &mut SettingsAction,
) {
    group_heading(ui, p, Icon::Blocks, "Skills", "Choose where to install agent instructions.");
    skills::show(ui, p);
    ui.add_space(12.0);

    let (destination, status_color) = match connection {
        ConnectionTone::Offline => ("Daemon offline", p.foreground_muted),
        ConnectionTone::Connecting => ("Connecting to daemon", p.dot_warning),
        ConnectionTone::Connected => match hexu_skills_host {
            Some(host) => (host, p.dot_success),
            None => ("Skill management unavailable", p.dot_warning),
        },
    };
    let mut hexu_card = |ui: &mut Ui| {
        card(ui, p, |ui| {
            skill_card_heading(ui, p, "Built-in skills", Icon::Server, p.foreground_muted);
            ui.label(muted(
                p,
                "Help, plugins, orchestration, and workspace boards for agents on the daemon.",
            ));
            skill_card_footer(ui, p, destination, status_color);
            ui.add_enabled_ui(hexu_skills_host.is_some(), |ui| {
                action.install_hexu_skills |=
                    TextButton::new(ButtonKind::Secondary, "Install built-in skills")
                        .show(ui, p)
                        .clicked();
            });
        });
    };

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        let mut hexu_ui_card = |ui: &mut Ui| {
            card(ui, p, |ui| {
                skill_card_heading(ui, p, "hexu skills", Icon::Monitor, p.accent_bright);
                ui.label(muted(
                    p,
                    "Let agents group open tabs, write plugins for hexu, and tidy names and project icons.",
                ));
                skill_card_footer(ui, p, "This computer", p.dot_success);
                // The update above is the main action while there is one.
                let kind = if skills::can_update(ui.ctx()) { ButtonKind::Secondary } else { ButtonKind::Primary };
                action.install_hexu_ui_skills |=
                    TextButton::new(kind, "Install hexu skills")
                        .show(ui, p)
                        .clicked();
            });
        };
        if ui.available_width() >= ui_row(530.0) {
            ui.spacing_mut().item_spacing.x = 12.0;
            ui.columns(2, |columns| {
                // The layout of a column stretches its texts.
                columns[0].with_layout(egui::Layout::top_down(Align::Min), &mut hexu_ui_card);
                columns[1].with_layout(egui::Layout::top_down(Align::Min), &mut hexu_card);
            });
        } else {
            hexu_ui_card(ui);
            ui.add_space(12.0);
            hexu_card(ui);
        }
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    hexu_card(ui);
}

fn skill_card_heading(ui: &mut Ui, p: &Palette, title: &str, icon: Icon, color: Color32) {
    ui.horizontal(|ui| {
        let size = ui_row(34.0);
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
        ui.painter()
            .rect_filled(rect, CornerRadius::same(8), color.gamma_multiply(0.12));
        paint_icon(ui, icon, rect.center(), ui_row(17.0), color);
        ui.label(
            RichText::new(title)
                .font(ui_font(Weight::SemiBold, 16.0))
                .color(p.foreground),
        );
        if matches!(icon, Icon::Monitor) && ui.available_width() >= ui_row(56.0) {
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                let (rect, _) =
                    ui.allocate_exact_size(Vec2::new(ui_row(54.0), ui_row(20.0)), Sense::hover());
                for (index, color) in [
                    crate::tabs_layout::TabGroupColor::Cyan,
                    crate::tabs_layout::TabGroupColor::Purple,
                    crate::tabs_layout::TabGroupColor::Amber,
                ]
                .into_iter()
                .enumerate()
                {
                    let left = rect.left() + ui_row(index as f32 * 19.0);
                    let tab = Rect::from_min_size(
                        Pos2::new(left, rect.top()),
                        Vec2::new(ui_row(16.0), rect.height()),
                    );
                    let tint = color.color(p.dark);
                    ui.painter()
                        .rect_filled(tab, CornerRadius::same(4), tint.gamma_multiply(0.14));
                    let y = tab.bottom() - ui_row(2.0);
                    ui.painter().hline(
                        tab.x_range().shrink(ui_row(3.0)),
                        y,
                        Stroke::new(ui_row(1.5), tint),
                    );
                }
            });
        }
    });
    ui.add_space(9.0);
}

fn skill_card_footer(ui: &mut Ui, p: &Palette, destination: &str, color: Color32) {
    ui.add_space(12.0);
    hairline(ui, p);
    ui.add_space(9.0);
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(ui_row(8.0)), Sense::hover());
        ui.painter()
            .circle_filled(rect.center(), ui_row(2.5), color);
        let label = ui.add(egui::Label::new(muted(p, destination)).truncate());
        tooltip(label, p, destination, None);
    });
    ui.add_space(9.0);
}

fn show_budgets_section(
    ui: &mut Ui,
    config: &mut AppConfig,
    p: &Palette,
    action: &mut SettingsAction,
) {
    group_heading(ui, p, Icon::Gauge, "Budgets", "Limits apply per agent session on this daemon. Blank or zero means unlimited.");
    let id = ui.make_persistent_id("budget_draft");
    let mut draft = ui.data(|data| data.get_temp::<BudgetDraft>(id))
        .filter(|draft| draft.saved == config.budgets)
        .unwrap_or_else(|| BudgetDraft::new(config.budgets));

    card(ui, p, |ui| {
        const WIDTH: f32 = 140.0;
        setting_row(ui, p, "Session tokens", "Input and output together.", |ui| {
            text_field(ui, p, "budget_tokens", &mut draft.tokens, "Unlimited", WIDTH, FieldStyle::default());
        });
        row_rule(ui, p);
        setting_row(ui, p, "Session cost", "In US dollars.", |ui| {
            text_field(ui, p, "budget_usd", &mut draft.usd, "Unlimited", WIDTH, FieldStyle::default());
        });
        row_rule(ui, p);
        setting_row(ui, p, "Stop the active turn", "When off, reaching a limit only triggers a warning.", |ui| {
            toggle_switch(ui, p, &mut draft.stop_running, "Stop the active turn");
        });
        row_rule(ui, p);
        ui.label(muted(
            p,
            "Usage can arrive late, rounded or not at all, so a session can go over its limit. \
             Only a connected window can stop a turn.",
        ));
        ui.add_space(14.0);
        let pending = draft.settings();
        if pending.is_none() {
            ui.label(muted(p, "Enter a whole number of tokens and a cost of zero or more.").color(p.status_danger));
            ui.add_space(10.0);
        }
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
            ui.add_enabled_ui(pending.is_some_and(|settings| settings != config.budgets), |ui| {
                if TextButton::new(ButtonKind::Primary, "Apply budgets").show(ui, p).clicked()
                    && let Some(settings) = pending
                {
                    config.budgets = settings;
                    draft = BudgetDraft::new(settings);
                    action.config_changed = true;
                }
            });
            if TextButton::new(ButtonKind::Secondary, "Reset to default").icon(Icon::RotateCcw).show(ui, p).clicked() {
                let saved = config.budgets;
                draft = BudgetDraft::new(Default::default());
                draft.saved = saved;
            }
            if pending != Some(config.budgets) {
                badge(ui, p, Tone::Warning, "Not applied");
            }
        });
    });
    ui.data_mut(|data| data.insert_temp(id, draft));
}

fn show_notifications_section(
    ui: &mut Ui,
    config: &mut AppConfig,
    p: &Palette,
    action: &mut SettingsAction,
) {
    group_heading(ui, p, Icon::Bell, "Notifications", "Choose when to get desktop alerts while you’re in another window.");
    let mut changed = false;
    if !alerts::SUPPORTED {
        notice(ui, p, Icon::Info, Tone::Neutral, "Desktop alerts are unavailable on this system.");
        ui.add_space(12.0);
    }
    ui.add_enabled_ui(alerts::SUPPORTED, |ui| {
        changed |= preview::alerts(ui, p, config);
        ui.add_space(8.0);
        ui.label(muted(p, match config.alert_mode() {
            AlertMode::Standard => "Desktop alerts come for the events you choose.",
            AlertMode::NeedsInput => "Desktop alerts come only when an agent asks a question or needs permission.",
            AlertMode::Quiet => "No desktop alerts. A paired phone can still notify you.",
        }));
        ui.add_space(12.0);
        card(ui, p, |ui| {
            ui.add_enabled_ui(config.desktop_alerts, |ui| {
                let sound = &mut config.alerts.sound;
                setting_row(ui, p, "Sound", "Play one with each notification.", |ui| {
                    changed |= toggle_switch(ui, p, sound, "Sound");
                });
                row_rule(ui, p);
                let title = "Hide notification previews";
                setting_row(ui, p, title, "Replace desktop alert titles and messages with a generic notice.", |ui| {
                    changed |= toggle_switch(ui, p, &mut config.alerts.hide_previews, title);
                });
                row_rule(ui, p);
                setting_row(ui, p, "Test", "Try your current notification settings.", |ui| {
                    let send = TextButton::new(ButtonKind::Secondary, "Send test notification").icon(Icon::Bell);
                    action.test_alert |= send.show(ui, p).clicked();
                });
            });
        });

        if config.settings_level < SettingsLevel::Standard {
            return;
        }
        section_gap(ui);
        section_heading(ui, p, "Events", "Which events alert you when Standard is selected above.");
        ui.add_enabled_ui(config.alert_mode() == AlertMode::Standard, |ui| {
            card(ui, p, |ui| {
                let reasons = &mut config.alerts;
                for (n, (on, title, hint)) in [
                    (
                        &mut reasons.permission,
                        "Agent needs you",
                        "It asks for permission or has a question.",
                    ),
                    (&mut reasons.error, "Agent failed", "It stopped with an error."),
                    (&mut reasons.finished, "Agent finished", "Its turn is over."),
                    (&mut reasons.plugins, "Plugins", "Alerts from installed plugins."),
                ]
                .into_iter()
                .enumerate()
                {
                    if n > 0 {
                        row_rule(ui, p);
                    }
                    setting_row(ui, p, title, hint, |ui| changed |= toggle_switch(ui, p, on, title));
                }
            });
        });
    });
    action.config_changed |= changed;
}

fn show_timeline_tasks_section(
    ui: &mut Ui,
    config: &mut AppConfig,
    p: &Palette,
    action: &mut SettingsAction,
) {
    let mut changed = false;
    group_heading(
        ui,
        p,
        Icon::SquareKanban,
        "Timeline & tasks",
        "Customize conversation details, tool actions and the Tasks board.",
    );
    preview::conversation(ui, p, config);
    ui.add_space(12.0);
    let tasks_note = match config.keybindings.display_for(ShortcutAction::OpenTasks).as_str() {
        "" => "The command palette opens the page.".to_owned(),
        keys => format!("{keys} opens the page."),
    };
    let options = &mut config.timeline_tasks;
    card(ui, p, |ui| {
        setting_row(
            ui,
            p,
            "Enhanced timeline & tasks",
            "Turn off to use the basic timeline and Tasks list.",
            |ui| changed |= toggle_switch(ui, p, &mut options.enabled, "Enhanced timeline & tasks"),
        );
    });

    ui.add_enabled_ui(options.enabled, |ui| {
        section_gap(ui);
        section_heading(ui, p, "Timeline", "Choose which details and actions appear in each turn.");
        card(ui, p, |ui| {
            setting_row(ui, p, "Agent steps", options.agent_steps.description(), |ui| {
                let choices = AgentStepsLevel::ALL.map(|c| (c, c.label()));
                if let Some(next) = segmented_control(ui, p, &choices, options.agent_steps) {
                    options.agent_steps = next;
                    changed = true;
                }
            });
            row_rule(ui, p);
            setting_row(
                ui,
                p,
                "Program icons",
                "Shell and MCP calls show the icon of what they run.",
                |ui| changed |= toggle_switch(ui, p, &mut options.tool_icons, "Program icons"),
            );
            row_rule(ui, p);
            setting_row(
                ui,
                p,
                "Open failed calls",
                "Failed tool calls show their error without a click.",
                |ui| {
                    changed |=
                        toggle_switch(ui, p, &mut options.open_failed_calls, "Open failed calls");
                },
            );
            row_rule(ui, p);
            setting_row(
                ui,
                p,
                "Details panel",
                "Tool calls and edited files open beside the conversation.",
                |ui| {
                    changed |=
                        toggle_switch(ui, p, &mut options.block_details_panel, "Details panel");
                },
            );
            row_rule(ui, p);
            setting_row(
                ui,
                p,
                "Reply details",
                "The last reply shows its model, thinking level, tokens and cost.",
                |ui| changed |= toggle_switch(ui, p, &mut options.rich_turn_footer, "Reply details"),
            );
            row_rule(ui, p);
            setting_row(
                ui,
                p,
                "Quote buttons",
                "Replies and tool calls can be quoted in the message box.",
                |ui| changed |= toggle_switch(ui, p, &mut options.quote_actions, "Quote buttons"),
            );
        });

        section_gap(ui);
        section_heading(
            ui,
            p,
            "Tasks",
            &tasks_note,
        );
        card(ui, p, |ui| {
            setting_row(
                ui,
                p,
                "Board",
                "Show agents in lanes. Turn off to group workspaces in a list.",
                |ui| {
                    changed |=
                        toggle_switch(ui, p, &mut options.kanban_tasks_board, "Board");
                },
            );
            row_rule(ui, p);
            ui.add_enabled_ui(options.kanban_tasks_board, |ui| {
                setting_row(
                    ui,
                    p,
                    "Fold empty lanes",
                    "They open again when a task arrives.",
                    |ui| {
                        changed |= toggle_switch(
                            ui,
                            p,
                            &mut options.auto_collapse_empty_lanes,
                            "Fold empty lanes",
                        );
                    },
                );
            });
        });
    });

    action.config_changed |= changed;
}

fn show_sidebar_section(
    ui: &mut Ui,
    config: &mut AppConfig,
    p: &Palette,
    plugins: PluginsView<'_>,
    action: &mut SettingsAction,
) {
    let mut changed = false;
    let tools = super::sidebar::tools::catalog(config, plugins.plugins, plugins.aot);
    group_heading(ui, p, Icon::PanelLeft, "Layout & rows", "Preview the sidebar with sample workspaces.");
    preview::sidebar(ui, p, config, &tools);
    ui.add_space(12.0);
    card(ui, p, |ui| {
        setting_row(ui, p, "Sort order", "Pinned workspaces stay on top.", |ui| {
            let choices = SidebarSort::ALL.map(|c| (c, c.label()));
            if let Some(next) = segmented_control(ui, p, &choices, config.sidebar_sort) {
                config.sidebar_sort = next;
                changed = true;
            }
        });
        row_rule(ui, p);
        setting_row(
            ui,
            p,
            "Workspace names",
            "A workspace without a branch shows its title.",
            |ui| {
                let choices = WorkspaceNames::ALL.map(|c| (c, c.label()));
                if let Some(next) = segmented_control(ui, p, &choices, config.workspace_names) {
                    config.workspace_names = next;
                    changed = true;
                }
            },
        );
        row_rule(ui, p);
        setting_row(
            ui,
            p,
            "Row detail",
            "Shown at the right edge of each row.",
            |ui| {
                let choices = SidebarTrailing::ALL.map(|c| (c, c.label()));
                if let Some(next) = segmented_control(ui, p, &choices, config.sidebar_trailing) {
                    config.sidebar_trailing = next;
                    changed = true;
                }
            },
        );
    });
    section_gap(ui);
    section_heading(ui, p, "Sections", "Reorder sections and choose which ones open on startup.");
    card(ui, p, |ui| {
        changed |= sidebar_options::sections(ui, config, p);
    });
    section_gap(ui);
    section_heading(ui, p, "Tools & categories", "Pin favorites above the folds. Hiding tools keeps their plugins enabled.");
    changed |= sidebar_options::tools(ui, config, p, &tools);
    ui.add_space(12.0);
    let asking = egui::Id::unique("settings_sidebar_reset");
    if TextButton::new(ButtonKind::Secondary, "Reset sidebar defaults").icon(Icon::RotateCcw).show(ui, p).clicked() {
        ui.data_mut(|d| d.insert_temp(asking, true));
    }
    if ui.data(|d| d.get_temp::<bool>(asking)).unwrap_or(false) {
        let content = |ui: &mut Ui| {
            let lost = "Pins, hidden tools, section order and list options go back to their defaults.";
            ui.label(muted(p, lost));
        };
        let confirm = TextButton::new(ButtonKind::Danger, "Reset sidebar");
        let title = "Reset the sidebar?";
        if let Some(confirmed) = confirm_dialog(ui.ctx(), p, "reset_sidebar", 420.0, title, content, confirm) {
            ui.data_mut(|d| d.remove::<bool>(asking));
            if confirmed {
                config.reset_sidebar();
                action.sidebar_reset = true;
                changed = true;
            }
        }
    }
    section_gap(ui);
    section_heading(ui, p, "Workspace list details", "Choose what appears in the workspace list.");
    card(ui, p, |ui| {
        setting_row(
            ui,
            p,
            "Agents",
            "Show agents under each workspace.",
            |ui| changed |= toggle_switch(ui, p, &mut config.sidebar_show_agents, "Agents"),
        );
        row_rule(ui, p);
        setting_row(
            ui,
            p,
            "Subagents",
            "Show subagents under their parent. Requires Agents.",
            |ui| {
                ui.add_enabled_ui(config.sidebar_show_agents, |ui| {
                    changed |= toggle_switch(ui, p, &mut config.list_subagents, "Subagents");
                });
            },
        );
        row_rule(ui, p);
        setting_row(
            ui,
            p,
            "CPU use",
            "Mark workspaces and projects that keep the processor busy.",
            |ui| changed |= toggle_switch(ui, p, &mut config.show_cpu_use, "CPU use"),
        );
        row_rule(ui, p);
        let nested_subtitle = if config.builtin_plugin_uis.use_nested_workspaces() {
            "Place a project inside the one that contains it."
        } else {
            "Nested projects are off in the plugin settings."
        };
        setting_row(
            ui,
            p,
            "Nest projects",
            nested_subtitle,
            |ui| {
                ui.add_enabled_ui(config.builtin_plugin_uis.use_nested_workspaces(), |ui| {
                    changed |= toggle_switch(ui, p, &mut config.nested_workspaces, "Nest projects");
                });
            },
        );
    });
    action.config_changed |= changed;
}

fn connection_target(draft: &str) -> Result<&str, &'static str> {
    let url = match draft.trim() {
        "" => DEFAULT_DAEMON_URL,
        url => url,
    };
    check_connection(url)?;
    Ok(url)
}

fn check_connection(url: &str) -> Result<(), &'static str> {
    crate::client::check_address(url)?;
    if crate::connection::Connection::parse(url).is_ok_and(|parsed| parsed.url.port() == Some(0)) {
        return Err("Use a port from 1 to 65535.");
    }
    Ok(())
}

#[test]
fn connection_target_checks_the_address_before_switching_hosts() {
    assert_eq!(connection_target("  "), Ok(DEFAULT_DAEMON_URL));
    assert_eq!(connection_target(" ws://[::1]:1234/ws "), Ok("ws://[::1]:1234/ws"));
    for invalid in ["localhost", "ws://localhost:0", "ws://localhost:65536", "https://host/#offer=bad"] {
        assert!(connection_target(invalid).is_err());
    }
}

fn show_connection_section(
    ui: &mut Ui,
    config: &mut AppConfig,
    p: &Palette,
    connection: (ConnectionTone, &str),
    url_draft: &mut String,
    password_draft: &mut String,
    lan_view: LanConnectionView<'_>,
    active_section: &mut SettingsSection,
    action: &mut SettingsAction,
) {
    group_heading(ui, p, Icon::Plug, "Connection", "Connect this window to a daemon.");
    let (tone, status) = connection;
    let is_local = crate::local_diff::is_local_daemon(lan_view.current_daemon_url);
    card(ui, p, |ui| {
        let (title, color) = match tone {
            ConnectionTone::Connected => ("Connected", p.dot_success),
            ConnectionTone::Connecting => ("Connecting", p.dot_warning),
            ConnectionTone::Offline => ("Offline", p.dot_danger),
        };
        let mut detail = status.to_owned();
        if let Some(fp) = lan_view.state.self_fingerprint.as_deref() {
            detail.push_str(&format!(" · key {fp}"));
        }
        if let Some(relay) = lan_view.relay_status {
            if relay.enabled {
                let rstate = relay.state.as_deref().unwrap_or("enabled");
                detail.push_str(&format!(" · relay {rstate}"));
            } else {
                detail.push_str(" · relay off");
            }
        }
        status_row(ui, p, (title, &detail, color), |ui| {
            if is_local
                && TextButton::new(ButtonKind::Secondary, "Local daemon")
                    .icon(Icon::SquareTerminal)
                    .show(ui, p)
                    .clicked()
            {
                go_to(active_section, SettingsSection::LocalDaemon);
            }
        });
        row_rule(ui, p);

        if lan_view.standard_paseo {
            notice(ui, p, Icon::Info, Tone::Info, crate::hexu_cli::standard_paseo_notice());
            ui.add_space(14.0);
        }

        let width = ui.available_width();
        field_label(ui, p, "WebSocket URL or pairing link");
        let mono = FieldStyle {
            mono: true,
            ..Default::default()
        };
        let error_id = ui.make_persistent_id("daemon_url_error");
        if text_field(ui, p, "daemon_url", url_draft, DEFAULT_DAEMON_URL, width, mono).changed() {
            ui.data_mut(|d| d.remove::<String>(error_id));
        }
        if let Some(message) = ui.data(|d| d.get_temp::<String>(error_id)) {
            ui.add_space(8.0);
            notice(ui, p, Icon::CircleAlert, Tone::Danger, &message);
        }
        ui.add_space(14.0);
        field_label(ui, p, "Password");
        let masked = FieldStyle {
            password: true,
            ..Default::default()
        };
        let hint = "Leave empty if the daemon has none";
        text_field(ui, p, "daemon_password", password_draft, hint, width, masked);
        ui.add_space(16.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
            let connect = TextButton::new(ButtonKind::Primary, "Save and reconnect").icon(Icon::Plug);
            if connect.show(ui, p).clicked() {
                match connection_target(url_draft) {
                    Ok(url) => {
                        let password = (!password_draft.is_empty()).then(|| password_draft.clone());
                        action.reconnect = Some((url.to_owned(), password));
                    }
                    Err(message) => {
                        ui.data_mut(|d| d.insert_temp(error_id, message.to_owned()));
                        ui.ctx().request_repaint();
                    }
                }
            }
            if url_draft.trim() != DEFAULT_DAEMON_URL
                && TextButton::new(ButtonKind::Secondary, "Use the default URL")
                    .show(ui, p)
                    .clicked()
            {
                *url_draft = DEFAULT_DAEMON_URL.to_owned();
                ui.data_mut(|d| d.remove::<String>(error_id));
            }
        });
        ui.add_space(2.0);
    });

    section_gap(ui);
    action.pairing = lan_view.pairing.show(
        ui,
        p,
        tone,
        lan_view.pairing_supported,
        lan_view.relay_status,
        lan_view.standard_paseo,
    );

    section_gap(ui);
    action.remote_devices = lan_view.remote_devices.show(ui, p, tone, lan_view.remote_devices_supported);

    // Cross-host clipboard sync (opt-in, off by default for privacy)
    section_gap(ui);
    section_heading(
        ui,
        p,
        "Clipboard sync",
        "Share the text you copy with your other devices on this daemon.",
    );
    card(ui, p, |ui| {
        let was_enabled = config.clipboard_sync.enabled;
        setting_row(
            ui,
            p,
            "Sync clipboard across hosts",
            "Devices with this on share a clipboard. The daemon keeps the text in memory only.",
            |ui| {
                let available = tone != ConnectionTone::Connected || lan_view.clipboard_sync_supported;
                ui.add_enabled_ui(available || config.clipboard_sync.enabled, |ui| {
                    toggle_switch(ui, p, &mut config.clipboard_sync.enabled, "Sync clipboard across hosts");
                })
                .response
                .on_disabled_hover_text("This daemon does not support clipboard sync.");
            },
        );
        if config.clipboard_sync.enabled != was_enabled {
            action.config_changed = true;
            action.clipboard_sync_changed = true;
        }

        if config.clipboard_sync.enabled {
            row_rule(ui, p);
            let (title, color) = if tone != ConnectionTone::Connected {
                ("Offline", p.dot_warning)
            } else if !lan_view.clipboard_sync_supported {
                ("Not supported here", p.dot_warning)
            } else if lan_view.clipboard_sync_paused {
                ("Paused", p.dot_warning)
            } else {
                ("On", p.dot_success)
            };
            status_row(ui, p, (title, &lan_view.clipboard_sync_summary, color), |ui| {
                if !lan_view.clipboard_sync_supported {
                    return;
                }
                ui.spacing_mut().item_spacing.x = 8.0;
                let pause = if lan_view.clipboard_sync_paused { "Resume" } else { "Pause" };
                action.clipboard_sync_toggle_pause |= TextButton::new(ButtonKind::Secondary, pause).show(ui, p).clicked();
                if !lan_view.clipboard_sync_paused {
                    let sync = TextButton::new(ButtonKind::Secondary, "Sync now").show(ui, p);
                    action.clipboard_sync_push_now |= sync.clicked();
                }
            });

            row_rule(ui, p);
            setting_row(
                ui,
                p,
                "Size limit",
                "Longer copies are left out.",
                |ui| {
                    let sizes = crate::config::CLIPBOARD_SYNC_SIZE_PRESETS_KIB.map(|kib| (kib, crate::clipboard_sync::size_label(kib)));
                    let choices = sizes.each_ref().map(|(kib, label)| (*kib, label.as_str()));
                    if let Some(kib) = segmented_control(ui, p, &choices, config.clipboard_sync.max_kib) {
                        config.clipboard_sync.max_kib = kib;
                        action.config_changed = true;
                    }
                },
            );

            row_rule(ui, p);
            let was_exclude = config.clipboard_sync.exclude_sensitive;
            setting_row(
                ui,
                p,
                "Leave out credentials",
                "Skip private keys, access tokens and other credentials it recognizes.",
                |ui| {
                    toggle_switch(
                        ui,
                        p,
                        &mut config.clipboard_sync.exclude_sensitive,
                        "Leave out credentials",
                    );
                },
            );
            if config.clipboard_sync.exclude_sensitive != was_exclude {
                action.config_changed = true;
            }
        }
    });

    // 2. Local network discovery & encrypted PIN pairing
    section_gap(ui);
    section_heading(
        ui,
        p,
        "On this network",
        "Pair with other daemons on your local network. The connection is encrypted.",
    );
    card(ui, p, |ui| {
        if tone != ConnectionTone::Connected {
            ui.label(muted(p, "Connect to your local daemon to discover other daemons on this network."));
            return;
        }
        if !lan_view.supported {
            ui.label(muted(p, "This daemon does not offer LAN pairing. Connect with a WebSocket URL or pairing link."));
            return;
        }

        setting_row(
            ui,
            p,
            "Network scan",
            if lan_view.state.peers.is_empty() {
                "No other daemons found yet. New ones appear here by themselves."
            } else {
                "The other computer shows a PIN with 6 digits, which you enter here."
            },
            |ui| {
                if TextButton::new(ButtonKind::Secondary, "Refresh")
                    .icon(Icon::RefreshCw)
                    .show(ui, p)
                    .clicked()
                {
                    action.lan_action = Some(LanSettingsAction::RefreshDiscovery);
                }
            },
        );

        let peers = lan_view.state.peers.clone();
        let starting_id = lan_view.state.starting_discovery_id.clone();
        {
            for peer in &peers {
                row_rule(ui, p);
                let already_paired = peer.paired_host_id.is_some()
                    || config.hosts.iter().any(|h| {
                        h.key_fingerprint.as_deref() == Some(peer.key_fingerprint.as_str())
                    });
                let relay_tag = if peer.relay_enabled {
                    "relay on"
                } else {
                    "local network only"
                };
                let subtitle = match peer.version.as_deref() {
                    Some(v) if !v.is_empty() => {
                        format!("{} · key {} · {} · v{}", peer.address, peer.key_fingerprint, relay_tag, v)
                    }
                    _ => format!("{} · key {} · {}", peer.address, peer.key_fingerprint, relay_tag),
                };
                let is_starting = starting_id.as_deref() == Some(peer.discovery_id.as_str());
                let btn_label = if is_starting {
                    "Requesting a PIN"
                } else if already_paired {
                    "Pair again"
                } else {
                    "Pair"
                };
                // The row is laid out from its right edge.
                setting_row(ui, p, &peer.label, &subtitle, |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let is_free = starting_id.is_none() && lan_view.state.active_outbound.is_none();
                    ui.add_enabled_ui(is_free, |ui| {
                        let button = TextButton::new(ButtonKind::Secondary, btn_label);
                        let button = if is_starting { button.busy() } else { button };
                        if button.show(ui, p).clicked() {
                            lan_view.state.error = None;
                            lan_view.state.starting_discovery_id = Some(peer.discovery_id.clone());
                            action.lan_action = Some(LanSettingsAction::StartPairing {
                                discovery_id: peer.discovery_id.clone(),
                                include_relay: lan_view.state.include_relay,
                            });
                        }
                    });
                    if already_paired {
                        badge(ui, p, Tone::Success, "Paired");
                    }
                });
            }
        }

        // Inline PIN verification card for an active outbound pairing session.
        if let Some(started) = lan_view.state.active_outbound.clone() {
            row_rule(ui, p);
            field_label(ui, p, &format!("PIN shown on {}", started.peer_label));
            let pin_resp = text_field(
                ui,
                p,
                "lan_pairing_pin",
                &mut lan_view.state.pin_draft,
                "123 456",
                220.0_f32.min(ui.available_width()),
                FieldStyle {
                    mono: true,
                    ..Default::default()
                },
            );
            let is_new = ui.data_mut(|d| {
                let asked = d.get_temp_mut_or_default::<String>(egui::Id::unique("lan-pin-asked"));
                let is_new = *asked != started.pairing_id;
                asked.clone_from(&started.pairing_id);
                is_new
            });
            if is_new {
                pin_resp.request_focus();
                pin_resp.scroll_to_me(None);
            }
            ui.add_space(16.0);
            setting_row(
                ui,
                p,
                "Connect through the relay too",
                "Reaches the daemon from outside this network. The relay cannot read the traffic.",
                |ui| {
                    toggle_switch(ui, p, &mut lan_view.state.include_relay, "Connect through the relay too");
                },
            );
            if let Some(err) = lan_view.state.error.as_deref() {
                ui.add_space(8.0);
                crate::ui::widgets::notice(ui, p, Icon::CircleAlert, Tone::Danger, err);
            }
            ui.add_space(16.0);
            let submit_enter = pin_resp.lost_focus()
                && ui.input(|i| i.key_pressed(egui::Key::Enter))
                && !lan_view.state.submitting_pin;
            let digits_count = lan_view
                .state
                .pin_draft
                .chars()
                .filter(|c| c.is_ascii_digit())
                .count();
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let can_submit = digits_count >= 6 && !lan_view.state.submitting_pin;
                let verify_label = if lan_view.state.submitting_pin {
                    "Pairing"
                } else {
                    "Pair"
                };
                let clicked = ui
                    .add_enabled_ui(can_submit, |ui| {
                        let button = TextButton::new(ButtonKind::Primary, verify_label);
                        let button = if lan_view.state.submitting_pin { button.busy() } else { button };
                        button.show(ui, p).clicked()
                    })
                    .inner;
                if (clicked || (submit_enter && can_submit)) && !lan_view.state.submitting_pin {
                    lan_view.state.submitting_pin = true;
                    lan_view.state.error = None;
                    action.lan_action = Some(LanSettingsAction::SubmitPin {
                        pairing_id: started.pairing_id.clone(),
                        pin: lan_view.state.pin_draft.clone(),
                        include_relay: lan_view.state.include_relay,
                    });
                }
                if TextButton::new(ButtonKind::Secondary, "Cancel")
                    .show(ui, p)
                    .clicked()
                {
                    let pid = started.pairing_id.clone();
                    lan_view.state.active_outbound = None;
                    lan_view.state.pin_draft.clear();
                    lan_view.state.submitting_pin = false;
                    lan_view.state.error = None;
                    action.lan_action = Some(LanSettingsAction::CancelPairing { pairing_id: pid });
                }
            });
        } else if let Some(err) = lan_view.state.error.as_deref() {
            row_rule(ui, p);
            crate::ui::widgets::notice(ui, p, Icon::CircleAlert, Tone::Danger, err);
        }
    });

    // 3. Saved remotes (with one-click "Add relay" for any existing remote!)
    section_gap(ui);
    section_heading(
        ui,
        p,
        "Saved remotes",
        "Switch between daemons, or reach one through the encrypted relay.",
    );
    card(ui, p, |ui| {
        let hosts = config.hosts.clone();
        for (idx, host) in hosts.iter().enumerate() {
            if idx > 0 {
                row_rule(ui, p);
            }
            let is_local = host.id == "local";
            let is_active = host.ws_url == lan_view.current_daemon_url
                || host.relay_url.as_deref() == Some(lan_view.current_daemon_url);
            let is_encrypted_lan =
                !host.is_relay && host.ws_url.starts_with("relay://") && host.ws_url.contains("ssl=false");
            // A pairing link holds a key, so only the address of a plain connection is shown.
            let address = (!host.is_relay && !is_encrypted_lan)
                .then(|| crate::connection::Connection::parse(&host.ws_url).ok())
                .flatten()
                .and_then(|parsed| {
                    let port = parsed.url.port_or_known_default()?;
                    Some(format!("{}:{port}", parsed.url.host_str()?))
                });
            let mut route_desc = match address {
                Some(address) => address,
                None if host.is_relay => "Encrypted relay".to_owned(),
                None if is_encrypted_lan => "Encrypted local network".to_owned(),
                None => "Direct".to_owned(),
            };
            if !host.is_relay && host.relay_url.is_some() {
                route_desc.push_str(" · relay set up");
            }
            let subtitle = match host.key_fingerprint.as_deref() {
                Some(fp) if !fp.is_empty() => format!("{route_desc} · key {fp}"),
                _ => route_desc,
            };
            let adding_relay = lan_view.state.adding_relay_hosts.contains(&host.id);
            // The row is laid out from its right edge.
            setting_row(ui, p, &host.label, &subtitle, |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if !is_local
                    && TextButton::new(ButtonKind::Danger, "Remove")
                        .show(ui, p)
                        .clicked()
                {
                    lan_view.state.confirm_remove_host = Some((host.id.clone(), host.label.clone()));
                }
                if !is_local && !host.is_relay && host.relay_url.is_none() {
                    ui.add_enabled_ui(!adding_relay, |ui| {
                        let button = TextButton::new(ButtonKind::Secondary, "Add relay");
                        let button = if adding_relay { button.busy() } else { button };
                        if button.show(ui, p).clicked() {
                            lan_view.state.adding_relay_hosts.insert(host.id.clone());
                            lan_view.state.relay_errors.remove(&host.id);
                            action.lan_action = Some(LanSettingsAction::AddRelayToRemote {
                                host_id: host.id.clone(),
                            });
                        }
                    });
                }
                if let Some(relay_url) = host.relay_url.as_ref()
                    && !host.is_relay
                    && lan_view.current_daemon_url != relay_url.as_str()
                    && TextButton::new(ButtonKind::Secondary, "Use relay")
                        .show(ui, p)
                        .clicked()
                {
                    action.reconnect = Some((relay_url.clone(), host.password.clone()));
                }
                if is_active {
                    badge(ui, p, Tone::Success, "In use");
                } else if TextButton::new(ButtonKind::Secondary, "Connect")
                    .show(ui, p)
                    .clicked()
                {
                    action.connect_host = Some(host.clone());
                }
            });
            if let Some(err) = lan_view.state.relay_errors.get(&host.id) {
                ui.add_space(4.0);
                crate::ui::widgets::notice(ui, p, Icon::CircleAlert, Tone::Danger, err);
                ui.add_space(4.0);
            }
        }

    });

    section_gap(ui);
    section_heading(ui, p, "Add a remote", "Save a daemon by its address or its pairing link.");
    card(ui, p, |ui| {
        let width = ui.available_width();
        field_label(ui, p, "Name");
        text_field(
            ui,
            p,
            "manual_remote_label",
            &mut lan_view.state.manual_label,
            "Such as Studio Mac",
            width,
            FieldStyle::default(),
        );
        ui.add_space(14.0);
        field_label(ui, p, "WebSocket URL or pairing link");
        text_field(
            ui,
            p,
            "manual_remote_url",
            &mut lan_view.state.manual_url,
            "ws://192.168.1.20:6767/ws",
            width,
            FieldStyle {
                mono: true,
                ..Default::default()
            },
        );
        ui.add_space(14.0);
        field_label(ui, p, "Password");
        text_field(
            ui,
            p,
            "manual_remote_password",
            &mut lan_view.state.manual_password,
            "Leave empty if the daemon has none",
            width,
            FieldStyle {
                password: true,
                ..Default::default()
            },
        );
        if let Some(err) = lan_view.state.manual_error.as_deref() {
            ui.add_space(8.0);
            crate::ui::widgets::notice(ui, p, Icon::CircleAlert, Tone::Danger, err);
        }
        ui.add_space(16.0);
        if TextButton::new(ButtonKind::Secondary, "Add remote")
            .show(ui, p)
            .clicked()
        {
            let url = lan_view.state.manual_url.trim().to_owned();
            match check_connection(&url) {
                Ok(()) => {
                    let parsed = crate::connection::Connection::parse(&url).ok();
                    let is_relay = parsed.as_ref().is_some_and(|parsed| parsed.relay.is_some())
                        && !(url.starts_with("relay://") && url.contains("ssl=false"));
                    let label = {
                        let trimmed = lan_view.state.manual_label.trim();
                        if trimmed.is_empty() {
                            parsed
                                .as_ref()
                                .and_then(|parsed| parsed.url.host_str())
                                .unwrap_or("Remote daemon")
                                .to_owned()
                        } else {
                            trimmed.to_owned()
                        }
                    };
                    let password = (!lan_view.state.manual_password.is_empty())
                        .then(|| lan_view.state.manual_password.clone());
                    let id = format!(
                        "remote-{}",
                        crate::time::SystemTime::now()
                            .duration_since(crate::time::UNIX_EPOCH)
                            .map_or(0, |d| d.as_millis())
                    );
                    config.upsert_saved_host(SavedHost {
                        id,
                        label,
                        ws_url: url,
                        relay_url: None,
                        server_id: None,
                        key_fingerprint: None,
                        password,
                        is_relay,
                        status: "saved".into(),
                    });
                    lan_view.state.manual_label.clear();
                    lan_view.state.manual_url.clear();
                    lan_view.state.manual_password.clear();
                    lan_view.state.manual_error = None;
                    action.config_changed = true;
                }
                Err(err) => {
                    lan_view.state.manual_error = Some(err.to_owned());
                }
            }
        }
        ui.add_space(2.0);
    });
}

pub(crate) const UGIT_WARNING: &str =
    "ugit is experimental and has not been fully tested. It may cause unexpected Git issues.";

fn show_ugit_warning(ui: &mut Ui, p: &Palette, enabled: bool) {
    if enabled {
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(ui_row(16.0)), Sense::hover());
            paint_icon(ui, Icon::TriangleAlert, rect.center(), ui_row(16.0), Tone::Warning.color(p));
            ui.add(egui::Label::new(RichText::new(UGIT_WARNING).color(p.foreground)).wrap());
        });
    }
}

pub(crate) fn use_ugit_patch(enabled: bool) -> Value {
    json!({ "git": { "useUgit": enabled } })
}

fn show_git_section(
    ui: &mut Ui,
    p: &Palette,
    daemon_url: &str,
    daemon: DaemonView<'_>,
    action: &mut SettingsAction,
) {
    group_heading(ui, p, Icon::GitBranch, "Git", "Choose how the daemon runs Git commands.");
    let DaemonView { connected, config, drafts, saving, .. } = daemon;
    let Some(daemon) = config else {
        daemon_settings::show_missing(ui, p, connected);
        return;
    };
    let worktrees = daemon.worktrees.clone();
    card(ui, p, |ui| {
        let offered = daemon.git.as_mut().and_then(|git| git.use_ugit.as_mut());
        let subtitle = match &offered {
            Some(_) => "Experimental. Run ugit in place of git.",
            None => "This daemon only runs git.",
        };
        let mut unavailable = false;
        let (offered, use_ugit) = (offered.is_some(), offered.unwrap_or(&mut unavailable));
        setting_row(ui, p, "Use ugit", subtitle, |ui| {
            ui.add_enabled_ui(offered && !saving, |ui| {
                if toggle_switch(ui, p, use_ugit, "Use ugit") {
                    action.daemon_patch = Some(use_ugit_patch(*use_ugit));
                }
            });
        });
        show_ugit_warning(ui, p, *use_ugit);
        if let Some(git) = &daemon.git
            && let Some(patch) = daemon_settings::git_limits(ui, p, git, drafts, saving)
        {
            action.daemon_patch = Some(patch);
        }
    });
    section_gap(ui);
    show_worktree_settings(ui, p, daemon_url, worktrees.as_ref(), saving, action);
}

fn show_worktree_settings(
    ui: &mut Ui,
    p: &Palette,
    daemon_url: &str,
    worktrees: Option<&WorktreeSettings>,
    saving: bool,
    action: &mut SettingsAction,
) {
    section_heading(ui, p, "Worktrees", "Where the daemon creates managed worktrees.");
    let Some(worktrees) = worktrees else {
        let why = "This daemon has no worktree settings. Update the daemon to set them up here.";
        notice(ui, p, Icon::Info, Tone::Info, why);
        return;
    };
    card(ui, p, |ui| {
        let saved = worktrees.root.as_deref().unwrap_or_default();
        let id = ui.make_persistent_id(("worktrees_root_draft", daemon_url));
        let mut draft = ui.data(|data| data.get_temp::<(String, String)>(id))
            .filter(|(previous, _)| previous == saved)
            .map(|(_, draft)| draft)
            .unwrap_or_else(|| saved.to_owned());
        field_label(ui, p, "Worktree directory");
        text_field(
            ui, p, "worktrees_root", &mut draft, "Daemon home / worktrees",
            ui.available_width(), FieldStyle { mono: true, ..Default::default() },
        );
        ui.add_space(6.0);
        ui.label(muted(p, "Relative paths start at the daemon home. Leave blank for its worktrees folder. Restart the daemon to apply changes."));
        if worktrees.restart_required {
            ui.add_space(6.0);
            badge(ui, p, Tone::Warning, "Restart required");
        }
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
            let value = draft.trim();
            let root = if value.is_empty() { None } else { Some(value) };
            ui.add_enabled_ui(!saving && root != worktrees.root.as_deref(), |ui| {
                if TextButton::new(ButtonKind::Primary, "Save").show(ui, p).clicked() {
                    action.daemon_patch = Some(json!({ "worktrees": { "root": root } }));
                }
            });
            if !draft.is_empty() && TextButton::new(ButtonKind::Secondary, "Use default").icon(Icon::RotateCcw).show(ui, p).clicked() {
                draft.clear();
            }
        });
        ui.data_mut(|data| data.insert_temp(id, (saved.to_owned(), draft)));
    });
}

pub(super) fn field_label(ui: &mut Ui, p: &Palette, text: &str) {
    ui.label(
        RichText::new(text)
            .font(ui_font(Weight::Medium, 13.0))
            .color(p.foreground),
    );
    ui.add_space(6.0);
}

pub(super) fn section_gap(ui: &mut Ui) {
    ui.add_space(28.0);
}

pub(super) fn heading_font() -> egui::FontId {
    ui_font(Weight::SemiBold, 15.0)
}

pub(super) fn group_heading(ui: &mut Ui, p: &Palette, icon: Icon, title: &str, subtitle: &str) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
        paint_icon(ui, icon, rect.center(), 17.0, p.accent_text());
        heading_label(ui, p, title);
    });
    ui.add_space(3.0);
    ui.label(muted(p, subtitle));
    ui.add_space(12.0);
}

fn heading_label(ui: &mut Ui, p: &Palette, title: &str) {
    let text = RichText::new(title).font(heading_font()).color(p.foreground);
    let heading = ui.add(egui::Label::new(text).wrap());
    search::highlight(ui, p, title, heading.rect);
}

pub(super) fn section_heading(ui: &mut Ui, p: &Palette, title: &str, subtitle: &str) {
    heading_label(ui, p, title);
    ui.add_space(3.0);
    ui.label(muted(p, subtitle));
    ui.add_space(12.0);
}

/// A rule between two rows of a card.
pub(super) fn row_rule(ui: &mut Ui, p: &Palette) {
    ui.add_space(12.0);
    hairline(ui, p);
    ui.add_space(12.0);
}

/// A title over a one-line description, with a control centred at the right edge. In a narrow
/// card the control moves below the text.
pub(super) fn setting_row(
    ui: &mut Ui,
    p: &Palette,
    title: &str,
    subtitle: &str,
    control: impl FnOnce(&mut Ui),
) {
    setting_row_with(ui, p, (title, subtitle, p.foreground_muted), control);
}

/// A [`setting_row`] with a description in its own colour. Returns where the text is.
pub(super) fn setting_row_with(
    ui: &mut Ui,
    p: &Palette,
    (title, subtitle, color): (&str, &str, Color32),
    control: impl FnOnce(&mut Ui),
) -> Rect {
    // Bound unusually long provider errors while keeping ordinary descriptions readable.
    const MOST_LINES: usize = 6;
    let width = ui.available_width();
    let text_h = ui_row(36.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, text_h), Sense::hover());
    let font = ui_font(Weight::Regular, 12.0);
    // Takes the height that the description needs beyond its first line.
    let wrap = |ui: &mut Ui, room: f32| {
        let galley = wrapped_galley(ui, subtitle, font.clone(), color, room);
        let lines = (2..=MOST_LINES).contains(&galley.rows.len());
        lines.then(|| ui.add_space(galley.size().y - galley.rows[0].height()))?;
        Some(galley)
    };
    let mut text_right = rect.right();
    let wrapped;
    if width >= ui_row(STACK_ROW_WIDTH) {
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(rect)
                .layout(egui::Layout::right_to_left(Align::Center)),
        );
        control(&mut child);
        text_right = child.min_rect().left() - 16.0;
        wrapped = wrap(ui, text_right - rect.left());
    } else {
        wrapped = wrap(ui, width);
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            // Controls are written for a right-to-left row, so keep that order here.
            let row = Rect::from_min_size(
                ui.cursor().min,
                Vec2::new(ui.available_width(), ui_row(28.0)),
            );
            let mut child = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(row)
                    .layout(egui::Layout::right_to_left(Align::Center)),
            );
            control(&mut child);
            ui.allocate_rect(row, Sense::hover());
        });
    }
    let cy = rect.center().y;
    let max_width = text_right - rect.left();
    paint_truncated_text(
        ui.painter(),
        rect.left(),
        if subtitle.is_empty() { cy } else { cy - ui_row(9.0) },
        max_width,
        title,
        ui_font(Weight::Medium, 13.0),
        p.foreground,
    );
    let line = cy + ui_row(9.0);
    if let Some(galley) = wrapped {
        let top = row_text_top(ui.painter(), line, &font, galley.rows[0].height());
        ui.painter().galley(Pos2::new(rect.left(), top), galley, color);
    } else {
        paint_truncated_text(ui.painter(), rect.left(), line, max_width, subtitle, font, color);
    }
    let text = rect.with_max_x(text_right);
    search::highlight(ui, p, title, text);
    text
}

/// A [`setting_row`] with a dot of `color` before its title.
fn status_row(
    ui: &mut Ui,
    p: &Palette,
    (title, detail, color): (&str, &str, Color32),
    control: impl FnOnce(&mut Ui),
) {
    status_row_with(ui, p, (title, detail, p.foreground_muted, color), control);
}

/// A [`setting_row_with`] with a dot of `dot_color` before its title and `detail_color` for its subtitle.
pub(super) fn status_row_with(
    ui: &mut Ui,
    p: &Palette,
    (title, detail, detail_color, dot_color): (&str, &str, Color32, Color32),
    control: impl FnOnce(&mut Ui),
) {
    let area = ui.available_rect_before_wrap();
    let area = area.with_min_x(area.left() + 16.0);
    let text = (title, detail, detail_color);
    let row = ui.scope_builder(egui::UiBuilder::new().max_rect(area), |ui| setting_row_with(ui, p, text, control));
    let at = Pos2::new(area.left() - 12.0, row.inner.center().y - ui_row(9.0));
    ui.painter().circle_filled(at, 4.0, dot_color);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{AppState, ConnectionState};

    /// Settings beside a daemon that has every setting, with a healthy local installation.
    pub(super) fn with_everything() -> (egui::Context, AppState) {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        ctx.enable_accesskit();
        doctor::healthy(&ctx);
        state.config.animate_interface = false;
        state.active_view = ActiveView::Settings;
        let mut info = crate::protocol::ServerInfo::default();
        let features = &mut info.features;
        for feature in [
            &mut features.mcp_lifecycle,
            &mut features.agent_profiles, &mut features.agent_config_apply, &mut features.clipboard_sync,
            &mut features.daemon_status_rpc, &mut features.lan_pairing, &mut features.metadata_generation_instructions,
            &mut features.plugin_registry, &mut features.skill_management, &mut features.speech_settings,
            &mut features.usage_setting, &mut features.daemon_accounts,
        ] {
            *feature = true;
        }
        state.connection = ConnectionState::Connected(info);
        state.providers = vec![crate::protocol::ProviderSnapshotEntry {
            provider: "codex".into(), label: Some("Codex".into()), enabled: Some(true), ..Default::default()
        }];
        state.daemon_config = Some(serde_json::from_value(json!({
            "agentProfiles": [], "agentShell": null, "appendSystemPrompt": "", "autoArchiveAfterMerge": false,
            "defaultSystemPrompt": true, "enableTerminalAgentHooks": false, "idleRuntimeCleanup": true,
            "resumeOnStartup": true, "resumePrompt": "", "usage": {"enabled": true}, "tools": {"enabled": true},
            "metadataGeneration": {"instructions": ""}, "workspaceSandbox": {"mode": "auto"},
            "git": {"maxProcessConcurrency": 4, "maxProcessesPerSecond": 8, "useUgit": false},
            "worktrees": {"root": "/work/trees"},
            "features": {"dictation": {"enabled": true, "stt": {"provider": "local"}}, "voiceMode": {"enabled": true}},
        })).unwrap());
        state.plugins = serde_json::from_value(json!([
            {"id": "agent-freeze", "status": "disabled"}, {"id": "shared-board", "status": "disabled"},
        ])).unwrap();
        state.voice_models.loaded = true;
        state.voice_models.models = vec![crate::protocol::LocalSpeechModel {
            id: "gguf-cohere-transcribe-2.0-nano-q8".into(), kind: "stt".into(), label: "Cohere".into(),
            is_default: true, status: "installed".into(), ..Default::default()
        }];
        state.daemon_control = daemon_control::tests::seeded_state(true);
        (ctx, state)
    }

    pub(super) struct Shown {
        pub texts: Vec<String>,
        pub nodes: Vec<(egui::accesskit::Role, String, Rect)>,
    }

    /// One frame of the Settings screen on its own, tall enough for every page.
    pub(super) fn show_screen(ctx: &egui::Context, state: &mut AppState, width: f32) -> Shown {
        fn collect(shape: &egui::Shape, texts: &mut Vec<String>) {
            match shape {
                egui::Shape::Text(text) => texts.push(text.galley.text().to_owned()),
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| collect(shape, texts)),
                _ => {}
            }
        }
        let p = state.palette;
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 9000.0))),
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| {
            crate::ui::ping::begin_frame(ui.ctx(), 0.0);
            egui::CentralPanel::default().show(ui, |ui| crate::ui::settings_view::show_settings(ui, state, &p));
        });
        let tree = output.platform_output.accesskit_update.take().unwrap();
        let mut texts = Vec::new();
        output.shapes.iter().for_each(|clipped| collect(&clipped.shape, &mut texts));
        output.drop_without_applying_deltas();
        let nodes = tree.nodes.iter().filter_map(|(_, node)| {
            let bounds = node.bounds()?;
            let [min, max] = [(bounds.x0, bounds.y0), (bounds.x1, bounds.y1)].map(|(x, y)| Pos2::new(x as f32, y as f32));
            Some((node.role(), node.label()?.to_owned(), Rect::from_min_max(min, max)))
        });
        Shown { texts, nodes: nodes.collect() }
    }

    #[test]
    fn every_target_marks_its_control_or_the_title_of_its_page() {
        let (ctx, mut state) = with_everything();
        let controls = CONTROLS.iter().map(|&(name, ..)| name.to_owned());
        let features = EXPERIMENTAL_FEATURES.iter().map(|feature| feature.id.to_owned());
        let pages = SettingsSection::ALL.iter().map(|section| section.label().to_ascii_lowercase().replace(' ', "_"));
        for target in controls.chain(features).chain(pages).map(|name| format!("settings.{name}")) {
            state.config.settings_level = SettingsLevel::Simple;
            assert!(open_section_for_target(&target, &mut state.config.settings_level), "{target}");
            let (section, level) = find_target(&target).unwrap();
            // The page comes from the cache once the target is set.
            for _ in 0..2 {
                show_screen(&ctx, &mut state, 1100.0);
            }
            assert_eq!(recall::<SettingsSection>(SECTION_KEY), Some(section), "{target}");
            assert_eq!(state.config.settings_level, level, "{target}");
            crate::ui::ping::trigger(&ctx, target.as_str(), None);
            show_screen(&ctx, &mut state, 1100.0);
            assert!(crate::ui::ping::has_visible_rect(&ctx), "nothing marks {target}");
            crate::ui::ping::clear(&ctx);
        }
    }

    #[test]
    fn a_link_to_a_page_raises_the_level_and_unfolds_its_name() {
        let (ctx, mut state) = with_everything();
        for section in SettingsSection::ALL {
            state.config.settings_level = SettingsLevel::Simple;
            crate::session::remember_flag(section.category().0, true);
            open_section(section);
            let shown = show_screen(&ctx, &mut state, 1100.0);
            assert_eq!(state.config.settings_level, section.minimum(), "{section:?}");
            let is_listed = |(role, label, _): &(egui::accesskit::Role, String, Rect)| {
                *role == egui::accesskit::Role::Tab && label.starts_with(section.label())
            };
            assert!(shown.nodes.iter().any(is_listed), "{section:?}");
            // Only the link raises it: the level can be lowered on the page afterwards.
            state.config.settings_level = SettingsLevel::Simple;
            show_screen(&ctx, &mut state, 1100.0);
            assert_eq!(state.config.settings_level, SettingsLevel::Simple, "{section:?}");
        }
    }

    #[test]
    fn no_switch_is_on_two_pages_and_every_page_fits_a_narrow_window() {
        let (ctx, mut state) = with_everything();
        state.config.settings_level = SettingsLevel::Experimental;
        let mut seen: HashMap<String, SettingsSection> = HashMap::new();
        for section in SettingsSection::ALL {
            open_section(section);
            for _ in 0..2 {
                show_screen(&ctx, &mut state, 1100.0);
            }
            for (role, label, _) in show_screen(&ctx, &mut state, 1100.0).nodes {
                // The switches of the sidebar show or hide a row with the name of its tool. Bug reports turns
                // its plugin on and off on its own page too.
                let is_listed = section == SettingsSection::Sidebar || label == "Bug reports";
                if role == egui::accesskit::Role::CheckBox && !is_listed {
                    let other = seen.insert(label.clone(), section);
                    assert!(other.is_none_or(|other| other == section), "{label} is in {other:?} and {section:?}");
                }
            }
            for _ in 0..2 {
                show_screen(&ctx, &mut state, 360.0);
            }
            for (_, label, rect) in show_screen(&ctx, &mut state, 360.0).nodes {
                assert!(rect.right() <= 361.0, "{label} in {section:?} ends at {}", rect.right());
            }
        }
        assert!(seen.len() > 50, "{}", seen.len());
    }

    #[test]
    fn the_level_selector_offers_four_levels_and_says_what_each_adds() {
        let (ctx, mut state) = with_everything();
        for level in SettingsLevel::ALL {
            state.config.settings_level = level;
            let shown = show_screen(&ctx, &mut state, 1100.0);
            for name in ["Simple", "Standard", "Expert", "Experimental"] {
                assert!(shown.nodes.iter().any(|(_, label, _)| label == name), "{name} at {level:?}");
            }
            assert!(shown.texts.iter().any(|text| text.starts_with(level.description())), "{level:?}");
        }
    }

    #[test]
    fn the_default_agent_changes_what_a_new_chat_starts_with() {
        let (_, mut state) = with_everything();
        state.new_workspace.provider = "claude".into();
        state.new_workspace.mode_id = Some("plan".into());
        let mut choice = state.new_workspace.agent_choice();
        choice.model = Some("opus".into());
        state.new_workspace.choose_agent(choice);
        assert_eq!(state.new_workspace.mode_id.as_deref(), Some("plan"), "the same agent keeps its mode");
        state.new_workspace.choose_agent(ModelChoice { provider: "codex".into(), ..Default::default() });
        let draft = &state.new_workspace;
        assert_eq!((draft.provider.as_str(), &draft.model, &draft.mode_id), ("codex", &None, &None));
    }

    #[test]
    fn ugit_warning_is_accessible_when_the_git_toggle_is_enabled() {
        for enabled in [None, Some(false), Some(true)] {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            let mut config = crate::protocol::DaemonConfig {
                git: Some(crate::protocol::GitSettings { use_ugit: enabled, ..Default::default() }),
                ..Default::default()
            };
            let mut drafts = daemon_settings::Drafts::default();
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(680.0, 800.0))),
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                let view = DaemonView {
                    features: Default::default(), saving: false, connected: true, supports_profiles: false,
                    profile_controls: None, config: Some(&mut config), providers: &mut [], drafts: &mut drafts,
                };
                show_git_section(ui, &Palette::for_theme(ThemeKind::Light), "", view, &mut SettingsAction::default());
            });
            let tree = output.platform_output.accesskit_update.take().unwrap();
            output.drop_without_applying_deltas();
            assert_eq!(tree.nodes.iter().any(|(_, node)| {
                node.label() == Some(UGIT_WARNING) || node.value() == Some(UGIT_WARNING)
            }), enabled == Some(true));
        }
    }

    #[test]
    fn preview_privacy_is_available_at_simple_level() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut config = AppConfig::default();
        config.settings_level = SettingsLevel::Simple;
        let mut action = SettingsAction::default();
        let mut frame = |events| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(680.0, 800.0))),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                show_notifications_section(ui, &mut config, &Palette::for_theme(ThemeKind::Light), &mut action);
            });
            let tree = output.platform_output.accesskit_update.take().unwrap();
            output.drop_without_applying_deltas();
            tree.nodes.into_iter().find_map(|(_, node)| {
                (node.label() == Some("Hide notification previews")).then(|| node.bounds().unwrap())
            })
        };
        let rect = frame(Vec::new()).unwrap();
        let pos = Pos2::new((rect.x0 + rect.x1) as f32, (rect.y0 + rect.y1) as f32) * 0.5;
        frame(vec![egui::Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            frame(vec![egui::Event::PointerButton {
                pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE,
            }]);
        }
        assert!(config.alerts.hide_previews && action.config_changed);
    }

    #[test]
    fn every_page_has_its_level_and_category() {
        use SettingsLevel::{Expert, Simple, Standard};
        use SettingsSection::{
            Agents, Animations, Appearance, TimelineTasks, BugReports, Budgets, Chat, Connection, Doctor, Git, Keybindings,
            LocalDaemon, Manager, Mcp, Notifications, Performance, Plugins, Sidebar, Skills, Typography, Updates, Voice,
        };
        let config: AppConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(config.settings_level, Standard);
        let pages = [
            (Simple, "Display", &[Appearance, Typography][..]),
            (Standard, "Display", &[Animations, Sidebar, Keybindings]),
            (Simple, "Conversations", &[Chat, Notifications]),
            (Standard, "Conversations", &[TimelineTasks, Voice]),
            (Standard, "Agent workflow", &[Agents, Manager, Skills, Plugins, Mcp, Budgets]),
            (Expert, "Agent workflow", &[Git]),
            (Standard, "Hosts", &[Connection, LocalDaemon]),
            (Simple, "System", &[Updates]),
            (Standard, "System", &[BugReports]),
            (Expert, "System", &[Performance, Doctor]),
            (SettingsLevel::Experimental, "System", &[SettingsSection::Experimental]),
        ];
        let listed = pages.iter().flat_map(|&(level, category, sections)| sections.iter().map(move |&s| (s, level, category)));
        let actual = SettingsSection::ALL.map(|section| (section, section.minimum(), section.category().1));
        assert!(listed.eq(actual), "{actual:?}");
        // A level adds pages to those of the level below.
        let mut shown = Vec::new();
        for level in SettingsLevel::ALL {
            let pages: Vec<_> = SettingsSection::visible(level).collect();
            assert!(shown.iter().all(|section| pages.contains(section)) && pages.len() > shown.len(), "{level:?}");
            shown = pages;
        }
        assert_eq!(shown, SettingsSection::ALL);
        // No two pages look alike on the left, and the pages of a category follow each other.
        for (at, section) in SettingsSection::ALL.iter().enumerate() {
            for other in &SettingsSection::ALL[at + 1..] {
                assert_ne!(section.label(), other.label());
                assert_ne!(section.icon(), other.icon(), "{section:?} {other:?}");
            }
        }
        assert_eq!(SettingsSection::ALL.chunk_by(|a, b| a.category() == b.category()).count(), 5);
    }

    #[test]
    fn names_from_older_versions_still_open_their_page() {
        for section in SettingsSection::ALL {
            assert_eq!(SettingsSection::named(section.label()), Some(section));
            let saved = serde_json::to_string(&section).unwrap();
            assert_eq!(serde_json::from_str::<SettingsSection>(&saved).unwrap(), section);
        }
        for (name, section) in [
            ("timeline_tasks", SettingsSection::TimelineTasks), ("Timeline Tasks", SettingsSection::TimelineTasks),
            ("typography", SettingsSection::Typography), ("fonts", SettingsSection::Typography),
            ("animations", SettingsSection::Animations), ("motion", SettingsSection::Animations),
            ("keybindings", SettingsSection::Keybindings), ("shortcuts", SettingsSection::Keybindings),
            ("local_daemon", SettingsSection::LocalDaemon), ("daemon", SettingsSection::LocalDaemon),
            ("hosts", SettingsSection::Connection), ("providers", SettingsSection::Agents),
            ("bug_reports", SettingsSection::BugReports), ("bug-reports", SettingsSection::BugReports),
        ] {
            assert_eq!(SettingsSection::named(name), Some(section), "{name}");
        }
        for saved in ["TimelineTasks", "Typography", "Keybindings", "LocalDaemon", "BugReports"] {
            assert!(serde_json::from_str::<SettingsSection>(&format!("\"{saved}\"")).is_ok(), "{saved}");
        }
        assert_eq!(SettingsSection::named("nowhere"), None);
    }

    /// The guide of the Manager plugin sends the model to these pages and controls.
    #[test]
    fn the_manager_guide_points_at_pages_and_controls_that_exist() {
        let source = include_str!("../../bundled-plugins/manager/server/settings-guide.ts");
        let (_, list) = source.split_once("SETTINGS_GUIDE_CATALOG").unwrap();
        let mut named = Vec::new();
        for entry in list.split("\n  {\n").skip(1) {
            let value = |key: &str| {
                let line = entry.lines().find_map(|line| line.trim().strip_prefix(key)).unwrap_or_else(|| panic!("{key} {entry}"));
                line.trim().trim_end_matches(',').strip_prefix('"').and_then(|text| text.strip_suffix('"')).map(str::to_owned)
            };
            let Some(section) = value("settingsSection:") else { continue };
            let section = SettingsSection::named(&section).unwrap_or_else(|| panic!("no page {section}"));
            let target = value("pingTarget:").unwrap_or_else(|| panic!("{section:?} has no target"));
            if target.starts_with("settings.") {
                assert_eq!(find_target(&target).unwrap_or_else(|| panic!("no target {target}")).0, section, "{target}");
            }
            named.push(section);
        }
        for section in SettingsSection::ALL {
            assert!(named.contains(&section), "the guide leaves out {section:?}");
        }
    }

    #[test]
    fn the_section_names_stay_in_view() {
        let names = |top: f32| Rect::from_min_size(Pos2::new(0.0, top), Vec2::new(NAV_WIDTH, 400.0));
        let window = |height: f32| Rect::from_min_size(Pos2::new(0.0, 40.0), Vec2::new(900.0, height));
        assert_eq!(nav_top(names(120.0), window(700.0)), 120.0);
        assert_eq!(nav_top(names(-300.0), window(700.0)), 40.0 + NAV_MARGIN);
        // Too many for the window: the last one stays at the bottom.
        assert_eq!(nav_top(names(-10.0), window(420.0)), 36.0);
        assert_eq!(nav_top(names(50.0), window(420.0)), 50.0);
        assert_eq!(nav_top(names(-300.0), window(420.0)), 36.0);
        // It moves on without a jump from the height at which they just fit.
        assert_eq!(nav_top(names(-300.0), window(448.0)), 40.0 + NAV_MARGIN);
    }

    #[test]
    fn open_links_settings_navigates_to_chat_and_focuses_control_at_simple_level() {
        let ctx = egui::Context::default();
        let p = Palette::for_theme(crate::theme::ThemeKind::Light);
        let mut config = AppConfig::default();
        config.settings_level = SettingsLevel::Simple;
        remember(SECTION_KEY, SettingsSection::Appearance);

        request_open_links_settings(&ctx);
        assert!(take_open_links_settings(&ctx));
        assert!(!take_open_links_settings(&ctx));
        assert_eq!(recall::<SettingsSection>(SECTION_KEY), Some(SettingsSection::Chat));

        let mut action = SettingsAction::default();
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0))),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                show_chat_section(ui, &mut config, &p, &mut action);
            });
        });
        out.textures_delta.clear();
        assert!(
            ctx.memory(|m| m.focused().is_some()),
            "Open links in control should receive focus when opened from link context menu"
        );
        let has_text = |needle: &str| {
            fn find(shape: &egui::Shape, needle: &str) -> bool {
                match shape {
                    egui::Shape::Text(text) => text.galley.text() == needle,
                    egui::Shape::Vec(shapes) => shapes.iter().any(|s| find(s, needle)),
                    _ => false,
                }
            }
            out.shapes.iter().any(|c| find(&c.shape, needle))
        };
        assert!(has_text("Links"));
        assert!(has_text("Open links in"));
        assert!(has_text("Built-in browser"));
        assert!(has_text("External browser"));
    }

    #[test]
    fn clipped_theme_cards_keep_their_space_without_painting_labels() {
        let ctx = egui::Context::default();
        let p = Palette::for_theme(ThemeKind::Light);
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.set_clip_rect(Rect::from_min_size(ui.cursor().min, Vec2::new(180.0, 105.0)));
            let card = |ui: &mut Ui, name| theme_choice(ui, name, false, 160.0, &p, |_, _| {});
            let first = card(ui, "Shown");
            ui.add_space(40.0);
            let second = card(ui, "Clipped");
            assert_eq!(first.rect.size(), second.rect.size());
            assert_ne!(first.id, second.id);
        });
        out.textures_delta.clear();
        let labels: Vec<_> = out.shapes.iter().filter_map(|s| match &s.shape {
            egui::Shape::Text(t) => Some(t.galley.text()),
            _ => None,
        }).collect();
        assert_eq!(labels, ["Shown"]);
    }

    #[test]
    fn appearance_section_renders_terminal_style_presets_at_simple_level() {
        let ctx = egui::Context::default();
        let p = Palette::for_theme(ThemeKind::Light);
        let mut config = AppConfig::default();
        config.settings_level = SettingsLevel::Simple;
        let mut action = SettingsAction::default();
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 2000.0))),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                show_appearance_section(ui, &mut config, &p, &[], &mut action);
            });
        });
        out.textures_delta.clear();
        let has_text = |needle: &str| {
            fn find(shape: &egui::Shape, needle: &str) -> bool {
                match shape {
                    egui::Shape::Text(text) => text.galley.text().contains(needle),
                    egui::Shape::Vec(shapes) => shapes.iter().any(|s| find(s, needle)),
                    _ => false,
                }
            }
            out.shapes.iter().any(|c| find(&c.shape, needle))
        };
        assert!(has_text("Terminal style"));
        assert!(!has_text("Spellcheck") && !has_text("VSync"), "they have pages of their own");
        assert!(!has_text("Window titlebar"), "needs Standard");
        for preset in TerminalTheme::ALL {
            assert!(
                has_text(preset.label()),
                "missing terminal style preset label: {}",
                preset.label()
            );
        }
    }

    #[test]
    fn theme_cards_stand_under_the_heading_of_their_group() {
        let ctx = egui::Context::default();
        let p = Palette::for_theme(ThemeKind::Light);
        let mut config = AppConfig::default();
        let plugins: Vec<_> = (0..13)
            .map(|i| {
                let name = format!("Extra {i}");
                ("extra".to_owned(), AotPluginTheme { id: name.clone(), name, appearance: "dark".into(), ..Default::default() })
            })
            .collect();
        for (plugins, width) in [(&plugins[..], 900.0), (&plugins[..], 400.0), (&[][..], 900.0)] {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 6000.0))),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    show_appearance_section(ui, &mut config, &p, plugins, &mut SettingsAction::default());
                });
            });
            out.textures_delta.clear();
            let texts: Vec<_> = out.shapes.iter().filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some((text.galley.text().to_owned(), text.pos.y)),
                _ => None,
            }).collect();
            let mut last = 0.0;
            for (group, themes) in crate::theme_list::sections(plugins.iter().map(|(_, theme)| theme)) {
                for name in group.map(|group| group.label()).into_iter().chain(themes.iter().map(|theme| theme.name())) {
                    let below = |(text, y): &&(String, f32)| text == name && *y >= last;
                    last = texts.iter().find(below).unwrap_or_else(|| panic!("{name} is not below {last}: {texts:?}")).1;
                }
            }
            assert_eq!(texts.iter().any(|(text, _)| text == "Plugins"), !plugins.is_empty());
            assert!(!texts.iter().any(|(text, _)| text == "Accessibility") || ThemeKind::ALL.iter()
                .any(|kind| kind.group() == Some(crate::theme_list::ThemeGroup::Accessibility)));
        }
    }

    #[test]
    fn experimental_section_persists_and_deserializes_backwards_compatibly() {
        // Legacy section names continue to deserialize.
        assert_eq!(
            serde_json::from_str::<SettingsSection>("\"Appearance\"").unwrap(),
            SettingsSection::Appearance
        );
        assert_eq!(
            serde_json::from_str::<SettingsSection>("\"Plugins\"").unwrap(),
            SettingsSection::Plugins
        );
        // New Experimental section round-trips cleanly.
        let encoded = serde_json::to_string(&SettingsSection::Experimental).unwrap();
        assert_eq!(
            serde_json::from_str::<SettingsSection>(&encoded).unwrap(),
            SettingsSection::Experimental
        );
        // Unknown persisted section names fall back cleanly without panicking.
        assert!(serde_json::from_str::<SettingsSection>("\"UnknownFutureSection\"").is_err());
        open_experimental_section();
        assert_eq!(recall::<SettingsSection>(SECTION_KEY), Some(SettingsSection::Experimental));
    }

    #[test]
    fn experimental_section_renders_at_experimental_level_and_toggles_and_resets() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let p = Palette::for_theme(ThemeKind::Light);
        let mut config = AppConfig::default();
        config.settings_level = SettingsLevel::Experimental;
        let mut time = 0.0;

        let run_frame = |ctx: &egui::Context,
                         config: &mut AppConfig,
                         time: &mut f64,
                         events: Vec<egui::Event>|
         -> (SettingsAction, Vec<(String, Pos2)>, Vec<String>) {
            *time += 0.1;
            let mut action = SettingsAction::default();
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(820.0, 4000.0))),
                time: Some(*time),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let aot = AotPluginHost::default();
                    let (gallery, logs) = (crate::plugins::Gallery::default(), HashMap::new());
                    let board: PluginListItem =
                        serde_json::from_value(json!({"id": "shared-board", "enabled": false, "status": "disabled"})).unwrap();
                    let plugins = PluginsView {
                        connected: true, manager_install: None, repo_host: None, workspace_folder: None, gallery: &gallery,
                        features: Default::default(), plugins: &[board], catalog: &[], logs: &logs, aot: &aot,
                    };
                    show_experimental_section(ui, config, &p, &Default::default(), plugins, &mut action);
                });
            });
            let update = out
                .platform_output
                .accesskit_update
                .take()
                .expect("accesskit nodes");
            let mut texts = Vec::new();
            fn collect_text(shape: &egui::Shape, texts: &mut Vec<String>) {
                match shape {
                    egui::Shape::Text(text) => texts.push(text.galley.text().to_owned()),
                    egui::Shape::Vec(shapes) => {
                        for s in shapes {
                            collect_text(s, texts);
                        }
                    }
                    _ => {}
                }
            }
            for c in &out.shapes {
                collect_text(&c.shape, &mut texts);
            }
            out.textures_delta.clear();
            let controls = update
                .nodes
                .iter()
                .filter_map(|(_, node)| {
                    let bounds = node.bounds()?;
                    let center = Pos2::new(
                        (bounds.x0 + bounds.x1) as f32 * 0.5,
                        (bounds.y0 + bounds.y1) as f32 * 0.5,
                    );
                    Some((node.label()?.to_owned(), center))
                })
                .collect();
            (action, controls, texts)
        };

        let click = |ctx: &egui::Context,
                     config: &mut AppConfig,
                     time: &mut f64,
                     controls: &[(String, Pos2)],
                     label: &str|
         -> (SettingsAction, Vec<(String, Pos2)>, Vec<String>) {
            let pos = controls
                .iter()
                .find(|(name, _)| name == label)
                .unwrap_or_else(|| panic!("missing control {label:?} in {controls:?}"))
                .1;
            *time += 1.0;
            run_frame(ctx, config, time, vec![egui::Event::PointerMoved(pos)]);
            let _ = run_frame(
                ctx,
                config,
                time,
                vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
            let (mut action, _, _) = run_frame(
                ctx,
                config,
                time,
                vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
            let (follow, controls, texts) = run_frame(ctx, config, time, Vec::new());
            action.config_changed |= follow.config_changed;
            if action.plugin_action.is_none() {
                action.plugin_action = follow.plugin_action;
            }
            (action, controls, texts)
        };

        let (_, controls, texts) = run_frame(&ctx, &mut config, &mut time, Vec::new());
        assert!(texts.iter().any(|t| t.starts_with("Opt-in features under active development")));
        assert!(texts.iter().any(|t| t == "Experimental"));
        assert!(
            !controls
                .iter()
                .any(|(name, _)| name == "Turn all off"),
            "Reset button should be hidden when no experimental features are enabled"
        );
        let initial_fp = experimental_state_fingerprint(&config);
        assert_eq!(initial_fp, 0);
        let badges = texts.iter().filter(|text| *text == "Experimental").count();
        assert_eq!(badges, 1 + EXPERIMENTAL_FEATURES.len() + EXPERIMENTAL_DAEMON_PLUGINS.len(), "the title and a badge each");
        for risk in EXPERIMENTAL_FEATURES.iter().map(|f| f.risk).chain(EXPERIMENTAL_DAEMON_PLUGINS.iter().map(|plugin| plugin.3)) {
            assert!(!risk.is_empty() && texts.iter().any(|text| text == risk), "{risk}");
        }
        assert!(texts.iter().any(|text| text == "Not installed"), "Agent Freeze");

        // A plugin of the daemon is turned on there.
        let (action, controls, _) = click(&ctx, &mut config, &mut time, &controls, "Shared Board");
        assert!(!action.config_changed);
        assert!(matches!(action.plugin_action, Some(PluginAction::SetEnabled(id, true)) if id == "shared-board"));

        // Turn compiled plugins on.
        let (action, controls, texts) =
            click(&ctx, &mut config, &mut time, &controls, "Compiled plugins");
        assert!(action.config_changed);
        assert!(config.experimental_aot_plugins);
        assert_ne!(experimental_state_fingerprint(&config), initial_fp);
        assert!(controls
            .iter()
            .any(|(name, _)| name == "Turn all off"));

        // The plugin catalog is fetched once it is on.
        let (action, controls, texts) = click(
            &ctx,
            &mut config,
            &mut time,
            &controls,
            "Plugin catalog",
        );
        assert!(action.config_changed);
        assert!(config.experimental_plugin_catalog);
        assert!(matches!(action.plugin_action, Some(PluginAction::FetchCatalog)));

        let (action, controls, texts) = click(&ctx, &mut config, &mut time, &controls, "Run agents in microVMs");
        assert!(action.config_changed && config.microvm.enabled);
        assert!(texts.iter().any(|t| t == "Workspace"));
        assert!(texts.iter().any(|t| t == "Network"));
        assert!(controls.iter().any(|(name, _)| name == "Recheck"));
        assert!(texts.iter().any(|t| t.contains("hidden workspace files such as .env")));
        for check in ["smolvm binary", "smolvm runtime", "Hardware virtualization", "Hypervisor access"] {
            assert!(texts.iter().any(|t| t.contains(check)), "missing {check}");
        }
        assert!(!config.experimental_resource_qos && !config.auto_optimize);
        let (action, controls, texts) = click(&ctx, &mut config, &mut time, &controls, "Auto-optimize");
        assert!(action.config_changed && config.experimental_resource_qos);
        assert!(!config.auto_optimize);
        config.auto_optimize = true;
        assert_eq!(enabled_experimental_count(&config), 4);
        let (_, controls, _) = run_frame(&ctx, &mut config, &mut time, Vec::new());

        let round_trip: AppConfig =
            serde_json::from_str(&serde_json::to_string(&config).unwrap()).unwrap();
        assert!(round_trip.experimental_aot_plugins);
        assert!(round_trip.experimental_plugin_catalog);
        assert!(round_trip.microvm.enabled);
        assert!(round_trip.experimental_resource_qos && round_trip.auto_optimize);

        // All features are turned off only after a question.
        let (_, controls, texts) = click(&ctx, &mut config, &mut time, &controls, "Turn all off");
        assert!(texts.iter().any(|text| text == "Turn off 4 experimental features?"), "{texts:?}");
        let (action, controls, _) = click(&ctx, &mut config, &mut time, &controls, "Cancel");
        assert!(!action.config_changed && enabled_experimental_count(&config) == 4);
        let (_, controls, _) = click(&ctx, &mut config, &mut time, &controls, "Turn all off");
        let (action, controls, _) = click(&ctx, &mut config, &mut time, &controls, "Turn off");
        assert!(action.config_changed);
        assert!(!config.experimental_aot_plugins);
        assert!(!config.experimental_plugin_catalog);
        assert!(!config.microvm.enabled);
        assert!(!config.experimental_resource_qos && !config.auto_optimize);
        assert_eq!(enabled_experimental_count(&config), 0);
        assert_eq!(experimental_state_fingerprint(&config), 0);
        assert!(!controls
            .iter()
            .any(|(name, _)| name == "Turn all off"));
    }

    #[test]
    fn manager_navigation_raises_level_to_experimental() {
        let mut level = SettingsLevel::Simple;
        assert!(open_section_for_target("settings.experimental_aot_plugins", &mut level));
        assert_eq!(level, SettingsLevel::Experimental);
        assert_eq!(recall::<SettingsSection>(SECTION_KEY), Some(SettingsSection::Experimental));

        let mut level = SettingsLevel::Standard;
        assert!(open_section_by_name("experimental", &mut level));
        assert_eq!(level, SettingsLevel::Experimental);
    }

    #[test]
    fn vsync_cap_hint_explains_display_limit_when_applicable() {
        // Off: never show hint.
        assert_eq!(vsync_cap_hint(false, None, Some(120)), None);
        assert_eq!(vsync_cap_hint(false, Some(1000), None), None);

        // On with known refresh rate: show only when cap exceeds refresh or is Uncapped.
        assert_eq!(vsync_cap_hint(true, Some(60), Some(120)), None);
        assert_eq!(vsync_cap_hint(true, Some(120), Some(120)), None);
        let hint_high = vsync_cap_hint(true, Some(1000), Some(120)).expect("hint for 1000 > 120");
        assert!(hint_high.contains("120 Hz"));
        assert!(hint_high.contains("Turn off VSync"));
        let hint_uncapped = vsync_cap_hint(true, None, Some(120)).expect("hint for uncapped");
        assert!(hint_uncapped.contains("120 Hz"));

        // On with unknown refresh rate: show for Uncapped or caps above 60.
        assert_eq!(vsync_cap_hint(true, Some(30), None), None);
        assert_eq!(vsync_cap_hint(true, Some(60), None), None);
        let hint_unknown = vsync_cap_hint(true, Some(240), None).expect("hint for 240");
        assert!(hint_unknown.contains("display refresh rate"));
        assert!(vsync_cap_hint(true, None, None).is_some());
    }

    #[test]
    fn max_fps_controls_update_config_immediately() {
        let ctx = egui::Context::default();
        let p = Palette::for_theme(ThemeKind::Light);
        let mut config = AppConfig::default();
        config.max_fps = None;
        config.vsync = true;

        let run = |config: &mut AppConfig, mut events: Vec<egui::Event>, modifiers: egui::Modifiers| {
            events.insert(0, egui::Event::ModifiersChanged(modifiers));
            let mut action = SettingsAction::default();
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 3600.0))),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    action.config_changed |= performance::show(ui, config, &p);
                });
            });
            out.textures_delta.clear();
            (out.shapes, action)
        };

        let find_text = |shapes: &[egui::epaint::ClippedShape], needle: &str| -> Option<Rect> {
            fn walk(shape: &egui::Shape, needle: &str) -> Option<Rect> {
                match shape {
                    egui::Shape::Text(text) if text.galley.text() == needle => {
                        Some(text.visual_bounding_rect())
                    }
                    egui::Shape::Vec(items) => items.iter().find_map(|s| walk(s, needle)),
                    _ => None,
                }
            }
            shapes.iter().find_map(|c| walk(&c.shape, needle))
        };
        let has_text_containing = |shapes: &[egui::epaint::ClippedShape], needle: &str| -> bool {
            fn walk(shape: &egui::Shape, needle: &str) -> bool {
                match shape {
                    egui::Shape::Text(text) => text.galley.text().contains(needle),
                    egui::Shape::Vec(items) => items.iter().any(|s| walk(s, needle)),
                    _ => false,
                }
            }
            shapes.iter().any(|c| walk(&c.shape, needle))
        };
        let find_slider_track = |shapes: &[egui::epaint::ClippedShape], y_near: f32| -> Option<Rect> {
            fn walk(shape: &egui::Shape, y_near: f32) -> Option<Rect> {
                match shape {
                    egui::Shape::Rect(rect)
                        if (rect.rect.width() - 128.0).abs() < 1.0
                            && (rect.rect.center().y - y_near).abs() < 16.0 =>
                    {
                        Some(rect.rect)
                    }
                    egui::Shape::Vec(items) => items.iter().find_map(|s| walk(s, y_near)),
                    _ => None,
                }
            }
            shapes.iter().find_map(|c| walk(&c.shape, y_near))
        };
        let click = |config: &mut AppConfig, pos: Pos2, modifiers: egui::Modifiers| -> (Vec<egui::epaint::ClippedShape>, bool) {
            let press = egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers,
            };
            let release = egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers,
            };
            let (_, a1) = run(config, vec![egui::Event::PointerMoved(pos), press], modifiers);
            let (shapes, a2) = run(config, vec![egui::Event::PointerMoved(pos), release], modifiers);
            (shapes, a1.config_changed || a2.config_changed)
        };

        // Initial render shows VSync hint for Uncapped + VSync ON.
        let (shapes, _) = run(&mut config, Vec::new(), egui::Modifiers::NONE);
        assert!(has_text_containing(&shapes, "VSync limits output"));

        // 1. Click preset "120": updates config.max_fps immediately.
        let preset_120 = find_text(&shapes, "120").expect("120 preset").center();
        let (_, changed) = click(&mut config, preset_120, egui::Modifiers::NONE);
        assert!(changed);
        assert_eq!(config.max_fps, Some(120));

        // Re-render to settle Custom limit row layout.
        let (shapes, _) = run(&mut config, Vec::new(), egui::Modifiers::NONE);
        let readout = find_text(&shapes, "120 FPS").expect("120 FPS readout");
        let track = find_slider_track(&shapes, readout.center().y).expect("slider track");

        // 2. Click '-' button (immediately left of readout, right of slider track).
        let minus_pos = Pos2::new(track.right() + 8.0 + 12.0, readout.center().y);
        let (_, changed) = click(&mut config, minus_pos, egui::Modifiers::NONE);
        assert!(changed);
        assert_eq!(config.max_fps, Some(119));

        // 3. Shift-click '+' button (immediately right of readout) increments by 10.
        let (shapes, _) = run(&mut config, Vec::new(), egui::Modifiers::NONE);
        let readout = find_text(&shapes, "119 FPS").expect("119 FPS readout");
        // Readout box width is at least 48px and fits "1000 FPS"; '+' sits right of readout,
        // and Reset sits right of '+' at the right edge of the card.
        let plus_pos = Pos2::new(readout.right() + 18.0, readout.center().y);
        let (_, changed) = click(&mut config, plus_pos, egui::Modifiers::SHIFT);
        assert!(changed);
        assert_eq!(config.max_fps, Some(129));

        // 4. Drag Custom limit slider toward the left end updates config.max_fps on the drag frame.
        let drag_target = Pos2::new(track.left() + 7.0, track.center().y);
        let press = egui::Event::PointerButton {
            pos: track.center(),
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        };
        let (_, a_press) = run(&mut config, vec![egui::Event::PointerMoved(track.center()), press], egui::Modifiers::NONE);
        assert!(a_press.config_changed);
        let (_, a_drag) = run(&mut config, vec![egui::Event::PointerMoved(drag_target)], egui::Modifiers::NONE);
        assert!(a_drag.config_changed);
        assert_eq!(config.max_fps, Some(15));
        let release = egui::Event::PointerButton {
            pos: drag_target,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        };
        let (shapes, _) = run(&mut config, vec![release], egui::Modifiers::NONE);
        // At 15 FPS (<= 60), VSync hint is hidden.
        assert!(!has_text_containing(&shapes, "VSync limits output"));

        // 5. Click Reset button (right of '+' button) resets Custom limit to 60 FPS immediately.
        let reset_pos = Pos2::new(plus_pos.x + 28.0, readout.center().y);
        let (shapes, changed) = click(&mut config, reset_pos, egui::Modifiers::NONE);
        assert!(changed);
        assert_eq!(config.max_fps, Some(60));

        // 6. Click "Uncapped" preset clears config.max_fps back to None immediately.
        let uncapped_pos = find_text(&shapes, "Uncapped").expect("Uncapped preset").center();
        let (_, changed) = click(&mut config, uncapped_pos, egui::Modifiers::NONE);
        assert!(changed);
        assert_eq!(config.max_fps, None);
    }
}
