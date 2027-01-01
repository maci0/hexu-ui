use crate::display::error_text;
use crate::icons::Icon;
use crate::markdown::{
    BlockKind, CachedMarkdown, InlineSpan, ListMarker, MdStyle, TableCell, code_area,
    highlighted_source,
};
use crate::session::{forget, recall, remember, remember_flag};
use crate::theme::{Palette, ThemeKind, ui_font};
use crate::ui::widgets::{
    IconButton, MenuRow, cached_no_wrap_galley, context_menu, copy_button, copy_icon, hover_fill,
    mark_copied, menu_row, paint_icon, paint_spinner, paint_truncated_text, segmented_control,
    titled_block, tooltip, tooltip_text,
};
use egui::{
    Align2, Color32, CornerRadius, CursorIcon, Id, Key, Margin, Modifiers, Pos2, Rect, Sense,
    Stroke, StrokeKind, Ui, Vec2, emath::GuiRounding,
    load::{ImagePoll, SizeHint, SizedTexture, TexturePoll},
    pos2, vec2,
};
use fastframe_fonts::Weight;
use std::borrow::Cow;
use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{Hash, Hasher};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};

const MAX_INLINE_IMAGE_HEIGHT: f32 = 420.0;
pub(crate) const MAX_HOVER_IMAGE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_HOVER_IMAGE_PIXELS: u64 = 4 * 1024 * 1024;
const MAX_HOVER_DECODES: usize = 4;
pub(crate) const BOARD_THUMBNAIL_BOUNDS: Vec2 = egui::vec2(240.0, 120.0);
const MAX_CACHE_ENTRIES: usize = 256;
const LIGHTBOX_MIN_ZOOM: f32 = 0.25;
const LIGHTBOX_MAX_ZOOM: f32 = 16.0;

mod lightbox_prefetch;

const LIGHTBOX_KEY: &str = "lightbox";

fn svg_has_text(bytes: &[u8]) -> bool {
    let Ok(s) = std::str::from_utf8(bytes) else {
        return false;
    };
    find_ascii_case_insensitive(s, "<text").is_some()
        || find_ascii_case_insensitive(s, "<tspan").is_some()
}

const MAX_SVG_CACHE_ENTRIES: usize = 256;
const MAX_SVG_CACHE_BYTES: usize = 64 * 1024 * 1024;

type CachedSvgImage = Result<Arc<egui::ColorImage>, String>;

fn svg_entry_bytes(entry: &CachedSvgImage) -> usize {
    match entry {
        Ok(img) => std::mem::size_of_val(img.pixels()),
        Err(err) => err.len(),
    }
}

#[derive(Default)]
struct SvgImageCache {
    entries: HashMap<String, Vec<(SizeHint, CachedSvgImage, u64)>>,
    pending: HashMap<(String, SizeHint), u64>,
    clock: u64,
    bytes: usize,
    count: usize,
}

impl SvgImageCache {
    fn get(&mut self, uri: &str, size_hint: SizeHint) -> Option<CachedSvgImage> {
        let variants = self.entries.get_mut(uri)?;
        let (_, result, last_used) = variants.iter_mut().find(|(h, _, _)| *h == size_hint)?;
        self.clock += 1;
        *last_used = self.clock;
        Some(result.clone())
    }

    fn insert(&mut self, uri: String, size_hint: SizeHint, result: CachedSvgImage) {
        self.clock += 1;
        let tick = self.clock;
        let new_bytes = svg_entry_bytes(&result);
        let variants = self.entries.entry(uri).or_default();
        if let Some((_, existing, last_used)) = variants.iter_mut().find(|(h, _, _)| *h == size_hint)
        {
            self.bytes = self.bytes.saturating_sub(svg_entry_bytes(existing)) + new_bytes;
            *existing = result;
            *last_used = tick;
        } else {
            variants.push((size_hint, result, tick));
            self.bytes += new_bytes;
            self.count += 1;
        }
        while self.count > MAX_SVG_CACHE_ENTRIES || self.bytes > MAX_SVG_CACHE_BYTES {
            let mut oldest: Option<(String, usize, u64)> = None;
            for (k, list) in &self.entries {
                for (idx, (_, _, used)) in list.iter().enumerate() {
                    if oldest.as_ref().is_none_or(|(_, _, min_used)| *used < *min_used) {
                        oldest = Some((k.clone(), idx, *used));
                    }
                }
            }
            let Some((evict_key, evict_idx, _)) = oldest else {
                break;
            };
            if let Some(list) = self.entries.get_mut(&evict_key) {
                let (_, removed, _) = list.swap_remove(evict_idx);
                self.bytes = self.bytes.saturating_sub(svg_entry_bytes(&removed));
                self.count = self.count.saturating_sub(1);
                if list.is_empty() {
                    self.entries.remove(&evict_key);
                }
            }
        }
    }

    fn forget(&mut self, uri: &str) {
        self.pending.retain(|(key, _), _| key != uri);
        if let Some(list) = self.entries.remove(uri) {
            for (_, entry, _) in list {
                self.bytes = self.bytes.saturating_sub(svg_entry_bytes(&entry));
                self.count = self.count.saturating_sub(1);
            }
        }
    }

    fn forget_all(&mut self) {
        self.entries.clear();
        self.pending.clear();
        self.bytes = 0;
        self.count = 0;
    }
}

struct SvgRasterJob {
    key: (String, SizeHint),
    ticket: u64,
    bytes: egui::load::Bytes,
    ctx: egui::Context,
}

struct LazySvgLoader {
    cache: Arc<Mutex<SvgImageCache>>,
    worker: OnceLock<Option<crossbeam_channel::Sender<SvgRasterJob>>>,
}

impl LazySvgLoader {
    const ID: &'static str = "hexu_ui::media::LazySvgLoader";

    fn new() -> Self {
        Self {
            cache: Arc::default(),
            worker: OnceLock::new(),
        }
    }

    fn worker(&self) -> Option<&crossbeam_channel::Sender<SvgRasterJob>> {
        self.worker.get_or_init(|| {
            let (tx, rx) = crossbeam_channel::bounded::<SvgRasterJob>(16);
            let cache = Arc::clone(&self.cache);
            std::thread::Builder::new()
                .name("hexu-ui-svg".into())
                .spawn(move || {
                    crate::perf::lower_worker_thread_priority();
                    while let Ok(job) = rx.recv() {
                        let result = raster_svg(&job.bytes, job.key.1);
                        let mut cache = cache.lock().unwrap_or_else(|e| e.into_inner());
                        if cache.pending.get(&job.key) == Some(&job.ticket) {
                            cache.pending.remove(&job.key);
                            cache.insert(job.key.0, job.key.1, result);
                        }
                        drop(cache);
                        job.ctx.request_repaint();
                    }
                })
                .ok()
                .map(|_| tx)
        }).as_ref()
    }
}

fn raster_svg(bytes: &[u8], size_hint: SizeHint) -> CachedSvgImage {
    let plain_opts = resvg::usvg::Options::default();
    let opts = if svg_has_text(bytes) {
        crate::mermaid::svg_options()
    } else {
        &plain_opts
    };
    egui_extras::image::load_svg_bytes_with_size(bytes, size_hint, opts).map(Arc::new)
}

impl egui::load::ImageLoader for LazySvgLoader {
    fn id(&self) -> &str {
        Self::ID
    }

    fn load(
        &self,
        ctx: &egui::Context,
        uri: &str,
        size_hint: SizeHint,
    ) -> egui::load::ImageLoadResult {
        let is_svg_uri = egui::load::has_extension(uri, "svg");
        if let Some(cached) = self
            .cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(uri, size_hint)
        {
            return match cached {
                Ok(image) => Ok(ImagePoll::Ready { image }),
                Err(err) => Err(egui::load::LoadError::Loading(err)),
            };
        }
        match ctx.try_load_bytes(uri) {
            Ok(egui::load::BytesPoll::Ready { bytes, mime, .. }) => {
                let is_svg_mime = mime.as_deref().is_some_and(|m| m.contains("svg"));
                if !is_svg_uri && !is_svg_mime {
                    return Err(egui::load::LoadError::NotSupported);
                }
                if matches!(size_hint, SizeHint::Size { maintain_aspect_ratio: true, .. })
                    && let Some(worker) = self.worker()
                {
                    let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(result) = cache.get(uri, size_hint) {
                        return match result {
                            Ok(image) => Ok(ImagePoll::Ready { image }),
                            Err(err) => Err(egui::load::LoadError::Loading(err)),
                        };
                    }
                    let key = (uri.to_owned(), size_hint);
                    if !cache.pending.contains_key(&key) {
                        cache.clock += 1;
                        let ticket = cache.clock;
                        let job = SvgRasterJob { key: key.clone(), ticket, bytes, ctx: ctx.clone() };
                        if worker.try_send(job).is_ok() {
                            cache.pending.insert(key, ticket);
                        }
                    }
                    return Ok(ImagePoll::Pending { size: None });
                }
                let result = raster_svg(&bytes, size_hint);
                self.cache
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(uri.to_owned(), size_hint, result.clone());
                match result {
                    Ok(image) => Ok(ImagePoll::Ready { image }),
                    Err(err) => Err(egui::load::LoadError::Loading(err)),
                }
            }
            Ok(egui::load::BytesPoll::Pending { size }) => {
                if !is_svg_uri {
                    return Err(egui::load::LoadError::NotSupported);
                }
                Ok(ImagePoll::Pending { size })
            }
            Err(err) => Err(err),
        }
    }

    fn forget(&self, uri: &str) {
        self.cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .forget(uri);
    }

    fn forget_all(&self) {
        self.cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .forget_all();
    }

    fn byte_size(&self) -> usize {
        self.cache.lock().unwrap_or_else(|e| e.into_inner()).bytes
    }

    fn has_pending(&self) -> bool {
        !self.cache.lock().unwrap_or_else(|e| e.into_inner()).pending.is_empty()
    }
}

/// Installs raster and lazy-font SVG image loaders without scanning system fonts on startup.
pub fn install_fast_image_loaders(ctx: &egui::Context) {
    egui_extras::install_image_loaders(ctx);
    if !ctx.is_loader_installed(LazySvgLoader::ID) {
        ctx.add_image_loader(Arc::new(LazySvgLoader::new()));
    }
}

const MAX_INLINE_PREVIEW_ENTRIES: usize = 64;
const MAX_INLINE_PREVIEW_BYTES: usize = 64 * 1024 * 1024;
const MAX_INLINE_NATURAL_SIZES: usize = 1024;
const MAX_INLINE_OUTCOMES: usize = 512;
/// Distance outside viewport clip at which inline raster images prefetch previews off-thread.
const INLINE_PREVIEW_PREFETCH_MARGIN: f32 = 800.0;

static INLINE_PREVIEW_GEN: AtomicU64 = AtomicU64::new(0);
static NEXT_PREVIEW_CTX_ID: AtomicU64 = AtomicU64::new(1);

/// Monotonic generation bumped whenever an inline raster probe/decode completes.
pub fn inline_preview_generation() -> u64 {
    INLINE_PREVIEW_GEN.load(Relaxed)
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct InlinePreviewKey {
    ctx_id: u64,
    uri: String,
    max_w: u32,
    max_h: u32,
}

enum InlinePreviewEntry {
    Decoded {
        natural: Vec2,
        image: Arc<egui::ColorImage>,
        bytes: usize,
        last_used: u64,
    },
    Uploaded {
        natural: Vec2,
        handle: egui::TextureHandle,
        bytes: usize,
        last_used: u64,
    },
}

impl InlinePreviewEntry {
    fn bytes(&self) -> usize {
        match self {
            Self::Decoded { bytes, .. } | Self::Uploaded { bytes, .. } => *bytes,
        }
    }

    fn last_used(&self) -> u64 {
        match self {
            Self::Decoded { last_used, .. } | Self::Uploaded { last_used, .. } => *last_used,
        }
    }

    fn touch(&mut self, tick: u64) {
        match self {
            Self::Decoded { last_used, .. } | Self::Uploaded { last_used, .. } => *last_used = tick,
        }
    }
}

enum PreviewOutcome {
    Error(String),
    Fallback,
}

#[derive(Default)]
struct InlineRasterState {
    entries: HashMap<InlinePreviewKey, InlinePreviewEntry>,
    natural_sizes: HashMap<String, Vec2>,
    outcomes: HashMap<Arc<str>, PreviewOutcome>,
    outcome_order: VecDeque<Arc<str>>,
    pending_probes: HashSet<String>,
    pending_decodes: HashSet<InlinePreviewKey>,
    hover_decodes: usize,
    last_upload_pass: HashMap<u64, u64>,
    clock: u64,
    bytes: usize,
    #[cfg(test)]
    hits: u64,
    #[cfg(test)]
    decodes: u64,
}

impl InlineRasterState {
    // Dropping the newest result makes the next repaint queue the same job again.
    fn remember_outcome(&mut self, uri: String, outcome: PreviewOutcome) {
        if let Some(old) = self.outcomes.get_mut(uri.as_str()) {
            *old = outcome;
            return;
        }
        if self.outcomes.len() == MAX_INLINE_OUTCOMES {
            let oldest = self.outcome_order.pop_front().unwrap();
            self.outcomes.remove(&oldest);
        }
        let uri: Arc<str> = uri.into();
        self.outcome_order.push_back(Arc::clone(&uri));
        self.outcomes.insert(uri, outcome);
    }

    fn insert_natural(&mut self, uri: String, size: Vec2) {
        if self.natural_sizes.len() >= MAX_INLINE_NATURAL_SIZES
            && !self.natural_sizes.contains_key(&uri)
        {
            self.natural_sizes.clear();
        }
        self.natural_sizes.insert(uri, size);
    }

    fn insert_entry(&mut self, key: InlinePreviewKey, entry: InlinePreviewEntry) {
        let new_bytes = entry.bytes();
        if let Some(old) = self.entries.insert(key, entry) {
            self.bytes = self.bytes.saturating_sub(old.bytes());
        }
        self.bytes += new_bytes;
        while self.entries.len() > MAX_INLINE_PREVIEW_ENTRIES || self.bytes > MAX_INLINE_PREVIEW_BYTES
        {
            let oldest = self
                .entries
                .iter()
                .min_by_key(|(_, e)| e.last_used())
                .map(|(k, _)| k.clone());
            let Some(evict) = oldest else {
                break;
            };
            if let Some(removed) = self.entries.remove(&evict) {
                self.bytes = self.bytes.saturating_sub(removed.bytes());
            }
        }
    }
}

enum InlineRasterJob {
    Lightbox(lightbox_prefetch::Job),
    OpenLightboxFile {
        ticket: u64,
        path: PathBuf,
        ctx: egui::Context,
        max_side: u32,
    },
    #[cfg(test)]
    TestBarrier(crossbeam_channel::Sender<()>),
    TabImages {
        inputs: Vec<TabImageInput>,
        result: crossbeam_channel::Sender<TabImages>,
        ctx: egui::Context,
    },
    Base64 {
        data: String,
        result: InlineData,
        ctx: egui::Context,
    },
    Probe {
        uri: String,
        bytes: Option<Arc<[u8]>>,
        ctx: egui::Context,
    },
    Decode {
        key: InlinePreviewKey,
        bytes: Option<Arc<[u8]>>,
        speculative: bool,
        bounds: Vec2,
        scale: f32,
        ctx: egui::Context,
    },
    #[cfg(all(feature = "bench", not(test)))]
    BenchBarrier(crossbeam_channel::Sender<()>),
}

struct InlineRasterLoader {
    state: Arc<Mutex<InlineRasterState>>,
    worker: OnceLock<Option<crossbeam_channel::Sender<InlineRasterJob>>>,
}

impl InlineRasterLoader {
    fn global() -> &'static Self {
        static LOADER: OnceLock<InlineRasterLoader> = OnceLock::new();
        LOADER.get_or_init(|| Self {
            state: Arc::default(),
            worker: OnceLock::new(),
        })
    }

    fn worker(&self) -> Option<&crossbeam_channel::Sender<InlineRasterJob>> {
        self.worker
            .get_or_init(|| {
                let (tx, rx) = crossbeam_channel::bounded::<InlineRasterJob>(64);
                let state = Arc::clone(&self.state);
                std::thread::Builder::new()
                    .name("hexu-ui-img-preview".into())
                    .spawn(move || {
                        crate::perf::lower_worker_thread_priority();
                        while let Ok(job) = rx.recv() {
                            run_inline_raster_job(&state, job);
                        }
                    })
                    .ok()
                    .map(|_| tx)
            })
            .as_ref()
    }
}

fn preview_ctx_id(ctx: &egui::Context) -> u64 {
    ctx.data_mut(|d| {
        *d.get_temp_mut_or_insert_with(Id::unique("inline_raster_ctx_id"), || {
            NEXT_PREVIEW_CTX_ID.fetch_add(1, Relaxed)
        })
    })
}

/// True for static local/shared raster images handled by the downscaled preview worker.
fn is_inline_raster_candidate(uri: &str, bytes: Option<&Arc<[u8]>>) -> bool {
    if egui::load::has_extension(uri, "svg") {
        return false;
    }
    if bytes.is_some() {
        return true;
    }
    let Some(rest) = raster_source_uri(uri).strip_prefix("file://") else {
        return false;
    };
    match Path::new(rest)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("png" | "jpg" | "jpeg" | "webp" | "gif") | None => true,
        Some(_) => false,
    }
}

/// Resolves `file://` URI to an existing path on a worker thread (handles raw and percent-encoded paths).
fn worker_file_path(uri: &str) -> Result<PathBuf, String> {
    let uri = raster_source_uri(uri);
    let raw = uri
        .strip_prefix("file://")
        .ok_or_else(|| format!("unsupported image URI: {uri}"))?;
    let direct = PathBuf::from(raw);
    if direct.is_file() {
        return Ok(direct);
    }
    #[cfg(not(target_arch = "wasm32"))]
    if let Ok(parsed) = url::Url::parse(uri)
        && let Ok(decoded) = parsed.to_file_path()
        && decoded.is_file()
    {
        return Ok(decoded);
    }
    Ok(direct)
}

fn is_animated_raster(format: image::ImageFormat, raw: &[u8]) -> bool {
    match format {
        image::ImageFormat::Gif => {
            use image::AnimationDecoder as _;
            image::codecs::gif::GifDecoder::new(std::io::Cursor::new(raw))
                .ok()
                .is_some_and(|d| d.into_frames().take(2).count() > 1)
        }
        image::ImageFormat::WebP => image::codecs::webp::WebPDecoder::new(std::io::Cursor::new(raw))
            .ok()
            .is_some_and(|d| d.has_animation()),
        _ => false,
    }
}

fn probe_raster_dimensions(uri: &str, bytes: Option<&[u8]>) -> Result<Vec2, String> {
    let (w, h) = match bytes {
        Some(raw) => image::ImageReader::new(std::io::Cursor::new(raw))
            .with_guessed_format()
            .map_err(|e| e.to_string())?
            .into_dimensions()
            .map_err(|e| e.to_string())?,
        None => {
            let path = worker_file_path(uri)?;
            image::ImageReader::open(&path)
                .map_err(|e| e.to_string())?
                .with_guessed_format()
                .map_err(|e| e.to_string())?
                .into_dimensions()
                .map_err(|e| e.to_string())?
        }
    };
    if w == 0 || h == 0 {
        return Err("image has zero dimensions".into());
    }
    Ok(vec2(w as f32, h as f32))
}

enum DecodedInlineRaster {
    Ready { natural: Vec2, image: Arc<egui::ColorImage> },
    Fallback,
    Err(String),
}

fn decode_and_scale_raster(
    uri: &str,
    bytes: Option<&[u8]>,
    bounds: Vec2,
    scale: f32,
) -> DecodedInlineRaster {
    let owned;
    let raw: &[u8] = match bytes {
        Some(raw) => raw,
        None => {
            let path = match worker_file_path(uri) {
                Ok(p) => p,
                Err(e) => return DecodedInlineRaster::Err(e),
            };
            match std::fs::read(&path) {
                Ok(buf) => {
                    owned = buf;
                    &owned
                }
                Err(e) => return DecodedInlineRaster::Err(e.to_string()),
            }
        }
    };
    let reader = match image::ImageReader::new(std::io::Cursor::new(raw)).with_guessed_format() {
        Ok(r) => r,
        Err(e) => return DecodedInlineRaster::Err(e.to_string()),
    };
    if let Some(fmt) = reader.format()
        && is_animated_raster(fmt, raw)
    {
        return DecodedInlineRaster::Fallback;
    }
    let decoded = match reader.decode() {
        Ok(img) => img,
        Err(e) => return DecodedInlineRaster::Err(e.to_string()),
    };
    let (nw, nh) = (decoded.width(), decoded.height());
    if nw == 0 || nh == 0 {
        return DecodedInlineRaster::Err("image has zero dimensions".into());
    }
    let natural = vec2(nw as f32, nh as f32);
    let display_pt = fit_within(natural, bounds);
    let target_w = ((display_pt.x * scale).ceil() as u32).clamp(1, nw);
    let target_h = ((display_pt.y * scale).ceil() as u32).clamp(1, nh);
    let resized = if target_w < nw || target_h < nh {
        decoded.resize_exact(target_w, target_h, image::imageops::FilterType::Triangle)
    } else {
        decoded
    };
    let rgba = resized.to_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    let color_image = egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
    DecodedInlineRaster::Ready {
        natural,
        image: Arc::new(color_image),
    }
}

pub(crate) fn wake_preview_panes(ctx: &egui::Context) {
    INLINE_PREVIEW_GEN.fetch_add(1, Relaxed);
    crate::pane::wake_panes(ctx, &[crate::pane::Pane::Conversation, crate::pane::Pane::Explorer]);
}

