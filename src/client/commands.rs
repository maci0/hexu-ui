#[cfg(test)]
mod tests;

#[cfg(not(target_arch = "wasm32"))]
use super::requests::{ScheduleRequest, is_subscriptions_usage_refresh};
use super::{DaemonEvent, UploadSource, UploadTarget, next_req_id};
use crate::alerts::Alert;
use crate::ask::Ask;
use crate::band::Band;
use crate::protocol::{
    CreateAgentParams, CreateWorkspaceParams, DiffCompare, PermissionAnswer, ProviderControlsKey,
    SwitchProviderParams, TimelineCursor, build_apply_agent_options_for_provider,
    build_cancel_agent, build_clear_attention, build_create_agent, build_delete_agent,
    build_dictation_stream_cancel, build_dictation_stream_chunk, build_dictation_stream_finish,
    build_dictation_stream_start, build_fetch_agent, build_fetch_provider_subagent_timeline,
    build_file_explorer_list, build_file_explorer_read, build_list_provider_subagents,
    build_list_terminals, build_permission_response, build_plugin_catalog_get,
    build_plugin_disable, build_plugin_enable, build_plugin_list, build_plugin_logs_get,
    build_plugin_reload, build_plugin_remove, build_project_add, build_project_create_directory,
    build_project_github_clone, build_provider_controls_list, build_resources_snapshot_request,
    build_send_message, build_set_agent_feature_for_provider, build_set_daemon_config,
    build_set_mode_for_provider, build_set_model_for_provider, build_set_thinking_for_provider,
    build_set_workspace_pin, build_speech_local_models_delete, build_speech_local_models_download,
    build_speech_local_models_list, build_subscribe_timeline, build_switch_provider,
    build_terminal_input, build_workspace_create,
};
use serde_json::{Value, json};
use std::sync::Arc;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Presence {
    /// The agent on screen.
    pub agent_id: Option<String>,
    /// The terminal on screen.
    pub terminal_id: Option<String>,
    /// The window has the focus.
    pub focused: bool,
}

