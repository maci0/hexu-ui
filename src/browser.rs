//! Embedded Chromium/CDP browser engine, Paseo MCP browser automation host, and cross-platform
//! external URL/file opener for hexu-ui.

use crate::toast::Toast;
use base64::Engine as _;
use crossbeam_channel::{Receiver, Sender, unbounded};
#[cfg(not(target_arch = "wasm32"))]
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use crate::time::{Duration, SystemTime, UNIX_EPOCH};
#[cfg(not(target_arch = "wasm32"))]
use tokio::io::{AsyncBufReadExt, BufReader};
#[cfg(not(target_arch = "wasm32"))]
use tokio::process::{Child, Command as TokioCommand};
#[cfg(not(target_arch = "wasm32"))]
use tokio::sync::{mpsc as tokio_mpsc, oneshot, watch};
#[cfg(not(target_arch = "wasm32"))]
use tokio_tungstenite::tungstenite::{Message, protocol::WebSocketConfig};

const DEFAULT_VIEWPORT_WIDTH: u32 = 1280;
const DEFAULT_VIEWPORT_HEIGHT: u32 = 860;
/// Queued by the engine itself, among the events of Chromium.
const NAVIGATION_FAILED: &str = "hexu-ui.navigationFailed";
const MAX_CONSOLE_LOGS: usize = 200;
const MAX_DIALOG_EVENTS: usize = 32;
const MAX_RENDERED_SNAPSHOT_LEN: usize = 80_000;
const MAX_EVALUATE_RESULT_LEN: usize = 16_000;
const MAX_EVALUATE_PREVIEW_LEN: usize = 4_000;
const TRUNCATION_MARKER: &str = "- text: \"Snapshot truncated.\"";
const ARIA_SNAPSHOT_SCRIPT_MARKER: &str = "__PASEO_ARIA_SNAPSHOT__";

/// Stable identity advertised to the Paseo daemon for this hexu-ui window.
#[derive(Clone, Debug)]
pub struct BrowserHostIdentity {
    pub instance_id: String,
    pub label: String,
}

impl BrowserHostIdentity {
    pub fn generate() -> Self {
        let instance_id = new_uuid_v4();
        let code = &instance_id[..6].to_ascii_uppercase();
        let host = local_hostname();
        Self {
            instance_id,
            label: format!("{host} · hexu ({code})"),
        }
    }
}

/// Summary of an open embedded browser tab rendered in the hexu-ui UI.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BrowserTabSummary {
    pub browser_id: String,
    pub workspace_id: String,
    pub url: String,
    pub title: String,
    pub is_loading: bool,
    /// Why the last navigation failed, until a page loads.
    pub error: Option<String>,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    pub width: u32,
    pub height: u32,
    /// The question of the page that waits for the user.
    pub dialog: Option<PageDialog>,
}

/// A `confirm`, `prompt` or `beforeunload` dialog of a page.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PageDialog {
    pub kind: String,
    pub message: String,
    /// What the field of a `prompt` starts with.
    pub default_text: String,
}

/// Decoded RGBA viewport frame ready for `egui::TextureHandle` upload.
#[derive(Clone, Debug)]
pub struct BrowserFrame {
    pub browser_id: String,
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<u8>,
}

/// Events emitted by the background browser engine toward the UI thread.
#[derive(Clone, Debug)]
pub enum BrowserEvent {
    TabsChanged(Vec<BrowserTabSummary>),
    TabActivated(String),
    /// What a page told the user with `alert`. It is closed already.
    Alert(String),
    Frame(BrowserFrame),
    Status {
        binary: Option<String>,
        error: Option<String>,
        running: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BrowserMouseKind {
    Moved,
    Pressed,
    Released,
    Wheel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BrowserMouseButton {
    None,
    Left,
    Right,
    Middle,
}

impl BrowserMouseButton {
    fn as_cdp(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Left => "left",
            Self::Right => "right",
            Self::Middle => "middle",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BrowserKeyKind {
    Down,
    Up,
}

/// Commands from the UI thread or daemon automation bridge into the browser engine.
#[derive(Debug)]
pub enum BrowserCommand {
    EnsureStarted,
    OpenTab {
        workspace_id: String,
        url: String,
        activate: bool,
    },
    CloseTab {
        browser_id: String,
    },
    SelectTab {
        browser_id: String,
    },
    Navigate {
        browser_id: String,
        url: String,
    },
    Back {
        browser_id: String,
    },
    Forward {
        browser_id: String,
    },
    Reload {
        browser_id: String,
    },
    Resize {
        browser_id: String,
        width: u32,
        height: u32,
        dpr: f32,
    },
    SetScreencasts {
        browser_ids: Vec<String>,
    },
    Mouse {
        browser_id: String,
        kind: BrowserMouseKind,
        x: f64,
        y: f64,
        button: BrowserMouseButton,
        clicks: u32,
        modifiers: u32,
        delta_x: f64,
        delta_y: f64,
    },
    Key {
        browser_id: String,
        kind: BrowserKeyKind,
        key: String,
        code: String,
        key_code: i32,
        text: Option<String>,
        modifiers: u32,
    },
    InsertText {
        browser_id: String,
        text: String,
    },
    AnswerDialog {
        browser_id: String,
        accept: bool,
        text: String,
    },
    #[cfg(not(target_arch = "wasm32"))]
    Automation {
        request: Value,
        fallback_workspace_id: Option<String>,
        reply: oneshot::Sender<Value>,
    },
    Shutdown,
}

/// Cloneable sender handle to the background browser engine.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone)]
pub struct BrowserHandle {
    cmd_tx: tokio_mpsc::UnboundedSender<BrowserCommand>,
    /// Tabs that the user closed and the engine has yet to. It gives up its work in them.
    closing: watch::Sender<HashSet<String>>,
    pub identity: BrowserHostIdentity,
}

#[cfg(target_arch = "wasm32")]
#[derive(Clone)]
pub struct BrowserHandle {
    cmd_tx: Sender<BrowserCommand>,
    pub identity: BrowserHostIdentity,
}

#[cfg(target_arch = "wasm32")]
impl BrowserHandle {
    pub fn send(&self, cmd: BrowserCommand) {
        let _ = self.cmd_tx.send(cmd);
    }

    pub fn close_tab(&self, browser_id: String) {
        self.send(BrowserCommand::CloseTab { browser_id });
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl BrowserHandle {
    /// A handle without an engine, and what it would send to one.
    #[cfg(test)]
    pub fn for_tests() -> (Self, tokio_mpsc::UnboundedReceiver<BrowserCommand>) {
        let (cmd_tx, commands) = tokio_mpsc::unbounded_channel();
        let identity = BrowserHostIdentity::generate();
        (Self { cmd_tx, closing: watch::channel(HashSet::new()).0, identity }, commands)
    }

    pub fn send(&self, cmd: BrowserCommand) {
        let _ = self.cmd_tx.send(cmd);
    }

    /// Closes a tab without waiting for what the engine still does in it.
    pub fn close_tab(&self, browser_id: String) {
        self.closing.send_modify(|ids| {
            ids.insert(browser_id.clone());
        });
        self.send(BrowserCommand::CloseTab { browser_id });
    }

    pub fn execute_automation(
        &self,
        request: Value,
        fallback_workspace_id: Option<String>,
    ) -> oneshot::Receiver<Value> {
        let (reply, rx) = oneshot::channel();
        if self
            .cmd_tx
            .send(BrowserCommand::Automation {
                request: request.clone(),
                fallback_workspace_id,
                reply,
            })
            .is_err()
        {
            let request_id = request
                .get("requestId")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            let (fallback_tx, fallback_rx) = oneshot::channel();
            let _ = fallback_tx.send(error_payload(
                request_id,
                "browser_no_host",
                "The hexu browser host is not running.",
                true,
                Vec::new(),
            ));
            return fallback_rx;
        }
        rx
    }
}

/// Spawns the background browser engine thread (Chromium launches lazily on first tab/use).
pub fn spawn_browser_engine(egui_ctx: egui::Context) -> (BrowserHandle, Receiver<BrowserEvent>) {
    spawn_browser_engine_with_profile(egui_ctx, None)
}

/// Spawns a background browser engine bound to an explicit `--user-data-dir` profile override.
#[cfg(not(target_arch = "wasm32"))]
pub fn spawn_browser_engine_with_profile(
    egui_ctx: egui::Context,
    profile_override: Option<PathBuf>,
) -> (BrowserHandle, Receiver<BrowserEvent>) {
    let (cmd_tx, cmd_rx) = tokio_mpsc::unbounded_channel();
    let (event_tx, event_rx) = unbounded();
    let identity = BrowserHostIdentity::generate();
    let closing = watch::Sender::new(HashSet::new());
    let engine_closing = closing.clone();

    std::thread::Builder::new()
        .name("hexu-ui-browser-engine".into())
        .spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("hexu-ui browser tokio runtime");
            rt.block_on(browser_engine_loop(
                cmd_rx,
                engine_closing,
                event_tx,
                egui_ctx,
                profile_override,
            ));
        })
        .expect("spawn hexu-ui-browser-engine");

    (BrowserHandle { cmd_tx, closing, identity }, event_rx)
}

#[cfg(target_arch = "wasm32")]
pub fn spawn_browser_engine_with_profile(
    _egui_ctx: egui::Context,
    _profile_override: Option<PathBuf>,
) -> (BrowserHandle, Receiver<BrowserEvent>) {
    let (cmd_tx, _cmd_rx) = unbounded();
    let (_event_tx, event_rx) = unbounded();
    let identity = BrowserHostIdentity::generate();
    (BrowserHandle { cmd_tx, identity }, event_rx)
}

// ---------------------------------------------------------------------------
// Cross-platform external URL / file opener + in-app browser handoff
// ---------------------------------------------------------------------------

const PENDING_OPEN_IN_BROWSER_KEY: &str = "hexu_ui_pending_open_in_paseo_browser";
const PENDING_ISOLATED_PROFILE_OPEN_KEY: &str = "hexu_ui_pending_isolated_profile_open";
const LINK_OPEN_TARGET_KEY: &str = "hexu_ui_link_open_target";
const REMOTE_HOST_KEY: &str = "hexu_ui_is_remote_host";
const PENDING_LINK_TOAST_KEY: &str = "hexu_ui_pending_link_toast";

/// Validated request to open an `http://` or `https://` URL inside a dedicated isolated browser profile.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IsolatedProfileOpenRequest {
    pub url: String,
    pub profile_dir: PathBuf,
    pub label: String,
    pub account_id: Option<String>,
}

/// Default root directory where `subscriptions` stores isolated browser profiles.
pub fn subscriptions_browser_profiles_dir() -> PathBuf {
    let base = crate::places::paseo_home().unwrap_or_else(std::env::temp_dir);
    let preferred = base.join("subscriptions").join("data");
    let legacy = base.join("paseo-subscriptions").join("data");
    let data = if preferred.is_dir() || !legacy.is_dir() {
        preferred
    } else {
        legacy
    };
    data.join("browser-profiles")
}

/// Returns the default web home URL for opening an account's isolated browser profile.
pub fn provider_browser_home_url(provider: &str) -> &'static str {
    match provider.trim().to_ascii_lowercase().as_str() {
        "claude" => "https://claude.ai/",
        "codex" => "https://chatgpt.com/",
        "grok" => "https://grok.com/",
        "antigravity" => "https://accounts.google.com/",
        "muse" => "https://meta.ai/",
        _ => "https://claude.ai/",
    }
}

/// Strictly validates that `raw` is an `http://` or `https://` web URL with a non-empty host.
pub fn safe_isolated_profile_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err("URL must be a valid http:// or https:// address".to_owned());
    }
    let lower = trimmed.to_ascii_lowercase();
    if !lower.starts_with("http://") && !lower.starts_with("https://") {
        return Err(format!("Unsupported URL scheme for isolated browser profile: {trimmed}"));
    }
    let parsed = url::Url::parse(trimmed)
        .map_err(|_| format!("Invalid URL for isolated browser profile: {trimmed}"))?;
    if !matches!(parsed.scheme(), "http" | "https") || !parsed.has_host() {
        return Err(format!("Unsupported URL for isolated browser profile: {trimmed}"));
    }
    safe_web_url(trimmed)
        .ok_or_else(|| format!("Unsupported URL scheme for isolated browser profile: {trimmed}"))
}

fn paths_overlap(a: &Path, b: &Path) -> bool {
    a == b || a.starts_with(b) || b.starts_with(a)
}

fn is_safe_profile_segment(name: &str) -> bool {
    let bytes = name.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 128
        && bytes[0].is_ascii_alphanumeric()
        && bytes
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Validates and canonicalizes an isolated browser profile directory.
///
/// Rejects relative paths, `..` traversal, symlinks, non-directories, paths overlapping the
/// default hexu-ui browser profile or CLI credential homes, and paths outside a local
/// `browser-profiles/<account>` directory.
pub fn validate_isolated_profile_dir(raw: &Path) -> Result<PathBuf, String> {
    let raw_str = raw
        .to_str()
        .ok_or_else(|| "Isolated browser profile path must be valid UTF-8".to_owned())?;
    if raw_str.trim().is_empty()
        || raw_str.trim() != raw_str
        || raw_str.chars().any(char::is_control)
    {
        return Err("Invalid isolated browser profile path".to_owned());
    }
    if !raw.is_absolute() {
        return Err("Isolated browser profile path must be absolute".to_owned());
    }
    if raw
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir | std::path::Component::CurDir))
    {
        return Err("Isolated browser profile path must not contain relative segments".to_owned());
    }
    let leaf = raw
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| "Isolated browser profile path is missing a directory name".to_owned())?;
    if leaf.starts_with('.') || !is_safe_profile_segment(leaf) {
        return Err(format!("Invalid isolated browser profile directory name: {leaf}"));
    }
    let parent = raw
        .parent()
        .ok_or_else(|| "Isolated browser profile path cannot be a filesystem root".to_owned())?;
    let parent_meta = std::fs::symlink_metadata(parent).map_err(|err| {
        format!(
            "Isolated browser profiles directory is unavailable ({}): {err}",
            parent.display()
        )
    })?;
    if parent_meta.file_type().is_symlink() || !parent_meta.is_dir() {
        return Err("Isolated browser profiles parent must be a local directory".to_owned());
    }
    let canonical_parent = std::fs::canonicalize(parent).map_err(|err| {
        format!(
            "Cannot resolve isolated browser profiles directory ({}): {err}",
            parent.display()
        )
    })?;
    let canonical = match std::fs::symlink_metadata(raw) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err("Isolated browser profile path must be a real local directory".to_owned());
            }
            std::fs::canonicalize(raw).map_err(|err| {
                format!("Cannot resolve isolated browser profile ({}): {err}", raw.display())
            })?
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => canonical_parent.join(leaf),
        Err(err) => {
            return Err(format!(
                "Cannot inspect isolated browser profile ({}): {err}",
                raw.display()
            ));
        }
    };
    if canonical.parent() != Some(canonical_parent.as_path()) {
        return Err("Isolated browser profile resolved outside its parent directory".to_owned());
    }

    // Never allow overlapping the default hexu-ui browser profile directory.
    let default_profile = browser_profile_dir();
    let default_canonical =
        std::fs::canonicalize(&default_profile).unwrap_or_else(|_| default_profile.clone());
    if paths_overlap(&canonical, &default_profile) || paths_overlap(&canonical, &default_canonical) {
        return Err("Isolated browser profile cannot share the default browser profile".to_owned());
    }

    // Refuse CLI credential homes and Paseo root folders.
    if let Ok(home) = std::env::var("HOME")
        && !home.trim().is_empty()
    {
        let home_path = PathBuf::from(home);
        let home_canonical = std::fs::canonicalize(&home_path).unwrap_or(home_path);
        if canonical == home_canonical {
            return Err("Isolated browser profile cannot be the home directory".to_owned());
        }
        for cli in [".claude", ".codex", ".grok", ".cursor"] {
            let cli_dir = home_canonical.join(cli);
            if paths_overlap(&canonical, &cli_dir) {
                return Err("Isolated browser profile cannot overlap a CLI home directory".to_owned());
            }
        }
    }
    if canonical
        .components()
        .any(|c| c.as_os_str() == std::ffi::OsStr::new("homes"))
        && canonical.components().any(|c| {
            let s = c.as_os_str();
            s == std::ffi::OsStr::new("subscriptions")
                || s == std::ffi::OsStr::new("paseo-subscriptions")
        })
    {
        return Err("Isolated browser profile cannot live inside subscription CLI homes".to_owned());
    }

    // Must be directly inside Paseo's subscriptions browser-profiles directory (or a local
    // `browser-profiles` directory for custom PASEO_HOME / isolated test roots).
    let expected_root = subscriptions_browser_profiles_dir();
    let expected_canonical =
        std::fs::canonicalize(&expected_root).unwrap_or_else(|_| expected_root.clone());
    let in_expected_root = canonical.parent() == Some(expected_canonical.as_path());
    let in_browser_profiles_dir = canonical_parent
        .file_name()
        .and_then(|n| n.to_str())
        == Some("browser-profiles");
    if !in_expected_root && !in_browser_profiles_dir {
        return Err(
            "Isolated browser profile must be inside a local browser-profiles directory".to_owned(),
        );
    }

    Ok(canonical)
}

/// Validates and queues a URL to open inside a named isolated in-app browser profile.
#[allow(dead_code)]
pub fn open_in_isolated_profile(
    ctx: &egui::Context,
    url: &str,
    profile_dir: &Path,
    label: impl Into<String>,
) -> Result<IsolatedProfileOpenRequest, String> {
    open_in_isolated_profile_for_account(ctx, url, profile_dir, label, None)
}

/// Validates and queues a URL to open inside a named isolated in-app browser profile for an account.
#[allow(dead_code)]
pub fn open_in_isolated_profile_for_account(
    ctx: &egui::Context,
    url: &str,
    profile_dir: &Path,
    label: impl Into<String>,
    account_id: Option<String>,
) -> Result<IsolatedProfileOpenRequest, String> {
    let url = safe_isolated_profile_url(url)?;
    let profile_dir = validate_isolated_profile_dir(profile_dir)?;
    let raw_label = label.into();
    let label = if raw_label.trim().is_empty() {
        profile_dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Account")
            .to_owned()
    } else {
        raw_label.trim().to_owned()
    };
    let request = IsolatedProfileOpenRequest {
        url,
        profile_dir,
        label,
        account_id,
    };
    ctx.data_mut(|d| {
        d.insert_temp(
            egui::Id::unique(PENDING_ISOLATED_PROFILE_OPEN_KEY),
            request.clone(),
        );
    });
    ctx.request_repaint();
    Ok(request)
}

/// Consumes any isolated browser profile request queued via [`open_in_isolated_profile`].
pub fn take_pending_isolated_profile_open(
    ctx: &egui::Context,
) -> Option<IsolatedProfileOpenRequest> {
    ctx.data_mut(|d| {
        let id = egui::Id::unique(PENDING_ISOLATED_PROFILE_OPEN_KEY);
        let req = d.get_temp::<IsolatedProfileOpenRequest>(id);
        if req.is_some() {
            d.remove::<IsolatedProfileOpenRequest>(id);
        }
        req
    })
}

/// Queues a desktop Browser tab or opens a web address in the native mobile browser.
pub fn request_open_in_paseo_browser(ctx: &egui::Context, url: String) {
    if cfg!(any(target_os = "ios", target_os = "android")) {
        if let Err(error) = open_mobile_web_url(&url) {
            request_toast(ctx, Toast::failed("Could not open the page").detail(error));
        }
        return;
    }
    ctx.data_mut(|d| {
        d.insert_temp(egui::Id::unique(PENDING_OPEN_IN_BROWSER_KEY), url);
    });
    ctx.request_repaint();
}

/// Consumes any URL queued via [`request_open_in_paseo_browser`].
pub fn take_pending_open_in_paseo_browser(ctx: &egui::Context) -> Option<String> {
    ctx.data_mut(|d| {
        let id = egui::Id::unique(PENDING_OPEN_IN_BROWSER_KEY);
        let url = d.get_temp::<String>(id);
        if url.is_some() {
            d.remove::<String>(id);
        }
        url
    })
}

/// Records the user's configured default web-link target on `ctx` for widgets that render links.
pub fn set_link_open_target(ctx: &egui::Context, target: crate::config::LinkOpenTarget) {
    if link_open_target(ctx) == target {
        return;
    }
    ctx.data_mut(|d| {
        d.insert_temp(egui::Id::unique(LINK_OPEN_TARGET_KEY), target);
    });
}

/// Returns the configured default web-link target for `ctx`.
pub fn link_open_target(ctx: &egui::Context) -> crate::config::LinkOpenTarget {
    ctx.data(|d| d.get_temp::<crate::config::LinkOpenTarget>(egui::Id::unique(LINK_OPEN_TARGET_KEY)))
        .unwrap_or_default()
}

/// Records whether `ctx` is currently connected to a remote daemon host.
pub fn set_remote_host(ctx: &egui::Context, remote: bool) {
    if is_remote_host(ctx) == remote {
        return;
    }
    ctx.data_mut(|d| {
        d.insert_temp(egui::Id::unique(REMOTE_HOST_KEY), remote);
    });
}

/// Returns whether `ctx` is currently connected to a remote daemon host.
pub fn is_remote_host(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp::<bool>(egui::Id::unique(REMOTE_HOST_KEY)))
        .unwrap_or(false)
}

/// 1-based line (and optional inclusive end line) parsed from a `#L10`, `#L10-L20`, or `:10` link anchor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LineAnchor {
    pub start: u32,
    pub end: Option<u32>,
}

/// Returns whether `raw` starts with a `file://` URL scheme (ASCII case-insensitive).
pub fn is_file_url(raw: &str) -> bool {
    raw.trim()
        .get(..7)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("file://"))
}

/// Returns whether `path` has an image extension that hexu-ui opens in its native lightbox.
pub fn is_image_file_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "ico" | "avif" | "svg"
            )
        })
}

/// Returns whether `path` should open in hexu-ui's embedded browser tab (`html`, `htm`, `pdf`).
pub fn is_browser_file_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| matches!(ext.to_ascii_lowercase().as_str(), "html" | "htm" | "pdf"))
}

/// Returns whether `path` is a Markdown document (`md`, `markdown`, `mdx`).
pub fn is_markdown_file_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| matches!(ext.to_ascii_lowercase().as_str(), "md" | "markdown" | "mdx"))
}

/// Parses a `file://` URL into a local path without touching the filesystem.
///
/// Decodes percent-encoding, strips `#fragment` and `?query`, handles both Unix `file:///path`
/// and Windows `file:///C:/path` forms, and rejects non-local remote hosts on Unix.
pub fn parse_file_url(raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if !is_file_url(trimmed) || trimmed.chars().any(char::is_control) {
        return None;
    }
    let parsed = url::Url::parse(trimmed).ok()?;
    if !parsed.scheme().eq_ignore_ascii_case("file") {
        return None;
    }
    let host = parsed.host_str().unwrap_or("");
    let is_local_host = host.is_empty() || host.eq_ignore_ascii_case("localhost");
    if !is_local_host {
        #[cfg(windows)]
        return parsed.to_file_path().ok();
        #[cfg(not(windows))]
        return None;
    }
    let decoded = percent_encoding::percent_decode_str(parsed.path())
        .decode_utf8()
        .ok()?;
    let bytes = decoded.as_bytes();
    let is_windows_drive = bytes.len() >= 3
        && bytes[0] == b'/'
        && bytes[1].is_ascii_alphabetic()
        && matches!(bytes[2], b':' | b'|')
        && (bytes.len() == 3 || bytes[3] == b'/');
    if is_windows_drive {
        let mut drive_path = decoded[1..].to_owned();
        if drive_path.as_bytes().get(1) == Some(&b'|') {
            drive_path.replace_range(1..2, ":");
        }
        #[cfg(windows)]
        let drive_path = drive_path.replace('/', "\\");
        return Some(PathBuf::from(drive_path));
    }
    if decoded.is_empty() {
        return None;
    }
    #[cfg(windows)]
    {
        parsed.to_file_path().ok()
    }
    #[cfg(not(windows))]
    {
        Some(PathBuf::from(decoded.as_ref()))
    }
}

/// Extracts a 1-based line (or range) from `#L10`, `#L10-L20`, `#L10-20`, `:10`, or `:10:5`.
pub fn parse_line_anchor(link: &str) -> Option<LineAnchor> {
    let trimmed = link.trim();
    let parse_pos = |text: &str| text.parse::<u32>().ok().filter(|&n| n > 0);
    if let Some((_, fragment)) = trimmed.rsplit_once('#') {
        let rest = fragment
            .strip_prefix('L')
            .or_else(|| fragment.strip_prefix('l'))?;
        if let Some((start_raw, end_raw)) = rest.split_once('-') {
            let start = parse_pos(start_raw)?;
            let end_digits = end_raw
                .strip_prefix('L')
                .or_else(|| end_raw.strip_prefix('l'))
                .unwrap_or(end_raw);
            let end_digits = end_digits.split(|c: char| !c.is_ascii_digit()).next()?;
            let end = parse_pos(end_digits).filter(|&end| end >= start);
            return Some(LineAnchor { start, end });
        }
        let digits = rest.split(|c: char| !c.is_ascii_digit()).next()?;
        return Some(LineAnchor {
            start: parse_pos(digits)?,
            end: None,
        });
    }
    let without_query = trimmed.split('?').next().unwrap_or(trimmed);
    // Only inspect the final path segment so Windows drive letters like `C:/foo` never match.
    let tail = without_query
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(without_query);
    let (rest, last) = tail.rsplit_once(':')?;
    let last = parse_pos(last)?;
    let line = rest
        .rsplit_once(':')
        .and_then(|(_, line)| parse_pos(line))
        .unwrap_or(last);
    Some(LineAnchor {
        start: line,
        end: None,
    })
}

/// Queues a toast of a link action (such as Copy Link or an open error).
pub fn request_toast(ctx: &egui::Context, toast: impl Into<Toast>) {
    ctx.data_mut(|d| {
        d.insert_temp(egui::Id::unique(PENDING_LINK_TOAST_KEY), Some(toast.into()));
    });
    ctx.request_repaint();
}

/// Consumes any toast queued via [`request_toast`].
pub fn take_pending_toast(ctx: &egui::Context) -> Option<Toast> {
    ctx.data_mut(|d| d.remove_temp::<Option<Toast>>(egui::Id::unique(PENDING_LINK_TOAST_KEY))).flatten()
}

