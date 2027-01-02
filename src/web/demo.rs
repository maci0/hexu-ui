//! In-memory simulated Hexu server driving the real desktop `AppState` via `UiCommand` and
//! `DaemonEvent` for the interactive `?demo` browser experience.

use crate::ask::{Ask, RenameTarget};
use crate::board::{Feed as BoardFeed, Member as BoardMember, Post as BoardPost};
use crate::client::{
    ArchiveTarget, DaemonEvent, ExplorerPrefetchResult, LiveItem, TimelinePage, TurnOutcome,
    UiCommand,
};
use crate::protocol::{
    AgentMode, AgentModelDefinition, AgentPermissionRequest, AgentSnapshot, AgentUsage,
    CheckoutStatus, DiffCompare, DiffHunk, DiffLine, FileEntry, ParsedDiffFile, PermissionAction,
    PermissionAnswer, ProjectDescriptor, ProjectPlacement, ProviderSnapshotEntry, ServerFeatures,
    ServerInfo, ThinkingOption, TimelineCursor, TimelineEntryPayload, TimelineItem, TodoItem,
    ToolCallDetail, WorkspaceDescriptor, WorkspaceDiffStat, WorkspaceSource,
};
use crossbeam_channel::Sender;
use serde_json::{Value, json};
use std::borrow::Cow;
use std::collections::HashMap;

const DEMO_REPO_ROOT: &str = "/workspace/hexu";
const FASTFRAME_ROOT: &str = "/workspace/fastframe";
const SORTIE_ROOT: &str = "/workspace/sortie";

pub struct DemoBackend {
    workspaces: Vec<WorkspaceDescriptor>,
    projects: Vec<ProjectDescriptor>,
    agents: Vec<AgentSnapshot>,
    timelines: HashMap<String, Vec<TimelineEntryPayload>>,
    files: HashMap<(String, String), String>,
    next_seq: u64,
    next_agent_num: u64,
    next_workspace_num: u64,
    board_posts: Vec<BoardPost>,
    board_pinned_ids: Vec<u64>,
    next_board_post_id: u64,
    board_watch: Option<(u64, String)>,
}

impl DemoBackend {
    pub fn new() -> Self {
        let mut demo = Self {
            workspaces: seed_workspaces(),
            projects: seed_projects(),
            agents: seed_agents(),
            timelines: HashMap::new(),
            files: seed_files(),
            next_seq: 200,
            next_agent_num: 7,
            next_workspace_num: 4,
            board_posts: seed_board_posts(),
            board_pinned_ids: vec![1],
            next_board_post_id: 3,
            board_watch: None,
        };
        demo.seed_timelines();
        demo
    }

    pub fn initial_agent_id(&self) -> Option<String> {
        self.agents.first().map(|a| a.id.clone())
    }

    /// Emits the initial server handshake, providers, workspaces, agents, and primary timeline.
    pub fn emit_bootstrap(&self, tx: &Sender<DaemonEvent>, ctx: &egui::Context) {
        let pkg_ver = env!("CARGO_PKG_VERSION");
        let info = ServerInfo {
            server_id: "demo-hexu-ui-web".to_owned(),
            hostname: "hexu-demo".to_owned(),
            version: format!("{pkg_ver}-hexu-demo"),
            hexu_tag: Some(format!("v{pkg_ver}-hexu-demo")),
            machine_kind: Some("browser-wasm".to_owned()),
            desktop_managed: false,
            password_configured: false,
            features: ServerFeatures {
                plugin_registry: true,
                workspace_board: true,
                workspace_board_pins: true,
                workspace_board_threads: true,
                provider_switching: true,
                imperative_provider_switch: true,
                agent_message_queue: true,
                ..Default::default()
            },
            tp3_shm: None,
        };
        let _ = tx.send(DaemonEvent::Connected(info));
        let _ = tx.send(DaemonEvent::ProvidersSnapshot(seed_providers()));
        let _ = tx.send(DaemonEvent::ProjectsListed(self.projects.clone()));
        let _ = tx.send(DaemonEvent::WorkspacesSnapshot {
            workspaces: self.workspaces.clone(),
            empty_projects: Vec::new(),
        });
        let agents_with_placement: Vec<_> = self
            .agents
            .iter()
            .cloned()
            .map(|a| {
                let placement = placement_for_cwd(&a.cwd);
                (a, Some(placement))
            })
            .collect();
        let _ = tx.send(DaemonEvent::AgentsSnapshot(agents_with_placement));
        if let Some(first_id) = self.initial_agent_id() {
            let page = self.timeline_page(&first_id);
            let _ = tx.send(DaemonEvent::TimelineLoaded {
                agent_id: first_id,
                page,
                prepared: None,
            });
        }
        let _ = tx.send(DaemonEvent::CheckoutStatus(checkout_for(DEMO_REPO_ROOT)));
        let _ = tx.send(DaemonEvent::DiffLoaded {
            cwd: DEMO_REPO_ROOT.to_owned(),
            compare: DiffCompare::uncommitted(),
            epoch: 1,
            files: demo_diffs(DEMO_REPO_ROOT),
            error: None,
            complete: true,
        });
        let _ = tx.send(DaemonEvent::FileListLoaded {
            cwd: DEMO_REPO_ROOT.to_owned(),
            path: String::new(),
            entries: demo_entries(DEMO_REPO_ROOT, ""),
            error: None,
        });
        ctx.request_repaint();
    }

