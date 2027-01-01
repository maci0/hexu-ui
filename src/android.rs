//! Embedding API of the Android app's workspace activity.

pub(crate) mod clipboard_image;
pub use clipboard_image::clipboard_image_ready;

use crate::mobile;
pub use crate::mobile::{
    ConnectionKind, ConnectionStatus, cancel_connection, connect, connection_kind,
};
use crossbeam_channel::{Receiver, Sender, bounded};
pub use egui::{Event, ImeEvent, Key, Modifiers};
use std::{
    cell::Cell,
    path::PathBuf,
    sync::{
        Arc, LazyLock, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
};
pub use winit::platform::android::activity::AndroidApp;

/// Native services owned by the Android activity. Callbacks run on the Rust window thread.
pub trait Host: Send + Sync {
    fn show_connection(&self);
    fn connection_changed(&self, attempt: u64, status: ConnectionStatus);

    fn set_keyboard(&self, _visible: bool, _terminal: bool) {}

    fn open_web_url(&self, _url: &str) -> bool {
        false
    }

    fn request_clipboard_image(&self) -> bool {
        false
    }

    /// UTF-8 text or an encoded image from the platform clipboard.
    fn read_clipboard(&self, _image: bool) -> Option<Vec<u8>> {
        None
    }

    /// Copies UTF-8 text or a PNG to the platform clipboard.
    fn write_clipboard(&self, _bytes: &[u8], _image: bool) -> bool {
        false
    }
}

static HOST: Mutex<Option<Arc<dyn Host>>> = Mutex::new(None);
static SAFE_AREA: [AtomicU32; 4] = [const { AtomicU32::new(0) }; 4];
static STATE_DIR: OnceLock<PathBuf> = OnceLock::new();
const MAX_IME_INPUT: usize = 256;
static IME_INPUT: LazyLock<(Sender<ImeInput>, Receiver<ImeInput>)> =
    LazyLock::new(|| bounded(MAX_IME_INPUT));
static IME_DISMISSED: AtomicBool = AtomicBool::new(false);

thread_local! {
    static KEYBOARD: Cell<Option<egui::IMEPurpose>> = const { Cell::new(None) };
    static DISMISS_AFTER_INPUT: Cell<bool> = const { Cell::new(false) };
}

enum ImeInput {
    Event(Event),
    Key(Key),
}

/// Runs the shared workspace on the `NativeActivity` thread until that activity exits.
pub fn run(android_app: AndroidApp, host: Box<dyn Host>) -> Result<(), String> {
    *HOST.lock().unwrap() = Some(host.into());
    let result = run_workspace(android_app);
    mobile::detach();
    clipboard_image::discard();
    *HOST.lock().unwrap() = None;
    IME_INPUT.1.try_iter().for_each(drop);
    IME_DISMISSED.store(false, Ordering::Relaxed);
    // The activity stops this process after NativeActivity finishes the Rust thread.
    crate::config::AppConfig::flush_saves();
    result
}

fn run_workspace(android_app: AndroidApp) -> Result<(), String> {
    let data = android_app
        .internal_data_path()
        .filter(|path| path.is_absolute())
        .ok_or("The workspace activity has no private storage directory")?;
    STATE_DIR.get_or_init(|| data.join("hexu").join("ui"));
    let scale = android_app
        .config()
        .density()
        .map_or(1.0, |dpi| (dpi as f32 / 160.0).clamp(0.2, 16.0));
    let (config, theme, preload) = mobile::preload(scale)?;
    eframe::run_native(
        "hexu",
        eframe::NativeOptions {
            android_app: Some(android_app),
            renderer: eframe::Renderer::Wgpu,
            run_and_return: true,
            clipboard_shortcuts: false,
            wgpu_options: mobile::wgpu_options(
                eframe::wgpu::Backends::VULKAN | eframe::wgpu::Backends::GL,
            ),
            ..Default::default()
        },
        Box::new(move |cc| {
            let app = mobile::app(cc, theme, config, preload);
            mobile::report_idle();
            Ok(Box::new(app))
        }),
    )
    .map_err(|error| error.to_string())
}

pub(crate) fn state_dir() -> Option<PathBuf> {
    STATE_DIR.get().cloned()
}

/// Reports top, left, bottom and right content insets in density-independent points.
pub fn set_safe_area(insets: [f32; 4]) {
    let mut changed = false;
    for (slot, inset) in SAFE_AREA.iter().zip(insets) {
        let bits = inset.max(0.0).to_bits();
        changed |= slot.swap(bits, Ordering::Relaxed) != bits;
    }
    if changed {
        mobile::repaint();
    }
}

pub(crate) fn update_insets(input: &mut egui::RawInput) {
    let [top, left, bottom, right] = SAFE_AREA
        .each_ref()
        .map(|inset| f32::from_bits(inset.load(Ordering::Relaxed)));
    mobile::update_insets(input, [top, left, bottom, right]);
}

/// Accepts a text, composition or deletion event from Android's input connection.
pub fn push_ime(event: Event) -> bool {
    queue_ime(ImeInput::Event(event))
}

/// A synthetic keyboard key uses one slot so its release cannot be lost separately.
pub fn push_ime_key(key: Key) -> bool {
    queue_ime(ImeInput::Key(key))
}

fn queue_ime(input: ImeInput) -> bool {
    if IME_INPUT.0.try_send(input).is_err() {
        return false;
    }
    mobile::repaint();
    true
}

pub fn keyboard_dismissed() {
    IME_DISMISSED.store(true, Ordering::Release);
    mobile::invalidate_terminal_lifecycle();
}

/// Called when the workspace activity pauses.
pub fn workspace_paused() {
    mobile::invalidate_terminal_lifecycle();
}

pub(crate) fn update_ime(input: &mut egui::RawInput) {
    if IME_DISMISSED.load(Ordering::Acquire) && IME_DISMISSED.swap(false, Ordering::AcqRel) {
        DISMISS_AFTER_INPUT.set(true);
    }
    for ime in IME_INPUT.1.try_iter().take(MAX_IME_INPUT) {
        match ime {
            ImeInput::Event(event) => input.events.push(event),
            ImeInput::Key(key) => input.events.extend([true, false].map(|pressed| Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: Modifiers::NONE,
            })),
        }
    }
    if !IME_INPUT.1.is_empty() {
        mobile::repaint();
    }
}

