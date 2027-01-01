//! Safe hexu-ui deep-link parser, router model, and single-instance IPC handoff.
//!
//! All incoming URLs are scheme-checked, length-capped, and sanitized before routing.
//! Deep links never execute shell commands or open arbitrary external schemes.

use crate::client::check_address;
use crate::plugin_link::{DEFAULT_REGISTRY, is_plugin_id, registry_url};
use percent_encoding::percent_decode_str;
use std::fmt;
#[cfg(any(unix, windows, test))]
use std::io;
#[cfg(any(unix, windows))]
use std::time::Duration;
use url::Url;

const SCHEMES: [&str; 2] = ["hexu", "paseo"];
const MAX_URL_BYTES: usize = 4096;
const MAX_ID_CHARS: usize = 256;
#[cfg(any(unix, windows))]
const IPC_TIMEOUT: Duration = Duration::from_secs(2);
#[cfg(any(unix, windows))]
const IPC_ACK: &str = "ok\n";

/// A validated, sanitized hexu-ui navigation or pairing request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeepLink {
    /// Brings the existing hexu-ui window to the front without changing views.
    Focus,
    /// Opens Connection settings pre-filled with a validated pairing link or WebSocket URL.
    Pair { link: String },
    /// Switches to a previously saved host matching `host` (by id, serverId, label, or URL).
    Host { host: String },
    /// Navigates to an agent (optionally switching to a saved host first).
    Agent {
        host: Option<String>,
        agent_id: String,
    },
    /// Navigates to a workspace (optionally switching to a saved host first).
    Workspace {
        host: Option<String>,
        workspace_id: String,
    },
    /// Opens the chat for a Manager desktop notification.
    ManagerNotice { agent_id: String },
    /// Opens a Bug reports case by ID.
    BugReport { case_id: String },
    /// Focuses an open terminal tab or split pane by ID.
    Terminal { terminal_id: String },
    /// Opens Settings, optionally jumping to a named section.
    Settings { section: Option<String> },
    /// Asks the reader whether to install a registry plugin. Never installs by itself.
    PluginInstall { id: String, registry: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeepLinkError {
    Empty,
    TooLong,
    UnsafeCharacters,
    InvalidScheme,
    InvalidUrl,
    InvalidPairingLink(&'static str),
    MissingTarget,
    InvalidIdentifier,
    UnsupportedRoute(String),
    InvalidPluginId,
    InvalidRegistry,
}

impl fmt::Display for DeepLinkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("empty deep link"),
            Self::TooLong => f.write_str("deep link exceeds maximum length"),
            Self::UnsafeCharacters => f.write_str("deep link contains control characters"),
            Self::InvalidScheme => f.write_str("unsupported URL scheme (expected hexu:// or paseo://)"),
            Self::InvalidUrl => f.write_str("malformed deep-link URL"),
            Self::InvalidPairingLink(msg) => write!(f, "invalid pairing link: {msg}"),
            Self::MissingTarget => f.write_str("deep link is missing a target identifier"),
            Self::InvalidIdentifier => f.write_str("deep link contains an unsafe identifier"),
            Self::UnsupportedRoute(route) => write!(f, "unsupported deep-link route: {route}"),
            Self::InvalidPluginId => f.write_str("plugin link needs a lowercase owner/slug ID"),
            Self::InvalidRegistry => f.write_str("plugin link registry must be a public HTTPS URL without credentials"),
        }
    }
}

impl std::error::Error for DeepLinkError {}

/// Checks for a supported URL prefix in positional CLI arguments.
pub fn looks_like_deep_link(arg: &str) -> bool {
    arg.trim()
        .split_once("://")
        .is_some_and(|(scheme, _)| is_supported_scheme(scheme))
}

fn is_supported_scheme(scheme: &str) -> bool {
    SCHEMES.iter().any(|supported| scheme.eq_ignore_ascii_case(supported))
}

fn has_control_chars(s: &str) -> bool {
    s.bytes().any(|b| b < 0x20 || b == 0x7f)
}

fn validate_identifier(raw: &str) -> Result<String, DeepLinkError> {
    let decoded = percent_decode_str(raw)
        .decode_utf8()
        .map_err(|_| DeepLinkError::InvalidIdentifier)?;
    let trimmed = decoded.trim();
    if trimmed.is_empty()
        || trimmed.chars().count() > MAX_ID_CHARS
        || has_control_chars(trimmed)
        || trimmed == "."
        || trimmed == ".."
        || trimmed.contains("../")
        || trimmed.contains("..\\")
        || trimmed.contains("/..")
        || trimmed.contains("\\..")
    {
        return Err(DeepLinkError::InvalidIdentifier);
    }
    Ok(trimmed.to_owned())
}

fn validate_section_name(raw: &str) -> Result<String, DeepLinkError> {
    let id = validate_identifier(raw)?;
    if id.len() > 64
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(DeepLinkError::InvalidIdentifier);
    }
    Ok(id.to_ascii_lowercase())
}

