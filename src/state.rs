//! AppState owns the active host and shared view state. Feature modules implement its operations.
//! See `events` for daemon event ordering and `history` for timeline requests and cache reads.

mod agents;
mod appearance;
mod archive;
pub(crate) mod attachments;
mod browser;
mod cleanup;
mod composer;
pub(crate) mod directories;
mod events;
mod explorer;
pub(crate) mod files;
mod forwarding;
mod history;
mod last_picks;
pub(crate) mod index;
mod permissions;
mod plugins;
pub(crate) mod plugin_storage;
pub mod interrupted_restore;
pub(crate) use plugins::sortie_manager_link;
mod profiles;
mod resources;
mod schedules;
mod split;
mod subagents;
mod tabs;
mod sidebar_prefetch;
mod tab_prefetch;
pub(crate) use sidebar_prefetch::SidebarHoverTarget;
mod microvm_install;
mod terminal;
mod terminal_launch;
mod file_tabs;
pub(crate) use file_tabs::{FileTab, FileTabs};
mod timeline;
mod voice;
pub(crate) mod workspaces;
#[cfg(test)]
pub(crate) mod test_support;
#[cfg(test)]
mod tests;

pub(crate) use agents::{
    CachedProviderControls, FOREGROUND_WAIT_WARNING_SECS, ForegroundWaitInfo, ForegroundWaitTarget,
    QUIET_WORKING_THRESHOLD_SECS,
};
pub(crate) use appearance::{CommandCenterState, CommandScope};
pub(crate) use attachments::{RemoteImageState, UserImage};
pub(crate) use browser::BrowserUiState;
pub(crate) use composer::{ComposerDraft, StagedProviderSwitch};
#[cfg(test)]
pub(crate) use explorer::{MAX_EXPLORER_CACHED_DIRS, MAX_GITIGNORE_CACHED_DIRS};
pub(crate) use explorer::{
    ExplorerState, ExplorerTab, FileTreeStore, GitIgnoreCache, MAX_EXPLORER_WORKSPACE_CACHES,
    MAX_PREFETCH_DIRECTORY_ENTRIES, MAX_PREFETCH_FILE_BYTES, WorkspacePanel, normalize_explorer_dir_path,
    normalize_explorer_entry_path,
};
pub(crate) use index::{AgentEntry, WorkspaceIndex};
pub(crate) use permissions::{ApprovalKey, PendingPermissionResponse, YoloAuditEntry, YoloPlugin};
pub(crate) use resources::RemoteResourcesState;
#[cfg(test)]
pub(crate) use schedules::ScheduleLogsState;
pub(crate) use schedules::{ScheduleDerivedState, ScheduleDraft, SchedulesState};
pub(crate) use terminal::{
    MAX_PENDING_TERMINAL_INPUT_AGE, MAX_PENDING_TERMINAL_INPUT_BYTES, PendingTerminalInput,
    TerminalDock, TerminalFindState, TerminalImePreedit, TerminalLinkHover, TerminalStreamCursor,
    TerminalTabs,
};
pub(crate) use timeline::{
    AgentGoal, AgentTimeline, GoalCardKind, GoalCommand, GoalPhase, GoalTimelineCard, Reading,
    TaskStatus, TimelineRow, TimelineRowKind, goal_from_snapshot_metadata, is_shell_tool_call,
    is_tool_running_status, open_key, parse_goal_timeline_card, reading_key, tool_label,
};
#[cfg(test)]
pub(crate) use timeline::{Restoring, ToolTiming};
pub(crate) use last_picks::{LastPick, starting_model, starting_mode, starting_thinking};
pub use terminal_launch::Launch;
pub(crate) use workspaces::{
    AddProjectState, AddProjectTab, NewWorkspaceDraft, WorkspaceArchiveSnapshot, WorkspacePlacement,
};

use crate::agent_data::AgentData;
use crate::ask::RenameTarget;
use crate::client::{ArchiveTarget, DaemonClientHandle, UiCommand};
use crate::clipboard::PastedImage;
use crate::compaction;
use crate::config::AppConfig;
use crate::folder_sizes::FolderSizes;
use crate::frame_stats::FrameStats;
use crate::fs_stats::FsMonitor;
use crate::host_layout::HostLayout;
use crate::plugins::{
    AliasesState, CleanupState, PluginCatalogEntry, PluginListItem, PluginLogEntry,
    SubscriptionsStateView,
};
use crate::processes::ProcessMonitor;
use crate::protocol::{
    AgentStatus, CheckoutStatus, DaemonConfig, DaemonStatus, ProjectDescriptor,
    ProviderSnapshotEntry, ServerInfo, WorkspaceDescriptor,
};
use crate::scratch::Scratch;
use crate::sidebar_tree::SidebarTree;
use crate::subagents::Subagents;
use crate::tabs_layout::{BroadcastState, SplitLayout, TabGroupsState};
use crate::theme::{Palette, ThemeKind};
use crate::theme_list::ThemeChoice;
use crate::toast::Toast;
use crate::tracked::{Agents, ProviderSubagents};
use crate::ui::processes::ProcessPage;
use crate::units::Units;
use agents::{OptimisticGoal, PendingControlRequest, PendingGoalRequest};
use composer::UnansweredEntry;
use plugins::AotFeed;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::Arc;
use crate::time::{Duration, Instant};

/// What happens when the daemon has listed its agents.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OnAgents {
    OpenFirst,
    /// Loads what the restored view shows.
    RestoreView,
    Nothing,
}