pub(crate) fn sync_keyboard(ctx: &egui::Context) {
    // Kotlin owns the input connection. Prevent winit from showing its separate keyboard.
    let mut purpose = ctx.output_mut(|output| output.ime.take().map(|ime| ime.purpose));
    if ctx.will_discard() {
        return;
    }
    if DISMISS_AFTER_INPUT.replace(false) {
        ctx.memory_mut(|memory| {
            if let Some(id) = memory.focused() {
                memory.surrender_focus(id);
            }
        });
        purpose = None;
    }
    if KEYBOARD.replace(purpose) != purpose
        && let Some(host) = host()
    {
        host.set_keyboard(
            purpose.is_some(),
            purpose == Some(egui::IMEPurpose::Terminal),
        );
    }
}

fn host() -> Option<Arc<dyn Host>> {
    HOST.lock().unwrap().clone()
}

pub(crate) fn show_connection() {
    if let Some(host) = host() {
        host.show_connection();
    }
}

pub(crate) fn connection_changed(attempt: u64, status: ConnectionStatus) {
    if let Some(host) = host() {
        host.connection_changed(attempt, status);
    }
}

pub(crate) fn open_web_url(url: &str) -> bool {
    mobile::is_web_url(url) && host().is_some_and(|host| host.open_web_url(url))
}

pub(crate) fn pasteboard(image: bool) -> Option<Vec<u8>> {
    host()?.read_clipboard(image)
}

pub(crate) fn copy_to_pasteboard(bytes: &[u8], image: bool) -> bool {
    host().is_some_and(|host| host.write_clipboard(bytes, image))
}
