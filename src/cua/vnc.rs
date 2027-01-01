//! Native RFB 3.8 (VNC) client decoder and dirty-rect mailbox for 60 FPS CUA streaming.
//!
//! Decodes `CopyRect`, `ZRLE` (via `flate2` / `zlib-rs`), `Raw`, `Cursor` (`-239`),
//! `DesktopSize` (`-223`), `ContinuousUpdates` (`-313`), and `Fence` (`-312`) directly into a
//! persistent RGBA framebuffer on a dedicated background thread, then hands only the changed
//! sub-rectangles to the UI thread for `TextureHandle::set_partial` GPU uploads.

use super::InputEvent;
use flate2::{Decompress, FlushDecompress, Status};
use image::ImageDecoder as _;
use std::io::Cursor;
use std::sync::{Arc, Mutex, PoisonError};

/// Paseo binary plugin frame opcodes (`paseo/packages/protocol/src/binary-frames/plugin.ts`).
pub const PLUGIN_OPCODE_EVENT: u8 = 0x20;
pub const PLUGIN_OPCODE_INPUT: u8 = 0x22;

/// Maximum decompressed bytes per ZRLE rectangle (guards against corrupt streams).
const MAX_ZRLE_DECOMPRESSED: usize = 32 * 1024 * 1024;
/// Maximum framebuffer dimension accepted from a server.
const MAX_DIMENSION: usize = 8192;
/// Maximum queued partial patches in the mailbox before coalescing to a full-frame refresh.
const MAX_MAILBOX_PATCHES: usize = 16;

/// Encodes a hexu binary plugin RPC input frame (`0x22`).
/// Wire format: `[0x22][req_id_len: u8][req_id][header_len_be: u16][header_json][payload]`.
pub fn encode_plugin_input_frame(
    request_id: &str,
    plugin_id: &str,
    method: &str,
    payload: &[u8],
) -> Option<Vec<u8>> {
    let req_bytes = request_id.as_bytes();
    if req_bytes.is_empty() || req_bytes.len() > 0xff {
        return None;
    }
    let header = serde_json::json!({ "pluginId": plugin_id, "method": method }).to_string();
    let header_bytes = header.as_bytes();
    if header_bytes.len() > 0xffff {
        return None;
    }
    let mut out = Vec::with_capacity(2 + req_bytes.len() + 2 + header_bytes.len() + payload.len());
    out.push(PLUGIN_OPCODE_INPUT);
    out.push(req_bytes.len() as u8);
    out.extend_from_slice(req_bytes);
    out.extend_from_slice(&(header_bytes.len() as u16).to_be_bytes());
    out.extend_from_slice(header_bytes);
    out.extend_from_slice(payload);
    Some(out)
}

/// Decodes a hexu binary plugin subscription event frame (`0x20`).
/// Wire format: `[0x20][sub_id_len: u8][sub_id][payload]`.
pub fn decode_plugin_event_frame(frame: &[u8]) -> Option<(&str, &[u8])> {
    if frame.len() < 2 || frame[0] != PLUGIN_OPCODE_EVENT {
        return None;
    }
    let id_len = frame[1] as usize;
    if id_len == 0 || 2 + id_len > frame.len() {
        return None;
    }
    let sub_id = std::str::from_utf8(&frame[2..2 + id_len]).ok()?;
    Some((sub_id, &frame[2 + id_len..]))
}

/// Encodes a `desktop_wire` payload: `[stream_id_len: u8][stream_id][rfb_bytes...]`.
pub fn encode_wire_packet(stream_id: &str, rfb_bytes: &[u8]) -> Option<Vec<u8>> {
    let id = stream_id.as_bytes();
    if id.is_empty() || id.len() > 64 {
        return None;
    }
    let mut out = Vec::with_capacity(1 + id.len() + rfb_bytes.len());
    out.push(id.len() as u8);
    out.extend_from_slice(id);
    out.extend_from_slice(rfb_bytes);
    Some(out)
}

/// Encodes CUA [`InputEvent`]s into raw RFB `PointerEvent` (6B) and `KeyEvent` (8B) wire bytes.
pub fn encode_rfb_input_events(events: &[InputEvent], out: &mut Vec<u8>) {
    out.reserve(events.len() * 8);
    for event in events {
        match *event {
            InputEvent::Pointer { x, y, buttons, .. } => {
                out.push(5);
                out.push(buttons);
                out.extend_from_slice(&x.to_be_bytes());
                out.extend_from_slice(&y.to_be_bytes());
            }
            InputEvent::Key { keysym, down } => {
                out.push(4);
                out.push(u8::from(down));
                out.push(0);
                out.push(0);
                out.extend_from_slice(&keysym.to_be_bytes());
            }
        }
    }
}

/// A dirty sub-rectangle in framebuffer pixel coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DirtyRect {
    pub x: usize,
    pub y: usize,
    pub w: usize,
    pub h: usize,
}

impl DirtyRect {
    fn area(self) -> usize {
        self.w.saturating_mul(self.h)
    }

    fn union(self, other: Self) -> Self {
        let x0 = self.x.min(other.x);
        let y0 = self.y.min(other.y);
        let x1 = (self.x + self.w).max(other.x + other.w);
        let y1 = (self.y + self.h).max(other.y + other.h);
        Self { x: x0, y: y0, w: x1 - x0, h: y1 - y0 }
    }
}

/// A partial RGBA pixel patch ready for `egui::TextureHandle::set_partial`.
#[derive(Clone, Debug)]
pub struct FramePatch {
    pub pos: [usize; 2],
    pub image: egui::ColorImage,
}

/// Remote cursor sprite decoded from RFB `Cursor` (`-239`) pseudo-encoding.
#[derive(Clone, Debug)]
pub struct RemoteCursor {
    pub hotspot: [u16; 2],
    /// `None` when the remote desktop explicitly hides the cursor (`0x0`).
    pub image: Option<egui::ColorImage>,
}

/// Result drained by the UI thread from [`VncMailbox`].
#[derive(Default)]
pub struct DrainedVncFrame {
    /// Non-`None` when the framebuffer was initialized or resized; upload with `load_texture`/`set`.
    pub full_frame: Option<egui::ColorImage>,
    /// Dirty sub-rectangle patches to upload in-place with `texture.set_partial`.
    pub patches: Vec<FramePatch>,
    /// Updated remote cursor shape, if changed since the last drain.
    pub cursor: Option<RemoteCursor>,
    /// Fatal stream/protocol error, if any.
    pub error: Option<String>,
}

#[derive(Default)]
struct MailboxInner {
    resolution: Option<[usize; 2]>,
    full_frame: Option<egui::ColorImage>,
    patches: Vec<FramePatch>,
    cursor: Option<RemoteCursor>,
    error: Option<String>,
}

/// Coalescing lock-light mailbox between the background VNC decoder thread and the UI thread.
#[derive(Clone, Default)]
pub struct VncMailbox {
    inner: Arc<Mutex<MailboxInner>>,
}

impl VncMailbox {
    pub fn new() -> Self {
        Self::default()
    }

    /// Publishes a full frame (initial or resized), dropping any superseded partial patches.
    pub fn publish_full(&self, image: egui::ColorImage) {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.resolution = Some(image.resolution());
        inner.full_frame = Some(image);
        inner.patches.clear();
        inner.error = None;
    }

    /// Publishes dirty-rect patches for an existing resolution, coalescing if backlog builds.
    pub fn publish_patches(&self, resolution: [usize; 2], mut new_patches: Vec<FramePatch>, fallback_full: impl FnOnce() -> egui::ColorImage) {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.error = None;
        if inner.full_frame.is_some() || inner.resolution != Some(resolution) {
            inner.resolution = Some(resolution);
            inner.full_frame = Some(fallback_full());
            inner.patches.clear();
            return;
        }
        let total_patches = inner.patches.len() + new_patches.len();
        let total_area: usize = inner
            .patches
            .iter()
            .chain(new_patches.iter())
            .map(|p| {
                let s = p.image.resolution();
                s[0].saturating_mul(s[1])
            })
            .sum();
        let screen_area = resolution[0].saturating_mul(resolution[1]).max(1);
        if total_patches > MAX_MAILBOX_PATCHES || total_area * 4 > screen_area * 3 {
            inner.patches.clear();
            inner.patches.push(FramePatch { pos: [0, 0], image: fallback_full() });
        } else {
            inner.patches.append(&mut new_patches);
        }
    }

    pub fn publish_cursor(&self, cursor: RemoteCursor) {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.cursor = Some(cursor);
    }

    pub fn publish_error(&self, error: String) {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.error = Some(error);
    }

    /// Drains all pending updates in one O(1) mutex swap on the UI thread.
    pub fn drain(&self) -> DrainedVncFrame {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        DrainedVncFrame {
            full_frame: inner.full_frame.take(),
            patches: std::mem::take(&mut inner.patches),
            cursor: inner.cursor.take(),
            error: inner.error.take(),
        }
    }
}

