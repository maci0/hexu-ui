//! Native clipboard support for text, images, and copied files.

#[cfg(target_os = "android")]
use crate::android as mobile_clipboard;
#[cfg(target_os = "ios")]
use crate::ios as mobile_clipboard;
use base64::Engine as _;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug)]
pub struct PastedImage {
    pub id: u64,
    pub width: u32,
    pub height: u32,
    pub png_bytes: Arc<[u8]>,
    pub base64_png: String,
    pub uri: String,
}

#[derive(Clone, Debug)]
pub enum ClipboardPaste {
    Images(Vec<PastedImage>),
    Files(Vec<PathBuf>),
    Text(String),
}

#[derive(Clone, Debug)]
pub enum ClipboardTerminalPaste {
    Text(String),
    Image(PastedImage),
    Files(Vec<PathBuf>),
}

static LOCAL_COPIED_TEXTS: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn record_local_copy(text: &str) {
    if text.is_empty() {
        return;
    }
    if let Ok(mut queue) = LOCAL_COPIED_TEXTS.lock() {
        if queue.len() >= 8 {
            queue.remove(0);
        }
        queue.push(text.to_owned());
    }
}

/// Drains texts explicitly copied inside hexu-ui since the previous frame for opt-in clipboard sync.
pub fn take_local_copied_texts() -> Vec<String> {
    LOCAL_COPIED_TEXTS
        .lock()
        .map(|mut q| std::mem::take(&mut *q))
        .unwrap_or_default()
}

/// Escapes a filesystem path for safe insertion into a POSIX shell command line.
pub fn shell_escape_path(path: &str) -> String {
    if path.is_empty() {
        return "''".to_owned();
    }
    let safe_unquoted = path.bytes().all(|b| {
        b.is_ascii_alphanumeric()
            || matches!(b, b'/' | b'.' | b'_' | b'-' | b':' | b'@' | b'+' | b',' | b'%' | b'=')
    });
    if safe_unquoted {
        return path.to_owned();
    }
    let mut out = String::with_capacity(path.len() + 2);
    out.push('\'');
    for ch in path.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

/// Joins one or more paths with single spaces, shell-escaping each path individually.
pub fn shell_escape_paths<S: AsRef<str>>(paths: &[S]) -> String {
    paths
        .iter()
        .map(|p| shell_escape_path(p.as_ref()))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Best-effort MIME type inference for uploaded local files.
pub fn infer_mime_type(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        Some("svg") => "image/svg+xml",
        Some("pdf") => "application/pdf",
        Some("json") => "application/json",
        Some("zip") => "application/zip",
        Some("gz" | "tgz") => "application/gzip",
        Some("tar") => "application/x-tar",
        Some("csv") => "text/csv",
        Some("md" | "markdown") => "text/markdown",
        Some("html" | "htm") => "text/html",
        Some("xml") => "application/xml",
        Some("yaml" | "yml") => "text/yaml",
        Some("toml") => "text/plain",
        Some("txt" | "log" | "rs" | "ts" | "tsx" | "js" | "jsx" | "py" | "go" | "c" | "h"
            | "cpp" | "sh" | "bash" | "zsh" | "sql" | "css" | "diff" | "patch") => "text/plain",
        _ => "application/octet-stream",
    }
}

pub fn is_image_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "png" | "jpg" | "jpeg" | "webp" | "gif"
            )
        })
}

const IMAGE_MIME_TYPES: &[&str] = &[
    "image/png",
    "image/webp",
    "image/jpeg",
    "image/jpg",
    "image/gif",
];

const PLAIN_TEXT_MIME_TYPES: &[&str] = &["text/plain;charset=utf-8", "UTF8_STRING", "text/plain"];

const PNG_SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

fn is_png_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("png"))
}

fn normalize_newlines(text: String) -> String {
    text.replace("\r\n", "\n")
}

/// Converts an `egui::ColorImage` (premultiplied alpha) into a PNG-encoded `PastedImage`.
pub fn pasted_image_from_color_image(next_id: u64, image: &egui::ColorImage) -> Option<PastedImage> {
    let [width, height] = image.resolution();
    let width = u32::try_from(width).ok()?;
    let height = u32::try_from(height).ok()?;
    let rgba: Vec<u8> = image
        .pixels()
        .iter()
        .flat_map(|px| px.to_srgba_unmultiplied())
        .collect();
    pasted_image_from_rgba(next_id, width, height, rgba)
}

