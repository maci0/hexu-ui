use super::delta::{
    AgentDelta, AgentFastDelta, AgentSnapshotOrDelta, WorkspaceDelta, WorkspaceFastDelta,
    WorkspaceOrDelta,
};
use super::timestamp::{TpTimestamp, TpTimestampRef};
use super::wire::{agent_action, simple_req};
use crate::protocol::{
    AgentMetric, AgentPermissionRequest, AgentSnapshot, AgentUsage, BackgroundWorkItem, FileEntry,
    ProjectDescriptor, ProjectPlacement, TimelineCursor, TimelineEntryPayload, TimelineItem,
    WorkspaceDescriptor, WorkspaceDiffStat,
};
use serde_json::Value;
use std::sync::Arc;

#[derive(Debug)]
pub enum TpStreamEvent {
    Timeline(TimelineItem),
    PermissionRequested(AgentPermissionRequest),
    PermissionResolved(String),
    Other(Value),
}

#[derive(Debug)]
pub enum TpInboundMessage {
    Pong {
        request_id: Arc<str>,
        client_sent_at: u64,
        server_timestamp: u64,
    },
    /// Live text delta (or TP3 fused stream run) sharing unchanged metadata via `Arc<str>`.
    AgentStreamText {
        agent_id: Arc<str>,
        timestamp: TpTimestamp,
        epoch: Arc<str>,
        seq: Option<u64>,
        kind: u8,
        message_id: Option<Arc<str>>,
        client_message_id: Option<String>,
        text: String,
        turn_metrics: Vec<AgentMetric>,
    },
    AgentStream {
        agent_id: String,
        timestamp: String,
        cursor: Option<TimelineCursor>,
        event: Box<TpStreamEvent>,
        turn_metrics: Vec<AgentMetric>,
    },
    /// TP3 coalesced PTY terminal output embedded in a super-frame.
    TerminalOutput {
        slot: u8,
        data: Vec<u8>,
    },
    /// TP3 embedded hexu binary frame (terminal control or diff stream).
    RawBinary(Vec<u8>),
    /// TP3 native `agent_stream` `turn_completed` metrics event.
    TurnCompleted {
        agent_id: Arc<str>,
        timestamp: TpTimestamp,
        turn_id: Option<String>,
        turn_metrics: Vec<AgentMetric>,
    },
    /// TP3 daemon journal checkpoint for transient reconnect delta resync.
    JournalSync(u64),
    /// TP3 native binary diff chunk payload.
    DiffChunk {
        path: String,
        hunks: Vec<u8>,
        done: bool,
    },
    /// TP3 native `agent.queue.update` payload.
    QueueUpdate(Value),
    AgentUpsert {
        agent: Box<AgentSnapshot>,
        project: Option<Box<ProjectPlacement>>,
        is_status: bool,
    },
    AgentFastDelta(AgentFastDelta),
    AgentDelta(Box<AgentDelta>),
    AgentRemove(String),
    WorkspaceUpsert(Box<WorkspaceDescriptor>),
    WorkspaceFastDelta(WorkspaceFastDelta),
    WorkspaceDelta(Box<WorkspaceDelta>),
    WorkspaceRemove {
        id: String,
        empty_project: Option<Box<ProjectDescriptor>>,
        removed_project_id: Option<String>,
    },
    FetchAgentsResponse {
        request_id: Option<String>,
        subscription_id: Option<String>,
        error: Option<String>,
        entries: Vec<AgentSnapshotOrDelta>,
    },
    FetchWorkspacesResponse {
        request_id: Option<String>,
        subscription_id: Option<String>,
        error: Option<String>,
        workspaces: Vec<WorkspaceOrDelta>,
        empty_projects: Vec<ProjectDescriptor>,
    },
    FetchTimelineResponse {
        request_id: Option<String>,
        agent_id: String,
        is_before: bool,
        is_after: bool,
        reset: bool,
        has_older: bool,
        has_newer: bool,
        window_max_seq: Option<u64>,
        error: Option<String>,
        start: Option<TimelineCursor>,
        end: Option<TimelineCursor>,
        entries: Vec<TimelineEntryPayload>,
    },
    FileExplorerResponse {
        request_id: Option<String>,
        cwd: String,
        path: String,
        is_file: bool,
        error: Option<String>,
        content: String,
        entries: Vec<FileEntry>,
    },
    ProjectsList {
        request_id: String,
        projects: Vec<ProjectDescriptor>,
    },
    SendMessageResponse {
        request_id: String,
        accepted: bool,
        refused: bool,
        delivery_status: Option<String>,
        error: Option<String>,
    },
    SubscriptionResponse {
        /// 0 = timeline, 1 = events, 2 = browser_host
        kind: u8,
        request_id: Option<String>,
        subscription_id: Option<String>,
        error: Option<String>,
    },
    TimelineInvalidate {
        agent_id: String,
        is_rewind: bool,
    },
    RpcError {
        request_id: Option<String>,
        error: String,
        code: Option<String>,
    },
    BackgroundWork {
        agent_id: String,
        items: Vec<BackgroundWorkItem>,
    },
    GenericSession {
        msg_type: String,
        payload: Value,
    },
    GenericTop(Value),
}