    pub fn handle_command(
        &mut self,
        cmd: UiCommand,
        tx: &Sender<DaemonEvent>,
        ctx: &egui::Context,
    ) {
        match cmd {
            UiCommand::RefreshAll => {
                self.emit_bootstrap(tx, ctx);
            }
            UiCommand::FetchTimeline { agent_id, .. } => {
                let page = self.timeline_page(&agent_id);
                let _ = tx.send(DaemonEvent::TimelineLoaded {
                    agent_id,
                    page,
                    prepared: None,
                });
                ctx.request_repaint();
            }
            UiCommand::SendMessage {
                agent_id,
                text,
                client_message_id,
                ..
            } => {
                let _ = tx.send(DaemonEvent::MessageAnswered {
                    client_message_id: client_message_id.clone(),
                    queued: false,
                    error: None,
                });
                let ts = now_iso();
                let user_seq = self.alloc_seq();
                let user_item = TimelineItem::UserMessage {
                    text: text.clone(),
                    message_id: Some(format!("msg-{user_seq}")),
                    client_message_id: Some(client_message_id),
                    images: Vec::new(),
                };
                self.push_live(&agent_id, user_item, &ts, user_seq, tx);

                // Emit a concise tool call + interactive markdown reply.
                let tool_seq = self.alloc_seq();
                let tool_item = TimelineItem::ToolCall {
                    name: "Read".to_owned(),
                    call_id: format!("call-demo-{tool_seq}"),
                    status: "completed".to_owned(),
                    mcp: None,
                    detail: Some(ToolCallDetail {
                        kind: "read".to_owned(),
                        file_path: Some("hexu-ui/src/web/app.rs".to_owned()),
                        output: Some("Verified real desktop render_app() running in WebAssembly."
                            .to_owned()),
                        ..Default::default()
                    }),
                    error: None,
                    metadata: None,
                };
                self.push_live(&agent_id, tool_item, &ts, tool_seq, tx);

                let reply_seq = self.alloc_seq();
                let reply_text = build_demo_reply(&text);
                let reply_item = TimelineItem::AssistantMessage {
                    text: reply_text,
                    message_id: Some(format!("msg-{reply_seq}")),
                };
                self.push_live(&agent_id, reply_item, &ts, reply_seq, tx);
                let _ = tx.send(DaemonEvent::TurnEnded {
                    agent_id: agent_id.clone(),
                    outcome: TurnOutcome::Completed,
                });
                if let Some(agent) = self.agents.iter_mut().find(|a| a.id == agent_id) {
                    agent.updated_at = Some(ts);
                    agent.status = "idle".to_owned();
                    let snap = agent.clone();
                    let placement = placement_for_cwd(&snap.cwd);
                    let _ = tx.send(DaemonEvent::AgentUpsert(snap, Some(placement)));
                }
                ctx.request_repaint();
            }
            UiCommand::RespondPermission {
                agent_id,
                request_id,
                answer,
            } => {
                let allowed = matches!(answer, PermissionAnswer::Allow { .. });
                if let Some(agent) = self.agents.iter_mut().find(|a| a.id == agent_id) {
                    if let Some(perms) = &mut agent.pending_permissions {
                        perms.retain(|p| p.id != request_id);
                    }
                    agent.status = "idle".to_owned();
                    let snap = agent.clone();
                    let placement = placement_for_cwd(&snap.cwd);
                    let _ = tx.send(DaemonEvent::AgentUpsert(snap, Some(placement)));
                }
                let _ = tx.send(DaemonEvent::PermissionResolved {
                    agent_id: agent_id.clone(),
                    request_id,
                });
                let seq = self.alloc_seq();
                let ts = now_iso();
                let msg = if allowed {
                    "Permission approved. Ran `make web`: WebGL2 bundle passed with **0 console errors** and sub-millisecond idle frames."
                } else {
                    "Permission denied. Skipped the command and kept the working tree clean."
                };
                self.push_live(
                    &agent_id,
                    TimelineItem::AssistantMessage {
                        text: msg.to_owned(),
                        message_id: Some(format!("msg-{seq}")),
                    },
                    &ts,
                    seq,
                    tx,
                );
                let _ = tx.send(DaemonEvent::TurnEnded {
                    agent_id,
                    outcome: TurnOutcome::Completed,
                });
                ctx.request_repaint();
            }
            UiCommand::CreateAgent(params) => {
                let id = format!("ag-demo-{}", self.next_agent_num);
                self.next_agent_num += 1;
                let cwd = if params.cwd.trim().is_empty() {
                    DEMO_REPO_ROOT.to_owned()
                } else {
                    params.cwd.clone()
                };
                let ws_id = params.workspace_id.clone().or_else(|| {
                    self.workspaces
                        .iter()
                        .find(|w| w.workspace_directory.as_deref() == Some(cwd.as_str()))
                        .map(|w| w.id.clone())
                });
                let ts = now_iso();
                let snap = AgentSnapshot {
                    id: id.clone(),
                    provider: params.provider.clone(),
                    cwd: cwd.clone(),
                    workspace_id: ws_id,
                    model: params
                        .model
                        .clone()
                        .or_else(|| Some(default_model_for_provider(&params.provider).to_owned())),
                    status: "idle".to_owned(),
                    title: params
                        .title
                        .clone()
                        .or_else(|| Some("New browser demo agent".to_owned())),
                    created_at: Some(ts.clone()),
                    updated_at: Some(ts.clone()),
                    current_mode_id: params.mode_id.clone().or_else(|| Some("code".to_owned())),
                    available_modes: Some(default_modes()),
                    ..Default::default()
                };
                self.agents.push(snap.clone());
                let seq = self.alloc_seq();
                self.timelines.insert(
                    id.clone(),
                    vec![TimelineEntryPayload {
                        provider: snap.provider.clone(),
                        item: TimelineItem::AssistantMessage {
                            text: "Ready in browser demo mode. Ask anything, or switch themes from **Settings -> Appearance** or the **Command Palette** (`Ctrl+K` / `Cmd+K`).".to_owned(),
                            message_id: Some(format!("msg-{seq}")),
                        },
                        turn_id: Some(format!("turn-{seq}")),
                        timestamp: ts,
                        seq_start: seq,
                        seq_end: seq,
                        turn_metrics: Vec::new(),
                    }],
                );
                let placement = placement_for_cwd(&snap.cwd);
                let _ = tx.send(DaemonEvent::AgentUpsert(snap.clone(), Some(placement)));
                let _ = tx.send(DaemonEvent::AgentCreated {
                    agent: snap,
                    error: None,
                });
                ctx.request_repaint();
            }
            UiCommand::CreateWorkspace(params) => {
                let ws_num = self.next_workspace_num;
                self.next_workspace_num += 1;
                let ws_id = format!("wks-demo-{ws_num}");
                let (cwd, branch) = match &params.source {
                    WorkspaceSource::Directory { path, .. } if !path.trim().is_empty() => {
                        (path.clone(), Some("main".to_owned()))
                    }
                    WorkspaceSource::Worktree {
                        cwd,
                        branch_name,
                        ref_name,
                        ..
                    } => (
                        if cwd.trim().is_empty() {
                            DEMO_REPO_ROOT.to_owned()
                        } else {
                            cwd.clone()
                        },
                        branch_name
                            .clone()
                            .or_else(|| ref_name.clone())
                            .or_else(|| Some(format!("demo/workspace-{ws_num}"))),
                    ),
                    _ => (DEMO_REPO_ROOT.to_owned(), Some(format!("demo/workspace-{ws_num}"))),
                };
                let title = params
                    .title
                    .clone()
                    .filter(|t| !t.trim().is_empty())
                    .unwrap_or_else(|| format!("Demo Workspace {ws_num}"));
                let ts = now_iso();
                let placement = placement_for_cwd(&cwd);
                let workspace = WorkspaceDescriptor {
                    id: ws_id.clone(),
                    project_id: placement.project_key.clone(),
                    project_display_name: placement.project_name.clone(),
                    project_root_path: placement.path.clone(),
                    workspace_directory: Some(cwd.clone()),
                    project_kind: Some("git".to_owned()),
                    workspace_kind: "git".to_owned(),
                    name: title.clone(),
                    title: Some(title),
                    branch,
                    status: "active".to_owned(),
                    activity_at: Some(ts.clone()),
                    created_at: Some(ts.clone()),
                    updated_at: Some(ts.clone()),
                    project: Some(placement.clone()),
                    ..Default::default()
                };
                self.workspaces.push(workspace.clone());
                let created_agent = params.agent.map(|agent_params| {
                    let id = format!("ag-demo-{}", self.next_agent_num);
                    self.next_agent_num += 1;
                    let snap = AgentSnapshot {
                        id: id.clone(),
                        provider: agent_params.provider.clone(),
                        cwd: cwd.clone(),
                        workspace_id: Some(ws_id.clone()),
                        model: agent_params.model.clone().or_else(|| {
                            Some(default_model_for_provider(&agent_params.provider).to_owned())
                        }),
                        status: "idle".to_owned(),
                        title: agent_params
                            .title
                            .clone()
                            .or_else(|| Some("Workspace demo agent".to_owned())),
                        created_at: Some(ts.clone()),
                        updated_at: Some(ts.clone()),
                        current_mode_id: agent_params
                            .mode_id
                            .clone()
                            .or_else(|| Some("code".to_owned())),
                        available_modes: Some(default_modes()),
                        ..Default::default()
                    };
                    self.agents.push(snap.clone());
                    let seq = self.alloc_seq();
                    self.timelines.insert(
                        id,
                        vec![TimelineEntryPayload {
                            provider: snap.provider.clone(),
                            item: TimelineItem::AssistantMessage {
                                text: "Workspace created in browser demo mode.".to_owned(),
                                message_id: Some(format!("msg-{seq}")),
                            },
                            turn_id: Some(format!("turn-{seq}")),
                            timestamp: ts.clone(),
                            seq_start: seq,
                            seq_end: seq,
                            turn_metrics: Vec::new(),
                        }],
                    );
                    let _ = tx.send(DaemonEvent::AgentUpsert(snap.clone(), Some(placement)));
                    snap
                });
                let _ = tx.send(DaemonEvent::WorkspaceUpsert(workspace.clone()));
                let _ = tx.send(DaemonEvent::WorkspaceCreated {
                    workspace,
                    agent: created_agent,
                    error: None,
                });
                ctx.request_repaint();
            }
            UiCommand::ClearAttention { agent_id } => {
                if let Some(agent) = self.agents.iter_mut().find(|a| a.id == agent_id) {
                    agent.requires_attention = Some(false);
                    agent.attention_reason = None;
                    let snap = agent.clone();
                    let placement = placement_for_cwd(&snap.cwd);
                    let _ = tx.send(DaemonEvent::AgentUpsert(snap, Some(placement)));
                    ctx.request_repaint();
                }
            }
            UiCommand::CancelAgent { agent_id } => {
                if let Some(agent) = self.agents.iter_mut().find(|a| a.id == agent_id) {
                    agent.status = "idle".to_owned();
                    agent.updated_at = Some(now_iso());
                    let snap = agent.clone();
                    let placement = placement_for_cwd(&snap.cwd);
                    let _ = tx.send(DaemonEvent::AgentUpsert(snap, Some(placement)));
                }
                let _ = tx.send(DaemonEvent::TurnEnded {
                    agent_id,
                    outcome: TurnOutcome::Canceled,
                });
                ctx.request_repaint();
            }
            UiCommand::DeleteAgent { agent_id } => {
                self.agents.retain(|a| a.id != agent_id);
                self.timelines.remove(&agent_id);
                let _ = tx.send(DaemonEvent::AgentRemove(agent_id));
                ctx.request_repaint();
            }
            UiCommand::Archive(target) => {
                if let ArchiveTarget::Agent(id) = &target {
                    self.agents.retain(|a| a.id != *id);
                    let _ = tx.send(DaemonEvent::AgentRemove(id.clone()));
                }
                let _ = tx.send(DaemonEvent::ArchiveAnswered {
                    target,
                    result: Ok(()),
                });
                ctx.request_repaint();
            }
            UiCommand::SetWorkspacePin {
                workspace_id,
                pinned,
            } => {
                if let Some(ws) = self.workspaces.iter_mut().find(|w| w.id == workspace_id) {
                    ws.pinned_at = pinned.then(now_iso);
                    let _ = tx.send(DaemonEvent::WorkspaceUpsert(ws.clone()));
                    ctx.request_repaint();
                }
            }
            UiCommand::SetModel {
                agent_id, model_id, ..
            } => {
                if let Some(agent) = self.agents.iter_mut().find(|a| a.id == agent_id) {
                    agent.model = model_id;
                    let snap = agent.clone();
                    let placement = placement_for_cwd(&snap.cwd);
                    let _ = tx.send(DaemonEvent::AgentUpsert(snap, Some(placement)));
                    ctx.request_repaint();
                }
            }
            UiCommand::SetMode {
                agent_id, mode_id, ..
            } => {
                if let Some(agent) = self.agents.iter_mut().find(|a| a.id == agent_id) {
                    agent.current_mode_id = Some(mode_id);
                    let snap = agent.clone();
                    let placement = placement_for_cwd(&snap.cwd);
                    let _ = tx.send(DaemonEvent::AgentUpsert(snap, Some(placement)));
                    ctx.request_repaint();
                }
            }
            UiCommand::SetThinking {
                agent_id,
                thinking_option_id,
                ..
            } => {
                if let Some(agent) = self.agents.iter_mut().find(|a| a.id == agent_id) {
                    agent.thinking_option_id = thinking_option_id.clone();
                    agent.effective_thinking_option_id = thinking_option_id;
                    let snap = agent.clone();
                    let placement = placement_for_cwd(&snap.cwd);
                    let _ = tx.send(DaemonEvent::AgentUpsert(snap, Some(placement)));
                    ctx.request_repaint();
                }
            }
            UiCommand::PrefetchFilesRoot(cwd) => {
                let entries = demo_entries(&cwd, "");
                let _ = tx.send(DaemonEvent::PrefetchedFilesRoot {
                    cwd,
                    entries,
                    error: None,
                });
                ctx.request_repaint();
            }
            UiCommand::ListFiles { cwd, path } => {
                let rel = path.unwrap_or_default();
                let entries = demo_entries(&cwd, &rel);
                let _ = tx.send(DaemonEvent::FileListLoaded {
                    cwd,
                    path: rel,
                    entries,
                    error: None,
                });
                ctx.request_repaint();
            }
            UiCommand::ReadFile {
                request_id,
                cwd,
                path,
            } => {
                let content = self
                    .files
                    .get(&(cwd.clone(), path.clone()))
                    .or_else(|| self.files.get(&(DEMO_REPO_ROOT.to_owned(), path.clone())))
                    .cloned()
                    .unwrap_or_else(|| {
                        format!("// Demo preview for `{path}`\n// Connect a live Hexu server to browse local repositories.\n")
                    });
                let _ = tx.send(DaemonEvent::FileContentLoaded {
                    request_id: Some(request_id),
                    cwd,
                    path,
                    content,
                    error: None,
                });
                ctx.request_repaint();
            }
            UiCommand::PrefetchExplorer {
                id,
                cwd,
                path,
                directory,
            } => {
                let result = if directory {
                    Some(ExplorerPrefetchResult::Directory(demo_entries(&cwd, &path)))
                } else {
                    let content = self
                        .files
                        .get(&(cwd.clone(), path.clone()))
                        .or_else(|| self.files.get(&(DEMO_REPO_ROOT.to_owned(), path.clone())))
                        .cloned()
                        .unwrap_or_else(|| format!("// Demo preview for `{path}`\n"));
                    Some(ExplorerPrefetchResult::Text(content))
                };
                let _ = tx.send(DaemonEvent::ExplorerPrefetched { id, result });
                ctx.request_repaint();
            }
            UiCommand::FetchCheckoutStatus { cwd } => {
                let _ = tx.send(DaemonEvent::CheckoutStatus(checkout_for(&cwd)));
                ctx.request_repaint();
            }
            UiCommand::FetchDiff {
                cwd,
                compare,
                epoch,
                ..
            } => {
                let _ = tx.send(DaemonEvent::DiffLoaded {
                    cwd: cwd.clone(),
                    compare,
                    epoch,
                    files: demo_diffs(&cwd),
                    error: None,
                    complete: true,
                });
                ctx.request_repaint();
            }
            UiCommand::WatchBoard(watch_target) => {
                self.board_watch = watch_target.clone();
                if let Some((watch, _workspace)) = watch_target {
                    let _ = tx.send(DaemonEvent::BoardFeed {
                        watch,
                        result: Ok(self.board_feed()),
                    });
                    ctx.request_repaint();
                }
            }
            UiCommand::PrefetchBoard(workspace) => {
                let _ = tx.send(DaemonEvent::BoardPrefetched {
                    workspace,
                    feed: Some(self.board_feed()),
                });
                ctx.request_repaint();
            }
            UiCommand::PluginCall {
                plugin_id,
                method,
                input,
                call,
            } => {
                let output = self.handle_plugin_call(&plugin_id, &method, &input, tx);
                let _ = tx.send(DaemonEvent::PluginCallAnswered {
                    plugin_id,
                    method,
                    call,
                    output,
                });
                ctx.request_repaint();
            }
            UiCommand::ListArchivedAgents { .. } => {
                let _ = tx.send(DaemonEvent::ArchivedAgentsListed {
                    list: Vec::new(),
                    is_last: true,
                });
                ctx.request_repaint();
            }
            UiCommand::PluginList => {
                let _ = tx.send(DaemonEvent::PluginsListed(Vec::new()));
                ctx.request_repaint();
            }
            UiCommand::Ask(ask) => {
                self.handle_ask(&ask, tx);
                let _ = tx.send(DaemonEvent::Answered {
                    ask,
                    output: Ok(json!({ "ok": true, "demo": true })),
                });
                ctx.request_repaint();
            }
            _ => {}
        }
    }

