use super::{Address, Backend, Exit, Link, Running, check_address, run_backends, shown_address};
use crate::client::commands::command_error;
use crate::client::events::emit;
use crate::client::paseo::Paseo;
use crate::client::{DaemonClientHandle, DaemonEvent, LiveItem, TimelinePage, UiCommand};
use crate::protocol::{AgentSnapshot, ServerInfo, TimelineItem};
use crate::state::{AppState, ConnectionState};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::sync::Mutex;
use crate::time::{Duration, Instant};
use tokio_tungstenite::tungstenite::Message;

const ADDRESS: &str = "scripted://agents";
const UNSUPPORTED: &str = "The scripted backend cannot do that";

/// A server without a socket or a wire format. Its one agent repeats what it is told.
#[derive(Default)]
struct Scripted {
    /// Every command it got, those of a switch included.
    got: Mutex<Vec<UiCommand>>,
}

impl Scripted {
    async fn serve(&self, link: &mut Link) -> Exit {
        let (tx, ctx) = (link.event_tx.clone(), link.egui_ctx.clone());
        loop {
            emit(&tx, &ctx, DaemonEvent::Connecting { url: self.shown(&link.url) });
            for event in link.owed.drain(..) {
                emit(&tx, &ctx, event);
            }
            for cmd in link.waiting.drain(..) {
                self.got.lock().unwrap().push(cmd.clone());
                if let Some(answer) = command_error(cmd, UNSUPPORTED) {
                    emit(&tx, &ctx, answer);
                }
            }
            let info = ServerInfo { server_id: "scripted".into(), ..Default::default() };
            emit(&tx, &ctx, DaemonEvent::Connected(info));
            let agent = AgentSnapshot { id: "echo".into(), title: Some("Echo".into()), ..Default::default() };
            emit(&tx, &ctx, DaemonEvent::AgentsSnapshot(vec![(agent, None)]));
            loop {
                let Some(cmd) = link.cmd_rx.recv().await else { return Exit::WindowClosed };
                self.got.lock().unwrap().push(cmd.clone());
                let answer = match cmd {
                    UiCommand::Reconnect { url, password } => {
                        link.url = url;
                        link.password = password;
                        if !link.is_own(&link.url) {
                            link.waiting = vec![UiCommand::SetAlerts(false)];
                            return Exit::HostSwitched;
                        }
                        break;
                    }
                    UiCommand::FetchTimeline { agent_id, .. } => {
                        Some(DaemonEvent::TimelineLoaded { agent_id, page: TimelinePage::default(), prepared: None })
                    }
                    UiCommand::SendMessage { agent_id, text, client_message_id, .. } => {
                        let item = json!({ "type": "assistant_message", "text": format!("You said {text}") });
                        let item: TimelineItem = serde_json::from_value(item).unwrap();
                        let live = LiveItem::new(item, String::new(), None);
                        emit(&tx, &ctx, DaemonEvent::TimelineStreamItem { agent_id, live });
                        Some(DaemonEvent::MessageAnswered { client_message_id, queued: false, error: None })
                    }
                    other => command_error(other, UNSUPPORTED),
                };
                if let Some(answer) = answer {
                    emit(&tx, &ctx, answer);
                }
            }
        }
    }
}

impl Backend for Scripted {
    fn takes(&self, url: &str) -> bool {
        url.starts_with("scripted://")
    }

    fn check(&self, _url: &str) -> Result<Address, &'static str> {
        Ok(Address::Plain)
    }

    fn run<'a>(&'a self, link: &'a mut Link) -> Running<'a> {
        Box::pin(self.serve(link))
    }
}

