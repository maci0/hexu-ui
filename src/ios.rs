//! Embedding API of the iOS app, which is a separate repository. The app implements [`Host`].

use crate::mobile;
pub use crate::mobile::{
    ConnectionKind, ConnectionStatus, cancel_connection, connect, connection_kind,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::{
    ffi::c_void,
    sync::{
        OnceLock,
        atomic::{AtomicU32, Ordering},
    },
};

/// What the UI asks of the app.
pub trait Host: Send + Sync {
    /// `view` is the `UIView` that the UI draws in. It lives as long as the window.
    fn attach_view(&self, view: *mut c_void);
    fn show_connection(&self);
    /// Called on the main thread when the connection changes. Idle has attempt ID zero.
    fn connection_changed(&self, attempt: u64, status: ConnectionStatus);
    /// Presents an HTTP or HTTPS page in the native browser.
    fn open_web_url(&self, _url: &str) -> bool {
        false
    }
    /// Top, left, bottom and right, in points. `None` before the view has a window.
    fn safe_area(&self) -> Option<[f32; 4]>;
    /// UTF-8 text, or an encoded image if `image`.
    fn read_pasteboard(&self, image: bool) -> Option<Vec<u8>>;
    /// Returns whether the pasteboard took `bytes`: UTF-8 text, or a PNG if `image`.
    fn write_pasteboard(&self, bytes: &[u8], image: bool) -> bool;
}

static HOST: OnceLock<Box<dyn Host>> = OnceLock::new();
static KEYBOARD_HEIGHT: AtomicU32 = AtomicU32::new(0);

/// Runs the UI on the main thread. Call it once: a later `host` is ignored.
pub fn run(host: Box<dyn Host>) -> Result<(), String> {
    // Most iPhones have 3 pixels per point. Another scale only costs time.
    let (config, theme, preload) = mobile::preload(3.0)?;
    let _ = HOST.set(host);
    eframe::run_native(
        "hexu",
        eframe::NativeOptions {
            renderer: eframe::Renderer::Wgpu,
            run_and_return: false,
            clipboard_shortcuts: false,
            wgpu_options: mobile::wgpu_options(eframe::wgpu::Backends::METAL),
            ..Default::default()
        },
        Box::new(move |cc| {
            let app = mobile::app(cc, theme, config, preload);
            if let Ok(handle) = cc.window_handle()
                && let RawWindowHandle::UiKit(handle) = handle.as_raw()
                && let Some(host) = HOST.get()
            {
                host.attach_view(handle.ui_view.as_ptr());
            }
            mobile::report_idle();
            Ok(Box::new(app))
        }),
    )
    .map_err(|error| error.to_string())
}

/// `height` is the part of the view that the keyboard covers, in points.
pub fn set_keyboard_height(height: f32) {
    KEYBOARD_HEIGHT.store(height.to_bits(), Ordering::Relaxed);
    mobile::repaint();
}

/// Called when the workspace scene resigns active status.
pub fn workspace_deactivated() {
    mobile::invalidate_terminal_lifecycle();
}

pub(crate) fn show_connection() {
    if let Some(host) = HOST.get() {
        host.show_connection();
    }
}

pub(crate) fn connection_changed(attempt: u64, status: ConnectionStatus) {
    if let Some(host) = HOST.get() {
        host.connection_changed(attempt, status);
    }
}

pub(crate) fn open_web_url(url: &str) -> bool {
    mobile::is_web_url(url) && HOST.get().is_some_and(|host| host.open_web_url(url))
}

pub(crate) fn update_insets(input: &mut egui::RawInput) {
    if let Some([top, left, bottom, right]) = HOST.get().and_then(|host| host.safe_area()) {
        let bottom = bottom.max(f32::from_bits(KEYBOARD_HEIGHT.load(Ordering::Relaxed)));
        mobile::update_insets(input, [top, left, bottom, right]);
    }
}

pub(crate) fn pasteboard(image: bool) -> Option<Vec<u8>> {
    HOST.get()?.read_pasteboard(image)
}

pub(crate) fn copy_to_pasteboard(bytes: &[u8], image: bool) -> bool {
    HOST.get()
        .is_some_and(|host| host.write_pasteboard(bytes, image))
}