    fn handle_plugin_call(
        &mut self,
        plugin_id: &str,
        method: &str,
        input: &Value,
        tx: &Sender<DaemonEvent>,
    ) -> Result<Value, String> {
        if plugin_id != crate::board::PLUGIN {
            return Err("This plugin action requires a live Hexu server.".to_owned());
        }
        match method {
            "post" => {
                let text = input
                    .get("text")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or_default();
                if text.is_empty() {
                    return Err("Post text cannot be empty.".to_owned());
                }
                let parent_id = input.get("parentId").and_then(Value::as_u64);
                let id = self.next_board_post_id;
                self.next_board_post_id += 1;
                let ts = now_iso();
                let clock = ts
                    .get(11..16)
                    .map(str::to_owned)
                    .unwrap_or_else(|| "now".to_owned());
                self.board_posts.push(BoardPost {
                    id,
                    time: ts,
                    author: "You".to_owned(),
                    agent_id: None,
                    recipients: vec!["@all".to_owned()],
                    text: text.to_owned(),
                    parent_id,
                    kind: None,
                    swarm_seq: None,
                    swarm_id: None,
                    swarm_thread_id: None,
                    at: None,
                    clock,
                    rich_body: None,
                });
                if let Some((watch, _)) = self.board_watch {
                    let _ = tx.send(DaemonEvent::BoardFeed {
                        watch,
                        result: Ok(self.board_feed()),
                    });
                }
                Ok(json!({ "ok": true, "post": { "id": id } }))
            }
            "pin" => {
                let Some(post_id) = input.get("postId").and_then(Value::as_u64) else {
                    return Err("Missing postId.".to_owned());
                };
                let pinned = input.get("pinned").and_then(Value::as_bool).unwrap_or(true);
                if pinned {
                    if !self.board_pinned_ids.contains(&post_id) {
                        self.board_pinned_ids.insert(0, post_id);
                    }
                } else {
                    self.board_pinned_ids.retain(|&id| id != post_id);
                }
                if let Some((watch, _)) = self.board_watch {
                    let _ = tx.send(DaemonEvent::BoardFeed {
                        watch,
                        result: Ok(self.board_feed()),
                    });
                }
                Ok(json!({ "ok": true, "pinnedIds": self.board_pinned_ids }))
            }
            _ => Err("Not available in browser demo mode.".to_owned()),
        }
    }

    fn handle_ask(&mut self, ask: &Ask, tx: &Sender<DaemonEvent>) {
        match ask {
            Ask::Rename { target, name } => {
                let trimmed = name.trim();
                if trimmed.is_empty() {
                    return;
                }
                match target {
                    RenameTarget::Agent(agent_id) => {
                        if let Some(agent) = self.agents.iter_mut().find(|a| a.id == *agent_id) {
                            agent.title = Some(trimmed.to_owned());
                            let snap = agent.clone();
                            let placement = placement_for_cwd(&snap.cwd);
                            let _ = tx.send(DaemonEvent::AgentUpsert(snap, Some(placement)));
                        }
                    }
                    RenameTarget::Workspace(workspace_id) => {
                        if let Some(ws) = self.workspaces.iter_mut().find(|w| w.id == *workspace_id)
                        {
                            ws.title = Some(trimmed.to_owned());
                            let _ = tx.send(DaemonEvent::WorkspaceUpsert(ws.clone()));
                        }
                    }
                    RenameTarget::Terminal(_) => {}
                }
            }
            Ask::MarkWorkspaceRead { workspace_id } => {
                for agent in &mut self.agents {
                    if agent.workspace_id.as_deref() == Some(workspace_id.as_str()) {
                        agent.requires_attention = Some(false);
                        agent.attention_reason = None;
                        let snap = agent.clone();
                        let placement = placement_for_cwd(&snap.cwd);
                        let _ = tx.send(DaemonEvent::AgentUpsert(snap, Some(placement)));
                    }
                }
            }
            Ask::MarkWorkspaceUnread { workspace_id } => {
                if let Some(agent) = self
                    .agents
                    .iter_mut()
                    .find(|a| a.workspace_id.as_deref() == Some(workspace_id.as_str()))
                {
                    agent.requires_attention = Some(true);
                    agent.attention_reason = Some("unread".to_owned());
                    let snap = agent.clone();
                    let placement = placement_for_cwd(&snap.cwd);
                    let _ = tx.send(DaemonEvent::AgentUpsert(snap, Some(placement)));
                }
            }
            _ => {}
        }
    }

    fn alloc_seq(&mut self) -> u64 {
        let seq = self.next_seq;
        self.next_seq += 1;
        seq
    }

    fn push_live(
        &mut self,
        agent_id: &str,
        item: TimelineItem,
        timestamp: &str,
        seq: u64,
        tx: &Sender<DaemonEvent>,
    ) {
        let provider = self
            .agents
            .iter()
            .find(|a| a.id == agent_id)
            .map_or_else(|| "claude".to_owned(), |a| a.provider.clone());
        let entry = TimelineEntryPayload {
            provider,
            item: item.clone(),
            turn_id: Some(format!("turn-{seq}")),
            timestamp: timestamp.to_owned(),
            seq_start: seq,
            seq_end: seq,
            turn_metrics: Vec::new(),
        };
        self.timelines
            .entry(agent_id.to_owned())
            .or_default()
            .push(entry);
        let live = LiveItem::new(
            item,
            timestamp.to_owned(),
            Some(TimelineCursor {
                epoch: "demo-1".to_owned(),
                seq,
            }),
        );
        let _ = tx.send(DaemonEvent::TimelineStreamItem {
            agent_id: agent_id.to_owned(),
            live,
        });
    }

    fn timeline_page(&self, agent_id: &str) -> TimelinePage {
        let entries = self.timelines.get(agent_id).cloned().unwrap_or_default();
        let start = entries.first().map(|e| TimelineCursor {
            epoch: "demo-1".to_owned(),
            seq: e.seq_start,
        });
        let end = entries.last().map(|e| TimelineCursor {
            epoch: "demo-1".to_owned(),
            seq: e.seq_end,
        });
        TimelinePage {
            entries,
            is_older: false,
            start,
            end,
            has_older: false,
        }
    }

    fn board_feed(&self) -> BoardFeed {
        BoardFeed {
            posts: self.board_posts.clone(),
            members: vec![
                BoardMember {
                    id: "ag-wasm-renderer".to_owned(),
                    name: "WASM Renderer".to_owned(),
                    handle: "wasm".to_owned(),
                    status: "idle".to_owned(),
                    role: Some("WebAssembly Engineer".to_owned()),
                    model: Some("claude-sonnet-4-5".to_owned()),
                    task: Some("Full desktop hexu in browser".to_owned()),
                    swarm_conversation_id: None,
                    coordinator_agent_id: None,
                },
                BoardMember {
                    id: "ag-theme-shaders".to_owned(),
                    name: "Theme Shaders".to_owned(),
                    handle: "themes".to_owned(),
                    status: "idle".to_owned(),
                    role: Some("UI & Shaders".to_owned()),
                    model: Some("gemini-3-pro".to_owned()),
                    task: Some("Liquid Glass & Aero themes".to_owned()),
                    swarm_conversation_id: None,
                    coordinator_agent_id: None,
                },
                BoardMember {
                    id: "ag-wire-codec".to_owned(),
                    name: "Wire Codec".to_owned(),
                    handle: "wire".to_owned(),
                    status: "idle".to_owned(),
                    role: Some("Protocol".to_owned()),
                    model: Some("gpt-5.3-codex".to_owned()),
                    task: Some("TP3 delta framing".to_owned()),
                    swarm_conversation_id: None,
                    coordinator_agent_id: None,
                },
            ],
            pinned_ids: Some(self.board_pinned_ids.clone()),
            swarm: None,
            replace: true,
        }
    }

