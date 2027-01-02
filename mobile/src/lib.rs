mod connection;
#[path = "../../src/protocol.rs"]
mod protocol;
mod relay;
#[path = "../../src/turbopaseo.rs"]
mod turbopaseo;

use connection::Connection;
use futures_util::{SinkExt, StreamExt};
use protocol::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::{Arc, LazyLock, Mutex};
use tokio::{
    runtime::Runtime,
    sync::mpsc,
    time::{self, Duration, Instant},
};
use tokio_tungstenite::tungstenite::Message;
use turbopaseo::{
    AgentSnapshotOrDelta, TpInboundMessage, TurbopaseoClientSession, negotiate_protocol_version,
};
use uuid::Uuid;

fn id() -> String {
    format!("hexu-ui-{}", Uuid::new_v4())
}

#[derive(Serialize)]
struct Agent {
    id: String,
    title: String,
    project: String,
    status: String,
    #[serde(skip)]
    updated: Option<String>,
    #[serde(skip)]
    snapshot: AgentSnapshot,
}

fn agent_status_str(snapshot: &AgentSnapshot) -> String {
    match snapshot.agent_status() {
        AgentStatus::NeedsInput => "needs_input".into(),
        AgentStatus::Running => "running".into(),
        AgentStatus::Failed => "failed".into(),
        AgentStatus::RateLimited => "rate_limited".into(),
        AgentStatus::Unread => "unread".into(),
        AgentStatus::Idle => {
            if snapshot.status.eq_ignore_ascii_case("closed") {
                "closed".into()
            } else {
                "idle".into()
            }
        }
    }
}

impl Agent {
    fn from_snapshot(snapshot: AgentSnapshot) -> Self {
        let mut agent = Self {
            id: snapshot.id.clone(),
            title: String::new(),
            project: String::new(),
            status: String::new(),
            updated: None,
            snapshot,
        };
        agent.sync_from_snapshot();
        agent
    }

    fn sync_from_snapshot(&mut self) {
        self.title = self.snapshot.display_title().to_owned();
        self.project = self.snapshot.project_name().to_owned();
        self.status = agent_status_str(&self.snapshot);
        self.updated = self.snapshot.updated_at.clone();
    }
}

#[derive(Serialize)]
struct Line {
    role: &'static str,
    text: String,
}

fn non_empty_trimmed(text: &str) -> Option<&str> {
    let trimmed = text.trim();
    (!trimmed.is_empty()).then_some(trimmed)
}

fn line_from_item(item: &TimelineItem) -> Option<Line> {
    let (role, text) = match item {
        TimelineItem::UserMessage { text, images, .. } => {
            let body = text.trim_end();
            let text = if !body.trim().is_empty() {
                body.to_owned()
            } else if !images.is_empty() {
                if images.len() == 1 {
                    "[1 image attached]".into()
                } else {
                    format!("[{} images attached]", images.len())
                }
            } else {
                return None;
            };
            ("You", text)
        }
        TimelineItem::AssistantMessage { text, .. } => {
            ("Assistant", text.trim_end().to_owned())
        }
        TimelineItem::Error { message } => ("Error", message.trim().to_owned()),
        TimelineItem::Notification { message, .. } => ("Notice", message.trim().to_owned()),
        TimelineItem::ToolCall {
            name, mcp, status, ..
        } => {
            let tool_name = non_empty_trimmed(name)
                .map(str::to_owned)
                .or_else(|| {
                    mcp.as_ref().and_then(|m| {
                        let server = m.server.trim();
                        let tool = m.tool.trim();
                        match (server.is_empty(), tool.is_empty()) {
                            (false, false) => Some(format!("{server}/{tool}")),
                            (false, true) => Some(server.to_owned()),
                            (true, false) => Some(tool.to_owned()),
                            (true, true) => None,
                        }
                    })
                })
                .unwrap_or_default();
            let status_text = status.trim().replace('_', " ");
            let text = if tool_name.is_empty() {
                status_text
            } else if status_text.is_empty() {
                tool_name
            } else {
                format!("{tool_name} · {status_text}")
            };
            ("Tool", text)
        }
        _ => return None,
    };
    (!text.trim().is_empty()).then_some(Line { role, text })
}

