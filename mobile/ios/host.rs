use crate::{
    AppConfig, HexuApp, StartupPreload,
    connection::Connection,
    state::{AppState, ConnectionState},
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::{
    ffi::{CStr, c_char, c_void},
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicU32, Ordering},
    },
};

struct ConnectionStatusSnapshot {
    /// 0 = idle, 1 = connecting, 2 = connected, 3 = reconnecting, 4 = disconnected/error
    phase: i32,
    raw: String,
    detail: String,
}

impl ConnectionStatusSnapshot {
    const fn idle() -> Self {
        Self {
            phase: 0,
            raw: String::new(),
            detail: String::new(),
        }
    }

    fn update_raw(&mut self, phase: i32, raw: &str, sanitize_target: bool) {
        if self.phase != phase || self.raw != raw {
            self.phase = phase;
            self.raw.clear();
            self.raw.push_str(raw);
            self.detail.clear();
            if sanitize_target {
                write_display_target(raw, &mut self.detail);
            } else {
                write_single_line_detail(raw, &mut self.detail);
            }
        }
    }
}

fn write_single_line_detail(raw: &str, out: &mut String) {
    let mut pending_space = false;
    for ch in raw.trim().chars() {
        if ch.is_whitespace() || ch.is_control() {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.push(ch);
    }
}

fn write_display_target(raw: &str, out: &mut String) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return;
    }
    if let Ok(conn) = Connection::parse(trimmed)
        && let Some(host) = conn.url.host_str()
    {
        out.push_str(host);
        if let Some(port) = conn.url.port() {
            use std::fmt::Write as _;
            let _ = write!(out, ":{port}");
        }
        if conn.relay.is_some() {
            out.push_str(" (relay)");
        }
        return;
    }
    if let Ok(parsed) = url::Url::parse(trimmed)
        && let Some(host) = parsed.host_str()
    {
        out.push_str(host);
        if let Some(port) = parsed.port() {
            use std::fmt::Write as _;
            let _ = write!(out, ":{port}");
        }
        return;
    }
    let clean = trimmed.split(['?', '#']).next().unwrap_or(trimmed).trim();
    let without_userinfo = match clean.split_once("://") {
        Some((scheme, rest)) => match rest.rsplit_once('@') {
            Some((_, host_part)) => {
                out.push_str(scheme);
                out.push_str("://");
                host_part
            }
            None => clean,
        },
        None => clean,
    };
    out.push_str(without_userinfo);
}

static CONTEXT: OnceLock<egui::Context> = OnceLock::new();
static CONNECTION: Mutex<Option<(String, Option<String>)>> = Mutex::new(None);
static STATUS: Mutex<ConnectionStatusSnapshot> = Mutex::new(ConnectionStatusSnapshot::idle());
static KEYBOARD_HEIGHT: AtomicU32 = AtomicU32::new(0);

unsafe extern "C" {
    fn hexu_ui_attach_window(view: *mut c_void);
    fn hexu_ui_show_connection();
    fn hexu_ui_read_pasteboard(image: bool, length: *mut usize) -> *mut u8;
    fn hexu_ui_write_pasteboard(bytes: *const u8, length: usize, image: bool) -> bool;
    fn hexu_ui_ios_log(bytes: *const u8, length: usize);
    fn hexu_ui_ios_safe_area(values: *mut f32) -> bool;
}

struct IosLog;

impl std::io::Write for IosLog {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        unsafe { hexu_ui_ios_log(bytes.as_ptr(), bytes.len()) };
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub fn run() -> eframe::Result {
    let _ = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn"))
        .target(env_logger::Target::Pipe(Box::new(IosLog)))
        .try_init();
    let mut config = AppConfig::load_fast();
    config.show_cpu_use = false;
    config.show_fps_hud = false;
    config.experimental_aot_plugins = false;
    let theme = config.theme;
    let drawn = config.startup_theme(theme);
    let preload = StartupPreload::spawn(String::new(), &config, drawn, 2.0);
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
            {
                unsafe { hexu_ui_attach_window(handle.ui_view.as_ptr()) };
            }
            Ok(Box::new(app))
        }),
    )
}

pub fn show_connection() {
    unsafe { hexu_ui_show_connection() }
}

