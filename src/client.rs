//! The window talks to an agent server through a backend (`backend.rs`). For Paseo, the connection
//! loop sends UI commands and routes inbound frames to the session, TP and
//! stream handlers. They share pending requests and deliver daemon events to the UI.

#[cfg(not(target_arch = "wasm32"))]
mod ask;
#[cfg(not(target_arch = "wasm32"))]
mod backend;
#[cfg(not(target_arch = "wasm32"))]
mod bootstrap;
#[cfg(any(target_os = "ios", target_os = "android", test))]
pub(crate) mod candidate;
mod commands;
pub(crate) mod steer_queue;
#[cfg(not(target_arch = "wasm32"))]
mod connection;
mod events;
pub mod mcp;
#[cfg(not(target_arch = "wasm32"))]
mod inbound;
#[cfg(not(target_arch = "wasm32"))]
mod paseo;
#[cfg(not(target_arch = "wasm32"))]
mod relay;
#[cfg(not(target_arch = "wasm32"))]
mod requests;
#[cfg(not(target_arch = "wasm32"))]
mod session;
#[cfg(not(target_arch = "wasm32"))]
mod snapshot;
#[cfg(not(target_arch = "wasm32"))]
mod streams;
#[cfg(not(target_arch = "wasm32"))]
mod tp;
#[cfg(not(target_arch = "wasm32"))]
mod uploads;
#[cfg(not(target_arch = "wasm32"))]
mod file_delivery;

#[cfg(not(target_arch = "wasm32"))]
pub use backend::{Address, check_address, shown_address};
pub use commands::{ArchiveTarget, Presence, TerminalSlot, UiCommand};
pub(crate) use commands::{CONNECTION_DROPPED, NOT_CONNECTED};
pub(crate) use events::ExplorerPrefetchResult;
pub use events::{DaemonEvent, LiveItem, PluginNews, TimelinePage, TurnOutcome, deliver};
#[cfg(not(target_arch = "wasm32"))]
pub use uploads::{UploadSource, UploadTarget};

#[cfg(target_arch = "wasm32")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Address {
    Plain,
    Secret,
}

#[cfg(target_arch = "wasm32")]
pub fn check_address(url: &str) -> Result<Address, &'static str> {
    let conn = crate::connection::Connection::parse(url)?;
    Ok(if conn.rememberable() { Address::Plain } else { Address::Secret })
}

#[cfg(target_arch = "wasm32")]
pub fn shown_address(url: &str) -> String {
    if let Ok(conn) = crate::connection::Connection::parse(url)
        && !conn.rememberable()
    {
        let mut clean = conn.url.clone();
        clean.set_query(None);
        return clean.to_string();
    }
    url.to_owned()
}

#[cfg(target_arch = "wasm32")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UploadTarget {
    Terminal { terminal_id: String },
    Composer { in_new_workspace: bool },
}

#[cfg(target_arch = "wasm32")]
#[derive(Clone, Debug)]
pub enum UploadSource {
    Path(std::path::PathBuf),
    Bytes {
        file_name: String,
        mime_type: String,
        bytes: std::sync::Arc<[u8]>,
    },
}

#[cfg(not(target_arch = "wasm32"))]
use crate::perf;
#[cfg(not(target_arch = "wasm32"))]
use backend::run_client_loop;
#[cfg(feature = "bench")]
use crossbeam_channel::Sender;
use crossbeam_channel::{Receiver, unbounded};
#[cfg(all(not(target_arch = "wasm32"), any(feature = "bench", test)))]
use inbound::handle_inbound_text;
#[cfg(all(not(target_arch = "wasm32"), any(feature = "bench", test)))]
use requests::Requests;
#[cfg(test)]
use serde_json::{Value, json};
use std::sync::atomic::{AtomicU64, Ordering};
use crate::time::{SystemTime, UNIX_EPOCH};
#[cfg(not(target_arch = "wasm32"))]
use tokio::sync::mpsc;

/// Maximum size of a single local file uploaded to a remote Paseo host (50 MiB).
pub const MAX_REMOTE_UPLOAD_BYTES: u64 = 50 * 1024 * 1024;

#[cfg(not(target_arch = "wasm32"))]
const LOG_TARGET: &str = module_path!();
static NEXT_REQ_ID: AtomicU64 = AtomicU64::new(1);

/// Per-process nonce so request IDs (which the daemon persists as creation/message idempotency
/// keys) never collide across app restarts or multiple windows.
fn req_session_nonce() -> u64 {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher as _, Hasher as _};
    use std::sync::OnceLock;
    static NONCE: OnceLock<u64> = OnceLock::new();
    *NONCE.get_or_init(|| {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() as u64);
        let mut h = RandomState::new().build_hasher();
        h.write_u64(nanos);
        #[cfg(not(target_arch = "wasm32"))]
        h.write_u32(std::process::id());
        nanos ^ h.finish()
    })
}

