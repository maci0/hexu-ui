//! Browser `web_sys::WebSocket` client translating JSON protocol frames to/from `UiCommand` and
//! `DaemonEvent` for live Hexu server connections on `wasm32-unknown-unknown`.

use crate::client::steer_queue::QueueReply;
use crate::client::{DaemonEvent, LiveItem, TimelinePage, TurnOutcome, UiCommand};
use crate::protocol::{
    AgentPermissionRequest, AgentSnapshot, CheckoutStatus, DiffCompare, FileEntry, ParsedDiffFile,
    ProjectDescriptor, ProjectPlacement, ProviderSnapshotEntry, ServerInfo, TimelineCursor,
    TimelineEntryPayload, WorkspaceDescriptor, build_apply_agent_options_for_provider,
    build_cancel_agent, build_clear_attention, build_create_agent, build_delete_agent,
    build_file_explorer_list, build_file_explorer_read, build_permission_response,
    build_send_message, build_set_mode_for_provider, build_set_model_for_provider,
    build_set_thinking_for_provider, build_set_workspace_pin, build_subscribe_timeline,
    build_workspace_create,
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
    FetchTimeline { agent_id: String, is_older: bool },
    PrefetchFilesRoot { cwd: String },
    ListFiles { cwd: String, path: String },
    ReadFile { request_id: String, cwd: String, path: String },
    FetchDiff { cwd: String, compare: DiffCompare, epoch: u64 },
    FetchCheckoutStatus,
    SendMessage(String),
    CreateAgent,
    CreateWorkspace,
}

fn format_close_reason(code: u16, reason: &str) -> String {
    let trimmed = reason.trim();
    if !trimmed.is_empty() {
        return trimmed.to_owned();
    }
    match code {
        1000 => "Disconnected from server.".to_owned(),
        1001 => "Server closed the connection.".to_owned(),
        1006 => "Connection lost unexpectedly (server unreachable).".to_owned(),
        1008 => "Connection rejected by server policy or authentication.".to_owned(),
        1011 => "Server encountered an internal error.".to_owned(),
        _ => format!("Disconnected (code {code})."),
    }
}