fn line(entry: &Value) -> Option<Line> {
    let item = TimelineItem::deserialize(&entry["item"]).ok()?;
    line_from_item(&item)
}

#[derive(Default, Serialize)]
struct View {
    connected: bool,
    error: String,
    agents: Vec<Agent>,
    agents_loading: bool,
    selected: String,
    lines: Vec<Line>,
    loading: bool,
    pending: String,
    accepted: String,
    rejected: String,
}

#[derive(Default)]
struct Session {
    view: View,
    subscription: Option<String>,
    timeline: String,
    pending_agent: String,
    refresh: bool,
    turbopaseo_version: u8,
}

enum Command {
    Open(String),
    Send(String, String),
}

impl Session {
    fn fetch(&mut self) -> String {
        self.timeline = id();
        self.refresh = false;
        build_fetch_timeline(&self.timeline, &self.view.selected, None, 100)
    }

    fn command(&mut self, command: Command) -> Vec<String> {
        let v = &mut self.view;
        v.error.clear();
        match command {
            Command::Open(agent) => {
                v.lines.clear();
                v.selected = agent;
                v.loading = !v.selected.is_empty();
                self.timeline.clear();
                self.refresh = false;
                let ids = if v.loading {
                    std::slice::from_ref(&v.selected)
                } else {
                    &[]
                };
                let mut out = vec![build_subscribe_timeline(&id(), ids)];
                if v.loading {
                    out.push(self.fetch());
                }
                out
            }
            Command::Send(agent, text) => {
                if agent.is_empty()
                    || agent != v.selected
                    || !v.pending.is_empty()
                    || text.trim().is_empty()
                {
                    return vec![];
                }
                v.pending = id();
                self.pending_agent = agent.clone();
                vec![build_send_message(
                    &v.pending,
                    &agent,
                    &text,
                    &v.pending,
                    "queue",
                    &[],
                )]
            }
        }
    }