/// Normalizes typed address-bar URL for HTTP/HTTPS.
pub fn normalize_browser_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return Some(trimmed.to_owned());
    }
    if lower.starts_with("file://") || lower == "about:blank" {
        return Some(trimmed.to_owned());
    }
    if lower.contains("://")
        || lower.starts_with("javascript:")
        || lower.starts_with("data:")
        || lower.starts_with("vbscript:")
    {
        return None;
    }
    let host_part = trimmed
        .split(['/', '?', '#'])
        .next()
        .unwrap_or(trimmed)
        .to_ascii_lowercase();
    let host_no_port = if host_part.starts_with('[') {
        host_part
            .split(']')
            .next()
            .unwrap_or(&host_part)
            .trim_start_matches('[')
    } else {
        host_part.split(':').next().unwrap_or(&host_part)
    };
    let is_local = host_no_port == "localhost"
        || host_no_port.ends_with(".localhost")
        || host_no_port == "::1"
        || host_no_port == "0.0.0.0"
        || host_no_port.starts_with("127.");
    if is_local {
        Some(format!("http://{trimmed}"))
    } else {
        Some(format!("https://{trimmed}"))
    }
}

/// Validates that `url` uses a safe external scheme (`http`, `https`, `mailto`, `file`).
pub fn is_safe_external_url(url: &str) -> bool {
    let trimmed = url.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("mailto:")
        || lower.starts_with("file://")
}

/// Validates and normalizes an `http://` or `https://` web URL for opening in a browser.
pub fn safe_web_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if !lower.starts_with("http://") && !lower.starts_with("https://") {
        let authority = trimmed.split(['/', '?', '#']).next().unwrap_or(trimmed);
        if !authority.starts_with('[')
            && let Some((_, after_colon)) = authority.split_once(':')
            && (after_colon.is_empty() || !after_colon.bytes().all(|b| b.is_ascii_digit()))
        {
            return None;
        }
    }
    let normalized = normalize_browser_url(trimmed)?;
    let lower = normalized.to_ascii_lowercase();
    (lower.starts_with("http://") || lower.starts_with("https://")).then_some(normalized)
}

fn mobile_web_target(raw: &str) -> Option<url::Url> {
    if raw.trim_start().starts_with(['/', '\\']) {
        return None;
    }
    let normalized = safe_web_url(raw)?;
    let target = url::Url::parse(&normalized).ok()?;
    (matches!(target.scheme(), "http" | "https") && target.has_host()).then_some(target)
}

pub(crate) fn open_mobile_web_url(raw: &str) -> Result<(), String> {
    let target = mobile_web_target(raw).ok_or("Enter a valid HTTP or HTTPS address.")?;
    #[cfg(all(not(test), target_os = "ios"))]
    let opened = crate::ios::open_web_url(target.as_str());
    #[cfg(all(not(test), target_os = "android"))]
    let opened = crate::android::open_web_url(target.as_str());
    #[cfg(all(not(test), any(target_os = "ios", target_os = "android")))]
    {
        opened
            .then_some(())
            .ok_or_else(|| "The device could not open a web browser.".to_owned())
    }
    #[cfg(any(test, not(any(target_os = "ios", target_os = "android"))))]
    spawn_system_opener(target.as_str())
}

/// Opens an `http://` or `https://` URL in the embedded desktop browser or native mobile browser.
pub fn open_link_in_built_in_browser(ctx: &egui::Context, raw: &str) -> Result<(), String> {
    if cfg!(any(target_os = "ios", target_os = "android")) {
        return open_mobile_web_url(raw);
    }
    let trimmed = raw.trim();
    let Some(url) = safe_web_url(trimmed) else {
        return Err(format!("Unsupported URL scheme: {trimmed}"));
    };
    request_open_in_paseo_browser(ctx, url);
    Ok(())
}

struct BrowserFileJob {
    ctx: egui::Context,
    path: PathBuf,
    #[cfg(test)]
    barrier: Option<crossbeam_channel::Sender<()>>,
}

fn browser_file_worker() -> Option<&'static crossbeam_channel::Sender<BrowserFileJob>> {
    static WORKER: std::sync::OnceLock<Option<crossbeam_channel::Sender<BrowserFileJob>>> =
        std::sync::OnceLock::new();
    WORKER
        .get_or_init(|| {
            let (tx, rx) = crossbeam_channel::bounded::<BrowserFileJob>(16);
            std::thread::Builder::new()
                .name("hexu-ui-browser-file".into())
                .spawn(move || {
                    crate::perf::lower_worker_thread_priority();
                    while let Ok(job) = rx.recv() {
                        #[cfg(test)]
                        if let Some(done) = job.barrier {
                            let _ = done.send(());
                            continue;
                        }
                        match std::fs::metadata(&job.path) {
                            Ok(meta) if meta.is_file() => {
                                request_open_in_paseo_browser(&job.ctx, path_to_file_url(&job.path));
                            }
                            Ok(meta) if meta.is_dir() => {
                                crate::markdown::request_file_preview(&job.ctx, job.path);
                            }
                            Ok(_) => {
                                request_toast(
                                    &job.ctx,
                                    Toast::warning("Not a regular file")
                                        .detail(crate::display::home_relative(&job.path)),
                                );
                            }
                            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                                request_toast(
                                    &job.ctx,
                                    Toast::warning("File not found")
                                        .detail(crate::display::home_relative(&job.path)),
                                );
                            }
                            Err(err) => {
                                request_toast(
                                    &job.ctx,
                                    Toast::failed("Could not open the file").detail(format!(
                                        "{}: {err}",
                                        crate::display::home_relative(&job.path)
                                    )),
                                );
                            }
                        }
                    }
                })
                .ok()
                .map(|_| tx)
        })
        .as_ref()
}

#[cfg(test)]
pub(crate) fn wait_for_browser_file_worker() {
    if let Some(tx) = browser_file_worker() {
        let (done, wait) = crossbeam_channel::bounded(0);
        let _ = tx.send(BrowserFileJob {
            ctx: egui::Context::default(),
            path: PathBuf::new(),
            barrier: Some(done),
        });
        let _ = wait.recv();
    }
}

/// Opens an existing local file in hexu-ui's embedded Built-in Browser via a `file://` URL.
#[allow(dead_code)]
pub fn open_file_in_built_in_browser(ctx: &egui::Context, path: &Path) -> Result<(), String> {
    if !path.exists() {
        return Err(format!("File does not exist: {}", path.display()));
    }
    request_open_in_paseo_browser(ctx, path_to_file_url(path));
    Ok(())
}

/// Verifies `path` off the UI thread and opens it in hexu-ui's embedded Built-in Browser,
/// or shows a crisp toast if the file is missing.
pub fn open_file_in_built_in_browser_async(ctx: &egui::Context, path: PathBuf) {
    if let Some(tx) = browser_file_worker()
        && tx
            .try_send(BrowserFileJob {
                ctx: ctx.clone(),
                path: path.clone(),
                #[cfg(test)]
                barrier: None,
            })
            .is_ok()
    {
        return;
    }
    request_open_in_paseo_browser(ctx, path_to_file_url_no_io(&path));
}

/// Converts a local filesystem path into a `file://` URL, canonicalizing on disk when possible.
/// Do not call on the UI thread for uncached paths; use [`path_to_file_url_no_io`] instead.
pub fn path_to_file_url(path: &Path) -> String {
    let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    path_to_file_url_no_io(&canonical)
}

/// Converts a local filesystem path into a `file://` URL without touching the filesystem.
pub fn path_to_file_url_no_io(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let mut encoded = String::with_capacity(raw.len() + 16);
    #[cfg(windows)]
    {
        let normalized = raw.trim_start_matches(r"\\?\").replace('\\', "/");
        encoded.push_str("file:///");
        for b in normalized.bytes() {
            encode_file_url_byte(b, &mut encoded);
        }
    }
    #[cfg(not(windows))]
    {
        let bytes = raw.as_bytes();
        let is_windows_drive = bytes.len() >= 2
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':';
        if is_windows_drive {
            encoded.push_str("file:///");
        } else {
            encoded.push_str("file://");
        }
        for b in raw.bytes() {
            encode_file_url_byte(b, &mut encoded);
        }
    }
    encoded
}

fn encode_file_url_byte(b: u8, out: &mut String) {
    if b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~' | b':') {
        out.push(b as char);
    } else {
        out.push_str(&format!("%{b:02X}"));
    }
}

/// Opens an HTTP/HTTPS/mailto/file URL in the user's system browser with detached stdio and
/// cross-platform fallbacks.
pub fn open_external_url(raw: &str) -> Result<(), String> {
    if cfg!(any(target_os = "ios", target_os = "android")) {
        return open_mobile_web_url(raw);
    }
    let trimmed = raw.trim();
    let target = if is_safe_external_url(trimmed) {
        trimmed.to_owned()
    } else if let Some(normalized) = normalize_browser_url(trimmed)
        && is_safe_external_url(&normalized)
    {
        normalized
    } else {
        return Err(format!("Unsupported URL scheme: {trimmed}"));
    };
    spawn_system_opener(&target)
}

/// Opens a local file directly inside hexu-ui without performing UI-thread filesystem I/O.
///
/// - Images open in hexu-ui's native image lightbox (loaded off-thread).
/// - HTML and PDF files open in hexu-ui's embedded Browser tab (verified off-thread).
/// - Markdown, code, text, directories, and other files open in hexu-ui's in-app file preview
///   (loaded off-thread, jumping to `anchor` when present).
pub fn open_local_file_in_app(ctx: &egui::Context, path: PathBuf, anchor: Option<LineAnchor>) {
    if is_remote_host(ctx) {
        request_toast(
            ctx,
            Toast::warning("File is on a remote host")
                .detail(format!("Cannot open {} directly from this machine", path.display())),
        );
        return;
    }
    if is_image_file_path(&path) {
        crate::media::open_image_file_async(ctx, path);
    } else if is_browser_file_path(&path) {
        open_file_in_built_in_browser_async(ctx, path);
    } else {
        crate::markdown::request_file_preview_at(ctx, path, anchor);
    }
}

/// Opens a link or `cwd`-relative file.
///
/// Local files and `file://` URLs open directly inside hexu-ui on a normal click
/// (`external == false`), and externally in the OS browser/app when `external == true`
/// (`Ctrl+Click` on Linux/Windows, `Cmd+Click` on macOS).
pub fn open_link(
    ctx: &egui::Context,
    link: &str,
    cwd: Option<&str>,
    external: bool,
) -> Result<(), String> {
    if let Some(target) = crate::board::Reference::parse(link) {
        crate::board::request_reference(ctx, target);
        return Ok(());
    }
    let trimmed = link.trim();
    let has_file_name = |path: &Path| {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        !trimmed.contains('/')
            && crate::icons::FileIcon::for_name(name) != crate::icons::FileIcon::File
    };
    match linked_file_if(trimmed, cwd, has_file_name) {
        Some(path) if external => {
            if is_remote_host(ctx) {
                request_toast(
                    ctx,
                    Toast::warning("File is on a remote host")
                        .detail(format!("Cannot open {} directly from this machine", path.display())),
                );
                return Ok(());
            }
            let url = path_to_file_url_no_io(&path);
            open_external_url(&url)
        }
        Some(path) => {
            let anchor = parse_line_anchor(trimmed);
            open_local_file_in_app(ctx, path, anchor);
            Ok(())
        }
        None => {
            if is_file_url(trimmed) {
                return Err(format!("Unsupported file URL: {trimmed}"));
            }
            if cfg!(any(target_os = "ios", target_os = "android")) {
                return open_mobile_web_url(trimmed);
            }
            if !external
                && link_open_target(ctx) == crate::config::LinkOpenTarget::BuiltInBrowser
                && let Some(url) = safe_web_url(trimmed)
            {
                request_open_in_paseo_browser(ctx, url);
                Ok(())
            } else {
                open_external_url(trimmed)
            }
        }
    }
}

/// The file `link` names, or `None` for a web address. The file may be missing. A name can be
/// percent-encoded and can end in a position such as `#L12` or `:12:3`.
#[cfg(test)]
fn linked_file(link: &str, cwd: Option<&str>) -> Option<PathBuf> {
    linked_file_if(link, cwd, |path| path.exists())
}

/// Keep preview and click resolution in sync. The caller checks the fallback path too.
pub(crate) fn linked_file_if(link: &str, cwd: Option<&str>, exists: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    let link = link.trim();
    if is_file_url(link) {
        return parse_file_url(link);
    }
    if link.is_empty() || link.starts_with('#') || is_safe_external_url(link) {
        return None;
    }
    let resolve = |name: &str| match name.strip_prefix("~/") {
        Some(rest) => Some(PathBuf::from(std::env::var_os("HOME")?).join(rest)),
        None if Path::new(name).is_absolute() => Some(PathBuf::from(name)),
        None => Some(Path::new(cwd.filter(|cwd| !cwd.trim().is_empty())?).join(name)),
    };
    let decoded = crate::wayland_dnd::percent_decode(link);
    let name = decoded.split('#').next().unwrap_or_default();
    let is_position = |c: char| c.is_ascii_digit() || c == ':';
    let without_position = name.trim_end_matches(is_position);
    let without_position = match name[without_position.len()..].find(':') {
        Some(at) => &name[..without_position.len() + at],
        None => name,
    };
    let found = [link, &decoded, name, without_position]
        .into_iter()
        .filter(|name| !name.is_empty())
        .filter_map(resolve)
        .find(|path| exists(path));
    // Without a file, "example.com/docs" and "localhost:3000" are web addresses.
    let host = link.split(['/', '?', '#']).next().unwrap_or_default();
    let is_path = host.is_empty()
        || matches!(host, "." | ".." | "~")
        || Path::new(link).is_absolute()
        || (!host.contains(['.', ':']) && host != "localhost");
    found.or_else(|| is_path.then(|| resolve(without_position)).flatten())
}

/// Opens a local file (such as an HTML preview) in the user's system browser/handler.
pub fn open_external_file(path: &Path) -> Result<(), String> {
    if !path.exists() {
        return Err(format!("File does not exist: {}", path.display()));
    }
    let arg = path.to_string_lossy();
    spawn_system_opener(&arg)
}

#[cfg(test)]
std::thread_local! {
    static TEST_OPENED_EXTERNAL: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(test)]
pub(crate) fn take_test_opened_external() -> Vec<String> {
    TEST_OPENED_EXTERNAL.with(|opened| std::mem::take(&mut *opened.borrow_mut()))
}

fn spawn_system_opener(target: &str) -> Result<(), String> {
    #[cfg(test)]
    {
        TEST_OPENED_EXTERNAL.with(|opened| opened.borrow_mut().push(target.to_owned()));
        return Ok(());
    }

    #[cfg(all(not(test), target_os = "linux"))]
    {
        let mut candidates: Vec<(&str, Vec<&str>)> = vec![
            ("xdg-open", vec![target]),
            ("gio", vec!["open", target]),
        ];
        let browser_owned = find_browser_binary().map(|p| p.to_string_lossy().into_owned());
        if let Some(ref bin) = browser_owned {
            candidates.push((bin.as_str(), vec![target]));
        }
        let mut last_err = String::from("No system URL opener found");
        for (program, args) in candidates {
            // The sandbox of a Flatpak has the first two, which ask the desktop, but no browser.
            let mut cmd = if browser_owned.as_deref() == Some(program) {
                crate::host::command(program, &[])
            } else {
                std::process::Command::new(program)
            };
            cmd.args(&args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            match cmd.spawn() {
                Ok(_) => return Ok(()),
                Err(err) => last_err = format!("{program}: {err}"),
            }
        }
        Err(last_err)
    }

    #[cfg(all(not(test), target_os = "macos"))]
    {
        std::process::Command::new("open")
            .arg(target)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(|_| ())
            .map_err(|err| format!("open: {err}"))
    }

    #[cfg(all(not(test), target_os = "windows"))]
    {
        std::process::Command::new("rundll32.exe")
            .args(["url.dll,FileProtocolHandler", target])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(|_| ())
            .map_err(|err| format!("rundll32: {err}"))
    }

    #[cfg(all(not(test), target_arch = "wasm32"))]
    {
        if let Some(window) = web_sys::window() {
            window
                .open_with_url_and_target(target, "_blank")
                .map(|_| ())
                .map_err(|err| format!("window.open failed: {err:?}"))
        } else {
            Err("Browser window unavailable".into())
        }
    }

    #[cfg(all(not(test), not(any(target_os = "linux", target_os = "macos", target_os = "windows", target_arch = "wasm32"))))]
    {
        let _ = target;
        Err("External browser opening is not supported on this platform".into())
    }
}

// ---------------------------------------------------------------------------
// Chromium binary discovery & persistent profile directory
// ---------------------------------------------------------------------------

/// Locates an installed Chromium-family browser supporting headless CDP.
pub fn find_browser_binary() -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("PASEO_BROWSER_BIN") {
        let p = PathBuf::from(explicit.trim());
        if !explicit.trim().is_empty() && crate::host::has(&p) {
            return Some(p);
        }
    }

    static CACHED_BROWSER: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    CACHED_BROWSER
        .get_or_init(discover_browser_binary)
        .clone()
}

fn discover_browser_binary() -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    let names: &[&str] = &[
        "chromium",
        "google-chrome-stable",
        "google-chrome",
        "chromium-browser",
        "brave-browser",
        "brave",
        "microsoft-edge-stable",
        "microsoft-edge",
        "vivaldi",
    ];
    #[cfg(target_os = "macos")]
    let names: &[&str] = &[
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        "/Applications/Chromium.app/Contents/MacOS/Chromium",
        "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
        "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
        "chromium",
        "google-chrome",
    ];
    #[cfg(target_os = "windows")]
    let names: &[&str] = &[
        r"C:\Program Files\Google\Chrome\Application\chrome.exe",
        r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
        r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
        r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
        r"C:\Program Files\BraveSoftware\Brave-Browser\Application\brave.exe",
        "chrome.exe",
        "msedge.exe",
    ];
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    let names: &[&str] = &[];

    names.iter().find_map(|name| crate::host::find(name))
}

fn browser_profile_dir() -> PathBuf {
    crate::session::state_dir()
        .unwrap_or_else(|| std::env::temp_dir().join("hexu-ui"))
        .join("browser-profile")
}

fn local_hostname() -> String {
    if let Ok(host) = std::env::var("HOSTNAME")
        && !host.trim().is_empty()
    {
        return host.trim().to_owned();
    }
    #[cfg(unix)]
    // A Flatpak does not have the second one.
    for file in ["/proc/sys/kernel/hostname", "/etc/hostname"] {
        if let Ok(host) = std::fs::read_to_string(file)
            && !host.trim().is_empty()
        {
            return host.trim().to_owned();
        }
    }
    if let Ok(host) = std::env::var("COMPUTERNAME")
        && !host.trim().is_empty()
    {
        return host.trim().to_owned();
    }
    "desktop".to_owned()
}

/// Generates a random RFC 4122 UUIDv4 string.
pub fn new_uuid_v4() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let mut bytes = [0u8; 16];
    let mut filled = false;
    #[cfg(unix)]
    {
        use std::io::Read;
        if let Ok(mut f) = std::fs::File::open("/dev/urandom")
            && f.read_exact(&mut bytes).is_ok()
        {
            filled = true;
        }
    }
    if !filled {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let c = COUNTER.fetch_add(1, Ordering::Relaxed) as u128;
        #[cfg(not(target_arch = "wasm32"))]
        let pid = std::process::id() as u128;
        #[cfg(target_arch = "wasm32")]
        let pid = 0_u128;
        let mut x = now ^ (c << 64) ^ (pid << 32) ^ 0x9e37_79b9_7f4a_7c15_u128;
        for chunk in bytes.chunks_mut(8) {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let v = (x >> 64) as u64;
            chunk.copy_from_slice(&v.to_le_bytes());
        }
    }
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0],
        bytes[1],
        bytes[2],
        bytes[3],
        bytes[4],
        bytes[5],
        bytes[6],
        bytes[7],
        bytes[8],
        bytes[9],
        bytes[10],
        bytes[11],
        bytes[12],
        bytes[13],
        bytes[14],
        bytes[15],
    )
}

fn now_millis_f64() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64() * 1000.0)
        .unwrap_or(0.0)
}

// ---------------------------------------------------------------------------
// CDP transport & tab state
// ---------------------------------------------------------------------------

#[cfg(not(target_arch = "wasm32"))]
mod native_cdp {
use super::*;

/// Request ID of dialog answers, whose replies nobody waits for (`next_id` starts at 1).
const DIALOG_ANSWER_ID: u64 = 0;

/// Sessions of the tabs whose dialogs the user answers.
type UserSessions = Arc<Mutex<HashSet<String>>>;

/// Whether a JavaScript dialog of this type is accepted when nobody is asked.
fn accepts_dialog(dialog_type: &str) -> bool {
    matches!(dialog_type, "alert" | "beforeunload")
}

/// The error of a command whose page closed before Chromium answered.
pub(super) const PAGE_CLOSED: &str = "The page closed";
/// Chromium's error code for a command to a page that is gone.
const NO_SESSION: i64 = -32001;

struct CdpOutbound {
    id: u64,
    session_id: Option<String>,
    payload: String,
    reply: oneshot::Sender<Result<Value, String>>,
}

/// The commands that Chromium has yet to answer, with the session that each went to.
#[derive(Default)]
pub(super) struct Unanswered(pub(super) HashMap<u64, (Option<String>, oneshot::Sender<Result<Value, String>>)>);

impl Unanswered {
    pub(super) fn answer(&mut self, id: u64, message: &Value) {
        let Some((_, reply)) = self.0.remove(&id) else { return };
        let _ = reply.send(match message.get("error") {
            Some(error) if error.get("code").and_then(Value::as_i64) == Some(NO_SESSION) => Err(PAGE_CLOSED.to_owned()),
            Some(error) => {
                Err(error.get("message").and_then(Value::as_str).unwrap_or("CDP command failed").to_owned())
            }
            None => Ok(message.get("result").cloned().unwrap_or(Value::Null)),
        });
    }

    /// Chromium never answers what a page still had to do when it closed.
    pub(super) fn end_session(&mut self, session_id: &str) {
        for (_, (_, reply)) in self.0.extract_if(|_, (session, _)| session.as_deref() == Some(session_id)) {
            let _ = reply.send(Err(PAGE_CLOSED.to_owned()));
        }
    }
}

struct CdpIncomingEvent {
    session_id: Option<String>,
    method: String,
    params: Value,
}

struct CdpClient {
    _child: Child,
    binary: PathBuf,
    next_id: AtomicU64,
    out_tx: tokio_mpsc::UnboundedSender<CdpOutbound>,
}

fn prepare_profile_dir(override_dir: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(dir) = override_dir {
        if let Ok(meta) = std::fs::symlink_metadata(dir)
            && (meta.file_type().is_symlink() || !meta.is_dir())
        {
            return Err(format!(
                "Browser profile path must be a local directory: {}",
                dir.display()
            ));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt as _;
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir)
                .map_err(|err| format!("Cannot create browser profile {}: {err}", dir.display()))?;
            let lock_path = dir.join("SingletonLock");
            if lock_path.symlink_metadata().is_ok() && !is_singleton_lock_live(&lock_path) {
                for stale in ["SingletonLock", "SingletonSocket", "SingletonCookie"] {
                    let _ = std::fs::remove_file(dir.join(stale));
                }
            }
        }
        #[cfg(not(unix))]
        {
            std::fs::create_dir_all(dir)
                .map_err(|err| format!("Cannot create browser profile {}: {err}", dir.display()))?;
        }
        return Ok(dir.to_path_buf());
    }
    let primary = browser_profile_dir();
    std::fs::create_dir_all(&primary)
        .map_err(|err| format!("Cannot create browser profile {}: {err}", primary.display()))?;
    #[cfg(unix)]
    {
        let lock_path = primary.join("SingletonLock");
        if lock_path.symlink_metadata().is_ok() {
            if is_singleton_lock_live(&lock_path) {
                let fallback = primary
                    .parent()
                    .unwrap_or(&primary)
                    .join("more-browser-profiles")
                    .join(new_uuid_v4());
                std::fs::create_dir_all(&fallback).map_err(|err| {
                    format!("Cannot create fallback browser profile {}: {err}", fallback.display())
                })?;
                return Ok(fallback);
            }
            for stale in ["SingletonLock", "SingletonSocket", "SingletonCookie"] {
                let _ = std::fs::remove_file(primary.join(stale));
            }
        }
    }
    Ok(primary)
}