fn pasted_image_from_rgba(
    next_id: u64,
    width: u32,
    height: u32,
    rgba: Vec<u8>,
) -> Option<PastedImage> {
    if width == 0 || height == 0 {
        return None;
    }
    let rgba = image::RgbaImage::from_raw(width, height, rgba)?;
    let mut png_buf = Vec::new();
    image::DynamicImage::ImageRgba8(rgba)
        .write_to(&mut Cursor::new(&mut png_buf), image::ImageFormat::Png)
        .ok()?;
    let base64_png = base64::engine::general_purpose::STANDARD.encode(&png_buf);
    let uri = format!("bytes://paseo-pasted-img-{next_id}.png");
    Some(PastedImage {
        id: next_id,
        width,
        height,
        png_bytes: Arc::from(png_buf),
        base64_png,
        uri,
    })
}

/// Converts encoded image bytes (PNG fast-path, or JPEG/WebP/GIF transcoded to PNG) into a
/// `PastedImage`.
pub fn pasted_image_from_encoded_bytes(
    next_id: u64,
    bytes: Vec<u8>,
    is_png: bool,
) -> Option<PastedImage> {
    if bytes.is_empty() {
        return None;
    }
    if is_png && bytes.starts_with(PNG_SIGNATURE) {
        let (width, height) = image::ImageReader::new(Cursor::new(&bytes))
            .with_guessed_format()
            .ok()?
            .into_dimensions()
            .ok()?;
        if width == 0 || height == 0 {
            return None;
        }
        let base64_png = base64::engine::general_purpose::STANDARD.encode(&bytes);
        let uri = format!("bytes://paseo-pasted-img-{next_id}.png");
        return Some(PastedImage {
            id: next_id,
            width,
            height,
            png_bytes: Arc::from(bytes),
            base64_png,
            uri,
        });
    }

    let dyn_im = image::load_from_memory(&bytes).ok()?;
    let (width, height) = (dyn_im.width(), dyn_im.height());
    if width == 0 || height == 0 {
        return None;
    }
    let mut png_buf = Vec::new();
    dyn_im
        .write_to(&mut Cursor::new(&mut png_buf), image::ImageFormat::Png)
        .ok()?;
    let base64_png = base64::engine::general_purpose::STANDARD.encode(&png_buf);
    let uri = format!("bytes://paseo-pasted-img-{next_id}.png");
    Some(PastedImage {
        id: next_id,
        width,
        height,
        png_bytes: Arc::from(png_buf),
        base64_png,
        uri,
    })
}

fn load_image_files(next_id: u64, paths: &[PathBuf]) -> Option<Vec<PastedImage>> {
    if paths.is_empty() || !paths.iter().all(|p| is_image_path(p) && p.is_file()) {
        return None;
    }
    let mut out = Vec::with_capacity(paths.len());
    for (offset, path) in paths.iter().enumerate() {
        let bytes = std::fs::read(path).ok()?;
        let img = pasted_image_from_encoded_bytes(next_id + offset as u64, bytes, is_png_path(path))?;
        out.push(img);
    }
    (!out.is_empty()).then_some(out)
}

fn plain_text_matches_paths(text: &str, paths: &[PathBuf]) -> bool {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    if lines.is_empty() || lines.len() > paths.len() {
        return false;
    }
    lines.iter().all(|line| {
        let decoded_uri = crate::wayland_dnd::parse_uri_list(line.as_bytes());
        paths.iter().any(|path| {
            let path_str = path.to_string_lossy();
            let file_name = path.file_name().and_then(|n| n.to_str());
            *line == path_str
                || file_name == Some(*line)
                || decoded_uri.first().is_some_and(|p| p == path)
        })
    })
}

fn read_image_from_mimes(
    next_id: u64,
    offered: &[String],
    read_mime: &mut impl FnMut(&str) -> Option<Vec<u8>>,
) -> Option<PastedImage> {
    for &mime in IMAGE_MIME_TYPES {
        if offered.iter().any(|m| m == mime)
            && let Some(bytes) = read_mime(mime)
            && let Some(img) = pasted_image_from_encoded_bytes(next_id, bytes, mime == "image/png")
        {
            return Some(img);
        }
    }
    None
}