fn read_hover_raster(uri: &str) -> Option<(Arc<[u8]>, Vec2)> {
    use std::io::Read;
    let path = worker_file_path(uri).ok()?;
    let metadata = std::fs::metadata(&path).ok()?;
    if !metadata.is_file() || metadata.len() > MAX_HOVER_IMAGE_BYTES {
        return None;
    }
    let mut raw = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(MAX_HOVER_IMAGE_BYTES + 1)
        .read_to_end(&mut raw)
        .ok()?;
    if raw.len() as u64 > MAX_HOVER_IMAGE_BYTES {
        return None;
    }
    let dimensions = probe_raster_dimensions(uri, Some(&raw)).ok()?;
    if (dimensions.x as u64).saturating_mul(dimensions.y as u64) > MAX_HOVER_IMAGE_PIXELS {
        return None;
    }
    Some((raw.into(), dimensions))
}

fn run_inline_raster_job(state: &Arc<Mutex<InlineRasterState>>, job: InlineRasterJob) {
    match job {
        #[cfg(test)]
        InlineRasterJob::TestBarrier(done) => { let _ = done.send(()); }
        InlineRasterJob::Lightbox(job) => lightbox_prefetch::run(job),
        InlineRasterJob::OpenLightboxFile {
            ticket,
            path,
            ctx,
            max_side,
        } => run_open_lightbox_file(&ctx, ticket, &path, max_side),
        InlineRasterJob::TabImages { inputs, result, ctx } => {
            if result.send(collect_tab_images(inputs)).is_ok() {
                wake_tab_prefetch(&ctx);
            }
        }
        InlineRasterJob::Base64 { data, result, ctx } => {
            use base64::Engine as _;
            let decoded = base64::engine::general_purpose::STANDARD.decode(data)
                .map(Arc::from)
                .map_err(|_| "Invalid base64 image");
            let _ = result.set(decoded);
            wake_preview_panes(&ctx);
            wake_tab_prefetch(&ctx);
        }
        InlineRasterJob::Probe { uri, bytes, ctx } => {
            let res = probe_raster_dimensions(&uri, bytes.as_deref());
            let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
            guard.pending_probes.remove(&uri);
            match res {
                Ok(size) => {
                    guard.insert_natural(uri, size);
                }
                Err(err) => guard.remember_outcome(uri, PreviewOutcome::Error(err)),
            }
            drop(guard);
            wake_preview_panes(&ctx);
        }
        InlineRasterJob::Decode {
            key,
            mut bytes,
            bounds,
            scale,
            ctx,
            speculative,
        } => {
            if speculative {
                let Some((raw, size)) = read_hover_raster(&key.uri) else {
                    let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
                    guard.pending_decodes.remove(&key);
                    guard.hover_decodes -= 1;
                    drop(guard);
                    wake_preview_panes(&ctx);
                    return;
                };
                bytes = Some(raw);
                state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert_natural(key.uri.clone(), size);
            }
            // Fast header probe first so layout reserves exact height before full decode finishes.
            let already_sized = state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .natural_sizes
                .contains_key(&key.uri);
            if !already_sized
                && let Ok(size) = probe_raster_dimensions(&key.uri, bytes.as_deref())
            {
                let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
                guard.insert_natural(key.uri.clone(), size);
                drop(guard);
                wake_preview_panes(&ctx);
            }
            let res = decode_and_scale_raster(&key.uri, bytes.as_deref(), bounds, scale);
            let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
            guard.pending_decodes.remove(&key);
            if speculative {
                guard.hover_decodes -= 1;
            }
            match res {
                DecodedInlineRaster::Ready { natural, image } => {
                    guard.clock += 1;
                    let tick = guard.clock;
                    #[cfg(test)]
                    {
                        guard.decodes += 1;
                    }
                    let bytes_len = std::mem::size_of_val(image.pixels());
                    guard.insert_natural(key.uri.clone(), natural);
                    guard.insert_entry(
                        key,
                        InlinePreviewEntry::Decoded { natural, image, bytes: bytes_len, last_used: tick },
                    );
                }
                _ if speculative => {},
                DecodedInlineRaster::Fallback => guard.remember_outcome(key.uri, PreviewOutcome::Fallback),
                DecodedInlineRaster::Err(err) => guard.remember_outcome(key.uri, PreviewOutcome::Error(err)),
            }
            drop(guard);
            wake_preview_panes(&ctx);
        }
        #[cfg(all(feature = "bench", not(test)))]
        InlineRasterJob::BenchBarrier(done) => { let _ = done.send(()); }
    }
}

fn inline_preview_handle(ctx: &egui::Context, id: egui::TextureId) -> Option<egui::TextureHandle> {
    let ctx_id = preview_ctx_id(ctx);
    let state = InlineRasterLoader::global().state.lock().unwrap_or_else(|e| e.into_inner());
    state.entries.iter().find_map(|(key, entry)| match entry {
        InlinePreviewEntry::Uploaded { handle, .. } if key.ctx_id == ctx_id && handle.id() == id => {
            Some(handle.clone())
        }
        _ => None,
    })
}

enum InlineRasterPoll {
    Ready { texture: SizedTexture, natural: Vec2 },
    Pending { natural: Option<Vec2> },
    Error(String),
    Fallback,
}

fn inline_raster_natural_size(uri: &str) -> Option<Vec2> {
    InlineRasterLoader::global().state.lock().unwrap_or_else(|e| e.into_inner())
        .natural_sizes.get(uri).copied()
}

fn preview_target_dims(bounds: Vec2, scale: f32) -> (u32, u32) {
    (
        (bounds.x * scale).ceil().max(1.0) as u32,
        (bounds.y * scale).ceil().max(1.0) as u32,
    )
}

#[cfg(feature = "bench")]
thread_local! {
    static PREVIEW_DECODES_QUEUED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

#[cfg(feature = "bench")]
pub(crate) fn preview_decodes_queued() -> u64 {
    PREVIEW_DECODES_QUEUED.get()
}

/// Probes dimensions (and optionally prefetches downscaled preview) for an offscreen raster image.
fn prefetch_inline_raster(
    ctx: &egui::Context,
    uri: &str,
    bytes: Option<&Arc<[u8]>>,
    bounds: Vec2,
    scale: f32,
    want_decode: bool,
) -> Option<Vec2> {
    if !is_inline_raster_candidate(uri, bytes) {
        return None;
    }
    let loader = InlineRasterLoader::global();
    let ctx_id = preview_ctx_id(ctx);
    let (max_w, max_h) = preview_target_dims(bounds, scale);
    let key = InlinePreviewKey { ctx_id, uri: uri.to_owned(), max_w, max_h };
    let mut guard = loader.state.lock().unwrap_or_else(|e| e.into_inner());
    let natural = guard.natural_sizes.get(uri).copied();
    if guard.outcomes.contains_key(uri) {
        return natural;
    }
    if want_decode {
        if !guard.entries.contains_key(&key)
            && !guard.pending_decodes.contains(&key)
            && let Some(worker) = loader.worker()
            && worker
                .try_send(InlineRasterJob::Decode {
                    key: key.clone(),
                    bytes: bytes.cloned(),
                    speculative: false,
                    bounds,
                    scale,
                    ctx: ctx.clone(),
                })
                .is_ok()
        {
            guard.pending_decodes.insert(key);
            #[cfg(feature = "bench")]
            PREVIEW_DECODES_QUEUED.update(|n| n + 1);
        }
    } else if natural.is_none()
        && bytes.is_none()
        && !guard.pending_probes.contains(uri)
        && let Some(worker) = loader.worker()
        && worker
            .try_send(InlineRasterJob::Probe {
                uri: uri.to_owned(),
                bytes: None,
                ctx: ctx.clone(),
            })
            .is_ok()
    {
        guard.pending_probes.insert(uri.to_owned());
    }
    natural
}

/// Queues a bounded local decode for the same texture key the visible preview uses.
pub(crate) fn prefetch_local_thumbnail(
    ctx: &egui::Context,
    uri: String,
    bounds: Vec2,
    scale: f32,
) -> bool {
    if !is_inline_raster_candidate(&uri, None) {
        return true;
    }
    let loader = InlineRasterLoader::global();
    let (max_w, max_h) = preview_target_dims(bounds, scale);
    let key = InlinePreviewKey {
        ctx_id: preview_ctx_id(ctx),
        uri,
        max_w,
        max_h,
    };
    let mut state = loader.state.lock().unwrap_or_else(|e| e.into_inner());
    if state.entries.contains_key(&key)
        || state.pending_decodes.contains(&key)
        || state.outcomes.contains_key(key.uri.as_str())
    {
        return true;
    }
    if state.hover_decodes < MAX_HOVER_DECODES
        && loader.worker().is_some_and(|worker| {
            worker
                .try_send(InlineRasterJob::Decode {
                    key: key.clone(),
                    bytes: None,
                    speculative: true,
                    bounds,
                    scale,
                    ctx: ctx.clone(),
                })
                .is_ok()
        })
    {
        state.hover_decodes += 1;
        state.pending_decodes.insert(key);
        true
    } else {
        false
    }
}

pub(crate) fn explorer_image_bounds(width: f32) -> Vec2 {
    vec2(width.max(64.0), MAX_INLINE_IMAGE_HEIGHT)
}

pub(crate) fn explorer_image_uri(path: &str, cwd: &str, revision: u64) -> String {
    format!(
        "hexu-ui-raster:{revision}:{}",
        resolve_image_uri(path, Some(cwd))
    )
}

fn raster_source_uri(uri: &str) -> &str {
    uri.strip_prefix("hexu-ui-raster:")
        .and_then(|uri| uri.split_once(':'))
        .map_or(uri, |(_, path)| path)
}

pub(crate) fn show_explorer_image(
    ui: &mut Ui,
    p: &Palette,
    path: &str,
    cwd: &str,
    revision: u64,
    width: f32,
    preview_bounds: Vec2,
) {
    let uri = explorer_image_uri(path, cwd, revision);
    let name = path.rsplit('/').next().unwrap_or(path);
    show_image(
        ui,
        p,
        uri,
        None,
        name,
        explorer_image_bounds(width),
        preview_bounds,
    );
}

/// Polls downscaled inline preview texture, pacing GPU uploads to at most 1 per frame.
fn poll_inline_raster(
    ctx: &egui::Context,
    uri: &str,
    bytes: Option<&Arc<[u8]>>,
    bounds: Vec2,
    scale: f32,
) -> InlineRasterPoll {
    if !is_inline_raster_candidate(uri, bytes) {
        return InlineRasterPoll::Fallback;
    }
    let loader = InlineRasterLoader::global();
    let ctx_id = preview_ctx_id(ctx);
    let (max_w, max_h) = preview_target_dims(bounds, scale);
    let key = InlinePreviewKey { ctx_id, uri: uri.to_owned(), max_w, max_h };
    let pass = ctx.cumulative_pass_nr();

    let to_upload: Option<(Vec2, Arc<egui::ColorImage>, usize)>;
    {
        let mut guard = loader.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(outcome) = guard.outcomes.get(uri) {
            return match outcome {
                PreviewOutcome::Fallback => InlineRasterPoll::Fallback,
                PreviewOutcome::Error(err) => InlineRasterPoll::Error(err.clone()),
            };
        }
        guard.clock += 1;
        let tick = guard.clock;
        let uploaded_this_pass = guard.last_upload_pass.get(&ctx_id) == Some(&pass);
        if let Some(entry) = guard.entries.get_mut(&key) {
            entry.touch(tick);
            match entry {
                InlinePreviewEntry::Uploaded { natural, handle, .. } => {
                    let natural = *natural;
                    let texture = SizedTexture::new(handle.id(), handle.resolution_vec2());
                    #[cfg(test)]
                    {
                        guard.hits += 1;
                    }
                    return InlineRasterPoll::Ready { texture, natural };
                }
                InlinePreviewEntry::Decoded { natural, image, bytes, .. } => {
                    let natural = *natural;
                    if uploaded_this_pass {
                        // Pace uploads to 1 preview per frame so simultaneous decodes never spike.
                        ctx.request_repaint();
                        return InlineRasterPoll::Pending { natural: Some(natural) };
                    }
                    to_upload = Some((natural, Arc::clone(image), *bytes));
                }
            }
            if to_upload.is_some() {
                guard.last_upload_pass.insert(ctx_id, pass);
            }
        } else {
            let natural = guard.natural_sizes.get(uri).copied();
            if !guard.pending_decodes.contains(&key)
                && let Some(worker) = loader.worker()
                && worker
                    .try_send(InlineRasterJob::Decode {
                        key: key.clone(),
                        bytes: bytes.cloned(),
                        speculative: false,
                        bounds,
                        scale,
                        ctx: ctx.clone(),
                    })
                    .is_ok()
            {
                guard.pending_decodes.insert(key.clone());
                #[cfg(feature = "bench")]
                PREVIEW_DECODES_QUEUED.update(|n| n + 1);
            }
            // While resizing/rescaling, reuse any already-uploaded size for this URI to avoid flicker.
            if let Some(InlinePreviewEntry::Uploaded { natural, handle, .. }) =
                guard.entries.iter().find_map(|(k, v)| {
                    (k.ctx_id == ctx_id && k.uri == uri && matches!(v, InlinePreviewEntry::Uploaded { .. }))
                        .then_some(v)
                })
            {
                let texture = SizedTexture::new(handle.id(), handle.resolution_vec2());
                return InlineRasterPoll::Ready { texture, natural: *natural };
            }
            return InlineRasterPoll::Pending { natural };
        }
    }

    if let Some((natural, image, bytes_len)) = to_upload {
        let name = format!("hexu-ui-preview:{uri}:{max_w}x{max_h}");
        let handle = ctx.load_texture(name, image, egui::TextureOptions::LINEAR);
        let texture = SizedTexture::new(handle.id(), handle.resolution_vec2());
        let mut guard = loader.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.clock += 1;
        let tick = guard.clock;
        guard.insert_entry(
            key,
            InlinePreviewEntry::Uploaded { natural, handle, bytes: bytes_len, last_used: tick },
        );
        return InlineRasterPoll::Ready { texture, natural };
    }
    InlineRasterPoll::Pending { natural: None }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum LightboxBackdrop {
    #[default]
    Dark,
    Checker,
    Light,
}

impl LightboxBackdrop {
    fn next(self) -> Self {
        match self {
            Self::Dark => Self::Checker,
            Self::Checker => Self::Light,
            Self::Light => Self::Dark,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Dark => "Dark",
            Self::Checker => "Checker",
            Self::Light => "Light",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct LightboxView {
    zoom: f32,
    pan: Vec2,
    backdrop: LightboxBackdrop,
    interacted: bool,
}

impl Default for LightboxView {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            pan: Vec2::ZERO,
            backdrop: LightboxBackdrop::Dark,
            interacted: false,
        }
    }
}

#[derive(Clone, Default)]
struct LightboxState {
    images: Arc<[LightboxImage]>,
    index: usize,
    return_focus: Option<Id>,
    view: LightboxView,
    opening_preview: Option<(egui::TextureHandle, Vec2)>,
}

struct LightboxImage {
    uri: String,
    title: String,
    bytes: Option<Arc<[u8]>>,
}

impl LightboxState {
    fn single(uri: String, title: String, bytes: Option<Arc<[u8]>>) -> Self {
        Self {
            images: Arc::from([LightboxImage { uri, title, bytes }]),
            index: 0,
            return_focus: None,
            view: LightboxView::default(),
            opening_preview: None,
        }
    }
}

/// Only the PNG bytes are shared with the viewer. The draft keeps its encoded message data.
pub fn preview_attachments(ctx: &egui::Context, images: &[crate::clipboard::PastedImage], index: usize, field: Id) {
    if index >= images.len() {
        return;
    }
    let images = images.iter().enumerate().map(|(i, image)| {
        let label = if images.len() == 1 {
            "Attachment".to_owned()
        } else {
            format!("Attachment {} of {}", i + 1, images.len())
        };
        LightboxImage {
            uri: image.uri.clone(),
            title: format!("{label} · {} × {}", image.width, image.height),
            bytes: Some(image.png_bytes.clone()),
        }
    }).collect();
    let gallery = LightboxState {
        images,
        index,
        return_focus: Some(field),
        view: LightboxView::default(),
        opening_preview: None,
    };
    ctx.memory_mut(|m| m.surrender_focus(field));
    ctx.data_mut(|d| d.insert_temp(lightbox_id(), gallery));
}

/// Opens a sent message's attached images in the lightbox gallery starting at `index`.
fn preview_user_images(
    ctx: &egui::Context,
    images: &[crate::state::UserImage],
    remote: &HashMap<String, crate::state::RemoteImageState>,
    index: usize,
    opening_preview: Option<(egui::TextureHandle, Vec2)>,
) {
    let mut gallery_images = Vec::with_capacity(images.len());
    let mut selected = 0usize;
    let total = images.len();
    for (i, img) in images.iter().enumerate() {
        let cached = remote.get(&img.path).and_then(|s| match s {
            crate::state::RemoteImageState::Loaded(bytes, _) => Some(bytes),
            _ => None,
        });
        let Some((uri, bytes)) = img.load_source(cached) else {
            continue;
        };
        if i == index {
            selected = gallery_images.len();
        }
        let name = img.display_name();
        let label = if total == 1 {
            name.to_owned()
        } else {
            format!("{name} · {} of {total}", i + 1)
        };
        let title = if img.width > 0 && img.height > 0 {
            format!("{label} · {} × {}", img.width, img.height)
        } else {
            label
        };
        gallery_images.push(LightboxImage { uri, title, bytes });
    }
    if gallery_images.is_empty() {
        return;
    }
    let gallery = LightboxState {
        index: selected.min(gallery_images.len().saturating_sub(1)),
        images: Arc::from(gallery_images),
        return_focus: None,
        view: LightboxView::default(),
        opening_preview,
    };
    ctx.data_mut(|d| d.insert_temp(lightbox_id(), gallery));
}

const MAX_LIGHTBOX_FILE_BYTES: u64 = 64 * 1024 * 1024;
const LIGHTBOX_OPEN_TICKET_KEY: &str = "hexu_ui_lightbox_open_ticket";
static NEXT_LIGHTBOX_OPEN_TICKET: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// Loads a local raster or SVG image off the UI thread and opens it in the lightbox.
/// Shows a crisp toast if the file does not exist or cannot be decoded.
pub fn open_image_file_async(ctx: &egui::Context, path: PathBuf) {
    let ticket = NEXT_LIGHTBOX_OPEN_TICKET.fetch_add(1, Relaxed);
    ctx.data_mut(|d| {
        d.insert_temp(Id::unique(LIGHTBOX_OPEN_TICKET_KEY), ticket);
    });
    let max_side = ctx.input(|i| i.max_texture_side as u32).clamp(1024, 16384);
    if let Some(worker) = InlineRasterLoader::global().worker()
        && worker
            .try_send(InlineRasterJob::OpenLightboxFile {
                ticket,
                path: path.clone(),
                ctx: ctx.clone(),
                max_side,
            })
            .is_ok()
    {
        return;
    }
    crate::browser::request_toast(
        ctx,
        crate::toast::Toast::failed("Could not open image")
            .detail(crate::display::home_relative(&path)),
    );
}

fn run_open_lightbox_file(ctx: &egui::Context, ticket: u64, path: &Path, max_side: u32) {
    use std::io::Read as _;

    let is_current = || {
        ctx.data(|d| d.get_temp::<u64>(Id::unique(LIGHTBOX_OPEN_TICKET_KEY))) == Some(ticket)
    };
    if !is_current() {
        return;
    }
    let display = crate::display::home_relative(path);
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("Image")
        .to_owned();
    let meta = match std::fs::metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            if is_current() {
                crate::browser::request_toast(
                    ctx,
                    crate::toast::Toast::warning("Image not found").detail(display),
                );
            }
            return;
        }
        Err(err) => {
            if is_current() {
                crate::browser::request_toast(
                    ctx,
                    crate::toast::Toast::failed("Could not open image")
                        .detail(format!("{display}: {err}")),
                );
            }
            return;
        }
    };
    if !meta.is_file() {
        if is_current() {
            crate::browser::request_toast(
                ctx,
                crate::toast::Toast::warning("Not an image file").detail(display),
            );
        }
        return;
    }
    if meta.len() > MAX_LIGHTBOX_FILE_BYTES {
        if is_current() {
            crate::browser::request_toast(
                ctx,
                crate::toast::Toast::warning("Image is too large to preview").detail(format!(
                    "{display} ({})",
                    crate::diff_cache::format_file_size(meta.len())
                )),
            );
        }
        return;
    }
    let mut raw = Vec::new();
    let read_result = std::fs::File::open(path)
        .and_then(|file| file.take(MAX_LIGHTBOX_FILE_BYTES + 1).read_to_end(&mut raw));
    if let Err(err) = read_result {
        if is_current() {
            crate::browser::request_toast(
                ctx,
                crate::toast::Toast::failed("Could not read image")
                    .detail(format!("{display}: {err}")),
            );
        }
        return;
    }
    if raw.len() as u64 > MAX_LIGHTBOX_FILE_BYTES {
        if is_current() {
            crate::browser::request_toast(
                ctx,
                crate::toast::Toast::warning("Image is too large to preview").detail(display),
            );
        }
        return;
    }

    let uri = crate::browser::path_to_file_url_no_io(path);
    let is_svg = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"));

    if is_svg {
        if std::str::from_utf8(&raw).is_err() {
            if is_current() {
                crate::browser::request_toast(
                    ctx,
                    crate::toast::Toast::failed("Could not open image")
                        .detail(format!("{name}: invalid SVG text")),
                );
            }
            return;
        }
        let plain_opts = resvg::usvg::Options::default();
        let tree = match resvg::usvg::Tree::from_data(&raw, &plain_opts) {
            Ok(tree) => tree,
            Err(err) => {
                if is_current() {
                    crate::browser::request_toast(
                        ctx,
                        crate::toast::Toast::failed("Could not open image")
                            .detail(format!("{name}: {err}")),
                    );
                }
                return;
            }
        };
        if !is_current() {
            return;
        }
        let size = tree.size();
        let title = if size.width() > 0.0 && size.height() > 0.0 {
            format!("{name} · SVG · {} × {}", size.width().round() as u32, size.height().round() as u32)
        } else {
            format!("{name} · SVG")
        };
        let bytes: Arc<[u8]> = Arc::from(raw);
        ctx.forget_image(&uri);
        let gallery = LightboxState::single(uri, title, Some(bytes));
        ctx.data_mut(|d| d.insert_temp(lightbox_id(), gallery));
        wake_preview_panes(ctx);
        return;
    }

    let reader = match image::ImageReader::new(std::io::Cursor::new(&raw)).with_guessed_format() {
        Ok(reader) => reader,
        Err(err) => {
            if is_current() {
                crate::browser::request_toast(
                    ctx,
                    crate::toast::Toast::failed("Could not open image")
                        .detail(format!("{name}: {err}")),
                );
            }
            return;
        }
    };
    let Some(format) = reader.format() else {
        if is_current() {
            crate::browser::request_toast(
                ctx,
                crate::toast::Toast::failed("Unsupported or invalid image").detail(name),
            );
        }
        return;
    };
    let mut reader = reader;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(max_side);
    limits.max_image_height = Some(max_side);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    let decoded = match reader.decode() {
        Ok(img) => img,
        Err(err) => {
            if is_current() {
                crate::browser::request_toast(
                    ctx,
                    crate::toast::Toast::failed("Could not decode image")
                        .detail(format!("{name}: {err}")),
                );
            }
            return;
        }
    };
    let (w, h) = (decoded.width(), decoded.height());
    if w == 0 || h == 0 {
        if is_current() {
            crate::browser::request_toast(
                ctx,
                crate::toast::Toast::failed("Could not open image")
                    .detail(format!("{name}: empty dimensions")),
            );
        }
        return;
    }
    if !is_current() {
        return;
    }

    let animated = is_animated_raster(format, &raw);
    let bytes: Arc<[u8]> = Arc::from(raw);
    let title = format!("{name} · {w} × {h}");
    ctx.forget_image(&uri);
    let mut gallery = LightboxState::single(uri.clone(), title, Some(Arc::clone(&bytes)));
    if !animated {
        let rgba = decoded.into_rgba8();
        let color_image = egui::ColorImage::from_rgba_unmultiplied(
            [w as usize, h as usize],
            rgba.as_raw(),
        );
        let handle = ctx.load_texture(
            format!("hexu-ui-lightbox:{uri}"),
            color_image,
            egui::TextureOptions::LINEAR,
        );
        lightbox_prefetch::insert_loaded(ctx, &uri, Some(&bytes), handle.clone());
        gallery.opening_preview = Some((handle, vec2(w as f32, h as f32)));
    }
    if !is_current() {
        return;
    }
    ctx.data_mut(|d| d.insert_temp(lightbox_id(), gallery));
    wake_preview_panes(ctx);
}

/// Opens a local raster or SVG file in the lightbox (loads off the UI thread).
#[allow(dead_code)]
pub fn open_image_file(ctx: &egui::Context, path: &Path) {
    open_image_file_async(ctx, path.to_path_buf());
}

/// Thumbnail dimensions for user message images in chat history.
pub fn user_image_tile_bounds(count: usize, max_width: f32) -> Vec2 {
    if count <= 1 {
        vec2(max_width.min(240.0).max(80.0), 160.0)
    } else {
        vec2(max_width.min(132.0).max(64.0), 88.0)
    }
}

/// Estimates the width needed by `show_user_images` inside a user message bubble (capped at `max_width`).
pub fn user_images_width(
    ui: &Ui,
    images: &[crate::state::UserImage],
    remote: &HashMap<String, crate::state::RemoteImageState>,
    max_width: f32,
) -> f32 {
    if images.is_empty() {
        return 0.0;
    }
    let bounds = user_image_tile_bounds(images.len(), max_width);
    let mut total = 0.0f32;
    for (idx, img) in images.iter().enumerate() {
        if idx > 0 {
            total += 8.0;
        }
        let cached = (!img.path.is_empty()).then(|| remote.get(&img.path)).flatten();
        let remote_bytes = match cached {
            Some(crate::state::RemoteImageState::Loaded(bytes, _)) => Some(bytes),
            _ => None,
        };
        let tile_w = if let Some((uri, _)) = img.load_source(remote_bytes) {
            let known = (img.width > 0 && img.height > 0)
                .then(|| vec2(img.width as f32, img.height as f32))
                .or_else(|| inline_raster_natural_size(&uri))
                .or_else(|| {
                    match ui.data(|d| d.get_temp::<PreviewGeometry>(Id::unique(("user_img_size", &uri)))) {
                        Some(PreviewGeometry::Image(s)) => Some(s),
                        _ => None,
                    }
                });
            match known {
                Some(size) => fit_within(size, bounds).x.max(48.0),
                None => bounds.x.min(112.0),
            }
        } else {
            bounds.x.min(112.0)
        };
        total += tile_w;
        if total >= max_width {
            return max_width;
        }
    }
    total.min(max_width)
}

/// Renders clickable image thumbnails for a user message inside its chat bubble.
/// Returns any remote daemon paths that need to be fetched.
pub fn show_user_images(
    ui: &mut Ui,
    p: &Palette,
    images: &[crate::state::UserImage],
    remote: &HashMap<String, crate::state::RemoteImageState>,
    max_width: f32,
) -> Vec<String> {
    let mut need_remote = Vec::new();
    if images.is_empty() {
        return need_remote;
    }
    let bounds = user_image_tile_bounds(images.len(), max_width);
    let preview_bounds = user_image_tile_bounds(images.len(), f32::INFINITY);
    let radius = CornerRadius::same(8);
    let mut open = None;

    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
        for (idx, img) in images.iter().enumerate() {
            let remote_state = (!img.path.is_empty()).then(|| remote.get(&img.path)).flatten();
            let remote_bytes = match remote_state {
                Some(crate::state::RemoteImageState::Loaded(bytes, _)) => Some(bytes),
                _ => None,
            };
            let source = img.load_source(remote_bytes);
            let name = img.display_name();

            let Some((uri, bytes)) = source else {
                // Needs remote download or unavailable on disk.
                let failed = match remote_state {
                    Some(crate::state::RemoteImageState::Failed(err)) => Some(err.as_str()),
                    Some(crate::state::RemoteImageState::Pending) => None,
                    _ if !img.path.is_empty() => {
                        need_remote.push(img.path.clone());
                        None
                    }
                    _ => Some("Image preview is unavailable"),
                };
                if let Some(err) = failed {
                    let label = ui.painter().layout_no_wrap(
                        name.to_owned(),
                        ui_font(Weight::Regular, 12.0),
                        p.foreground_muted,
                    );
                    let w = (label.size().x + 34.0).min(max_width);
                    let (rect, resp) = ui.allocate_exact_size(vec2(w, 28.0), Sense::hover());
                    ui.painter().rect(
                        rect,
                        CornerRadius::same(8),
                        p.surface3,
                        Stroke::new(1.0, p.border),
                        StrokeKind::Inside,
                    );
                    let cy = rect.center().y;
                    paint_icon(ui, Icon::ImageOff, pos2(rect.left() + 14.0, cy), 14.0, p.foreground_muted);
                    paint_truncated_text(
                        ui.painter(),
                        rect.left() + 26.0,
                        cy,
                        rect.width() - 34.0,
                        name,
                        ui_font(Weight::Regular, 12.0),
                        p.foreground_muted,
                    );
                    tooltip(resp, p, err, None);
                } else {
                    let placeholder = vec2(bounds.x.min(112.0), bounds.y.min(76.0));
                    let (rect, _) = ui.allocate_exact_size(placeholder, Sense::hover());
                    ui.painter().rect(
                        rect,
                        radius,
                        p.surface0,
                        Stroke::new(1.0, p.border),
                        StrokeKind::Inside,
                    );
                    paint_spinner(
                        ui.painter(),
                        rect.center(),
                        7.0,
                        p.foreground_muted,
                        ui.input(|i| i.time),
                    );
                    ui.ctx().request_repaint();
                }
                continue;
            };

            let known_size = (img.width > 0 && img.height > 0)
                .then(|| vec2(img.width as f32, img.height as f32));
            let size_id = Id::unique(("user_img_size", &uri));
            let image = image_source(uri.clone(), bytes.as_ref())
                .fit_to_exact_size(preview_bounds)
                .maintain_aspect_ratio(true)
                .corner_radius(radius);

            let (loaded, natural) =
                match poll_inline_raster(ui.ctx(), &uri, bytes.as_ref(), preview_bounds, ui.pixels_per_point()) {
                    InlineRasterPoll::Ready { texture, natural } => (Ok(TexturePoll::Ready { texture }), Some(natural)),
                    InlineRasterPoll::Pending { natural } => (Ok(TexturePoll::Pending { size: natural }), natural),
                    InlineRasterPoll::Error(error) => (Err(egui::load::LoadError::Loading(error)), None),
                    InlineRasterPoll::Fallback => (image.load_for_size(ui.ctx(), preview_bounds), None),
                };
            match loaded {
                Ok(TexturePoll::Ready { texture }) => {
                    let natural = natural.unwrap_or(texture.size);
                    ui.data_mut(|d| d.insert_temp(size_id, PreviewGeometry::Image(natural)));
                    let content = fit_within(natural, bounds);
                    let tile = vec2(content.x.max(48.0), content.y.max(48.0));
                    let (rect, resp) = ui.allocate_exact_size(tile, Sense::click());
                    let resp = resp.on_hover_cursor(CursorIcon::ZoomIn);
                    let active = resp.hovered() || resp.has_focus();
                    if ui.is_rect_visible(rect) {
                        ui.painter().rect_filled(rect, radius, p.surface0);
                        let img_rect = Rect::from_center_size(rect.center(), content)
                            .round_to_pixels(ui.pixels_per_point());
                        egui::widgets::paint_texture_at(
                            ui.painter(),
                            img_rect,
                            image.image_options(),
                            &texture,
                        );
                        ui.painter().rect_stroke(
                            rect,
                            radius,
                            if active {
                                Stroke::new(2.0, p.accent_bright)
                            } else {
                                Stroke::new(1.0, p.border_accent)
                            },
                            StrokeKind::Inside,
                        );
                    }
                    if resp.hovered() {
                        lightbox_prefetch::observe(&resp, &uri, bytes.as_ref(), natural, texture);
                    }
                    let tip = format!(
                        "{name} · {} · Click to view",
                        format_dimensions(natural, false)
                    );
                    resp.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), &tip)
                    });
                    if resp.clicked() {
                        let preview = inline_preview_handle(ui.ctx(), texture.id).map(|handle| (handle, natural));
                        open = Some((idx, preview));
                    }
                    image_menu(&resp, p, || copy_image(ui.ctx(), &uri, bytes.as_ref()));
                    tooltip(resp, p, &tip, None);
                }
                Ok(TexturePoll::Pending { size }) => {
                    let est = size
                        .or(known_size)
                        .or_else(|| match ui.data(|d| d.get_temp::<PreviewGeometry>(size_id)) {
                            Some(PreviewGeometry::Image(s)) => Some(s),
                            _ => None,
                        });
                    let tile = est.map_or(vec2(bounds.x.min(112.0), bounds.y.min(76.0)), |s| {
                        let c = fit_within(s, bounds);
                        vec2(c.x.max(48.0), c.y.max(48.0))
                    });
                    let (rect, _) = ui.allocate_exact_size(tile, Sense::hover());
                    if ui.is_rect_visible(rect) {
                        ui.painter().rect(
                            rect,
                            radius,
                            p.surface0,
                            Stroke::new(1.0, p.border),
                            StrokeKind::Inside,
                        );
                        paint_spinner(
                            ui.painter(),
                            rect.center(),
                            7.0,
                            p.foreground_muted,
                            ui.input(|i| i.time),
                        );
                    }
                    ui.ctx().request_repaint();
                }
                Err(error) => {
                    ui.data_mut(|d| d.insert_temp(size_id, PreviewGeometry::Error));
                    let label = ui.painter().layout_no_wrap(
                        name.to_owned(),
                        ui_font(Weight::Regular, 12.0),
                        p.foreground_muted,
                    );
                    let w = (label.size().x + 34.0).min(max_width);
                    let (rect, resp) = ui.allocate_exact_size(vec2(w, 28.0), Sense::hover());
                    ui.painter().rect(
                        rect,
                        CornerRadius::same(8),
                        p.surface3,
                        Stroke::new(1.0, p.border),
                        StrokeKind::Inside,
                    );
                    let cy = rect.center().y;
                    paint_icon(ui, Icon::ImageOff, pos2(rect.left() + 14.0, cy), 14.0, p.foreground_muted);
                    paint_truncated_text(
                        ui.painter(),
                        rect.left() + 26.0,
                        cy,
                        rect.width() - 34.0,
                        name,
                        ui_font(Weight::Regular, 12.0),
                        p.foreground_muted,
                    );
                    tooltip(resp, p, &error_text(&error), None);
                }
            }
        }
    });

    if let Some((idx, preview)) = open {
        preview_user_images(ui.ctx(), images, remote, idx, preview);
    }
    need_remote
}