/// `hexu://plugin/install/<owner>/<slug>` or `hexu://plugins/<owner>/<slug>`. Reads the path as
/// typed, so URL normalization cannot turn an unsafe ID into a valid one.
fn parse_plugin_link(trimmed: &str, url: &Url, route: &str) -> Result<DeepLink, DeepLinkError> {
    let after_scheme = trimmed.get(url.scheme().len() + 3..).ok_or(DeepLinkError::InvalidUrl)?;
    let before_query = after_scheme.split(['?', '#']).next().unwrap_or("");
    let (authority, path) = before_query.split_once('/').unwrap_or((before_query, ""));
    if !authority.eq_ignore_ascii_case(route) || url.fragment().is_some() {
        return Err(DeepLinkError::InvalidUrl);
    }
    let path = path.strip_suffix('/').unwrap_or(path);
    let id = match path.split('/').collect::<Vec<_>>()[..] {
        ["install", owner, slug] => format!("{owner}/{slug}"),
        [owner, slug] if route == "plugins" => format!("{owner}/{slug}"),
        _ => return Err(DeepLinkError::InvalidPluginId),
    };
    if !is_plugin_id(&id) {
        return Err(DeepLinkError::InvalidPluginId);
    }
    let mut registry = None;
    for (key, value) in url.query_pairs() {
        if key != "registry" || registry.is_some() {
            return Err(DeepLinkError::InvalidUrl);
        }
        registry = Some(registry_url(&value).ok_or(DeepLinkError::InvalidRegistry)?);
    }
    let registry = registry.unwrap_or_else(|| DEFAULT_REGISTRY.to_owned());
    Ok(DeepLink::PluginInstall { id, registry })
}

/// Parses and validates a hexu-ui URL into a safe [`DeepLink`].
pub fn parse(raw: &str) -> Result<DeepLink, DeepLinkError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(DeepLinkError::Empty);
    }
    if trimmed.len() > MAX_URL_BYTES {
        return Err(DeepLinkError::TooLong);
    }
    if has_control_chars(trimmed) {
        return Err(DeepLinkError::UnsafeCharacters);
    }

    let url = Url::parse(trimmed).map_err(|_| DeepLinkError::InvalidUrl)?;
    if !is_supported_scheme(url.scheme()) {
        return Err(DeepLinkError::InvalidScheme);
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(DeepLinkError::InvalidUrl);
    }
    // Reject dot segments before RFC 3986 normalization collapses them.
    if let Some(after_scheme) = trimmed.get(url.scheme().len() + 3..) {
        let before_qf = after_scheme.split(['?', '#']).next().unwrap_or("");
        if let Some((_, raw_path)) = before_qf.split_once('/') {
            if raw_path.split('/').any(|seg| seg == "." || seg == "..") {
                return Err(DeepLinkError::InvalidIdentifier);
            }
        }
    }

    let route = url.host_str().unwrap_or("").to_ascii_lowercase();
    if matches!(route.as_str(), "plugin" | "plugins") {
        return parse_plugin_link(trimmed, &url, &route);
    }
    let raw_segments: Vec<&str> = url
        .path_segments()
        .map(|segs| segs.filter(|s| !s.is_empty()).collect())
        .unwrap_or_default();

    let mut q_host: Option<String> = None;
    let mut q_url: Option<String> = None;
    let mut q_agent: Option<String> = None;
    let mut q_workspace: Option<String> = None;
    let mut q_id: Option<String> = None;
    let mut q_section: Option<String> = None;
    let mut q_terminal: Option<String> = None;
    let mut q_case: Option<String> = None;

    for (k, v) in url.query_pairs() {
        if has_control_chars(&k) || has_control_chars(&v) {
            return Err(DeepLinkError::UnsafeCharacters);
        }
        match k.as_ref() {
            "host" | "server" | "serverId" => {
                if !v.trim().is_empty() {
                    q_host = Some(validate_identifier(&v)?);
                }
            }
            "url" | "link" => {
                if !v.trim().is_empty() {
                    q_url = Some(v.trim().to_owned());
                }
            }
            "agent" | "agentId" => {
                if !v.trim().is_empty() {
                    q_agent = Some(validate_identifier(&v)?);
                }
            }
            "workspace" | "workspaceId" => {
                if !v.trim().is_empty() {
                    q_workspace = Some(validate_identifier(&v)?);
                }
            }
            "id" => {
                if !v.trim().is_empty() {
                    q_id = Some(validate_identifier(&v)?);
                }
            }
            "section" => {
                if !v.trim().is_empty() {
                    q_section = Some(validate_section_name(&v)?);
                }
            }
            "terminal" | "terminalId" => {
                if !v.trim().is_empty() {
                    q_terminal = Some(validate_identifier(&v)?);
                }
            }
            "case" | "caseId" => {
                if !v.trim().is_empty() {
                    q_case = Some(validate_identifier(&v)?);
                }
            }
            _ => {}
        }
    }

    // Pairing / relay connect fragments: `paseo://pair#offer=...` or `paseo://pair#connect=...`.
    if let Some(fragment) = url.fragment()
        && (fragment.starts_with("offer=") || fragment.starts_with("connect="))
    {
        if !matches!(route.as_str(), "" | "pair" | "connect") || !raw_segments.is_empty() {
            return Err(DeepLinkError::UnsupportedRoute(route));
        }
        check_address(trimmed).map_err(DeepLinkError::InvalidPairingLink)?;
        return Ok(DeepLink::Pair {
            link: trimmed.to_owned(),
        });
    }

    match route.as_str() {
        "" | "focus" | "window" => {
            if !raw_segments.is_empty() {
                return Err(DeepLinkError::UnsupportedRoute(raw_segments.join("/")));
            }
            Ok(DeepLink::Focus)
        }
        "pair" | "connect" => {
            if let Some(target) = q_url {
                check_address(&target).map_err(DeepLinkError::InvalidPairingLink)?;
                Ok(DeepLink::Pair { link: target })
            } else if raw_segments.is_empty() {
                Ok(DeepLink::Settings {
                    section: Some("connection".to_owned()),
                })
            } else {
                Err(DeepLinkError::InvalidPairingLink(
                    "Use #offer=, #connect=, or ?url= with a valid WebSocket or relay link",
                ))
            }
        }
        "host" | "hosts" => {
            let host = match raw_segments.as_slice() {
                [seg] => validate_identifier(seg)?,
                [] => q_host.or(q_id).ok_or(DeepLinkError::MissingTarget)?,
                _ => return Err(DeepLinkError::InvalidUrl),
            };
            Ok(DeepLink::Host { host })
        }
        "agent" | "agents" => {
            let agent_id = match raw_segments.as_slice() {
                [seg] => validate_identifier(seg)?,
                [] => q_agent.or(q_id).ok_or(DeepLinkError::MissingTarget)?,
                _ => return Err(DeepLinkError::InvalidUrl),
            };
            Ok(DeepLink::Agent {
                host: q_host,
                agent_id,
            })
        }
        "workspace" | "workspaces" => match raw_segments.as_slice() {
            [ws_seg, kind, agent_seg]
                if kind.eq_ignore_ascii_case("agent") || kind.eq_ignore_ascii_case("agents") =>
            {
                let _ws = validate_identifier(ws_seg)?;
                let agent_id = validate_identifier(agent_seg)?;
                Ok(DeepLink::Agent {
                    host: q_host,
                    agent_id,
                })
            }
            [ws_seg] => {
                let workspace_id = validate_identifier(ws_seg)?;
                Ok(DeepLink::Workspace {
                    host: q_host,
                    workspace_id,
                })
            }
            [] => {
                let workspace_id = q_workspace.or(q_id).ok_or(DeepLinkError::MissingTarget)?;
                Ok(DeepLink::Workspace {
                    host: q_host,
                    workspace_id,
                })
            }
            _ => Err(DeepLinkError::InvalidUrl),
        },
        "open" => {
            if let Some(agent_id) = q_agent {
                Ok(DeepLink::Agent {
                    host: q_host,
                    agent_id,
                })
            } else if let Some(workspace_id) = q_workspace {
                Ok(DeepLink::Workspace {
                    host: q_host,
                    workspace_id,
                })
            } else if let Some(host) = q_host {
                Ok(DeepLink::Host { host })
            } else {
                Err(DeepLinkError::MissingTarget)
            }
        }
        "manager-notice" => match raw_segments.as_slice() {
            [seg] => Ok(DeepLink::ManagerNotice { agent_id: validate_identifier(seg)? }),
            _ => Err(DeepLinkError::MissingTarget),
        },
        "bug-report" | "bug_report" | "bug-reports" => {
            let case_id = match raw_segments.as_slice() {
                [seg] => validate_identifier(seg)?,
                [] => q_case.or(q_id).ok_or(DeepLinkError::MissingTarget)?,
                _ => return Err(DeepLinkError::InvalidUrl),
            };
            Ok(DeepLink::BugReport { case_id })
        }
        "terminal" | "terminals" => {
            let terminal_id = match raw_segments.as_slice() {
                [seg] => validate_identifier(seg)?,
                [] => q_terminal.or(q_id).ok_or(DeepLinkError::MissingTarget)?,
                _ => return Err(DeepLinkError::InvalidUrl),
            };
            Ok(DeepLink::Terminal { terminal_id })
        }
        "settings" => {
            let section = match raw_segments.as_slice() {
                [seg] => Some(validate_section_name(seg)?),
                [] => q_section,
                _ => return Err(DeepLinkError::InvalidUrl),
            };
            Ok(DeepLink::Settings { section })
        }
        other => Err(DeepLinkError::UnsupportedRoute(other.to_owned())),
    }
}