fn read_plain_text_from_mimes(
    offered: &[String],
    read_mime: &mut impl FnMut(&str) -> Option<Vec<u8>>,
) -> Option<String> {
    for &mime in PLAIN_TEXT_MIME_TYPES {
        if offered.iter().any(|m| m == mime)
            && let Some(bytes) = read_mime(mime)
            && let Ok(text) = String::from_utf8(bytes)
        {
            return Some(normalize_newlines(text));
        }
    }
    None
}

fn existing_regular_files(paths: &[PathBuf]) -> Option<Vec<PathBuf>> {
    let files: Vec<PathBuf> = paths.iter().filter(|p| p.is_file()).cloned().collect();
    (!files.is_empty()).then_some(files)
}

fn read_chat_from_mimes(
    next_id: u64,
    offered: &[String],
    mut read_mime: impl FnMut(&str) -> Option<Vec<u8>>,
) -> Option<ClipboardPaste> {
    let has_image = IMAGE_MIME_TYPES
        .iter()
        .any(|mime| offered.iter().any(|m| m == mime));
    let has_plain_text = PLAIN_TEXT_MIME_TYPES
        .iter()
        .any(|mime| offered.iter().any(|m| m == mime));
    let has_uri_list = offered.iter().any(|m| m == "text/uri-list");

    if has_image && !has_plain_text {
        if let Some(img) = read_image_from_mimes(next_id, offered, &mut read_mime) {
            return Some(ClipboardPaste::Images(vec![img]));
        }
    }

    if has_plain_text {
        let plain = read_plain_text_from_mimes(offered, &mut read_mime).unwrap_or_default();
        if plain.is_empty() {
            if has_image
                && let Some(img) = read_image_from_mimes(next_id, offered, &mut read_mime)
            {
                return Some(ClipboardPaste::Images(vec![img]));
            }
        } else {
            if has_uri_list
                && let Some(uri_bytes) = read_mime("text/uri-list")
            {
                let paths = crate::wayland_dnd::parse_uri_list(&uri_bytes);
                if plain_text_matches_paths(&plain, &paths) {
                    if has_image
                        && let Some(img) = read_image_from_mimes(next_id, offered, &mut read_mime)
                    {
                        return Some(ClipboardPaste::Images(vec![img]));
                    }
                    if let Some(imgs) = load_image_files(next_id, &paths) {
                        return Some(ClipboardPaste::Images(imgs));
                    }
                    if let Some(files) = existing_regular_files(&paths) {
                        return Some(ClipboardPaste::Files(files));
                    }
                }
            }
            return Some(ClipboardPaste::Text(plain));
        }
    }

    if has_uri_list
        && let Some(uri_bytes) = read_mime("text/uri-list")
    {
        let paths = crate::wayland_dnd::parse_uri_list(&uri_bytes);
        if let Some(imgs) = load_image_files(next_id, &paths) {
            return Some(ClipboardPaste::Images(imgs));
        }
        if let Some(files) = existing_regular_files(&paths) {
            return Some(ClipboardPaste::Files(files));
        }
    }

    if has_image
        && let Some(img) = read_image_from_mimes(next_id, offered, &mut read_mime)
    {
        return Some(ClipboardPaste::Images(vec![img]));
    }

    None
}

fn read_terminal_from_mimes(
    next_id: u64,
    offered: &[String],
    mut read_mime: impl FnMut(&str) -> Option<Vec<u8>>,
) -> Option<ClipboardTerminalPaste> {
    let has_image = IMAGE_MIME_TYPES
        .iter()
        .any(|mime| offered.iter().any(|m| m == mime));
    let has_plain_text = PLAIN_TEXT_MIME_TYPES
        .iter()
        .any(|mime| offered.iter().any(|m| m == mime));
    let has_uri_list = offered.iter().any(|m| m == "text/uri-list");

    if has_plain_text {
        let plain = read_plain_text_from_mimes(offered, &mut read_mime).unwrap_or_default();
        if !plain.is_empty() {
            if has_uri_list
                && let Some(uri_bytes) = read_mime("text/uri-list")
            {
                let paths = crate::wayland_dnd::parse_uri_list(&uri_bytes);
                if plain_text_matches_paths(&plain, &paths)
                    && let Some(files) = existing_regular_files(&paths)
                {
                    return Some(ClipboardTerminalPaste::Files(files));
                }
            }
            return Some(ClipboardTerminalPaste::Text(plain));
        }
    }

    if has_uri_list
        && let Some(uri_bytes) = read_mime("text/uri-list")
    {
        let paths = crate::wayland_dnd::parse_uri_list(&uri_bytes);
        if let Some(files) = existing_regular_files(&paths) {
            return Some(ClipboardTerminalPaste::Files(files));
        }
    }

    if has_image
        && let Some(img) = read_image_from_mimes(next_id, offered, &mut read_mime)
    {
        return Some(ClipboardTerminalPaste::Image(img));
    }

    None
}