#[derive(Clone)]
struct CachedSvg {
    uri: String,
    bytes: Arc<[u8]>,
}

fn lightbox_id() -> Id {
    Id::unique("hexu_image_lightbox")
}

fn hash_bytes(data: &[u8]) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    data.hash(&mut h);
    h.finish()
}

fn svg_cache() -> &'static Mutex<HashMap<u64, CachedSvg>> {
    static CACHE: OnceLock<Mutex<HashMap<u64, CachedSvg>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn html_cache() -> &'static Mutex<HashMap<u64, Arc<Mutex<CachedMarkdown>>>> {
    static CACHE: OnceLock<Mutex<HashMap<u64, Arc<Mutex<CachedMarkdown>>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn normalize_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(comp);
                }
            }
            other => out.push(other),
        }
    }
    out
}

/// Resolves an image `src` into a URI suitable for `egui::Image`.
///
/// - Preserves `http://`, `https://`, `file://`, `bytes://`, and `data:` URIs.
/// - Converts absolute local paths (`/foo/bar.png`) to `file:///foo/bar.png`.
/// - Resolves relative paths against `cwd` into `file://<cwd>/<path>`.
pub fn resolve_image_uri(src: &str, cwd: Option<&str>) -> String {
    let trimmed = src.trim();
    if trimmed.is_empty() {
        return String::new();
    }

    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("file://")
        || lower.starts_with("bytes://")
        || lower.starts_with("data:")
    {
        return trimmed.to_owned();
    }

    if let Some(rest) = trimmed.strip_prefix("~/")
        && let Ok(home) = std::env::var("HOME")
    {
        let joined = normalize_path(&Path::new(&home).join(rest));
        return format!("file://{}", joined.to_string_lossy());
    }

    let path = Path::new(trimmed);
    if path.is_absolute() {
        let norm = normalize_path(path);
        return format!("file://{}", norm.to_string_lossy());
    }

    if let Some(base) = cwd
        && !base.trim().is_empty()
    {
        let joined = normalize_path(&Path::new(base.trim()).join(path));
        return format!("file://{}", joined.to_string_lossy());
    }

    let norm = normalize_path(path);
    format!("file://{}", norm.to_string_lossy())
}

/// `size` scaled down to fit in `bounds`, never up.
fn fit_within(size: Vec2, bounds: Vec2) -> Vec2 {
    let scale = (bounds.x / size.x).min(bounds.y / size.y).min(1.0);
    (size * scale).round().max(Vec2::splat(1.0))
}

/// Scales `size` to fit in `bounds` while keeping aspect ratio, up or down.
fn fit_exact(size: Vec2, bounds: Vec2) -> Vec2 {
    if size.x <= 0.0 || size.y <= 0.0 || bounds.x <= 0.0 || bounds.y <= 0.0 {
        return Vec2::splat(1.0);
    }
    let scale = (bounds.x / size.x).min(bounds.y / size.y);
    (size * scale).round().max(Vec2::splat(1.0))
}

fn format_dimensions(size: Vec2, is_vector: bool) -> String {
    let w = size.x.round().max(1.0) as u32;
    let h = size.y.round().max(1.0) as u32;
    if is_vector {
        format!("SVG · {w} × {h}")
    } else {
        format!("{w} × {h}")
    }
}

fn local_file_path(uri: &str) -> Option<PathBuf> {
    crate::browser::parse_file_url(uri)
}

fn apply_lightbox_zoom(view: &mut LightboxView, factor: f32, anchor: Pos2, center: Pos2) {
    let old = view.zoom;
    let next = (old * factor).clamp(LIGHTBOX_MIN_ZOOM, LIGHTBOX_MAX_ZOOM);
    if (next - old).abs() <= f32::EPSILON {
        return;
    }
    let rel = anchor - center - view.pan;
    view.pan += rel * (1.0 - next / old);
    view.zoom = next;
    view.interacted = true;
}

fn set_lightbox_zoom_at(view: &mut LightboxView, target: f32, anchor: Pos2, center: Pos2) {
    if view.zoom <= f32::EPSILON {
        return;
    }
    let clamped = target.clamp(LIGHTBOX_MIN_ZOOM, LIGHTBOX_MAX_ZOOM);
    if (clamped - 1.0).abs() < 0.005 {
        view.zoom = 1.0;
        view.pan = Vec2::ZERO;
        view.interacted = true;
    } else {
        apply_lightbox_zoom(view, clamped / view.zoom, anchor, center);
    }
}

fn clamp_lightbox_pan(view: &mut LightboxView, scaled_size: Vec2, viewport_size: Vec2) {
    const EDGE_MARGIN: f32 = 32.0;
    if scaled_size.x <= viewport_size.x {
        view.pan.x = 0.0;
    } else {
        let max_x = (scaled_size.x - viewport_size.x) * 0.5 + EDGE_MARGIN;
        view.pan.x = view.pan.x.clamp(-max_x, max_x);
    }
    if scaled_size.y <= viewport_size.y {
        view.pan.y = 0.0;
    } else {
        let max_y = (scaled_size.y - viewport_size.y) * 0.5 + EDGE_MARGIN;
        view.pan.y = view.pan.y.clamp(-max_y, max_y);
    }
}

fn toggle_zoom_target(
    view: &LightboxView,
    base_size: Vec2,
    natural_size: Vec2,
    is_vector: bool,
) -> f32 {
    let native = if is_vector {
        1.0
    } else {
        (natural_size.x / base_size.x.max(1.0)).max(1.0)
    };
    let zoomed_in = if native > 1.05 { native } else { 2.0 };
    if (view.zoom - 1.0).abs() < 0.05 {
        zoomed_in
    } else {
        1.0
    }
}

fn display_scale_percent(
    view: &LightboxView,
    base_size: Vec2,
    natural_size: Vec2,
    is_vector: bool,
) -> f32 {
    if is_vector || natural_size.x <= 0.0 {
        (view.zoom * 100.0).round()
    } else {
        ((base_size.x * view.zoom / natural_size.x) * 100.0).round()
    }
}

fn minimap_viewport_rect(mini_img: Rect, image_rect: Rect, canvas: Rect) -> Rect {
    let u0 = ((canvas.left() - image_rect.left()) / image_rect.width().max(1.0)).clamp(0.0, 1.0);
    let u1 = ((canvas.right() - image_rect.left()) / image_rect.width().max(1.0)).clamp(0.0, 1.0);
    let v0 = ((canvas.top() - image_rect.top()) / image_rect.height().max(1.0)).clamp(0.0, 1.0);
    let v1 = ((canvas.bottom() - image_rect.top()) / image_rect.height().max(1.0)).clamp(0.0, 1.0);
    Rect::from_min_max(
        pos2(
            egui::lerp(mini_img.left()..=mini_img.right(), u0),
            egui::lerp(mini_img.top()..=mini_img.bottom(), v0),
        ),
        pos2(
            egui::lerp(mini_img.left()..=mini_img.right(), u1),
            egui::lerp(mini_img.top()..=mini_img.bottom(), v1),
        ),
    )
}

fn pan_for_minimap_pos(
    pos: Pos2,
    mini_img: Rect,
    scaled_size: Vec2,
    area_center: Pos2,
    canvas_center: Pos2,
) -> Vec2 {
    let nu = ((pos.x - mini_img.left()) / mini_img.width().max(1.0)).clamp(0.0, 1.0);
    let nv = ((pos.y - mini_img.top()) / mini_img.height().max(1.0)).clamp(0.0, 1.0);
    vec2(
        (canvas_center.x - area_center.x) + (0.5 - nu) * scaled_size.x,
        (canvas_center.y - area_center.y) + (0.5 - nv) * scaled_size.y,
    )
}

