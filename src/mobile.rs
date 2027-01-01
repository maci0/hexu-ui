//! Shared mobile launch and authenticated transport handoff.

#[cfg(target_os = "android")]
use crate::android as platform;
use crate::client::{DaemonClientHandle, DaemonEvent, spawn_mobile_daemon_client};
use crate::config::AppConfig;
use crate::connection::endpoint_resolver;
#[cfg(target_os = "ios")]
use crate::ios as platform;
use crate::native_app::{HexuApp, StartupPreload};
use crate::state::{AppState, ConnectionState};
use crate::theme::ThemeKind;
pub use hexu_endpoint_api::ConnectionStatus;
use hexu_endpoint_api::{ConnectionSignal, MobileDisposition};
use std::sync::{
    Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use tokio::sync::oneshot;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectionKind {
    /// Can carry a secret, so it must not be stored.
    Pairing,
    /// Has no secret and can be stored.
    Direct,
    /// Needs a pairing link before it can connect.
    MissingRelayKey,
}

static CONTEXT: Mutex<Option<egui::Context>> = Mutex::new(None);
static PENDING: Mutex<Pending> = Mutex::new(Pending {
    latest: 0,
    request: None,
});
static HAS_REQUEST: AtomicBool = AtomicBool::new(false);
static TERMINAL_LIFECYCLE_EPOCH: AtomicU64 = AtomicU64::new(0);

pub(crate) fn terminal_lifecycle_epoch() -> u64 {
    TERMINAL_LIFECYCLE_EPOCH.load(Ordering::Acquire)
}

pub(crate) fn invalidate_terminal_lifecycle() {
    TERMINAL_LIFECYCLE_EPOCH.fetch_add(1, Ordering::Release);
    repaint();
}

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

pub(crate) fn preload(
    pixels_per_point: f32,
) -> Result<(AppConfig, ThemeKind, StartupPreload), String> {
    crate::connection::require_ui_services()?;
    let mut config = AppConfig::load_fast();
    // Start a fresh install without telemetry HUDs and keep saved choices.
    if config.setup_pending {
        config.show_cpu_use = false;
        config.show_fps_hud = false;
    }
    config.setup_pending = false;
    let theme = config.theme;
    let preload = StartupPreload::spawn(
        String::new(),
        &config,
        config.startup_theme(theme),
        pixels_per_point,
    );
    Ok((config, theme, preload))
}

pub(crate) fn app(
    cc: &eframe::CreationContext<'_>,
    theme: ThemeKind,
    config: AppConfig,
    preload: StartupPreload,
) -> HexuApp {
    *CONTEXT.lock().unwrap() = Some(cc.egui_ctx.clone());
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
    app
}

pub(crate) fn wgpu_options(
    backends: eframe::wgpu::Backends,
) -> eframe::egui_wgpu::WgpuConfiguration {
    let mut setup = eframe::egui_wgpu::WgpuSetupCreateNew::without_display_handle();
    setup.instance_descriptor.backends = backends;
    setup.device_descriptor = std::sync::Arc::new(|adapter| eframe::wgpu::DeviceDescriptor {
        required_limits: eframe::wgpu::Limits::downlevel_defaults()
            .using_resolution(adapter.limits()),
        ..Default::default()
    });
    eframe::egui_wgpu::WgpuConfiguration {
        wgpu_setup: eframe::egui_wgpu::WgpuSetup::CreateNew(setup),
        ..Default::default()
    }
}

pub(crate) fn update_insets(input: &mut egui::RawInput, [top, left, bottom, right]: [f32; 4]) {
    input.safe_area_insets = Some(egui::SafeAreaInsets(egui::epaint::MarginF32 {
        top,
        left,
        bottom,
        right,
    }));
}

#[cfg(target_os = "android")]
pub(crate) fn detach() {
    *CONTEXT.lock().unwrap() = None;
    let mut pending = PENDING.lock().unwrap();
    pending.request = None;
    HAS_REQUEST.store(false, Ordering::Relaxed);
}

pub(crate) fn report_idle() {
    report(0, ConnectionStatus::Idle);
}

fn context() -> Option<egui::Context> {
    CONTEXT.lock().unwrap().clone()
}

pub(crate) fn repaint() {
    if let Some(ctx) = context() {
        ctx.request_repaint();
    }
}

pub(crate) fn show_connection() {
    platform::show_connection();
}

pub(crate) fn is_web_url(address: &str) -> bool {
    url::Url::parse(address)
        .is_ok_and(|url| matches!(url.scheme(), "http" | "https") && url.has_host())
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
            state.mobile_connection.candidate = None;
            #[cfg(target_os = "android")]
            if state.client.is_none() {
                state.connection = ConnectionState::Connecting(String::new());
            }
            let (stop, stopped) = oneshot::channel();
            // A new channel gives each attempt its own inbound events, even at the same address.
            let client =
                spawn_mobile_daemon_client(url.clone(), password.clone(), ctx.clone(), stopped);
            state.mobile_connection.candidate = Some(Candidate {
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
                    .mobile_connection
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
                state.mobile_connection.candidate = None;
                report(attempt, ConnectionStatus::Cancelled);
            }
        }
        None => {}
    }
}