#[cfg(unix)]
fn is_singleton_lock_live(lock_path: &Path) -> bool {
    let Ok(target) = std::fs::read_link(lock_path) else {
        return false;
    };
    let text = target.to_string_lossy();
    let Some((_, pid_str)) = text.rsplit_once('-') else {
        return false;
    };
    let Ok(pid) = pid_str.parse::<libc::pid_t>() else {
        return false;
    };
    if pid <= 0 {
        return false;
    }
    if crate::host::is_flatpak() {
        // The browser runs outside, where this process cannot see it.
        let mut check = crate::host::command("kill", &[]);
        return check.args(["-0", &pid.to_string()]).stderr(Stdio::null()).status().is_ok_and(|s| s.success());
    }
    // SAFETY: kill(pid, 0) checks process existence without delivering a signal.
    let rc = unsafe { libc::kill(pid, 0) };
    rc == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

impl CdpClient {
    async fn launch(
        cdp_event_tx: tokio_mpsc::UnboundedSender<CdpIncomingEvent>,
        user_sessions: UserSessions,
        profile_override: Option<&Path>,
    ) -> Result<Self, String> {
        let binary = find_browser_binary().ok_or_else(|| {
            "No Chromium/Chrome binary found. Install chromium or google-chrome, or set PASEO_BROWSER_BIN."
                .to_owned()
        })?;
        let profile = prepare_profile_dir(profile_override)?;

        let mut cmd = TokioCommand::from(crate::host::command(&binary, &[]));
        cmd.args([
            "--headless=new",
            "--remote-debugging-port=0",
            "--remote-debugging-address=127.0.0.1",
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-background-timer-throttling",
            "--disable-backgrounding-occluded-windows",
            "--disable-renderer-backgrounding",
            "--disable-popup-blocking",
            "--window-size=1280,860",
        ])
        .arg(format!("--user-data-dir={}", profile.display()))
        .arg("about:blank")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

        let mut child = cmd
            .spawn()
            .map_err(|err| format!("Failed to start {}: {err}", binary.display()))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| "Browser process missing stderr pipe".to_owned())?;

        // The first start after a boot reads all of Chromium from the disk. One that ends is noticed at once.
        let ws_url = tokio::time::timeout(Duration::from_secs(30), read_devtools_ws_url(stderr))
            .await
            .map_err(|_| "Timed out waiting for Chromium DevTools endpoint".to_owned())??;

        let mut ws_config = WebSocketConfig::default();
        ws_config.max_message_size = Some(64 * 1024 * 1024);
        ws_config.max_frame_size = Some(64 * 1024 * 1024);

        let (ws_stream, _) =
            tokio_tungstenite::connect_async_with_config(&ws_url, Some(ws_config), true)
                .await
                .map_err(|err| format!("Failed to connect to Chromium DevTools: {err}"))?;

        let (mut ws_sink, mut ws_read) = ws_stream.split();
        let (out_tx, mut out_rx) = tokio_mpsc::unbounded_channel::<CdpOutbound>();

        tokio::spawn(async move {
            let mut pending = Unanswered::default();
            loop {
                tokio::select! {
                    maybe_out = out_rx.recv() => {
                        let Some(out) = maybe_out else { break; };
                        pending.0.insert(out.id, (out.session_id, out.reply));
                        if ws_sink.send(Message::Text(out.payload.into())).await.is_err() {
                            break;
                        }
                    }
                    maybe_msg = ws_read.next() => {
                        let Some(Ok(msg)) = maybe_msg else { break; };
                        let Message::Text(text) = msg else { continue; };
                        let Ok(val) = serde_json::from_str::<Value>(&text) else { continue; };
                        if let Some(id) = val.get("id").and_then(Value::as_u64) {
                            pending.answer(id, &val);
                        } else if let Some(method) = val.get("method").and_then(Value::as_str) {
                            let session_id = val
                                .get("sessionId")
                                .and_then(Value::as_str)
                                .map(ToOwned::to_owned);
                            let mut params = val.get("params").cloned().unwrap_or(Value::Null);
                            if method == "Target.detachedFromTarget"
                                && let Some(ended) = params.get("sessionId").and_then(Value::as_str)
                            {
                                pending.end_session(ended);
                            }
                            let dialog_type = (method == "Page.javascriptDialogOpening")
                                .then(|| params.get("type").and_then(Value::as_str).unwrap_or("alert").to_owned());
                            let asks_user = |sid: &String| user_sessions.lock().unwrap().contains(sid);
                            // Answered here, not in the engine: an open dialog holds up the reply to
                            // the click that opened it, and the engine is waiting for that reply.
                            if let Some(dialog_type) = dialog_type
                                && (dialog_type == "alert" || !session_id.as_ref().is_some_and(asks_user))
                            {
                                params["answered"] = json!(true);
                                let mut answer = json!({
                                    "id": DIALOG_ANSWER_ID,
                                    "method": "Page.handleJavaScriptDialog",
                                    "params": { "accept": accepts_dialog(&dialog_type) },
                                });
                                if let Some(ref sid) = session_id {
                                    answer["sessionId"] = json!(sid);
                                }
                                if ws_sink.send(Message::Text(answer.to_string().into())).await.is_err() {
                                    break;
                                }
                            }
                            let _ = cdp_event_tx.send(CdpIncomingEvent {
                                session_id,
                                method: method.to_owned(),
                                params,
                            });
                        }
                    }
                }
            }
            for (_, tx) in pending.0.into_values() {
                let _ = tx.send(Err("Browser DevTools connection closed".to_owned()));
            }
        });

        Ok(Self {
            _child: child,
            binary,
            next_id: AtomicU64::new(1),
            out_tx,
        })
    }

    async fn call(
        &self,
        session_id: Option<&str>,
        method: &str,
        params: Value,
    ) -> Result<Value, String> {
        let reply = self.post(session_id, method, params)?;
        tokio::time::timeout(Duration::from_secs(20), reply)
            .await
            .map_err(|_| format!("CDP command {method} timed out"))?
            .map_err(|_| format!("CDP command {method} canceled"))?
    }

    /// Sends a command. Commands arrive in the order of their `post`, also when nobody waits for
    /// the reply.
    fn post(
        &self,
        session_id: Option<&str>,
        method: &str,
        params: Value,
    ) -> Result<oneshot::Receiver<Result<Value, String>>, String> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let mut msg = json!({
            "id": id,
            "method": method,
            "params": params,
        });
        if let Some(sid) = session_id {
            msg["sessionId"] = json!(sid);
        }
        let (tx, rx) = oneshot::channel();
        self.out_tx
            .send(CdpOutbound {
                id,
                session_id: session_id.map(ToOwned::to_owned),
                payload: msg.to_string(),
                reply: tx,
            })
            .map_err(|_| "Browser DevTools channel closed".to_owned())?;
        Ok(rx)
    }
}

async fn read_devtools_ws_url(stderr: tokio::process::ChildStderr) -> Result<String, String> {
    let mut reader = BufReader::new(stderr).lines();
    let mut tail = Vec::new();
    while let Some(line) = reader
        .next_line()
        .await
        .map_err(|err| format!("Failed reading Chromium stderr: {err}"))?
    {
        if let Some(pos) = line.find("DevTools listening on ") {
            let url = line[pos + "DevTools listening on ".len()..].trim();
            if url.starts_with("ws://") || url.starts_with("wss://") {
                // Keep draining stderr in background so Chromium never blocks on a full pipe.
                tokio::spawn(async move {
                    while let Ok(Some(_)) = reader.next_line().await {}
                });
                return Ok(url.to_owned());
            }
        }
        if tail.len() < 8 {
            tail.push(line);
        }
    }
    Err(format!(
        "Chromium exited before opening DevTools ({})",
        tail.join(" | ")
    ))
}

#[derive(Clone, Debug)]
struct ConsoleEntry {
    level: String,
    message: String,
    source: Option<String>,
    line: Option<i64>,
    timestamp: f64,
}

#[derive(Clone, Debug)]
struct DialogEvent {
    dialog_type: String,
    message: String,
    default_value: Option<String>,
    action: String,
    timestamp: f64,
}

impl DialogEvent {
    fn to_json(&self) -> Value {
        let mut v = json!({
            "type": self.dialog_type,
            "message": self.message,
            "action": self.action,
            "timestamp": self.timestamp,
        });
        if let Some(ref dv) = self.default_value {
            v["defaultValue"] = json!(dv);
        }
        v
    }
}

/// Where the scripts of a frame run: the session of its process and its context there.
#[derive(Clone, Debug, PartialEq, Eq)]
struct FrameContext {
    session_id: String,
    context_id: String,
}

/// A frame whose contents are in the last snapshot.
#[derive(Clone, Debug)]
struct SnapshotFrame {
    context: FrameContext,
    /// The frame around it in `BrowserTab::frames`, or `None` for the page.
    parent: Option<usize>,
    /// Its element in `runtime.frames` of the parent.
    index: usize,
}

/// An element of the last snapshot.
#[derive(Clone, Debug)]
struct ElementRef {
    fingerprint: Value,
    /// The frame it is in, by its place in `BrowserTab::frames`, or `None` for the page.
    frame: Option<usize>,
}

struct BrowserTab {
    browser_id: String,
    workspace_id: String,
    target_id: String,
    session_id: String,
    url: String,
    title: String,
    is_loading: bool,
    error: Option<String>,
    can_go_back: bool,
    can_go_forward: bool,
    width: u32,
    height: u32,
    dpr: f32,
    screencast_active: bool,
    /// An agent acted here last, so pages opened from here stay in the background.
    agent_driven: bool,
    /// The question that waits for the user. Until the answer no script of the page runs.
    dialog: Option<PageDialog>,
    /// The size the tab gets once the user has answered.
    size_after_dialog: Option<(u32, u32, f32)>,
    /// The script contexts of the page and its frames, by frame ID.
    contexts: HashMap<String, FrameContext>,
    frames: Vec<SnapshotFrame>,
    refs: HashMap<String, ElementRef>,
    console: VecDeque<ConsoleEntry>,
    dialogs: VecDeque<DialogEvent>,
}

impl BrowserTab {
    fn summary(&self) -> BrowserTabSummary {
        BrowserTabSummary {
            browser_id: self.browser_id.clone(),
            workspace_id: self.workspace_id.clone(),
            url: self.url.clone(),
            title: self.title.clone(),
            is_loading: self.is_loading,
            error: self.error.clone(),
            can_go_back: self.can_go_back,
            can_go_forward: self.can_go_forward,
            width: self.width,
            height: self.height,
            dialog: self.dialog.clone(),
        }
    }

    fn take_dialogs(&mut self) -> Vec<Value> {
        self.dialogs.drain(..).map(|d| d.to_json()).collect()
    }
}

struct Engine {
    cdp: Option<CdpClient>,
    profile_override: Option<PathBuf>,
    cdp_event_tx: tokio_mpsc::UnboundedSender<CdpIncomingEvent>,
    cdp_event_rx: tokio_mpsc::UnboundedReceiver<CdpIncomingEvent>,
    tabs: HashMap<String, BrowserTab>,
    tab_order: Vec<String>,
    session_to_browser: HashMap<String, String>,
    user_sessions: UserSessions,
    closing: watch::Sender<HashSet<String>>,
    active_browser_id: Option<String>,
    screencast_browser_ids: HashSet<String>,
    last_error: Option<String>,
    event_tx: Sender<BrowserEvent>,
    egui_ctx: egui::Context,
}

impl Engine {
    fn emit(&self, event: BrowserEvent) {
        let _ = self.event_tx.send(event);
        self.egui_ctx.request_repaint();
    }

    fn emit_tabs(&self) {
        let list = self
            .tab_order
            .iter()
            .filter_map(|id| self.tabs.get(id).map(BrowserTab::summary))
            .collect();
        self.emit(BrowserEvent::TabsChanged(list));
    }

    fn emit_status(&self) {
        self.emit(BrowserEvent::Status {
            binary: self
                .cdp
                .as_ref()
                .map(|c| c.binary.to_string_lossy().into_owned())
                .or_else(|| find_browser_binary().map(|p| p.to_string_lossy().into_owned())),
            error: self.last_error.clone(),
            running: self.cdp.is_some(),
        });
    }

    async fn ensure_cdp(&mut self) -> Result<(), String> {
        if self.cdp.is_some() {
            return Ok(());
        }
        match CdpClient::launch(self.cdp_event_tx.clone(), self.user_sessions.clone(), self.profile_override.as_deref()).await {
            Ok(client) => {
                // Reports pages that links and scripts open, and pages that close themselves.
                let _ = client
                    .call(None, "Target.setDiscoverTargets", json!({ "discover": true }))
                    .await;
                self.cdp = Some(client);
                self.last_error = None;
                self.emit_status();
                Ok(())
            }
            Err(err) => {
                self.last_error = Some(err.clone());
                self.emit_status();
                Err(err)
            }
        }
    }

    async fn cdp_call(
        &mut self,
        session_id: Option<&str>,
        method: &str,
        params: Value,
    ) -> Result<Value, String> {
        self.ensure_cdp().await?;
        let tab = session_id.and_then(|sid| self.session_to_browser.get(sid)).cloned();
        let mut closing = self.closing.subscribe();
        let closed = async {
            match tab {
                Some(id) => drop(closing.wait_for(|ids| ids.contains(&id)).await),
                None => std::future::pending().await,
            }
        };
        let res = tokio::select! {
            biased;
            () = closed => Err("Browser tab closed".to_owned()),
            res = self.cdp.as_ref().unwrap().call(session_id, method, params) => res,
        };
        if let Err(ref e) = res
            && (e.contains("DevTools connection closed") || e.contains("DevTools channel closed"))
        {
            self.lose_browser(e.clone());
        }
        res
    }

    /// Forgets a Chromium that is gone.
    fn lose_browser(&mut self, error: String) {
        self.cdp = None;
        self.tabs.clear();
        self.tab_order.clear();
        self.session_to_browser.clear();
        self.user_sessions.lock().unwrap().clear();
        self.active_browser_id = None;
        self.screencast_browser_ids.clear();
        self.last_error = Some(error);
        self.emit_tabs();
        self.emit_status();
    }

    /// Sends a command without waiting for the reply, which can take as long as a dialog is open.
    fn post(&mut self, session_id: &str, method: &str, params: Value) {
        let sent = self.cdp.as_ref().map(|cdp| cdp.post(Some(session_id), method, params));
        if let Some(Err(error)) = sent {
            self.lose_browser(error);
        }
    }

    /// Lets the user answer the dialogs of a tab, or has them answered at once.
    fn ask_user(&self, browser_id: &str, ask: bool) {
        if let Some(tab) = self.tabs.get(browser_id) {
            let mut sessions = self.user_sessions.lock().unwrap();
            if ask {
                sessions.insert(tab.session_id.clone());
            } else {
                sessions.remove(&tab.session_id);
            }
        }
    }

    /// Notes that the user acts in a tab, and returns its session.
    fn user_acts(&mut self, browser_id: &str) -> Option<String> {
        let tab = self.tabs.get_mut(browser_id)?;
        if std::mem::take(&mut tab.agent_driven) {
            self.ask_user(browser_id, true);
        }
        self.tabs.get(browser_id).map(|tab| tab.session_id.clone())
    }

    /// Closes the dialog that waits for the user, if one is open.
    async fn answer_dialog(&mut self, browser_id: &str, accept: bool, text: &str) {
        let Some(tab) = self.tabs.get_mut(browser_id) else { return };
        if tab.dialog.take().is_none() {
            return;
        }
        let size = tab.size_after_dialog.take();
        let sid = tab.session_id.clone();
        let answer = json!({ "accept": accept, "promptText": text });
        self.post(&sid, "Page.handleJavaScriptDialog", answer);
        self.emit_tabs();
        if let Some((width, height, dpr)) = size {
            let _ = self.resize_tab(browser_id, width, height, dpr).await;
        }
    }

    /// Before the engine loads a page for the user. It waits for the page and could not pass a
    /// question on, so dialogs are answered at once until `end_navigation`.
    async fn begin_navigation(&mut self, browser_id: &str) {
        self.ask_user(browser_id, false);
        self.answer_dialog(browser_id, false, "").await;
    }

    fn end_navigation(&self, browser_id: &str) {
        if self.tabs.get(browser_id).is_some_and(|tab| !tab.agent_driven) {
            self.ask_user(browser_id, true);
        }
    }

    async fn open_tab(
        &mut self,
        workspace_id: String,
        url: String,
        activate: bool,
    ) -> Result<String, String> {
        self.ensure_cdp().await?;
        let target_url = if url.trim().is_empty() {
            "about:blank".to_owned()
        } else {
            url
        };
        let created = self
            .cdp_call(
                None,
                "Target.createTarget",
                json!({
                    "url": "about:blank",
                }),
            )
            .await?;
        let target_id = created
            .get("targetId")
            .and_then(Value::as_str)
            .ok_or_else(|| "Chromium did not return targetId".to_owned())?
            .to_owned();
        let browser_id = self
            .attach_tab(workspace_id, target_id, target_url.clone(), activate)
            .await?;
        if target_url != "about:blank" {
            let _ = self.navigate_tab(&browser_id, &target_url).await;
        }
        self.show_attached_tab(&browser_id, activate).await;
        Ok(browser_id)
    }

    /// Makes a tab of a page that another tab opened with `target="_blank"` or `window.open`.
    async fn adopt_opened_page(&mut self, params: &Value) {
        let field = |name: &str| params.pointer(&format!("/targetInfo/{name}")).and_then(Value::as_str);
        let (Some("page"), Some(target_id), Some(opener_id)) =
            (field("type"), field("targetId"), field("openerId"))
        else {
            return;
        };
        let Some(opener) = self.tabs.values().find(|t| t.target_id == opener_id) else {
            return;
        };
        let activate = !opener.agent_driven
            && self.active_browser_id.as_deref() == Some(opener.browser_id.as_str());
        let workspace_id = opener.workspace_id.clone();
        let url = field("url").unwrap_or("").to_owned();
        let Ok(browser_id) = self
            .attach_tab(workspace_id, target_id.to_owned(), url, activate)
            .await
        else {
            return;
        };
        // The page may have loaded before it was attached, and then no event tells.
        if let Some(sid) = self.tabs.get(&browser_id).map(|t| t.session_id.clone()) {
            let asked = self.cdp_call(
                Some(&sid),
                "Runtime.evaluate",
                json!({ "expression": "document.readyState !== 'complete'", "returnByValue": true }),
            );
            // A dialog of the page that opened this one can hold up both.
            let answer = tokio::time::timeout(PATIENCE, asked).await;
            let loading = answer
                .is_ok_and(|v| v.is_ok_and(|v| v.pointer("/result/value") == Some(&Value::Bool(true))));
            if let Some(tab) = self.tabs.get_mut(&browser_id) {
                tab.is_loading = loading;
            }
        }
        self.show_attached_tab(&browser_id, activate).await;
    }

    /// Attaches to a page of Chromium and lists it as a tab.
    async fn attach_tab(
        &mut self,
        workspace_id: String,
        target_id: String,
        target_url: String,
        activate: bool,
    ) -> Result<String, String> {
        let attached = self
            .cdp_call(
                None,
                "Target.attachToTarget",
                json!({ "targetId": target_id, "flatten": true }),
            )
            .await?;
        let session_id = attached
            .get("sessionId")
            .and_then(Value::as_str)
            .ok_or_else(|| "Chromium did not return sessionId".to_owned())?
            .to_owned();

        let _ = self.cdp_call(Some(&session_id), "Page.enable", json!({})).await;
        let _ = self
            .cdp_call(Some(&session_id), "Runtime.enable", json!({}))
            .await;
        let _ = self.cdp_call(Some(&session_id), "DOM.enable", json!({})).await;
        let _ = self.cdp_call(Some(&session_id), "Log.enable", json!({})).await;
        let _ = self.cdp_call(Some(&session_id), "Target.setAutoAttach", attach_to_frames()).await;
        let _ = self
            .cdp_call(
                Some(&session_id),
                "Emulation.setDeviceMetricsOverride",
                json!({
                    "width": DEFAULT_VIEWPORT_WIDTH,
                    "height": DEFAULT_VIEWPORT_HEIGHT,
                    "deviceScaleFactor": 1,
                    "mobile": false,
                }),
            )
            .await;

        let browser_id = new_uuid_v4();
        let tab = BrowserTab {
            browser_id: browser_id.clone(),
            workspace_id,
            target_id,
            session_id: session_id.clone(),
            url: target_url.clone(),
            title: String::new(),
            is_loading: target_url != "about:blank",
            error: None,
            can_go_back: false,
            can_go_forward: false,
            width: DEFAULT_VIEWPORT_WIDTH,
            height: DEFAULT_VIEWPORT_HEIGHT,
            dpr: 1.0,
            screencast_active: false,
            agent_driven: !activate,
            dialog: None,
            size_after_dialog: None,
            contexts: HashMap::new(),
            frames: Vec::new(),
            refs: HashMap::new(),
            console: VecDeque::new(),
            dialogs: VecDeque::new(),
        };
        self.session_to_browser
            .insert(session_id.clone(), browser_id.clone());
        self.tabs.insert(browser_id.clone(), tab);
        self.tab_order.push(browser_id.clone());
        if activate || self.active_browser_id.is_none() {
            self.active_browser_id = Some(browser_id.clone());
        }
        Ok(browser_id)
    }

    /// Reports a newly attached tab to the interface, and brings it to the front if `activate`.
    async fn show_attached_tab(&mut self, browser_id: &str, activate: bool) {
        self.refresh_tab_metadata(browser_id).await;
        if activate {
            self.set_screencasts(vec![browser_id.to_owned()]).await;
        }
        self.emit_tabs();
        if activate {
            self.emit(BrowserEvent::TabActivated(browser_id.to_owned()));
        }
        self.end_navigation(browser_id);
    }

    fn is_closing(&self, browser_id: &str) -> bool {
        self.closing.borrow().contains(browser_id)
    }

    async fn close_tab(&mut self, browser_id: &str) -> Result<(), String> {
        self.closing.send_modify(|ids| {
            ids.remove(browser_id);
        });
        let Some(tab) = self.forget_tab(browser_id) else {
            return Err("Browser tab not found".to_owned());
        };
        let _ = self
            .cdp_call(
                None,
                "Target.closeTarget",
                json!({ "targetId": tab.target_id }),
            )
            .await;
        Ok(())
    }

    /// Takes a tab off the list without closing its page.
    fn forget_tab(&mut self, browser_id: &str) -> Option<BrowserTab> {
        let tab = self.tabs.remove(browser_id)?;
        self.tab_order.retain(|id| id != browser_id);
        self.session_to_browser.retain(|_, id| id != browser_id);
        self.user_sessions.lock().unwrap().remove(&tab.session_id);
        if self.active_browser_id.as_deref() == Some(browser_id) {
            self.active_browser_id = self.tab_order.last().cloned();
        }
        self.screencast_browser_ids.remove(browser_id);
        self.emit_tabs();
        Some(tab)
    }

    async fn start_screencast_for(&mut self, browser_id: &str) {
        let Some(tab) = self.tabs.get_mut(browser_id) else {
            return;
        };
        let sid = tab.session_id.clone();
        let w = (tab.width as f32 * tab.dpr).ceil() as u32;
        let h = (tab.height as f32 * tab.dpr).ceil() as u32;
        tab.screencast_active = true;
        let _ = self
            .cdp_call(
                Some(&sid),
                "Page.startScreencast",
                json!({
                    "format": "png",
                    "maxWidth": w,
                    "maxHeight": h,
                    "everyNthFrame": 1,
                }),
            )
            .await;
    }

    async fn stop_screencast_for(&mut self, browser_id: &str) {
        if let Some(prev) = self.tabs.get_mut(browser_id)
            && prev.screencast_active
        {
            let sid = prev.session_id.clone();
            prev.screencast_active = false;
            let _ = self
                .cdp_call(Some(&sid), "Page.stopScreencast", json!({}))
                .await;
        }
    }

    async fn set_screencasts(&mut self, targets: Vec<String>) {
        let desired: HashSet<String> = targets.into_iter().collect();
        let to_stop: Vec<String> = self
            .screencast_browser_ids
            .iter()
            .filter(|id| !desired.contains(*id))
            .cloned()
            .collect();
        for id in to_stop {
            self.stop_screencast_for(&id).await;
            self.screencast_browser_ids.remove(&id);
        }
        let mut active = HashSet::with_capacity(desired.len());
        for id in desired {
            let already = self.tabs.get(&id).is_some_and(|t| t.screencast_active);
            if !already {
                self.start_screencast_for(&id).await;
            }
            if self.tabs.get(&id).is_some_and(|t| t.screencast_active) {
                active.insert(id);
            }
        }
        self.screencast_browser_ids = active;
    }

    async fn refresh_tab_metadata(&mut self, browser_id: &str) {
        let Some(sid) = self.tabs.get(browser_id).map(|t| t.session_id.clone()) else {
            return;
        };
        if let Ok(hist) = self
            .cdp_call(Some(&sid), "Page.getNavigationHistory", json!({}))
            .await
        {
            let current_idx = hist.get("currentIndex").and_then(Value::as_i64).unwrap_or(0);
            let entries = hist.get("entries").and_then(Value::as_array);
            if let Some(tab) = self.tabs.get_mut(browser_id) {
                if let Some(entries) = entries {
                    tab.can_go_back = current_idx > 0;
                    tab.can_go_forward = (current_idx as usize) + 1 < entries.len();
                    if let Some(cur) = entries.get(current_idx as usize) {
                        if let Some(u) = cur.get("url").and_then(Value::as_str)
                            && !u.is_empty()
                        {
                            tab.url = u.to_owned();
                        }
                        if let Some(title) = cur.get("title").and_then(Value::as_str)
                            && !title.is_empty()
                        {
                            tab.title = title.to_owned();
                        }
                    }
                }
            }
        }
        // A dialog of the page would hold this up, and its event waits behind this call.
        let asked = self.cdp_call(
            Some(&sid),
            "Runtime.evaluate",
            json!({
                "expression": "JSON.stringify({ url: location.href, title: document.title })",
                "returnByValue": true,
            }),
        );
        if let Ok(Ok(eval)) = tokio::time::timeout(PATIENCE, asked).await
            && let Some(raw) = eval.pointer("/result/value").and_then(Value::as_str)
            && let Ok(meta) = serde_json::from_str::<Value>(raw)
            && let Some(tab) = self.tabs.get_mut(browser_id)
        {
            if let Some(u) = meta.get("url").and_then(Value::as_str)
                && !u.is_empty()
            {
                tab.url = u.to_owned();
            }
            if let Some(title) = meta.get("title").and_then(Value::as_str) {
                tab.title = title.to_owned();
            }
        }
    }

    async fn wait_for_navigation_settle(
        &mut self,
        browser_id: &str,
        expect_non_blank: bool,
        max_wait: Duration,
    ) {
        let Some(sid) = self.tabs.get(browser_id).map(|t| t.session_id.clone()) else {
            return;
        };
        let deadline = tokio::time::Instant::now() + max_wait;
        loop {
            if let Ok(eval) = self
                .cdp_call(
                    Some(&sid),
                    "Runtime.evaluate",
                    json!({
                        "expression": "JSON.stringify({ href: location.href, state: document.readyState })",
                        "returnByValue": true,
                    }),
                )
                .await
                && let Some(raw) = eval.pointer("/result/value").and_then(Value::as_str)
                && let Ok(meta) = serde_json::from_str::<Value>(raw)
            {
                let href = meta.get("href").and_then(Value::as_str).unwrap_or("");
                let state = meta.get("state").and_then(Value::as_str).unwrap_or("");
                let committed = !expect_non_blank || (!href.is_empty() && href != "about:blank");
                if committed && (state == "complete" || state == "interactive") {
                    if let Some(tab) = self.tabs.get_mut(browser_id) {
                        tab.is_loading = state != "complete";
                    }
                    if state == "complete" {
                        break;
                    }
                }
            }
            if self.is_closing(browser_id) || tokio::time::Instant::now() >= deadline {
                break;
            }
            tokio::time::sleep(Duration::from_millis(60)).await;
        }
    }