    fn seed_timelines(&mut self) {
        self.timelines.insert(
            "ag-wasm-renderer".to_owned(),
            vec![
                TimelineEntryPayload {
                    provider: "claude".to_owned(),
                    item: TimelineItem::UserMessage {
                        text: "Compile the full desktop `hexu-ui` UI to `wasm32-unknown-unknown` so the browser demo renders the exact same themes, sidebar, timeline, explorer, and widgets as native desktop.".to_owned(),
                        message_id: Some("msg-1".to_owned()),
                        client_message_id: None,
                        images: Vec::new(),
                    },
                    turn_id: Some("turn-1".to_owned()),
                    timestamp: "2026-12-31T04:42:10Z".to_owned(),
                    seq_start: 1,
                    seq_end: 1,
                    turn_metrics: Vec::new(),
                },
                TimelineEntryPayload {
                    provider: "claude".to_owned(),
                    item: TimelineItem::Reasoning {
                        text: "Audit `hexu-ui/Cargo.toml` for native-only dependencies (rusqlite, tokio, ring, arboard, ureq), move them behind `cfg(not(target_arch = \"wasm32\"))`, introduce `crate::time` backed by `web-time`, and drive `AppState` through `UiCommand` / `DaemonEvent` so 100% of `src/ui/` renders untouched.".to_owned(),
                    },
                    turn_id: Some("turn-1".to_owned()),
                    timestamp: "2026-12-31T04:42:14Z".to_owned(),
                    seq_start: 2,
                    seq_end: 2,
                    turn_metrics: Vec::new(),
                },
                TimelineEntryPayload {
                    provider: "claude".to_owned(),
                    item: TimelineItem::Todo {
                        items: vec![
                            TodoItem {
                                text: "Gate native-only crates under cfg(not(target_arch = \"wasm32\"))".to_owned(),
                                completed: true,
                                status: Some("completed".to_owned()),
                            },
                            TodoItem {
                                text: "Route Instant & SystemTime through crate::time (web-time on wasm32)".to_owned(),
                                completed: true,
                                status: Some("completed".to_owned()),
                            },
                            TodoItem {
                                text: "Drive real AppState + render_app via DemoBackend & browser WebSocket".to_owned(),
                                completed: true,
                                status: Some("completed".to_owned()),
                            },
                            TodoItem {
                                text: "Verify Light, Dark, Liquid Glass, and Win2K themes in headless Chromium".to_owned(),
                                completed: false,
                                status: Some("in_progress".to_owned()),
                            },
                        ],
                    },
                    turn_id: Some("turn-1".to_owned()),
                    timestamp: "2026-12-31T04:42:19Z".to_owned(),
                    seq_start: 3,
                    seq_end: 3,
                    turn_metrics: Vec::new(),
                },
                TimelineEntryPayload {
                    provider: "claude".to_owned(),
                    item: TimelineItem::ToolCall {
                        name: "Edit".to_owned(),
                        call_id: "call-1".to_owned(),
                        status: "completed".to_owned(),
                        mcp: None,
                        detail: Some(ToolCallDetail {
                            kind: "edit".to_owned(),
                            file_path: Some("hexu-ui/src/time.rs".to_owned()),
                            unified_diff: Some("@@ -0,0 +1,5 @@\n+#[cfg(not(target_arch = \"wasm32\"))]\n+pub use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};\n+\n+#[cfg(target_arch = \"wasm32\")]\n+pub use web_time::{Duration, Instant, SystemTime, UNIX_EPOCH};\n".to_owned()),
                            ..Default::default()
                        }),
                        error: None,
                        metadata: None,
                    },
                    turn_id: Some("turn-1".to_owned()),
                    timestamp: "2026-12-31T04:42:28Z".to_owned(),
                    seq_start: 4,
                    seq_end: 4,
                    turn_metrics: Vec::new(),
                },
                TimelineEntryPayload {
                    provider: "claude".to_owned(),
                    item: TimelineItem::ToolCall {
                        name: "Bash".to_owned(),
                        call_id: "call-2".to_owned(),
                        status: "completed".to_owned(),
                        mcp: None,
                        detail: Some(ToolCallDetail {
                            kind: "shell".to_owned(),
                            command: Some("cargo check --manifest-path hexu-ui/Cargo.toml --target wasm32-unknown-unknown --locked".to_owned()),
                            output: Some("    Checking hexu-ui (hexu-ui)\n    Finished `dev` profile [unoptimized + debuginfo] target(s) in 14.2s".to_owned()),
                            ..Default::default()
                        }),
                        error: None,
                        metadata: None,
                    },
                    turn_id: Some("turn-1".to_owned()),
                    timestamp: "2026-12-31T04:42:40Z".to_owned(),
                    seq_start: 5,
                    seq_end: 5,
                    turn_metrics: Vec::new(),
                },
                TimelineEntryPayload {
                    provider: "claude".to_owned(),
                    item: TimelineItem::AssistantMessage {
                        text: format!(
                            "## Full Desktop hexu Running in WebAssembly\n\nYou are looking at the **real desktop `hexu-ui` Rust/egui UI** compiled directly to `wasm32-unknown-unknown`, not a mock shell.\n\n- **All {} built-in themes** work live: open **Settings -> Appearance** or press `Ctrl+K` / `Cmd+K` to switch between **Light**, **Dark**, **Midnight**, **macOS Liquid Glass**, **Windows Vista Aero**, **Windows 2000**, **Windows XP**, and **Mac OS 9**.\n- **Explorer Files, Changes & Board** on the right inspect virtual workspace files and unified diffs with syntax highlighting.\n- **Interactive Composer**: type any message below or approve/deny the pending permission request below.\n\n```rust\n#[wasm_bindgen]\npub async fn start_hexu_ui_web(canvas_id: &str) -> Result<String, JsValue> {{\n    // Runs the exact desktop `ui::render_app(&mut ui, &mut state)`\n    // on fast opaque WebGL2 by default (?renderer=webgpu supported).\n    boot_full_hexu_ui(canvas_id).await\n}}\n```\n\n| Subsystem | Desktop (`native`) | Browser (`wasm32`) |\n| --- | --- | --- |\n| UI & Themes | `ui::render_app` + `theme.rs` | Identical (`ui::render_app` + `theme.rs`) |\n| Renderer | wgpu / glow | Opaque WebGL2 (WebGPU via `?renderer=webgpu`) |\n| Server link | Tokio WS / TP3 | Browser `WebSocket` (`/ws`) or `?demo` |",
                            crate::theme::ThemeKind::ALL.len(),
                        ),
                        message_id: Some("msg-6".to_owned()),
                    },
                    turn_id: Some("turn-1".to_owned()),
                    timestamp: "2026-12-31T04:42:52Z".to_owned(),
                    seq_start: 6,
                    seq_end: 6,
                    turn_metrics: Vec::new(),
                },
            ],
        );

        self.timelines.insert(
            "ag-theme-shaders".to_owned(),
            vec![
                TimelineEntryPayload {
                    provider: "antigravity".to_owned(),
                    item: TimelineItem::UserMessage {
                        text: "Verify that Liquid Glass, Windows Vista Aero, Windows 2000, Windows XP, and Mac OS 9 all switch cleanly in the browser build.".to_owned(),
                        message_id: Some("msg-20".to_owned()),
                        client_message_id: None,
                        images: Vec::new(),
                    },
                    turn_id: Some("turn-20".to_owned()),
                    timestamp: "2026-12-31T04:35:00Z".to_owned(),
                    seq_start: 20,
                    seq_end: 20,
                    turn_metrics: Vec::new(),
                },
                TimelineEntryPayload {
                    provider: "antigravity".to_owned(),
                    item: TimelineItem::AssistantMessage {
                        text: "Every built-in `ThemeKind` uses the shared `Palette` + `win2k`/`winxp`/`macos9`/`glass` modules directly:\n\n- **Classic themes** (`Windows 2000`, `Windows XP`, `Mac OS 9`) render their full window chrome, bevel borders, and classic scrollbars.\n- **Glass themes** (`macOS Liquid Glass`, `Windows Vista Aero`) render translucent panels and glossy accents.\n- Try `?demo&theme=win2k`, `?demo&theme=liquid-glass`, or switch live from the top bar or **Settings**.".to_owned(),
                        message_id: Some("msg-21".to_owned()),
                    },
                    turn_id: Some("turn-20".to_owned()),
                    timestamp: "2026-12-31T04:35:18Z".to_owned(),
                    seq_start: 21,
                    seq_end: 21,
                    turn_metrics: Vec::new(),
                },
            ],
        );

        self.timelines.insert(
            "ag-wire-codec".to_owned(),
            vec![
                TimelineEntryPayload {
                    provider: "codex".to_owned(),
                    item: TimelineItem::UserMessage {
                        text: "Summarize the TP3 binary frame savings vs raw JSON frames.".to_owned(),
                        message_id: Some("msg-30".to_owned()),
                        client_message_id: None,
                        images: Vec::new(),
                    },
                    turn_id: Some("turn-30".to_owned()),
                    timestamp: "2026-12-31T04:20:00Z".to_owned(),
                    seq_start: 30,
                    seq_end: 30,
                    turn_metrics: Vec::new(),
                },
                TimelineEntryPayload {
                    provider: "codex".to_owned(),
                    item: TimelineItem::AssistantMessage {
                        text: "TP3 combines dictionary-trained zstd frames with string-table interning and compact fast-delta opcodes:\n\n- **82% smaller** initial workspace/agent snapshots\n- Zero-allocation delta decoding directly into `AgentEntry`\n- Cross-checked bidirectionally by `make wire-check`".to_owned(),
                        message_id: Some("msg-31".to_owned()),
                    },
                    turn_id: Some("turn-30".to_owned()),
                    timestamp: "2026-12-31T04:20:22Z".to_owned(),
                    seq_start: 31,
                    seq_end: 31,
                    turn_metrics: Vec::new(),
                },
            ],
        );

        self.timelines.insert(
            "ag-font-shaper".to_owned(),
            vec![
                TimelineEntryPayload {
                    provider: "claude".to_owned(),
                    item: TimelineItem::UserMessage {
                        text: "How does `fastframe-fonts` keep first-frame glyph shaping under 1 ms?".to_owned(),
                        message_id: Some("msg-40".to_owned()),
                        client_message_id: None,
                        images: Vec::new(),
                    },
                    turn_id: Some("turn-40".to_owned()),
                    timestamp: "2026-12-31T04:12:00Z".to_owned(),
                    seq_start: 40,
                    seq_end: 40,
                    turn_metrics: Vec::new(),
                },
                TimelineEntryPayload {
                    provider: "claude".to_owned(),
                    item: TimelineItem::AssistantMessage {
                        text: "Three optimizations work together across desktop and WASM:\n\n1. **Bundled Inter** variable weights ship inside the binary (zero network font flash).\n2. **HarfRust shape-plan cache** (up to 32 plans per face) eliminates ~33% of text shaping cost.\n3. **Retained pane caching** (`pane.rs`) skips re-laying out unchanged panels altogether.".to_owned(),
                        message_id: Some("msg-41".to_owned()),
                    },
                    turn_id: Some("turn-40".to_owned()),
                    timestamp: "2026-12-31T04:12:14Z".to_owned(),
                    seq_start: 41,
                    seq_end: 41,
                    turn_metrics: Vec::new(),
                },
            ],
        );

        self.timelines.insert(
            "ag-vm-pool".to_owned(),
            vec![TimelineEntryPayload {
                provider: "opencode".to_owned(),
                item: TimelineItem::AssistantMessage {
                    text: "MicroVM warm pool is idle with 2/4 sandboxes ready (`smolvm 1.46.5`). Local MicroVM execution requires the native desktop build.".to_owned(),
                    message_id: Some("msg-50".to_owned()),
                },
                turn_id: Some("turn-50".to_owned()),
                timestamp: "2026-12-31T03:55:00Z".to_owned(),
                seq_start: 50,
                seq_end: 50,
                turn_metrics: Vec::new(),
            }],
        );

        self.timelines.insert(
            "ag-perf-audit".to_owned(),
            vec![TimelineEntryPayload {
                provider: "gemini".to_owned(),
                item: TimelineItem::AssistantMessage {
                    text: "Frame budget check complete: retained panes keep whole-frame UI CPU prep under **1 ms p95** on desktop and smooth 60 Hz+ in WebGL2.".to_owned(),
                    message_id: Some("msg-60".to_owned()),
                },
                turn_id: Some("turn-60".to_owned()),
                timestamp: "2026-12-31T03:40:00Z".to_owned(),
                seq_start: 60,
                seq_end: 60,
                turn_metrics: Vec::new(),
            }],
        );
    }
}

fn now_iso() -> String {
    jiff::Timestamp::now().to_string()
}

fn default_model_for_provider(provider: &str) -> &'static str {
    match provider {
        "antigravity" => "gemini-3-pro",
        "codex" => "gpt-5.3-codex",
        "gemini" => "gemini-2.5-pro",
        _ => "claude-sonnet-4-5",
    }
}

