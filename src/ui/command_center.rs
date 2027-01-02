use crate::client::UiCommand;
use crate::display::{model_name, relative_time};
use crate::motion::Pill;
use crate::clipboard::write_clipboard_text;
use crate::config::{ContentWidthPreset, DensityPreset, SidebarSort};
use crate::diff_cache::with_explorer_state;
use crate::icons::{FileIcon, Icon};
use crate::keybindings::ShortcutAction;
use crate::session::kept_scroll;
use crate::state::{ActiveView, AppState, CommandScope, ExplorerTab};
use crate::plugin_aot::AotPluginTheme;
use crate::theme::{Palette, ThemeKind, icon_px, ui_font, ui_mono, ui_row};
use crate::theme_list::{ThemeGroup, ThemeGroups, ThemeRef, plugin_theme_name};
use crate::toast::Toast;
use crate::ui::explorer;
use crate::ui::tabs;
use crate::ui::theme_rows::paint_sample;
use crate::ui::widgets::{
    MenuRow, menu_row, menu_separator, Tone, cached_no_wrap_galley, dialog_backdrop, hairline, hover_fill, key_cap, key_hints,
    middle_elided_galley, paint_file_icon, paint_focus_ring, paint_hover, paint_icon, paint_spinner, paint_status_indicator,
    paint_truncated_text, paint_waiting_ring, put_line_edit, row_galley_top, scroll_into_view, selected_fill, tooltip,
    truncated_galley,
};
use egui::emath::GuiRounding as _;
use egui::{
    CornerRadius, Key, Modifiers, Pos2, Rect, Sense, Stroke, StrokeKind, TextFormat, Ui,
    Vec2, text::LayoutJob, text::TextWrapping,
};
use fastframe_fonts::Weight;
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashSet;
use std::hash::{Hash, Hasher};
use std::sync::Arc;
use crate::time::Duration;

pub(crate) mod spoken;
pub use super::transcript_search::ConversationSearch;
use super::transcript_search::{Hit, id_score, open_hit, search_conversations};

const PANEL_WIDTH: f32 = 660.0;
/// Page Up/Down step size in rows.
const PAGE: usize = 8;
const PANEL_MAX_HEIGHT: f32 = 540.0;
const SEARCH_HEIGHT: f32 = 44.0;
const SCOPE_BAR_HEIGHT: f32 = 30.0;
const FOOTER_HEIGHT: f32 = 32.0;
const LIST_PAD: f32 = 8.0;
/// Room between the last text of a row and the right edge of the row.
const ROW_PAD_RIGHT: f32 = 10.0;
const CONVERSATION_SECTION: &str = "Conversations";
const SECTION_HEADER_HEIGHT: f32 = 24.0;
const SECTION_GAP: f32 = 8.0;

fn result_row_height(section: &str) -> f32 {
    ui_row(if section == CONVERSATION_SECTION { 52.0 } else { 34.0 })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Command {
    NewWorkspace,
    NewAgentInWorkspace,
    AddProject,
    StopAgent,
    TogglePinWorkspace,
    CloseTab,
    CloseOtherTabs,
    ReopenClosedTabs,
    NewTabGroup,
    RemoveTabFromGroup,
    SplitHorizontal,
    SplitVertical,
    SplitWithTerminal,
    SplitWithBrowser,
    SplitWithCua,
    ToggleMaximizePane,
    CloseSplitPane,
    UnsplitAll,
    NextSplitPane,
    PrevSplitPane,
    ToggleBroadcastAll,
    BroadcastSplitPanes,
    ClearBroadcast,
    CopyWorkspacePath,
    ArchiveAgent,
    ArchiveWorkspace,
    Open(Page),
    ExplorerTab(ExplorerTab),
    TerminalTabs,
    ToggleQuickTerminal,
    BrowserTabs,
    CuaDesktopTab,
    NextAttention,
    StepWorkspace { back: bool },
    NextFocusSet,
    NextTab,
    PrevTab,
    FocusComposer,
    ToggleDictation,
    ToggleSidebar,
    ToggleTasksCard,
    ToggleExplorer,
    Find,
    AnswerRequest { allow: bool },
    ToggleFocus,
    ToggleOverview,
    CycleTheme,
    ToggleZen,
    Density(DensityPreset),
    ContentWidth(ContentWidthPreset),
    SidebarSort(SidebarSort),
    ZoomIn,
    ZoomOut,
    ZoomReset,
    Refresh,
    Settings,
    ExperimentalSettings,
    SetupWizard,
    FeatureTour,
    LocalDaemonControl,
    LocalDaemonStart,
    LocalDaemonStop,
    LocalDaemonRestart,
    LocalDaemonLogs,
    LocalDaemonDoctor,
    ToggleHud,
    Stroll,
    ToggleVibeMode,
    ToggleYoloMode,
    Restart,
}

/// A screen of its own that the palette can open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Page {
    Tasks,
    Schedules,
    AgentGraph,
    Arena,
    Spydr,
    Processes,
    Skills,
    Subscriptions,
    Aliases,
    Cleanup,
    Yolo,
    Statistics,
    Map,
    Sweep,
    ImportSessions,
    BugReports,
    VisualAsk,
}

impl Page {
    pub(super) fn ordered() -> impl Iterator<Item = Self> {
        Command::ALL.into_iter().filter_map(|command| match command {
            Command::Open(page) => Some(page),
            _ => None,
        })
    }

    /// The name of the page. The command that opens it can say more.
    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::Map => "Map",
            Self::Sweep => "Sweep",
            Self::VisualAsk => "Visual Ask",
            _ => Command::Open(self).label(),
        }
    }

    pub(super) const fn icon(self) -> Icon {
        Command::Open(self).icon()
    }

    pub(super) const fn view(self) -> ActiveView {
        match self {
            Self::Tasks => ActiveView::Tasks,
            Self::Schedules => ActiveView::Schedules,
            Self::AgentGraph => ActiveView::AgentGraph,
            Self::Arena => ActiveView::Arena,
            Self::Spydr => ActiveView::Spydr,
            Self::Processes => ActiveView::Processes,
            Self::Skills => ActiveView::Skills,
            Self::Subscriptions => ActiveView::Subscriptions,
            Self::Aliases => ActiveView::Aliases,
            Self::Cleanup => ActiveView::Cleanup,
            Self::Yolo => ActiveView::Yolo,
            Self::Statistics => ActiveView::Statistics,
            Self::Map => ActiveView::Map,
            Self::Sweep => ActiveView::Sweep,
            Self::ImportSessions => ActiveView::ImportSessions,
            Self::BugReports => ActiveView::BugReports,
            Self::VisualAsk => ActiveView::VisualAsk,
        }
    }

    pub(super) fn is_available(self, state: &AppState) -> bool {
        match self {
            Self::Tasks => true,
            Self::Schedules => state.config.builtin_plugin_uis.use_schedules(),
            Self::AgentGraph => state.config.builtin_plugin_uis.use_agent_graph(),
            Self::Arena => state.config.builtin_plugin_uis.use_agent_arena(),
            Self::Skills => state.config.builtin_plugin_uis.use_skills(),
            Self::Processes => {
                state.config.builtin_plugin_uis.use_resources()
                    && (state.has_resources_view() || state.features().network_tunnel)
            }
            Self::Map => state.config.builtin_plugin_uis.use_map(),
            Self::Sweep => state.config.builtin_plugin_uis.use_sweep(),
            Self::ImportSessions => state.config.builtin_plugin_uis.use_import_sessions(),
            Self::Subscriptions => {
                state.use_builtin_subscriptions() && state.has_plugin("subscriptions")
            }
            Self::Aliases => state.use_builtin_aliases() && state.has_plugin("alias"),
            Self::Cleanup => state.use_builtin_cleanup() && state.has_plugin("cleanup"),
            Self::Yolo => state.config.builtin_plugin_uis.use_yolo(),
            Self::Spydr => state.config.builtin_plugin_uis.use_spydr(),
            Self::Statistics => state.config.builtin_plugin_uis.use_statistics(),
            Self::BugReports => state.config.builtin_plugin_uis.use_bug_reports(),
            Self::VisualAsk => state.config.builtin_plugin_uis.use_visual_ask(),
        }
    }
}

/// The menus of the menu bar in the Windows 2000 theme.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Menu {
    File,
    View,
    Go,
    Tools,
}

impl Menu {
    pub const ALL: [Self; 4] = [Self::File, Self::View, Self::Go, Self::Tools];

    pub const fn label(self) -> &'static str {
        match self {
            Self::File => "File",
            Self::View => "View",
            Self::Go => "Go",
            Self::Tools => "Tools",
        }
    }

    const fn groups(self) -> &'static [&'static [Command]] {
        match self {
            Self::File => &[
                &[Command::NewWorkspace, Command::NewAgentInWorkspace, Command::AddProject],
                &[Command::CloseTab, Command::CloseOtherTabs, Command::ReopenClosedTabs],
                &[Command::Restart],
            ],
            Self::View => &[
                &[Command::ToggleSidebar, Command::ToggleExplorer, Command::ToggleOverview, Command::ToggleFocus, Command::ToggleZen],
                &[Command::ZoomIn, Command::ZoomOut, Command::ZoomReset],
                &[Command::CycleTheme, Command::ToggleHud, Command::Refresh],
            ],
            Self::Go => &[
                &[
                    Command::Open(Page::Tasks),
                    Command::Open(Page::Schedules),
                    Command::Open(Page::Processes),
                    Command::Open(Page::Subscriptions),
                    Command::Open(Page::Aliases),
                    Command::Open(Page::Cleanup),
                ],
                &[Command::PrevTab, Command::NextTab, Command::FocusComposer],
            ],
            Self::Tools => &[
                &[Command::StopAgent, Command::TogglePinWorkspace, Command::CopyWorkspacePath],
                &[Command::ToggleYoloMode, Command::Settings],
            ],
        }
    }
}

/// Shows the commands of `menu` and runs the one that is picked. A page that is turned off has no
/// row, and a command that has nothing to act on is grey.
pub fn show_menu(ui: &mut Ui, state: &mut AppState, p: &Palette, menu: Menu) {
    let mut picked = None;
    for (i, group) in menu.groups().iter().enumerate() {
        if i > 0 {
            menu_separator(ui, p);
        }
        for &command in *group {
            let usable = command.is_available(state);
            if matches!(command, Command::Open(_)) && !usable {
                continue;
            }
            let shortcut = command.shortcut(state);
            let row = MenuRow {
                icon: Some(command.icon()),
                label: command.menu_label(state),
                shortcut: &shortcut,
                selected: command.is_checked(state),
                ..Default::default()
            };
            if ui.add_enabled_ui(usable, |ui| menu_row(ui, p, row)).inner.clicked() {
                picked = Some(command);
            }
        }
    }
    if let Some(command) = picked {
        run(ui.ctx(), state, Item::Command(command));
    }
}

impl Command {
    const ALL: [Self; 89] = [
        Self::NewWorkspace,
        Self::NewAgentInWorkspace,
        Self::AddProject,
        Self::StopAgent,
        Self::TogglePinWorkspace,
        Self::CloseTab,
        Self::CloseOtherTabs,
        Self::ReopenClosedTabs,
        Self::NewTabGroup,
        Self::RemoveTabFromGroup,
        Self::SplitHorizontal,
        Self::SplitVertical,
        Self::SplitWithTerminal,
        Self::SplitWithBrowser,
        Self::SplitWithCua,
        Self::ToggleMaximizePane,
        Self::CloseSplitPane,
        Self::UnsplitAll,
        Self::NextSplitPane,
        Self::PrevSplitPane,
        Self::ToggleBroadcastAll,
        Self::BroadcastSplitPanes,
        Self::ClearBroadcast,
        Self::CopyWorkspacePath,
        Self::ArchiveAgent,
        Self::ArchiveWorkspace,
        Self::Open(Page::Tasks),
        Self::Open(Page::Schedules),
        Self::Open(Page::Spydr),
        Self::Open(Page::VisualAsk),
        Self::Open(Page::Arena),
        Self::Open(Page::Skills),
        Self::Open(Page::Aliases),
        Self::Open(Page::AgentGraph),
        Self::Open(Page::Map),
        Self::Open(Page::Processes),
        Self::Open(Page::Statistics),
        Self::Open(Page::Subscriptions),
        Self::Open(Page::ImportSessions),
        Self::Open(Page::Sweep),
        Self::Open(Page::Cleanup),
        Self::Open(Page::Yolo),
        Self::Open(Page::BugReports),
        Self::StepWorkspace { back: true },
        Self::StepWorkspace { back: false },
        Self::NextFocusSet,
        Self::ExplorerTab(ExplorerTab::Files),
        Self::ExplorerTab(ExplorerTab::Changes),
        Self::ExplorerTab(ExplorerTab::Tasks),
        Self::ExplorerTab(ExplorerTab::Disk),
        Self::ExplorerTab(ExplorerTab::Processes),
        Self::ExplorerTab(ExplorerTab::Subagents),
        Self::ExplorerTab(ExplorerTab::Board),
        Self::ExplorerTab(ExplorerTab::Sortie),
        Self::ExplorerTab(ExplorerTab::Cua),
        Self::ExplorerTab(ExplorerTab::Memory),
        Self::TerminalTabs,
        Self::ToggleQuickTerminal,
        Self::BrowserTabs,
        Self::CuaDesktopTab,
        Self::NextAttention,
        Self::NextTab,
        Self::PrevTab,
        Self::FocusComposer,
        Self::ToggleDictation,
        Self::ToggleSidebar,
        Self::ToggleTasksCard,
        Self::ToggleExplorer,
        Self::Find,
        Self::ToggleFocus,
        Self::ToggleOverview,
        Self::CycleTheme,
        Self::ToggleZen,
        Self::Density(DensityPreset::Compact),
        Self::Density(DensityPreset::Default),
        Self::Density(DensityPreset::Comfortable),
        Self::ContentWidth(ContentWidthPreset::Narrow),
        Self::ContentWidth(ContentWidthPreset::Default),
        Self::ContentWidth(ContentWidthPreset::Wide),
        Self::ContentWidth(ContentWidthPreset::Full),
        Self::SidebarSort(SidebarSort::StatusPriority),
        Self::SidebarSort(SidebarSort::UpdatedAt),
        Self::SidebarSort(SidebarSort::CreatedAt),
        Self::SidebarSort(SidebarSort::AlphabeticalAsc),
        Self::SidebarSort(SidebarSort::AlphabeticalDesc),
        Self::ZoomIn,
        Self::ZoomOut,
        Self::ZoomReset,
        Self::Refresh,
    ];

    /// Secondary system commands appended after primary commands.
    const SYSTEM: [Self; 15] = [
        Self::Settings,
        Self::ExperimentalSettings,
        Self::SetupWizard,
        Self::FeatureTour,
        Self::LocalDaemonControl,
        Self::LocalDaemonStart,
        Self::LocalDaemonStop,
        Self::LocalDaemonRestart,
        Self::LocalDaemonLogs,
        Self::LocalDaemonDoctor,
        Self::ToggleHud,
        Self::Stroll,
        Self::ToggleVibeMode,
        Self::ToggleYoloMode,
        Self::Restart,
    ];

    fn all_commands() -> impl Iterator<Item = Self> {
        Self::ALL.into_iter().chain(Self::SYSTEM)
    }

    /// Whether the command has to be chosen twice. One Enter too many should not archive work or
    /// restart the window.
    const fn asks_first(self) -> bool {
        matches!(self, Self::ArchiveAgent | Self::ArchiveWorkspace | Self::Restart)
    }

    fn is_available(self, state: &AppState) -> bool {
        match self {
            Self::LocalDaemonStart | Self::LocalDaemonStop | Self::LocalDaemonRestart => {
                !standard_local_daemon(state)
            }
            Self::Open(page) => page.is_available(state),
            Self::ExplorerTab(ExplorerTab::Subagents) => state.selected_subagent_count() > 0,
            Self::ExplorerTab(ExplorerTab::Board) => state.features().workspace_board,
            Self::ExplorerTab(ExplorerTab::Sortie) => state.sortie_available(),
            Self::ExplorerTab(ExplorerTab::Cua) => state.cua_available(),
            Self::ExplorerTab(ExplorerTab::Memory) => state.manager_available(),
            Self::ToggleYoloMode => state.config.builtin_plugin_uis.use_yolo(),
            Self::ToggleQuickTerminal => super::quick_terminal::is_usable(state),
            Self::Stroll => !state.config.zen_mode,
            Self::ToggleTasksCard => state.config.timeline_tasks.enabled,
            Self::NewAgentInWorkspace | Self::TogglePinWorkspace | Self::ArchiveWorkspace => {
                state.selected_workspace_id.is_some()
            }
            Self::StopAgent => state
                .selected_agent_id
                .as_ref()
                .and_then(|id| state.agents.get(id))
                .is_some_and(|a| a.snapshot.is_running()),
            Self::CloseTab => {
                matches!(
                    state.active_view,
                    ActiveView::Spydr | ActiveView::Cua | ActiveView::Browser
                ) || state.selected_agent_id.is_some()
            }
            Self::ArchiveAgent | Self::NewTabGroup => {
                state.selected_agent_id.is_some()
            }
            Self::RemoveTabFromGroup => state
                .selected_agent_id
                .as_deref()
                .is_some_and(|id| state.tab_groups.group_of(id).is_some()),
            Self::SplitHorizontal | Self::SplitVertical => {
                state.selected_agent_id.is_some()
                    || state.is_split()
                    || matches!(state.active_view, ActiveView::Terminal | ActiveView::Browser)
                    || (state.active_view == ActiveView::Cua && state.cua_available())
            }
            Self::CuaDesktopTab => {
                matches!(state.connection, crate::state::ConnectionState::Connected(_))
            }
            Self::SplitWithTerminal => {
                cfg!(hexu_ui_ghostty)
                    && matches!(state.connection, crate::state::ConnectionState::Connected(_))
                    && state.selected_directory().is_some()
            }
            Self::SplitWithBrowser => state.browser.handle.is_some(),
            Self::SplitWithCua => state.cua_available(),
            Self::ToggleMaximizePane
            | Self::CloseSplitPane
            | Self::UnsplitAll
            | Self::NextSplitPane
            | Self::PrevSplitPane
            | Self::BroadcastSplitPanes => state.is_split_visible(),
            Self::ToggleBroadcastAll => state.workspace_tab_count_up_to_two() > 0,
            Self::ClearBroadcast => state.broadcast.active,
            Self::AnswerRequest { .. } => state.waits_for_approval(),
            Self::CloseOtherTabs | Self::NextTab | Self::PrevTab => {
                state.selected_agent_id.is_some() && state.workspace_tab_count_up_to_two() > 1
            }
            Self::NextFocusSet => !state.config.focus_sets.is_empty(),
            Self::ReopenClosedTabs => {
                state.selected_workspace_id.is_some() && !state.closed_tabs.is_empty()
            }
            Self::CopyWorkspacePath => state.selected_directory().is_some(),
            Self::ToggleOverview => {
                state.active_view == ActiveView::Conversation && state.selected_agent_id.is_some()
            }
            _ => true,
        }
    }

