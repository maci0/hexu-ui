//! Embedding API of the iOS app, which is a separate repository. The app implements [`Host`].

use crate::native_app::{HexuApp, StartupPreload};
use crate::{config::AppConfig, connection::Connection, state::AppState};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::{
    ffi::c_void,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicU32, Ordering},
    },
};

/// What the UI asks of the app.
pub trait Host: Send + Sync {
    /// `view` is the `UIView` that the UI draws in. It lives as long as the window.
    fn attach_view(&self, view: *mut c_void);
    fn show_connection(&self);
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
}

static HOST: OnceLock<Box<dyn Host>> = OnceLock::new();
static CONTEXT: OnceLock<egui::Context> = OnceLock::new();
static CONNECTION: Mutex<Option<(String, Option<String>)>> = Mutex::new(None);
static KEYBOARD_HEIGHT: AtomicU32 = AtomicU32::new(0);

/// Runs the UI on the main thread. Call it once: a later `host` is ignored.
pub fn run(host: Box<dyn Host>) -> Result<(), String> {
    let _ = HOST.set(host);
    let mut config = AppConfig::load_fast();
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
            let mut app =
                HexuApp::new(cc, String::new(), None, theme, config, None, preload, false, None);
            app.state.show_left_sidebar = true;
            app.state.show_right_explorer = false;
            if let Ok(handle) = cc.window_handle()
                && let RawWindowHandle::UiKit(handle) = handle.as_raw()
                && let Some(host) = HOST.get()
            {
                host.attach_view(handle.ui_view.as_ptr());
            }
            Ok(Box::new(app))
        }),
    )
    .map_err(|error| error.to_string())
}

/// `None` if `url` is neither a WebSocket URL nor a pairing link.
pub fn connection_kind(url: &str) -> Option<ConnectionKind> {
    let connection = Connection::parse(url).ok()?;
    Some(if connection.rememberable() { ConnectionKind::Direct } else { ConnectionKind::Pairing })
}

/// Connects in the next frame. Can be called from any thread.
pub fn connect(url: String, password: Option<String>) {
    *CONNECTION.lock().unwrap() = Some((url, password));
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

pub(crate) fn poll(state: &mut AppState) {
    let connection = CONNECTION.lock().unwrap().take();
    if let Some((url, password)) = connection {
        state.connect_to(url, password);
        state.show_left_sidebar = true;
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
    HOST.get().is_some_and(|host| host.write_pasteboard(bytes, image))
}