fn build_demo_reply(prompt: &str) -> String {
    let trimmed = prompt.trim();
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("theme") || lower.contains("glass") || lower.contains("win2k") {
        return "You can switch themes immediately in this browser build. Open **Settings -> Appearance** (or press `Ctrl+K` / `Cmd+K` and type a theme name) to preview **Light**, **Dark**, **Midnight**, **macOS Liquid Glass**, **Windows Vista Aero**, **Windows 2000**, **Windows XP**, and **Mac OS 9**.".to_owned();
    }
    if lower.contains("connect")
        || lower.contains("daemon")
        || lower.contains("server")
        || lower.contains("live")
    {
        return "To connect to a live Hexu server from the browser, open `/?url=ws://127.0.0.1:6767/ws` (or your hosted path with `?url=...`) or serve the bundle behind your reverse proxy on the same origin as `/ws`.".to_owned();
    }
    let quoted = trimmed
        .lines()
        .map(|line| format!("> {line}"))
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "Received in interactive browser demo:\n\n{quoted}\n\nEverything you see is rendered by the **real desktop `hexu-ui` Rust/egui codebase** compiled to `wasm32-unknown-unknown`. Switch agents in the sidebar, browse **Files / Changes / Board** in the right Explorer, open the **Command Palette** (`Ctrl+K` / `Cmd+K`), or try another theme."
    )
}

fn default_modes() -> Vec<AgentMode> {
    vec![
        AgentMode::from_raw(
            "code".to_owned(),
            Some("Code".to_owned()),
            Some("Edit files and run verification commands".to_owned()),
        ),
        AgentMode::from_raw(
            "plan".to_owned(),
            Some("Plan".to_owned()),
            Some("Design and inspect without modifying files".to_owned()),
        ),
        AgentMode::from_raw(
            "architect".to_owned(),
            Some("Architect".to_owned()),
            Some("High-level systems design".to_owned()),
        ),
    ]
}

fn default_thinking() -> Vec<ThinkingOption> {
    vec![
        ThinkingOption {
            id: "low".to_owned(),
            label: "Low".to_owned(),
        },
        ThinkingOption {
            id: "medium".to_owned(),
            label: "Medium".to_owned(),
        },
        ThinkingOption {
            id: "high".to_owned(),
            label: "High".to_owned(),
        },
    ]
}

fn seed_providers() -> Vec<ProviderSnapshotEntry> {
    vec![
        ProviderSnapshotEntry {
            provider: "claude".to_owned(),
            status: Some("ready".to_owned()),
            enabled: Some(true),
            label: Some("Claude Code".to_owned()),
            default_mode_id: Some("code".to_owned()),
            modes: Some(default_modes()),
            models: Some(vec![
                AgentModelDefinition {
                    provider: "claude".to_owned(),
                    id: "claude-sonnet-4-5".to_owned(),
                    label: "Claude Sonnet 4.5".to_owned(),
                    is_default: Some(true),
                    is_selectable: Some(true),
                    thinking_options: Some(default_thinking()),
                    default_thinking_option_id: Some("medium".to_owned()),
                    ..Default::default()
                },
                AgentModelDefinition {
                    provider: "claude".to_owned(),
                    id: "claude-opus-4-5".to_owned(),
                    label: "Claude Opus 4.5".to_owned(),
                    is_selectable: Some(true),
                    thinking_options: Some(default_thinking()),
                    default_thinking_option_id: Some("high".to_owned()),
                    ..Default::default()
                },
            ]),
            ..Default::default()
        },
        ProviderSnapshotEntry {
            provider: "antigravity".to_owned(),
            status: Some("ready".to_owned()),
            enabled: Some(true),
            label: Some("Antigravity".to_owned()),
            default_mode_id: Some("code".to_owned()),
            modes: Some(default_modes()),
            models: Some(vec![AgentModelDefinition {
                provider: "antigravity".to_owned(),
                id: "gemini-3-pro".to_owned(),
                label: "Gemini 3 Pro".to_owned(),
                is_default: Some(true),
                is_selectable: Some(true),
                thinking_options: Some(default_thinking()),
                default_thinking_option_id: Some("high".to_owned()),
                ..Default::default()
            }]),
            ..Default::default()
        },
        ProviderSnapshotEntry {
            provider: "codex".to_owned(),
            status: Some("ready".to_owned()),
            enabled: Some(true),
            label: Some("Codex".to_owned()),
            default_mode_id: Some("code".to_owned()),
            modes: Some(default_modes()),
            models: Some(vec![AgentModelDefinition {
                provider: "codex".to_owned(),
                id: "gpt-5.3-codex".to_owned(),
                label: "GPT-5.3 Codex".to_owned(),
                is_default: Some(true),
                is_selectable: Some(true),
                thinking_options: Some(default_thinking()),
                default_thinking_option_id: Some("high".to_owned()),
                ..Default::default()
            }]),
            ..Default::default()
        },
        ProviderSnapshotEntry {
            provider: "opencode".to_owned(),
            status: Some("ready".to_owned()),
            enabled: Some(true),
            label: Some("OpenCode".to_owned()),
            default_mode_id: Some("code".to_owned()),
            modes: Some(default_modes()),
            models: Some(vec![AgentModelDefinition {
                provider: "opencode".to_owned(),
                id: "claude-sonnet-4-5".to_owned(),
                label: "Claude Sonnet 4.5".to_owned(),
                is_default: Some(true),
                is_selectable: Some(true),
                ..Default::default()
            }]),
            ..Default::default()
        },
        ProviderSnapshotEntry {
            provider: "gemini".to_owned(),
            status: Some("ready".to_owned()),
            enabled: Some(true),
            label: Some("Gemini CLI".to_owned()),
            default_mode_id: Some("code".to_owned()),
            modes: Some(default_modes()),
            models: Some(vec![AgentModelDefinition {
                provider: "gemini".to_owned(),
                id: "gemini-2.5-pro".to_owned(),
                label: "Gemini 2.5 Pro".to_owned(),
                is_default: Some(true),
                is_selectable: Some(true),
                ..Default::default()
            }]),
            ..Default::default()
        },
    ]
}

fn seed_projects() -> Vec<ProjectDescriptor> {
    vec![
        ProjectDescriptor {
            project_id: "proj-hexu".to_owned(),
            project_display_name: "hexu".to_owned(),
            project_root_path: DEMO_REPO_ROOT.to_owned(),
            project_kind: Some("git".to_owned()),
            ..Default::default()
        },
        ProjectDescriptor {
            project_id: "proj-fastframe".to_owned(),
            project_display_name: "fastframe".to_owned(),
            project_root_path: FASTFRAME_ROOT.to_owned(),
            project_kind: Some("git".to_owned()),
            ..Default::default()
        },
        ProjectDescriptor {
            project_id: "proj-sortie".to_owned(),
            project_display_name: "sortie".to_owned(),
            project_root_path: SORTIE_ROOT.to_owned(),
            project_kind: Some("git".to_owned()),
            ..Default::default()
        },
    ]
}

fn placement_for_cwd(cwd: &str) -> ProjectPlacement {
    match cwd {
        FASTFRAME_ROOT => ProjectPlacement {
            project_key: Some("proj-fastframe".to_owned()),
            project_name: Some("fastframe".to_owned()),
            workspace_name: Some("fastframe".to_owned()),
            id: Some("proj-fastframe".to_owned()),
            name: Some("fastframe".to_owned()),
            path: Some(FASTFRAME_ROOT.to_owned()),
            cwd: Some(FASTFRAME_ROOT.to_owned()),
            ..Default::default()
        },
        SORTIE_ROOT => ProjectPlacement {
            project_key: Some("proj-sortie".to_owned()),
            project_name: Some("sortie".to_owned()),
            workspace_name: Some("sortie".to_owned()),
            id: Some("proj-sortie".to_owned()),
            name: Some("sortie".to_owned()),
            path: Some(SORTIE_ROOT.to_owned()),
            cwd: Some(SORTIE_ROOT.to_owned()),
            ..Default::default()
        },
        _ => ProjectPlacement {
            project_key: Some("proj-hexu".to_owned()),
            project_name: Some("hexu".to_owned()),
            workspace_name: Some("hexu".to_owned()),
            id: Some("proj-hexu".to_owned()),
            name: Some("hexu".to_owned()),
            path: Some(DEMO_REPO_ROOT.to_owned()),
            cwd: Some(DEMO_REPO_ROOT.to_owned()),
            ..Default::default()
        },
    }
}

fn seed_workspaces() -> Vec<WorkspaceDescriptor> {
    vec![
        WorkspaceDescriptor {
            id: "wks-hexu".to_owned(),
            project_id: Some("proj-hexu".to_owned()),
            project_display_name: Some("hexu".to_owned()),
            project_root_path: Some(DEMO_REPO_ROOT.to_owned()),
            workspace_directory: Some(DEMO_REPO_ROOT.to_owned()),
            project_kind: Some("git".to_owned()),
            workspace_kind: "git".to_owned(),
            name: "hexu".to_owned(),
            title: Some("Full Desktop hexu in WASM".to_owned()),
            branch: Some("feat/hexu-ui-full-wasm".to_owned()),
            pinned_at: Some("2026-12-31T04:00:00Z".to_owned()),
            status: "active".to_owned(),
            activity_at: Some("2026-12-31T04:42:52Z".to_owned()),
            created_at: Some("2026-12-30T10:00:00Z".to_owned()),
            updated_at: Some("2026-12-31T04:42:52Z".to_owned()),
            diff_stat: Some(WorkspaceDiffStat {
                additions: 418,
                deletions: 27,
            }),
            project: Some(placement_for_cwd(DEMO_REPO_ROOT)),
            ..Default::default()
        },
        WorkspaceDescriptor {
            id: "wks-fastframe".to_owned(),
            project_id: Some("proj-fastframe".to_owned()),
            project_display_name: Some("fastframe".to_owned()),
            project_root_path: Some(FASTFRAME_ROOT.to_owned()),
            workspace_directory: Some(FASTFRAME_ROOT.to_owned()),
            project_kind: Some("git".to_owned()),
            workspace_kind: "git".to_owned(),
            name: "fastframe".to_owned(),
            title: Some("Glyph Atlas & HarfRust Cache".to_owned()),
            branch: Some("main".to_owned()),
            status: "active".to_owned(),
            activity_at: Some("2026-12-31T04:12:14Z".to_owned()),
            created_at: Some("2026-12-29T14:00:00Z".to_owned()),
            updated_at: Some("2026-12-31T04:12:14Z".to_owned()),
            diff_stat: Some(WorkspaceDiffStat {
                additions: 94,
                deletions: 18,
            }),
            project: Some(placement_for_cwd(FASTFRAME_ROOT)),
            ..Default::default()
        },
        WorkspaceDescriptor {
            id: "wks-sortie".to_owned(),
            project_id: Some("proj-sortie".to_owned()),
            project_display_name: Some("sortie".to_owned()),
            project_root_path: Some(SORTIE_ROOT.to_owned()),
            workspace_directory: Some(SORTIE_ROOT.to_owned()),
            project_kind: Some("git".to_owned()),
            workspace_kind: "git".to_owned(),
            name: "sortie".to_owned(),
            title: Some("MicroVM Warm Pool".to_owned()),
            branch: Some("feat/microvm-pool".to_owned()),
            status: "active".to_owned(),
            activity_at: Some("2026-12-31T03:55:00Z".to_owned()),
            created_at: Some("2026-12-28T09:00:00Z".to_owned()),
            updated_at: Some("2026-12-31T03:55:00Z".to_owned()),
            diff_stat: Some(WorkspaceDiffStat {
                additions: 62,
                deletions: 9,
            }),
            project: Some(placement_for_cwd(SORTIE_ROOT)),
            ..Default::default()
        },
    ]
}