    fn label_for(self, state: &AppState) -> &'static str {
        match self {
            Self::TogglePinWorkspace => {
                if state
                    .selected_workspace_id
                    .as_deref()
                    .is_some_and(|id| state.workspace_is_pinned(id))
                {
                    "Unpin current workspace"
                } else {
                    "Pin current workspace"
                }
            }
            Self::ToggleMaximizePane => {
                if state.is_split_pane_maximized() {
                    "Restore split layout"
                } else {
                    "Maximize active pane"
                }
            }
            _ => self.label(),
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::NewWorkspace => "New workspace",
            Self::NewAgentInWorkspace => "New agent in workspace",
            Self::AddProject => "Add project",
            Self::StopAgent => "Stop running agent",
            Self::TogglePinWorkspace => "Pin current workspace",
            Self::CloseTab => "Close current tab",
            Self::CloseOtherTabs => "Close other tabs",
            Self::ReopenClosedTabs => "Reopen closed tabs",
            Self::NewTabGroup => "Add current tab to new group",
            Self::RemoveTabFromGroup => "Remove current tab from group",
            Self::SplitHorizontal => "Split right",
            Self::SplitVertical => "Split down",
            Self::SplitWithTerminal => "Split with terminal",
            Self::SplitWithBrowser => "Split with browser",
            Self::SplitWithCua => "Split with Computer Use",
            Self::ToggleMaximizePane => "Maximize or restore split pane",
            Self::CloseSplitPane => "Close pane",
            Self::UnsplitAll => "Show only this pane",
            Self::NextSplitPane => "Next pane",
            Self::PrevSplitPane => "Previous pane",
            Self::ToggleBroadcastAll => "Toggle multi-send to all tabs",
            Self::BroadcastSplitPanes => "Multi-send to all panes",
            Self::ClearBroadcast => "Clear multi-send targets",
            Self::CopyWorkspacePath => "Copy workspace path",
            Self::ArchiveAgent => "Archive current agent",
            Self::ArchiveWorkspace => "Archive current workspace",
            Self::Open(Page::Tasks) => "Tasks",
            Self::Open(Page::Schedules) => "Schedules",
            Self::Open(Page::AgentGraph) => "Agent graph",
            Self::Open(Page::Arena) => "Agent Arena",
            Self::Open(Page::Spydr) => "Hive",
            Self::Open(Page::Processes) => "Resources",
            Self::Open(Page::Skills) => "Skills",
            Self::Open(Page::Subscriptions) => "Subscriptions",
            Self::Open(Page::Aliases) => "Aliases",
            Self::Open(Page::Cleanup) => "Cleanup",
            Self::Open(Page::Yolo) => "YOLO mode",
            Self::Open(Page::Statistics) => "Statistics",
            Self::Open(Page::Map) => "Map of workspaces",
            Self::Open(Page::Sweep) => "Sweep quiet workspaces",
            Self::Open(Page::ImportSessions) => "Import sessions",
            Self::StepWorkspace { back: true } => "Back to previous workspace",
            Self::StepWorkspace { back: false } => "Forward to next workspace",
            Self::NextFocusSet => "Next focus set",
            Self::Open(Page::BugReports) => "Bug reports",
            Self::Open(Page::VisualAsk) => "Visual Ask Playground",
            Self::ExplorerTab(ExplorerTab::Files) => "Explorer: files",
            Self::ExplorerTab(ExplorerTab::Changes) => "Explorer: git changes",
            Self::ExplorerTab(ExplorerTab::Tasks) => "Explorer: tasks",
            Self::ExplorerTab(ExplorerTab::Disk) => "Explorer: disk use",
            Self::ExplorerTab(ExplorerTab::Processes) => "Explorer: workspace processes",
            Self::ExplorerTab(ExplorerTab::Subagents) => "Explorer: subagents",
            Self::ExplorerTab(ExplorerTab::Board) => "Explorer: messaging board",
            Self::ExplorerTab(ExplorerTab::Sortie) => "Explorer: Sortie sessions",
            Self::ExplorerTab(ExplorerTab::Cua) => "Explorer: Computer Use",
            Self::ExplorerTab(ExplorerTab::Memory) => "Explorer: Manager memory",
            Self::TerminalTabs => "Workspace terminals",
            Self::ToggleQuickTerminal => "Quick terminal",
            Self::BrowserTabs => "Workspace browsers",
            Self::CuaDesktopTab => "Desktop tab",
            Self::NextAttention => "Next agent needing attention",
            Self::NextTab => "Next tab",
            Self::PrevTab => "Previous tab",
            Self::FocusComposer => "Focus message box",
            Self::ToggleDictation => "Start or stop dictation",
            Self::ToggleSidebar => "Toggle sidebar",
            Self::ToggleTasksCard => "Toggle sidebar Tasks card",
            Self::ToggleExplorer => "Toggle explorer",
            Self::Find => "Find in conversation",
            Self::AnswerRequest { allow: true } => "Allow the waiting request",
            Self::AnswerRequest { allow: false } => "Deny the waiting request",
            Self::ToggleFocus => "Toggle focus mode",
            Self::ToggleOverview => "Toggle conversation overview",
            Self::CycleTheme => "Cycle theme",
            Self::ToggleZen => "Zen Mode",
            Self::Density(DensityPreset::Compact) => "Layout density: compact",
            Self::Density(DensityPreset::Default) => "Layout density: default",
            Self::Density(DensityPreset::Comfortable) => "Layout density: comfortable",
            Self::ContentWidth(ContentWidthPreset::Narrow) => "Content width: focus (45%)",
            Self::ContentWidth(ContentWidthPreset::Default) => "Content width: default (60%)",
            Self::ContentWidth(ContentWidthPreset::Wide) => "Content width: wide (80%)",
            Self::ContentWidth(ContentWidthPreset::Full) => "Content width: full (100%)",
            Self::SidebarSort(SidebarSort::StatusPriority) => "Sort workspaces: status",
            Self::SidebarSort(SidebarSort::UpdatedAt) => "Sort workspaces: recent",
            Self::SidebarSort(SidebarSort::CreatedAt) => "Sort workspaces: created",
            Self::SidebarSort(SidebarSort::AlphabeticalAsc) => "Sort workspaces: A to Z",
            Self::SidebarSort(SidebarSort::AlphabeticalDesc) => "Sort workspaces: Z to A",
            Self::ZoomIn => "Zoom in",
            Self::ZoomOut => "Zoom out",
            Self::ZoomReset => "Reset zoom",
            Self::Refresh => "Refresh",
            Self::Settings => "Settings",
            Self::ExperimentalSettings => "Open Experimental settings",
            Self::SetupWizard => "Setup wizard",
            Self::FeatureTour => "Feature tour",
            Self::LocalDaemonControl => "Local daemon: Control panel",
            Self::LocalDaemonStart => "Local daemon: Start",
            Self::LocalDaemonStop => "Local daemon: Stop",
            Self::LocalDaemonRestart => "Local daemon: Restart",
            Self::LocalDaemonLogs => "Local daemon: View logs",
            Self::LocalDaemonDoctor => "Local daemon: Doctor",
            Self::ToggleHud => "Toggle frame timing",
            Self::Stroll => "Go for a stroll",
            Self::ToggleVibeMode => "Vibe Mode",
            Self::ToggleYoloMode => "Toggle YOLO mode",
            Self::Restart => "Restart hexu",
        }
    }

    const fn keywords(self) -> &'static str {
        match self {
            Self::NewWorkspace => "create start session chat",
            Self::NewAgentInWorkspace => "tab spawn chat",
            Self::AddProject => "repo repository clone folder directory",
            Self::StopAgent => "cancel interrupt abort halt kill",
            Self::TogglePinWorkspace => "star favorite bookmark",
            Self::CloseTab => "dismiss hide",
            Self::CloseOtherTabs => "clean tabs",
            Self::ReopenClosedTabs => "restore undo tab",
            Self::NewTabGroup => "tab group organize color folder chip",
            Self::RemoveTabFromGroup => "ungroup tab remove",
            Self::SplitHorizontal => "split pane columns right left side by side tab terminal browser cua",
            Self::SplitVertical => "split pane rows down top bottom stacked tab terminal browser cua",
            Self::SplitWithTerminal => "split pane terminal shell side by side",
            Self::SplitWithBrowser => "split pane browser web preview side by side",
            Self::SplitWithCua => "split pane cua computer use desktop side by side",
            Self::ToggleMaximizePane => "zoom maximize restore expand collapse split pane fullscreen",
            Self::CloseSplitPane => "pane unsplit close",
            Self::UnsplitAll => "unsplit exit single pane maximize close split",
            Self::NextSplitPane => "pane switch cycle focus split",
            Self::PrevSplitPane => "pane switch cycle focus split",
            Self::ToggleBroadcastAll => "broadcast multi send multiple tabs message all",
            Self::BroadcastSplitPanes => "broadcast multi send split panes message",
            Self::ClearBroadcast => "broadcast multi send stop single tab",
            Self::CopyWorkspacePath => "clipboard cwd folder directory",
            Self::ArchiveAgent => "delete remove hide",
            Self::ArchiveWorkspace => "delete remove hide",
            Self::Open(Page::Tasks) => "kanban board todo issues",
            Self::Open(Page::Schedules) => "cron timer automation",
            Self::Open(Page::AgentGraph) => "galaxy network 3d 2d history messages replay",
            Self::Open(Page::Arena) => "answers proposals judge debate verdict duel fight",
            Self::Open(Page::Spydr) => "split task tree decompose subtasks plan bees honeycomb queen",
            Self::Open(Page::Processes) => "cpu memory disk monitor system task manager processes",
            Self::Open(Page::Skills) => "installed agent skills library sources updates",
            Self::Open(Page::Subscriptions) => "accounts billing quota usage",
            Self::Open(Page::Aliases) => "slash shortcuts prompts macros",
            Self::Open(Page::Cleanup) => "stuck prune sweep",
            Self::Open(Page::Yolo) => "auto approve permissions",
            Self::Open(Page::Statistics) => "token usage cost price spend lines of code activity",
            Self::Open(Page::Map) => "workspaces overview tiles grid projects all",
            Self::Open(Page::Sweep) => "archive old quiet stale workspaces tidy triage",
            Self::Open(Page::ImportSessions) => "claude code codex opencode cli terminal history resume continue past conversation",
            Self::StepWorkspace { back: true } => "previous last history navigate return",
            Self::StepWorkspace { back: false } => "next history navigate",
            Self::NextFocusSet => "group limit switch projects sidebar",
            Self::Open(Page::BugReports) => "report a bug crash log problem issue pull request fix broken",
            Self::Open(Page::VisualAsk) => "visual ask playground annotator circle point nudger spacing tradeoff pad swipe diff ab variants sketchpad priority board motion curve bezier interactive widgets",
            Self::ExplorerTab(ExplorerTab::Files) => "tree browse code",
            Self::ExplorerTab(ExplorerTab::Changes) => "diff status staged unstaged",
            Self::ExplorerTab(ExplorerTab::Tasks) => "tasks todo checklist plan steps progress",
            Self::ExplorerTab(ExplorerTab::Disk) => "git worktrees scratch tmp cache space size files",
            Self::ExplorerTab(ExplorerTab::Processes) => "processes running spawned pid port kill",
            Self::ExplorerTab(ExplorerTab::Subagents) => "subagents swarm workers roster transcripts antigravity",
            Self::ExplorerTab(ExplorerTab::Board) => "workspace agents swarm coordination posts mentions",
            Self::ExplorerTab(ExplorerTab::Sortie) => "workspace sortie vm shell session logs",
            Self::ExplorerTab(ExplorerTab::Cua) => "cua computer use desktop screen control driver private",
            Self::ExplorerTab(ExplorerTab::Memory) => "manager memory facts preferences notes compress",
            Self::TerminalTabs => "shell console bash",
            Self::ToggleQuickTerminal => "shell console bash quake drop down slide",
            Self::BrowserTabs => "web browser tab preview url page",
            Self::CuaDesktopTab => "cua computer use desktop tab remote screen vnc tailremote webrtc",
            Self::NextAttention => "inbox unread failed waiting question approval",
            Self::NextTab => "switch forward",
            Self::PrevTab => "switch back",
            Self::FocusComposer => "input prompt chat type",
            Self::ToggleDictation => "voice speech mic microphone transcribe record talk dictate",
            Self::ToggleSidebar => "left panel navigation hide show",
            Self::ToggleTasksCard => "tasks summary counts waiting running review done archived hide show",
            Self::ToggleExplorer => "right panel files diff hide show",
            Self::Find => "search text match history",
            Self::AnswerRequest { allow: true } => "approve accept permission yes",
            Self::AnswerRequest { allow: false } => "reject refuse permission no",
            Self::ToggleFocus => "distraction free fullscreen",
            Self::ToggleOverview => "outline summary toc",
            Self::CycleTheme => "appearance colors dark light next",
            Self::ToggleZen => "calm focus low dopamine greyscale grayscale monochrome colors animations motion effects",
            Self::Density(_) => "spacing padding row height",
            Self::ContentWidth(_) => "column reading narrow wide",
            Self::SidebarSort(_) => "order alphabetical name",
            Self::ZoomIn => "scale larger bigger font",
            Self::ZoomOut => "scale smaller font",
            Self::ZoomReset => "scale 100% default",
            Self::Refresh => "reload sync daemon reconnect",
            Self::Settings => "preferences config options",
            Self::ExperimentalSettings => "experimental preview beta labs flags aot porffor compiled plugins catalog settings",
            Self::SetupWizard => "first run welcome onboarding presets daemon dictation migrate tour features showcase",
            Self::FeatureTour => "explore showcase features tour themes vista aero liquid glass win2k split panes hive graph arena cua sortie vibe voice resources statistics onboarding",
            Self::LocalDaemonControl => "hexu daemon control status limits config releases migrate",
            Self::LocalDaemonStart => "hexu start launch local daemon",
            Self::LocalDaemonStop => "hexu stop halt shutdown local daemon",
            Self::LocalDaemonRestart => "hexu restart reload reboot local daemon",
            Self::LocalDaemonLogs => "hexu logs tail output local daemon",
            Self::LocalDaemonDoctor => "hexu doctor diagnostics health check local daemon",
            Self::ToggleHud => "fps performance benchmark stats overlay",
            Self::Stroll => "walk promenade easter egg animation",
            Self::ToggleVibeMode => "vibe fullscreen voice music record sound ambient hands free",
            Self::ToggleYoloMode => "yolo auto approve permissions allow all",
            Self::Restart => "reload update relaunch",
        }
    }

    const fn icon(self) -> Icon {
        match self {
            Self::NewWorkspace => Icon::SquarePen,
            Self::NewAgentInWorkspace => Icon::Plus,
            Self::AddProject => Icon::FolderPlus,
            Self::StopAgent => Icon::CircleStop,
            Self::TogglePinWorkspace => Icon::Pin,
            Self::CloseTab | Self::CloseOtherTabs | Self::CloseSplitPane | Self::ClearBroadcast => {
                Icon::X
            }
            Self::ReopenClosedTabs => Icon::RotateCcw,
            Self::NewTabGroup => Icon::Group,
            Self::RemoveTabFromGroup => Icon::Unlink,
            Self::SplitHorizontal => Icon::Columns2,
            Self::SplitVertical => Icon::Rows2,
            Self::SplitWithTerminal => Icon::SquareTerminal,
            Self::SplitWithBrowser => Icon::Globe,
            Self::SplitWithCua => Icon::Monitor,
            Self::ToggleMaximizePane => Icon::Maximize2,
            Self::UnsplitAll => Icon::SquareMinus,
            Self::NextSplitPane => Icon::ArrowRight,
            Self::PrevSplitPane => Icon::ArrowLeft,
            Self::ToggleBroadcastAll | Self::BroadcastSplitPanes => Icon::Users,
            Self::CopyWorkspacePath => Icon::Copy,
            Self::ArchiveAgent | Self::ArchiveWorkspace => Icon::Archive,
            Self::Open(Page::Tasks) => Icon::SquareKanban,
            Self::Open(Page::Schedules) => Icon::Clock,
            Self::Open(Page::AgentGraph) => Icon::Waypoints,
            Self::Open(Page::Arena) => Icon::Swords,
            Self::Open(Page::Spydr) => Icon::Hive,
            Self::Open(Page::Processes) => Icon::Cpu,
            Self::Open(Page::Skills) => Icon::Blocks,
            Self::Open(Page::Subscriptions) => Icon::Gauge,
            Self::Open(Page::Aliases) => Icon::SquareSlash,
            Self::Open(Page::Cleanup) => Icon::BrushCleaning,
            Self::Open(Page::Yolo) => Icon::Zap,
            Self::Open(Page::Statistics) => Icon::ChartColumn,
            Self::Open(Page::Map) => Icon::LayoutGrid,
            Self::Open(Page::Sweep) => Icon::Hourglass,
            Self::Open(Page::ImportSessions) => Icon::Import,
            Self::StepWorkspace { back: true } => Icon::ArrowLeft,
            Self::StepWorkspace { back: false } => Icon::ArrowRight,
            Self::NextFocusSet => Icon::Group,
            Self::Open(Page::BugReports) => Icon::Bug,
            Self::Open(Page::VisualAsk) => Icon::Sparkles,
            Self::ExplorerTab(ExplorerTab::Files) => Icon::FolderOpen,
            Self::ExplorerTab(ExplorerTab::Changes) => Icon::FileDiff,
            Self::ExplorerTab(ExplorerTab::Tasks) => Icon::ListChecks,
            Self::ExplorerTab(ExplorerTab::Disk) => Icon::HardDrive,
            Self::ExplorerTab(ExplorerTab::Processes) => Icon::Cpu,
            Self::ExplorerTab(ExplorerTab::Subagents) => Icon::Bot,
            Self::ExplorerTab(ExplorerTab::Board) => Icon::MessageSquare,
            Self::ExplorerTab(ExplorerTab::Sortie) => Icon::Server,
            Self::ExplorerTab(ExplorerTab::Cua) => Icon::Monitor,
            Self::ExplorerTab(ExplorerTab::Memory) => Icon::Brain,
            Self::TerminalTabs | Self::ToggleQuickTerminal => Icon::SquareTerminal,
            Self::BrowserTabs => Icon::Globe,
            Self::CuaDesktopTab => Icon::Monitor,
            Self::NextAttention => Icon::Bell,
            Self::NextTab => Icon::ArrowRight,
            Self::PrevTab => Icon::ArrowLeft,
            Self::FocusComposer => Icon::MessageSquare,
            Self::ToggleDictation => Icon::MicVocal,
            Self::ToggleSidebar => Icon::PanelLeft,
            Self::ToggleTasksCard => Icon::SquareKanban,
            Self::ToggleExplorer => Icon::PanelRight,
            Self::Find => Icon::Search,
            Self::AnswerRequest { allow: true } => Icon::ShieldCheck,
            Self::AnswerRequest { allow: false } => Icon::CircleX,
            Self::ToggleFocus => Icon::Maximize2,
            Self::ToggleOverview => Icon::Summary,
            Self::CycleTheme => Icon::Palette,
            Self::ToggleZen => Icon::Leaf,
            Self::Density(_) => Icon::ListChevronsDownUp,
            Self::ContentWidth(_) => Icon::TextWrap,
            Self::SidebarSort(_) => Icon::ListFilter,
            Self::ZoomIn | Self::ZoomOut | Self::ZoomReset => Icon::Type,
            Self::Refresh => Icon::RefreshCw,
            Self::Settings => Icon::Settings,
            Self::ExperimentalSettings | Self::SetupWizard | Self::FeatureTour => Icon::Sparkles,
            Self::LocalDaemonControl => Icon::SquareTerminal,
            Self::LocalDaemonStart => Icon::Play,
            Self::LocalDaemonStop => Icon::CircleStop,
            Self::LocalDaemonRestart => Icon::RefreshCw,
            Self::LocalDaemonLogs => Icon::FileText,
            Self::LocalDaemonDoctor => Icon::Activity,
            Self::ToggleHud => Icon::Gauge,
            Self::Stroll => Icon::Bot,
            Self::ToggleVibeMode => Icon::Disc3,
            Self::ToggleYoloMode => Icon::Zap,
            Self::Restart => Icon::CircleArrowUp,
        }
    }

    fn shortcut(self, state: &AppState) -> Cow<'static, str> {
        let kb = &state.config.keybindings;
        let mapped = |action: ShortcutAction| Cow::Owned(kb.display_for(action));
        match self {
            Self::NewWorkspace => mapped(ShortcutAction::NewWorkspace),
            Self::NewAgentInWorkspace => mapped(ShortcutAction::NewAgent),
            Self::CloseTab => mapped(ShortcutAction::CloseTab),
            Self::ToggleMaximizePane => mapped(ShortcutAction::ToggleMaximizePane),
            Self::CloseSplitPane => mapped(ShortcutAction::CloseSplitPane),
            Self::UnsplitAll => mapped(ShortcutAction::UnsplitAll),
            Self::SplitHorizontal => mapped(ShortcutAction::SplitRight),
            Self::SplitVertical => mapped(ShortcutAction::SplitDown),
            Self::NextSplitPane => mapped(ShortcutAction::NextSplitPane),
            Self::PrevSplitPane => mapped(ShortcutAction::PrevSplitPane),
            Self::NewTabGroup => mapped(ShortcutAction::NewTabGroup),
            Self::ToggleBroadcastAll => mapped(ShortcutAction::ToggleBroadcast),
            Self::NextAttention => mapped(ShortcutAction::NextAttention),
            Self::StepWorkspace { back: true } => Cow::Borrowed(if cfg!(target_os = "macos") {
                "Ctrl+Cmd+Left"
            } else {
                "Alt+Left"
            }),
            Self::StepWorkspace { back: false } => Cow::Borrowed(if cfg!(target_os = "macos") {
                "Ctrl+Cmd+Right"
            } else {
                "Alt+Right"
            }),
            Self::NextTab => Cow::Borrowed("Ctrl+Tab"),
            Self::PrevTab => Cow::Borrowed("Ctrl+Shift+Tab"),
            Self::FocusComposer => mapped(ShortcutAction::FocusComposer),
            Self::ToggleDictation => mapped(ShortcutAction::ToggleDictation),
            Self::ToggleSidebar => mapped(ShortcutAction::ToggleSidebar),
            Self::ToggleExplorer => mapped(ShortcutAction::ToggleExplorer),
            Self::Find => Cow::Borrowed(if cfg!(target_os = "macos") { "Cmd+F" } else { "Ctrl+F" }),
            Self::AnswerRequest { allow: true } => {
                Cow::Borrowed(if cfg!(target_os = "macos") { "Opt+Enter" } else { "Alt+Enter" })
            }
            Self::AnswerRequest { allow: false } => Cow::Borrowed(if cfg!(target_os = "macos") {
                "Opt+Shift+Backspace"
            } else {
                "Alt+Shift+Backspace"
            }),
            Self::ToggleFocus => mapped(ShortcutAction::FocusMode),
            Self::CycleTheme => mapped(ShortcutAction::CycleTheme),
            Self::Stroll => mapped(ShortcutAction::Stroll),
            Self::ToggleVibeMode => mapped(ShortcutAction::VibeMode),
            Self::ToggleZen => mapped(ShortcutAction::ZenMode),
            Self::ToggleQuickTerminal => mapped(ShortcutAction::QuickTerminal),
            Self::Settings => mapped(ShortcutAction::OpenSettings),
            Self::Open(Page::Tasks) if state.config.timeline_tasks.use_kanban_board() => {
                mapped(ShortcutAction::OpenTasks)
            }
            _ => Cow::Borrowed(""),
        }
    }

    fn is_active(self, state: &AppState) -> bool {
        match self {
            Self::Density(d) => state.config.density == d,
            Self::ContentWidth(w) => state.config.content_width == w,
            Self::SidebarSort(s) => state.config.sidebar_sort == s,
            Self::ToggleFocus => state.focus_mode,
            Self::ToggleOverview => super::overview::is_open(state),
            Self::ToggleHud => state.frame_stats.show_hud,
            Self::ToggleDictation => {
                state.dictation.is_recording() || state.dictation.is_transcribing()
            }
            Self::ToggleVibeMode => state.vibe.is_running(),
            Self::ToggleZen => state.config.zen_mode,
            Self::ToggleYoloMode => state.yolo_mode,
            Self::ToggleBroadcastAll => state.broadcast.active,
            Self::ToggleMaximizePane => state.is_split_pane_maximized(),
            Self::UnsplitAll => state.is_split(),
            _ => false,
        }
    }

    /// The name in a menu, where a check mark says whether something is on.
    fn menu_label(self, state: &AppState) -> &'static str {
        match self {
            Self::ToggleSidebar => "Sidebar",
            Self::ToggleExplorer => "Explorer",
            Self::ToggleOverview => "Conversation overview",
            Self::ToggleFocus => "Focus mode",
            Self::ToggleHud => "Frame timing",
            Self::ToggleYoloMode => "YOLO mode",
            _ => self.label_for(state),
        }
    }

    fn is_checked(self, state: &AppState) -> bool {
        match self {
            Self::ToggleSidebar => state.show_left_sidebar && !state.focus_mode,
            Self::ToggleExplorer => state.show_right_explorer && !state.focus_mode,
            _ => self.is_active(state),
        }
    }

    fn status_badge(self, state: &AppState) -> Option<(String, bool)> {
        match self {
            Self::Restart if state.update_ready => Some(("Update ready".into(), true)),
            Self::ToggleDictation if state.dictation.is_recording() => {
                Some(("Recording".into(), true))
            }
            Self::ToggleDictation if state.dictation.is_transcribing() => {
                Some(("Transcribing".into(), false))
            }
            Self::ToggleVibeMode if state.vibe.active => Some(("On".into(), true)),
            Self::ToggleVibeMode if state.vibe.minimized => Some(("Minimized".into(), true)),
            Self::ToggleZen if state.config.zen_mode => Some(("On".into(), true)),
            Self::ExperimentalSettings => {
                let count = crate::ui::settings::enabled_experimental_count(&state.config);
                (count > 0).then(|| (format!("{count} on"), true))
            }
            Self::ToggleYoloMode if state.yolo_mode => Some(("On".into(), true)),
            Self::ToggleBroadcastAll if state.broadcast.active => Some((
                format!("{} tabs", state.broadcast_valid_targets().len()),
                true,
            )),
            Self::ExplorerTab(ExplorerTab::Changes) if !state.explorer.diff_files.is_empty() => {
                Some((format!("{} changed", state.explorer.diff_files.len()), false))
            }
            Self::ExplorerTab(ExplorerTab::Tasks) => {
                let (open, done, total) = explorer::tasks::explorer_task_totals(state);
                if open > 0 {
                    Some((format!("{open} open"), false))
                } else if total > 0 {
                    Some((format!("{done}/{total} done"), false))
                } else {
                    None
                }
            }
            Self::ExplorerTab(ExplorerTab::Processes) => {
                let count = state.workspace_spawned_processes().len();
                (count > 0).then(|| (format!("{count} running"), false))
            }
            Self::BrowserTabs if !state.browser.tabs.is_empty() => {
                Some((format!("{} open", state.browser.tabs.len()), false))
            }
            Self::ToggleSidebar if state.show_left_sidebar && !state.focus_mode => {
                Some(("Shown".into(), false))
            }
            Self::ToggleTasksCard if state.config.timeline_tasks.use_sidebar_tasks_card() => {
                Some(("Shown".into(), false))
            }
            Self::ToggleExplorer if state.show_right_explorer && !state.focus_mode => {
                Some(("Shown".into(), false))
            }
            _ => None,
        }
    }

    /// Stable key used for the Recent section.
    fn recent_key(self) -> String {
        format!("cmd:{self:?}")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Item {
    Profile { id: String, title: String, summary: String, icon: Icon },
    Account { id: String, title: String, icon: Icon, action: super::plugins::AccountAction },
    Workspace(String),
    Agent(String),
    Conversation(Hit),
    DiffFile {
        path: String,
        status: String,
        additions: u32,
        deletions: u32,
    },
    ExplorerFile {
        name: String,
        path: String,
        is_dir: bool,
    },
    Command(Command),
    AotScreen {
        plugin_id: String,
        screen_id: String,
        title: String,
        icon: Icon,
    },
    AotCommand {
        plugin_id: String,
        command_id: String,
        title: String,
        icon: Icon,
    },
    Theme(ThemeKind),
    PluginTheme {
        id: String,
        name: String,
        dark: bool,
    },
}

impl Item {
    fn label<'a>(&'a self, state: &'a AppState) -> &'a str {
        match self {
            Self::Workspace(id) => state
                .workspaces
                .get(id)
                .map_or("", |ws| ws.title_across_projects()),
            Self::Agent(id) => state
                .agents
                .get(id)
                .map_or("", |agent| agent.snapshot.display_title()),
            Self::Conversation(hit) => hit.title(state),
            Self::DiffFile { path, .. } => path.rsplit('/').next().unwrap_or(path),
            Self::ExplorerFile { name, .. } => name,
            Self::Command(command) => command.label_for(state),
            Self::Profile { title, .. }
            | Self::Account { title, .. } | Self::AotScreen { title, .. } | Self::AotCommand { title, .. } => title,
            Self::Theme(kind) => kind.name(),
            Self::PluginTheme { name, .. } => name,
        }
    }

    fn recent_key(&self) -> Option<String> {
        match self {
            Self::Workspace(id) => Some(format!("ws:{id}")),
            Self::Agent(id) => Some(format!("ag:{id}")),
            Self::Command(c) if !c.asks_first() => Some(c.recent_key()),
            Self::AotScreen {
                plugin_id,
                screen_id,
                ..
            } => Some(format!("aot:{plugin_id}:{screen_id}")),
            Self::Theme(k) => Some(format!("theme:{k:?}")),
            Self::PluginTheme { id, .. } => Some(format!("ptheme:{id}")),
            _ => None,
        }
    }

    fn footer_context(&self, state: &AppState) -> Option<String> {
        match self {
            Self::Workspace(id) => state.workspaces.get(id).map(|ws| {
                let dir = ws.directory();
                if dir.is_empty() {
                    ws.name_beside_title().to_owned()
                } else {
                    crate::display::home_relative(std::path::Path::new(dir))
                }
            }),
            Self::Agent(id) | Self::Conversation(Hit { agent_id: id, .. }) => state.agents.get(id).map(|entry| {
                let provider = crate::display::provider_name(&state.providers, &entry.snapshot.provider);
                match entry.snapshot.model.as_deref() {
                    Some(m) if !m.is_empty() => {
                        format!(
                            "{provider}, {}",
                            model_name(&state.providers, &entry.snapshot.provider, m)
                        )
                    }
                    _ => provider,
                }
            }),
            Self::DiffFile { path, .. } | Self::ExplorerFile { path, .. } => Some(path.clone()),
            Self::Theme(_) | Self::PluginTheme { .. } => {
                Some("Live preview, Esc reverts".to_owned())
            }
            Self::Profile { summary, .. } => Some(summary.clone()),
            Self::Account { .. } => Some("Subscriptions".into()),
            Self::AotScreen { plugin_id, .. } | Self::AotCommand { plugin_id, .. } => {
                Some(format!("Plugin: {}", state.plugin_name(plugin_id)))
            }
            Self::Command(cmd) => match cmd {
                Command::CopyWorkspacePath => state
                    .selected_directory()
                    .map(|d| crate::display::home_relative(std::path::Path::new(d))),
                Command::ZoomIn | Command::ZoomOut | Command::ZoomReset => None,
                _ => None,
            },
        }
    }
}

/// Reference to an item in `PaletteSections`, so that search and sorting do not clone 10K–100K
/// `String`s. Only visible rows and the selection become an `Item`.
#[derive(Clone, Debug)]
enum RowRef {
    Workspace(u32),
    Agent { idx: u32, from_listed: bool },
    ExplorerFile(u32),
    Owned(Box<Item>),
}

impl RowRef {
    fn owned(item: Item) -> Self {
        Self::Owned(Box::new(item))
    }

    fn to_item(&self, state: &AppState) -> Option<Item> {
        match self {
            Self::Workspace(idx) => state
                .sorted_workspace_ids
                .get(*idx as usize)
                .cloned()
                .map(Item::Workspace),
            Self::Agent { idx, from_listed } => {
                let list = if *from_listed {
                    &state.listed_agent_ids
                } else {
                    &state.sorted_agent_ids
                };
                list.get(*idx as usize).cloned().map(Item::Agent)
            }
            Self::ExplorerFile(idx) => state.explorer.files.get(*idx as usize).map(|fe| {
                Item::ExplorerFile {
                    name: fe.name.clone(),
                    path: fe.path.clone(),
                    is_dir: fe.kind == "directory",
                }
            }),
            Self::Owned(item) => Some(item.as_ref().clone()),
        }
    }

    fn label<'a>(&'a self, state: &'a AppState) -> &'a str {
        match self {
            Self::Workspace(idx) => state
                .sorted_workspace_ids
                .get(*idx as usize)
                .and_then(|id| state.workspaces.get(id))
                .map_or("", |ws| ws.title_across_projects()),
            Self::Agent { idx, from_listed } => {
                let list = if *from_listed {
                    &state.listed_agent_ids
                } else {
                    &state.sorted_agent_ids
                };
                list.get(*idx as usize)
                    .and_then(|id| state.agents.get(id))
                    .map_or("", |a| a.snapshot.display_title())
            }
            Self::ExplorerFile(idx) => state
                .explorer
                .files
                .get(*idx as usize)
                .map_or("", |fe| fe.name.as_str()),
            Self::Owned(item) => item.label(state),
        }
    }

    fn matches_recent_key(&self, state: &AppState, key: &str) -> bool {
        match self {
            Self::Workspace(idx) => key
                .strip_prefix("ws:")
                .is_some_and(|id| state.sorted_workspace_ids.get(*idx as usize).map(String::as_str) == Some(id)),
            Self::Agent { idx, from_listed } => key.strip_prefix("ag:").is_some_and(|id| {
                let list = if *from_listed {
                    &state.listed_agent_ids
                } else {
                    &state.sorted_agent_ids
                };
                list.get(*idx as usize).map(String::as_str) == Some(id)
            }),
            Self::ExplorerFile(_) => false,
            Self::Owned(item) => item.recent_key().as_deref() == Some(key),
        }
    }

    fn equals_item(&self, state: &AppState, target: &Item) -> bool {
        match (self, target) {
            (Self::Workspace(idx), Item::Workspace(id)) => {
                state.sorted_workspace_ids.get(*idx as usize) == Some(id)
            }
            (Self::Agent { idx, from_listed }, Item::Agent(id)) => {
                let list = if *from_listed {
                    &state.listed_agent_ids
                } else {
                    &state.sorted_agent_ids
                };
                list.get(*idx as usize) == Some(id)
            }
            (Self::ExplorerFile(idx), Item::ExplorerFile { path, .. }) => {
                state.explorer.files.get(*idx as usize).is_some_and(|fe| fe.path == *path)
            }
            (Self::Owned(a), b) => a.as_ref() == b,
            _ => false,
        }
    }
}

/// One matched row, carrying its fuzzy score. Highlight indices are computed lazily for visible rows.
#[derive(Clone, Debug)]
struct ScoredItem {
    row: RowRef,
    score: i32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PaletteStateKey {
    profiles: Option<u64>,
    subscriptions_revision: u64,
    conversation_revision: u64,
    agents_version: u64,
    workspaces_version: u64,
    agents_len: usize,
    workspaces_len: usize,
    listed_agents_len: usize,
    files_ptr: usize,
    files_len: usize,
    file_listing_revision: u64,
    diff_files_ptr: usize,
    diff_files_len: usize,
    diff_version: u64,
    recent_hash: u64,
    selected_workspace_id: Option<String>,
    selected_agent_id: Option<String>,
    active_view: ActiveView,
    flags: u64,
    aot_count: usize,
    aot_hash: u64,
    plugins_revision: u64,
    workspace_names: crate::config::WorkspaceNames,
    ws_tabs_gt_one: bool,
    visual_tabs_non_empty: bool,
    selected_pinned: bool,
    selected_running: bool,
    selected_in_group: bool,
    selected_has_dir: bool,
}

fn standard_local_daemon(state: &AppState) -> bool {
    if crate::local_diff::is_local_daemon(&state.daemon_url)
        && let crate::state::ConnectionState::Connected(info) = &state.connection
    {
        return !info.is_hexu_daemon();
    }
    state.daemon_control.effective_active_runtime() == Some(crate::hexu_cli::DaemonRuntime::StandardPaseo)
}

impl PaletteStateKey {
    fn from_state(state: &AppState) -> Self {
        let mut rh = std::collections::hash_map::DefaultHasher::new();
        state.command_center.recent.hash(&mut rh);
        let flags = u64::from(state.is_split())
            | (u64::from(state.broadcast.active) << 1)
            | (u64::from(state.waits_for_approval()) << 2)
            | (u64::from(state.closed_tabs.is_empty()) << 3)
            | (u64::from(state.config.experimental_aot_plugins) << 4)
            | (u64::from(state.config.timeline_tasks.enabled) << 5)
            | (u64::from(state.has_resources_view() || state.features().network_tunnel) << 6)
            | (u64::from(state.use_builtin_subscriptions()) << 7)
            | (u64::from(state.use_builtin_aliases()) << 8)
            | (u64::from(state.use_builtin_cleanup()) << 9)
            | (u64::from(state.config.builtin_plugin_uis.use_yolo()) << 10)
            | (u64::from(state.config.builtin_plugin_uis.use_spydr()) << 11)
            | (u64::from(state.config.builtin_plugin_uis.use_statistics()) << 12)
            | (u64::from(state.config.builtin_plugin_uis.use_skills()) << 13)
            | (u64::from(state.config.builtin_plugin_uis.use_schedules()) << 14)
            | (u64::from(state.config.builtin_plugin_uis.use_agent_graph()) << 15)
            | (u64::from(state.config.builtin_plugin_uis.use_agent_arena()) << 16)
            | (u64::from(state.config.builtin_plugin_uis.use_resources()) << 17)
            | (u64::from(state.config.builtin_plugin_uis.use_import_sessions()) << 18)
            | (u64::from(state.config.builtin_plugin_uis.use_bug_reports()) << 19)
            | (u64::from(standard_local_daemon(state)) << 20)
            | (u64::from(state.features().workspace_board) << 21)
            | (u64::from(state.config.builtin_plugin_uis.use_map()) << 22)
            | (u64::from(state.config.builtin_plugin_uis.use_sweep()) << 23)
            | (u64::from(state.config.builtin_plugin_uis.use_visual_ask()) << 24)
            | (u64::from(state.selected_subagent_count() > 0) << 25)
            | (u64::from(state.sortie_available()) << 26)
            | (u64::from(state.cua_available()) << 27)
            | (u64::from(state.manager_available()) << 28)
            | (u64::from(super::quick_terminal::is_usable(state)) << 29)
            | (u64::from(state.config.zen_mode) << 30)
            | (u64::from(matches!(state.connection, crate::state::ConnectionState::Connected(_))) << 31)
            | (u64::from(state.browser.handle.is_some()) << 32)
            | (u64::from(state.is_split_visible()) << 33)
            | (u64::from(state.is_split_pane_maximized()) << 34)
            | (u64::from(!state.config.focus_sets.is_empty()) << 35);
        let selected_pinned = state
            .selected_workspace_id
            .as_deref()
            .is_some_and(|id| state.workspace_is_pinned(id));
        let selected_running = state
            .selected_agent_id
            .as_ref()
            .and_then(|id| state.agents.get(id))
            .is_some_and(|a| a.snapshot.is_running());
        let selected_in_group = state
            .selected_agent_id
            .as_deref()
            .is_some_and(|id| state.tab_groups.group_of(id).is_some());
        let tabs = state.workspace_tab_count_up_to_two();
        let mut aot_count = 0usize;
        let mut ah = std::collections::hash_map::DefaultHasher::new();
        for (pid, out) in state.aot_plugins.loaded_outputs() {
            aot_count += 1;
            pid.hash(&mut ah);
            state.lists_compiled(pid).hash(&mut ah);
            (out.screens.as_ptr() as usize, out.screens.len()).hash(&mut ah);
            (out.commands.as_ptr() as usize, out.commands.len()).hash(&mut ah);
            (out.themes.as_ptr() as usize, out.themes.len()).hash(&mut ah);
        }
        Self {
            profiles: state.supports_profiles().then_some(state.profile_revision),
            subscriptions_revision: state.subscriptions_revision,
            conversation_revision: state.command_center.conversation_search.revision,
            agents_version: state.agents_version,
            workspaces_version: state.workspaces_version,
            agents_len: state.agents.len(),
            workspaces_len: state.workspaces.len(),
            listed_agents_len: state.listed_agent_ids.len(),
            files_ptr: state.explorer.files.as_ptr() as usize,
            files_len: state.explorer.files.len(),
            file_listing_revision: state.explorer.file_listing_revision,
            diff_files_ptr: state.explorer.diff_files.as_ptr() as usize,
            diff_files_len: state.explorer.diff_files.len(),
            diff_version: state.explorer.diff_version,
            recent_hash: rh.finish(),
            selected_workspace_id: state.selected_workspace_id.clone(),
            selected_agent_id: state.selected_agent_id.clone(),
            active_view: state.active_view,
            flags,
            aot_count,
            aot_hash: ah.finish(),
            plugins_revision: state.plugins_revision,
            workspace_names: state.config.workspace_names,
            ws_tabs_gt_one: state.selected_agent_id.is_some() && tabs > 1,
            visual_tabs_non_empty: tabs > 0,
            selected_pinned,
            selected_running,
            selected_in_group,
            selected_has_dir: state.selected_directory().is_some(),
        }
    }
}

type PaletteSections = Vec<(&'static str, Vec<ScoredItem>)>;

#[derive(Default)]
struct PaletteCache {
    state_key: Option<PaletteStateKey>,
    scope: Option<CommandScope>,
    query: String,
    sections: Arc<PaletteSections>,
    /// Candidate indices that matched `query`, used to narrow prefix extensions in O(|prev_matches|).
    matched_agents: Option<Vec<u32>>,
    matched_workspaces: Option<Vec<u32>>,
    matched_files: Option<Vec<u32>>,
}

thread_local! {
    static PALETTE_CACHE: RefCell<PaletteCache> = RefCell::new(PaletteCache::default());
}

fn nth_item<'a>(
    sections: &'a [(&'static str, Vec<ScoredItem>)],
    mut index: usize,
) -> Option<&'a ScoredItem> {
    for (_, items) in sections {
        if index < items.len() {
            return Some(&items[index]);
        }
        index -= items.len();
    }
    None
}