/// Zero-allocation borrowed view for hot streaming/delta messages passed to
/// `TurbopaseoClientSession::decode_frame_ref`. Cold/bulk messages fall back to `Owned`.
#[derive(Debug)]
pub enum TpInboundRef<'a> {
    Pong {
        request_id: &'a str,
        client_sent_at: u64,
        server_timestamp: u64,
    },
    AgentStreamText {
        agent_id: &'a str,
        timestamp: TpTimestampRef<'a>,
        epoch: &'a str,
        seq: Option<u64>,
        kind: u8,
        message_id: Option<&'a str>,
        client_message_id: Option<&'a str>,
        text: &'a str,
    },
    AgentFastDelta {
        id: &'a str,
        is_status: bool,
        updated_at: Option<TpTimestampRef<'a>>,
        status: Option<&'a str>,
        last_usage: Option<AgentUsage>,
        waiting_on: Option<usize>,
        requires_attention: Option<bool>,
    },
    WorkspaceFastDelta {
        id: &'a str,
        status: Option<&'a str>,
        activity_at: Option<TpTimestampRef<'a>>,
        updated_at: Option<TpTimestampRef<'a>>,
        diff_stat: Option<WorkspaceDiffStat>,
    },
    TerminalOutput {
        slot: u8,
        data: &'a [u8],
    },
    RawBinary(&'a [u8]),
    JournalSync(u64),
    DiffChunk {
        path: &'a str,
        hunks: &'a [u8],
        done: bool,
    },
    Owned(TpInboundMessage),
}

/// Typed outbound C2S operation for zero-double-JSON batching on desktop/mobile clients.
#[derive(Clone, Debug)]
pub enum TpC2sOp {
    Ping {
        request_id: String,
        client_sent_at: u64,
    },
    Heartbeat {
        focused_agent_id: Option<String>,
        app_visible: bool,
        last_activity_at: String,
    },
    PingHeartbeat {
        request_id: String,
        client_sent_at: u64,
        focused_agent_id: Option<String>,
        app_visible: bool,
        last_activity_at: Option<String>,
    },
    FetchWorkspaces {
        request_id: String,
    },
    FetchAgents {
        request_id: String,
    },
    FetchArchivedAgents {
        request_id: String,
        cursor: Option<String>,
    },
    SimpleReq {
        kind: u8,
        request_id: String,
    },
    SubscribeTimeline {
        request_id: String,
        agent_ids: Vec<String>,
    },
    FetchTimeline {
        request_id: String,
        agent_id: String,
        direction: u8,
        cursor: Option<TimelineCursor>,
        limit: usize,
        canonical: bool,
    },
    ReleaseSub {
        request_id: String,
        subscription_id: String,
    },
    SetEventSubs {
        request_id: String,
        notifications: bool,
        events: Vec<String>,
    },
    AgentAction {
        action: u8,
        request_id: String,
        agent_id: String,
    },
    TerminalInput {
        terminal_id: String,
        data: String,
    },
    TerminalResize {
        terminal_id: String,
        rows: u16,
        cols: u16,
        claim: bool,
    },
    SetAgentOpt {
        /// 0 = model, 1 = mode, 2 = thinking
        kind: u8,
        request_id: String,
        agent_id: String,
        value: Option<String>,
    },
    WorkspaceAction {
        /// 0 = archive, 1 = pin, 2 = unpin, 3 = force archive
        kind: u8,
        request_id: String,
        workspace_id: String,
    },
    SendMessage {
        request_id: String,
        agent_id: String,
        text: String,
        message_id: String,
        active_turn_behavior: String,
        images: Vec<(String, String)>,
    },
    FileExplorer {
        request_id: String,
        cwd: String,
        path: Option<String>,
        is_file: bool,
    },
    RawJson(String),
}