fn paint_checkerboard(painter: &egui::Painter, image_rect: Rect, clip: Rect) {
    const TILE: f32 = 16.0;
    let visible = image_rect.intersect(clip);
    if !visible.is_positive() {
        return;
    }
    let dark = Color32::from_rgb(38, 38, 42);
    let light = Color32::from_rgb(54, 54, 60);
    painter.rect_filled(visible, 0.0, dark);
    let col0 = ((visible.left() - image_rect.left()) / TILE).floor().max(0.0) as i32;
    let col1 = ((visible.right() - image_rect.left()) / TILE).ceil() as i32;
    let row0 = ((visible.top() - image_rect.top()) / TILE).floor().max(0.0) as i32;
    let row1 = ((visible.bottom() - image_rect.top()) / TILE).ceil() as i32;
    for row in row0..row1 {
        let y0 = (image_rect.top() + row as f32 * TILE).max(visible.top());
        let y1 = (image_rect.top() + (row + 1) as f32 * TILE).min(visible.bottom());
        if y1 <= y0 {
            continue;
        }
        for col in col0..col1 {
            if (row + col) & 1 != 0 {
                continue;
            }
            let x0 = (image_rect.left() + col as f32 * TILE).max(visible.left());
            let x1 = (image_rect.left() + (col + 1) as f32 * TILE).min(visible.right());
            if x1 > x0 {
                painter.rect_filled(Rect::from_min_max(pos2(x0, y0), pos2(x1, y1)), 0.0, light);
            }
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct DaemonImages<'a> {
    pub cache: &'a HashMap<String, crate::state::RemoteImageState>,
    pub requests: &'a std::cell::RefCell<Vec<String>>,
}

type ImageSource<'a> = Result<(String, Option<Arc<[u8]>>), Option<&'a str>>;
type InlineData = Arc<OnceLock<Result<Arc<[u8]>, &'static str>>>;

fn inline_data(ctx: &egui::Context, src: &str) -> ImageSource<'static> {
    let Some((mime, data)) = src.split_once(";base64,") else {
        return Err(Some("Expected a base64 image"));
    };
    const MAX_ENCODED: usize = (16 * 1024 * 1024usize).div_ceil(3) * 4;
    if data.len() > MAX_ENCODED {
        return Err(Some("Image exceeds 16 MiB"));
    }
    let key = hash_bytes(src.as_bytes());
    let id = Id::unique("inline_data_images");
    let entry = ctx.data_mut(|d| -> Result<InlineData, Option<&str>> {
        let cache = d.get_temp_mut_or_default::<VecDeque<(u64, InlineData)>>(id);
        if let Some((_, result)) = cache.iter().find(|(k, _)| *k == key) {
            return Ok(result.clone());
        }
        let result = InlineData::default();
        let worker = InlineRasterLoader::global().worker().ok_or(Some("Image worker unavailable"))?;
        worker.try_send(InlineRasterJob::Base64 {
            data: data.to_owned(),
            result: result.clone(),
            ctx: ctx.clone(),
        }).map_err(|_| None)?;
        if cache.len() >= 16 {
            cache.pop_front();
        }
        cache.push_back((key, result.clone()));
        Ok(result)
    })?;
    let ext = mime.strip_prefix("data:image/").unwrap_or("png").trim_end_matches("+xml");
    match entry.get() {
        Some(Ok(bytes)) => Ok((format!("bytes://inline-{key:x}.{ext}"), Some(bytes.clone()))),
        Some(Err(error)) => Err(Some(error)),
        None => Err(None),
    }
}

impl<'a> DaemonImages<'a> {
    fn source(self, ctx: &egui::Context, src: &str, cwd: Option<&str>) -> ImageSource<'a> {
        use crate::state::RemoteImageState;
        if src.starts_with("data:image/") {
            return inline_data(ctx, src);
        }
        // Daemon paths can use a different platform's separators.
        let src = src.trim();
        let drive = |s: &str| s.as_bytes().get(1) == Some(&b':');
        let uri = if drive(src) || src.starts_with("~/") {
            format!("file://{src}")
        } else {
            resolve_image_uri(src, cwd)
        };
        let Some(raw) = uri.strip_prefix("file://") else {
            return Ok((uri, None));
        };
        let raw = raw.strip_prefix('/').filter(|p| drive(p)).unwrap_or(raw);
        let path = crate::wayland_dnd::percent_decode(raw);
        let path = if drive(&path) { path.replace('\\', "/") } else { path };
        match self.cache.get(&path) {
            Some(RemoteImageState::Loaded(bytes, revision)) => {
                let ext = path.rsplit_once('.').map_or("png", |(_, ext)| ext);
                Ok((format!("bytes://timeline-{revision}.{ext}"), Some(bytes.clone())))
            }
            Some(RemoteImageState::Failed(err)) => Err(Some(err)),
            Some(RemoteImageState::Pending) => Err(None),
            None => {
                self.requests.borrow_mut().push(path);
                Err(None)
            }
        }
    }
}

// The window bounds cover every chat width as the docks slide in and out of Zen.
pub(crate) fn chat_preview_bounds(ctx: &egui::Context) -> Vec2 {
    vec2(ctx.viewport_rect().width().max(64.0), MAX_INLINE_IMAGE_HEIGHT)
}

/// Prefetches downscaled previews for inline images in an offscreen markdown row near the viewport.
pub fn prefetch_markdown_images(
    ctx: &egui::Context,
    md: &CachedMarkdown,
    cwd: Option<&str>,
    images: DaemonImages<'_>,
    scale: f32,
) {
    for src in md.image_sources() {
        prefetch_markdown_image(ctx, src, cwd, images, scale);
    }
}

/// Returns whether the source still needs bytes before it can be sent to the preview worker.
fn prefetch_markdown_image(
    ctx: &egui::Context,
    src: &str,
    cwd: Option<&str>,
    images: DaemonImages<'_>,
    scale: f32,
) -> bool {
    match images.source(ctx, src, cwd) {
        Ok((uri, bytes)) if !uri.is_empty() => {
            prefetch_inline_raster(ctx, &uri, bytes.as_ref(), chat_preview_bounds(ctx), scale, true);
            false
        }
        Err(None) => true,
        _ => false,
    }
}

pub(crate) const TAB_PREFETCH_IMAGES: usize = 8;
pub(crate) const TAB_PREFETCH_MARKDOWN_BYTES: usize = 64 * 1024;

pub(crate) enum TabImageInput {
    Markdown { text: String, cache_user_doc: bool },
    Image(TabImage),
}

pub(crate) enum TabImage {
    Markdown(String),
    Attachment(crate::state::UserImage, usize),
}

pub(crate) struct TabImages {
    pub images: Vec<TabImage>,
    pub user_docs: Vec<CachedMarkdown>,
}

fn collect_tab_images(inputs: Vec<TabImageInput>) -> TabImages {
    let mut images = Vec::new();
    let mut user_docs = Vec::new();
    for input in inputs {
        match input {
            TabImageInput::Image(image) => images.push(image),
            TabImageInput::Markdown { text, cache_user_doc } => {
                let md = CachedMarkdown::from_text(text);
                images.extend(md.image_sources().take(TAB_PREFETCH_IMAGES - images.len())
                    .map(|src| TabImage::Markdown(src.to_owned())));
                if cache_user_doc {
                    user_docs.push(md);
                }
            }
        }
        if images.len() == TAB_PREFETCH_IMAGES {
            break;
        }
    }
    TabImages { images, user_docs }
}

#[cfg(test)]
pub(crate) fn hold_tab_image_worker() -> crossbeam_channel::Receiver<()> {
    let (done, wait) = crossbeam_channel::bounded(0);
    let worker = InlineRasterLoader::global().worker().unwrap();
    worker.send(InlineRasterJob::TestBarrier(done)).unwrap();
    wait
}

#[cfg(any(test, feature = "bench"))]
pub(crate) fn wait_for_tab_image_worker() {
    let (done, wait) = crossbeam_channel::bounded(0);
    #[cfg(test)]
    let job = InlineRasterJob::TestBarrier(done);
    #[cfg(not(test))]
    let job = InlineRasterJob::BenchBarrier(done);
    InlineRasterLoader::global().worker().unwrap().send(job).unwrap();
    wait.recv().unwrap();
}

#[cfg(any(test, feature = "bench"))]
pub(crate) fn tab_preview_natural(ctx: &egui::Context, uri: &str, attachment_count: Option<usize>) -> Option<Vec2> {
    let bounds = attachment_count.map_or_else(
        || chat_preview_bounds(ctx),
        |count| user_image_tile_bounds(count, f32::INFINITY),
    );
    let ctx_id = preview_ctx_id(ctx);
    let (max_w, max_h) = preview_target_dims(bounds, ctx.pixels_per_point());
    let key = InlinePreviewKey { ctx_id, uri: uri.to_owned(), max_w, max_h };
    let loader = InlineRasterLoader::global();
    let state = loader.state.lock().unwrap();
    match state.entries.get(&key) {
        Some(InlinePreviewEntry::Decoded { natural, .. } | InlinePreviewEntry::Uploaded { natural, .. }) => Some(*natural),
        None => None,
    }
}

pub(crate) fn wake_tab_prefetch(ctx: &egui::Context) {
    use crate::pane::Pane;
    crate::pane::wake_panes(ctx, &[Pane::Chrome, Pane::Tabs, Pane::Sidebar]);
}

pub(crate) fn prepare_tab_images(
    ctx: &egui::Context,
    inputs: Vec<TabImageInput>,
) -> Option<crossbeam_channel::Receiver<TabImages>> {
    let (tx, rx) = crossbeam_channel::bounded(1);
    InlineRasterLoader::global().worker()?.try_send(InlineRasterJob::TabImages {
        inputs, result: tx, ctx: ctx.clone(),
    }).ok()?;
    Some(rx)
}

impl TabImage {
    /// A pending daemon or base64 source stays in the batch until its bytes arrive.
    pub(crate) fn prefetch(
        &self,
        ctx: &egui::Context,
        cwd: Option<&str>,
        remote: DaemonImages<'_>,
        scale: f32,
    ) -> bool {
        match self {
            Self::Markdown(src) => prefetch_markdown_image(ctx, src, cwd, remote, scale),
            Self::Attachment(image, count) => {
                use crate::state::RemoteImageState;
                let cached = remote.cache.get(&image.path);
                let bytes = match cached {
                    Some(RemoteImageState::Loaded(bytes, _)) => Some(bytes),
                    _ => None,
                };
                if let Some((uri, bytes)) = image.load_source(bytes) {
                    let bounds = user_image_tile_bounds(*count, f32::INFINITY);
                    prefetch_inline_raster(ctx, &uri, bytes.as_ref(), bounds, scale, true);
                    return false;
                }
                if !image.path.is_empty() && cached.is_none() {
                    remote.requests.borrow_mut().push(image.path.clone());
                }
                !image.path.is_empty() && matches!(cached, None | Some(RemoteImageState::Pending))
            }
        }
    }
}

const MISSING_IMAGE_HEIGHT: f32 = 44.0;

/// The row in the place of an image that could not be loaded, with the reason as its tooltip.
fn show_missing_image(ui: &mut Ui, p: &Palette, title: &str, reason: &str, width: f32) {
    let (rect, resp) = ui.allocate_exact_size(vec2(width, MISSING_IMAGE_HEIGHT), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    ui.painter().rect(rect, 8.0, p.surface1, Stroke::new(1.0, p.border), StrokeKind::Inside);
    let cy = rect.center().y;
    paint_icon(ui, Icon::ImageOff, pos2(rect.left() + 20.0, cy), 16.0, p.foreground_muted);
    let text = format!("Could not load {title}");
    let font = ui_font(Weight::Regular, 13.0);
    paint_truncated_text(ui.painter(), rect.left() + 36.0, cy, rect.width() - 48.0, &text, font, p.foreground_muted);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &text));
    tooltip(resp, p, reason, None);
}

/// Shows an image at its own size or smaller, with `alt` as its caption unless that says no more
/// than "image". A click opens it in the lightbox.
pub fn show_inline_image(
    ui: &mut Ui,
    alt: &str,
    src: &str,
    cwd: Option<&str>,
    p: &Palette,
    max_width: f32,
    images: Option<DaemonImages<'_>>,
) {
    let alt = if alt.trim().eq_ignore_ascii_case("image") { "" } else { alt };
    let name = match src.rsplit('/').next() {
        Some(name) if !src.starts_with("data:") => name,
        _ => "Image",
    };
    let title = if alt.is_empty() { name } else { alt };
    let bounds = vec2(max_width.max(64.0), MAX_INLINE_IMAGE_HEIGHT);
    let (uri, bytes) = match images {
        None => (resolve_image_uri(src, cwd), None),
        Some(images) => match images.source(ui.ctx(), src, cwd) {
            Ok(source) => source,
            Err(None) => {
                ui.allocate_space(vec2(bounds.x.min(320.0), 160.0));
                return;
            }
            Err(Some(error)) => {
                show_missing_image(ui, p, title, error, bounds.x);
                return;
            }
        },
    };
    if uri.is_empty() {
        return;
    }
    let preview_bounds = images.map_or(bounds, |_| chat_preview_bounds(ui.ctx()));
    show_image(ui, p, uri, bytes.as_ref(), title, bounds, preview_bounds);
    if !alt.is_empty() {
        ui.add_space(6.0);
        let caption = egui::RichText::new(alt)
            .font(ui_font(Weight::Regular, 12.0))
            .color(p.foreground_muted);
        ui.add(egui::Label::new(caption).selectable(false));
    }
}

fn image_source(uri: String, bytes: Option<&Arc<[u8]>>) -> egui::Image<'static> {
    match bytes {
        Some(bytes) => egui::Image::from_bytes(
            Cow::Owned(uri),
            egui::load::Bytes::Shared(Arc::clone(bytes)),
        ),
        None => egui::Image::new(uri),
    }
}

#[derive(Clone, Copy)]
enum PreviewGeometry {
    Image(Vec2),
    Error,
}

pub(crate) fn show_board_thumbnail(ui: &mut Ui, p: &Palette, path: &Path, name: &str, bounds: Vec2) {
    let uri = format!("file://{}", path.display());
    show_image(ui, p, uri, None, name, bounds, BOARD_THUMBNAIL_BOUNDS);
}

/// Paints the image in `bounds` using a texture sized for `preview_bounds`.
fn show_image(
    ui: &mut Ui,
    p: &Palette,
    uri: String,
    bytes: Option<&Arc<[u8]>>,
    title: &str,
    bounds: Vec2,
    preview_bounds: Vec2,
) {
    let size_id = Id::unique(("inline_image_size", &uri));
    let top = ui.cursor().top();
    let clip = ui.clip_rect();
    let scale = ui.pixels_per_point();
    let placeholder = vec2(bounds.x.min(320.0), bounds.y.min(160.0));
    // Reserve space without decoding/uploading textures far offscreen.
    if top + bounds.y < clip.top() - 80.0 || top > clip.bottom() + 80.0 {
        let near = top + bounds.y >= clip.top() - INLINE_PREVIEW_PREFETCH_MARGIN
            && top <= clip.bottom() + INLINE_PREVIEW_PREFETCH_MARGIN;
        // For local files, probe dimensions off-thread (and prefetch previews when near viewport)
        // so scrolling into view never stalls on full-res uploads or jumps layout height.
        let probed = if bytes.is_none() || near {
            prefetch_inline_raster(ui.ctx(), &uri, bytes, preview_bounds, scale, near && bytes.is_none())
        } else {
            inline_raster_natural_size(&uri)
        };
        let size = probed
            .map(|natural| {
                ui.data_mut(|d| d.insert_temp(size_id, PreviewGeometry::Image(natural)));
                fit_within(natural, bounds)
            })
            .unwrap_or_else(|| match ui.data(|d| d.get_temp::<PreviewGeometry>(size_id)) {
                Some(PreviewGeometry::Image(size)) => fit_within(size, bounds),
                Some(PreviewGeometry::Error) => vec2(bounds.x, MISSING_IMAGE_HEIGHT),
                None => placeholder,
            });
        ui.allocate_space(size);
        return;
    }
    let radius = CornerRadius::same(8);
    let image_options = egui::ImageOptions {
        corner_radius: radius,
        ..Default::default()
    };
    let (texture, natural_size) = match poll_inline_raster(ui.ctx(), &uri, bytes, preview_bounds, scale) {
        InlineRasterPoll::Ready { texture, natural } => (texture, natural),
        InlineRasterPoll::Pending { natural } => {
            if let Some(natural) = natural {
                ui.data_mut(|d| d.insert_temp(size_id, PreviewGeometry::Image(natural)));
            }
            let known = natural.or_else(|| match ui.data(|d| d.get_temp::<PreviewGeometry>(size_id)) {
                Some(PreviewGeometry::Image(s)) => Some(s),
                _ => None,
            });
            let size = known.map_or(placeholder, |s| fit_within(s, bounds));
            let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
            if !ui.is_rect_visible(rect) {
                return;
            }
            ui.painter().rect_filled(rect, radius, p.surface1);
            let time = ui.input(|i| i.time);
            paint_spinner(ui.painter(), rect.center(), 8.0, p.foreground_muted, time);
            return;
        }
        InlineRasterPoll::Error(err) => {
            ui.data_mut(|d| d.insert_temp(size_id, PreviewGeometry::Error));
            show_missing_image(ui, p, title, &err, bounds.x);
            return;
        }
        InlineRasterPoll::Fallback => {
            let image = image_source(raster_source_uri(&uri).to_owned(), bytes)
                .fit_to_exact_size(preview_bounds)
                .maintain_aspect_ratio(true)
                .corner_radius(radius);
            match image.load_for_size(ui.ctx(), preview_bounds) {
                Ok(TexturePoll::Ready { texture }) => (texture, texture.size),
                Ok(TexturePoll::Pending { size }) => {
                    let size = size.map_or(placeholder, |s| fit_within(s, bounds));
                    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
                    if !ui.is_rect_visible(rect) {
                        return;
                    }
                    ui.painter().rect_filled(rect, radius, p.surface1);
                    let time = ui.input(|i| i.time);
                    paint_spinner(ui.painter(), rect.center(), 8.0, p.foreground_muted, time);
                    ui.ctx().request_repaint();
                    return;
                }
                Err(error) => {
                    ui.data_mut(|d| d.insert_temp(size_id, PreviewGeometry::Error));
                    show_missing_image(ui, p, title, &error_text(&error), bounds.x);
                    return;
                }
            }
        }
    };
    ui.data_mut(|d| d.insert_temp(size_id, PreviewGeometry::Image(natural_size)));
    let size = fit_within(natural_size, bounds);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    if !ui.is_rect_visible(rect) {
        return;
    }
    egui::widgets::paint_texture_at(
        ui.painter(),
        rect.round_to_pixels(scale),
        &image_options,
        &texture,
    );
    ui.painter().rect_stroke(
        rect,
        radius,
        Stroke::new(1.0, p.border),
        StrokeKind::Inside,
    );
    image_menu(&resp, p, || copy_image(ui.ctx(), raster_source_uri(&uri), bytes));

    // Floating hover overlay: quick copy/expand controls and natural resolution badge.
    let copy_id = resp.id.with("inline_copy");
    let (now, since_scroll) = ui.input(|i| (i.time, i.time_since_last_scroll()));
    let recently_copied = ui
        .data(|d| d.get_temp::<f64>(copy_id.with("copied_at")))
        .is_some_and(|at| now - at < 1.5);
    if recently_copied {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(250));
    }
    crate::pane::zone(rect);
    let pointer_over = ui.rect_contains_pointer(rect);
    if pointer_over {
        lightbox_prefetch::observe(&resp, &uri, bytes, natural_size, texture);
    }
    // Avoid firing fade-in/out row repaints on every image swept past the pointer while scrolling.
    const OVERLAY_SCROLL_QUIET_SECS: f32 = 0.12;
    let scrolling_recently = since_scroll < OVERLAY_SCROLL_QUIET_SECS;
    if pointer_over && scrolling_recently && !recently_copied {
        ui.ctx().request_repaint_after(std::time::Duration::from_secs_f32(
            (OVERLAY_SCROLL_QUIET_SECS - since_scroll).max(0.01),
        ));
    }
    let show_overlay = recently_copied || (pointer_over && !scrolling_recently);
    let overlay = if crate::motion::effect(crate::motion::Effect::StatusMotion) {
        ui.ctx().animate_bool_with_time(
            resp.id.with("inline_overlay"),
            show_overlay,
            0.12,
        )
    } else if show_overlay {
        1.0
    } else {
        0.0
    };

    let mut copy_clicked = false;
    let mut expand_clicked = false;
    let mut over_overlay_button = false;

    if overlay > 0.01 && rect.width() >= 96.0 && rect.height() >= 48.0 {
        let pill_bg = Color32::from_rgba_unmultiplied(16, 16, 20, (206.0 * overlay).round() as u8);
        let pill_border =
            Color32::from_rgba_unmultiplied(255, 255, 255, (38.0 * overlay).round() as u8);
        let icon_fg =
            Color32::from_rgba_unmultiplied(244, 244, 248, (242.0 * overlay).round() as u8);
        let hover_bg =
            Color32::from_rgba_unmultiplied(255, 255, 255, (30.0 * overlay).round() as u8);

        let pill_size = vec2(58.0, 28.0);
        let pill_rect = Rect::from_min_size(
            pos2(rect.right() - 8.0 - pill_size.x, rect.top() + 8.0).round(),
            pill_size,
        );
        ui.painter().rect(
            pill_rect,
            CornerRadius::same(7),
            pill_bg,
            Stroke::new(1.0, pill_border),
            StrokeKind::Inside,
        );

        let copy_rect =
            Rect::from_min_size(pill_rect.min + vec2(3.0, 2.0), vec2(24.0, 24.0));
        let expand_rect =
            Rect::from_min_size(pos2(copy_rect.right() + 4.0, copy_rect.top()), vec2(24.0, 24.0));

        let copy_resp = ui.interact(copy_rect, copy_id, Sense::click());
        if copy_resp.hovered() {
            over_overlay_button = true;
            ui.painter()
                .rect_filled(copy_rect, CornerRadius::same(5), hover_bg);
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        let (copy_glyph, copy_color, copy_tip) = if recently_copied {
            (
                Icon::Check,
                Color32::from_rgba_unmultiplied(74, 222, 128, (255.0 * overlay).round() as u8),
                "Copied",
            )
        } else {
            (Icon::Copy, icon_fg, "Copy image")
        };
        paint_icon(ui, copy_glyph, copy_rect.center(), 13.0, copy_color);
        if tooltip(copy_resp, p, copy_tip, None).clicked() {
            copy_clicked = true;
            if copy_image(ui.ctx(), raster_source_uri(&uri), bytes) {
                mark_copied(ui, copy_id);
            } else {
                ui.data_mut(|d| d.insert_temp(notice_id(), "Could not copy the image"));
            }
        }

        let expand_resp = ui.interact(expand_rect, resp.id.with("inline_expand"), Sense::click());
        if expand_resp.hovered() {
            over_overlay_button = true;
            ui.painter()
                .rect_filled(expand_rect, CornerRadius::same(5), hover_bg);
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        paint_icon(ui, Icon::Maximize2, expand_rect.center(), 13.0, icon_fg);
        if tooltip(expand_resp, p, "Open full size", None).clicked() {
            expand_clicked = true;
        }

        if rect.width() >= 150.0 && rect.height() >= 72.0 {
            let is_vector = uri.to_ascii_lowercase().ends_with(".svg");
            let dims = format_dimensions(natural_size, is_vector);
            let font = ui_font(Weight::Medium, 11.0);
            let galley = cached_no_wrap_galley(ui.painter(), &dims, font, icon_fg);
            let badge_size = vec2(galley.size().x + 14.0, 22.0).round();
            let badge_rect = Rect::from_min_size(
                pos2(rect.left() + 8.0, rect.bottom() - 8.0 - badge_size.y).round(),
                badge_size,
            );
            ui.painter().rect(
                badge_rect,
                CornerRadius::same(6),
                pill_bg,
                Stroke::new(1.0, pill_border),
                StrokeKind::Inside,
            );
            ui.painter().galley(
                pos2(
                    badge_rect.left() + 7.0,
                    (badge_rect.center().y - galley.size().y * 0.5).round(),
                ),
                galley,
                icon_fg,
            );
        }
    }

    if !copy_clicked && (expand_clicked || resp.clicked()) {
        if bytes.is_none() {
            remember(LIGHTBOX_KEY, (raster_source_uri(&uri), title));
        }
        let mut lightbox = LightboxState::single(
            raster_source_uri(&uri).to_owned(),
            title.to_owned(),
            bytes.cloned(),
        );
        lightbox.opening_preview =
            inline_preview_handle(ui.ctx(), texture.id).map(|handle| (handle, natural_size));
        ui.data_mut(|d| d.insert_temp(lightbox_id(), lightbox));
    }
    if !over_overlay_button {
        let resp = resp.on_hover_cursor(CursorIcon::ZoomIn);
        // Guard on hover and scroll settle so scrolling images never schedule tooltip repaints;
        // once scroll settles (`OVERLAY_SCROLL_QUIET_SECS`), the scheduled wake re-enables tooltips.
        if resp.contains_pointer() && !scrolling_recently {
        // The image can be taller than the window, so the hint follows the pointer.
            resp.on_hover_ui_at_pointer(|ui| {
                tooltip_text(ui, p, "Open full size", None);
            });
        }
    }
}

/// Image context menu. `copy` reports whether the clipboard write succeeded.
pub fn image_menu(resp: &egui::Response, p: &Palette, copy: impl FnOnce() -> bool) {
    context_menu(resp, |ui| {
        let row = MenuRow { icon: Some(Icon::Copy), label: "Copy image", ..Default::default() };
        if menu_row(ui, p, row).clicked() {
            let notice = if copy() { "Image copied" } else { "Could not copy the image" };
            ui.data_mut(|d| d.insert_temp(notice_id(), notice));
        }
    });
}

fn notice_id() -> Id {
    Id::unique("hexu_image_notice")
}

/// What an image menu has to say since the last call.
pub fn take_notice(ctx: &egui::Context) -> Option<&'static str> {
    ctx.data_mut(|d| d.remove_temp(notice_id()))
}