fn position_of_item(
    state: &AppState,
    sections: &[(&'static str, Vec<ScoredItem>)],
    target: &Item,
) -> Option<usize> {
    let mut base = 0;
    for (_, items) in sections {
        if let Some(pos) = items.iter().position(|other| other.row.equals_item(state, target)) {
            return Some(base + pos);
        }
        base += items.len();
    }
    None
}

/// Parses an inline scope prefix (`>`, `@`, `/`, `#`, `:`) when no explicit scope pill is active.
fn parse_scope_and_query(explicit: CommandScope, raw: &str) -> (CommandScope, &str, bool) {
    let trimmed = raw.trim_start();
    if explicit == CommandScope::All
        && let Some(first) = trimmed.chars().next()
    {
        let inferred = match first {
            '>' => Some(CommandScope::Commands),
            '@' => Some(CommandScope::Workspaces),
            '/' => Some(CommandScope::Files),
            '#' | ':' => Some(CommandScope::Themes),
            _ => None,
        };
        if let Some(scope) = inferred {
            let rest = trimmed[first.len_utf8()..].trim();
            return (scope, rest, true);
        }
    }
    (explicit, raw.trim(), false)
}

/// Scores texts against one query. Reuses its buffers, as each frame scores everything in the list.
pub(super) struct Matcher {
    query: Vec<char>,
    query_ascii: Vec<u8>,
    is_ascii: bool,
    single_ascii_word: bool,
    text: Vec<char>,
    lower: Vec<char>,
    source_indices: Vec<usize>,
    /// Where the letters of the query are in the text that was scored last.
    marked: Vec<usize>,
}

impl Matcher {
    pub(super) fn new(query: &str) -> Self {
        let is_ascii = query.is_ascii();
        let query_ascii = if is_ascii {
            query.bytes().map(|b| b.to_ascii_lowercase()).collect()
        } else {
            Vec::new()
        };
        Self {
            single_ascii_word: !query.is_empty() && query.as_bytes().iter().all(u8::is_ascii_alphanumeric),
            query: query.chars().flat_map(char::to_lowercase).collect(),
            query_ascii,
            is_ascii,
            text: Vec::new(),
            lower: Vec::new(),
            source_indices: Vec::new(),
            marked: Vec::new(),
        }
    }

    /// The score without the matched characters.
    fn score_only(&mut self, text: &str) -> Option<i32> {
        let Self { query, query_ascii, is_ascii, text: chars, lower, source_indices, marked, .. } = self;
        if query.is_empty() {
            marked.clear();
            return Some(0);
        }
        if *is_ascii && text.is_ascii() {
            let bytes = text.as_bytes();
            let together = if bytes.get(..query_ascii.len()).is_some_and(|p| p.eq_ignore_ascii_case(query_ascii)) {
                Some(0)
            } else {
                let mut possible = false;
                let found = ascii_starts(bytes, query_ascii).inspect(|_| possible = true).find(|&at| {
                    at != 0 && bytes[at + 1..at + query_ascii.len()].eq_ignore_ascii_case(&query_ascii[1..])
                });
                if !possible {
                    marked.clear();
                    return None;
                }
                found
            };
            let is_letter = |letter: usize, at: usize| bytes[at].eq_ignore_ascii_case(&query_ascii[letter]);
            let starts_word = |at| is_word_boundary_ascii(bytes, at);
            return score_letters(query_ascii.len(), bytes.len(), together, marked, is_letter, starts_word);
        }
        chars.clear();
        chars.extend(text.chars());
        lower.clear();
        source_indices.clear();
        for (index, ch) in chars.iter().enumerate() {
            for folded in ch.to_lowercase() {
                lower.push(folded);
                source_indices.push(index);
            }
        }
        let is_letter = |letter: usize, at: usize| lower[at] == query[letter];
        let starts_word = |at: usize| {
            let index = source_indices[at];
            (at == 0 || source_indices[at - 1] != index) && is_word_boundary(chars, index)
        };
        let score = score_letters(query.len(), lower.len(), find_contiguous(lower, query), marked, is_letter, starts_word)?;
        for index in &mut *marked {
            *index = source_indices[*index];
        }
        marked.dedup();
        Some(score)
    }

    /// Returns the score and the indices of the matched characters in `text`. Prefers exact
    /// matches, prefixes, contiguous substrings, and word-boundary hits.
    pub(super) fn score(&mut self, text: &str) -> Option<(i32, Vec<usize>)> {
        let score = self.score_only(text)?;
        Some((score, self.marked.clone()))
    }

    /// Scores an item by its label, or else by a pre-existing `secondary` string (no formatting).
    #[inline]
    fn candidate_str(&mut self, label: &str, secondary: &str) -> Option<i32> {
        if self.query.is_empty() {
            return Some(0);
        }
        if let Some(score) = self.score_only(label) {
            return Some(score + 120);
        }
        if !secondary.is_empty() {
            self.score_only(secondary)
        } else {
            None
        }
    }

    /// Scores an item by its label, or else by texts its row does not show: every typed word has to
    /// start a word of the label or of `hidden`, since a looser match would look like a mistake.
    fn candidate_words(&mut self, label: &str, hidden: &[&str]) -> Option<i32> {
        self.candidate(label, hidden, false)
    }

    /// Like [`Self::candidate_words`], or else by the query as it is within one of `parts`.
    fn candidate_parts(&mut self, label: &str, parts: &[&str]) -> Option<i32> {
        self.candidate(label, parts, true)
    }

    fn candidate(&mut self, label: &str, hidden: &[&str], allow_substring: bool) -> Option<i32> {
        const SCORE: i32 = 200;
        if self.query.is_empty() {
            return Some(0);
        }
        if let Some(score) = self.score_only(label) {
            return Some(score + 120);
        }
        // A single ASCII word starting a word in an ASCII label would have matched above.
        // A prefix anywhere in the hidden text outranks even an earlier substring.
        if self.single_ascii_word && label.is_ascii() && hidden.iter().all(|text| text.is_ascii()) {
            let mut first = None;
            for &text in hidden {
                if text.len() < self.query_ascii.len() {
                    continue;
                }
                let bytes = text.as_bytes();
                for at in ascii_matches(bytes, &self.query_ascii) {
                    if at == 0 || !bytes[at - 1].is_ascii_alphanumeric() {
                        return Some(SCORE);
                    }
                    first.get_or_insert((bytes, at));
                }
            }
            if !allow_substring {
                return None;
            }
            let (bytes, at) = first?;
            return Some(contiguous_score(self.query_ascii.len(), bytes.len(), at, &mut self.marked, |at| {
                is_word_boundary_ascii(bytes, at)
            }));
        }
        if self.words_match(label, hidden) {
            return Some(SCORE);
        }
        if !allow_substring || self.query_ascii.is_empty() {
            return None;
        }
        let part = hidden.iter().find(|text| ascii_matches(text.as_bytes(), &self.query_ascii).next().is_some())?;
        self.score_only(part)
    }

    fn words_match(&self, label: &str, hidden: &[&str]) -> bool {
        let mut typed = self.query.split(|c| !c.is_alphanumeric()).filter(|word| !word.is_empty()).peekable();
        let starts_word = |typed: &[char], text: &str| {
            text.split(|c: char| !c.is_alphanumeric()).any(|word| {
                let mut letters = word.chars().flat_map(char::to_lowercase);
                typed.iter().all(|c| letters.next() == Some(*c))
            })
        };
        typed.peek().is_some()
            && typed.all(|typed| starts_word(typed, label) || hidden.iter().any(|text| starts_word(typed, text)))
    }
}

fn contiguous_score(
    query: usize,
    len: usize,
    start: usize,
    marked: &mut Vec<usize>,
    starts_word: impl Fn(usize) -> bool,
) -> i32 {
    marked.clear();
    marked.extend(start..start + query);
    let place = match start {
        0 if query == len => 900,
        0 => 420,
        _ if starts_word(start) => 180,
        _ => 0,
    };
    260 + place - start as i32 * 3 - len as i32
}

/// Scores `len` characters against a query of `query` letters and notes in `marked` where these are.
/// `together` is where the whole query stands in the text.
fn score_letters(
    query: usize,
    len: usize,
    together: Option<usize>,
    marked: &mut Vec<usize>,
    is_letter: impl Fn(usize, usize) -> bool,
    starts_word: impl Fn(usize) -> bool,
) -> Option<i32> {
    /// Places tried in one text before it counts as not found.
    const MAX_TRIES: usize = 500;
    if let Some(start) = together {
        return Some(contiguous_score(query, len, start, marked, starts_word));
    }
    marked.clear();
    if query == 1 || query >= len {
        return None;
    }
    let mut tries = MAX_TRIES;
    // Most texts lack a letter, which one pass shows.
    let mut places = 0..len;
    let has_letters = (0..query).all(|letter| places.any(|at| is_letter(letter, at)));
    if !has_letters || !place_letters(query, len, marked, &mut tries, &is_letter, &starts_word) {
        return None;
    }
    let mut score = -(len as i32);
    for (letter, &at) in marked.iter().enumerate() {
        score += match letter.checked_sub(1).map(|before| at - marked[before] - 1) {
            None => at as i32 * -2,
            Some(0) => 42,
            Some(gap) => gap as i32 * -4,
        };
        if starts_word(at) {
            score += 36;
        }
    }
    Some(score)
}

/// Finds a place for each letter that `marked` lacks: right after the letter before it, else at the
/// start of a word, else further on in the word of the letter before it. Letters from anywhere in
/// the text would find nearly every long title.
fn place_letters<L: Fn(usize, usize) -> bool, S: Fn(usize) -> bool>(
    query: usize,
    len: usize,
    marked: &mut Vec<usize>,
    tries: &mut usize,
    is_letter: &L,
    starts_word: &S,
) -> bool {
    let letter = marked.len();
    if letter == query {
        return true;
    }
    let next = marked.last().map(|at| at + 1);
    let from = next.unwrap_or(0);
    let word_end = if next.is_some() { (from..len).find(|&at| starts_word(at)).unwrap_or(len) } else { 0 };
    let beside = next.filter(|&at| at < len);
    let starts = (from..len).filter(|&at| beside != Some(at) && is_letter(letter, at) && starts_word(at));
    for at in beside.into_iter().chain(starts).chain(from + 1..word_end) {
        if !is_letter(letter, at) {
            continue;
        }
        if *tries == 0 {
            return false;
        }
        *tries -= 1;
        marked.push(at);
        if place_letters(query, len, marked, tries, is_letter, starts_word) {
            return true;
        }
        marked.pop();
    }
    false
}

#[inline]
fn is_word_boundary_ascii(bytes: &[u8], idx: usize) -> bool {
    if idx == 0 {
        return true;
    }
    let prev = bytes[idx - 1];
    let cur = bytes[idx];
    (!prev.is_ascii_alphanumeric() && cur.is_ascii_alphanumeric())
        || (prev.is_ascii_lowercase() && cur.is_ascii_uppercase())
}

/// Positions of the first letter with enough remaining bytes for even a gapped match.
#[inline]
fn ascii_starts<'a>(text: &'a [u8], query: &[u8]) -> impl Iterator<Item = usize> + 'a {
    let first = query[0];
    let end = text.len().saturating_sub(query.len() - 1);
    memchr::memchr2_iter(first, first.to_ascii_uppercase(), &text[..end])
}

/// Overlapping starts of a nonempty, lowercase ASCII query.
#[inline]
fn ascii_matches<'a>(text: &'a [u8], query: &'a [u8]) -> impl Iterator<Item = usize> + 'a {
    ascii_starts(text, query).filter(move |&at| text[at + 1..at + query.len()].eq_ignore_ascii_case(&query[1..]))
}

fn find_contiguous(haystack: &[char], needle: &[char]) -> Option<usize> {
    let first = needle.first()?;
    haystack.windows(needle.len()).position(|part| part[0] == *first && part == needle)
}

fn is_word_boundary(chars: &[char], idx: usize) -> bool {
    if idx == 0 {
        return true;
    }
    let prev = chars[idx - 1];
    let cur = chars[idx];
    (!prev.is_alphanumeric() && cur.is_alphanumeric()) || (prev.is_lowercase() && cur.is_uppercase())
}

fn sort_scored(list: &mut [ScoredItem], query_non_empty: bool) {
    if query_non_empty {
        list.sort_by(|a, b| b.score.cmp(&a.score));
    }
}

/// Broad prefix matches often differ only by title length. Both the original scan and
/// its narrowed indices arrive in source order, so ties need no comparisons.
fn bucket_hits(hits: &[(i32, u32)]) -> Option<Vec<(i32, u32)>> {
    let mut offsets = [0usize; 64];
    if hits.len() < 4 * offsets.len() {
        return None;
    }
    let best = hits.iter().map(|&(score, _)| score).max()?;
    let bucket = |score| best.abs_diff(score) as usize;
    for &(score, _) in hits {
        *offsets.get_mut(bucket(score))? += 1;
    }
    let mut next = 0;
    for offset in &mut offsets {
        let count = *offset;
        *offset = next;
        next += count;
    }
    let mut sorted = vec![(0, 0); hits.len()];
    for &hit in hits {
        let slot = &mut offsets[bucket(hit.0)];
        sorted[*slot] = hit;
        *slot += 1;
    }
    Some(sorted)
}

fn rank_hits(hits: &mut Vec<(i32, u32)>) {
    if hits.is_sorted_by(|a, b| a.0 >= b.0) {
        return;
    }
    if let Some(sorted) = bucket_hits(hits) {
        *hits = sorted;
    } else {
        hits.sort_unstable_by_key(|&(score, idx)| (std::cmp::Reverse(score), idx));
    }
}

/// Maintains the top `limit` `(score, orig_idx)` entries in exact stable-descending-score order
/// (ties broken by smaller `orig_idx`), avoiding allocations for non-qualifying items.
#[inline]
fn push_top_k(top: &mut Vec<(i32, usize)>, limit: usize, score: i32, idx: usize) {
    if top.len() == limit {
        let last = top[limit - 1];
        if score <= last.0 {
            return;
        }
    }
    let pos = top.partition_point(|&(s, _)| s >= score);
    if pos < limit {
        if top.len() == limit {
            top.pop();
        }
        top.insert(pos, (score, idx));
    }
}

struct NarrowHint<'a> {
    agents: Option<&'a [u32]>,
    workspaces: Option<&'a [u32]>,
    files: Option<&'a [u32]>,
}

struct MatchBuild {
    sections: PaletteSections,
    matched_agents: Option<Vec<u32>>,
    matched_workspaces: Option<Vec<u32>>,
    matched_files: Option<Vec<u32>>,
}

/// Collects matching sections for `scope` and `query`.
#[cfg(test)]
fn matching_sections(
    state: &AppState,
    scope: CommandScope,
    query: &str,
) -> PaletteSections {
    matching_sections_with_hint(
        state,
        scope,
        query,
        NarrowHint {
            agents: None,
            workspaces: None,
            files: None,
        },
        false,
    )
    .sections
}

