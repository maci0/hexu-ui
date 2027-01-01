//! Browser `web_sys::WebSocket` client translating JSON protocol frames to/from `UiCommand` and
//! `DaemonEvent` for live Paseo daemon connections on `wasm32-unknown-unknown`.

use crate::client::steer_queue::QueueReply;
use crate::client::{DaemonEvent, LiveItem, TimelinePage, TurnOutcome, UiCommand};
use crate::protocol::{
    AgentPermissionRequest, AgentSnapshot, CheckoutStatus, DiffCompare, FileEntry, ParsedDiffFile,
    ProjectPlacement, ProviderSnapshotEntry, ServerInfo, TimelineCursor, TimelineEntryPayload,
    WorkspaceDescriptor, build_apply_agent_options_for_provider, build_cancel_agent,
    build_clear_attention, build_create_agent, build_delete_agent, build_file_explorer_list,
    build_file_explorer_read, build_permission_response, build_send_message,
    build_set_mode_for_provider, build_set_model_for_provider, build_set_thinking_for_provider,
    build_set_workspace_pin, build_subscribe_timeline, build_workspace_create,
};
use crossbeam_channel::Sender;
use serde_json::{Value, json};
use std::collections::HashMap;

#[cfg(target_arch = "wasm32")]
mod ws_impl {
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::rc::Rc;
    use wasm_bindgen::JsCast;
    use wasm_bindgen::closure::Closure;
    use web_sys::{CloseEvent, ErrorEvent, MessageEvent, WebSocket};

    #[derive(Clone, Debug)]
    pub enum SocketEvent {
        Open,
        Text(String),
        Closed { code: u16, reason: String },
        Error(String),
    }

    struct ActiveSocket {
        socket: WebSocket,
        _onopen: Closure<dyn FnMut()>,
        _onmessage: Closure<dyn FnMut(MessageEvent)>,
        _onerror: Closure<dyn FnMut(ErrorEvent)>,
        _onclose: Closure<dyn FnMut(CloseEvent)>,
    }

    impl ActiveSocket {
        fn teardown(self) {
            self.socket.set_onopen(None);
            self.socket.set_onmessage(None);
            self.socket.set_onerror(None);
            self.socket.set_onclose(None);
            let _ = self.socket.close_with_code_and_reason(1000, "reconnect");
        }
    }

    #[derive(Default)]
    pub struct BrowserSocket {
        active: Option<ActiveSocket>,
        inbox: Rc<RefCell<VecDeque<(u64, SocketEvent)>>>,
        generation: u64,
    }

    impl BrowserSocket {
        pub fn connect(&mut self, url: &str, ctx: &egui::Context) -> Result<(), String> {
            self.disconnect();
            self.generation = self.generation.wrapping_add(1);
            let generation = self.generation;
            let socket = WebSocket::new(url)
                .map_err(|err| format!("WebSocket open failed: {}", err.as_string().unwrap_or_else(|| format!("{err:?}"))))?;
            socket.set_binary_type(web_sys::BinaryType::Arraybuffer);

            let inbox_open = Rc::clone(&self.inbox);
            let ctx_open = ctx.clone();
            let onopen = Closure::wrap(Box::new(move || {
                inbox_open.borrow_mut().push_back((generation, SocketEvent::Open));
                ctx_open.request_repaint();
            }) as Box<dyn FnMut()>);

            let inbox_msg = Rc::clone(&self.inbox);
            let ctx_msg = ctx.clone();
            let onmessage = Closure::wrap(Box::new(move |event: MessageEvent| {
                if let Some(text) = event.data().as_string() {
                    inbox_msg
                        .borrow_mut()
                        .push_back((generation, SocketEvent::Text(text)));
                    ctx_msg.request_repaint();
                }
            }) as Box<dyn FnMut(MessageEvent)>);

            let inbox_err = Rc::clone(&self.inbox);
            let ctx_err = ctx.clone();
            let onerror = Closure::wrap(Box::new(move |event: ErrorEvent| {
                let msg = event.message();
                let detail = if msg.trim().is_empty() {
                    "WebSocket connection error.".to_owned()
                } else {
                    msg
                };
                inbox_err
                    .borrow_mut()
                    .push_back((generation, SocketEvent::Error(detail)));
                ctx_err.request_repaint();
            }) as Box<dyn FnMut(ErrorEvent)>);

            let inbox_close = Rc::clone(&self.inbox);
            let ctx_close = ctx.clone();
            let onclose = Closure::wrap(Box::new(move |event: CloseEvent| {
                inbox_close.borrow_mut().push_back((
                    generation,
                    SocketEvent::Closed {
                        code: event.code(),
                        reason: event.reason(),
                    },
                ));
                ctx_close.request_repaint();
            }) as Box<dyn FnMut(CloseEvent)>);

            socket.set_onopen(Some(onopen.as_ref().unchecked_ref()));
            socket.set_onmessage(Some(onmessage.as_ref().unchecked_ref()));
            socket.set_onerror(Some(onerror.as_ref().unchecked_ref()));
            socket.set_onclose(Some(onclose.as_ref().unchecked_ref()));

            self.active = Some(ActiveSocket {
                socket,
                _onopen: onopen,
                _onmessage: onmessage,
                _onerror: onerror,
                _onclose: onclose,
            });
            Ok(())
        }