fn seed_agents() -> Vec<AgentSnapshot> {
    vec![
        AgentSnapshot {
            id: "ag-wasm-renderer".to_owned(),
            provider: "claude".to_owned(),
            cwd: DEMO_REPO_ROOT.to_owned(),
            workspace_id: Some("wks-hexu".to_owned()),
            model: Some("claude-sonnet-4-5".to_owned()),
            thinking_option_id: Some("medium".to_owned()),
            effective_thinking_option_id: Some("medium".to_owned()),
            status: "idle".to_owned(),
            title: Some("Compile full desktop hexu to WebAssembly".to_owned()),
            created_at: Some("2026-12-31T04:40:00Z".to_owned()),
            updated_at: Some("2026-12-31T04:42:52Z".to_owned()),
            last_user_message_at: Some("2026-12-31T04:42:10Z".to_owned()),
            current_mode_id: Some("code".to_owned()),
            available_modes: Some(default_modes()),
            pending_permissions: Some(vec![AgentPermissionRequest {
                id: "perm-demo-build".to_owned(),
                provider: "claude".to_owned(),
                name: "Bash".to_owned(),
                kind: "shell".to_owned(),
                title: Some("Build optimized WebAssembly bundle".to_owned()),
                description: Some("Runs `make web` and checks output sizes.".to_owned()),
                input: Some(json!({ "command": "make web" })),
                detail: Some(ToolCallDetail {
                    kind: "shell".to_owned(),
                    command: Some("make web".to_owned()),
                    ..Default::default()
                }),
                actions: Some(vec![
                    PermissionAction {
                        id: "allow".to_owned(),
                        label: "Allow".to_owned(),
                        behavior: "allow".to_owned(),
                        variant: Some("primary".to_owned()),
                    },
                    PermissionAction {
                        id: "deny".to_owned(),
                        label: "Deny".to_owned(),
                        behavior: "deny".to_owned(),
                        variant: Some("danger".to_owned()),
                    },
                ]),
                metadata: None,
            }]),
            last_usage: Some(AgentUsage {
                input_tokens: Some(24_800),
                output_tokens: Some(3_420),
                cache_read_input_tokens: Some(18_200),
                context_window_used_tokens: Some(46_420),
                context_window_max_tokens: Some(200_000),
                ..Default::default()
            }),
            ..Default::default()
        },
        AgentSnapshot {
            id: "ag-theme-shaders".to_owned(),
            provider: "antigravity".to_owned(),
            cwd: DEMO_REPO_ROOT.to_owned(),
            workspace_id: Some("wks-hexu".to_owned()),
            model: Some("gemini-3-pro".to_owned()),
            thinking_option_id: Some("high".to_owned()),
            effective_thinking_option_id: Some("high".to_owned()),
            status: "idle".to_owned(),
            title: Some("Liquid Glass, Vista Aero & Classic Themes".to_owned()),
            created_at: Some("2026-12-31T04:30:00Z".to_owned()),
            updated_at: Some("2026-12-31T04:35:18Z".to_owned()),
            current_mode_id: Some("code".to_owned()),
            available_modes: Some(default_modes()),
            requires_attention: Some(true),
            attention_reason: Some("completed".to_owned()),
            ..Default::default()
        },
        AgentSnapshot {
            id: "ag-wire-codec".to_owned(),
            provider: "codex".to_owned(),
            cwd: DEMO_REPO_ROOT.to_owned(),
            workspace_id: Some("wks-hexu".to_owned()),
            model: Some("gpt-5.3-codex".to_owned()),
            thinking_option_id: Some("high".to_owned()),
            effective_thinking_option_id: Some("high".to_owned()),
            status: "idle".to_owned(),
            title: Some("TP3 binary wire protocol & delta framing".to_owned()),
            created_at: Some("2026-12-31T04:15:00Z".to_owned()),
            updated_at: Some("2026-12-31T04:20:22Z".to_owned()),
            current_mode_id: Some("code".to_owned()),
            available_modes: Some(default_modes()),
            ..Default::default()
        },
        AgentSnapshot {
            id: "ag-perf-audit".to_owned(),
            provider: "gemini".to_owned(),
            cwd: DEMO_REPO_ROOT.to_owned(),
            workspace_id: Some("wks-hexu".to_owned()),
            model: Some("gemini-2.5-pro".to_owned()),
            status: "idle".to_owned(),
            title: Some("Sub-millisecond retained pane frame audit".to_owned()),
            created_at: Some("2026-12-31T03:35:00Z".to_owned()),
            updated_at: Some("2026-12-31T03:40:00Z".to_owned()),
            current_mode_id: Some("plan".to_owned()),
            available_modes: Some(default_modes()),
            ..Default::default()
        },
        AgentSnapshot {
            id: "ag-font-shaper".to_owned(),
            provider: "claude".to_owned(),
            cwd: FASTFRAME_ROOT.to_owned(),
            workspace_id: Some("wks-fastframe".to_owned()),
            model: Some("claude-opus-4-5".to_owned()),
            thinking_option_id: Some("high".to_owned()),
            effective_thinking_option_id: Some("high".to_owned()),
            status: "running".to_owned(),
            title: Some("HarfRust shape-plan cache & glyph atlas".to_owned()),
            created_at: Some("2026-12-31T04:10:00Z".to_owned()),
            updated_at: Some("2026-12-31T04:12:14Z".to_owned()),
            current_mode_id: Some("code".to_owned()),
            available_modes: Some(default_modes()),
            ..Default::default()
        },
        AgentSnapshot {
            id: "ag-vm-pool".to_owned(),
            provider: "opencode".to_owned(),
            cwd: SORTIE_ROOT.to_owned(),
            workspace_id: Some("wks-sortie".to_owned()),
            model: Some("claude-sonnet-4-5".to_owned()),
            status: "idle".to_owned(),
            title: Some("Warm MicroVM sandbox pool scheduler".to_owned()),
            created_at: Some("2026-12-31T03:50:00Z".to_owned()),
            updated_at: Some("2026-12-31T03:55:00Z".to_owned()),
            current_mode_id: Some("code".to_owned()),
            available_modes: Some(default_modes()),
            ..Default::default()
        },
    ]
}

fn seed_board_posts() -> Vec<BoardPost> {
    vec![
        BoardPost {
            id: 1,
            time: "2026-12-31T04:30:00Z".to_owned(),
            author: "WASM Renderer".to_owned(),
            agent_id: Some("ag-wasm-renderer".to_owned()),
            recipients: vec!["@all".to_owned()],
            text: format!(
                "Full desktop `hexu-ui` compiles cleanly to `wasm32-unknown-unknown` with all {} themes, retained panes, and interactive Explorer.",
                crate::theme::ThemeKind::ALL.len(),
            ),
            parent_id: None,
            kind: Some("update".to_owned()),
            swarm_seq: None,
            swarm_id: None,
            swarm_thread_id: None,
            at: None,
            clock: "04:30".to_owned(),
            rich_body: None,
        },
        BoardPost {
            id: 2,
            time: "2026-12-31T04:36:00Z".to_owned(),
            author: "Theme Shaders".to_owned(),
            agent_id: Some("ag-theme-shaders".to_owned()),
            recipients: vec!["@wasm".to_owned()],
            text: "Verified Light, Dark, Midnight, Liquid Glass, Vista Aero, Win2K, WinXP, and Mac OS 9 palettes render with crisp typography on WebGL2.".to_owned(),
            parent_id: None,
            kind: None,
            swarm_seq: None,
            swarm_id: None,
            swarm_thread_id: None,
            at: None,
            clock: "04:36".to_owned(),
            rich_body: None,
        },
    ]
}

fn checkout_for(cwd: &str) -> CheckoutStatus {
    match cwd {
        FASTFRAME_ROOT => CheckoutStatus {
            cwd: cwd.to_owned(),
            is_git: true,
            current_branch: Some("main".to_owned()),
            is_dirty: Some(false),
            base_ref: Some("origin/main".to_owned()),
            comparison_base_ref: Some("origin/main".to_owned()),
            ahead: Some(1),
            behind: Some(0),
        },
        SORTIE_ROOT => CheckoutStatus {
            cwd: cwd.to_owned(),
            is_git: true,
            current_branch: Some("feat/microvm-pool".to_owned()),
            is_dirty: Some(true),
            base_ref: Some("origin/main".to_owned()),
            comparison_base_ref: Some("origin/main".to_owned()),
            ahead: Some(2),
            behind: Some(0),
        },
        _ => CheckoutStatus {
            cwd: cwd.to_owned(),
            is_git: true,
            current_branch: Some("feat/hexu-ui-full-wasm".to_owned()),
            is_dirty: Some(true),
            base_ref: Some("origin/main".to_owned()),
            comparison_base_ref: Some("origin/main".to_owned()),
            ahead: Some(3),
            behind: Some(0),
        },
    }
}

