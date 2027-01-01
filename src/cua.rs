pub mod shm;
pub mod vnc;

use crate::client::UiCommand;
use crate::state::{AppState, ConnectionState, ExplorerTab};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use crate::time::{Duration, Instant};

/// Parameters to open a live VNC/SHM stream for the private desktop.
#[derive(Clone)]
pub struct CuaStreamSpec {
    pub stream_id: String,
    pub workspace_id: Option<String>,
    pub agent_id: Option<String>,
    pub mode: vnc::RfbMode,
    pub prefer_shm: bool,
    pub mailbox: vnc::VncMailbox,
}

impl std::fmt::Debug for CuaStreamSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CuaStreamSpec")
            .field("stream_id", &self.stream_id)
            .field("workspace_id", &self.workspace_id)
            .field("agent_id", &self.agent_id)
            .field("mode", &self.mode)
            .finish()
    }
}

/// Last painted geometry of the active interactive desktop canvas, used to forward hover pointer
/// moves and paint the zero-lag remote cursor without invalidating retained panes.
#[derive(Clone, Copy, Debug)]
pub struct ActiveCanvas {
    pub rect: egui::Rect,
    pub full: egui::Vec2,
}

pub const PLUGIN: &str = "cua-driver";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CuaTarget {
    #[default]
    Off,
    Auto,
    ThisComputer,
    PrivateDesktop,
    #[serde(other)]
    Unknown,
}