// ---------------------------------------------------------------------------
// macOS Apple Event (`kAEGetURL`) runtime bridge
// ---------------------------------------------------------------------------

#[cfg(target_os = "macos")]
mod macos_events {
    use super::{DeepLink, parse};
    use std::collections::VecDeque;
    use std::sync::{Mutex, OnceLock, PoisonError};

    const MAX_QUEUED: usize = 32;

    #[derive(Default)]
    struct Queue {
        ctx: Option<egui::Context>,
        pending: VecDeque<DeepLink>,
    }

    static INCOMING: OnceLock<Mutex<Queue>> = OnceLock::new();

    fn queue() -> &'static Mutex<Queue> {
        INCOMING.get_or_init(Mutex::default)
    }

    pub fn queue_macos_url(raw: &str) {
        match parse(raw) {
            Ok(link) => {
                let mut guard = queue().lock().unwrap_or_else(PoisonError::into_inner);
                if guard.pending.len() >= MAX_QUEUED {
                    guard.pending.pop_front();
                }
                guard.pending.push_back(link);
                if let Some(ctx) = &guard.ctx {
                    ctx.request_repaint();
                }
            }
            Err(err) => {
                log::warn!("ignored incoming macOS deep link: {err}");
            }
        }
    }

    pub fn drain(ctx: &egui::Context) -> Vec<DeepLink> {
        let mut guard = queue().lock().unwrap_or_else(PoisonError::into_inner);
        guard.ctx.get_or_insert_with(|| ctx.clone());
        guard.pending.drain(..).collect()
    }
}

#[cfg(target_os = "macos")]
pub(crate) use macos_events::queue_macos_url;

/// Drains platform-native incoming deep links (such as macOS Apple Events).
pub fn drain_platform_incoming(ctx: &egui::Context) -> Vec<DeepLink> {
    #[cfg(target_os = "macos")]
    {
        macos_events::drain(ctx)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = ctx;
        Vec::new()
    }
}

// ---------------------------------------------------------------------------
// Authenticated loopback-TCP wire format (used on Windows and unit-tested on all platforms)
// ---------------------------------------------------------------------------