    fn sort_agents(&mut self) {
        self.view.agents.sort_by(|a, b| {
            b.updated
                .cmp(&a.updated)
                .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase()))
                .then_with(|| a.id.cmp(&b.id))
        });
    }

    fn upsert_snapshot(&mut self, a: AgentSnapshot) {
        self.view.agents.retain(|old| old.id != a.id);
        if !a.id.is_empty() && a.archived_at.is_none() {
            self.view.agents.push(Agent::from_snapshot(a));
        }
    }

    fn upsert(&mut self, value: &Value) {
        let Ok(a) = AgentSnapshot::deserialize(value) else {
            return;
        };
        self.upsert_snapshot(a);
    }

    fn receive_tp(&mut self, msg: TpInboundMessage, out: &mut Vec<String>) -> Result<bool, String> {
        match msg {
            TpInboundMessage::FetchAgentsResponse { error, entries, .. } => {
                self.view.agents_loading = false;
                if let Some(err) = error.as_deref().and_then(non_empty_trimmed) {
                    return Err(err.into());
                }
                self.view.agents.clear();
                for entry in entries {
                    let agent = match entry {
                        AgentSnapshotOrDelta::Full(a, _) => *a,
                        AgentSnapshotOrDelta::FastDelta(d) => d.into_snapshot(),
                        AgentSnapshotOrDelta::Delta(d) => d.into_snapshot(),
                    };
                    self.upsert_snapshot(agent);
                }
            }
            TpInboundMessage::AgentRemove(id) => {
                self.view.agents.retain(|a| a.id != id);
            }
            TpInboundMessage::AgentUpsert { agent, .. } => {
                self.upsert_snapshot(*agent);
            }
            TpInboundMessage::AgentFastDelta(d) => {
                if let Some(existing) = self.view.agents.iter_mut().find(|a| a.id == d.id.as_ref()) {
                    d.apply_to(&mut existing.snapshot);
                    existing.sync_from_snapshot();
                } else {
                    self.upsert_snapshot(d.into_snapshot());
                }
            }
            TpInboundMessage::AgentDelta(d) => {
                let id = d.id.clone();
                if let Some(existing) = self.view.agents.iter_mut().find(|a| a.id == id) {
                    d.apply_to(&mut existing.snapshot);
                    if existing.snapshot.archived_at.is_some() {
                        self.view.agents.retain(|a| a.id != id);
                    } else {
                        existing.sync_from_snapshot();
                    }
                } else {
                    self.upsert_snapshot(d.into_snapshot());
                }
            }
            TpInboundMessage::SubscriptionResponse {
                kind: 0,
                subscription_id,
                error,
                ..
            } => {
                if let Some(next) = subscription_id
                    && let Some(old) = self.subscription.replace(next.clone())
                    && old != next
                {
                    out.push(build_release_subscription(&id(), &old));
                }
                let Some(error) = error.as_deref().and_then(non_empty_trimmed) else {
                    return Ok(false);
                };
                self.view.error = error.into();
            }
            TpInboundMessage::FetchTimelineResponse {
                request_id,
                agent_id,
                error,
                entries,
                ..
            } if request_id.as_deref() == Some(self.timeline.as_str())
                && agent_id == self.view.selected =>
            {
                self.timeline.clear();
                self.view.loading = false;
                if let Some(err) = error.as_deref().and_then(non_empty_trimmed) {
                    self.view.error = err.into();
                } else {
                    self.view.lines = entries.iter().filter_map(|e| line_from_item(&e.item)).collect();
                }
            }
            TpInboundMessage::AgentStreamText { agent_id, .. }
                if agent_id.as_ref() == self.view.selected =>
            {
                self.refresh = true;
                return Ok(false);
            }
            TpInboundMessage::AgentStream { agent_id, .. }
            | TpInboundMessage::TimelineInvalidate { agent_id, .. }
                if agent_id == self.view.selected =>
            {
                self.refresh = true;
                return Ok(false);
            }
            TpInboundMessage::SendMessageResponse {
                request_id,
                accepted,
                error,
                ..
            } if request_id == self.view.pending => {
                let request = std::mem::take(&mut self.view.pending);
                let sent_agent = std::mem::take(&mut self.pending_agent);
                if accepted {
                    self.view.error.clear();
                    self.view.accepted = request;
                    if sent_agent == self.view.selected {
                        self.refresh = true;
                    }
                } else {
                    self.view.rejected = request;
                    if sent_agent == self.view.selected {
                        self.view.error = error
                            .as_deref()
                            .and_then(non_empty_trimmed)
                            .unwrap_or("Message rejected")
                            .into();
                    }
                }
            }
            TpInboundMessage::GenericSession { msg_type, payload } => {
                let synth = serde_json::json!({
                    "type": "session",
                    "message": { "type": msg_type, "payload": payload },
                });
                return self.receive(&synth, out);
            }
            TpInboundMessage::GenericTop(val) => {
                return self.receive(&val, out);
            }
            _ => return Ok(false),
        }
        self.sort_agents();
        Ok(true)
    }

    fn receive(&mut self, frame: &Value, out: &mut Vec<String>) -> Result<bool, String> {
        if frame["type"] == "hello.rejected" {
            return Err(hello_rejection_message(frame));
        }
        let msg = &frame["message"];
        let p = &msg["payload"];
        let error = p["error"].as_str().and_then(non_empty_trimmed);
        match msg["type"].as_str().unwrap_or_default() {
            "status" if p["status"] == "server_info" && !self.view.connected => {
                self.view.connected = true;
                self.view.agents_loading = true;
                self.turbopaseo_version = p["features"]["turbopaseo"]
                    .as_u64()
                    .and_then(|v| u8::try_from(v).ok())
                    .map_or(0, negotiate_protocol_version);
                out.push(build_fetch_agents(&id()));
            }
            "fetch_agents_response" => {
                self.view.agents_loading = false;
                if let Some(err) = error {
                    return Err(err.into());
                }
                self.view.agents.clear();
                for entry in p["entries"].as_array().ok_or("Invalid agent directory")? {
                    self.upsert(&entry["agent"]);
                }
            }
            "agent_update" if p["kind"] == "remove" => {
                self.view.agents.retain(|a| p["agentId"] != a.id);
            }
            "agent_update" => self.upsert(&p["agent"]),
            "agent_status" => self.upsert(&p["info"]),
            "agent.timeline.set_subscription.response" => {
                if let Some(next) = p["subscriptionId"].as_str()
                    && let Some(old) = self.subscription.replace(next.into())
                    && old != next
                {
                    out.push(build_release_subscription(&id(), &old));
                }
                let Some(error) = error else { return Ok(false) };
                self.view.error = error.into();
            }
            "fetch_agent_timeline_response"
                if p["requestId"] == self.timeline && p["agentId"] == self.view.selected =>
            {
                self.timeline.clear();
                self.view.loading = false;
                if let Some(err) = error {
                    self.view.error = err.into();
                } else if let Some(entries) = p["entries"].as_array() {
                    self.view.lines = entries.iter().filter_map(line).collect();
                }
            }
            "agent_stream" | "agent.timeline.replacement" | "agent.timeline.rewind"
                if p["agentId"] == self.view.selected =>
            {
                self.refresh = true;
                return Ok(false);
            }
            "send_agent_message_response" if p["requestId"] == self.view.pending => {
                let request = std::mem::take(&mut self.view.pending);
                let sent_agent = std::mem::take(&mut self.pending_agent);
                if p["accepted"] == true {
                    self.view.error.clear();
                    self.view.accepted = request;
                    if sent_agent == self.view.selected {
                        self.refresh = true;
                    }
                } else {
                    self.view.rejected = request;
                    if sent_agent == self.view.selected {
                        self.view.error = error.unwrap_or("Message rejected").into();
                    }
                }
            }
            _ => return Ok(false),
        }
        self.sort_agents();
        Ok(true)
    }
}