pub struct LiveWsBackend {
    url: String,
    password: Option<String>,
    #[cfg(target_arch = "wasm32")]
    socket: ws_impl::BrowserSocket,
    pending: HashMap<String, PendingReq>,
    next_id: u64,
    connected: bool,
    rejected_reason: Option<String>,
    last_error: Option<String>,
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
            rejected_reason: None,
            last_error: None,
        }
    }

    fn fail_pending(&mut self, reason: &str, tx: &Sender<DaemonEvent>) {
        for (_, req) in self.pending.drain() {
            match req {
                PendingReq::SendMessage(client_message_id) => {
                    let _ = tx.send(DaemonEvent::MessageAnswered {
                        client_message_id,
                        queued: false,
                        error: Some(reason.to_owned()),
                    });
                }
                PendingReq::PrefetchFilesRoot { cwd } => {
                    let _ = tx.send(DaemonEvent::PrefetchedFilesRoot {
                        cwd,
                        entries: Vec::new(),
                        error: Some(reason.to_owned()),
                    });
                }
                PendingReq::ListFiles { cwd, path } => {
                    let _ = tx.send(DaemonEvent::FileListLoaded {
                        cwd,
                        path,
                        entries: Vec::new(),
                        error: Some(reason.to_owned()),
                    });
                }
                PendingReq::ReadFile {
                    request_id,
                    cwd,
                    path,
                } => {
                    let _ = tx.send(DaemonEvent::FileContentLoaded {
                        request_id: Some(request_id),
                        cwd,
                        path,
                        content: String::new(),
                        error: Some(reason.to_owned()),
                    });
                }
                PendingReq::FetchDiff {
                    cwd,
                    compare,
                    epoch,
                } => {
                    let _ = tx.send(DaemonEvent::DiffLoaded {
                        cwd,
                        compare,
                        epoch,
                        files: Vec::new(),
                        error: Some(reason.to_owned()),
                        complete: true,
                    });
                }
                PendingReq::CreateAgent | PendingReq::CreateWorkspace => {
                    let _ = tx.send(DaemonEvent::CreateFailed(reason.to_owned()));
                }
                PendingReq::FetchTimeline { .. } | PendingReq::FetchCheckoutStatus => {}
            }
        }
    }

    fn handle_socket_closed(&mut self, code: u16, reason: &str, tx: &Sender<DaemonEvent>) {
        self.connected = false;
        let last_err = self.last_error.take();
        if let Some(rejected) = self.rejected_reason.take() {
            // Preserve the specific `hello.rejected` reason instead of overwriting it with
            // the generic close code emitted right after rejection.
            self.fail_pending(&rejected, tx);
            return;
        }
        let msg = if !reason.trim().is_empty() {
            reason.trim().to_owned()
        } else if let Some(err) = last_err.filter(|e| e != "WebSocket connection error.") {
            err
        } else {
            format_close_reason(code, reason)
        };
        self.fail_pending(&msg, tx);
        let _ = tx.send(DaemonEvent::Disconnected { reason: msg });
    }

    pub fn connect(&mut self, tx: &Sender<DaemonEvent>, ctx: &egui::Context) {
        self.connected = false;
        self.rejected_reason = None;
        self.last_error = None;
        self.fail_pending("Reconnecting to server.", tx);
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
                        // Browsers follow WebSocket `error` with `close`; stash the detail so
                        // `handle_socket_closed` emits a single, clear Disconnected event.
                        self.last_error = Some(detail);
                    }
                    ws_impl::SocketEvent::Closed { code, reason } => {
                        self.handle_socket_closed(code, &reason, tx);
                        ctx.request_repaint();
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
            UiCommand::SteerQueue(request) => {
                let _ = self.send_raw(&request.encode());
            }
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
                let is_older = before.is_some();
                let mut payload = json!({
                    "agentId": agent_id,
                    "direction": "tail",
                    "limit": limit,
                });
                if let Some(cursor) = before {
                    payload["direction"] = json!("before");
                    payload["cursor"] = json!({ "epoch": cursor.epoch, "seq": cursor.seq });
                }
                if self
                    .send_json(&json!({
                        "type": "session",
                        "message": {
                            "type": "fetch_agent_timeline_request",
                            "requestId": req_id,
                            "agentId": payload["agentId"],
                            "direction": payload["direction"],
                            "limit": limit,
                            "cursor": payload.get("cursor"),
                        }
                    }))
                    .is_ok()
                {
                    self.pending
                        .insert(req_id, PendingReq::FetchTimeline { agent_id, is_older });
                }
            }
            UiCommand::SubscribeTimelines { agent_ids } => {
                let req_id = self.next_req_id("sub");
                let frame = build_subscribe_timeline(&req_id, &agent_ids);
                let _ = self.send_raw(&frame);
            }
            UiCommand::SendMessage {
                agent_id,
                text,
                client_message_id,
                active_turn_behavior,
                images,
            } => {
                let req_id = self.next_req_id("msg");
                let frame = build_send_message(
                    &req_id,
                    &agent_id,
                    &text,
                    &client_message_id,
                    &active_turn_behavior,
                    &images,
                );
                if let Err(err) = self.send_raw(&frame) {
                    let _ = tx.send(DaemonEvent::MessageAnswered {
                        client_message_id,
                        queued: false,
                        error: Some(err),
                    });
                    ctx.request_repaint();
                } else {
                    self.pending.insert(
                        req_id,
                        PendingReq::SendMessage(client_message_id),
                    );
                }
            }
            UiCommand::CancelAgent { agent_id } => {
                let req_id = self.next_req_id("cancel");
                let _ = self.send_raw(&build_cancel_agent(&req_id, &agent_id));
            }
            UiCommand::ClearAttention { agent_id } => {
                let _ = self.send_raw(&build_clear_attention(&agent_id));
            }
            UiCommand::DeleteAgent { agent_id } => {
                let req_id = self.next_req_id("del");
                let _ = self.send_raw(&build_delete_agent(&req_id, &agent_id));
            }
            UiCommand::CreateAgent(params) => {
                let req_id = self.next_req_id("create");
                if let Err(err) = self.send_raw(&build_create_agent(&req_id, &params)) {
                    let _ = tx.send(DaemonEvent::CreateFailed(err));
                    ctx.request_repaint();
                } else {
                    self.pending.insert(req_id, PendingReq::CreateAgent);
                }
            }
            UiCommand::CreateWorkspace(params) => {
                let req_id = self.next_req_id("wks");
                if let Err(err) = self.send_raw(&build_workspace_create(&req_id, &params)) {
                    let _ = tx.send(DaemonEvent::CreateFailed(err));
                    ctx.request_repaint();
                } else {
                    self.pending.insert(req_id, PendingReq::CreateWorkspace);
                }
            }
            UiCommand::SetWorkspacePin {
                workspace_id,
                pinned,
            } => {
                let req_id = self.next_req_id("pin");
                let _ = self.send_raw(&build_set_workspace_pin(&req_id, &workspace_id, pinned));
            }
            UiCommand::SetModel {
                request_id,
                agent_id,
                model_id,
                expected_provider,
            } => {
                let _ = self.send_raw(&build_set_model_for_provider(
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
                let _ = self.send_raw(&build_set_mode_for_provider(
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
                let _ = self.send_raw(&build_set_thinking_for_provider(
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
                let _ = self.send_raw(&build_apply_agent_options_for_provider(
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
                let _ = self.send_raw(&build_permission_response(&agent_id, &request_id, &answer));
            }
            UiCommand::PrefetchFilesRoot(cwd) => {
                let req_id = self.next_req_id("ls-root");
                if let Err(err) = self.send_raw(&build_file_explorer_list(&req_id, &cwd, None)) {
                    let _ = tx.send(DaemonEvent::PrefetchedFilesRoot {
                        cwd,
                        entries: Vec::new(),
                        error: Some(err),
                    });
                    ctx.request_repaint();
                } else {
                    self.pending
                        .insert(req_id, PendingReq::PrefetchFilesRoot { cwd });
                }
            }
            UiCommand::ListFiles { cwd, path } => {
                let req_id = self.next_req_id("ls");
                let rel = path.clone().unwrap_or_default();
                if let Err(err) =
                    self.send_raw(&build_file_explorer_list(&req_id, &cwd, path.as_deref()))
                {
                    let _ = tx.send(DaemonEvent::FileListLoaded {
                        cwd,
                        path: rel,
                        entries: Vec::new(),
                        error: Some(err),
                    });
                    ctx.request_repaint();
                } else {
                    self.pending
                        .insert(req_id, PendingReq::ListFiles { cwd, path: rel });
                }
            }
            UiCommand::ReadFile {
                request_id,
                cwd,
                path,
            } => {
                let req_id = self.next_req_id("cat");
                if let Err(err) = self.send_raw(&build_file_explorer_read(&req_id, &cwd, &path)) {
                    let _ = tx.send(DaemonEvent::FileContentLoaded {
                        request_id: Some(request_id),
                        cwd,
                        path,
                        content: String::new(),
                        error: Some(err),
                    });
                    ctx.request_repaint();
                } else {
                    self.pending.insert(
                        req_id,
                        PendingReq::ReadFile {
                            request_id,
                            cwd,
                            path,
                        },
                    );
                }
            }
            UiCommand::FetchCheckoutStatus { cwd } => {
                let req_id = self.next_req_id("git-status");
                if self
                    .send_json(&json!({
                        "type": "session",
                        "message": {
                            "type": "checkout_status_request",
                            "requestId": req_id,
                            "cwd": cwd,
                        }
                    }))
                    .is_ok()
                {
                    self.pending.insert(req_id, PendingReq::FetchCheckoutStatus);
                }
            }
            UiCommand::FetchDiff {
                cwd,
                compare,
                ignore_whitespace,
                epoch,
                ..
            } => {
                let req_id = self.next_req_id("diff");
                let payload = json!({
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
                });
                if let Err(err) = self.send_json(&payload) {
                    let _ = tx.send(DaemonEvent::DiffLoaded {
                        cwd,
                        compare,
                        epoch,
                        files: Vec::new(),
                        error: Some(err),
                        complete: true,
                    });
                    ctx.request_repaint();
                } else {
                    self.pending.insert(
                        req_id,
                        PendingReq::FetchDiff {
                            cwd,
                            compare,
                            epoch,
                        },
                    );
                }
            }
            _ => {}
        }
    }

    fn next_req_id(&mut self, prefix: &str) -> String {
        let n = self.next_id;
        self.next_id += 1;
        format!("web-{prefix}-{n}")
    }

    fn send_raw(&self, text: &str) -> Result<(), String> {
        #[cfg(target_arch = "wasm32")]
        {
            self.socket.send_text(text)
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let _ = text;
            Ok(())
        }
    }

    fn send_json(&self, value: &Value) -> Result<(), String> {
        let text = serde_json::to_string(value).map_err(|err| err.to_string())?;
        self.send_raw(&text)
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
        let _ = self.send_json(&msg);
    }

    fn request_snapshots(&mut self) {
        let req_agents = self.next_req_id("agents");
        let _ = self.send_json(&json!({
            "type": "session",
            "message": { "type": "fetch_agents_request", "requestId": req_agents }
        }));
        let req_ws = self.next_req_id("workspaces");
        let _ = self.send_json(&json!({
            "type": "session",
            "message": { "type": "fetch_workspaces_request", "requestId": req_ws }
        }));
        let req_prov = self.next_req_id("providers");
        let _ = self.send_json(&json!({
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
            "hello.rejected" => {
                self.connected = false;
                let reason = payload
                    .get("reason")
                    .or_else(|| payload.get("message"))
                    .or_else(|| payload.get("error"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Connection rejected by server.")
                    .to_owned();
                self.rejected_reason = Some(reason.clone());
                self.fail_pending(&reason, tx);
                let _ = tx.send(DaemonEvent::Disconnected { reason });
            }
            "fetch_providers_response" | "providers_update" => {
                if let Some(arr) = payload.get("providers").and_then(Value::as_array) {
                    let list: Vec<ProviderSnapshotEntry> = arr
                        .iter()
                        .filter_map(|v| serde_json::from_value(v.clone()).ok())
                        .collect();
                    let _ = tx.send(DaemonEvent::ProvidersSnapshot(list));
                }
            }
            "fetch_workspaces_response" | "workspaces_update" => {
                let workspaces: Vec<WorkspaceDescriptor> = payload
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
            "workspace_update" => {
                let kind = payload.get("kind").and_then(Value::as_str).unwrap_or("");
                if kind == "upsert" {
                    if let Some(ws_val) = payload.get("workspace")
                        && let Ok(ws) = serde_json::from_value::<WorkspaceDescriptor>(ws_val.clone())
                    {
                        let _ = tx.send(DaemonEvent::WorkspaceUpsert(ws));
                    }
                } else if kind == "remove"
                    && let Some(id) = payload.get("id").and_then(Value::as_str)
                {
                    let empty_project = payload
                        .get("emptyProject")
                        .and_then(|v| serde_json::from_value::<ProjectDescriptor>(v.clone()).ok());
                    let removed_project_id = payload
                        .get("removedProjectId")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    let _ = tx.send(DaemonEvent::WorkspaceRemove {
                        id: id.to_owned(),
                        empty_project,
                        removed_project_id,
                    });
                }
            }
            "create_workspace_response" => {
                if let Some(req_id) = payload
                    .get("requestId")
                    .or_else(|| msg.get("requestId"))
                    .and_then(Value::as_str)
                {
                    self.pending.remove(req_id);
                }
                if let Some(ws_val) = payload.get("workspace")
                    && let Ok(workspace) =
                        serde_json::from_value::<WorkspaceDescriptor>(ws_val.clone())
                {
                    let agent = payload.get("agent").and_then(|v| {
                        let mut snap = serde_json::from_value::<AgentSnapshot>(v.clone()).ok()?;
                        snap.normalize_option_controls();
                        Some(snap)
                    });
                    let error = payload
                        .get("error")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    let _ = tx.send(DaemonEvent::WorkspaceCreated {
                        workspace,
                        agent,
                        error,
                    });
                } else if let Some(err) = payload.get("error").and_then(Value::as_str) {
                    let _ = tx.send(DaemonEvent::CreateFailed(err.to_owned()));
                }
            }
            "fetch_agents_response" | "agents_update" => {
                if let Some(arr) = payload
                    .get("entries")
                    .or_else(|| payload.get("agents"))
                    .and_then(Value::as_array)
                {
                    let mut out = Vec::with_capacity(arr.len());
                    for entry in arr {
                        let agent_val = entry.get("agent").unwrap_or(entry);
                        if let Ok(mut snap) =
                            serde_json::from_value::<AgentSnapshot>(agent_val.clone())
                        {
                            snap.normalize_option_controls();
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
                let agent_val = payload.get("agent").unwrap_or(payload);
                if let Ok(mut snap) = serde_json::from_value::<AgentSnapshot>(agent_val.clone()) {
                    snap.normalize_option_controls();
                    let placement = payload
                        .get("project")
                        .and_then(|p| serde_json::from_value::<ProjectPlacement>(p.clone()).ok());
                    let _ = tx.send(DaemonEvent::AgentUpsert(snap, placement));
                }
            }
            "agent_archived" | "agent_deleted" => {
                if let Some(id) = payload.get("agentId").and_then(Value::as_str) {
                    let _ = tx.send(DaemonEvent::AgentRemove(id.to_owned()));
                }
            }
            "agent_stream" => {
                let Some(agent_id) = payload
                    .get("agentId")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                else {
                    return;
                };
                let Some(ev) = payload.get("event") else {
                    return;
                };
                let ts = payload
                    .get("timestamp")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                match ev.get("type").and_then(Value::as_str) {
                    Some("timeline") => {
                        if let Some(item_val) = ev.get("item")
                            && let Ok(item) = serde_json::from_value(item_val.clone())
                        {
                            let cursor = payload.get("seq").and_then(Value::as_u64).map(|seq| {
                                TimelineCursor {
                                    epoch: payload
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
                    Some("turn_canceled") => {
                        let _ = tx.send(DaemonEvent::TurnEnded {
                            agent_id,
                            outcome: TurnOutcome::Canceled,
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
                let req_id = payload
                    .get("requestId")
                    .or_else(|| msg.get("requestId"))
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let (agent_id, pending_older) = match self.pending.remove(req_id) {
                    Some(PendingReq::FetchTimeline { agent_id, is_older }) => (agent_id, is_older),
                    _ => (
                        payload
                            .get("agentId")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned(),
                        false,
                    ),
                };
                if !agent_id.is_empty() {
                    let entries: Vec<TimelineEntryPayload> = payload
                        .get("entries")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|v| serde_json::from_value(v.clone()).ok())
                                .collect()
                        })
                        .unwrap_or_default();
                    let reset = payload
                        .get("reset")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let is_older = !reset
                        && (payload.get("direction").and_then(Value::as_str) == Some("before")
                            || pending_older);
                    let start = payload
                        .get("startCursor")
                        .and_then(|v| serde_json::from_value::<TimelineCursor>(v.clone()).ok());
                    let end = payload
                        .get("endCursor")
                        .and_then(|v| serde_json::from_value::<TimelineCursor>(v.clone()).ok());
                    let _ = tx.send(DaemonEvent::TimelineLoaded {
                        agent_id,
                        page: TimelinePage {
                            entries,
                            is_older,
                            start,
                            end,
                            has_older: payload
                                .get("hasOlder")
                                .and_then(Value::as_bool)
                                .unwrap_or(false),
                        },
                        prepared: None,
                    });
                }
            }
            "send_agent_message_response" => {
                if let Some(req_id) = payload
                    .get("requestId")
                    .or_else(|| msg.get("requestId"))
                    .and_then(Value::as_str)
                    && let Some(PendingReq::SendMessage(client_message_id)) =
                        self.pending.remove(req_id)
                {
                    let error = payload
                        .get("error")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    let _ = tx.send(DaemonEvent::MessageAnswered {
                        client_message_id,
                        queued: payload
                            .get("queued")
                            .and_then(Value::as_bool)
                            .unwrap_or(false),
                        error,
                    });
                }
            }
            "create_agent_response" => {
                if let Some(req_id) = payload
                    .get("requestId")
                    .or_else(|| msg.get("requestId"))
                    .and_then(Value::as_str)
                {
                    self.pending.remove(req_id);
                }
                if let Some(agent_val) = payload.get("agent")
                    && let Ok(mut agent) =
                        serde_json::from_value::<AgentSnapshot>(agent_val.clone())
                {
                    agent.normalize_option_controls();
                    let _ = tx.send(DaemonEvent::AgentCreated { agent, error: None });
                } else if let Some(err) = payload.get("error").and_then(Value::as_str) {
                    let _ = tx.send(DaemonEvent::CreateFailed(err.to_owned()));
                }
            }
            "file_explorer_response" => {
                let req_id = payload
                    .get("requestId")
                    .or_else(|| msg.get("requestId"))
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let error = payload
                    .get("error")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                match self.pending.remove(req_id) {
                    Some(PendingReq::PrefetchFilesRoot { cwd }) => {
                        let entries: Vec<FileEntry> = payload
                            .get("entries")
                            .and_then(Value::as_array)
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(|v| serde_json::from_value(v.clone()).ok())
                                    .collect()
                            })
                            .unwrap_or_default();
                        let _ = tx.send(DaemonEvent::PrefetchedFilesRoot {
                            cwd,
                            entries,
                            error,
                        });
                    }
                    Some(PendingReq::ListFiles { cwd, path }) => {
                        let entries: Vec<FileEntry> = payload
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
                        let content = payload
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
                if let Some(req_id) = payload
                    .get("requestId")
                    .or_else(|| msg.get("requestId"))
                    .and_then(Value::as_str)
                {
                    self.pending.remove(req_id);
                }
                if let Some(status) = CheckoutStatus::from_payload(payload) {
                    let _ = tx.send(DaemonEvent::CheckoutStatus(status));
                }
            }
            "checkout_diff_response" => {
                if let Some(req_id) = payload
                    .get("requestId")
                    .or_else(|| msg.get("requestId"))
                    .and_then(Value::as_str)
                    && let Some(PendingReq::FetchDiff {
                        cwd,
                        compare,
                        epoch,
                    }) = self.pending.remove(req_id)
                {
                    let files: Vec<ParsedDiffFile> = payload
                        .get("files")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|v| serde_json::from_value(v.clone()).ok())
                                .collect()
                        })
                        .unwrap_or_default();
                    let error = payload
                        .get("error")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crossbeam_channel::unbounded;

    #[test]
    fn formats_human_readable_close_reasons() {
        assert_eq!(format_close_reason(1000, "custom"), "custom");
        assert_eq!(
            format_close_reason(1006, ""),
            "Connection lost unexpectedly (server unreachable)."
        );
        assert_eq!(
            format_close_reason(1008, "   "),
            "Connection rejected by server policy or authentication."
        );
        assert_eq!(format_close_reason(4001, ""), "Disconnected (code 4001).");
    }

    #[test]
    fn handles_hello_rejected_without_overwrite_on_close() {
        let mut backend = LiveWsBackend::new("ws://127.0.0.1:6767/ws".to_owned(), None);
        let (tx, rx) = unbounded();
        let ctx = egui::Context::default();

        backend.handle_inbound_json(
            r#"{"type":"hello.rejected","reason":"Invalid server password."}"#,
            &tx,
            &ctx,
        );
        match rx.try_recv().expect("disconnected event") {
            DaemonEvent::Disconnected { reason } => {
                assert_eq!(reason, "Invalid server password.");
            }
            other => panic!("unexpected event: {other:?}"),
        }

        // Subsequent close code from the server must not overwrite the specific rejection reason.
        backend.handle_socket_closed(1008, "", &tx);
        assert!(rx.try_recv().is_err());

        backend.handle_inbound_json(
            r#"{"type":"session","message":{"type":"agent_stream","payload":{"agentId":"ag-1","event":{"type":"turn_canceled"}}}}"#,
            &tx,
            &ctx,
        );
        match rx.try_recv().expect("turn ended event") {
            DaemonEvent::TurnEnded { agent_id, outcome } => {
                assert_eq!(agent_id, "ag-1");
                assert!(matches!(outcome, TurnOutcome::Canceled));
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }

    #[test]
    fn handles_agent_deleted_workspace_update_and_pending_failures() {
        let mut backend = LiveWsBackend::new("ws://127.0.0.1:6767/ws".to_owned(), None);
        let (tx, rx) = unbounded();
        let ctx = egui::Context::default();

        backend.handle_inbound_json(
            r#"{"type":"session","message":{"type":"agent_deleted","payload":{"agentId":"ag-9"}}}"#,
            &tx,
            &ctx,
        );
        assert!(matches!(
            rx.try_recv().expect("agent remove"),
            DaemonEvent::AgentRemove(id) if id == "ag-9"
        ));

        backend.handle_inbound_json(
            r#"{"type":"session","message":{"type":"workspace_update","payload":{"kind":"remove","id":"wks-2"}}}"#,
            &tx,
            &ctx,
        );
        assert!(matches!(
            rx.try_recv().expect("workspace remove"),
            DaemonEvent::WorkspaceRemove { id, .. } if id == "wks-2"
        ));

        backend.handle_command(
            UiCommand::SendMessage {
                agent_id: "ag-1".to_owned(),
                text: "hello".to_owned(),
                client_message_id: "cm-7".to_owned(),
                active_turn_behavior: "queue".to_owned(),
                images: Vec::new(),
            },
            &tx,
            &ctx,
        );
        backend.handle_socket_closed(1006, "", &tx);
        let events: Vec<_> = rx.try_iter().collect();
        assert!(events.iter().any(|e| matches!(
            e,
            DaemonEvent::MessageAnswered {
                client_message_id,
                error: Some(_),
                ..
            } if client_message_id == "cm-7"
        )));
        assert!(events
            .iter()
            .any(|e| matches!(e, DaemonEvent::Disconnected { .. })));
    }

    #[test]
    fn preserves_timeline_pagination_and_cursors() {
        let mut backend = LiveWsBackend::new("ws://127.0.0.1:6767/ws".to_owned(), None);
        let (tx, rx) = unbounded();
        let ctx = egui::Context::default();

        backend.handle_command(
            UiCommand::FetchTimeline {
                agent_id: "ag-1".to_owned(),
                before: Some(TimelineCursor {
                    epoch: "ep-1".to_owned(),
                    seq: 20,
                }),
                limit: 50,
                hover: false,
            },
            &tx,
            &ctx,
        );

        backend.handle_inbound_json(
            r#"{"type":"session","message":{"type":"fetch_agent_timeline_response","payload":{"requestId":"web-tl-1","agentId":"ag-1","direction":"before","entries":[],"hasOlder":true,"startCursor":{"epoch":"ep-1","seq":1},"endCursor":{"epoch":"ep-1","seq":19}}}}"#,
            &tx,
            &ctx,
        );

        match rx.try_recv().expect("timeline loaded") {
            DaemonEvent::TimelineLoaded { agent_id, page, .. } => {
                assert_eq!(agent_id, "ag-1");
                assert!(page.is_older);
                assert!(page.has_older);
                assert_eq!(page.start.as_ref().map(|c| c.seq), Some(1));
                assert_eq!(page.end.as_ref().map(|c| c.seq), Some(19));
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }
}