#[derive(Clone, Debug)]
pub enum ConnectionState {
    Connecting(String),
    Connected(ServerInfo),
    Disconnected(String),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SidebarGrouping {
    #[default]
    ByProject,
    ByStatus,
    /// By how long ago the user was there. What was quiet for a week is folded.
    ByActivity,
    Flat,
}

impl SidebarGrouping {
    pub const fn label(self) -> &'static str {
        match self {
            Self::ByProject => "Project",
            Self::ByStatus => "Status",
            Self::ByActivity => "Activity",
            Self::Flat => "Flat",
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::ByProject => Self::ByStatus,
            Self::ByStatus => Self::ByActivity,
            Self::ByActivity => Self::Flat,
            Self::Flat => Self::ByProject,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ActiveView {
    #[default]
    Conversation,
    NewWorkspace,
    Tasks,
    Schedules,
    Processes,
    Skills,
    Subscriptions,
    Aliases,
    Cleanup,
    Yolo,
    AotPlugin,
    Settings,
    AgentGraph,
    #[serde(alias = "stroll", alias = "Stroll", alias = "office")]
    Office,
    Arena,
    #[serde(rename = "Hive")]
    Spydr,
    Terminal,
    Browser,
    Cua,
    Statistics,
    Map,
    Sweep,
    ImportSessions,
    BugReports,
    VisualAsk,
    FilePreview,
}

impl ActiveView {
    #[cfg(test)]
    pub const ALL: [Self; 26] = [
        Self::Conversation,
        Self::NewWorkspace,
        Self::Tasks,
        Self::Schedules,
        Self::Processes,
        Self::Skills,
        Self::Subscriptions,
        Self::Aliases,
        Self::Cleanup,
        Self::Yolo,
        Self::AotPlugin,
        Self::Settings,
        Self::AgentGraph,
        Self::Office,
        Self::Arena,
        Self::Spydr,
        Self::Terminal,
        Self::Browser,
        Self::Cua,
        Self::Statistics,
        Self::Map,
        Self::Sweep,
        Self::ImportSessions,
        Self::BugReports,
        Self::VisualAsk,
        Self::FilePreview,
    ];
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct DaemonDbCompactReply {
    pub mode: String,
    pub wal_truncated: bool,
    pub wal_busy: bool,
    pub before_bytes: u64,
    pub after_bytes: u64,
    pub wal_before_bytes: u64,
    pub wal_after_bytes: u64,
    pub free_before_bytes: u64,
    pub free_after_bytes: u64,
    pub duration_ms: u64,
}

#[derive(Clone, Debug, Default)]
pub struct DaemonDbCompactState {
    pub in_flight: bool,
    pub mode: Option<crate::ask::DatabaseCompactMode>,
    pub seq: u64,
    pub last_result: Option<Result<DaemonDbCompactReply, String>>,
}

/// How many round trips are kept.
pub const RTT_HISTORY: usize = 24;

#[derive(Clone, Debug)]
pub struct LanPairingState {
    pub discovery_enabled: bool,
    pub self_fingerprint: Option<String>,
    pub peers: Vec<crate::protocol::LanDiscoveredPeer>,
    pub incoming: Vec<crate::protocol::LanPairingIncoming>,
    pub starting_discovery_id: Option<String>,
    pub active_outbound: Option<crate::protocol::LanPairingStarted>,
    pub pin_draft: String,
    pub include_relay: bool,
    pub submitting_pin: bool,
    pub error: Option<String>,
    pub adding_relay_hosts: HashSet<String>,
    pub relay_errors: HashMap<String, String>,
    pub manual_label: String,
    /// The display name of the local daemon as typed, while its field has the focus.
    pub name_draft: Option<String>,
    /// The saved host that the pasted pairing link repairs.
    pub repair_host: Option<String>,
    pub confirm_remove_host: Option<(String, String)>,
}

impl Default for LanPairingState {
    fn default() -> Self {
        Self {
            discovery_enabled: false,
            self_fingerprint: None,
            peers: Vec::new(),
            incoming: Vec::new(),
            starting_discovery_id: None,
            active_outbound: None,
            pin_draft: String::new(),
            include_relay: true,
            submitting_pin: false,
            error: None,
            adding_relay_hosts: HashSet::new(),
            relay_errors: HashMap::new(),
            manual_label: String::new(),
            name_draft: None,
            repair_host: None,
            confirm_remove_host: None,
        }
    }
}

pub struct AppState {
    pub arena: crate::arena::Arena,
    pub(crate) office: Option<Box<crate::ui::office::Office>>,
    pub(crate) active_host_id: String,
    pub(crate) closed_workspace_tools: Vec<crate::tabs_layout::PaneContent>,
    pub(crate) hive_dir: Option<std::path::PathBuf>,
    pub(crate) empty_hive: crate::spydr::Spydr,
    pub(crate) workspace_hives: BTreeMap<crate::host_layout::WorkspaceScope<'static>, crate::spydr::Spydr>,
    pub(crate) hive_agents_listed: bool,
    pub bug_reports: crate::bug_reports::BugReports,
    pub client: Option<DaemonClientHandle>,
    pub daemon_url: String,
    pub daemon_password: Option<String>,
    pub connection: ConnectionState,
    pub(crate) steer_queue: crate::ui::steer_queue::SteerQueue,
    /// Last hostname reported by the active daemon URL, kept across transient reconnects
    /// so the sidebar layout does not jump when the connection flickers.
    last_connected_hostname: Option<String>,
    pub(crate) reconnecting: bool,
    pub(crate) directories: directories::Directories,
    pub(crate) host_presence: HashMap<String, crate::protocol::HostStatus>,
    pub rtt: Option<Duration>,
    subscriptions_asked: Option<Instant>,
    /// Recent round trips, oldest first.
    pub rtt_history: VecDeque<Duration>,
    pub daemon_status: Option<DaemonStatus>,
    pub(crate) remote_devices: crate::ui::remote_devices::RemoteDevices,
    pub pairing: crate::ui::settings::pairing::Pairing,
    /// LAN discovery, PIN pairing, and remote relay management state.
    pub lan: LanPairingState,
    /// Relay fallback `(relay_url, password)` tried once if direct LAN connect fails.
    pub pending_relay_fallback: Option<(String, Option<String>)>,
    /// `None` until the daemon has answered.
    pub daemon_config: Option<DaemonConfig>,
    pub profile_revision: u64,
    /// Unsaved daemon settings draft.
    pub(crate) mcp_settings: crate::ui::mcp_settings::State,
    /// Volatile in-memory state for Settings -> Connectors (never persisted to disk).
    pub(crate) connectors_ui: crate::ui::settings::connectors::ConnectorsUiState,
    pub daemon_drafts: crate::ui::daemon_settings::Drafts,
    /// Local speech model catalog and polling state for Settings → Voice.
    pub voice_models: crate::ui::voice_settings::VoiceModelsState,
    /// Unsaved form drafts for Settings → Voice.
    pub voice_drafts: crate::ui::voice_settings::VoiceDrafts,
    /// Daemon events were taken while the window was hidden, so the last frame is out of date.
    pub changed_while_hidden: bool,
    /// What the daemon changed since the last frame.
    pub changes: crate::pane::Changes,

    pub theme: ThemeKind,
    pub palette: Palette,
    pub config: AppConfig,
    pub sidebar_tree: SidebarTree,
    pub text_rendering: fastframe_text::TextRendering,
    pub mono_font: crate::mono_font::Switch,
    pub scrolling: crate::smooth_scroll::SmoothScrolling,
    pub start_instant: Instant,
    /// [`Self::anim_time`], and how far it is ahead of the time of the frame.
    anim_clock: Option<(f64, f64)>,

    pub providers: Vec<ProviderSnapshotEntry>,
    pub projects: HashMap<String, ProjectDescriptor>,
    pub project_by_root: HashMap<String, String>,
    pub project_icons: HashMap<String, (String, Arc<[u8]>)>,
    pub project_icons_version: u64,
    project_icon_colors: HashMap<String, egui::Color32>,
    pub workspaces: crate::tracked::Tracked<HashMap<String, WorkspaceDescriptor>>,
    /// Pre-parsed Unix seconds for each workspace's own timestamp (rebuilt in `rebuild_sorted_workspaces`).
    workspace_own_updated_secs: HashMap<String, i64>,
    /// O(1) per-workspace agent index (rebuilt in `rebuild_sorted_agents`).
    workspace_index: crate::tracked::Tracked<HashMap<String, WorkspaceIndex>>,
    pub empty_projects: Vec<ProjectDescriptor>,
    /// Every workspace, in the order of the sidebar.
    pub sorted_workspace_ids: Vec<String>,
    pub workspaces_version: u64,
    non_idle_workspace_count: usize,
    pub selected_workspace_id: Option<String>,
    /// Last active agent tab per workspace.
    pub active_agent_by_workspace: HashMap<String, String>,
    pub agents: Agents,
    /// Submitted names kept until the daemon accepts them, for retry on failure.
    pub rename_drafts: HashMap<RenameTarget, String>,
    budget_notices: crate::budgets::BudgetNotices,
    /// Every agent, in the order of the sidebar.
    pub sorted_agent_ids: Vec<String>,
    /// Agents visible in lists (with or without subagents).
    pub listed_agent_ids: Vec<String>,
    pub agents_version: u64,
    non_idle_agent_count: usize,
    non_idle_subagents: bool,
    /// Non-idle listed agents sorted by `(attention_priority(status), listed_agent_ids order)`.
    /// Maintained incrementally so sidebar `show_attention` does O(1) work on steady-state frames.
    pub attention_rows: Vec<(String, AgentStatus)>,
    running_agent_ids: Vec<String>,
    attention_agents_len: usize,
    attention_listed_len: usize,
    pub subagents: Subagents,
    pub provider_subagents: ProviderSubagents,
    pub provider_subagents_version: u64,
    pub provider_subagent_timelines: HashMap<(String, String), AgentTimeline>,
    provider_subagent_listed: HashSet<String>,
    provider_subagent_rate_limit_checked: HashMap<(String, String), String>,
    provider_subagent_rate_limited: HashSet<(String, String)>,
    pub viewing_provider_subagent: Option<(String, String)>,
    pub pinned_ids: HashSet<String>,
    pub(crate) pinned_workspace_order: crate::host_layout::PinnedWorkspaceOrder,
    pub(crate) project_order: crate::host_layout::ProjectOrder,
    pub sidebar_grouping: SidebarGrouping,
    pub collapsed_groups: HashSet<String>,
    pub sidebar_filter: String,
    pub filter_open_tabs: bool,
    /// The name of the focus set that the sidebar is limited to.
    pub focus_set: Option<String>,
    pub visits: crate::navigate::Visits,
    pub jump_hints: crate::navigate::JumpHints,
    pub chord_state: crate::keybindings::ChordState,
    pub keybinding_recorder: Option<crate::keybindings::ShortcutRecorder>,
    pub switcher: Option<crate::navigate::Switcher>,
    pub sweep_later: crate::navigate::SweepLater,
    /// Monotonic counter bumped whenever `sweep_later` or workspace visits change so the Sweep
    /// queue cache never freezes when an expired snooze is pruned on insert.
    pub sweep_version: u64,
    pub workspace_map: crate::ui::workspace_map::WorkspaceMap,
    pub sweep: crate::ui::sweep::Sweep,
    pub session_import: crate::session_import::SessionImport,
    pub(crate) live_cli: crate::session_import::live::LiveSessions,
    pub inbox_open: bool,
    pub working_open: bool,
    pub tools_open: bool,

    pub timelines: HashMap<String, AgentTimeline>,
    /// Pending `(agent_id, row_id)` jump requested from outside the timeline (e.g. composer pill).
    pub(crate) pending_turn_fork: Option<(String, String)>,
    pub(crate) pending_previous_turn: Option<(String, u64)>,
    pub pending_timeline_jump: Option<(String, u64)>,
    /// Agents whose history is loaded before anyone opens it.
    timelines_to_load: VecDeque<String>,
    /// Lazily spawned background worker for local SQLite + persistent disk conversation caching.
    timeline_cache: Option<crate::timeline_cache::TimelineCacheWorker>,
    /// The agent under the pointer in the sidebar, and since when.
    sidebar_prefetch: sidebar_prefetch::SidebarPrefetch,
    tab_prefetch: tab_prefetch::TabPrefetch,
    /// Local probabilistic prefetch model, cost-aware scheduler, and outcome telemetry.
    pub(crate) adaptive_prefetch: crate::prefetch::AdaptivePrefetchEngine,
    pub selected_agent_id: Option<String>,
    pub open_tabs: Vec<String>,
    /// User-arranged tab order per workspace ID.
    pub tab_order: BTreeMap<String, Vec<String>>,
    /// Agent tabs explicitly closed by the user; cleared when the agent is re-selected.
    pub closed_tabs: HashSet<String>,
    pub(crate) spydr_tabs: BTreeSet<String>,
    pub tab_groups: TabGroupsState,
    pub split_layout: Option<SplitLayout>,
    /// The layouts of the daemons that are not shown, by `host_key`.
    pub host_layouts: BTreeMap<String, HostLayout>,
    /// The address that the client was told to move to. What arrives before the client starts on it
    /// is from the previous daemon.
    moving_to: Option<String>,
    pub broadcast: BroadcastState,
    pub active_view: ActiveView,

    pub composer_text: String,
    pub pasted_images: Vec<PastedImage>,
    pub drafts: HashMap<String, ComposerDraft>,
    pub(crate) transcript_export: Option<crate::transcript_export::PendingExport>,
    /// Per-agent messages sent during this session, for Up/Down history recall.
    pub(crate) sent_history: HashMap<String, crate::prompt_recall::PromptRecall>,
    /// Current Up/Down history position, counting back from the newest prompt.
    pub history_cursor: Option<usize>,
    /// Draft stashed before Up-arrow history navigation.
    pub history_saved_draft: String,
    pub next_pasted_image_id: u64,
    pub focus_composer: bool,
    /// The message box shown next puts its cursor behind the text code added to it.
    pub cursor_to_end: bool,
    pub new_workspace: NewWorkspaceDraft,
    pub(crate) microvm: crate::microvm::Panel,
    pub(crate) composer_microvm: crate::microvm::smol::Composer,
    pub new_workspace_images: Vec<PastedImage>,
    /// The trimmed/expanded prompt sent in the in-flight `create_new_agent` request, and its message id.
    new_workspace_sent_prompt: Option<(String, String)>,
    /// The workspace whose first terminal is starting, and the message it was made with.
    starting_terminal: Option<(String, String)>,
    /// Uploaded image bytes fetched from a remote daemon, keyed by daemon path.
    pub remote_images: HashMap<String, RemoteImageState>,
    /// Monotonic ID for remote file uploads triggered by drag-and-drop or paste.
    pub next_upload_id: u64,
    /// In-flight remote file uploads (`upload_id -> file_name`).
    pub active_uploads: HashMap<u64, String>,
    /// Runtime state for opt-in global cross-host clipboard sync.
    pub clipboard_sync: crate::clipboard_sync::ClipboardSyncState,
    pub(super) clipboard_sync_worker: crate::clipboard_sync::ClipboardSyncWorker,

    pub show_left_sidebar: bool,
    pub left_sidebar_width: f32,
    pub sidebar_navigation_height: Option<f32>,
    pub show_right_explorer: bool,
    /// Uses the compact single-pane phone shell (always enabled on iOS; selectable for phone testing).
    pub phone_mode: bool,
    /// Whether the overview card has no room beside the conversation on screen, and whether it was
    /// opened over it.
    pub overview_floats: bool,
    pub overview_over: bool,
    pub right_explorer_width: f32,
    pub focus_mode: bool,
    pub zen_panels: crate::motion::ZenPanels,

    pub explorer: ExplorerState,
    /// Latest daemon git checkout status keyed by workspace `cwd`.
    pub checkout_statuses: HashMap<String, CheckoutStatus>,
    /// Checkouts with an in-flight `checkout_status_request`.
    checkout_status_requested: HashSet<String>,
    pub board: crate::board::Board,
    pub(crate) work_cards: crate::ui::work_cards::WorkCards,
    pub cua: crate::cua::CuaState,
    pub manager: crate::manager::ManagerState,
    pub terminal_dock: TerminalDock,
    /// Per-split-pane terminal docks keyed by `pane_id`.
    pub split_terminal_docks: HashMap<u64, TerminalDock>,
    /// Per-terminal OSC 133 / OSC 633 command lifecycle and exit-code tracking.
    pub(crate) microvm_install: microvm_install::MicrovmInstall,
    pub terminal_commands: HashMap<String, crate::terminal_osc::TerminalCommandTracker>,
    /// Active remote and reverse TCP port forwards over the server's network tunnel.
    pub port_forwards: crate::port_forward::PortForwardState,
    /// Split pane waiting for a newly created terminal to be assigned to it.
    pub pending_terminal_pane: Option<u64>,
    next_terminal_generation: u64,
    pub terminal_tabs: TerminalTabs,
    pub(crate) file_tabs: FileTabs,
    pub quick_terminal: crate::ui::quick_terminal::QuickTerminal,
    pub workspace_panels: BTreeMap<String, WorkspacePanel>,
    /// Lazily spawned background worker for local-daemon speculative git diff fast-paths.
    local_diff: Option<crate::local_diff::LocalDiffWorker>,
    /// Last `(epoch, cwd, path)` requested via `local_diff` so loading frames deduplicate.
    local_diff_pending_file: Option<(u64, String, String)>,
    /// Lazily spawned background worker for local-daemon Explorer `.gitignore` resolution.
    git_ignore: Option<crate::local_diff::GitIgnoreWorker>,
    pub command_center: CommandCenterState,
    pub add_project: AddProjectState,
    /// The daemon is making what the New workspace page asked for.
    pub creating: bool,
    pub(crate) setup: Option<Box<crate::ui::setup::Wizard>>,
    pub settings_url_draft: String,
    pub settings_password_draft: String,
    pub daemon_control: crate::ui::settings::daemon_control::DaemonControlState,
    pub local_recovery: crate::local_recovery::LocalDaemonRecovery,

    pub toast: Option<Toast>,
    pub frame_stats: FrameStats,
    pub frame_pacer: crate::frame_pacer::SharedFramePacer,
    pub render_cache: crate::render_cache::RetainedFrameCache,
    pub panes: crate::pane::Panes,
    /// Cached wall-clock Unix seconds for the current frame.
    pub frame_now_secs: i64,
    pub client_msg_seq: u64,
    /// Unanswered sent messages `(agent, draft)` by message ID.
    unanswered: HashMap<String, UnansweredEntry>,
    /// Optimistic goal overrides keyed by agent ID until a new goal event lands or the command fails.
    optimistic_goals: HashMap<String, OptimisticGoal>,
    /// In-flight goal control commands keyed by `client_message_id` for error rollback.
    pending_goal_requests: HashMap<String, PendingGoalRequest>,
    /// In-flight optimistic model/mode/thinking/option requests awaiting daemon acknowledgement.
    pending_control_requests: HashMap<String, PendingControlRequest>,
    next_control_seq: u64,
    /// Bounded cache of `provider.controls.list` responses keyed by `(provider, cwd, model, mode, thinking)`.
    provider_controls_cache: HashMap<crate::protocol::ProviderControlsKey, CachedProviderControls>,
    provider_controls_order: std::collections::VecDeque<crate::protocol::ProviderControlsKey>,
    provider_controls_in_flight: HashSet<crate::protocol::ProviderControlsKey>,
    pub(crate) provider_controls_hits: u64,
    /// Active agents whose full controls/options have been requested or loaded for `(provider, model)`.
    fetched_agent_controls: HashMap<String, (String, Option<String>)>,
    pub find: crate::ui::find::Find,
    /// The messages that wait for the agent on screen.
    pub queue: crate::queue::MessageQueue,
    pub slash_commands: HashMap<crate::ask::CommandTarget, crate::answers::SlashCommands>,
    pub file_hits: crate::answers::FileHits,
    /// What each agent left running, by agent.
    pub(crate) question_queue: crate::ui::question_queue::QuestionQueue,
    pub background_work: HashMap<String, Vec<crate::protocol::BackgroundWorkItem>>,
    /// Per-agent experimental isolation and egress audit snapshots.
    pub agent_isolation: HashMap<String, Option<crate::protocol::AgentIsolationRuntimeStatus>>,
    pub agent_isolation_loading: HashSet<String>,
    /// Background work that was asked to stop.
    pub stopping_work: HashSet<String>,
    pub(crate) activity_inspector: crate::ui::activity_inspector::ActivityInspector,
    /// The background work that has to stop before the tab of an agent closes, by agent.
    pub closing_tabs: HashMap<String, HashSet<String>>,
    /// Closed tabs whose running agent was cancelled on close; cleared once the agent stops so
    /// in-flight running updates do not immediately reopen the tab.
    pub(crate) cancelling_closed_tabs: HashSet<String>,
    /// Agents and terminals with a desktop notification. `None`: the next one is news whatever it says.
    pub alerted: HashMap<String, Option<crate::answers::AgentAlert>>,
    pub presence: crate::answers::PresenceReport,
    /// Slash commands of compiled plugins that were sent, for their next run.
    plugin_events: Vec<(String, crate::plugin_aot::PluginUiEvent)>,
    /// The workspace whose archiving the toast on screen can undo.
    pub toast_undo: Option<String>,
    pub detach_confirm_agent: Option<String>,
    pub goal_clear_confirm: Option<String>,
    /// Folders dropped onto the workspaces sidebar waiting for creation confirmation.
    pub drop_workspace_confirm: VecDeque<std::path::PathBuf>,
    /// Number of sidebar-drop workspace creations currently in flight.
    pub pending_drop_workspace_creates: usize,
    pub loss_question: Option<crate::loss::LossQuestion>,
    /// The name being typed for a new or renamed file.
    pub(crate) file_name_draft: Option<files::FileNameDraft>,
    pending_detaches: HashSet<String>,
    /// Last archived item, timestamp, and streak count.
    pending_archives: HashSet<ArchiveTarget>,
    archive_confirmed: usize,
    archive_failed: usize,
    archive_error: Option<String>,
    archive_label: Option<&'static str>,
    last_archived: Option<(&'static str, Instant, usize)>,
    /// A restored workspace, which opens once the daemon lists it again.
    pub open_when_back: Option<String>,
    /// Per-agent provider switches staged in the composer until the next send.
    pub staged_switches: HashMap<String, StagedProviderSwitch>,

    // Native plugin state (subscriptions, alias, cleanup)
    pub plugins: Vec<PluginListItem>,
    pub plugins_listed: bool,
    pub plugins_revision: u64,
    pub gallery: crate::plugins::Gallery,
    pub plugin_catalog: Vec<PluginCatalogEntry>,
    pub plugin_logs: HashMap<String, Vec<PluginLogEntry>>,
    pub(crate) plugin_storage: plugin_storage::Panel,
    pub interrupted_restore: interrupted_restore::InterruptedRestoreState,
    pub subscriptions: SubscriptionsStateView,
    pub subscriptions_refreshing: bool,
    pub subscriptions_revision: u64,
    pub account_dialog: Option<crate::accounts::AccountDialog>,
    pub account_changes: crate::accounts::AccountChanges,
    pub aliases: AliasesState,
    pub cleanup: CleanupState,
    cleanup_initial_scanned: bool,
    pub schedules: SchedulesState,
    pub(crate) freeze: crate::ui::composer::freeze::State,
    pub visual_ask: crate::ui::visual_ask::VisualAskState,
    pub aot_plugins: crate::plugin_aot::AotPluginHost,
    pub selected_aot_screen: Option<(String, String)>,
    /// Last measured content width of the AOT plugin page, rounded to 16px steps.
    pub aot_viewport_width: f32,
    aot_feed: AotFeed,
    sortie_running: Option<(String, usize)>,
    prefetched_files_request: Option<(String, bool)>,
    /// Requests of the compiled plugins that the daemon has not answered. Two plugins can use the same number.
    sortie_confirmation: Option<(u64, serde_json::Value)>,
    /// The install request of a `hexu://plugin/install/` link, until it is answered.
    pub(crate) plugin_link: Option<crate::plugin_link::PluginLink>,
    aot_calls: BTreeSet<(String, u64)>,
    /// Answers for the next run of each plugin.
    aot_answers: BTreeMap<String, Vec<serde_json::Value>>,
    /// What the compiled plugins listen to on this connection.
    aot_subs: BTreeSet<(String, u64)>,
    /// Those of `aot_subs` that broke off. They start again once the daemon lists its plugins.
    aot_subs_lost: BTreeSet<(String, u64)>,
    /// The theme that is drawn, and the system appearance.
    applied_theme: Option<(ThemeChoice, bool)>,
    /// A theme that is applied once a whole frame is drawn in the one before.
    pub next_look: Option<(String, Palette)>,
    /// Raw daemon plugin RPC responses cached by method name for AOT plugins.
    pub plugin_rpc_cache: BTreeMap<String, serde_json::Value>,
    /// Raw daemon plugin settings cached by settings ID -> `(revision, values)` for AOT plugins.
    pub plugin_settings_cache: BTreeMap<String, (String, serde_json::Value)>,
    /// Open Block Details side panel target.
    pub block_details: Option<crate::ui::timeline_tasks::BlockDetailsTarget>,

    pub graph: crate::agent_graph::AgentGraph,
    pub processes: ProcessMonitor,
    pub folder_sizes: FolderSizes,
    pub worktrees: crate::worktrees::Worktrees,
    pub disk_tab: crate::ui::disk::DiskTab,
    pub agent_data: AgentData,
    pub benchmarks: crate::benchmarks::BenchmarksState,
    pub statistics: crate::statistics::Statistics,
    pub statistics_page: crate::ui::statistics::StatisticsPage,
    pub units: Units,
    pub scratch: Scratch,
    pub fs_stats: FsMonitor,
    pub remote_resources: RemoteResourcesState,
    pub daemon_db_compact: DaemonDbCompactState,
    pub process_page: ProcessPage,
    pub skills: crate::skills::Library,
    pub compacting: compaction::Compacting,
    /// Per-agent CPU % (of one core) for busy agents.
    pub busy_agents: HashMap<String, f32>,
    /// Per-workspace CPU % (of one core).
    pub busy_workspaces: HashMap<String, f32>,
    /// CPU use, in percent of one core, of everything on the Resources page. Zero when it is low.
    pub busy_total: f32,

    pub on_agents: OnAgents,
    /// The daemon listed no agents before its workspaces, so the first workspace is opened later.
    open_first_later: bool,
    /// Automatically approves agent approval requests while active.
    pub yolo_mode: bool,
    /// When YOLO mode turns itself off, in Unix seconds. Without it, it stays on.
    pub yolo_until: Option<i64>,
    /// Shows the warning dialog before turning YOLO mode on.
    pub yolo_confirm_open: bool,
    /// What the `yolo` plugin approves by itself on this daemon, once it answered.
    pub yolo_plugin: Option<YoloPlugin>,
    /// An answer from the keyboard, until the card of the request takes it.
    pub approval_key: Option<ApprovalKey>,
    /// Whether a text field had the focus in the last frame.
    pub was_editing: bool,
    /// `(agent_id, request_id)` pairs already auto-approved and awaiting daemon resolution.
    yolo_approved: HashSet<(String, String)>,
    /// Newest-first log of permission requests automatically approved by YOLO mode on this host.
    pub yolo_audit_log: VecDeque<YoloAuditEntry>,
    /// Total permission requests auto-approved by YOLO mode on the current host.
    pub yolo_total_approved: usize,
    pub(crate) space_dictation: Option<voice::SpaceDictation>,
    pub(crate) space_hold: Option<crate::ui::SpaceHold>,
    /// Native microphone capture and streaming voice dictation (composer + Vibe Mode).
    pub dictation: crate::dictation::DictationController,
    /// Snapshot of in-memory dictation bias context captured at stream start.
    pub(crate) dictation_bias_context: Option<crate::dictation::context_bias::BiasContext>,
    /// Deferred `paseo://` deep link waiting for initial host/workspace/agent snapshots.
    pub pending_deep_link: Option<crate::deep_link::DeepLink>,
    /// The agents as a record that plays their work.
    pub vibe: crate::ui::vibe::VibeState,
    /// An update that a restart puts to use.
    pub update_ready: bool,
    /// The release tag of that update, if it is known.
    pub update_version: Option<String>,
    /// The release of hexu-ui that did not start here.
    pub update_skipped: Option<crate::known_good::Skipped>,
    /// The user asked for an update, so the restart into it needs no setting.
    pub update_wanted: bool,
    pub update_toast: crate::ui::update_toast::UpdateToast,
    /// Whether `hexu` installed this hexu-ui.
    pub managed_by_hexu: bool,
    /// Whether this build looks for new releases, and what came of it.
    pub updates_itself: bool,
    pub update_status: crate::releases::ReleaseStatus,
    pub check_updates_requested: bool,
    pub install_update_requested: bool,
    pub hexu_updates: crate::ui::settings::updates::HexuUpdatesState,
    pub restart_requested: bool,
    /// When this build was made.
    pub build_time: Option<String>,

    // Native Wayland drag-and-drop bridge and sidebar drop target state
    pub wayland_dnd_rx: Option<crossbeam_channel::Receiver<crate::wayland_dnd::WaylandDndEvent>>,
    pub wayland_dnd_hovering: bool,
    pub wayland_dnd_pos: Option<egui::Pos2>,
    pub(crate) desktop_drag_pos: crate::desktop_dnd::DragPosition,
    pub(crate) positioned_file_drops: Vec<crate::desktop_dnd::PositionedDrop>,
    /// Visible screen rect of the workspaces left sidebar when shown, for folder drag-and-drop.
    pub sidebar_drop_rect: Option<egui::Rect>,
    /// Embedded hexu Browser pane + MCP browser host state.
    pub browser: BrowserUiState,
    /// Last workspace id pushed to the WebSocket client for browser automation fallback.
    last_reported_browser_workspace: Option<String>,
    /// Last OS window title emitted via `ViewportCommand::Title`, for change-only updates.
    pub(crate) last_window_title: String,
    /// Reusable scratch buffer for formatting the window title without per-frame allocations.
    pub(crate) window_title_buf: String,
    /// Optimistically dismissed permission requests kept until confirmed or rolled back.
    pub(crate) pending_permission_responses: HashMap<(String, String), PendingPermissionResponse>,
    /// Optimistically archived workspaces kept until daemon confirmation or rollback.
    pub(crate) pending_workspace_archives: HashMap<String, WorkspaceArchiveSnapshot>,
    /// Pre-mutation workspace pin state `(was_pinned_id, prev_pinned_at)` for rollback on error.
    pub(crate) pending_workspace_pins: HashMap<String, (bool, Option<String>, usize)>,
    /// Last daemon-confirmed `DaemonConfig` for rollback on offline/disconnect/save failure.
    pub(crate) confirmed_daemon_config: Option<DaemonConfig>,
    /// Number of in-flight `SetDaemonConfig` saves awaiting daemon confirmation.
    pub(crate) pending_daemon_config_saves: u32,
    /// In-flight Daybreak toggles keyed by `agent_id` -> monotonic sequence number.
    pub(crate) daybreak_in_flight: HashMap<String, u64>,
    daybreak_seq: u64,
    /// In-flight immediate provider switches keyed by `agent_id`.
    pub(crate) in_flight_switches: HashMap<String, StagedProviderSwitch>,
    /// In-flight project removals preventing duplicate `project.remove.request`.
    pub(crate) pending_project_removals: HashSet<String>,
}

impl AppState {
    pub fn new(
        daemon_url: String,
        daemon_password: Option<String>,
        theme: ThemeKind,
        text_rendering: fastframe_text::TextRendering,
        client: Option<DaemonClientHandle>,
        mut config: AppConfig,
    ) -> Self {
        let [inbox_open, working_open, tools_open] = config.sidebar.initial_folds([false; 3]);
        let drawn = config.startup_theme(theme);
        config.theme = theme;
        config.daemon_url = daemon_url.clone();
        let show_hud = config.show_fps_hud;
        let mut dictation = crate::dictation::DictationController::with_mute_output(config.mute_output_while_dictating);
        dictation.tinyasr = config.tinyasr;
        dictation.set_input_device(config.dictation_input_device.clone());
        let max_fps = config.max_fps;
        let adaptive_prefetch_enabled = config.adaptive_prefetch;
        // Started in a project, the app offers it. A desktop entry starts it in the home folder.
        let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
        let is_project = |dir: &std::path::PathBuf| dir.parent().is_some() && Some(dir) != home.as_ref();
        let started_in = std::env::current_dir().ok().filter(is_project);
        let default_cwd = started_in.map_or_else(String::new, |dir| dir.to_string_lossy().into_owned());
        let active_host_id = crate::host_layout::host_key(&daemon_url);
        Self {
            client,
            setup: config.setup_pending.then(|| Box::new(crate::ui::setup::Wizard::new(&config))),
            settings_url_draft: String::new(),
            settings_password_draft: String::new(),
            connection: ConnectionState::Connecting(daemon_url.clone()),
            steer_queue: Default::default(),
            last_connected_hostname: None,
            reconnecting: false,
            directories: Default::default(),
            host_presence: HashMap::new(),
            daemon_url,
            daemon_password,
            rtt: None,
            subscriptions_asked: None,
            rtt_history: VecDeque::new(),
            daemon_status: None,
            remote_devices: Default::default(),
            pairing: Default::default(),
            lan: LanPairingState::default(),
            pending_relay_fallback: None,
            daemon_config: None,
            profile_revision: 0,
            mcp_settings: Default::default(),
            connectors_ui: Default::default(),
            daemon_drafts: Default::default(),
            voice_models: Default::default(),
            voice_drafts: Default::default(),
            changed_while_hidden: false,
            changes: crate::pane::Changes::default(),
            theme,
            palette: Palette::for_theme(drawn),
            mono_font: crate::mono_font::Switch::new(&config.mono_font, drawn.has_classic_font()),
            config,
            sidebar_tree: SidebarTree::default(),
            text_rendering,
            scrolling: crate::smooth_scroll::SmoothScrolling::default(),
            start_instant: Instant::now(),
            anim_clock: None,
            providers: Vec::new(),
            projects: HashMap::new(),
            project_by_root: HashMap::new(),
            project_icons: HashMap::new(),
            project_icons_version: 0,
            project_icon_colors: HashMap::new(),
            workspaces: Default::default(),
            workspace_own_updated_secs: HashMap::new(),
            workspace_index: Default::default(),
            empty_projects: Vec::new(),
            sorted_workspace_ids: Vec::new(),
            workspaces_version: 0,
            non_idle_workspace_count: 0,
            selected_workspace_id: None,
            active_agent_by_workspace: HashMap::new(),
            agents: Agents::default(),
            rename_drafts: HashMap::new(),
            budget_notices: Default::default(),
            sorted_agent_ids: Vec::new(),
            listed_agent_ids: Vec::new(),
            agents_version: 0,
            non_idle_agent_count: 0,
            non_idle_subagents: false,
            attention_rows: Vec::new(),
            running_agent_ids: Vec::new(),
            attention_agents_len: 0,
            attention_listed_len: 0,
            subagents: Subagents::default(),
            provider_subagents: ProviderSubagents::default(),
            provider_subagents_version: 0,
            provider_subagent_timelines: HashMap::new(),
            provider_subagent_listed: HashSet::new(),
            provider_subagent_rate_limit_checked: HashMap::new(),
            provider_subagent_rate_limited: HashSet::new(),
            viewing_provider_subagent: None,
            pinned_ids: HashSet::new(),
            pinned_workspace_order: Default::default(),
            project_order: Default::default(),
            sidebar_grouping: SidebarGrouping::ByProject,
            collapsed_groups: HashSet::new(),
            sidebar_filter: String::new(),
            filter_open_tabs: false,
            focus_set: None,
            visits: crate::navigate::Visits::default(),
            jump_hints: crate::navigate::JumpHints::default(),
            chord_state: crate::keybindings::ChordState::default(),
            keybinding_recorder: None,
            switcher: None,
            sweep_later: crate::navigate::SweepLater::default(),
            workspace_map: crate::ui::workspace_map::WorkspaceMap::default(),
            sweep: crate::ui::sweep::Sweep::default(),
            freeze: Default::default(),
            visual_ask: crate::ui::visual_ask::VisualAskState::default(),
            session_import: Default::default(),
            live_cli: Default::default(),
            inbox_open,
            working_open,
            tools_open,
            timelines: HashMap::new(),
            pending_turn_fork: None,
            pending_previous_turn: None,
            pending_timeline_jump: None,
            timelines_to_load: VecDeque::new(),
            timeline_cache: None,
            sidebar_prefetch: Default::default(),
            tab_prefetch: Default::default(),
            adaptive_prefetch: {
                let mut engine = crate::prefetch::AdaptivePrefetchEngine::load_or_default(
                    jiff::Timestamp::now().as_second().max(0) as u64,
                );
                engine.set_enabled(adaptive_prefetch_enabled);
                engine
            },
            selected_agent_id: None,
            open_tabs: Vec::new(),
            tab_order: BTreeMap::new(),
            closed_tabs: HashSet::new(),
            spydr_tabs: BTreeSet::new(),
            tab_groups: TabGroupsState::default(),
            split_layout: None,
            host_layouts: BTreeMap::new(),
            moving_to: None,
            broadcast: BroadcastState::default(),
            active_view: ActiveView::Conversation,
            composer_text: String::new(),
            pasted_images: Vec::new(),
            drafts: HashMap::new(),
            transcript_export: None,
            sent_history: HashMap::new(),
            history_cursor: None,
            history_saved_draft: String::new(),
            next_pasted_image_id: 1,
            focus_composer: false,
            cursor_to_end: false,
            microvm: Default::default(),
            composer_microvm: Default::default(),
            new_workspace: NewWorkspaceDraft {
                provider: "claude".into(),
                cwd: default_cwd,
                ..NewWorkspaceDraft::default()
            },
            new_workspace_images: Vec::new(),
            new_workspace_sent_prompt: None,
            starting_terminal: None,
            remote_images: HashMap::new(),
            next_upload_id: 1,
            active_uploads: HashMap::new(),
            clipboard_sync: crate::clipboard_sync::ClipboardSyncState::default(),
            clipboard_sync_worker: crate::clipboard_sync::ClipboardSyncWorker::new(),
            show_left_sidebar: true,
            left_sidebar_width: 280.0,
            sidebar_navigation_height: None,
            show_right_explorer: false,
            phone_mode: cfg!(target_os = "ios"),
            overview_floats: false,
            overview_over: false,
            right_explorer_width: 340.0,
            focus_mode: false,
            zen_panels: Default::default(),
            explorer: ExplorerState::default(),
            checkout_statuses: HashMap::new(),
            checkout_status_requested: HashSet::new(),
            board: Default::default(),
            work_cards: Default::default(),
            cua: Default::default(),
            manager: Default::default(),
            terminal_dock: TerminalDock::default(),
            split_terminal_docks: HashMap::new(),
            microvm_install: Default::default(),
            terminal_commands: HashMap::new(),
            port_forwards: crate::port_forward::PortForwardState::default(),
            pending_terminal_pane: None,
            next_terminal_generation: 0,
            terminal_tabs: TerminalTabs::default(),
            file_tabs: FileTabs::default(),
            quick_terminal: Default::default(),
            workspace_panels: BTreeMap::new(),
            local_diff: None,
            local_diff_pending_file: None,
            git_ignore: None,
            command_center: CommandCenterState::default(),
            add_project: AddProjectState::default(),
            creating: false,
            daemon_control: crate::ui::settings::daemon_control::DaemonControlState::default(),
            local_recovery: crate::local_recovery::LocalDaemonRecovery::default(),
            office: None,
            arena: crate::arena::Arena::for_host(&active_host_id),
            active_host_id,
            closed_workspace_tools: Vec::new(),
            hive_dir: None,
            empty_hive: Default::default(),
            workspace_hives: Default::default(),
            hive_agents_listed: false,
            bug_reports: crate::bug_reports::BugReports::default(),
            toast: None,
            frame_stats: FrameStats::new(show_hud),
            frame_pacer: crate::frame_pacer::SharedFramePacer::new(max_fps),
            render_cache: crate::render_cache::RetainedFrameCache::default(),
            panes: crate::pane::Panes::default(),
            frame_now_secs: jiff::Timestamp::now().as_second(),
            // The daemon remembers message IDs and refuses a used one, so they must not start over
            // with the app.
            client_msg_seq: jiff::Timestamp::now().as_microsecond().unsigned_abs(),
            unanswered: HashMap::new(),
            optimistic_goals: HashMap::new(),
            pending_goal_requests: HashMap::new(),
            pending_control_requests: HashMap::new(),
            next_control_seq: 0,
            provider_controls_cache: HashMap::new(),
            provider_controls_order: std::collections::VecDeque::new(),
            provider_controls_in_flight: HashSet::new(),
            provider_controls_hits: 0,
            fetched_agent_controls: HashMap::new(),
            find: crate::ui::find::Find::default(),
            queue: crate::queue::MessageQueue::default(),
            slash_commands: HashMap::new(),
            file_hits: crate::answers::FileHits::default(),
            question_queue: Default::default(),
            background_work: HashMap::new(),
            agent_isolation: HashMap::new(),
            agent_isolation_loading: HashSet::new(),
            stopping_work: HashSet::new(),
            activity_inspector: Default::default(),
            closing_tabs: HashMap::new(),
            cancelling_closed_tabs: HashSet::new(),
            alerted: HashMap::new(),
            presence: crate::answers::PresenceReport::default(),
            plugin_events: Vec::new(),
            toast_undo: None,
            detach_confirm_agent: None,
            goal_clear_confirm: None,
            drop_workspace_confirm: VecDeque::new(),
            pending_drop_workspace_creates: 0,
            loss_question: None,
            file_name_draft: None,
            pending_detaches: HashSet::new(),
            pending_archives: HashSet::new(),
            archive_confirmed: 0,
            archive_failed: 0,
            archive_error: None,
            archive_label: None,
            last_archived: None,
            open_when_back: None,
            staged_switches: HashMap::new(),
            plugins: Vec::new(),
            plugins_listed: false,
            plugins_revision: 0,
            gallery: Default::default(),
            plugin_catalog: Vec::new(),
            plugin_logs: HashMap::new(),
            plugin_storage: Default::default(),
            interrupted_restore: Default::default(),
            subscriptions: SubscriptionsStateView::default(),
            subscriptions_refreshing: false,
            subscriptions_revision: 0,
            account_dialog: None,
            account_changes: Default::default(),
            aliases: AliasesState::default(),
            cleanup: CleanupState::default(),
            cleanup_initial_scanned: false,
            schedules: SchedulesState::default(),
            aot_plugins: crate::plugin_aot::AotPluginHost::default(),
            selected_aot_screen: None,
            aot_viewport_width: 1000.0,
            aot_feed: AotFeed::default(),
            sortie_running: None,
            prefetched_files_request: None,
            sortie_confirmation: None,
            plugin_link: None,
            aot_calls: BTreeSet::new(),
            aot_answers: BTreeMap::new(),
            aot_subs: BTreeSet::new(),
            aot_subs_lost: BTreeSet::new(),
            applied_theme: None,
            next_look: None,
            plugin_rpc_cache: BTreeMap::new(),
            plugin_settings_cache: BTreeMap::new(),
            block_details: None,
            graph: crate::agent_graph::AgentGraph::default(),
            processes: ProcessMonitor::default(),
            folder_sizes: FolderSizes::default(),
            worktrees: crate::worktrees::Worktrees::default(),
            disk_tab: crate::ui::disk::DiskTab::default(),
            agent_data: AgentData::default(),
            benchmarks: crate::benchmarks::BenchmarksState::default(),
            statistics: crate::statistics::Statistics::default(),
            statistics_page: crate::ui::statistics::StatisticsPage::default(),
            units: Units::default(),
            scratch: Scratch::default(),
            fs_stats: FsMonitor::default(),
            remote_resources: RemoteResourcesState::default(),
            daemon_db_compact: DaemonDbCompactState::default(),
            process_page: ProcessPage::default(),
            skills: crate::skills::Library::default(),
            compacting: compaction::Compacting::default(),
            busy_agents: HashMap::new(),
            busy_workspaces: HashMap::new(),
            busy_total: 0.0,
            on_agents: OnAgents::OpenFirst,
            open_first_later: false,
            yolo_mode: false,
            yolo_until: None,
            yolo_confirm_open: false,
            yolo_plugin: None,
            approval_key: None,
            was_editing: false,
            yolo_approved: HashSet::new(),
            yolo_audit_log: VecDeque::new(),
            yolo_total_approved: 0,
            dictation,
            dictation_bias_context: None,
            pending_deep_link: None,
            space_dictation: None,
            space_hold: None,
            vibe: crate::ui::vibe::VibeState::new(),
            update_ready: false,
            update_version: None,
            update_skipped: None,
            update_wanted: false,
            update_toast: crate::ui::update_toast::UpdateToast::default(),
            managed_by_hexu: false,
            updates_itself: false,
            update_status: crate::releases::ReleaseStatus::Idle,
            check_updates_requested: false,
            install_update_requested: false,
            hexu_updates: crate::ui::settings::updates::HexuUpdatesState::default(),
            restart_requested: false,
            build_time: None,
            wayland_dnd_rx: None,
            wayland_dnd_hovering: false,
            wayland_dnd_pos: None,
            desktop_drag_pos: Default::default(),
            positioned_file_drops: Vec::new(),
            sidebar_drop_rect: None,
            browser: BrowserUiState::default(),
            last_reported_browser_workspace: None,
            last_window_title: crate::ui::APP_TITLE.to_owned(),
            window_title_buf: String::new(),
            sweep_version: 0,
            pending_permission_responses: HashMap::new(),
            pending_workspace_archives: HashMap::new(),
            pending_workspace_pins: HashMap::new(),
            confirmed_daemon_config: None,
            pending_daemon_config_saves: 0,
            daybreak_in_flight: HashMap::new(),
            daybreak_seq: 0,
            in_flight_switches: HashMap::new(),
            pending_project_removals: HashSet::new(),
        }
    }

    pub fn send_cmd(&self, cmd: UiCommand) {
        if let Some(ref c) = self.client {
            c.send(cmd);
        }
    }

    pub(crate) fn try_send_cmd(&self, cmd: UiCommand) -> bool {
        self.client.as_ref().is_some_and(|client| client.cmd_tx.send(cmd).is_ok())
    }

    /// Refreshes all daemon state, or reconnects if disconnected.
    pub fn refresh(&mut self) {
        self.composer_microvm.refresh();
        self.changes.pane(crate::pane::Pane::Composer);
        if matches!(self.connection, ConnectionState::Connected(_)) {
            self.send_cmd(UiCommand::RefreshAll);
            self.show_toast(Toast::working("Refreshing"));
        } else {
            let (url, password) = (self.daemon_url.clone(), self.daemon_password.clone());
            self.reconnecting = false;
            self.connection = ConnectionState::Connecting(url.clone());
            self.send_cmd(UiCommand::Reconnect { url, password });
        }
    }

    /// Drops what the current daemon reported, remembers `url` and connects to it. The tabs, groups
    /// and splits of each daemon are kept for when it is shown again.
    pub fn connect_to(&mut self, url: String, password: Option<String>) {
        self.pending_relay_fallback = None;
        self.connect_to_inner(url, password);
    }

    /// Triggers an immediate reconnect attempt to the current daemon URL, waking retry backoff.
    pub fn reconnect_now(&mut self) {
        let url = self.daemon_url.clone();
        let password = self.daemon_password.clone();
        self.send_cmd(UiCommand::Reconnect { url, password });
    }

    /// Starts the local managed daemon in the background in response to a user click.
    pub fn request_local_daemon_start(&mut self, ctx: &egui::Context) {
        self.daemon_control.clear_manually_stopped();
        self.local_recovery.request_manual_start(ctx);
        self.changes.everything();
    }

    /// Advances automatic local daemon recovery strictly off the UI thread.
    pub fn poll_local_recovery(&mut self, ctx: &egui::Context) {
        let (is_disconnected, reason) = match &self.connection {
            ConnectionState::Disconnected(reason) => (true, reason.as_str()),
            _ => (false, ""),
        };
        let url = self.daemon_url.clone();
        let manually_stopped = self.daemon_control.is_manually_stopped();
        let lifecycle_busy = self.daemon_control.is_busy();
        let was_starting = self.local_recovery.is_starting();
        let event = self.local_recovery.poll(
            ctx,
            &url,
            is_disconnected,
            reason,
            manually_stopped,
            lifecycle_busy,
        );
        if was_starting != self.local_recovery.is_starting() {
            self.changes.everything();
        }
        match event {
            Some(crate::local_recovery::RecoveryEvent::Started) => {
                self.reconnect_now();
                self.changes.everything();
            }
            Some(crate::local_recovery::RecoveryEvent::Failed(detail)) => {
                self.show_toast(Toast::failed("Could not start local server").detail(detail));
                self.changes.everything();
            }
            None => {}
        }
    }

    /// Connects to a saved host, falling back to its configured relay URL if direct LAN is unreachable.
    pub fn connect_to_saved_host(&mut self, host: &crate::config::SavedHost) {
        // A page that an earlier switch was for is not on this host.
        self.pending_deep_link = None;
        self.pending_relay_fallback = host
            .relay_url
            .clone()
            .filter(|relay| !relay.is_empty() && relay != &host.ws_url)
            .map(|relay| (relay, host.password.clone()));
        let password = self.directories.signed_in.get(&host.ws_url).or(host.password.as_ref());
        self.connect_to_inner(host.ws_url.clone(), password.cloned());
    }

    fn find_saved_host(&self, query: &str) -> Option<crate::config::SavedHost> {
        self.config
            .hosts
            .iter()
            .find(|h| {
                h.id == query
                    || h.server_id.as_deref() == Some(query)
                    || h.label.eq_ignore_ascii_case(query)
                    || h.is_at(query)
            })
            .cloned()
    }

    fn is_connected_to_host(&self, host: &crate::config::SavedHost) -> bool {
        if host.is_at(&self.daemon_url) {
            return true;
        }
        if let ConnectionState::Connected(info) = &self.connection
            && host.server_id.as_deref() == Some(info.server_id.as_str())
        {
            return true;
        }
        false
    }

    /// Routes a validated `paseo://` deep link safely without executing external commands.
    pub fn handle_deep_link(&mut self, link: crate::deep_link::DeepLink, ctx: &egui::Context) {
        use crate::deep_link::DeepLink;

        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        self.command_center.open = false;

        match link {
            DeepLink::Focus => {}
            DeepLink::Pair { link } => {
                self.pending_deep_link = None;
                self.settings_url_draft = link;
                self.settings_password_draft.clear();
                self.lan.repair_host = None;
                crate::ui::settings::open_add_host(ctx);
                self.open_view(ActiveView::Settings);
                self.show_toast(Toast::note("Pairing link loaded").detail("Check it, then click “Connect”"));
            }
            DeepLink::Host { host } => {
                self.pending_deep_link = None;
                if let Some(saved) = self.find_saved_host(&host) {
                    let label = saved.label.clone();
                    if !self.is_connected_to_host(&saved) {
                        self.connect_to_saved_host(&saved);
                    }
                    self.show_toast(Toast::working(format!("Switching to {label}")));
                } else {
                    crate::ui::settings::open_connection_section();
                    self.open_view(ActiveView::Settings);
                    self.show_toast(Toast::warning(format!("No host “{host}” is saved")));
                }
            }
            DeepLink::Agent { host, agent_id } => {
                if let Some(host_query) = host {
                    match self.find_saved_host(&host_query) {
                        Some(saved) if !self.is_connected_to_host(&saved) => {
                            let label = saved.label.clone();
                            self.connect_to_saved_host(&saved);
                            self.pending_deep_link = Some(DeepLink::Agent {
                                host: None,
                                agent_id,
                            });
                            self.show_toast(Toast::working(format!("Switching to {label}")));
                            return;
                        }
                        Some(_) => {}
                        None => {
                            crate::ui::settings::open_connection_section();
                            self.open_view(ActiveView::Settings);
                            self.show_toast(Toast::warning(format!("No host “{host_query}” is saved")));
                            return;
                        }
                    }
                }
                if self.agents.contains_key(&agent_id) {
                    self.pending_deep_link = None;
                    self.select_agent(agent_id);
                } else if !matches!(self.connection, ConnectionState::Connected(_))
                    || self.agents.is_empty()
                {
                    self.pending_deep_link = Some(DeepLink::Agent {
                        host: None,
                        agent_id,
                    });
                } else {
                    self.pending_deep_link = None;
                    self.show_toast(Toast::warning("The agent of this link is not on this host"));
                }
            }
            DeepLink::Workspace { host, workspace_id } => {
                if let Some(host_query) = host {
                    match self.find_saved_host(&host_query) {
                        Some(saved) if !self.is_connected_to_host(&saved) => {
                            let label = saved.label.clone();
                            self.connect_to_saved_host(&saved);
                            self.pending_deep_link = Some(DeepLink::Workspace {
                                host: None,
                                workspace_id,
                            });
                            self.show_toast(Toast::working(format!("Switching to {label}")));
                            return;
                        }
                        Some(_) => {}
                        None => {
                            crate::ui::settings::open_connection_section();
                            self.open_view(ActiveView::Settings);
                            self.show_toast(Toast::warning(format!("No host “{host_query}” is saved")));
                            return;
                        }
                    }
                }
                if self.workspaces.contains_key(&workspace_id) {
                    self.pending_deep_link = None;
                    self.select_workspace(workspace_id);
                } else if !matches!(self.connection, ConnectionState::Connected(_))
                    || self.workspaces.is_empty()
                {
                    self.pending_deep_link = Some(DeepLink::Workspace {
                        host: None,
                        workspace_id,
                    });
                } else {
                    self.pending_deep_link = None;
                    self.show_toast(Toast::warning("The workspace of this link is not on this host"));
                }
            }
            DeepLink::BugReport { case_id } => {
                self.pending_deep_link = None;
                self.open_view(ActiveView::BugReports);
                self.bug_reports.open_case = Some(case_id);
            }
            DeepLink::ManagerNotice { agent_id } => {
                self.open_alert(crate::alerts::AlertTarget::ManagerNotice(agent_id), None, ctx);
            }
            DeepLink::Terminal { terminal_id } => {
                self.pending_deep_link = None;
                self.open_alert(crate::alerts::AlertTarget::Terminal(terminal_id), None, ctx);
            }
            DeepLink::Settings { section } => {
                self.pending_deep_link = None;
                if let Some(name) = section {
                    let prev_level = self.config.settings_level;
                    let _ = crate::ui::settings::open_section_by_name(
                        &name,
                        &mut self.config.settings_level,
                    );
                    if self.config.settings_level != prev_level {
                        self.config.save();
                    }
                }
                self.open_view(ActiveView::Settings);
            }
            DeepLink::PluginInstall { id, registry } => {
                self.pending_deep_link = None;
                let prev_level = self.config.settings_level;
                let _ = crate::ui::settings::open_section_by_name("plugins", &mut self.config.settings_level);
                if self.config.settings_level != prev_level {
                    self.config.save();
                }
                self.open_view(ActiveView::Settings);
                // Swapping the plugin under an open question could catch a click meant for the first.
                if self.plugin_link.is_some() {
                    self.show_toast(Toast::warning("Answer the open install request first"));
                } else {
                    self.plugin_link = Some(crate::plugin_link::PluginLink::new(id, registry, ctx));
                }
            }
        }
    }

    fn resolve_pending_deep_link(&mut self, agents_listed: bool, workspaces_listed: bool) {
        use crate::deep_link::DeepLink;

        match self.pending_deep_link.clone() {
            Some(DeepLink::Agent { agent_id, .. }) => {
                if self.agents.contains_key(&agent_id) {
                    self.pending_deep_link = None;
                    self.command_center.open = false;
                    self.finish_host_switch();
                    self.select_agent(agent_id);
                } else if agents_listed {
                    self.pending_deep_link = None;
                    self.show_toast(Toast::warning("The agent of this link is not on this host"));
                }
            }
            Some(DeepLink::Workspace { workspace_id, .. }) => {
                if self.workspaces.contains_key(&workspace_id) {
                    self.pending_deep_link = None;
                    self.command_center.open = false;
                    self.finish_host_switch();
                    self.select_workspace(workspace_id);
                } else if workspaces_listed {
                    self.pending_deep_link = None;
                    self.show_toast(Toast::warning("The workspace of this link is not on this host"));
                }
            }
            _ => {}
        }
    }

    /// Takes away the toast of a switch once the page that it was for opens.
    fn finish_host_switch(&mut self) {
        self.toast.take_if(|toast| toast.kind == crate::toast::Kind::Working && toast.title.starts_with("Switching to "));
    }

    fn connect_to_inner(&mut self, url: String, password: Option<String>) {
        let url = self.config.with_relay_key(url);
        let unanswered = std::mem::take(&mut self.unanswered);
        if url == self.daemon_url {
            let switching = std::mem::take(&mut self.in_flight_switches);
            self.reconnect_with_layout(url, password);
            self.unanswered = unanswered;
            self.in_flight_switches = switching;
        } else {
            let mut messages: Vec<_> = unanswered.into_iter().collect();
            messages.sort_unstable_by_key(|(id, _)| {
                std::cmp::Reverse(
                    id.rsplit('-')
                        .next()
                        .and_then(|seq| seq.parse::<u64>().ok()),
                )
            });
            for (_, entry) in messages {
                self.restore_draft(&entry.agent_id, entry.draft);
            }
            self.reconnect_with_layout(url, password);
        }
    }

    fn reconnect_with_layout(&mut self, url: String, password: Option<String>) {
        if url != self.daemon_url {
            if matches!(self.connection, ConnectionState::Connected(_))
                && let Some(host) = self.config.hosts.iter().find(|h| directories::current(h, &self.daemon_url))
            {
                self.directories.visited.insert(host.id.clone());
            }
            self.directories.prompt = None;
            self.directories.password.clear();
        }
        if url != self.daemon_url {
            self.keep_directory();
        }
        self.keep_layout();
        let shown = self.selected_agent_id.clone();
        self.swap_draft(shown.as_deref(), None);
        self.clear_host_state();
        self.reconnecting = false;
        self.host_presence.clear();
        self.lan.peers.clear();
        self.lan.incoming.clear();
        self.lan.starting_discovery_id = None;
        self.lan.active_outbound = None;
        self.lan.submitting_pin = false;
        self.lan.self_fingerprint = None;
        self.closed_workspace_tools.clear();
        self.daemon_url.clone_from(&url);
        self.restore_layout();
        let shown = self.selected_agent_id.clone();
        self.swap_draft(None, shown.as_deref());
        self.moving_to = self.client.is_some().then(|| url.clone());
        self.daemon_password.clone_from(&password);
        self.settings_url_draft.clear();
        self.settings_password_draft.clear();
        self.lan.repair_host = None;
        if crate::client::check_address(&url) == Ok(crate::client::Address::Plain) {
            self.config.daemon_url.clone_from(&url);
            self.config.save();
        }
        self.connection = ConnectionState::Connecting(url.clone());
        self.send_cmd(UiCommand::Reconnect { url, password });
    }

    pub fn show_toast(&mut self, toast: impl Into<Toast>) {
        self.toast = Some(toast.into().replacing(self.toast.take()));
        self.toast_undo = None;
        self.sweep.bulk.offer.clear();
    }

    /// The whole message on screen.
    #[cfg(test)]
    pub fn toast_text(&self) -> Option<String> {
        self.toast.as_ref().map(Toast::text)
    }

    /// The clock of spinners and shimmers in seconds, which stands still within a frame. All that look
    /// the same can then share one picture.
    pub fn anim_time(&self) -> f64 {
        self.anim_clock.map_or_else(|| self.start_instant.elapsed().as_secs_f64(), |(now, _)| now)
    }

    /// Sets [`Self::anim_time`] for a frame at `frame_time` seconds. It stays equally far ahead of the
    /// time of the frames, by which kept parts go on with it.
    pub fn tick_animations(&mut self, frame_time: f64) {
        const OFF: f64 = 0.25;
        let since_start = self.start_instant.elapsed().as_secs_f64();
        let ahead = self
            .anim_clock
            .map(|(_, ahead)| ahead)
            .filter(|ahead| (frame_time + ahead - since_start).abs() < OFF)
            .unwrap_or(since_start - frame_time);
        self.anim_clock = Some((frame_time + ahead, ahead));
    }

    /// Refreshes cached model benchmarks weekly in the background without needing Statistics open.
    pub fn poll_benchmarks(&mut self, ctx: &egui::Context) {
        if self.benchmarks.update(ctx) {
            self.changes.everything();
        }
    }

    /// Counts what agents have used since the last look, and stops when the page is switched off.
    /// `is_visible` is whether the window is.
    pub fn poll_statistics(&mut self, ctx: &egui::Context, is_visible: bool) {
        if !self.config.builtin_plugin_uis.use_statistics() {
            return self.statistics.stop();
        }
        let shown = is_visible && self.active_view == ActiveView::Statistics;
        let mut statistics = std::mem::take(&mut self.statistics);
        statistics.update(self, ctx, shown);
        self.statistics = statistics;
    }

    pub(crate) fn has_spydr_tab(&self) -> bool {
        self.config.builtin_plugin_uis.use_spydr()
            && self.spydr_tabs.contains(self.selected_workspace_id.as_deref().unwrap_or_default())
    }

    pub(crate) fn active_workspace_tool(&self) -> Option<ActiveView> {
        match self.active_view {
            ActiveView::Spydr | ActiveView::Arena => Some(self.active_view),
            ActiveView::Conversation => match self.split_layout.as_ref()?.active_content()? {
                crate::tabs_layout::PaneContent::Hive { .. } => Some(ActiveView::Spydr),
                crate::tabs_layout::PaneContent::Arena { .. } => Some(ActiveView::Arena),
                _ => None,
            },
            _ => None,
        }
    }

    pub(crate) fn close_spydr_tab(&mut self) {
        self.spydr_tabs.remove(self.selected_workspace_id.as_deref().unwrap_or_default());
        self.close_workspace_tool(ActiveView::Spydr);
    }

    pub(crate) fn close_arena_tab(&mut self) {
        self.arena.hide_tab(self.selected_workspace_id.as_deref());
        self.close_workspace_tool(ActiveView::Arena);
    }

    fn close_workspace_tool(&mut self, view: ActiveView) {
        let workspace_id = self.selected_workspace_id.clone();
        let target = if view == ActiveView::Spydr {
            crate::tabs_layout::PaneContent::Hive { workspace_id }
        } else {
            crate::tabs_layout::PaneContent::Arena { workspace_id }
        };
        self.closed_workspace_tools.retain(|tab| !tab.same_target(&target));
        if self.closed_workspace_tools.len() == 32 {
            self.closed_workspace_tools.remove(0);
        }
        if let Some(pane) = self.split_layout.as_ref().and_then(|layout| layout.pane_for_content(&target)) {
            self.close_split_pane(pane);
        }
        self.closed_workspace_tools.push(target);
        if self.active_view == view {
            self.open_view(ActiveView::Conversation);
        }
        self.changes.everything();
    }

    pub(crate) fn reopen_workspace_tool(&mut self) -> bool {
        let Some(tab) = self.closed_workspace_tools.pop() else { return false };
        self.open_single_content(tab);
        true
    }

    pub(crate) fn open_workspace_tool(&mut self, view: ActiveView, workspace_id: Option<String>) {
        if workspace_id != self.selected_workspace_id {
            if let Some(id) = workspace_id {
                self.select_workspace(id);
            } else {
                self.selected_workspace_id = None;
            }
        }
        let split = self.is_split_visible();
        self.open_view(view);
        if split && self.active_view == view
            && let Some(target) = self.current_view_content()
            && let Some(layout) = &self.split_layout
        {
            if let Some(pane) = layout.pane_for_content(&target) {
                self.active_view = ActiveView::Conversation;
                self.focus_split_pane(pane);
            } else {
                self.set_split_pane_content(layout.active_pane, target);
            }
        }
    }

    pub(crate) fn workspace_tool_title(&self, title: &str, workspace: Option<&str>) -> String {
        let workspace_name = workspace.map(|id| self.workspaces.get(id).map_or(id, |ws| ws.name.as_str()));
        format!("{title} · {}", workspace_name.unwrap_or("Host"))
    }

    /// Opens a screen and requests its data.
    pub fn open_view(&mut self, view: ActiveView) {
        if view != ActiveView::Office {
            self.office = None;
        } else if cfg!(target_os = "ios") {
            self.show_left_sidebar = false;
        }
        if view == ActiveView::ImportSessions && self.active_view != view && !self.live_cli.busy {
            self.live_cli.reset();
        }
        self.active_view = view;
        self.enforce_active_view_enabled();
        self.changes.pane(crate::pane::Pane::Sidebar);
        if !self.plugin_view_ready() {
            return;
        }
        let (plugin_id, method, input) = match self.active_view {
            ActiveView::Spydr => {
                self.spydr_tabs.insert(self.selected_workspace_id.clone().unwrap_or_default());
                self.hive_mut();
                return;
            }
            ActiveView::Arena => {
                self.arena.open_in_workspace(self.selected_workspace_id.as_deref());
                return;
            }
            ActiveView::Schedules => return self.refresh_schedules_if_due(),
            ActiveView::ImportSessions => return self.session_import.refresh(),
            ActiveView::Subscriptions => (
                self.resolve_plugin_id("subscriptions"),
                "subscriptions.state",
                serde_json::json!({ "refreshUsage": false }),
            ),
            ActiveView::Aliases => (
                self.resolve_plugin_id("alias"),
                "settings.aliases.read",
                serde_json::json!({}),
            ),
            ActiveView::Cleanup => return self.trigger_cleanup_scan(),
            ActiveView::Yolo => return self.ask_yolo_plugin("yolo.status"),
            _ => return,
        };
        self.send_cmd(UiCommand::PluginRpc {
            plugin_id: plugin_id.into(),
            method: method.into(),
            input,
        });
    }

    /// Fetches archived agent metadata once per connection without triggering graph history reads.
    pub fn ensure_archived_agents_listed(&mut self, ctx: &egui::Context) -> bool {
        let ConnectionState::Connected(info) = &self.connection else {
            return false;
        };
        let before = self.graph.revision();
        if !self.graph.recall(&info.server_id, ctx) {
            return false;
        }
        self.graph.sync_archived(&self.agents);
        if self.graph.revision() != before {
            self.changes.pane(crate::pane::Pane::Sidebar);
        }
        if self.graph.wants_archive() {
            self.send_cmd(UiCommand::ListArchivedAgents { since: self.graph.archive_since() });
        }
        true
    }

    /// Asks for what the agent graph does not know yet. Only while it is on screen.
    pub fn read_for_graph(&mut self, ctx: &egui::Context) {
        let ConnectionState::Connected(info) = &self.connection else {
            return;
        };
        if !self.graph.recall(&info.server_id, ctx) {
            return;
        }
        if self.graph.wants_archive() {
            self.send_cmd(UiCommand::ListArchivedAgents { since: self.graph.archive_since() });
        }
        for (agent_id, after) in self.graph.next_reads(&self.agents, Instant::now()) {
            self.send_cmd(UiCommand::ReadHistory { agent_id, after });
        }
    }

    pub fn is_remote_host(&self) -> bool {
        !self.daemon_url.trim().is_empty() && !crate::local_diff::is_local_daemon(&self.daemon_url)
    }

    /// Updates the daemon's `"clipboard.sync.update"` subscription to match user opt-in and pause.
    pub fn sync_clipboard_subscription(&mut self) {
        let active = self.config.clipboard_sync.enabled && !self.clipboard_sync.paused;
        self.send_cmd(UiCommand::SetClipboardSync(active));
        self.changes.pane(crate::pane::Pane::Sidebar);
    }

    /// Toggles temporary clipboard sync pause without changing the saved Settings opt-in.
    pub fn toggle_clipboard_sync_paused(&mut self) {
        if !self.config.clipboard_sync.enabled {
            return;
        }
        self.clipboard_sync.paused = !self.clipboard_sync.paused;
        self.sync_clipboard_subscription();
        self.show_toast(Toast::done(if self.clipboard_sync.paused {
            "Clipboard sync paused"
        } else {
            "Clipboard sync resumed"
        }));
    }

    /// Evaluates locally copied UTF-8 text and publishes it if opt-in clipboard sync is active.
    pub fn on_local_clipboard_copy(&mut self, text: &str) {
        match self.clipboard_sync.prepare_outbound(
            text,
            &self.config.clipboard_sync,
            self.features().clipboard_sync,
        ) {
            crate::clipboard_sync::OutboundDecision::Publish(payload) => {
                self.send_cmd(UiCommand::ClipboardSyncPublish {
                    origin_id: payload.origin_id,
                    origin_label: Some(payload.origin_label),
                    content_hash: payload.content_hash,
                    text: payload.text,
                    sent_at_ms: payload.sent_at_ms,
                });
                self.changes.pane(crate::pane::Pane::Sidebar);
            }
            crate::clipboard_sync::OutboundDecision::SkipOversized { .. }
            | crate::clipboard_sync::OutboundDecision::SkipSensitive { .. } => {
                self.changes.pane(crate::pane::Pane::Sidebar);
            }
            _ => {}
        }
    }

    /// Requests a one-shot background read of the OS clipboard (no polling, off the UI thread).
    pub fn request_local_clipboard_sync_read(&self, ctx: &egui::Context) {
        if self
            .clipboard_sync
            .is_active(&self.config.clipboard_sync, self.features().clipboard_sync)
        {
            self.clipboard_sync_worker.request_read(Some(ctx.clone()));
        }
    }

    /// Drains local copy events and triggers a one-shot OS clipboard read when the window gains focus.
    pub fn poll_clipboard_sync_frame(&mut self, ctx: &egui::Context, focused: bool) {
        for text in crate::clipboard::take_local_copied_texts() {
            self.on_local_clipboard_copy(&text);
        }
        for text in self.clipboard_sync_worker.drain_reads() {
            self.on_local_clipboard_copy(&text);
        }
        if focused && !self.clipboard_sync.was_focused {
            self.request_local_clipboard_sync_read(ctx);
        }
        self.clipboard_sync.was_focused = focused;
    }

    pub fn submit_daemon_config_patch(&mut self, patch: serde_json::Value) {
        if patch.get("agentProfiles").is_some() {
            if !self.supports_profiles() || self.daemon_config.is_none() {
                self.show_toast(Toast::warning("This daemon has no agent profiles"));
                return;
            }
            if self.daemon_drafts.profiles.saving {
                return;
            }
            self.daemon_drafts.profiles.saving = true;
        }
        self.pending_daemon_config_saves = self.pending_daemon_config_saves.saturating_add(1);
        self.send_cmd(UiCommand::SetDaemonConfig(patch));
    }

    /// Syncs any locally staged connectors to the connected daemon via standard `mcpServers` MCP patch.
    pub(crate) fn sync_staged_connectors(&mut self) {
        if !matches!(self.connection, ConnectionState::Connected(_)) {
            return;
        }
        if let Some(patch) = self
            .config
            .connectors
            .take_staged_sync_patch(&mut self.connectors_ui.volatile_tokens)
        {
            self.config.save();
            self.submit_daemon_config_patch(patch);
        }
    }

    pub fn clear_host_state(&mut self) {
        self.pairing.disconnected();
        self.remote_devices.reset();
        self.daemon_status = None;
        self.arena.disconnected();
        self.disconnect_hives();
        self.spydr_tabs.clear();
        self.bug_reports.disconnected();
        self.abort_dictation_on_connection_change(None, None);
        self.unanswered.clear();
        self.optimistic_goals.clear();
        self.pending_goal_requests.clear();
        self.goal_clear_confirm = None;
        self.drop_workspace_confirm.clear();
        self.file_name_draft = None;
        self.pending_drop_workspace_creates = 0;
        self.pending_control_requests.clear();
        self.provider_controls_cache.clear();
        self.provider_controls_order.clear();
        self.provider_controls_in_flight.clear();
        self.fetched_agent_controls.clear();
        self.pending_archives.clear();
        self.pending_detaches.clear();
        self.pending_permission_responses.clear();
        self.pending_workspace_archives.clear();
        self.sweep = Default::default();
        self.pending_workspace_pins.clear();
        self.pending_project_removals.clear();
        self.daybreak_in_flight.clear();
        self.in_flight_switches.clear();
        self.pinned_ids.clear();
        self.pinned_workspace_order.clear();
        self.project_order = Default::default();
        self.toast_undo = None;
        self.queue = Default::default();
        self.stopping_work.clear();
        self.background_work.clear();
        self.activity_inspector.clear();
        self.confirmed_daemon_config = None;
        self.pending_daemon_config_saves = 0;
        self.daemon_db_compact.in_flight = false;
        self.daemon_db_compact.mode = None;
        self.daemon_db_compact.seq = self.daemon_db_compact.seq.wrapping_add(1);
        self.account_changes.switching_agents.clear();
        self.account_changes.in_flight_mutations = 0;
        self.rtt = None;
        self.rtt_history.clear();
        self.agent_data.reset_host();
        self.graph.reset_host();
        self.budget_notices = Default::default();
        self.workspaces.clear();
        self.checkout_statuses.clear();
        self.checkout_status_requested.clear();
        self.empty_projects.clear();
        self.add_project = AddProjectState::default();
        self.creating = false;
        self.new_workspace_sent_prompt = None;
        self.starting_terminal = None;
        self.remote_images.clear();
        self.active_uploads.clear();
        self.new_workspace.workspace_id = None;
        self.new_workspace.set_project(None, String::new());
        self.sorted_workspace_ids.clear();
        self.workspace_own_updated_secs.clear();
        self.workspace_index.clear();
        self.non_idle_workspace_count = 0;
        self.workspaces_version = self.workspaces_version.wrapping_add(1);
        self.selected_workspace_id = None;
        self.active_agent_by_workspace.clear();
        self.busy_workspaces.clear();
        self.agents.clear();
        self.rename_drafts.clear();
        self.sorted_agent_ids.clear();
        self.listed_agent_ids.clear();
        self.attention_rows.clear();
        self.running_agent_ids.clear();
        self.attention_agents_len = 0;
        self.attention_listed_len = 0;
        self.non_idle_agent_count = 0;
        self.agents_version = self.agents_version.wrapping_add(1);
        self.subagents = Subagents::default();
        self.open_tabs.clear();
        self.file_tabs = FileTabs::default();
        self.tab_order.clear();
        self.closed_tabs.clear();
        self.closing_tabs.clear();
        self.cancelling_closed_tabs.clear();
        self.tab_groups = TabGroupsState::default();
        self.split_layout = None;
        self.terminal_dock = TerminalDock::default();
        self.split_terminal_docks.clear();
        self.quick_terminal.dock = TerminalDock::default();
        self.pending_terminal_pane = None;
        self.browser.pane_url_drafts.clear();
        self.browser.pending_split_pane = None;
        self.broadcast.clear();
        self.last_connected_hostname = None;
        self.selected_agent_id = None;
        self.transcript_export = None;
        self.sent_history.clear();
        self.history_cursor = None;
        self.history_saved_draft.clear();
        self.timelines.clear();
        self.timelines_to_load.clear();
        self.provider_subagents.clear();
        self.provider_subagent_timelines.clear();
        self.provider_subagent_listed.clear();
        self.provider_subagent_rate_limit_checked.clear();
        self.provider_subagent_rate_limited.clear();
        self.viewing_provider_subagent = None;
        self.sync_timeline_cache_daemon(None);
        self.reset_sidebar_prefetch();
        self.tab_prefetch = Default::default();
        self.adaptive_prefetch.cancel_inflight_on_context_change();
        self.projects.clear();
        self.project_by_root.clear();
        self.project_icons.clear();
        self.project_icons_version = self.project_icons_version.wrapping_add(1);
        self.project_icon_colors.clear();
        self.graph.invalidate_projects();
        self.manager.reset_bundle();
        self.plugins.clear();
        self.plugins_revision = self.plugins_revision.wrapping_add(1);
        self.plugins_listed = false;
        self.gallery = Default::default();
        self.plugin_catalog.clear();
        self.board = Default::default();
        self.work_cards = Default::default();
        self.cua = Default::default();
        self.plugin_logs.clear();
        self.plugin_storage = Default::default();
        self.interrupted_restore.reset();
        self.daemon_config = None;
        self.profile_revision += 1;
        self.new_workspace.clear_profile();
        self.daemon_drafts = Default::default();
        self.voice_models = Default::default();
        self.voice_drafts = Default::default();
        self.staged_switches.clear();
        self.yolo_mode = false;
        self.yolo_until = None;
        self.yolo_confirm_open = false;
        self.yolo_plugin = None;
        self.yolo_approved.clear();
        self.yolo_audit_log.clear();
        self.yolo_total_approved = 0;
        self.account_changes = Default::default();
        self.account_dialog = None;
        self.subscriptions = SubscriptionsStateView::default();
        self.subscriptions_refreshing = false;
        self.subscriptions_revision = self.subscriptions_revision.wrapping_add(1);
        self.aliases = AliasesState::default();
        self.cleanup = CleanupState::default();
        self.cleanup_initial_scanned = false;
        self.schedules = SchedulesState::default();
        self.session_import.reset();
        self.live_cli.reset();
        self.on_agents = OnAgents::OpenFirst;
        self.open_first_later = false;
        self.workspace_panels.clear();
        self.explorer = ExplorerState {
            active_tab: self.explorer.active_tab,
            ..ExplorerState::default()
        };
        self.sidebar_tree.mark_dirty();
    }

    /// What the connected daemon can do.
    pub fn features(&self) -> crate::protocol::ServerFeatures {
        match &self.connection {
            ConnectionState::Connected(info) => info.features,
            _ => crate::protocol::ServerFeatures::default(),
        }
    }

    pub fn supports_provider_switching(&self) -> bool {
        self.features().provider_switching
    }

    pub fn supports_imperative_provider_switch(&self) -> bool {
        self.features().imperative_provider_switch
    }

    pub fn supports_agent_message_queue(&self) -> bool {
        self.features().agent_message_queue
    }

    /// Classifies the active daemon connection into a transport tier for prefetch budgeting.
    pub(crate) fn current_transport_tier(&self) -> crate::prefetch::TransportTier {
        use crate::prefetch::TransportTier;
        let url = self.daemon_url.trim();
        if url.starts_with("tp3+shm://") {
            return TransportTier::LocalShm;
        }
        if url.starts_with("tp3+unix://") {
            return TransportTier::LocalUnix;
        }
        if crate::connection::Connection::parse(url)
            .is_ok_and(|conn| conn.relay.is_some())
        {
            return TransportTier::RelayWs;
        }
        if crate::local_diff::is_local_daemon(url) {
            return TransportTier::LocalUnix;
        }
        TransportTier::LanWs
    }

    /// Captures the current PII-free interaction context for probabilistic prefetching.
    pub(crate) fn prefetch_context(&self) -> crate::prefetch::PrefetchContext {
        use crate::prefetch::{
            AgentLifecycle, HoverIntent, IdleBucket, PrefetchContext, ViewBucket,
        };
        let view = match self.active_workspace_tool().unwrap_or(self.active_view) {
            ActiveView::Conversation => ViewBucket::Conversation,
            ActiveView::Terminal => ViewBucket::Terminal,
            ActiveView::Tasks | ActiveView::Spydr => ViewBucket::TasksBoard,
            ActiveView::Processes => ViewBucket::Resources,
            ActiveView::Settings => ViewBucket::Settings,
            ActiveView::NewWorkspace
            | ActiveView::Schedules
            | ActiveView::Skills
            | ActiveView::Subscriptions
            | ActiveView::Aliases
            | ActiveView::Cleanup
            | ActiveView::Yolo
            | ActiveView::AotPlugin
            | ActiveView::Office
            | ActiveView::AgentGraph
            | ActiveView::Arena
            | ActiveView::Browser
            | ActiveView::FilePreview
            | ActiveView::Cua
            | ActiveView::Statistics
            | ActiveView::Map
            | ActiveView::Sweep
            | ActiveView::ImportSessions
            | ActiveView::BugReports
            | ActiveView::VisualAsk
            | ActiveView::FilePreview => ViewBucket::Tools,
        };
        let lifecycle = self
            .selected_agent_id
            .as_deref()
            .and_then(|id| self.agents.get(id))
            .map_or(AgentLifecycle::None, |entry| {
                if !self.pending_permissions_for_selected().is_empty() {
                    AgentLifecycle::NeedsInput
                } else {
                    match entry.snapshot.agent_status() {
                        AgentStatus::NeedsInput => AgentLifecycle::NeedsInput,
                        AgentStatus::Running => AgentLifecycle::Running,
                        AgentStatus::Failed | AgentStatus::RateLimited => AgentLifecycle::Errored,
                        AgentStatus::Unread => AgentLifecycle::JustFinished,
                        AgentStatus::Idle => AgentLifecycle::Idle,
                    }
                }
            });
        let has_unread = self.agents.values().any(|entry| {
            Some(entry.snapshot.id.as_str()) != self.selected_agent_id.as_deref()
                && entry.snapshot.requires_attention.unwrap_or(false)
        });
        let has_dirty_diff = self
            .selected_directory()
            .and_then(|dir| self.checkout_statuses.get(dir))
            .is_some_and(|st| st.is_dirty.unwrap_or(false))
            || !self.explorer.diff_files.is_empty();
        PrefetchContext {
            view,
            lifecycle,
            has_unread,
            has_dirty_diff,
            explorer_open: self.show_right_explorer && !self.focus_mode,
            hover_intent: HoverIntent::None,
            transport: self.current_transport_tier(),
            idle: IdleBucket::Active,
        }
    }

    pub(crate) fn prefetch_now_ms(&self) -> u64 {
        self.start_instant.elapsed().as_millis().min(u64::MAX as u128) as u64
    }

    /// Records a real user interaction for online prefetch learning and outcome attribution.
    pub(crate) fn observe_prefetch_action(
        &mut self,
        action: crate::prefetch::ActionId,
        target_key: Option<&str>,
    ) {
        let ctx = self.prefetch_context();
        let now_ms = self.prefetch_now_ms();
        let hash = target_key.map_or(0, crate::prefetch::ephemeral_target_hash);
        let _ = self
            .adaptive_prefetch
            .observe_action(action, hash, ctx, now_ms, None);
    }

    pub(crate) fn reset_prefetch_model(&mut self) {
        self.adaptive_prefetch.reset();
    }

    pub(crate) fn prefetch_diagnostics(&self) -> crate::prefetch::PrefetchDiagnostics {
        self.adaptive_prefetch.diagnostics()
    }
}