fn matching_sections_with_hint(
    state: &AppState,
    scope: CommandScope,
    query: &str,
    hint: NarrowHint<'_>,
    record_indices: bool,
) -> MatchBuild {
    let query = query.trim();
    let has_query = !query.is_empty();
    let mut matcher = Matcher::new(query);

    let include_workspaces = matches!(scope, CommandScope::All | CommandScope::Workspaces);
    let only_agents = scope == CommandScope::Conversations && has_query;
    let include_commands = matches!(scope, CommandScope::All | CommandScope::Commands);
    let include_files =
        scope == CommandScope::Files || (scope == CommandScope::All && has_query);
    let include_themes = matches!(scope, CommandScope::All | CommandScope::Themes);

    let mut matched_agents_out = (record_indices && (include_workspaces || only_agents) && has_query).then(Vec::new);
    let mut matched_workspaces_out =
        (record_indices && include_workspaces && has_query && !state.workspaces.is_empty())
            .then(Vec::new);
    let mut matched_files_out = (record_indices && include_files && has_query).then(Vec::new);

    // 1. Workspaces & Agents
    let mut workspaces: Vec<ScoredItem> = Vec::new();
    let mut agents: Vec<ScoredItem> = Vec::new();
    if include_workspaces || only_agents {
        let from_listed = !(has_query || scope == CommandScope::Workspaces);
        let searched = if from_listed {
            &state.listed_agent_ids
        } else {
            &state.sorted_agent_ids
        };
        // Workspaces already lead to every agent when browsing with no query.
        let browses = !has_query && scope == CommandScope::All && !state.workspaces.is_empty();
        let mut agent_hits: Vec<(i32, u32)> = Vec::new();
        // Matching names have the same byte length. Collisions only trigger a full comparison.
        let length_bit = |title: &str| 1u64 << (title.len() % 64);
        let mut agent_lengths = 0u64;
        if !browses {
            let mut score_agent = |idx: usize, id: &String| {
                let Some(entry) = state.agents.get(id) else {
                    return;
                };
                let title = entry.snapshot.display_title();
                let parts = [
                    entry.project_label.as_str(),
                    entry.snapshot.provider.as_str(),
                    entry.snapshot.model.as_deref().unwrap_or(""),
                ];
                let session_id = entry.snapshot.runtime_info.as_ref().and_then(|info| info.session_id.as_deref());
                let id_match = id_score(query, id).max(session_id.and_then(|id| id_score(query, id)));
                if let Some(score) = id_match.or_else(|| matcher.candidate_parts(title, &parts)) {
                    agent_lengths |= length_bit(title);
                    agent_hits.push((score, idx as u32));
                }
            };
            if let Some(indices) = hint.agents {
                for &idx in indices {
                    if let Some(id) = searched.get(idx as usize) {
                        score_agent(idx as usize, id);
                    }
                }
            } else {
                for (idx, id) in searched.iter().enumerate() {
                    score_agent(idx, id);
                }
            }
        }
        if let Some(out) = &mut matched_agents_out {
            out.extend(agent_hits.iter().map(|&(_, idx)| idx));
        }
        if only_agents {
            rank_hits(&mut agent_hits);
            agents = agent_hits.into_iter().map(|(score, idx)| ScoredItem {
                row: RowRef::Agent { idx, from_listed },
                score,
            }).collect();
        } else if state.workspaces.is_empty() {
            if has_query {
                rank_hits(&mut agent_hits);
            }
            workspaces = agent_hits
                .into_iter()
                .map(|(score, idx)| ScoredItem {
                    row: RowRef::Agent { idx, from_listed },
                    score,
                })
                .collect();
        } else {
            // Merge workspace and sole agent into one row when titles match.
            let mut in_rows: HashSet<&str> = HashSet::new();
            let mut ws_hits: Vec<(i32, u32)> = Vec::new();
            let mut score_ws = |idx: usize, id: &String| {
                let Some(ws) = state.workspaces.get(id) else {
                    return;
                };
                let name = ws.display_name();
                let project = ws.effective_project_name();
                let (title, beside) = if crate::protocol::is_main_name(name) {
                    (project, name)
                } else {
                    (name, project)
                };
                let parts = [
                    beside,
                    ws.branch.as_deref().unwrap_or(""),
                    ws.project_display_name.as_deref().filter(|p| *p != beside).unwrap_or(""),
                    ws.directory(),
                ];
                if let Some(score) = matcher.candidate_parts(title, &parts) {
                    ws_hits.push((score, idx as u32));
                    if agent_lengths & length_bit(name) != 0 {
                        in_rows.extend(state.agent_in_row(ws, state.agents_in(id)));
                    }
                }
            };
            if let Some(indices) = hint.workspaces {
                for &idx in indices {
                    if let Some(id) = state.sorted_workspace_ids.get(idx as usize) {
                        score_ws(idx as usize, id);
                    }
                }
            } else {
                for (idx, id) in state.sorted_workspace_ids.iter().enumerate() {
                    score_ws(idx, id);
                }
            }
            if let Some(out) = &mut matched_workspaces_out {
                out.extend(ws_hits.iter().map(|&(_, idx)| idx));
            }
            if !in_rows.is_empty() {
                agent_hits.retain(|&(_, idx)| !in_rows.contains(searched[idx as usize].as_str()));
            }
            if has_query {
                rank_hits(&mut ws_hits);
                rank_hits(&mut agent_hits);
            }
            workspaces = ws_hits
                .into_iter()
                .map(|(score, idx)| ScoredItem {
                    row: RowRef::Workspace(idx),
                    score,
                })
                .collect();
            agents = agent_hits
                .into_iter()
                .map(|(score, idx)| ScoredItem {
                    row: RowRef::Agent { idx, from_listed },
                    score,
                })
                .collect();
        }
    }

    // 2. Files & Git Changes
    let mut diff_files: Vec<ScoredItem> = Vec::new();
    let mut files: Vec<ScoredItem> = Vec::new();
    if include_files {
        let mut seen_diff_paths = HashSet::new();
        let top_diff_limit = (scope == CommandScope::All).then_some(6usize);
        let top_file_limit = (scope == CommandScope::All).then_some(8usize);

        let mut top_diffs: Vec<(i32, usize)> = Vec::new();
        for (idx, df) in state.explorer.diff_files.iter().enumerate() {
            let name = df.path.rsplit('/').next().unwrap_or(&df.path);
            if let Some(score) = matcher.candidate_str(name, &df.path) {
                seen_diff_paths.insert(df.path.as_str());
                let score = score + 40;
                if let Some(limit) = top_diff_limit {
                    push_top_k(&mut top_diffs, limit, score, idx);
                } else {
                    top_diffs.push((score, idx));
                }
            }
        }
        if top_diff_limit.is_none() && has_query {
            top_diffs.sort_unstable_by_key(|&(score, idx)| (std::cmp::Reverse(score), idx));
        }
        diff_files.reserve(top_diffs.len());
        for (score, idx) in top_diffs {
            let df = &state.explorer.diff_files[idx];
            let status = if df.is_new {
                "A"
            } else if df.is_deleted {
                "D"
            } else {
                df.status.as_deref().unwrap_or("M")
            };
            diff_files.push(ScoredItem {
                row: RowRef::owned(Item::DiffFile {
                    path: df.path.clone(),
                    status: status.to_owned(),
                    additions: df.additions,
                    deletions: df.deletions,
                }),
                score,
            });
        }

        let mut top_files: Vec<(i32, usize)> = Vec::new();
        let has_diffs = !seen_diff_paths.is_empty();
        let mut score_file = |idx: usize, fe: &crate::protocol::FileEntry| {
            if has_diffs && seen_diff_paths.contains(fe.path.as_str()) {
                return;
            }
            if let Some(score) = matcher.candidate_str(&fe.name, &fe.path) {
                if let Some(ref mut out) = matched_files_out {
                    out.push(idx as u32);
                }
                if let Some(limit) = top_file_limit {
                    push_top_k(&mut top_files, limit, score, idx);
                } else {
                    top_files.push((score, idx));
                }
            }
        };
        if let Some(indices) = hint.files {
            for &idx in indices {
                if let Some(fe) = state.explorer.files.get(idx as usize) {
                    score_file(idx as usize, fe);
                }
            }
        } else {
            for (idx, fe) in state.explorer.files.iter().enumerate() {
                score_file(idx, fe);
            }
        }
        if top_file_limit.is_none() && has_query {
            top_files.sort_unstable_by_key(|&(score, idx)| (std::cmp::Reverse(score), idx));
        }
        files.reserve(top_files.len());
        for (score, idx) in top_files {
            files.push(ScoredItem {
                row: RowRef::ExplorerFile(idx as u32),
                score,
            });
        }
    }

    // 3. Commands & AOT Plugin Screens/Commands
    let mut commands: Vec<ScoredItem> = Vec::new();
    let mut aot_items: Vec<ScoredItem> = Vec::new();
    if include_commands {
        for cmd in Command::all_commands() {
            if !cmd.is_available(state) {
                continue;
            }
            let label = cmd.label_for(state);
            if let Some(score) = matcher.candidate_words(label, &[cmd.keywords()]) {
                commands.push(ScoredItem {
                    row: RowRef::owned(Item::Command(cmd)),
                    score,
                });
            }
        }
        for (profile, _) in state.available_profiles() {
            let title = format!("New agent with {}", profile.name);
            let summary = profile.summary(&state.providers);
            if let Some(score) = matcher.candidate_words(&title, &["profile", &summary]) {
                commands.push(ScoredItem {
                    score,
                    row: RowRef::owned(Item::Profile { id: profile.id.clone(), title, summary, icon: profile.icon() }),
                });
            }
        }
        if state.use_builtin_subscriptions() && state.has_plugin(crate::accounts::PLUGIN) {
            use super::plugins::AccountAction;
            for a in &state.subscriptions.accounts {
                let pending = a.next_agent_until.is_some();
                let provider = crate::display::provider_label(&a.family);
                let mut add = |title: String, icon, action| {
                    if let Some(score) =
                        matcher.candidate_words(&title, &["account", a.email.as_deref().unwrap_or_default()])
                    {
                        commands.push(ScoredItem {
                            score,
                            row: RowRef::owned(Item::Account { id: a.id.clone(), title, icon, action }),
                        });
                    }
                };
                if pending || a.selectable(false) {
                    let verb = if pending { "Cancel next agent on" } else { "Use for next agent on" };
                    add(format!("{verb} {provider} · {}", a.label), Icon::SquarePlus, AccountAction::SetNext(!pending));
                }
                if !a.is_default && a.selectable(false) {
                    add(
                        format!("Make {} the default {provider} account", a.label),
                        Icon::Star,
                        AccountAction::SetDefault,
                    );
                }
            }
        }
        sort_scored(&mut commands, has_query);

        if state.config.experimental_aot_plugins {
            for (pid, out) in state
                .aot_plugins
                .loaded_outputs()
                .filter(|(pid, _)| state.lists_compiled(pid))
            {
                let icon = out.nav_icon();
                let plugin_name = state.plugin_name(pid);
                for screen in &out.screens {
                    let title = if screen.title.is_empty() {
                        plugin_name.to_owned()
                    } else {
                        screen.title.clone()
                    };
                    if let Some(score) = matcher.candidate_words(&title, &[plugin_name]) {
                        aot_items.push(ScoredItem {
                            row: RowRef::owned(Item::AotScreen {
                                plugin_id: pid.to_owned(),
                                screen_id: screen.id.clone(),
                                title,
                                icon,
                            }),
                            score,
                        });
                    }
                }
                for cmd in out.commands.iter().filter(|cmd| !cmd.is_slash()) {
                    let title = if cmd.title.is_empty() {
                        cmd.id.clone()
                    } else {
                        cmd.title.clone()
                    };
                    if let Some(score) = matcher.candidate_words(&title, &[plugin_name, &cmd.id]) {
                        aot_items.push(ScoredItem {
                            row: RowRef::owned(Item::AotCommand {
                                plugin_id: pid.to_owned(),
                                command_id: cmd.id.clone(),
                                title,
                                icon,
                            }),
                            score,
                        });
                    }
                }
            }
            sort_scored(&mut aot_items, has_query);
        }
    }

    // 4. Themes (built-in + plugin themes)
    let mut theme_groups = Vec::new();
    if include_themes {
        for (group, found) in matching_themes(state.plugin_themes(), query, |_| true) {
            let items: Vec<_> = found
                .into_iter()
                .map(|(theme, score)| {
                    let item = match theme {
                        ThemeRef::Builtin(kind) => Item::Theme(kind),
                        ThemeRef::Plugin(theme) => Item::PluginTheme {
                            id: theme.id.clone(),
                            name: theme.name.clone(),
                            dark: Palette::from_plugin_theme(theme).dark,
                        },
                    };
                    ScoredItem { row: RowRef::owned(item), score }
                })
                .collect();
            theme_groups.push((group.map_or("Themes", ThemeGroup::label), items));
        }
    }
    // Between other results, one heading is enough.
    let mut themes: Vec<ScoredItem> = Vec::new();
    if scope != CommandScope::Themes {
        themes.extend(theme_groups.drain(..).flat_map(|(_, items)| items));
        sort_scored(&mut themes, has_query);
    }

    // 5. Recent section when browsing All with empty query
    let mut recent: Vec<ScoredItem> = Vec::new();
    if scope == CommandScope::All && !has_query && !state.command_center.recent.is_empty() {
        let mut claimed: HashSet<&str> = HashSet::new();
        for key in &state.command_center.recent {
            let found = workspaces
                .iter()
                .chain(&agents)
                .chain(&commands)
                .chain(&aot_items)
                .chain(&themes)
                .find(|s| s.row.matches_recent_key(state, key));
            if let Some(s) = found {
                claimed.insert(key.as_str());
                recent.push(s.clone());
            }
        }
        if !claimed.is_empty() {
            let drop_claimed = |list: &mut Vec<ScoredItem>| {
                list.retain(|s| !claimed.iter().any(|k| s.row.matches_recent_key(state, k)));
            };
            drop_claimed(&mut workspaces);
            drop_claimed(&mut agents);
            drop_claimed(&mut commands);
            drop_claimed(&mut aot_items);
            drop_claimed(&mut themes);
        }
    }

    let mut sections: PaletteSections = [
        ("Recent", recent),
        ("Workspaces", workspaces),
        ("Agents", agents),
        ("Git changes", diff_files),
        ("Files", files),
        ("Commands", commands),
        ("Compiled plugins", aot_items),
        ("Themes", themes),
    ]
    .into_iter()
    .chain(theme_groups)
    .filter(|(_, items)| !items.is_empty())
    .collect();

    // When searching across All, bubble the section containing the single best hit to the top.
    if scope == CommandScope::All && has_query && sections.len() > 1 {
        sections.sort_by(|a, b| {
            let top_a = a.1.first().map_or(i32::MIN, |s| s.score);
            let top_b = b.1.first().map_or(i32::MIN, |s| s.score);
            top_b.cmp(&top_a)
        });
    }

    let search = &state.command_center.conversation_search;
    if matches!(scope, CommandScope::All | CommandScope::Conversations) && search.query == query.trim() {
        let items: Vec<_> = search.hits()
            .map(|found| ScoredItem {
                row: RowRef::owned(Item::Conversation(found.clone())),
                score: 0,
            })
            .collect();
        if !items.is_empty() {
            sections.push((CONVERSATION_SECTION, items));
        }
    }

    MatchBuild {
        sections,
        matched_agents: matched_agents_out,
        matched_workspaces: matched_workspaces_out,
        matched_files: matched_files_out,
    }
}

/// Texts that find a theme beside its name and group.
fn theme_words(kind: ThemeKind) -> &'static str {
    match kind {
        ThemeKind::Auto => "dark light theme system",
        ThemeKind::VistaAero => "dark theme windows vista aero glass aurora",
        ThemeKind::LiquidGlass => "light theme macos liquid glass tahoe frosted",
        ThemeKind::NextStep => "light theme nextstep next openstep retro classic",
        ThemeKind::HighContrastDark => "dark theme high contrast accessibility low vision readable",
        ThemeKind::HighContrastLight => "light theme high contrast accessibility low vision readable",
        ThemeKind::RosePine => "dark theme rose pine",
        ThemeKind::RosePineDawn => "light theme rose pine dawn",
        ThemeKind::WinXp => "light theme windows xp luna bliss classic",
        ThemeKind::MacOs9 => "light theme macos9 macos-9 mac-os-9 platinum classic-mac os9",
        _ if kind.is_dark() => "dark theme",
        _ => "light theme",
    }
}

/// The themes that match `query` and `fits` with their scores, in groups. With a query, the best come
/// first.
pub(super) fn matching_themes<'a>(
    plugins: impl IntoIterator<Item = &'a AotPluginTheme>,
    query: &str,
    fits: impl Fn(ThemeRef<'a>) -> bool,
) -> ThemeGroups<'a> {
    let query = query.trim();
    let mut matcher = Matcher::new(query);
    let mut found: Vec<_> = crate::theme_list::sections(plugins)
        .into_iter()
        .map(|(group, themes)| {
            let score = |theme: ThemeRef<'a>| {
                let words = match theme {
                    ThemeRef::Builtin(kind) => theme_words(kind),
                    ThemeRef::Plugin(theme) if theme.appearance.eq_ignore_ascii_case("light") => "light theme plugin",
                    ThemeRef::Plugin(_) => "dark theme plugin",
                };
                let hidden = [words, group.map_or("", ThemeGroup::label)];
                Some((theme, matcher.candidate_words(theme.name(), &hidden)?))
            };
            (group, themes.into_iter().filter(|theme| fits(*theme)).filter_map(score).collect::<Vec<_>>())
        })
        .filter(|(_, themes)| !themes.is_empty())
        .collect();
    if !query.is_empty() {
        for (_, themes) in &mut found {
            themes.sort_by_key(|(_, score)| std::cmp::Reverse(*score));
        }
        found.sort_by_key(|(_, themes)| std::cmp::Reverse(themes[0].1));
    }
    found
}

fn cached_matching_sections(
    state: &AppState,
    scope: CommandScope,
    clean_query: &str,
) -> Arc<PaletteSections> {
    let state_key = PaletteStateKey::from_state(state);
    PALETTE_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        if cache.scope == Some(scope)
            && cache.query == clean_query
            && cache.state_key.as_ref() == Some(&state_key)
        {
            return Arc::clone(&cache.sections);
        }
        // Prefix-narrowing: appending characters to an ASCII query can only produce a subset of
        // the previous query's matches under the same state and scope.
        let can_narrow = cache.scope == Some(scope)
            && cache.state_key.as_ref() == Some(&state_key)
            && !cache.query.is_empty()
            && clean_query.len() > cache.query.len()
            && cache.query.is_ascii()
            && clean_query.is_ascii()
            && clean_query.as_bytes()[..cache.query.len()]
                .eq_ignore_ascii_case(cache.query.as_bytes());
        let build = if can_narrow {
            matching_sections_with_hint(
                state,
                scope,
                clean_query,
                NarrowHint {
                    agents: cache.matched_agents.as_deref(),
                    workspaces: cache.matched_workspaces.as_deref(),
                    files: cache.matched_files.as_deref(),
                },
                true,
            )
        } else {
            matching_sections_with_hint(
                state,
                scope,
                clean_query,
                NarrowHint {
                    agents: None,
                    workspaces: None,
                    files: None,
                },
                true,
            )
        };
        let sections = Arc::new(build.sections);
        cache.state_key = Some(state_key);
        cache.scope = Some(scope);
        cache.query.clear();
        cache.query.push_str(clean_query);
        cache.sections = Arc::clone(&sections);
        cache.matched_agents = build.matched_agents;
        cache.matched_workspaces = build.matched_workspaces;
        cache.matched_files = build.matched_files;
        sections
    })
}

/// Everything that matches `query`, under a heading per kind.
#[cfg(test)]
fn matching_items(state: &AppState, query: &str) -> Vec<(&'static str, Vec<Item>)> {
    let (scope, clean, _) = parse_scope_and_query(state.command_center.scope, query);
    matching_sections(state, scope, clean)
        .into_iter()
        .map(|(title, items)| {
            (
                title,
                items
                    .into_iter()
                    .filter_map(|s| s.row.to_item(state))
                    .collect(),
            )
        })
        .collect()
}

/// Whether the palette listed themes when it was last shown. An arrow key may preview one of them.
pub fn lists_themes() -> bool {
    PALETTE_CACHE.with_borrow(|cache| {
        cache.scope == Some(CommandScope::Themes) && !cache.sections.is_empty()
            || cache.sections.iter().any(|(title, rows)| *title == "Themes" && !rows.is_empty())
    })
}

/// The ID of the field to search in.
pub fn field_id() -> egui::Id {
    egui::Id::unique("paseo_cmd_query")
}

/// How long after the last letter a theme that was found is previewed, in seconds. The whole window is
/// painted again for that, and the next letter may find something else.
const TYPING_RESTS: f64 = 0.14;

/// The Ctrl+K command palette: fuzzy search over workspaces, agents, files, commands and themes.
pub fn show_command_center(ctx: &egui::Context, state: &mut AppState) {
    if !state.command_center.open {
        state.prefetch_palette_highlight(ctx, None, None);
        return;
    }
    let popup_open = egui::Popup::is_any_open(ctx);
    if !popup_open && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
        state.close_command_center(ctx);
        return;
    }

    let (active_scope, clean_query, from_prefix) =
        parse_scope_and_query(state.command_center.scope, &state.command_center.query);
    let clean_query = clean_query.to_owned();

    // Populate workspace files/diffs automatically when entering Files scope.
    if active_scope == CommandScope::Files
        && (state.command_center.just_opened || !state.command_center.lists_files)
    {
        state.sync_explorer_for_selected();
    }
    state.command_center.lists_files = active_scope == CommandScope::Files;

    search_conversations(ctx, state, active_scope, &clean_query);
    let sections = cached_matching_sections(state, active_scope, &clean_query);
    let total_count: usize = sections.iter().map(|(_, items)| items.len()).sum();
    let last = total_count.saturating_sub(1);
    let query_empty = state.command_center.query.is_empty();
    let asked = state
        .command_center
        .confirming
        .then_some(state.command_center.selected_index);
    state.command_center.selected_index = state.command_center.selected_index.min(last);

    // Consume navigation keys, Tab scope switching, and Enter BEFORE TextEdit gets them.
    let mut moved = false;
    let mut chosen: Option<Item> = None;
    let mut switch_scope: Option<CommandScope> = None;
    let mut reset_scope_on_backspace = false;

    if !popup_open {
        ctx.input_mut(|i| {
            if i.consume_key(Modifiers::SHIFT, Key::Tab) {
                switch_scope = Some(active_scope.prev());
            } else if i.consume_key(Modifiers::NONE, Key::Tab) {
                switch_scope = Some(active_scope.next());
            } else if query_empty
                && state.command_center.scope != CommandScope::All
                && i.consume_key(Modifiers::NONE, Key::Backspace)
            {
                reset_scope_on_backspace = true;
            }
            if total_count > 0 {
                let selected = &mut state.command_center.selected_index;
                if i.consume_key(Modifiers::NONE, Key::ArrowDown) {
                    *selected = if *selected == last { 0 } else { *selected + 1 };
                    moved = true;
                } else if i.consume_key(Modifiers::NONE, Key::ArrowUp) {
                    *selected = if *selected == 0 { last } else { *selected - 1 };
                    moved = true;
                } else if i.consume_key(Modifiers::NONE, Key::PageDown) {
                    *selected = (*selected + PAGE).min(last);
                    moved = true;
                } else if i.consume_key(Modifiers::NONE, Key::PageUp) {
                    *selected = selected.saturating_sub(PAGE);
                    moved = true;
                } else if query_empty && i.consume_key(Modifiers::NONE, Key::Home) {
                    *selected = 0;
                    moved = true;
                } else if query_empty && i.consume_key(Modifiers::NONE, Key::End) {
                    *selected = last;
                    moved = true;
                } else if i.consume_key(Modifiers::NONE, Key::Enter) {
                    chosen = nth_item(&sections, *selected).and_then(|s| s.row.to_item(state));
                }
            }
        });
    }

    if let Some(next_scope) = switch_scope {
        apply_scope_switch(state, next_scope, from_prefix);
        // Recomputed in the next pass, so that the UI does not flicker.
        ctx.request_discard("palette scope switched");
    } else if reset_scope_on_backspace {
        state.command_center.scope = CommandScope::All;
        state.command_center.selected_index = 0;
        state.command_center.confirming = false;
        state.command_center.typed_at = None;
        ctx.request_discard("palette scope cleared");
    }

    // A selected theme is previewed on the app, at once unless it only came up while typing.
    if moved {
        state.command_center.typed_at = None;
    }
    let typed_for = state.command_center.typed_at.map(|at| ctx.input(|i| i.time) - at);
    let selected_item = nth_item(&sections, state.command_center.selected_index)
        .and_then(|s| s.row.to_item(state));
    match selected_item.as_ref() {
        Some(Item::Theme(_) | Item::PluginTheme { .. }) if typed_for.is_some_and(|time| time < TYPING_RESTS) => {
            let wait = TYPING_RESTS - typed_for.unwrap_or_default();
            ctx.request_repaint_after(Duration::from_secs_f64(wait.max(0.001)));
        }
        Some(Item::Theme(kind)) => state.preview_theme(ctx, *kind),
        Some(Item::PluginTheme { id, .. }) => state.preview_plugin_theme(ctx, id.clone()),
        _ => state.restore_theme_preview(ctx),
    }

    let p = state.palette;
    let screen = ctx.viewport_rect();
    let panel = egui::Id::unique("paseo_cmd_panel");
    if dialog_backdrop(ctx, &p, panel) {
        state.close_command_center(ctx);
        return;
    }

    let enter_hint = match selected_item.as_ref() {
        Some(Item::Command(c)) if state.command_center.confirming && c.asks_first() => "confirm",
        Some(Item::Command(_)) | Some(Item::Account { .. } | Item::AotCommand { .. }) => "run",
        Some(Item::Theme(_) | Item::PluginTheme { .. }) => "apply",
        Some(Item::DiffFile { .. }) => "view diff",
        Some(Item::Conversation(_)) => "open match",
        Some(Item::ExplorerFile { is_dir: false, .. }) => "preview",
        _ => "open",
    };
    let search = &state.command_center.conversation_search;
    let show_search_status = active_scope == CommandScope::Conversations
        || sections.is_empty()
        || matches!(selected_item.as_ref(), Some(Item::Conversation(_)));
    let footer_context = if show_search_status && !search.query.is_empty() && search.busy() {
        Some("Searching conversations…".to_owned())
    } else if show_search_status && !search.query.is_empty() && search.failed {
        Some("Showing matches from loaded conversations".to_owned())
    } else if show_search_status && search.more {
        Some("More conversations match. Refine your search.".to_owned())
    } else {
        selected_item.as_ref().and_then(|item| item.footer_context(state))
    };

    let ppp = ctx.pixels_per_point();
    let search_h = ui_row(SEARCH_HEIGHT);
    let scope_h = ui_row(SCOPE_BAR_HEIGHT);
    let footer_h = ui_row(FOOTER_HEIGHT);
    let row_h = sections.iter()
        .map(|(title, _)| result_row_height(title))
        .fold(ui_row(34.0), f32::max);
    let (top_margin, list_max_h) = palette_vertical_budget(screen.height(), search_h, scope_h, footer_h, row_h);
    let list_max_h = height_of_whole_rows(sections.iter().map(|(title, items)| (*title, items.len())), list_max_h);
    let min_width = 240.0_f32.min(screen.width());
    let width = (screen.width() - 32.0).clamp(min_width, ui_row(PANEL_WIDTH)).round_to_pixels(ppp);
    let pos = Pos2::new(
        (screen.center().x - width * 0.5).round_to_pixels(ppp),
        (screen.top() + top_margin).round_to_pixels(ppp),
    );

    let mut clicked_scope: Option<CommandScope> = None;
    let mut hovered_index = None;
    let pointer = ctx.input(|i| i.pointer.hover_pos());
    let palette = &mut state.command_center;
    if moved || pointer != palette.prefetch_pointer {
        palette.prefetch_from_pointer = !moved;
        palette.prefetch_pointer = pointer;
    }
    let typed_at = palette.typed_at;

    egui::Area::new(panel)
        .order(egui::Order::Foreground)
        .fixed_pos(pos)
        .show(ctx, |ui| {
            let radius = panel_radius(&p);
            let frame = egui::Frame::new()
                .fill(p.surface1)
                .stroke(Stroke::new(1.0, p.surface1.blend(p.border_accent)))
                .corner_radius(CornerRadius::same(radius))
                .shadow(p.shadow(ui.visuals().window_shadow))
                .show(ui, |ui| {
                    ui.set_width(width);
                    ui.spacing_mut().item_spacing = Vec2::ZERO;
                    show_search(
                        ui,
                        state,
                        &p,
                        search_h,
                        active_scope,
                        from_prefix,
                        total_count,
                        popup_open,
                        &mut clicked_scope,
                    );
                    hairline(ui, &p);
                    show_scope_bar(ui, &p, scope_h, active_scope, &mut clicked_scope);
                    hairline(ui, &p);
                    let area = egui::ScrollArea::vertical()
                        .max_height(list_max_h)
                        .auto_shrink([false, true]);
                    kept_scroll(ui, "palette", area, |ui, area| {
                        area.show_viewport(ui, |ui, viewport| {
                            show_sections(
                                ui,
                                state,
                                &p,
                                active_scope,
                                &clean_query,
                                &sections,
                                viewport,
                                moved,
                                &mut chosen,
                                &mut hovered_index,
                            );
                        })
                    });
                    hairline(ui, &p);
                    show_footer(ui, &p, footer_h, total_count > 0, enter_hint, footer_context.as_deref());
                });
            if let Some(g) = p.glass {
                super::glass::paint_glass_overlay_chrome(ui.painter(), frame.response.rect, f32::from(radius), g, 0.92);
            }
        });

    if let Some(next_scope) = clicked_scope {
        state.prefetch_palette_highlight(ctx, None, None);
        apply_scope_switch(state, next_scope, from_prefix);
        ctx.request_repaint();
        return;
    }

    let Some(item) = chosen else {
        let highlight = if switch_scope.is_some() || reset_scope_on_backspace || typed_at != state.command_center.typed_at {
            None
        } else if let Some(index) = hovered_index.filter(|_| state.command_center.prefetch_from_pointer) {
            nth_item(&sections, index).and_then(|s| s.row.to_item(state))
        } else {
            selected_item
        };
        prefetch_highlight(ctx, state, highlight.as_ref());
        let palette = &mut state.command_center;
        palette.confirming &= !moved && asked == Some(palette.selected_index);
        return;
    };
    let found_pos = position_of_item(state, &sections, &item);
    let palette = &mut state.command_center;
    if let Some(at) = found_pos {
        palette.selected_index = at;
    }
    let confirmed = asked == Some(palette.selected_index);
    palette.confirming = matches!(item, Item::Command(c) if c.asks_first()) && !confirmed;
    if !palette.confirming {
        if let Some(key) = item.recent_key() {
            palette.record_recent(key);
        }
        let is_theme = matches!(item, Item::Theme(_) | Item::PluginTheme { .. });
        let takes_own_focus = matches!(
            item,
            Item::Conversation(_)
                | Item::AotScreen { .. }
                | Item::Command(
                    Command::AddProject
                        | Command::Stroll
                        | Command::Settings
                        | Command::ExperimentalSettings
                        | Command::SetupWizard
                        | Command::FeatureTour
                        | Command::LocalDaemonControl
                        | Command::LocalDaemonStart
                        | Command::LocalDaemonStop
                        | Command::LocalDaemonRestart
                        | Command::LocalDaemonLogs
                        | Command::LocalDaemonDoctor
                        | Command::Find
                        | Command::ToggleQuickTerminal
                        | Command::Open(_)
                        | Command::TerminalTabs
                        | Command::BrowserTabs
                        | Command::CuaDesktopTab
                        | Command::ToggleVibeMode
                )
        );
        palette.open = false;
        state.prefetch_palette_highlight(ctx, None, None);
        if !is_theme {
            state.restore_theme_preview(ctx);
        }
        run(ctx, state, item);
        let composer_view = matches!(state.active_view, ActiveView::Conversation | ActiveView::NewWorkspace);
        let modal_or_overlay = state.find.open
            || state.loss_question.is_some()
            || state.yolo_confirm_open
            || state.add_project.open
            || state.quick_terminal.is_visible();
        if !takes_own_focus && composer_view && !modal_or_overlay {
            state.focus_composer = true;
        } else if modal_or_overlay {
            state.focus_composer = false;
        }
    }
}