fn demo_entries(cwd: &str, rel: &str) -> Vec<FileEntry> {
    if cwd == FASTFRAME_ROOT {
        return vec![
            FileEntry {
                name: "Cargo.toml".to_owned(),
                path: "Cargo.toml".to_owned(),
                kind: "file".to_owned(),
                size: Some(1_240),
            },
            FileEntry {
                name: "README.md".to_owned(),
                path: "README.md".to_owned(),
                kind: "file".to_owned(),
                size: Some(4_820),
            },
        ];
    }
    if cwd == SORTIE_ROOT {
        return match rel {
            "" => vec![
                FileEntry {
                    name: "src".to_owned(),
                    path: "src".to_owned(),
                    kind: "directory".to_owned(),
                    size: None,
                },
                FileEntry {
                    name: "Cargo.toml".to_owned(),
                    path: "Cargo.toml".to_owned(),
                    kind: "file".to_owned(),
                    size: Some(1_580),
                },
                FileEntry {
                    name: "README.md".to_owned(),
                    path: "README.md".to_owned(),
                    kind: "file".to_owned(),
                    size: Some(3_410),
                },
            ],
            "src" => vec![FileEntry {
                name: "pool.rs".to_owned(),
                path: "src/pool.rs".to_owned(),
                kind: "file".to_owned(),
                size: Some(6_920),
            }],
            _ => Vec::new(),
        };
    }
    match rel {
        "" => vec![
            FileEntry {
                name: "hexu-ui".to_owned(),
                path: "hexu-ui".to_owned(),
                kind: "directory".to_owned(),
                size: None,
            },
            FileEntry {
                name: "Makefile".to_owned(),
                path: "Makefile".to_owned(),
                kind: "file".to_owned(),
                size: Some(7_712),
            },
            FileEntry {
                name: "README.md".to_owned(),
                path: "README.md".to_owned(),
                kind: "file".to_owned(),
                size: Some(9_480),
            },
        ],
        "hexu-ui" => vec![
            FileEntry {
                name: "src".to_owned(),
                path: "hexu-ui/src".to_owned(),
                kind: "directory".to_owned(),
                size: None,
            },
            FileEntry {
                name: "web".to_owned(),
                path: "hexu-ui/web".to_owned(),
                kind: "directory".to_owned(),
                size: None,
            },
            FileEntry {
                name: "Cargo.toml".to_owned(),
                path: "hexu-ui/Cargo.toml".to_owned(),
                kind: "file".to_owned(),
                size: Some(6_120),
            },
        ],
        "hexu-ui/src" => vec![
            FileEntry {
                name: "web".to_owned(),
                path: "hexu-ui/src/web".to_owned(),
                kind: "directory".to_owned(),
                size: None,
            },
            FileEntry {
                name: "lib.rs".to_owned(),
                path: "hexu-ui/src/lib.rs".to_owned(),
                kind: "file".to_owned(),
                size: Some(68_400),
            },
            FileEntry {
                name: "theme.rs".to_owned(),
                path: "hexu-ui/src/theme.rs".to_owned(),
                kind: "file".to_owned(),
                size: Some(91_200),
            },
            FileEntry {
                name: "time.rs".to_owned(),
                path: "hexu-ui/src/time.rs".to_owned(),
                kind: "file".to_owned(),
                size: Some(240),
            },
        ],
        "hexu-ui/src/web" => vec![
            FileEntry {
                name: "app.rs".to_owned(),
                path: "hexu-ui/src/web/app.rs".to_owned(),
                kind: "file".to_owned(),
                size: Some(7_200),
            },
            FileEntry {
                name: "demo.rs".to_owned(),
                path: "hexu-ui/src/web/demo.rs".to_owned(),
                kind: "file".to_owned(),
                size: Some(21_400),
            },
            FileEntry {
                name: "mod.rs".to_owned(),
                path: "hexu-ui/src/web/mod.rs".to_owned(),
                kind: "file".to_owned(),
                size: Some(12_300),
            },
            FileEntry {
                name: "transport.rs".to_owned(),
                path: "hexu-ui/src/web/transport.rs".to_owned(),
                kind: "file".to_owned(),
                size: Some(11_400),
            },
            FileEntry {
                name: "url_util.rs".to_owned(),
                path: "hexu-ui/src/web/url_util.rs".to_owned(),
                kind: "file".to_owned(),
                size: Some(9_100),
            },
        ],
        "hexu-ui/web" => vec![
            FileEntry {
                name: "build.ts".to_owned(),
                path: "hexu-ui/web/build.ts".to_owned(),
                kind: "file".to_owned(),
                size: Some(11_200),
            },
            FileEntry {
                name: "index.html".to_owned(),
                path: "hexu-ui/web/index.html".to_owned(),
                kind: "file".to_owned(),
                size: Some(8_400),
            },
        ],
        _ => Vec::new(),
    }
}

fn seed_files() -> HashMap<(String, String), String> {
    let mut map = HashMap::new();
    let r = DEMO_REPO_ROOT.to_owned();
    let ff = FASTFRAME_ROOT.to_owned();
    let so = SORTIE_ROOT.to_owned();
    map.insert(
        (r.clone(), "hexu-ui/src/time.rs".to_owned()),
        "//! Platform-portable monotonic and wall-clock time types.\n\n#[cfg(not(target_arch = \"wasm32\"))]\npub use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};\n\n#[cfg(target_arch = \"wasm32\")]\npub use web_time::{Duration, Instant, SystemTime, UNIX_EPOCH};\n".to_owned(),
    );
    map.insert(
        (r.clone(), "hexu-ui/src/web/app.rs".to_owned()),
        "//! Hosts the full desktop `AppState` and `ui::render_app` inside `eframe::WebRunner`.\n\nimpl eframe::App for HexuUiWebApp {\n    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {\n        self.pump_backend();\n        crate::ui::render_app(ui, &mut self.state);\n        self.pump_backend();\n    }\n\n    fn persist_egui_memory(&self) -> bool {\n        false\n    }\n}\n".to_owned(),
    );
    map.insert(
        (r.clone(), "README.md".to_owned()),
        format!(
            "# hexu\n\nUltra-fast native desktop & WebAssembly UI built with Rust, `egui`, and `fastframe`.\n\n- **Native speed**: sub-millisecond retained frame budget.\n- **{} built-in themes**: Light, Dark, Midnight, Liquid Glass, Windows Vista Aero, Windows 2000, Windows XP, Mac OS 9, and more.\n- **Runs in the browser**: full desktop hexu compiled to `wasm32-unknown-unknown`.\n",
            crate::theme::ThemeKind::ALL.len(),
        ),
    );
    map.insert(
        (r.clone(), "hexu-ui/Cargo.toml".to_owned()),
        format!(
            "[package]\nname = \"hexu-ui\"\nversion = \"{}\"\nedition = \"2024\"\n\n[profile.wasm-release]\ninherits = \"release\"\nopt-level = \"z\"\nlto = \"fat\"\ncodegen-units = 1\npanic = \"abort\"\n",
            env!("CARGO_PKG_VERSION"),
        ),
    );
    map.insert(
        (r.clone(), "hexu-ui/src/web/mod.rs".to_owned()),
        "//! WebAssembly (`wasm32-unknown-unknown`) browser runtime for full desktop hexu-ui.\n\npub mod demo;\npub mod transport;\npub mod url_util;\n".to_owned(),
    );
    map.insert(
        (r.clone(), "hexu-ui/src/web/url_util.rs".to_owned()),
        "//! Browser URL, query parameter, renderer preference, viewport layout, and initial theme helpers.\n\npub fn resolve_initial_theme(search: &str) -> ThemeKind {\n    query_param(search, \"theme\")\n        .as_deref()\n        .map(str::trim)\n        .and_then(ThemeKind::from_name)\n        .unwrap_or(ThemeKind::Light)\n}\n".to_owned(),
    );
    map.insert(
        (r.clone(), "hexu-ui/web/index.html".to_owned()),
        "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n  <meta charset=\"utf-8\" />\n  <title>hexu</title>\n</head>\n<body>\n  <div id=\"hexu-ui-stage\">\n    <canvas id=\"hexu_ui_canvas\" aria-label=\"hexu workspace\"></canvas>\n  </div>\n</body>\n</html>\n".to_owned(),
    );
    map.insert(
        (ff.clone(), "README.md".to_owned()),
        "# fastframe\n\nRetained UI frame helpers, bundled Inter fonts, and HarfRust shape-plan caching for `hexu-ui`.\n".to_owned(),
    );
    map.insert(
        (ff, "Cargo.toml".to_owned()),
        "[package]\nname = \"fastframe\"\nversion = \"0.1.0\"\nedition = \"2024\"\n".to_owned(),
    );
    map.insert(
        (so.clone(), "README.md".to_owned()),
        "# sortie\n\nWarm MicroVM sandbox pool scheduler for isolated agent execution.\n".to_owned(),
    );
    map.insert(
        (so.clone(), "Cargo.toml".to_owned()),
        "[package]\nname = \"sortie\"\nversion = \"0.1.0\"\nedition = \"2024\"\n".to_owned(),
    );
    map.insert(
        (so, "src/pool.rs".to_owned()),
        "//! Warm MicroVM pool scheduler.\n\npub struct PoolConfig {\n    pub min_warm: usize,\n    pub max_sandboxes: usize,\n}\n".to_owned(),
    );
    map
}