#[derive(serde::Serialize, serde::Deserialize)]
#[cfg_attr(all(not(test), not(windows)), expect(dead_code, reason = "used by Windows single-instance IPC and tests"))]
struct LoopbackEndpoint {
    port: u16,
    token: String,
    pid: u32,
}

#[cfg(not(target_arch = "wasm32"))]
#[cfg_attr(all(not(test), not(windows)), expect(dead_code, reason = "used by Windows single-instance IPC and tests"))]
fn generate_ipc_token() -> io::Result<String> {
    use ring::rand::{SecureRandom, SystemRandom};
    let mut bytes = [0u8; 32];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| io::Error::other("could not generate deep-link IPC token"))?;
    let mut hex = String::with_capacity(64);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    Ok(hex)
}

#[cfg(target_arch = "wasm32")]
#[allow(dead_code)]
fn generate_ipc_token() -> std::io::Result<String> {
    Err(std::io::Error::other("deep-link IPC unsupported in browser"))
}

#[cfg_attr(all(not(test), not(windows)), expect(dead_code, reason = "used by Windows single-instance IPC and tests"))]
fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

#[cfg_attr(all(not(test), not(windows)), expect(dead_code, reason = "used by Windows single-instance IPC and tests"))]
fn verify_and_parse_token_line(expected_token: &str, line: &str) -> Result<DeepLink, DeepLinkError> {
    let trimmed = line.trim_end_matches(['\r', '\n']);
    let Some((provided_token, raw_url)) = trimmed.split_once(' ') else {
        return Err(DeepLinkError::InvalidUrl);
    };
    if !ct_eq(expected_token.as_bytes(), provided_token.as_bytes()) {
        return Err(DeepLinkError::InvalidScheme);
    }
    parse(raw_url)
}

// ---------------------------------------------------------------------------
// Single-instance IPC server & client (Unix sockets on Linux/macOS, loopback+token on Windows)
// ---------------------------------------------------------------------------

#[cfg(unix)]
mod ipc {
    use super::{DeepLink, IPC_ACK, IPC_TIMEOUT, MAX_URL_BYTES, parse};
    use std::fs;
    use std::io::{self, BufRead, BufReader, Read, Write};
    use std::os::unix::{
        fs::{DirBuilderExt, MetadataExt},
        net::{UnixListener, UnixStream},
    };
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    fn socket_dir() -> io::Result<PathBuf> {
        let uid = unsafe { libc::geteuid() };
        let path = PathBuf::from(format!("/tmp/hexu-ui-deeplink-{uid}"));
        match fs::DirBuilder::new().mode(0o700).create(&path) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(err),
        }
        let meta = fs::symlink_metadata(&path)?;
        if !meta.is_dir() || meta.uid() != uid || meta.mode() & 0o077 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Unsafe deep-link socket directory",
            ));
        }
        Ok(path)
    }

    pub fn default_socket_path() -> io::Result<PathBuf> {
        Ok(socket_dir()?.join("instance.sock"))
    }

    pub struct Server {
        socket: PathBuf,
        rx: crossbeam_channel::Receiver<DeepLink>,
        stop: Arc<AtomicBool>,
    }

    impl Server {
        pub fn start(ctx: egui::Context) -> io::Result<Self> {
            if cfg!(test) {
                return Err(io::Error::other("global deep-link socket disabled in tests"));
            }
            Self::start_at(default_socket_path()?, ctx)
        }

        pub fn start_at(socket: PathBuf, ctx: egui::Context) -> io::Result<Self> {
            if socket.exists() && UnixStream::connect(&socket).is_err() {
                let _ = fs::remove_file(&socket);
            }
            let listener = UnixListener::bind(&socket)?;
            let (tx, rx) = crossbeam_channel::bounded(16);
            let stop = Arc::new(AtomicBool::new(false));
            let stop_bg = Arc::clone(&stop);
            std::thread::Builder::new()
                .name("hexu-ui-deeplink".into())
                .spawn(move || {
                    for stream in listener.incoming() {
                        let Ok(stream) = stream else { break };
                        if stop_bg.load(Ordering::Acquire) {
                            break;
                        }
                        if let Err(err) = serve(stream, &tx, &ctx) {
                            log::debug!("deep-link IPC request failed: {err}");
                        }
                    }
                })?;
            Ok(Self { socket, rx, stop })
        }

        pub fn poll(&self) -> Vec<DeepLink> {
            let mut out = Vec::new();
            while let Ok(link) = self.rx.try_recv() {
                out.push(link);
            }
            out
        }
    }

    impl Drop for Server {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Release);
            let _ = UnixStream::connect(&self.socket);
            let _ = fs::remove_file(&self.socket);
        }
    }

    fn serve(
        mut stream: UnixStream,
        tx: &crossbeam_channel::Sender<DeepLink>,
        ctx: &egui::Context,
    ) -> io::Result<()> {
        stream.set_read_timeout(Some(IPC_TIMEOUT))?;
        stream.set_write_timeout(Some(IPC_TIMEOUT))?;
        let mut line = Vec::new();
        BufReader::new(&stream)
            .take((MAX_URL_BYTES + 2) as u64)
            .read_until(b'\n', &mut line)?;
        if line.is_empty() || line.len() > MAX_URL_BYTES + 1 {
            let _ = stream.write_all(b"err\n");
            return Ok(());
        }
        let Ok(raw) = std::str::from_utf8(&line) else {
            let _ = stream.write_all(b"err\n");
            return Ok(());
        };
        match parse(raw) {
            Ok(link) => {
                if tx.try_send(link).is_ok() {
                    ctx.request_repaint();
                    stream.write_all(IPC_ACK.as_bytes())?;
                } else {
                    stream.write_all(b"err\n")?;
                }
            }
            Err(_) => {
                stream.write_all(b"err\n")?;
            }
        }
        Ok(())
    }

    pub fn forward_to(socket: &Path, raw_url: &str) -> bool {
        let trimmed = raw_url.trim();
        if parse(trimmed).is_err() {
            return false;
        }
        let Ok(mut stream) = UnixStream::connect(socket) else {
            return false;
        };
        let _ = stream.set_read_timeout(Some(IPC_TIMEOUT));
        let _ = stream.set_write_timeout(Some(IPC_TIMEOUT));
        if stream.write_all(format!("{trimmed}\n").as_bytes()).is_err() {
            return false;
        }
        let mut reply = String::new();
        BufReader::new(stream).read_line(&mut reply).is_ok() && reply == IPC_ACK
    }

    pub fn try_forward_to_running(raw_url: &str) -> bool {
        if cfg!(test) {
            return false;
        }
        let Ok(socket) = default_socket_path() else {
            return false;
        };
        forward_to(&socket, raw_url)
    }
}