    async fn navigate_tab(&mut self, browser_id: &str, url: &str) -> Result<String, String> {
        let sid = self
            .tabs
            .get(browser_id)
            .map(|t| t.session_id.clone())
            .ok_or_else(|| "Browser tab not found".to_owned())?;
        if let Some(tab) = self.tabs.get_mut(browser_id) {
            tab.refs.clear();
            tab.is_loading = true;
            tab.error = None;
            tab.url = url.to_owned();
        }
        self.emit_tabs();
        let failure = match self
            .cdp_call(Some(&sid), "Page.navigate", json!({ "url": url }))
            .await
        {
            Ok(res) => res
                .get("errorText")
                .and_then(Value::as_str)
                .filter(|err| !err.is_empty())
                .map(|err| format!("Navigation failed: {err}")),
            Err(err) => Some(err),
        };
        if let Some(err) = failure {
            if let Some(tab) = self.tabs.get_mut(browser_id) {
                tab.is_loading = false;
            }
            self.emit_tabs();
            // Events of the page before may still wait, and a loaded page clears the error.
            let _ = self.cdp_event_tx.send(CdpIncomingEvent {
                session_id: Some(sid),
                method: NAVIGATION_FAILED.to_owned(),
                params: json!(err),
            });
            return Err(err);
        }
        self.wait_for_navigation_settle(browser_id, url != "about:blank", Duration::from_secs(8))
            .await;
        self.refresh_tab_metadata(browser_id).await;
        self.emit_tabs();
        Ok(self
            .tabs
            .get(browser_id)
            .map(|t| t.url.clone())
            .unwrap_or_else(|| url.to_owned()))
    }

    async fn navigate_history(&mut self, browser_id: &str, delta: i64) -> Result<(), String> {
        let sid = self
            .tabs
            .get(browser_id)
            .map(|t| t.session_id.clone())
            .ok_or_else(|| "Browser tab not found".to_owned())?;
        let hist = self
            .cdp_call(Some(&sid), "Page.getNavigationHistory", json!({}))
            .await?;
        let current = hist.get("currentIndex").and_then(Value::as_i64).unwrap_or(0);
        let entries = hist
            .get("entries")
            .and_then(Value::as_array)
            .ok_or_else(|| "No navigation history".to_owned())?;
        let next_idx = current + delta;
        if next_idx < 0 || (next_idx as usize) >= entries.len() {
            return Ok(());
        }
        if let Some(entry_id) = entries[next_idx as usize].get("id").and_then(Value::as_i64) {
            if let Some(tab) = self.tabs.get_mut(browser_id) {
                tab.refs.clear();
                tab.is_loading = true;
            }
            let _ = self
                .cdp_call(
                    Some(&sid),
                    "Page.navigateToHistoryEntry",
                    json!({ "entryId": entry_id }),
                )
                .await?;
            self.wait_for_navigation_settle(browser_id, false, Duration::from_secs(5))
                .await;
            self.refresh_tab_metadata(browser_id).await;
            self.emit_tabs();
        }
        Ok(())
    }

    async fn reload_tab(&mut self, browser_id: &str) -> Result<(), String> {
        let sid = self
            .tabs
            .get(browser_id)
            .map(|t| t.session_id.clone())
            .ok_or_else(|| "Browser tab not found".to_owned())?;
        if let Some(tab) = self.tabs.get_mut(browser_id) {
            tab.refs.clear();
            tab.is_loading = true;
        }
        self.emit_tabs();
        self.cdp_call(Some(&sid), "Page.reload", json!({})).await?;
        self.wait_for_navigation_settle(browser_id, false, Duration::from_secs(6))
            .await;
        self.refresh_tab_metadata(browser_id).await;
        self.emit_tabs();
        Ok(())
    }

    async fn resize_tab(
        &mut self,
        browser_id: &str,
        width: u32,
        height: u32,
        dpr: f32,
    ) -> Result<(), String> {
        let width = width.clamp(240, 3840);
        let height = height.clamp(180, 2160);
        let dpr = dpr.clamp(1.0, 2.0);
        let tab = self
            .tabs
            .get(browser_id)
            .ok_or_else(|| "Browser tab not found".to_owned())?;
        if tab.width == width && tab.height == height && tab.dpr == dpr {
            return Ok(());
        }
        let sid = tab.session_id.clone();
        // Scale the captured viewport while keeping page layout and input in CSS pixels.
        self.cdp_call(
            Some(&sid),
            "Emulation.setDeviceMetricsOverride",
            json!({
                "width": width,
                "height": height,
                "deviceScaleFactor": dpr,
                "mobile": false,
                "viewport": {
                    "x": 0,
                    "y": 0,
                    "width": width,
                    "height": height,
                    "scale": dpr,
                },
            }),
        )
        .await?;
        if let Some(tab) = self.tabs.get_mut(browser_id) {
            tab.width = width;
            tab.height = height;
            tab.dpr = dpr;
        }
        if self.screencast_browser_ids.contains(browser_id) {
            self.stop_screencast_for(browser_id).await;
            self.start_screencast_for(browser_id).await;
        }
        self.emit_tabs();
        Ok(())
    }

    /// Handles the events that have arrived so far.
    async fn handle_queued_events(&mut self) {
        for _ in 0..self.cdp_event_rx.len() {
            if let Ok(event) = self.cdp_event_rx.try_recv() {
                self.handle_cdp_event(event).await;
            }
        }
    }