#[cfg(target_os = "linux")]
fn is_wayland() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some()
}

#[cfg(target_os = "linux")]
fn wl_paste_list_types() -> Option<Vec<String>> {
    let out = crate::host::command("wl-paste", &[])
        .arg("--list-types")
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    Some(
        text.lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(ToOwned::to_owned)
            .collect(),
    )
}

#[cfg(target_os = "linux")]
fn wl_paste_read_mime(mime: &str) -> Option<Vec<u8>> {
    let out = crate::host::command("wl-paste", &[])
        .args(["--no-newline", "--type", mime])
        .output()
        .ok()?;
    out.status.success().then_some(out.stdout)
}

#[cfg(not(any(target_os = "android", target_os = "ios", target_arch = "wasm32")))]
fn read_arboard_image(next_id: u64, cb: &mut arboard::Clipboard) -> Option<PastedImage> {
    let img = cb.get_image().ok()?;
    let width = u32::try_from(img.width).ok()?;
    let height = u32::try_from(img.height).ok()?;
    pasted_image_from_rgba(next_id, width, height, img.bytes.into_owned())
}

/// Reads the system clipboard for a `Ctrl+V` / `Cmd+V` paste into the chat composer.
///
/// Prefers clipboard images (including browser "Copy Image" with `text/html`, KDE Spectacle
/// with `text/uri-list`, non-PNG formats, and copied local image files) while preserving
/// normal plain-text paste.
#[cfg(not(any(target_os = "android", target_os = "ios", target_arch = "wasm32")))]
pub fn read_clipboard_for_chat(next_id: u64) -> Option<ClipboardPaste> {
    #[cfg(target_os = "linux")]
    if is_wayland() {
        let mut saw_wayland_mimes = false;
        if let Some(offered) = crate::wayland_dnd::read_selection_mimes() {
            saw_wayland_mimes = true;
            if let Some(pasted) =
                read_chat_from_mimes(next_id, &offered, crate::wayland_dnd::read_selection_mime)
            {
                return Some(pasted);
            }
        }
        if let Some(offered) = wl_paste_list_types() {
            return read_chat_from_mimes(next_id, &offered, wl_paste_read_mime);
        }
        if saw_wayland_mimes {
            return None;
        }
    }

    if let Ok(mut cb) = arboard::Clipboard::new() {
        let file_paths = cb.get().file_list().ok().unwrap_or_default();
        if let Ok(text) = cb.get_text() {
            let text = normalize_newlines(text);
            if !text.is_empty() {
                if !file_paths.is_empty() && plain_text_matches_paths(&text, &file_paths) {
                    if let Some(imgs) = load_image_files(next_id, &file_paths) {
                        return Some(ClipboardPaste::Images(imgs));
                    }
                    if let Some(files) = existing_regular_files(&file_paths) {
                        return Some(ClipboardPaste::Files(files));
                    }
                }
                return Some(ClipboardPaste::Text(text));
            }
        }
        if let Some(img) = read_arboard_image(next_id, &mut cb) {
            return Some(ClipboardPaste::Images(vec![img]));
        }
        if let Some(imgs) = load_image_files(next_id, &file_paths) {
            return Some(ClipboardPaste::Images(imgs));
        }
        if let Some(files) = existing_regular_files(&file_paths) {
            return Some(ClipboardPaste::Files(files));
        }
    }

    None
}