type Updates = Arc<Mutex<Option<String>>>;

fn publish(updates: &Updates, view: &View) {
    let json = serde_json::to_string(view).ok();
    *updates.lock().unwrap_or_else(|e| e.into_inner()) = json;
}

async fn run(
    url: String,
    password: String,
    mut commands: mpsc::UnboundedReceiver<Command>,
    updates: &Updates,
    session: &mut Session,
) -> Result<(), String> {
    use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
    let target = Connection::parse(&url)?;
    let config = target.relay.as_ref().map(|_| {
        WebSocketConfig::default()
            .max_message_size(Some(relay::MAX_MESSAGE))
            .max_frame_size(Some(relay::MAX_MESSAGE))
    });
    let mut ws = target.open_socket(config, false).await?;
    let mut channel = match &target.relay {
        Some(relay) => Some(relay::Channel::open(&mut ws, &relay.key).await?),
        None => None,
    };
    let password = if password.is_empty() {
        target
            .relay
            .and_then(|relay| relay.password)
            .unwrap_or_default()
    } else {
        password
    };
    let hello = build_hello(&id(), Some(&password), None);
    ws.send(session_message(&mut channel, hello)?)
        .await
        .map_err(|e| e.to_string())?;
    let mut tp: Option<TurbopaseoClientSession> = None;
    let mut tp_batch: Vec<TpInboundMessage> = Vec::with_capacity(8);
    let mut tick = time::interval(Duration::from_millis(750));
    let mut last = Instant::now();
    let mut ping = last;
    loop {
        let mut out = vec![];
        let changed = tokio::select! {
            command = commands.recv() => {
                let Some(command) = command else { return Ok(()) };
                out = session.command(command);
                true
            }
            frame = ws.next() => {
                let closed = if session.view.connected {
                    "The daemon closed the connection"
                } else {
                    "The daemon closed the connection during sign-in. Check the host's daemon logs and try again."
                };
                let frame = frame.ok_or(closed)?.map_err(|e| e.to_string())?;
                last = Instant::now();
                let decoded = match (&mut channel, frame) {
                    (_, Message::Close(frame)) => return Err(frame.as_ref()
                        .and_then(|f| hello_close_message(f.code.into(), &f.reason))
                        .or_else(|| relay::close_reason(frame.as_ref()))
                        .unwrap_or(closed)
                        .into()),
                    (Some(channel), frame) => channel.receive(frame)?,
                    (None, frame) => Some(frame),
                };
                match decoded {
                    Some(Message::Text(text)) => {
                        let value = serde_json::from_str(&text).map_err(|_| "Invalid daemon response")?;
                        let dirty = session.receive(&value, &mut out)?;
                        if session.turbopaseo_version > 0 && tp.is_none() {
                            tp = Some(TurbopaseoClientSession::with_version(
                                session.turbopaseo_version,
                            ));
                        }
                        dirty
                    }
                    Some(Message::Binary(bytes))
                        if TurbopaseoClientSession::is_tp_frame(&bytes) =>
                    {
                        if let Some(tp_session) = tp.as_mut() {
                            tp_batch.clear();
                            tp_session
                                .decode_frame(&bytes, &mut tp_batch)
                                .map_err(|_| "Invalid daemon response")?;
                            let mut dirty = false;
                            for msg in tp_batch.drain(..) {
                                dirty |= session.receive_tp(msg, &mut out)?;
                            }
                            dirty
                        } else {
                            false
                        }
                    }
                    _ => false,
                }
            }
            _ = tick.tick() => {
                if !session.view.connected && ping.elapsed().as_secs() > 12 {
                    return Err("The daemon did not finish signing in. Check that the host is online and that the app and daemon are up to date.".into());
                }
                if last.elapsed().as_secs() > 40 {
                    return Err("The daemon stopped responding. Check that the host is online and reconnect.".into());
                }
                if ping.elapsed().as_secs() >= 15 {
                    out.push(build_session_ping(&id(), std::time::UNIX_EPOCH.elapsed().unwrap_or_default().as_millis() as u64));
                    ping = Instant::now();
                }
                if session.refresh && session.timeline.is_empty() && !session.view.selected.is_empty() {
                    out.push(session.fetch());
                }
                false
            }
        };
        if changed {
            publish(updates, &session.view);
        }
        if !out.is_empty() {
            if let Some(tp_session) = tp.as_mut()
                && let Some(bytes) = tp_session.encode_json_batch(&out)
            {
                ws.send(session_binary(&mut channel, &bytes)?)
                    .await
                    .map_err(|e| e.to_string())?;
            } else {
                for message in out {
                    ws.send(session_message(&mut channel, message)?)
                        .await
                        .map_err(|e| e.to_string())?;
                }
            }
        }
    }
}