    async fn handle_cdp_event(&mut self, event: CdpIncomingEvent) {
        match event.method.as_str() {
            "Target.targetCreated" => return self.adopt_opened_page(&event.params).await,
            "Target.targetDestroyed" => {
                let target = event.params.get("targetId").and_then(Value::as_str);
                let closed = self.tabs.values().find(|t| Some(t.target_id.as_str()) == target);
                if let Some(id) = closed.map(|t| t.browser_id.clone()) {
                    self.forget_tab(&id);
                }
                return;
            }
            _ => {}
        }
        let Some(sid) = event.session_id.as_deref() else {
            return;
        };
        let Some(browser_id) = self.session_to_browser.get(sid).cloned() else {
            return;
        };
        match event.method.as_str() {
            // Frames of other sites have a process and a session of their own.
            "Target.attachedToTarget" => {
                let is_frame = event.params.pointer("/targetInfo/type").and_then(Value::as_str) == Some("iframe");
                if let Some(frame) = event.params.get("sessionId").and_then(Value::as_str).filter(|_| is_frame) {
                    self.session_to_browser.insert(frame.to_owned(), browser_id);
                    self.post(frame, "Runtime.enable", json!({}));
                    self.post(frame, "Target.setAutoAttach", attach_to_frames());
                }
            }
            "Target.detachedFromTarget" => {
                if let Some(frame) = event.params.get("sessionId").and_then(Value::as_str) {
                    self.session_to_browser.remove(frame);
                    if let Some(tab) = self.tabs.get_mut(&browser_id) {
                        tab.contexts.retain(|_, context| context.session_id != frame);
                    }
                }
            }
            "Runtime.executionContextCreated" => {
                let text = |path: &str| event.params.pointer(path).and_then(Value::as_str).map(ToOwned::to_owned);
                if event.params.pointer("/context/auxData/isDefault") == Some(&Value::Bool(true))
                    && let Some(frame_id) = text("/context/auxData/frameId")
                    && let Some(context_id) = text("/context/uniqueId")
                    && let Some(tab) = self.tabs.get_mut(&browser_id)
                {
                    tab.contexts.insert(frame_id, FrameContext { session_id: sid.to_owned(), context_id });
                }
            }
            "Runtime.executionContextDestroyed" => {
                let gone = event.params.get("executionContextUniqueId").and_then(Value::as_str);
                if let Some(tab) = self.tabs.get_mut(&browser_id) {
                    tab.contexts.retain(|_, context| Some(context.context_id.as_str()) != gone);
                }
            }
            "Runtime.executionContextsCleared" => {
                if let Some(tab) = self.tabs.get_mut(&browser_id) {
                    tab.contexts.retain(|_, context| context.session_id != sid);
                }
            }
            "Page.javascriptDialogClosed" => {
                if let Some(tab) = self.tabs.get_mut(&browser_id)
                    && tab.dialog.take().is_some()
                {
                    self.emit_tabs();
                }
            }
            "Page.screencastFrame" => {
                let frame_session_id = event.params.get("sessionId").and_then(Value::as_i64);
                if let Some(ack_id) = frame_session_id {
                    let sid_owned = sid.to_owned();
                    let _ = self
                        .cdp_call(
                            Some(&sid_owned),
                            "Page.screencastFrameAck",
                            json!({ "sessionId": ack_id }),
                        )
                        .await;
                }
                if let Some(b64) = event.params.get("data").and_then(Value::as_str)
                    && let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(b64)
                    && let Ok(img) = image::load_from_memory(&bytes)
                {
                    let rgba = img.to_rgba8();
                    let (w, h) = rgba.dimensions();
                    self.emit(BrowserEvent::Frame(BrowserFrame {
                        browser_id,
                        width: w as usize,
                        height: h as usize,
                        rgba: rgba.into_raw(),
                    }));
                }
            }
            "Page.frameNavigated" => {
                if event.params.pointer("/frame/parentId").is_none()
                    && let Some(url) = event.params.pointer("/frame/url").and_then(Value::as_str)
                    && let Some(tab) = self.tabs.get_mut(&browser_id)
                {
                    // The refs stay: this may come after a snapshot of the new page, and the
                    // page itself refuses refs of the one before.
                    tab.url = url.to_owned();
                    // Chromium's own page about a failure names the address it could not reach.
                    if event.params.pointer("/frame/unreachableUrl").is_none() {
                        tab.error = None;
                    }
                    self.emit_tabs();
                }
            }
            NAVIGATION_FAILED => {
                if let Some(tab) = self.tabs.get_mut(&browser_id) {
                    tab.error = event.params.as_str().map(ToOwned::to_owned);
                    self.emit_tabs();
                }
            }
            "Page.frameStartedLoading" => {
                if let Some(tab) = self.tabs.get_mut(&browser_id) {
                    tab.is_loading = true;
                    self.emit_tabs();
                }
            }
            "Page.loadEventFired" | "Page.frameStoppedLoading" => {
                if let Some(tab) = self.tabs.get_mut(&browser_id) {
                    tab.is_loading = false;
                }
                self.refresh_tab_metadata(&browser_id).await;
                self.emit_tabs();
            }
            "Page.javascriptDialogOpening" => {
                let dtype = event
                    .params
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("alert")
                    .to_owned();
                let message = event
                    .params
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let default_value = event
                    .params
                    .get("defaultPrompt")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned);
                if event.params.get("answered").is_none() {
                    if let Some(tab) = self.tabs.get_mut(&browser_id) {
                        let default_text = default_value.unwrap_or_default();
                        tab.dialog = Some(PageDialog { kind: dtype, message, default_text });
                        self.emit_tabs();
                    }
                    return;
                }
                let accept = accepts_dialog(&dtype);
                if dtype == "alert" && self.tabs.get(&browser_id).is_some_and(|tab| !tab.agent_driven) {
                    self.emit(BrowserEvent::Alert(message.clone()));
                }
                if let Some(tab) = self.tabs.get_mut(&browser_id) {
                    if tab.dialogs.len() >= MAX_DIALOG_EVENTS {
                        tab.dialogs.pop_front();
                    }
                    tab.dialogs.push_back(DialogEvent {
                        dialog_type: dtype,
                        message,
                        default_value,
                        action: if accept { "accepted" } else { "dismissed" }.to_owned(),
                        timestamp: now_millis_f64(),
                    });
                }
            }
            "Runtime.consoleAPICalled" => {
                let level = event
                    .params
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("log")
                    .to_owned();
                let message = event
                    .params
                    .get("args")
                    .and_then(Value::as_array)
                    .map(|args| {
                        args.iter()
                            .map(|arg| {
                                if let Some(s) = arg.get("value").and_then(Value::as_str) {
                                    s.to_owned()
                                } else if let Some(v) = arg.get("value") {
                                    v.to_string()
                                } else if let Some(d) =
                                    arg.get("description").and_then(Value::as_str)
                                {
                                    d.to_owned()
                                } else {
                                    arg.get("type")
                                        .and_then(Value::as_str)
                                        .unwrap_or("")
                                        .to_owned()
                                }
                            })
                            .collect::<Vec<_>>()
                            .join(" ")
                    })
                    .unwrap_or_default();
                let source = event
                    .params
                    .pointer("/stackTrace/callFrames/0/url")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned);
                let line = event
                    .params
                    .pointer("/stackTrace/callFrames/0/lineNumber")
                    .and_then(Value::as_i64);
                if let Some(tab) = self.tabs.get_mut(&browser_id) {
                    if tab.console.len() >= MAX_CONSOLE_LOGS {
                        tab.console.pop_front();
                    }
                    tab.console.push_back(ConsoleEntry {
                        level,
                        message,
                        source,
                        line,
                        timestamp: now_millis_f64(),
                    });
                }
            }
            "Log.entryAdded" => {
                if let Some(entry) = event.params.get("entry")
                    && let Some(tab) = self.tabs.get_mut(&browser_id)
                {
                    if tab.console.len() >= MAX_CONSOLE_LOGS {
                        tab.console.pop_front();
                    }
                    tab.console.push_back(ConsoleEntry {
                        level: entry
                            .get("level")
                            .and_then(Value::as_str)
                            .unwrap_or("info")
                            .to_owned(),
                        message: entry
                            .get("text")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned(),
                        source: entry
                            .get("url")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned),
                        line: entry.get("lineNumber").and_then(Value::as_i64),
                        timestamp: now_millis_f64(),
                    });
                }
            }
            _ => {}
        }
    }

    // -----------------------------------------------------------------------
    // Paseo MCP Browser Automation execution (all 22 commands)
    // -----------------------------------------------------------------------

    async fn execute_automation(
        &mut self,
        request: Value,
        fallback_workspace_id: Option<String>,
    ) -> Value {
        let request_id = request
            .get("requestId")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_owned();
        let workspace_id = request
            .get("workspaceId")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let cwd = request
            .get("cwd")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let Some(cmd_obj) = request.get("command") else {
            return error_payload(
                &request_id,
                "browser_unknown_error",
                "Missing browser command",
                false,
                Vec::new(),
            );
        };
        let command_name = cmd_obj
            .get("command")
            .and_then(Value::as_str)
            .unwrap_or("");
        let args = cmd_obj.get("args").cloned().unwrap_or_else(|| json!({}));

        match command_name {
            "list_tabs" => {
                let tabs: Vec<Value> = self
                    .tab_order
                    .iter()
                    .filter_map(|id| self.tabs.get(id))
                    .filter(|tab| {
                        workspace_id
                            .as_deref()
                            .is_none_or(|ws| tab.workspace_id == ws || tab.workspace_id.is_empty())
                    })
                    .map(|tab| {
                        let mut item = json!({
                            "browserId": tab.browser_id,
                            "url": tab.url,
                            "title": tab.title,
                            "isActive": self.active_browser_id.as_deref() == Some(tab.browser_id.as_str()),
                            "isLoading": tab.is_loading,
                            "canGoBack": tab.can_go_back,
                            "canGoForward": tab.can_go_forward,
                        });
                        if !tab.workspace_id.is_empty() {
                            item["workspaceId"] = json!(tab.workspace_id);
                        }
                        item
                    })
                    .collect();
                ok_payload(
                    &request_id,
                    json!({ "command": "list_tabs", "tabs": tabs }),
                    Vec::new(),
                )
            }
            "new_tab" => {
                let ws = workspace_id
                    .or(fallback_workspace_id)
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "default".to_owned());
                let url = args
                    .get("url")
                    .and_then(Value::as_str)
                    .unwrap_or("about:blank")
                    .to_owned();
                match self.open_tab(ws.clone(), url.clone(), false).await {
                    Ok(browser_id) => {
                        self.handle_queued_events().await;
                        let actual_url = self
                            .tabs
                            .get(&browser_id)
                            .map(|t| t.url.clone())
                            .filter(|u| !u.is_empty())
                            .unwrap_or(url);
                        let dialogs = self
                            .tabs
                            .get_mut(&browser_id)
                            .map(BrowserTab::take_dialogs)
                            .unwrap_or_default();
                        ok_payload(
                            &request_id,
                            json!({
                                "command": "new_tab",
                                "browserId": browser_id,
                                "workspaceId": ws,
                                "url": actual_url,
                            }),
                            dialogs,
                        )
                    }
                    Err(err) => error_payload(
                        &request_id,
                        "browser_unknown_error",
                        &err,
                        false,
                        Vec::new(),
                    ),
                }
            }
            _ => {
                let Some(browser_id) = args
                    .get("browserId")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned)
                else {
                    return error_payload(
                        &request_id,
                        "browser_tab_not_found",
                        "Missing browserId",
                        false,
                        Vec::new(),
                    );
                };
                if !self.tabs.contains_key(&browser_id) {
                    return error_payload(
                        &request_id,
                        "browser_tab_not_found",
                        "Browser tab not found in hexu.",
                        false,
                        Vec::new(),
                    );
                }
                let question = self.tabs.get(&browser_id).and_then(|tab| tab.dialog.as_ref());
                if let Some(question) = question.filter(|_| command_name != "close_tab") {
                    let message = format!(
                        "The page asks the user a question, and does nothing until they answer: {:?}",
                        question.message
                    );
                    return error_payload(&request_id, "browser_denied", &message, true, Vec::new());
                }
                self.ask_user(&browser_id, false);
                if let Some(tab) = self.tabs.get_mut(&browser_id) {
                    tab.agent_driven = true;
                }
                let result = self
                    .execute_tab_command(command_name, &browser_id, &args, cwd.as_deref())
                    .await;
                // Dialogs the command opened belong in its own answer.
                self.handle_queued_events().await;
                let dialogs = self
                    .tabs
                    .get_mut(&browser_id)
                    .map(BrowserTab::take_dialogs)
                    .unwrap_or_default();
                match result {
                    Ok(val) => ok_payload(&request_id, val, dialogs),
                    Err((code, msg, retryable)) => {
                        error_payload(&request_id, code, &msg, retryable, dialogs)
                    }
                }
            }
        }
    }

    async fn execute_tab_command(
        &mut self,
        command: &str,
        browser_id: &str,
        args: &Value,
        cwd: Option<&str>,
    ) -> Result<Value, (&'static str, String, bool)> {
        let sid = self
            .tabs
            .get(browser_id)
            .map(|t| t.session_id.clone())
            .ok_or(("browser_tab_not_found", "Browser tab not found".into(), false))?;

        match command {
            "snapshot" => {
                self.refresh_tab_metadata(browser_id).await;
                let (rendered, truncated, stats) = self.snapshot(browser_id).await?;
                let (url, title, ws_id) = {
                    let tab = self
                        .tabs
                        .get(browser_id)
                        .ok_or(("browser_tab_closed", "Browser tab closed".into(), false))?;
                    (tab.url.clone(), tab.title.clone(), tab.workspace_id.clone())
                };
                let mut res = json!({
                    "command": "snapshot",
                    "browserId": browser_id,
                    "url": url,
                    "title": title,
                    "format": "aria-yaml",
                    "snapshot": rendered,
                    "truncated": truncated,
                    "stats": stats,
                });
                if !ws_id.is_empty() {
                    res["workspaceId"] = json!(ws_id);
                }
                Ok(res)
            }
            "click" => {
                let ref_id = args.get("ref").and_then(Value::as_str).unwrap_or("");
                let button = args.get("button").and_then(Value::as_str).unwrap_or("left");
                let double_click = args
                    .get("doubleClick")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let modifiers = parse_modifier_mask(args.get("modifiers"));
                let (x, y) = self.resolve_ref_center(browser_id, ref_id).await?;
                self.dispatch_cdp_mouse(
                    &sid, "mouseMoved", x, y, "none", 0, modifiers, 0.0, 0.0,
                )
                .await?;
                self.dispatch_cdp_mouse(
                    &sid, "mousePressed", x, y, button, 1, modifiers, 0.0, 0.0,
                )
                .await?;
                self.dispatch_cdp_mouse(
                    &sid, "mouseReleased", x, y, button, 1, modifiers, 0.0, 0.0,
                )
                .await?;
                if double_click {
                    self.dispatch_cdp_mouse(
                        &sid, "mousePressed", x, y, button, 2, modifiers, 0.0, 0.0,
                    )
                    .await?;
                    self.dispatch_cdp_mouse(
                        &sid, "mouseReleased", x, y, button, 2, modifiers, 0.0, 0.0,
                    )
                    .await?;
                }
                Ok(json!({
                    "command": "click",
                    "browserId": browser_id,
                    "ref": ref_id,
                    "x": x,
                    "y": y,
                }))
            }
            "hover" => {
                let ref_id = args.get("ref").and_then(Value::as_str).unwrap_or("");
                let (x, y) = self.resolve_ref_center(browser_id, ref_id).await?;
                self.dispatch_cdp_mouse(&sid, "mouseMoved", x, y, "none", 0, 0, 0.0, 0.0)
                    .await?;
                Ok(json!({
                    "command": "hover",
                    "browserId": browser_id,
                    "ref": ref_id,
                    "x": x,
                    "y": y,
                }))
            }
            "drag" => {
                let src_ref = args.get("sourceRef").and_then(Value::as_str).unwrap_or("");
                let dst_ref = args.get("targetRef").and_then(Value::as_str).unwrap_or("");
                let (sx, sy) = self.resolve_ref_center(browser_id, src_ref).await?;
                let (tx, ty) = self.resolve_ref_center(browser_id, dst_ref).await?;
                self.dispatch_cdp_mouse(&sid, "mouseMoved", sx, sy, "none", 0, 0, 0.0, 0.0)
                    .await?;
                self.dispatch_cdp_mouse(&sid, "mousePressed", sx, sy, "left", 1, 0, 0.0, 0.0)
                    .await?;
                for step in 1..=5 {
                    let frac = f64::from(step) / 5.0;
                    let mx = sx + (tx - sx) * frac;
                    let my = sy + (ty - sy) * frac;
                    self.dispatch_cdp_mouse(&sid, "mouseMoved", mx, my, "left", 0, 0, 0.0, 0.0)
                        .await?;
                }
                self.dispatch_cdp_mouse(&sid, "mouseReleased", tx, ty, "left", 1, 0, 0.0, 0.0)
                    .await?;
                Ok(json!({
                    "command": "drag",
                    "browserId": browser_id,
                    "sourceRef": src_ref,
                    "targetRef": dst_ref,
                    "sourceX": sx,
                    "sourceY": sy,
                    "targetX": tx,
                    "targetY": ty,
                }))
            }
            "fill" => {
                let ref_id = args.get("ref").and_then(Value::as_str).unwrap_or("");
                let value = args.get("value").and_then(Value::as_str).unwrap_or("");
                let target = self.lookup_ref(browser_id, ref_id)?;
                let script = build_fill_script(ref_id, &target.fingerprint, value);
                self.eval_ref_action(browser_id, target.frame, &script).await?;
                Ok(json!({
                    "command": "fill",
                    "browserId": browser_id,
                    "ref": ref_id,
                }))
            }
            "select" => {
                let ref_id = args.get("ref").and_then(Value::as_str).unwrap_or("");
                let value = args.get("value").and_then(Value::as_str).unwrap_or("");
                let target = self.lookup_ref(browser_id, ref_id)?;
                let script = build_select_script(ref_id, &target.fingerprint, value);
                self.eval_ref_action(browser_id, target.frame, &script).await?;
                Ok(json!({
                    "command": "select",
                    "browserId": browser_id,
                    "ref": ref_id,
                    "value": value,
                }))
            }
            "type" => {
                let ref_id = args.get("ref").and_then(Value::as_str);
                let text = args.get("text").and_then(Value::as_str).unwrap_or("");
                let mut coords = None;
                if let Some(r) = ref_id {
                    let (x, y) = self.resolve_ref_center(browser_id, r).await?;
                    self.dispatch_cdp_mouse(&sid, "mousePressed", x, y, "left", 1, 0, 0.0, 0.0)
                        .await?;
                    self.dispatch_cdp_mouse(&sid, "mouseReleased", x, y, "left", 1, 0, 0.0, 0.0)
                        .await?;
                    coords = Some((x, y));
                }
                self.cdp_call(Some(&sid), "Input.insertText", json!({ "text": text }))
                    .await
                    .map_err(|e| ("browser_unknown_error", e, false))?;
                let mut res = json!({ "command": "type", "browserId": browser_id });
                if let Some(r) = ref_id {
                    res["ref"] = json!(r);
                }
                if let Some((x, y)) = coords {
                    res["x"] = json!(x);
                    res["y"] = json!(y);
                }
                Ok(res)
            }
            "keypress" => {
                let ref_id = args.get("ref").and_then(Value::as_str);
                let key_spec = args.get("key").and_then(Value::as_str).unwrap_or("");
                let mut coords = None;
                if let Some(r) = ref_id {
                    let (x, y) = self.resolve_ref_center(browser_id, r).await?;
                    self.dispatch_cdp_mouse(&sid, "mousePressed", x, y, "left", 1, 0, 0.0, 0.0)
                        .await?;
                    self.dispatch_cdp_mouse(&sid, "mouseReleased", x, y, "left", 1, 0, 0.0, 0.0)
                        .await?;
                    coords = Some((x, y));
                }
                let parsed = parse_key_spec(key_spec);
                self.dispatch_cdp_key(
                    &sid,
                    "rawKeyDown",
                    &parsed.key,
                    &parsed.code,
                    parsed.key_code,
                    parsed.text.as_deref(),
                    parsed.modifiers,
                )
                .await?;
                if let Some(ref txt) = parsed.text
                    && (parsed.modifiers & (2 | 4)) == 0
                {
                    self.dispatch_cdp_key(
                        &sid,
                        "char",
                        &parsed.key,
                        &parsed.code,
                        parsed.key_code,
                        Some(txt.as_str()),
                        parsed.modifiers,
                    )
                    .await?;
                }
                self.dispatch_cdp_key(
                    &sid,
                    "keyUp",
                    &parsed.key,
                    &parsed.code,
                    parsed.key_code,
                    None,
                    parsed.modifiers,
                )
                .await?;
                let mut res = json!({
                    "command": "keypress",
                    "browserId": browser_id,
                    "key": key_spec,
                });
                if let Some(r) = ref_id {
                    res["ref"] = json!(r);
                }
                if let Some((x, y)) = coords {
                    res["x"] = json!(x);
                    res["y"] = json!(y);
                }
                Ok(res)
            }
            "wait" => {
                let text = args.get("text").and_then(Value::as_str);
                let url_pattern = args.get("url").and_then(Value::as_str);
                let timeout_ms = args
                    .get("timeoutMs")
                    .and_then(Value::as_u64)
                    .unwrap_or(10_000)
                    .clamp(100, 30_000);
                let deadline = tokio::time::Instant::now() + Duration::from_millis(timeout_ms);
                loop {
                    self.handle_queued_events().await;
                    if let Some(needle) = text {
                        let expr = format!(
                            "(document.body?.innerText || document.documentElement?.textContent || '').includes({})",
                            serde_json::to_string(needle).unwrap_or_else(|_| "\"\"".into())
                        );
                        if self
                            .cdp_call(
                                Some(&sid),
                                "Runtime.evaluate",
                                json!({ "expression": expr, "returnByValue": true }),
                            )
                            .await
                            .is_ok_and(|eval| eval.pointer("/result/value") == Some(&Value::Bool(true)))
                            || self.a_frame_shows(browser_id, needle).await
                        {
                            return Ok(json!({
                                "command": "wait",
                                "browserId": browser_id,
                                "matched": "text",
                            }));
                        }
                    } else if let Some(needle) = url_pattern {
                        let expr = format!(
                            "window.location.href.includes({})",
                            serde_json::to_string(needle).unwrap_or_else(|_| "\"\"".into())
                        );
                        if let Ok(eval) = self
                            .cdp_call(
                                Some(&sid),
                                "Runtime.evaluate",
                                json!({ "expression": expr, "returnByValue": true }),
                            )
                            .await
                            && eval.pointer("/result/value") == Some(&Value::Bool(true))
                        {
                            return Ok(json!({
                                "command": "wait",
                                "browserId": browser_id,
                                "matched": "url",
                            }));
                        }
                    } else {
                        return Err((
                            "browser_unknown_error",
                            "browser_wait requires text or url".into(),
                            false,
                        ));
                    }
                    if self.is_closing(browser_id) {
                        return Err(("browser_tab_closed", "Browser tab closed".into(), false));
                    }
                    if tokio::time::Instant::now() >= deadline {
                        return Err((
                            "browser_timeout",
                            format!("Timed out after {timeout_ms} ms waiting for condition."),
                            true,
                        ));
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
            "navigate" => {
                let url = args.get("url").and_then(Value::as_str).unwrap_or("");
                let final_url = self
                    .navigate_tab(browser_id, url)
                    .await
                    .map_err(|e| ("browser_unknown_error", e, false))?;
                Ok(json!({
                    "command": "navigate",
                    "browserId": browser_id,
                    "url": final_url,
                }))
            }
            "back" => {
                self.navigate_history(browser_id, -1)
                    .await
                    .map_err(|e| ("browser_unknown_error", e, false))?;
                Ok(json!({ "command": "back", "browserId": browser_id }))
            }
            "forward" => {
                self.navigate_history(browser_id, 1)
                    .await
                    .map_err(|e| ("browser_unknown_error", e, false))?;
                Ok(json!({ "command": "forward", "browserId": browser_id }))
            }
            "reload" => {
                self.reload_tab(browser_id)
                    .await
                    .map_err(|e| ("browser_unknown_error", e, false))?;
                Ok(json!({ "command": "reload", "browserId": browser_id }))
            }
            "screenshot" => {
                let full_page = args
                    .get("fullPage")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let res = self
                    .cdp_call(
                        Some(&sid),
                        "Page.captureScreenshot",
                        json!({
                            "format": "png",
                            "captureBeyondViewport": full_page,
                            "fromSurface": true,
                        }),
                    )
                    .await
                    .map_err(|e| ("screenshot_no_frame", e, true))?;
                let data_b64 = res
                    .get("data")
                    .and_then(Value::as_str)
                    .ok_or(("screenshot_no_frame", "Screenshot returned no image".into(), true))?;
                let (width, height) = png_dimensions_from_b64(data_b64).unwrap_or_else(|| {
                    self.tabs
                        .get(browser_id)
                        .map(|t| (t.width, t.height))
                        .unwrap_or((DEFAULT_VIEWPORT_WIDTH, DEFAULT_VIEWPORT_HEIGHT))
                });
                Ok(json!({
                    "command": "screenshot",
                    "browserId": browser_id,
                    "mimeType": "image/png",
                    "dataBase64": data_b64,
                    "width": width,
                    "height": height,
                }))
            }
            "upload" => {
                let ref_id = args.get("ref").and_then(Value::as_str).unwrap_or("");
                let raw_paths: Vec<String> = args
                    .get("filePaths")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(ToOwned::to_owned)
                            .collect()
                    })
                    .unwrap_or_default();
                let resolved_paths = resolve_upload_paths(&raw_paths, cwd)
                    .map_err(|e| ("browser_denied", e, false))?;
                let target = self.lookup_ref(browser_id, ref_id)?;
                let sid = self.session_of(browser_id, target.frame).unwrap_or(sid);
                let expr = format!(
                    "(() => {{ const r = window.__PASEO_BROWSER_AUTOMATION__?.resolve({}, {}); return r?.ok ? r.element : null; }})()",
                    serde_json::to_string(ref_id).unwrap_or_else(|_| "\"\"".into()),
                    target.fingerprint,
                );
                let eval = self
                    .evaluate_in(browser_id, target.frame, &expr, json!({}))
                    .await
                    .map_err(|e| ("browser_unknown_error", e, false))?;
                let object_id = eval
                    .pointer("/result/objectId")
                    .and_then(Value::as_str)
                    .ok_or((
                        "browser_stale_ref",
                        format!("Upload ref {ref_id} is stale; call browser_snapshot again."),
                        false,
                    ))?;
                let described = self
                    .cdp_call(
                        Some(&sid),
                        "DOM.describeNode",
                        json!({ "objectId": object_id }),
                    )
                    .await
                    .map_err(|e| ("browser_unknown_error", e, false))?;
                let backend_node_id = described
                    .pointer("/node/backendNodeId")
                    .and_then(Value::as_i64)
                    .ok_or(("browser_unknown_error", "Could not describe upload node".into(), false))?;
                self.cdp_call(
                    Some(&sid),
                    "DOM.setFileInputFiles",
                    json!({ "backendNodeId": backend_node_id, "files": resolved_paths }),
                )
                .await
                .map_err(|e| ("browser_unknown_error", e, false))?;
                Ok(json!({
                    "command": "upload",
                    "browserId": browser_id,
                    "ref": ref_id,
                    "filePaths": resolved_paths,
                }))
            }
            "logs" => {
                let max_entries = args
                    .get("maxEntries")
                    .and_then(Value::as_u64)
                    .unwrap_or(50)
                    .clamp(1, 200) as usize;
                let console: Vec<Value> = self
                    .tabs
                    .get(browser_id)
                    .map(|tab| {
                        let start = tab.console.len().saturating_sub(max_entries);
                        tab.console
                            .iter()
                            .skip(start)
                            .map(|entry| {
                                let mut v = json!({
                                    "level": entry.level,
                                    "message": entry.message,
                                    "timestamp": entry.timestamp,
                                });
                                if let Some(ref src) = entry.source {
                                    v["source"] = json!(src);
                                }
                                if let Some(line) = entry.line {
                                    v["line"] = json!(line);
                                }
                                v
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let net_script = format!(
                    "JSON.stringify(performance.getEntriesByType('resource').slice(-{max_entries}).map(e => ({{ url: e.name, type: e.initiatorType || undefined, startTime: e.startTime, duration: e.duration, transferSize: typeof e.transferSize === 'number' ? e.transferSize : undefined }})))"
                );
                let network: Vec<Value> = self
                    .cdp_call(
                        Some(&sid),
                        "Runtime.evaluate",
                        json!({ "expression": net_script, "returnByValue": true }),
                    )
                    .await
                    .ok()
                    .and_then(|v| v.pointer("/result/value").and_then(Value::as_str).map(ToOwned::to_owned))
                    .and_then(|raw| serde_json::from_str::<Vec<Value>>(&raw).ok())
                    .unwrap_or_default();
                Ok(json!({
                    "command": "logs",
                    "browserId": browser_id,
                    "console": console,
                    "network": network,
                }))
            }
            "evaluate" => {
                let function_src = args.get("function").and_then(Value::as_str).unwrap_or("");
                let ref_id = args.get("ref").and_then(Value::as_str);
                let target = ref_id.map(|r| self.lookup_ref(browser_id, r)).transpose()?;
                let element = ref_id.zip(target.as_ref().map(|target| &target.fingerprint));
                let script = build_evaluate_script(function_src, element);
                let eval = self
                    .evaluate_in(
                        browser_id,
                        target.and_then(|target| target.frame),
                        &script,
                        json!({ "returnByValue": true, "awaitPromise": true }),
                    )
                    .await
                    .map_err(|e| ("browser_unknown_error", e, false))?;
                if let Some(exc) = eval.get("exceptionDetails") {
                    let msg = exc
                        .pointer("/exception/description")
                        .or_else(|| exc.get("text"))
                        .and_then(Value::as_str)
                        .unwrap_or("Evaluation threw an exception")
                        .to_owned();
                    return Err(("browser_unknown_error", msg, false));
                }
                let raw = eval
                    .pointer("/result/value")
                    .and_then(Value::as_str)
                    .unwrap_or("{}");
                let parsed: Value = serde_json::from_str(raw).unwrap_or_else(|_| json!({}));
                if parsed.get("staleRef") == Some(&Value::Bool(true)) {
                    return Err((
                        "browser_stale_ref",
                        "Element ref is stale; call browser_snapshot again.".into(),
                        false,
                    ));
                }
                if let Some(err) = parsed.get("error").and_then(Value::as_str) {
                    return Err(("browser_unknown_error", err.to_owned(), false));
                }
                let raw_json = parsed
                    .get("resultJson")
                    .and_then(Value::as_str)
                    .unwrap_or("null");
                let (result_json, truncated) = if raw_json.len() > MAX_EVALUATE_RESULT_LEN {
                    let preview: String = raw_json.chars().take(MAX_EVALUATE_PREVIEW_LEN).collect();
                    (serde_json::to_string(&preview).unwrap_or_else(|_| "\"\"".into()), true)
                } else {
                    (raw_json.to_owned(), false)
                };
                Ok(json!({
                    "command": "evaluate",
                    "browserId": browser_id,
                    "resultJson": result_json,
                    "truncated": truncated,
                }))
            }
            "scroll" => {
                let ref_id = args.get("ref").and_then(Value::as_str);
                let delta_x = args.get("deltaX").and_then(Value::as_f64).unwrap_or(0.0);
                let delta_y = args.get("deltaY").and_then(Value::as_f64).unwrap_or(0.0);
                let (x, y) = if let Some(r) = ref_id {
                    self.resolve_ref_center(browser_id, r).await?
                } else {
                    let tab = self.tabs.get(browser_id).unwrap();
                    (f64::from(tab.width) * 0.5, f64::from(tab.height) * 0.5)
                };
                self.dispatch_cdp_mouse(&sid, "mouseWheel", x, y, "none", 0, 0, delta_x, delta_y)
                    .await?;
                let mut res = json!({
                    "command": "scroll",
                    "browserId": browser_id,
                    "deltaX": delta_x,
                    "deltaY": delta_y,
                    "x": x,
                    "y": y,
                });
                if let Some(r) = ref_id {
                    res["ref"] = json!(r);
                }
                Ok(res)
            }
            "resize" => {
                let width = args
                    .get("width")
                    .and_then(Value::as_u64)
                    .unwrap_or(u64::from(DEFAULT_VIEWPORT_WIDTH)) as u32;
                let height = args
                    .get("height")
                    .and_then(Value::as_u64)
                    .unwrap_or(u64::from(DEFAULT_VIEWPORT_HEIGHT)) as u32;
                self.resize_tab(browser_id, width, height, 1.0)
                    .await
                    .map_err(|e| ("browser_unknown_error", e, false))?;
                Ok(json!({
                    "command": "resize",
                    "browserId": browser_id,
                    "width": width,
                    "height": height,
                }))
            }
            "close_tab" => {
                self.close_tab(browser_id)
                    .await
                    .map_err(|e| ("browser_tab_not_found", e, false))?;
                Ok(json!({ "command": "close_tab", "browserId": browser_id }))
            }
            other => Err((
                "browser_unsupported",
                format!("Unsupported browser command: {other}"),
                false,
            )),
        }
    }

    fn lookup_ref(
        &self,
        browser_id: &str,
        ref_id: &str,
    ) -> Result<ElementRef, (&'static str, String, bool)> {
        self.tabs
            .get(browser_id)
            .and_then(|t| t.refs.get(ref_id))
            .cloned()
            .ok_or((
                "browser_stale_ref",
                format!("Unknown or stale element ref {ref_id}; call browser_snapshot first."),
                false,
            ))
    }

    /// The session that runs the scripts of the page, or of one of its frames.
    fn session_of(&self, browser_id: &str, frame: Option<usize>) -> Option<String> {
        let tab = self.tabs.get(browser_id)?;
        match frame {
            Some(frame) => tab.frames.get(frame).map(|frame| frame.context.session_id.clone()),
            None => Some(tab.session_id.clone()),
        }
    }

    /// Runs a script in the page, or in one of the frames of the last snapshot.
    async fn evaluate_in(
        &mut self,
        browser_id: &str,
        frame: Option<usize>,
        expression: &str,
        mut params: Value,
    ) -> Result<Value, String> {
        let sid = self.session_of(browser_id, frame).ok_or("The frame is gone")?;
        params["expression"] = json!(expression);
        if let Some(frame) = frame {
            params["uniqueContextId"] = json!(self.tabs[browser_id].frames[frame].context.context_id);
        }
        self.cdp_call(Some(&sid), "Runtime.evaluate", params).await
    }

    /// Reads the page and the frames in it, and remembers the elements that commands can name.
    async fn snapshot(
        &mut self,
        browser_id: &str,
    ) -> Result<(String, bool, Value), (&'static str, String, bool)> {
        if let Some(tab) = self.tabs.get_mut(browser_id) {
            tab.frames.clear();
            tab.refs.clear();
        }
        let mut budget = json!({ "nodes": 1500, "refs": 500, "text": 80_000, "firstRef": 0 });
        let page = self
            .snapshot_document(browser_id, None, &budget)
            .await
            .map_err(|e| ("browser_unknown_error", e, false))?;
        // The document of `frames[i]` is `documents[i + 1]`.
        budget = page.get("budget").cloned().unwrap_or(budget);
        let mut documents = vec![page];
        let patience = tokio::time::Instant::now() + PATIENCE;
        let deadline = tokio::time::Instant::now() + FRAMES_PATIENCE;
        let mut next = 0;
        while next < documents.len() {
            let parent = next.checked_sub(1);
            let count = documents[next].get("frames").and_then(Value::as_u64).unwrap_or(0);
            for index in 0..count as usize {
                if documents.len() > MAX_FRAMES || tokio::time::Instant::now() >= deadline {
                    break;
                }
                let Some(context) = self.frame_context(browser_id, parent, index, patience).await else {
                    continue;
                };
                let Some(tab) = self.tabs.get_mut(browser_id) else { break };
                tab.frames.push(SnapshotFrame { context, parent, index });
                let frame = tab.frames.len() - 1;
                let read = self.snapshot_document(browser_id, Some(frame), &budget);
                match tokio::time::timeout(PATIENCE, read).await {
                    Ok(Ok(document)) => {
                        budget = document.get("budget").cloned().unwrap_or(budget);
                        documents.push(document);
                    }
                    _ => {
                        if let Some(tab) = self.tabs.get_mut(browser_id) {
                            tab.frames.pop();
                        }
                    }
                }
            }
            next += 1;
        }
        let tab = self
            .tabs
            .get_mut(browser_id)
            .ok_or(("browser_tab_closed", "Browser tab closed".to_owned(), false))?;
        for (i, document) in documents.iter().enumerate() {
            for found in document.get("refs").and_then(Value::as_array).into_iter().flatten() {
                if let (Some(id), Some(fingerprint)) = (found["ref"].as_str(), found.get("fingerprint")) {
                    let element = ElementRef { fingerprint: fingerprint.clone(), frame: i.checked_sub(1) };
                    tab.refs.insert(id.to_owned(), element);
                }
            }
        }
        let merged = join_documents(documents, &tab.frames);
        let (rendered, truncated, stats, _) = format_aria_snapshot(&merged);
        Ok((rendered, truncated, stats))
    }

    async fn snapshot_document(
        &mut self,
        browser_id: &str,
        frame: Option<usize>,
        budget: &Value,
    ) -> Result<Value, String> {
        let script = format!("({ARIA_SNAPSHOT_SCRIPT})({budget})");
        let eval = self
            .evaluate_in(browser_id, frame, &script, json!({ "returnByValue": true }))
            .await?;
        let raw = eval.pointer("/result/value").and_then(Value::as_str);
        match raw.and_then(|raw| serde_json::from_str(raw).ok()) {
            Some(document) => Ok(document),
            None if frame.is_some() => Err("The frame could not be read".to_owned()),
            None => Ok(json!({})),
        }
    }

    /// Where the scripts of a frame run, which is known shortly after the frame has loaded.
    async fn frame_context(
        &mut self,
        browser_id: &str,
        parent: Option<usize>,
        index: usize,
        patience: tokio::time::Instant,
    ) -> Option<FrameContext> {
        let element = format!("window.__PASEO_BROWSER_AUTOMATION__.frames[{index}]");
        let found = self.evaluate_in(browser_id, parent, &element, json!({})).await.ok()?;
        let object = found.pointer("/result/objectId")?;
        let sid = self.session_of(browser_id, parent)?;
        let node = self
            .cdp_call(Some(&sid), "DOM.describeNode", json!({ "objectId": object }))
            .await
            .ok()?;
        let frame_id = node.pointer("/node/frameId")?.as_str()?;
        loop {
            self.handle_queued_events().await;
            if let Some(context) = self.tabs.get(browser_id)?.contexts.get(frame_id) {
                return Some(context.clone());
            }
            if tokio::time::Instant::now() >= patience {
                return None;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Whether a frame of the page that has a size contains the text.
    async fn a_frame_shows(&mut self, browser_id: &str, needle: &str) -> bool {
        let Some(tab) = self.tabs.get(browser_id) else { return false };
        let page = &tab.target_id;
        let frames = tab.contexts.iter().filter(|(id, _)| *id != page);
        let contexts: Vec<FrameContext> = frames.map(|(_, context)| context.clone()).take(MAX_FRAMES).collect();
        let script = format!(
            "innerWidth > 0 && innerHeight > 0 && (document.body?.innerText || '').includes({})",
            json!(needle)
        );
        let deadline = tokio::time::Instant::now() + FRAMES_PATIENCE;
        for FrameContext { session_id, context_id } in contexts {
            if tokio::time::Instant::now() >= deadline {
                break;
            }
            let params = json!({ "expression": script, "uniqueContextId": context_id, "returnByValue": true });
            let asked = self.cdp_call(Some(&session_id), "Runtime.evaluate", params);
            if let Ok(Ok(answer)) = tokio::time::timeout(PATIENCE, asked).await
                && answer.pointer("/result/value") == Some(&Value::Bool(true))
            {
                return true;
            }
        }
        false
    }

    /// Scrolls to an element, and returns its center in the page.
    async fn resolve_ref_center(
        &mut self,
        browser_id: &str,
        ref_id: &str,
    ) -> Result<(f64, f64), (&'static str, String, bool)> {
        let target = self.lookup_ref(browser_id, ref_id)?;
        let script = format!(
            "(() => {{ const r = window.__PASEO_BROWSER_AUTOMATION__?.resolve({}, {}); if (!r || !r.ok) return null; const el = r.element; el.scrollIntoView?.({{ block: 'center', inline: 'center' }}); const rect = el.getBoundingClientRect(); if (rect.width <= 0 || rect.height <= 0) return null; return [rect.left + rect.width / 2, rect.top + rect.height / 2]; }})()",
            json!(ref_id),
            target.fingerprint,
        );
        let mut center = self.center_in_page(browser_id, ref_id, target.frame, &script).await?;
        // The frames around an element scroll later than the element.
        for _ in 0..20 {
            if target.frame.is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(16)).await;
            let now = self.center_in_page(browser_id, ref_id, target.frame, &script).await?;
            if std::mem::replace(&mut center, now) == now {
                break;
            }
        }
        Ok(center)
    }

    async fn center_in_page(
        &mut self,
        browser_id: &str,
        ref_id: &str,
        frame: Option<usize>,
        script: &str,
    ) -> Result<(f64, f64), (&'static str, String, bool)> {
        let stale = || {
            let message = format!("Element ref {ref_id} is stale or not visible; call browser_snapshot again.");
            ("browser_stale_ref", message, false)
        };
        let by_value = || json!({ "returnByValue": true });
        let numbers = |eval: &Value| -> Vec<f64> {
            let values = eval.pointer("/result/value").and_then(Value::as_array);
            values.into_iter().flatten().filter_map(Value::as_f64).collect()
        };
        let eval = self.evaluate_in(browser_id, frame, script, by_value()).await.map_err(|error| {
            if frame.is_some() { stale() } else { ("browser_unknown_error", error, false) }
        })?;
        let [mut x, mut y] = numbers(&eval)[..] else { return Err(stale()) };
        let mut inner = frame;
        while let Some(frame) = inner {
            let tab = self.tabs.get(browser_id).ok_or_else(stale)?;
            let SnapshotFrame { parent, index, .. } = *tab.frames.get(frame).ok_or_else(stale)?;
            let script = format!(
                "(() => {{ const el = window.__PASEO_BROWSER_AUTOMATION__?.frames[{index}]; if (!el?.isConnected) return null; const rect = el.getBoundingClientRect(), style = getComputedStyle(el); const sx = rect.width / (el.offsetWidth || 1), sy = rect.height / (el.offsetHeight || 1); return [rect.left + (el.clientLeft + parseFloat(style.paddingLeft)) * sx, rect.top + (el.clientTop + parseFloat(style.paddingTop)) * sy, sx, sy]; }})()"
            );
            let eval = self.evaluate_in(browser_id, parent, &script, by_value()).await.map_err(|_| stale())?;
            let [left, top, scale_x, scale_y] = numbers(&eval)[..] else { return Err(stale()) };
            (x, y) = (left + x * scale_x, top + y * scale_y);
            inner = parent;
        }
        Ok((x, y))
    }

    async fn eval_ref_action(
        &mut self,
        browser_id: &str,
        frame: Option<usize>,
        script: &str,
    ) -> Result<(), (&'static str, String, bool)> {
        let stale = ("browser_stale_ref", "Element ref is stale; call browser_snapshot again.".to_owned(), false);
        let eval = match self.evaluate_in(browser_id, frame, script, json!({ "returnByValue": true })).await {
            Ok(eval) => eval,
            Err(_) if frame.is_some() => return Err(stale),
            Err(error) => return Err(("browser_unknown_error", error, false)),
        };
        if eval.pointer("/result/value/ok") == Some(&Value::Bool(true)) { Ok(()) } else { Err(stale) }
    }

    #[allow(clippy::too_many_arguments)]
    async fn dispatch_cdp_mouse(
        &mut self,
        sid: &str,
        event_type: &str,
        x: f64,
        y: f64,
        button: &str,
        click_count: u32,
        modifiers: u32,
        delta_x: f64,
        delta_y: f64,
    ) -> Result<(), (&'static str, String, bool)> {
        let params = mouse_event(event_type, x, y, button, click_count, modifiers, delta_x, delta_y);
        let sent = self.cdp_call(Some(sid), "Input.dispatchMouseEvent", params).await;
        input_result(sent, matches!(event_type, "mousePressed" | "mouseReleased"))
    }

    #[allow(clippy::too_many_arguments)]
    async fn dispatch_cdp_key(
        &mut self,
        sid: &str,
        event_type: &str,
        key: &str,
        code: &str,
        key_code: i32,
        text: Option<&str>,
        modifiers: u32,
    ) -> Result<(), (&'static str, String, bool)> {
        let params = key_event(event_type, key, code, key_code, text, modifiers);
        let sent = self.cdp_call(Some(sid), "Input.dispatchKeyEvent", params).await;
        input_result(sent, true)
    }
}

/// What an agent hears about its input. A page that a press closed got the press.
pub(super) fn input_result(sent: Result<Value, String>, is_press: bool) -> Result<(), (&'static str, String, bool)> {
    match sent {
        Ok(_) => Ok(()),
        Err(error) if error == PAGE_CLOSED && is_press => Ok(()),
        Err(error) if error == PAGE_CLOSED => Err(("browser_tab_closed", "Browser tab closed".to_owned(), false)),
        Err(error) => Err(("browser_unknown_error", error, false)),
    }
}

/// How many frames of a page are read.
const MAX_FRAMES: usize = 50;

/// How long a page or frame may take to answer when the engine can go on without the answer.
const PATIENCE: Duration = Duration::from_secs(1);

/// How long all frames of a page may take together.
const FRAMES_PATIENCE: Duration = Duration::from_secs(5);

/// Attaches to the frames that have a process of their own, and only to those.
fn attach_to_frames() -> Value {
    json!({
        "autoAttach": true,
        "waitForDebuggerOnStart": false,
        "flatten": true,
        "filter": [{ "type": "iframe" }],
    })
}

/// Joins the snapshot of a page with those of its frames. The document of `frames[i]` is
/// `documents[i + 1]`.
fn join_documents(mut documents: Vec<Value>, frames: &[SnapshotFrame]) -> Value {
    fn fill_frames(node: &mut Value, document: Option<usize>, frames: &[SnapshotFrame], roots: &mut [Value]) {
        if let Some(index) = node.get("frame").and_then(Value::as_u64) {
            let is_inside = |frame: &SnapshotFrame| frame.parent == document && frame.index as u64 == index;
            if let Some(inner) = frames.iter().position(is_inside) {
                let mut root = roots[inner + 1].take();
                fill_frames(&mut root, Some(inner), frames, roots);
                node["children"] = root["children"].take();
            }
        } else if let Some(children) = node.get_mut("children").and_then(Value::as_array_mut) {
            for child in children {
                fill_frames(child, document, frames, roots);
            }
        }
    }
    let mut roots: Vec<Value> = documents
        .iter_mut()
        .map(|document| document.get_mut("root").map(Value::take).unwrap_or_default())
        .collect();
    let mut root = roots[0].take();
    fill_frames(&mut root, None, frames, &mut roots);

    let stat = |document: &Value, name: &str| document["stats"][name].as_u64().unwrap_or(0);
    let total = |name: &str| documents.iter().map(|document| stat(document, name)).sum::<u64>();
    let mut stats = json!({ "textLength": 0 });
    for name in ["nodeCount", "refCount", "iframeCount"] {
        stats[name] = json!(total(name));
    }
    stats["maxDepth"] = json!(documents.iter().map(|document| stat(document, "maxDepth")).max());
    let refs = documents.iter().filter_map(|document| document["refs"].as_array()).flatten();
    json!({
        "marker": documents[0]["marker"],
        "root": root,
        "refs": refs.collect::<Vec<_>>(),
        "truncated": documents.iter().any(|document| document["truncated"] == true),
        "stats": stats,
    })
}

/// The script that calls the function of an agent, with an element if it named one. The function is
/// read outside of the script's own names, which would hide variables of the page.
fn build_evaluate_script(function: &str, element: Option<(&str, &Value)>) -> String {
    let element = element.map_or(String::new(), |(ref_id, fingerprint)| {
        format!(
            "const found = window.__PASEO_BROWSER_AUTOMATION__?.resolve({}, {fingerprint}); if (!found?.ok) return JSON.stringify({{ staleRef: true }}); args.push(found.element);",
            json!(ref_id)
        )
    });
    format!(
        "(async (read) => {{ try {{ const args = []; {element} const value = read(); const out = typeof value === 'function' ? await value(...args) : await value; return JSON.stringify({{ ok: true, resultJson: JSON.stringify(out === undefined ? null : out) ?? 'null' }}); }} catch (e) {{ return JSON.stringify({{ error: String(e && e.message ? e.message : e) }}); }} }})(() => (\n{function}\n))"
    )
}

#[allow(clippy::too_many_arguments)]
fn mouse_event(
    event_type: &str,
    x: f64,
    y: f64,
    button: &str,
    click_count: u32,
    modifiers: u32,
    delta_x: f64,
    delta_y: f64,
) -> Value {
    let mut event = json!({
        "type": event_type,
        "x": x,
        "y": y,
        "button": button,
        "clickCount": click_count,
        "modifiers": modifiers,
    });
    if event_type == "mouseWheel" {
        event["deltaX"] = json!(delta_x);
        event["deltaY"] = json!(delta_y);
    }
    event
}

fn key_event(event_type: &str, key: &str, code: &str, key_code: i32, text: Option<&str>, modifiers: u32) -> Value {
    let mut event = json!({
        "type": event_type,
        "key": key,
        "code": code,
        "windowsVirtualKeyCode": key_code,
        "nativeVirtualKeyCode": key_code,
        "modifiers": modifiers,
    });
    if let Some(text) = text {
        event["text"] = json!(text);
        event["unmodifiedText"] = json!(text);
    }
    event
}

pub(super) async fn browser_engine_loop(
    mut cmd_rx: tokio_mpsc::UnboundedReceiver<BrowserCommand>,
    closing: watch::Sender<HashSet<String>>,
    event_tx: Sender<BrowserEvent>,
    egui_ctx: egui::Context,
    profile_override: Option<PathBuf>,
) {
    let (cdp_event_tx, cdp_event_rx) = tokio_mpsc::unbounded_channel();
    let mut engine = Engine {
        cdp: None,
        profile_override,
        cdp_event_tx,
        cdp_event_rx,
        tabs: HashMap::new(),
        tab_order: Vec::new(),
        session_to_browser: HashMap::new(),
        user_sessions: UserSessions::default(),
        closing,
        active_browser_id: None,
        screencast_browser_ids: HashSet::new(),
        last_error: None,
        event_tx,
        egui_ctx,
    };
    engine.emit_status();

    loop {
        tokio::select! {
            maybe_cmd = cmd_rx.recv() => {
                let Some(cmd) = maybe_cmd else { break; };
                match cmd {
                    BrowserCommand::Shutdown => break,
                    BrowserCommand::EnsureStarted => {
                        let _ = engine.ensure_cdp().await;
                    }
                    BrowserCommand::OpenTab { workspace_id, url, activate } => {
                        let failure = engine.open_tab(workspace_id, url, activate).await.err();
                        if engine.last_error != failure {
                            engine.last_error = failure;
                            engine.emit_status();
                        }
                    }
                    BrowserCommand::CloseTab { browser_id } => {
                        let _ = engine.close_tab(&browser_id).await;
                    }
                    BrowserCommand::SelectTab { browser_id } => {
                        if engine.tabs.contains_key(&browser_id) {
                            engine.active_browser_id = Some(browser_id.clone());
                            engine.set_screencasts(vec![browser_id]).await;
                            engine.emit_tabs();
                        }
                    }
                    BrowserCommand::Navigate { browser_id, url } => {
                        engine.begin_navigation(&browser_id).await;
                        let _ = engine.navigate_tab(&browser_id, &url).await;
                        engine.end_navigation(&browser_id);
                    }
                    BrowserCommand::Back { browser_id } => {
                        engine.begin_navigation(&browser_id).await;
                        let _ = engine.navigate_history(&browser_id, -1).await;
                        engine.end_navigation(&browser_id);
                    }
                    BrowserCommand::Forward { browser_id } => {
                        engine.begin_navigation(&browser_id).await;
                        let _ = engine.navigate_history(&browser_id, 1).await;
                        engine.end_navigation(&browser_id);
                    }
                    BrowserCommand::Reload { browser_id } => {
                        engine.begin_navigation(&browser_id).await;
                        let _ = engine.reload_tab(&browser_id).await;
                        engine.end_navigation(&browser_id);
                    }
                    BrowserCommand::Resize { browser_id, width, height, dpr } => {
                        match engine.tabs.get_mut(&browser_id) {
                            Some(tab) if tab.dialog.is_some() => tab.size_after_dialog = Some((width, height, dpr)),
                            _ => drop(engine.resize_tab(&browser_id, width, height, dpr).await),
                        }
                    }
                    BrowserCommand::SetScreencasts { browser_ids } => {
                        engine.set_screencasts(browser_ids).await;
                    }
                    BrowserCommand::Mouse { browser_id, kind, x, y, button, clicks, modifiers, delta_x, delta_y } => {
                        let event_type = match kind {
                            BrowserMouseKind::Moved => "mouseMoved",
                            BrowserMouseKind::Pressed => "mousePressed",
                            BrowserMouseKind::Released => "mouseReleased",
                            BrowserMouseKind::Wheel => "mouseWheel",
                        };
                        let sid = if kind == BrowserMouseKind::Pressed {
                            engine.user_acts(&browser_id)
                        } else {
                            engine.tabs.get(&browser_id).map(|tab| tab.session_id.clone())
                        };
                        if let Some(sid) = sid {
                            let event = mouse_event(event_type, x, y, button.as_cdp(), clicks, modifiers, delta_x, delta_y);
                            engine.post(&sid, "Input.dispatchMouseEvent", event);
                        }
                    }
                    BrowserCommand::Key { browser_id, kind, key, code, key_code, text, modifiers } => {
                        if let Some(sid) = engine.user_acts(&browser_id) {
                            let event_type = match kind {
                                BrowserKeyKind::Down => "rawKeyDown",
                                BrowserKeyKind::Up => "keyUp",
                            };
                            let event = key_event(event_type, &key, &code, key_code, text.as_deref(), modifiers);
                            engine.post(&sid, "Input.dispatchKeyEvent", event);
                            if kind == BrowserKeyKind::Down
                                && let Some(ref txt) = text
                                && (modifiers & (2 | 4)) == 0
                            {
                                let event = key_event("char", &key, &code, key_code, Some(txt.as_str()), modifiers);
                                engine.post(&sid, "Input.dispatchKeyEvent", event);
                            }
                        }
                    }
                    BrowserCommand::InsertText { browser_id, text } => {
                        if let Some(sid) = engine.user_acts(&browser_id) {
                            engine.post(&sid, "Input.insertText", json!({ "text": text }));
                        }
                    }
                    BrowserCommand::AnswerDialog { browser_id, accept, text } => {
                        engine.answer_dialog(&browser_id, accept, &text).await;
                    }
                    BrowserCommand::Automation { request, fallback_workspace_id, reply } => {
                        // What a page sent before the request, such as console messages, belongs in the answer.
                        engine.handle_queued_events().await;
                        let response = engine.execute_automation(request, fallback_workspace_id).await;
                        let _ = reply.send(response);
                    }
                }
            }
            maybe_cdp = engine.cdp_event_rx.recv() => {
                let Some(ev) = maybe_cdp else { continue; };
                engine.handle_cdp_event(ev).await;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Response builders, ARIA YAML renderer, scripts, and key mapping
// ---------------------------------------------------------------------------

fn ok_payload(request_id: &str, result: Value, dialogs: Vec<Value>) -> Value {
    let mut payload = json!({
        "requestId": request_id,
        "ok": true,
        "result": result,
    });
    if !dialogs.is_empty() {
        payload["dialogs"] = Value::Array(dialogs);
    }
    payload
}

pub(super) fn error_payload(
    request_id: &str,
    code: &str,
    message: &str,
    retryable: bool,
    dialogs: Vec<Value>,
) -> Value {
    let mut payload = json!({
        "requestId": request_id,
        "ok": false,
        "error": {
            "code": code,
            "message": message,
            "retryable": retryable,
        },
    });
    if !dialogs.is_empty() {
        payload["dialogs"] = Value::Array(dialogs);
    }
    payload
}

fn parse_modifier_mask(modifiers: Option<&Value>) -> u32 {
    let mut mask = 0u32;
    if let Some(arr) = modifiers.and_then(Value::as_array) {
        for item in arr.iter().filter_map(Value::as_str) {
            match item {
                "Alt" => mask |= 1,
                "Control" => mask |= 2,
                "Meta" => mask |= 4,
                "Shift" => mask |= 8,
                _ => {}
            }
        }
    }
    mask
}

pub(super) struct ParsedKey {
    pub(super) key: String,
    pub(super) code: String,
    pub(super) key_code: i32,
    pub(super) text: Option<String>,
    pub(super) modifiers: u32,
}

pub(super) fn parse_key_spec(spec: &str) -> ParsedKey {
    let mut modifiers = 0u32;
    let parts: Vec<&str> = spec.split('+').collect();
    let main = parts.last().copied().unwrap_or(spec);
    for part in &parts[..parts.len().saturating_sub(1)] {
        match part.to_ascii_lowercase().as_str() {
            "alt" => modifiers |= 1,
            "control" | "ctrl" => modifiers |= 2,
            "meta" | "cmd" | "command" => modifiers |= 4,
            "shift" => modifiers |= 8,
            _ => {}
        }
    }
    let (key, code, key_code, text) = match main {
        "Enter" | "Return" => ("Enter", "Enter", 13, Some("\r")),
        "Escape" | "Esc" => ("Escape", "Escape", 27, None),
        "Tab" => ("Tab", "Tab", 9, None),
        "Backspace" => ("Backspace", "Backspace", 8, None),
        "Delete" => ("Delete", "Delete", 46, None),
        "ArrowUp" => ("ArrowUp", "ArrowUp", 38, None),
        "ArrowDown" => ("ArrowDown", "ArrowDown", 40, None),
        "ArrowLeft" => ("ArrowLeft", "ArrowLeft", 37, None),
        "ArrowRight" => ("ArrowRight", "ArrowRight", 39, None),
        "Home" => ("Home", "Home", 36, None),
        "End" => ("End", "End", 35, None),
        "PageUp" => ("PageUp", "PageUp", 33, None),
        "PageDown" => ("PageDown", "PageDown", 34, None),
        "Space" | " " => (" ", "Space", 32, Some(" ")),
        other if other.chars().count() == 1 => {
            let ch = other.chars().next().unwrap();
            let kc = ch.to_ascii_uppercase() as i32;
            return ParsedKey {
                key: other.to_owned(),
                code: if ch.is_ascii_alphabetic() {
                    format!("Key{}", ch.to_ascii_uppercase())
                } else if ch.is_ascii_digit() {
                    format!("Digit{ch}")
                } else {
                    other.to_owned()
                },
                key_code: kc,
                text: Some(other.to_owned()),
                modifiers,
            };
        }
        other => {
            return ParsedKey {
                key: other.to_owned(),
                code: other.to_owned(),
                key_code: 0,
                text: None,
                modifiers,
            };
        }
    };
    ParsedKey {
        key: key.to_owned(),
        code: code.to_owned(),
        key_code,
        text: text.map(ToOwned::to_owned),
        modifiers,
    }
}

fn png_dimensions_from_b64(b64: &str) -> Option<(u32, u32)> {
    // Only the 24-byte PNG signature + IHDR width/height header is needed (32 base64 chars).
    let mut prefix = [0u8; 32];
    let mut len = 0usize;
    for &b in b64.as_bytes() {
        if !b.is_ascii_whitespace() {
            prefix[len] = b;
            len += 1;
            if len == 32 {
                break;
            }
        }
    }
    if len < 32 {
        return None;
    }
    let mut header = [0u8; 32];
    let decoded = base64::engine::general_purpose::STANDARD
        .decode_slice(prefix, &mut header)
        .ok()?;
    if decoded >= 24 && &header[0..8] == b"\x89PNG\r\n\x1a\n" {
        let w = u32::from_be_bytes([header[16], header[17], header[18], header[19]]);
        let h = u32::from_be_bytes([header[20], header[21], header[22], header[23]]);
        return Some((w, h));
    }
    None
}

fn resolve_upload_paths(file_paths: &[String], cwd: Option<&str>) -> Result<Vec<String>, String> {
    if file_paths.is_empty() {
        return Err("No filePaths provided".into());
    }
    let root = cwd
        .filter(|s| !s.trim().is_empty())
        .map(|s| std::fs::canonicalize(s).map_err(|e| format!("Invalid workspace directory: {e}")))
        .transpose()?;
    let mut resolved = Vec::with_capacity(file_paths.len());
    for raw in file_paths {
        let candidate = Path::new(raw);
        let joined = if candidate.is_absolute() {
            candidate.to_path_buf()
        } else if let Some(ref base) = root {
            base.join(candidate)
        } else {
            return Err(format!("Relative upload path requires workspace cwd: {raw}"));
        };
        let canonical = std::fs::canonicalize(&joined)
            .map_err(|_| format!("Upload file not found: {raw}"))?;
        if !canonical.is_file() {
            return Err(format!("Upload path is not a file: {raw}"));
        }
        if let Some(ref base) = root
            && !canonical.starts_with(base)
        {
            return Err(format!("Upload path outside workspace: {raw}"));
        }
        resolved.push(canonical.to_string_lossy().into_owned());
    }
    Ok(resolved)
}

/// Renders `ARIA_SNAPSHOT_SCRIPT` JSON as Paseo `aria-yaml`.
pub fn format_aria_snapshot(raw: &Value) -> (String, bool, Value, HashMap<String, Value>) {
    let mut refs = HashMap::new();
    if let Some(arr) = raw.get("refs").and_then(Value::as_array) {
        for item in arr {
            if let (Some(r), Some(fp)) = (
                item.get("ref").and_then(Value::as_str),
                item.get("fingerprint"),
            ) {
                refs.insert(r.to_owned(), fp.clone());
            }
        }
    }
    let marker_ok = raw.get("marker").and_then(Value::as_str) == Some(ARIA_SNAPSHOT_SCRIPT_MARKER);
    let mut lines = Vec::new();
    if marker_ok && let Some(root) = raw.get("root") {
        render_snapshot_node(root, 0, &mut lines);
    }
    let rendered = if lines.is_empty() {
        "- document".to_owned()
    } else {
        lines.join("\n")
    };
    let already_truncated = raw.get("truncated").and_then(Value::as_bool).unwrap_or(false);
    let (snapshot, truncated) = cap_rendered_snapshot(&rendered, already_truncated);
    let raw_stats = raw.get("stats");
    let node_count = raw_stats
        .and_then(|s| s.get("nodeCount"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let iframe_count = raw_stats
        .and_then(|s| s.get("iframeCount"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let max_depth = raw_stats
        .and_then(|s| s.get("maxDepth"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let stats = json!({
        "nodeCount": node_count,
        "refCount": refs.len(),
        "textLength": snapshot.len(),
        "iframeCount": iframe_count,
        "maxDepth": max_depth,
    });
    (snapshot, truncated, stats, refs)
}

fn render_snapshot_node(node: &Value, depth: usize, out: &mut Vec<String>) {
    let kind = node.get("kind").and_then(Value::as_str).unwrap_or("");
    let children = node.get("children").and_then(Value::as_array);
    if kind == "group" {
        if let Some(children) = children {
            for child in children {
                render_snapshot_node(child, depth, out);
            }
        }
        return;
    }
    let indent = "  ".repeat(depth);
    if kind == "text" {
        let text = node.get("text").and_then(Value::as_str).unwrap_or("");
        let quoted = serde_json::to_string(text).unwrap_or_else(|_| "\"\"".into());
        out.push(format!("{indent}- text: {quoted}"));
        return;
    }
    if kind != "role" {
        return;
    }
    let role = node.get("role").and_then(Value::as_str).unwrap_or("generic");
    let name = node.get("name").and_then(Value::as_str).unwrap_or("");
    let ref_id = node.get("ref").and_then(Value::as_str);
    let mut attrs: Vec<&str> = node
        .get("attributes")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let ref_attr = ref_id.map(|r| format!("ref={r}"));
    if let Some(ref ra) = ref_attr {
        attrs.push(ra.as_str());
    }
    let mut line = format!("{indent}- {role}");
    if !name.is_empty() {
        let quoted = serde_json::to_string(name).unwrap_or_else(|_| "\"\"".into());
        line.push(' ');
        line.push_str(&quoted);
    }
    if !attrs.is_empty() {
        line.push_str(" [");
        line.push_str(&attrs.join(" "));
        line.push(']');
    }
    out.push(line);
    if let Some(children) = children {
        for child in children {
            render_snapshot_node(child, depth + 1, out);
        }
    }
}

fn cap_rendered_snapshot(snapshot: &str, already_truncated: bool) -> (String, bool) {
    if snapshot.len() <= MAX_RENDERED_SNAPSHOT_LEN && !already_truncated {
        return (snapshot.to_owned(), false);
    }
    if snapshot.len() + 1 + TRUNCATION_MARKER.len() <= MAX_RENDERED_SNAPSHOT_LEN {
        return (format!("{snapshot}\n{TRUNCATION_MARKER}"), true);
    }
    let budget = MAX_RENDERED_SNAPSHOT_LEN.saturating_sub(TRUNCATION_MARKER.len() + 1);
    let mut end = budget.min(snapshot.len());
    while end > 0 && !snapshot.is_char_boundary(end) {
        end -= 1;
    }
    let slice = &snapshot[..end];
    let trimmed = slice.rfind('\n').map_or(slice, |nl| &slice[..nl]);
    (format!("{trimmed}\n{TRUNCATION_MARKER}"), true)
}

fn build_fill_script(ref_id: &str, fingerprint: &Value, value: &str) -> String {
    let ref_json = serde_json::to_string(ref_id).unwrap_or_else(|_| "\"\"".into());
    let val_json = serde_json::to_string(value).unwrap_or_else(|_| "\"\"".into());
    format!(
        r#"(() => {{
  const resolved = window.__PASEO_BROWSER_AUTOMATION__?.resolve({ref_json}, {fingerprint}) ?? {{ ok: false, reason: 'stale_ref' }};
  if (!resolved.ok) return resolved;
  const element = resolved.element;
  element.scrollIntoView?.({{ block: 'center', inline: 'center' }});
  element.focus?.();
  const nextValue = {val_json};
  if ('value' in element) {{
    const view = element.ownerDocument.defaultView;
    let prototype = null;
    if (element.tagName === 'INPUT') prototype = view.HTMLInputElement.prototype;
    else if (element.tagName === 'TEXTAREA') prototype = view.HTMLTextAreaElement.prototype;
    if (prototype) Object.getOwnPropertyDescriptor(prototype, 'value').set.call(element, nextValue);
    else element.value = nextValue;
    element.dispatchEvent(new Event('input', {{ bubbles: true }}));
    element.dispatchEvent(new Event('change', {{ bubbles: true }}));
    return {{ ok: true }};
  }}
  element.textContent = nextValue;
  element.dispatchEvent(new InputEvent('input', {{ bubbles: true, inputType: 'insertText', data: nextValue }}));
  return {{ ok: true }};
}})()"#
    )
}

fn build_select_script(ref_id: &str, fingerprint: &Value, value: &str) -> String {
    let ref_json = serde_json::to_string(ref_id).unwrap_or_else(|_| "\"\"".into());
    let val_json = serde_json::to_string(value).unwrap_or_else(|_| "\"\"".into());
    format!(
        r#"(() => {{
  const resolved = window.__PASEO_BROWSER_AUTOMATION__?.resolve({ref_json}, {fingerprint}) ?? {{ ok: false, reason: 'stale_ref' }};
  if (!resolved.ok) return resolved;
  const element = resolved.element;
  element.scrollIntoView?.({{ block: 'center', inline: 'center' }});
  element.focus?.();
  const nextValue = {val_json};
  if ('value' in element) {{
    element.value = nextValue;
    element.dispatchEvent(new Event('input', {{ bubbles: true }}));
    element.dispatchEvent(new Event('change', {{ bubbles: true }}));
    return {{ ok: true }};
  }}
  return {{ ok: false, reason: 'stale_ref' }};
}})()"#
    )
}

/// Reads one document. Its budget is what the documents before it have left.
const ARIA_SNAPSHOT_SCRIPT: &str = r#"(BUDGET) => {
  const MARKER = "__PASEO_ARIA_SNAPSHOT__";
  const MAX_NODES = BUDGET.nodes;
  const MAX_REFS = BUDGET.refs;
  const MAX_TEXT_LENGTH = BUDGET.text;
  const ACTIONABLE_ROLES = new Set([
    'button','checkbox','combobox','link','menuitem','option','radio',
    'searchbox','slider','spinbutton','switch','tab','textbox','treeitem'
  ]);
  function normalizeText(v) {
    return String(v || '').replace(/[\u200b\u00ad]/g, '').replace(/[\r\n\s\t]+/g, ' ').trim();
  }
  function visibilityFor(el) {
    if (!(el instanceof Element)) return false;
    const s = window.getComputedStyle(el);
    if (s.display === 'none' || s.visibility === 'hidden' || Number(s.opacity) === 0) return false;
    const r = el.getBoundingClientRect();
    return r.width > 0 && r.height > 0 ? 'box' : 'boxless';
  }
  function explicitRole(el) {
    const role = el.getAttribute('role');
    if (!role || role === 'presentation' || role === 'none') return null;
    return role.split(/\s+/)[0].toLowerCase();
  }
  function implicitRole(el) {
    const tag = el.tagName.toLowerCase();
    if (/^h[1-6]$/.test(tag)) return 'heading';
    if (tag === 'a' && el.hasAttribute('href')) return 'link';
    if (tag === 'button' || tag === 'summary') return 'button';
    if (tag === 'select') return 'combobox';
    if (tag === 'textarea' || (el instanceof HTMLElement && el.isContentEditable)) return 'textbox';
    if (tag === 'main') return 'main';
    if (tag === 'nav') return 'navigation';
    if (tag === 'header') return 'banner';
    if (tag === 'footer') return 'contentinfo';
    if (tag === 'section') return el.getAttribute('aria-label') ? 'region' : null;
    if (tag === 'ul' || tag === 'ol') return 'list';
    if (tag === 'li') return 'listitem';
    if (tag === 'table') return 'table';
    if (tag === 'tr') return 'row';
    if (tag === 'th') return 'columnheader';
    if (tag === 'td') return 'cell';
    if (tag === 'iframe') return 'iframe';
    if (tag === 'input') {
      const t = (el.getAttribute('type') || 'text').toLowerCase();
      if (t === 'checkbox') return 'checkbox';
      if (t === 'radio') return 'radio';
      if (t === 'button' || t === 'submit' || t === 'reset') return 'button';
      if (t === 'range') return 'slider';
      if (t === 'number') return 'spinbutton';
      if (t === 'search') return 'searchbox';
      if (t === 'hidden') return null;
      return 'textbox';
    }
    return null;
  }
  function roleFor(el) { return explicitRole(el) || implicitRole(el); }
  function labelText(el) {
    if (!(el instanceof HTMLElement)) return '';
    if (el.id) {
      const esc = window.CSS && typeof window.CSS.escape === 'function'
        ? window.CSS.escape(el.id) : String(el.id).replace(/"/g, '\\"');
      const lbl = document.querySelector('label[for="' + esc + '"]');
      if (lbl) return normalizeText(lbl.textContent);
    }
    const c = el.closest('label');
    return c ? normalizeText(c.textContent) : '';
  }
  function nameFor(el, role) {
    const tag = el.tagName.toLowerCase();
    const lb = el.getAttribute('aria-labelledby');
    if (lb) {
      const parts = lb.split(/\s+/).map(id => document.getElementById(id)?.textContent || '');
      const n = normalizeText(parts.join(' '));
      if (n) return n;
    }
    for (const v of [
      normalizeText(el.getAttribute('aria-label')),
      labelText(el),
      normalizeText(el.getAttribute('alt')),
      normalizeText(el.getAttribute('title')),
    ]) { if (v) return v; }
    if (tag === 'input' || tag === 'textarea') {
      const ph = normalizeText(el.getAttribute('placeholder'));
      if (ph) return ph;
      const val = normalizeText(el.value);
      if (val) return val;
    }
    if (role === 'button' || role === 'link' || role === 'heading' || ACTIONABLE_ROLES.has(role)) {
      const c = normalizeText(el.textContent);
      if (c) return c;
    }
    return '';
  }
  function fpName(el, name) {
    const tag = el.tagName.toLowerCase();
    if (tag !== 'input' && tag !== 'textarea') return name;
    const mv = normalizeText(el.value);
    return (!mv || name !== mv) ? name : '';
  }
  function inheritedDisabled(el) {
    if (!(el instanceof Element)) return false;
    return el.hasAttribute('disabled') || el.getAttribute('aria-disabled') === 'true'
      || !!el.closest('fieldset[disabled]') || el.closest('[aria-disabled="true"]') !== null;
  }
  function fingerprintFor(el, role, name) {
    return {
      role,
      name: fpName(el, name),
      tagName: el.tagName.toLowerCase(),
      type: el.getAttribute('type') || '',
      ariaLabel: el.getAttribute('aria-label') || ''
    };
  }
  function fpMatches(el, fp) {
    const role = roleFor(el) || 'generic';
    const cur = fingerprintFor(el, role, nameFor(el, role));
    return cur.role === fp.role && cur.name === fp.name && cur.tagName === fp.tagName
      && cur.type === fp.type && cur.ariaLabel === fp.ariaLabel;
  }
  const runtime = {
    refs: new Map(),
    frames: [],
    resolve(ref, fp) {
      const el = this.refs.get(ref);
      if (!el || !el.isConnected || !fpMatches(el, fp)) return { ok: false, reason: 'stale_ref' };
      return { ok: true, element: el };
    }
  };
  Object.defineProperty(window, '__PASEO_BROWSER_AUTOMATION__', { configurable: true, enumerable: false, value: runtime });
  function stateAttrs(el, role) {
    const a = [];
    if (el.matches('input[type=file]')) a.push('type=file');
    if (role === 'heading') {
      const tag = el.tagName.toLowerCase();
      const lvl = /^h[1-6]$/.test(tag) ? Number(tag.slice(1)) : Number(el.getAttribute('aria-level') || 0);
      if (lvl) a.push('level=' + lvl);
    }
    if (el.matches?.('input[type="checkbox"], input[type="radio"]')) a.push('checked=' + (el.checked ? 'true' : 'false'));
    for (const k of ['aria-checked', 'aria-expanded', 'aria-pressed', 'aria-selected']) {
      if (el.getAttribute(k)) a.push(k.slice(5) + '=' + el.getAttribute(k));
    }
    return a;
  }
  let nodeCount = 0, refCount = 0, iframeCount = 0, maxDepth = 0, truncated = false, textBudget = MAX_TEXT_LENGTH;
  function countNode(d) {
    if (nodeCount >= MAX_NODES) { truncated = true; return false; }
    nodeCount += 1; maxDepth = Math.max(maxDepth, d); return true;
  }
  function capText(t) {
    if (t.length <= textBudget) { textBudget -= t.length; return t; }
    truncated = true;
    const out = t.slice(0, Math.max(0, textBudget)); textBudget = 0; return out;
  }
  function assignRef(el, node) {
    if (refCount >= MAX_REFS) { truncated = true; return; }
    const ref = '@e' + (BUDGET.firstRef + ++refCount);
    runtime.refs.set(ref, el);
    node.ref = ref;
    node.fingerprint = fingerprintFor(el, node.role, node.name);
  }
  const fileInputs = new Set(document.querySelectorAll('input[type=file]:enabled'));
  function visit(dom, depth, parentDisabled) {
    if (!countNode(depth)) return null;
    if (dom.nodeType === Node.TEXT_NODE) {
      const t = capText(normalizeText(dom.textContent));
      return t ? { kind: 'text', text: t } : null;
    }
    if (!(dom instanceof Element)) return null;
    const vis = visibilityFor(dom);
    if (!vis || dom.getAttribute('aria-hidden') === 'true') return null;
    const dis = parentDisabled || dom.hasAttribute('disabled') || dom.getAttribute('aria-disabled') === 'true';
    const role = roleFor(dom);
    const name = role ? nameFor(dom, role) : '';
    const children = [];
    for (let i = 0; i < dom.childNodes.length; i++) {
      const c = visit(dom.childNodes[i], depth + 1, dis);
      if (c) children.push(c);
      if (truncated) break;
    }
    if (dom.tagName.toLowerCase() === 'iframe') iframeCount += 1;
    if (vis === 'boxless') return children.length > 0 ? { kind: 'group', children } : null;
    if (!role && children.length === 0) return null;
    const node = role
      ? { kind: 'role', role, name, tagName: dom.tagName.toLowerCase(), attributes: stateAttrs(dom, role), children }
      : { kind: 'group', children };
    fileInputs.delete(dom);
    if (dom.tagName.toLowerCase() === 'iframe' && role) node.frame = runtime.frames.push(dom) - 1;
    if (role && ACTIONABLE_ROLES.has(role) && vis === 'box' && !dis) assignRef(dom, node);
    return node;
  }
  const root = { kind: 'role', role: 'document', name: normalizeText(document.title), tagName: 'document', attributes: [], children: [] };
  const container = document.body || document.documentElement;
  const rootDis = container ? inheritedDisabled(container) : false;
  if (container) {
    for (let i = 0; i < container.childNodes.length; i++) {
      const c = visit(container.childNodes[i], 1, rootDis);
      if (c) root.children.push(c);
      if (truncated) break;
    }
  }
  for (const input of fileInputs) {
    if (truncated || !countNode(1)) break;
    if (inheritedDisabled(input)) continue;
    const role = roleFor(input);
    const node = { kind: 'role', role: role || 'textbox', name: nameFor(input, role), tagName: 'input', attributes: [...stateAttrs(input, role), 'hidden'], children: [] };
    assignRef(input, node);
    root.children.push(node);
  }
  return JSON.stringify({
    marker: MARKER,
    root,
    refs: Array.from(runtime.refs.entries()).map(([ref, el]) => {
      const role = roleFor(el) || 'generic';
      return { ref, fingerprint: fingerprintFor(el, role, nameFor(el, role)) };
    }),
    truncated,
    frames: runtime.frames.length,
    budget: {
      nodes: MAX_NODES - nodeCount,
      refs: MAX_REFS - refCount,
      text: textBudget,
      firstRef: BUDGET.firstRef + refCount
    },
    stats: { nodeCount, refCount, textLength: 0, iframeCount, maxDepth }
  });
}"#;

} // mod native_cdp

#[cfg(not(target_arch = "wasm32"))]
pub use native_cdp::format_aria_snapshot;
#[cfg(not(target_arch = "wasm32"))]
use native_cdp::browser_engine_loop;
#[cfg(not(target_arch = "wasm32"))]
use native_cdp::error_payload;
#[cfg(all(test, not(target_arch = "wasm32")))]
use native_cdp::*;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mobile_browser_opens_only_valid_web_addresses() {
        for (input, expected) in [
            ("example.com/docs", "https://example.com/docs"),
            ("http://localhost:3000/page", "http://localhost:3000/page"),
            (" HTTPS://EXAMPLE.COM ", "https://example.com/"),
        ] {
            open_mobile_web_url(input).unwrap();
            assert_eq!(take_test_opened_external(), [expected]);
        }

        for input in [
            "https://",
            "https://example .com",
            "file:///tmp/example.html",
            "/tmp/example.html",
            "intent://example.com",
            "javascript:alert(1)",
        ] {
            assert!(open_mobile_web_url(input).is_err(), "{input}");
        }
        assert!(take_test_opened_external().is_empty());
    }

    #[test]
    fn normalizes_urls_and_rejects_unsafe_schemes() {
        assert_eq!(
            normalize_browser_url("localhost:3000/app"),
            Some("http://localhost:3000/app".into())
        );
        assert_eq!(
            normalize_browser_url("127.0.0.1:6767"),
            Some("http://127.0.0.1:6767".into())
        );
        assert_eq!(
            normalize_browser_url("example.com/docs"),
            Some("https://example.com/docs".into())
        );
        assert_eq!(
            normalize_browser_url("https://paseo.sh"),
            Some("https://paseo.sh".into())
        );
        assert_eq!(normalize_browser_url("javascript:alert(1)"), None);
        assert_eq!(normalize_browser_url("data:text/html,hi"), None);
        assert_eq!(normalize_browser_url("not a url"), None);
        assert!(!is_safe_external_url("javascript:alert(1)"));
        assert!(is_safe_external_url("https://paseo.sh"));
        assert!(is_safe_external_url("file:///tmp/test.html"));
    }

    #[test]
    fn open_link_honors_default_target_and_scheme_checks() {
        let ctx = egui::Context::default();
        let _ = take_test_opened_external();

        // Default target is External Browser.
        assert_eq!(link_open_target(&ctx), crate::config::LinkOpenTarget::ExternalBrowser);
        open_link(&ctx, "https://paseo.sh/docs", None, false).unwrap();
        assert_eq!(take_test_opened_external(), vec!["https://paseo.sh/docs"]);
        assert_eq!(take_pending_open_in_paseo_browser(&ctx), None);

        // Switching default to Built-in Browser routes normal web clicks into embedded browser.
        set_link_open_target(&ctx, crate::config::LinkOpenTarget::BuiltInBrowser);
        open_link(&ctx, "https://paseo.sh/docs", None, false).unwrap();
        assert_eq!(
            take_pending_open_in_paseo_browser(&ctx).as_deref(),
            Some("https://paseo.sh/docs"),
        );
        assert!(take_test_opened_external().is_empty());

        // Ctrl/Cmd-click (external = true) still forces External Browser.
        open_link(&ctx, "https://paseo.sh/docs", None, true).unwrap();
        assert_eq!(take_test_opened_external(), vec!["https://paseo.sh/docs"]);
        assert_eq!(take_pending_open_in_paseo_browser(&ctx), None);

        // mailto: always goes to the external handler even when Built-in Browser is default.
        open_link(&ctx, "mailto:dev@example.com", None, false).unwrap();
        assert_eq!(take_test_opened_external(), vec!["mailto:dev@example.com"]);
        assert_eq!(take_pending_open_in_paseo_browser(&ctx), None);

        // Unsafe or non-web schemes are rejected for the built-in browser opener.
        for bad in [
            "javascript:alert(1)",
            "data:text/html,hi",
            "vbscript:msgbox(1)",
            "mailto:dev@example.com",
            "tel:+15551234",
            "about:blank",
            "https://paseo.sh/\nfoo",
        ] {
            assert!(open_link_in_built_in_browser(&ctx, bad).is_err(), "{bad}");
        }
        assert!(open_link(&ctx, "javascript:alert(1)", None, false).is_err());
        assert_eq!(take_pending_open_in_paseo_browser(&ctx), None);
        assert!(take_test_opened_external().is_empty());
    }

    #[test]
    fn links_to_files_are_relative_to_the_workspace() {
        let root = std::env::temp_dir().join(format!("hexu-ui-links-{}", new_uuid_v4()));
        std::fs::create_dir_all(root.join("dist/Vibe")).unwrap();
        for name in ["dist/Vibe/reggae.m4a", "dist/my song.m4a", "README.md"] {
            std::fs::write(root.join(name), "").unwrap();
        }
        let cwd = root.to_str().unwrap();
        let file = |link: &str| linked_file(link, Some(cwd));
        let song = root.join("dist/Vibe/reggae.m4a");
        assert_eq!(file("dist/Vibe/reggae.m4a"), Some(song.clone()));
        assert_eq!(file(song.to_str().unwrap()), Some(song.clone()));
        assert_eq!(file("dist/my%20song.m4a"), Some(root.join("dist/my song.m4a")));
        for link in ["README.md", "README.md#L12", "README.md:12", "README.md:12:3"] {
            assert_eq!(file(link), Some(root.join("README.md")), "{link}");
        }
        assert_eq!(file("dist/gone.m4a"), Some(root.join("dist/gone.m4a")));
        assert_eq!(file("gone"), Some(root.join("gone")));
        let ctx = egui::Context::default();
        let _ = take_test_opened_external();
        open_link(&ctx, "dist/gone.m4a", Some(cwd), false).unwrap();
        assert!(crate::markdown::is_file_preview_open(&ctx));
        assert!(take_test_opened_external().is_empty());
        assert_eq!(
            file(&path_to_file_url(&song)).and_then(|path| path.canonicalize().ok()),
            Some(song.canonicalize().unwrap()),
        );
        for link in [
            "https://paseo.sh/docs",
            "mailto:a@example.com",
            "example.com/docs",
            "localhost:3000/a",
            "#usage",
            "javascript:alert(1)",
        ] {
            assert_eq!(file(link), None, "{link}");
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn parse_file_url_handles_unix_windows_percent_encoding_and_fragments() {
        assert_eq!(
            parse_file_url("file:///tmp/02-autologin-desktop.png"),
            Some(PathBuf::from("/tmp/02-autologin-desktop.png")),
        );
        assert_eq!(
            parse_file_url("file://localhost/tmp/my%20shots/screen%20%231.png#L10-L20"),
            Some(PathBuf::from("/tmp/my shots/screen #1.png")),
        );
        assert_eq!(
            parse_file_url("file:///tmp/notes.md#L10-L20"),
            Some(PathBuf::from("/tmp/notes.md")),
        );
        assert_eq!(
            parse_file_url("file:///tmp/hexu-onboarding-vms/"),
            Some(PathBuf::from("/tmp/hexu-onboarding-vms/")),
        );

        let win_expected = if cfg!(windows) {
            PathBuf::from(r"C:\Users\Alice\My Pictures\shot.png")
        } else {
            PathBuf::from("C:/Users/Alice/My Pictures/shot.png")
        };
        assert_eq!(
            parse_file_url("file:///C:/Users/Alice/My%20Pictures/shot.png"),
            Some(win_expected.clone()),
        );
        assert_eq!(
            parse_file_url("file:///C%3A/Users/Alice/My%20Pictures/shot.png#L1"),
            Some(win_expected),
        );

        #[cfg(not(windows))]
        assert_eq!(parse_file_url("file://evil.example/etc/passwd"), None);
        assert_eq!(parse_file_url("file:///tmp/bad\nname.png"), None);
        assert_eq!(parse_file_url("https://example.com/shot.png"), None);
    }

    #[test]
    fn parse_line_anchor_extracts_single_lines_ranges_and_colon_locations() {
        assert_eq!(
            parse_line_anchor("file:///tmp/notes.md#L10-L20"),
            Some(LineAnchor { start: 10, end: Some(20) }),
        );
        assert_eq!(
            parse_line_anchor("file:///tmp/notes.md#L10-20"),
            Some(LineAnchor { start: 10, end: Some(20) }),
        );
        assert_eq!(
            parse_line_anchor("file:///tmp/notes.md#l42"),
            Some(LineAnchor { start: 42, end: None }),
        );
        assert_eq!(
            parse_line_anchor("src/main.rs:12:5"),
            Some(LineAnchor { start: 12, end: None }),
        );
        assert_eq!(
            parse_line_anchor("file:///C:/Users/maci/shot.png"),
            None,
        );
        assert_eq!(parse_line_anchor("README.md#usage"), None);
    }

    #[test]
    fn open_link_routes_file_urls_in_app_by_default_and_externally_when_requested() {
        let root = std::env::temp_dir().join(format!("hexu-ui-file-open-{}", new_uuid_v4()));
        std::fs::create_dir_all(root.join("sub")).unwrap();

        let png_path = root.join("02-autologin-desktop.png");
        image::RgbaImage::from_pixel(16, 12, image::Rgba([20, 140, 220, 255]))
            .save(&png_path)
            .unwrap();
        let notes_path = root.join("notes.md");
        std::fs::write(&notes_path, (1..=25).map(|n| format!("line {n}\n")).collect::<String>()).unwrap();
        let html_path = root.join("report.html");
        std::fs::write(&html_path, "<h1>Report</h1>").unwrap();
        let pdf_path = root.join("spec.pdf");
        std::fs::write(&pdf_path, "%PDF-1.4").unwrap();
        let script_path = root.join("reset.sh");
        std::fs::write(&script_path, "#!/bin/sh\necho ok\n").unwrap();

        let png_url = path_to_file_url(&png_path);
        let notes_url = format!("{}#L10-L20", path_to_file_url(&notes_path));
        let html_url = path_to_file_url(&html_path);
        let pdf_url = path_to_file_url(&pdf_path);
        let script_url = path_to_file_url(&script_path);
        let dir_url = path_to_file_url(&root);

        // 1. Normal click on PNG opens native lightbox off-thread and never external browser.
        let ctx = egui::Context::default();
        let _ = take_test_opened_external();
        open_link(&ctx, &png_url, None, false).unwrap();
        crate::media::wait_for_tab_image_worker();
        assert!(crate::media::is_lightbox_open(&ctx));
        assert!(take_test_opened_external().is_empty());

        // 2. External click (Ctrl/Cmd+Click) on PNG opens externally and never lightbox.
        let ctx = egui::Context::default();
        open_link(&ctx, &png_url, None, true).unwrap();
        crate::media::wait_for_tab_image_worker();
        assert!(!crate::media::is_lightbox_open(&ctx));
        assert_eq!(take_test_opened_external(), vec![png_url.clone()]);

        // 3. Normal click on notes.md#L10-L20 opens in-app file viewer at line 10..=20.
        let ctx = egui::Context::default();
        open_link(&ctx, &notes_url, None, false).unwrap();
        crate::markdown::wait_for_file_preview_worker();
        let preview = crate::markdown::file_preview_state_for_test(&ctx).expect("preview open");
        assert_eq!(preview.0.canonicalize().unwrap(), notes_path.canonicalize().unwrap());
        assert_eq!(preview.1, Some(LineAnchor { start: 10, end: Some(20) }));
        assert!(take_test_opened_external().is_empty());

        // 4. Normal click on script and directory opens in-app file preview.
        for target_url in [&script_url, &dir_url] {
            let ctx = egui::Context::default();
            open_link(&ctx, target_url, None, false).unwrap();
            crate::markdown::wait_for_file_preview_worker();
            assert!(crate::markdown::is_file_preview_open(&ctx), "{target_url}");
            assert!(take_test_opened_external().is_empty(), "{target_url}");
        }

        // 5. Normal click on HTML and PDF opens in embedded built-in browser (verified off-thread).
        for (target_url, expected) in [(&html_url, &html_url), (&pdf_url, &pdf_url)] {
            let ctx = egui::Context::default();
            open_link(&ctx, target_url, None, false).unwrap();
            wait_for_browser_file_worker();
            assert_eq!(
                take_pending_open_in_paseo_browser(&ctx).as_deref(),
                Some(expected.as_str()),
            );
            assert!(take_test_opened_external().is_empty());
        }

        // 6. Missing / invalid images show clean error toast without opening lightbox or external.
        let missing_png = root.join("missing.png");
        let invalid_png = root.join("corrupt.png");
        std::fs::write(&invalid_png, b"not a valid png payload").unwrap();
        for bad in [&missing_png, &invalid_png] {
            let ctx = egui::Context::default();
            open_link(&ctx, &path_to_file_url_no_io(bad), None, false).unwrap();
            crate::media::wait_for_tab_image_worker();
            assert!(!crate::media::is_lightbox_open(&ctx), "{}", bad.display());
            assert!(take_test_opened_external().is_empty(), "{}", bad.display());
            let toast = take_pending_toast(&ctx).expect("error toast for missing/corrupt image");
            assert!(!toast.text().is_empty());
        }

        // 7. Remote host awareness: do not blindly read local disk on a remote daemon.
        let ctx = egui::Context::default();
        set_remote_host(&ctx, true);
        open_link(&ctx, &png_url, None, false).unwrap();
        crate::media::wait_for_tab_image_worker();
        assert!(!crate::media::is_lightbox_open(&ctx));
        assert!(take_test_opened_external().is_empty());
        let remote_toast = take_pending_toast(&ctx).expect("remote host warning toast");
        assert!(
            remote_toast.text().starts_with("File is on a remote host"),
            "unexpected toast: {}",
            remote_toast.text(),
        );

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn generates_valid_uuid_v4() {
        let id = new_uuid_v4();
        assert_eq!(id.len(), 36);
        let bytes = id.as_bytes();
        assert_eq!(bytes[8], b'-');
        assert_eq!(bytes[13], b'-');
        assert_eq!(bytes[14], b'4');
        assert_eq!(bytes[18], b'-');
        assert!(matches!(bytes[19], b'8' | b'9' | b'a' | b'b'));
        assert_eq!(bytes[23], b'-');
    }

    #[test]
    fn renders_aria_yaml_snapshot_and_collects_refs() {
        let raw = json!({
            "marker": ARIA_SNAPSHOT_SCRIPT_MARKER,
            "root": {
                "kind": "role",
                "role": "document",
                "name": "Example",
                "children": [
                    {
                        "kind": "role",
                        "role": "heading",
                        "name": "Hello",
                        "attributes": ["level=1"],
                        "children": []
                    },
                    {
                        "kind": "role",
                        "role": "button",
                        "name": "Sign in",
                        "ref": "@e1",
                        "attributes": [],
                        "children": []
                    }
                ]
            },
            "refs": [
                {
                    "ref": "@e1",
                    "fingerprint": { "role": "button", "name": "Sign in", "tagName": "button", "type": "", "ariaLabel": "" }
                }
            ],
            "truncated": false,
            "stats": { "nodeCount": 3, "refCount": 1, "textLength": 0, "iframeCount": 0, "maxDepth": 1 }
        });
        let (yaml, truncated, stats, refs) = format_aria_snapshot(&raw);
        assert!(!truncated);
        assert_eq!(
            yaml,
            "- document \"Example\"\n  - heading \"Hello\" [level=1]\n  - button \"Sign in\" [ref=@e1]"
        );
        assert_eq!(stats["refCount"], 1);
        assert!(refs.contains_key("@e1"));
    }

    #[test]
    fn parses_key_chords() {
        let ctrl_a = parse_key_spec("Control+a");
        assert_eq!(ctrl_a.modifiers, 2);
        assert_eq!(ctrl_a.key, "a");
        assert_eq!(ctrl_a.code, "KeyA");
        let enter = parse_key_spec("Enter");
        assert_eq!(enter.key_code, 13);
        assert_eq!(enter.text.as_deref(), Some("\r"));
    }

    /// Stops the browser of a test, also when the test fails.
    struct StopsBrowser {
        handle: BrowserHandle,
        profile: PathBuf,
    }

    impl Drop for StopsBrowser {
        fn drop(&mut self) {
            self.handle.send(BrowserCommand::Shutdown);
            std::thread::sleep(Duration::from_millis(100));
            let _ = std::fs::remove_dir_all(&self.profile);
        }
    }

    #[test]
    fn cdp_automation_end_to_end_when_chromium_is_installed() {
        if find_browser_binary().is_none() {
            return;
        }
        // Serve a tiny local HTTP page so we exercise the real HTTP/CDP path without network access.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind test server");
        let addr = listener.local_addr().unwrap();
        let html = "<!doctype html><html><head><title>hexu Test</title></head><body><h1>Hello hexu</h1><input aria-label=\"Name\" id=\"n\"/><button id=\"go\" onclick=\"document.querySelector('h1').textContent='Hi '+document.getElementById('n').value; console.log('clicked-ok');\">Submit</button></body></html>";
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            html.len(),
            html
        );
        std::thread::spawn(move || {
            use std::io::{Read, Write};
            for stream in listener.incoming().take(6).flatten() {
                let mut stream = stream;
                let mut buf = [0u8; 512];
                let _ = stream.read(&mut buf);
                let _ = stream.write_all(response.as_bytes());
                let _ = stream.flush();
            }
        });

        let test_profile = std::env::temp_dir().join(format!("hexu-ui-cdp-test-{}", new_uuid_v4()));
        let (handle, _rx) =
            spawn_browser_engine_with_profile(egui::Context::default(), Some(test_profile.clone()));
        let _stopped = StopsBrowser { handle: handle.clone(), profile: test_profile };
        let url = format!("http://{addr}/");

        let new_tab = handle
            .execute_automation(
                json!({
                    "type": "browser.automation.execute.request",
                    "requestId": "req-1",
                    "workspaceId": "ws-test",
                    "command": { "command": "new_tab", "args": { "url": url } }
                }),
                None,
            )
            .blocking_recv()
            .expect("new_tab reply");
        assert_eq!(new_tab["ok"], true, "new_tab failed: {new_tab}");
        let browser_id = new_tab["result"]["browserId"]
            .as_str()
            .expect("browserId")
            .to_owned();

        let listed = handle
            .execute_automation(
                json!({
                    "type": "browser.automation.execute.request",
                    "requestId": "req-2",
                    "workspaceId": "ws-test",
                    "command": { "command": "list_tabs", "args": {} }
                }),
                None,
            )
            .blocking_recv()
            .expect("list_tabs reply");
        assert_eq!(listed["ok"], true);
        assert_eq!(listed["result"]["tabs"].as_array().unwrap().len(), 1);

        let snap = handle
            .execute_automation(
                json!({
                    "type": "browser.automation.execute.request",
                    "requestId": "req-3",
                    "workspaceId": "ws-test",
                    "command": { "command": "snapshot", "args": { "browserId": browser_id } }
                }),
                None,
            )
            .blocking_recv()
            .expect("snapshot reply");
        assert_eq!(snap["ok"], true, "snapshot failed: {snap}");
        let yaml = snap["result"]["snapshot"].as_str().unwrap();
        assert!(yaml.contains("Hello hexu"), "unexpected snapshot: {yaml}");
        assert!(yaml.contains("ref=@e1") && yaml.contains("ref=@e2"), "missing refs: {yaml}");

        let filled = handle
            .execute_automation(
                json!({
                    "type": "browser.automation.execute.request",
                    "requestId": "req-4",
                    "command": { "command": "fill", "args": { "browserId": browser_id, "ref": "@e1", "value": "Paseo" } }
                }),
                None,
            )
            .blocking_recv()
            .expect("fill reply");
        assert_eq!(filled["ok"], true, "fill failed: {filled}");

        let clicked = handle
            .execute_automation(
                json!({
                    "type": "browser.automation.execute.request",
                    "requestId": "req-5",
                    "command": { "command": "click", "args": { "browserId": browser_id, "ref": "@e2", "button": "left", "doubleClick": false, "modifiers": [] } }
                }),
                None,
            )
            .blocking_recv()
            .expect("click reply");
        assert_eq!(clicked["ok"], true, "click failed: {clicked}");

        let eval = handle
            .execute_automation(
                json!({
                    "type": "browser.automation.execute.request",
                    "requestId": "req-6",
                    "command": { "command": "evaluate", "args": { "browserId": browser_id, "function": "() => document.querySelector('h1').textContent" } }
                }),
                None,
            )
            .blocking_recv()
            .expect("eval reply");
        assert_eq!(eval["ok"], true, "eval failed: {eval}");
        assert_eq!(eval["result"]["resultJson"], "\"Hi Paseo\"");

        let shot = handle
            .execute_automation(
                json!({
                    "type": "browser.automation.execute.request",
                    "requestId": "req-7",
                    "command": { "command": "screenshot", "args": { "browserId": browser_id, "fullPage": false } }
                }),
                None,
            )
            .blocking_recv()
            .expect("screenshot reply");
        assert_eq!(shot["ok"], true, "screenshot failed: {shot}");
        assert_eq!(shot["result"]["mimeType"], "image/png");
        assert!(shot["result"]["width"].as_u64().unwrap_or(0) > 0);

        let logs = handle
            .execute_automation(
                json!({
                    "type": "browser.automation.execute.request",
                    "requestId": "req-8",
                    "command": { "command": "logs", "args": { "browserId": browser_id, "maxEntries": 20 } }
                }),
                None,
            )
            .blocking_recv()
            .expect("logs reply");
        assert_eq!(logs["ok"], true);
        let console_msgs: String = logs["result"]["console"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|e| e.get("message").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join(" ");
        assert!(console_msgs.contains("clicked-ok"), "missing console log: {console_msgs}");

        // Both requests wait in line, so the message has arrived when the engine turns to the second.
        for i in 0..20 {
            let ask = |command: Value| {
                let request = json!({
                    "type": "browser.automation.execute.request",
                    "requestId": format!("req-said-{i}"),
                    "command": command,
                });
                handle.execute_automation(request, None)
            };
            let said = ask(json!({
                "command": "evaluate",
                "args": { "browserId": browser_id, "function": format!("() => console.log('said-{i}')") },
            }));
            let logs = ask(json!({ "command": "logs", "args": { "browserId": browser_id, "maxEntries": 1 } }));
            assert_eq!(said.blocking_recv().expect("evaluate reply")["ok"], true);
            let logs = logs.blocking_recv().expect("logs reply");
            assert_eq!(logs["result"]["console"][0]["message"], format!("said-{i}"), "{logs}");
        }

        let closed = handle
            .execute_automation(
                json!({
                    "type": "browser.automation.execute.request",
                    "requestId": "req-9",
                    "command": { "command": "close_tab", "args": { "browserId": browser_id } }
                }),
                None,
            )
            .blocking_recv()
            .expect("close_tab reply");
        assert_eq!(closed["ok"], true);
    }

    #[test]
    fn a_page_that_never_answers_does_not_hold_up_closing_its_tab() {
        if find_browser_binary().is_none() {
            return;
        }
        // Takes connections and keeps them open without an answer.
        let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", silent.local_addr().unwrap());
        let again = url.clone();

        let profile = std::env::temp_dir().join(format!("hexu-ui-cdp-test-{}", new_uuid_v4()));
        let (handle, events) =
            spawn_browser_engine_with_profile(egui::Context::default(), Some(profile.clone()));
        let _stopped = StopsBrowser { handle: handle.clone(), profile };
        handle.send(BrowserCommand::OpenTab { workspace_id: "ws".into(), url, activate: true });
        let next_tabs = || loop {
            match events.recv_timeout(Duration::from_secs(60)).expect("the tabs") {
                BrowserEvent::TabsChanged(tabs) => return tabs,
                BrowserEvent::Status { error, .. } => assert_eq!(error, None),
                _ => continue,
            }
        };
        let browser_id = next_tabs()[0].browser_id.clone();
        handle.send(BrowserCommand::Navigate { browser_id: browser_id.clone(), url: again });
        // What the pointer did over the page before is still queued.
        for x in 0..200 {
            handle.send(BrowserCommand::Mouse {
                browser_id: browser_id.clone(),
                kind: BrowserMouseKind::Moved,
                x: f64::from(x),
                y: 10.0,
                button: BrowserMouseButton::None,
                clicks: 0,
                modifiers: 0,
                delta_x: 0.0,
                delta_y: 0.0,
            });
        }
        let closed_at = crate::time::Instant::now();
        handle.close_tab(browser_id);
        while !next_tabs().is_empty() {}
        let took = closed_at.elapsed();
        assert!(took < Duration::from_secs(1), "{took:?}");
    }

    #[test]
    fn a_failed_navigation_is_forgotten_once_a_page_loads() {
        if find_browser_binary().is_none() {
            return;
        }
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let good = format!("http://{}/", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            use std::io::{Read, Write};
            let page = "<title>Works</title>";
            let head = "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close";
            let response = format!("{head}\r\nContent-Length: {}\r\n\r\n{page}", page.len());
            for mut stream in listener.incoming().flatten() {
                let _ = stream.read(&mut [0u8; 512]);
                let _ = stream.write_all(response.as_bytes());
            }
        });
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let refused = format!("http://{}/", closed.local_addr().unwrap());
        drop(closed);

        let profile = std::env::temp_dir().join(format!("hexu-ui-cdp-test-{}", new_uuid_v4()));
        let (handle, events) =
            spawn_browser_engine_with_profile(egui::Context::default(), Some(profile.clone()));
        let _stopped = StopsBrowser { handle: handle.clone(), profile };
        let wait = |what: &str, done: &dyn Fn(&BrowserTabSummary) -> bool| {
            let deadline = crate::time::Instant::now() + Duration::from_secs(30);
            let mut last = None;
            loop {
                match events.recv_deadline(deadline) {
                    Ok(BrowserEvent::TabsChanged(tabs)) => last = tabs.into_iter().next(),
                    Ok(BrowserEvent::Status { error, .. }) => assert_eq!(error, None, "{what}"),
                    Ok(_) => {}
                    Err(err) => panic!("{what}: {err}, last {last:?}"),
                }
                if let Some(tab) = last.as_ref().filter(|tab| done(tab)) {
                    return tab.clone();
                }
            }
        };
        let works = |tab: &BrowserTabSummary| tab.title == "Works" && !tab.is_loading && tab.error.is_none();
        // The title changes once Chromium shows its own page about the failure.
        let failed = |tab: &BrowserTabSummary| tab.title != "Works" && !tab.is_loading && tab.error.is_some();

        handle.send(BrowserCommand::OpenTab { workspace_id: "ws".into(), url: good.clone(), activate: false });
        let browser_id = wait("first page", &works).browser_id;
        let navigate = |url: &str| {
            handle.send(BrowserCommand::Navigate { browser_id: browser_id.clone(), url: url.to_owned() });
        };

        navigate(&refused);
        let error = wait("refused", &failed).error;
        assert_eq!(error.as_deref(), Some("Navigation failed: net::ERR_CONNECTION_REFUSED"));
        handle.send(BrowserCommand::Back { browser_id: browser_id.clone() });
        wait("back", &works);

        navigate(&refused);
        wait("refused again", &failed);
        navigate(&good);
        wait("another address", &works);
    }

    /// Starts an engine and a server whose first page opens dialogs and other pages.
    fn engine_with_pages() -> Option<(StopsBrowser, Receiver<BrowserEvent>, String)> {
        if find_browser_binary().is_none() {
            eprintln!("not run: Chromium is missing");
            return None;
        }
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            use std::io::{Read, Write};
            for mut stream in listener.incoming().flatten() {
                // Chromium also opens connections on which it asks nothing yet.
                std::thread::spawn(move || {
                    let mut request = [0u8; 512];
                    let read = stream.read(&mut request).unwrap_or(0);
                    let page = if request[..read].starts_with(b"GET /second") {
                        "<title>Second</title><button onclick='window.close()'>Close me</button>"
                    } else if request[..read].starts_with(b"GET /outer") {
                        "<title>Outer</title><script>var out = 'global', args = 1, value = 2, read = 3</script>\
                         <div style='height: 900px'>Outer text</div>\
                         <iframe src=/middle title=Middle style='width: 500px; height: 300px; margin-left: 40px; border: 7px solid; padding: 9px'></iframe>"
                    } else if request[..read].starts_with(b"GET /middle") {
                        // 127.0.0.1 and localhost are two sites, so the inner frame has its own process.
                        "<div style='height: 500px'>Middle text</div><button onclick='this.textContent = \"Pressed\"'>Near</button>\
                         <iframe title=Inner style='width: 400px; height: 200px; transform: scale(0.8)'></iframe>\
                         <script>document.querySelector('iframe').src = '//localhost:' + location.port + '/inner'</script>"
                    } else if request[..read].starts_with(b"GET /inner") {
                        "<div style='height: 400px'>Inner text</div><button onclick='this.textContent = \"Reached\"'>Far</button>\
                         <input aria-label=Name><select aria-label=Size><option>S<option>L</select><input type=file aria-label=File>"
                    } else if request[..read].starts_with(b"GET /prompt") {
                        "<title>Prompt</title><h1>-</h1><button style='position: fixed; inset: 0; width: 100%' \
                         onclick=\"document.querySelector('h1').textContent = 'got ' + prompt('Name?', 'Ann')\">Ask</button>"
                    } else {
                        "<title>First</title><h1>-</h1>\
                         <button onclick=\"document.querySelector('h1').textContent = 'got ' + confirm('Sure?')\">Ask</button>\
                         <a href=/second target=_blank>Link</a>"
                    };
                    let head = "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close";
                    let response = format!("{head}\r\nContent-Length: {}\r\n\r\n{page}", page.len());
                    let _ = stream.write_all(response.as_bytes());
                });
            }
        });
        let profile = std::env::temp_dir().join(format!("hexu-ui-cdp-test-{}", new_uuid_v4()));
        let (handle, events) =
            spawn_browser_engine_with_profile(egui::Context::default(), Some(profile.clone()));
        Some((StopsBrowser { handle, profile }, events, url))
    }

    /// The answer an agent gets for a browser command.
    fn agent_command(handle: &BrowserHandle, command: &str, args: Value) -> Value {
        let request = json!({
            "type": "browser.automation.execute.request",
            "requestId": command,
            "workspaceId": "ws-test",
            "command": { "command": command, "args": args },
        });
        let answer = handle.execute_automation(request, None).blocking_recv().expect(command);
        println!("{answer}");
        assert_eq!(answer["ok"], true, "{command}: {answer}");
        answer
    }

    /// The IDs of the tabs an agent sees, once there are `count`.
    fn agent_tabs(handle: &BrowserHandle, count: usize) -> Vec<Value> {
        for _ in 0..300 {
            let listed = agent_command(handle, "list_tabs", json!({}));
            let tabs = listed["result"]["tabs"].as_array().unwrap();
            if tabs.len() == count {
                return tabs.clone();
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        panic!("never {count} tabs");
    }

    #[test]
    fn commands_to_a_page_that_closes_end_with_it() {
        let mut unanswered = Unanswered::default();
        let mut ask = |id: u64, session: Option<&str>| {
            let (reply, answer) = oneshot::channel();
            unanswered.0.insert(id, (session.map(str::to_owned), reply));
            answer
        };
        let (mut click, mut other, mut late) = (ask(1, Some("a")), ask(2, Some("b")), ask(3, Some("a")));
        let mut whole = ask(4, None);
        unanswered.answer(3, &json!({ "id": 3, "error": { "code": -32001, "message": "Session with given id not found." } }));
        assert_eq!(late.try_recv(), Ok(Err(PAGE_CLOSED.to_owned())));
        assert!(click.try_recv().is_err());
        unanswered.end_session("a");
        assert_eq!(click.try_recv(), Ok(Err(PAGE_CLOSED.to_owned())));
        assert!(other.try_recv().is_err() && whole.try_recv().is_err());
        unanswered.answer(2, &json!({ "id": 2, "result": { "done": true } }));
        assert_eq!(other.try_recv(), Ok(Ok(json!({ "done": true }))));

        let closed = || Err(PAGE_CLOSED.to_owned());
        assert_eq!(input_result(closed(), true), Ok(()));
        assert_eq!(input_result(closed(), false).unwrap_err().0, "browser_tab_closed");
        assert_eq!(input_result(Err("Browser tab closed".to_owned()), true).unwrap_err().0, "browser_unknown_error");
    }

    #[test]
    fn a_page_that_closes_leaves_no_command_waiting() {
        let Some((browser, _events, url)) = engine_with_pages() else { return };
        let handle = &browser.handle;
        // A page may close itself only if a page opened it.
        let opened = agent_command(handle, "new_tab", json!({ "url": url }));
        let first = &opened["result"]["browserId"];
        agent_command(handle, "snapshot", json!({ "browserId": first }));
        agent_command(handle, "click", json!({ "browserId": first, "ref": "@e2" }));
        let id = agent_tabs(handle, 2)[1]["browserId"].clone();
        agent_command(handle, "wait", json!({ "browserId": id, "text": "Close me" }));
        let began = crate::time::Instant::now();
        let request = json!({
            "type": "browser.automation.execute.request",
            "requestId": "forever",
            "workspaceId": "ws-test",
            "command": { "command": "evaluate", "args": {
                "browserId": id,
                "function": "() => { window.close(); return new Promise(() => {}); }",
            } },
        });
        let answer = handle.execute_automation(request, None).blocking_recv().unwrap();
        assert_eq!(answer["ok"], false, "{answer}");
        assert!(answer["error"]["message"].as_str().unwrap().contains(PAGE_CLOSED), "{answer}");
        assert!(began.elapsed() < Duration::from_secs(15), "it waited for the time limit");
    }

    #[test]
    fn a_click_that_opens_a_dialog_is_answered_with_the_dialog() {
        let Some((browser, _events, url)) = engine_with_pages() else { return };
        let opened = agent_command(&browser.handle, "new_tab", json!({ "url": url }));
        let id = &opened["result"]["browserId"];
        agent_command(&browser.handle, "snapshot", json!({ "browserId": id }));
        let clicked = agent_command(&browser.handle, "click", json!({ "browserId": id, "ref": "@e1" }));
        assert_eq!(clicked["dialogs"].as_array().map(Vec::len), Some(1), "{clicked}");
        assert_eq!(clicked["dialogs"][0]["type"], "confirm");
        assert_eq!(clicked["dialogs"][0]["message"], "Sure?");
        assert_eq!(clicked["dialogs"][0]["action"], "dismissed");
        agent_command(&browser.handle, "wait", json!({ "browserId": id, "text": "got false" }));
    }

    /// The ref of the element that a snapshot describes with `text`.
    fn ref_of(snapshot: &Value, text: &str) -> String {
        let yaml = snapshot["result"]["snapshot"].as_str().unwrap();
        let line = yaml.lines().find(|line| line.contains(text)).unwrap_or_else(|| panic!("no {text} in {yaml}"));
        let (_, found) = line.split_once("[ref=").unwrap_or_else(|| panic!("no ref in {line}"));
        found.split(']').next().unwrap().to_owned()
    }

    #[test]
    fn agents_read_and_operate_the_frames_of_a_page() {
        let Some((browser, _events, url)) = engine_with_pages() else { return };
        let on = |command: &str, args: Value| agent_command(&browser.handle, command, args);
        let id = on("new_tab", json!({ "url": format!("{url}outer") }))["result"]["browserId"].clone();
        on("wait", json!({ "browserId": id, "text": "Inner text" }));
        let snapshot = on("snapshot", json!({ "browserId": id }));
        let yaml = snapshot["result"]["snapshot"].as_str().unwrap();
        let depth = |text: &str| {
            let line = yaml.lines().find(|line| line.contains(text)).unwrap_or_else(|| panic!("no {text} in {yaml}"));
            line.len() - line.trim_start().len()
        };
        assert!(depth("Middle\"") < depth("Middle text"), "{yaml}");
        assert!(depth("Middle text") < depth("Inner text"), "{yaml}");
        assert_eq!(snapshot["result"]["stats"]["iframeCount"], 2);
        let refs: Vec<&str> = yaml.split("[ref=").skip(1).map(|rest| rest.split(']').next().unwrap()).collect();
        assert_eq!(refs.iter().collect::<HashSet<_>>().len(), refs.len(), "{yaml}");

        let (near, far) = (ref_of(&snapshot, "\"Near\""), ref_of(&snapshot, "\"Far\""));
        on("click", json!({ "browserId": id, "ref": near }));
        on("wait", json!({ "browserId": id, "text": "Pressed" }));
        let snapshot = on("snapshot", json!({ "browserId": id }));
        assert_eq!(ref_of(&snapshot, "\"Far\""), far);
        on("click", json!({ "browserId": id, "ref": far }));
        on("wait", json!({ "browserId": id, "text": "Reached" }));

        let (name, size) = (ref_of(&snapshot, "\"Name\""), ref_of(&snapshot, "\"Size\""));
        let value_of = |element: &str| {
            let args = json!({ "browserId": id, "ref": element, "function": "(el) => el.value + ' in ' + el.ownerDocument.location.pathname" });
            on("evaluate", args)["result"]["resultJson"].clone()
        };
        on("fill", json!({ "browserId": id, "ref": name, "value": "Ann" }));
        on("type", json!({ "browserId": id, "ref": name, "text": "a" }));
        on("select", json!({ "browserId": id, "ref": size, "value": "L" }));
        assert_eq!(value_of(&name), "\"Anna in /inner\"");
        assert_eq!(value_of(&size), "\"L in /inner\"");
        on("hover", json!({ "browserId": id, "ref": name }));
    }

    #[test]
    fn agents_read_page_globals_with_any_name() {
        let Some((browser, _events, url)) = engine_with_pages() else { return };
        let on = |command: &str, args: Value| agent_command(&browser.handle, command, args);
        let id = on("new_tab", json!({ "url": format!("{url}outer") }))["result"]["browserId"].clone();
        for (function, expected) in [
            ("() => [out, args, value, read]", "[\"global\",1,2,3]"),
            ("[out, args, value, read] // no function", "[\"global\",1,2,3]"),
            ("async () => { await null; return out }", "\"global\""),
            ("() => {}", "null"),
        ] {
            let answer = on("evaluate", json!({ "browserId": id, "function": function }));
            assert_eq!(answer["result"]["resultJson"], expected, "{function}");
        }
    }

    #[test]
    fn a_question_after_a_click_of_the_user_waits_for_their_answer() {
        let Some((browser, events, url)) = engine_with_pages() else { return };
        let handle = &browser.handle;
        let url = format!("{url}prompt");
        handle.send(BrowserCommand::OpenTab { workspace_id: "ws-test".into(), url: url.clone(), activate: true });
        let id = agent_tabs(handle, 1)[0]["browserId"].as_str().unwrap().to_owned();
        let click = || {
            for kind in [BrowserMouseKind::Moved, BrowserMouseKind::Pressed, BrowserMouseKind::Released] {
                handle.send(BrowserCommand::Mouse {
                    browser_id: id.clone(),
                    kind,
                    x: 200.0,
                    y: 200.0,
                    button: BrowserMouseButton::Left,
                    clicks: 1,
                    modifiers: 0,
                    delta_x: 0.0,
                    delta_y: 0.0,
                });
            }
        };
        let question = |is_open: bool| loop {
            let event = events.recv_timeout(Duration::from_secs(30)).expect("the question");
            if let BrowserEvent::TabsChanged(tabs) = event
                && tabs[0].dialog.is_some() == is_open
            {
                break tabs[0].dialog.clone();
            }
        };
        let expected = PageDialog { kind: "prompt".into(), message: "Name?".into(), default_text: "Ann".into() };

        // An agent used the tab before, which ends with the click.
        agent_command(handle, "wait", json!({ "browserId": id, "text": "Ask" }));
        click();
        assert_eq!(question(true), Some(expected.clone()));
        let request = json!({
            "type": "browser.automation.execute.request",
            "requestId": "meanwhile",
            "workspaceId": "ws-test",
            "command": { "command": "snapshot", "args": { "browserId": id } },
        });
        let refused = handle.execute_automation(request, None).blocking_recv().unwrap();
        println!("{refused}");
        assert_eq!(refused["ok"], false);
        assert_eq!(refused["error"]["retryable"], true);
        assert!(refused["error"]["message"].as_str().unwrap().contains("Name?"), "{refused}");
        handle.send(BrowserCommand::Resize { browser_id: id.clone(), width: 700, height: 500, dpr: 1.0 });
        handle.send(BrowserCommand::AnswerDialog { browser_id: id.clone(), accept: true, text: "Bea".into() });
        question(false);
        agent_command(handle, "wait", json!({ "browserId": id, "text": "got Bea" }));
        let size = json!({ "browserId": id, "function": "() => innerWidth" });
        assert_eq!(agent_command(handle, "evaluate", size)["result"]["resultJson"], "700");

        // Leaving the page answers for the user.
        click();
        assert_eq!(question(true), Some(expected));
        handle.send(BrowserCommand::Navigate { browser_id: id.clone(), url: url.replace("prompt", "second") });
        question(false);
        agent_command(handle, "wait", json!({ "browserId": id, "text": "Close me" }));
    }

    #[test]
    fn pages_opened_by_a_page_are_tabs_until_they_close() {
        let Some((browser, events, url)) = engine_with_pages() else { return };
        let handle = &browser.handle;
        handle.send(BrowserCommand::OpenTab { workspace_id: "ws-test".into(), url, activate: true });
        let first = agent_tabs(handle, 1)[0]["browserId"].clone();
        agent_command(handle, "snapshot", json!({ "browserId": first }));
        let clicked = agent_command(handle, "click", json!({ "browserId": first, "ref": "@e2" }));

        // An agent's click leaves the tab in front that the user looks at.
        let tabs = agent_tabs(handle, 2);
        let second = tabs[1]["browserId"].clone();
        assert_eq!(tabs[1]["workspaceId"], "ws-test");
        assert_eq!(tabs[0]["isActive"], true);
        assert_eq!(tabs[1]["isActive"], false);
        agent_command(handle, "wait", json!({ "browserId": second, "text": "Close me" }));
        agent_command(handle, "snapshot", json!({ "browserId": second }));
        agent_command(handle, "click", json!({ "browserId": second, "ref": "@e1" }));
        assert_eq!(agent_tabs(handle, 1)[0]["browserId"], first);

        // The user's click brings the page to the front.
        for kind in [BrowserMouseKind::Moved, BrowserMouseKind::Pressed, BrowserMouseKind::Released] {
            handle.send(BrowserCommand::Mouse {
                browser_id: first.as_str().unwrap().into(),
                kind,
                x: clicked["result"]["x"].as_f64().unwrap(),
                y: clicked["result"]["y"].as_f64().unwrap(),
                button: BrowserMouseButton::Left,
                clicks: 1,
                modifiers: 0,
                delta_x: 0.0,
                delta_y: 0.0,
            });
        }
        let tabs = agent_tabs(handle, 2);
        assert_eq!(tabs[1]["isActive"], true);
        let activated: Vec<String> = events
            .try_iter()
            .filter_map(|event| match event {
                BrowserEvent::TabActivated(id) => Some(id),
                _ => None,
            })
            .collect();
        assert_eq!(activated, [first.as_str().unwrap(), tabs[1]["browserId"].as_str().unwrap()]);
    }

    #[test]
    fn isolated_profile_url_allows_only_http_and_https_with_host() {
        assert_eq!(
            safe_isolated_profile_url("https://claude.ai/login").as_deref(),
            Ok("https://claude.ai/login")
        );
        assert_eq!(
            safe_isolated_profile_url("http://127.0.0.1:4123/callback?code=1").as_deref(),
            Ok("http://127.0.0.1:4123/callback?code=1")
        );
        for bad in [
            "",
            "   ",
            "javascript:alert(1)",
            "data:text/html,hi",
            "vbscript:msgbox(1)",
            "file:///etc/passwd",
            "chrome://settings",
            "mailto:user@example.com",
            "about:blank",
            "https://",
            "https://claude.ai/a b",
            "https://claude.ai/\nfoo",
            "claude.ai/login",
        ] {
            assert!(
                safe_isolated_profile_url(bad).is_err(),
                "expected rejection for {bad:?}"
            );
        }
    }

    #[test]
    fn isolated_profile_dir_validation_enforces_local_browser_profiles_and_isolation() {
        let root = std::env::temp_dir().join(format!("hexu-ui-iso-val-{}", new_uuid_v4()));
        let profiles_root = root.join("browser-profiles");
        let valid_dir = profiles_root.join("claude-work_1");
        std::fs::create_dir_all(&valid_dir).expect("create valid isolated profile dir");

        // Existing valid isolated profile directory canonicalizes cleanly.
        let validated = validate_isolated_profile_dir(&valid_dir).expect("valid existing dir");
        assert_eq!(validated, std::fs::canonicalize(&valid_dir).unwrap());

        // Not-yet-created child inside existing browser-profiles dir is also accepted.
        let pending_dir = profiles_root.join("codex-new");
        let validated_pending =
            validate_isolated_profile_dir(&pending_dir).expect("valid pending dir");
        assert_eq!(
            validated_pending,
            std::fs::canonicalize(&profiles_root).unwrap().join("codex-new")
        );

        // Reject relative paths, traversal, hidden/invalid leaf names, files, and paths outside browser-profiles.
        assert!(validate_isolated_profile_dir(Path::new("")).is_err());
        assert!(validate_isolated_profile_dir(Path::new("browser-profiles/claude-work")).is_err());
        assert!(validate_isolated_profile_dir(&profiles_root.join("../claude-work")).is_err());
        assert!(validate_isolated_profile_dir(&profiles_root.join(".hidden")).is_err());
        assert!(validate_isolated_profile_dir(&profiles_root.join("bad name!")).is_err());

        let file_path = profiles_root.join("not-a-dir");
        std::fs::write(&file_path, b"x").expect("write file");
        assert!(validate_isolated_profile_dir(&file_path).is_err());

        let outside_dir = root.join("other-dir").join("claude-work");
        std::fs::create_dir_all(&outside_dir).expect("create outside dir");
        assert!(validate_isolated_profile_dir(&outside_dir).is_err());

        // Reject overlap with the default hexu-ui browser profile directory.
        let default_dir = browser_profile_dir();
        assert!(validate_isolated_profile_dir(&default_dir).is_err());

        // Reject CLI homes path under paseo-subscriptions/data/homes.
        let cli_home = root
            .join("paseo-subscriptions")
            .join("data")
            .join("homes")
            .join("browser-profiles")
            .join("claude-1");
        std::fs::create_dir_all(&cli_home).expect("create fake cli home");
        assert!(validate_isolated_profile_dir(&cli_home).is_err());

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let link_profile = profiles_root.join("symlink-profile");
            symlink(&valid_dir, &link_profile).expect("create symlink profile");
            assert!(validate_isolated_profile_dir(&link_profile).is_err());

            let link_parent_host = root.join("symlink-parent");
            std::fs::create_dir_all(&link_parent_host).expect("create host");
            let link_parent = link_parent_host.join("browser-profiles");
            symlink(&profiles_root, &link_parent).expect("create symlink parent");
            assert!(validate_isolated_profile_dir(&link_parent.join("claude-work_1")).is_err());
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn open_in_isolated_profile_queues_validated_request_on_ctx() {
        let root = std::env::temp_dir().join(format!("hexu-ui-iso-queue-{}", new_uuid_v4()));
        let profile = root.join("browser-profiles").join("claude-acct");
        std::fs::create_dir_all(&profile).expect("create profile");

        let ctx = egui::Context::default();
        assert_eq!(take_pending_isolated_profile_open(&ctx), None);

        assert!(open_in_isolated_profile(&ctx, "javascript:alert(1)", &profile, "Work").is_err());
        assert_eq!(take_pending_isolated_profile_open(&ctx), None);

        let req = open_in_isolated_profile(&ctx, "https://claude.ai/login", &profile, "Work")
            .expect("queue isolated open");
        assert_eq!(req.url, "https://claude.ai/login");
        assert_eq!(req.profile_dir, std::fs::canonicalize(&profile).unwrap());
        assert_eq!(req.label, "Work");
        assert_eq!(take_pending_isolated_profile_open(&ctx), Some(req));
        assert_eq!(take_pending_isolated_profile_open(&ctx), None);

        let _ = std::fs::remove_dir_all(&root);
    }
}