/// Commands sent from the UI thread to the background WebSocket client.
#[derive(Clone, Debug)]
pub enum UiCommand {
    Reconnect {
        url: String,
        password: Option<String>,
    },
    LanDiscoveryRefresh,
    LanPairingStart {
        discovery_id: String,
        include_relay: bool,
    },
    LanPairingSubmitPin {
        pairing_id: String,
        pin: String,
        include_relay: bool,
    },
    LanPairingCancel {
        pairing_id: String,
    },
    AddRelayToRemote {
        host_id: String,
        target_url: String,
        password: Option<String>,
        expected_server_id: Option<String>,
    },
    RefreshAll,
    SteerQueue(super::steer_queue::QueueRequest),
    Ask(Ask),
    /// Whether to show desktop notifications.
    SetAlerts(bool),
    /// Whether this window opts into receiving `"clipboard.sync.update"` events.
    SetClipboardSync(bool),
    /// Broadcasts copied UTF-8 text to other opted-in clients on the connected daemon.
    ClipboardSyncPublish {
        origin_id: String,
        origin_label: Option<String>,
        content_hash: String,
        text: String,
        sent_at_ms: u64,
    },
    /// Uploads a local file or in-memory payload to a remote daemon's private staging directory.
    UploadFile {
        upload_id: u64,
        target: UploadTarget,
        source: UploadSource,
    },
    /// Reads dropped local image files on a background worker thread (never blocks UI thread).
    ReadDroppedLocalImages {
        paths: Vec<std::path::PathBuf>,
        in_new_workspace: bool,
        in_report: bool,
    },
    /// Checks dropped sidebar paths on a background worker thread to filter directories.
    InspectDroppedSidebarFolders {
        paths: Vec<std::path::PathBuf>,
    },
    /// Extra listener for agent events (`None` disables).
    PlayFor(Option<Arc<Band>>),
    ShowAlert(Alert),
    /// Opens the file dialog of the desktop.
    PickFiles,
    /// Opens the file dialog to pick a custom Owner avatar image for the Workspace Board.
    PickBoardAvatar,
    DismissAlert {
        agent_id: String,
    },
    /// What the user looks at, sent when it changes and as long as they do something.
    Presence(Presence),
    /// Tracks the selected workspace for fallback browser automation context.
    SetActiveWorkspace(Option<String>),
    /// Asks for the last `limit` entries, or the last ones before `before`.
    FetchTimeline {
        agent_id: String,
        before: Option<TimelineCursor>,
        limit: u32,
        hover: bool,
    },
    /// Asks for the last entries, or those behind `after`, for the agent graph.
    ReadHistory {
        agent_id: String,
        after: Option<TimelineCursor>,
    },
    /// Asks for the agents that were archived last, and all that were active after `since`.
    ListArchivedAgents {
        since: Option<i64>,
    },
    FetchHostResources {
        include_fs: bool,
    },
    SubscribeTimelines {
        agent_ids: Vec<String>,
    },
    ListProviderSubagents {
        parent_agent_id: String,
    },
    FetchProviderSubagentTimeline {
        parent_agent_id: String,
        subagent_id: String,
        limit: u32,
    },
    SendMessage {
        agent_id: String,
        text: String,
        client_message_id: String,
        active_turn_behavior: String,
        images: Vec<(String, String)>,
    },
    SwitchProvider(SwitchProviderParams),
    ClearAttention {
        agent_id: String,
    },
    CancelAgent {
        agent_id: String,
    },
    Archive(ArchiveTarget),
    DetachAgent(String),
    UpdateAgentMetadata {
        agent_id: String,
        patch: Value,
    },
    SetWorkspacePin {
        workspace_id: String,
        pinned: bool,
    },
    DeleteAgent {
        agent_id: String,
    },
    CreateAgent(CreateAgentParams),
    ArenaCreate { request_id: String, params: CreateAgentParams },
    ArenaRead { request_id: String, agent_id: String, limit: u32 },
    SetModel {
        request_id: String,
        agent_id: String,
        model_id: Option<String>,
        expected_provider: Option<String>,
    },
    SetMode {
        request_id: String,
        agent_id: String,
        mode_id: String,
        expected_provider: Option<String>,
    },
    SetThinking {
        request_id: String,
        agent_id: String,
        thinking_option_id: Option<String>,
        expected_provider: Option<String>,
    },
    ApplyProfile {
        request_id: String,
        agent_id: String,
        provider: String,
        config: Value,
    },
    SetOption {
        request_id: String,
        agent_id: String,
        key: String,
        value: Value,
        expected_provider: Option<String>,
        use_config_apply: bool,
    },
    FetchAgent {
        agent_id: String,
    },
    ListProviderControls {
        key: ProviderControlsKey,
        provider_options: serde_json::Map<String, Value>,
        legacy: bool,
    },
    RespondPermission {
        agent_id: String,
        request_id: String,
        answer: PermissionAnswer,
    },
    PrefetchFilesRoot(String),
    ListFiles {
        cwd: String,
        path: Option<String>,
    },
    ReadFile {
        request_id: String,
        cwd: String,
        path: String,
    },
    PrefetchExplorer {
        id: u64,
        cwd: String,
        path: String,
        directory: bool,
    },
    FetchUploadedImage {
        path: String,
    },
    FetchCheckoutStatus {
        cwd: String,
    },
    FetchDiff {
        cwd: String,
        compare: DiffCompare,
        ignore_whitespace: bool,
        force: bool,
        epoch: u64,
    },
    ReleaseDiff,
    ListTerminals {
        cwd: Option<String>,
    },
    /// Watches terminals in a folder or workspace, replacing the previous watch.
    WatchTerminals(Option<(String, Option<String>)>),
    CreateTerminal {
        cwd: String,
        workspace: Option<String>,
        rows: u16,
        cols: u16,
        colors: crate::protocol::TerminalColors,
        quick: Option<crate::protocol::QuickTerminalTarget>,
        install: Option<crate::microvm::install::TerminalCommand>,
    },
    CloseTerminal { terminal_id: String },
    /// Follows a terminal in place of the one that the same dock followed before.
    ObserveTerminal {
        slot: TerminalSlot,
        terminal_id: Option<String>,
        generation: u64,
        rows: u16,
        cols: u16,
        /// Optional `(stream_epoch, byte_offset)` cursor for zero-drop reconnect resume.
        resume: Option<(String, u64)>,
    },
    ResizeTerminal { terminal_id: String, rows: u16, cols: u16, claim: bool },
    ColorTerminal { terminal_id: String, colors: crate::protocol::TerminalColors, claim: bool },
    SendTerminalInput {
        terminal_id: String,
        data: String,
    },
    PluginList,
    PluginEnable {
        plugin_id: String,
    },
    PluginDisable {
        plugin_id: String,
    },
    PluginReload {
        plugin_id: String,
    },
    PluginRemove {
        plugin_id: String,
    },
    PluginLogsGet {
        plugin_id: String,
    },
    PluginCatalogGet,
    PluginRpc {
        plugin_id: String,
        method: String,
        input: Value,
    },
    /// Reloads an agent for a compiled plugin, which gets the answer as that of a
    /// [`Self::PluginCall`].
    PluginReloadAgent {
        plugin_id: String,
        agent_id: String,
        call: u64,
    },
    /// A request of a compiled plugin, whose answer goes back to it under the number `call`.
    PluginCall {
        plugin_id: String,
        method: String,
        input: Value,
        call: u64,
    },
    /// Listens to the server code of a plugin for the compiled plugin's subscription `sub`.
    PluginRpcSubscribe {
        plugin_id: String,
        method: String,
        input: Value,
        sub: u64,
    },
    PluginRpcRelease {
        plugin_id: String,
        sub: u64,
    },
    WatchBoard(Option<(u64, String)>),
    PrefetchBoard(String),
    WatchCua(Option<(u64, crate::cua::CuaWatchTarget)>),
    /// Opens or closes the live binary VNC desktop stream for the CUA panel.
    StreamCuaDesktop(Option<(u64, crate::cua::CuaStreamSpec)>),
    /// Sends raw binary `desktop_wire` RFB input bytes without waiting on previous acks.
    CuaDesktopWire {
        call: u64,
        payload: Vec<u8>,
    },
    WatchManager(Option<u64>),
    /// Changes the settings of the daemon that are in the patch.
    SetDaemonConfig(Value),
    ListLocalSpeechModels,
    DownloadLocalSpeechModel {
        model_id: String,
    },
    DeleteLocalSpeechModel {
        model_id: String,
    },
    ReconcileAgentSkills,
    ListSchedules,
    FetchScheduleLogs {
        schedule_id: String,
    },
    PauseSchedule {
        schedule_id: String,
    },
    ResumeSchedule {
        schedule_id: String,
    },
    RunScheduleOnce {
        schedule_id: String,
    },
    DeleteSchedule {
        schedule_id: String,
    },
    /// New schedule fields, or updates for `scheduleId`.
    SaveSchedule(Value),
    CreateWorkspace(CreateWorkspaceParams),
    AddProject {
        cwd: String,
    },
    CreateProjectDirectory {
        parent_path: String,
        name: String,
    },
    CloneGithubProject {
        repo: String,
        clone_protocol: Option<String>,
        target_directory: String,
    },
    SearchGithubRepos {
        query: String,
    },
    DirectorySuggestions {
        query: String,
    },
    BranchSuggestions {
        cwd: String,
        query: String,
    },
    DictationStreamStart {
        dictation_id: String,
        format: String,
        context_terms: Vec<String>,
    },
    DictationStreamChunk {
        dictation_id: String,
        seq: u32,
        audio_base64: String,
        format: String,
    },
    DictationStreamFinish {
        dictation_id: String,
        final_seq: u32,
    },
    DictationStreamCancel {
        dictation_id: String,
    },
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum ArchiveTarget {
    Agent(String),
    ProviderSubagent { parent_agent_id: String, subagent_id: String },
}

/// Identifies which terminal surface owns an active terminal stream subscription.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TerminalSlot {
    Main,
    Quick,
    SplitPane(u64),
}