#[cfg(windows)]
mod ipc {
    use super::{
        DeepLink, IPC_ACK, IPC_TIMEOUT, LoopbackEndpoint, MAX_URL_BYTES, generate_ipc_token, parse,
        verify_and_parse_token_line,
    };
    use std::io::{self, BufRead, BufReader, Read, Write};
    use std::net::{Ipv4Addr, SocketAddrV4, TcpListener, TcpStream};
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    fn endpoint_path() -> io::Result<PathBuf> {
        let dir = crate::session::state_dir()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no state dir"))?;
        Ok(dir.join("deeplink.json"))
    }

    pub struct Server {
        endpoint_file: PathBuf,
        token: String,
        port: u16,
        rx: crossbeam_channel::Receiver<DeepLink>,
        stop: Arc<AtomicBool>,
    }

    impl Server {
        pub fn start(ctx: egui::Context) -> io::Result<Self> {
            if cfg!(test) {
                return Err(io::Error::other("global deep-link server disabled in tests"));
            }
            Self::start_at(endpoint_path()?, ctx)
        }

        pub fn start_at(endpoint_file: PathBuf, ctx: egui::Context) -> io::Result<Self> {
            let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))?;
            let port = listener.local_addr()?.port();
            let token = generate_ipc_token()?;
            let endpoint = LoopbackEndpoint {
                port,
                token: token.clone(),
                pid: std::process::id(),
            };
            let json = serde_json::to_vec(&endpoint).map_err(io::Error::other)?;
            let dir = endpoint_file
                .parent()
                .ok_or_else(|| io::Error::other("deep-link endpoint has no parent directory"))?;
            let name = endpoint_file
                .file_name()
                .and_then(|n| n.to_str())
                .ok_or_else(|| io::Error::other("deep-link endpoint has invalid file name"))?;
            crate::session::write_private(dir, name, &json)?;

            let (tx, rx) = crossbeam_channel::bounded(16);
            let stop = Arc::new(AtomicBool::new(false));
            let stop_bg = Arc::clone(&stop);
            let token_bg = token.clone();
            std::thread::Builder::new()
                .name("hexu-ui-deeplink".into())
                .spawn(move || {
                    for stream in listener.incoming() {
                        let Ok(stream) = stream else { break };
                        if stop_bg.load(Ordering::Acquire) {
                            break;
                        }
                        if let Err(err) = serve(stream, &token_bg, &tx, &ctx) {
                            log::debug!("deep-link IPC request failed: {err}");
                        }
                    }
                })?;
            Ok(Self {
                endpoint_file,
                token,
                port,
                rx,
                stop,
            })
        }

        pub fn poll(&self) -> Vec<DeepLink> {
            let mut out = Vec::new();
            while let Ok(link) = self.rx.try_recv() {
                out.push(link);
            }
            out
        }
    }

    impl Drop for Server {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Release);
            let _ = TcpStream::connect(SocketAddrV4::new(Ipv4Addr::LOCALHOST, self.port));
            if let Ok(bytes) = std::fs::read(&self.endpoint_file)
                && let Ok(ep) = serde_json::from_slice::<LoopbackEndpoint>(&bytes)
                && ep.token == self.token
            {
                let _ = std::fs::remove_file(&self.endpoint_file);
            }
        }
    }

    fn serve(
        mut stream: TcpStream,
        expected_token: &str,
        tx: &crossbeam_channel::Sender<DeepLink>,
        ctx: &egui::Context,
    ) -> io::Result<()> {
        stream.set_read_timeout(Some(IPC_TIMEOUT))?;
        stream.set_write_timeout(Some(IPC_TIMEOUT))?;
        let mut line = Vec::new();
        let max_line = (expected_token.len() + 1 + MAX_URL_BYTES + 2) as u64;
        BufReader::new(&stream).take(max_line).read_until(b'\n', &mut line)?;
        let Ok(text) = std::str::from_utf8(&line) else {
            let _ = stream.write_all(b"err\n");
            return Ok(());
        };
        match verify_and_parse_token_line(expected_token, text) {
            Ok(link) => {
                if tx.try_send(link).is_ok() {
                    ctx.request_repaint();
                    stream.write_all(IPC_ACK.as_bytes())?;
                } else {
                    stream.write_all(b"err\n")?;
                }
            }
            Err(_) => {
                stream.write_all(b"err\n")?;
            }
        }
        Ok(())
    }

    pub fn forward_to(endpoint_file: &Path, raw_url: &str) -> bool {
        let trimmed = raw_url.trim();
        if parse(trimmed).is_err() {
            return false;
        }
        let Ok(bytes) = std::fs::read(endpoint_file) else {
            return false;
        };
        let Ok(ep) = serde_json::from_slice::<LoopbackEndpoint>(&bytes) else {
            return false;
        };
        let addr = SocketAddrV4::new(Ipv4Addr::LOCALHOST, ep.port);
        let Ok(mut stream) = TcpStream::connect_timeout(&addr.into(), Duration::from_millis(500))
        else {
            return false;
        };
        let _ = stream.set_read_timeout(Some(IPC_TIMEOUT));
        let _ = stream.set_write_timeout(Some(IPC_TIMEOUT));
        let payload = format!("{} {trimmed}\n", ep.token);
        if stream.write_all(payload.as_bytes()).is_err() {
            return false;
        }
        let mut reply = String::new();
        BufReader::new(stream).read_line(&mut reply).is_ok() && reply == IPC_ACK
    }

    pub fn try_forward_to_running(raw_url: &str) -> bool {
        if cfg!(test) {
            return false;
        }
        let Ok(file) = endpoint_path() else {
            return false;
        };
        forward_to(&file, raw_url)
    }
}