/// Whether the image lightbox covers the window.
pub fn is_lightbox_open(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp::<LightboxState>(lightbox_id()).is_some())
        || recall::<(String, String)>(LIGHTBOX_KEY).is_some()
}

#[cfg(test)]
pub(crate) fn lightbox_zoom(ctx: &egui::Context) -> Option<f32> {
    ctx.data(|d| d.get_temp::<LightboxState>(lightbox_id()).map(|g| g.view.zoom))
}

/// Draws the open lightbox, if any. Supports cursor-anchored zoom, drag/keyboard pan,
/// 1:1 inspection, backdrop switching (dark/checker/light), gallery navigation, and an interactive
/// minimap when zoomed.
pub fn show_lightbox_if_open(ctx: &egui::Context, app: &Palette) {
    const BAR_HEIGHT: f32 = 48.0;
    const PITCH: f32 = 34.0;
    const GROUP_GAP: f32 = 8.0;

    let id = lightbox_id();
    let restored = || {
        let (uri, title) = recall(LIGHTBOX_KEY)?;
        Some(LightboxState::single(uri, title, None))
    };
    let gallery = ctx.data(|d| d.get_temp::<LightboxState>(id)).or_else(restored);
    lightbox_prefetch::prune_hover(ctx, gallery.is_some());
    let Some(mut gallery) = gallery else {
        return;
    };
    if gallery.images.is_empty() {
        return;
    }
    gallery.index = gallery.index.min(gallery.images.len() - 1);

    // The backdrop is dark in every theme, so the top bar controls are too.
    let p = Palette::for_theme(ThemeKind::PureBlack);
    let menu_open = egui::Popup::is_any_open(ctx);
    let mut close =
        !menu_open && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
    let count = gallery.images.len();
    let mut step: isize = 0;
    let mut key_zoom: Option<f32> = None;
    let mut key_reset = false;
    let mut key_toggle_1_1 = false;
    let mut key_cycle_backdrop = false;
    let mut key_copy = false;
    let mut key_open_external = false;
    let mut key_pan = Vec2::ZERO;
    let is_zoomed = gallery.view.zoom > 1.01;

    if !menu_open {
        ctx.input_mut(|i| {
            for mods in [Modifiers::NONE, Modifiers::SHIFT, Modifiers::COMMAND] {
                if i.consume_key(mods, Key::Plus) || i.consume_key(mods, Key::Equals) {
                    key_zoom = Some(1.25);
                } else if i.consume_key(mods, Key::Minus) {
                    key_zoom = Some(0.8);
                } else if i.consume_key(mods, Key::Num0) {
                    key_reset = true;
                }
            }
            if i.consume_key(Modifiers::NONE, Key::Num1) {
                key_toggle_1_1 = true;
            }
            if i.consume_key(Modifiers::NONE, Key::B) {
                key_cycle_backdrop = true;
            }
            if i.consume_key(Modifiers::NONE, Key::C) || i.consume_key(Modifiers::COMMAND, Key::C) {
                key_copy = true;
            }
            if i.consume_key(Modifiers::NONE, Key::O) {
                key_open_external = true;
            }
            if count > 1 && !is_zoomed {
                if i.consume_key(Modifiers::NONE, Key::ArrowRight) {
                    step = 1;
                } else if i.consume_key(Modifiers::NONE, Key::ArrowLeft) {
                    step = -1;
                }
            } else {
                for (mods, step_px) in [(Modifiers::NONE, 64.0), (Modifiers::SHIFT, 160.0)] {
                    if i.consume_key(mods, Key::ArrowLeft) {
                        key_pan.x += step_px;
                    }
                    if i.consume_key(mods, Key::ArrowRight) {
                        key_pan.x -= step_px;
                    }
                    if i.consume_key(mods, Key::ArrowUp) {
                        key_pan.y += step_px;
                    }
                    if i.consume_key(mods, Key::ArrowDown) {
                        key_pan.y -= step_px;
                    }
                }
            }
        });
    }

    if key_cycle_backdrop {
        gallery.view.backdrop = gallery.view.backdrop.next();
        gallery.view.interacted = true;
    }

    let uri = gallery.images[gallery.index].uri.clone();
    let title = gallery.images[gallery.index].title.clone();
    let bytes = gallery.images[gallery.index].bytes.clone();
    let local_path = local_file_path(&uri);
    if key_open_external
        && let Some(path) = local_path.as_deref()
        && let Err(err) = crate::browser::open_external_file(path)
    {
        log::warn!("failed to open image externally: {err}");
    }

    let screen = ctx.viewport_rect();
    let bar = Rect::from_min_size(screen.min, vec2(screen.width(), BAR_HEIGHT));
    let canvas = Rect::from_min_max(pos2(screen.left(), bar.bottom()), screen.max);
    let area = canvas.shrink2(vec2(24.0, 20.0));
    let is_vector = uri.to_ascii_lowercase().ends_with(".svg");

    let raster_scale = if is_vector {
        if gallery.view.zoom > 2.5 {
            4.0
        } else if gallery.view.zoom > 1.25 {
            2.0
        } else {
            1.0
        }
    } else {
        1.0
    };
    let loaded = if let Some(texture) = lightbox_prefetch::load(ctx, &uri, bytes.as_ref()) {
        Ok(texture)
    } else {
        let loaded = image_source(uri.clone(), bytes.as_ref()).load_for_size(ctx, area.size() * raster_scale);
        if let Ok(TexturePoll::Ready { texture }) = &loaded {
            lightbox_prefetch::remember_loaded(ctx, &uri, bytes.as_ref(), texture.size);
        }
        loaded
    };
    let ready_texture = match &loaded {
        Ok(TexturePoll::Ready { texture }) => {
            gallery.opening_preview = None;
            Some(*texture)
        }
        Ok(TexturePoll::Pending { .. }) => gallery.opening_preview.as_ref()
            .map(|(handle, natural)| SizedTexture::new(handle.id(), *natural)),
        Err(_) => {
            gallery.opening_preview = None;
            None
        }
    };
    let base_size = ready_texture.map(|texture| {
        if is_vector {
            fit_exact(texture.size, area.size())
        } else {
            fit_within(texture.size, area.size())
        }
    });

    if let (Some(texture), Some(base)) = (ready_texture, base_size) {
        if key_reset {
            gallery.view.zoom = 1.0;
            gallery.view.pan = Vec2::ZERO;
            gallery.view.interacted = true;
        } else if key_toggle_1_1 {
            let target = toggle_zoom_target(&gallery.view, base, texture.size, is_vector);
            set_lightbox_zoom_at(&mut gallery.view, target, area.center(), area.center());
        } else if let Some(factor) = key_zoom {
            apply_lightbox_zoom(&mut gallery.view, factor, area.center(), area.center());
        }
        if key_pan != Vec2::ZERO {
            gallery.view.pan += key_pan;
            gallery.view.interacted = true;
        }
    }

    let copy_id = id.with("copy");
    let mut copy_now = key_copy;

    let layer = egui::LayerId::new(egui::Order::Foreground, id);
    // The viewport already gives the overlay its size, so it can paint on the opening frame.
    if egui::AreaState::load(ctx, id).is_none_or(|state| state.size.is_none()) {
        ctx.memory_mut(|memory| {
            memory.areas_mut().set_state(layer, egui::AreaState {
                pivot_pos: Some(screen.min),
                size: Some(screen.size()),
                ..egui::AreaState::default()
            });
        });
    }
    egui::Area::new(id)
        .order(layer.order)
        .fixed_pos(screen.min)
        .fade_in(false)
        .show(ctx, |ui| {
            // Keep pointer hit-tests, wheel scrolling, and focus off background panels.
            ctx.memory_mut(|m| m.set_modal_layer(ui.layer_id()));
            ui.set_min_size(screen.size());
            ui.painter()
                .rect_filled(screen, 0.0, Color32::from_black_alpha(242));

            let canvas_resp = ui.interact(canvas, id.with("canvas"), Sense::click_and_drag());
            let copy = || copy_image(ctx, &uri, bytes.as_ref());
            image_menu(&canvas_resp, app, copy);

            if let (Some(texture), Some(base)) = (ready_texture, base_size) {
                let scaled_size = (base * gallery.view.zoom).round().max(Vec2::splat(1.0));
                let overflows = scaled_size.x > canvas.width() + 2.0
                    || scaled_size.y > canvas.height() + 2.0;
                let minimap_layout =
                    if overflows && canvas.width() >= 360.0 && canvas.height() >= 240.0 {
                        let mini_size = fit_exact(texture.size, vec2(156.0, 104.0));
                        let pad = 6.0;
                        let frame = Rect::from_min_size(
                            pos2(
                                canvas.right() - 16.0 - mini_size.x - pad * 2.0,
                                canvas.bottom() - 16.0 - mini_size.y - pad * 2.0,
                            )
                            .round(),
                            mini_size + Vec2::splat(pad * 2.0),
                        );
                        Some((frame, frame.shrink(pad)))
                    } else {
                        None
                    };
                let pointer_pos = ui.input(|i| i.pointer.hover_pos());
                let pointer_in_minimap = minimap_layout
                    .is_some_and(|(frame, _)| pointer_pos.is_some_and(|pos| frame.contains(pos)));
                let can_wheel_zoom = !menu_open
                    && !pointer_in_minimap
                    && (canvas_resp.hovered() || pointer_pos.is_none_or(|pos| canvas.contains(pos)));

                if can_wheel_zoom && ctx.current_pass_index() == 0 {
                    let zoom_factor = ui.input(|i| {
                        let pinch = i.zoom_delta();
                        if (pinch - 1.0).abs() > 1e-4 {
                            pinch
                        } else {
                            let dy = i.smooth_scroll_delta.y;
                            if dy.abs() > 1e-3 {
                                (dy * 0.0035).exp()
                            } else {
                                1.0
                            }
                        }
                    });
                    if (zoom_factor - 1.0).abs() > 1e-5 {
                        let anchor = canvas_resp
                            .hover_pos()
                            .or(pointer_pos)
                            .unwrap_or(area.center());
                        apply_lightbox_zoom(&mut gallery.view, zoom_factor, anchor, area.center());
                    }
                }

                if canvas_resp.dragged() && !pointer_in_minimap {
                    gallery.view.pan += canvas_resp.drag_delta();
                    gallery.view.interacted = true;
                }
                if canvas_resp.double_clicked() && !pointer_in_minimap {
                    let anchor = canvas_resp.interact_pointer_pos().unwrap_or(area.center());
                    let target = toggle_zoom_target(&gallery.view, base, texture.size, is_vector);
                    set_lightbox_zoom_at(&mut gallery.view, target, anchor, area.center());
                }
                let scaled_size = (base * gallery.view.zoom).round().max(Vec2::splat(1.0));
                clamp_lightbox_pan(&mut gallery.view, scaled_size, canvas.size());

                let image_rect =
                    Rect::from_center_size(area.center() + gallery.view.pan, scaled_size);

                // Click outside the image closes the lightbox; clicking on the image keeps it open.
                if canvas_resp.clicked()
                    && !menu_open
                    && !pointer_in_minimap
                    && canvas_resp
                        .interact_pointer_pos()
                        .is_some_and(|pos| !image_rect.contains(pos))
                {
                    close = true;
                }

                if canvas_resp.hovered() && !pointer_in_minimap {
                    let over_image = canvas_resp
                        .hover_pos()
                        .is_some_and(|pos| image_rect.contains(pos));
                    if over_image || overflows {
                        ctx.set_cursor_icon(if canvas_resp.dragged() {
                            CursorIcon::Grabbing
                        } else if overflows {
                            CursorIcon::Grab
                        } else {
                            CursorIcon::ZoomIn
                        });
                    }
                }

                let canvas_painter = ui.painter_at(canvas);
                match gallery.view.backdrop {
                    LightboxBackdrop::Dark => {}
                    LightboxBackdrop::Checker => {
                        paint_checkerboard(&canvas_painter, image_rect, canvas);
                    }
                    LightboxBackdrop::Light => {
                        canvas_painter.rect_filled(
                            image_rect.intersect(canvas),
                            0.0,
                            Color32::from_rgb(245, 245, 247),
                        );
                    }
                }

                egui::widgets::paint_texture_at(
                    &canvas_painter,
                    image_rect.round_to_pixels(ui.pixels_per_point()),
                    &egui::ImageOptions::default(),
                    &texture,
                );

                let frame_stroke = match gallery.view.backdrop {
                    LightboxBackdrop::Light => Stroke::new(1.0, Color32::from_black_alpha(48)),
                    LightboxBackdrop::Dark | LightboxBackdrop::Checker => {
                        Stroke::new(1.0, Color32::from_white_alpha(32))
                    }
                };
                canvas_painter.rect_stroke(image_rect, 0.0, frame_stroke, StrokeKind::Outside);

                if let Some((mini_frame, mini_img)) = minimap_layout {
                    let mini_resp =
                        ui.interact(mini_frame, id.with("minimap"), Sense::click_and_drag());
                    if (mini_resp.clicked() || mini_resp.dragged())
                        && let Some(pos) = mini_resp.interact_pointer_pos()
                    {
                        gallery.view.pan = pan_for_minimap_pos(
                            pos,
                            mini_img,
                            scaled_size,
                            area.center(),
                            canvas.center(),
                        );
                        clamp_lightbox_pan(&mut gallery.view, scaled_size, canvas.size());
                        gallery.view.interacted = true;
                    }
                    if mini_resp.hovered() {
                        ctx.set_cursor_icon(if mini_resp.dragged() {
                            CursorIcon::Grabbing
                        } else {
                            CursorIcon::PointingHand
                        });
                    }

                    let refreshed_image_rect =
                        Rect::from_center_size(area.center() + gallery.view.pan, scaled_size);
                    ui.painter().rect(
                        mini_frame,
                        CornerRadius::same(8),
                        Color32::from_rgba_unmultiplied(12, 12, 14, 228),
                        Stroke::new(1.0, Color32::from_white_alpha(36)),
                        StrokeKind::Inside,
                    );
                    if matches!(gallery.view.backdrop, LightboxBackdrop::Light) {
                        ui.painter()
                            .rect_filled(mini_img, 0.0, Color32::from_rgb(245, 245, 247));
                    }
                    egui::widgets::paint_texture_at(
                        ui.painter(),
                        mini_img.round_to_pixels(ui.pixels_per_point()),
                        &egui::ImageOptions::default(),
                        &texture,
                    );
                    let vp = minimap_viewport_rect(mini_img, refreshed_image_rect, canvas);
                    ui.painter().rect(
                        vp,
                        CornerRadius::same(2),
                        Color32::from_rgba_unmultiplied(255, 255, 255, 24),
                        Stroke::new(1.5, p.accent_bright),
                        StrokeKind::Inside,
                    );
                }

                if !gallery.view.interacted && canvas.width() >= 480.0 {
                    let hint = if count > 1 {
                        "Scroll to zoom · Drag to pan · Double-click 1:1 · B backdrop · ←/→ switch · Esc close"
                    } else {
                        "Scroll to zoom · Drag to pan · Double-click 1:1 · B backdrop · Esc close"
                    };
                    let font = ui_font(Weight::Regular, 11.5);
                    let fg = Color32::from_rgba_unmultiplied(220, 220, 228, 190);
                    let galley = ui.painter().layout_no_wrap(hint.to_owned(), font, fg);
                    let pill_size = vec2(galley.size().x + 22.0, 24.0).round();
                    let pill_rect = Rect::from_center_size(
                        pos2(canvas.center().x, canvas.bottom() - 20.0).round(),
                        pill_size,
                    );
                    ui.painter().rect(
                        pill_rect,
                        CornerRadius::same(12),
                        Color32::from_rgba_unmultiplied(16, 16, 20, 185),
                        Stroke::new(1.0, Color32::from_white_alpha(24)),
                        StrokeKind::Inside,
                    );
                    ui.painter().galley(
                        pos2(
                            pill_rect.left() + 11.0,
                            (pill_rect.center().y - galley.size().y * 0.5).round(),
                        ),
                        galley,
                        fg,
                    );
                }
            } else {
                if canvas_resp.clicked() && !menu_open {
                    close = true;
                }
                match loaded {
                    Ok(TexturePoll::Pending { .. }) => {
                        let time = ui.input(|i| i.time);
                        paint_spinner(ui.painter(), area.center(), 10.0, p.foreground_muted, time);
                        ctx.request_repaint();
                    }
                    Err(_) => {
                        ui.painter().text(
                            area.center(),
                            Align2::CENTER_CENTER,
                            "Could not load the image",
                            ui_font(Weight::Regular, 13.0),
                            p.foreground_muted,
                        );
                    }
                    Ok(TexturePoll::Ready { .. }) => {}
                }
            }

            // Top bar painted over canvas so zoomed images clip cleanly underneath.
            ui.painter()
                .rect_filled(bar, 0.0, Color32::from_rgba_unmultiplied(10, 10, 12, 232));
            ui.painter().hline(
                bar.x_range(),
                bar.bottom(),
                Stroke::new(1.0, Color32::from_white_alpha(22)),
            );

            let cy = bar.center().y;
            let mut x = bar.right() - 26.0;
            close |= IconButton::new(Icon::X, "Close")
                .shortcut("Esc")
                .show_at(ui, &p, pos2(x, cy), id.with("close"))
                .clicked();
            x -= PITCH;

            let button = copy_icon(ui, copy_id, "Copy image").shortcut("C");
            if button.show_at(ui, &p, pos2(x, cy), copy_id).clicked() {
                copy_now = true;
            }
            x -= PITCH;

            if let Some(path) = local_path.as_deref() {
                if IconButton::new(Icon::ExternalLink, "Open externally")
                    .shortcut("O")
                    .show_at(ui, &p, pos2(x, cy), id.with("open_ext"))
                    .clicked()
                    && let Err(err) = crate::browser::open_external_file(path)
                {
                    log::warn!("failed to open image externally: {err}");
                }
                x -= PITCH;
            }

            if count > 1 {
                x -= GROUP_GAP;
                for (icon, label, key, direction) in [
                    (Icon::ChevronRight, "Next image", "Right", 1),
                    (Icon::ChevronLeft, "Previous image", "Left", -1),
                ] {
                    if IconButton::new(icon, label)
                        .shortcut(key)
                        .show_at(ui, &p, pos2(x, cy), id.with(label))
                        .clicked()
                    {
                        step = direction;
                    }
                    x -= PITCH;
                }
            }

            x -= GROUP_GAP;

            let backdrop_tip = format!(
                "Backdrop: {} · Click to cycle",
                gallery.view.backdrop.label()
            );
            if IconButton::new(Icon::Palette, &backdrop_tip)
                .shortcut("B")
                .show_at(ui, &p, pos2(x, cy), id.with("backdrop"))
                .clicked()
            {
                gallery.view.backdrop = gallery.view.backdrop.next();
                gallery.view.interacted = true;
            }
            x -= PITCH + GROUP_GAP;

            if let (Some(texture), Some(base)) = (ready_texture, base_size) {
                let mut zoom_by = None;
                let pct = display_scale_percent(&gallery.view, base, texture.size, is_vector);

                let one_rect = Rect::from_center_size(pos2(x - 6.0, cy), vec2(36.0, 28.0));
                let one_resp = ui.interact(one_rect, id.with("one_to_one"), Sense::click());
                let is_one_to_one = (pct - 100.0).abs() <= 1.0 && !is_vector;
                if one_resp.hovered() || is_one_to_one {
                    let fill = if is_one_to_one {
                        p.foreground.gamma_multiply(0.12)
                    } else {
                        hover_fill(&p)
                    };
                    ui.painter()
                        .rect_filled(one_rect, CornerRadius::same(6), fill);
                }
                ui.painter().text(
                    one_rect.center(),
                    Align2::CENTER_CENTER,
                    "1:1",
                    ui_font(Weight::Medium, 11.5),
                    if is_one_to_one {
                        p.foreground
                    } else {
                        p.foreground_muted
                    },
                );
                if tooltip(one_resp, &p, "Actual size / Fit", Some("1")).clicked() {
                    let target = toggle_zoom_target(&gallery.view, base, texture.size, is_vector);
                    set_lightbox_zoom_at(&mut gallery.view, target, area.center(), area.center());
                }
                x -= 40.0;

                if IconButton::new(Icon::Plus, "Zoom in")
                    .shortcut("+")
                    .show_at(ui, &p, pos2(x, cy), id.with("zoom_in"))
                    .clicked()
                {
                    zoom_by = Some(1.25);
                }
                x -= 40.0;

                let pct_rect = Rect::from_center_size(pos2(x, cy), vec2(48.0, 28.0));
                let pct_resp = ui.interact(pct_rect, id.with("zoom_pct"), Sense::click());
                if pct_resp.hovered() {
                    ui.painter()
                        .rect_filled(pct_rect, CornerRadius::same(6), hover_fill(&p));
                }
                ui.painter().text(
                    pct_rect.center(),
                    Align2::CENTER_CENTER,
                    format!("{pct:.0}%"),
                    ui_font(Weight::Medium, 12.0),
                    p.foreground_muted,
                );
                if tooltip(pct_resp, &p, "Reset to fit", Some("0")).clicked() {
                    gallery.view.zoom = 1.0;
                    gallery.view.pan = Vec2::ZERO;
                    gallery.view.interacted = true;
                }
                x -= 40.0;

                if IconButton::new(Icon::Minus, "Zoom out")
                    .shortcut("-")
                    .show_at(ui, &p, pos2(x, cy), id.with("zoom_out"))
                    .clicked()
                {
                    zoom_by = Some(0.8);
                }
                x -= PITCH;

                if let Some(factor) = zoom_by {
                    apply_lightbox_zoom(&mut gallery.view, factor, area.center(), area.center());
                    let scaled_size = (base * gallery.view.zoom).round().max(Vec2::splat(1.0));
                    clamp_lightbox_pan(&mut gallery.view, scaled_size, canvas.size());
                }
            }

            if copy_now {
                if copy() {
                    mark_copied(ui, copy_id);
                } else {
                    ui.data_mut(|d| d.insert_temp(notice_id(), "Could not copy the image"));
                }
            }

            let left = bar.left() + 20.0;
            let right_limit = (x - 12.0).max(left);
            let title_text = match ready_texture {
                Some(texture) if !title.contains('×') => {
                    format!("{title} · {}", format_dimensions(texture.size, is_vector))
                }
                _ => title.clone(),
            };
            paint_truncated_text(
                ui.painter(),
                left,
                cy,
                (right_limit - left).max(0.0),
                &title_text,
                ui_font(Weight::Medium, 13.0),
                p.foreground,
            );

            // Always consume wheel input while the lightbox is open so nothing underneath scrolls.
            ui.input_mut(|i| {
                i.smooth_scroll_delta = Vec2::ZERO;
                i.events
                    .retain(|ev| !matches!(ev, egui::Event::MouseWheel { .. }));
            });
        });

    if close {
        ctx.data_mut(|d| d.remove_temp::<LightboxState>(id));
        forget(LIGHTBOX_KEY);
        if let Some(field) = gallery.return_focus {
            ctx.memory_mut(|m| m.request_focus(field));
        }
    } else {
        if step != 0 {
            gallery.index = (gallery.index as isize + step).rem_euclid(count as isize) as usize;
            gallery.opening_preview = None;
            gallery.view.zoom = 1.0;
            gallery.view.pan = Vec2::ZERO;
            ctx.request_repaint();
        }
        ctx.data_mut(|d| d.insert_temp(id, gallery));
    }
}