pub(crate) const NOT_CONNECTED: &str = "The daemon is not connected";
pub(crate) const CONNECTION_DROPPED: &str = "Connection dropped before the daemon answered";

/// The answer to a command that cannot be sent, because the daemon is not connected. The match has
/// every command, so that a new one is not dropped by accident.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn refuse(cmd: UiCommand) -> Option<DaemonEvent> {
    command_error(cmd, NOT_CONNECTED)
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) fn command_error(cmd: UiCommand, reason: &str) -> Option<DaemonEvent> {
    let error = || reason.to_owned();
    Some(match cmd {
        UiCommand::SteerQueue(request) => DaemonEvent::SteerQueue(super::steer_queue::QueueReply {
            request_id: request.request_id,
            agent_id: Some(request.agent_id),
            error: Some(error()),
            items: None,
        }),
        UiCommand::WatchBoard(Some((watch, _))) => DaemonEvent::BoardFeed { watch, result: Err(error()) },
        UiCommand::WatchBoard(None) => return None,
        UiCommand::PrefetchBoard(workspace) => DaemonEvent::BoardPrefetched { workspace, feed: None },
        UiCommand::WatchCua(Some((watch, _))) => DaemonEvent::CuaStatus { watch, result: Err(error()) },
        UiCommand::WatchCua(None) => return None,
        UiCommand::StreamCuaDesktop(Some((generation, _))) => DaemonEvent::CuaStreamStatus {
            generation,
            ready: false,
            shm: None,
            error: Some(error()),
            fallback: false,
        },
        UiCommand::StreamCuaDesktop(None) => return None,
        UiCommand::CuaDesktopWire { .. } => DaemonEvent::CuaWireAnswered {
            error: Some(error()),
        },
        UiCommand::WatchManager(Some(watch)) => DaemonEvent::ManagerEvent { watch, result: Err(error()) },
        UiCommand::WatchManager(None) => return None,
        UiCommand::Ask(ask) => DaemonEvent::Answered { ask, output: Err(error()) },
        UiCommand::SendMessage { client_message_id, .. } => {
            DaemonEvent::MessageAnswered { client_message_id, queued: false, error: Some(error()) }
        }
        UiCommand::SwitchProvider(params) => DaemonEvent::ProviderSwitchAnswered {
            client_message_id: params.client_message_id,
            queued: false,
            committed: false,
            error: Some(error()),
        },
        UiCommand::Archive(target) => DaemonEvent::ArchiveAnswered { target, result: Err(error()) },
        UiCommand::DetachAgent(agent_id) => DaemonEvent::DetachAnswered { agent_id, result: Err(error()) },
        UiCommand::CreateAgent(_) | UiCommand::CreateWorkspace(_) => DaemonEvent::CreateFailed(error()),
        UiCommand::AddProject { .. }
        | UiCommand::CreateProjectDirectory { .. }
        | UiCommand::CloneGithubProject { .. } => DaemonEvent::ProjectAddFailed(error()),
        UiCommand::ArenaCreate { request_id, .. } => {
            DaemonEvent::ArenaCreated { request_id, agent: None, error: Some(error()) }
        }
        UiCommand::ArenaRead { request_id, .. } => DaemonEvent::ArenaRead { request_id, result: Err(error()) },
        UiCommand::PluginRpc { plugin_id, method, input } => DaemonEvent::PluginRpcFailed {
            refresh_usage: is_subscriptions_usage_refresh(&plugin_id, &method, &input),
            plugin_id,
            method,
            reason: error(),
        },
        UiCommand::PluginCall { plugin_id, method, call, .. } => {
            DaemonEvent::PluginCallAnswered { plugin_id, method, call, output: Err(error()) }
        }
        UiCommand::PluginReloadAgent { plugin_id, call, .. } => DaemonEvent::PluginCallAnswered {
            plugin_id,
            method: "agents.reload".to_owned(),
            call,
            output: Err(error()),
        },
        UiCommand::PauseSchedule { schedule_id }
        | UiCommand::ResumeSchedule { schedule_id }
        | UiCommand::RunScheduleOnce { schedule_id }
        | UiCommand::DeleteSchedule { schedule_id } => {
            return ScheduleRequest::Action(schedule_id).failed(reason);
        }
        UiCommand::FetchScheduleLogs { schedule_id } => {
            return ScheduleRequest::Logs(schedule_id).failed(reason);
        }
        UiCommand::SaveSchedule(_) => return ScheduleRequest::Save.failed(reason),
        UiCommand::CreateTerminal { cwd, quick, install, .. } => {
            DaemonEvent::TerminalCreated { cwd, quick, installer: install.map(|run| run.token), result: Err(error()) }
        }
        UiCommand::CloseTerminal { terminal_id } => DaemonEvent::TerminalClosed { terminal_id, success: false },
        UiCommand::PrefetchFilesRoot(cwd) => DaemonEvent::PrefetchedFilesRoot { cwd, entries: Vec::new(), error: Some(error()) },
        UiCommand::ReadFile { request_id, cwd, path } => {
            DaemonEvent::FileContentLoaded { request_id: Some(request_id), cwd, path, content: String::new(), error: Some(error()) }
        }
        UiCommand::PrefetchExplorer { id, .. } => DaemonEvent::ExplorerPrefetched {
            id,
            result: None,
        },
        UiCommand::FetchUploadedImage { path } => {
            DaemonEvent::UploadedImageLoaded { path, bytes: None, error: Some(error()) }
        }
        UiCommand::UploadFile { upload_id, target, .. } => DaemonEvent::FileUploadFinished {
            upload_id,
            target,
            result: Err(error()),
        },
        UiCommand::ListLocalSpeechModels => DaemonEvent::LocalSpeechModelsLoaded(Err(error())),
        UiCommand::DownloadLocalSpeechModel { .. } | UiCommand::DeleteLocalSpeechModel { .. } => {
            DaemonEvent::LocalSpeechModelActionFailed(error())
        }
        UiCommand::DictationStreamStart { dictation_id, .. }
        | UiCommand::DictationStreamFinish { dictation_id, .. } => {
            DaemonEvent::DictationError { dictation_id, error: error(), retryable: false }
        }
        UiCommand::LanPairingStart { .. } => DaemonEvent::LanPairingStartFailed { error: error() },
        UiCommand::LanPairingSubmitPin { pairing_id, .. } => {
            DaemonEvent::LanPairingSubmitFailed { pairing_id, error: error() }
        }
        UiCommand::SetModel { request_id, .. }
        | UiCommand::SetMode { request_id, .. }
        | UiCommand::SetThinking { request_id, .. }
        | UiCommand::ApplyProfile { request_id, .. }
        | UiCommand::SetOption { request_id, .. } => DaemonEvent::AgentControlAnswered {
            request_id,
            error: Some(error()),
            notice: None,
        },
        UiCommand::ListProviderControls { key, .. } => DaemonEvent::ProviderControlsLoaded {
            key,
            controls: Vec::new(),
            options: serde_json::Map::new(),
            error: Some(error()),
        },
        UiCommand::CancelAgent { agent_id } => DaemonEvent::CancelAgentFailed {
            agent_id,
            error: error(),
        },
        UiCommand::SetWorkspacePin { workspace_id, pinned } => DaemonEvent::WorkspacePinFailed {
            workspace_id,
            pinned,
            error: error(),
        },
        UiCommand::RespondPermission { agent_id, request_id, .. } => {
            DaemonEvent::PermissionRespondFailed {
                agent_id,
                request_id,
                error: error(),
            }
        }
        UiCommand::SetDaemonConfig(patch) => DaemonEvent::DaemonConfigSaveFailed {
            profiles: patch.get("agentProfiles").is_some(),
            error: error(),
        },
        // Nothing waits for these, but the user asked for them.
        UiCommand::DeleteAgent { .. }
        | UiCommand::UpdateAgentMetadata { .. }
        | UiCommand::PluginEnable { .. }
        | UiCommand::PluginDisable { .. }
        | UiCommand::PluginReload { .. }
        | UiCommand::PluginRemove { .. }
        | UiCommand::PluginLogsGet { .. }
        | UiCommand::ReconcileAgentSkills => DaemonEvent::ErrorBanner(error()),
        // A new connection asks for these again, or they have no use without one. An error for
        // `ListProviderSubagents` would make the window ask again in each frame.
        UiCommand::RefreshAll
        | UiCommand::ClearAttention { .. }
        | UiCommand::SubscribeTimelines { .. }
        | UiCommand::FetchTimeline { .. }
        | UiCommand::ReadHistory { .. }
        | UiCommand::ListArchivedAgents { .. }
        | UiCommand::FetchHostResources { .. }
        | UiCommand::ListProviderSubagents { .. }
        | UiCommand::FetchProviderSubagentTimeline { .. }
        | UiCommand::FetchAgent { .. }
        | UiCommand::ListFiles { .. }
        | UiCommand::FetchDiff { .. }
        | UiCommand::FetchCheckoutStatus { .. }
        | UiCommand::ReleaseDiff
        | UiCommand::LanDiscoveryRefresh
        | UiCommand::LanPairingCancel { .. }
        | UiCommand::ListTerminals { .. }
        | UiCommand::WatchTerminals(_)
        | UiCommand::ObserveTerminal { .. }
        | UiCommand::ResizeTerminal { .. }
        | UiCommand::ColorTerminal { .. }
        | UiCommand::SendTerminalInput { .. }
        | UiCommand::PluginList
        | UiCommand::PluginCatalogGet
        | UiCommand::PluginRpcSubscribe { .. }
        | UiCommand::PluginRpcRelease { .. }
        | UiCommand::ListSchedules
        | UiCommand::SearchGithubRepos { .. }
        | UiCommand::DirectorySuggestions { .. }
        | UiCommand::BranchSuggestions { .. }
        | UiCommand::DictationStreamChunk { .. }
        | UiCommand::DictationStreamCancel { .. }
        // The caller handles these without a connection.
        | UiCommand::AddRelayToRemote { .. }
        | UiCommand::Reconnect { .. }
        | UiCommand::SetAlerts(_)
        | UiCommand::SetClipboardSync(_)
        | UiCommand::ClipboardSyncPublish { .. }
        | UiCommand::ReadDroppedLocalImages { .. }
        | UiCommand::InspectDroppedSidebarFolders { .. }
        | UiCommand::PlayFor(_)
        | UiCommand::ShowAlert(_)
        | UiCommand::DismissAlert { .. }
        | UiCommand::PickFiles
        | UiCommand::PickBoardAvatar
        | UiCommand::Presence(_)
        | UiCommand::SetActiveWorkspace(_) => return None,
    })
}