/// Reads the system clipboard for pasting into a terminal (plain text first unless the clipboard
/// holds copied local files or a standalone image).
#[cfg(not(any(target_os = "android", target_os = "ios", target_arch = "wasm32")))]
pub fn read_clipboard_for_terminal(next_id: u64) -> Option<ClipboardTerminalPaste> {
    #[cfg(target_os = "linux")]
    if is_wayland() {
        let mut saw_wayland_mimes = false;
        if let Some(offered) = crate::wayland_dnd::read_selection_mimes() {
            saw_wayland_mimes = true;
            if let Some(pasted) = read_terminal_from_mimes(
                next_id,
                &offered,
                crate::wayland_dnd::read_selection_mime,
            ) {
                return Some(pasted);
            }
        }
        if let Some(offered) = wl_paste_list_types() {
            return read_terminal_from_mimes(next_id, &offered, wl_paste_read_mime);
        }
        if saw_wayland_mimes {
            return None;
        }
    }

    if let Ok(mut cb) = arboard::Clipboard::new() {
        let file_paths = cb.get().file_list().ok().unwrap_or_default();
        if let Ok(text) = cb.get_text() {
            let text = normalize_newlines(text);
            if !text.is_empty() {
                if !file_paths.is_empty()
                    && plain_text_matches_paths(&text, &file_paths)
                    && let Some(files) = existing_regular_files(&file_paths)
                {
                    return Some(ClipboardTerminalPaste::Files(files));
                }
                return Some(ClipboardTerminalPaste::Text(text));
            }
        }
        if let Some(files) = existing_regular_files(&file_paths) {
            return Some(ClipboardTerminalPaste::Files(files));
        }
        if let Some(img) = read_arboard_image(next_id, &mut cb) {
            return Some(ClipboardTerminalPaste::Image(img));
        }
    }

    None
}

/// Reads an image from the system clipboard and encodes it to PNG + base64 for Paseo
/// `ImageAttachment`.
#[cfg(not(any(target_os = "android", target_os = "ios", target_arch = "wasm32")))]
pub fn read_clipboard_image(next_id: u64) -> Option<PastedImage> {
    #[cfg(target_os = "linux")]
    if is_wayland() {
        if let Some(offered) = crate::wayland_dnd::read_selection_mimes() {
            let mut read = crate::wayland_dnd::read_selection_mime;
            if let Some(img) = read_image_from_mimes(next_id, &offered, &mut read) {
                return Some(img);
            }
            if offered.iter().any(|m| m == "text/uri-list")
                && let Some(uri_bytes) = read("text/uri-list")
                && let Some(mut imgs) =
                    load_image_files(next_id, &crate::wayland_dnd::parse_uri_list(&uri_bytes))
            {
                return imgs.drain(..1).next();
            }
        }
        if let Some(offered) = wl_paste_list_types() {
            let mut read = wl_paste_read_mime;
            if let Some(img) = read_image_from_mimes(next_id, &offered, &mut read) {
                return Some(img);
            }
            if offered.iter().any(|m| m == "text/uri-list")
                && let Some(uri_bytes) = read("text/uri-list")
                && let Some(mut imgs) =
                    load_image_files(next_id, &crate::wayland_dnd::parse_uri_list(&uri_bytes))
            {
                return imgs.drain(..1).next();
            }
            return None;
        }
    }

    if let Ok(mut cb) = arboard::Clipboard::new() {
        if let Some(img) = read_arboard_image(next_id, &mut cb) {
            return Some(img);
        }
        if let Ok(paths) = cb.get().file_list()
            && let Some(mut imgs) = load_image_files(next_id, &paths)
        {
            return imgs.drain(..1).next();
        }
    }

    None
}

/// Reads plain text from the system clipboard (Wayland/X11/macOS/Windows).
#[cfg(not(any(target_os = "android", target_os = "ios", target_arch = "wasm32")))]
pub fn read_clipboard_text() -> Option<String> {
    #[cfg(target_os = "linux")]
    if is_wayland() {
        let mut saw_wayland_mimes = false;
        if let Some(offered) = crate::wayland_dnd::read_selection_mimes() {
            saw_wayland_mimes = true;
            if let Some(text) = read_plain_text_from_mimes(
                &offered,
                &mut crate::wayland_dnd::read_selection_mime,
            )
            .filter(|s| !s.is_empty())
            {
                return Some(text);
            }
        }
        if let Some(offered) = wl_paste_list_types() {
            return read_plain_text_from_mimes(&offered, &mut wl_paste_read_mime)
                .filter(|s| !s.is_empty());
        }
        if saw_wayland_mimes {
            return None;
        }
    }

    if let Ok(mut cb) = arboard::Clipboard::new()
        && let Ok(text) = cb.get_text()
    {
        let text = normalize_newlines(text);
        if !text.is_empty() {
            return Some(text);
        }
    }
    None
}