/// Copies an image from any source the app can draw, vector images at twice their size. Returns
/// whether it is on the clipboard now.
pub fn copy_image(ctx: &egui::Context, uri: &str, bytes: Option<&Arc<[u8]>>) -> bool {
    let Some((width, height, rgba)) = image_pixels(ctx, uri, bytes) else {
        return false;
    };
    let copied = crate::clipboard::write_clipboard_rgba(width, height, rgba);
    if !copied {
        log::warn!("could not copy the image");
    }
    copied
}

/// Image dimensions and RGBA bytes (`None` if unloaded/failed).
fn image_pixels(
    ctx: &egui::Context,
    uri: &str,
    bytes: Option<&Arc<[u8]>>,
) -> Option<(usize, usize, Vec<u8>)> {
    if let Some(bytes) = bytes {
        ctx.include_bytes(uri.to_owned(), Arc::clone(bytes));
    }
    match ctx.try_load_image(uri, SizeHint::Scale(2.0.into())) {
        Ok(ImagePoll::Ready { image }) => {
            let rgba = image.pixels().iter().flat_map(|px| px.to_srgba_unmultiplied()).collect();
            let [width, height] = image.resolution();
            Some((width, height, rgba))
        }
        Ok(ImagePoll::Pending { .. }) => None,
        Err(error) => {
            log::warn!("could not read the image to copy: {error}");
            None
        }
    }
}

fn get_or_cache_svg(svg_source: &str) -> CachedSvg {
    let hash = hash_bytes(svg_source.as_bytes());
    let mut cache = svg_cache().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(entry) = cache.get(&hash) {
        return entry.clone();
    }
    if cache.len() >= MAX_CACHE_ENTRIES {
        cache.clear();
    }

    // Ensure `xmlns="http://www.w3.org/2000/svg"` is present so resvg renders standalone snippets.
    let bytes: Arc<[u8]> = if let Some(svg_pos) = find_ascii_case_insensitive(svg_source, "<svg") {
        let tag_end = svg_source[svg_pos..]
            .find('>')
            .map_or(svg_source.len(), |off| svg_pos + off);
        let open_tag = &svg_source[svg_pos..tag_end];
        if find_ascii_case_insensitive(open_tag, "xmlns=").is_some() {
            Arc::from(svg_source.as_bytes())
        } else {
            let mut fixed = String::with_capacity(svg_source.len() + 36);
            fixed.push_str(&svg_source[..svg_pos + 4]);
            fixed.push_str(r#" xmlns="http://www.w3.org/2000/svg""#);
            fixed.push_str(&svg_source[svg_pos + 4..]);
            Arc::from(fixed.into_bytes())
        }
    } else {
        Arc::from(svg_source.as_bytes())
    };

    let entry = CachedSvg {
        uri: format!("bytes://hexu-inline-svg-{hash:016x}.svg"),
        bytes,
    };
    cache.insert(hash, entry.clone());
    entry
}

/// Draws the Preview and Source choices and returns whether the preview is showing.
fn preview_toggle(ui: &mut Ui, p: &Palette, mode_id: Id) {
    let preview = shows_preview(mode_id);
    let choices = [(true, "Preview"), (false, "Source")];
    if let Some(picked) = segmented_control(ui, p, &choices, preview) {
        remember_flag(&source_key(mode_id), !picked);
    }
}

fn shows_preview(mode_id: Id) -> bool {
    !recall(&source_key(mode_id)).unwrap_or(false)
}

fn source_key(mode_id: Id) -> String {
    format!("source/{:016x}", mode_id.value())
}

/// SVG markup, drawn or as source.
pub fn show_inline_svg(
    ui: &mut Ui,
    id_salt: impl Hash + std::fmt::Debug,
    source: &str,
    p: &Palette,
    code_font_size: f32,
) {
    let mode_id = ui.make_persistent_id(("hexu_svg_preview_mode", &id_salt));
    titled_block(
        ui,
        p,
        "svg",
        |ui| {
            copy_button(ui, p, "Copy source", source);
            preview_toggle(ui, p, mode_id);
        },
        |ui| {
            if shows_preview(mode_id) {
                egui::Frame::new()
                    .inner_margin(Margin::same(12))
                    .show(ui, |ui| {
                        let svg = get_or_cache_svg(source);
                        let bounds = vec2(ui.available_width(), MAX_INLINE_IMAGE_HEIGHT);
                        let preview_bounds = chat_preview_bounds(ui.ctx());
                        show_image(ui, p, svg.uri, Some(&svg.bytes), "SVG", bounds, preview_bounds);
                    });
            } else {
                let job = highlighted_source(ui, p, source, "svg", code_font_size);
                code_area(ui, ("svg_source", &id_salt), job);
            }
        },
    );
}

/// An HTML document, as formatted text or as source.
pub fn show_html_viewer(
    ui: &mut Ui,
    id_salt: impl Hash + std::fmt::Debug,
    source: &str,
    file_path: Option<&str>,
    p: &Palette,
    code_font_size: f32,
) {
    let mode_id = ui.make_persistent_id(("hexu_html_preview_mode", &id_salt));
    titled_block(
        ui,
        p,
        "html",
        |ui| {
            copy_button(ui, p, "Copy source", source);
            let open_embedded = IconButton::new(Icon::Globe, "Open in built-in browser").small();
            if open_embedded.show(ui, p).clicked()
                && let Some(target) = prepare_html_preview_file(source, file_path)
            {
                crate::browser::request_open_in_hexu_browser(
                    ui.ctx(),
                    crate::browser::path_to_file_url(&target),
                );
            }
            let open = IconButton::new(Icon::ExternalLink, "Open in browser").small();
            if open.show(ui, p).clicked() {
                open_html_in_browser(source, file_path);
            }
            preview_toggle(ui, p, mode_id);
        },
        |ui| {
            if shows_preview(mode_id) {
                let document = get_or_parse_html(source);
                let mut document = document.lock().unwrap_or_else(|e| e.into_inner());
                let base = file_path
                    .and_then(|path| Path::new(path).parent())
                    .and_then(Path::to_str);
                let style = MdStyle {
                    font_size: 14.0,
                    code_font_size,
                    muted: false,
                };
                egui::Frame::new()
                    .inner_margin(Margin::symmetric(16, 14))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        document.render(ui, p, style, base);
                    });
            } else {
                let job = highlighted_source(ui, p, source, "html", code_font_size);
                code_area(ui, ("html_source", &id_salt), job);
            }
        },
    );
}

fn prepare_html_preview_file(html_source: &str, file_path: Option<&str>) -> Option<PathBuf> {
    if let Some(fp) = file_path
        && Path::new(fp).exists()
    {
        return Some(PathBuf::from(fp));
    }
    let hash = hash_bytes(html_source.as_bytes());
    let name = format!("hexu-html-preview-{hash:016x}.html");
    let dir = crate::session::state_dir()
        .map(|d| d.join("html-previews"))
        .unwrap_or_else(std::env::temp_dir);
    if let Err(err) = crate::session::write_private(&dir, &name, html_source.as_bytes()) {
        log::warn!("failed to write temporary HTML preview: {err}");
        return None;
    }
    Some(dir.join(name))
}

fn open_html_in_browser(html_source: &str, file_path: Option<&str>) {
    let Some(target) = prepare_html_preview_file(html_source, file_path) else {
        return;
    };
    if let Err(err) = crate::browser::open_external_file(&target) {
        log::warn!("failed to open HTML in browser: {err}");
    }
}

// ---------------------------------------------------------------------------
// Fast native HTML-to-egui parser and renderer (cached by content hash)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct HtmlSpan {
    text: String,
    bold: bool,
    italic: bool,
    code: bool,
    href: Option<String>,
}

impl HtmlSpan {
    fn into_inline(self) -> InlineSpan {
        match (self.href, self.code, self.bold, self.italic) {
            (Some(url), ..) => InlineSpan::Link {
                label: self.text,
                url,
            },
            (None, true, ..) => InlineSpan::Code(self.text),
            (None, false, true, true) => InlineSpan::BoldItalic(self.text),
            (None, false, true, false) => InlineSpan::Bold(self.text),
            (None, false, false, true) => InlineSpan::Italic(self.text),
            (None, false, false, false) => InlineSpan::Text(self.text),
        }
    }
}

fn into_inline(spans: Vec<HtmlSpan>) -> Vec<InlineSpan> {
    spans.into_iter().map(HtmlSpan::into_inline).collect()
}

#[derive(Clone, Debug)]
struct HtmlTableCell {
    header: bool,
    spans: Vec<HtmlSpan>,
}

#[derive(Clone, Debug)]
enum HtmlBlock {
    Heading {
        level: u8,
        spans: Vec<HtmlSpan>,
    },
    Paragraph(Vec<HtmlSpan>),
    CodeBlock(String),
    ListItem {
        ordered_index: Option<usize>,
        spans: Vec<HtmlSpan>,
    },
    Blockquote(Vec<HtmlSpan>),
    Rule,
    Image {
        alt: String,
        src: String,
    },
    Table(Vec<Vec<HtmlTableCell>>),
}

/// Converts HTML into markdown blocks to share one renderer.
fn html_to_markdown(source: &str) -> CachedMarkdown {
    let mut out = CachedMarkdown::default();
    let mut in_list = false;
    for block in parse_html(source) {
        let quoted = matches!(block, HtmlBlock::Blockquote(_));
        let opens_list = !std::mem::replace(
            &mut in_list,
            matches!(block, HtmlBlock::ListItem { .. }),
        );
        let kind = match block {
            HtmlBlock::Heading { level, spans } => BlockKind::Heading {
                level,
                spans: into_inline(spans),
            },
            HtmlBlock::Paragraph(spans) | HtmlBlock::Blockquote(spans) => BlockKind::Paragraph {
                spans: into_inline(spans),
            },
            HtmlBlock::CodeBlock(code) => BlockKind::CodeBlock {
                lang: String::new(),
                code,
            },
            HtmlBlock::ListItem {
                ordered_index,
                spans,
            } => BlockKind::ListItem {
                depth: 1,
                opens_list: opens_list || ordered_index == Some(1),
                marker: ordered_index.map_or(ListMarker::Bullet, |n| ListMarker::Number(n as u64)),
                spans: into_inline(spans),
            },
            HtmlBlock::Rule => BlockKind::Rule,
            HtmlBlock::Image { alt, src } => BlockKind::Image { alt, src },
            HtmlBlock::Table(rows) => BlockKind::Table {
                has_header: rows
                    .first()
                    .is_some_and(|row| row.iter().any(|cell| cell.header)),
                alignments: Vec::new(),
                rows: rows
                    .into_iter()
                    .map(|row| {
                        row.into_iter()
                            .map(|cell| TableCell::new(into_inline(cell.spans)))
                            .collect()
                    })
                    .collect(),
            },
        };
        out.push_block(kind, quoted);
    }
    out
}

fn get_or_parse_html(html_source: &str) -> Arc<Mutex<CachedMarkdown>> {
    let hash = hash_bytes(html_source.as_bytes());
    let mut cache = html_cache().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(doc) = cache.get(&hash) {
        return Arc::clone(doc);
    }
    if cache.len() >= MAX_CACHE_ENTRIES {
        cache.clear();
    }
    let doc = Arc::new(Mutex::new(html_to_markdown(html_source)));
    cache.insert(hash, Arc::clone(&doc));
    doc
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BlockCtx {
    Paragraph,
    Heading(u8),
    ListItem(Option<usize>),
    Blockquote,
}

fn parse_html(input: &str) -> Vec<HtmlBlock> {
    let mut blocks = Vec::new();
    let mut cur_spans: Vec<HtmlSpan> = Vec::new();
    let mut cur_ctx = BlockCtx::Paragraph;

    let mut bold_depth: u32 = 0;
    let mut italic_depth: u32 = 0;
    let mut code_depth: u32 = 0;
    let mut link_stack: Vec<String> = Vec::new();
    let mut list_stack: Vec<Option<usize>> = Vec::new(); // None = ul, Some(next_idx) = ol

    let mut in_pre = false;
    let mut pre_buf = String::new();

    let mut in_table = false;
    let mut table_rows: Vec<Vec<HtmlTableCell>> = Vec::new();
    let mut cur_row: Vec<HtmlTableCell> = Vec::new();
    let mut cur_cell: Option<(bool, Vec<HtmlSpan>)> = None;

    let flush_block = |blocks: &mut Vec<HtmlBlock>, cur_spans: &mut Vec<HtmlSpan>, ctx: BlockCtx| {
        trim_edge_whitespace(cur_spans);
        if cur_spans.is_empty() {
            return;
        }
        let spans = std::mem::take(cur_spans);
        match ctx {
            BlockCtx::Paragraph => blocks.push(HtmlBlock::Paragraph(spans)),
            BlockCtx::Heading(level) => blocks.push(HtmlBlock::Heading { level, spans }),
            BlockCtx::ListItem(ordered_index) => {
                blocks.push(HtmlBlock::ListItem {
                    ordered_index,
                    spans,
                });
            }
            BlockCtx::Blockquote => blocks.push(HtmlBlock::Blockquote(spans)),
        }
    };

    let bytes = input.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i] == b'<' {
            // HTML comment <!-- ... -->
            if input[i..].starts_with("<!--") {
                if let Some(end) = input[i + 4..].find("-->") {
                    i = i + 4 + end + 3;
                    continue;
                }
                break;
            }
            // DOCTYPE or processing instruction
            if input[i..].starts_with("<!") || input[i..].starts_with("<?") {
                if let Some(end) = input[i..].find('>') {
                    i += end + 1;
                    continue;
                }
                break;
            }

            let Some(tag_end_rel) = find_tag_end(&input[i..]) else {
                break;
            };
            let raw_tag = &input[i + 1..i + tag_end_rel];
            i += tag_end_rel + 1;

            let trimmed_tag = raw_tag.trim();
            if trimmed_tag.is_empty() {
                continue;
            }
            let is_closing = trimmed_tag.starts_with('/');
            let tag_body = trimmed_tag
                .strip_prefix('/')
                .unwrap_or(trimmed_tag)
                .trim_end_matches('/')
                .trim();

            let (name_raw, attrs) = split_tag_name_and_attrs(tag_body);
            let name = name_raw.to_ascii_lowercase();

            // Skip entire <script>, <style>, <head> blocks
            if !is_closing && matches!(name.as_str(), "script" | "style" | "head") {
                let close_pat = format!("</{name}");
                if let Some(close_pos) = find_ascii_case_insensitive(&input[i..], &close_pat) {
                    let after_close = i + close_pos;
                    if let Some(gt) = input[after_close..].find('>') {
                        i = after_close + gt + 1;
                        continue;
                    }
                }
                break;
            }

            if in_pre {
                if is_closing && name == "pre" {
                    in_pre = false;
                    let text = decode_html_entities(pre_buf.trim_matches('\n'));
                    if !text.is_empty() {
                        blocks.push(HtmlBlock::CodeBlock(text));
                    }
                    pre_buf.clear();
                } else if !is_closing && name == "br" {
                    pre_buf.push('\n');
                }
                continue;
            }

            match name.as_str() {
                "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                    let level = name.as_bytes()[1] - b'0';
                    flush_block(&mut blocks, &mut cur_spans, cur_ctx);
                    cur_ctx = if is_closing {
                        BlockCtx::Paragraph
                    } else {
                        BlockCtx::Heading(level)
                    };
                }
                "p" | "div" | "section" | "article" | "main" | "header" | "footer" => {
                    if !in_table {
                        flush_block(&mut blocks, &mut cur_spans, cur_ctx);
                        cur_ctx = BlockCtx::Paragraph;
                    }
                }
                "blockquote" => {
                    flush_block(&mut blocks, &mut cur_spans, cur_ctx);
                    cur_ctx = if is_closing {
                        BlockCtx::Paragraph
                    } else {
                        BlockCtx::Blockquote
                    };
                }
                "ul" => {
                    flush_block(&mut blocks, &mut cur_spans, cur_ctx);
                    cur_ctx = BlockCtx::Paragraph;
                    if is_closing {
                        list_stack.pop();
                    } else {
                        list_stack.push(None);
                    }
                }
                "ol" => {
                    flush_block(&mut blocks, &mut cur_spans, cur_ctx);
                    cur_ctx = BlockCtx::Paragraph;
                    if is_closing {
                        list_stack.pop();
                    } else {
                        list_stack.push(Some(1));
                    }
                }
                "li" => {
                    flush_block(&mut blocks, &mut cur_spans, cur_ctx);
                    if is_closing {
                        cur_ctx = BlockCtx::Paragraph;
                    } else {
                        let ordered_idx = match list_stack.last_mut() {
                            Some(Some(n)) => {
                                let cur = *n;
                                *n += 1;
                                Some(cur)
                            }
                            _ => None,
                        };
                        cur_ctx = BlockCtx::ListItem(ordered_idx);
                    }
                }
                "pre" => {
                    if !is_closing {
                        flush_block(&mut blocks, &mut cur_spans, cur_ctx);
                        cur_ctx = BlockCtx::Paragraph;
                        in_pre = true;
                        pre_buf.clear();
                    }
                }
                "hr" => {
                    if !is_closing {
                        flush_block(&mut blocks, &mut cur_spans, cur_ctx);
                        cur_ctx = BlockCtx::Paragraph;
                        blocks.push(HtmlBlock::Rule);
                    }
                }
                "br" => {
                    if !is_closing {
                        let target = cur_cell
                            .as_mut()
                            .map(|(_, s)| s)
                            .unwrap_or(&mut cur_spans);
                        push_span(
                            target,
                            "\n",
                            bold_depth > 0,
                            italic_depth > 0,
                            code_depth > 0,
                            link_stack.last().cloned(),
                        );
                    }
                }
                "img" => {
                    if !is_closing
                        && let Some(src) = parse_attr(attrs, "src")
                        && !src.trim().is_empty()
                    {
                        flush_block(&mut blocks, &mut cur_spans, cur_ctx);
                        cur_ctx = BlockCtx::Paragraph;
                        let alt = parse_attr(attrs, "alt").unwrap_or_default();
                        blocks.push(HtmlBlock::Image {
                            alt: decode_html_entities(&alt),
                            src: decode_html_entities(&src),
                        });
                    }
                }
                "b" | "strong" => {
                    if is_closing {
                        bold_depth = bold_depth.saturating_sub(1);
                    } else {
                        bold_depth += 1;
                    }
                }
                "i" | "em" => {
                    if is_closing {
                        italic_depth = italic_depth.saturating_sub(1);
                    } else {
                        italic_depth += 1;
                    }
                }
                "code" => {
                    if is_closing {
                        code_depth = code_depth.saturating_sub(1);
                    } else {
                        code_depth += 1;
                    }
                }
                "a" => {
                    if is_closing {
                        link_stack.pop();
                    } else {
                        let href = parse_attr(attrs, "href")
                            .map(|h| decode_html_entities(&h))
                            .unwrap_or_default();
                        link_stack.push(href);
                    }
                }
                "table" => {
                    if is_closing {
                        if let Some((hdr, mut spans)) = cur_cell.take() {
                            trim_edge_whitespace(&mut spans);
                            cur_row.push(HtmlTableCell { header: hdr, spans });
                        }
                        if !cur_row.is_empty() {
                            table_rows.push(std::mem::take(&mut cur_row));
                        }
                        if !table_rows.is_empty() {
                            blocks.push(HtmlBlock::Table(std::mem::take(&mut table_rows)));
                        }
                        in_table = false;
                    } else {
                        flush_block(&mut blocks, &mut cur_spans, cur_ctx);
                        cur_ctx = BlockCtx::Paragraph;
                        in_table = true;
                        table_rows.clear();
                        cur_row.clear();
                        cur_cell = None;
                    }
                }
                "tr" if in_table => {
                    if let Some((hdr, mut spans)) = cur_cell.take() {
                        trim_edge_whitespace(&mut spans);
                        cur_row.push(HtmlTableCell { header: hdr, spans });
                    }
                    if !cur_row.is_empty() {
                        table_rows.push(std::mem::take(&mut cur_row));
                    }
                }
                "th" | "td" if in_table => {
                    if is_closing {
                        if let Some((hdr, mut spans)) = cur_cell.take() {
                            trim_edge_whitespace(&mut spans);
                            cur_row.push(HtmlTableCell { header: hdr, spans });
                        }
                    } else {
                        if let Some((hdr, mut spans)) = cur_cell.take() {
                            trim_edge_whitespace(&mut spans);
                            cur_row.push(HtmlTableCell { header: hdr, spans });
                        }
                        cur_cell = Some((name == "th", Vec::new()));
                    }
                }
                _ => {}
            }
        } else {
            let next_tag = input[i..].find('<').map_or(bytes.len(), |off| i + off);
            let raw_text = &input[i..next_tag];
            i = next_tag;

            if in_pre {
                pre_buf.push_str(raw_text);
                continue;
            }

            let decoded = decode_html_entities(raw_text);
            let collapsed = collapse_whitespace(&decoded);
            if collapsed.is_empty() {
                continue;
            }
            let target = if let Some((_, cell_spans)) = cur_cell.as_mut() {
                cell_spans
            } else if in_table {
                // Ignore stray whitespace between table tags.
                continue;
            } else {
                &mut cur_spans
            };
            push_span(
                target,
                &collapsed,
                bold_depth > 0,
                italic_depth > 0,
                code_depth > 0,
                link_stack.last().filter(|h| !h.is_empty()).cloned(),
            );
        }
    }

    if in_pre && !pre_buf.is_empty() {
        let text = decode_html_entities(pre_buf.trim_matches('\n'));
        if !text.is_empty() {
            blocks.push(HtmlBlock::CodeBlock(text));
        }
    }
    if in_table {
        if let Some((hdr, mut spans)) = cur_cell.take() {
            trim_edge_whitespace(&mut spans);
            cur_row.push(HtmlTableCell { header: hdr, spans });
        }
        if !cur_row.is_empty() {
            table_rows.push(cur_row);
        }
        if !table_rows.is_empty() {
            blocks.push(HtmlBlock::Table(table_rows));
        }
    }
    flush_block(&mut blocks, &mut cur_spans, cur_ctx);

    blocks
}