/// `send_id` correlates messages and tracked mutations with daemon replies.
pub(super) fn explorer_prefetch_id(id: &str) -> Option<u64> {
    id.strip_prefix("fsprefetch-")?.parse().ok()
}

pub(super) fn encode_explorer_prefetch(id: u64, cwd: &str, path: &str, directory: bool) -> String {
    let mut message = json!({
        "type": "file_explorer_request",
        "requestId": format!("fsprefetch-{id}"),
        "cwd": cwd,
        "path": path,
        "mode": if directory { "list" } else { "file" },
    });
    if directory {
        message["page"] = json!({ "limit": crate::state::MAX_PREFETCH_DIRECTORY_ENTRIES + 1 });
    } else {
        message["maxBytes"] = json!(crate::state::MAX_PREFETCH_FILE_BYTES);
    }
    crate::protocol::wrap_session(message)
}

pub(super) fn encode_command(cmd: UiCommand, send_id: &str) -> Option<String> {
    match cmd {
        UiCommand::SteerQueue(request) => Some(request.encode()),
        UiCommand::SubscribeTimelines { agent_ids } => {
            Some(build_subscribe_timeline(&next_req_id("subtl"), &agent_ids))
        }
        UiCommand::SendMessage {
            agent_id,
            text,
            client_message_id,
            active_turn_behavior,
            images,
        } => Some(build_send_message(
            send_id,
            &agent_id,
            &text,
            &client_message_id,
            &active_turn_behavior,
            &images,
        )),
        UiCommand::SwitchProvider(params) => Some(build_switch_provider(send_id, &params)),
        UiCommand::ClearAttention { agent_id } => Some(build_clear_attention(&agent_id)),
        UiCommand::CancelAgent { agent_id } => {
            Some(build_cancel_agent(&next_req_id("cancel"), &agent_id))
        }
        UiCommand::SetWorkspacePin {
            workspace_id,
            pinned,
        } => Some(build_set_workspace_pin(
            &next_req_id("pin_ws"),
            &workspace_id,
            pinned,
        )),
        UiCommand::DeleteAgent { agent_id } => {
            Some(build_delete_agent(&next_req_id("del"), &agent_id))
        }
        UiCommand::CreateAgent(params) => Some(build_create_agent(&next_req_id("create"), &params)),
        UiCommand::ArenaCreate { request_id, params } => Some(build_create_agent(&request_id, &params)),
        UiCommand::CreateWorkspace(params) => {
            Some(build_workspace_create(&next_req_id("wscreate"), &params))
        }
        UiCommand::AddProject { cwd } => Some(build_project_add(&next_req_id("prjadd"), &cwd)),
        UiCommand::CreateProjectDirectory { parent_path, name } => Some(
            build_project_create_directory(&next_req_id("prjmkdir"), &parent_path, &name),
        ),
        UiCommand::CloneGithubProject {
            repo,
            clone_protocol,
            target_directory,
        } => Some(build_project_github_clone(
            &next_req_id("prjclone"),
            &repo,
            clone_protocol.as_deref(),
            &target_directory,
        )),
        UiCommand::SearchGithubRepos { .. }
        | UiCommand::DirectorySuggestions { .. }
        | UiCommand::BranchSuggestions { .. }
        | UiCommand::FetchUploadedImage { .. }
        | UiCommand::UploadFile { .. }
        | UiCommand::ReadDroppedLocalImages { .. }
        | UiCommand::InspectDroppedSidebarFolders { .. }
        | UiCommand::Ask(_)
        | UiCommand::SetAlerts(_)
        | UiCommand::SetClipboardSync(_)
        | UiCommand::ClipboardSyncPublish { .. }
        | UiCommand::PlayFor(_)
        | UiCommand::ShowAlert(_)
        | UiCommand::PickFiles
        | UiCommand::PickBoardAvatar
        | UiCommand::DismissAlert { .. }
        | UiCommand::Presence(_) => None,
        UiCommand::SetModel {
            request_id,
            agent_id,
            model_id,
            expected_provider,
        } => Some(build_set_model_for_provider(
            &request_id,
            &agent_id,
            model_id.as_deref(),
            expected_provider.as_deref(),
        )),
        UiCommand::SetMode {
            request_id,
            agent_id,
            mode_id,
            expected_provider,
        } => Some(build_set_mode_for_provider(
            &request_id,
            &agent_id,
            &mode_id,
            expected_provider.as_deref(),
        )),
        UiCommand::SetThinking {
            request_id,
            agent_id,
            thinking_option_id,
            expected_provider,
        } => Some(build_set_thinking_for_provider(
            &request_id,
            &agent_id,
            thinking_option_id.as_deref(),
            expected_provider.as_deref(),
        )),
        UiCommand::ApplyProfile { request_id, agent_id, provider, config } => {
            Some(crate::protocol::build_apply_agent_config(&request_id, &agent_id, &config, Some(&provider)))
        }
        UiCommand::SetOption {
            request_id,
            agent_id,
            key,
            value,
            expected_provider,
            use_config_apply,
        } => Some(if use_config_apply {
            build_apply_agent_options_for_provider(
                &request_id,
                &agent_id,
                &key,
                &value,
                expected_provider.as_deref(),
            )
        } else {
            build_set_agent_feature_for_provider(
                &request_id,
                &agent_id,
                &key,
                &value,
                expected_provider.as_deref(),
            )
        }),
        UiCommand::FetchAgent { agent_id } => Some(build_fetch_agent(&next_req_id("agent"), &agent_id)),
        UiCommand::ListProviderControls {
            key,
            provider_options,
            legacy,
        } => Some(build_provider_controls_list(
            &next_req_id("ctrls"),
            &key,
            &provider_options,
            legacy,
        )),
        UiCommand::RespondPermission {
            agent_id,
            request_id,
            answer,
        } => Some(build_permission_response(&agent_id, &request_id, &answer)),
        UiCommand::ListFiles { cwd, path } => Some(build_file_explorer_list(
            &next_req_id("fs"),
            &cwd,
            path.as_deref(),
        )),
        UiCommand::ReadFile { request_id, cwd, path } => {
            Some(build_file_explorer_read(&request_id, &cwd, &path))
        }
        UiCommand::PrefetchExplorer { id, cwd, path, directory } => {
            Some(encode_explorer_prefetch(id, &cwd, &path, directory))
        }
        UiCommand::ListTerminals { cwd } => {
            Some(build_list_terminals(&next_req_id("terms"), cwd.as_deref()))
        }
        UiCommand::CloseTerminal { terminal_id } => Some(crate::protocol::wrap_session(json!({
            "type": "kill_terminal_request",
            "requestId": send_id,
            "terminalId": terminal_id,
        }))),
        UiCommand::ResizeTerminal { terminal_id, rows, cols, claim } => {
            Some(crate::protocol::build_terminal_resize(&terminal_id, rows, cols, claim))
        }
        UiCommand::ColorTerminal { terminal_id, colors, claim } => {
            Some(crate::protocol::build_terminal_colors(&terminal_id, colors, claim))
        }
        UiCommand::SendTerminalInput { terminal_id, data } => {
            Some(build_terminal_input(&terminal_id, &data))
        }
        UiCommand::PluginList => Some(build_plugin_list(&next_req_id("plist"))),
        UiCommand::PluginEnable { plugin_id } => {
            Some(build_plugin_enable(send_id, &plugin_id))
        }
        UiCommand::PluginDisable { plugin_id } => {
            Some(build_plugin_disable(send_id, &plugin_id))
        }
        UiCommand::PluginReload { plugin_id } => {
            Some(build_plugin_reload(send_id, &plugin_id))
        }
        UiCommand::PluginRemove { plugin_id } => {
            Some(build_plugin_remove(send_id, &plugin_id))
        }
        UiCommand::PluginLogsGet { plugin_id } => {
            Some(build_plugin_logs_get(&next_req_id("plogs"), &plugin_id))
        }
        UiCommand::PluginCatalogGet => Some(build_plugin_catalog_get(&next_req_id("pcat"))),
        UiCommand::ReconcileAgentSkills => Some(crate::protocol::wrap_session(json!({
            "type": "agent.skills.reconcile.request",
            "requestId": send_id,
        }))),
        UiCommand::SetDaemonConfig(patch) => {
            Some(build_set_daemon_config(&next_req_id("dcfgset"), &patch))
        }
        UiCommand::ListLocalSpeechModels => {
            Some(build_speech_local_models_list(&next_req_id("slmlist")))
        }
        UiCommand::DownloadLocalSpeechModel { model_id } => {
            Some(build_speech_local_models_download(send_id, &model_id))
        }
        UiCommand::DeleteLocalSpeechModel { model_id } => {
            Some(build_speech_local_models_delete(send_id, &model_id))
        }
        UiCommand::ListProviderSubagents { parent_agent_id } => {
            Some(build_list_provider_subagents(&next_req_id("pslist"), &parent_agent_id))
        }
        UiCommand::FetchProviderSubagentTimeline {
            parent_agent_id,
            subagent_id,
            limit,
        } => Some(build_fetch_provider_subagent_timeline(
            &next_req_id("pstl"),
            &parent_agent_id,
            &subagent_id,
            limit,
        )),
        UiCommand::DictationStreamStart {
            dictation_id,
            format,
            context_terms,
        } => Some(build_dictation_stream_start(
            &dictation_id,
            &format,
            &context_terms,
        )),
        UiCommand::DictationStreamChunk {
            dictation_id,
            seq,
            audio_base64,
            format,
        } => Some(build_dictation_stream_chunk(
            &dictation_id,
            seq,
            &audio_base64,
            &format,
        )),
        UiCommand::DictationStreamFinish {
            dictation_id,
            final_seq,
        } => Some(build_dictation_stream_finish(&dictation_id, final_seq)),
        UiCommand::DictationStreamCancel { dictation_id } => {
            Some(build_dictation_stream_cancel(&dictation_id))
        }
        UiCommand::FetchHostResources { include_fs } => {
            Some(build_resources_snapshot_request(&next_req_id("res"), include_fs))
        }
        UiCommand::Reconnect { .. }
        | UiCommand::SetActiveWorkspace(_)
        | UiCommand::ObserveTerminal { .. }
        | UiCommand::CreateTerminal { .. }
        | UiCommand::WatchTerminals(_)
        | UiCommand::PrefetchFilesRoot(_)
        | UiCommand::WatchBoard(_)
        | UiCommand::PrefetchBoard(_)
        | UiCommand::WatchCua(_)
        | UiCommand::StreamCuaDesktop(_)
        | UiCommand::CuaDesktopWire { .. }
        | UiCommand::WatchManager(_)
        | UiCommand::RefreshAll
        | UiCommand::Archive(_)
        | UiCommand::DetachAgent(_)
        | UiCommand::UpdateAgentMetadata { .. }
        | UiCommand::PluginRpc { .. }
        | UiCommand::PluginCall { .. }
        | UiCommand::PluginRpcSubscribe { .. }
        | UiCommand::PluginRpcRelease { .. }
        | UiCommand::PluginReloadAgent { .. }
        | UiCommand::FetchCheckoutStatus { .. }
        | UiCommand::FetchDiff { .. }
        | UiCommand::ReleaseDiff
        | UiCommand::FetchTimeline { .. }
        | UiCommand::ArenaRead { .. }
        | UiCommand::ReadHistory { .. }
        | UiCommand::ListArchivedAgents { .. }
        | UiCommand::ListSchedules
        | UiCommand::FetchScheduleLogs { .. }
        | UiCommand::PauseSchedule { .. }
        | UiCommand::ResumeSchedule { .. }
        | UiCommand::RunScheduleOnce { .. }
        | UiCommand::DeleteSchedule { .. }
        | UiCommand::SaveSchedule(_)
        | UiCommand::LanDiscoveryRefresh
        | UiCommand::LanPairingStart { .. }
        | UiCommand::LanPairingSubmitPin { .. }
        | UiCommand::LanPairingCancel { .. }
        | UiCommand::AddRelayToRemote { .. } => None,
    }
}
