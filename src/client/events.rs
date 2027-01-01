#[cfg(test)]
mod tests;

use super::{ArchiveTarget, UploadTarget};
#[cfg(not(target_arch = "wasm32"))]
use super::inbound::readable;
use crate::agent_graph::HistoryRead;
use crate::alerts::AlertTarget;
use crate::ask::Ask;
use crate::plugins::{PluginCatalogEntry, PluginListItem, PluginLogEntry};
use crate::protocol::{
    AgentMetric, AgentOptionControl, AgentPermissionRequest, AgentSnapshot, AttentionReason,
    BackgroundWorkItem, BranchItem, CheckoutStatus, DaemonConfig, DaemonStatus, DiffCompare,
    DiffHunk, FileEntry, GithubRepoItem, HostPresence, LanDiscoveredPeer, LanPairingIncoming, LanPairingResult,
    LanPairingStarted, LocalSpeechModel, ParsedDiffFile, PluginNotification, ProjectDescriptor,
    ProjectPlacement, ProviderControlsKey, ProviderSnapshotEntry, ProviderSubagentDescriptor,
    ScheduleRun, ScheduleSummary, ServerInfo, TerminalInfo, TimelineCursor, TimelineEntryPayload,
    TimelineItem, UploadedFileAttachment, WorkspaceDescriptor,
};
use crossbeam_channel::Sender;
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone, Debug)]
pub(crate) enum ExplorerPrefetchResult {
    Directory(Vec<FileEntry>),
    Text(String),
}

/// A stretch of an agent's history.
#[derive(Clone, Debug, Default)]
pub struct TimelinePage {
    pub entries: Vec<TimelineEntryPayload>,
    /// Whether it goes above the rows shown instead of replacing them.
    pub is_older: bool,
    pub start: Option<TimelineCursor>,
    pub end: Option<TimelineCursor>,
    pub has_older: bool,
}

impl TimelinePage {
    /// Colours the code in it, so that the first frame that shows it does not have to.
    pub fn prepare_code(&self) {
        crate::markdown::prepare_code(self.entries.iter().rev().filter_map(|entry| match &entry.item {
            TimelineItem::AssistantMessage { text, .. } | TimelineItem::Reasoning { text, .. } => Some(text.as_str()),
            _ => None,
        }));
    }
}

/// Entry streamed live from an agent.
#[derive(Clone, Debug)]
pub struct LiveItem {
    pub item: TimelineItem,
    pub timestamp: String,
    pub at: Option<TimelineCursor>,
    pub turn_id: Option<String>,
    pub turn_metrics: Vec<AgentMetric>,
}

