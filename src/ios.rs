//! Embedding API of the iOS app, which is a separate repository. The app implements [`Host`].

use crate::native_app::{HexuApp, StartupPreload};
use crate::state::{AppState, ConnectionState};
use crate::{
    client::{DaemonClientHandle, DaemonEvent, spawn_ios_daemon_client},
    config::AppConfig,
    connection::endpoint_resolver,
};
pub use hexu_endpoint_api::ConnectionStatus;
use hexu_endpoint_api::{ConnectionSignal, MobileDisposition};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::{
    ffi::c_void,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
};
use tokio::sync::oneshot;

/// What the UI asks of the app.
pub trait Host: Send + Sync {
    /// `view` is the `UIView` that the UI draws in. It lives as long as the window.
    fn attach_view(&self, view: *mut c_void);
    fn show_connection(&self);
    /// Called on the main thread when the connection changes. Idle has attempt ID zero.
    fn connection_changed(&self, attempt: u64, status: ConnectionStatus);
    /// Top, left, bottom and right, in points. `None` before the view has a window.
    fn safe_area(&self) -> Option<[f32; 4]>;
    /// UTF-8 text, or an encoded image if `image`.
    fn read_pasteboard(&self, image: bool) -> Option<Vec<u8>>;
    /// Returns whether the pasteboard took `bytes`: UTF-8 text, or a PNG if `image`.
    fn write_pasteboard(&self, bytes: &[u8], image: bool) -> bool;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectionKind {
    /// Can carry a secret, so it must not be stored.
    Pairing,
    /// Has no secret and can be stored.
    Direct,
    /// Needs a pairing link before it can connect.
    MissingRelayKey,
}

static HOST: OnceLock<Box<dyn Host>> = OnceLock::new();
static CONTEXT: OnceLock<egui::Context> = OnceLock::new();
static PENDING: Mutex<Pending> = Mutex::new(Pending {
    latest: 0,
    request: None,
});
static HAS_REQUEST: AtomicBool = AtomicBool::new(false);
static KEYBOARD_HEIGHT: AtomicU32 = AtomicU32::new(0);

struct Pending {
    latest: u64,
    request: Option<Request>,
}

enum Request {
    Connect {
        attempt: u64,
        url: String,
        password: Option<String>,
    },
    Cancel {
        attempt: u64,
        before_start: bool,
    },
}

pub(crate) struct ConnectionLifecycle {
    attempt: u64,
    status: ConnectionStatus,
    stop: Option<oneshot::Sender<()>>,
    candidate: Option<Candidate>,
    pub(crate) cache_address: bool,
}

struct Candidate {
    attempt: u64,
    stop: oneshot::Sender<()>,
    client: DaemonClientHandle,
    url: String,
    password: Option<String>,
}

impl Default for ConnectionLifecycle {
    fn default() -> Self {
        Self {
            attempt: 0,
            status: ConnectionStatus::Idle,
            stop: None,
            candidate: None,
            cache_address: false,
        }
    }
}

/// Runs the UI on the main thread. Call it once: a later `host` is ignored.
pub fn run(host: Box<dyn Host>) -> Result<(), String> {
    endpoint_resolver()?;
    let _ = HOST.set(host);
    let mut config = AppConfig::load_fast();
    config.setup_pending = false;
    config.show_cpu_use = false;
    config.show_fps_hud = false;
    config.experimental_aot_plugins = false;
    let theme = config.theme;
    // Most iPhones have 3 pixels per point. Another scale only costs time.
    let preload = StartupPreload::spawn(String::new(), &config, config.startup_theme(theme), 3.0);
    let mut setup = eframe::egui_wgpu::WgpuSetupCreateNew::without_display_handle();
    setup.instance_descriptor.backends = eframe::wgpu::Backends::METAL;
    setup.device_descriptor = std::sync::Arc::new(|adapter| eframe::wgpu::DeviceDescriptor {
        // Simulator Metal exposes the downlevel shader limits.
        required_limits: eframe::wgpu::Limits::downlevel_defaults()
            .using_resolution(adapter.limits()),
        ..Default::default()
    });
    eframe::run_native(
        "hexu",
        eframe::NativeOptions {
            renderer: eframe::Renderer::Wgpu,
            run_and_return: false,
            clipboard_shortcuts: false,
            wgpu_options: eframe::egui_wgpu::WgpuConfiguration {
                wgpu_setup: eframe::egui_wgpu::WgpuSetup::CreateNew(setup),
                ..Default::default()
            },
            ..Default::default()
        },
        Box::new(move |cc| {
            let _ = CONTEXT.set(cc.egui_ctx.clone());
            let mut app = HexuApp::new(
                cc,
                String::new(),
                None,
                theme,
                config,
                None,
                preload,
                false,
                None,
            );
            app.state.connection = ConnectionState::Disconnected(String::new());
            app.state.show_left_sidebar = true;
            app.state.show_right_explorer = false;
            if let Ok(handle) = cc.window_handle()
                && let RawWindowHandle::UiKit(handle) = handle.as_raw()
                && let Some(host) = HOST.get()
            {
                host.attach_view(handle.ui_view.as_ptr());
            }
            report(0, ConnectionStatus::Idle);
            Ok(Box::new(app))
        }),
    )
    .map_err(|error| error.to_string())
}

/// `None` for a malformed URL, malformed pairing link, or invalid port.
pub fn connection_kind(url: &str) -> Option<ConnectionKind> {
    let resolver = endpoint_resolver().ok()?;
    let endpoint = resolver.parse(url).ok()?;
    match resolver.mobile_disposition(&endpoint) {
        MobileDisposition::InvalidPort => None,
        MobileDisposition::MissingRelayKey => Some(ConnectionKind::MissingRelayKey),
        MobileDisposition::Ephemeral => Some(ConnectionKind::Pairing),
        MobileDisposition::Rememberable => Some(ConnectionKind::Direct),
    }
}

/// Connects on the next UI pass and returns its attempt ID. Can be called from any thread.
pub fn connect(url: String, password: Option<String>) -> u64 {
    let attempt = {
        let mut pending = PENDING.lock().unwrap();
        let attempt = pending.latest.wrapping_add(1).max(1);
        pending.latest = attempt;
        pending.request = Some(Request::Connect {
            attempt,
            url,
            password,
        });
        HAS_REQUEST.store(true, Ordering::Release);
        attempt
    };
    repaint();
    attempt
}

/// Cancels the matching initial connection if it is still pending.
pub fn cancel_connection(attempt: u64) {
    {
        let mut pending = PENDING.lock().unwrap();
        if attempt == 0 || attempt != pending.latest {
            return;
        }
        let before_start = match pending.request {
            Some(Request::Connect { .. }) => true,
            Some(Request::Cancel { .. }) => return,
            None => false,
        };
        pending.request = Some(Request::Cancel {
            attempt,
            before_start,
        });
        HAS_REQUEST.store(true, Ordering::Release);
    }
    repaint();
}

/// `height` is the part of the view that the keyboard covers, in points.
pub fn set_keyboard_height(height: f32) {
    KEYBOARD_HEIGHT.store(height.to_bits(), Ordering::Relaxed);
    repaint();
}

fn repaint() {
    if let Some(ctx) = CONTEXT.get() {
        ctx.request_repaint();
    }
}

pub(crate) fn show_connection() {
    if let Some(host) = HOST.get() {
        host.show_connection();
    }
}

pub(crate) fn apply_request(state: &mut AppState, ctx: &egui::Context) {
    if !HAS_REQUEST.load(Ordering::Acquire) {
        return;
    }
    let request = {
        let mut pending = PENDING.lock().unwrap();
        HAS_REQUEST.store(false, Ordering::Relaxed);
        pending.request.take()
    };
    match request {
        Some(Request::Connect {
            attempt,
            url,
            password,
        }) => {
            state.ios_connection.candidate = None;
            let (stop, stopped) = oneshot::channel();
            // A new channel gives each attempt its own inbound events, even at the same address.
            let client =
                spawn_ios_daemon_client(url.clone(), password.clone(), ctx.clone(), stopped);
            state.ios_connection.candidate = Some(Candidate {
                attempt,
                stop,
                client,
                url,
                password,
            });
            report(attempt, ConnectionStatus::Connecting);
        }
        Some(Request::Cancel {
            attempt,
            before_start,
        }) => {
            if before_start
                || state
                    .ios_connection
                    .candidate
                    .as_ref()
                    .is_some_and(|candidate| {
                        resolver().can_cancel(
                            candidate.attempt,
                            attempt,
                            ConnectionStatus::Connecting,
                        )
                    })
            {
                state.ios_connection.candidate = None;
                report(attempt, ConnectionStatus::Cancelled);
            }
        }
        None => {}
    }
}

/// The successful handshake becomes the first event drained from the new transport.
pub(crate) fn accept_candidate(state: &mut AppState, ctx: &egui::Context) -> Option<DaemonEvent> {
    use crate::client::candidate::{Outcome, receive};

    let candidate = state.ios_connection.candidate.as_ref()?;
    match receive(&candidate.client.event_rx) {
        Outcome::Waiting => None,
        Outcome::More => {
            ctx.request_repaint();
            None
        }
        Outcome::Failed => {
            let attempt = candidate.attempt;
            state.ios_connection.candidate = None;
            report(
                attempt,
                resolver().transition(ConnectionStatus::Connecting, ConnectionSignal::Disconnected),
            );
            None
        }
        Outcome::Authenticated(info) => {
            let candidate = state.ios_connection.candidate.take().unwrap();
            state.ios_connection.stop = None;
            state.accept_ios_transport(
                candidate.url,
                candidate.password,
                candidate.client,
                &info.server_id,
            );
            state.ios_connection.attempt = candidate.attempt;
            state.ios_connection.status = ConnectionStatus::Connecting;
            state.ios_connection.stop = Some(candidate.stop);
            state.show_left_sidebar = true;
            Some(DaemonEvent::Connected(info))
        }
    }
}

/// Updates Swift from the events accepted by the shared UI.
pub(crate) fn connection_signal(state: &mut AppState, signal: ConnectionSignal) {
    let lifecycle = &mut state.ios_connection;
    let status = resolver().transition(lifecycle.status, signal);
    if status != lifecycle.status {
        lifecycle.status = status;
        report(lifecycle.attempt, status);
    }
}

/// Restores the shared settings entry points when the native app starts without a client.
pub(crate) fn connect_from_shared_ui(state: &mut AppState) {
    if let Some(candidate) = state.ios_connection.candidate.take() {
        report(candidate.attempt, ConnectionStatus::Cancelled);
    }
    state.ios_connection.attempt = 0;
    state.ios_connection.status = ConnectionStatus::Idle;
    if let Some(ctx) = CONTEXT
        .get()
        .filter(|_| state.client.is_none() && !state.daemon_url.is_empty())
    {
        let (stop, stopped) = oneshot::channel();
        state.client = Some(spawn_ios_daemon_client(
            state.daemon_url.clone(),
            state.daemon_password.clone(),
            ctx.clone(),
            stopped,
        ));
        state.presence = Default::default();
        state.ios_connection.stop = Some(stop);
    }
}

fn resolver() -> &'static dyn hexu_endpoint_api::EndpointResolver {
    endpoint_resolver().expect("endpoint service mounted before running")
}

fn report(attempt: u64, status: ConnectionStatus) {
    if let Some(host) = HOST.get() {
        host.connection_changed(attempt, status);
    }
}

pub(crate) fn update_insets(input: &mut egui::RawInput) {
    if let Some([top, left, bottom, right]) = HOST.get().and_then(|host| host.safe_area()) {
        input.safe_area_insets = Some(egui::SafeAreaInsets(egui::epaint::MarginF32 {
            top,
            left,
            bottom: bottom.max(f32::from_bits(KEYBOARD_HEIGHT.load(Ordering::Relaxed))),
            right,
        }));
    }
}

pub(crate) fn pasteboard(image: bool) -> Option<Vec<u8>> {
    HOST.get()?.read_pasteboard(image)
}

pub(crate) fn copy_to_pasteboard(bytes: &[u8], image: bool) -> bool {
    HOST.get()
        .is_some_and(|host| host.write_pasteboard(bytes, image))
}