/// Lets the window take events until `done`.
async fn until(state: &mut AppState, what: &str, done: impl Fn(&AppState) -> bool) {
    let ctx = egui::Context::default();
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done(state) {
        assert!(Instant::now() < deadline, "no {what}: {:?}, {:?}", state.connection, state.toast_text());
        state.drain_daemon_events(&ctx);
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
}

fn is_connected_to(state: &AppState, id: &str) -> bool {
    matches!(&state.connection, ConnectionState::Connected(info) if info.server_id == id)
}

/// A daemon that offers no TP, so the window connects a second time with plain JSON.
async fn standard_paseo(listener: tokio::net::TcpListener) {
    loop {
        let (stream, _) = listener.accept().await.unwrap();
        let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
        let Some(Ok(Message::Text(hello))) = socket.next().await else { continue };
        assert_eq!(serde_json::from_str::<Value>(&hello).unwrap()["type"], "hello");
        let info = json!({ "type": "session", "message": { "type": "status", "payload": {
            "status": "server_info", "serverId": "paseo", "features": {}
        }}});
        socket.send(Message::Text(info.to_string().into())).await.unwrap();
        while socket.next().await.is_some_and(|message| message.is_ok()) {}
    }
}

/// The window works with a server that is not Paseo, moves to a Paseo daemon, and comes back.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_window_works_with_another_backend_and_moves_between_both() {
    let scripted: &'static Scripted = Box::leak(Box::default());
    let backends: &'static [&'static dyn Backend] = Box::leak(Box::new([scripted as &dyn Backend, &Paseo]));
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, event_rx) = crossbeam_channel::unbounded();
    let client =
        tokio::spawn(run_backends(backends, ADDRESS.into(), None, cmd_rx, event_tx, egui::Context::default(), None));
    let mut state = AppState::new(
        ADDRESS.into(),
        None,
        crate::theme::ThemeKind::HexuDark,
        fastframe_text::detect(),
        Some(DaemonClientHandle { cmd_tx, event_rx }),
        crate::config::AppConfig::default(),
    );

    until(&mut state, "agent of the other backend", |state| state.agents.contains_key("echo")).await;
    assert!(is_connected_to(&state, "scripted"));
    assert!(!state.features().workspace_board, "what the server does not name is off");
    state.send_prompt_to_agent("echo".into(), "hello".into());
    until(&mut state, "reply", |state| {
        state.timelines.get("echo").is_some_and(|timeline| format!("{:?}", timeline.rows).contains("You said hello"))
    })
    .await;
    state.send_cmd(UiCommand::CancelAgent { agent_id: "echo".into() });
    until(&mut state, "refusal", |state| state.toast_text().is_some_and(|text| text.contains(UNSUPPORTED))).await;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let paseo = format!("ws://{}/ws", listener.local_addr().unwrap());
    let daemon = tokio::spawn(standard_paseo(listener));
    state.connect_to(paseo, None);
    until(&mut state, "Paseo daemon", |state| is_connected_to(state, "paseo")).await;
    assert!(!state.agents.contains_key("echo"), "the agents of the other host are gone");

    scripted.got.lock().unwrap().clear();
    state.send_cmd(UiCommand::SetActiveWorkspace(Some("w".into())));
    state.connect_to(ADDRESS.into(), None);
    state.send_cmd(UiCommand::CancelAgent { agent_id: "late".into() });
    until(&mut state, "other backend again", |state| state.agents.contains_key("echo")).await;
    until(&mut state, "command from behind the switch", |_| {
        let got = scripted.got.lock().unwrap();
        got.iter().any(|cmd| matches!(cmd, UiCommand::CancelAgent { agent_id } if agent_id == "late"))
    })
    .await;
    {
        let got = scripted.got.lock().unwrap();
        assert!(matches!(got.first(), Some(UiCommand::SetAlerts(false))), "alerts stay off through both switches: {got:?}");
        assert!(got.iter().any(|cmd| matches!(cmd, UiCommand::SetActiveWorkspace(Some(id)) if id == "w")), "{got:?}");
        assert!(!got.iter().any(|cmd| matches!(cmd, UiCommand::Reconnect { .. })), "{got:?}");
    }

    drop(state);
    tokio::time::timeout(Duration::from_secs(20), client).await.expect("the client ends with the window").unwrap();
    daemon.abort();
}

#[test]
fn paseo_addresses_are_checked_and_shown() {
    let relay = format!("relay://relay.example:443/demo?ssl=true&key={}%3D", "A".repeat(43));
    assert_eq!(check_address("ws://127.0.0.1:6767/ws"), Ok(Address::Plain));
    assert_eq!(check_address("ws://127.0.0.1:6767/ws?token=x"), Ok(Address::Secret));
    assert_eq!(check_address(&relay), Ok(Address::Secret));
    assert!(check_address(ADDRESS).is_err(), "no backend of this build takes it");
    assert!(!crate::local_diff::is_local_daemon("scripted://127.0.0.1:1"), "no Paseo files are read for it");
    assert_eq!(shown_address(&relay), "Relay");
    assert_eq!(shown_address("ws://host:1/ws"), "ws://host:1/ws");
}

/// The window has to work with every backend, so only `client` and the wire modules build messages.
#[test]
fn only_the_client_builds_paseo_messages() {
    fn scan(dir: &std::path::Path, found: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_str().unwrap();
            if path.is_dir() {
                if !matches!(name, "client" | "turbopaseo" | "tests") {
                    scan(&path, found);
                }
                continue;
            }
            // `diff_stream` reads and ends a stream of the Paseo connection.
            if path.extension().is_none_or(|kind| kind != "rs")
                || matches!(name, "protocol.rs" | "turbopaseo.rs" | "diff_stream.rs" | "tests.rs")
            {
                continue;
            }
            let source = std::fs::read_to_string(&path).unwrap().replace("\r\n", "\n");
            let code = source.split("\nmod tests {").next().unwrap();
            if code.contains("protocol::build_") || code.contains("wrap_session") {
                found.push(path.display().to_string());
            }
        }
    }
    let mut found = Vec::new();
    scan(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut found);
    assert!(found.is_empty(), "these build Paseo messages: {found:?}");
}