fn prefetch_highlight(ctx: &egui::Context, state: &mut AppState, item: Option<&Item>) {
    match item {
        Some(Item::Agent(id)) => state.prefetch_palette_highlight(ctx, Some(id), None),
        Some(Item::Workspace(id)) => state.prefetch_palette_highlight(ctx, None, Some(id)),
        _ => state.prefetch_palette_highlight(ctx, None, None),
    }
}

/// Computes `(top_margin, list_max_height)` so the palette fits inside `viewport_height`,
/// including short 300 px windows at the maximum 21 px interface font size.
fn palette_vertical_budget(
    viewport_height: f32,
    search_h: f32,
    scope_h: f32,
    footer_h: f32,
    row_h: f32,
) -> (f32, f32) {
    let chrome_h = search_h + scope_h + footer_h + 3.0;
    let top_margin = (viewport_height * 0.09)
        .clamp(8.0, 92.0)
        .min(((viewport_height - chrome_h - row_h) * 0.5).max(8.0));
    let max_panel_h = (viewport_height - top_margin - 8.0)
        .min(PANEL_MAX_HEIGHT)
        .max(chrome_h + row_h);
    let list_max_h = (max_panel_h - chrome_h).max(row_h);
    (top_margin, list_max_h)
}

/// The height, `max` at most, at which a list that is cut off ends with a whole row.
fn height_of_whole_rows<'a>(sections: impl Iterator<Item = (&'a str, usize)>, max: f32) -> f32 {
    let mut bottom = LIST_PAD;
    let mut whole = max;
    for (i, (title, rows)) in sections.enumerate() {
        let row_h = result_row_height(title);
        let top = bottom + ui_row(SECTION_HEADER_HEIGHT) + if i > 0 { SECTION_GAP } else { 0.0 };
        let fit = (((max - LIST_PAD - top) / row_h).max(0.0) as usize).min(rows);
        bottom = top + fit as f32 * row_h;
        if fit > 0 {
            whole = bottom + LIST_PAD;
        }
        if fit < rows {
            return whole;
        }
    }
    max
}

const fn panel_radius(p: &Palette) -> u8 {
    if p.macos9 || p.win2k || p.nextstep {
        0
    } else if p.winxp {
        4
    } else {
        12
    }
}

const fn item_radius(p: &Palette) -> u8 {
    if p.macos9 || p.win2k || p.nextstep {
        0
    } else if p.winxp {
        4
    } else {
        6
    }
}

const fn badge_radius(p: &Palette) -> u8 {
    if p.macos9 || p.win2k || p.nextstep {
        0
    } else if p.winxp {
        3
    } else {
        5
    }
}

fn apply_scope_switch(state: &mut AppState, next_scope: CommandScope, had_prefix: bool) {
    if had_prefix {
        let trimmed = state.command_center.query.trim_start();
        if let Some(first) = trimmed.chars().next() {
            state.command_center.query = trimmed[first.len_utf8()..].trim_start().to_owned();
        }
    }
    state.command_center.scope = next_scope;
    state.command_center.selected_index = 0;
    state.command_center.confirming = false;
    state.command_center.typed_at = None;
}

fn scope_icon(scope: CommandScope) -> Icon {
    match scope {
        CommandScope::All => Icon::Search,
        CommandScope::Workspaces => Icon::FolderGit2,
        CommandScope::Commands => Icon::Zap,
        CommandScope::Files => Icon::File,
        CommandScope::Themes => Icon::Palette,
        CommandScope::Conversations => Icon::MessageSquare,
    }
}

fn scope_placeholder(scope: CommandScope) -> &'static str {
    match scope {
        CommandScope::All => "Search workspaces, agents, files, commands and themes",
        CommandScope::Workspaces => "Search workspaces and agents",
        CommandScope::Commands => "Search commands",
        CommandScope::Files => "Search workspace files and changes",
        CommandScope::Themes => "Search themes",
        CommandScope::Conversations => "Search agents and their conversations",
    }
}

#[allow(clippy::too_many_arguments)]
fn show_search(
    ui: &mut Ui,
    state: &mut AppState,
    p: &Palette,
    height: f32,
    active_scope: CommandScope,
    from_prefix: bool,
    total_count: usize,
    popup_open: bool,
    clicked_scope: &mut Option<CommandScope>,
) {
    let ppp = ui.pixels_per_point();
    let size = Vec2::new(ui.available_width(), height);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let cy = rect.center().y;

    let icon_tint = if active_scope == CommandScope::All {
        p.foreground_muted
    } else {
        p.accent_text()
    };
    let icon_at = Pos2::new(rect.left() + 24.0, cy);
    paint_icon(ui, scope_icon(active_scope), icon_at, 16.0, icon_tint);

    let mut left_x = rect.left() + 42.0;

    // Inline active scope chip when an explicit scope pill is active (not prefix-typed).
    if active_scope != CommandScope::All && !from_prefix {
        let label = active_scope.label();
        let max_chip_w = (rect.width() * 0.36).max(64.0);
        let galley = truncated_galley(
            ui.painter(),
            label,
            ui_font(Weight::Medium, 12.0),
            p.foreground,
            (max_chip_w - 28.0).max(24.0),
        );
        let chip_w = (galley.size().x + 28.0).ceil();
        let chip_h = ui_row(22.0);
        let chip_rect = Rect::from_min_size(
            Pos2::new(left_x, cy - chip_h * 0.5),
            Vec2::new(chip_w, chip_h),
        )
        .round_to_pixels(ppp);
        let chip_resp = ui
            .interact(
                chip_rect,
                ui.scope_id().with("scope_chip_clear"),
                Sense::click(),
            )
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        chip_resp.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), format!("Clear {label} scope"))
        });
        let bg = if chip_resp.hovered() {
            selected_fill(p).blend(hover_fill(p))
        } else {
            selected_fill(p)
        };
        ui.painter().rect(
            chip_rect,
            CornerRadius::same(item_radius(p)),
            bg,
            Stroke::new(1.0, p.border),
            StrokeKind::Inside,
        );
        paint_focus_ring(ui, p, chip_rect, &chip_resp);
        let chip_p = &p.in_row_on(true, p.surface1.blend(bg));
        let text_top = row_galley_top(ui.painter(), cy, &galley);
        ui.painter()
            .galley_with_override_text_color(Pos2::new(chip_rect.left() + 8.0, text_top), galley, chip_p.foreground);
        paint_icon(
            ui,
            Icon::X,
            Pos2::new(chip_rect.right() - 10.0, cy),
            11.0,
            if chip_resp.hovered() { chip_p.foreground } else { chip_p.foreground_muted },
        );
        let chip_tip = format!("Clear {label} filter");
        let chip_shortcut = state.command_center.query.is_empty().then_some("Backspace");
        if tooltip(chip_resp, p, &chip_tip, chip_shortcut).clicked() {
            *clicked_scope = Some(CommandScope::All);
        }
        left_x = chip_rect.right() + 8.0;
    }

    // Right side: clear button (when query non-empty) + result count.
    let mut right_x = rect.right() - 14.0;
    if !state.command_center.query.is_empty() {
        let clear_size = ui_row(22.0);
        let clear_rect = Rect::from_min_size(
            Pos2::new(right_x - clear_size, cy - clear_size * 0.5),
            Vec2::splat(clear_size),
        )
        .round_to_pixels(ppp);
        let clear_resp = ui
            .interact(clear_rect, ui.scope_id().with("cmd_clear"), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        clear_resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), "Clear search"));
        paint_hover(ui, p, clear_resp.id, clear_rect, CornerRadius::same(badge_radius(p)), clear_resp.hovered());
        paint_focus_ring(ui, p, clear_rect, &clear_resp);
        paint_icon(
            ui,
            Icon::X,
            clear_rect.center(),
            13.0,
            if clear_resp.hovered() {
                p.foreground
            } else {
                p.foreground_muted
            },
        );
        if tooltip(clear_resp, p, "Clear search", None).clicked() {
            state.command_center.query.clear();
            state.command_center.selected_index = 0;
            state.command_center.confirming = false;
            state.command_center.typed_at = None;
        }
        right_x = clear_rect.left() - 6.0;
    }

    let conv_search = &state.command_center.conversation_search;
    let conv_searching = matches!(active_scope, CommandScope::All | CommandScope::Conversations)
        && !conv_search.query.is_empty()
        && conv_search.busy();
    if !state.command_center.query.is_empty() && (total_count > 0 || !conv_searching) {
        let count_text = if active_scope == CommandScope::Conversations && conv_search.more && total_count > 0 {
            format!("{total_count}+ matches")
        } else if total_count == 1 {
            "1 match".to_owned()
        } else {
            format!("{total_count} matches")
        };
        let count_galley = cached_no_wrap_galley(
            ui.painter(),
            &count_text,
            ui_font(Weight::Regular, 12.0),
            p.foreground_extra_muted,
        );
        let count_x = right_x - count_galley.size().x;
        if count_x > left_x + 120.0 {
            let top = row_galley_top(ui.painter(), cy, &count_galley);
            ui.painter()
                .galley(Pos2::new(count_x, top), count_galley, p.foreground_extra_muted);
            right_x = count_x - 10.0;
        }
    }

    let line = Rect::from_x_y_ranges(left_x..=right_x.max(left_x), rect.y_range());
    let id = field_id();
    if state.command_center.just_opened {
        ui.memory_mut(|memory| memory.request_focus(id));
    }
    let resp = put_line_edit(
        ui,
        p,
        line,
        id,
        &mut state.command_center.query,
        scope_placeholder(active_scope),
        ui_font(Weight::Regular, 15.0),
        false,
    );
    if resp.changed() {
        ui.ctx().request_repaint();
        state.command_center.typed_at = Some(ui.input(|i| i.time));
        state.command_center.selected_index = 0;
        state.command_center.confirming = false;
    }
    if !popup_open && !resp.has_focus() {
        resp.request_focus();
    }
    if state.command_center.just_opened {
        state.command_center.confirming = false;
        state.command_center.selected_index = 0;
        state.command_center.just_opened = false;
    }
}