fn push_span(
    spans: &mut Vec<HtmlSpan>,
    text: &str,
    bold: bool,
    italic: bool,
    code: bool,
    href: Option<String>,
) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = spans.last_mut()
        && last.bold == bold
        && last.italic == italic
        && last.code == code
        && last.href == href
    {
        if last.text.ends_with(' ') && text.starts_with(' ') {
            last.text.push_str(&text[1..]);
        } else {
            last.text.push_str(text);
        }
        return;
    }
    spans.push(HtmlSpan {
        text: text.to_owned(),
        bold,
        italic,
        code,
        href,
    });
}

fn trim_edge_whitespace(spans: &mut Vec<HtmlSpan>) {
    while let Some(first) = spans.first_mut() {
        let trimmed = first.text.trim_start_matches([' ', '\t']);
        if trimmed.is_empty() {
            spans.remove(0);
        } else {
            if trimmed.len() != first.text.len() {
                first.text = trimmed.to_owned();
            }
            break;
        }
    }
    while let Some(last) = spans.last_mut() {
        let trimmed = last.text.trim_end_matches([' ', '\t']);
        if trimmed.is_empty() {
            spans.pop();
        } else {
            if trimmed.len() != last.text.len() {
                last.text = trimmed.to_owned();
            }
            break;
        }
    }
}

fn collapse_whitespace(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_ws = false;
    for ch in s.chars() {
        if ch.is_whitespace() {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            out.push(ch);
            prev_ws = false;
        }
    }
    out
}

fn find_tag_end(s: &str) -> Option<usize> {
    let mut quote: Option<u8> = None;
    for (idx, b) in s.bytes().enumerate() {
        match quote {
            Some(q) => {
                if b == q {
                    quote = None;
                }
            }
            None => {
                if b == b'"' || b == b'\'' {
                    quote = Some(b);
                } else if b == b'>' {
                    return Some(idx);
                }
            }
        }
    }
    None
}

fn split_tag_name_and_attrs(tag_body: &str) -> (&str, &str) {
    match tag_body.find(|c: char| c.is_ascii_whitespace()) {
        Some(pos) => (&tag_body[..pos], tag_body[pos..].trim()),
        None => (tag_body, ""),
    }
}

fn parse_attr(attrs: &str, name: &str) -> Option<String> {
    let bytes = attrs.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let key_start = i;
        while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'=' {
            i += 1;
        }
        let key = &attrs[key_start..i];
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let mut val = "";
        if i < bytes.len() && bytes[i] == b'=' {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < bytes.len() && (bytes[i] == b'"' || bytes[i] == b'\'') {
                let q = bytes[i];
                i += 1;
                let v_start = i;
                while i < bytes.len() && bytes[i] != q {
                    i += 1;
                }
                val = &attrs[v_start..i];
                if i < bytes.len() {
                    i += 1;
                }
            } else {
                let v_start = i;
                while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                val = &attrs[v_start..i];
            }
        }
        if key.eq_ignore_ascii_case(name) {
            return Some(val.to_owned());
        }
    }
    None
}

fn find_ascii_case_insensitive(haystack: &str, needle: &str) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.len() > h.len() {
        return None;
    }
    h.windows(n.len())
        .position(|w| w.eq_ignore_ascii_case(n))
}

