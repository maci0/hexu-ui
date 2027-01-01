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
}

#[derive(Serialize)]
struct Line {
    role: &'static str,
    text: String,
}

fn line_from_item(item: &TimelineItem) -> Option<Line> {
    let (role, text) = match item {
        TimelineItem::UserMessage { text, .. } => ("You", text.clone()),
        TimelineItem::AssistantMessage { text, .. } => ("Assistant", text.clone()),
        TimelineItem::Error { message } => ("Error", message.clone()),
        TimelineItem::Notification { message, .. } => ("Notice", message.clone()),
        TimelineItem::ToolCall { name, status, .. } => ("Tool", format!("{name} · {status}")),
        _ => return None,
    };
    (!text.is_empty()).then_some(Line { role, text })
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
    selected: String,
    lines: Vec<Line>,
    loading: bool,
    pending: String,
    accepted: String,
}

#[derive(Default)]
struct Session {
    view: View,
    subscription: Option<String>,
    timeline: String,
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

    fn upsert_snapshot(&mut self, a: AgentSnapshot) {
        self.view.agents.retain(|old| old.id != a.id);
        if !a.id.is_empty() && a.archived_at.is_none() {
            self.view.agents.push(Agent {
                title: a.display_title().to_owned(),
                project: a.project_name().to_owned(),
                id: a.id,
                status: a.status,
                updated: a.updated_at,
            });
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
                if let Some(err) = error {
                    return Err(err);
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
                    if let Some(status) = d.status {
                        existing.status = status.as_ref().to_owned();
                    }
                    if let Some(updated) = d.updated_at {
                        existing.updated = Some(updated.to_iso_string());
                    }
                } else {
                    self.upsert_snapshot(d.into_snapshot());
                }
            }
            TpInboundMessage::AgentDelta(d) => {
                if let Some(existing) = self.view.agents.iter_mut().find(|a| a.id == d.id) {
                    if d.archived_at.is_some() {
                        let id = d.id;
                        self.view.agents.retain(|a| a.id != id);
                    } else {
                        if let Some(title) = d.title {
                            existing.title = title;
                        }
                        if let Some(status) = d.status {
                            existing.status = status;
                        }
                        if let Some(updated) = d.updated_at {
                            existing.updated = Some(updated);
                        }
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
                let Some(error) = error else { return Ok(false) };
                self.view.error = error;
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
                if let Some(err) = error {
                    self.view.error = err;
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
                if accepted {
                    self.view.accepted = request;
                    self.refresh = true;
                } else {
                    self.view.error = error.unwrap_or_else(|| "Message rejected".into());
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
        self.view.agents.sort_by(|a, b| b.updated.cmp(&a.updated));
        Ok(true)
    }

    fn receive(&mut self, frame: &Value, out: &mut Vec<String>) -> Result<bool, String> {
        if frame["type"] == "hello.rejected" {
            return Err(hello_rejection_message(frame));
        }
        let msg = &frame["message"];
        let p = &msg["payload"];
        let error = p["error"].as_str();
        match msg["type"].as_str().unwrap_or_default() {
            "status" if p["status"] == "server_info" && !self.view.connected => {
                self.view.connected = true;
                self.turbopaseo_version = p["features"]["turbopaseo"]
                    .as_u64()
                    .and_then(|v| u8::try_from(v).ok())
                    .map_or(0, negotiate_protocol_version);
                out.push(build_fetch_agents(&id()));
            }
            "fetch_agents_response" => {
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
                if p["accepted"] == true {
                    self.view.accepted = request;
                    self.refresh = true;
                } else {
                    self.view.error = error.unwrap_or("Message rejected").into();
                }
            }
            _ => return Ok(false),
        }
        self.view.agents.sort_by(|a, b| b.updated.cmp(&a.updated));
        Ok(true)
    }
}

type Updates = Arc<Mutex<Option<String>>>;

fn publish(updates: &Updates, view: &View) {
    let json = serde_json::to_string(view).ok();
    *updates.lock().unwrap() = json;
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
                                .map_err(|_| "Invalid hexu response")?;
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
            })
            .to_string(),
        );
    }
    let mut slot = CLIENT.lock().unwrap();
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
        "poll" => return client.updates.lock().unwrap().take(),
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
    #[ignore = "requires HEXU_UI_TEST_URL pointing to a running daemon"]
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