pub fn poll(state: &mut AppState) {
    if let Some((url, password)) = CONNECTION.lock().unwrap_or_else(|e| e.into_inner()).take() {
        state.connect_to(url, password);
        state.show_left_sidebar = true;
        state.changes.everything();
    }
    let (phase, raw, sanitize_target): (i32, &str, bool) = match &state.connection {
        ConnectionState::Connected(info) => {
            let host = info.hostname.trim();
            if host.is_empty() {
                (2, state.daemon_url.as_str(), true)
            } else {
                (2, host, false)
            }
        }
        ConnectionState::Connecting(_) if !state.daemon_url.is_empty() => {
            (1, state.daemon_url.as_str(), true)
        }
        ConnectionState::Disconnected(_) if state.reconnecting => {
            (3, state.daemon_url.as_str(), true)
        }
        ConnectionState::Disconnected(reason) if !state.daemon_url.is_empty() => {
            (4, reason.as_str(), false)
        }
        ConnectionState::Connecting(_) | ConnectionState::Disconnected(_) => (0, "", false),
    };
    STATUS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .update_raw(phase, raw, sanitize_target);
}

fn sanitize_inset(value: f32) -> f32 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

pub fn update_insets(input: &mut egui::RawInput) {
    let mut insets = [0.0; 4];
    if unsafe { hexu_ui_ios_safe_area(insets.as_mut_ptr()) } {
        let [mut top, mut left, mut bottom, mut right] = insets.map(sanitize_inset);
        let keyboard = sanitize_inset(f32::from_bits(KEYBOARD_HEIGHT.load(Ordering::Relaxed)));
        bottom = bottom.max(keyboard);
        if let Some(screen) = input.screen_rect {
            let max_h = screen.height().max(0.0);
            let max_w = screen.width().max(0.0);
            top = top.min(max_h);
            bottom = bottom.min((max_h - top).max(0.0));
            left = left.min(max_w);
            right = right.min((max_w - left).max(0.0));
        }
        input.safe_area_insets = Some(egui::SafeAreaInsets(egui::epaint::MarginF32 {
            top,
            left,
            bottom,
            right,
        }));
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn hexu_ui_ios_keyboard_height(height: f32) {
    let bits = sanitize_inset(height).to_bits();
    let previous = KEYBOARD_HEIGHT.swap(bits, Ordering::Relaxed);
    if previous != bits
        && let Some(ctx) = CONTEXT.get()
    {
        ctx.request_repaint();
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hexu_ui_ios_connection_kind(url: *const c_char) -> i32 {
    if url.is_null() {
        return 0;
    }
    let Ok(input) = (unsafe { CStr::from_ptr(url) }).to_str() else {
        return 0;
    };
    match Connection::parse(input) {
        Ok(connection) if connection.rememberable() => 2,
        Ok(_) => 1,
        Err(_) => 0,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hexu_ui_ios_connect(url: *const c_char, password: *const c_char) {
    if url.is_null() || password.is_null() {
        return;
    }
    let url = unsafe { CStr::from_ptr(url) }
        .to_string_lossy()
        .into_owned();
    let password = unsafe { CStr::from_ptr(password) }
        .to_string_lossy()
        .into_owned();
    STATUS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .update_raw(1, &url, true);
    *CONNECTION.lock().unwrap_or_else(|e| e.into_inner()) =
        Some((url, (!password.is_empty()).then_some(password)));
    if let Some(ctx) = CONTEXT.get() {
        ctx.request_repaint();
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hexu_ui_ios_connection_status(
    detail_buf: *mut c_char,
    detail_cap: usize,
) -> i32 {
    let snap = STATUS.lock().unwrap_or_else(|e| e.into_inner());
    if !detail_buf.is_null() && detail_cap > 0 {
        let bytes = snap.detail.as_bytes();
        let mut len = bytes.len().min(detail_cap - 1);
        while len > 0 && !snap.detail.is_char_boundary(len) {
            len -= 1;
        }
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), detail_buf.cast::<u8>(), len);
            *detail_buf.add(len) = 0;
        }
    }
    snap.phase
}

pub fn pasteboard(image: bool) -> Option<Vec<u8>> {
    let mut length = 0;
    let bytes = unsafe { hexu_ui_read_pasteboard(image, &mut length) };
    if bytes.is_null() {
        return None;
    }
    let result = unsafe { std::slice::from_raw_parts(bytes, length) }.to_vec();
    unsafe { libc::free(bytes.cast()) };
    Some(result)
}

pub fn copy_to_pasteboard(bytes: &[u8], image: bool) -> bool {
    unsafe { hexu_ui_write_pasteboard(bytes.as_ptr(), bytes.len(), image) }
}