impl TpC2sOp {
    /// Serialize to a legacy JSON text frame (used only when connected to non-TP daemons).
    pub fn to_legacy_json(&self) -> String {
        match self {
            Self::Ping { request_id, client_sent_at } => {
                crate::protocol::build_session_ping(request_id, *client_sent_at)
            }
            Self::Heartbeat { focused_agent_id, app_visible, last_activity_at } => {
                crate::protocol::build_heartbeat(
                    focused_agent_id.as_deref(),
                    *app_visible,
                    last_activity_at,
                )
            }
            Self::PingHeartbeat { request_id, client_sent_at, .. } => {
                crate::protocol::build_session_ping(request_id, *client_sent_at)
            }
            Self::FetchWorkspaces { request_id } => crate::protocol::build_fetch_workspaces(request_id),
            Self::FetchAgents { request_id } => crate::protocol::build_fetch_agents(request_id),
            Self::FetchArchivedAgents { request_id, cursor } => {
                crate::protocol::build_fetch_archived_agents(request_id, cursor.as_deref())
            }
            Self::SimpleReq { kind, request_id } => match *kind {
                simple_req::PROJECT_LIST => crate::protocol::build_project_list(request_id),
                simple_req::GET_PROVIDERS_SNAPSHOT => crate::protocol::build_get_providers_snapshot(request_id),
                simple_req::DAEMON_GET_STATUS => crate::protocol::build_daemon_get_status(request_id),
                simple_req::GET_DAEMON_CONFIG => crate::protocol::build_get_daemon_config(request_id),
                simple_req::PLUGIN_LIST => crate::protocol::build_plugin_list(request_id),
                simple_req::PLUGIN_CATALOG_GET => crate::protocol::build_plugin_catalog_get(request_id),
                simple_req::SCHEDULE_LIST => crate::protocol::build_schedule_list(request_id),
                _ => crate::protocol::build_daemon_get_status(request_id),
            },
            Self::SubscribeTimeline { request_id, agent_ids } => {
                crate::protocol::build_subscribe_timeline(request_id, agent_ids)
            }
            Self::FetchTimeline { request_id, agent_id, direction, cursor, limit, canonical } => {
                let lim = *limit as u32;
                if *canonical {
                    crate::protocol::build_fetch_timeline(request_id, agent_id, cursor.as_ref(), lim)
                } else if *direction == 2 {
                    crate::protocol::build_read_history(request_id, agent_id, cursor.as_ref(), lim)
                } else {
                    crate::protocol::build_read_history(request_id, agent_id, None, lim)
                }
            }
            Self::ReleaseSub { request_id, subscription_id } => {
                crate::protocol::build_release_subscription(request_id, subscription_id)
            }
            Self::SetEventSubs { request_id, notifications, .. } => {
                crate::protocol::build_set_event_subscriptions(request_id, *notifications)
            }
            Self::AgentAction { action, request_id, agent_id } => match *action {
                agent_action::CLEAR_ATTENTION => crate::protocol::build_clear_attention(agent_id),
                agent_action::CANCEL => crate::protocol::build_cancel_agent(request_id, agent_id),
                agent_action::ARCHIVE => crate::protocol::build_archive_agent(request_id, agent_id),
                agent_action::DELETE => crate::protocol::build_delete_agent(request_id, agent_id),
                _ => crate::protocol::build_reload_agent(request_id, agent_id),
            },
            Self::TerminalInput { terminal_id, data } => {
                crate::protocol::build_terminal_input(terminal_id, data)
            }
            Self::TerminalResize { terminal_id, rows, cols, claim } => {
                crate::protocol::build_terminal_resize(terminal_id, *rows, *cols, *claim)
            }
            Self::SetAgentOpt { kind, request_id, agent_id, value } => match *kind {
                0 => crate::protocol::build_set_model(request_id, agent_id, value.as_deref()),
                1 => crate::protocol::build_set_mode(request_id, agent_id, value.as_deref().unwrap_or("")),
                _ => crate::protocol::build_set_thinking(request_id, agent_id, value.as_deref()),
            },
            Self::WorkspaceAction { kind, request_id, workspace_id } => match *kind {
                0 => crate::protocol::build_archive_workspace(request_id, workspace_id),
                1 => crate::protocol::build_set_workspace_pin(request_id, workspace_id, true),
                2 => crate::protocol::build_set_workspace_pin(request_id, workspace_id, false),
                _ => serde_json::json!({
                    "type": "session",
                    "message": {
                        "type": "archive_workspace_request",
                        "requestId": request_id,
                        "workspaceId": workspace_id,
                        "force": true
                    }
                })
                .to_string(),
            },
            Self::SendMessage {
                request_id,
                agent_id,
                text,
                message_id,
                active_turn_behavior,
                images,
            } => {
                let mut msg = serde_json::json!({
                    "type": "send_agent_message_request",
                    "requestId": request_id,
                    "agentId": agent_id,
                    "text": text,
                    "messageId": message_id,
                    "activeTurnBehavior": active_turn_behavior
                });
                if !images.is_empty() {
                    let arr: Vec<Value> = images
                        .iter()
                        .map(|(mime, data)| serde_json::json!({ "data": data, "mimeType": mime }))
                        .collect();
                    msg["images"] = Value::Array(arr);
                }
                serde_json::json!({ "type": "session", "message": msg }).to_string()
            }
            Self::FileExplorer { request_id, cwd, path, is_file } => {
                if *is_file {
                    serde_json::json!({
                        "type": "session",
                        "message": {
                            "type": "file_explorer_request",
                            "requestId": request_id,
                            "cwd": cwd,
                            "path": path.as_deref().unwrap_or(""),
                            "mode": "file",
                            "maxBytes": 262144
                        }
                    })
                    .to_string()
                } else {
                    let mut msg = serde_json::json!({
                        "type": "file_explorer_request",
                        "requestId": request_id,
                        "cwd": cwd,
                        "mode": "list"
                    });
                    if let Some(p) = path.as_deref()
                        && !p.is_empty()
                    {
                        msg["path"] = serde_json::json!(p);
                    }
                    serde_json::json!({ "type": "session", "message": msg }).to_string()
                }
            }
            Self::RawJson(s) => s.clone(),
        }
    }
}