/// Writes plain text to the system clipboard (and egui's clipboard).
#[cfg(not(any(target_os = "android", target_os = "ios", target_arch = "wasm32")))]
pub fn write_clipboard_text(ctx: &egui::Context, text: &str) {
    record_local_copy(text);
    ctx.copy_text(text.to_owned());
    if !cfg!(test)
        && let Ok(mut cb) = arboard::Clipboard::new()
    {
        let _ = cb.set_text(text.to_owned());
    }
}

/// Writes plain text only to the OS clipboard without notifying local clipboard-sync hooks.
#[cfg(not(any(target_os = "android", target_os = "ios", target_arch = "wasm32")))]
pub fn write_system_clipboard_only(text: &str) {
    if !cfg!(test)
        && let Ok(mut cb) = arboard::Clipboard::new()
    {
        let _ = cb.set_text(text.to_owned());
    }
}

/// Copies raw unpremultiplied RGBA8 pixels to the system clipboard.
#[cfg(not(any(target_os = "android", target_os = "ios", target_arch = "wasm32")))]
pub fn write_clipboard_rgba(width: usize, height: usize, rgba: Vec<u8>) -> bool {
    if width == 0 || height == 0 || rgba.len() != width * height * 4 {
        return false;
    }
    let img_data = arboard::ImageData {
        width,
        height,
        bytes: std::borrow::Cow::Owned(rgba),
    };
    if let Ok(mut cb) = arboard::Clipboard::new()
        && cb.set_image(img_data).is_ok()
    {
        return true;
    }
    false
}

#[cfg(any(target_os = "android", target_os = "ios"))]
pub fn read_clipboard_for_chat(next_id: u64) -> Option<ClipboardPaste> {
    read_clipboard_text().map(ClipboardPaste::Text).or_else(|| {
        read_clipboard_image(next_id).map(|image| ClipboardPaste::Images(vec![image]))
    })
}

#[cfg(any(target_os = "android", target_os = "ios"))]
pub fn read_clipboard_text() -> Option<String> {
    let bytes = mobile_clipboard::pasteboard(false)?;
    String::from_utf8(bytes).ok().map(normalize_newlines).filter(|text| !text.is_empty())
}

#[cfg(any(target_os = "android", target_os = "ios"))]
pub fn read_clipboard_image(next_id: u64) -> Option<PastedImage> {
    pasted_image_from_encoded_bytes(next_id, mobile_clipboard::pasteboard(true)?, true)
}

#[cfg(any(target_os = "android", target_os = "ios"))]
pub fn read_clipboard_for_terminal(next_id: u64) -> Option<ClipboardTerminalPaste> {
    read_clipboard_text()
        .map(ClipboardTerminalPaste::Text)
        .or_else(|| read_clipboard_image(next_id).map(ClipboardTerminalPaste::Image))
}

#[cfg(any(target_os = "android", target_os = "ios"))]
pub fn write_clipboard_text(ctx: &egui::Context, text: &str) {
    record_local_copy(text);
    ctx.copy_text(text.to_owned());
    mobile_clipboard::copy_to_pasteboard(text.as_bytes(), false);
}

#[cfg(any(target_os = "android", target_os = "ios"))]
pub fn write_system_clipboard_only(text: &str) {
    mobile_clipboard::copy_to_pasteboard(text.as_bytes(), false);
}

#[cfg(any(target_os = "android", target_os = "ios"))]
pub fn write_clipboard_rgba(width: usize, height: usize, rgba: Vec<u8>) -> bool {
    let (Ok(width), Ok(height)) = (u32::try_from(width), u32::try_from(height)) else {
        return false;
    };
    pasted_image_from_rgba(0, width, height, rgba)
        .is_some_and(|image| mobile_clipboard::copy_to_pasteboard(&image.png_bytes, true))
}

#[cfg(target_arch = "wasm32")]
pub fn read_clipboard_for_chat(_next_id: u64) -> Option<ClipboardPaste> {
    None
}

#[cfg(target_arch = "wasm32")]
pub fn read_clipboard_for_terminal(_next_id: u64) -> Option<ClipboardTerminalPaste> {
    None
}

#[cfg(target_arch = "wasm32")]
pub fn read_clipboard_image(_next_id: u64) -> Option<PastedImage> {
    None
}