impl CuaTarget {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Auto => "auto",
            Self::ThisComputer => "this-computer",
            Self::PrivateDesktop => "private-desktop",
            Self::Unknown => "off",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Auto => "Let it choose",
            Self::ThisComputer => "This computer",
            Self::PrivateDesktop => "Its own desktop",
            Self::Unknown => "Unknown",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EffectiveTarget {
    #[default]
    Off,
    ThisComputer,
    PrivateDesktop,
    Unavailable,
    #[serde(other)]
    Unknown,
}

impl EffectiveTarget {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::ThisComputer => "This computer",
            Self::PrivateDesktop => "Its own desktop",
            Self::Unavailable => "Unavailable",
            Self::Unknown => "Unknown",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TargetScope {
    Agent,
    #[default]
    Workspace,
    Global,
    #[serde(other)]
    Unknown,
}

impl TargetScope {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Agent => "agent",
            Self::Workspace => "workspace",
            Self::Global => "global",
            Self::Unknown => "global",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PermissionMode {
    #[default]
    Standard,
    Bounded,
    Unrestricted,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CursorReducedMotion {
    #[default]
    Auto,
    On,
    Off,
    #[serde(other)]
    Unknown,
}

impl CursorReducedMotion {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::On => "on",
            Self::Off => "off",
            Self::Unknown => "auto",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PrivateDesktopIsolation {
    #[default]
    Shared,
    PerAgent,
    #[serde(other)]
    Unknown,
}

impl PrivateDesktopIsolation {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Shared => "shared",
            Self::PerAgent => "per-agent",
            Self::Unknown => "shared",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WorkspaceShareMode {
    #[default]
    Off,
    Ro,
    Rw,
    #[serde(other)]
    Unknown,
}

impl WorkspaceShareMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Ro => "ro",
            Self::Rw => "rw",
            Self::Unknown => "off",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PrivateDesktopState {
    #[default]
    NotInstalled,
    RuntimeStopped,
    ImageMissing,
    Stopped,
    Running,
    Error,
    #[serde(other)]
    Unknown,
}

impl PrivateDesktopState {
    pub const fn label(self) -> &'static str {
        match self {
            Self::NotInstalled => "Not installed",
            Self::RuntimeStopped => "Runtime stopped",
            Self::ImageMissing => "Image missing",
            Self::Stopped => "Stopped",
            Self::Running => "Running",
            Self::Error => "Error",
            Self::Unknown => "Unknown",
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct CuaConfig {
    pub default_target: CuaTarget,
    pub local_control_enabled: bool,
    pub permission_mode: PermissionMode,
    pub cursor_overlay: bool,
    pub cursor_theme: Option<String>,
    pub cursor_reduced_motion: CursorReducedMotion,
    pub private_desktop_isolation: PrivateDesktopIsolation,
    pub private_desktop_share_workspace: WorkspaceShareMode,
    pub private_desktop_runtime: String,
    pub private_desktop_image: String,
    pub custom_binary_path: Option<String>,
    pub custom_socket_path: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct DoctorProbe {
    pub label: String,
    pub status: String,
    pub message: String,
    pub detail: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PermissionStatus {
    pub platform: String,
    pub accessibility: String,
    pub screen_recording: String,
    pub display_server: Option<String>,
    pub summary: String,
    pub action_hint: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LocalDriverStatus {
    pub available: bool,
    pub binary_path: Option<String>,
    pub binary_source: Option<String>,
    pub version: Option<String>,
    pub features: BTreeMap<String, bool>,
    pub socket_path: String,
    pub using_custom_socket: bool,
    pub running: bool,
    pub managed_pid: Option<u32>,
    pub doctor_ok: Option<bool>,
    pub probes: Vec<DoctorProbe>,
    pub permissions: PermissionStatus,
    pub last_checked_at: Option<String>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PrivateDesktopStatus {
    pub runtime: Option<String>,
    pub runtime_available: bool,
    pub runtime_ready: bool,
    pub image: String,
    pub image_ready: bool,
    pub container_name: String,
    pub state: PrivateDesktopState,
    pub isolation: PrivateDesktopIsolation,
    pub workspace_share: WorkspaceShareMode,
    pub error: Option<String>,
    pub setup_hint: Option<String>,
    pub pull: Option<ImagePull>,
}

/// Download of the desktop image. It stays after a failure.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ImagePull {
    pub active: bool,
    pub done: u32,
    pub total: u32,
    pub line: String,
    pub error: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PrerequisiteState {
    Ok,
    Warning,
    Missing,
    /// Waits for an earlier prerequisite.
    Blocked,
    #[default]
    #[serde(other)]
    Unknown,
}

/// Something that computer use needs on the host of the daemon.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Prerequisite {
    pub id: String,
    pub target: EffectiveTarget,
    pub label: String,
    pub state: PrerequisiteState,
    pub detail: String,
    /// Shell command that supplies it.
    pub command: Option<String>,
    /// Control action of the plugin that supplies it.
    pub action: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TakeoverState {
    pub paused: bool,
    pub paused_at: Option<String>,
    pub paused_by: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TargetResolution {
    pub requested: CuaTarget,
    pub source: TargetScope,
    pub agent_override: Option<CuaTarget>,
    pub workspace_default: Option<CuaTarget>,
    pub global_default: CuaTarget,
    pub effective: EffectiveTarget,
    pub ready: bool,
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TailRemoteStatus {
    pub supported: bool,
    pub unsupported_reason: Option<String>,
    pub installed: bool,
    pub running: bool,
    pub mode: Option<String>,
    pub url: Option<String>,
    pub binary_path: Option<String>,
    pub error: Option<String>,
}

impl TailRemoteStatus {
    /// Returns the trimmed viewer URL when TailRemote is running and exposes a non-empty URL.
    pub fn ready_url(&self) -> Option<&str> {
        self.running
            .then_some(self.url.as_deref())
            .flatten()
            .map(str::trim)
            .filter(|url| !url.is_empty())
    }

    /// Short mode badge label when TailRemote reports its transport mode.
    pub fn mode_label(&self) -> Option<&'static str> {
        match self.mode.as_deref().map(str::trim) {
            Some("tailscale") => Some("Tailscale"),
            Some("direct") => Some("Direct"),
            _ => None,
        }
    }
}

/// Removes query parameters, fragments, and userinfo from a URL before rendering it in UI text,
/// tooltips, titles, or logs so sensitive `?token=` credentials are never exposed.
pub fn redact_url_for_display(url: &str) -> String {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let without_query = trimmed
        .split(['?', '#'])
        .next()
        .unwrap_or(trimmed);
    let Some((scheme, rest)) = without_query.split_once("://") else {
        return without_query.to_owned();
    };
    let (authority, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, ""),
    };
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    format!("{scheme}://{host_port}{path}")
}

/// User-selected transport preference for the Desktop tab.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum CuaTransportPreference {
    #[default]
    Auto,
    TailRemote,
    Vnc,
}

/// Resolved transport backing the CUA Desktop view.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CuaActiveTransport {
    /// Local Linux zero-copy MIT-SHM / DMA-BUF surface.
    Shm,
    /// Optional external TailRemote WebRTC viewer on a remote host.
    TailRemote,
    /// Binary WebSocket VNC stream through the server.
    Vnc,
    /// Screenshot polling fallback (`capture_preview`).
    Preview,
}

impl CuaActiveTransport {
    pub const fn badge_label(self) -> &'static str {
        match self {
            Self::Shm => "SHM",
            Self::TailRemote => "TailRemote",
            Self::Vnc => "VNC",
            Self::Preview => "Preview",
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct CuaStatus {
    pub agent_id: Option<String>,
    pub workspace_id: Option<String>,
    pub config: CuaConfig,
    pub resolution: TargetResolution,
    pub local: LocalDriverStatus,
    pub private_desktop: PrivateDesktopStatus,
    pub takeover: TakeoverState,
    pub hints: Vec<String>,
    /// Empty with plugins that do not check them.
    pub prerequisites: Vec<Prerequisite>,
    /// Optional external TailRemote host status reported by `cua-driver`.
    #[serde(default)]
    pub tailremote: Option<TailRemoteStatus>,
    pub updated_at: String,
}

impl CuaStatus {
    /// Whether CUA has an active target, running driver/desktop, or paused takeover.
    pub fn is_active(&self) -> bool {
        self.takeover.paused
            || matches!(
                self.resolution.effective,
                EffectiveTarget::ThisComputer | EffectiveTarget::PrivateDesktop
            )
            || self.local.running
            || self.private_desktop.state == PrivateDesktopState::Running
    }

    /// Whether the user has the agent's own desktop to click and type in.
    pub fn controls_desktop(&self) -> bool {
        self.takeover.paused
            && self.private_desktop.state == PrivateDesktopState::Running
            && matches!(self.resolution.requested, CuaTarget::PrivateDesktop | CuaTarget::Auto)
    }

    /// Whether there is a picture of `screen` to show.
    pub fn has_picture(&self, screen: Screen) -> bool {
        match screen {
            Screen::ThisComputer => self.config.local_control_enabled && self.local.running,
            Screen::OwnDesktop => self.private_desktop.state == PrivateDesktopState::Running,
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct PreviewReply {
    ok: bool,
    base64: Option<String>,
    error: Option<String>,
    hash: Option<String>,
    unchanged: bool,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct InputReply {
    ok: bool,
    error: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct ControlReply {
    ok: bool,
    message: Option<String>,
    status: Option<CuaStatus>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CuaWatchTarget {
    pub workspace_id: Option<String>,
    pub agent_id: Option<String>,
}

/// A screen that an agent may work on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Screen {
    ThisComputer,
    #[default]
    OwnDesktop,
}

impl Screen {
    const fn target(self) -> CuaTarget {
        match self {
            Self::ThisComputer => CuaTarget::ThisComputer,
            Self::OwnDesktop => CuaTarget::PrivateDesktop,
        }
    }
}

/// An answer to `capture_preview`, decoded away from the thread of the interface.
#[derive(Clone, Debug)]
pub struct Picture {
    /// Missing with plugins that answer at once instead of waiting for a change.
    hash: Option<String>,
    /// Missing while the screen looks as before.
    image: Option<egui::ColorImage>,
}

pub fn read_picture(output: Value) -> Result<Picture, String> {
    let reply: PreviewReply =
        serde_json::from_value(output).map_err(|err| format!("Invalid picture: {err}"))?;
    if !reply.ok {
        return Err(reply.error.unwrap_or_else(|| "No picture of the screen.".into()));
    }
    let image = match reply.base64 {
        Some(data) => Some(decode_preview_image(&data)?),
        None if reply.unchanged => None,
        None => return Err("The answer has no picture.".into()),
    };
    Ok(Picture { hash: reply.hash, image })
}

/// What [`CuaState::poll`] wants next.
pub enum Poll {
    Ask(UiCommand),
    Later(Duration),
    /// The daemon still waits for the screen to change.
    Waiting,
}

/// The live picture of one [`Screen`].
#[derive(Default)]
pub struct CuaPreview {
    pub error: Option<String>,
    call: Option<u64>,
    ask_at: Option<Instant>,
    /// In full size and without a pause, for the user to work in.
    control: bool,
    hash: Option<String>,
    pending: Option<egui::ColorImage>,
    texture: Option<egui::TextureHandle>,
    /// Active zero-copy `Bgra8Unorm` GPU surface when local Linux MIT-SHM 1.2 is attached.
    shm_surface: Option<shm::ShmSurfaceState>,
    /// 1x1 sentinel texture nudged via `set_partial` to notify wgpu damage tracking without
    /// reallocating textures, recreating bind groups, or repainting any retained pane.
    shm_damage_sentinel: Option<egui::TextureHandle>,
    /// Remote cursor sprite decoded from RFB `Cursor` (`-239`) or XFixes, uploaded on shape change.
    pub cursor_texture: Option<egui::TextureHandle>,
    pub cursor_hotspot: [u16; 2],
    pub cursor_hidden: bool,
    pub has_remote_cursor: bool,
}

impl CuaPreview {
    pub fn texture(&mut self, ctx: &egui::Context) -> Option<&egui::TextureHandle> {
        if let Some(image) = self.pending.take() {
            self.upload_full(ctx, image);
        }
        self.texture.as_ref()
    }

    /// Returns `(TextureId, resolution)` from the zero-copy SHM GPU surface when active, else
    /// falls back to the managed egui `TextureHandle`.
    pub fn display_texture(&mut self, ctx: &egui::Context) -> Option<(egui::TextureId, egui::Vec2)> {
        if let Some((id, [w, h])) =
            self.shm_surface.as_ref().and_then(shm::ShmSurfaceState::texture_info)
        {
            return Some((id, egui::Vec2::new(w as f32, h as f32)));
        }
        self.texture(ctx).map(|t| (t.id(), t.resolution_vec2()))
    }

    /// Returns the last known pixel resolution `[width, height]` of this preview, if any.
    pub fn resolution(&self) -> Option<[usize; 2]> {
        if let Some((_, [w, h])) =
            self.shm_surface.as_ref().and_then(shm::ShmSurfaceState::texture_info)
        {
            return Some([w as usize, h as usize]);
        }
        self.texture.as_ref().map(egui::TextureHandle::resolution)
    }

    /// Marks the window surface dirty via a 4-byte `set_partial` on a 1x1 sentinel so `egui-wgpu`
    /// presents the freshly written `Bgra8Unorm` texture without stalling or repainting panes.
    pub fn touch_shm_damage(&mut self, ctx: &egui::Context) {
        let pixel = egui::ColorImage::new([1, 1], vec![egui::Color32::TRANSPARENT]);
        match &mut self.shm_damage_sentinel {
            Some(tex) => tex.set_partial([0, 0], pixel, egui::TextureOptions::NEAREST),
            None => {
                self.shm_damage_sentinel = Some(ctx.load_texture(
                    "cua-shm-damage",
                    pixel,
                    egui::TextureOptions::NEAREST,
                ));
            }
        }
    }

    /// Uploads a full image, reusing the existing GPU texture in-place via `set_partial` when
    /// dimensions match (avoids `wgpu::Texture`/`BindGroup` recreation and render-thread stalls).
    /// Returns `true` if the texture was newly created or resized.
    fn upload_full(&mut self, ctx: &egui::Context, image: egui::ColorImage) -> bool {
        match &mut self.texture {
            Some(texture) if texture.resolution() == image.resolution() => {
                texture.set_partial([0, 0], image, egui::TextureOptions::LINEAR);
                false
            }
            Some(texture) => {
                texture.set(image, egui::TextureOptions::LINEAR);
                true
            }
            None => {
                self.texture = Some(ctx.load_texture(
                    "computer-use-screen",
                    image,
                    egui::TextureOptions::LINEAR,
                ));
                true
            }
        }
    }

    /// Applies drained VNC mailbox updates directly to GPU textures.
    /// Returns `true` ONLY when pane layout/chrome needs repainting (initial frame, resize, or
    /// error transition); steady-state 60 FPS dirty-rect updates return `false` so all retained
    /// panels stay on the GPU without layout or tessellation.
    pub fn apply_vnc(&mut self, ctx: &egui::Context, drained: vnc::DrainedVncFrame) -> bool {
        let mut needs_layout = false;
        if let Some(err) = drained.error {
            if self.error.as_deref() != Some(err.as_str()) {
                self.error = Some(err);
                needs_layout = true;
            }
            return needs_layout;
        }
        if self.error.take().is_some() {
            needs_layout = true;
        }
        if let Some(full) = drained.full_frame {
            if self.upload_full(ctx, full) {
                needs_layout = true;
            }
        } else if !drained.patches.is_empty()
            && let Some(texture) = &mut self.texture
        {
            let [tw, th] = texture.resolution();
            for patch in drained.patches {
                let psize = patch.image.resolution();
                if patch.pos[0] + psize[0] <= tw && patch.pos[1] + psize[1] <= th {
                    texture.set_partial(patch.pos, patch.image, egui::TextureOptions::LINEAR);
                }
            }
        }
        if let Some(cursor) = drained.cursor {
            self.has_remote_cursor = true;
            self.cursor_hotspot = cursor.hotspot;
            match cursor.image {
                None => {
                    self.cursor_hidden = true;
                    self.cursor_texture = None;
                }
                Some(img) => {
                    self.cursor_hidden = false;
                    match &mut self.cursor_texture {
                        Some(tex) if tex.resolution() == img.resolution() => {
                            tex.set_partial([0, 0], img, egui::TextureOptions::LINEAR);
                        }
                        Some(tex) => tex.set(img, egui::TextureOptions::LINEAR),
                        None => {
                            self.cursor_texture = Some(ctx.load_texture(
                                "computer-use-cursor",
                                img,
                                egui::TextureOptions::LINEAR,
                            ));
                        }
                    }
                }
            }
        }
        needs_layout
    }
}

/// Mouse or keyboard input for the agent's own desktop, as the VNC protocol has it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum InputEvent {
    Pointer {
        x: u16,
        y: u16,
        buttons: u8,
        /// Only the place changed, so a later place may replace it.
        #[serde(skip)]
        moved: bool,
    },
    Key { keysym: u32, down: bool },
}

/// Input on its way to the desktop. Uses pipelined binary wire RPC when a VNC stream is active,
/// falling back to one-at-a-time JSON `send_input` on older daemons.
#[derive(Default)]
pub struct DesktopControl {
    queue: Vec<InputEvent>,
    call: Option<u64>,
    /// Unacknowledged pipelined binary `desktop_wire` RPCs in flight.
    wire_in_flight: u32,
    pub error: Option<String>,
    /// Mouse buttons that are down.
    pub buttons: u8,
    pub wheel: egui::Vec2,
    /// The widget that shows the desktop.
    pub focus: Option<egui::Id>,
    /// Active desktop canvas geometry from the most recent painted pass.
    pub canvas: Option<ActiveCanvas>,
    /// Flow pass number on which live hover pointer motion was already forwarded by `app_frame`.
    pub hover_handled_pass: Option<u64>,
}

impl DesktopControl {
    /// Most that the plugin takes in one request.
    const BATCH: usize = 512;
    /// Maximum unacked pipelined wire writes before coalescing pure pointer moves.
    const WIRE_WINDOW: u32 = 8;

    fn only_moves(&self) -> bool {
        !self.queue.is_empty()
            && self.queue.iter().all(|ev| matches!(ev, InputEvent::Pointer { moved: true, .. }))
    }

    pub fn push(&mut self, event: InputEvent) {
        if let InputEvent::Pointer { moved: true, .. } = event
            && let Some(last @ InputEvent::Pointer { moved: true, .. }) = self.queue.last_mut()
        {
            *last = event;
        } else {
            self.queue.push(event);
        }
    }

    pub fn tap(&mut self, keysym: u32) {
        self.push(InputEvent::Key { keysym, down: true });
        self.push(InputEvent::Key { keysym, down: false });
    }

    pub fn type_text(&mut self, text: &str) {
        for c in text.chars().filter(|c| *c != '\r') {
            self.tap(char_keysym(c));
        }
    }

    /// Presses `keysym` while the modifiers are down.
    pub fn chord(&mut self, modifiers: egui::Modifiers, keysym: u32) {
        let held = [
            (modifiers.ctrl || modifiers.mac_cmd, 0xffe3),
            (modifiers.shift, 0xffe1),
            (modifiers.alt, 0xffe9),
        ];
        for (_, key) in held.iter().filter(|(on, _)| *on) {
            self.push(InputEvent::Key { keysym: *key, down: true });
        }
        self.tap(keysym);
        for (_, key) in held.iter().rev().filter(|(on, _)| *on) {
            self.push(InputEvent::Key { keysym: *key, down: false });
        }
    }
}

/// The X11 number of the key for a character.
fn char_keysym(c: char) -> u32 {
    match c {
        '\n' => 0xff0d,
        '\t' => 0xff09,
        ' '..='~' | '\u{a0}'..='\u{ff}' => c as u32,
        _ => 0x0100_0000 | c as u32,
    }
}

/// The X11 number of a key that writes no character.
pub fn key_keysym(key: egui::Key) -> Option<u32> {
    use egui::Key;
    Some(match key {
        Key::Backspace => 0xff08,
        Key::Tab => 0xff09,
        Key::Enter => 0xff0d,
        Key::Escape => 0xff1b,
        Key::Home => 0xff50,
        Key::ArrowLeft => 0xff51,
        Key::ArrowUp => 0xff52,
        Key::ArrowRight => 0xff53,
        Key::ArrowDown => 0xff54,
        Key::PageUp => 0xff55,
        Key::PageDown => 0xff56,
        Key::End => 0xff57,
        Key::Insert => 0xff63,
        Key::Delete => 0xffff,
        Key::F1 => 0xffbe,
        Key::F2 => 0xffbf,
        Key::F3 => 0xffc0,
        Key::F4 => 0xffc1,
        Key::F5 => 0xffc2,
        Key::F6 => 0xffc3,
        Key::F7 => 0xffc4,
        Key::F8 => 0xffc5,
        Key::F9 => 0xffc6,
        Key::F10 => 0xffc7,
        Key::F11 => 0xffc8,
        Key::F12 => 0xffc9,
        _ => return None,
    })
}

pub fn decode_preview_image(base64_str: &str) -> Result<egui::ColorImage, String> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(base64_str.trim())
        .map_err(|e| format!("Invalid preview base64: {e}"))?;
    let image = image::load_from_memory(&bytes)
        .map_err(|e| format!("Could not decode preview image: {e}"))?;
    let rgba = image.into_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    Ok(egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()))
}

#[derive(Default)]
pub struct CuaState {
    pub watched: Option<CuaWatchTarget>,
    pub edit_scope: TargetScope,
    pub status: Option<CuaStatus>,
    pub error: Option<String>,
    pub action_error: Option<String>,
    pub notice: Option<String>,
    pub refresh: bool,
    pub pending_call: Option<u64>,
    pub confirm_stop_local: bool,
    pub confirm_stop_private: bool,
    pub confirm_reset_private: bool,
    pub diagnostics_open: bool,
    pub custom_socket_draft: String,
    pub custom_socket_dirty: bool,
    /// Whether the list of what is needed is open. Until the user decides, it is while something is missing.
    pub setup_open: Option<bool>,
    pub control: DesktopControl,
    previews: [CuaPreview; 2],
    watch: u64,
    asked_at: Option<Instant>,
    call: u64,
    /// Active VNC binary stream for [`Screen::OwnDesktop`].
    stream_gen: u64,
    stream_id: Option<String>,
    stream_mode: Option<vnc::RfbMode>,
    stream_target: Option<CuaWatchTarget>,
    stream_mailbox: Option<vnc::VncMailbox>,
    stream_live: bool,
    /// Active local Linux zero-copy MIT-SHM 1.2 connection (1,000+ FPS, zero network).
    shm_conn: Option<shm::ShmConnection>,
    /// Set when the connected daemon/plugin does not support `stream_desktop`; falls back to `capture_preview`.
    pub stream_fallback: bool,
    /// Whether the user explicitly opened the Desktop tab in the workspace tab rail.
    pub tab_open: bool,
    /// Whether the user closed the Desktop tab for the current host session.
    pub tab_dismissed: bool,
    /// Active screen shown in the standalone Desktop tab (`ActiveView::Cua`).
    pub tab_screen: Screen,
    /// Whether the Desktop tab is showing the setup/configuration view instead of the canvas.
    pub tab_settings_open: bool,
    /// Preferred remote desktop transport in the Desktop tab.
    pub transport_pref: CuaTransportPreference,
    /// Whether the non-intrusive TailRemote install hint was dismissed for this session.
    pub tailremote_hint_dismissed: bool,
    /// Embedded Chromium tab ID dedicated to rendering the TailRemote WebRTC viewer.
    pub tailremote_tab_id: Option<String>,
    /// Last TailRemote URL opened in `tailremote_tab_id` (kept private, never rendered raw).
    pub tailremote_loaded_url: Option<String>,
    /// True while waiting for `BrowserCommand::OpenTab` to report the new TailRemote tab ID.
    pub tailremote_pending_open: bool,
    /// Focus widget ID of the embedded TailRemote viewport inside the Desktop tab.
    pub tailremote_viewport_focus: Option<egui::Id>,
}

/// Set in the number of each request for a picture of this app. The compiled page of the plugin asks for
/// pictures as well, and gets its answers as they are.
pub const PICTURE: u64 = 1 << 63;

/// How long the first status may take before the page offers to ask again.
const PATIENCE: Duration = Duration::from_secs(20);

impl CuaState {
    /// How long to go on waiting for the first status. Zero: too long already.
    pub fn patience(&self, now: Instant) -> Duration {
        self.asked_at.map_or(PATIENCE, |at| PATIENCE.saturating_sub(now.saturating_duration_since(at)))
    }

    #[cfg(test)]
    pub fn asked_earlier(&mut self, by: Duration) {
        self.asked_at = self.asked_at.and_then(|at| at.checked_sub(by));
    }

    #[cfg(test)]
    pub const fn watch(&self) -> u64 {
        self.watch
    }

    /// Whether CUA is actively in use (in-flight control or active status).
    pub fn is_active(&self) -> bool {
        self.pending_call.is_some()
            || self.status.as_ref().is_some_and(CuaStatus::is_active)
    }

    fn scope_payload(&self) -> Value {
        let mut obj = serde_json::Map::new();
        if let Some(ws) = self.watched.as_ref().and_then(|w| w.workspace_id.as_deref()) {
            obj.insert("workspaceId".into(), Value::String(ws.to_owned()));
        }
        if let Some(agent) = self.watched.as_ref().and_then(|w| w.agent_id.as_deref()) {
            obj.insert("agentId".into(), Value::String(agent.to_owned()));
        }
        Value::Object(obj)
    }

    pub fn select(&mut self, next: Option<CuaWatchTarget>) -> UiCommand {
        self.watch += 1;
        self.asked_at = Some(Instant::now());
        self.refresh = false;
        if self.watched != next {
            self.watched = next.clone();
            self.status = None;
            self.action_error = None;
            self.notice = None;
            self.confirm_stop_local = false;
            self.confirm_stop_private = false;
            self.confirm_reset_private = false;
            self.previews = Default::default();
            self.control = Default::default();
            self.clear_stream_state(false);
            if next.as_ref().and_then(|w| w.agent_id.as_ref()).is_some() {
                self.edit_scope = TargetScope::Agent;
            } else if next.as_ref().and_then(|w| w.workspace_id.as_ref()).is_some() {
                self.edit_scope = TargetScope::Workspace;
            } else {
                self.edit_scope = TargetScope::Global;
            }
        }
        self.error = None;
        UiCommand::WatchCua(next.map(|target| (self.watch, target)))
    }

    pub fn disconnect(&mut self) {
        self.select(None);
        if self.pending_call.take().is_some() {
            self.action_error = Some("The connection was lost before the request finished.".into());
        }
        self.previews = Default::default();
        self.control = Default::default();
        self.tailremote_loaded_url = None;
        self.tailremote_pending_open = false;
        self.tailremote_viewport_focus = None;
        self.clear_stream_state(true);
    }

    pub fn is_shm_active(&self) -> bool {
        self.shm_conn.is_some()
    }

    pub fn preview_resolution(&self, screen: Screen) -> Option<[usize; 2]> {
        self.previews[screen as usize].resolution()
    }

    fn clear_stream_state(&mut self, reset_fallback: bool) {
        self.stream_gen += 1;
        self.stream_id = None;
        self.stream_mode = None;
        self.stream_target = None;
        self.stream_mailbox = None;
        self.stream_live = false;
        self.shm_conn = None;
        self.previews[Screen::OwnDesktop as usize].shm_surface = None;
        if reset_fallback {
            self.stream_fallback = false;
        }
    }

    pub fn has_live_control_stream(&self) -> bool {
        self.stream_live
            && self.stream_mode == Some(vnc::RfbMode::Control)
            && self.stream_id.is_some()
    }

    /// Starts or switches the live VNC/SHM stream for [`Screen::OwnDesktop`].
    pub fn ensure_stream(&mut self, control: bool, prefer_shm: bool) -> Option<UiCommand> {
        if self.stream_fallback {
            return None;
        }
        let mode = if control { vnc::RfbMode::Control } else { vnc::RfbMode::Preview };
        if self.stream_id.is_some()
            && self.stream_mode == Some(mode)
            && self.stream_target == self.watched
        {
            return None;
        }
        self.stream_gen += 1;
        let generation = self.stream_gen;
        let stream_id = format!("cua-s-{generation}");
        let mailbox = vnc::VncMailbox::new();
        self.stream_id = Some(stream_id.clone());
        self.stream_mode = Some(mode);
        self.stream_target = self.watched.clone();
        self.stream_mailbox = Some(mailbox.clone());
        self.stream_live = false;
        self.shm_conn = None;
        self.control.wire_in_flight = 0;
        let preview = self.preview(Screen::OwnDesktop);
        preview.error = None;
        preview.shm_surface = None;
        if !control {
            preview.has_remote_cursor = false;
            preview.cursor_texture = None;
        }
        Some(UiCommand::StreamCuaDesktop(Some((
            generation,
            CuaStreamSpec {
                stream_id,
                workspace_id: self.watched.as_ref().and_then(|w| w.workspace_id.clone()),
                agent_id: self.watched.as_ref().and_then(|w| w.agent_id.clone()),
                mode,
                prefer_shm,
                mailbox,
            },
        ))))
    }

    /// Stops any active VNC binary stream.
    pub fn stop_stream(&mut self) -> Option<UiCommand> {
        if self.stream_id.is_none() {
            return None;
        }
        self.clear_stream_state(false);
        Some(UiCommand::StreamCuaDesktop(None))
    }

    /// Handles stream open/error/fallback notifications from the connection task.
    /// Returns `true` if UI state changed and needs a pane repaint.
    pub fn stream_status(
        &mut self,
        generation: u64,
        ready: bool,
        error: Option<String>,
        fallback: bool,
    ) -> bool {
        if generation != self.stream_gen {
            return false;
        }
        if ready {
            self.stream_live = true;
            self.preview(Screen::OwnDesktop).error = None;
            return true;
        }
        self.stream_live = false;
        if fallback {
            self.stream_fallback = true;
            self.stream_id = None;
            self.stream_mode = None;
            self.stream_mailbox = None;
            self.control.wire_in_flight = 0;
            // Clear any transient error so capture_preview fallback takes over cleanly.
            self.preview(Screen::OwnDesktop).error = None;
            return true;
        }
        if let Some(err) = error {
            self.preview(Screen::OwnDesktop).error = Some(err);
            return true;
        }
        false
    }

    /// Applies pending dirty-rect patches from the active VNC mailbox.
    /// Returns `true` only if pane layout/chrome needs repainting.
    pub fn apply_stream_frame(&mut self, ctx: &egui::Context, generation: u64) -> bool {
        if generation != self.stream_gen {
            return false;
        }
        let Some(mailbox) = self.stream_mailbox.clone() else {
            return false;
        };
        let drained = mailbox.drain();
        self.preview(Screen::OwnDesktop).apply_vnc(ctx, drained)
    }

    pub fn receive(&mut self, watch: u64, result: Result<CuaStatus, String>) {
        if watch != self.watch || self.watched.is_none() {
            return;
        }
        match result {
            Err(reason) => self.error = Some(reason),
            Ok(status) => {
                self.error = None;
                self.apply_status(status);
            }
        }
    }

    fn apply_status(&mut self, status: CuaStatus) {
        if !self.custom_socket_dirty {
            self.custom_socket_draft = status.config.custom_socket_path.clone().unwrap_or_default();
        }
        for screen in [Screen::ThisComputer, Screen::OwnDesktop] {
            if !status.has_picture(screen) {
                *self.preview(screen) = CuaPreview::default();
            }
        }
        if !status.controls_desktop() {
            self.control = Default::default();
        }
        self.status = Some(status);
    }

    pub const fn preview(&mut self, screen: Screen) -> &mut CuaPreview {
        &mut self.previews[screen as usize]
    }

    /// Keeps the picture of `screen` current while it is in view. The daemon answers when the screen
    /// has changed. `control` asks for full size and no pause.
    pub fn poll(&mut self, screen: Screen, control: bool, now: Instant) -> Poll {
        let mut input = self.scope_payload();
        let next = self.call + 1;
        let call = PICTURE | next;
        let preview = self.preview(screen);
        if preview.control != control {
            // The other size. An answer that is still out no longer counts.
            preview.control = control;
            preview.call = None;
            preview.hash = None;
            preview.ask_at = None;
        }
        if preview.call.is_some() {
            return Poll::Waiting;
        }
        if let Some(wait) = preview.ask_at.map(|at| at.saturating_duration_since(now))
            && !wait.is_zero()
        {
            return Poll::Later(wait);
        }
        preview.call = Some(call);
        if let Value::Object(map) = &mut input {
            map.insert("target".into(), json!(screen.target().as_str()));
            map.insert("waitMs".into(), json!(8_000));
            map.insert("intervalMs".into(), json!(if control { 30 } else { 1_000 }));
            if !control {
                map.insert("maxDimension".into(), json!(960));
            }
            if let Some(hash) = &preview.hash {
                map.insert("knownHash".into(), json!(hash));
            }
        }
        self.call = next;
        Poll::Ask(UiCommand::PluginCall {
            plugin_id: PLUGIN.into(),
            method: "capture_preview".into(),
            input,
            call,
        })
    }

    /// Whether the answer belongs to a picture that is still wanted.
    pub fn picture_answered(&mut self, call: u64, result: Result<Picture, String>, now: Instant) -> bool {
        let Some(preview) = self.previews.iter_mut().find(|preview| preview.call == Some(call)) else {
            return false;
        };
        preview.call = None;
        let pause = match result {
            Err(reason) => {
                preview.error = Some(reason);
                Duration::from_secs(3)
            }
            Ok(picture) => {
                preview.error = None;
                preview.pending = picture.image.or(preview.pending.take());
                let waits = picture.hash.is_some();
                preview.hash = picture.hash;
                match (waits, preview.control) {
                    (true, true) => Duration::ZERO,
                    (true, false) => Duration::from_millis(500),
                    (false, _) => Duration::from_secs(2),
                }
            }
        };
        preview.ask_at = Some(now + pause);
        true
    }

    /// Attaches a local Linux zero-copy SHM connection when advertised by `stream_desktop`.
    pub fn attach_shm(&mut self, generation: u64, endpoint: shm::ShmEndpoint, ctx: &egui::Context) {
        if generation != self.stream_gen {
            return;
        }
        let Some(mailbox) = self.stream_mailbox.clone() else {
            return;
        };
        let wake_ctx = ctx.clone();
        if let Ok(conn) = shm::ShmConnection::attach(endpoint, generation, mailbox, move |_| {
            crate::pane::wake_for_events(&wake_ctx);
        }) {
            self.previews[Screen::OwnDesktop as usize].shm_surface = Some(conn.surface.clone());
            self.shm_conn = Some(conn);
        }
    }

    /// Polls the active zero-copy SHM surface on the UI thread (O(1) flag check).
    /// Returns `true` ONLY when pane layout needs repainting (initial resize or error).
    pub fn poll_shm(&mut self, ctx: &egui::Context) -> bool {
        let Some(conn) = &self.shm_conn else {
            return false;
        };
        let (dirty, resized) = conn.surface.take_dirty();
        let mut needs_layout = resized;
        if dirty {
            self.previews[Screen::OwnDesktop as usize].touch_shm_damage(ctx);
        }
        if let Some(mailbox) = self.stream_mailbox.clone() {
            let drained = mailbox.drain();
            if (drained.full_frame.is_some()
                || !drained.patches.is_empty()
                || drained.cursor.is_some()
                || drained.error.is_some())
                && self.preview(Screen::OwnDesktop).apply_vnc(ctx, drained)
            {
                needs_layout = true;
            }
        }
        needs_layout
    }

    /// Sends waiting input directly over the local SHM Unix socket (~20 µs), or over pipelined
    /// binary VNC wire when streaming remotely, or JSON `send_input` on older daemons.
    pub fn send_input(&mut self) -> Option<UiCommand> {
        if self.control.queue.is_empty() {
            return None;
        }
        if self.stream_mode == Some(vnc::RfbMode::Control)
            && let Some(shm) = &self.shm_conn
        {
            let count = self.control.queue.len().min(DesktopControl::BATCH);
            let events: Vec<_> = self.control.queue.drain(..count).collect();
            if shm.send_input(&events) {
                self.control.error = None;
                return None;
            }
            // If SHM input was gated or unavailable, drop through to wire fallback.
        }
        if self.has_live_control_stream()
            && let Some(stream_id) = self.stream_id.clone()
        {
            // Keep pure pointer moves bounded under WAN latency; never delay clicks/keys/scrolls.
            if self.control.wire_in_flight >= DesktopControl::WIRE_WINDOW
                && self.control.only_moves()
            {
                return None;
            }
            let count = self.control.queue.len().min(DesktopControl::BATCH);
            let events: Vec<_> = self.control.queue.drain(..count).collect();
            let mut rfb = Vec::with_capacity(events.len() * 8);
            vnc::encode_rfb_input_events(&events, &mut rfb);
            let payload = vnc::encode_wire_packet(&stream_id, &rfb)?;
            self.call += 1;
            self.control.wire_in_flight = self.control.wire_in_flight.saturating_add(1);
            return Some(UiCommand::CuaDesktopWire { call: self.call, payload });
        }
        if self.control.call.is_some() {
            return None;
        }
        let count = self.control.queue.len().min(DesktopControl::BATCH);
        let events: Vec<_> = self.control.queue.drain(..count).collect();
        self.call += 1;
        self.control.call = Some(self.call);
        let mut input = self.scope_payload();
        if let Value::Object(map) = &mut input {
            map.insert("events".into(), json!(events));
        }
        Some(UiCommand::PluginCall {
            plugin_id: PLUGIN.into(),
            method: "send_input".into(),
            input,
            call: self.call,
        })
    }

    /// Handles an acknowledgement/error from a pipelined binary `desktop_wire` RPC.
    pub fn wire_answered(&mut self, error: Option<String>) -> Option<UiCommand> {
        self.control.wire_in_flight = self.control.wire_in_flight.saturating_sub(1);
        if let Some(err) = error {
            self.control.queue.clear();
            self.control.buttons = 0;
            self.control.error = Some(err);
            return None;
        }
        self.control.error = None;
        self.send_input()
    }

    /// Returns the next request. After an error the rest is dropped: it was meant for a state of the
    /// desktop that it never reached.
    pub fn input_answered(&mut self, call: u64, result: Result<Value, String>) -> Option<UiCommand> {
        if self.control.call != Some(call) {
            return None;
        }
        self.control.call = None;
        let error = match result.map(serde_json::from_value::<InputReply>) {
            Ok(Ok(InputReply { ok: true, .. })) => None,
            Ok(Ok(reply)) => Some(reply.error.unwrap_or_else(|| "The desktop took no input.".into())),
            Ok(Err(err)) => Some(format!("Invalid answer: {err}")),
            Err(reason) => Some(reason),
        };
        if error.is_some() {
            self.control.queue.clear();
            self.control.buttons = 0;
        }
        self.control.error = error;
        self.send_input()
    }

    pub fn set_target(&mut self, scope: TargetScope, target: Option<CuaTarget>) -> UiCommand {
        self.call += 1;
        self.pending_call = Some(self.call);
        self.action_error = None;
        self.notice = None;
        let mut input = self.scope_payload();
        if let Value::Object(map) = &mut input {
            map.insert("scope".into(), Value::String(scope.as_str().to_owned()));
            map.insert(
                "target".into(),
                target.map_or(Value::Null, |t| Value::String(t.as_str().to_owned())),
            );
        }
        UiCommand::PluginCall {
            plugin_id: PLUGIN.into(),
            method: "set_target".into(),
            input,
            call: self.call,
        }
    }

    pub fn set_config(&mut self, patch: Value) -> UiCommand {
        self.call += 1;
        self.pending_call = Some(self.call);
        self.action_error = None;
        self.notice = None;
        let mut input = self.scope_payload();
        if let Value::Object(map) = &mut input {
            map.insert("patch".into(), patch);
        }
        UiCommand::PluginCall {
            plugin_id: PLUGIN.into(),
            method: "set_config".into(),
            input,
            call: self.call,
        }
    }

    pub fn control(&mut self, action: &str) -> UiCommand {
        self.call += 1;
        self.pending_call = Some(self.call);
        self.action_error = None;
        self.notice = None;
        let mut input = self.scope_payload();
        if let Value::Object(map) = &mut input {
            map.insert("action".into(), Value::String(action.to_owned()));
        }
        UiCommand::PluginCall {
            plugin_id: PLUGIN.into(),
            method: "control".into(),
            input,
            call: self.call,
        }
    }

    pub fn answered(&mut self, method: &str, call: u64, result: Result<Value, String>) {
        if self.pending_call == Some(call) {
            self.pending_call = None;
        }
        match result {
            Err(reason) => {
                self.action_error = Some(reason);
            }
            Ok(value) => {
                if method == "control" {
                    match serde_json::from_value::<ControlReply>(value) {
                        Ok(reply) => {
                            if let Some(status) = reply.status {
                                self.apply_status(status);
                            }
                            if reply.ok {
                                self.action_error = None;
                                self.notice = reply.message;
                            } else {
                                self.action_error =
                                    Some(reply.message.unwrap_or_else(|| "The action failed.".into()));
                            }
                        }
                        Err(err) => {
                            self.action_error = Some(format!("Invalid control reply: {err}"));
                        }
                    }
                } else {
                    match serde_json::from_value::<CuaStatus>(value) {
                        Ok(status) => {
                            self.action_error = None;
                            self.custom_socket_dirty = false;
                            self.apply_status(status);
                        }
                        Err(err) => {
                            self.action_error = Some(format!("Invalid status: {err}"));
                        }
                    }
                }
            }
        }
    }
}

impl AppState {
    pub(crate) fn cua_available(&self) -> bool {
        matches!(self.connection, ConnectionState::Connected(_)) && self.has_plugin(PLUGIN)
    }

    /// True when connected to a remote host (either non-local URL or forwarded tunnel to another host).
    pub(crate) fn cua_is_remote_host(&self) -> bool {
        !self.daemon_url.trim().is_empty() && !self.is_local_host()
    }

    /// Concise display label for the connected remote host, never containing URL query strings or tokens.
    pub(crate) fn cua_remote_host_label(&self) -> Option<String> {
        if !self.cua_is_remote_host() {
            return None;
        }
        if let Some(host) = self.config.hosts.iter().find(|h| {
            h.is_at(&self.daemon_url)
                || h.relay_url.as_deref() == Some(self.daemon_url.as_str())
        }) {
            let label = host.label.trim();
            if !label.is_empty() {
                return Some(label.to_owned());
            }
        }
        if let ConnectionState::Connected(info) = &self.connection {
            let hostname = info.hostname.trim();
            if !hostname.is_empty() {
                return Some(hostname.to_owned());
            }
        }
        let redacted = redact_url_for_display(&self.daemon_url);
        let without_scheme = redacted
            .split_once("://")
            .map_or(redacted.as_str(), |(_, rest)| rest);
        let authority = without_scheme.split('/').next().unwrap_or("");
        let host = if authority.starts_with('[') {
            authority.split(']').next().unwrap_or("").trim_start_matches('[')
        } else {
            authority.split(':').next().unwrap_or("")
        };
        (!host.is_empty()).then(|| host.to_owned())
    }

    /// Tab title for the first-class Desktop tab (`Desktop` locally, `Desktop · <host>` remotely).
    pub(crate) fn cua_tab_title(&self) -> String {
        match self.cua_remote_host_label() {
            Some(host) => format!("Desktop · {host}"),
            None => "Desktop".to_owned(),
        }
    }

    /// Whether the Desktop tab should appear in the workspace tab rail.
    pub fn has_cua_tab(&self) -> bool {
        self.active_view == crate::state::ActiveView::Cua
            || self.cua.tab_open
            || (self.cua_available() && !self.cua.tab_dismissed)
    }

    /// Opens the first-class CUA Desktop workspace tab (`ActiveView::Cua`).
    pub fn open_cua_tab(&mut self) {
        self.focus_mode = false;
        self.cua.tab_open = true;
        self.cua.tab_dismissed = false;
        self.active_view = crate::state::ActiveView::Cua;
        self.sync_cua(self.show_right_explorer && !self.focus_mode);
        self.invalidate_cua_panes(true);
    }

    /// Closes the CUA Desktop workspace tab and returns to Conversation if it was active.
    pub fn close_cua_tab(&mut self) {
        self.cua.tab_open = false;
        self.cua.tab_dismissed = true;
        self.close_cua_tailremote_tab();
        if self.active_view == crate::state::ActiveView::Cua {
            self.active_view = crate::state::ActiveView::Conversation;
        }
        self.sync_cua(self.show_right_explorer && !self.focus_mode);
        self.invalidate_cua_panes(true);
    }

    /// Marks every retained pane that may display CUA state or chrome dirty.
    pub(crate) fn invalidate_cua_panes(&mut self, include_chrome: bool) {
        self.changes.pane(crate::pane::Pane::Explorer);
        if self.is_split_showing_cua() {
            self.changes.pane(crate::pane::Pane::Conversation);
        }
        if self.cua_page_open() {
            self.changes.pane(crate::pane::Pane::Page);
        }
        if include_chrome {
            self.changes.pane(crate::pane::Pane::Composer);
            self.changes.pane(crate::pane::Pane::Chrome);
            self.changes.pane(crate::pane::Pane::Tabs);
        }
    }

    /// Returns the validated TailRemote viewer URL when connected to a remote host with TailRemote running.
    pub(crate) fn cua_tailremote_ready_url(&self) -> Option<&str> {
        if !self.cua_is_remote_host() {
            return None;
        }
        self.cua
            .status
            .as_ref()
            .and_then(|s| s.tailremote.as_ref())
            .and_then(TailRemoteStatus::ready_url)
    }

    /// Whether embedded Chromium is healthy enough to host the TailRemote WebRTC viewer.
    pub(crate) fn cua_embedded_browser_available(&self) -> bool {
        if self.browser.handle.is_none() || self.browser.error.is_some() {
            return false;
        }
        if let Some(tab_id) = self.cua.tailremote_tab_id.as_deref()
            && self
                .browser
                .tabs
                .iter()
                .any(|t| t.browser_id == tab_id && t.error.is_some())
        {
            return false;
        }
        true
    }

    /// Resolves the active desktop transport for `screen` given host locality, TailRemote status,
    /// user preference, and embedded Chromium availability.
    pub(crate) fn cua_resolved_transport(&self, screen: Screen) -> CuaActiveTransport {
        if self.cua_is_remote_host() && self.cua_tailremote_ready_url().is_some() {
            match self.cua.transport_pref {
                CuaTransportPreference::TailRemote => return CuaActiveTransport::TailRemote,
                CuaTransportPreference::Auto if self.cua_embedded_browser_available() => {
                    return CuaActiveTransport::TailRemote;
                }
                CuaTransportPreference::Auto | CuaTransportPreference::Vnc => {}
            }
        }
        if screen == Screen::OwnDesktop {
            if self.cua.is_shm_active() {
                CuaActiveTransport::Shm
            } else if self.cua_stream_supported() {
                CuaActiveTransport::Vnc
            } else {
                CuaActiveTransport::Preview
            }
        } else {
            CuaActiveTransport::Preview
        }
    }

    /// True when the standalone Desktop tab is actively displaying the TailRemote embedded WebRTC view.
    pub(crate) fn cua_uses_embedded_tailremote(&self) -> bool {
        self.active_view == crate::state::ActiveView::Cua
            && !self.cua.tab_settings_open
            && self.cua_resolved_transport(self.cua.tab_screen) == CuaActiveTransport::TailRemote
            && self.cua_embedded_browser_available()
    }

    /// Ensures the dedicated embedded browser tab for TailRemote is opened and navigated to `url`.
    pub(crate) fn sync_cua_tailremote_browser(&mut self, raw_url: &str) {
        let Some(url) = crate::browser::normalize_browser_url(raw_url) else {
            return;
        };
        let Some(handle) = self.browser.handle.clone() else {
            return;
        };
        handle.send(crate::browser::BrowserCommand::EnsureStarted);
        if let Some(tab_id) = self.cua.tailremote_tab_id.clone() {
            let exists = self.browser.tabs.iter().any(|t| t.browser_id == tab_id);
            if exists {
                if self.cua.tailremote_loaded_url.as_deref() != Some(url.as_str()) {
                    self.cua.tailremote_loaded_url = Some(url.clone());
                    handle.send(crate::browser::BrowserCommand::Navigate {
                        browser_id: tab_id,
                        url,
                    });
                }
                return;
            }
            self.cua.tailremote_tab_id = None;
            self.cua.tailremote_loaded_url = None;
        }
        if self.cua.tailremote_pending_open {
            return;
        }
        let ws_id = self
            .selected_workspace_id
            .clone()
            .unwrap_or_else(|| "default".to_owned());
        self.cua.tailremote_pending_open = true;
        self.cua.tailremote_loaded_url = Some(url.clone());
        handle.send(crate::browser::BrowserCommand::OpenTab {
            workspace_id: ws_id,
            url,
            activate: false,
        });
    }

    /// Closes the dedicated embedded TailRemote browser tab, if open.
    pub(crate) fn close_cua_tailremote_tab(&mut self) {
        self.cua.tailremote_pending_open = false;
        self.cua.tailremote_loaded_url = None;
        self.cua.tailremote_viewport_focus = None;
        if let Some(tab_id) = self.cua.tailremote_tab_id.take() {
            self.browser.tabs.retain(|t| t.browser_id != tab_id);
            self.browser.textures.remove(&tab_id);
            self.browser.closing.insert(tab_id.clone());
            if let Some(ref handle) = self.browser.handle {
                handle.close_tab(tab_id);
            }
        }
    }

    pub(crate) fn cua_explorer_open(&self) -> bool {
        self.show_right_explorer
            && !self.focus_mode
            && self.explorer.active_tab == ExplorerTab::Cua
    }

    pub(crate) fn cua_split_pane(&self) -> Option<u64> {
        self.split_layout
            .as_ref()
            .and_then(|layout| layout.pane_for_cua())
    }

    fn cua_status_matches_selection(&self, status: &CuaStatus) -> bool {
        if let Some(ws) = status.workspace_id.as_deref()
            && let Some(sel_ws) = self.explorer_workspace_id()
            && ws != sel_ws
        {
            return false;
        }
        if let Some(agent) = status.agent_id.as_deref()
            && let Some(sel_agent) = self.selected_agent_id.as_deref()
            && agent != sel_agent
        {
            return false;
        }
        true
    }

    pub(crate) fn cua_in_use(&self) -> bool {
        self.cua.pending_call.is_some()
            || self
                .cua
                .status
                .as_ref()
                .is_some_and(|status| self.cua_status_matches_selection(status) && status.is_active())
    }

    pub(crate) fn show_cua_composer_pill(&self) -> bool {
        self.cua_available()
            && (self.cua_explorer_open() || self.cua_split_pane().is_some() || self.cua_in_use())
    }

    pub(crate) fn open_cua_explorer(&mut self) {
        if !self.cua_available() {
            return;
        }
        self.focus_mode = false;
        self.show_right_explorer = true;
        self.sync_explorer_for_selected();
        self.explorer.active_tab = ExplorerTab::Cua;
        self.changes.pane(crate::pane::Pane::Explorer);
        self.changes.pane(crate::pane::Pane::Composer);
    }

    pub(crate) fn receive_cua_picture(&mut self, call: u64, result: Result<Picture, String>) {
        if self.cua.picture_answered(call, result, Instant::now()) {
            self.invalidate_cua_panes(false);
        }
    }

    /// Whether the main area shows the standalone Desktop tab or the compiled plugin page.
    pub(crate) fn cua_page_open(&self) -> bool {
        self.active_view == crate::state::ActiveView::Cua
            || (self.active_view == crate::state::ActiveView::AotPlugin
                && self.selected_aot_screen.as_ref().is_some_and(|(plugin_id, _)| plugin_id == PLUGIN))
    }

    pub(crate) fn receive_cua_stream_frame(&mut self, ctx: &egui::Context, generation: u64) {
        if self.cua.apply_stream_frame(ctx, generation) {
            self.invalidate_cua_panes(false);
        }
    }

    pub(crate) fn poll_cua_shm(&mut self, ctx: &egui::Context) -> bool {
        if self.cua.poll_shm(ctx) {
            self.invalidate_cua_panes(false);
            return true;
        }
        false
    }

    pub(crate) fn receive_cua_stream_status(
        &mut self,
        ctx: &egui::Context,
        generation: u64,
        ready: bool,
        shm: Option<shm::ShmEndpoint>,
        error: Option<String>,
        fallback: bool,
    ) {
        if let Some(endpoint) = shm {
            self.cua.attach_shm(generation, endpoint, ctx);
        }
        if self.cua.stream_status(generation, ready, error, fallback) {
            if ready && let Some(cmd) = self.cua.send_input() {
                self.send_cmd(cmd);
            }
            self.invalidate_cua_panes(false);
        }
    }

    pub(crate) fn cua_prefer_shm(&self) -> bool {
        cfg!(unix) && self.is_local_host()
    }

    pub(crate) fn cua_stream_supported(&self) -> bool {
        self.features().plugin_subscriptions && !self.cua.stream_fallback
    }

    pub fn sync_cua(&mut self, explorer_visible: bool) {
        let in_explorer = explorer_visible && self.explorer.active_tab == ExplorerTab::Cua;
        let in_split = self.active_view == crate::state::ActiveView::Conversation
            && self.is_split_showing_cua();
        let surface_open = in_explorer || in_split || self.cua_page_open();
        let target = || {
            let split_ws = in_split
                .then(|| self.split_cua_workspace_id().map(str::to_owned))
                .flatten();
            CuaWatchTarget {
                workspace_id: split_ws.or_else(|| self.explorer_workspace_id().map(str::to_owned)),
                agent_id: self.selected_agent_id.clone(),
            }
        };
        let next = if self.cua_available() {
            if surface_open {
                Some(target())
            } else if self.active_view == crate::state::ActiveView::Conversation
                && self.cua.is_active()
            {
                let current = target();
                (self.cua.watched.as_ref() == Some(&current)).then_some(current)
            } else {
                None
            }
        } else {
            None
        };
        let desktop_running = self
            .cua
            .status
            .as_ref()
            .is_some_and(|s| s.has_picture(Screen::OwnDesktop));
        let streaming_paused_for_tailremote =
            self.cua_uses_embedded_tailremote() && !in_explorer && !in_split;
        if (!surface_open || !desktop_running || next.is_none() || streaming_paused_for_tailremote)
            && let Some(stop) = self.cua.stop_stream()
        {
            self.send_cmd(stop);
        }
        if !surface_open || streaming_paused_for_tailremote {
            self.cua.control.canvas = None;
        }
        if !self.cua.refresh && self.cua.watched == next {
            return;
        }
        if let Some(stop) = self.cua.stop_stream() {
            self.send_cmd(stop);
        }
        let cmd = self.cua.select(next);
        self.send_cmd(cmd);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_status_payload_and_handles_unknown_enum_values_safely() {
        let payload = json!({
            "agentId": "a1",
            "workspaceId": "w1",
            "config": {
                "defaultTarget": "auto",
                "localControlEnabled": true,
                "permissionMode": "future-mode",
                "cursorOverlay": true,
                "cursorReducedMotion": "on",
                "privateDesktopIsolation": "per-agent",
                "privateDesktopShareWorkspace": "ro",
                "privateDesktopImage": "ghcr.io/trycua/cua-ubuntu:latest"
            },
            "resolution": {
                "requested": "this-computer",
                "source": "agent",
                "agentOverride": "this-computer",
                "globalDefault": "off",
                "effective": "this-computer",
                "ready": true
            },
            "local": {
                "available": true,
                "binaryPath": "/usr/local/bin/cua-driver",
                "version": "0.73.0",
                "running": true,
                "doctorOk": true,
                "permissions": {
                    "platform": "linux",
                    "summary": "Display: Xorg"
                }
            },
            "privateDesktop": {
                "runtime": "podman",
                "state": "stopped",
                "isolation": "per-agent",
                "workspaceShare": "ro"
            },
            "takeover": { "paused": false }
        });

        let status: CuaStatus = serde_json::from_value(payload).unwrap();
        assert_eq!(status.resolution.requested, CuaTarget::ThisComputer);
        assert_eq!(status.resolution.effective, EffectiveTarget::ThisComputer);
        assert_eq!(status.config.permission_mode, PermissionMode::Unknown);
        assert_eq!(status.config.cursor_reduced_motion, CursorReducedMotion::On);
        assert_eq!(status.private_desktop.state, PrivateDesktopState::Stopped);
        assert_eq!(status.local.version.as_deref(), Some("0.73.0"));
    }

    #[test]
    fn builds_target_config_and_control_rpc_payloads_and_ignores_stale_watches() {
        let mut cua = CuaState::default();
        let target = CuaWatchTarget {
            workspace_id: Some("ws-1".into()),
            agent_id: Some("agent-1".into()),
        };
        let _ = cua.select(Some(target));
        let w1 = cua.watch();

        let cmd = cua.set_target(TargetScope::Agent, Some(CuaTarget::PrivateDesktop));
        let UiCommand::PluginCall { plugin_id, method, input, call } = cmd else {
            panic!("expected PluginCall");
        };
        assert_eq!(plugin_id, PLUGIN);
        assert_eq!(method, "set_target");
        assert_eq!(
            input,
            json!({
                "workspaceId": "ws-1",
                "agentId": "agent-1",
                "scope": "agent",
                "target": "private-desktop"
            })
        );
        cua.answered(&method, call, Err("Permission denied".into()));
        assert_eq!(cua.action_error.as_deref(), Some("Permission denied"));
        assert!(cua.pending_call.is_none());

        let cfg_cmd = cua.set_config(json!({ "localControlEnabled": true }));
        let UiCommand::PluginCall { method, input, .. } = cfg_cmd else {
            panic!("expected PluginCall");
        };
        assert_eq!(method, "set_config");
        assert_eq!(input["patch"]["localControlEnabled"], json!(true));

        let ctrl_cmd = cua.control("take_control");
        let UiCommand::PluginCall { method, input, .. } = ctrl_cmd else {
            panic!("expected PluginCall");
        };
        assert_eq!(method, "control");
        assert_eq!(input["action"], json!("take_control"));

        // Switch watch target: stale watch event must be dropped.
        let _ = cua.select(Some(CuaWatchTarget {
            workspace_id: Some("ws-2".into()),
            agent_id: None,
        }));
        cua.receive(w1, Ok(CuaStatus::default()));
        assert!(cua.status.is_none());
        cua.receive(cua.watch(), Ok(CuaStatus::default()));
        assert!(cua.status.is_some());
    }

    #[test]
    fn sync_cua_retains_watch_while_active_and_unsubscribes_when_idle() {
        let mut state = AppState::new(
            String::new(),
            None,
            crate::theme::ThemeKind::HexuDark,
            fastframe_text::detect(),
            None,
            Default::default(),
        );
        state.connection = ConnectionState::Connected(Default::default());
        state.selected_workspace_id = Some("ws-1".into());
        state.selected_agent_id = Some("agent-0".into());
        state.plugins.push(crate::plugins::PluginListItem {
            id: PLUGIN.into(),
            enabled: true,
            status: "running".into(),
            ..Default::default()
        });

        // Idle and closed: does not watch and hides the composer pill.
        state.show_right_explorer = false;
        state.explorer.active_tab = ExplorerTab::Files;
        state.sync_cua(false);
        assert!(state.cua.watched.is_none());
        assert!(!state.show_cua_composer_pill());

        // Open CUA tab: starts watching.
        state.show_right_explorer = true;
        state.explorer.active_tab = ExplorerTab::Cua;
        state.sync_cua(true);
        assert!(state.cua.watched.is_some());

        // Receive active status, then close Explorer: watch and status stay alive.
        let mut active = CuaStatus::default();
        active.workspace_id = Some("ws-1".into());
        active.agent_id = Some("agent-0".into());
        active.resolution.effective = EffectiveTarget::ThisComputer;
        active.local.running = true;
        state.cua.receive(state.cua.watch(), Ok(active));
        state.show_right_explorer = false;
        state.sync_cua(false);
        assert!(state.cua.watched.is_some());
        assert!(state.cua.status.is_some());
        assert!(state.show_cua_composer_pill());

        // Transition back to idle: sync_cua unsubscribes and hides the pill.
        let mut idle = CuaStatus::default();
        idle.workspace_id = Some("ws-1".into());
        idle.agent_id = Some("agent-0".into());
        idle.resolution.effective = EffectiveTarget::Off;
        state.cua.receive(state.cua.watch(), Ok(idle));
        state.sync_cua(false);
        assert!(state.cua.watched.is_none());
        assert!(state.cua.status.is_none());
        assert!(!state.show_cua_composer_pill());
    }

    fn watching() -> CuaState {
        let mut cua = CuaState::default();
        let target = CuaWatchTarget { workspace_id: Some("ws-1".into()), agent_id: None };
        let _ = cua.select(Some(target));
        cua
    }

    fn call_of(command: UiCommand) -> (u64, Value) {
        let UiCommand::PluginCall { call, input, .. } = command else { panic!("expected PluginCall") };
        (call, input)
    }

    fn png(color: [u8; 3]) -> String {
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::RgbImage::from_pixel(4, 2, image::Rgb(color))
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        base64::engine::general_purpose::STANDARD.encode(bytes.into_inner())
    }

    #[test]
    fn a_picture_is_asked_for_once_at_a_time_and_names_the_one_that_is_shown() {
        let mut cua = watching();
        let now = Instant::now();
        let Poll::Ask(command) = cua.poll(Screen::OwnDesktop, false, now) else { panic!("asks") };
        let (call, input) = call_of(command);
        assert_eq!((input["target"].as_str(), input.get("knownHash")), (Some("private-desktop"), None));
        assert!(matches!(cua.poll(Screen::OwnDesktop, false, now), Poll::Waiting));
        // The other screen has its own request.
        assert!(matches!(cua.poll(Screen::ThisComputer, false, now), Poll::Ask(_)));

        let picture = read_picture(json!({ "ok": true, "base64": png([9, 8, 7]), "hash": "h1" }));
        assert!(cua.picture_answered(call, picture, now));
        let Poll::Later(wait) = cua.poll(Screen::OwnDesktop, false, now) else { panic!("pauses") };
        let Poll::Ask(command) = cua.poll(Screen::OwnDesktop, false, now + wait) else { panic!("asks") };
        let (call, input) = call_of(command);
        assert_eq!(input["knownHash"], "h1");

        let ctx = egui::Context::default();
        let texture = cua.preview(Screen::OwnDesktop).texture(&ctx).unwrap().clone();
        assert_eq!(texture.resolution(), [4, 2]);
        // An unchanged screen keeps its picture.
        let same = read_picture(json!({ "ok": true, "base64": null, "hash": "h1", "unchanged": true }));
        assert!(cua.picture_answered(call, same, now));
        assert_eq!(cua.preview(Screen::OwnDesktop).texture(&ctx).unwrap().id(), texture.id());
    }

    #[test]
    fn a_late_picture_of_another_size_or_workspace_does_not_count() {
        let mut cua = watching();
        let now = Instant::now();
        let picture = || read_picture(json!({ "ok": true, "base64": png([1, 1, 1]), "hash": "old" }));
        let Poll::Ask(command) = cua.poll(Screen::OwnDesktop, false, now) else { panic!("asks") };
        let (small, _) = call_of(command);
        let Poll::Ask(command) = cua.poll(Screen::OwnDesktop, true, now) else { panic!("asks again") };
        let (full, input) = call_of(command);
        assert!(input.get("maxDimension").is_none());
        assert!(!cua.picture_answered(small, picture(), now));
        let _ = cua.select(Some(CuaWatchTarget { workspace_id: Some("ws-2".into()), agent_id: None }));
        assert!(!cua.picture_answered(full, picture(), now));
        assert!(cua.preview(Screen::OwnDesktop).texture(&egui::Context::default()).is_none());
    }

    #[test]
    fn a_failed_picture_keeps_the_reason_and_waits() {
        let mut cua = watching();
        let now = Instant::now();
        let Poll::Ask(command) = cua.poll(Screen::ThisComputer, false, now) else { panic!("asks") };
        let failed = read_picture(json!({ "ok": false, "error": "No display" }));
        assert!(cua.picture_answered(call_of(command).0, failed, now));
        assert_eq!(cua.preview(Screen::ThisComputer).error.as_deref(), Some("No display"));
        assert!(matches!(cua.poll(Screen::ThisComputer, false, now), Poll::Later(wait) if wait.as_secs() >= 2));
        assert!(read_picture(json!({ "ok": true, "base64": "bm90IGEgcGljdHVyZQ==" })).is_err());
    }

    #[test]
    fn input_goes_out_in_order_with_one_request_at_a_time() {
        let mut cua = watching();
        let at = |x, buttons, moved| InputEvent::Pointer { x, y: 5, buttons, moved };
        cua.control.push(at(1, 0, true));
        cua.control.push(at(2, 0, true));
        cua.control.push(at(2, 1, false));
        let (call, input) = call_of(cua.send_input().unwrap());
        // The first place gave way to the second. The press did not.
        assert_eq!(
            input["events"],
            json!([
                { "type": "pointer", "x": 2, "y": 5, "buttons": 0 },
                { "type": "pointer", "x": 2, "y": 5, "buttons": 1 }
            ])
        );
        cua.control.push(at(9, 1, true));
        cua.control.push(at(9, 0, false));
        assert!(cua.send_input().is_none(), "a request is out");
        let (call, input) = call_of(cua.input_answered(call, Ok(json!({ "ok": true, "error": null }))).unwrap());
        assert_eq!(input["events"].as_array().unwrap().len(), 2);

        cua.control.tap(0x61);
        assert!(cua.input_answered(call, Ok(json!({ "ok": false, "error": "gone" }))).is_none());
        assert_eq!(cua.control.error.as_deref(), Some("gone"));
        assert!(cua.send_input().is_none(), "what was typed for a lost desktop is dropped");
    }

    #[test]
    fn long_text_is_split_and_keys_have_their_x11_numbers() {
        let mut cua = watching();
        cua.control.type_text(&"a".repeat(300));
        let (call, input) = call_of(cua.send_input().unwrap());
        assert_eq!(input["events"].as_array().unwrap().len(), 512);
        let (_, input) = call_of(cua.input_answered(call, Ok(json!({ "ok": true }))).unwrap());
        assert_eq!(input["events"].as_array().unwrap().len(), 88);

        assert_eq!(['A', 'é', '€', '\n'].map(char_keysym), [0x41, 0xe9, 0x0100_20ac, 0xff0d]);
        let mut control = DesktopControl::default();
        control.chord(egui::Modifiers { ctrl: true, shift: true, ..Default::default() }, 0x74);
        let keys: Vec<_> = control
            .queue
            .iter()
            .map(|event| match event {
                InputEvent::Key { keysym, down } => (*keysym, *down),
                InputEvent::Pointer { .. } => panic!("no pointer"),
            })
            .collect();
        assert_eq!(
            keys,
            [(0xffe3, true), (0xffe1, true), (0x74, true), (0x74, false), (0xffe1, false), (0xffe3, false)]
        );
    }

    #[test]
    fn pipelined_binary_wire_input_sends_immediately_without_waiting_on_acks() {
        let mut cua = watching();
        let Some(UiCommand::StreamCuaDesktop(Some((generation, spec)))) =
            cua.ensure_stream(true, false)
        else {
            panic!("expected StreamCuaDesktop");
        };
        assert_eq!(spec.mode, vnc::RfbMode::Control);
        assert!(cua.stream_status(generation, true, None, false));
        assert!(cua.has_live_control_stream());

        // Consecutive mouse moves in separate frames pipeline immediately without waiting for acks.
        for x in 10..15u16 {
            cua.control.push(InputEvent::Pointer { x, y: 20, buttons: 0, moved: true });
            let Some(UiCommand::CuaDesktopWire { payload, .. }) = cua.send_input() else {
                panic!("expected pipelined CuaDesktopWire at x={x}");
            };
            let id_len = payload[0] as usize;
            assert_eq!(&payload[1..1 + id_len], spec.stream_id.as_bytes());
            assert_eq!(&payload[1 + id_len..], &[5, 0, 0, x as u8, 0, 20]);
        }

        // Fill remaining window up to WIRE_WINDOW (8); pure moves pause while clicks still fire immediately!
        for x in 15..18u16 {
            cua.control.push(InputEvent::Pointer { x, y: 20, buttons: 0, moved: true });
            assert!(matches!(cua.send_input(), Some(UiCommand::CuaDesktopWire { .. })));
        }
        cua.control.push(InputEvent::Pointer { x: 99, y: 20, buttons: 0, moved: true });
        assert!(cua.send_input().is_none(), "pure moves coalesce once window is full");

        // A click must NEVER be delayed by the move window.
        cua.control.push(InputEvent::Pointer { x: 99, y: 20, buttons: 1, moved: false });
        assert!(matches!(cua.send_input(), Some(UiCommand::CuaDesktopWire { .. })));

        // Fallback on unsupported daemon clears stream state and switches cleanly to capture_preview.
        assert!(cua.stream_status(generation, false, Some("unknown method".into()), true));
        assert!(cua.stream_fallback);
        assert!(cua.ensure_stream(true, false).is_none());
        assert!(matches!(cua.poll(Screen::OwnDesktop, true, Instant::now()), Poll::Ask(_)));
    }

    #[test]
    fn vnc_dirty_patches_update_gpu_texture_in_place_without_pane_relayout() {
        let mut cua = watching();
        let Some(UiCommand::StreamCuaDesktop(Some((generation, spec)))) =
            cua.ensure_stream(true, false)
        else {
            panic!("expected StreamCuaDesktop");
        };
        let ctx = egui::Context::default();

        // First full frame creates the texture and requires layout.
        spec.mailbox
            .publish_full(egui::ColorImage::new([16, 16], vec![egui::Color32::BLACK; 256]));
        assert!(cua.apply_stream_frame(&ctx, generation));
        let tex_id = cua.preview(Screen::OwnDesktop).texture(&ctx).unwrap().id();

        // Incremental dirty-rect patch updates the SAME texture in-place and requires NO pane layout!
        spec.mailbox.publish_patches(
            [16, 16],
            vec![vnc::FramePatch {
                pos: [4, 4],
                image: egui::ColorImage::new([4, 4], vec![egui::Color32::RED; 16]),
            }],
            || unreachable!("should not fall back to full frame"),
        );
        assert!(!cua.apply_stream_frame(&ctx, generation), "steady-state patch must not dirty pane");
        assert_eq!(cua.preview(Screen::OwnDesktop).texture(&ctx).unwrap().id(), tex_id);

        // Remote cursor sprite updates cleanly without triggering pane relayout.
        spec.mailbox.publish_cursor(vnc::RemoteCursor {
            hotspot: [2, 3],
            image: Some(egui::ColorImage::new([8, 8], vec![egui::Color32::WHITE; 64])),
        });
        assert!(!cua.apply_stream_frame(&ctx, generation));
        let preview = cua.preview(Screen::OwnDesktop);
        assert!(preview.has_remote_cursor);
        assert_eq!(preview.cursor_hotspot, [2, 3]);
        assert!(preview.cursor_texture.is_some());
    }

    #[test]
    fn tailremote_status_parses_optionally_and_redacts_token_urls() {
        // Older daemons omit `tailremote` entirely.
        let legacy: CuaStatus = serde_json::from_value(json!({
            "resolution": { "requested": "off", "effective": "off" }
        }))
        .unwrap();
        assert!(legacy.tailremote.is_none());

        // Newer daemons include `tailremote` with optional fields.
        let with_tr: CuaStatus = serde_json::from_value(json!({
            "tailremote": {
                "supported": true,
                "installed": true,
                "running": true,
                "mode": "tailscale",
                "url": "https://gpu-box.ts.net:7443/?token=super-secret-xyz#frag",
                "binaryPath": "/usr/local/bin/tailremote"
            }
        }))
        .unwrap();
        let tr = with_tr.tailremote.as_ref().expect("tailremote status");
        assert!(tr.supported && tr.installed && tr.running);
        assert_eq!(tr.mode_label(), Some("Tailscale"));
        assert_eq!(
            tr.ready_url(),
            Some("https://gpu-box.ts.net:7443/?token=super-secret-xyz#frag")
        );

        // Redaction strips query params, fragments, and userinfo.
        let safe = redact_url_for_display(tr.ready_url().unwrap());
        assert_eq!(safe, "https://gpu-box.ts.net:7443/");
        assert!(!safe.contains("super-secret"));
        assert!(!safe.contains("token"));
        assert_eq!(
            redact_url_for_display("https://user:pass@10.0.0.9:7443/view?token=abc"),
            "https://10.0.0.9:7443/view"
        );
    }

    #[test]
    fn cua_tab_sync_shm_gating_and_remote_transport_resolution() {
        let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let (_, event_rx) = crossbeam_channel::unbounded();
        let mut state = AppState::new(
            "ws://127.0.0.1:6767/ws".into(),
            None,
            crate::theme::ThemeKind::HexuDark,
            fastframe_text::detect(),
            None,
            Default::default(),
        );
        state.client = Some(crate::client::DaemonClientHandle { cmd_tx, event_rx });
        let mut info = crate::protocol::ServerInfo::default();
        info.features.plugin_subscriptions = true;
        state.connection = ConnectionState::Connected(info);
        state.plugins.push(crate::plugins::PluginListItem {
            id: PLUGIN.into(),
            name: Some("Computer Use".into()),
            enabled: true,
            status: "running".into(),
            ..Default::default()
        });
        state.selected_workspace_id = Some("ws-1".into());
        state.selected_agent_id = Some("ag-1".into());

        // Local host prefers SHM (on unix) and never chooses TailRemote.
        assert_eq!(state.cua_prefer_shm(), cfg!(unix));
        assert_eq!(state.cua_tab_title(), "Desktop");
        assert!(state.has_cua_tab());

        // Opening ActiveView::Cua activates WatchCua even when Explorer is closed.
        state.show_right_explorer = false;
        state.open_cua_tab();
        assert_eq!(state.active_view, crate::state::ActiveView::Cua);
        assert!(state.cua_page_open());
        let mut saw_watch_some = false;
        while let Ok(cmd) = cmd_rx.try_recv() {
            if matches!(cmd, UiCommand::WatchCua(Some(_))) {
                saw_watch_some = true;
            }
        }
        assert!(saw_watch_some, "sync_cua must start WatchCua when ActiveView::Cua is active");

        // Closing Desktop tab returns to Conversation and dismisses the tab.
        state.close_cua_tab();
        assert_eq!(state.active_view, crate::state::ActiveView::Conversation);
        assert!(!state.has_cua_tab());

        // Local unix socket URL stays local for SHM.
        state.daemon_url = "tp3+unix:///tmp/paseo.sock".into();
        assert_eq!(state.cua_prefer_shm(), cfg!(unix));
        assert!(shm::is_local_daemon_url("tp3+unix:///tmp/paseo.sock"));

        // Remote host disables SHM, labels tab with remote host, and resolves TailRemote / VNC.
        state.daemon_url = "wss://devbox.example.com:6767/ws".into();
        let mut remote_info = crate::protocol::ServerInfo::default();
        remote_info.hostname = "devbox".into();
        remote_info.features.plugin_subscriptions = true;
        state.connection = ConnectionState::Connected(remote_info);
        assert!(state.cua_is_remote_host());
        assert!(!state.cua_prefer_shm(), "remote host must never attempt local SHM");
        assert_eq!(state.cua_tab_title(), "Desktop · devbox");

        // Remote host with TailRemote running: without embedded browser handle, Auto falls back to VNC.
        state.cua.status = Some(
            serde_json::from_value(json!({
                "privateDesktop": { "state": "running" },
                "tailremote": {
                    "supported": true,
                    "installed": true,
                    "running": true,
                    "mode": "tailscale",
                    "url": "https://devbox.ts.net:7443/?token=secret"
                }
            }))
            .unwrap(),
        );
        state.cua.transport_pref = CuaTransportPreference::Auto;
        assert_eq!(
            state.cua_resolved_transport(Screen::OwnDesktop),
            CuaActiveTransport::Vnc,
            "Auto must fall back to VNC when embedded browser is unavailable"
        );

        // With a healthy embedded browser handle, Auto selects TailRemote and VNC preference overrides it.
        let (handle, _br_rx) = crate::browser::BrowserHandle::for_tests();
        state.browser.handle = Some(handle);
        assert_eq!(
            state.cua_resolved_transport(Screen::OwnDesktop),
            CuaActiveTransport::TailRemote
        );
        state.cua.transport_pref = CuaTransportPreference::Vnc;
        assert_eq!(
            state.cua_resolved_transport(Screen::OwnDesktop),
            CuaActiveTransport::Vnc
        );

        // Embedded browser error causes Auto to fall back to VNC automatically.
        state.cua.transport_pref = CuaTransportPreference::Auto;
        state.browser.error = Some("chromium exited".into());
        assert_eq!(
            state.cua_resolved_transport(Screen::OwnDesktop),
            CuaActiveTransport::Vnc
        );
    }
}