/// The successful handshake becomes the first event drained from the new transport.
pub(crate) fn accept_candidate(state: &mut AppState, ctx: &egui::Context) -> Option<DaemonEvent> {
    use crate::client::candidate::{Outcome, receive};

    let candidate = state.mobile_connection.candidate.as_ref()?;
    match receive(&candidate.client.event_rx) {
        Outcome::Waiting => None,
        Outcome::More => {
            ctx.request_repaint();
            None
        }
        Outcome::Failed => {
            let attempt = candidate.attempt;
            state.mobile_connection.candidate = None;
            #[cfg(target_os = "android")]
            if state.client.is_none() {
                state.connection = ConnectionState::Disconnected(String::new());
            }
            report(
                attempt,
                resolver().transition(ConnectionStatus::Connecting, ConnectionSignal::Disconnected),
            );
            None
        }
        Outcome::Authenticated(info) => {
            let candidate = state.mobile_connection.candidate.take().unwrap();
            state.mobile_connection.stop = None;
            state.accept_mobile_transport(
                candidate.url,
                candidate.password,
                candidate.client,
                &info.server_id,
            );
            state.mobile_connection.attempt = candidate.attempt;
            state.mobile_connection.status = ConnectionStatus::Connecting;
            state.mobile_connection.stop = Some(candidate.stop);
            state.show_left_sidebar = true;
            Some(DaemonEvent::Connected(info))
        }
    }
}

/// Updates Swift from the events accepted by the shared UI.
pub(crate) fn connection_signal(state: &mut AppState, signal: ConnectionSignal) {
    let lifecycle = &mut state.mobile_connection;
    let status = resolver().transition(lifecycle.status, signal);
    if status != lifecycle.status {
        lifecycle.status = status;
        report(lifecycle.attempt, status);
    }
}

/// Restores the shared settings entry points when the native app starts without a client.
pub(crate) fn connect_from_shared_ui(state: &mut AppState) {
    if let Some(candidate) = state.mobile_connection.candidate.take() {
        report(candidate.attempt, ConnectionStatus::Cancelled);
    }
    state.mobile_connection.attempt = 0;
    state.mobile_connection.status = ConnectionStatus::Idle;
    if let Some(ctx) = context().filter(|_| state.client.is_none() && !state.daemon_url.is_empty())
    {
        let (stop, stopped) = oneshot::channel();
        state.client = Some(spawn_mobile_daemon_client(
            state.daemon_url.clone(),
            state.daemon_password.clone(),
            ctx.clone(),
            stopped,
        ));
        state.presence = Default::default();
        state.mobile_connection.stop = Some(stop);
    }
}

fn resolver() -> &'static dyn hexu_endpoint_api::EndpointResolver {
    endpoint_resolver().expect("endpoint service mounted before running")
}

fn report(attempt: u64, status: ConnectionStatus) {
    platform::connection_changed(attempt, status);
}