pub(crate) fn next_req_id(prefix: &str) -> String {
    let n = NEXT_REQ_ID.fetch_add(1, Ordering::Relaxed);
    let nonce = req_session_nonce();
    format!("{prefix}-{nonce:016x}-{n}")
}

#[cfg(not(target_arch = "wasm32"))]
fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

#[cfg(not(target_arch = "wasm32"))]
pub struct DaemonClientHandle {
    pub cmd_tx: mpsc::UnboundedSender<UiCommand>,
    pub event_rx: Receiver<DaemonEvent>,
}

#[cfg(target_arch = "wasm32")]
pub struct DaemonClientHandle {
    pub cmd_tx: crossbeam_channel::Sender<UiCommand>,
    pub event_rx: Receiver<DaemonEvent>,
}

impl DaemonClientHandle {
    pub fn send(&self, cmd: UiCommand) {
        let _ = self.cmd_tx.send(cmd);
    }
}

/// Spawns the background Tokio client thread, which runs the backend of the address.
#[cfg(not(target_arch = "wasm32"))]
pub fn spawn_daemon_client(
    initial_url: String,
    initial_password: Option<String>,
    egui_ctx: egui::Context,
    browser_host: Option<crate::browser::BrowserHandle>,
) -> DaemonClientHandle {
    spawn_client(initial_url, initial_password, egui_ctx, browser_host, #[cfg(any(target_os = "ios", target_os = "android"))] None)
}

#[cfg(any(target_os = "ios", target_os = "android"))]
pub(crate) fn spawn_mobile_daemon_client(
    url: String,
    password: Option<String>,
    ctx: egui::Context,
    stop: tokio::sync::oneshot::Receiver<()>,
) -> DaemonClientHandle {
    spawn_client(url, password, ctx, None, Some(stop))
}

#[cfg(not(target_arch = "wasm32"))]
fn spawn_client(
    initial_url: String,
    initial_password: Option<String>,
    egui_ctx: egui::Context,
    browser_host: Option<crate::browser::BrowserHandle>,
    #[cfg(any(target_os = "ios", target_os = "android"))] stop: Option<tokio::sync::oneshot::Receiver<()>>,
) -> DaemonClientHandle {
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (event_tx, event_rx) = unbounded();

    std::thread::Builder::new()
        .name("hexu-ws-client".into())
        .spawn(move || {
            perf::boost_io_thread_priority();
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .on_thread_start(perf::boost_io_thread_priority)
                .enable_all()
                .build()
                .expect("tokio runtime");
            let client = run_client_loop(
                initial_url,
                initial_password,
                cmd_rx,
                event_tx,
                egui_ctx,
                browser_host,
            );
            #[cfg(any(target_os = "ios", target_os = "android"))]
            if let Some(stop) = stop {
                rt.block_on(async {
                    tokio::select! {
                        biased;
                        _ = stop => {}
                        () = client => {}
                    }
                });
                return;
            }
            rt.block_on(client);
        })
        .expect("spawn hexu-ws-client");

    DaemonClientHandle { cmd_tx, event_rx }
}

/// Creates a disconnected channel handle on wasm32 (the web runtime attaches its own demo or
/// browser WebSocket driver directly to `DaemonClientHandle`).
#[cfg(target_arch = "wasm32")]
#[allow(dead_code)]
pub fn spawn_daemon_client(
    _initial_url: String,
    _initial_password: Option<String>,
    _egui_ctx: egui::Context,
    _browser_host: Option<crate::browser::BrowserHandle>,
) -> DaemonClientHandle {
    let (cmd_tx, _cmd_rx) = unbounded();
    let (_event_tx, event_rx) = unbounded();
    DaemonClientHandle { cmd_tx, event_rx }
}

/// Mock connection capturing outbound messages.
#[cfg(feature = "bench")]
pub struct Replay {
    tx: Sender<DaemonEvent>,
    requests: Requests,
}

#[cfg(feature = "bench")]
impl Replay {
    pub fn new() -> (Self, Receiver<DaemonEvent>) {
        let (tx, rx) = unbounded();
        (Self { tx, requests: Requests::default() }, rx)
    }

    pub fn receive(&mut self, text: &str, ctx: &egui::Context) {
        handle_inbound_text(text, &self.tx, ctx, &mut self.requests);
    }
}

#[cfg(test)]
fn receive(requests: &mut Requests, message: &Value) -> (Vec<DaemonEvent>, Vec<String>) {
    let (tx, rx) = unbounded();
    let text = json!({ "type": "session", "message": message }).to_string();
    let replies = handle_inbound_text(&text, &tx, &egui::Context::default(), requests);
    (rx.try_iter().collect(), replies.unwrap_or_default())
}

pub(crate) fn valid_artifact_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 1024
        && !path
            .chars()
            .any(|ch| ch.is_control() || matches!(ch, '\\' | ':'))
        && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

#[cfg(all(test, target_os = "linux"))]
mod upstream_interop;