fn session_message(
    channel: &mut Option<relay::Channel>,
    text: String,
) -> Result<Message, &'static str> {
    match channel {
        Some(channel) => channel.send(text),
        None => Ok(Message::Text(text.into())),
    }
}

fn session_binary(
    channel: &mut Option<relay::Channel>,
    bytes: &[u8],
) -> Result<Message, &'static str> {
    match channel {
        Some(channel) => channel.send_binary(bytes),
        None => Ok(Message::Binary(bytes.to_vec().into())),
    }
}

struct Client {
    task: tokio::task::JoinHandle<()>,
    commands: mpsc::UnboundedSender<Command>,
    updates: Updates,
}

static RUNTIME: LazyLock<Runtime> = LazyLock::new(|| {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
});
static CLIENT: Mutex<Option<Client>> = Mutex::new(None);

pub fn exchange(action: &str, arg: &str, extra: &str) -> Option<String> {
    if action == "connection_info" {
        let target = Connection::parse(arg).ok()?;
        return Some(
            serde_json::json!({
                "host": target.url.host_str(),
                "remember": target.rememberable(),
                "relay": target.relay.is_some(),
            })
            .to_string(),
        );
    }
    let mut slot = CLIENT.lock().unwrap_or_else(|e| e.into_inner());
    if matches!(action, "connect" | "disconnect") {
        if let Some(old) = slot.take() {
            old.task.abort();
        }
        if action == "disconnect" {
            return None;
        }
        let (commands, rx) = mpsc::unbounded_channel();
        let updates = Updates::default();
        let output = updates.clone();
        let (url, password) = (arg.to_owned(), extra.to_owned());
        let task = RUNTIME.spawn(async move {
            let mut session = Session::default();
            if let Err(error) = run(url, password, rx, &output, &mut session).await {
                publish(
                    &output,
                    &View {
                        error,
                        ..View::default()
                    },
                );
            }
        });
        *slot = Some(Client {
            task,
            commands,
            updates,
        });
        return None;
    }
    let client = slot.as_ref()?;
    match action {
        "open" => client.commands.send(Command::Open(arg.into())).ok()?,
        "send" => client
            .commands
            .send(Command::Send(arg.into(), extra.into()))
            .ok()?,
        "poll" => return client.updates.lock().unwrap_or_else(|e| e.into_inner()).take(),
        _ => {}
    }
    None
}