#[cfg(not(any(unix, windows)))]
mod ipc {
    use super::DeepLink;
    use std::io;

    pub struct Server;

    impl Server {
        pub fn start(_ctx: egui::Context) -> io::Result<Self> {
            Err(io::Error::other("deep-link IPC unsupported on this platform"))
        }

        pub fn poll(&self) -> Vec<DeepLink> {
            Vec::new()
        }
    }

    pub fn try_forward_to_running(_raw_url: &str) -> bool {
        false
    }
}

pub use ipc::{Server, try_forward_to_running};

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{
        Engine,
        engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
    };
    use serde_json::json;

    const SCHEME_CASES: [&str; 6] = ["hexu", "HEXU", "Hexu", "paseo", "PASEO", "Paseo"];

    #[test]
    fn plugin_links_name_one_plugin_and_a_safe_registry() {
        let install = |id: &str, registry: &str| {
            Ok(DeepLink::PluginInstall { id: id.into(), registry: registry.into() })
        };
        for link in [
            "hexu://plugin/install/maci0/paseo-alias",
            "hexu://plugins/maci0/paseo-alias",
            "hexu://plugin/install/maci0/paseo-alias/",
            "paseo://plugin/install/maci0/paseo-alias",
        ] {
            assert_eq!(parse(link), install("maci0/paseo-alias", DEFAULT_REGISTRY), "{link}");
        }
        assert_eq!(
            parse("hexu://plugin/install/a/b?registry=https%3A%2F%2Fplugins.example.com%2Fhub%2F"),
            install("a/b", "https://plugins.example.com/hub"),
        );
        for id in [
            "a", "a/b/c", "A/b", "a/b_c", "a/-b", "a/b-", "a--b/c", "a//b", "a/b%2F..", "a/%2e%2e",
            "a/..", "x/%2e%2e/a/b", "a\\b/c", "a/b.git", "a/b@main", "a/b%20c",
        ] {
            assert!(parse(&format!("hexu://plugin/install/{id}")).is_err(), "{id}");
        }
        for link in [
            "hexu://plugin/a/b",
            "hexu://plugin/remove/a/b",
            "hexu://user:secret@plugin/install/a/b",
            "hexu://plugin:1/install/a/b",
            "hexu://plugin/install/a/b#offer=x",
            "hexu://plugin/install/a/b?auto=1",
            "hexu://plugin/install/a/b?registry=http://plugins.example.com",
            "hexu://plugin/install/a/b?registry=https://user:secret@plugins.example.com",
            "hexu://plugin/install/a/b?registry=https://127.0.0.1/hub",
            "hexu://plugin/install/a/b?registry=https://localhost",
            "hexu://plugin/install/a/b?registry=https://nas.local",
            "hexu://plugin/install/a/b?registry=file:///etc",
            "hexu://plugin/install/a/b?registry=https://a.example.com&registry=https://b.example.com",
        ] {
            assert!(parse(link).is_err(), "{link}");
        }
    }

    #[test]
    fn deep_link_schemes_share_routes_and_validation() {
        for scheme in SCHEME_CASES {
            for route in [
                "", "focus", "agent/ag-1", "workspace/ws-2", "host/local", "terminal/t-3",
                "bug-report/b-4", "settings/voice", "open?agent=ag-1", "pair",
                "connect?url=wss%3A%2F%2Fdaemon.example%2Fws",
                "pair#offer=not-valid-base64", "connect?url=javascript%3Aalert(1)",
                "connect?url=file%3A%2F%2F%2Fetc%2Fpasswd",
                "agent/abc\ndef", "agent/abc\0def", "agent/%00bad", "workspace/..",
                "workspace/..%2Fetc", "user:pass@agent/1", "exec/rm%20-rf",
            ] {
                let link = format!("{scheme}://{route}");
                assert!(looks_like_deep_link(&link));
                assert_eq!(parse(&link), parse(&format!("paseo://{route}")), "{link:?}");
            }
        }
        assert!(!looks_like_deep_link("xhexu://focus"));
    }

    #[test]
    fn parses_agent_workspace_host_bug_report_terminal_and_settings_links() {
        assert_eq!(parse("paseo://"), Ok(DeepLink::Focus));
        assert_eq!(parse("PASEO://focus"), Ok(DeepLink::Focus));
        assert_eq!(
            parse("paseo://agent/ag-123"),
            Ok(DeepLink::Agent {
                host: None,
                agent_id: "ag-123".into(),
            })
        );
        assert_eq!(
            parse("paseo://agents/ag%20space?host=studio-mac"),
            Ok(DeepLink::Agent {
                host: Some("studio-mac".into()),
                agent_id: "ag space".into(),
            })
        );
        assert_eq!(
            parse("paseo://workspace/ws-42"),
            Ok(DeepLink::Workspace {
                host: None,
                workspace_id: "ws-42".into(),
            })
        );
        assert_eq!(
            parse("paseo://workspace/ws-42/agent/ag-99?host=srv-1"),
            Ok(DeepLink::Agent {
                host: Some("srv-1".into()),
                agent_id: "ag-99".into(),
            })
        );
        assert_eq!(
            parse("paseo://open?workspace=ws-7&host=local"),
            Ok(DeepLink::Workspace {
                host: Some("local".into()),
                workspace_id: "ws-7".into(),
            })
        );
        assert_eq!(
            parse("paseo://host/studio-mac"),
            Ok(DeepLink::Host {
                host: "studio-mac".into(),
            })
        );
        assert_eq!(
            parse("paseo://bug-report/case-55"),
            Ok(DeepLink::BugReport {
                case_id: "case-55".into(),
            })
        );
        assert_eq!(
            parse("paseo://terminal/term%3A1"),
            Ok(DeepLink::Terminal {
                terminal_id: "term:1".into(),
            })
        );
        assert_eq!(
            parse("paseo://settings/voice"),
            Ok(DeepLink::Settings {
                section: Some("voice".into()),
            })
        );
        assert_eq!(
            parse("paseo://settings"),
            Ok(DeepLink::Settings { section: None })
        );
    }

    #[test]
    fn parses_valid_pairing_and_connect_links_and_rejects_malformed_ones() {
        let key = STANDARD.encode([42u8; 32]);
        let offer = json!({
            "v": 2,
            "serverId": "daemon-1",
            "daemonPublicKeyB64": key,
            "relay": { "endpoint": "relay.example:443" },
        });
        let offer_link = format!("paseo://pair#offer={}", URL_SAFE_NO_PAD.encode(offer.to_string()));
        for scheme in SCHEME_CASES {
            let link = offer_link.replacen("paseo", scheme, 1);
            assert_eq!(parse(&link), Ok(DeepLink::Pair { link }));
        }

        let relay_uri = format!("relay://127.0.0.1:6767/daemon-1?key={key}");
        let connect_link = format!(
            "paseo://pair#connect={}",
            percent_encoding::utf8_percent_encode(&relay_uri, percent_encoding::NON_ALPHANUMERIC)
        );
        for scheme in SCHEME_CASES {
            let link = connect_link.replacen("paseo", scheme, 1);
            assert_eq!(parse(&link), Ok(DeepLink::Pair { link }));
        }

        assert_eq!(
            parse("paseo://connect?url=wss%3A%2F%2Fdaemon.example%2Fws"),
            Ok(DeepLink::Pair {
                link: "wss://daemon.example/ws".into(),
            })
        );
        assert_eq!(
            parse("paseo://pair"),
            Ok(DeepLink::Settings {
                section: Some("connection".into()),
            })
        );

        // Reject invalid pairing offers and non-ws/non-relay URLs.
        assert!(matches!(
            parse("paseo://pair#offer=not-valid-base64"),
            Err(DeepLinkError::InvalidPairingLink(_))
        ));
        assert!(matches!(
            parse("paseo://connect?url=javascript%3Aalert(1)"),
            Err(DeepLinkError::InvalidPairingLink(_))
        ));
        assert!(matches!(
            parse("paseo://connect?url=file%3A%2F%2F%2Fetc%2Fpasswd"),
            Err(DeepLinkError::InvalidPairingLink(_))
        ));
    }

    #[test]
    fn rejects_unsafe_schemes_control_chars_traversal_and_unknown_routes() {
        assert_eq!(parse(""), Err(DeepLinkError::Empty));
        assert_eq!(parse("https://paseo.sh/agent/1"), Err(DeepLinkError::InvalidScheme));
        assert_eq!(parse("file:///etc/passwd"), Err(DeepLinkError::InvalidScheme));
        assert_eq!(parse("javascript:alert(1)"), Err(DeepLinkError::InvalidScheme));
        assert_eq!(parse("paseo://agent/abc\ndef"), Err(DeepLinkError::UnsafeCharacters));
        assert_eq!(parse("paseo://agent/abc\0def"), Err(DeepLinkError::UnsafeCharacters));
        assert_eq!(
            parse("paseo://agent/%00bad"),
            Err(DeepLinkError::InvalidIdentifier)
        );
        assert_eq!(
            parse("paseo://workspace/.."),
            Err(DeepLinkError::InvalidIdentifier)
        );
        assert_eq!(
            parse("paseo://workspace/..%2Fetc"),
            Err(DeepLinkError::InvalidIdentifier)
        );
        assert_eq!(
            parse("paseo://user:pass@agent/1"),
            Err(DeepLinkError::InvalidUrl)
        );
        assert_eq!(
            parse("paseo://exec/rm%20-rf"),
            Err(DeepLinkError::UnsupportedRoute("exec".into()))
        );
        assert_eq!(
            parse(&format!("paseo://agent/{}", "a".repeat(MAX_URL_BYTES + 10))),
            Err(DeepLinkError::TooLong)
        );
        assert_eq!(
            parse(&format!("paseo://agent/{}", "a".repeat(MAX_ID_CHARS + 5))),
            Err(DeepLinkError::InvalidIdentifier)
        );
    }

    #[test]
    fn loopback_token_protocol_verifies_constant_time_token() {
        let token = generate_ipc_token().unwrap();
        assert_eq!(token.len(), 64);
        let endpoint = LoopbackEndpoint {
            port: 41234,
            token: token.clone(),
            pid: 99,
        };
        let encoded = serde_json::to_vec(&endpoint).unwrap();
        let decoded: LoopbackEndpoint = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(decoded.port, 41234);
        assert_eq!(decoded.token, token);
        assert_eq!(decoded.pid, 99);

        for scheme in SCHEME_CASES {
            let ok = verify_and_parse_token_line(&token, &format!("{token} {scheme}://agent/ag-1\n"));
            assert_eq!(
                ok,
                Ok(DeepLink::Agent {
                    host: None,
                    agent_id: "ag-1".into(),
                })
            );
        }
        let bad = verify_and_parse_token_line(&token, "wrong-token paseo://agent/ag-1\n");
        assert!(bad.is_err());
    }

    #[cfg(unix)]
    #[test]
    fn unix_single_instance_ipc_forwards_valid_links_and_rejects_invalid_ones() {
        let dir = std::env::temp_dir().join(format!("hexu-ui-deeplink-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("instance.sock");

        let ctx = egui::Context::default();
        let server = ipc::Server::start_at(sock.clone(), ctx).unwrap();

        assert!(ipc::forward_to(&sock, "paseo://agent/ag-42"));
        assert!(ipc::forward_to(&sock, "hexu://workspace/ws-9"));
        assert!(ipc::forward_to(&sock, "HEXU://focus"));
        assert!(!ipc::forward_to(&sock, "javascript:alert(1)"));
        assert!(!ipc::forward_to(&sock, "paseo://exec/whoami"));

        let received = server.poll();
        assert_eq!(
            received,
            vec![
                DeepLink::Agent {
                    host: None,
                    agent_id: "ag-42".into(),
                },
                DeepLink::Workspace {
                    host: None,
                    workspace_id: "ws-9".into(),
                },
                DeepLink::Focus,
            ]
        );

        drop(server);
        assert!(!sock.exists(), "socket file should be removed on drop");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn state_routes_deep_links_and_resolves_pending_targets_after_snapshots() {
        use crate::client::{DaemonClientHandle, DaemonEvent};
        use crate::config::{AppConfig, SavedHost};
        use crate::protocol::{AgentSnapshot, WorkspaceDescriptor};
        use crate::state::{ActiveView, AppState};
        use crate::theme::ThemeKind;

        let ctx = egui::Context::default();
        let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let (event_tx, event_rx) = crossbeam_channel::unbounded();
        let mut config = AppConfig::default();
        config.hosts.push(SavedHost {
            id: "studio".into(),
            label: "Studio Mac".into(),
            ws_url: "ws://192.168.1.50:6767/ws".into(),
            server_id: Some("srv-studio".into()),
            ..Default::default()
        });
        let mut state = AppState::new(
            "ws://127.0.0.1:6767/ws".into(),
            None,
            ThemeKind::HexuDark,
            fastframe_text::detect(),
            Some(DaemonClientHandle { cmd_tx, event_rx }),
            config,
        );

        // 1. Pairing link pre-fills Connection settings safely without auto-reconnecting.
        state.handle_deep_link(
            DeepLink::Pair {
                link: "wss://remote.example/ws".into(),
            },
            &ctx,
        );
        assert_eq!(state.active_view, ActiveView::Settings);
        assert_eq!(state.settings_url_draft, "wss://remote.example/ws");
        assert!(
            cmd_rx.try_recv().is_err(),
            "pairing deep link must not auto-connect without user confirmation"
        );

        // 2. Cold-start workspace link defers until WorkspacesSnapshot arrives.
        state.handle_deep_link(
            DeepLink::Workspace {
                host: None,
                workspace_id: "ws-target".into(),
            },
            &ctx,
        );
        assert!(state.pending_deep_link.is_some());

        event_tx
            .send(DaemonEvent::WorkspacesSnapshot {
                workspaces: vec![WorkspaceDescriptor {
                    id: "ws-target".into(),
                    name: "Target".into(),
                    workspace_directory: Some("/tmp/target".into()),
                    ..Default::default()
                }],
                empty_projects: Vec::new(),
            })
            .unwrap();
        state.drain_daemon_events(&ctx);
        assert_eq!(state.selected_workspace_id.as_deref(), Some("ws-target"));
        assert!(state.pending_deep_link.is_none());

        // 3. Agent deep link resolves once AgentsSnapshot arrives.
        state.handle_deep_link(
            DeepLink::Agent {
                host: None,
                agent_id: "ag-target".into(),
            },
            &ctx,
        );
        event_tx
            .send(DaemonEvent::AgentsSnapshot(vec![(
                AgentSnapshot {
                    id: "ag-target".into(),
                    provider: "claude".into(),
                    cwd: "/tmp/target".into(),
                    workspace_id: Some("ws-target".into()),
                    status: "idle".into(),
                    ..Default::default()
                },
                None,
            )]))
            .unwrap();
        state.drain_daemon_events(&ctx);
        assert_eq!(state.selected_agent_id.as_deref(), Some("ag-target"));
        assert_eq!(state.active_view, ActiveView::Conversation);

        // 4. Bug report deep link opens Bug reports case.
        state.handle_deep_link(
            DeepLink::BugReport {
                case_id: "case-7".into(),
            },
            &ctx,
        );
        assert_eq!(state.active_view, ActiveView::BugReports);
        assert_eq!(state.bug_reports.open_case.as_deref(), Some("case-7"));

        // 5. Saved host deep link switches to the matching saved host.
        state.handle_deep_link(
            DeepLink::Host {
                host: "studio".into(),
            },
            &ctx,
        );
        assert_eq!(state.daemon_url, "ws://192.168.1.50:6767/ws");
    }
}