        pub fn disconnect(&mut self) {
            self.generation = self.generation.wrapping_add(1);
            if let Some(active) = self.active.take() {
                active.teardown();
            }
            self.inbox.borrow_mut().clear();
        }

        pub fn send_text(&self, text: &str) -> Result<(), String> {
            let Some(active) = self.active.as_ref() else {
                return Err("WebSocket not connected".to_owned());
            };
            if active.socket.ready_state() != WebSocket::OPEN {
                return Err("WebSocket not open".to_owned());
            }
            active
                .socket
                .send_with_str(text)
                .map_err(|err| format!("WebSocket send failed: {err:?}"))
        }

        pub fn drain(&mut self) -> Vec<SocketEvent> {
            let current = self.generation;
            let mut out = Vec::new();
            let mut inbox = self.inbox.borrow_mut();
            while let Some((ev_gen, ev)) = inbox.pop_front() {
                if ev_gen == current {
                    out.push(ev);
                }
            }
            out
        }
    }

    impl Drop for BrowserSocket {
        fn drop(&mut self) {
            if let Some(active) = self.active.take() {
                active.teardown();
            }
        }
    }
}

enum PendingReq {
    FetchTimeline(String),
    ListFiles { cwd: String, path: String },
    ReadFile { request_id: String, cwd: String, path: String },
    FetchDiff { cwd: String, compare: DiffCompare, epoch: u64 },
    FetchCheckoutStatus,
    SendMessage(String),
    CreateAgent,
}

pub struct LiveWsBackend {
    url: String,
    password: Option<String>,
    #[cfg(target_arch = "wasm32")]
    socket: ws_impl::BrowserSocket,
    pending: HashMap<String, PendingReq>,
    next_id: u64,
    connected: bool,
}

impl LiveWsBackend {
    pub fn new(url: String, password: Option<String>) -> Self {
        Self {
            url,
            password,
            #[cfg(target_arch = "wasm32")]
            socket: ws_impl::BrowserSocket::default(),
            pending: HashMap::new(),
            next_id: 1,
            connected: false,
        }
    }

    pub fn connect(&mut self, tx: &Sender<DaemonEvent>, ctx: &egui::Context) {
        self.connected = false;
        self.pending.clear();
        let _ = tx.send(DaemonEvent::Connecting {
            url: self.url.clone(),
        });
        #[cfg(target_arch = "wasm32")]
        if let Err(err) = self.socket.connect(&self.url, ctx) {
            let _ = tx.send(DaemonEvent::Disconnected { reason: err });
        }
        #[cfg(not(target_arch = "wasm32"))]
        let _ = ctx;
    }