#[cfg(target_os = "ios")]
mod apple {
    use super::exchange;
    use std::ffi::{CStr, CString, c_char};

    #[unsafe(no_mangle)]
    unsafe extern "C" fn hexu_ui_exchange(
        action: *const c_char,
        arg: *const c_char,
        extra: *const c_char,
    ) -> *mut c_char {
        let [action, arg, extra] =
            [action, arg, extra].map(|ptr| unsafe { CStr::from_ptr(ptr) }.to_string_lossy());
        exchange(&action, &arg, &extra)
            .and_then(|s| CString::new(s).ok())
            .map_or(std::ptr::null_mut(), CString::into_raw)
    }

    #[unsafe(no_mangle)]
    unsafe extern "C" fn hexu_ui_free(ptr: *mut c_char) {
        unsafe { drop(CString::from_raw(ptr)) }
    }
}

#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
extern "system" fn Java_ai_hexu_mobile_MainActivity_exchange(
    mut env: jni::JNIEnv,
    _: jni::objects::JObject,
    action: jni::objects::JString,
    arg: jni::objects::JString,
    extra: jni::objects::JString,
) -> jni::sys::jstring {
    let [Ok(action), Ok(arg), Ok(extra)] =
        [action, arg, extra].map(|s| env.get_string(&s).map(String::from))
    else {
        return std::ptr::null_mut();
    };
    exchange(&action, &arg, &extra)
        .and_then(|s| env.new_string(s).ok())
        .map_or(std::ptr::null_mut(), |s| s.into_raw())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn tool_call_lines_omit_empty_status_separator() {
        let with_status =
            line(&json!({"item":{"type":"tool_call","name":"read_file","status":"completed"}}))
                .unwrap();
        assert_eq!(with_status.role, "Tool");
        assert_eq!(with_status.text, "read_file · completed");

        let without_status =
            line(&json!({"item":{"type":"tool_call","name":"read_file","status":""}})).unwrap();
        assert_eq!(without_status.role, "Tool");
        assert_eq!(without_status.text, "read_file");

        let spaced_status =
            line(&json!({"item":{"type":"tool_call","name":"bash","status":"in_progress"}}))
                .unwrap();
        assert_eq!(spaced_status.text, "bash · in progress");

        let mcp_fallback = line(&json!({
            "item": {
                "type": "tool_call",
                "name": "",
                "mcp": {"server": "github", "tool": "search"},
                "status": "completed"
            }
        }))
        .unwrap();
        assert_eq!(mcp_fallback.text, "github/search · completed");
    }

    #[test]
    fn user_messages_with_images_render_placeholder_and_blank_entries_are_skipped() {
        let image_only = line(&json!({
            "item": {
                "type": "user_message",
                "text": "   ",
                "images": [{"id": "img-1", "mimeType": "image/png", "sizeBytes": 128}]
            }
        }))
        .unwrap();
        assert_eq!(image_only.role, "You");
        assert_eq!(image_only.text, "[1 image attached]");

        let multi_image = line(&json!({
            "item": {
                "type": "user_message",
                "text": "",
                "images": [
                    {"id": "img-1", "mimeType": "image/png", "sizeBytes": 128},
                    {"id": "img-2", "mimeType": "image/png", "sizeBytes": 256}
                ]
            }
        }))
        .unwrap();
        assert_eq!(multi_image.text, "[2 images attached]");

        assert!(line(&json!({"item":{"type":"assistant_message","text":"  \n "}})).is_none());
    }

    #[test]
    fn agents_loading_transitions_and_derives_effective_status_across_deltas() {
        let mut s = Session::default();
        assert!(!s.view.agents_loading);
        inbound(&mut s, "status", json!({"status":"server_info"}));
        assert!(s.view.connected);
        assert!(s.view.agents_loading);

        inbound(
            &mut s,
            "fetch_agents_response",
            json!({
                "entries": [
                    {
                        "agent": {
                            "id": "a",
                            "title": "Alpha",
                            "cwd": "/tmp/hexu",
                            "status": "running",
                            "pendingPermissions": [{"id": "p1", "name": "bash"}]
                        }
                    },
                    {
                        "agent": {
                            "id": "b",
                            "title": "Beta",
                            "cwd": "/tmp/hexu",
                            "status": "idle",
                            "lastError": "HTTP 429 rate limit exceeded"
                        }
                    },
                    {
                        "agent": {
                            "id": "c",
                            "title": "Gamma",
                            "cwd": "/tmp/hexu",
                            "status": "closed"
                        }
                    }
                ]
            }),
        );
        assert!(!s.view.agents_loading);
        let status_of = |session: &Session, id: &str| {
            session
                .view
                .agents
                .iter()
                .find(|a| a.id == id)
                .unwrap()
                .status
                .clone()
        };
        assert_eq!(status_of(&s, "a"), "needs_input");
        assert_eq!(status_of(&s, "b"), "rate_limited");
        assert_eq!(status_of(&s, "c"), "closed");

        // Fast delta sets requires_attention on an idle agent -> unread
        let mut out = vec![];
        s.receive_tp(
            TpInboundMessage::AgentFastDelta(turbopaseo::AgentFastDelta {
                id: Arc::from("c"),
                status: Some(Arc::from("idle")),
                requires_attention: Some(true),
                ..Default::default()
            }),
            &mut out,
        )
        .unwrap();
        assert_eq!(status_of(&s, "c"), "unread");

        // Full delta clearing title falls back to display_title() from cwd, and archiving removes it
        s.receive_tp(
            TpInboundMessage::AgentDelta(Box::new(turbopaseo::AgentDelta {
                id: "c".into(),
                title: Some("   ".into()),
                ..Default::default()
            })),
            &mut out,
        )
        .unwrap();
        assert_eq!(
            s.view.agents.iter().find(|a| a.id == "c").unwrap().title,
            "hexu"
        );
        s.receive_tp(
            TpInboundMessage::AgentDelta(Box::new(turbopaseo::AgentDelta {
                id: "c".into(),
                archived_at: Some("2027-01-01T00:00:00Z".into()),
                ..Default::default()
            })),
            &mut out,
        )
        .unwrap();
        assert!(s.view.agents.iter().all(|a| a.id != "c"));
    }

    #[test]
    fn empty_rejection_error_falls_back_and_does_not_leak_across_agents() {
        let mut s = Session::default();
        s.command(Command::Open("a".into()));
        s.command(Command::Send("a".into(), "hi".into()));
        let req = s.view.pending.clone();
        inbound(
            &mut s,
            "send_agent_message_response",
            json!({"requestId": req, "accepted": false, "error": "   "}),
        );
        assert_eq!(s.view.error, "Message rejected");

        // Switch agents while a send is in-flight: late rejection for "a" must not show in "b"
        s.command(Command::Send("a".into(), "retry".into()));
        let req = s.view.pending.clone();
        s.command(Command::Open("b".into()));
        inbound(
            &mut s,
            "send_agent_message_response",
            json!({"requestId": req, "accepted": false, "error": "busy"}),
        );
        assert!(s.view.error.is_empty());
        assert!(s.view.pending.is_empty());
        assert_eq!(s.view.rejected, req);
    }

    #[test]
    fn connection_info_reports_host_remember_and_relay_flags() {
        let direct: Value =
            serde_json::from_str(&exchange("connection_info", "wss://hexu.example/ws", "").unwrap())
                .unwrap();
        assert_eq!(direct["host"], "hexu.example");
        assert_eq!(direct["remember"], true);
        assert_eq!(direct["relay"], false);

        let key = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, [17u8; 32]);
        let relay_url = format!("relay://relay.example:443/daemon?key={key}&ssl=true");
        let relay: Value =
            serde_json::from_str(&exchange("connection_info", &relay_url, "").unwrap()).unwrap();
        assert_eq!(relay["host"], "relay.example");
        assert_eq!(relay["remember"], false);
        assert_eq!(relay["relay"], true);
    }

    #[test]
    fn mobile_surfaces_legacy_hello_rejection_with_a_recovery_step() {
        let error = Session::default().receive(
            &json!({"type":"hello.rejected","reason":"incorrect_password"}),
            &mut Vec::new(),
        ).unwrap_err();
        assert!(error.contains("Check it in the connection settings"));
    }

    #[tokio::test]
    async fn tls_websocket_sends_a_client_hello() {
        use tokio::{io::AsyncReadExt, net::TcpListener};
        use tokio_tungstenite::connect_async;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let peer = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let record_type = socket.read_u8().await.unwrap();
            assert_eq!(record_type, 0x16);
        });
        let result = time::timeout(
            Duration::from_secs(5),
            connect_async(format!("wss://{address}/ws")),
        )
        .await
        .unwrap();
        assert!(result.is_err());
        peer.await.unwrap();
    }

    fn inbound(s: &mut Session, kind: &str, payload: Value) -> Vec<String> {
        let mut out = vec![];
        s.receive(
            &json!({"type":"session","message":{"type":kind,"payload":payload}}),
            &mut out,
        )
        .unwrap();
        out
    }

    #[test]
    fn ignores_late_pages_and_sends_to_current_agent_only() {
        let mut s = Session::default();
        s.command(Command::Open("a".into()));
        let old = s.timeline.clone();
        s.command(Command::Open("b".into()));
        let page = json!({"requestId":old,"agentId":"a","entries":[{"item":{"type":"user_message","text":"old"}}]});
        inbound(&mut s, "fetch_agent_timeline_response", page);
        assert!(s.view.loading && s.view.lines.is_empty());
        assert!(
            s.command(Command::Send("a".into(), "oops".into()))
                .is_empty()
        );
        let requests = s.command(Command::Send("b".into(), "hello".into()));
        let wire: Value = serde_json::from_str(&requests[0]).unwrap();
        assert_eq!(wire["message"]["agentId"], "b");
        assert_eq!(wire["message"]["activeTurnBehavior"], "queue");
        let request = s.view.pending.clone();
        inbound(
            &mut s,
            "send_agent_message_response",
            json!({"requestId":request,"accepted":false,"error":"busy"}),
        );
        assert_eq!(s.view.error, "busy");
        assert!(s.view.accepted.is_empty() && s.view.pending.is_empty());
    }

    #[test]
    fn fresh_directory_replaces_old_agents_and_releases_subscriptions() {
        let mut s = Session::default();
        let out = inbound(&mut s, "status", json!({"status":"server_info"}));
        assert_eq!(out.len(), 1);
        inbound(
            &mut s,
            "fetch_agents_response",
            json!({"entries":[{"agent":{"id":"a","cwd":"/tmp/test"}}]}),
        );
        assert_eq!(s.view.agents[0].title, "test");
        inbound(
            &mut s,
            "agent_update",
            json!({"kind":"remove","agentId":"a"}),
        );
        assert!(s.view.agents.is_empty());
        let response = "agent.timeline.set_subscription.response";
        inbound(&mut s, response, json!({"subscriptionId":"one"}));
        let out = inbound(&mut s, response, json!({"subscriptionId":"two"}));
        assert!(out[0].contains("one"));
    }

    #[test]
    #[ignore = "requires HEXU_UI_TEST_URL pointing to a running Hexu daemon"]
    fn read_only_daemon() {
        exchange("connect", &std::env::var("HEXU_UI_TEST_URL").unwrap(), "");
        let start = Instant::now();
        let mut opened = false;
        loop {
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "No timeline received"
            );
            std::thread::sleep(Duration::from_millis(100));
            let Some(update) = exchange("poll", "", "") else {
                continue;
            };
            let v: Value = serde_json::from_str(&update).unwrap();
            assert_eq!(v["error"], "");
            if !opened && let Some(agent) = v["agents"][0]["id"].as_str() {
                exchange("open", agent, "");
                opened = true;
            } else if opened && v["selected"] != "" && v["loading"] == false {
                exchange("disconnect", "", "");
                break;
            }
        }
    }
}
