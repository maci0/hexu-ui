//! Multiplexed remote and reverse TCP port forwarding over Paseo's network tunnel.
//!
//! Forward tunnels bind a local `127.0.0.1:<ephemeral_port>` listener and proxy connections to a
//! remote daemon's `127.0.0.1:<remote_port>`. Reverse tunnels ask the remote daemon to bind a
//! loopback listener and proxy incoming remote connections back to a local `127.0.0.1:<local_port>`.
//! Active forwards survive network drops, sleep/wake, and IP roaming by keeping local listeners
//! bound and automatically re-establishing the tunnel once the daemon connection resumes.

#[cfg(not(target_arch = "wasm32"))]
use crate::connection::Connection;
#[cfg(not(target_arch = "wasm32"))]
use crate::relay;
use crate::toast::Toast;
use crossbeam_channel::{Receiver, Sender, unbounded};
#[cfg(not(target_arch = "wasm32"))]
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::time::Duration;
#[cfg(not(target_arch = "wasm32"))]
use tokio::io::{AsyncReadExt, AsyncWriteExt};
#[cfg(not(target_arch = "wasm32"))]
use tokio::net::{TcpListener, TcpStream};
#[cfg(not(target_arch = "wasm32"))]
use tokio::sync::mpsc as tokio_mpsc;
#[cfg(not(target_arch = "wasm32"))]
use tokio::task::JoinHandle;
#[cfg(not(target_arch = "wasm32"))]
use tokio_tungstenite::{
    connect_async_with_config,
    tungstenite::{Message, protocol::WebSocketConfig},
};

pub const PROTOCOL_VERSION: u8 = 1;
pub const HEADER_BYTES: usize = 16;
pub const MAX_DATA_PAYLOAD_BYTES: usize = 64 * 1024;
pub const DEFAULT_INITIAL_STREAM_WINDOW: u32 = 512 * 1024;
pub const DEFAULT_INITIAL_CONNECTION_WINDOW: u32 = 4 * 1024 * 1024;
const MAX_HOST_BYTES: usize = 1024;
const MAX_MESSAGE_BYTES: usize = 1024;
const MAX_PING_BYTES: usize = 64;
const MAX_WINDOW_BYTES: u32 = 0x7fff_ffff;
const CLIENT_STREAM_ID_MAX: u32 = 0x7fff_fffe;
const PING_INTERVAL: Duration = Duration::from_secs(15);
/// Relaxed keepalive cadence when the tunnel is open with zero active TCP streams (safely
/// below daemon's 45 s idle timeout and 40 s `LIVENESS_TIMEOUT`).
const IDLE_PING_INTERVAL: Duration = Duration::from_secs(30);
/// Coarse alignment boundary so tunnel keepalives coalesce with the main daemon heartbeat.
const KEEPALIVE_COALESCE_GRID_MS: u64 = 15_000;
/// Minimum headroom reserved between a keepalive ping and `LIVENESS_TIMEOUT` for the pong reply.
const PING_RESPONSE_HEADROOM: Duration = Duration::from_secs(5);
const LIVENESS_TIMEOUT: Duration = Duration::from_secs(40);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(12);
const LOCAL_CONNECT_TIMEOUT: Duration = Duration::from_secs(8);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum FrameType {
    Open = 1,
    Opened = 2,
    Data = 3,
    WindowUpdate = 4,
    HalfClose = 5,
    Close = 6,
    Ping = 7,
    Pong = 8,
    ReverseListen = 9,
    ReverseListening = 10,
    ReverseUnlisten = 11,
    ReverseListenError = 12,
}