    pub fn pump(&mut self, tx: &Sender<DaemonEvent>, ctx: &egui::Context) {
        #[cfg(target_arch = "wasm32")]
        {
            let events = self.socket.drain();
            for ev in events {
                match ev {
                    ws_impl::SocketEvent::Open => {
                        self.send_handshake();
                    }
                    ws_impl::SocketEvent::Text(text) => {
                        self.handle_inbound_json(&text, tx, ctx);
                    }
                    ws_impl::SocketEvent::Error(detail) => {
                        self.connected = false;
                        let _ = tx.send(DaemonEvent::Disconnected { reason: detail });
                    }
                    ws_impl::SocketEvent::Closed { code, reason } => {
                        self.connected = false;
                        let msg = if reason.trim().is_empty() {
                            format!("Disconnected (code {code})")
                        } else {
                            reason
                        };
                        let _ = tx.send(DaemonEvent::Disconnected { reason: msg });
                    }
                }
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        let _ = (tx, ctx);
    }

    pub fn handle_command(
        &mut self,
        cmd: UiCommand,
        tx: &Sender<DaemonEvent>,
        ctx: &egui::Context,
    ) {
        match cmd {
            UiCommand::Reconnect { url, password } => {
                self.url = url;
                self.password = password;
                self.connect(tx, ctx);
            }
            UiCommand::SteerQueue(request) => self.send_raw(&request.encode()),
            UiCommand::RefreshAll => {
                self.request_snapshots();
            }
            UiCommand::FetchTimeline {
                agent_id,
                before,
                limit,
                ..
            } => {
                let req_id = self.next_req_id("tl");
                self.pending
                    .insert(req_id.clone(), PendingReq::FetchTimeline(agent_id.clone()));
                let mut payload = json!({
                    "agentId": agent_id,
                    "direction": "tail",
                    "limit": limit,
                });
                if let Some(cursor) = before {
                    payload["direction"] = json!("before");
                    payload["cursor"] = json!({ "epoch": cursor.epoch, "seq": cursor.seq });
                }
                self.send_json(&json!({
                    "type": "session",
                    "message": {
                        "type": "fetch_agent_timeline_request",
                        "requestId": req_id,
                        "agentId": payload["agentId"],
                        "direction": payload["direction"],
                        "limit": limit,
                        "cursor": payload.get("cursor"),
                    }
                }));
            }
            UiCommand::SubscribeTimelines { agent_ids } => {
                let req_id = self.next_req_id("sub");
                let frame = build_subscribe_timeline(&req_id, &agent_ids);
                self.send_raw(&frame);
            }
            UiCommand::SendMessage {
                agent_id,
                text,
                client_message_id,
                active_turn_behavior,
                images,
            } => {
                let req_id = self.next_req_id("msg");
                self.pending.insert(
                    req_id.clone(),
                    PendingReq::SendMessage(client_message_id.clone()),
                );
                let frame = build_send_message(
                    &req_id,
                    &agent_id,
                    &text,
                    &client_message_id,
                    &active_turn_behavior,
                    &images,
                );
                self.send_raw(&frame);
            }
            UiCommand::CancelAgent { agent_id } => {
                let req_id = self.next_req_id("cancel");
                self.send_raw(&build_cancel_agent(&req_id, &agent_id));
            }
            UiCommand::ClearAttention { agent_id } => {
                self.send_raw(&build_clear_attention(&agent_id));
            }
            UiCommand::DeleteAgent { agent_id } => {
                let req_id = self.next_req_id("del");
                self.send_raw(&build_delete_agent(&req_id, &agent_id));
            }
            UiCommand::CreateAgent(params) => {
                let req_id = self.next_req_id("create");
                self.pending.insert(req_id.clone(), PendingReq::CreateAgent);
                self.send_raw(&build_create_agent(&req_id, &params));
            }
            UiCommand::CreateWorkspace(params) => {
                let req_id = self.next_req_id("wks");
                self.send_raw(&build_workspace_create(&req_id, &params));
            }
            UiCommand::SetWorkspacePin {
                workspace_id,
                pinned,
            } => {
                let req_id = self.next_req_id("pin");
                self.send_raw(&build_set_workspace_pin(&req_id, &workspace_id, pinned));
            }
            UiCommand::SetModel {
                request_id,
                agent_id,
                model_id,
                expected_provider,
            } => {
                self.send_raw(&build_set_model_for_provider(
                    &request_id,
                    &agent_id,
                    model_id.as_deref(),
                    expected_provider.as_deref(),
                ));
            }
            UiCommand::SetMode {
                request_id,
                agent_id,
                mode_id,
                expected_provider,
            } => {
                self.send_raw(&build_set_mode_for_provider(
                    &request_id,
                    &agent_id,
                    &mode_id,
                    expected_provider.as_deref(),
                ));
            }
            UiCommand::SetThinking {
                request_id,
                agent_id,
                thinking_option_id,
                expected_provider,
            } => {
                self.send_raw(&build_set_thinking_for_provider(
                    &request_id,
                    &agent_id,
                    thinking_option_id.as_deref(),
                    expected_provider.as_deref(),
                ));
            }
            UiCommand::SetOption {
                request_id,
                agent_id,
                key,
                value,
                expected_provider,
                ..
            } => {
                self.send_raw(&build_apply_agent_options_for_provider(
                    &request_id,
                    &agent_id,
                    &key,
                    &value,
                    expected_provider.as_deref(),
                ));
            }
            UiCommand::RespondPermission {
                agent_id,
                request_id,
                answer,
            } => {
                self.send_raw(&build_permission_response(&agent_id, &request_id, &answer));
            }
            UiCommand::ListFiles { cwd, path } => {
                let req_id = self.next_req_id("ls");
                let rel = path.clone().unwrap_or_default();
                self.pending.insert(
                    req_id.clone(),
                    PendingReq::ListFiles {
                        cwd: cwd.clone(),
                        path: rel,
                    },
                );
                self.send_raw(&build_file_explorer_list(&req_id, &cwd, path.as_deref()));
            }
            UiCommand::ReadFile {
                request_id,
                cwd,
                path,
            } => {
                let req_id = self.next_req_id("cat");
                self.pending.insert(
                    req_id.clone(),
                    PendingReq::ReadFile {
                        request_id,
                        cwd: cwd.clone(),
                        path: path.clone(),
                    },
                );
                self.send_raw(&build_file_explorer_read(&req_id, &cwd, &path));
            }
            UiCommand::FetchCheckoutStatus { cwd } => {
                let req_id = self.next_req_id("git-status");
                self.pending
                    .insert(req_id.clone(), PendingReq::FetchCheckoutStatus);
                self.send_json(&json!({
                    "type": "session",
                    "message": {
                        "type": "checkout_status_request",
                        "requestId": req_id,
                        "cwd": cwd,
                    }
                }));
            }
            UiCommand::FetchDiff {
                cwd,
                compare,
                ignore_whitespace,
                epoch,
                ..
            } => {
                let req_id = self.next_req_id("diff");
                self.pending.insert(
                    req_id.clone(),
                    PendingReq::FetchDiff {
                        cwd: cwd.clone(),
                        compare: compare.clone(),
                        epoch,
                    },
                );
                self.send_json(&json!({
                    "type": "session",
                    "message": {
                        "type": "checkout_diff_request",
                        "requestId": req_id,
                        "cwd": cwd,
                        "compare": {
                            "baseRev": compare.base_rev,
                            "headRev": compare.head_rev,
                            "mergeBase": compare.merge_base,
                        },
                        "ignoreWhitespace": ignore_whitespace,
                    }
                }));
            }
            _ => {}
        }
    }

    fn next_req_id(&mut self, prefix: &str) -> String {
        let n = self.next_id;
        self.next_id += 1;
        format!("web-{prefix}-{n}")
    }

    fn send_raw(&self, text: &str) {
        #[cfg(target_arch = "wasm32")]
        let _ = self.socket.send_text(text);
        #[cfg(not(target_arch = "wasm32"))]
        let _ = text;
    }

    fn send_json(&self, value: &Value) {
        if let Ok(text) = serde_json::to_string(value) {
            self.send_raw(&text);
        }
    }

    #[cfg(target_arch = "wasm32")]
    fn send_handshake(&mut self) {
        let mut msg = json!({
            "type": "hello",
            "client": "hexu-ui-web",
            "version": env!("CARGO_PKG_VERSION"),
        });
        if let Some(pwd) = self.password.as_deref().filter(|p| !p.is_empty()) {
            msg["password"] = json!(pwd);
        }
        self.send_json(&msg);
    }

    fn request_snapshots(&mut self) {
        let req_agents = self.next_req_id("agents");
        self.send_json(&json!({
            "type": "session",
            "message": { "type": "fetch_agents_request", "requestId": req_agents }
        }));
        let req_ws = self.next_req_id("workspaces");
        self.send_json(&json!({
            "type": "session",
            "message": { "type": "fetch_workspaces_request", "requestId": req_ws }
        }));
        let req_prov = self.next_req_id("providers");
        self.send_json(&json!({
            "type": "session",
            "message": { "type": "fetch_providers_request", "requestId": req_prov }
        }));
    }

    pub fn handle_inbound_json(&mut self, text: &str, tx: &Sender<DaemonEvent>, ctx: &egui::Context) {
        let Ok(root) = serde_json::from_str::<Value>(text) else {
            return;
        };
        let msg = if root.get("type").and_then(Value::as_str) == Some("session") {
            root.get("message").unwrap_or(&root)
        } else {
            &root
        };
        let Some(kind) = msg.get("type").and_then(Value::as_str) else {
            return;
        };
        let payload = msg.get("payload").unwrap_or(msg);
        if let Some(reply) = QueueReply::decode(kind, payload) {
            let _ = tx.send(DaemonEvent::SteerQueue(reply));
            ctx.request_repaint();
            return;
        }
        match kind {
            "hello.ok" | "status" => {
                if let Ok(info) = serde_json::from_value::<ServerInfo>(payload.clone())
                    && !self.connected
                {
                    self.connected = true;
                    let _ = tx.send(DaemonEvent::Connected(info));
                    self.request_snapshots();
                }
            }
            "fetch_providers_response" | "providers_update" => {
                if let Some(arr) = msg.get("providers").and_then(Value::as_array) {
                    let list: Vec<ProviderSnapshotEntry> = arr
                        .iter()
                        .filter_map(|v| serde_json::from_value(v.clone()).ok())
                        .collect();
                    let _ = tx.send(DaemonEvent::ProvidersSnapshot(list));
                }
            }
            "fetch_workspaces_response" | "workspaces_update" => {
                let workspaces: Vec<WorkspaceDescriptor> = msg
                    .get("workspaces")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| serde_json::from_value(v.clone()).ok())
                            .collect()
                    })
                    .unwrap_or_default();
                let _ = tx.send(DaemonEvent::WorkspacesSnapshot {
                    workspaces,
                    empty_projects: Vec::new(),
                });
            }
            "fetch_agents_response" | "agents_update" => {
                if let Some(arr) = msg.get("entries").or_else(|| msg.get("agents")).and_then(Value::as_array) {
                    let mut out = Vec::with_capacity(arr.len());
                    for entry in arr {
                        let agent_val = entry.get("agent").unwrap_or(entry);
                        if let Ok(snap) = serde_json::from_value::<AgentSnapshot>(agent_val.clone()) {
                            let placement = entry
                                .get("project")
                                .and_then(|p| serde_json::from_value::<ProjectPlacement>(p.clone()).ok());
                            out.push((snap, placement));
                        }
                    }
                    let _ = tx.send(DaemonEvent::AgentsSnapshot(out));
                }
            }
            "agent_update" => {
                let agent_val = msg.get("agent").unwrap_or(msg);
                if let Ok(snap) = serde_json::from_value::<AgentSnapshot>(agent_val.clone()) {
                    let placement = msg
                        .get("project")
                        .and_then(|p| serde_json::from_value::<ProjectPlacement>(p.clone()).ok());
                    let _ = tx.send(DaemonEvent::AgentUpsert(snap, placement));
                }
            }
            "agent_stream" => {
                let Some(agent_id) = msg.get("agentId").and_then(Value::as_str).map(str::to_owned) else {
                    return;
                };
                let Some(ev) = msg.get("event") else {
                    return;
                };
                let ts = msg
                    .get("timestamp")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                match ev.get("type").and_then(Value::as_str) {
                    Some("timeline") => {
                        if let Some(item_val) = ev.get("item")
                            && let Ok(item) = serde_json::from_value(item_val.clone())
                        {
                            let cursor = msg.get("seq").and_then(Value::as_u64).map(|seq| {
                                TimelineCursor {
                                    epoch: msg
                                        .get("epoch")
                                        .and_then(Value::as_str)
                                        .unwrap_or("live")
                                        .to_owned(),
                                    seq,
                                }
                            });
                            let _ = tx.send(DaemonEvent::TimelineStreamItem {
                                agent_id,
                                live: LiveItem::new(item, ts, cursor),
                            });
                        }
                    }
                    Some("turn_completed") => {
                        let _ = tx.send(DaemonEvent::TurnEnded {
                            agent_id,
                            outcome: TurnOutcome::Completed,
                        });
                    }
                    Some("turn_failed") => {
                        let err = ev
                            .get("error")
                            .and_then(Value::as_str)
                            .unwrap_or("Turn failed")
                            .to_owned();
                        let _ = tx.send(DaemonEvent::TurnEnded {
                            agent_id,
                            outcome: TurnOutcome::Failed(err),
                        });
                    }
                    Some("permission_requested") => {
                        if let Some(req_val) = ev.get("request")
                            && let Ok(request) =
                                serde_json::from_value::<AgentPermissionRequest>(req_val.clone())
                        {
                            let _ = tx.send(DaemonEvent::PermissionRequested { agent_id, request });
                        }
                    }
                    Some("permission_resolved") => {
                        if let Some(request_id) =
                            ev.get("requestId").and_then(Value::as_str).map(str::to_owned)
                        {
                            let _ = tx.send(DaemonEvent::PermissionResolved {
                                agent_id,
                                request_id,
                            });
                        }
                    }
                    _ => {}
                }
            }
            "fetch_agent_timeline_response" => {
                let req_id = msg
                    .get("requestId")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let agent_id = match self.pending.remove(req_id) {
                    Some(PendingReq::FetchTimeline(id)) => id,
                    _ => msg
                        .get("agentId")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                };
                if !agent_id.is_empty() {
                    let entries: Vec<TimelineEntryPayload> = msg
                        .get("entries")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|v| serde_json::from_value(v.clone()).ok())
                                .collect()
                        })
                        .unwrap_or_default();
                    let _ = tx.send(DaemonEvent::TimelineLoaded {
                        agent_id,
                        page: TimelinePage {
                            entries,
                            is_older: false,
                            start: None,
                            end: None,
                            has_older: msg
                                .get("hasOlder")
                                .and_then(Value::as_bool)
                                .unwrap_or(false),
                        },
                        prepared: None,
                    });
                }
            }
            "send_agent_message_response" => {
                if let Some(req_id) = msg.get("requestId").and_then(Value::as_str)
                    && let Some(PendingReq::SendMessage(client_message_id)) =
                        self.pending.remove(req_id)
                {
                    let error = msg
                        .get("error")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    let _ = tx.send(DaemonEvent::MessageAnswered {
                        client_message_id,
                        queued: false,
                        error,
                    });
                }
            }
            "create_agent_response" => {
                if let Some(req_id) = msg.get("requestId").and_then(Value::as_str) {
                    self.pending.remove(req_id);
                }
                if let Some(agent_val) = msg.get("agent")
                    && let Ok(agent) = serde_json::from_value::<AgentSnapshot>(agent_val.clone())
                {
                    let _ = tx.send(DaemonEvent::AgentCreated { agent, error: None });
                } else if let Some(err) = msg.get("error").and_then(Value::as_str) {
                    let _ = tx.send(DaemonEvent::CreateFailed(err.to_owned()));
                }
            }
            "file_explorer_response" => {
                let req_id = msg
                    .get("requestId")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let error = msg.get("error").and_then(Value::as_str).map(str::to_owned);
                match self.pending.remove(req_id) {
                    Some(PendingReq::ListFiles { cwd, path }) => {
                        let entries: Vec<FileEntry> = msg
                            .get("entries")
                            .and_then(Value::as_array)
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(|v| serde_json::from_value(v.clone()).ok())
                                    .collect()
                            })
                            .unwrap_or_default();
                        let _ = tx.send(DaemonEvent::FileListLoaded {
                            cwd,
                            path,
                            entries,
                            error,
                        });
                    }
                    Some(PendingReq::ReadFile {
                        request_id,
                        cwd,
                        path,
                    }) => {
                        let content = msg
                            .get("content")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned();
                        let _ = tx.send(DaemonEvent::FileContentLoaded {
                            request_id: Some(request_id),
                            cwd,
                            path,
                            content,
                            error,
                        });
                    }
                    _ => {}
                }
            }
            "checkout_status_response" => {
                if let Some(req_id) = msg.get("requestId").and_then(Value::as_str) {
                    self.pending.remove(req_id);
                }
                if let Some(status) = CheckoutStatus::from_payload(msg) {
                    let _ = tx.send(DaemonEvent::CheckoutStatus(status));
                }
            }
            "checkout_diff_response" => {
                if let Some(req_id) = msg.get("requestId").and_then(Value::as_str)
                    && let Some(PendingReq::FetchDiff {
                        cwd,
                        compare,
                        epoch,
                    }) = self.pending.remove(req_id)
                {
                    let files: Vec<ParsedDiffFile> = msg
                        .get("files")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|v| serde_json::from_value(v.clone()).ok())
                                .collect()
                        })
                        .unwrap_or_default();
                    let error = msg.get("error").and_then(Value::as_str).map(str::to_owned);
                    let _ = tx.send(DaemonEvent::DiffLoaded {
                        cwd,
                        compare,
                        epoch,
                        files,
                        error,
                        complete: true,
                    });
                }
            }
            _ => {}
        }
        ctx.request_repaint();
    }
}