fn show_scope_bar(
    ui: &mut Ui,
    p: &Palette,
    height: f32,
    active_scope: CommandScope,
    clicked_scope: &mut Option<CommandScope>,
) {
    let ppp = ui.pixels_per_point();
    let avail_w = ui.available_width();
    let pill_h = ui_row(22.0);
    let radius = item_radius(p);

    struct ScopeLayout {
        scope: CommandScope,
        active: bool,
        has_chat_icon: bool,
        prefix_w: f32,
        pill_w: f32,
        label_galley: Arc<egui::Galley>,
        prefix_galley: Option<Arc<egui::Galley>>,
        text_color: egui::Color32,
        accent_color: egui::Color32,
    }

    let mut total_w = 24.0_f32;
    let mut items = Vec::with_capacity(CommandScope::ALL.len());
    for (idx, scope) in CommandScope::ALL.into_iter().enumerate() {
        let active = scope == active_scope;
        let sp = p.when_selected(active);
        let label = scope.label();
        let text_color = if active { sp.foreground } else { sp.foreground_muted };
        let accent_color = if active { sp.accent_text() } else { sp.foreground_extra_muted };
        let label_galley = cached_no_wrap_galley(
            ui.painter(),
            label,
            ui_font(if active { Weight::Medium } else { Weight::Regular }, 12.0),
            text_color,
        );
        let prefix_galley = scope.prefix().map(|ch| {
            let mut buf = [0u8; 4];
            let s = ch.encode_utf8(&mut buf);
            cached_no_wrap_galley(ui.painter(), s, ui_mono(11.0), accent_color)
        });
        let has_chat_icon = scope == CommandScope::Conversations;
        let chat_icon_px = icon_px(12.0);
        let prefix_w = if has_chat_icon {
            chat_icon_px + 5.0
        } else {
            prefix_galley.as_ref().map_or(0.0, |g| g.size().x + 5.0)
        };
        let pill_w = (label_galley.size().x + prefix_w + 16.0).ceil();
        if idx > 0 {
            total_w += 5.0;
        }
        total_w += pill_w;
        items.push(ScopeLayout {
            scope,
            active,
            has_chat_icon,
            prefix_w,
            pill_w,
            label_galley,
            prefix_galley,
            text_color,
            accent_color,
        });
    }

    let last_scope_key = egui::Id::unique("palette_scope_last_active");
    let scope_changed = ui.ctx().data_mut(|d| {
        let prev = d.get_temp::<CommandScope>(last_scope_key);
        d.insert_temp(last_scope_key, active_scope);
        prev != Some(active_scope)
    });

    let paint_pills = |ui: &mut Ui, bar: Rect, scroll_active: bool| {
        let cy = bar.center().y;
        let mut x = bar.left() + 12.0;
        let pill = Pill::new(ui, egui::Id::unique("palette_scope_pill"));
        for item in items {
            let pill_rect = Rect::from_min_size(
                Pos2::new(x, cy - pill_h * 0.5),
                Vec2::new(item.pill_w, pill_h),
            )
            .round_to_pixels(ppp);
            let resp = ui
                .interact(
                    pill_rect,
                    ui.scope_id().with(("scope_pill", item.scope as u8)),
                    Sense::click(),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            let label = item.scope.label();
            resp.widget_info(|| {
                egui::WidgetInfo::selected(egui::Role::RadioButton, ui.is_enabled(), item.active, label)
            });
            if scroll_active && scope_changed && item.active {
                ui.scroll_to_rect(pill_rect.expand2(Vec2::new(8.0, 0.0)), None);
            }
            let bare = !item.active || pill.select(ui, resp.id, pill_rect);
            paint_focus_ring(ui, p, pill_rect, &resp);
            paint_hover(ui, p, resp.id, pill_rect, CornerRadius::same(radius), bare && resp.hovered());
            let mut cx = pill_rect.left() + 8.0;
            if item.has_chat_icon {
                let tint = if item.active { item.accent_color } else { p.foreground_muted };
                paint_icon(ui, Icon::MessageSquare, Pos2::new(cx + icon_px(12.0) * 0.5, cy), 12.0, tint);
                cx += item.prefix_w;
            }
            if let Some(pg) = item.prefix_galley {
                let pw = pg.size().x;
                let top = row_galley_top(ui.painter(), cy, &pg);
                ui.painter().galley(Pos2::new(cx, top), pg, item.accent_color);
                cx += pw + 5.0;
            }
            let top = row_galley_top(ui.painter(), cy, &item.label_galley);
            ui.painter().galley(Pos2::new(cx, top), item.label_galley, item.text_color);
            let mut prefix_buf = [0u8; 4];
            let shortcut = item.scope.prefix().map(|ch| ch.encode_utf8(&mut prefix_buf) as &str);
            let tip = if item.scope == CommandScope::All {
                "Show all categories".to_owned()
            } else {
                format!("Filter by {label}")
            };
            if tooltip(resp, p, &tip, shortcut).clicked() && !item.active {
                *clicked_scope = Some(item.scope);
            }
            x = pill_rect.right() + 5.0;
        }
        pill.paint_styled(ui, p, radius, selected_fill(p));
    };

    if total_w <= avail_w {
        let (bar, _) = ui.allocate_exact_size(Vec2::new(avail_w, height), Sense::hover());
        paint_pills(ui, bar, false);
    } else {
        egui::ScrollArea::horizontal()
            .id_salt("palette_scope_scroll")
            .max_width(avail_w)
            .max_height(height)
            .auto_shrink([false, true])
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
            .show(ui, |ui| {
                let (bar, _) = ui.allocate_exact_size(Vec2::new(total_w, height), Sense::hover());
                paint_pills(ui, bar, true);
            });
    }
}

#[allow(clippy::too_many_arguments)]
fn show_sections(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    scope: CommandScope,
    clean_query: &str,
    sections: &[(&'static str, Vec<ScoredItem>)],
    viewport: Rect,
    moved: bool,
    chosen: &mut Option<Item>,
    hovered_index: &mut Option<usize>,
) {
    let origin = ui.max_rect().min;
    let left_x = origin.x + LIST_PAD;
    let inner_w = (ui.available_width() - 2.0 * LIST_PAD).max(0.0);

    if sections.is_empty() {
        let empty_h = ui_row(64.0);
        ui.set_height(empty_h + 2.0 * LIST_PAD);
        let rect = Rect::from_min_size(Pos2::new(left_x, origin.y + LIST_PAD), Vec2::new(inner_w, empty_h));
        let search = &state.command_center.conversation_search;
        let searching = !search.query.is_empty() && search.busy();
        let connected = matches!(state.connection, crate::state::ConnectionState::Connected(_));
        let files_loading = scope == CommandScope::Files
            && state.selected_directory().is_some()
            && state.explorer.file_error.is_none()
            && !state.explorer.files_loaded
            && connected;
        let files_failed = scope == CommandScope::Files
            && state.selected_directory().is_some()
            && state.explorer.file_error.is_some();
        let conv_failed = scope == CommandScope::Conversations && !clean_query.is_empty() && search.failed;
        let busy = searching || files_loading;
        let msg = if scope == CommandScope::Conversations && clean_query.is_empty() {
            "Search messages, session titles or IDs"
        } else if searching {
            "Searching conversations…"
        } else if scope == CommandScope::Files && state.selected_directory().is_none() {
            "Open a workspace to search files"
        } else if files_failed {
            "Could not load workspace files"
        } else if files_loading {
            "Loading workspace files…"
        } else if scope == CommandScope::Files && clean_query.is_empty() {
            "No files in this workspace"
        } else if scope == CommandScope::Workspaces && clean_query.is_empty() {
            "No workspaces or agents yet"
        } else if conv_failed {
            "No matching loaded conversations"
        } else if scope == CommandScope::Conversations {
            "No matching conversations"
        } else if scope != CommandScope::All && !clean_query.is_empty() {
            "No matches. Press Tab to switch scope."
        } else {
            "No matches"
        };
        let galley = truncated_galley(
            ui.painter(),
            msg,
            ui_font(Weight::Regular, 13.0),
            p.foreground_muted,
            (inner_w - 44.0).max(0.0),
        );
        let has_icon = busy || files_failed || conv_failed || scope == CommandScope::Conversations;
        let icon_width = if has_icon { 24.0 } else { 0.0 };
        let x = rect.center().x - (galley.size().x + icon_width) * 0.5;
        let center = Pos2::new(x + 7.0, rect.center().y);
        if busy {
            if crate::motion::is_on() {
                paint_spinner(ui.painter(), center, 6.0, p.accent_text(), state.anim_time());
                ui.ctx().request_repaint();
            } else {
                paint_waiting_ring(ui.painter(), center, 6.0, p.accent_text());
            }
        } else if files_failed {
            paint_icon(ui, Icon::TriangleAlert, center, 14.0, p.status_text(p.status_danger, p.surface1));
        } else if conv_failed {
            paint_icon(ui, Icon::TriangleAlert, center, 14.0, p.status_text(p.status_warning, p.surface1));
        } else if has_icon {
            paint_icon(ui, Icon::MessageSquare, center, 14.0, p.foreground_muted);
        }
        let top = row_galley_top(ui.painter(), rect.center().y, &galley);
        ui.painter().galley(Pos2::new(x + icon_width, top), galley, p.foreground_muted);
        return;
    }

    let header_h = ui_row(SECTION_HEADER_HEIGHT);
    let mut inner_h = 0.0_f32;
    for (i, (title, items)) in sections.iter().enumerate() {
        if i > 0 {
            inner_h += SECTION_GAP;
        }
        inner_h += header_h + items.len() as f32 * result_row_height(title);
    }
    ui.set_height(inner_h + 2.0 * LIST_PAD);

    let row_radius = item_radius(p);
    let mut highlight_matcher = (!clean_query.is_empty()).then(|| Matcher::new(clean_query));
    let selected_idx = state.command_center.selected_index;
    let pill = Pill::new(ui, egui::Id::unique("palette_pill"));
    let mut y = LIST_PAD;
    let mut base_index = 0usize;

    for (i, (title, items)) in sections.iter().enumerate() {
        let row_h = result_row_height(title);
        if i > 0 {
            y += SECTION_GAP;
        }
        let header_top = y;
        let header_bottom = header_top + header_h;
        if header_bottom >= viewport.top() && header_top <= viewport.bottom() {
            let hrect = Rect::from_min_size(
                Pos2::new(left_x, origin.y + header_top),
                Vec2::new(inner_w, header_h),
            );
            let hcy = hrect.center().y;
            let count_str = if *title == CONVERSATION_SECTION && state.command_center.conversation_search.more {
                format!("{}+", items.len())
            } else {
                items.len().to_string()
            };
            let count_galley = cached_no_wrap_galley(
                ui.painter(),
                &count_str,
                ui_font(Weight::Regular, 11.0),
                p.foreground_extra_muted,
            );
            let count_x = hrect.right() - ROW_PAD_RIGHT - count_galley.size().x;
            let count_top = row_galley_top(ui.painter(), hcy, &count_galley);
            ui.painter().galley(
                Pos2::new(count_x, count_top),
                count_galley,
                p.foreground_extra_muted,
            );
            let title_x = hrect.left() + 8.0;
            let max_title_w = (count_x - title_x - 8.0).max(0.0);
            let title_font = ui_font(Weight::Medium, 11.0);
            let title_galley = cached_no_wrap_galley(
                ui.painter(),
                title,
                title_font.clone(),
                p.foreground_extra_muted,
            );
            let title_galley = if title_galley.size().x <= max_title_w {
                title_galley
            } else {
                truncated_galley(
                    ui.painter(),
                    title,
                    title_font,
                    p.foreground_extra_muted,
                    max_title_w,
                )
            };
            let title_top = row_galley_top(ui.painter(), hcy, &title_galley);
            ui.painter().galley(
                Pos2::new(title_x, title_top),
                title_galley,
                p.foreground_extra_muted,
            );
        }
        y = header_bottom;

        let section_end_idx = base_index + items.len();
        let items_top = y;
        let items_bottom = items_top + items.len() as f32 * row_h;

        // Visible row slice via O(1) division instead of iterating all N rows.
        let (first_vis, last_vis) = if items_bottom < viewport.top() || items_top > viewport.bottom() {
            (0, 0)
        } else {
            let f = ((viewport.top() - items_top) / row_h).floor().max(0.0) as usize;
            let l = (((viewport.bottom() - items_top) / row_h).ceil().max(0.0) as usize).min(items.len());
            (f.min(items.len()), l)
        };

        // Ensure the selected row always updates its pill & scroll target even when off-viewport.
        if selected_idx >= base_index && selected_idx < section_end_idx {
            let j = selected_idx - base_index;
            if j < first_vis || j >= last_vis {
                let row_y = items_top + j as f32 * row_h;
                let rect = Rect::from_min_size(
                    Pos2::new(left_x, origin.y + row_y),
                    Vec2::new(inner_w, row_h),
                );
                if moved {
                    let above = if selected_idx == 0 {
                        ui_row(32.0)
                    } else if j == 0 {
                        header_h
                    } else {
                        0.0
                    };
                    let target = rect.with_min_y(rect.top() - above);
                    scroll_into_view(ui, target);
                }
                let _ = pill.select(ui, egui::Id::unique(("palette_row", selected_idx)), rect);
            }
        }

        for j in first_vis..last_vis {
            let index = base_index + j;
            let scored = &items[j];
            let selected = index == selected_idx;
            let row_y = items_top + j as f32 * row_h;
            let rect = Rect::from_min_size(
                Pos2::new(left_x, origin.y + row_y),
                Vec2::new(inner_w, row_h),
            );
            let resp = ui
                .interact(
                    rect,
                    ui.scope_id().with(("palette_row", index)),
                    Sense::click(),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            if selected && moved {
                let above = if index == 0 {
                    ui_row(32.0)
                } else if j == 0 {
                    header_h
                } else {
                    0.0
                };
                let target = rect.with_min_y(rect.top() - above);
                scroll_into_view(ui, target);
            }
            let bare = !selected || pill.select(ui, egui::Id::unique(("palette_row", index)), rect);
            paint_hover(ui, p, resp.id, rect, CornerRadius::same(row_radius), bare && resp.hovered());
            resp.widget_info(|| {
                let name = scored.row.label(state);
                let is_plugin = matches!(&scored.row, RowRef::Owned(item) if matches!(**item, Item::PluginTheme { .. }));
                let name = if is_plugin { plugin_theme_name(name).into() } else { Cow::Borrowed(name) };
                egui::WidgetInfo::selected(egui::Role::Button, true, selected, name)
            });
            if ui.is_rect_visible(rect)
                && let Some(item) = scored.row.to_item(state)
            {
                let asks = selected && state.command_center.confirming;
                let matches = highlight_matcher
                    .as_mut()
                    .and_then(|m| m.score(scored.row.label(state)))
                    .map_or_else(Vec::new, |(_, idx)| idx);
                let hot = resp.hovered();
                if hot {
                    *hovered_index = Some(index);
                }
                let fill = if selected { selected_fill(p) } else { hover_fill(p) };
                let p = &p.in_row_on(selected || hot, p.surface1.blend(fill));
                if let Item::Conversation(hit) = &item {
                    let snippet_matches = highlight_matcher
                        .as_mut()
                        .and_then(|m| m.score(&hit.snippet))
                        .map_or_else(Vec::new, |(_, idx)| idx);
                    paint_conversation(ui, state, p, hit, &matches, &snippet_matches, rect, selected);
                } else {
                    paint_item(ui, state, p, &item, &matches, rect, asks);
                }
            }
            let activate = if selected && state.command_center.confirming {
                super::widgets::clicked_alone(&resp)
            } else {
                resp.clicked()
            };
            if activate {
                *chosen = scored.row.to_item(state);
            }
        }
        y = items_bottom;
        base_index = section_end_idx;
    }
    pill.paint_styled(ui, p, row_radius, selected_fill(p));
}

/// Paints `text` on one truncated line with fuzzy-matched character indices highlighted in accent.
fn paint_highlighted_text(
    painter: &egui::Painter,
    left_x: f32,
    center_y: f32,
    max_width: f32,
    text: &str,
    matches: &[usize],
    p: &Palette,
) {
    paint_highlighted_text_styled(
        painter,
        left_x,
        center_y,
        max_width,
        text,
        matches,
        14.0,
        Weight::Regular,
        p.foreground,
        Weight::SemiBold,
        p.accent_text(),
    );
}

#[allow(clippy::too_many_arguments)]
fn paint_highlighted_text_styled(
    painter: &egui::Painter,
    left_x: f32,
    center_y: f32,
    max_width: f32,
    text: &str,
    matches: &[usize],
    size: f32,
    normal_weight: Weight,
    normal_color: egui::Color32,
    match_weight: Weight,
    match_color: egui::Color32,
) {
    if max_width <= 8.0 || text.is_empty() {
        return;
    }
    if matches.is_empty() {
        paint_truncated_text(
            painter,
            left_x,
            center_y,
            max_width,
            text,
            ui_font(normal_weight, size),
            normal_color,
        );
        return;
    }
    let normal_fmt = TextFormat {
        font_id: ui_font(normal_weight, size),
        color: normal_color,
        ..Default::default()
    };
    let match_fmt = TextFormat {
        font_id: ui_font(match_weight, size),
        color: match_color,
        ..Default::default()
    };
    let mut job = LayoutJob::default();
    job.wrap = TextWrapping::truncate_at_width(max_width.max(0.0));

    let mut m_idx = 0usize;
    let mut run_start = 0usize;
    let mut run_matched = false;
    let mut has_run = false;

    for (ci, (bi, _)) in text.char_indices().enumerate() {
        while m_idx < matches.len() && matches[m_idx] < ci {
            m_idx += 1;
        }
        let is_match = m_idx < matches.len() && matches[m_idx] == ci;
        if !has_run {
            run_start = bi;
            run_matched = is_match;
            has_run = true;
        } else if is_match != run_matched {
            job.append(
                &text[run_start..bi],
                0.0,
                if run_matched {
                    match_fmt.clone()
                } else {
                    normal_fmt.clone()
                },
            );
            run_start = bi;
            run_matched = is_match;
        }
    }
    if has_run {
        job.append(
            &text[run_start..],
            0.0,
            if run_matched { match_fmt } else { normal_fmt },
        );
    }
    let galley = painter.layout_job(job);
    let top = row_galley_top(painter, center_y, &galley);
    painter.galley(Pos2::new(left_x, top), galley, normal_color);
}

/// Paints a small tinted pill matching `widgets::badge`, anchored to `right_x`, returning the new left x.
pub(super) fn paint_inline_pill(
    ui: &Ui,
    p: &Palette,
    right_x: f32,
    center_y: f32,
    tone: Tone,
    text: &str,
) -> f32 {
    let ppp = ui.pixels_per_point();
    let fill = tone.badge_fill(p);
    let color = p.status_text(tone.color(p), p.surface1.blend(fill));
    let galley = cached_no_wrap_galley(ui.painter(), text, ui_font(Weight::Medium, 11.0), color);
    let w = (galley.size().x + 12.0).ceil();
    let h = ui_row(18.0);
    let rect = Rect::from_min_size(
        Pos2::new(right_x - w, center_y - h * 0.5),
        Vec2::new(w, h),
    )
    .round_to_pixels(ppp);
    if p.high_contrast || p.eink {
        ui.painter().rect(
            rect,
            CornerRadius::same(badge_radius(p)),
            fill,
            Stroke::new(1.0, p.border_accent),
            StrokeKind::Inside,
        );
    } else {
        ui.painter().rect_filled(rect, CornerRadius::same(badge_radius(p)), fill);
    }
    let top = row_galley_top(ui.painter(), center_y, &galley);
    ui.painter()
        .galley(Pos2::new(rect.left() + 6.0, top), galley, color);
    rect.left() - 8.0
}

/// Paints an inline pill only if at least `min_title_w` remains to the right of `min_left`.
fn paint_inline_pill_if_fits(
    ui: &Ui,
    p: &Palette,
    min_left: f32,
    right_x: f32,
    center_y: f32,
    tone: Tone,
    text: &str,
    min_title_w: f32,
) -> f32 {
    let galley = cached_no_wrap_galley(
        ui.painter(),
        text,
        ui_font(Weight::Medium, 11.0),
        p.foreground,
    );
    let needed = (galley.size().x + 12.0).ceil() + 8.0;
    if right_x - needed >= min_left + min_title_w {
        paint_inline_pill(ui, p, right_x, center_y, tone, text)
    } else {
        right_x
    }
}

/// Pixel-snapped 3-color theme swatch (`sidebar | surface | accent`).
fn paint_theme_chip(ui: &Ui, p: &Palette, center: Pos2, colors: &[Palette]) {
    let rect = Rect::from_center_size(center, Vec2::new(28.0, 22.0)).round_to_pixels(ui.pixels_per_point());
    let outline = if p.classic_controls() && p.surface1 == selected_fill(p) {
        p.foreground_extra_muted
    } else {
        p.border_accent
    };
    paint_sample(ui.painter(), rect, colors, outline);
}

#[allow(clippy::too_many_arguments)]
fn paint_conversation(
    ui: &Ui,
    state: &AppState,
    p: &Palette,
    hit: &Hit,
    title_matches: &[usize],
    snippet_matches: &[usize],
    rect: Rect,
    selected: bool,
) {
    let entry = state.agents.get(&hit.agent_id);
    let cy = rect.center().y;
    let tint = p.accent_text();
    let icon_at = Pos2::new(rect.left() + 21.0, cy);
    let tile_radius = if p.macos9 || p.win2k || p.nextstep {
        0
    } else if p.winxp {
        4
    } else {
        8
    };
    let tile = Rect::from_center_size(icon_at, Vec2::splat(27.0)).round_to_pixels(ui.pixels_per_point());
    ui.painter().rect_filled(tile, CornerRadius::same(tile_radius), tint.gamma_multiply(0.12));
    paint_icon(ui, Icon::MessageSquare, icon_at, 15.0, tint);

    let left = rect.left() + 44.0;
    let mut right = rect.right() - ROW_PAD_RIGHT;
    if selected {
        paint_icon(ui, Icon::ArrowRight, Pos2::new(right - 7.0, cy), 13.0, tint);
        right -= 22.0;
    }
    let title_y = cy - ui_row(9.0);
    let secondary_y = cy + ui_row(9.0);
    let secondary_font = ui_font(Weight::Regular, 12.0);
    let mut title_right = right;
    if let Some(entry) = entry
        && right - left > 180.0
    {
        if let Some(secs) = entry.updated_secs {
            let age = relative_time(secs, state.frame_now_secs);
            let label = cached_no_wrap_galley(ui.painter(), &age, secondary_font.clone(), p.foreground_muted);
            if title_right - label.size().x - 12.0 >= left + 80.0 {
                let x = title_right - label.size().x;
                let y = row_galley_top(ui.painter(), title_y, &label);
                ui.painter().galley(Pos2::new(x, y), label, p.foreground_muted);
                title_right = x - 12.0;
            }
        }
        let project = &entry.project_label;
        let room = ((title_right - left - 96.0).max(0.0)).min((right - left) * 0.35);
        if !hit.snippet.is_empty() && !project.is_empty() && room >= 28.0 {
            let label = truncated_galley(ui.painter(), project, secondary_font.clone(), p.foreground_extra_muted, room);
            let x = title_right - label.size().x;
            let y = row_galley_top(ui.painter(), title_y, &label);
            ui.painter().galley(Pos2::new(x, y), label, p.foreground_extra_muted);
            title_right = x - 12.0;
        }
    }
    paint_highlighted_text_styled(
        ui.painter(),
        left,
        title_y,
        title_right - left,
        hit.title(state),
        title_matches,
        14.0,
        Weight::Medium,
        p.foreground,
        Weight::SemiBold,
        tint,
    );

    let (snippet, snippet_hl): (&str, &[usize]) = if hit.snippet.is_empty() {
        (entry.map_or("", |entry| entry.project_label.as_str()), &[])
    } else {
        (&hit.snippet, snippet_matches)
    };
    paint_highlighted_text_styled(
        ui.painter(),
        left,
        secondary_y,
        right - left,
        snippet,
        snippet_hl,
        12.0,
        Weight::Regular,
        p.foreground_muted,
        Weight::SemiBold,
        tint,
    );
}

fn paint_item(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    item: &Item,
    matches: &[usize],
    rect: Rect,
    asks: bool,
) {
    let cy = rect.center().y;
    let icon_at = Pos2::new(rect.left() + 16.0, cy);
    let left = rect.left() + 34.0;
    let mut right = rect.right() - ROW_PAD_RIGHT;

    let paint_detail_from = |ui: &Ui, min_left: f32, right_edge: f32, detail: &str, max_frac: f32, middle: bool| -> f32 {
        let avail = right_edge - min_left;
        let max_w = (avail * max_frac).min((avail - 72.0).max(0.0));
        if detail.is_empty() || avail < 96.0 || max_w < 24.0 {
            return right_edge;
        }
        let font = ui_font(Weight::Regular, 12.0);
        let tint = p.foreground_extra_muted;
        let galley = if middle {
            middle_elided_galley(ui.painter(), detail, font, tint, max_w)
        } else {
            truncated_galley(ui.painter(), detail, font, tint, max_w)
        };
        let x = right_edge - galley.size().x;
        let top = row_galley_top(ui.painter(), cy, &galley);
        ui.painter().galley(Pos2::new(x, top), galley, tint);
        x - 10.0
    };
    let paint_detail = |ui: &Ui, right_edge: f32, detail: &str, max_frac: f32| -> f32 {
        paint_detail_from(ui, left, right_edge, detail, max_frac, false)
    };

    match item {
        Item::Workspace(id) => {
            let Some(ws) = state.workspaces.get(id) else {
                return;
            };
            let status = state.workspace_status(id);
            paint_status_indicator(ui.painter(), icon_at, status, p, state.anim_time());

            if let Some(secs) = state.workspace_updated_secs(id) {
                let rel = relative_time(secs, state.frame_now_secs);
                right = paint_detail(ui, right, &rel, 0.2);
            }
            if state.workspace_is_pinned(id) {
                paint_icon(ui, Icon::Pin, Pos2::new(right - 6.0, cy), 12.0, p.accent_text());
                right -= 18.0;
            }
            let meta = ws.name_beside_title();
            right = paint_detail(ui, right, meta, 0.36);
            paint_highlighted_text(
                ui.painter(),
                left,
                cy,
                right - left,
                ws.title_across_projects(),
                matches,
                p,
            );
        }
        Item::Conversation(_) => {}
        Item::Agent(id) => {
            let Some(entry) = state.agents.get(id) else {
                return;
            };
            paint_status_indicator(
                ui.painter(),
                icon_at,
                state.agent_status(id),
                p,
                state.anim_time(),
            );
            if let Some(secs) = entry.updated_secs {
                let rel = relative_time(secs, state.frame_now_secs);
                right = paint_detail(ui, right, &rel, 0.18);
            }
            let detail = match entry.snapshot.model.as_deref() {
                Some(m) if !m.is_empty() => format!(
                    "{}, {}",
                    entry.project_label,
                    model_name(&state.providers, &entry.snapshot.provider, m)
                ),
                _ => entry.project_label.clone(),
            };
            right = paint_detail(ui, right, &detail, 0.42);
            paint_highlighted_text(
                ui.painter(),
                left,
                cy,
                right - left,
                entry.snapshot.display_title(),
                matches,
                p,
            );
        }
        Item::DiffFile {
            path,
            status,
            additions,
            deletions,
        } => {
            let name = path.rsplit('/').next().unwrap_or(path);
            let dir = path
                .rsplit_once('/')
                .map_or("", |(parent, _)| parent);
            paint_file_icon(ui, FileIcon::for_name(name), icon_at, 16.0);

            let tone = match status.as_str() {
                "A" => Tone::Success,
                "D" => Tone::Danger,
                _ => Tone::Warning,
            };
            right = paint_inline_pill_if_fits(ui, p, left, right, cy, tone, status, 48.0);
            if (*additions > 0 || *deletions > 0) && right - left > 120.0 {
                let mono = ui_mono(11.0);
                let del_color = p.status_text(p.diff_del_text, p.surface1);
                let add_color = p.status_text(p.diff_add_text, p.surface1);
                let del_galley = (*deletions > 0).then(|| {
                    cached_no_wrap_galley(ui.painter(), &format!("−{deletions}"), mono.clone(), del_color)
                });
                let add_galley = (*additions > 0).then(|| {
                    cached_no_wrap_galley(ui.painter(), &format!("+{additions}"), mono, add_color)
                });
                let stats_w = add_galley.as_ref().map_or(0.0, |g| g.size().x)
                    + del_galley.as_ref().map_or(0.0, |g| g.size().x)
                    + if add_galley.is_some() && del_galley.is_some() { 5.0 } else { 0.0 };
                if right - stats_w - 10.0 >= left + 64.0 {
                    let mut x = right;
                    if let Some(galley) = del_galley {
                        x -= galley.size().x;
                        let top = row_galley_top(ui.painter(), cy, &galley);
                        ui.painter().galley(Pos2::new(x, top), galley, del_color);
                        if add_galley.is_some() {
                            x -= 5.0;
                        }
                    }
                    if let Some(galley) = add_galley {
                        x -= galley.size().x;
                        let top = row_galley_top(ui.painter(), cy, &galley);
                        ui.painter().galley(Pos2::new(x, top), galley, add_color);
                    }
                    right = x - 10.0;
                }
            }
            if !dir.is_empty() {
                right = paint_detail_from(ui, left, right, dir, 0.36, true);
            }
            paint_highlighted_text(ui.painter(), left, cy, right - left, name, matches, p);
        }
        Item::ExplorerFile { name, path, is_dir } => {
            if *is_dir {
                paint_icon(ui, Icon::Folder, icon_at, 16.0, p.foreground_muted);
            } else {
                paint_file_icon(ui, FileIcon::for_name(name), icon_at, 16.0);
            }
            let dir = path
                .rsplit_once('/')
                .map_or("", |(parent, _)| parent);
            if !dir.is_empty() {
                right = paint_detail_from(ui, left, right, dir, 0.42, true);
            }
            paint_highlighted_text(ui.painter(), left, cy, right - left, name, matches, p);
        }
        Item::Command(command) => {
            let tint = if asks {
                p.status_danger
            } else if command.is_active(state) {
                p.accent_text()
            } else {
                p.foreground_muted
            };
            paint_icon(ui, command.icon(), icon_at, 16.0, tint);
            if asks {
                let confirm_room = (right - left - 64.0).max(0.0);
                let confirm_font = ui_font(Weight::Medium, 12.0);
                let full_confirm = "Once more to confirm";
                let full_w = cached_no_wrap_galley(
                    ui.painter(),
                    full_confirm,
                    confirm_font.clone(),
                    p.status_danger,
                )
                .size()
                .x;
                let confirm_copy = if full_w <= confirm_room {
                    full_confirm
                } else {
                    "Confirm"
                };
                let galley = truncated_galley(
                    ui.painter(),
                    confirm_copy,
                    confirm_font,
                    p.status_danger,
                    confirm_room,
                );
                if galley.size().x > 0.0 {
                    let x = right - galley.size().x;
                    let top = row_galley_top(ui.painter(), cy, &galley);
                    ui.painter().galley(Pos2::new(x, top), galley, p.status_danger);
                    right = x - 10.0;
                }
            } else {
                let shortcut = command.shortcut(state);
                if !shortcut.is_empty() {
                    let cap_w = cached_no_wrap_galley(
                        ui.painter(),
                        &shortcut,
                        ui_font(Weight::Medium, 11.0),
                        p.foreground_muted,
                    )
                    .size()
                    .x
                    + 10.0;
                    if right - cap_w - 8.0 >= left + 84.0 {
                        let mut child = ui.new_child(
                            egui::UiBuilder::new()
                                .max_rect(rect.with_max_x(right))
                                .layout(egui::Layout::right_to_left(egui::Align::Center)),
                        );
                        key_cap(&mut child, p, &shortcut);
                        right = child.cursor().right() - 8.0;
                    }
                }
                if let Some((badge_text, accent)) = command.status_badge(state) {
                    let tone = if accent { Tone::Accent } else { Tone::Neutral };
                    right = paint_inline_pill_if_fits(ui, p, left, right, cy, tone, &badge_text, 64.0);
                } else if command.is_active(state) {
                    paint_check(ui, p, right, cy);
                    right -= 22.0;
                }
            }
            paint_highlighted_text(
                ui.painter(),
                left,
                cy,
                right - left,
                command.label_for(state),
                matches,
                p,
            );
        }
        Item::AotScreen {
            title: label, icon, ..
        } => {
            paint_icon(ui, *icon, icon_at, 16.0, p.foreground_muted);
            right = paint_inline_pill_if_fits(ui, p, left, right, cy, Tone::Neutral, "Screen", 64.0);
            paint_highlighted_text(ui.painter(), left, cy, right - left, label, matches, p);
        }
        Item::Profile { title, icon, .. } => {
            paint_icon(ui, *icon, icon_at, 16.0, p.foreground_muted);
            right = paint_inline_pill_if_fits(ui, p, left, right, cy, Tone::Neutral, "Profile", 64.0);
            paint_highlighted_text(ui.painter(), left, cy, right - left, title, matches, p);
        }
        Item::Account { title: label, icon, .. } => {
            paint_icon(ui, *icon, icon_at, 16.0, p.foreground_muted);
            right = paint_inline_pill_if_fits(ui, p, left, right, cy, Tone::Neutral, "Account", 64.0);
            paint_highlighted_text(ui.painter(), left, cy, right - left, label, matches, p);
        }
        Item::AotCommand { title: label, icon, .. } => {
            paint_icon(ui, *icon, icon_at, 16.0, p.foreground_muted);
            right = paint_inline_pill_if_fits(ui, p, left, right, cy, Tone::Neutral, "Plugin", 64.0);
            paint_highlighted_text(ui.painter(), left, cy, right - left, label, matches, p);
        }
        Item::Theme(kind) => {
            let at = Pos2::new(rect.left() + 20.0, cy);
            if *kind == ThemeKind::Auto {
                paint_theme_chip(ui, p, at, &state.auto_palettes());
            } else {
                paint_theme_chip(ui, p, at, &[Palette::for_theme(*kind)]);
            }
            let title_left = rect.left() + 40.0;
            if state.shows_theme(*kind) {
                paint_check(ui, p, right, cy);
                right -= 22.0;
            }
            let mode_tag = if *kind == ThemeKind::Auto {
                "System"
            } else if kind.is_dark() {
                "Dark"
            } else {
                "Light"
            };
            right = paint_detail_from(ui, title_left, right, mode_tag, 0.25, false);
            paint_highlighted_text(
                ui.painter(),
                title_left,
                cy,
                right - title_left,
                kind.name(),
                matches,
                p,
            );
        }
        Item::PluginTheme {
            id,
            name,
            dark,
        } => {
            if let Some(theme) = state.plugin_themes().find(|theme| theme.id == *id) {
                paint_theme_chip(ui, p, Pos2::new(rect.left() + 20.0, cy), &[Palette::from_plugin_theme(theme)]);
            }
            let title_left = rect.left() + 40.0;
            if state.shows_plugin_theme(id) {
                paint_check(ui, p, right, cy);
                right -= 22.0;
            }
            right = paint_detail_from(ui, title_left, right, if *dark { "Dark" } else { "Light" }, 0.25, false);
            right = paint_inline_pill_if_fits(ui, p, title_left, right, cy, Tone::Neutral, "Plugin", 64.0);
            paint_highlighted_text(
                ui.painter(),
                title_left,
                cy,
                right - title_left,
                name,
                matches,
                p,
            );
        }
    }
}

fn paint_check(ui: &Ui, p: &Palette, right: f32, center_y: f32) {
    let center = Pos2::new(right - 7.0, center_y);
    paint_icon(ui, Icon::Check, center, 14.0, p.accent_text());
}

/// Footer with keyboard hints on the left and contextual detail on the right.
fn show_footer(ui: &mut Ui, p: &Palette, height: f32, has_results: bool, enter: &str, context: Option<&str>) {
    let size = Vec2::new(ui.available_width(), height);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let inner = rect.shrink2(Vec2::new(14.0, 0.0));
    let mut row = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(inner)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    if has_results {
        key_hints(&mut row, p, &[("↑↓", "select"), ("Enter", enter), ("Tab", "filter"), ("Esc", "close")]);
    } else {
        key_hints(&mut row, p, &[("Tab", "filter"), ("Esc", "close")]);
    }

    if let Some(ctx_text) = context {
        let used = row.cursor().left() - inner.left();
        let avail = (inner.width() - used - 12.0).max(0.0);
        if avail > 70.0 {
            let font = ui_font(Weight::Regular, 12.0);
            let is_path = ctx_text.contains('/') || ctx_text.contains('\\') || ctx_text.starts_with('~');
            let galley = if is_path {
                middle_elided_galley(ui.painter(), ctx_text, font, p.foreground_extra_muted, avail)
            } else {
                truncated_galley(ui.painter(), ctx_text, font, p.foreground_extra_muted, avail)
            };
            let x = inner.right() - galley.size().x;
            let top = row_galley_top(ui.painter(), inner.center().y, &galley);
            ui.painter()
                .galley(Pos2::new(x, top), galley, p.foreground_extra_muted);
        }
    }
}

fn is_image_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".png")
        || lower.ends_with(".jpg")
        || lower.ends_with(".jpeg")
        || lower.ends_with(".webp")
        || lower.ends_with(".gif")
        || lower.ends_with(".svg")
}

fn run(ctx: &egui::Context, state: &mut AppState, item: Item) {
    let command = match item {
        Item::Workspace(id) => return state.select_workspace(id),
        Item::Agent(id) => return state.select_agent(id),
        Item::Conversation(hit) => return open_hit(state, hit),
        Item::DiffFile { path, .. } => {
            state.focus_mode = false;
            state.show_right_explorer = true;
            state.explorer.active_tab = ExplorerTab::Changes;
            with_explorer_state(explorer::view_id(), |view| {
                view.folded_later.remove(&path);
                view.selected_diff_file = Some(path);
            });
            state.sync_explorer_for_selected();
            return;
        }
        Item::ExplorerFile { path, is_dir, .. } => {
            state.focus_mode = false;
            state.show_right_explorer = true;
            state.explorer.active_tab = ExplorerTab::Files;
            let cwd = state.explorer.current_cwd.clone();
            if is_dir {
                state.send_cmd(UiCommand::ListFiles {
                    cwd,
                    path: Some(path),
                });
            } else if is_image_path(&path) {
                state.explorer.preview_request = None;
                state.explorer.preview_path = Some(path);
                state.explorer.preview_content.clear();
            } else if !state.explorer.open_prefetched_file(&path) {
                state.request_explorer_preview(cwd, path);
            }
            return;
        }
        Item::AotScreen { plugin_id, screen_id, .. } => return state.open_aot_screen(plugin_id, screen_id),
        Item::Profile { id, .. } => {
            if state.select_profile(&id) {
                if state.active_view != ActiveView::NewWorkspace {
                    state.open_new_agent_in_workspace(state.selected_workspace_id.clone());
                }
                state.focus_composer = true;
            }
            return;
        }
        Item::Account { id, action, .. } => return super::plugins::apply_account_action(state, id, &action),
        Item::AotCommand { plugin_id, command_id, .. } => {
            let command = crate::plugin_aot::PluginUiEvent::Command { id: command_id, args: String::new() };
            state.dispatch_aot_event(&plugin_id, &command, ctx);
            return;
        }
        Item::Theme(kind) => {
            state.set_theme(ctx, kind);
            if !state.config.zen_mode {
                state.show_toast(Toast::done(format!("Theme: {}", kind.name())));
            }
            return;
        }
        Item::PluginTheme { id, name, .. } => {
            state.set_plugin_theme(ctx, id);
            if !state.config.zen_mode {
                state.show_toast(Toast::done(format!("Theme: {}", plugin_theme_name(&name))));
            }
            return;
        }
        Item::Command(command) => command,
    };

    match command {
        Command::NewWorkspace => state.open_new_agent_in_workspace(None),
        Command::NewAgentInWorkspace => {
            let ws = state.selected_workspace_id.clone();
            state.open_new_agent_in_workspace(ws);
        }
        Command::AddProject => state.open_add_project(),
        Command::StopAgent => {
            if let Some(id) = state.selected_agent_id.clone() {
                state.stop_agent(id);
            }
        }
        Command::TogglePinWorkspace => {
            if let Some(id) = state.selected_workspace_id.clone() {
                state.toggle_workspace_pin(id);
                state.sidebar_tree.mark_dirty();
            }
        }
        Command::CloseTab => {
            if state.active_view == ActiveView::Browser {
                super::browser::close_active_tab(state);
            } else if state.active_view == ActiveView::Cua {
                state.close_cua_tab();
            } else if state.active_view == ActiveView::Spydr {
                state.close_spydr_tab();
            } else if let Some(id) = state.selected_agent_id.clone() {
                state.ask_to_close_tab(&id);
            }
        }
        Command::CloseOtherTabs => {
            if let Some(id) = state.selected_agent_id.clone() {
                state.close_other_tabs(&id);
            }
        }
        Command::ReopenClosedTabs => {
            if let Some(ws_id) = state.selected_workspace_id.clone() {
                state.reopen_tabs(ws_id);
            }
        }
        Command::NewTabGroup => {
            if let Some(id) = state.selected_agent_id.clone() {
                let gid = state.create_tab_group(Some(id), None);
                if let Some(g) = state.tab_groups.get(&gid) {
                    state.show_toast(Toast::done(format!("Added to {}", g.name)).detail(tabs::RENAME_GROUP));
                }
            }
        }
        Command::RemoveTabFromGroup => {
            if let Some(id) = state.selected_agent_id.clone() {
                state.remove_tab_from_group(&id);
            }
        }
        Command::SplitHorizontal => {
            state.split_active(crate::tabs_layout::SplitAxis::Horizontal, None);
        }
        Command::SplitVertical => {
            state.split_active(crate::tabs_layout::SplitAxis::Vertical, None);
        }
        Command::SplitWithTerminal => {
            let term_id = state.terminal_tabs.selected.clone();
            let ws = state
                .terminal_tabs
                .workspace
                .clone()
                .or_else(|| state.selected_workspace_id.clone());
            let content = crate::tabs_layout::PaneContent::terminal(term_id.clone(), ws);
            state.open_content_in_split(content, crate::tabs_layout::SplitAxis::Horizontal);
            if term_id.is_none()
                && let Some(pane_id) = state.split_layout.as_ref().map(|l| l.active_pane)
            {
                state.create_terminal_in_pane(pane_id);
            }
        }
        Command::SplitWithBrowser => {
            let browser_id = state.browser.selected_tab_id.clone();
            let content = crate::tabs_layout::PaneContent::browser(browser_id.clone());
            state.open_content_in_split(content, crate::tabs_layout::SplitAxis::Horizontal);
            if browser_id.is_none()
                && let Some(pane_id) = state.split_layout.as_ref().map(|l| l.active_pane)
            {
                state.create_browser_in_pane(pane_id);
            }
        }
        Command::SplitWithCua => {
            let content =
                crate::tabs_layout::PaneContent::cua(state.selected_workspace_id.clone());
            state.open_content_in_split(content, crate::tabs_layout::SplitAxis::Horizontal);
        }
        Command::ToggleMaximizePane => {
            state.toggle_maximize_split_pane(None);
        }
        Command::CloseSplitPane => {
            if let Some(pane) = state.split_layout.as_ref().map(|l| l.active_pane) {
                state.close_split_pane(pane);
            }
        }
        Command::UnsplitAll => {
            state.unsplit_all(None);
        }
        Command::NextSplitPane => {
            state.focus_next_split_pane(1);
        }
        Command::PrevSplitPane => {
            state.focus_next_split_pane(-1);
        }
        Command::ToggleBroadcastAll => {
            if state.broadcast.active {
                state.clear_broadcast();
                state.show_toast(Toast::done("Multi-send is off"));
            } else {
                state.broadcast_to_open_tabs();
            }
        }
        Command::BroadcastSplitPanes => {
            state.broadcast_to_split_panes();
        }
        Command::ClearBroadcast => {
            state.clear_broadcast();
            state.show_toast(Toast::done("Multi-send is off"));
        }
        Command::CopyWorkspacePath => {
            if let Some(dir) = state.selected_directory().map(ToOwned::to_owned) {
                write_clipboard_text(ctx, &dir);
                state.show_toast(Toast::done(format!(
                    "Copied {}",
                    crate::display::home_relative(std::path::Path::new(&dir))
                )));
            }
        }
        Command::ArchiveAgent => {
            if let Some(id) = state.selected_agent_id.clone() {
                state.ask_to_archive_agent(id);
                state.sidebar_tree.mark_dirty();
            }
        }
        Command::ArchiveWorkspace => {
            if let Some(id) = state.selected_workspace_id.clone() {
                state.ask_to_archive_workspace(id);
                state.sidebar_tree.mark_dirty();
            }
        }
        Command::Open(page) => state.open_view(page.view()),
        Command::TerminalTabs => state.open_terminal_tabs(),
        Command::ToggleQuickTerminal => {
            // The field of the palette is gone by the time the shell gives the keys back.
            ctx.memory_mut(|memory| memory.request_focus(super::composer::composer_id()));
            super::quick_terminal::toggle(ctx, state);
        }
        Command::BrowserTabs => state.open_browser_view(),
        Command::CuaDesktopTab => state.open_cua_tab(),
        Command::ExplorerTab(ExplorerTab::Sortie) => {
            state.open_view(ActiveView::Conversation);
            state.open_sortie_explorer();
        }
        Command::ExplorerTab(ExplorerTab::Cua) => {
            state.open_view(ActiveView::Conversation);
            state.open_cua_explorer();
        }
        Command::ExplorerTab(tab) => {
            state.focus_mode = false;
            state.show_right_explorer = true;
            state.explorer.active_tab = tab;
            state.sync_explorer_for_selected();
        }
        Command::NextAttention => super::sidebar::next_attention(state),
        Command::StepWorkspace { back } => state.step_workspace(if back { -1 } else { 1 }),
        Command::NextFocusSet => state.next_focus_set(),
        Command::NextTab => tabs::step_tab(state, 1),
        Command::PrevTab => tabs::step_tab(state, -1),
        Command::FocusComposer => state.focus_composer = true,
        Command::ToggleDictation => state.toggle_dictation(ctx),
        Command::ToggleSidebar => {
            state.show_left_sidebar = !state.show_left_sidebar || state.focus_mode;
            state.focus_mode = false;
        }
        Command::ToggleTasksCard => {
            state.config.timeline_tasks.sidebar_tasks_card ^= true;
            state.config.save();
            let shown = state.config.timeline_tasks.sidebar_tasks_card;
            state.show_toast(Toast::done(if shown { "Tasks card shown" } else { "Tasks card hidden" }));
        }
        Command::ToggleExplorer => {
            state.show_right_explorer = !state.show_right_explorer || state.focus_mode;
            state.focus_mode = false;
            if state.show_right_explorer {
                state.sync_explorer_for_selected();
            }
        }
        Command::Find => {
            state.active_view = ActiveView::Conversation;
            state.find.open();
        }
        Command::AnswerRequest { allow } => {
            state.active_view = ActiveView::Conversation;
            state.answer_approval(allow, ctx.input(|i| i.time));
        }
        Command::ToggleFocus => state.focus_mode = !state.focus_mode,
        Command::ToggleOverview => {
            let open = super::overview::is_open(state);
            super::overview::set_open(state, !open);
        }
        Command::CycleTheme => {
            let next = state.theme.next();
            state.set_theme(ctx, next);
            if !state.config.zen_mode {
                state.show_toast(Toast::done(format!("Theme: {}", next.name())));
            }
        }
        Command::Density(density) => {
            state.config.density = density;
            state.sidebar_tree.mark_dirty();
            state.config.save();
            state.show_toast(Toast::done(format!("Density: {}", density.label())));
        }
        Command::ContentWidth(width) => {
            state.config.content_width = width;
            state.config.save();
            state.show_toast(Toast::done(format!("Content width: {}", width.label())));
        }
        Command::SidebarSort(sort) => {
            state.config.sidebar_sort = sort;
            state.rebuild_sorted_workspaces();
            state.sidebar_tree.mark_dirty();
            state.config.save();
            state.show_toast(Toast::done(format!("Sorted by {}", sort.label())));
        }
        Command::ZoomIn => {
            let next = (ctx.zoom_factor() + 0.1).min(2.0);
            ctx.set_zoom_factor(next);
            state.show_toast(Toast::done(format!("Zoom {}%", (next * 100.0).round() as i32)));
        }
        Command::ZoomOut => {
            let next = (ctx.zoom_factor() - 0.1).max(0.6);
            ctx.set_zoom_factor(next);
            state.show_toast(Toast::done(format!("Zoom {}%", (next * 100.0).round() as i32)));
        }
        Command::ZoomReset => {
            ctx.set_zoom_factor(1.0);
            state.show_toast(Toast::done("Zoom 100%"));
        }
        Command::Refresh => state.refresh(),
        Command::Settings => state.active_view = ActiveView::Settings,
        Command::ExperimentalSettings => {
            if state.config.settings_level < crate::config::SettingsLevel::Experimental {
                state.config.settings_level = crate::config::SettingsLevel::Experimental;
                state.config.save();
            }
            crate::ui::settings::open_experimental_section();
            state.active_view = ActiveView::Settings;
        }
        Command::SetupWizard => super::setup::open(state),
        Command::FeatureTour => super::setup::open_tour(state),
        Command::LocalDaemonControl => {
            crate::ui::settings::open_local_daemon_section();
            state.active_view = ActiveView::Settings;
            state.daemon_control.refresh_all(ctx);
        }
        Command::LocalDaemonStart => {
            crate::ui::settings::open_local_daemon_section();
            state.active_view = ActiveView::Settings;
            state.daemon_control.request_start(ctx);
        }
        Command::LocalDaemonStop => {
            crate::ui::settings::open_local_daemon_section();
            state.active_view = ActiveView::Settings;
            state.daemon_control
                .ask_confirm(crate::ui::settings::daemon_control::ConfirmAction::Stop);
        }
        Command::LocalDaemonRestart => {
            crate::ui::settings::open_local_daemon_section();
            state.active_view = ActiveView::Settings;
            state.daemon_control
                .ask_confirm(crate::ui::settings::daemon_control::ConfirmAction::Restart);
        }
        Command::LocalDaemonLogs => {
            crate::ui::settings::open_local_daemon_section();
            state.active_view = ActiveView::Settings;
            state.daemon_control.open_logs(ctx);
        }
        Command::LocalDaemonDoctor => {
            crate::ui::settings::run_doctor(ctx);
            state.active_view = ActiveView::Settings;
        }
        Command::Restart => state.restart_requested = true,
        Command::ToggleVibeMode => state.toggle_vibe_mode(ctx),
        Command::ToggleYoloMode => state.request_toggle_yolo_mode(),
        Command::Stroll => crate::ui::stroll::open(ctx),
        Command::ToggleZen => state.toggle_zen_mode(ctx),
        Command::ToggleHud => {
            state.frame_stats.show_hud = !state.frame_stats.show_hud;
            state.config.show_fps_hud = state.frame_stats.show_hud;
            state.config.save();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{AgentSnapshot, FileEntry, ParsedDiffFile, WorkspaceDescriptor};
    use crate::state::AgentEntry;

    #[test]
    fn hive_command_palette_entry_uses_hive_only() {
        let cmd = Command::Open(Page::Spydr);
        assert_eq!(cmd.label(), "Hive");
        assert_eq!(cmd.icon(), Icon::Hive);
        let haystack = format!("{} {}", cmd.label(), cmd.keywords()).to_ascii_lowercase();
        assert!(haystack.contains("hive"));
        assert!(haystack.contains("queen"));
        assert!(!haystack.contains("spydr"));
    }

    fn test_state() -> AppState {
        let config = crate::config::AppConfig::default();
        let text = fastframe_text::detect();
        let url = "ws://127.0.0.1:6767/ws".to_owned();
        AppState::new(url, None, ThemeKind::PaseoDark, text, None, config)
    }

    fn prefetch_fixture() -> (egui::Context, AppState, tokio::sync::mpsc::UnboundedReceiver<UiCommand>) {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        state.config.animate_interface = false;
        let (cmd_tx, sent) = tokio::sync::mpsc::unbounded_channel();
        let (_, event_rx) = crossbeam_channel::unbounded();
        state.client = Some(crate::client::DaemonClientHandle { cmd_tx, event_rx });
        state.connection = crate::state::ConnectionState::Connected(Default::default());
        state.workspaces.insert("prefetch-ws".into(), WorkspaceDescriptor {
            id: "prefetch-ws".into(),
            name: "Prefetch workspace".into(),
            ..Default::default()
        });
        for (id, title) in [("a", "Prefetch task alpha"), ("b", "Prefetch task beta")] {
            let snapshot = AgentSnapshot {
                id: id.into(),
                cwd: "/prefetch".into(),
                workspace_id: Some("prefetch-ws".into()),
                title: Some(title.into()),
                ..Default::default()
            };
            state.agents.insert(id.into(), AgentEntry::from_snapshot(snapshot, None));
        }
        state.rebuild_sorted_agents();
        state.rebuild_sorted_workspaces();
        state.active_agent_by_workspace.insert("prefetch-ws".into(), "a".into());
        state.command_center.open_with_scope(CommandScope::Workspaces);
        (ctx, state, sent)
    }

    fn palette_frame(ctx: &egui::Context, state: &mut AppState, time: f64, events: Vec<egui::Event>) -> egui::FullOutput {
        let mut out = ctx.run_ui(egui::RawInput {
            time: Some(time),
            events,
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 820.0))),
            ..Default::default()
        }, |ui| show_command_center(ui.ctx(), state));
        out.textures_delta.clear();
        out
    }

    #[test]
    fn palette_arrows_debounce_history_and_keep_focus_until_enter() {
        let (ctx, mut state, mut sent) = prefetch_fixture();
        state.command_center.query = "Prefetch task".into();
        palette_frame(&ctx, &mut state, 1.0, vec![]);
        for (time, key) in [(1.01, Key::ArrowDown), (1.02, Key::ArrowUp), (1.03, Key::ArrowDown)] {
            palette_frame(&ctx, &mut state, time, crate::ui::tests::key_press(key));
        }
        palette_frame(&ctx, &mut state, 1.079, vec![]);
        assert!(sent.try_recv().is_err());
        let sections = cached_matching_sections(&state, CommandScope::Workspaces, "Prefetch task");
        let Some(Item::Agent(expected)) = nth_item(&sections, state.command_center.selected_index)
            .and_then(|item| item.row.to_item(&state)) else { panic!("expected highlighted agent") };
        let focused = ctx.memory(|m| m.focused());

        palette_frame(&ctx, &mut state, 1.081, vec![]);
        assert!(matches!(sent.try_recv(), Ok(UiCommand::FetchTimeline { agent_id, limit: 100, hover: true, .. }) if agent_id == expected));
        palette_frame(&ctx, &mut state, 1.20, vec![]);
        assert!(sent.try_recv().is_err());
        assert_eq!(state.selected_agent_id.as_deref(), Some("agent-0"));
        assert_eq!(ctx.memory(|m| m.focused()), focused);
        palette_frame(&ctx, &mut state, 1.21, crate::ui::tests::key_press(Key::Enter));
        assert_eq!(state.selected_agent_id.as_deref(), Some(expected.as_str()));
    }

    #[test]
    fn palette_mouse_highlight_prefetches_workspace_agent_and_tail_images() {
        let (ctx, mut state, mut sent) = prefetch_fixture();
        ctx.enable_accesskit();
        state.command_center.query = "Prefetch".into();
        palette_frame(&ctx, &mut state, 1.0, vec![]);
        let sections = cached_matching_sections(&state, CommandScope::Workspaces, "Prefetch");
        state.command_center.selected_index = position_of_item(&state, &sections, &Item::Agent("b".into())).unwrap();
        let out = palette_frame(&ctx, &mut state, 1.01, vec![]);
        let nodes = out.platform_output.accesskit_update.unwrap().nodes;
        let row_center = |label| {
            let bounds = nodes.iter().find_map(|(_, node)| {
                (node.label() == Some(label)).then(|| node.bounds()).flatten()
            }).expect("visible palette result");
            Pos2::new(((bounds.x0 + bounds.x1) * 0.5) as f32, ((bounds.y0 + bounds.y1) * 0.5) as f32)
        };
        let workspace = row_center("Prefetch workspace");
        let other = row_center("Prefetch task beta");

        let index = state.command_center.selected_index;
        for (time, pos) in [(1.02, workspace), (1.04, other), (1.06, workspace)] {
            palette_frame(&ctx, &mut state, time, vec![egui::Event::PointerMoved(pos)]);
        }
        palette_frame(&ctx, &mut state, 1.109, vec![]);
        assert!(sent.try_recv().is_err());
        palette_frame(&ctx, &mut state, 1.111, vec![]);
        assert!(matches!(sent.try_recv(), Ok(UiCommand::FetchTimeline { agent_id, limit: 100, hover: true, .. }) if agent_id == "a"));
        let mut timeline = crate::state::AgentTimeline::new("a");
        timeline.loaded = true;
        timeline.push_item(crate::protocol::TimelineItem::AssistantMessage {
            text: "![tail](tail.png)".into(),
            message_id: None,
        }, "", Some(1));
        state.timelines.insert("a".into(), timeline);
        palette_frame(&ctx, &mut state, 1.12, vec![]);
        crate::media::wait_for_tab_image_worker();
        palette_frame(&ctx, &mut state, 1.13, vec![]);
        assert!(matches!(sent.try_recv(), Ok(UiCommand::FetchUploadedImage { path }) if path == "/prefetch/tail.png"));
        palette_frame(&ctx, &mut state, 1.20, vec![]);
        assert!(sent.try_recv().is_err());
        assert_eq!(state.command_center.selected_index, index);
        assert_eq!(state.selected_agent_id.as_deref(), Some("agent-0"));
        assert_eq!(state.selected_workspace_id, None);
    }

    #[test]
    fn palette_exposes_clear_buttons_and_the_keyboard_selected_scope() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        ctx.enable_accesskit();
        state.command_center.open_with_scope(CommandScope::Commands);
        state.command_center.query = "agent".into();
        palette_frame(&ctx, &mut state, 1.0, vec![]);
        for (time, scope) in [(1.1, CommandScope::Commands), (1.3, CommandScope::Files)] {
            let out = palette_frame(&ctx, &mut state, time, vec![]);
            let nodes = out.platform_output.accesskit_update.unwrap().nodes;
            for name in ["Clear search", &format!("Clear {} scope", scope.label())] {
                assert!(nodes.iter().any(|(_, n)| n.role() == egui::accesskit::Role::Button && n.label() == Some(name)), "{name}");
            }
            let active = nodes.iter().find(|(_, n)| n.role() == egui::accesskit::Role::RadioButton
                && n.toggled() == Some(egui::accesskit::Toggled::True)).unwrap();
            assert_eq!(active.1.label(), Some(scope.label()));
            palette_frame(&ctx, &mut state, time + 0.01, crate::ui::tests::key_press(Key::Tab));
        }
    }

    #[test]
    fn archive_needs_a_separate_confirmation_click() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        ctx.enable_accesskit();
        state.command_center.open_with_scope(CommandScope::Commands);
        state.command_center.query = "Archive current agent".into();
        palette_frame(&ctx, &mut state, 1.0, vec![]);
        let out = palette_frame(&ctx, &mut state, 1.1, vec![]);
        let nodes = out.platform_output.accesskit_update.unwrap().nodes;
        let bounds = nodes.iter().find_map(|(_, node)| {
            (node.label() == Some("Archive current agent")).then(|| node.bounds()).flatten()
        }).unwrap();
        let pos = Pos2::new((bounds.x0 + 12.0) as f32, (bounds.y0 + 12.0) as f32);
        let button = |pressed| egui::Event::PointerButton {
            pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE,
        };
        palette_frame(&ctx, &mut state, 1.2, vec![egui::Event::PointerMoved(pos)]);
        for time in [1.3, 1.4, 1.5, 2.5] {
            palette_frame(&ctx, &mut state, time, vec![button(true)]);
            palette_frame(&ctx, &mut state, time + 0.01, vec![button(false)]);
            assert_eq!(state.command_center.open && state.command_center.confirming, time < 2.5, "{time}");
        }
    }

    #[test]
    fn a_long_list_ends_with_a_whole_row_and_shows_cut_rows_when_scrolled() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        ctx.enable_accesskit();
        state.command_center.open_with_scope(CommandScope::Commands);
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 820.0));
        // Keep the synthetic 15-point scroll independent of Wayland and user scaling.
        state.scrolling.set_touchpad_scale(1.0);
        // How far the last row that is drawn reaches past the end of the list.
        let mut overhang = |events: Vec<egui::Event>| {
            let input = egui::RawInput { screen_rect: Some(screen), events, ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| crate::ui::render_app(ui, &mut state));
            out.textures_delta.clear();
            let panel = ctx.memory(|m| m.area_rect(egui::Id::unique("paseo_cmd_panel"))).expect("the palette");
            let last = out.platform_output.accesskit_update.take().expect("accessible names").nodes.iter()
                .filter_map(|(_, node)| node.bounds())
                .filter(|b| b.x0 as f32 > panel.left() && b.width() as f32 == panel.width() - 2.0 * LIST_PAD - 2.0)
                .map(|b| b.y1 as f32)
                .fold(0.0, f32::max);
            last - (panel.bottom() - 2.0 - ui_row(FOOTER_HEIGHT))
        };
        let row = result_row_height("Commands");
        overhang(Vec::new());
        overhang(Vec::new());
        // The row before it ends above the padding.
        assert_eq!(overhang(vec![egui::Event::PointerMoved(Pos2::new(640.0, 400.0))]), row - LIST_PAD);
        overhang(vec![egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: Vec2::new(0.0, -15.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: egui::Modifiers::NONE,
        }]);
        for _ in 0..30 {
            overhang(Vec::new());
        }
        assert_eq!(overhang(Vec::new()), row - LIST_PAD - 15.0);
    }

    #[test]
    fn a_page_that_is_turned_off_closes_and_is_not_offered() {
        let mut state = test_state();
        state.config.builtin_plugin_uis.enabled = false;
        for command in Command::ALL {
            let Command::Open(page) = command else { continue };
            let native = page == Page::Tasks;
            assert_eq!(command.is_available(&state), native, "{}", command.label());
            state.open_view(page.view());
            let expected = if native { ActiveView::Tasks } else { ActiveView::Conversation };
            assert_eq!(state.active_view, expected, "{}", command.label());
        }
    }

    #[test]
    fn a_search_finds_workspaces_by_project_and_agents_that_have_no_row_of_their_own() {
        let mut state = test_state();
        for (id, name) in [("main", "Main"), ("login", "Fix login")] {
            let ws = WorkspaceDescriptor {
                id: id.into(),
                name: name.into(),
                project_display_name: Some("Shop".into()),
                ..Default::default()
            };
            state.workspaces.insert(id.into(), ws);
        }
        for (id, title, workspace) in [
            ("a", "Fix login", "login"),
            ("b", "Read the shop code", "main"),
        ] {
            let snap = AgentSnapshot {
                id: id.into(),
                title: Some(title.into()),
                workspace_id: Some(workspace.into()),
                ..Default::default()
            };
            state
                .agents
                .insert(id.into(), AgentEntry::from_snapshot(snap, None));
        }
        state.rebuild_sorted_agents();
        state.rebuild_sorted_workspaces();
        let found = |query: &str| {
            let sections = matching_items(&state, query).into_iter();
            let rows = sections
                .flat_map(|(_, items)| items)
                .filter_map(|item| match item {
                    Item::Workspace(id) | Item::Agent(id) => Some(id),
                    _ => None,
                });
            let mut rows: Vec<_> = rows.collect();
            rows.sort_unstable();
            rows
        };
        assert_eq!(found(""), ["login", "main"]);
        assert_eq!(found("login"), ["login"]);
        assert_eq!(found("Shop"), ["b", "login", "main"]);
    }

    #[test]
    fn title_length_collisions_keep_distinct_workspace_and_agent_results() {
        let mut state = test_state();
        let ws = WorkspaceDescriptor { id: "w".into(), name: "Test".into(), ..Default::default() };
        state.workspaces.insert(ws.id.clone(), ws);
        let snap = AgentSnapshot {
            id: "a".into(),
            title: Some(format!("Test{}", "x".repeat(64))),
            workspace_id: Some("w".into()),
            ..Default::default()
        };
        state.agents.insert(snap.id.clone(), AgentEntry::from_snapshot(snap, None));
        state.rebuild_sorted_agents();
        state.rebuild_sorted_workspaces();
        let items: Vec<_> = matching_items(&state, "Test").into_iter().flat_map(|(_, items)| items).collect();
        assert!(items.contains(&Item::Workspace("w".into())));
        assert!(items.contains(&Item::Agent("a".into())));
    }

    #[test]
    fn conversation_scope_matches_session_ids_and_multilingual_titles() {
        assert_eq!(Matcher::new("İ").score("İstanbul").unwrap().1, vec![0]);
        assert_eq!(Matcher::new("東京").score("Deploy 東京").unwrap().1, vec![7, 8]);
        let mut state = test_state();
        let snapshot = AgentSnapshot {
            id: "agent-a39f".into(),
            title: Some("東京デプロイ Équipe".into()),
            runtime_info: Some(crate::protocol::AgentRuntimeInfo { session_id: Some("session-b688".into()) }),
            ..Default::default()
        };
        state.agents.insert(snapshot.id.clone(), AgentEntry::from_snapshot(snapshot, None));
        state.rebuild_sorted_agents();
        state.command_center.scope = CommandScope::Conversations;
        for query in ["agent-a39f", "A39", "b688", "東デ", "éq"] {
            assert_eq!(matching_items(&state, query), [("Agents", vec![Item::Agent("agent-a39f".into())])]);
        }
    }

    #[test]
    fn broad_prefix_hits_rank_without_comparing_ties() {
        let mut hits: Vec<_> = (0..10_000u32).map(|i| (-((i * 17 % 64) as i32), 2 * i)).collect();
        let by_comparison = |hits: &[(i32, u32)]| {
            let mut expected = hits.to_vec();
            expected.sort_unstable_by_key(|&(score, idx)| (std::cmp::Reverse(score), idx));
            expected
        };
        let expected = by_comparison(&hits);
        assert_eq!(bucket_hits(&hits).unwrap(), expected);
        rank_hits(&mut hits);
        assert_eq!(hits, expected);
        hits.reserve(100);
        let capacity = hits.capacity();
        rank_hits(&mut hits);
        assert_eq!(hits.capacity(), capacity, "already ordered hits keep their allocation");
        hits[0].0 = i32::MIN;
        hits[1].0 = i32::MAX;
        assert!(bucket_hits(&hits).is_none());
        let expected = by_comparison(&hits);
        rank_hits(&mut hits);
        assert_eq!(hits, expected);
    }

    #[test]
    fn narrowing_keeps_agent_indices_before_merging_workspace_rows_and_ranking() {
        let mut state = test_state();
        let ws = WorkspaceDescriptor { id: "w".into(), name: "Task".into(), ..Default::default() };
        state.workspaces.insert(ws.id.clone(), ws);
        for (id, title, workspace, provider) in [
            ("a", "Subtask", None, "other"),
            ("b", "Task", Some("w"), "taskmaster"),
            ("c", "Task", None, "other"),
        ] {
            let snap = AgentSnapshot {
                id: id.into(),
                title: Some(title.into()),
                workspace_id: workspace.map(String::from),
                provider: provider.into(),
                ..Default::default()
            };
            state.agents.insert(snap.id.clone(), AgentEntry::from_snapshot(snap, None));
        }
        state.rebuild_sorted_agents();
        state.rebuild_sorted_workspaces();
        let build = |query: &str, agents: Option<&[u32]>, workspaces: Option<&[u32]>| {
            matching_sections_with_hint(
                &state, CommandScope::Workspaces, query, NarrowHint { agents, workspaces, files: None }, true,
            )
        };
        let first = build("task", None, None);
        assert_eq!(first.matched_agents.as_deref(), Some(&[0, 1, 2][..]));
        assert_eq!(first.matched_workspaces.as_deref(), Some(&[0][..]));
        let next = build("taskm", first.matched_agents.as_deref(), first.matched_workspaces.as_deref());
        assert_eq!(next.sections.len(), 1);
        assert_eq!(next.sections[0].1.len(), 1);
        assert_eq!(next.sections[0].1[0].row.to_item(&state), Some(Item::Agent("b".into())));
    }

    #[test]
    fn indexed_results_fit_in_24_bytes() {
        assert!(size_of::<ScoredItem>() <= 24);
    }

    #[test]
    fn impossible_gaps_skip_the_second_scan() {
        let mut marked = vec![7];
        for (query, len) in [(1, 128), (2, 2), (5, 3)] {
            let score = score_letters(query, len, None, &mut marked, |_, _| panic!("rescanned"), |_| false);
            assert_eq!(score, None);
            assert!(marked.is_empty());
        }
    }

    #[test]
    fn ascii_candidates_match_character_scores_and_highlights() {
        let cases: &[(&str, &[&str])] = &[
            ("Task #3", &["task", "main"]),
            ("Fix login", &["acme-web", "/srv/acme/web-shop"]),
            ("Alpha", &["subTask", "plan_task"]),
            ("Alpha", &["subTaskTask", "aTask"]),
            ("Alpha", &["subTask-task", ""]),
            ("openCommandCenter", &["aabaaba", "1.3/tasK"]),
            ("Tâche", &["déjà vu", "İstanbul", "Kelvin"]),
            ("TxxTask", &["fallback"]),
            ("aaaaat", &["Tasking"]),
            ("Ta_s-k", &["none"]),
            ("", &[]),
        ];
        for query in ["", "T", "Ta", "tAsK", "ts", "cc", "aba", "3", "cme/web", "/", "shop login", "i", "é", "kelvin", "İ"] {
            let mut fast = Matcher::new(query);
            let mut reference = Matcher::new(query);
            reference.is_ascii = false;
            reference.single_ascii_word = false;
            for &(label, hidden) in cases {
                let direct = reference.score(label);
                assert_eq!(fast.score(label), direct, "{query:?} in {label}");
                let words = reference.candidate_words(label, hidden);
                assert_eq!(fast.candidate_words(label, hidden), words, "{query:?} in {label} / {hidden:?}");
                let expected = words.or_else(|| {
                    if !query.is_ascii() || query.is_empty() {
                        return None;
                    }
                    let part = hidden.iter().find(|text| {
                        text.as_bytes().windows(query.len()).any(|w| w.eq_ignore_ascii_case(query.as_bytes()))
                    })?;
                    reference.score_only(part)
                });
                assert_eq!(fast.candidate_parts(label, hidden), expected, "{query:?} in {label} / {hidden:?}");
                assert_eq!(fast.marked, reference.marked);
            }
        }
    }

    #[test]
    fn fuzzy_match_scores_word_boundaries_and_returns_highlight_indices() {
        let (s_exact, idx_exact) = Matcher::new("sidebar").score("Toggle sidebar").expect("exact word");
        let (s_fuzzy, idx_fuzzy) = Matcher::new("ts").score("Toggle sidebar").expect("initials");
        assert_eq!(idx_exact, vec![7, 8, 9, 10, 11, 12, 13]);
        assert_eq!(idx_fuzzy, vec![0, 7]);
        assert!(s_exact > s_fuzzy);
        assert!(Matcher::new("zzz").score("Toggle sidebar").is_none());
    }

    #[test]
    fn letters_with_gaps_start_a_word_or_stay_in_one() {
        // The second title of each pair takes the path for texts that are not ASCII.
        let finds = |query: &str, title: &str| {
            let accented = format!("{title} é");
            let mut matcher = Matcher::new(query);
            let marked = matcher.score(title).map(|(_, marked)| marked);
            assert_eq!(matcher.score(&accented).map(|(_, marked)| marked), marked, "{query} in {title}");
            assert_eq!(matcher.score_only(title).is_some(), marked.is_some(), "{query} in {title}");
            marked
        };
        assert_eq!(finds("msd", "Migrate staging database"), Some(vec![0, 8, 16]));
        assert_eq!(finds("chkout", "Redesign checkout flow"), Some(vec![9, 10, 13, 14, 15, 16]));
        assert_eq!(finds("pr12", "Review PR #12"), Some(vec![7, 8, 11, 12]));
        assert_eq!(finds("ccm", "openCommandCenter main"), Some(vec![4, 11, 18]));
        assert_eq!(finds("na/tabs", "native/hexu-ui/src/ui/tabs.rs"), Some(vec![0, 1, 6, 22, 23, 24, 25]));
        assert_eq!(finds("arch", "Compare address providers and their pricing for the country with this"), None);
        assert_eq!(finds("eign", "Write release notes in English again"), None);
        assert_eq!(finds(&format!("{}z", "a".repeat(30)), &format!("{}xz", "aab ".repeat(40))), None, "gives up in time");
    }

    #[test]
    fn texts_a_row_does_not_show_match_only_by_whole_words_or_parts() {
        let find = |query: &str| Matcher::new(query).candidate_words("Restart hexu", &["reload update relaunch"]);
        assert!(find("upd").is_some());
        assert!(find("hexu relo").is_some(), "words from both texts, in any order");
        assert!(find("arch").is_none(), "letters from here and there");
        assert!(find("load").is_none(), "the middle of a word");
        assert!(find("?").is_none());
        let place = |query: &str| Matcher::new(query).candidate_parts("Fix login", &["acme-web", "/srv/acme/web-shop"]);
        assert!(place("cme/web").is_some());
        assert!(place("shop login").is_some());
        assert!(place("awsp").is_none());
    }

    #[test]
    fn prefix_syntax_filters_scope_cleanly() {
        assert_eq!(
            parse_scope_and_query(CommandScope::All, "> zoom"),
            (CommandScope::Commands, "zoom", true)
        );
        assert_eq!(
            parse_scope_and_query(CommandScope::All, "@shop"),
            (CommandScope::Workspaces, "shop", true)
        );
        assert_eq!(
            parse_scope_and_query(CommandScope::All, "/main.rs"),
            (CommandScope::Files, "main.rs", true)
        );
        assert_eq!(
            parse_scope_and_query(CommandScope::All, "#midnight"),
            (CommandScope::Themes, "midnight", true)
        );
        assert_eq!(
            parse_scope_and_query(CommandScope::Commands, ">keep"),
            (CommandScope::Commands, ">keep", false)
        );
    }

    #[test]
    fn file_scope_surfaces_git_diffs_and_workspace_files_without_duplicates() {
        let mut state = test_state();
        state.explorer.diff_files.push(ParsedDiffFile {
            path: "src/main.rs".into(),
            status: Some("M".into()),
            additions: 12,
            deletions: 3,
            ..Default::default()
        });
        state.explorer.files.push(FileEntry {
            name: "main.rs".into(),
            path: "src/main.rs".into(),
            kind: "file".into(),
            size: None,
        });
        state.explorer.files.push(FileEntry {
            name: "lib.rs".into(),
            path: "src/lib.rs".into(),
            kind: "file".into(),
            size: None,
        });
        let sections = matching_items(&state, "/rs");
        assert_eq!(sections.len(), 2);
        assert_eq!(sections[0].0, "Git changes");
        assert_eq!(sections[1].0, "Files");
        assert_eq!(sections[0].1.len(), 1);
        assert_eq!(sections[1].1.len(), 1);
    }

    #[test]
    fn profile_command_opens_a_prefilled_chat_in_the_selected_workspace() {
        let mut state = test_state();
        state.selected_workspace_id = Some("w".into());
        state.daemon_config = Some(serde_json::from_value(serde_json::json!({
            "agentProfiles":[{"id":"review","name":"Reviewer","provider":"local","systemPrompt":"Read carefully"}]
        })).unwrap());
        state.providers = vec![crate::protocol::ProviderSnapshotEntry { provider: "local".into(), ..Default::default() }];
        let find = |state: &AppState| matching_items(state, "reviewer").into_iter().flat_map(|(_, items)| items)
            .find(|item| matches!(item, Item::Profile { .. }));
        assert!(find(&state).is_none());
        let mut info = crate::protocol::ServerInfo::default();
        info.features.agent_profiles = true;
        info.features.agent_config_apply = true;
        state.connection = crate::state::ConnectionState::Connected(info);
        state.new_workspace.prompt = "Keep this".into();
        let command = find(&state).expect("profile command");
        run(&egui::Context::default(), &mut state, command);
        assert_eq!(state.starts_agent_in(), Some("w"));
        assert_eq!(state.new_workspace.profile.unwrap().system_prompt.as_deref(), Some("Read carefully"));
        assert_eq!(state.new_workspace.prompt, "Keep this");
    }

    #[test]
    fn recent_items_bubble_to_top_without_duplicating_lower_sections() {
        let mut state = test_state();
        state
            .command_center
            .record_recent(Command::Settings.recent_key());
        let sections = matching_items(&state, "");
        assert_eq!(sections[0].0, "Recent");
        assert_eq!(sections[0].1, vec![Item::Command(Command::Settings)]);
        let commands = sections
            .iter()
            .find(|(title, _)| *title == "Commands")
            .expect("commands section");
        assert!(!commands.1.contains(&Item::Command(Command::Settings)));
    }

    #[test]
    fn themes_have_groups_in_their_own_scope_and_one_heading_among_other_results() {
        let mut state = test_state();
        let titles = |state: &AppState, query: &str| -> Vec<&str> {
            matching_items(state, query).into_iter().map(|(title, _)| title).collect()
        };
        assert_eq!(titles(&state, "").iter().filter(|title| **title == "Themes").count(), 1);
        assert!(!titles(&state, "").contains(&"Retro"));
        state.command_center.scope = CommandScope::Themes;
        let groups = crate::theme_list::sections([]).into_iter().map(|(group, _)| group.map_or("Themes", ThemeGroup::label));
        assert_eq!(titles(&state, ""), groups.collect::<Vec<_>>());
        assert_eq!(titles(&state, "retro"), ["Retro"]);
        assert_eq!(matching_items(&state, "xp")[0].1[0], Item::Theme(ThemeKind::WinXp));
        let first = &matching_items(&state, "midnight")[0];
        assert_eq!((first.0, &first.1[0]), ("Dark", &Item::Theme(ThemeKind::Midnight)));
    }

    #[test]
    fn a_plugin_theme_named_like_a_built_in_one_is_marked_and_runs_as_itself() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        ctx.enable_accesskit();
        state.config.experimental_aot_plugins = true;
        state.aot_plugins.show_output("twins", serde_json::json!({
            "themes": [{ "id": "twin", "name": "Midnight", "appearance": "dark" }],
        }));
        for scope in [CommandScope::All, CommandScope::Themes] {
            state.command_center.open_with_scope(scope);
            state.command_center.query = "midnight".into();
            let mut names = Vec::new();
            for _ in 0..3 {
                let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 820.0)));
                let input = egui::RawInput { screen_rect, ..Default::default() };
                let mut out = ctx.run_ui(input, |ui| show_command_center(ui.ctx(), &mut state));
                out.textures_delta.clear();
                let nodes = out.platform_output.accesskit_update.take().expect("accessible names").nodes;
                names = nodes.iter().filter_map(|(_, node)| node.label().map(str::to_owned)).collect();
            }
            for name in ["Midnight", "Midnight (plugin)"] {
                assert_eq!(names.iter().filter(|other| *other == name).count(), 1, "{scope:?}: {names:?}");
            }
            let found: Vec<_> = matching_items(&state, "midnight").into_iter().flat_map(|(_, items)| items).collect();
            let plugin = found.iter().find(|item| matches!(item, Item::PluginTheme { .. })).expect("the plugin's").clone();
            run(&ctx, &mut state, plugin);
            assert!(state.shows_plugin_theme("twin") && !state.shows_theme(ThemeKind::Midnight));
            run(&ctx, &mut state, found.into_iter().find(|item| matches!(item, Item::Theme(_))).expect("the app's"));
            assert!(!state.shows_plugin_theme("twin") && state.shows_theme(ThemeKind::Midnight));
        }
    }

    #[test]
    fn a_theme_found_while_typing_is_previewed_once_typing_rests() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        state.command_center.open_with_scope(CommandScope::Themes);
        let mut frame = |time: f64, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 820.0))),
                time: Some(time),
                focused: true,
                events,
                ..Default::default()
            };
            ctx.run_ui(input, |ui| show_command_center(ui.ctx(), &mut state)).textures_delta.clear();
            state.command_center.preview_theme.clone()
        };
        frame(0.0, Vec::new());
        let first = frame(0.1, Vec::new());
        assert!(first.is_some(), "the first theme is shown at once");
        frame(1.0, vec![egui::Event::Text("midnight".into())]);
        assert_eq!(frame(1.05, Vec::new()), first);
        assert_eq!(frame(1.12, Vec::new()), first);
        let found = frame(1.2, Vec::new());
        assert!(found.is_some() && found != first);
        let press = |key: Key, modifiers: Modifiers| egui::Event::Key {
            key, physical_key: None, pressed: true, repeat: false, modifiers,
        };
        // Without a query every theme is listed.
        frame(2.0, vec![press(Key::Backspace, Modifiers::CTRL)]);
        assert_eq!(frame(2.01, Vec::new()), found);
        let down = press(Key::ArrowDown, Modifiers::NONE);
        assert!(frame(2.02, vec![down]) != found, "the keys show a theme at once");
    }

    #[test]
    fn vertical_budget_fits_300px_across_all_ui_font_sizes() {
        for font_size in [10.0_f32, 14.0, 18.0, 21.0] {
            let scale = (font_size / 14.0).max(1.0);
            let search_h = (SEARCH_HEIGHT * scale).round();
            let scope_h = (SCOPE_BAR_HEIGHT * scale).round();
            let footer_h = (FOOTER_HEIGHT * scale).round();
            let row_h = (52.0 * scale).round();
            let (top, list_h) = palette_vertical_budget(300.0, search_h, scope_h, footer_h, row_h);
            let bottom = top + search_h + scope_h + footer_h + 3.0 + list_h;
            assert!(top >= 8.0, "font {font_size}: top {top}");
            assert!(bottom <= 300.0, "font {font_size}: bottom {bottom} > 300");
            assert!(list_h >= row_h, "font {font_size}: list_h {list_h} < row_h {row_h}");
        }
    }

    #[test]
    fn local_daemon_palette_commands_open_settings_and_require_confirmation_for_stop_and_restart() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();

        let matches = matching_items(&state, "local daemon");
        let cmds: Vec<Command> = matches
            .into_iter()
            .flat_map(|(_, items)| items)
            .filter_map(|item| match item {
                Item::Command(cmd) => Some(cmd),
                _ => None,
            })
            .collect();
        assert!(cmds.contains(&Command::LocalDaemonControl));
        assert!(cmds.contains(&Command::LocalDaemonStart));
        assert!(cmds.contains(&Command::LocalDaemonStop));
        assert!(cmds.contains(&Command::LocalDaemonRestart));
        assert!(cmds.contains(&Command::LocalDaemonLogs));
        assert!(cmds.contains(&Command::LocalDaemonDoctor));

        run(&ctx, &mut state, Item::Command(Command::LocalDaemonStop));
        assert_eq!(state.active_view, ActiveView::Settings);
        assert!(state.daemon_control.has_modal(), "Stop from palette must ask confirmation");

        state.daemon_control = Default::default();
        run(&ctx, &mut state, Item::Command(Command::LocalDaemonRestart));
        assert_eq!(state.active_view, ActiveView::Settings);
        assert!(state.daemon_control.has_modal(), "Restart from palette must ask confirmation");

        state.connection = crate::state::ConnectionState::Connected(Default::default());
        assert!(Command::LocalDaemonControl.is_available(&state));
        assert!(!Command::LocalDaemonStart.is_available(&state));
        assert!(!Command::LocalDaemonStop.is_available(&state));
        assert!(!Command::LocalDaemonRestart.is_available(&state));
    }

    #[test]
    fn experimental_settings_palette_command_opens_settings() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        for query in ["experimental", "porffor", "plugin catalog"] {
            let matches = matching_items(&state, query);
            let cmds: Vec<Command> = matches
                .into_iter()
                .flat_map(|(_, items)| items)
                .filter_map(|item| match item {
                    Item::Command(cmd) => Some(cmd),
                    _ => None,
                })
                .collect();
            assert!(
                cmds.contains(&Command::ExperimentalSettings),
                "query {query:?} did not match ExperimentalSettings in {cmds:?}"
            );
        }

        assert_eq!(Command::ExperimentalSettings.status_badge(&state), None);
        state.config.experimental_aot_plugins = true;
        assert_eq!(
            Command::ExperimentalSettings.status_badge(&state),
            Some(("1 on".into(), true))
        );

        state.config.settings_level = crate::config::SettingsLevel::Simple;
        run(&ctx, &mut state, Item::Command(Command::ExperimentalSettings));
        assert_eq!(state.active_view, ActiveView::Settings);
        assert_eq!(
            state.config.settings_level,
            crate::config::SettingsLevel::Experimental
        );
    }

    #[test]
    fn palette_cache_hits_and_invalidates_on_command_availability_changes() {
        let mut state = test_state();
        let first = cached_matching_sections(&state, CommandScope::Commands, "");
        let second = cached_matching_sections(&state, CommandScope::Commands, "");
        assert!(Arc::ptr_eq(&first, &second), "unchanged state must reuse cached Arc");

        state.config.zen_mode = true;
        let after_zen = cached_matching_sections(&state, CommandScope::Commands, "");
        assert!(!Arc::ptr_eq(&first, &after_zen), "zen_mode change must invalidate cache");
        let has_stroll = after_zen.iter().flat_map(|(_, items)| items).any(|s| {
            matches!(s.row.to_item(&state), Some(Item::Command(Command::Stroll)))
        });
        assert!(!has_stroll, "Stroll is unavailable in Zen Mode");

        let after_zen_again = cached_matching_sections(&state, CommandScope::Commands, "");
        assert!(Arc::ptr_eq(&after_zen, &after_zen_again));

        state.config.builtin_plugin_uis.map = false;
        let after_map = cached_matching_sections(&state, CommandScope::Commands, "");
        assert!(!Arc::ptr_eq(&after_zen, &after_map), "use_map change must invalidate cache");

        let files_first = cached_matching_sections(&state, CommandScope::Files, "");
        let files_second = cached_matching_sections(&state, CommandScope::Files, "");
        assert!(Arc::ptr_eq(&files_first, &files_second));
        state.explorer.file_listing_revision += 1;
        let files_after_rev = cached_matching_sections(&state, CommandScope::Files, "");
        assert!(!Arc::ptr_eq(&files_first, &files_after_rev), "file_listing_revision must invalidate cache");

        state.explorer.diff_version += 1;
        let files_after_diff = cached_matching_sections(&state, CommandScope::Files, "");
        assert!(!Arc::ptr_eq(&files_after_rev, &files_after_diff), "diff_version must invalidate cache");
    }

    #[test]
    fn restart_from_palette_requires_confirmation_and_find_does_not_steal_focus() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        state.command_center.open_with_scope(CommandScope::Commands);
        state.command_center.query = "Restart hexu".into();
        palette_frame(&ctx, &mut state, 1.0, vec![]);
        palette_frame(&ctx, &mut state, 1.1, crate::ui::tests::key_press(Key::Enter));
        assert!(state.command_center.open && state.command_center.confirming);
        assert!(!state.restart_requested);
        palette_frame(&ctx, &mut state, 1.2, crate::ui::tests::key_press(Key::Enter));
        assert!(!state.command_center.open);
        assert!(state.restart_requested);

        state.focus_composer = false;
        state.command_center.open_with_scope(CommandScope::Commands);
        state.command_center.query = "Find in conversation".into();
        palette_frame(&ctx, &mut state, 2.0, vec![]);
        palette_frame(&ctx, &mut state, 2.1, crate::ui::tests::key_press(Key::Enter));
        assert!(!state.command_center.open);
        assert!(state.find.open);
        assert!(!state.focus_composer, "opening Find must not steal focus back to composer");

        state.find.open = false;
        state.command_center.open_with_scope(CommandScope::Commands);
        state.command_center.query = "Experimental settings".into();
        palette_frame(&ctx, &mut state, 3.0, vec![]);
        palette_frame(&ctx, &mut state, 3.1, crate::ui::tests::key_press(Key::Enter));
        assert_eq!(state.active_view, ActiveView::Settings);
        assert!(!state.focus_composer, "opening Settings must not leave focus_composer stuck true");
    }

    #[test]
    fn narrow_palette_keeps_all_scope_pills_reachable_and_resets_confirming_on_backspace() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        ctx.enable_accesskit();
        state.command_center.open_with_scope(CommandScope::Themes);
        let narrow = Rect::from_min_size(Pos2::ZERO, Vec2::new(280.0, 500.0));
        let mut out = ctx.run_ui(egui::RawInput {
            screen_rect: Some(narrow),
            time: Some(1.0),
            ..Default::default()
        }, |ui| show_command_center(ui.ctx(), &mut state));
        out.textures_delta.clear();
        let nodes = out.platform_output.accesskit_update.unwrap().nodes;
        for scope in CommandScope::ALL {
            assert!(
                nodes.iter().any(|(_, n)| n.role() == egui::accesskit::Role::RadioButton && n.label() == Some(scope.label())),
                "missing scope pill {} on narrow viewport",
                scope.label(),
            );
        }

        // Also verify very narrow (< 240px) viewport clamps panel width inside screen bounds
        // and renders diff files / commands / conversation hits cleanly.
        state.explorer.diff_files.push(ParsedDiffFile {
            path: "src/ui/command_center.rs".into(),
            status: Some("M".into()),
            additions: 14,
            deletions: 0,
            ..Default::default()
        });
        state.command_center.open_with_scope(CommandScope::Files);
        let tiny = Rect::from_min_size(Pos2::ZERO, Vec2::new(200.0, 420.0));
        let mut out = ctx.run_ui(egui::RawInput {
            screen_rect: Some(tiny),
            time: Some(1.2),
            ..Default::default()
        }, |ui| show_command_center(ui.ctx(), &mut state));
        out.textures_delta.clear();
        let panel = ctx.memory(|m| m.area_rect(egui::Id::unique("paseo_cmd_panel"))).unwrap();
        assert!(panel.left() >= 0.0 && panel.right() <= 200.0, "panel {panel:?} overflowed 200px viewport");

        state.command_center.open_with_scope(CommandScope::Commands);
        state.command_center.confirming = true;
        palette_frame(&ctx, &mut state, 1.5, crate::ui::tests::key_press(Key::Backspace));
        assert_eq!(state.command_center.scope, CommandScope::All);
        assert!(!state.command_center.confirming);
    }
}