fn decode_html_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        if let Some(semi) = after.find(';')
            && semi <= 12
        {
            let entity = &after[..semi];
            let decoded = match entity {
                "amp" => Some("&".to_owned()),
                "lt" => Some("<".to_owned()),
                "gt" => Some(">".to_owned()),
                "quot" => Some("\"".to_owned()),
                "apos" | "#39" | "#x27" => Some("'".to_owned()),
                "nbsp" => Some(" ".to_owned()),
                "mdash" => Some("—".to_owned()),
                "ndash" => Some("–".to_owned()),
                "hellip" => Some("…".to_owned()),
                "copy" => Some("©".to_owned()),
                _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                    u32::from_str_radix(&entity[2..], 16)
                        .ok()
                        .and_then(char::from_u32)
                        .map(|c| c.to_string())
                }
                _ if entity.starts_with('#') => entity[1..]
                    .parse::<u32>()
                    .ok()
                    .and_then(char::from_u32)
                    .map(|c| c.to_string()),
                _ => None,
            };
            if let Some(rep) = decoded {
                out.push_str(&rep);
                rest = &after[semi + 1..];
                continue;
            }
        }
        out.push('&');
        rest = after;
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draft_preview_wraps_and_returns_focus_to_the_editor() {
        let ctx = egui::Context::default();
        let field = Id::unique("draft-test");
        let images = [1, 2].map(|id| {
            let pixel = egui::ColorImage::new([1, 1], vec![Color32::RED]);
            crate::clipboard::pasted_image_from_color_image(id, &pixel).unwrap()
        });
        preview_attachments(&ctx, &images, 1, field);
        let key = |key| {
            let input = egui::RawInput {
                events: vec![egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }],
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                ui.interact(ui.max_rect(), field, Sense::focusable_noninteractive());
                show_lightbox_if_open(ui.ctx(), &Palette::for_theme(ThemeKind::HexuDark));
            });
            output.textures_delta.clear();
        };
        let gallery = || ctx.data(|d| d.get_temp::<LightboxState>(lightbox_id()));
        key(Key::ArrowRight);
        let first = gallery().unwrap();
        assert_eq!(first.index, 0);
        assert!(Arc::ptr_eq(first.images[0].bytes.as_ref().unwrap(), &images[0].png_bytes));
        key(Key::ArrowLeft);
        assert_eq!(gallery().unwrap().index, 1);
        key(Key::Escape);
        assert!(gallery().is_none());
        assert!(ctx.memory(|m| m.has_focus(field)));
    }

    #[test]
    fn lazy_svg_loader_detects_text_and_renders_both_kinds() {
        assert!(svg_has_text(br#"<svg><text x="0" y="10">hi</text></svg>"#));
        assert!(svg_has_text(br#"<svg><TEXT x="0" y="10">HI</TEXT></svg>"#));
        assert!(!svg_has_text(br#"<svg><path d="M0 0 L10 10"/></svg>"#));

        let ctx = egui::Context::default();
        install_fast_image_loaders(&ctx);
        assert!(ctx.is_loader_installed(LazySvgLoader::ID));

        let plain_svg: Arc<[u8]> =
            br##"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"><rect width="4" height="4" fill="#112233"/></svg>"##
                .as_slice()
                .into();
        let (w, h, rgba) =
            image_pixels(&ctx, "bytes://lazy-plain.svg", Some(&plain_svg)).expect("plain svg loads");
        assert_eq!((w, h), (8, 8));
        assert_eq!(rgba[..4], [0x11, 0x22, 0x33, 0xff]);
    }

    #[test]
    fn fitted_svg_loads_in_background_with_original_layout_size() {
        let ctx = egui::Context::default();
        install_fast_image_loaders(&ctx);
        let uri = "bytes://fitted.svg";
        ctx.include_bytes(
            uri,
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="12" height="6"/>"#.as_slice(),
        );
        let hint = SizeHint::Size {
            width: 40,
            height: 40,
            maintain_aspect_ratio: true,
        };
        assert!(matches!(ctx.try_load_image(uri, hint), Ok(ImagePoll::Pending { .. })));
        let image = (0..200).find_map(|_| match ctx.try_load_image(uri, hint).unwrap() {
            ImagePoll::Ready { image } => Some(image),
            ImagePoll::Pending { .. } => {
                std::thread::sleep(std::time::Duration::from_millis(10));
                None
            }
        }).expect("background raster completes");
        assert_eq!(image.resolution(), [40, 20]);
        assert_eq!(image.source_size(), vec2(12.0, 6.0));
    }

    #[test]
    fn offscreen_png_reserves_space_without_loading() {
        egui::__run_test_ui(|ui| {
            install_fast_image_loaders(ui.ctx());
            let uri = "bytes://offscreen.png";
            let mut png = Vec::new();
            image::RgbaImage::new(3, 2)
                .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
                .unwrap();
            let bytes = Arc::from(png);
            let p = Palette::for_theme(ThemeKind::PureBlack);
            ui.add_space(1000.0);
            let top = ui.cursor().top();
            ui.set_clip_rect(Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 400.0)));
            ui.spacing_mut().item_spacing.y = 0.0;
            show_image(ui, &p, uri.into(), Some(&bytes), "PNG", vec2(300.0, 420.0), vec2(300.0, 420.0));
            assert_eq!(ui.cursor().top() - top, 160.0);
            assert!(ui.ctx().try_load_bytes(uri).is_err());
        });
    }

    #[test]
    fn pictures_and_drawings_both_give_pixels_to_copy() {
        let ctx = egui::Context::default();
        egui_extras::install_image_loaders(&ctx);
        let mut png = Vec::new();
        image::RgbaImage::from_pixel(3, 2, image::Rgba([10, 20, 30, 255]))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="3" height="2"><rect width="3" height="2" fill="#0a141e"/></svg>"##;
        for (uri, bytes, expected) in [("bytes://a.png", png, (3, 2)), ("bytes://b.svg", svg.into(), (6, 4))] {
            let bytes: Arc<[u8]> = bytes.into();
            let load = || image_pixels(&ctx, uri, Some(&bytes));
            // Bitmaps decode on another thread.
            let pixels = (0..200).find_map(|_| {
                load().or_else(|| {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                    None
                })
            });
            let (width, height, rgba) = pixels.expect("the image loads");
            assert_eq!((width, height), expected, "{uri}");
            assert_eq!(rgba.len(), width * height * 4);
            assert_eq!(rgba[..4], [10, 20, 30, 255], "{uri}");
        }
    }

    #[test]
    fn timeline_inline_base64_reuses_worker_result_without_daemon() {
        let ctx = egui::Context::default();
        let src = "data:image/png;base64,iVBORw0KGgo=";
        let requests = Default::default();
        let images = DaemonImages { cache: &HashMap::new(), requests: &requests };
        let _ = images.source(&ctx, src, None);
        let entry = ctx.data(|d| {
            let id = Id::unique("inline_data_images");
            d.get_temp::<VecDeque<(u64, InlineData)>>(id).unwrap()[0].1.clone()
        });
        let bytes = entry.wait().as_ref().unwrap();
        assert_eq!(&**bytes, b"\x89PNG\r\n\x1a\n");
        let (uri, cached) = images.source(&ctx, src, None).unwrap();
        assert!(uri.ends_with(".png"));
        assert!(Arc::ptr_eq(bytes, &cached.unwrap()));
        assert!(requests.borrow().is_empty());
    }

    #[test]
    fn timeline_images_use_daemon_bytes_and_never_open_host_paths() {
        use crate::state::RemoteImageState;
        let ctx = egui::Context::default();
        let path = "/tmp/screens/setup 1.png";
        let bytes: Arc<[u8]> = Arc::from([1, 2, 3]);
        let cache = HashMap::from([
            (path.to_owned(), RemoteImageState::Loaded(bytes.clone(), 42)),
            ("/tmp/pending.png".into(), RemoteImageState::Pending),
            ("/tmp/gone.png".into(), RemoteImageState::Failed("gone".into())),
        ]);
        let requests = Default::default();
        let images = DaemonImages { cache: &cache, requests: &requests };
        for src in ["file:///tmp/screens/setup%201.png", "screens/setup%201.png"] {
            let (uri, loaded) = images.source(&ctx, src, Some("/tmp")).unwrap();
            assert!(uri.starts_with("bytes://"));
            assert!(Arc::ptr_eq(&loaded.unwrap(), &bytes));
        }
        assert_eq!(images.source(&ctx, "/tmp/pending.png", None), Err(None));
        assert_eq!(images.source(&ctx, "/tmp/gone.png", None), Err(Some("gone")));
        let url = "https://example.org/shot.png";
        assert_eq!(images.source(&ctx, url, None), Ok((url.into(), None)));
        assert!(requests.borrow().is_empty());
        assert_eq!(images.source(&ctx, r"C:\shots\setup.png", Some("/repo")), Err(None));
        assert_eq!(&*requests.borrow(), &["C:/shots/setup.png"]);
    }

    #[test]
    fn resolve_image_uri_handles_schemes_and_paths() {
        assert_eq!(
            resolve_image_uri("https://example.com/a.png", Some("/repo")),
            "https://example.com/a.png"
        );
        assert_eq!(
            resolve_image_uri("http://localhost:8080/x.jpg", None),
            "http://localhost:8080/x.jpg"
        );
        assert_eq!(
            resolve_image_uri("file:///tmp/a.png", Some("/repo")),
            "file:///tmp/a.png"
        );
        assert_eq!(
            resolve_image_uri("bytes://img-1.svg", None),
            "bytes://img-1.svg"
        );
        assert_eq!(
            resolve_image_uri("data:image/png;base64,AAA", None),
            "data:image/png;base64,AAA"
        );
        assert_eq!(
            resolve_image_uri("/foo/bar.png", Some("/repo")),
            "file:///foo/bar.png"
        );
        assert_eq!(
            resolve_image_uri("assets/shot.png", Some("/home/user/repo")),
            "file:///home/user/repo/assets/shot.png"
        );
        assert_eq!(
            resolve_image_uri("./img/../pic.webp", Some("/home/user/repo")),
            "file:///home/user/repo/pic.webp"
        );
    }

    #[test]
    fn images_shrink_to_fit_and_never_grow() {
        let bounds = vec2(400.0, 300.0);
        assert_eq!(fit_within(vec2(800.0, 300.0), bounds), vec2(400.0, 150.0));
        assert_eq!(fit_within(vec2(100.0, 600.0), bounds), vec2(50.0, 300.0));
        assert_eq!(fit_within(vec2(40.0, 20.0), bounds), vec2(40.0, 20.0));
    }

    #[test]
    fn parse_html_strips_script_style_head_and_parses_blocks() {
        let html = r#"
            <!DOCTYPE html>
            <html>
            <head><title>Ignored</title><style>body { color: red; }</style></head>
            <body>
                <h1>Hello &amp; Welcome</h1>
                <script>alert("no")</script>
                <p>Some <strong>bold</strong>, <em>italic</em>, and <code>code</code> with <a href="https://example.com">link</a>.</p>
                <ul><li>First</li><li>Second</li></ul>
                <blockquote>Quote text</blockquote>
                <hr/>
                <img src="pic.png" alt="Demo"/>
                <table><tr><th>A</th><th>B</th></tr><tr><td>1</td><td>2</td></tr></table>
            </body>
            </html>
        "#;
        let doc = parse_html(html);
        assert!(matches!(&doc[0], HtmlBlock::Heading { level: 1, .. }));
        assert!(doc.iter().any(|b| matches!(b, HtmlBlock::Paragraph(_))));
        assert!(doc.iter().any(|b| matches!(b, HtmlBlock::ListItem { .. })));
        assert!(doc.iter().any(|b| matches!(b, HtmlBlock::Blockquote(_))));
        assert!(doc.iter().any(|b| matches!(b, HtmlBlock::Rule)));
        assert!(doc.iter().any(|b| matches!(b, HtmlBlock::Image { src, alt } if src == "pic.png" && alt == "Demo")));
        assert!(doc.iter().any(|b| matches!(b, HtmlBlock::Table(rows) if rows.len() == 2)));
    }

    #[test]
    fn lightbox_zoom_keeps_anchor_stationary_and_clamps() {
        let mut view = LightboxView::default();
        let center = pos2(500.0, 400.0);
        let anchor = pos2(600.0, 450.0);
        apply_lightbox_zoom(&mut view, 2.0, anchor, center);
        assert_eq!(view.zoom, 2.0);
        // Point `(100, 50)` from center doubles to `(200, 100)`, so pan shifts `(-100, -50)`.
        assert_eq!(view.pan, vec2(-100.0, -50.0));
        assert!(view.interacted);

        apply_lightbox_zoom(&mut view, 100.0, center, center);
        assert_eq!(view.zoom, LIGHTBOX_MAX_ZOOM);

        apply_lightbox_zoom(&mut view, 0.001, center, center);
        assert_eq!(view.zoom, LIGHTBOX_MIN_ZOOM);

        set_lightbox_zoom_at(&mut view, 1.0, anchor, center);
        assert_eq!(view.zoom, 1.0);
        assert_eq!(view.pan, Vec2::ZERO);
    }

    #[test]
    fn lightbox_toggle_zoom_switches_between_fit_and_native_or_2x() {
        let mut view = LightboxView::default();
        // Large 1500x844 image fitted to 750x422: toggles between Fit (50%) and 1:1 (100%).
        let target = toggle_zoom_target(&view, vec2(750.0, 422.0), vec2(1500.0, 844.0), false);
        assert!((target - 2.0).abs() < 1e-4);
        view.zoom = target;
        assert_eq!(display_scale_percent(&view, vec2(750.0, 422.0), vec2(1500.0, 844.0), false), 100.0);
        assert_eq!(toggle_zoom_target(&view, vec2(750.0, 422.0), vec2(1500.0, 844.0), false), 1.0);

        // Small 400x300 image already at 1:1 toggles between 100% and 200%.
        let small_view = LightboxView::default();
        assert_eq!(toggle_zoom_target(&small_view, vec2(400.0, 300.0), vec2(400.0, 300.0), false), 2.0);
        assert_eq!(toggle_zoom_target(&small_view, vec2(800.0, 600.0), vec2(400.0, 300.0), true), 2.0);
    }

    #[test]
    fn lightbox_pan_clamp_centers_when_smaller_and_bounds_when_larger() {
        let mut view = LightboxView { zoom: 2.0, pan: vec2(999.0, -999.0), ..Default::default() };
        clamp_lightbox_pan(&mut view, vec2(500.0, 400.0), vec2(800.0, 600.0));
        assert_eq!(view.pan, Vec2::ZERO);

        view.pan = vec2(999.0, -999.0);
        clamp_lightbox_pan(&mut view, vec2(1200.0, 900.0), vec2(800.0, 600.0));
        assert_eq!(view.pan, vec2(232.0, -182.0));
    }

    #[test]
    fn lightbox_minimap_roundtrips_viewport_and_navigation() {
        let canvas = Rect::from_min_size(pos2(0.0, 48.0), vec2(800.0, 600.0));
        let image_rect = Rect::from_center_size(canvas.center(), vec2(1600.0, 1200.0));
        let mini_img = Rect::from_min_size(pos2(600.0, 500.0), vec2(160.0, 120.0));
        let vp = minimap_viewport_rect(mini_img, image_rect, canvas);
        assert_eq!(vp, Rect::from_min_size(pos2(640.0, 530.0), vec2(80.0, 60.0)));

        // Clicking the top-left corner of the minimap pans toward the top-left of the image.
        let pan = pan_for_minimap_pos(mini_img.left_top(), mini_img, image_rect.size(), canvas.center(), canvas.center());
        assert_eq!(pan, vec2(800.0, 600.0));
    }

    #[test]
    fn lightbox_backdrop_cycles_through_all_modes() {
        let b = LightboxBackdrop::Dark;
        assert_eq!(b.next(), LightboxBackdrop::Checker);
        assert_eq!(b.next().next(), LightboxBackdrop::Light);
        assert_eq!(b.next().next().next(), LightboxBackdrop::Dark);
    }

    #[test]
    fn lightbox_keyboard_controls_zoom_backdrop_and_close() {
        let ctx = egui::Context::default();
        install_fast_image_loaders(&ctx);
        let uri = "bytes://lightbox-test.png";
        let mut png = Vec::new();
        image::RgbaImage::from_pixel(1200, 800, image::Rgba([20, 40, 80, 255]))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let bytes: Arc<[u8]> = Arc::from(png);
        ctx.data_mut(|d| {
            d.insert_temp(
                lightbox_id(),
                LightboxState::single(uri.into(), "Shot".into(), Some(bytes)),
            );
        });
        let p = Palette::for_theme(ThemeKind::PureBlack);
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(900.0, 648.0));

        // Wait until the PNG decodes so texture-dependent zoom shortcuts apply.
        for _ in 0..200 {
            let input = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
            ctx.run_ui(input, |ui| show_lightbox_if_open(ui.ctx(), &p)).textures_delta.clear();
            if matches!(
                ctx.try_load_texture(uri, egui::TextureOptions::default(), SizeHint::default()),
                Ok(TexturePoll::Ready { .. })
            ) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }

        let press = |key: Key| {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                events: vec![egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }],
                ..Default::default()
            };
            ctx.run_ui(input, |ui| show_lightbox_if_open(ui.ctx(), &p)).textures_delta.clear();
        };

        press(Key::Plus);
        press(Key::B);
        let state = ctx
            .data(|d| d.get_temp::<LightboxState>(lightbox_id()))
            .expect("lightbox remains open");
        assert!((state.view.zoom - 1.25).abs() < 1e-4);
        assert_eq!(state.view.backdrop, LightboxBackdrop::Checker);

        press(Key::Num0);
        let state = ctx
            .data(|d| d.get_temp::<LightboxState>(lightbox_id()))
            .expect("lightbox remains open after reset");
        assert_eq!(state.view.zoom, 1.0);
        assert_eq!(state.view.pan, Vec2::ZERO);

        press(Key::Escape);
        assert!(!is_lightbox_open(&ctx));
    }

    #[test]
    fn zen_timeline_reuses_chat_image_texture_through_both_transitions() {
        use crate::state::{AgentTimeline, RemoteImageState, TimelineRow, TimelineRowKind};
        use crate::ui::{render_app, tests::test_ctx_and_state};

        let (ctx, mut state) = test_ctx_and_state();
        state.agents.get_mut("agent-0").unwrap().snapshot.status = "idle".into();
        state.frame_stats.show_hud = false;
        state.config.animate_interface = true;
        state.config.zen_mode = false;
        state.show_left_sidebar = true;
        state.show_right_explorer = true;
        state.sync_theme(&ctx);

        let mut png = Vec::new();
        image::RgbaImage::from_pixel(1600, 200, image::Rgba([30, 140, 240, 255]))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let path = "/tmp/zen-panorama.png";
        let revision = u64::MAX;
        let uri = format!("bytes://timeline-{revision}.png");
        state.remote_images.insert(path.into(), RemoteImageState::Loaded(png.into(), revision));
        let timeline = state.timelines.entry("agent-0".into())
            .or_insert_with(|| AgentTimeline::new("agent-0"));
        timeline.loaded = true;
        timeline.rows.push(TimelineRow {
            id: 1,
            time: String::new(),
            ts_secs: None,
            last_height: 0.0,
            kind: TimelineRowKind::Assistant {
                md: CachedMarkdown::from_text(format!("![image]({path})")),
                message_id: None,
            },
            turn_id: None,
            turn_metrics: Vec::new(),
        });

        let ctx_id = preview_ctx_id(&ctx);
        let mut time = 10.0;
        let mut frame = |state: &mut crate::state::AppState| {
            time += 1.0 / 60.0;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1280.0, 820.0))),
                time: Some(time),
                ..Default::default()
            };
            ctx.run_ui(input, |ui| render_app(ui, state))
        };
        let cache_key_matches = |key: &InlinePreviewKey| key.ctx_id == ctx_id && key.uri == uri;
        let (key, texture) = (0..400).find_map(|_| {
            frame(&mut state).textures_delta.clear();
            let guard = InlineRasterLoader::global().state.lock().unwrap();
            let uploaded = guard.entries.iter().find_map(|(key, entry)| match entry {
                InlinePreviewEntry::Uploaded { handle, .. } if cache_key_matches(key) => {
                    Some((key.clone(), handle.id()))
                }
                _ => None,
            });
            drop(guard);
            if uploaded.is_none() {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            uploaded
        }).expect("initial chat image uploads");

        let image_rect = |mut out: egui::FullOutput| {
            let uploaded = out.textures_delta.set.iter().any(|(id, _)| *id == texture);
            let freed = out.textures_delta.free.contains(&texture);
            out.textures_delta.clear();
            assert!(!uploaded && !freed, "chat image texture changed");
            let guard = InlineRasterLoader::global().state.lock().unwrap();
            assert_eq!(guard.entries.keys().filter(|other| cache_key_matches(other)).count(), 1);
            assert!(guard.entries.contains_key(&key));
            assert!(!guard.pending_decodes.iter().any(&cache_key_matches), "chat image decode queued");
            drop(guard);

            ctx.tessellate(out.shapes, out.pixels_per_point).iter().find_map(|primitive| {
                match &primitive.primitive {
                    egui::epaint::Primitive::Mesh(mesh) if mesh.texture_id == texture => {
                        Some(mesh.calc_bounds())
                    }
                    _ => None,
                }
            }).expect("original chat image is visible")
        };

        let mut normal = Rect::NOTHING;
        for _ in 0..80 {
            normal = image_rect(frame(&mut state));
        }
        for zen in [true, false] {
            state.config.zen_mode = zen;
            let mut saw_blend = false;
            let mut rect = normal;
            for _ in 0..90 {
                rect = image_rect(frame(&mut state));
                let gray = crate::motion::desaturation();
                saw_blend |= gray > 0.0 && gray < 1.0;
            }
            assert!(saw_blend);
            assert!(!state.zen_panels.moving(zen));
            assert_eq!(crate::motion::desaturation(), if zen { 1.0 } else { 0.0 });
            if zen {
                assert!(rect.width() > normal.width(), "the chat image reflows as the docks close");
            } else {
                assert_eq!(rect.width(), normal.width());
            }
        }
    }

    #[test]
    fn preview_outcomes_keep_recent_errors_and_fallbacks_at_capacity() {
        let mut state = InlineRasterState::default();
        for i in 0..MAX_INLINE_OUTCOMES {
            state.remember_outcome(i.to_string(), PreviewOutcome::Fallback);
        }
        state.remember_outcome("1".into(), PreviewOutcome::Error("invalid".into()));
        assert_eq!(state.outcome_order.len(), MAX_INLINE_OUTCOMES);

        state.remember_outcome("missing".into(), PreviewOutcome::Error("missing file".into()));
        assert!(!state.outcomes.contains_key("0"));
        assert!(matches!(state.outcomes.get("1"), Some(PreviewOutcome::Error(_))));
        state.remember_outcome("animated".into(), PreviewOutcome::Fallback);
        assert!(!state.outcomes.contains_key("1"));
        assert!(matches!(state.outcomes.get("missing"), Some(PreviewOutcome::Error(e)) if e == "missing file"));
        assert!(matches!(state.outcomes.get("animated"), Some(PreviewOutcome::Fallback)));
        assert_eq!(state.outcomes.len(), MAX_INLINE_OUTCOMES);
        assert_eq!(state.outcome_order.len(), MAX_INLINE_OUTCOMES);
    }

    #[test]
    fn inline_raster_preview_downscales_preserves_natural_size_and_caches_hits() {
        let dir = std::env::temp_dir().join(format!("hexu-ui-inline-raster-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("big.png");
        image::RgbaImage::from_pixel(1200, 800, image::Rgba([30, 60, 90, 255]))
            .save(&file)
            .unwrap();
        let uri = format!("file://{}", file.to_string_lossy());
        let ctx = egui::Context::default();
        let loader = InlineRasterLoader::global();

        let wait_ready = |bounds: Vec2, scale: f32, want_size: Vec2| -> (SizedTexture, Vec2) {
            for _ in 0..200 {
                let mut got = None;
                let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                    if let InlineRasterPoll::Ready { texture, natural } =
                        poll_inline_raster(ui.ctx(), &uri, None, bounds, scale)
                        && texture.size == want_size
                    {
                        got = Some((texture, natural));
                    }
                });
                out.textures_delta.clear();
                if let Some(res) = got {
                    return res;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            panic!("timed out waiting for inline preview {want_size:?}");
        };

        let (tex1, nat1) = wait_ready(vec2(300.0, 200.0), 1.0, vec2(300.0, 200.0));
        assert_eq!(nat1, vec2(1200.0, 800.0), "natural dimensions preserved");
        assert_eq!(tex1.size, vec2(300.0, 200.0), "downscaled to display pixels");

        let counts = || {
            let g = loader.state.lock().unwrap();
            (g.hits, g.decodes)
        };
        // Tests that run at the same time share the counters, so an attempt can count theirs too.
        let mut attempts = (0..100).map(|_| {
            let (hits, decodes) = counts();
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                match poll_inline_raster(ui.ctx(), &uri, None, vec2(300.0, 200.0), 1.0) {
                    InlineRasterPoll::Ready { texture, natural } => {
                        assert_eq!(texture.size, vec2(300.0, 200.0));
                        assert_eq!(natural, vec2(1200.0, 800.0));
                    }
                    _ => panic!("expected cache hit"),
                }
            });
            out.textures_delta.clear();
            let (hits_after, decodes_after) = counts();
            std::thread::sleep(std::time::Duration::from_millis(5));
            (hits_after - hits, decodes_after - decodes)
        });
        assert!(attempts.any(|added| added == (1, 0)), "one cache hit and no decode");
        let (_, decodes_after) = counts();

        // Changing scale must decode a fresh preview at the higher pixel density.
        let (tex2, nat2) = wait_ready(vec2(300.0, 200.0), 2.0, vec2(600.0, 400.0));
        assert_eq!(nat2, vec2(1200.0, 800.0));
        assert_eq!(tex2.size, vec2(600.0, 400.0));
        assert!(loader.state.lock().unwrap().decodes > decodes_after);

        // SVG URIs must fall back to LazySvgLoader.
        assert!(matches!(
            poll_inline_raster(&ctx, "file:///tmp/diagram.svg", None, vec2(300.0, 200.0), 1.0),
            InlineRasterPoll::Fallback
        ));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unhovered_inline_image_does_not_schedule_tooltip_repaint_while_scrolling() {
        let ctx = egui::Context::default();
        install_fast_image_loaders(&ctx);
        let uri = "bytes://scroll-no-tooltip.png";
        let mut png = Vec::new();
        image::RgbaImage::from_pixel(40, 30, image::Rgba([10, 20, 30, 255]))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let bytes: Arc<[u8]> = Arc::from(png);
        let p = Palette::for_theme(ThemeKind::PureBlack);
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0));

        // Wait until the inline raster preview uploads.
        for _ in 0..200 {
            let mut ready = false;
            let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
                show_image(ui, &p, uri.into(), Some(&bytes), "PNG", vec2(300.0, 200.0), vec2(300.0, 200.0));
                ready = matches!(
                    poll_inline_raster(ui.ctx(), uri, Some(&bytes), vec2(300.0, 200.0), 1.0),
                    InlineRasterPoll::Ready { .. }
                );
            });
            out.textures_delta.clear();
            if ready {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }

        // Settle layout and animations after the preview becomes ready.
        for t in [1.0, 2.0, 3.0] {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(t),
                    events: vec![egui::Event::PointerMoved(pos2(700.0, 500.0))],
                    ..Default::default()
                },
                |ui| {
                    show_image(ui, &p, uri.into(), Some(&bytes), "PNG", vec2(300.0, 200.0), vec2(300.0, 200.0));
                },
            );
            out.textures_delta.clear();
        }

        // Observe repaint requests emitted directly by `show_image` while scrolling unhovered.
        let in_show_image = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let requested = Arc::new(Mutex::new(Vec::<std::time::Duration>::new()));
        let obs_flag = Arc::clone(&in_show_image);
        let obs_log = Arc::clone(&requested);
        ctx.set_repaint_observer(move |req| {
            if obs_flag.load(Relaxed) {
                obs_log.lock().unwrap().push(req.delay);
            }
        });

        let scroll_input = egui::RawInput {
            screen_rect: Some(screen),
            time: Some(5.0),
            events: vec![
                egui::Event::PointerMoved(pos2(700.0, 500.0)),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: vec2(0.0, -30.0),
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Wheel,
                    modifiers: Modifiers::NONE,
                },
            ],
            ..Default::default()
        };
        let mut out = ctx.run_ui(scroll_input, |ui| {
            in_show_image.store(true, Relaxed);
            show_image(ui, &p, uri.into(), Some(&bytes), "PNG", vec2(300.0, 200.0), vec2(300.0, 200.0));
            in_show_image.store(false, Relaxed);
        });
        out.textures_delta.clear();

        let follow_input = egui::RawInput {
            screen_rect: Some(screen),
            time: Some(5.05),
            events: Vec::new(),
            ..Default::default()
        };
        let mut out = ctx.run_ui(follow_input, |ui| {
            in_show_image.store(true, Relaxed);
            show_image(ui, &p, uri.into(), Some(&bytes), "PNG", vec2(300.0, 200.0), vec2(300.0, 200.0));
            in_show_image.store(false, Relaxed);
        });
        out.textures_delta.clear();

        let delays = requested.lock().unwrap().clone();
        assert!(
            delays.is_empty(),
            "unhovered image should not request tooltip repaint on scroll, got {delays:?}"
        );
    }

    #[test]
    fn lightbox_scrollwheel_zooms_and_blocks_background_scroll() {
        let ctx = egui::Context::default();
        install_fast_image_loaders(&ctx);
        let p = Palette::for_theme(ThemeKind::HexuDark);
        let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 700.0));
        let pixel = egui::ColorImage::new([200, 150], vec![Color32::from_rgb(40, 120, 200); 200 * 150]);
        let img = crate::clipboard::pasted_image_from_color_image(1, &pixel).unwrap();
        let field = Id::unique("lightbox-wheel-field");
        preview_attachments(&ctx, &[img], 0, field);

        let time = std::cell::Cell::new(0.0f64);
        let mut bg_offset = 240.0f32;
        let run_frame = |events: Vec<egui::Event>, init_offset: Option<f32>| -> (f32, Vec2) {
            let t = time.get() + 1.0 / 60.0;
            time.set(t);
            let input = egui::RawInput {
                screen_rect: Some(screen),
                time: Some(t),
                predicted_dt: 1.0 / 60.0,
                events,
                ..Default::default()
            };
            let mut offset_out = 0.0;
            let mut remaining_delta = Vec2::ZERO;
            let mut out = ctx.run_ui(input, |ui| {
                let mut area = egui::ScrollArea::vertical()
                    .id_salt("bg_scroll_under_lightbox")
                    .auto_shrink([false, false]);
                if let Some(off) = init_offset {
                    area = area.vertical_scroll_offset(off);
                }
                let scroll = area.show(ui, |ui| {
                    ui.allocate_space(vec2(900.0, 2400.0));
                });
                offset_out = scroll.state.clamped_offset().y;
                show_lightbox_if_open(ui.ctx(), &p);
                remaining_delta = ui.input(|i| i.smooth_scroll_delta);
            });
            out.textures_delta.clear();
            (offset_out, remaining_delta)
        };

        // Prime background scroll offset and wait for texture + area sizing pass to finish.
        let center = pos2(500.0, 400.0);
        let (off, _) = run_frame(vec![egui::Event::PointerMoved(center)], Some(bg_offset));
        bg_offset = off;
        for _ in 0..80 {
            let (off, _) = run_frame(vec![egui::Event::PointerMoved(center)], None);
            bg_offset = off;
            let ready = ctx
                .data(|d| d.get_temp::<LightboxState>(lightbox_id()))
                .and_then(|g| g.images.first().map(|img| img.uri.clone()))
                .is_some_and(|uri| {
                    matches!(
                        ctx.try_load_texture(&uri, Default::default(), SizeHint::default()),
                        Ok(TexturePoll::Ready { .. })
                    )
                });
            if ready && time.get() > 0.2 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }

        let zoom0 = lightbox_zoom(&ctx).expect("lightbox open");
        assert!((zoom0 - 1.0).abs() < 1e-4);

        // Plain wheel up zooms in and never scrolls the background ScrollArea.
        let wheel_up = egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: vec2(0.0, 2.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: Modifiers::NONE,
        };
        let (off, rem) = run_frame(vec![egui::Event::PointerMoved(center), wheel_up], None);
        assert_eq!(rem, Vec2::ZERO, "lightbox must consume smooth_scroll_delta");
        assert!((off - bg_offset).abs() < 0.01, "background scrolled on wheel up: {bg_offset} -> {off}");
        for _ in 0..10 {
            let (off, rem) = run_frame(Vec::new(), None);
            assert_eq!(rem, Vec2::ZERO);
            assert!((off - bg_offset).abs() < 0.01);
        }
        let zoom_up = lightbox_zoom(&ctx).expect("lightbox open");
        assert!(zoom_up > zoom0 + 0.1, "wheel up must zoom in: {zoom0} -> {zoom_up}");

        // Plain wheel down zooms out and still never scrolls the background ScrollArea.
        let wheel_down = egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: vec2(0.0, -4.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: Modifiers::NONE,
        };
        let (off, rem) = run_frame(vec![egui::Event::PointerMoved(center), wheel_down], None);
        assert_eq!(rem, Vec2::ZERO);
        assert!((off - bg_offset).abs() < 0.01, "background scrolled on wheel down: {bg_offset} -> {off}");
        for _ in 0..10 {
            let (off, _) = run_frame(Vec::new(), None);
            assert!((off - bg_offset).abs() < 0.01);
        }
        let zoom_down = lightbox_zoom(&ctx).expect("lightbox open");
        assert!(zoom_down < zoom_up - 0.1, "wheel down must zoom out: {zoom_up} -> {zoom_down}");

        // Ctrl/Cmd + wheel up zooms in and does not scroll background.
        let cmd_wheel_up = egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: vec2(0.0, 2.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: Modifiers::COMMAND,
        };
        let (off, _) = run_frame(vec![egui::Event::PointerMoved(center), cmd_wheel_up], None);
        assert!((off - bg_offset).abs() < 0.01);
        for _ in 0..10 {
            let (off, _) = run_frame(Vec::new(), None);
            assert!((off - bg_offset).abs() < 0.01);
        }
        let zoom_cmd_up = lightbox_zoom(&ctx).expect("lightbox open");
        assert!(
            zoom_cmd_up > zoom_down + 0.05,
            "command+wheel up must zoom in: {zoom_down} -> {zoom_cmd_up}"
        );

        // Once settled, an idle frame must not request repaints from show_lightbox_if_open.
        for _ in 0..20 {
            run_frame(Vec::new(), None);
        }
        let in_lightbox = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let repaints = Arc::new(Mutex::new(Vec::<std::time::Duration>::new()));
        let flag = Arc::clone(&in_lightbox);
        let log = Arc::clone(&repaints);
        ctx.set_repaint_observer(move |req| {
            if flag.load(Relaxed) {
                log.lock().unwrap().push(req.delay);
            }
        });
        let next_t = time.get() + 1.0 / 60.0;
        time.set(next_t);
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                time: Some(next_t),
                predicted_dt: 1.0 / 60.0,
                ..Default::default()
            },
            |ui| {
                in_lightbox.store(true, Relaxed);
                show_lightbox_if_open(ui.ctx(), &p);
                in_lightbox.store(false, Relaxed);
            },
        );
        out.textures_delta.clear();
        assert!(
            repaints.lock().unwrap().is_empty(),
            "settled lightbox should not request idle repaints: {:?}",
            *repaints.lock().unwrap()
        );
    }
}