impl FrameType {
    fn from_u8(v: u8) -> Option<Self> {
        match v {
            1 => Some(Self::Open),
            2 => Some(Self::Opened),
            3 => Some(Self::Data),
            4 => Some(Self::WindowUpdate),
            5 => Some(Self::HalfClose),
            6 => Some(Self::Close),
            7 => Some(Self::Ping),
            8 => Some(Self::Pong),
            9 => Some(Self::ReverseListen),
            10 => Some(Self::ReverseListening),
            11 => Some(Self::ReverseUnlisten),
            12 => Some(Self::ReverseListenError),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u16)]
pub enum CloseReason {
    Normal = 0,
    RemoteClosed = 1,
    ConnectRefused = 2,
    HostUnreachable = 3,
    DnsFailed = 4,
    PolicyDenied = 5,
    Timeout = 6,
    StreamLimitExceeded = 7,
    FlowControlError = 8,
    ProtocolError = 9,
    InternalError = 10,
    Reset = 11,
}

impl CloseReason {
    fn from_u16(v: u16) -> Option<Self> {
        match v {
            0 => Some(Self::Normal),
            1 => Some(Self::RemoteClosed),
            2 => Some(Self::ConnectRefused),
            3 => Some(Self::HostUnreachable),
            4 => Some(Self::DnsFailed),
            5 => Some(Self::PolicyDenied),
            6 => Some(Self::Timeout),
            7 => Some(Self::StreamLimitExceeded),
            8 => Some(Self::FlowControlError),
            9 => Some(Self::ProtocolError),
            10 => Some(Self::InternalError),
            11 => Some(Self::Reset),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TunnelFrame {
    Open {
        stream_id: u32,
        host: String,
        port: u16,
    },
    Opened {
        stream_id: u32,
        initial_window_bytes: u32,
    },
    Data {
        stream_id: u32,
        data: Vec<u8>,
    },
    WindowUpdate {
        stream_id: u32,
        credit_bytes: u32,
    },
    HalfClose {
        stream_id: u32,
    },
    Close {
        stream_id: u32,
        reason: CloseReason,
        message: Option<String>,
    },
    Ping {
        payload: Vec<u8>,
    },
    Pong {
        payload: Vec<u8>,
    },
    ReverseListen {
        remote_port: u16,
    },
    ReverseListening {
        requested_port: u16,
        bound_port: u16,
    },
    ReverseUnlisten {
        bound_port: u16,
    },
    ReverseListenError {
        requested_port: u16,
        reason: CloseReason,
        message: Option<String>,
    },
}

fn write_header(out: &mut Vec<u8>, kind: FrameType, stream_id: u32, payload_len: u32) {
    out.push(PROTOCOL_VERSION);
    out.push(kind as u8);
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&stream_id.to_be_bytes());
    out.extend_from_slice(&payload_len.to_be_bytes());
    out.extend_from_slice(&0u32.to_be_bytes());
}

impl TunnelFrame {
    pub fn encode(&self) -> Result<Vec<u8>, String> {
        match self {
            Self::Open { stream_id, host, port } => {
                if *stream_id == 0 {
                    return Err("Open requires stream_id >= 1".into());
                }
                if *port == 0 {
                    return Err("Open requires port >= 1".into());
                }
                let host_bytes = host.as_bytes();
                if host_bytes.is_empty() || host_bytes.len() > MAX_HOST_BYTES {
                    return Err(format!("Invalid host length: {}", host_bytes.len()));
                }
                let payload_len = 4 + host_bytes.len();
                let mut out = Vec::with_capacity(HEADER_BYTES + payload_len);
                write_header(&mut out, FrameType::Open, *stream_id, payload_len as u32);
                out.extend_from_slice(&port.to_be_bytes());
                out.extend_from_slice(&(host_bytes.len() as u16).to_be_bytes());
                out.extend_from_slice(host_bytes);
                Ok(out)
            }
            Self::Opened { stream_id, initial_window_bytes } => {
                if *stream_id == 0 {
                    return Err("Opened requires stream_id >= 1".into());
                }
                let mut out = Vec::with_capacity(HEADER_BYTES + 4);
                write_header(&mut out, FrameType::Opened, *stream_id, 4);
                out.extend_from_slice(&initial_window_bytes.to_be_bytes());
                Ok(out)
            }
            Self::Data { stream_id, data } => {
                if *stream_id == 0 {
                    return Err("Data requires stream_id >= 1".into());
                }
                if data.len() > MAX_DATA_PAYLOAD_BYTES {
                    return Err(format!("Data payload {} exceeds max", data.len()));
                }
                let mut out = Vec::with_capacity(HEADER_BYTES + data.len());
                write_header(&mut out, FrameType::Data, *stream_id, data.len() as u32);
                out.extend_from_slice(data);
                Ok(out)
            }
            Self::WindowUpdate { stream_id, credit_bytes } => {
                if *credit_bytes == 0 {
                    return Err("WindowUpdate credit_bytes must be > 0".into());
                }
                let mut out = Vec::with_capacity(HEADER_BYTES + 4);
                write_header(&mut out, FrameType::WindowUpdate, *stream_id, 4);
                out.extend_from_slice(&credit_bytes.to_be_bytes());
                Ok(out)
            }
            Self::HalfClose { stream_id } => {
                if *stream_id == 0 {
                    return Err("HalfClose requires stream_id >= 1".into());
                }
                let mut out = Vec::with_capacity(HEADER_BYTES);
                write_header(&mut out, FrameType::HalfClose, *stream_id, 0);
                Ok(out)
            }
            Self::Close { stream_id, reason, message } => {
                if *stream_id == 0 {
                    return Err("Close requires stream_id >= 1".into());
                }
                let msg = message.as_deref().unwrap_or("").as_bytes();
                if msg.len() > MAX_MESSAGE_BYTES {
                    return Err("Close message exceeds max length".into());
                }
                let payload_len = 2 + msg.len();
                let mut out = Vec::with_capacity(HEADER_BYTES + payload_len);
                write_header(&mut out, FrameType::Close, *stream_id, payload_len as u32);
                out.extend_from_slice(&(*reason as u16).to_be_bytes());
                out.extend_from_slice(msg);
                Ok(out)
            }
            Self::Ping { payload } | Self::Pong { payload } => {
                if payload.len() > MAX_PING_BYTES {
                    return Err("Ping/Pong payload exceeds max length".into());
                }
                let kind = if matches!(self, Self::Ping { .. }) {
                    FrameType::Ping
                } else {
                    FrameType::Pong
                };
                let mut out = Vec::with_capacity(HEADER_BYTES + payload.len());
                write_header(&mut out, kind, 0, payload.len() as u32);
                out.extend_from_slice(payload);
                Ok(out)
            }
            Self::ReverseListen { remote_port } => {
                let mut out = Vec::with_capacity(HEADER_BYTES + 2);
                write_header(&mut out, FrameType::ReverseListen, 0, 2);
                out.extend_from_slice(&remote_port.to_be_bytes());
                Ok(out)
            }
            Self::ReverseListening { requested_port, bound_port } => {
                if *bound_port == 0 {
                    return Err("ReverseListening requires bound_port >= 1".into());
                }
                let mut out = Vec::with_capacity(HEADER_BYTES + 4);
                write_header(&mut out, FrameType::ReverseListening, 0, 4);
                out.extend_from_slice(&requested_port.to_be_bytes());
                out.extend_from_slice(&bound_port.to_be_bytes());
                Ok(out)
            }
            Self::ReverseUnlisten { bound_port } => {
                if *bound_port == 0 {
                    return Err("ReverseUnlisten requires bound_port >= 1".into());
                }
                let mut out = Vec::with_capacity(HEADER_BYTES + 2);
                write_header(&mut out, FrameType::ReverseUnlisten, 0, 2);
                out.extend_from_slice(&bound_port.to_be_bytes());
                Ok(out)
            }
            Self::ReverseListenError { requested_port, reason, message } => {
                let msg = message.as_deref().unwrap_or("").as_bytes();
                if msg.len() > MAX_MESSAGE_BYTES {
                    return Err("ReverseListenError message exceeds max length".into());
                }
                let payload_len = 4 + msg.len();
                let mut out = Vec::with_capacity(HEADER_BYTES + payload_len);
                write_header(&mut out, FrameType::ReverseListenError, 0, payload_len as u32);
                out.extend_from_slice(&requested_port.to_be_bytes());
                out.extend_from_slice(&(*reason as u16).to_be_bytes());
                out.extend_from_slice(msg);
                Ok(out)
            }
        }
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() < HEADER_BYTES {
            return Err("Truncated tunnel frame header".into());
        }
        if bytes[0] != PROTOCOL_VERSION {
            return Err(format!("Unsupported tunnel version: {}", bytes[0]));
        }
        let kind = FrameType::from_u8(bytes[1])
            .ok_or_else(|| format!("Unknown tunnel frame type: {}", bytes[1]))?;
        let stream_id = u32::from_be_bytes(bytes[4..8].try_into().unwrap());
        let payload_len = u32::from_be_bytes(bytes[8..12].try_into().unwrap()) as usize;
        if bytes[12..16] != [0, 0, 0, 0] {
            return Err("Non-zero reserved header bytes".into());
        }
        let payload = &bytes[HEADER_BYTES..];
        if payload.len() != payload_len {
            return Err(format!(
                "Payload length mismatch: header {payload_len} vs actual {}",
                payload.len()
            ));
        }

        match kind {
            FrameType::Open => {
                if stream_id == 0 || payload.len() < 4 {
                    return Err("Invalid Open frame".into());
                }
                let port = u16::from_be_bytes(payload[0..2].try_into().unwrap());
                let host_len = u16::from_be_bytes(payload[2..4].try_into().unwrap()) as usize;
                if port == 0 || host_len == 0 || host_len > MAX_HOST_BYTES || payload.len() != 4 + host_len {
                    return Err("Invalid Open payload".into());
                }
                let host = std::str::from_utf8(&payload[4..])
                    .map_err(|_| "Invalid UTF-8 in Open host".to_owned())?
                    .to_owned();
                Ok(Self::Open { stream_id, host, port })
            }
            FrameType::Opened => {
                if stream_id == 0 || payload.len() != 4 {
                    return Err("Invalid Opened frame".into());
                }
                let initial_window_bytes = u32::from_be_bytes(payload[0..4].try_into().unwrap());
                Ok(Self::Opened { stream_id, initial_window_bytes })
            }
            FrameType::Data => {
                if stream_id == 0 || payload.len() > MAX_DATA_PAYLOAD_BYTES {
                    return Err("Invalid Data frame".into());
                }
                Ok(Self::Data { stream_id, data: payload.to_vec() })
            }
            FrameType::WindowUpdate => {
                if payload.len() != 4 {
                    return Err("Invalid WindowUpdate frame".into());
                }
                let credit_bytes = u32::from_be_bytes(payload[0..4].try_into().unwrap());
                if credit_bytes == 0 {
                    return Err("Zero WindowUpdate credit".into());
                }
                Ok(Self::WindowUpdate { stream_id, credit_bytes })
            }
            FrameType::HalfClose => {
                if stream_id == 0 || !payload.is_empty() {
                    return Err("Invalid HalfClose frame".into());
                }
                Ok(Self::HalfClose { stream_id })
            }
            FrameType::Close => {
                if stream_id == 0 || payload.len() < 2 || payload.len() - 2 > MAX_MESSAGE_BYTES {
                    return Err("Invalid Close frame".into());
                }
                let reason = CloseReason::from_u16(u16::from_be_bytes(payload[0..2].try_into().unwrap()))
                    .ok_or_else(|| "Unknown Close reason".to_owned())?;
                let message = if payload.len() > 2 {
                    Some(
                        std::str::from_utf8(&payload[2..])
                            .map_err(|_| "Invalid UTF-8 in Close message".to_owned())?
                            .to_owned(),
                    )
                } else {
                    None
                };
                Ok(Self::Close { stream_id, reason, message })
            }
            FrameType::Ping => {
                if stream_id != 0 || payload.len() > MAX_PING_BYTES {
                    return Err("Invalid Ping frame".into());
                }
                Ok(Self::Ping { payload: payload.to_vec() })
            }
            FrameType::Pong => {
                if stream_id != 0 || payload.len() > MAX_PING_BYTES {
                    return Err("Invalid Pong frame".into());
                }
                Ok(Self::Pong { payload: payload.to_vec() })
            }
            FrameType::ReverseListen => {
                if stream_id != 0 || payload.len() != 2 {
                    return Err("Invalid ReverseListen frame".into());
                }
                let remote_port = u16::from_be_bytes(payload[0..2].try_into().unwrap());
                Ok(Self::ReverseListen { remote_port })
            }
            FrameType::ReverseListening => {
                if stream_id != 0 || payload.len() != 4 {
                    return Err("Invalid ReverseListening frame".into());
                }
                let requested_port = u16::from_be_bytes(payload[0..2].try_into().unwrap());
                let bound_port = u16::from_be_bytes(payload[2..4].try_into().unwrap());
                if bound_port == 0 {
                    return Err("Invalid ReverseListening bound_port".into());
                }
                Ok(Self::ReverseListening { requested_port, bound_port })
            }
            FrameType::ReverseUnlisten => {
                if stream_id != 0 || payload.len() != 2 {
                    return Err("Invalid ReverseUnlisten frame".into());
                }
                let bound_port = u16::from_be_bytes(payload[0..2].try_into().unwrap());
                if bound_port == 0 {
                    return Err("Invalid ReverseUnlisten bound_port".into());
                }
                Ok(Self::ReverseUnlisten { bound_port })
            }
            FrameType::ReverseListenError => {
                if stream_id != 0 || payload.len() < 4 || payload.len() - 4 > MAX_MESSAGE_BYTES {
                    return Err("Invalid ReverseListenError frame".into());
                }
                let requested_port = u16::from_be_bytes(payload[0..2].try_into().unwrap());
                let reason = CloseReason::from_u16(u16::from_be_bytes(payload[2..4].try_into().unwrap()))
                    .ok_or_else(|| "Unknown ReverseListenError reason".to_owned())?;
                let message = if payload.len() > 4 {
                    Some(
                        std::str::from_utf8(&payload[4..])
                            .map_err(|_| "Invalid UTF-8 in ReverseListenError message".to_owned())?
                            .to_owned(),
                    )
                } else {
                    None
                };
                Ok(Self::ReverseListenError { requested_port, reason, message })
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Public UI-facing state and commands
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PortForwardDirection {
    /// Remote `127.0.0.1:<remote_port>` exposed on local `127.0.0.1:<local_port>`.
    Forward,
    /// Local `127.0.0.1:<local_port>` exposed on remote `127.0.0.1:<remote_port>`.
    Reverse,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum PortForwardStatus {
    Starting,
    Active,
    Reconnecting {
        attempt: u32,
        reason: Option<String>,
    },
    Error(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PortForwardSummary {
    pub id: u64,
    pub direction: PortForwardDirection,
    pub local_port: u16,
    pub remote_port: u16,
    pub label: Option<String>,
    pub status: PortForwardStatus,
    pub active_connections: u32,
}

impl PortForwardSummary {
    pub fn local_http_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.local_port)
    }
}

#[derive(Debug)]
pub enum PortForwardCommand {
    DaemonConnectionChanged {
        connected: bool,
        daemon_url: String,
        server_id: Option<String>,
        supports_tunnel: bool,
        supports_reverse: bool,
    },
    TicketResponse(Result<String, String>),
    StartForward {
        remote_port: u16,
        local_port: Option<u16>,
        open_in_browser: bool,
        label: Option<String>,
    },
    StartReverse {
        local_port: u16,
        remote_port: u16,
        label: Option<String>,
    },
    Stop {
        id: u64,
    },
    Shutdown,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PortForwardEvent {
    Changed(Vec<PortForwardSummary>),
    RequestTicket,
    ReadyToOpen { id: u64, url: String },
    Toast(Toast),
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone)]
pub struct PortForwardHandle {
    cmd_tx: tokio_mpsc::UnboundedSender<PortForwardCommand>,
}

#[cfg(target_arch = "wasm32")]
#[derive(Clone)]
pub struct PortForwardHandle {
    cmd_tx: Sender<PortForwardCommand>,
}

impl PortForwardHandle {
    pub fn send(&self, cmd: PortForwardCommand) {
        let _ = self.cmd_tx.send(cmd);
    }
}

#[derive(Default)]
pub struct PortForwardState {
    pub handle: Option<PortForwardHandle>,
    pub events: Option<Receiver<PortForwardEvent>>,
    pub forwards: Vec<PortForwardSummary>,
    pub version: u64,
    pub ticket_in_flight: bool,
}

impl PortForwardState {
    pub fn find_forward_for_remote_port(&self, remote_port: u16) -> Option<&PortForwardSummary> {
        self.forwards
            .iter()
            .find(|f| f.direction == PortForwardDirection::Forward && f.remote_port == remote_port)
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub fn spawn_port_forward_manager(
    egui_ctx: egui::Context,
) -> (PortForwardHandle, Receiver<PortForwardEvent>) {
    let (cmd_tx, cmd_rx) = tokio_mpsc::unbounded_channel();
    let (event_tx, event_rx) = unbounded();

    std::thread::Builder::new()
        .name("hexu-ui-port-forward".into())
        .spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("hexu-ui port-forward tokio runtime");
            rt.block_on(native_tunnel::run_manager(cmd_rx, event_tx, Some(egui_ctx)));
        })
        .expect("spawn hexu-ui-port-forward");

    (PortForwardHandle { cmd_tx }, event_rx)
}

#[cfg(target_arch = "wasm32")]
pub fn spawn_port_forward_manager(
    _egui_ctx: egui::Context,
) -> (PortForwardHandle, Receiver<PortForwardEvent>) {
    let (cmd_tx, _cmd_rx) = unbounded();
    let (_event_tx, event_rx) = unbounded();
    (PortForwardHandle { cmd_tx }, event_rx)
}

// ---------------------------------------------------------------------------
// Encrypted / Direct WebSocket Tunnel Transport
// ---------------------------------------------------------------------------

#[cfg(not(target_arch = "wasm32"))]
mod native_tunnel {
use super::*;

struct TunnelTransport {
    socket: relay::Socket,
    channel: Option<relay::Channel>,
}

struct TunnelReadyInfo {
    max_frame_payload_bytes: usize,
    initial_stream_window_bytes: u32,
    initial_connection_window_bytes: u32,
}

impl TunnelTransport {
    async fn connect(daemon_url: &str, ticket: &str) -> Result<(Self, TunnelReadyInfo), String> {
        let connection = Connection::parse(daemon_url).map_err(str::to_owned)?;
        let max = if connection.relay.is_some() {
            relay::MAX_MESSAGE
        } else {
            16 * 1024 * 1024
        };
        let config = WebSocketConfig::default()
            .max_message_size(Some(max))
            .max_frame_size(Some(max));
        let (mut socket, _) = tokio::time::timeout(
            HANDSHAKE_TIMEOUT,
            connect_async_with_config(connection.url.as_str(), Some(config), true),
        )
        .await
        .map_err(|_| "Tunnel connection timed out".to_owned())?
        .map_err(|e| format!("Tunnel connection failed: {e}"))?;

        let channel = match connection.relay {
            Some(r) => Some(
                relay::Channel::open(&mut socket, &r.key)
                    .await
                    .map_err(str::to_owned)?,
            ),
            None => None,
        };

        let mut transport = Self { socket, channel };
        let hello = json!({
            "type": "tunnel_hello",
            "ticket": ticket,
        })
        .to_string();
        transport.send_text(hello).await?;

        let ready_text = tokio::time::timeout(HANDSHAKE_TIMEOUT, async {
            loop {
                match transport.recv_raw().await {
                    Some(Ok(Message::Text(text))) => return Ok(text.to_string()),
                    Some(Ok(Message::Ping(p))) => {
                        let _ = transport.socket.send(Message::Pong(p)).await;
                    }
                    Some(Ok(Message::Pong(_))) => {}
                    Some(Ok(Message::Close(_))) | None => {
                        return Err("Tunnel closed during handshake".to_owned());
                    }
                    Some(Ok(Message::Binary(_))) => {
                        return Err("Unexpected binary frame during tunnel handshake".to_owned());
                    }
                    Some(Ok(Message::Frame(_))) => {}
                    Some(Err(e)) => return Err(format!("Tunnel handshake error: {e}")),
                }
            }
        })
        .await
        .map_err(|_| "Tunnel handshake timed out".to_owned())??;

        let val: Value = serde_json::from_str(&ready_text)
            .map_err(|e| format!("Invalid tunnel handshake JSON: {e}"))?;
        match val.get("type").and_then(Value::as_str) {
            Some("tunnel_ready") => {
                let max_frame_payload_bytes = val
                    .get("maxFramePayloadBytes")
                    .and_then(Value::as_u64)
                    .and_then(|v| usize::try_from(v).ok())
                    .unwrap_or(MAX_DATA_PAYLOAD_BYTES)
                    .clamp(1024, MAX_DATA_PAYLOAD_BYTES);
                let initial_stream_window_bytes = val
                    .get("initialStreamWindowBytes")
                    .and_then(Value::as_u64)
                    .and_then(|v| u32::try_from(v).ok())
                    .unwrap_or(DEFAULT_INITIAL_STREAM_WINDOW);
                let initial_connection_window_bytes = val
                    .get("initialConnectionWindowBytes")
                    .and_then(Value::as_u64)
                    .and_then(|v| u32::try_from(v).ok())
                    .unwrap_or(DEFAULT_INITIAL_CONNECTION_WINDOW);
                Ok((
                    transport,
                    TunnelReadyInfo {
                        max_frame_payload_bytes,
                        initial_stream_window_bytes,
                        initial_connection_window_bytes,
                    },
                ))
            }
            Some("tunnel_error") => {
                let msg = val
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("Daemon rejected tunnel");
                Err(msg.to_owned())
            }
            other => Err(format!("Unexpected tunnel handshake response: {other:?}")),
        }
    }

    async fn send_text(&mut self, text: String) -> Result<(), String> {
        let msg = match &mut self.channel {
            Some(ch) => ch.send(text).map_err(str::to_owned)?,
            None => Message::Text(text.into()),
        };
        self.socket
            .send(msg)
            .await
            .map_err(|e| format!("Tunnel send failed: {e}"))
    }

    async fn send_frame(&mut self, frame: &TunnelFrame) -> Result<(), String> {
        let bytes = frame.encode()?;
        let msg = match &mut self.channel {
            Some(ch) => ch.send_binary(&bytes).map_err(str::to_owned)?,
            None => Message::Binary(bytes.into()),
        };
        self.socket
            .send(msg)
            .await
            .map_err(|e| format!("Tunnel send failed: {e}"))
    }

    async fn recv_raw(&mut self) -> Option<Result<Message, String>> {
        loop {
            let next = self.socket.next().await?;
            let msg = match next {
                Ok(m) => m,
                Err(e) => return Some(Err(e.to_string())),
            };
            match &mut self.channel {
                Some(ch) => match ch.receive(msg) {
                    Ok(Some(plain)) => return Some(Ok(plain)),
                    Ok(None) => continue,
                    Err(e) => return Some(Err(e.to_owned())),
                },
                None => return Some(Ok(msg)),
            }
        }
    }

    async fn close(&mut self) {
        let _ = self.socket.close(None).await;
    }
}

// ---------------------------------------------------------------------------
// Multiplexed Stream & Auto-Reconnecting Manager
// ---------------------------------------------------------------------------

enum TcpWriteMsg {
    Data(Vec<u8>),
    HalfClose,
    Close,
}

enum InternalEvent {
    LocalAccepted {
        forward_id: u64,
        remote_port: u16,
        stream: TcpStream,
    },
    ReverseConnected {
        forward_id: u64,
        stream_id: u32,
        result: Result<TcpStream, String>,
    },
    TcpRead {
        stream_id: u32,
        data: Vec<u8>,
    },
    TcpReadEof {
        stream_id: u32,
    },
    TcpReadError {
        stream_id: u32,
        error: String,
    },
    TcpWriteDrained {
        stream_id: u32,
        bytes: usize,
    },
    TcpWriteError {
        stream_id: u32,
    },
    TunnelConnectDone {
        attempt_gen: u64,
        result: Result<(TunnelTransport, TunnelReadyInfo), String>,
    },
}

struct ActiveStream {
    forward_id: u64,
    opened: bool,
    pending_stream: Option<TcpStream>,
    write_tx: Option<tokio_mpsc::UnboundedSender<TcpWriteMsg>>,
    reader_task: Option<JoinHandle<()>>,
    writer_task: Option<JoinHandle<()>>,
    send_window: u32,
    recv_window: u32,
    uncredited_recv: u32,
    pending_outbound: VecDeque<Vec<u8>>,
    local_eof: bool,
    local_half_close_sent: bool,
    remote_half_closed: bool,
}

impl ActiveStream {
    fn shutdown(&mut self) {
        if let Some(tx) = self.write_tx.take() {
            let _ = tx.send(TcpWriteMsg::Close);
        }
        if let Some(t) = self.reader_task.take() {
            t.abort();
        }
        if let Some(t) = self.writer_task.take() {
            t.abort();
        }
        self.pending_stream = None;
        self.pending_outbound.clear();
    }
}

struct ManagedForward {
    id: u64,
    direction: PortForwardDirection,
    local_port: u16,
    requested_remote_port: u16,
    bound_remote_port: u16,
    label: Option<String>,
    status: PortForwardStatus,
    open_in_browser: bool,
    opened_once: bool,
    active_connections: u32,
    accept_task: Option<JoinHandle<()>>,
}

impl ManagedForward {
    fn summary(&self) -> PortForwardSummary {
        PortForwardSummary {
            id: self.id,
            direction: self.direction,
            local_port: self.local_port,
            remote_port: if self.bound_remote_port > 0 {
                self.bound_remote_port
            } else {
                self.requested_remote_port
            },
            label: self.label.clone(),
            status: self.status.clone(),
            active_connections: self.active_connections,
        }
    }
}

struct ActiveSession {
    transport: TunnelTransport,
    max_frame_payload: usize,
    initial_stream_window: u32,
    stream_window_threshold: u32,
    conn_window_threshold: u32,
    conn_send_window: u32,
    conn_recv_window: u32,
    uncredited_conn_recv: u32,
    streams: HashMap<u32, ActiveStream>,
    next_stream_id: u32,
    last_inbound: tokio::time::Instant,
    last_ping_sent: Option<tokio::time::Instant>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TunnelDeadlineKind {
    Ping,
    LivenessTimeout,
}

/// Computes the next single wakeup deadline for an active tunnel session:
/// - Suppresses pings while inbound traffic is flowing (next ping is measured from `last_inbound`).
/// - Relaxes cadence from 15 s (active streams) to 30 s (idle registered forwards).
/// - Aligns ping wakeups onto a coarse 15 s wall-clock boundary to coalesce with the main
///   daemon heartbeat timer while preserving at least `PING_RESPONSE_HEADROOM` before timeout.
/// - Once a ping has been sent without an inbound reply, wakes once at exact `LIVENESS_TIMEOUT`.
pub(super) fn next_tunnel_deadline(
    last_inbound: tokio::time::Instant,
    last_ping_sent: Option<tokio::time::Instant>,
    has_active_streams: bool,
    now_mono: tokio::time::Instant,
    now_wall_ms: u64,
) -> (tokio::time::Instant, TunnelDeadlineKind) {
    let liveness_at = last_inbound + LIVENESS_TIMEOUT;
    if last_ping_sent.is_some() {
        return (liveness_at, TunnelDeadlineKind::LivenessTimeout);
    }
    let cadence = if has_active_streams { PING_INTERVAL } else { IDLE_PING_INTERVAL };
    let raw_ping_at = last_inbound + cadence;
    let latest_ping_at = liveness_at
        .checked_sub(PING_RESPONSE_HEADROOM)
        .unwrap_or(liveness_at);
    let wait = raw_ping_at.saturating_duration_since(now_mono);
    let target_wall_ms = now_wall_ms.saturating_add(wait.as_millis() as u64);
    let rem = target_wall_ms % KEEPALIVE_COALESCE_GRID_MS;
    let aligned_extra_ms = if rem == 0 { 0 } else { KEEPALIVE_COALESCE_GRID_MS - rem };
    let aligned_ping_at = raw_ping_at + Duration::from_millis(aligned_extra_ms);
    let ping_at = aligned_ping_at.min(latest_ping_at);
    (ping_at, TunnelDeadlineKind::Ping)
}

fn current_wall_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

impl ActiveSession {
    fn new(transport: TunnelTransport, ready: TunnelReadyInfo) -> Self {
        let initial_stream = ready.initial_stream_window_bytes.max(16 * 1024);
        let initial_conn = ready.initial_connection_window_bytes.max(64 * 1024);
        Self {
            transport,
            max_frame_payload: ready.max_frame_payload_bytes,
            initial_stream_window: initial_stream,
            stream_window_threshold: (initial_stream / 4).max(1),
            conn_window_threshold: (initial_conn / 4).max(1),
            conn_send_window: initial_conn,
            conn_recv_window: initial_conn,
            uncredited_conn_recv: 0,
            streams: HashMap::new(),
            next_stream_id: 1,
            last_inbound: tokio::time::Instant::now(),
            last_ping_sent: None,
        }
    }

    fn alloc_stream_id(&mut self) -> u32 {
        let mut candidate = self.next_stream_id;
        for _ in 0..1024 {
            self.next_stream_id = if candidate >= CLIENT_STREAM_ID_MAX {
                1
            } else {
                candidate + 1
            };
            if !self.streams.contains_key(&candidate) {
                return candidate;
            }
            candidate = self.next_stream_id;
        }
        candidate
    }

    async fn teardown(mut self) {
        for (_, mut s) in self.streams.drain() {
            s.shutdown();
        }
        self.transport.close().await;
    }
}

struct ManagerState {
    event_tx: Sender<PortForwardEvent>,
    egui_ctx: Option<egui::Context>,
    internal_tx: tokio_mpsc::UnboundedSender<InternalEvent>,
    daemon_connected: bool,
    daemon_url: String,
    server_id: Option<String>,
    supports_tunnel: bool,
    supports_reverse: bool,
    forwards: HashMap<u64, ManagedForward>,
    next_forward_id: u64,
    session: Option<ActiveSession>,
    connecting: bool,
    waiting_ticket: bool,
    connect_gen: u64,
    reconnect_attempt: u32,
    reconnect_at: Option<tokio::time::Instant>,
}

impl ManagerState {
    fn emit(&self, event: PortForwardEvent) {
        let _ = self.event_tx.send(event);
        if let Some(ctx) = &self.egui_ctx {
            ctx.request_repaint();
        }
    }

    fn publish_summaries(&self) {
        let mut list: Vec<PortForwardSummary> =
            self.forwards.values().map(ManagedForward::summary).collect();
        list.sort_by_key(|f| f.id);
        self.emit(PortForwardEvent::Changed(list));
    }

    fn has_active_desired(&self) -> bool {
        self.forwards
            .values()
            .any(|f| !matches!(f.status, PortForwardStatus::Error(_)))
    }

    fn schedule_connect_now(&mut self) {
        if self.session.is_some()
            || self.connecting
            || self.waiting_ticket
            || !self.daemon_connected
            || !self.has_active_desired()
        {
            return;
        }
        if !self.supports_tunnel {
            for fwd in self.forwards.values_mut() {
                fwd.status = PortForwardStatus::Error(
                    "This daemon does not support network tunneling".into(),
                );
            }
            self.publish_summaries();
            return;
        }
        self.waiting_ticket = true;
        self.reconnect_at = None;
        self.emit(PortForwardEvent::RequestTicket);
    }

    fn schedule_reconnect(&mut self, reason: String) {
        self.connecting = false;
        self.waiting_ticket = false;
        self.reconnect_attempt = self.reconnect_attempt.saturating_add(1);
        for fwd in self.forwards.values_mut() {
            fwd.active_connections = 0;
            if !matches!(fwd.status, PortForwardStatus::Error(_)) {
                fwd.status = PortForwardStatus::Reconnecting {
                    attempt: self.reconnect_attempt,
                    reason: Some(reason.clone()),
                };
            }
        }
        self.publish_summaries();

        if self.daemon_connected && self.has_active_desired() {
            let delay_ms = (500u64 << self.reconnect_attempt.saturating_sub(1).min(4)).min(10_000);
            self.reconnect_at = Some(tokio::time::Instant::now() + Duration::from_millis(delay_ms));
        } else {
            // Wait for DaemonConnectionChanged { connected: true } to resume immediately.
            self.reconnect_at = None;
        }
    }

    async fn drop_session(&mut self, reason: Option<String>) {
        if let Some(session) = self.session.take() {
            session.teardown().await;
        }
        if let Some(reason) = reason {
            if self.has_active_desired() {
                self.schedule_reconnect(reason);
            }
        }
    }

    async fn stop_all_forwards(&mut self) {
        for (_, mut fwd) in self.forwards.drain() {
            if let Some(task) = fwd.accept_task.take() {
                task.abort();
            }
        }
        self.connecting = false;
        self.waiting_ticket = false;
        self.reconnect_attempt = 0;
        self.reconnect_at = None;
        self.connect_gen = self.connect_gen.wrapping_add(1);
        self.drop_session(None).await;
        self.publish_summaries();
    }

    async fn handle_command(&mut self, cmd: PortForwardCommand) -> bool {
        match cmd {
            PortForwardCommand::Shutdown => {
                self.stop_all_forwards().await;
                return false;
            }
            PortForwardCommand::DaemonConnectionChanged {
                connected,
                daemon_url,
                server_id,
                supports_tunnel,
                supports_reverse,
            } => {
                let host_changed = !self.daemon_url.is_empty()
                    && ((self.server_id.is_some()
                        && server_id.is_some()
                        && self.server_id != server_id)
                        || (self.server_id.is_none() && self.daemon_url != daemon_url));
                if host_changed && !self.forwards.is_empty() {
                    self.stop_all_forwards().await;
                    self.emit(PortForwardEvent::Toast(Toast::note("The ports of the last host are no longer forwarded")));
                }
                self.daemon_connected = connected;
                self.daemon_url = daemon_url;
                self.server_id = server_id;
                self.supports_tunnel = supports_tunnel;
                self.supports_reverse = supports_reverse;

                // Replaying a reverse listener on Standard Paseo would break the forward tunnel.
                if connected && !supports_reverse {
                    let previous = self.forwards.len();
                    self.forwards.retain(|_, fwd| fwd.direction != PortForwardDirection::Reverse);
                    if self.forwards.len() != previous {
                        self.publish_summaries();
                        self.emit(PortForwardEvent::Toast(
                            Toast::warning("Reverse forwarding stopped").detail("This daemon has no support for it"),
                        ));
                    }
                }

                if !connected {
                    if self.session.is_some() || self.connecting || self.waiting_ticket {
                        self.connect_gen = self.connect_gen.wrapping_add(1);
                        self.drop_session(Some("Waiting for daemon reconnect".into()))
                            .await;
                    } else if self.has_active_desired() {
                        self.schedule_reconnect("Waiting for daemon reconnect".into());
                    }
                } else if self.has_active_desired() && self.session.is_none() {
                    // Daemon resumed: reconnect immediately without waiting out old backoff.
                    self.reconnect_attempt = 0;
                    self.reconnect_at = None;
                    self.schedule_connect_now();
                }
            }
            PortForwardCommand::TicketResponse(result) => {
                if !self.waiting_ticket {
                    return true;
                }
                self.waiting_ticket = false;
                if !self.has_active_desired() {
                    return true;
                }
                match result {
                    Ok(ticket) => {
                        self.connecting = true;
                        self.connect_gen = self.connect_gen.wrapping_add(1);
                        let attempt_gen = self.connect_gen;
                        let url = self.daemon_url.clone();
                        let tx = self.internal_tx.clone();
                        tokio::spawn(async move {
                            let res = TunnelTransport::connect(&url, &ticket).await;
                            let _ = tx.send(InternalEvent::TunnelConnectDone {
                                attempt_gen,
                                result: res,
                            });
                        });
                    }
                    Err(err) => {
                        self.schedule_reconnect(err);
                    }
                }
            }
            PortForwardCommand::StartForward {
                remote_port,
                local_port,
                open_in_browser,
                label,
            } => {
                if let Some(existing) = self.forwards.values().find(|f| {
                    f.direction == PortForwardDirection::Forward && f.remote_port_matches(remote_port)
                }) {
                    if open_in_browser && matches!(existing.status, PortForwardStatus::Active) {
                        self.emit(PortForwardEvent::ReadyToOpen {
                            id: existing.id,
                            url: existing.summary().local_http_url(),
                        });
                    }
                    return true;
                }

                let bind_port = local_port.unwrap_or(0);
                let listener = match TcpListener::bind(("127.0.0.1", bind_port)).await {
                    Ok(l) => l,
                    Err(e) => {
                        self.emit(PortForwardEvent::Toast(
                            Toast::failed(format!("Could not forward port {remote_port}")).detail(e),
                        ));
                        return true;
                    }
                };
                let bound_local = match listener.local_addr() {
                    Ok(a) => a.port(),
                    Err(e) => {
                        self.emit(PortForwardEvent::Toast(
                            Toast::failed(format!("Could not forward port {remote_port}")).detail(e),
                        ));
                        return true;
                    }
                };

                let id = self.next_forward_id;
                self.next_forward_id += 1;

                let tx = self.internal_tx.clone();
                let accept_task = tokio::spawn(async move {
                    loop {
                        match listener.accept().await {
                            Ok((stream, _)) => {
                                let _ = stream.set_nodelay(true);
                                if tx
                                    .send(InternalEvent::LocalAccepted {
                                        forward_id: id,
                                        remote_port,
                                        stream,
                                    })
                                    .is_err()
                                {
                                    break;
                                }
                            }
                            Err(_) => {
                                tokio::time::sleep(Duration::from_millis(50)).await;
                            }
                        }
                    }
                });

                let already_active = self.session.is_some();
                let status = if already_active {
                    PortForwardStatus::Active
                } else {
                    PortForwardStatus::Starting
                };
                let url = format!("http://127.0.0.1:{bound_local}");
                self.forwards.insert(
                    id,
                    ManagedForward {
                        id,
                        direction: PortForwardDirection::Forward,
                        local_port: bound_local,
                        requested_remote_port: remote_port,
                        bound_remote_port: remote_port,
                        label,
                        status,
                        open_in_browser,
                        opened_once: already_active && open_in_browser,
                        active_connections: 0,
                        accept_task: Some(accept_task),
                    },
                );
                self.publish_summaries();
                if already_active {
                    if open_in_browser {
                        self.emit(PortForwardEvent::ReadyToOpen { id, url });
                    }
                } else {
                    self.schedule_connect_now();
                }
            }
            PortForwardCommand::StartReverse {
                local_port,
                remote_port,
                label,
            } => {
                if !self.supports_reverse {
                    self.emit(PortForwardEvent::Toast(Toast::warning(
                        "Reverse forwarding needs hexu on the remote host",
                    )));
                    return true;
                }
                if self.forwards.values().any(|f| {
                    f.direction == PortForwardDirection::Reverse
                        && f.local_port == local_port
                        && (remote_port == 0 || f.requested_remote_port == remote_port)
                }) {
                    self.emit(PortForwardEvent::Toast(Toast::warning(format!("Port {local_port} is forwarded already"))));
                    return true;
                }

                let id = self.next_forward_id;
                self.next_forward_id += 1;
                self.forwards.insert(
                    id,
                    ManagedForward {
                        id,
                        direction: PortForwardDirection::Reverse,
                        local_port,
                        requested_remote_port: remote_port,
                        bound_remote_port: 0,
                        label,
                        status: PortForwardStatus::Starting,
                        open_in_browser: false,
                        opened_once: false,
                        active_connections: 0,
                        accept_task: None,
                    },
                );
                self.publish_summaries();

                if let Some(session) = &mut self.session {
                    let frame = TunnelFrame::ReverseListen { remote_port };
                    if let Err(err) = session.transport.send_frame(&frame).await {
                        self.drop_session(Some(err)).await;
                    }
                } else {
                    self.schedule_connect_now();
                }
            }
            PortForwardCommand::Stop { id } => {
                if let Some(mut fwd) = self.forwards.remove(&id) {
                    if let Some(task) = fwd.accept_task.take() {
                        task.abort();
                    }
                    if let Some(session) = &mut self.session {
                        if fwd.direction == PortForwardDirection::Reverse && fwd.bound_remote_port > 0
                        {
                            let _ = session
                                .transport
                                .send_frame(&TunnelFrame::ReverseUnlisten {
                                    bound_port: fwd.bound_remote_port,
                                })
                                .await;
                        }
                        let to_close: Vec<u32> = session
                            .streams
                            .iter()
                            .filter(|(_, s)| s.forward_id == id)
                            .map(|(&sid, _)| sid)
                            .collect();
                        for sid in to_close {
                            if let Some(mut s) = session.streams.remove(&sid) {
                                s.shutdown();
                                let _ = session
                                    .transport
                                    .send_frame(&TunnelFrame::Close {
                                        stream_id: sid,
                                        reason: CloseReason::Normal,
                                        message: None,
                                    })
                                    .await;
                            }
                        }
                    }
                    if self.forwards.is_empty() {
                        self.drop_session(None).await;
                    }
                    self.publish_summaries();
                }
            }
        }
        true
    }

    async fn handle_internal(&mut self, event: InternalEvent) {
        match event {
            InternalEvent::TunnelConnectDone { attempt_gen, result } => {
                if attempt_gen != self.connect_gen || !self.connecting {
                    if let Ok((mut t, _)) = result {
                        t.close().await;
                    }
                    return;
                }
                self.connecting = false;
                if !self.has_active_desired() {
                    if let Ok((mut t, _)) = result {
                        t.close().await;
                    }
                    return;
                }
                match result {
                    Ok((transport, ready)) => {
                        self.reconnect_attempt = 0;
                        self.reconnect_at = None;
                        self.session = Some(ActiveSession::new(transport, ready));

                        let mut to_open = Vec::new();
                        let mut reverse_requests = Vec::new();
                        for fwd in self.forwards.values_mut() {
                            if matches!(fwd.status, PortForwardStatus::Error(_)) {
                                continue;
                            }
                            match fwd.direction {
                                PortForwardDirection::Forward => {
                                    fwd.status = PortForwardStatus::Active;
                                    if fwd.open_in_browser && !fwd.opened_once {
                                        fwd.opened_once = true;
                                        to_open.push((fwd.id, fwd.summary().local_http_url()));
                                    }
                                }
                                PortForwardDirection::Reverse => {
                                    let req_port = if fwd.requested_remote_port > 0 {
                                        fwd.requested_remote_port
                                    } else {
                                        fwd.bound_remote_port
                                    };
                                    reverse_requests.push(req_port);
                                }
                            }
                        }
                        self.publish_summaries();
                        for (id, url) in to_open {
                            self.emit(PortForwardEvent::ReadyToOpen { id, url });
                        }
                        for remote_port in reverse_requests {
                            if let Some(session) = &mut self.session {
                                let res = session
                                    .transport
                                    .send_frame(&TunnelFrame::ReverseListen { remote_port })
                                    .await;
                                if let Err(err) = res {
                                    self.drop_session(Some(err)).await;
                                    break;
                                }
                            }
                        }
                    }
                    Err(err) => {
                        self.schedule_reconnect(err);
                    }
                }
            }
            InternalEvent::LocalAccepted {
                forward_id,
                remote_port,
                stream,
            } => {
                if !self.forwards.contains_key(&forward_id) {
                    return;
                }
                let Some(session) = &mut self.session else {
                    // Tunnel is currently reconnecting; close this incoming socket so the browser
                    // retries cleanly once reconnected.
                    return;
                };
                let stream_id = session.alloc_stream_id();
                let init_win = session.initial_stream_window;
                session.streams.insert(
                    stream_id,
                    ActiveStream {
                        forward_id,
                        opened: false,
                        pending_stream: Some(stream),
                        write_tx: None,
                        reader_task: None,
                        writer_task: None,
                        send_window: init_win,
                        recv_window: init_win,
                        uncredited_recv: 0,
                        pending_outbound: VecDeque::new(),
                        local_eof: false,
                        local_half_close_sent: false,
                        remote_half_closed: false,
                    },
                );
                if let Some(fwd) = self.forwards.get_mut(&forward_id) {
                    fwd.active_connections = fwd.active_connections.saturating_add(1);
                }
                let frame = TunnelFrame::Open {
                    stream_id,
                    host: "127.0.0.1".into(),
                    port: remote_port,
                };
                if let Err(err) = session.transport.send_frame(&frame).await {
                    self.drop_session(Some(err)).await;
                } else {
                    self.publish_summaries();
                }
            }
            InternalEvent::ReverseConnected {
                forward_id,
                stream_id,
                result,
            } => {
                let Some(session) = &mut self.session else {
                    return;
                };
                if !session.streams.contains_key(&stream_id) {
                    return;
                }
                match result {
                    Ok(tcp) => {
                        let init_win = session.initial_stream_window;
                        let internal_tx = self.internal_tx.clone();
                        if let Some(s) = session.streams.get_mut(&stream_id) {
                            s.opened = true;
                            spawn_tcp_io(stream_id, tcp, s, internal_tx);
                        }
                        if let Err(err) = session
                            .transport
                            .send_frame(&TunnelFrame::Opened {
                                stream_id,
                                initial_window_bytes: init_win,
                            })
                            .await
                        {
                            self.drop_session(Some(err)).await;
                        }
                    }
                    Err(msg) => {
                        self.remove_stream_and_decrement(stream_id, forward_id);
                        if let Some(session) = &mut self.session {
                            let _ = session
                                .transport
                                .send_frame(&TunnelFrame::Close {
                                    stream_id,
                                    reason: CloseReason::ConnectRefused,
                                    message: Some(msg),
                                })
                                .await;
                        }
                    }
                }
            }
            InternalEvent::TcpRead { stream_id, data } => {
                let Some(session) = &mut self.session else {
                    return;
                };
                if let Some(s) = session.streams.get_mut(&stream_id) {
                    s.pending_outbound.push_back(data);
                }
                if let Err(err) = flush_stream_outbound(session, stream_id).await {
                    self.drop_session(Some(err)).await;
                }
            }
            InternalEvent::TcpReadEof { stream_id } => {
                let Some(session) = &mut self.session else {
                    return;
                };
                if let Some(s) = session.streams.get_mut(&stream_id) {
                    s.local_eof = true;
                }
                match flush_stream_outbound(session, stream_id).await {
                    Ok(should_remove) => {
                        if should_remove {
                            self.finish_stream(stream_id);
                        }
                    }
                    Err(err) => {
                        self.drop_session(Some(err)).await;
                    }
                }
            }
            InternalEvent::TcpReadError { stream_id, error } => {
                let forward_id = self
                    .session
                    .as_ref()
                    .and_then(|s| s.streams.get(&stream_id))
                    .map(|s| s.forward_id);
                if let Some(fid) = forward_id {
                    self.remove_stream_and_decrement(stream_id, fid);
                    if let Some(session) = &mut self.session {
                        let _ = session
                            .transport
                            .send_frame(&TunnelFrame::Close {
                                stream_id,
                                reason: CloseReason::Reset,
                                message: Some(error),
                            })
                            .await;
                    }
                }
            }
            InternalEvent::TcpWriteDrained { stream_id, bytes } => {
                let Some(session) = &mut self.session else {
                    return;
                };
                let bytes = bytes as u32;
                let mut stream_grant = None;
                if let Some(s) = session.streams.get_mut(&stream_id) {
                    s.uncredited_recv = s.uncredited_recv.saturating_add(bytes);
                    if s.uncredited_recv >= session.stream_window_threshold {
                        let grant = s.uncredited_recv;
                        s.uncredited_recv = 0;
                        s.recv_window = s.recv_window.saturating_add(grant);
                        stream_grant = Some(grant);
                    }
                }
                session.uncredited_conn_recv = session.uncredited_conn_recv.saturating_add(bytes);
                let conn_grant = if session.uncredited_conn_recv >= session.conn_window_threshold {
                    let grant = session.uncredited_conn_recv;
                    session.uncredited_conn_recv = 0;
                    session.conn_recv_window = session.conn_recv_window.saturating_add(grant);
                    Some(grant)
                } else {
                    None
                };
                if let Some(credit_bytes) = stream_grant {
                    if let Err(err) = session
                        .transport
                        .send_frame(&TunnelFrame::WindowUpdate {
                            stream_id,
                            credit_bytes,
                        })
                        .await
                    {
                        self.drop_session(Some(err)).await;
                        return;
                    }
                }
                if let Some(credit_bytes) = conn_grant {
                    if let Err(err) = session
                        .transport
                        .send_frame(&TunnelFrame::WindowUpdate {
                            stream_id: 0,
                            credit_bytes,
                        })
                        .await
                    {
                        self.drop_session(Some(err)).await;
                    }
                }
            }
            InternalEvent::TcpWriteError { stream_id } => {
                let forward_id = self
                    .session
                    .as_ref()
                    .and_then(|s| s.streams.get(&stream_id))
                    .map(|s| s.forward_id);
                if let Some(fid) = forward_id {
                    self.remove_stream_and_decrement(stream_id, fid);
                    if let Some(session) = &mut self.session {
                        let _ = session
                            .transport
                            .send_frame(&TunnelFrame::Close {
                                stream_id,
                                reason: CloseReason::Reset,
                                message: None,
                            })
                            .await;
                    }
                }
            }
        }
    }

    fn finish_stream(&mut self, stream_id: u32) {
        if let Some(fid) = self
            .session
            .as_ref()
            .and_then(|s| s.streams.get(&stream_id))
            .map(|s| s.forward_id)
        {
            self.remove_stream_and_decrement(stream_id, fid);
        }
    }

    fn remove_stream_and_decrement(&mut self, stream_id: u32, forward_id: u64) {
        if let Some(session) = &mut self.session {
            if let Some(mut s) = session.streams.remove(&stream_id) {
                s.shutdown();
            }
        }
        if let Some(fwd) = self.forwards.get_mut(&forward_id) {
            fwd.active_connections = fwd.active_connections.saturating_sub(1);
        }
        self.publish_summaries();
    }

    async fn handle_tunnel_frame(&mut self, frame: TunnelFrame) {
        match frame {
            TunnelFrame::Ping { payload } => {
                if let Some(session) = &mut self.session {
                    if let Err(err) = session
                        .transport
                        .send_frame(&TunnelFrame::Pong { payload })
                        .await
                    {
                        self.drop_session(Some(err)).await;
                    }
                }
            }
            TunnelFrame::Pong { .. } => {}
            TunnelFrame::Opened {
                stream_id,
                initial_window_bytes,
            } => {
                let internal_tx = self.internal_tx.clone();
                if let Some(session) = &mut self.session {
                    if let Some(s) = session.streams.get_mut(&stream_id) {
                        s.opened = true;
                        s.send_window = initial_window_bytes.min(MAX_WINDOW_BYTES);
                        if let Some(tcp) = s.pending_stream.take() {
                            spawn_tcp_io(stream_id, tcp, s, internal_tx);
                        }
                    }
                }
            }
            TunnelFrame::Open {
                stream_id,
                port,
                ..
            } => {
                // Reverse tunnel incoming connection from remote daemon!
                let matched = self
                    .forwards
                    .values()
                    .find(|f| {
                        f.direction == PortForwardDirection::Reverse && f.bound_remote_port == port
                    })
                    .map(|f| (f.id, f.local_port));
                let Some((forward_id, local_port)) = matched else {
                    if let Some(session) = &mut self.session {
                        let _ = session
                            .transport
                            .send_frame(&TunnelFrame::Close {
                                stream_id,
                                reason: CloseReason::ConnectRefused,
                                message: Some(format!("No local reverse target for remote :{port}")),
                            })
                            .await;
                    }
                    return;
                };
                if let Some(session) = &mut self.session {
                    let init_win = session.initial_stream_window;
                    session.streams.insert(
                        stream_id,
                        ActiveStream {
                            forward_id,
                            opened: false,
                            pending_stream: None,
                            write_tx: None,
                            reader_task: None,
                            writer_task: None,
                            send_window: init_win,
                            recv_window: init_win,
                            uncredited_recv: 0,
                            pending_outbound: VecDeque::new(),
                            local_eof: false,
                            local_half_close_sent: false,
                            remote_half_closed: false,
                        },
                    );
                }
                if let Some(fwd) = self.forwards.get_mut(&forward_id) {
                    fwd.active_connections = fwd.active_connections.saturating_add(1);
                }
                self.publish_summaries();
                let tx = self.internal_tx.clone();
                tokio::spawn(async move {
                    let result = tokio::time::timeout(
                        LOCAL_CONNECT_TIMEOUT,
                        TcpStream::connect(("127.0.0.1", local_port)),
                    )
                    .await
                    .map_err(|_| format!("Timed out connecting to local 127.0.0.1:{local_port}"))
                    .and_then(|r| {
                        r.map_err(|e| format!("Could not connect to 127.0.0.1:{local_port}: {e}"))
                    });
                    if let Ok(ref s) = result {
                        let _ = s.set_nodelay(true);
                    }
                    let _ = tx.send(InternalEvent::ReverseConnected {
                        forward_id,
                        stream_id,
                        result,
                    });
                });
            }
            TunnelFrame::Data { stream_id, data } => {
                let len = data.len() as u32;
                let Some(session) = &mut self.session else {
                    return;
                };
                if len > session.conn_recv_window {
                    self.drop_session(Some("Tunnel connection receive window exceeded".into()))
                        .await;
                    return;
                }
                session.conn_recv_window -= len;
                if let Some(s) = session.streams.get_mut(&stream_id) {
                    if len > s.recv_window {
                        let fid = s.forward_id;
                        self.remove_stream_and_decrement(stream_id, fid);
                        if let Some(session) = &mut self.session {
                            let _ = session
                                .transport
                                .send_frame(&TunnelFrame::Close {
                                    stream_id,
                                    reason: CloseReason::FlowControlError,
                                    message: None,
                                })
                                .await;
                        }
                        return;
                    }
                    s.recv_window -= len;
                    if let Some(tx) = &s.write_tx {
                        let _ = tx.send(TcpWriteMsg::Data(data));
                    }
                }
            }
            TunnelFrame::WindowUpdate {
                stream_id,
                credit_bytes,
            } => {
                let Some(session) = &mut self.session else {
                    return;
                };
                if stream_id == 0 {
                    session.conn_send_window = session
                        .conn_send_window
                        .saturating_add(credit_bytes)
                        .min(MAX_WINDOW_BYTES);
                    let ids: Vec<u32> = session.streams.keys().copied().collect();
                    let mut done = Vec::new();
                    for sid in ids {
                        match flush_stream_outbound(session, sid).await {
                            Ok(true) => done.push(sid),
                            Ok(false) => {}
                            Err(err) => {
                                self.drop_session(Some(err)).await;
                                return;
                            }
                        }
                    }
                    for sid in done {
                        self.finish_stream(sid);
                    }
                } else {
                    if let Some(s) = session.streams.get_mut(&stream_id) {
                        s.send_window = s
                            .send_window
                            .saturating_add(credit_bytes)
                            .min(MAX_WINDOW_BYTES);
                    }
                    match flush_stream_outbound(session, stream_id).await {
                        Ok(true) => self.finish_stream(stream_id),
                        Ok(false) => {}
                        Err(err) => self.drop_session(Some(err)).await,
                    }
                }
            }
            TunnelFrame::HalfClose { stream_id } => {
                let mut should_remove = false;
                if let Some(session) = &mut self.session {
                    if let Some(s) = session.streams.get_mut(&stream_id) {
                        s.remote_half_closed = true;
                        if let Some(tx) = &s.write_tx {
                            let _ = tx.send(TcpWriteMsg::HalfClose);
                        }
                        if s.local_half_close_sent {
                            should_remove = true;
                        }
                    }
                }
                if should_remove {
                    self.finish_stream(stream_id);
                }
            }
            TunnelFrame::Close { stream_id, .. } => {
                self.finish_stream(stream_id);
            }
            TunnelFrame::ReverseListening {
                requested_port,
                bound_port,
            } => {
                let matched = self.forwards.values_mut().find(|f| {
                    f.direction == PortForwardDirection::Reverse
                        && (f.requested_remote_port == requested_port
                            || (f.requested_remote_port == 0
                                && (f.bound_remote_port == requested_port
                                    || f.bound_remote_port == 0)))
                });
                if let Some(fwd) = matched {
                    fwd.bound_remote_port = bound_port;
                    fwd.status = PortForwardStatus::Active;
                    self.publish_summaries();
                }
            }
            TunnelFrame::ReverseListenError {
                requested_port,
                message,
                ..
            } => {
                let err = message.unwrap_or_else(|| {
                    format!("Remote daemon could not listen on port :{requested_port}")
                });
                if let Some(fwd) = self.forwards.values_mut().find(|f| {
                    f.direction == PortForwardDirection::Reverse
                        && (f.requested_remote_port == requested_port
                            || (f.requested_remote_port == 0 && f.bound_remote_port == requested_port))
                }) {
                    fwd.status = PortForwardStatus::Error(err.clone());
                    self.publish_summaries();
                    self.emit(PortForwardEvent::Toast(Toast::failed("Reverse forwarding failed").detail(err)));
                }
            }
            TunnelFrame::ReverseListen { .. } | TunnelFrame::ReverseUnlisten { .. } => {}
        }
    }
}

impl ManagedForward {
    fn remote_port_matches(&self, remote_port: u16) -> bool {
        self.requested_remote_port == remote_port || self.bound_remote_port == remote_port
    }
}

fn spawn_tcp_io(
    stream_id: u32,
    tcp: TcpStream,
    state: &mut ActiveStream,
    internal_tx: tokio_mpsc::UnboundedSender<InternalEvent>,
) {
    let (mut reader, mut writer) = tcp.into_split();
    let (write_tx, mut write_rx) = tokio_mpsc::unbounded_channel::<TcpWriteMsg>();
    let read_tx = internal_tx.clone();
    let reader_task = tokio::spawn(async move {
        let mut buf = vec![0u8; 32 * 1024];
        loop {
            match reader.read(&mut buf).await {
                Ok(0) => {
                    let _ = read_tx.send(InternalEvent::TcpReadEof { stream_id });
                    break;
                }
                Ok(n) => {
                    if read_tx
                        .send(InternalEvent::TcpRead {
                            stream_id,
                            data: buf[..n].to_vec(),
                        })
                        .is_err()
                    {
                        break;
                    }
                }
                Err(e) => {
                    let _ = read_tx.send(InternalEvent::TcpReadError {
                        stream_id,
                        error: e.to_string(),
                    });
                    break;
                }
            }
        }
    });
    let write_done_tx = internal_tx;
    let writer_task = tokio::spawn(async move {
        while let Some(msg) = write_rx.recv().await {
            match msg {
                TcpWriteMsg::Data(bytes) => {
                    let n = bytes.len();
                    if writer.write_all(&bytes).await.is_err() {
                        let _ = write_done_tx.send(InternalEvent::TcpWriteError { stream_id });
                        break;
                    }
                    let _ = write_done_tx.send(InternalEvent::TcpWriteDrained {
                        stream_id,
                        bytes: n,
                    });
                }
                TcpWriteMsg::HalfClose => {
                    let _ = writer.shutdown().await;
                }
                TcpWriteMsg::Close => {
                    let _ = writer.shutdown().await;
                    break;
                }
            }
        }
    });
    state.write_tx = Some(write_tx);
    state.reader_task = Some(reader_task);
    state.writer_task = Some(writer_task);
}

async fn flush_stream_outbound(session: &mut ActiveSession, stream_id: u32) -> Result<bool, String> {
    let mut frames_to_send = Vec::new();
    let mut should_remove = false;
    {
        let Some(s) = session.streams.get_mut(&stream_id) else {
            return Ok(false);
        };
        if !s.opened {
            return Ok(false);
        }
        while !s.pending_outbound.is_empty() && s.send_window > 0 && session.conn_send_window > 0 {
            let budget = (session.max_frame_payload as u32)
                .min(s.send_window)
                .min(session.conn_send_window) as usize;
            let mut front = s.pending_outbound.pop_front().unwrap();
            let chunk = if front.len() <= budget {
                front
            } else {
                let tail = front.split_off(budget);
                s.pending_outbound.push_front(tail);
                front
            };
            let len = chunk.len() as u32;
            s.send_window -= len;
            session.conn_send_window -= len;
            frames_to_send.push(TunnelFrame::Data {
                stream_id,
                data: chunk,
            });
        }
        if s.pending_outbound.is_empty() && s.local_eof && !s.local_half_close_sent {
            s.local_half_close_sent = true;
            frames_to_send.push(TunnelFrame::HalfClose { stream_id });
            if s.remote_half_closed {
                should_remove = true;
            }
        }
    }
    for frame in frames_to_send {
        session.transport.send_frame(&frame).await?;
    }
    Ok(should_remove)
}

pub(super) async fn run_manager(
    mut cmd_rx: tokio_mpsc::UnboundedReceiver<PortForwardCommand>,
    event_tx: Sender<PortForwardEvent>,
    egui_ctx: Option<egui::Context>,
) {
    let (internal_tx, mut internal_rx) = tokio_mpsc::unbounded_channel();
    let mut mgr = ManagerState {
        event_tx,
        egui_ctx,
        internal_tx,
        daemon_connected: false,
        daemon_url: String::new(),
        server_id: None,
        supports_tunnel: false,
        supports_reverse: false,
        forwards: HashMap::new(),
        next_forward_id: 1,
        session: None,
        connecting: false,
        waiting_ticket: false,
        connect_gen: 0,
        reconnect_attempt: 0,
        reconnect_at: None,
    };

    let mut ping_seq: u64 = 0;

    loop {
        if let Some(session) = mgr.session.as_ref() {
            let now_mono = tokio::time::Instant::now();
            let (deadline, deadline_kind) = next_tunnel_deadline(
                session.last_inbound,
                session.last_ping_sent,
                !session.streams.is_empty(),
                now_mono,
                current_wall_ms(),
            );
            tokio::select! {
                cmd = cmd_rx.recv() => {
                    let Some(cmd) = cmd else { break };
                    if !mgr.handle_command(cmd).await {
                        break;
                    }
                }
                ev = internal_rx.recv() => {
                    if let Some(ev) = ev {
                        mgr.handle_internal(ev).await;
                    }
                }
                _ = tokio::time::sleep_until(deadline) => {
                    let stale = matches!(deadline_kind, TunnelDeadlineKind::LivenessTimeout)
                        || mgr.session.as_ref().is_some_and(|s| s.last_inbound.elapsed() >= LIVENESS_TIMEOUT);
                    if stale {
                        mgr.drop_session(Some("Tunnel liveness timeout".into())).await;
                    } else if let Some(session) = &mut mgr.session {
                        ping_seq = ping_seq.wrapping_add(1);
                        let frame = TunnelFrame::Ping {
                            payload: ping_seq.to_be_bytes().to_vec(),
                        };
                        session.last_ping_sent = Some(tokio::time::Instant::now());
                        if let Err(err) = session.transport.send_frame(&frame).await {
                            mgr.drop_session(Some(err)).await;
                        }
                    }
                }
                incoming = async {
                    mgr.session.as_mut().unwrap().transport.recv_raw().await
                } => {
                    match incoming {
                        Some(Ok(Message::Binary(bytes))) => {
                            if let Some(session) = &mut mgr.session {
                                session.last_inbound = tokio::time::Instant::now();
                                session.last_ping_sent = None;
                            }
                            match TunnelFrame::decode(&bytes) {
                                Ok(frame) => mgr.handle_tunnel_frame(frame).await,
                                Err(err) => mgr.drop_session(Some(err)).await,
                            }
                        }
                        Some(Ok(Message::Ping(p))) => {
                            if let Some(session) = &mut mgr.session {
                                session.last_inbound = tokio::time::Instant::now();
                                session.last_ping_sent = None;
                                let _ = session.transport.socket.send(Message::Pong(p)).await;
                            }
                        }
                        Some(Ok(Message::Pong(_))) => {
                            if let Some(session) = &mut mgr.session {
                                session.last_inbound = tokio::time::Instant::now();
                                session.last_ping_sent = None;
                            }
                        }
                        Some(Ok(Message::Close(_))) | None => {
                            mgr.drop_session(Some("Tunnel disconnected".into())).await;
                        }
                        Some(Ok(_)) => {}
                        Some(Err(err)) => {
                            mgr.drop_session(Some(err)).await;
                        }
                    }
                }
            }
        } else {
            let reconnect_at = mgr.reconnect_at;
            let reconnect_sleep = async move {
                if let Some(at) = reconnect_at {
                    tokio::time::sleep_until(at).await;
                } else {
                    std::future::pending::<()>().await;
                }
            };
            tokio::select! {
                cmd = cmd_rx.recv() => {
                    let Some(cmd) = cmd else { break };
                    if !mgr.handle_command(cmd).await {
                        break;
                    }
                }
                ev = internal_rx.recv() => {
                    if let Some(ev) = ev {
                        mgr.handle_internal(ev).await;
                    }
                }
                _ = reconnect_sleep => {
                    mgr.reconnect_at = None;
                    mgr.schedule_connect_now();
                }
            }
        }
    }
}
} // mod native_tunnel

#[cfg(all(test, not(target_arch = "wasm32")))]
use native_tunnel::*;

#[cfg(test)]
mod tests {
    use super::*;
    use tokio_tungstenite::accept_async;

    #[test]
    fn codec_round_trips_all_forward_and_reverse_frames() {
        let frames = vec![
            TunnelFrame::Open {
                stream_id: 1,
                host: "127.0.0.1".into(),
                port: 5173,
            },
            TunnelFrame::Opened {
                stream_id: 1,
                initial_window_bytes: DEFAULT_INITIAL_STREAM_WINDOW,
            },
            TunnelFrame::Data {
                stream_id: 2,
                data: b"GET / HTTP/1.1\r\n\r\n".to_vec(),
            },
            TunnelFrame::WindowUpdate {
                stream_id: 0,
                credit_bytes: 65536,
            },
            TunnelFrame::HalfClose { stream_id: 3 },
            TunnelFrame::Close {
                stream_id: 4,
                reason: CloseReason::ConnectRefused,
                message: Some("connection refused".into()),
            },
            TunnelFrame::Ping {
                payload: vec![1, 2, 3, 4],
            },
            TunnelFrame::Pong {
                payload: vec![4, 3, 2, 1],
            },
            TunnelFrame::ReverseListen { remote_port: 0 },
            TunnelFrame::ReverseListen { remote_port: 8080 },
            TunnelFrame::ReverseListening {
                requested_port: 0,
                bound_port: 49152,
            },
            TunnelFrame::ReverseUnlisten { bound_port: 49152 },
            TunnelFrame::ReverseListenError {
                requested_port: 8080,
                reason: CloseReason::ConnectRefused,
                message: Some("address in use".into()),
            },
        ];

        for frame in frames {
            let encoded = frame.encode().expect("encode frame");
            let decoded = TunnelFrame::decode(&encoded).expect("decode frame");
            assert_eq!(decoded, frame);
        }
    }

    #[test]
    fn codec_rejects_invalid_headers_and_bounds() {
        assert!(TunnelFrame::decode(&[0u8; 15]).is_err());
        let mut bad_ver = TunnelFrame::Ping { payload: vec![] }.encode().unwrap();
        bad_ver[0] = 2;
        assert!(TunnelFrame::decode(&bad_ver).is_err());
        let mut bad_reserved = TunnelFrame::Ping { payload: vec![] }.encode().unwrap();
        bad_reserved[15] = 1;
        assert!(TunnelFrame::decode(&bad_reserved).is_err());
        assert!(
            TunnelFrame::Open {
                stream_id: 0,
                host: "127.0.0.1".into(),
                port: 80,
            }
            .encode()
            .is_err()
        );
        assert!(
            TunnelFrame::ReverseListening {
                requested_port: 0,
                bound_port: 0,
            }
            .encode()
            .is_err()
        );
    }

    /// Minimal mock Paseo network-tunnel WebSocket server supporting forward echo, reverse
    /// forwarding, and forced disconnect for auto-reconnect testing.
    async fn spawn_mock_tunnel_daemon(
        remote_http_body: &'static str,
    ) -> (String, tokio_mpsc::UnboundedSender<()>, tokio::sync::oneshot::Receiver<u16>) {
        let ws_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let ws_addr = ws_listener.local_addr().unwrap();
        let (drop_tx, mut drop_rx) = tokio_mpsc::unbounded_channel::<()>();
        let (rev_port_tx, rev_port_rx) = tokio::sync::oneshot::channel::<u16>();
        let mut rev_port_tx = Some(rev_port_tx);

        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = ws_listener.accept().await else {
                    break;
                };
                let mut ws = accept_async(stream).await.unwrap();
                let hello = ws.next().await.unwrap().unwrap().into_text().unwrap();
                let val: Value = serde_json::from_str(&hello).unwrap();
                assert_eq!(val["type"], "tunnel_hello");
                let ready = json!({
                    "type": "tunnel_ready",
                    "maxFramePayloadBytes": 65536,
                    "initialStreamWindowBytes": 524288,
                    "initialConnectionWindowBytes": 4194304,
                })
                .to_string();
                ws.send(Message::Text(ready.into())).await.unwrap();

                let mut reverse_listener: Option<(u16, TcpListener)> = None;
                let mut rev_streams: HashMap<u32, TcpStream> = HashMap::new();
                let mut next_server_sid: u32 = 0x8000_0001;

                loop {
                    tokio::select! {
                        Some(()) = drop_rx.recv() => {
                            let _ = ws.close(None).await;
                            break;
                        }
                        rev_acc = async {
                            if let Some((bound, ref l)) = reverse_listener {
                                Some((bound, l.accept().await))
                            } else {
                                std::future::pending().await
                            }
                        } => {
                            if let Some((bound, Ok((sock, _)))) = rev_acc {
                                let sid = next_server_sid;
                                next_server_sid += 1;
                                rev_streams.insert(sid, sock);
                                let open = TunnelFrame::Open {
                                    stream_id: sid,
                                    host: "127.0.0.1".into(),
                                    port: bound,
                                }.encode().unwrap();
                                ws.send(Message::Binary(open.into())).await.unwrap();
                            }
                        }
                        msg = ws.next() => {
                            let Some(Ok(Message::Binary(bin))) = msg else { break };
                            match TunnelFrame::decode(&bin).unwrap() {
                                TunnelFrame::Open { stream_id, .. } => {
                                    let opened = TunnelFrame::Opened {
                                        stream_id,
                                        initial_window_bytes: 524288,
                                    }.encode().unwrap();
                                    ws.send(Message::Binary(opened.into())).await.unwrap();
                                }
                                TunnelFrame::Opened { stream_id, .. } => {
                                    if let Some(mut sock) = rev_streams.remove(&stream_id) {
                                        let mut buf = [0u8; 256];
                                        let n = sock.read(&mut buf).await.unwrap();
                                        let data = TunnelFrame::Data {
                                            stream_id,
                                            data: buf[..n].to_vec(),
                                        }.encode().unwrap();
                                        ws.send(Message::Binary(data.into())).await.unwrap();
                                        rev_streams.insert(stream_id, sock);
                                    }
                                }
                                TunnelFrame::Data { stream_id, data } => {
                                    if let Some(mut sock) = rev_streams.remove(&stream_id) {
                                        sock.write_all(&data).await.unwrap();
                                        sock.shutdown().await.unwrap();
                                    } else {
                                        // Forward echo: reply with HTTP response
                                        let reply = format!(
                                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{}",
                                            remote_http_body.len(),
                                            remote_http_body
                                        );
                                        let d = TunnelFrame::Data {
                                            stream_id,
                                            data: reply.into_bytes(),
                                        }.encode().unwrap();
                                        let hc = TunnelFrame::HalfClose { stream_id }.encode().unwrap();
                                        ws.send(Message::Binary(d.into())).await.unwrap();
                                        ws.send(Message::Binary(hc.into())).await.unwrap();
                                    }
                                }
                                TunnelFrame::ReverseListen { remote_port } => {
                                    let l = TcpListener::bind(("127.0.0.1", remote_port)).await.unwrap();
                                    let bound = l.local_addr().unwrap().port();
                                    reverse_listener = Some((bound, l));
                                    if let Some(tx) = rev_port_tx.take() {
                                        let _ = tx.send(bound);
                                    }
                                    let ok = TunnelFrame::ReverseListening {
                                        requested_port: remote_port,
                                        bound_port: bound,
                                    }.encode().unwrap();
                                    ws.send(Message::Binary(ok.into())).await.unwrap();
                                }
                                TunnelFrame::ReverseUnlisten { .. } => {
                                    reverse_listener = None;
                                }
                                TunnelFrame::Ping { payload } => {
                                    let pong = TunnelFrame::Pong { payload }.encode().unwrap();
                                    ws.send(Message::Binary(pong.into())).await.unwrap();
                                }
                                _ => {}
                            }
                        }
                    }
                }
            }
        });

        (format!("ws://{ws_addr}/ws"), drop_tx, rev_port_rx)
    }

    #[tokio::test]
    async fn switching_to_standard_does_not_replay_reverse_listeners() {
        let (tx, commands) = tokio_mpsc::unbounded_channel();
        let (events, rx) = unbounded();
        let connection = |connected, supports_reverse| PortForwardCommand::DaemonConnectionChanged {
            connected,
            daemon_url: "ws://remote.test/ws".into(),
            server_id: Some("same-host".into()),
            supports_tunnel: true,
            supports_reverse,
        };
        tx.send(connection(true, true)).unwrap();
        tx.send(PortForwardCommand::StartReverse { local_port: 3000, remote_port: 0, label: None }).unwrap();
        tx.send(connection(false, false)).unwrap();
        tx.send(connection(true, false)).unwrap();
        tx.send(PortForwardCommand::Shutdown).unwrap();
        run_manager(commands, events, None).await;
        let log: Vec<_> = rx.try_iter().collect();
        assert_eq!(log.iter().filter(|e| **e == PortForwardEvent::RequestTicket).count(), 1);
        assert!(log.iter().any(|e| matches!(e, PortForwardEvent::Toast(toast) if toast.title.contains("Reverse"))));
    }

    #[tokio::test]
    async fn forward_port_proxies_http_and_auto_reconnects_keeping_same_local_port() {
        let (ws_url, drop_tx, _rev_rx) = spawn_mock_tunnel_daemon("hello-remote").await;
        let (cmd_tx, cmd_rx) = tokio_mpsc::unbounded_channel();
        let (event_tx, event_rx) = unbounded();
        let mgr_task = tokio::spawn(run_manager(cmd_rx, event_tx, None));

        cmd_tx
            .send(PortForwardCommand::DaemonConnectionChanged {
                connected: true,
                daemon_url: ws_url.clone(),
                server_id: Some("srv-1".into()),
                supports_tunnel: true,
                supports_reverse: true,
            })
            .unwrap();
        cmd_tx
            .send(PortForwardCommand::StartForward {
                remote_port: 3000,
                local_port: None,
                open_in_browser: true,
                label: Some("vite".into()),
            })
            .unwrap();

        // Wait for ticket request and grant it.
        let mut local_port = 0u16;
        let mut opened_url = None;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while opened_url.is_none() && tokio::time::Instant::now() < deadline {
            if let Ok(ev) = event_rx.try_recv() {
                match ev {
                    PortForwardEvent::RequestTicket => {
                        cmd_tx
                            .send(PortForwardCommand::TicketResponse(Ok("tkt-1".into())))
                            .unwrap();
                    }
                    PortForwardEvent::ReadyToOpen { url, .. } => {
                        opened_url = Some(url);
                    }
                    PortForwardEvent::Changed(list) => {
                        if let Some(f) = list.first() {
                            local_port = f.local_port;
                        }
                    }
                    _ => {}
                }
            } else {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
        assert!(local_port > 0);
        assert_eq!(opened_url.as_deref(), Some(format!("http://127.0.0.1:{local_port}").as_str()));

        // Proxy a real HTTP request through the local forwarded port.
        let mut client = TcpStream::connect(("127.0.0.1", local_port)).await.unwrap();
        client.write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n").await.unwrap();
        let mut resp = String::new();
        client.read_to_string(&mut resp).await.unwrap();
        assert!(resp.ends_with("hello-remote"), "got: {resp}");

        // Simulate network drop -> must transition to Reconnecting and auto-reconnect on the SAME local port!
        drop_tx.send(()).unwrap();
        let mut saw_reconnecting = false;
        let mut back_active = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !back_active && tokio::time::Instant::now() < deadline {
            if let Ok(ev) = event_rx.try_recv() {
                match ev {
                    PortForwardEvent::RequestTicket => {
                        cmd_tx
                            .send(PortForwardCommand::TicketResponse(Ok("tkt-2".into())))
                            .unwrap();
                    }
                    PortForwardEvent::Changed(list) => {
                        if let Some(f) = list.first() {
                            assert_eq!(f.local_port, local_port, "local port must remain stable across reconnect");
                            if matches!(f.status, PortForwardStatus::Reconnecting { .. }) {
                                saw_reconnecting = true;
                            }
                            if saw_reconnecting && matches!(f.status, PortForwardStatus::Active) {
                                back_active = true;
                            }
                        }
                    }
                    _ => {}
                }
            } else {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
        assert!(saw_reconnecting, "should report Reconnecting state on drop");
        assert!(back_active, "should auto-reconnect and return to Active");

        // Verify the SAME local port works again after reconnect!
        let mut client2 = TcpStream::connect(("127.0.0.1", local_port)).await.unwrap();
        client2.write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n").await.unwrap();
        let mut resp2 = String::new();
        client2.read_to_string(&mut resp2).await.unwrap();
        assert!(resp2.ends_with("hello-remote"), "after reconnect got: {resp2}");

        cmd_tx.send(PortForwardCommand::Shutdown).unwrap();
        mgr_task.await.unwrap();
    }

    #[tokio::test]
    async fn reverse_port_forward_exposes_local_service_to_remote() {
        // Start a real local TCP echo service.
        let local_svc = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let local_port = local_svc.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut sock, _) = local_svc.accept().await.unwrap();
            let mut buf = [0u8; 64];
            let n = sock.read(&mut buf).await.unwrap();
            sock.write_all(format!("local-echo:{}", String::from_utf8_lossy(&buf[..n])).as_bytes())
                .await
                .unwrap();
            sock.shutdown().await.unwrap();
        });

        let (ws_url, _drop_tx, rev_port_rx) = spawn_mock_tunnel_daemon("").await;
        let (cmd_tx, cmd_rx) = tokio_mpsc::unbounded_channel();
        let (event_tx, event_rx) = unbounded();
        let mgr_task = tokio::spawn(run_manager(cmd_rx, event_tx, None));

        cmd_tx
            .send(PortForwardCommand::DaemonConnectionChanged {
                connected: true,
                daemon_url: ws_url,
                server_id: Some("srv-rev".into()),
                supports_tunnel: true,
                supports_reverse: true,
            })
            .unwrap();
        cmd_tx
            .send(PortForwardCommand::StartReverse {
                local_port,
                remote_port: 0,
                label: Some("local-api".into()),
            })
            .unwrap();

        let mut active_remote_port = 0u16;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while active_remote_port == 0 && tokio::time::Instant::now() < deadline {
            if let Ok(ev) = event_rx.try_recv() {
                match ev {
                    PortForwardEvent::RequestTicket => {
                        cmd_tx
                            .send(PortForwardCommand::TicketResponse(Ok("tkt-rev".into())))
                            .unwrap();
                    }
                    PortForwardEvent::Changed(list) => {
                        if let Some(f) = list.first()
                            && matches!(f.status, PortForwardStatus::Active)
                            && f.remote_port > 0
                        {
                            active_remote_port = f.remote_port;
                        }
                    }
                    _ => {}
                }
            } else {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
        let bound_remote = rev_port_rx.await.unwrap();
        assert_eq!(active_remote_port, bound_remote);

        // Remote client connects to the daemon's reverse-forwarded loopback port.
        let mut remote_peer = TcpStream::connect(("127.0.0.1", bound_remote)).await.unwrap();
        remote_peer.write_all(b"hi-local").await.unwrap();
        let mut reply = String::new();
        remote_peer.read_to_string(&mut reply).await.unwrap();
        assert_eq!(reply, "local-echo:hi-local");

        cmd_tx.send(PortForwardCommand::Shutdown).unwrap();
        mgr_task.await.unwrap();
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn tunnel_deadline_relaxes_when_idle_coalesces_to_grid_and_suppresses_pings_on_traffic() {
        let t0 = tokio::time::Instant::now();

        // Active stream: raw ping at +15 s, aligned onto 15 s grid from wall offset 3_000 ms -> +27 s?
        // No: raw target wall = 3_000 + 15_000 = 18_000 ms -> next 15 s boundary is 30_000 ms (+27 s),
        // which stays below liveness - 5 s (35 s).
        let (active_at, kind) = next_tunnel_deadline(t0, None, true, t0, 3_000);
        assert_eq!(kind, TunnelDeadlineKind::Ping);
        assert_eq!(active_at.duration_since(t0), Duration::from_secs(27));

        // Already aligned on a 15 s wall boundary: active stream fires at exact 15 s,
        // idle tunnel (0 streams) relaxes to 30 s (-50% wakeups).
        let (active_aligned, kind_active) = next_tunnel_deadline(t0, None, true, t0, 15_000);
        let (idle_aligned, kind_idle) = next_tunnel_deadline(t0, None, false, t0, 15_000);
        assert_eq!(kind_active, TunnelDeadlineKind::Ping);
        assert_eq!(kind_idle, TunnelDeadlineKind::Ping);
        assert_eq!(active_aligned.duration_since(t0), Duration::from_secs(15));
        assert_eq!(idle_aligned.duration_since(t0), Duration::from_secs(30));

        // Idle tunnel never pushes ping past liveness_timeout - 5 s (35 s) even with wall offset.
        let (idle_clamped, kind_clamped) = next_tunnel_deadline(t0, None, false, t0, 2_000);
        assert_eq!(kind_clamped, TunnelDeadlineKind::Ping);
        assert_eq!(idle_clamped.duration_since(t0), Duration::from_secs(35));

        // Once a ping is sent without an inbound reply, next wakeup is exact LIVENESS_TIMEOUT (40 s).
        let (timeout_at, kind_timeout) =
            next_tunnel_deadline(t0, Some(idle_aligned), false, idle_aligned, 45_000);
        assert_eq!(kind_timeout, TunnelDeadlineKind::LivenessTimeout);
        assert_eq!(timeout_at.duration_since(t0), LIVENESS_TIMEOUT);

        // Simulate 60 s of steady inbound traffic every 10 s: deadline always stays in the future -> 0 pings!
        let mut last_inbound = t0;
        let mut pings_triggered = 0u32;
        for step in 1..=6 {
            let now = t0 + Duration::from_secs(step * 10);
            let (next_at, _) = next_tunnel_deadline(last_inbound, None, true, now, step * 10_000);
            if next_at <= now {
                pings_triggered += 1;
            }
            last_inbound = now;
        }
        assert_eq!(pings_triggered, 0, "active inbound traffic must suppress keepalive pings");
    }
}