#[cfg(target_arch = "wasm32")]
pub fn read_clipboard_text() -> Option<String> {
    None
}

#[cfg(target_arch = "wasm32")]
pub fn write_clipboard_text(ctx: &egui::Context, text: &str) {
    record_local_copy(text);
    ctx.copy_text(text.to_owned());
}

#[cfg(target_arch = "wasm32")]
pub fn write_system_clipboard_only(_text: &str) {}

#[cfg(target_arch = "wasm32")]
pub fn write_clipboard_rgba(_width: usize, _height: usize, _rgba: Vec<u8>) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn sample_png() -> Vec<u8> {
        let rgba = image::RgbaImage::from_pixel(3, 2, image::Rgba([20, 120, 220, 255]));
        let mut buf = Vec::new();
        image::DynamicImage::ImageRgba8(rgba)
            .write_to(&mut Cursor::new(&mut buf), image::ImageFormat::Png)
            .unwrap();
        buf
    }

    fn sample_jpeg() -> Vec<u8> {
        let rgb = image::RgbImage::from_pixel(4, 3, image::Rgb([200, 40, 80]));
        let mut buf = Vec::new();
        image::DynamicImage::ImageRgb8(rgb)
            .write_to(&mut Cursor::new(&mut buf), image::ImageFormat::Jpeg)
            .unwrap();
        buf
    }

    fn mimes(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn browser_copy_image_with_html_pastes_image_not_html() {
        let png = sample_png();
        let data = HashMap::from([
            ("image/png", png.clone()),
            ("text/html", b"<img src=\"https://example.com/a.png\">".to_vec()),
        ]);
        let offered = mimes(&["text/html", "image/png"]);
        let pasted = read_chat_from_mimes(7, &offered, |m| data.get(m).cloned()).unwrap();
        let ClipboardPaste::Images(imgs) = pasted else {
            panic!("expected image paste, got text");
        };
        assert_eq!(imgs.len(), 1);
        assert_eq!(imgs[0].id, 7);
        assert_eq!((imgs[0].width, imgs[0].height), (3, 2));
        assert_eq!(imgs[0].png_bytes.as_ref(), png.as_slice());
    }

    #[test]
    fn spectacle_screenshot_with_uri_list_pastes_image() {
        let png = sample_png();
        let data = HashMap::from([
            ("image/png", png),
            ("text/uri-list", b"file:///tmp/Spectacle.png\r\n".to_vec()),
        ]);
        let offered = mimes(&["text/uri-list", "image/png"]);
        let pasted = read_chat_from_mimes(1, &offered, |m| data.get(m).cloned()).unwrap();
        assert!(matches!(pasted, ClipboardPaste::Images(imgs) if imgs.len() == 1));
    }

    #[test]
    fn non_png_jpeg_only_image_transcodes_to_png() {
        let jpg = sample_jpeg();
        let data = HashMap::from([("image/jpeg", jpg)]);
        let offered = mimes(&["image/jpeg"]);
        let pasted = read_chat_from_mimes(2, &offered, |m| data.get(m).cloned()).unwrap();
        let ClipboardPaste::Images(imgs) = pasted else {
            panic!("expected image paste");
        };
        assert_eq!((imgs[0].width, imgs[0].height), (4, 3));
        assert!(imgs[0].png_bytes.starts_with(PNG_SIGNATURE));
    }

    #[test]
    fn empty_plain_text_alongside_image_falls_back_to_image() {
        let data = HashMap::from([
            ("text/plain;charset=utf-8", Vec::new()),
            ("image/png", sample_png()),
        ]);
        let offered = mimes(&["text/plain;charset=utf-8", "image/png"]);
        let pasted = read_chat_from_mimes(3, &offered, |m| data.get(m).cloned()).unwrap();
        assert!(matches!(pasted, ClipboardPaste::Images(imgs) if imgs.len() == 1));
    }

    #[test]
    fn rich_text_without_image_pastes_plain_text() {
        let data = HashMap::from([
            ("text/plain;charset=utf-8", b"hello\r\nworld".to_vec()),
            ("text/html", b"<b>hello</b><br>world".to_vec()),
        ]);
        let offered = mimes(&["text/html", "text/plain;charset=utf-8"]);
        let pasted = read_chat_from_mimes(1, &offered, |m| data.get(m).cloned()).unwrap();
        let ClipboardPaste::Text(text) = pasted else {
            panic!("expected text paste");
        };
        assert_eq!(text, "hello\nworld");
    }

    #[test]
    fn copied_image_file_uri_list_with_matching_plain_text_pastes_image() {
        let dir = std::env::temp_dir().join(format!("hexu-ui-clip-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let file = dir.join("shot.png");
        std::fs::write(&file, sample_png()).unwrap();
        let uri = format!("file://{}\r\n", file.display());
        let data = HashMap::from([
            ("text/uri-list", uri.into_bytes()),
            ("text/plain;charset=utf-8", file.to_string_lossy().as_bytes().to_vec()),
        ]);
        let offered = mimes(&["text/uri-list", "text/plain;charset=utf-8"]);
        let pasted = read_chat_from_mimes(5, &offered, |m| data.get(m).cloned()).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        let ClipboardPaste::Images(imgs) = pasted else {
            panic!("expected image paste from copied file");
        };
        assert_eq!((imgs[0].width, imgs[0].height), (3, 2));
    }

    #[test]
    fn color_image_converts_unmultiplied_png_accurately() {
        let color_img = egui::ColorImage::new(
            [2, 1],
            vec![
                egui::Color32::from_rgba_unmultiplied(255, 0, 0, 255),
                egui::Color32::from_rgba_unmultiplied(0, 255, 0, 128),
            ],
        );
        let pasted = pasted_image_from_color_image(9, &color_img).unwrap();
        assert_eq!(pasted.id, 9);
        assert_eq!((pasted.width, pasted.height), (2, 1));
        assert!(pasted.png_bytes.starts_with(PNG_SIGNATURE));
        let decoded = image::load_from_memory(&pasted.png_bytes).unwrap().into_rgba8();
        assert_eq!(decoded.get_pixel(0, 0).0, [255, 0, 0, 255]);
        assert_eq!(decoded.get_pixel(1, 0).0[3], 128);
    }

    #[test]
    fn shell_escape_handles_safe_paths_spaces_quotes_and_metacharacters() {
        assert_eq!(shell_escape_path("/home/user/.paseo/uploads/upload_1/a.png"), "/home/user/.paseo/uploads/upload_1/a.png");
        assert_eq!(shell_escape_path("/tmp/my report (1).pdf"), "'/tmp/my report (1).pdf'");
        assert_eq!(shell_escape_path("/tmp/it's $HOME.txt"), "'/tmp/it'\\''s $HOME.txt'");
        assert_eq!(shell_escape_path(""), "''");
        assert_eq!(
            shell_escape_paths(&["/tmp/a.txt", "/tmp/b c.txt"]),
            "/tmp/a.txt '/tmp/b c.txt'"
        );
    }

    #[test]
    fn terminal_clipboard_distinguishes_plain_text_files_and_images() {
        let dir = std::env::temp_dir().join(format!("hexu-ui-term-clip-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let note = dir.join("spec.txt");
        std::fs::write(&note, "hello").unwrap();

        let uri = format!("file://{}\r\n", note.display());
        let file_data = HashMap::from([
            ("text/uri-list", uri.into_bytes()),
            ("text/plain;charset=utf-8", note.to_string_lossy().as_bytes().to_vec()),
        ]);
        let offered_files = mimes(&["text/uri-list", "text/plain;charset=utf-8"]);
        match read_terminal_from_mimes(1, &offered_files, |m| file_data.get(m).cloned()).unwrap() {
            ClipboardTerminalPaste::Files(paths) => assert_eq!(paths, vec![note.clone()]),
            other => panic!("expected Files, got {other:?}"),
        }

        let png = sample_png();
        let img_data = HashMap::from([("image/png", png)]);
        let offered_img = mimes(&["image/png"]);
        assert!(matches!(
            read_terminal_from_mimes(2, &offered_img, |m| img_data.get(m).cloned()),
            Some(ClipboardTerminalPaste::Image(_))
        ));

        let text_data = HashMap::from([("text/plain;charset=utf-8", b"echo hi".to_vec())]);
        let offered_text = mimes(&["text/plain;charset=utf-8"]);
        match read_terminal_from_mimes(3, &offered_text, |m| text_data.get(m).cloned()).unwrap() {
            ClipboardTerminalPaste::Text(s) => assert_eq!(s, "echo hi"),
            other => panic!("expected Text, got {other:?}"),
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