impl LiveItem {
    pub fn new(item: TimelineItem, timestamp: String, at: Option<TimelineCursor>) -> Self {
        Self { item, timestamp, at, turn_id: None, turn_metrics: Vec::new() }
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn with_event_metrics(mut self, event: &Value, field: &str) -> Self {
        self.turn_id = event.get("turnId").and_then(Value::as_str).map(str::to_owned);
        self.turn_metrics = event.get(field).and_then(readable).unwrap_or_default();
        self
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) fn emit_turn_metrics(
    tx: &Sender<DaemonEvent>,
    ctx: &egui::Context,
    agent_id: String,
    timestamp: String,
    event: &Value,
) {
    let live = LiveItem::new(TimelineItem::Other, timestamp, None).with_event_metrics(event, "metrics");
    if !live.turn_metrics.is_empty() {
        emit(tx, ctx, DaemonEvent::TimelineStreamItem { agent_id, live });
    }
}

#[derive(Clone, Debug)]
pub enum TurnOutcome {
    Completed,
    Failed(String),
    Canceled,
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) fn emit_turn_end(
    tx: &Sender<DaemonEvent>,
    ctx: &egui::Context,
    agent_id: String,
    timestamp: String,
    event: &Value,
) {
    let outcome = match event.get("type").and_then(Value::as_str) {
        Some("turn_completed") => TurnOutcome::Completed,
        Some("turn_failed") => TurnOutcome::Failed(event["error"].as_str().unwrap_or_default().to_owned()),
        Some("turn_canceled") => TurnOutcome::Canceled,
        _ => return,
    };
    if matches!(outcome, TurnOutcome::Completed) {
        emit_turn_metrics(tx, ctx, agent_id.clone(), timestamp, event);
    }
    emit(tx, ctx, DaemonEvent::TurnEnded { agent_id, outcome });
}

/// What happened to a compiled plugin's subscription.
#[derive(Debug, Clone, PartialEq)]
pub enum PluginNews {
    Live,
    Event(Value),
    /// The server code ended it.
    Ended,
    /// It broke off, for example because the plugin stopped.
    Lost,
    /// The daemon did not start it.
    Refused(String),
}

/// Pre-parsed events from WebSocket thread to UI thread.
#[derive(Clone, Debug)]
pub enum DaemonEvent {
    Batch(Vec<DaemonEvent>),
    DiffChunk {
        path: String,
        hunks: Vec<u8>,
        done: bool,
    },
    Connecting {
        url: String,
    },
    Connected(ServerInfo),
    SteerQueue(super::steer_queue::QueueReply),
    HostPresenceUpdated(Vec<HostPresence>),
    Disconnected {
        reason: String,
    },
    /// The time a ping took to the daemon and back.
    Rtt(Duration),
    /// The daemon answered a [`UiCommand::Ask`].
    Answered {
        ask: Ask,
        output: Result<Value, String>,
    },
    /// The queue of an agent changed.
    QueueUpdate(Value),
    BackgroundWork {
        agent_id: String,
        items: Vec<BackgroundWorkItem>,
    },
    /// An unfocused agent that needs attention.
    AttentionRequired {
        agent_id: String,
        reason: AttentionReason,
        body: String,
    },
    /// The files the user chose in the file dialog, or why there is none.
    FilesPicked(Result<Vec<std::path::PathBuf>, String>),
    /// The downscaled base64 PNG chosen for the Owner board avatar, or `Ok(None)` if canceled.
    BoardAvatarPicked(Result<Option<String>, String>),
    /// A notification was clicked. `token` lets the window come to the front.
    AlertOpened {
        target: AlertTarget,
        token: Option<String>,
    },
    DaemonStatus(DaemonStatus),
    LanDiscoveryUpdated {
        peers: Vec<LanDiscoveredPeer>,
        enabled: bool,
        self_fingerprint: Option<String>,
    },
    LanPairingPendingUpdated(Vec<LanPairingIncoming>),
    LanPairingIncoming(LanPairingIncoming),
    LanPairingResolved {
        pairing_id: String,
        outcome: String,
        peer_label: Option<String>,
    },
    LanPairingStarted(LanPairingStarted),
    LanPairingStartFailed {
        error: String,
    },
    LanPairingCompleted(LanPairingResult),
    LanPairingSubmitFailed {
        pairing_id: String,
        error: String,
    },
    RemoteRelayConfigured {
        host_id: String,
        relay_url: String,
        server_id: Option<String>,
        key_fingerprint: Option<String>,
    },
    RemoteRelayFailed {
        host_id: String,
        error: String,
    },
    HostResourcesSnapshot(Value),
    HostResourcesUnsupported(String),
    ProvidersSnapshot(Vec<ProviderSnapshotEntry>),
    ProviderControlsLoaded {
        key: ProviderControlsKey,
        controls: Vec<AgentOptionControl>,
        options: serde_json::Map<String, Value>,
        error: Option<String>,
    },
    AgentsSnapshot(Vec<(AgentSnapshot, Option<ProjectPlacement>)>),
    AgentUpsert(AgentSnapshot, Option<ProjectPlacement>),
    AgentFastDelta(crate::turbopaseo::AgentFastDelta),
    AgentDelta(Box<crate::turbopaseo::AgentDelta>),
    AgentRemove(String),
    ArchiveAnswered { target: ArchiveTarget, result: Result<(), String> },
    DetachAnswered { agent_id: String, result: Result<(), String> },
    AgentCreated { agent: AgentSnapshot, error: Option<String> },
    ArenaCreated { request_id: String, agent: Option<AgentSnapshot>, error: Option<String> },
    ArenaRead { request_id: String, result: Result<TimelinePage, String> },
    WorkspacesSnapshot {
        workspaces: Vec<WorkspaceDescriptor>,
        empty_projects: Vec<ProjectDescriptor>,
    },
    EmptyProjects(Vec<ProjectDescriptor>),
    WorkspaceUpsert(WorkspaceDescriptor),
    WorkspaceFastDelta(crate::turbopaseo::WorkspaceFastDelta),
    WorkspaceDelta(Box<crate::turbopaseo::WorkspaceDelta>),
    WorkspaceRemove {
        id: String,
        empty_project: Option<ProjectDescriptor>,
        removed_project_id: Option<String>,
    },
    TimelineLoaded {
        agent_id: String,
        page: TimelinePage,
        prepared: Option<Box<crate::state::AgentTimeline>>,
    },
    TimelineFailed {
        agent_id: String,
        reason: String,
    },
    /// Agent-graph fetch reply (`None` if unreadable).
    HistoryRead {
        agent_id: String,
        read: Option<HistoryRead>,
    },
    /// A page of the archived agents.
    ArchivedAgentsListed {
        list: Vec<(AgentSnapshot, Option<ProjectPlacement>)>,
        /// No further page follows.
        is_last: bool,
    },
    TurnEnded {
        agent_id: String,
        outcome: TurnOutcome,
    },
    TimelineStreamItem {
        agent_id: String,
        live: LiveItem,
    },
    /// The history changed in a way that only loading it again shows.
    TimelineReplacement {
        agent_id: String,
    },
    ProviderSubagentsListed {
        parent_agent_id: String,
        subagents: Vec<ProviderSubagentDescriptor>,
        error: Option<String>,
    },
    ProviderSubagentTimelineLoaded {
        parent_agent_id: String,
        subagent_id: String,
        page: TimelinePage,
    },
    ProviderSubagentTimelineFailed {
        parent_agent_id: String,
        subagent_id: String,
        reason: String,
    },
    ProviderSubagentUpsert(ProviderSubagentDescriptor),
    ProviderSubagentTimelineItem {
        parent_agent_id: String,
        subagent_id: String,
        live: LiveItem,
    },
    ProviderSubagentRemove {
        parent_agent_id: String,
        subagent_id: String,
    },
    PermissionRequested {
        agent_id: String,
        request: AgentPermissionRequest,
    },
    PermissionResolved {
        agent_id: String,
        request_id: String,
    },
    PrefetchedFilesRoot {
        cwd: String,
        entries: Vec<FileEntry>,
        error: Option<String>,
    },
    FileListLoaded {
        cwd: String,
        path: String,
        entries: Vec<FileEntry>,
        error: Option<String>,
    },
    FileContentLoaded {
        request_id: Option<String>,
        cwd: String,
        path: String,
        content: String,
        error: Option<String>,
    },
    ExplorerPrefetched {
        id: u64,
        result: Option<ExplorerPrefetchResult>,
    },
    UploadedImageLoaded {
        path: String,
        bytes: Option<Vec<u8>>,
        error: Option<String>,
    },
    FileUploadProgress {
        upload_id: u64,
        file_name: String,
        bytes_sent: u64,
        total_bytes: u64,
    },
    FileUploadFinished {
        upload_id: u64,
        target: UploadTarget,
        result: Result<UploadedFileAttachment, String>,
    },
    DroppedLocalImagesRead {
        images: Vec<(Vec<u8>, bool)>,
        non_image_paths: Vec<std::path::PathBuf>,
        in_new_workspace: bool,
        in_report: bool,
    },
    DroppedSidebarFoldersInspected {
        directories: Vec<std::path::PathBuf>,
    },
    ClipboardSyncReceived {
        origin_id: String,
        origin_label: Option<String>,
        content_hash: String,
        text: String,
        byte_length: usize,
        sent_at_ms: u64,
    },
    CheckoutStatus(CheckoutStatus),
    DiffLoaded {
        cwd: String,
        compare: DiffCompare,
        epoch: u64,
        files: Vec<ParsedDiffFile>,
        error: Option<String>,
        /// The lines of the files are there too, not only their names.
        complete: bool,
    },
    DiffListed {
        cwd: String,
        compare: DiffCompare,
        epoch: u64,
        files: Vec<ParsedDiffFile>,
        incremental: bool,
    },
    DiffBodies {
        cwd: String,
        compare: DiffCompare,
        epoch: u64,
        updates: Vec<(String, Vec<DiffHunk>)>,
    },
    DiffFinished {
        cwd: String,
        compare: DiffCompare,
        epoch: u64,
        omitted: Vec<String>,
        error: Option<String>,
    },
    TerminalsListed {
        cwd: Option<String>,
        terminals: Vec<TerminalInfo>,
    },
    /// The daemon cannot reach the terminals of `cwd`.
    TerminalsRefused { cwd: String, error: String },
    TerminalCreated { cwd: String, quick: Option<crate::protocol::QuickTerminalTarget>, installer: Option<String>, result: Result<TerminalInfo, String> },
    TerminalClosed { terminal_id: String, success: bool },
    TerminalFrame { generation: u64, frame: crate::protocol::TerminalFrame },
    TerminalResumed {
        generation: u64,
        stream_epoch: Option<String>,
        stream_offset: Option<u64>,
    },
    TerminalEnded { generation: u64, error: Option<String> },
    PluginsListed(Vec<PluginListItem>),
    PluginCatalogLoaded(Vec<PluginCatalogEntry>),
    PluginLogsLoaded {
        plugin_id: String,
        entries: Vec<PluginLogEntry>,
    },
    ProjectsListed(Vec<ProjectDescriptor>),
    ProjectUpsert(ProjectDescriptor),
    ProjectRemoved(String),
    ProjectIconLoaded {
        project_id: String,
        mime_type: String,
        bytes: Arc<[u8]>,
        color: Option<egui::Color32>,
    },
    ProjectIconCleared(String),
    PluginRpcResponse {
        plugin_id: String,
        method: String,
        refresh_usage: bool,
        output: Value,
    },
    PluginRpcFailed {
        plugin_id: String,
        method: String,
        refresh_usage: bool,
        reason: String,
    },
    CuaPicture {
        call: u64,
        result: Result<crate::cua::Picture, String>,
    },
    /// New dirty-rect patches or cursor sprite decoded into the active VNC mailbox.
    CuaStreamFrame {
        generation: u64,
    },
    /// Lifecycle update for the active VNC/SHM stream (`ready`, error, or fallback).
    CuaStreamStatus {
        generation: u64,
        ready: bool,
        shm: Option<crate::cua::shm::ShmEndpoint>,
        error: Option<String>,
        fallback: bool,
    },
    /// Acknowledgement/error for a pipelined binary `desktop_wire` RPC.
    CuaWireAnswered {
        error: Option<String>,
    },
    PluginCallAnswered {
        plugin_id: String,
        method: String,
        call: u64,
        output: Result<Value, String>,
    },
    PluginSubscription {
        plugin_id: String,
        sub: u64,
        news: PluginNews,
    },
    BoardPrefetched { workspace: String, feed: Option<crate::board::Feed> },
    BoardFeed {
        watch: u64,
        result: Result<crate::board::Feed, String>,
    },
    CuaStatus {
        watch: u64,
        result: Result<crate::cua::CuaStatus, String>,
    },
    ManagerEvent {
        watch: u64,
        result: Result<Value, String>,
    },
    PluginSettingsChanged {
        plugin_id: String,
        settings_id: String,
    },
    PluginNotification(PluginNotification),
    DaemonConfigLoaded(DaemonConfig),
    DaemonConfigSaved { config: DaemonConfig, profiles: bool },
    DaemonConfigSaveFailed {
        profiles: bool,
        error: String,
    },
    PermissionRespondFailed {
        agent_id: String,
        request_id: String,
        error: String,
    },
    WorkspacePinned {
        workspace_id: String,
        pinned: bool,
        pinned_at: Option<String>,
    },
    WorkspacePinFailed {
        workspace_id: String,
        pinned: bool,
        error: String,
    },
    CancelAgentFailed {
        agent_id: String,
        error: String,
    },
    /// Emitted when TP3 delta-resume reconnects without a full agents/workspaces snapshot
    /// so subsystems waiting for directory readiness (`Spydr`, `BugReports`) resume.
    SessionResumed,
    LocalSpeechModelsLoaded(Result<Vec<LocalSpeechModel>, String>),
    LocalSpeechModelActionFailed(String),
    AgentSkillsReconciled { installed: usize },
    /// The daemon took a message, or refused it for the reason in `error`.
    MessageAnswered {
        client_message_id: String,
        /// It waits for the running turn to end.
        queued: bool,
        error: Option<String>,
    },
    /// The daemon answered a provider switch request.
    ProviderSwitchAnswered {
        client_message_id: String,
        queued: bool,
        committed: bool,
        error: Option<String>,
    },
    /// The daemon answered a model, mode, or thinking change request (or the connection dropped).
    AgentControlAnswered {
        request_id: String,
        error: Option<String>,
        notice: Option<String>,
    },
    SchedulesListed(Vec<ScheduleSummary>),
    SchedulesFailed(String),
    /// The editor's schedule was stored, or why not.
    ScheduleSaved(Result<ScheduleSummary, String>),
    ScheduleUpdated {
        schedule: ScheduleSummary,
        runs: Option<Vec<ScheduleRun>>,
    },
    ScheduleDeleted(String),
    ScheduleLogsLoaded {
        schedule_id: String,
        runs: Vec<ScheduleRun>,
    },
    ScheduleLogsFailed {
        schedule_id: String,
        reason: String,
    },
    ScheduleActionFailed {
        schedule_id: String,
        reason: String,
    },
    WorkspaceCreated {
        workspace: WorkspaceDescriptor,
        agent: Option<AgentSnapshot>,
        /// Why the workspace has no agent.
        error: Option<String>,
    },
    /// Neither the workspace nor the agent was made.
    CreateFailed(String),
    ProjectAdded(ProjectDescriptor),
    ProjectAddFailed(String),
    GithubReposLoaded {
        query: String,
        found: Result<Vec<GithubRepoItem>, String>,
    },
    DirectorySuggestionsLoaded {
        query: String,
        found: Result<Vec<String>, String>,
    },
    BranchSuggestionsLoaded {
        cwd: String,
        query: String,
        found: Result<Vec<BranchItem>, String>,
    },
    DictationAck {
        dictation_id: String,
        ack_seq: i64,
    },
    DictationFinishAccepted {
        dictation_id: String,
        timeout_ms: u64,
    },
    DictationPartial {
        dictation_id: String,
        text: String,
    },
    DictationFinal {
        dictation_id: String,
        text: String,
    },
    DictationError {
        dictation_id: String,
        error: String,
        retryable: bool,
    },
    BrowserHostRegistered {
        label: String,
    },
    ErrorBanner(String),
    DaemonGitFailure {
        operation: String,
        git_operation: bool,
        context: String,
        error: String,
    },
}

pub(super) fn emit_uploaded_image_result(
    tx: &Sender<DaemonEvent>,
    ctx: &egui::Context,
    path: String,
    content: String,
    error: Option<String>,
) {
    use base64::Engine as _;
    let (bytes, error) = if let Some(err) = error {
        (None, Some(err))
    } else if content.is_empty() {
        (None, Some("Empty image response".to_owned()))
    } else {
        match base64::engine::general_purpose::STANDARD.decode(content.trim()) {
            Ok(decoded) => (Some(decoded), None),
            Err(err) => (None, Some(format!("Invalid image data: {err}"))),
        }
    };
    emit(tx, ctx, DaemonEvent::UploadedImageLoaded { path, bytes, error });
}

pub(super) fn emit(tx: &Sender<DaemonEvent>, ctx: &egui::Context, ev: DaemonEvent) {
    let _ = tx.send(ev);
    crate::pane::wake_for_events(ctx);
}

/// [`emit`] for all that came at once. It takes one frame.
pub fn deliver(tx: &Sender<DaemonEvent>, ctx: &egui::Context, mut batch: Vec<DaemonEvent>) {
    match batch.len() {
        0 => {}
        1 => emit(tx, ctx, batch.remove(0)),
        _ => emit(tx, ctx, DaemonEvent::Batch(batch)),
    }
}

pub(super) fn emit_timeline_result(
    tx: &Sender<DaemonEvent>,
    ctx: &egui::Context,
    request_id: Option<&str>,
    agent_id: String,
    result: Result<TimelinePage, String>,
) {
    let hover = request_id.is_some_and(|id| id.starts_with("tlhover-"));
    if !hover && let Ok(page) = &result {
        page.prepare_code();
    }
    let event = if let Some(request_id) = request_id.filter(|id| id.starts_with("arenaread-")) {
        DaemonEvent::ArenaRead { request_id: request_id.to_owned(), result }
    } else {
        match result {
            Ok(page) => {
                let prepared = hover.then(|| Box::new(crate::state::AgentTimeline::build_prepared(&agent_id, page.clone())));
                DaemonEvent::TimelineLoaded { agent_id, page, prepared }
            }
            Err(reason) => DaemonEvent::TimelineFailed { agent_id, reason },
        }
    };
    emit(tx, ctx, event);
}