fn demo_diffs(cwd: &str) -> Vec<ParsedDiffFile> {
    if cwd == SORTIE_ROOT {
        return vec![ParsedDiffFile {
            path: "src/pool.rs".to_owned(),
            old_path: None,
            status: Some("modified".to_owned()),
            is_new: false,
            is_deleted: false,
            additions: 3,
            deletions: 1,
            is_binary: false,
            hunks: vec![DiffHunk {
                header: Some("@@ -1,4 +1,6 @@".to_owned()),
                old_start: Some(1),
                new_start: Some(1),
                lines: vec![
                    DiffLine {
                        kind: Cow::Borrowed("context"),
                        content: "pub struct PoolConfig {".to_owned(),
                        old_line_number: Some(1),
                        new_line_number: Some(1),
                    },
                    DiffLine {
                        kind: Cow::Borrowed("del"),
                        content: "    pub min_warm: usize,".to_owned(),
                        old_line_number: Some(2),
                        new_line_number: None,
                    },
                    DiffLine {
                        kind: Cow::Borrowed("add"),
                        content: "    pub min_warm: usize, // keep 2 sandboxes pre-booted".to_owned(),
                        old_line_number: None,
                        new_line_number: Some(2),
                    },
                    DiffLine {
                        kind: Cow::Borrowed("add"),
                        content: "    pub idle_ttl_secs: u64,".to_owned(),
                        old_line_number: None,
                        new_line_number: Some(3),
                    },
                    DiffLine {
                        kind: Cow::Borrowed("context"),
                        content: "    pub max_sandboxes: usize,".to_owned(),
                        old_line_number: Some(3),
                        new_line_number: Some(4),
                    },
                    DiffLine {
                        kind: Cow::Borrowed("add"),
                        content: "    pub snapshot_dir: String,".to_owned(),
                        old_line_number: None,
                        new_line_number: Some(5),
                    },
                    DiffLine {
                        kind: Cow::Borrowed("context"),
                        content: "}".to_owned(),
                        old_line_number: Some(4),
                        new_line_number: Some(6),
                    },
                ],
            }],
        }];
    }
    if cwd != DEMO_REPO_ROOT {
        return Vec::new();
    }
    vec![
        ParsedDiffFile {
            path: "hexu-ui/src/time.rs".to_owned(),
            old_path: None,
            status: Some("added".to_owned()),
            is_new: true,
            is_deleted: false,
            additions: 5,
            deletions: 0,
            is_binary: false,
            hunks: vec![DiffHunk {
                header: Some("@@ -0,0 +1,5 @@".to_owned()),
                old_start: Some(0),
                new_start: Some(1),
                lines: vec![
                    DiffLine {
                        kind: Cow::Borrowed("add"),
                        content: "#[cfg(not(target_arch = \"wasm32\"))]".to_owned(),
                        old_line_number: None,
                        new_line_number: Some(1),
                    },
                    DiffLine {
                        kind: Cow::Borrowed("add"),
                        content: "pub use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};".to_owned(),
                        old_line_number: None,
                        new_line_number: Some(2),
                    },
                    DiffLine {
                        kind: Cow::Borrowed("add"),
                        content: String::new(),
                        old_line_number: None,
                        new_line_number: Some(3),
                    },
                    DiffLine {
                        kind: Cow::Borrowed("add"),
                        content: "#[cfg(target_arch = \"wasm32\")]".to_owned(),
                        old_line_number: None,
                        new_line_number: Some(4),
                    },
                    DiffLine {
                        kind: Cow::Borrowed("add"),
                        content: "pub use web_time::{Duration, Instant, SystemTime, UNIX_EPOCH};".to_owned(),
                        old_line_number: None,
                        new_line_number: Some(5),
                    },
                ],
            }],
        },
        ParsedDiffFile {
            path: "hexu-ui/Cargo.toml".to_owned(),
            old_path: None,
            status: Some("modified".to_owned()),
            is_new: false,
            is_deleted: false,
            additions: 4,
            deletions: 0,
            is_binary: false,
            hunks: vec![DiffHunk {
                header: Some("@@ -25,1 +25,5 @@".to_owned()),
                old_start: Some(25),
                new_start: Some(25),
                lines: vec![
                    DiffLine {
                        kind: Cow::Borrowed("context"),
                        content: "crate-type = [\"staticlib\"]".to_owned(),
                        old_line_number: Some(25),
                        new_line_number: Some(25),
                    },
                    DiffLine {
                        kind: Cow::Borrowed("add"),
                        content: "[[example]]".to_owned(),
                        old_line_number: None,
                        new_line_number: Some(26),
                    },
                    DiffLine {
                        kind: Cow::Borrowed("add"),
                        content: "name = \"hexu_ui_web\"".to_owned(),
                        old_line_number: None,
                        new_line_number: Some(27),
                    },
                    DiffLine {
                        kind: Cow::Borrowed("add"),
                        content: "path = \"web/bridge.rs\"".to_owned(),
                        old_line_number: None,
                        new_line_number: Some(28),
                    },
                    DiffLine {
                        kind: Cow::Borrowed("add"),
                        content: "crate-type = [\"cdylib\"]".to_owned(),
                        old_line_number: None,
                        new_line_number: Some(29),
                    },
                ],
            }],
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossbeam_channel::unbounded;

    #[test]
    fn demo_backend_bootstraps_and_replies_to_messages() {
        let mut demo = DemoBackend::new();
        let (tx, rx) = unbounded();
        let ctx = egui::Context::default();
        demo.emit_bootstrap(&tx, &ctx);

        let mut saw_connected = false;
        let mut saw_agents = false;
        let mut saw_timeline = false;
        while let Ok(ev) = rx.try_recv() {
            match ev {
                DaemonEvent::Connected(info) => {
                    assert_eq!(info.server_id, "demo-hexu-ui-web");
                    saw_connected = true;
                }
                DaemonEvent::AgentsSnapshot(list) => {
                    assert!(list.len() >= 6);
                    saw_agents = true;
                }
                DaemonEvent::TimelineLoaded { page, .. } => {
                    assert!(!page.entries.is_empty());
                    saw_timeline = true;
                }
                _ => {}
            }
        }
        assert!(saw_connected && saw_agents && saw_timeline);

        demo.handle_command(
            UiCommand::SendMessage {
                agent_id: "ag-wasm-renderer".to_owned(),
                text: "How do I try another theme?".to_owned(),
                client_message_id: "cmsg-1".to_owned(),
                active_turn_behavior: "queue".to_owned(),
                images: Vec::new(),
            },
            &tx,
            &ctx,
        );
        let events: Vec<_> = rx.try_iter().collect();
        assert!(events.iter().any(|e| matches!(e, DaemonEvent::MessageAnswered { .. })));
        assert!(events.iter().any(|e| matches!(e, DaemonEvent::TurnEnded { .. })));
    }

    #[test]
    fn demo_backend_handles_attention_cancel_delete_and_sortie_explorer() {
        let mut demo = DemoBackend::new();
        let (tx, rx) = unbounded();
        let ctx = egui::Context::default();

        demo.handle_command(
            UiCommand::ClearAttention {
                agent_id: "ag-theme-shaders".to_owned(),
            },
            &tx,
            &ctx,
        );
        assert!(matches!(
            rx.try_recv().unwrap(),
            DaemonEvent::AgentUpsert(snap, _)
                if snap.id == "ag-theme-shaders" && snap.requires_attention == Some(false)
        ));

        demo.handle_command(
            UiCommand::CancelAgent {
                agent_id: "ag-font-shaper".to_owned(),
            },
            &tx,
            &ctx,
        );
        let cancel_events: Vec<_> = rx.try_iter().collect();
        assert!(cancel_events.iter().any(|e| matches!(
            e,
            DaemonEvent::TurnEnded {
                agent_id,
                outcome: TurnOutcome::Canceled
            } if agent_id == "ag-font-shaper"
        )));

        demo.handle_command(
            UiCommand::ListFiles {
                cwd: SORTIE_ROOT.to_owned(),
                path: Some("src".to_owned()),
            },
            &tx,
            &ctx,
        );
        assert!(matches!(
            rx.try_recv().unwrap(),
            DaemonEvent::FileListLoaded { entries, .. }
                if entries.iter().any(|entry| entry.path == "src/pool.rs")
        ));

        demo.handle_command(
            UiCommand::DeleteAgent {
                agent_id: "ag-vm-pool".to_owned(),
            },
            &tx,
            &ctx,
        );
        assert!(matches!(
            rx.try_recv().unwrap(),
            DaemonEvent::AgentRemove(id) if id == "ag-vm-pool"
        ));
    }

    #[test]
    fn demo_backend_supports_board_post_pin_and_rename() {
        let mut demo = DemoBackend::new();
        let (tx, rx) = unbounded();
        let ctx = egui::Context::default();

        demo.handle_command(
            UiCommand::WatchBoard(Some((1, "wks-hexu".to_owned()))),
            &tx,
            &ctx,
        );
        let initial_feed = rx.try_recv().expect("initial board feed");
        assert!(matches!(
            initial_feed,
            DaemonEvent::BoardFeed { watch: 1, result: Ok(ref feed) } if feed.posts.len() == 2
        ));

        demo.handle_command(
            UiCommand::PluginCall {
                plugin_id: crate::board::PLUGIN.to_owned(),
                method: "post".to_owned(),
                input: json!({ "workspaceId": "wks-hexu", "text": "Hello board" }),
                call: 11,
            },
            &tx,
            &ctx,
        );
        let post_events: Vec<_> = rx.try_iter().collect();
        assert!(post_events.iter().any(|e| matches!(
            e,
            DaemonEvent::PluginCallAnswered {
                call: 11,
                output: Ok(val),
                ..
            } if val.pointer("/post/id").and_then(Value::as_u64) == Some(3)
        )));
        assert!(post_events.iter().any(|e| matches!(
            e,
            DaemonEvent::BoardFeed { watch: 1, result: Ok(feed) }
                if feed.posts.iter().any(|p| p.id == 3 && p.text == "Hello board")
        )));

        demo.handle_command(
            UiCommand::PluginCall {
                plugin_id: crate::board::PLUGIN.to_owned(),
                method: "post".to_owned(),
                input: json!({
                    "workspaceId": "wks-hexu",
                    "text": "Thread reply",
                    "parentId": 1,
                }),
                call: 13,
            },
            &tx,
            &ctx,
        );
        let reply_events: Vec<_> = rx.try_iter().collect();
        assert!(reply_events.iter().any(|e| matches!(
            e,
            DaemonEvent::PluginCallAnswered {
                call: 13,
                output: Ok(val),
                ..
            } if val.pointer("/post/id").and_then(Value::as_u64) == Some(4)
        )));
        assert!(reply_events.iter().any(|e| matches!(
            e,
            DaemonEvent::BoardFeed { watch: 1, result: Ok(feed) }
                if feed.posts.iter().any(|p| p.id == 4 && p.parent_id == Some(1) && p.text == "Thread reply")
        )));

        demo.handle_command(
            UiCommand::PluginCall {
                plugin_id: crate::board::PLUGIN.to_owned(),
                method: "pin".to_owned(),
                input: json!({ "workspaceId": "wks-hexu", "postId": 2, "pinned": true }),
                call: 12,
            },
            &tx,
            &ctx,
        );
        let pin_events: Vec<_> = rx.try_iter().collect();
        assert!(pin_events.iter().any(|e| matches!(
            e,
            DaemonEvent::PluginCallAnswered {
                call: 12,
                output: Ok(val),
                ..
            } if val["pinnedIds"] == json!([2, 1])
        )));
        assert!(pin_events.iter().any(|e| matches!(
            e,
            DaemonEvent::BoardFeed { watch: 1, result: Ok(feed) }
                if feed.pinned_ids.as_deref() == Some(&[2, 1])
        )));

        demo.handle_command(
            UiCommand::Ask(Ask::Rename {
                target: RenameTarget::Workspace("wks-hexu".to_owned()),
                name: "Renamed Hexu".to_owned(),
            }),
            &tx,
            &ctx,
        );
        let rename_events: Vec<_> = rx.try_iter().collect();
        assert!(rename_events.iter().any(|e| matches!(
            e,
            DaemonEvent::WorkspaceUpsert(ws) if ws.title.as_deref() == Some("Renamed Hexu")
        )));
    }

    #[test]
    fn demo_copy_has_no_em_dashes_and_quotes_multiline_prompts() {
        let demo = DemoBackend::new();
        for entries in demo.timelines.values() {
            for entry in entries {
                if let TimelineItem::AssistantMessage { text, .. } = &entry.item {
                    assert!(
                        !text.contains('\u{2014}'),
                        "demo assistant message must not contain em dashes"
                    );
                }
            }
        }
        let reply = build_demo_reply("line one\nline two");
        assert!(reply.contains("> line one\n> line two"));
        assert_eq!(default_model_for_provider("codex"), "gpt-5.3-codex");
        assert_eq!(default_model_for_provider("gemini"), "gemini-2.5-pro");
        assert!(!demo_diffs(SORTIE_ROOT).is_empty());
    }

    #[test]
    fn demo_diffs_have_consistent_hunk_headers_and_line_counts() {
        for root in [DEMO_REPO_ROOT, SORTIE_ROOT] {
            let files = demo_diffs(root);
            assert!(!files.is_empty(), "expected demo diffs for {root}");
            for file in files {
                let mut total_add = 0usize;
                let mut total_del = 0usize;
                for hunk in &file.hunks {
                    let old_count = hunk
                        .lines
                        .iter()
                        .filter(|l| matches!(l.kind.as_ref(), "context" | "del"))
                        .count();
                    let new_count = hunk
                        .lines
                        .iter()
                        .filter(|l| matches!(l.kind.as_ref(), "context" | "add"))
                        .count();
                    total_add += hunk.lines.iter().filter(|l| l.kind.as_ref() == "add").count();
                    total_del += hunk.lines.iter().filter(|l| l.kind.as_ref() == "del").count();
                    let expected_header = format!(
                        "@@ -{},{} +{},{} @@",
                        hunk.old_start.unwrap_or(0),
                        old_count,
                        hunk.new_start.unwrap_or(0),
                        new_count,
                    );
                    assert_eq!(
                        hunk.header.as_deref(),
                        Some(expected_header.as_str()),
                        "hunk header mismatch in {}",
                        file.path
                    );
                }
                assert_eq!(
                    file.additions,
                    total_add as u32,
                    "additions mismatch in {}",
                    file.path
                );
                assert_eq!(
                    file.deletions,
                    total_del as u32,
                    "deletions mismatch in {}",
                    file.path
                );
            }
        }
    }
}