/// Output of one [`RfbDecoder::feed`] step.
#[derive(Default)]
pub struct RfbStep {
    /// RFB bytes to send back to the server immediately.
    pub outbound: Vec<u8>,
    /// True if a `FramebufferUpdate` completed in this feed call.
    pub frame_completed: bool,
    /// True if the framebuffer was newly initialized or resized.
    pub resized: bool,
    /// Dirty rectangles modified since the last step.
    pub dirty_rects: Vec<DirtyRect>,
    /// New remote cursor sprite if received.
    pub cursor: Option<RemoteCursor>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RfbMode {
    /// Full 60 FPS continuous updates + client-side cursor (`-239`) for zero-lag control.
    Control,
    /// Gentle incremental updates with server-drawn cursor for preview tiles.
    Preview,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HandshakePhase {
    ServerVersion,
    SecurityCount,
    SecurityTypes(usize),
    SecurityFailLen,
    SecurityFailMsg(usize),
    SecurityResult,
    Security33Type,
    ServerInitHeader,
    ServerInitName(usize),
    Running,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RunningPhase {
    MsgType,
    FbuHeader,
    RectHeader { remaining: u16 },
    RectRaw { x: usize, y: usize, w: usize, h: usize, remaining: u16 },
    RectCopy { x: usize, y: usize, w: usize, h: usize, remaining: u16 },
    RectZrleLen { x: usize, y: usize, w: usize, h: usize, remaining: u16 },
    RectZrleData { x: usize, y: usize, w: usize, h: usize, len: usize, remaining: u16 },
    RectTightCtrl { x: usize, y: usize, w: usize, h: usize, remaining: u16 },
    RectTightFill { x: usize, y: usize, w: usize, h: usize, remaining: u16 },
    RectTightCompactLen {
        x: usize,
        y: usize,
        w: usize,
        h: usize,
        remaining: u16,
        kind: TightPayloadKind,
        acc: usize,
        shift: u8,
    },
    RectTightPayload {
        x: usize,
        y: usize,
        w: usize,
        h: usize,
        remaining: u16,
        kind: TightPayloadKind,
        len: usize,
    },
    RectTightFilterId {
        x: usize,
        y: usize,
        w: usize,
        h: usize,
        remaining: u16,
        stream_id: u8,
    },
    RectTightPaletteCount {
        x: usize,
        y: usize,
        w: usize,
        h: usize,
        remaining: u16,
        stream_id: u8,
    },
    RectTightPaletteColors {
        x: usize,
        y: usize,
        w: usize,
        h: usize,
        remaining: u16,
        stream_id: u8,
        colors: u16,
    },
    RectCursor { hx: u16, hy: u16, w: usize, h: usize, remaining: u16 },
    ColourMapHeader,
    ColourMapData(usize),
    CutTextHeader,
    CutTextData(usize),
    FenceHeader,
    FenceData { flags: u32, len: usize },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TightFilter {
    Copy,
    Palette { colors: u16 },
    Gradient,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TightPayloadKind {
    Jpeg,
    BasicRaw { filter: TightFilter },
    BasicZlib { stream_id: u8, filter: TightFilter },
}

/// Incremental RFB 3.8/3.3 client state machine.
pub struct RfbDecoder {
    mode: RfbMode,
    handshake: HandshakePhase,
    running: RunningPhase,
    is_rfb33: bool,
    continuous_supported: bool,
    continuous_enabled: bool,
    width: usize,
    height: usize,
    framebuffer: Vec<u8>,
    buf: Vec<u8>,
    pos: usize,
    zlib: Decompress,
    tight_zlib: [Decompress; 4],
    tight_palette: [[u8; 4]; 256],
    zrle_scratch: Vec<u8>,
    jpeg_scratch: Vec<u8>,
}

impl RfbDecoder {
    pub fn new(mode: RfbMode) -> Self {
        Self {
            mode,
            handshake: HandshakePhase::ServerVersion,
            running: RunningPhase::MsgType,
            is_rfb33: false,
            continuous_supported: false,
            continuous_enabled: false,
            width: 0,
            height: 0,
            framebuffer: Vec::new(),
            buf: Vec::with_capacity(64 * 1024),
            pos: 0,
            zlib: Decompress::new(true),
            tight_zlib: [
                Decompress::new(true),
                Decompress::new(true),
                Decompress::new(true),
                Decompress::new(true),
            ],
            tight_palette: [[0, 0, 0, 255]; 256],
            zrle_scratch: Vec::with_capacity(64 * 1024),
            jpeg_scratch: Vec::with_capacity(64 * 1024),
        }
    }

    pub const fn resolution(&self) -> [usize; 2] {
        [self.width, self.height]
    }

    pub const fn is_continuous_enabled(&self) -> bool {
        self.continuous_enabled
    }

    pub fn framebuffer_rgba(&self) -> &[u8] {
        &self.framebuffer
    }

    /// Snapshots the entire framebuffer as an `egui::ColorImage`.
    pub fn snapshot_full(&self) -> egui::ColorImage {
        egui::ColorImage::from_rgba_premultiplied([self.width, self.height], &self.framebuffer)
    }

    /// Snapshots a single dirty rectangle from the persistent framebuffer.
    pub fn snapshot_rect(&self, rect: DirtyRect) -> FramePatch {
        let mut pixels = Vec::with_capacity(rect.w * rect.h * 4);
        let stride = self.width * 4;
        for row in rect.y..rect.y + rect.h {
            let start = row * stride + rect.x * 4;
            pixels.extend_from_slice(&self.framebuffer[start..start + rect.w * 4]);
        }
        FramePatch {
            pos: [rect.x, rect.y],
            image: egui::ColorImage::from_rgba_premultiplied([rect.w, rect.h], &pixels),
        }
    }

    /// Builds an incremental `FramebufferUpdateRequest` for the full screen (used in Preview mode
    /// or servers without ContinuousUpdates).
    pub fn encode_incremental_request(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(10);
        push_fbur(&mut out, true, self.width as u16, self.height as u16);
        out
    }

    /// Feeds raw server-to-client RFB bytes into the state machine.
    pub fn feed(&mut self, bytes: &[u8]) -> Result<RfbStep, String> {
        if !bytes.is_empty() {
            if self.pos == self.buf.len() {
                self.buf.clear();
                self.pos = 0;
            } else if self.pos > 65_536 && self.pos * 2 >= self.buf.len() {
                self.buf.drain(..self.pos);
                self.pos = 0;
            }
            self.buf.extend_from_slice(bytes);
        }

        let mut step = RfbStep::default();
        loop {
            let progress = if self.handshake != HandshakePhase::Running {
                self.step_handshake(&mut step)?
            } else {
                self.step_running(&mut step)?
            };
            if !progress {
                break;
            }
        }

        if self.pos == self.buf.len() {
            self.buf.clear();
            self.pos = 0;
        }
        Ok(step)
    }

    fn avail(&self) -> usize {
        self.buf.len() - self.pos
    }

    fn take(&mut self, n: usize) -> Option<&[u8]> {
        if self.avail() < n {
            return None;
        }
        let start = self.pos;
        self.pos += n;
        Some(&self.buf[start..start + n])
    }

    fn step_handshake(&mut self, step: &mut RfbStep) -> Result<bool, String> {
        match self.handshake {
            HandshakePhase::ServerVersion => {
                let Some(ver) = self.take(12) else { return Ok(false) };
                if !ver.starts_with(b"RFB ") || ver[11] != b'\n' {
                    return Err("Invalid RFB server banner.".into());
                }
                let minor = std::str::from_utf8(&ver[8..11])
                    .ok()
                    .and_then(|s| s.parse::<u32>().ok())
                    .unwrap_or(8);
                if minor < 7 {
                    self.is_rfb33 = true;
                    step.outbound.extend_from_slice(b"RFB 003.003\n");
                    self.handshake = HandshakePhase::Security33Type;
                } else {
                    self.is_rfb33 = false;
                    step.outbound.extend_from_slice(b"RFB 003.008\n");
                    self.handshake = HandshakePhase::SecurityCount;
                }
                Ok(true)
            }
            HandshakePhase::SecurityCount => {
                let Some(b) = self.take(1) else { return Ok(false) };
                let count = b[0] as usize;
                if count == 0 {
                    self.handshake = HandshakePhase::SecurityFailLen;
                } else {
                    self.handshake = HandshakePhase::SecurityTypes(count);
                }
                Ok(true)
            }
            HandshakePhase::SecurityTypes(count) => {
                let Some(types) = self.take(count) else { return Ok(false) };
                if !types.contains(&1) {
                    return Err("VNC server requires unsupported authentication.".into());
                }
                step.outbound.push(1); // SecurityType::None
                self.handshake = HandshakePhase::SecurityResult;
                Ok(true)
            }
            HandshakePhase::SecurityFailLen => {
                let Some(b) = self.take(4) else { return Ok(false) };
                let len = u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize;
                self.handshake = HandshakePhase::SecurityFailMsg(len.min(1024));
                Ok(true)
            }
            HandshakePhase::SecurityFailMsg(len) => {
                let Some(b) = self.take(len) else { return Ok(false) };
                let msg = String::from_utf8_lossy(b).trim().to_owned();
                Err(if msg.is_empty() { "VNC handshake rejected.".into() } else { msg })
            }
            HandshakePhase::SecurityResult => {
                let Some(b) = self.take(4) else { return Ok(false) };
                let result = u32::from_be_bytes([b[0], b[1], b[2], b[3]]);
                if result != 0 {
                    self.handshake = HandshakePhase::SecurityFailLen;
                    return Ok(true);
                }
                step.outbound.push(1); // ClientInit: shared = true
                self.handshake = HandshakePhase::ServerInitHeader;
                Ok(true)
            }
            HandshakePhase::Security33Type => {
                let Some(b) = self.take(4) else { return Ok(false) };
                let sec = u32::from_be_bytes([b[0], b[1], b[2], b[3]]);
                if sec == 0 {
                    self.handshake = HandshakePhase::SecurityFailLen;
                    return Ok(true);
                }
                if sec != 1 {
                    return Err("VNC 3.3 server requires unsupported authentication.".into());
                }
                step.outbound.push(1); // ClientInit: shared = true
                self.handshake = HandshakePhase::ServerInitHeader;
                Ok(true)
            }
            HandshakePhase::ServerInitHeader => {
                let Some(hdr) = self.take(24) else { return Ok(false) };
                let w = u16::from_be_bytes([hdr[0], hdr[1]]) as usize;
                let h = u16::from_be_bytes([hdr[2], hdr[3]]) as usize;
                let name_len = u32::from_be_bytes([hdr[20], hdr[21], hdr[22], hdr[23]]) as usize;
                if w == 0 || h == 0 || w > MAX_DIMENSION || h > MAX_DIMENSION {
                    return Err(format!("Invalid VNC desktop resolution: {w}x{h}"));
                }
                self.resize_fb(w, h);
                step.resized = true;
                self.handshake = HandshakePhase::ServerInitName(name_len);
                Ok(true)
            }
            HandshakePhase::ServerInitName(name_len) => {
                if self.take(name_len).is_none() {
                    return Ok(false);
                }
                self.handshake = HandshakePhase::Running;
                self.running = RunningPhase::MsgType;
                // Send SetPixelFormat + SetEncodings + initial non-incremental FBUR in one burst.
                push_pixel_format_rgba32(&mut step.outbound);
                push_encodings(&mut step.outbound, self.mode);
                push_fbur(&mut step.outbound, false, self.width as u16, self.height as u16);
                Ok(true)
            }
            HandshakePhase::Running => Ok(false),
        }
    }

    fn step_running(&mut self, step: &mut RfbStep) -> Result<bool, String> {
        match self.running {
            RunningPhase::MsgType => {
                let Some(b) = self.take(1) else { return Ok(false) };
                match b[0] {
                    0 => self.running = RunningPhase::FbuHeader,
                    1 => self.running = RunningPhase::ColourMapHeader,
                    2 => {} // Bell: 1 byte total
                    3 => self.running = RunningPhase::CutTextHeader,
                    150 => {
                        // EndOfContinuousUpdates: confirms server supports ContinuousUpdates (-313)
                        self.continuous_supported = true;
                        if self.mode == RfbMode::Control && !self.continuous_enabled {
                            self.continuous_enabled = true;
                            push_continuous_updates(
                                &mut step.outbound,
                                true,
                                self.width as u16,
                                self.height as u16,
                            );
                        }
                    }
                    248 => self.running = RunningPhase::FenceHeader,
                    other => return Err(format!("Unsupported RFB server message type {other}")),
                }
                Ok(true)
            }
            RunningPhase::FbuHeader => {
                let Some(hdr) = self.take(3) else { return Ok(false) };
                let count = u16::from_be_bytes([hdr[1], hdr[2]]);
                if count == 0 {
                    self.finish_fbu(step);
                } else {
                    self.running = RunningPhase::RectHeader { remaining: count };
                }
                Ok(true)
            }
            RunningPhase::RectHeader { remaining } => {
                let Some(hdr) = self.take(12) else { return Ok(false) };
                let x = u16::from_be_bytes([hdr[0], hdr[1]]);
                let y = u16::from_be_bytes([hdr[2], hdr[3]]);
                let w = u16::from_be_bytes([hdr[4], hdr[5]]) as usize;
                let h = u16::from_be_bytes([hdr[6], hdr[7]]) as usize;
                let enc = i32::from_be_bytes([hdr[8], hdr[9], hdr[10], hdr[11]]);
                match enc {
                    0 => {
                        self.check_rect(x as usize, y as usize, w, h)?;
                        self.running = RunningPhase::RectRaw {
                            x: x as usize,
                            y: y as usize,
                            w,
                            h,
                            remaining,
                        };
                    }
                    1 => {
                        self.check_rect(x as usize, y as usize, w, h)?;
                        self.running = RunningPhase::RectCopy {
                            x: x as usize,
                            y: y as usize,
                            w,
                            h,
                            remaining,
                        };
                    }
                    7 => {
                        self.check_rect(x as usize, y as usize, w, h)?;
                        self.running = RunningPhase::RectTightCtrl {
                            x: x as usize,
                            y: y as usize,
                            w,
                            h,
                            remaining,
                        };
                    }
                    16 => {
                        self.check_rect(x as usize, y as usize, w, h)?;
                        self.running = RunningPhase::RectZrleLen {
                            x: x as usize,
                            y: y as usize,
                            w,
                            h,
                            remaining,
                        };
                    }
                    -239 => {
                        if w > 512 || h > 512 {
                            return Err(format!("Cursor too large: {w}x{h}"));
                        }
                        self.running = RunningPhase::RectCursor { hx: x, hy: y, w, h, remaining };
                    }
                    -223 => {
                        // DesktopSize pseudo-encoding
                        if w == 0 || h == 0 || w > MAX_DIMENSION || h > MAX_DIMENSION {
                            return Err(format!("Invalid resized desktop dimensions: {w}x{h}"));
                        }
                        self.resize_fb(w, h);
                        step.resized = true;
                        step.dirty_rects.clear();
                        if self.continuous_enabled {
                            push_continuous_updates(&mut step.outbound, true, w as u16, h as u16);
                        }
                        self.advance_rect(remaining, step);
                    }
                    other => return Err(format!("Unsupported RFB encoding {other}")),
                }
                Ok(true)
            }
            RunningPhase::RectRaw { x, y, w, h, remaining } => {
                let bytes_needed = w * h * 4;
                if self.avail() < bytes_needed {
                    return Ok(false);
                }
                let start = self.pos;
                self.pos += bytes_needed;
                let src = &self.buf[start..start + bytes_needed];
                let stride = self.width * 4;
                for row in 0..h {
                    let s_off = row * w * 4;
                    let d_off = (y + row) * stride + x * 4;
                    let dst = &mut self.framebuffer[d_off..d_off + w * 4];
                    dst.copy_from_slice(&src[s_off..s_off + w * 4]);
                    // Force opaque alpha so premultiplied RGBA32 matches exact RGB.
                    for px in dst.chunks_exact_mut(4) {
                        px[3] = 255;
                    }
                }
                if w > 0 && h > 0 {
                    step.dirty_rects.push(DirtyRect { x, y, w, h });
                }
                self.advance_rect(remaining, step);
                Ok(true)
            }
            RunningPhase::RectCopy { x, y, w, h, remaining } => {
                let Some(b) = self.take(4) else { return Ok(false) };
                let sx = u16::from_be_bytes([b[0], b[1]]) as usize;
                let sy = u16::from_be_bytes([b[2], b[3]]) as usize;
                self.check_rect(sx, sy, w, h)?;
                if w > 0 && h > 0 && (sx != x || sy != y) {
                    let stride = self.width * 4;
                    let row_bytes = w * 4;
                    if y < sy {
                        for row in 0..h {
                            let s = (sy + row) * stride + sx * 4;
                            let d = (y + row) * stride + x * 4;
                            self.framebuffer.copy_within(s..s + row_bytes, d);
                        }
                    } else if y > sy {
                        for row in (0..h).rev() {
                            let s = (sy + row) * stride + sx * 4;
                            let d = (y + row) * stride + x * 4;
                            self.framebuffer.copy_within(s..s + row_bytes, d);
                        }
                    } else {
                        for row in 0..h {
                            let s = (sy + row) * stride + sx * 4;
                            let d = (y + row) * stride + x * 4;
                            self.framebuffer.copy_within(s..s + row_bytes, d);
                        }
                    }
                    step.dirty_rects.push(DirtyRect { x, y, w, h });
                }
                self.advance_rect(remaining, step);
                Ok(true)
            }
            RunningPhase::RectZrleLen { x, y, w, h, remaining } => {
                let Some(b) = self.take(4) else { return Ok(false) };
                let len = u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize;
                if len > MAX_ZRLE_DECOMPRESSED {
                    return Err(format!("ZRLE payload too large: {len}"));
                }
                self.running = RunningPhase::RectZrleData { x, y, w, h, len, remaining };
                Ok(true)
            }
            RunningPhase::RectZrleData { x, y, w, h, len, remaining } => {
                if self.avail() < len {
                    return Ok(false);
                }
                let start = self.pos;
                self.pos += len;
                let max_out = (w * h * 4 + 65_536).min(MAX_ZRLE_DECOMPRESSED);
                self.decompress_into_scratch(None, start, len, max_out)?;
                decode_zrle_tiles(
                    &self.zrle_scratch,
                    &mut self.framebuffer,
                    self.width,
                    x,
                    y,
                    w,
                    h,
                )?;
                if w > 0 && h > 0 {
                    step.dirty_rects.push(DirtyRect { x, y, w, h });
                }
                self.advance_rect(remaining, step);
                Ok(true)
            }
            RunningPhase::RectTightCtrl { x, y, w, h, remaining } => {
                let Some(b) = self.take(1) else { return Ok(false) };
                let ctrl = b[0];
                for s in 0..4usize {
                    if (ctrl & (1 << s)) != 0 {
                        self.tight_zlib[s].reset(true);
                    }
                }
                let mode = ctrl >> 4;
                if mode == 8 {
                    self.running = RunningPhase::RectTightFill { x, y, w, h, remaining };
                } else if mode == 9 {
                    self.running = RunningPhase::RectTightCompactLen {
                        x,
                        y,
                        w,
                        h,
                        remaining,
                        kind: TightPayloadKind::Jpeg,
                        acc: 0,
                        shift: 0,
                    };
                } else if mode <= 7 {
                    let stream_id = (ctrl >> 4) & 0x03;
                    if (ctrl & 0x40) != 0 {
                        self.running =
                            RunningPhase::RectTightFilterId { x, y, w, h, remaining, stream_id };
                    } else {
                        self.begin_tight_basic(x, y, w, h, remaining, stream_id, TightFilter::Copy);
                    }
                } else {
                    return Err(format!("Unsupported Tight sub-encoding {mode}"));
                }
                Ok(true)
            }
            RunningPhase::RectTightFill { x, y, w, h, remaining } => {
                let Some(b) = self.take(3) else { return Ok(false) };
                let px = [b[0], b[1], b[2], 255];
                let stride = self.width * 4;
                for row in 0..h {
                    let off = (y + row) * stride + x * 4;
                    for d in self.framebuffer[off..off + w * 4].chunks_exact_mut(4) {
                        d.copy_from_slice(&px);
                    }
                }
                if w > 0 && h > 0 {
                    step.dirty_rects.push(DirtyRect { x, y, w, h });
                }
                self.advance_rect(remaining, step);
                Ok(true)
            }
            RunningPhase::RectTightFilterId { x, y, w, h, remaining, stream_id } => {
                let Some(b) = self.take(1) else { return Ok(false) };
                match b[0] {
                    0 => self.begin_tight_basic(x, y, w, h, remaining, stream_id, TightFilter::Copy),
                    1 => {
                        self.running = RunningPhase::RectTightPaletteCount {
                            x,
                            y,
                            w,
                            h,
                            remaining,
                            stream_id,
                        };
                    }
                    2 => self.begin_tight_basic(
                        x,
                        y,
                        w,
                        h,
                        remaining,
                        stream_id,
                        TightFilter::Gradient,
                    ),
                    other => return Err(format!("Unsupported Tight filter {other}")),
                }
                Ok(true)
            }
            RunningPhase::RectTightPaletteCount { x, y, w, h, remaining, stream_id } => {
                let Some(b) = self.take(1) else { return Ok(false) };
                let colors = u16::from(b[0]) + 1;
                self.running = RunningPhase::RectTightPaletteColors {
                    x,
                    y,
                    w,
                    h,
                    remaining,
                    stream_id,
                    colors,
                };
                Ok(true)
            }
            RunningPhase::RectTightPaletteColors { x, y, w, h, remaining, stream_id, colors } => {
                let bytes_needed = usize::from(colors) * 3;
                if self.avail() < bytes_needed {
                    return Ok(false);
                }
                let start = self.pos;
                self.pos += bytes_needed;
                let data = &self.buf[start..start + bytes_needed];
                for idx in 0..usize::from(colors) {
                    let off = idx * 3;
                    self.tight_palette[idx] = [data[off], data[off + 1], data[off + 2], 255];
                }
                self.begin_tight_basic(
                    x,
                    y,
                    w,
                    h,
                    remaining,
                    stream_id,
                    TightFilter::Palette { colors },
                );
                Ok(true)
            }
            RunningPhase::RectTightCompactLen { x, y, w, h, remaining, kind, mut acc, shift } => {
                let Some(b) = self.take(1) else { return Ok(false) };
                let byte = b[0];
                if shift == 14 {
                    acc |= usize::from(byte) << 14;
                    if acc > MAX_ZRLE_DECOMPRESSED {
                        return Err(format!("Tight payload too large: {acc}"));
                    }
                    self.running =
                        RunningPhase::RectTightPayload { x, y, w, h, remaining, kind, len: acc };
                } else {
                    acc |= usize::from(byte & 0x7f) << shift;
                    if (byte & 0x80) != 0 {
                        self.running = RunningPhase::RectTightCompactLen {
                            x,
                            y,
                            w,
                            h,
                            remaining,
                            kind,
                            acc,
                            shift: shift + 7,
                        };
                    } else {
                        if acc > MAX_ZRLE_DECOMPRESSED {
                            return Err(format!("Tight payload too large: {acc}"));
                        }
                        self.running =
                            RunningPhase::RectTightPayload { x, y, w, h, remaining, kind, len: acc };
                    }
                }
                Ok(true)
            }
            RunningPhase::RectTightPayload { x, y, w, h, remaining, kind, len } => {
                if self.avail() < len {
                    return Ok(false);
                }
                let start = self.pos;
                self.pos += len;
                match kind {
                    TightPayloadKind::Jpeg => {
                        self.decode_tight_jpeg(start, len, x, y, w, h)?;
                    }
                    TightPayloadKind::BasicRaw { filter } => {
                        let raw = &self.buf[start..start + len];
                        apply_tight_basic(
                            raw,
                            filter,
                            &self.tight_palette,
                            &mut self.framebuffer,
                            self.width,
                            x,
                            y,
                            w,
                            h,
                        )?;
                    }
                    TightPayloadKind::BasicZlib { stream_id, filter } => {
                        let expected = tight_basic_raw_len(w, h, filter);
                        let max_out = (expected + 65_536).min(MAX_ZRLE_DECOMPRESSED);
                        self.decompress_into_scratch(Some(stream_id as usize), start, len, max_out)?;
                        apply_tight_basic(
                            &self.zrle_scratch,
                            filter,
                            &self.tight_palette,
                            &mut self.framebuffer,
                            self.width,
                            x,
                            y,
                            w,
                            h,
                        )?;
                    }
                }
                if w > 0 && h > 0 {
                    step.dirty_rects.push(DirtyRect { x, y, w, h });
                }
                self.advance_rect(remaining, step);
                Ok(true)
            }
            RunningPhase::RectCursor { hx, hy, w, h, remaining } => {
                let mask_stride = w.div_ceil(8);
                let pixel_bytes = w * h * 4;
                let mask_bytes = mask_stride * h;
                let total = pixel_bytes + mask_bytes;
                if self.avail() < total {
                    return Ok(false);
                }
                let start = self.pos;
                self.pos += total;
                let data = &self.buf[start..start + total];
                let cursor = if w == 0 || h == 0 {
                    RemoteCursor { hotspot: [hx, hy], image: None }
                } else {
                    let pixels = &data[..pixel_bytes];
                    let mask = &data[pixel_bytes..];
                    let mut rgba = vec![0u8; pixel_bytes];
                    for row in 0..h {
                        for col in 0..w {
                            let bit = (mask[row * mask_stride + col / 8] >> (7 - (col % 8))) & 1;
                            if bit != 0 {
                                let off = (row * w + col) * 4;
                                rgba[off] = pixels[off];
                                rgba[off + 1] = pixels[off + 1];
                                rgba[off + 2] = pixels[off + 2];
                                rgba[off + 3] = 255;
                            }
                        }
                    }
                    RemoteCursor {
                        hotspot: [hx, hy],
                        image: Some(egui::ColorImage::from_rgba_premultiplied([w, h], &rgba)),
                    }
                };
                step.cursor = Some(cursor);
                self.advance_rect(remaining, step);
                Ok(true)
            }
            RunningPhase::ColourMapHeader => {
                let Some(b) = self.take(5) else { return Ok(false) };
                let count = u16::from_be_bytes([b[3], b[4]]) as usize;
                self.running = RunningPhase::ColourMapData(count * 6);
                Ok(true)
            }
            RunningPhase::ColourMapData(len) => {
                if self.take(len).is_none() {
                    return Ok(false);
                }
                self.running = RunningPhase::MsgType;
                Ok(true)
            }
            RunningPhase::CutTextHeader => {
                let Some(b) = self.take(7) else { return Ok(false) };
                let len = u32::from_be_bytes([b[3], b[4], b[5], b[6]]) as usize;
                self.running = RunningPhase::CutTextData(len);
                Ok(true)
            }
            RunningPhase::CutTextData(len) => {
                if self.take(len).is_none() {
                    return Ok(false);
                }
                self.running = RunningPhase::MsgType;
                Ok(true)
            }
            RunningPhase::FenceHeader => {
                let Some(b) = self.take(8) else { return Ok(false) };
                let flags = u32::from_be_bytes([b[3], b[4], b[5], b[6]]);
                let len = b[7] as usize;
                if len > 64 {
                    return Err(format!("RFB Fence payload too long: {len}"));
                }
                self.running = RunningPhase::FenceData { flags, len };
                Ok(true)
            }
            RunningPhase::FenceData { flags, len } => {
                let Some(data) = self.take(len) else { return Ok(false) };
                // Bit 31 set = server requests a Fence reply for flow-control pacing.
                if (flags & 0x8000_0000) != 0 {
                    step.outbound.push(248);
                    step.outbound.extend_from_slice(&[0, 0, 0]);
                    step.outbound.extend_from_slice(&(flags & 0x7fff_ffff).to_be_bytes());
                    step.outbound.push(len as u8);
                    step.outbound.extend_from_slice(data);
                }
                self.running = RunningPhase::MsgType;
                Ok(true)
            }
        }
    }

    fn advance_rect(&mut self, remaining: u16, step: &mut RfbStep) {
        if remaining <= 1 {
            self.finish_fbu(step);
        } else {
            self.running = RunningPhase::RectHeader { remaining: remaining - 1 };
        }
    }

    fn finish_fbu(&mut self, step: &mut RfbStep) {
        self.running = RunningPhase::MsgType;
        step.frame_completed = true;
        // In Control mode, if server did not support ContinuousUpdates (-313), request the next
        // incremental update immediately to maintain 60 FPS without artificial pauses.
        if self.mode == RfbMode::Control && !self.continuous_enabled && !self.continuous_supported {
            push_fbur(&mut step.outbound, true, self.width as u16, self.height as u16);
        }
    }

    fn resize_fb(&mut self, w: usize, h: usize) {
        self.width = w;
        self.height = h;
        self.framebuffer.resize(w * h * 4, 0);
        // Set opaque alpha for initialized pixels.
        for px in self.framebuffer.chunks_exact_mut(4) {
            px[3] = 255;
        }
    }

    fn check_rect(&self, x: usize, y: usize, w: usize, h: usize) -> Result<(), String> {
        if x.saturating_add(w) > self.width || y.saturating_add(h) > self.height {
            return Err(format!(
                "RFB rect {x},{y} {w}x{h} outside {}x{} framebuffer",
                self.width, self.height
            ));
        }
        Ok(())
    }

    fn begin_tight_basic(
        &mut self,
        x: usize,
        y: usize,
        w: usize,
        h: usize,
        remaining: u16,
        stream_id: u8,
        filter: TightFilter,
    ) {
        let raw_len = tight_basic_raw_len(w, h, filter);
        if raw_len < 12 {
            self.running = RunningPhase::RectTightPayload {
                x,
                y,
                w,
                h,
                remaining,
                kind: TightPayloadKind::BasicRaw { filter },
                len: raw_len,
            };
        } else {
            self.running = RunningPhase::RectTightCompactLen {
                x,
                y,
                w,
                h,
                remaining,
                kind: TightPayloadKind::BasicZlib { stream_id, filter },
                acc: 0,
                shift: 0,
            };
        }
    }

    fn decode_tight_jpeg(
        &mut self,
        start: usize,
        len: usize,
        x: usize,
        y: usize,
        w: usize,
        h: usize,
    ) -> Result<(), String> {
        let jpeg = &self.buf[start..start + len];
        let decoder = image::codecs::jpeg::JpegDecoder::new(Cursor::new(jpeg))
            .map_err(|e| format!("Tight JPEG header error: {e}"))?;
        let (jw, jh) = decoder.dimensions();
        if jw as usize != w || jh as usize != h {
            return Err(format!("Tight JPEG dimensions {jw}x{jh} != rect {w}x{h}"));
        }
        let color = decoder.color_type();
        let needed = decoder.total_bytes() as usize;
        if needed > MAX_ZRLE_DECOMPRESSED {
            return Err("Tight JPEG decoded size exceeded limit".into());
        }
        self.jpeg_scratch.resize(needed, 0);
        decoder
            .read_image(&mut self.jpeg_scratch)
            .map_err(|e| format!("Tight JPEG decode error: {e}"))?;
        let stride = self.width * 4;
        match color {
            image::ColorType::Rgb8 => {
                for row in 0..h {
                    let src = &self.jpeg_scratch[row * w * 3..(row + 1) * w * 3];
                    let dst_off = (y + row) * stride + x * 4;
                    let dst = &mut self.framebuffer[dst_off..dst_off + w * 4];
                    for (d, s) in dst.chunks_exact_mut(4).zip(src.chunks_exact(3)) {
                        d[0] = s[0];
                        d[1] = s[1];
                        d[2] = s[2];
                        d[3] = 255;
                    }
                }
            }
            image::ColorType::Rgba8 => {
                for row in 0..h {
                    let src = &self.jpeg_scratch[row * w * 4..(row + 1) * w * 4];
                    let dst_off = (y + row) * stride + x * 4;
                    let dst = &mut self.framebuffer[dst_off..dst_off + w * 4];
                    dst.copy_from_slice(src);
                    for d in dst.chunks_exact_mut(4) {
                        d[3] = 255;
                    }
                }
            }
            image::ColorType::L8 => {
                for row in 0..h {
                    let src = &self.jpeg_scratch[row * w..(row + 1) * w];
                    let dst_off = (y + row) * stride + x * 4;
                    let dst = &mut self.framebuffer[dst_off..dst_off + w * 4];
                    for (d, &l) in dst.chunks_exact_mut(4).zip(src.iter()) {
                        d[0] = l;
                        d[1] = l;
                        d[2] = l;
                        d[3] = 255;
                    }
                }
            }
            other => return Err(format!("Unsupported Tight JPEG color type {other:?}")),
        }
        Ok(())
    }

    fn decompress_into_scratch(
        &mut self,
        tight_stream: Option<usize>,
        start: usize,
        len: usize,
        max_out: usize,
    ) -> Result<(), String> {
        self.zrle_scratch.clear();
        let compressed = &self.buf[start..start + len];
        let zlib = match tight_stream {
            Some(idx) => &mut self.tight_zlib[idx],
            None => &mut self.zlib,
        };
        let mut in_off = 0usize;
        let mut out_off = 0usize;
        let initial_cap = (len * 4).clamp(4096, max_out.max(4096));
        self.zrle_scratch.resize(initial_cap, 0);

        loop {
            let before_in = zlib.total_in();
            let before_out = zlib.total_out();
            let status = zlib
                .decompress(
                    &compressed[in_off..],
                    &mut self.zrle_scratch[out_off..],
                    FlushDecompress::Sync,
                )
                .map_err(|e| format!("RFB inflate error: {e}"))?;
            let consumed = (zlib.total_in() - before_in) as usize;
            let produced = (zlib.total_out() - before_out) as usize;
            in_off += consumed;
            out_off += produced;

            if out_off == self.zrle_scratch.len() {
                if self.zrle_scratch.len() >= max_out {
                    return Err("RFB decompressed tile exceeded limit".into());
                }
                let next_len = (self.zrle_scratch.len() * 2).min(max_out);
                self.zrle_scratch.resize(next_len, 0);
                continue;
            }
            if status == Status::StreamEnd || (in_off == compressed.len() && produced == 0) {
                break;
            }
            if consumed == 0 && produced == 0 {
                break;
            }
        }
        self.zrle_scratch.truncate(out_off);
        Ok(())
    }
}

/// Coalesces a list of dirty rects to bound GPU upload count while preserving small partial updates.
pub fn coalesce_dirty_rects(rects: &[DirtyRect], max_rects: usize) -> Vec<DirtyRect> {
    if rects.len() <= 1 {
        return rects.to_vec();
    }
    let mut merged: Vec<DirtyRect> = Vec::with_capacity(rects.len().min(max_rects));
    for &r in rects {
        if r.w == 0 || r.h == 0 {
            continue;
        }
        // Merge into an existing rect if the union adds <= 25% wasted area.
        if let Some(existing) = merged.iter_mut().find(|e| {
            let u = e.union(r);
            u.area() * 4 <= (e.area() + r.area()) * 5
        }) {
            *existing = existing.union(r);
        } else {
            merged.push(r);
        }
    }
    if merged.len() > max_rects {
        let mut bounds = merged[0];
        for &r in &merged[1..] {
            bounds = bounds.union(r);
        }
        return vec![bounds];
    }
    merged
}

/// Decodes RFC 6143 §7.7.6 ZRLE 64x64 tiles (3-byte CPIXEL `[R, G, B]`) into `fb` (RGBA32).
fn decode_zrle_tiles(
    data: &[u8],
    fb: &mut [u8],
    fb_width: usize,
    rx: usize,
    ry: usize,
    rw: usize,
    rh: usize,
) -> Result<(), String> {
    let mut cur = 0usize;
    let stride = fb_width * 4;

    let next_u8 = |cur: &mut usize| -> Result<u8, String> {
        let b = *data.get(*cur).ok_or_else(|| "Truncated ZRLE stream".to_owned())?;
        *cur += 1;
        Ok(b)
    };
    let next_cpixel = |cur: &mut usize| -> Result<[u8; 4], String> {
        if *cur + 3 > data.len() {
            return Err("Truncated ZRLE CPIXEL".into());
        }
        let px = [data[*cur], data[*cur + 1], data[*cur + 2], 255];
        *cur += 3;
        Ok(px)
    };

    for ty in (0..rh).step_by(64) {
        let th = (rh - ty).min(64);
        for tx in (0..rw).step_by(64) {
            let tw = (rw - tx).min(64);
            let sub = next_u8(&mut cur)?;
            let tile_x = rx + tx;
            let tile_y = ry + ty;

            match sub {
                0 => {
                    // Raw CPIXELs
                    let needed = tw * th * 3;
                    if cur + needed > data.len() {
                        return Err("Truncated ZRLE raw tile".into());
                    }
                    for row in 0..th {
                        let dst_row = (tile_y + row) * stride + tile_x * 4;
                        let dst = &mut fb[dst_row..dst_row + tw * 4];
                        let src = &data[cur..cur + tw * 3];
                        cur += tw * 3;
                        for (d, s) in dst.chunks_exact_mut(4).zip(src.chunks_exact(3)) {
                            d[0] = s[0];
                            d[1] = s[1];
                            d[2] = s[2];
                            d[3] = 255;
                        }
                    }
                }
                1 => {
                    // Solid tile
                    let px = next_cpixel(&mut cur)?;
                    for row in 0..th {
                        let dst_row = (tile_y + row) * stride + tile_x * 4;
                        for d in fb[dst_row..dst_row + tw * 4].chunks_exact_mut(4) {
                            d.copy_from_slice(&px);
                        }
                    }
                }
                2..=16 => {
                    // Packed palette
                    let pal_len = sub as usize;
                    let mut palette = [[0u8; 4]; 16];
                    for slot in &mut palette[..pal_len] {
                        *slot = next_cpixel(&mut cur)?;
                    }
                    let bits = if pal_len == 2 {
                        1usize
                    } else if pal_len <= 4 {
                        2
                    } else {
                        4
                    };
                    let mask = (1u8 << bits) - 1;
                    let row_bytes = (tw * bits).div_ceil(8);
                    if cur + row_bytes * th > data.len() {
                        return Err("Truncated ZRLE packed palette tile".into());
                    }
                    for row in 0..th {
                        let src_row = &data[cur..cur + row_bytes];
                        cur += row_bytes;
                        let dst_row = (tile_y + row) * stride + tile_x * 4;
                        let dst = &mut fb[dst_row..dst_row + tw * 4];
                        for col in 0..tw {
                            let bit_pos = col * bits;
                            let byte = src_row[bit_pos >> 3];
                            let shift = 8 - bits - (bit_pos & 7);
                            let idx = ((byte >> shift) & mask) as usize;
                            let color = palette[idx.min(pal_len - 1)];
                            dst[col * 4..col * 4 + 4].copy_from_slice(&color);
                        }
                    }
                }
                128 => {
                    // Plain RLE
                    let total = tw * th;
                    let mut filled = 0usize;
                    while filled < total {
                        let px = next_cpixel(&mut cur)?;
                        let mut run = 1usize;
                        loop {
                            let b = next_u8(&mut cur)?;
                            run += b as usize;
                            if b != 255 {
                                break;
                            }
                        }
                        fill_tile_run(fb, stride, tile_x, tile_y, tw, filled, run.min(total - filled), px);
                        filled += run.min(total - filled);
                    }
                }
                130..=255 => {
                    // Palette RLE
                    let pal_len = (sub - 128) as usize;
                    let mut palette = [[0u8; 4]; 128];
                    for slot in &mut palette[..pal_len] {
                        *slot = next_cpixel(&mut cur)?;
                    }
                    let total = tw * th;
                    let mut filled = 0usize;
                    while filled < total {
                        let b = next_u8(&mut cur)?;
                        let idx = (b & 0x7f) as usize;
                        let px = palette[idx.min(pal_len - 1)];
                        let run = if (b & 0x80) == 0 {
                            1usize
                        } else {
                            let mut r = 1usize;
                            loop {
                                let x = next_u8(&mut cur)?;
                                r += x as usize;
                                if x != 255 {
                                    break;
                                }
                            }
                            r
                        };
                        let count = run.min(total - filled);
                        fill_tile_run(fb, stride, tile_x, tile_y, tw, filled, count, px);
                        filled += count;
                    }
                }
                other => return Err(format!("Unsupported ZRLE tile subencoding {other}")),
            }
        }
    }
    Ok(())
}

#[inline]
fn fill_tile_run(
    fb: &mut [u8],
    stride: usize,
    tile_x: usize,
    tile_y: usize,
    tw: usize,
    start_px: usize,
    mut count: usize,
    px: [u8; 4],
) {
    let mut row = start_px / tw;
    let mut col = start_px % tw;
    while count > 0 {
        let span = count.min(tw - col);
        let off = (tile_y + row) * stride + (tile_x + col) * 4;
        for d in fb[off..off + span * 4].chunks_exact_mut(4) {
            d.copy_from_slice(&px);
        }
        count -= span;
        col += span;
        if col == tw {
            col = 0;
            row += 1;
        }
    }
}

fn push_pixel_format_rgba32(out: &mut Vec<u8>) {
    // SetPixelFormat (msg 0): 32bpp, depth 24, little-endian, true-color, R=0 G=8 B=16.
    out.extend_from_slice(&[
        0, 0, 0, 0, // msg type + padding
        32, 24, 0, 1, // bpp, depth, big_endian=0, true_colour=1
        0, 255, 0, 255, 0, 255, // red_max, green_max, blue_max
        0, 8, 16, // red_shift, green_shift, blue_shift
        0, 0, 0, // padding
    ]);
}

fn tight_basic_raw_len(w: usize, h: usize, filter: TightFilter) -> usize {
    match filter {
        TightFilter::Copy | TightFilter::Gradient => w * h * 3,
        TightFilter::Palette { colors } if colors <= 2 => w.div_ceil(8) * h,
        TightFilter::Palette { .. } => w * h,
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_tight_basic(
    data: &[u8],
    filter: TightFilter,
    palette: &[[u8; 4]; 256],
    fb: &mut [u8],
    fb_width: usize,
    rx: usize,
    ry: usize,
    rw: usize,
    rh: usize,
) -> Result<(), String> {
    let expected = tight_basic_raw_len(rw, rh, filter);
    if data.len() < expected {
        return Err(format!("Truncated Tight basic data: {} < {expected}", data.len()));
    }
    let stride = fb_width * 4;
    match filter {
        TightFilter::Copy => {
            for row in 0..rh {
                let src = &data[row * rw * 3..(row + 1) * rw * 3];
                let dst_off = (ry + row) * stride + rx * 4;
                let dst = &mut fb[dst_off..dst_off + rw * 4];
                for (d, s) in dst.chunks_exact_mut(4).zip(src.chunks_exact(3)) {
                    d[0] = s[0];
                    d[1] = s[1];
                    d[2] = s[2];
                    d[3] = 255;
                }
            }
        }
        TightFilter::Palette { colors } if colors <= 2 => {
            let row_bytes = rw.div_ceil(8);
            let c0 = palette[0];
            let c1 = palette[usize::from(colors > 1)];
            for row in 0..rh {
                let src = &data[row * row_bytes..(row + 1) * row_bytes];
                let dst_off = (ry + row) * stride + rx * 4;
                let dst = &mut fb[dst_off..dst_off + rw * 4];
                for col in 0..rw {
                    let bit = (src[col >> 3] >> (7 - (col & 7))) & 1;
                    let color = if bit == 0 { c0 } else { c1 };
                    dst[col * 4..col * 4 + 4].copy_from_slice(&color);
                }
            }
        }
        TightFilter::Palette { colors } => {
            let max_idx = usize::from(colors.saturating_sub(1));
            for row in 0..rh {
                let src = &data[row * rw..(row + 1) * rw];
                let dst_off = (ry + row) * stride + rx * 4;
                let dst = &mut fb[dst_off..dst_off + rw * 4];
                for (d, &idx) in dst.chunks_exact_mut(4).zip(src.iter()) {
                    d.copy_from_slice(&palette[usize::from(idx).min(max_idx)]);
                }
            }
        }
        TightFilter::Gradient => {
            let mut prev_row = vec![0i16; rw * 3];
            let mut cur_row = vec![0i16; rw * 3];
            for row in 0..rh {
                let src = &data[row * rw * 3..(row + 1) * rw * 3];
                let dst_off = (ry + row) * stride + rx * 4;
                let dst = &mut fb[dst_off..dst_off + rw * 4];
                for col in 0..rw {
                    for ch in 0..3 {
                        let left = if col > 0 { cur_row[(col - 1) * 3 + ch] } else { 0 };
                        let above = if row > 0 { prev_row[col * 3 + ch] } else { 0 };
                        let above_left = if row > 0 && col > 0 {
                            prev_row[(col - 1) * 3 + ch]
                        } else {
                            0
                        };
                        let est = (left + above - above_left).clamp(0, 255);
                        let val = (est + i16::from(src[col * 3 + ch])) & 0xff;
                        cur_row[col * 3 + ch] = val;
                        dst[col * 4 + ch] = val as u8;
                    }
                    dst[col * 4 + 3] = 255;
                }
                std::mem::swap(&mut prev_row, &mut cur_row);
            }
        }
    }
    Ok(())
}

fn push_encodings(out: &mut Vec<u8>, mode: RfbMode) {
    let encodings: &[i32] = match mode {
        RfbMode::Control => &[
            1,    // CopyRect (4-byte scrolling & window drags)
            7,    // Tight (libjpeg-turbo SIMD for video/photos + lossless Fill/Palette/Zlib for text)
            16,   // ZRLE (lossless fallback)
            0,    // Raw (universal fallback)
            -25,  // Tight JPEG quality 7 (crisp high-speed TurboJPEG)
            -255, // CompressionLevel 1 (fast zlib)
            -313, // ContinuousUpdates (60 FPS zero-RTT push)
            -312, // Fence (adaptive flow control)
            -239, // Cursor (local zero-lag cursor sprite)
            -223, // DesktopSize
        ],
        RfbMode::Preview => &[
            1,    // CopyRect
            7,    // Tight
            16,   // ZRLE
            0,    // Raw
            -26,  // Tight JPEG quality 6 (compact tile previews)
            -255, // CompressionLevel 1
            -223, // DesktopSize
        ],
    };
    out.push(2);
    out.push(0);
    out.extend_from_slice(&(encodings.len() as u16).to_be_bytes());
    for enc in encodings {
        out.extend_from_slice(&enc.to_be_bytes());
    }
}

fn push_fbur(out: &mut Vec<u8>, incremental: bool, w: u16, h: u16) {
    out.push(3);
    out.push(u8::from(incremental));
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&w.to_be_bytes());
    out.extend_from_slice(&h.to_be_bytes());
}

fn push_continuous_updates(out: &mut Vec<u8>, enable: bool, w: u16, h: u16) {
    out.push(150);
    out.push(u8::from(enable));
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&w.to_be_bytes());
    out.extend_from_slice(&h.to_be_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{Compress, Compression, FlushCompress};

    fn handshake_server(dec: &mut RfbDecoder, w: u16, h: u16) -> RfbStep {
        let s1 = dec.feed(b"RFB 003.008\n").unwrap();
        assert_eq!(s1.outbound, b"RFB 003.008\n");
        let s2 = dec.feed(&[1, 1]).unwrap(); // 1 security type: None (1)
        assert_eq!(s2.outbound, &[1]);
        let s3 = dec.feed(&[0, 0, 0, 0]).unwrap(); // OK
        assert_eq!(s3.outbound, &[1]); // shared=1
        let mut init = vec![0u8; 24];
        init[0..2].copy_from_slice(&w.to_be_bytes());
        init[2..4].copy_from_slice(&h.to_be_bytes());
        init[20..24].copy_from_slice(&4u32.to_be_bytes());
        init.extend_from_slice(b"desk");
        dec.feed(&init).unwrap()
    }

    fn zlib_compress(comp: &mut Compress, raw: &[u8]) -> Vec<u8> {
        let mut out = vec![0u8; raw.len() + 128];
        let before_out = comp.total_out();
        comp.compress(raw, &mut out, FlushCompress::Sync).unwrap();
        let written = (comp.total_out() - before_out) as usize;
        out.truncate(written);
        out
    }

    #[test]
    fn binary_plugin_frame_roundtrip_and_wire_encoding() {
        let frame = encode_plugin_input_frame("req-1", "cua-driver", "desktop_wire", &[9, 8, 7]).unwrap();
        assert_eq!(frame[0], PLUGIN_OPCODE_INPUT);
        assert_eq!(frame[1], 5);
        assert_eq!(&frame[2..7], b"req-1");
        let hlen = u16::from_be_bytes([frame[7], frame[8]]) as usize;
        let hdr: serde_json::Value = serde_json::from_slice(&frame[9..9 + hlen]).unwrap();
        assert_eq!(hdr["pluginId"], "cua-driver");
        assert_eq!(hdr["method"], "desktop_wire");
        assert_eq!(&frame[9 + hlen..], &[9, 8, 7]);

        let mut ev = vec![PLUGIN_OPCODE_EVENT, 4];
        ev.extend_from_slice(b"sub1");
        ev.extend_from_slice(&[1, 2, 3]);
        assert_eq!(decode_plugin_event_frame(&ev), Some(("sub1", &[1u8, 2, 3][..])));
        assert_eq!(decode_plugin_event_frame(&[0x19, 1, b'a']), None);

        let pkt = encode_wire_packet("s42", &[5, 1, 0, 10, 0, 20]).unwrap();
        assert_eq!(pkt[0], 3);
        assert_eq!(&pkt[1..4], b"s42");
        assert_eq!(&pkt[4..], &[5, 1, 0, 10, 0, 20]);
    }

    #[test]
    fn handshake_enables_continuous_updates_and_replies_to_fence() {
        let mut dec = RfbDecoder::new(RfbMode::Control);
        let init = handshake_server(&mut dec, 8, 6);
        assert!(init.resized);
        assert_eq!(dec.resolution(), [8, 6]);
        // Must have sent SetPixelFormat + SetEncodings + FBUR(inc=0).
        assert_eq!(init.outbound[0], 0);
        assert!(init.outbound.len() > 30);

        // Server confirms ContinuousUpdates (150) -> client enables it.
        let cu = dec.feed(&[150]).unwrap();
        assert!(dec.is_continuous_enabled());
        assert_eq!(cu.outbound[0], 150);
        assert_eq!(cu.outbound[1], 1);

        // Server sends Fence request (bit 31 set) with 3-byte payload -> client replies with bit 31 cleared.
        let fence_req = [248, 0, 0, 0, 0x80, 0x00, 0x00, 0x03, 3, b'a', b'b', b'c'];
        let rep = dec.feed(&fence_req).unwrap();
        assert_eq!(rep.outbound, [248, 0, 0, 0, 0x00, 0x00, 0x00, 0x03, 3, b'a', b'b', b'c']);
    }

    #[test]
    fn decodes_raw_copyrect_zrle_subencodings_and_cursor_even_byte_by_byte() {
        let mut dec = RfbDecoder::new(RfbMode::Control);
        handshake_server(&mut dec, 4, 4);
        let mut comp = Compress::new(Compression::fast(), true);

        // 1) ZRLE solid red tile covering (0,0,4,4)
        let zrle_solid = zlib_compress(&mut comp, &[1, 200, 10, 20]);
        let mut msg = vec![0, 0, 0, 1]; // FBU, 1 rect
        msg.extend_from_slice(&[0, 0, 0, 0, 0, 4, 0, 4]);
        msg.extend_from_slice(&16i32.to_be_bytes());
        msg.extend_from_slice(&(zrle_solid.len() as u32).to_be_bytes());
        msg.extend_from_slice(&zrle_solid);

        // Feed 1 byte at a time to verify streaming chunk resilience!
        let mut saw_frame = false;
        for b in msg {
            let step = dec.feed(&[b]).unwrap();
            if step.frame_completed {
                saw_frame = true;
                assert_eq!(step.dirty_rects, vec![DirtyRect { x: 0, y: 0, w: 4, h: 4 }]);
            }
        }
        assert!(saw_frame);
        assert_eq!(&dec.framebuffer_rgba()[0..4], &[200, 10, 20, 255]);

        // 2) ZRLE packed palette (2 colors, 1-bit) on (0,0,2,2): [green, blue] alternating
        let zrle_pal = zlib_compress(
            &mut comp,
            &[
                2, // palette size 2
                0, 255, 0, // idx 0 = green
                0, 0, 255, // idx 1 = blue
                0b0100_0000, // row 0: [0, 1]
                0b1000_0000, // row 1: [1, 0]
            ],
        );
        let mut msg2 = vec![0, 0, 0, 2]; // 2 rects: ZRLE packed + CopyRect to (2, 2)
        msg2.extend_from_slice(&[0, 0, 0, 0, 0, 2, 0, 2]);
        msg2.extend_from_slice(&16i32.to_be_bytes());
        msg2.extend_from_slice(&(zrle_pal.len() as u32).to_be_bytes());
        msg2.extend_from_slice(&zrle_pal);
        // CopyRect from (0,0) -> (2,2) size 2x2
        msg2.extend_from_slice(&[0, 2, 0, 2, 0, 2, 0, 2]);
        msg2.extend_from_slice(&1i32.to_be_bytes());
        msg2.extend_from_slice(&[0, 0, 0, 0]);
        let step2 = dec.feed(&msg2).unwrap();
        assert!(step2.frame_completed);
        // Check (0,0)=green, (1,0)=blue, and copied (2,2)=green, (3,2)=blue
        let px = |x: usize, y: usize| {
            let off = (y * 4 + x) * 4;
            &dec.framebuffer_rgba()[off..off + 4]
        };
        assert_eq!(px(0, 0), &[0, 255, 0, 255]);
        assert_eq!(px(1, 0), &[0, 0, 255, 255]);
        assert_eq!(px(2, 2), &[0, 255, 0, 255]);
        assert_eq!(px(3, 2), &[0, 0, 255, 255]);

        // 3) ZRLE Plain RLE (128) + Palette RLE (130) + Cursor (-239)
        let zrle_rle = zlib_compress(&mut comp, &[128, 11, 22, 33, 1, 44, 55, 66, 1]); // 2px + 2px = 4px (2x2)
        let mut msg3 = vec![0, 0, 0, 2];
        msg3.extend_from_slice(&[0, 2, 0, 0, 0, 2, 0, 2]);
        msg3.extend_from_slice(&16i32.to_be_bytes());
        msg3.extend_from_slice(&(zrle_rle.len() as u32).to_be_bytes());
        msg3.extend_from_slice(&zrle_rle);
        // Cursor 2x1, hotspot (1,0), left px opaque white, right px masked transparent
        msg3.extend_from_slice(&[0, 1, 0, 0, 0, 2, 0, 1]);
        msg3.extend_from_slice(&(-239i32).to_be_bytes());
        msg3.extend_from_slice(&[255, 255, 255, 0, 99, 99, 99, 0]); // pixels
        msg3.push(0b1000_0000); // mask: col 0 opaque, col 1 transparent
        let step3 = dec.feed(&msg3).unwrap();
        assert!(step3.frame_completed);
        let px = |x: usize, y: usize| {
            let off = (y * 4 + x) * 4;
            &dec.framebuffer_rgba()[off..off + 4]
        };
        assert_eq!(px(2, 0), &[11, 22, 33, 255]);
        assert_eq!(px(3, 1), &[44, 55, 66, 255]);
        let cursor = step3.cursor.expect("cursor");
        assert_eq!(cursor.hotspot, [1, 0]);
        let img = cursor.image.expect("cursor image");
        assert_eq!(img.resolution(), [2, 1]);
        assert_eq!(img.pixels()[0], egui::Color32::WHITE);
        assert_eq!(img.pixels()[1], egui::Color32::TRANSPARENT);
    }

    #[test]
    fn decodes_tight_fill_jpeg_mono_palette_and_zlib_basic() {
        let mut dec = RfbDecoder::new(RfbMode::Control);
        handshake_server(&mut dec, 8, 8);

        let push_compact = |out: &mut Vec<u8>, len: usize| {
            if len < 0x80 {
                out.push(len as u8);
            } else if len < 0x4000 {
                out.push((len as u8 & 0x7f) | 0x80);
                out.push((len >> 7) as u8);
            } else {
                out.push((len as u8 & 0x7f) | 0x80);
                out.push(((len >> 7) as u8 & 0x7f) | 0x80);
                out.push((len >> 14) as u8);
            }
        };

        // Build a real 4x4 solid-green JPEG for Tight JPEG sub-encoding (0x90).
        let mut jpeg_bytes = Vec::new();
        image::RgbImage::from_pixel(4, 4, image::Rgb([10, 220, 30]))
            .write_to(&mut Cursor::new(&mut jpeg_bytes), image::ImageFormat::Jpeg)
            .unwrap();

        // 4 rects in one FBU: Fill (0,0,8,8), JPEG (4,0,4,4), Mono Palette (0,4,4,2), Zlib Copy (0,0,4,2)
        let mut msg = vec![0, 0, 0, 4];

        // 1) Tight Fill blue across (0,0,8,8)
        msg.extend_from_slice(&[0, 0, 0, 0, 0, 8, 0, 8]);
        msg.extend_from_slice(&7i32.to_be_bytes());
        msg.push(0x80); // Fill
        msg.extend_from_slice(&[10, 20, 240]);

        // 2) Tight JPEG at (4,0,4,4)
        msg.extend_from_slice(&[0, 4, 0, 0, 0, 4, 0, 4]);
        msg.extend_from_slice(&7i32.to_be_bytes());
        msg.push(0x90); // JPEG
        push_compact(&mut msg, jpeg_bytes.len());
        msg.extend_from_slice(&jpeg_bytes);

        // 3) Tight Mono Palette (2 colors, raw < 12 bytes: 2 bytes for 4x2) at (0,4,4,2)
        msg.extend_from_slice(&[0, 0, 0, 4, 0, 4, 0, 2]);
        msg.extend_from_slice(&7i32.to_be_bytes());
        msg.push(0x40); // Basic stream 0 + read_filter
        msg.push(1); // PaletteFilter
        msg.push(1); // 2 colors (num_colors - 1)
        msg.extend_from_slice(&[255, 0, 0, 255, 255, 0]); // red, yellow
        msg.extend_from_slice(&[0b1010_0000, 0b0101_0000]); // raw (<12B)

        // 4) Tight Basic Copy zlib-compressed (>=12B: 4*2*3 = 24B) at (0,0,4,2)
        let mut comp = Compress::new(Compression::fast(), true);
        let raw_rgb = [50u8, 60, 70].repeat(8);
        let zbytes = zlib_compress(&mut comp, &raw_rgb);
        msg.extend_from_slice(&[0, 0, 0, 0, 0, 4, 0, 2]);
        msg.extend_from_slice(&7i32.to_be_bytes());
        msg.push(0x11); // Basic stream 1 + reset stream 0
        push_compact(&mut msg, zbytes.len());
        msg.extend_from_slice(&zbytes);

        let step = dec.feed(&msg).unwrap();
        assert!(step.frame_completed);
        assert_eq!(step.dirty_rects.len(), 4);

        let px = |x: usize, y: usize| {
            let off = (y * 8 + x) * 4;
            &dec.framebuffer_rgba()[off..off + 4]
        };
        // Zlib copy at (0,0)
        assert_eq!(px(0, 0), &[50, 60, 70, 255]);
        // Fill untouched at (7,7)
        assert_eq!(px(7, 7), &[10, 20, 240, 255]);
        // Mono palette at (0,4) = yellow (bit 1), (1,4) = red (bit 0)
        assert_eq!(px(0, 4), &[255, 255, 0, 255]);
        assert_eq!(px(1, 4), &[255, 0, 0, 255]);
        // JPEG decoded green at (5,1) (allow JPEG quantization tolerance)
        let g = px(5, 1);
        assert!(g[1] > 180 && g[0] < 50 && g[2] < 60 && g[3] == 255, "jpeg px={g:?}");
    }

    #[test]
    fn mailbox_coalesces_dirty_patches_and_keeps_latest_full_frame() {
        let mb = VncMailbox::new();
        let full = egui::ColorImage::new([10, 10], vec![egui::Color32::BLACK; 100]);
        mb.publish_full(full);
        let drained = mb.drain();
        assert!(drained.full_frame.is_some());
        assert!(drained.patches.is_empty());

        let patch = FramePatch {
            pos: [2, 3],
            image: egui::ColorImage::new([2, 2], vec![egui::Color32::RED; 4]),
        };
        mb.publish_patches([10, 10], vec![patch], || unreachable!("should not coalesce"));
        let drained = mb.drain();
        assert!(drained.full_frame.is_none());
        assert_eq!(drained.patches.len(), 1);
        assert_eq!(drained.patches[0].pos, [2, 3]);
    }

    /// Live end-to-end integration test & throughput probe against a real `trycua/xfce-cua` container
    /// running `Xtigervnc`. Run via:
    /// `HEXU_UI_LIVE_VNC_CONTAINER=<name> cargo test --release --locked live_tigervnc_end_to_end -- --ignored --nocapture`
    #[test]
    #[ignore = "requires HEXU_UI_LIVE_VNC_CONTAINER pointing to a running trycua/xfce-cua container"]
    fn live_tigervnc_end_to_end() {
        use std::io::{Read as _, Write as _};
        use std::process::{Command, Stdio};
        use crate::time::{Duration, Instant};

        let container = std::env::var("HEXU_UI_LIVE_VNC_CONTAINER")
            .expect("set HEXU_UI_LIVE_VNC_CONTAINER to a running trycua/xfce-cua container name");
        let secs: u64 = std::env::var("HEXU_UI_LIVE_VNC_SECS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(4);

        let mut child = Command::new("docker")
            .args(["exec", "-i", &container, "sh", "-c", r#"exec nc 127.0.0.1 "${VNC_PORT:-5901}""#])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn docker exec nc");

        let mut stdin = child.stdin.take().unwrap();
        let mut stdout = child.stdout.take().unwrap();
        let mut dec = RfbDecoder::new(RfbMode::Control);
        let mut buf = vec![0u8; 256 * 1024];

        let mut frames = 0u64;
        let mut dirty_rects = 0u64;
        let mut rx_bytes = 0u64;
        let mut saw_cursor = false;
        let mut decode_ns = Vec::with_capacity(512);
        let mut measure_start: Option<Instant> = None;

        loop {
            let n = stdout.read(&mut buf).expect("read vnc");
            assert!(n > 0, "unexpected EOF from Xtigervnc");
            let t0 = Instant::now();
            let step = dec.feed(&buf[..n]).expect("RfbDecoder::feed failed on live Xtigervnc");
            let dt_ns = t0.elapsed().as_nanos() as u64;
            if !step.outbound.is_empty() {
                stdin.write_all(&step.outbound).expect("write vnc");
                stdin.flush().expect("flush vnc");
            }
            if step.cursor.is_some() {
                saw_cursor = true;
            }
            if step.frame_completed {
                if let Some(start) = measure_start {
                    frames += 1;
                    dirty_rects += step.dirty_rects.len() as u64;
                    rx_bytes += n as u64;
                    decode_ns.push(dt_ns);
                    if start.elapsed() >= Duration::from_secs(secs) {
                        break;
                    }
                } else if dec.is_continuous_enabled() {
                    // Send a test pointer event to verify bidirectional input works on live Xtigervnc!
                    let mut ptr = Vec::new();
                    encode_rfb_input_events(
                        &[InputEvent::Pointer { x: 400, y: 300, buttons: 0, moved: true }],
                        &mut ptr,
                    );
                    stdin.write_all(&ptr).expect("write pointer");
                    stdin.flush().expect("flush pointer");
                    measure_start = Some(Instant::now());
                }
            } else if measure_start.is_some() {
                rx_bytes += n as u64;
            }
        }

        let elapsed = measure_start.unwrap().elapsed().as_secs_f64();
        let _ = child.kill();
        let _ = child.wait();

        decode_ns.sort_unstable();
        let p50_us = decode_ns.get(decode_ns.len() / 2).copied().unwrap_or(0) as f64 / 1000.0;
        let p95_us = decode_ns
            .get((decode_ns.len() * 95) / 100)
            .copied()
            .unwrap_or(0) as f64
            / 1000.0;
        eprintln!(
            "LIVE_VNC res={:?} fps={:.2} frames={} rects={} saw_cursor={} rx_mbps={:.2} decode_p50_us={:.1} decode_p95_us={:.1}",
            dec.resolution(),
            frames as f64 / elapsed,
            frames,
            dirty_rects,
            saw_cursor,
            rx_bytes as f64 / 1024.0 / 1024.0 / elapsed,
            p50_us,
            p95_us
        );
        assert!(dec.resolution()[0] >= 640 && dec.resolution()[1] >= 480);
        assert!(saw_cursor, "expected Cursor (-239) pseudo-encoding from Xtigervnc");
        assert!(frames > 0, "expected decoded frames");
    }
}
