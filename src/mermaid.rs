//! Native, off-thread Mermaid diagram rendering with Paseo theme matching and interactive
//! inline and fullscreen zoom/pan viewports.

use crate::icons::Icon;
use crate::markdown::{code_area, highlighted_source};
use crate::session::{recall, remember_flag};
use crate::theme::{Palette, contrast, ui_font, ui_row};
use crate::ui::widgets::{
    IconButton, copy_button, copy_icon, hover_fill, mark_copied, paint_icon, paint_spinner,
    paint_truncated_text, segmented_control, titled_block, tooltip, tooltip_text,
};
use crossbeam_channel::{Sender, unbounded};
use egui::{
    Align2, Color32, ColorImage, CornerRadius, CursorIcon, Id, Key, Margin, Modifiers, Pos2, Rect,
    Sense, Stroke, StrokeKind, TextureHandle, TextureOptions, Ui, Vec2, pos2, vec2,
};
use fastframe_fonts::{INTER_REGULAR, Weight};
use merman::svg::SvgPipeline;
use merman::theme::{Appearance, ThemeCompiler, ThemeSelection};
use merman::{OperationControl, Renderer};
use resvg::{tiny_skia, usvg};
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

const MAX_CACHE_ENTRIES: usize = 128;
const MIN_INLINE_HEIGHT: f32 = 120.0;
const MAX_INLINE_HEIGHT: f32 = 640.0;
const CANVAS_PADDING: f32 = 16.0;
const FULLSCREEN_PADDING: f32 = 28.0;
const INLINE_MIN_ZOOM: f32 = 0.5;
const INLINE_MAX_ZOOM: f32 = 6.0;
const FULLSCREEN_MIN_ZOOM: f32 = 0.25;
const FULLSCREEN_MAX_ZOOM: f32 = 8.0;
const MAX_RASTER_DIM: u32 = 4096;
const CLIPBOARD_RASTER_DIM: u32 = 2048;
/// How long a failing prefix keeps showing the previous valid diagram while streaming.
const STREAMING_GRACE_SECS: f64 = 1.5;
/// How long the zoom rests before the diagram is drawn at that exact size.
const ZOOM_SETTLE_SECS: f64 = 0.15;
const WORKER_THREADS: usize = 2;

/// Sizes kept per diagram: at rest inline, in the explorer and fullscreen, and one zoomed.
const MAX_RASTERS: usize = 4;

/// Quantized raster resolution tiers so smooth zooming triggers at most a few re-rasters.
const RASTER_TIERS: [u32; 7] = [512, 768, 1024, 1536, 2048, 3072, MAX_RASTER_DIM];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct ThemeKey {
    dark: bool,
    high_contrast: bool,
    canvas: [u8; 3],
    surface0: [u8; 3],
    surface2: [u8; 3],
    surface3: [u8; 3],
    surface4: [u8; 3],
    foreground: [u8; 3],
    foreground_muted: [u8; 3],
    accent: [u8; 3],
    accent_bright: [u8; 3],
    info: [u8; 3],
    success: [u8; 3],
    warn: [u8; 3],
    danger: [u8; 3],
}

impl ThemeKey {
    fn from_palette(p: &Palette) -> Self {
        let rgb = |c: Color32| [c.r(), c.g(), c.b()];
        Self {
            dark: p.dark,
            high_contrast: p.high_contrast,
            canvas: rgb(p.block_fill()),
            surface0: rgb(p.surface0),
            surface2: rgb(p.surface2),
            surface3: rgb(p.surface3),
            surface4: rgb(p.surface4),
            foreground: rgb(p.foreground),
            foreground_muted: rgb(p.foreground_muted),
            accent: rgb(p.accent),
            accent_bright: rgb(p.accent_bright),
            info: rgb(p.dot_running),
            success: rgb(p.status_success),
            warn: rgb(p.status_warning),
            danger: rgb(p.status_danger),
        }
    }

    fn canvas_color(self) -> Color32 {
        Color32::from_rgb(self.canvas[0], self.canvas[1], self.canvas[2])
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct DiagramKey {
    source_hash: u64,
    theme: ThemeKey,
}

struct Raster {
    /// Pixels along the longer side.
    longest: u32,
    texture: TextureHandle,
    last_used: u64,
}

#[derive(Default)]
struct RasterState {
    ready: Vec<Raster>,
    in_flight: Option<u32>,
}

struct CompiledDiagram {
    svg: Arc<str>,
    family: &'static str,
    /// Tight content bounds excluding uneven diagram margins.
    content: usvg::Rect,
    natural_size: Vec2,
    tree: usvg::Tree,
    bg: Color32,
    rasters: Mutex<RasterState>,
}

/// Available bounds and maximum display size.
#[derive(Clone, Copy)]
struct Fit {
    bounds: Vec2,
    max_scale: f32,
}

impl Fit {
    fn inline(width: f32) -> Self {
        let height = MAX_INLINE_HEIGHT - 2.0 * CANVAS_PADDING;
        Self {
            bounds: vec2((width - 2.0 * CANVAS_PADDING).max(64.0), height),
            max_scale: 1.0,
        }
    }

    fn fullscreen(canvas: Rect) -> Self {
        Self {
            bounds: canvas.shrink(FULLSCREEN_PADDING).size(),
            max_scale: 3.0,
        }
    }

    fn size(self, natural: Vec2) -> Vec2 {
        let scale = (self.bounds.x / natural.x)
            .min(self.bounds.y / natural.y)
            .clamp(0.01, self.max_scale);
        natural * scale
    }
}

/// Pixels along the longer side of `size` in points, which keeps text sharp.
fn exact_longest(size: Vec2, ppp: f32) -> u32 {
    ((size.max_elem() * ppp).round() as u32).max(1)
}

enum CacheState {
    Pending,
    Ready(Arc<CompiledDiagram>),
    Failed(String),
}

struct CacheEntry {
    state: CacheState,
    last_used: u64,
}

enum WorkItem {
    Compile {
        key: DiagramKey,
        source: Arc<str>,
        fit: Fit,
        ctx: egui::Context,
    },
    Reraster {
        diagram: Arc<CompiledDiagram>,
        longest: u32,
        ctx: egui::Context,
    },
}

struct MermaidEngine {
    tx: Sender<WorkItem>,
    cache: Arc<Mutex<HashMap<DiagramKey, CacheEntry>>>,
    tick: AtomicU64,
}

static ENGINE: OnceLock<MermaidEngine> = OnceLock::new();
static SVG_OPTIONS: OnceLock<usvg::Options<'static>> = OnceLock::new();

fn engine() -> &'static MermaidEngine {
    ENGINE.get_or_init(|| {
        let (tx, rx) = unbounded::<WorkItem>();
        let cache = Arc::new(Mutex::new(HashMap::new()));
        for i in 0..WORKER_THREADS {
            let rx = rx.clone();
            let cache = Arc::clone(&cache);
            let _ = std::thread::Builder::new()
                .name(format!("hexu-mermaid-{i}"))
                .spawn(move || {
                    crate::perf::lower_worker_thread_priority();
                    worker_loop(rx, cache);
                });
        }
        MermaidEngine {
            tx,
            cache,
            tick: AtomicU64::new(1),
        }
    })
}

pub(crate) fn svg_options() -> &'static usvg::Options<'static> {
    SVG_OPTIONS.get_or_init(|| {
        let mut opt = usvg::Options::default();
        let db = opt.fontdb_mut();
        // Prefer interface fonts so text matches the UI.
        let fonts = fastframe_fonts::FontSetup::default()
            .system_fallbacks(false)
            .definitions()
            .font_data;
        let mut loaded: Vec<&[u8]> = Vec::new();
        for (key, data) in &fonts {
            let bytes: &[u8] = (*data.font).as_ref();
            // Every weight is the same file.
            if key != INTER_REGULAR && loaded.contains(&bytes) {
                continue;
            }
            loaded.push(bytes);
            let source = usvg::fontdb::Source::Binary(Arc::clone(&data.font));
            let ids = db.load_font_source(source);
            // Diagrams ask for Inter, but the face in use can have another name.
            if key == INTER_REGULAR
                && let Some(mut face) = ids.first().and_then(|&id| db.face(id)).cloned()
            {
                let english = usvg::fontdb::Language::English_UnitedStates;
                face.families = vec![("Inter".to_owned(), english)];
                db.push_face_info(face);
                db.set_sans_serif_family("Inter");
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        db.load_system_fonts();
        opt
    })
}

fn worker_loop(rx: crossbeam_channel::Receiver<WorkItem>, cache: Arc<Mutex<HashMap<DiagramKey, CacheEntry>>>) {
    let renderer = Renderer::new();
    let mut themes: HashMap<ThemeKey, ThemeSelection> = HashMap::new();
    while let Ok(item) = rx.recv() {
        match item {
            WorkItem::Compile {
                key,
                source,
                fit,
                ctx,
            } => {
                let theme = themes
                    .entry(key.theme)
                    .or_insert_with(|| compile_theme_selection(key.theme))
                    .clone();
                let next_state = match compile_diagram(&renderer, &source, theme, key.theme.canvas_color()) {
                    Ok(diagram) => {
                        let size = fit.size(diagram.natural_size);
                        diagram.add_raster(&ctx, exact_longest(size, ctx.pixels_per_point()));
                        CacheState::Ready(Arc::new(diagram))
                    }
                    Err(err) => CacheState::Failed(err),
                };
                {
                    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(entry) = guard.get_mut(&key) {
                        entry.state = next_state;
                    }
                }
                ctx.request_repaint();
            }
            WorkItem::Reraster {
                diagram,
                longest,
                ctx,
            } => {
                diagram.add_raster(&ctx, longest);
                ctx.request_repaint();
            }
        }
    }
}

impl CompiledDiagram {
    fn rasters(&self) -> std::sync::MutexGuard<'_, RasterState> {
        self.rasters.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Draws the diagram at a size and keeps it, in place of the size not used for longest.
    fn add_raster(&self, ctx: &egui::Context, longest: u32) {
        let image = self.rasterize(longest, 0.0);
        let mut rasters = self.rasters();
        rasters.in_flight = None;
        let Some(image) = image else {
            return;
        };
        if rasters.ready.len() >= MAX_RASTERS {
            let oldest = rasters.ready.iter().enumerate().min_by_key(|(_, r)| r.last_used);
            if let Some((i, _)) = oldest {
                rasters.ready.swap_remove(i);
            }
        }
        rasters.ready.push(Raster {
            longest,
            texture: ctx.load_texture("paseo-mermaid", image, TextureOptions::LINEAR),
            last_used: ctx.cumulative_pass_nr(),
        });
    }

    /// Texture for `longest` px, falling back to closest cached size.
    fn texture(self: &Arc<Self>, ctx: &egui::Context, longest: u32) -> Option<TextureHandle> {
        let mut rasters = self.rasters();
        let exact = rasters.ready.iter().any(|r| r.longest == longest);
        if !exact && rasters.in_flight.is_none() {
            rasters.in_flight = Some(longest);
            let _ = engine().tx.send(WorkItem::Reraster {
                diagram: Arc::clone(self),
                longest,
                ctx: ctx.clone(),
            });
        }
        let raster = rasters.ready.iter_mut().min_by_key(|r| r.longest.abs_diff(longest))?;
        raster.last_used = ctx.cumulative_pass_nr();
        Some(raster.texture.clone())
    }

    /// Paints the diagram centred on `center` as large as `size` in points.
    fn paint(
        self: &Arc<Self>,
        painter: &egui::Painter,
        p: &Palette,
        center: Pos2,
        size: Vec2,
        view: &ViewportState,
    ) {
        let ctx = painter.ctx();
        let ppp = ctx.pixels_per_point();
        let size = size * view.zoom;
        let exact = exact_longest(size, ppp);
        let resting = ctx.input(|i| i.time) - view.zoomed_at;
        let longest = if resting >= ZOOM_SETTLE_SECS {
            exact.min(MAX_RASTER_DIM)
        } else {
            let left = ZOOM_SETTLE_SECS - resting;
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(left));
            quantize_raster_dim(exact)
        };
        let Some(texture) = self.texture(ctx, longest) else {
            paint_spinner(painter, center, 8.0, p.foreground_muted, ctx.input(|i| i.time));
            ctx.request_repaint();
            return;
        };
        let mut rect = Rect::from_center_size(center, size);
        let pixels = texture.resolution_vec2();
        if pixels.max_elem() == exact as f32 {
            // One texel per pixel.
            let min = (rect.min.to_vec2() * ppp).round() / ppp;
            rect = Rect::from_min_size(min.to_pos2(), pixels / ppp);
        }
        let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        painter.image(texture.id(), rect, uv, Color32::WHITE);
    }

    /// Rasterizes diagram with `margin` in diagram units.
    fn rasterize(&self, longest: u32, margin: f32) -> Option<ColorImage> {
        let size = self.natural_size + Vec2::splat(2.0 * margin);
        let scale = longest.clamp(1, MAX_RASTER_DIM) as f32 / size.max_elem();
        let pixels = |length: f32| ((length * scale).round() as u32).max(1);
        let mut pixmap = tiny_skia::Pixmap::new(pixels(size.x), pixels(size.y))?;
        let bg = self.bg;
        pixmap.fill(tiny_skia::Color::from_rgba8(bg.r(), bg.g(), bg.b(), 255));
        let transform = tiny_skia::Transform::from_scale(scale, scale)
            .pre_translate(margin - self.content.x(), margin - self.content.y());
        resvg::render(&self.tree, transform, &mut pixmap.as_mut());
        let resolution = [pixmap.width() as usize, pixmap.height() as usize];
        Some(ColorImage::from_rgba_premultiplied(resolution, pixmap.data()))
    }
}

/// The smallest box around everything that `group` shows on `canvas`, except for a backdrop as
/// large as the canvas.
fn content_bounds(group: &usvg::Group, canvas: usvg::Rect) -> Option<usvg::Rect> {
    let boxes = group.children().iter().filter_map(|node| match node {
        usvg::Node::Group(group) => content_bounds(group, canvas),
        usvg::Node::Path(path) if !path.is_visible() => None,
        node => {
            // A gantt of last year has its mark for today far to the right of the canvas.
            let bounds = node.abs_stroke_bounding_box()?.intersect(&canvas)?;
            let covers = bounds.width() + 1.0 >= canvas.width() && bounds.height() + 1.0 >= canvas.height();
            (!covers).then_some(bounds)
        }
    });
    boxes.reduce(|a, b| {
        let (left, top) = (a.left().min(b.left()), a.top().min(b.top()));
        let (right, bottom) = (a.right().max(b.right()), a.bottom().max(b.bottom()));
        usvg::Rect::from_ltrb(left, top, right, bottom).unwrap_or(a)
    })
}

fn hex_rgb([r, g, b]: [u8; 3]) -> String {
    format!("#{r:02X}{g:02X}{b:02X}")
}

/// What fills the slices, bars and boxes of a chart in a dark theme. The preset has colours for a
/// near-black card, which vanish on a lighter one.
const DARK_FILLS: [&str; 10] = [
    "#2F6CB3", "#1B7871", "#7352B5", "#8C5F1B", "#A5405A", "#5459B5", "#1E7099", "#4F7424", "#92479B",
    "#9A5126",
];

/// The fills of a chart with light labels in a dark theme.
fn dark_fills(high_contrast: bool) -> [String; DARK_FILLS.len()] {
    DARK_FILLS.map(|fill| {
        let Ok(color) = Color32::from_hex(fill) else {
            return fill.to_owned();
        };
        // The labels are a little darker than white.
        if high_contrast { hex_rgb(under_white([color.r(), color.g(), color.b()], 8.0)) } else { fill.to_owned() }
    })
}

/// Darkens `rgb` until a chart labels it in white with at least this contrast. At a contrast of 4.67 and
/// below, black passes too and is tried first.
fn under_white(mut rgb: [u8; 3], least: f32) -> [u8; 3] {
    while contrast(Color32::from_rgb(rgb[0], rgb[1], rgb[2]), Color32::WHITE) < least {
        rgb = rgb.map(|channel| (f32::from(channel) * 0.96) as u8);
    }
    rgb
}

fn compile_theme_selection(key: ThemeKey) -> ThemeSelection {
    let appearance = if key.dark {
        Appearance::Dark
    } else {
        Appearance::Light
    };
    let canvas = key.canvas_color();
    let accent_a = Color32::from_rgb(key.accent[0], key.accent[1], key.accent[2]);
    let accent_b = Color32::from_rgb(
        key.accent_bright[0],
        key.accent_bright[1],
        key.accent_bright[2],
    );
    let accent = if key.dark {
        if contrast(accent_b, canvas) >= contrast(accent_a, canvas) {
            key.accent_bright
        } else {
            key.accent
        }
    } else {
        key.accent
    };
    let surface = if key.dark { key.surface2 } else { key.surface0 };
    let container = if key.dark { key.surface0 } else { key.surface2 };
    let border = if key.high_contrast { key.foreground_muted } else { key.surface4 };
    let info = if key.dark { key.info } else { under_white(key.info, 4.8) };

    let mut doc = serde_json::json!({
        "schema_version": 2,
        "extends": "studio",
        "seed": {
            "canvas": hex_rgb(key.canvas),
            "surface": hex_rgb(surface),
            "ink": hex_rgb(key.foreground),
            "accent": hex_rgb(accent),
            "info": hex_rgb(info),
            "success": hex_rgb(key.success),
            "warn": hex_rgb(key.warn),
            "danger": hex_rgb(key.danger),
        },
        "roles": {
            "surface.container": hex_rgb(container),
            "stroke.border": hex_rgb(border),
            "stroke.connector": hex_rgb(key.foreground_muted),
            "text.muted": hex_rgb(key.foreground_muted),
            "text.title": hex_rgb(key.foreground),
        },
        "form": {
            "radius": 6,
            "container_radius": 10,
            "edge_style": "curved",
            "marker_style": "stealth",
            "edge_label_bg": "auto",
            "elevation": "flat",
        }
    });
    if key.dark {
        doc["appearances"] = serde_json::json!({ "dark": { "data": { "fill": dark_fills(key.high_contrast) } } });
    }
    let bytes = serde_json::to_vec(&doc).unwrap_or_default();
    match ThemeCompiler::new().compile_json(&bytes, Some(appearance)) {
        Ok(resolved) => ThemeSelection::compiled(resolved),
        Err(err) => {
            log::warn!("mermaid theme compile failed, falling back to studio preset: {err}");
            ThemeSelection::preset(merman::theme::BuiltinPreset::Studio, Some(appearance))
        }
    }
}

fn compile_diagram(
    renderer: &Renderer,
    source: &str,
    theme: ThemeSelection,
    bg: Color32,
) -> Result<CompiledDiagram, String> {
    let request = renderer
        .default_svg_request()
        .with_native_theme(theme.clone());
    let mut svg_out = renderer
        .render_svg_with(source, request, OperationControl::new())
        .map_err(|err| format_render_error(&err))?;
    // Parity fallback can emit HTML `<foreignObject>` labels, which `resvg` ignores.
    // Re-run through Merman's `resvg_safe` pipeline to convert them to native SVG `<text>`.
    if svg_out.svg().contains("<foreignObject") {
        let safe_req = renderer
            .default_svg_request()
            .with_native_theme(theme)
            .with_pipeline(SvgPipeline::resvg_safe());
        svg_out = renderer
            .render_svg_with(source, safe_req, OperationControl::new())
            .map_err(|err| format_render_error(&err))?;
    }
    let family = svg_out.evidence().family_id().as_str();
    // The band and the bars of a gantt section are centred 2 units above its label.
    let svg: Arc<str> = if family == "gantt" {
        let raised = r#"-section-titles" transform="translate(0 -2)">"#;
        Arc::from(svg_out.svg().replace(r#"-section-titles">"#, raised))
    } else {
        Arc::from(svg_out.svg())
    };
    let tree = usvg::Tree::from_str(&svg, svg_options())
        .map_err(|err| format!("SVG parse failed: {err}"))?;
    let canvas = tree.size();
    let canvas = usvg::Rect::from_xywh(0.0, 0.0, canvas.width(), canvas.height())
        .ok_or("The diagram is empty")?;
    let content = content_bounds(tree.root(), canvas).unwrap_or(canvas);
    Ok(CompiledDiagram {
        svg,
        family,
        content,
        natural_size: vec2(content.width().max(1.0), content.height().max(1.0)),
        tree,
        bg,
        rasters: Mutex::default(),
    })
}

fn format_render_error(err: &merman::RenderError) -> String {
    let raw = err.to_string();
    let first = raw.lines().find(|l| !l.trim().is_empty()).unwrap_or(&raw);
    let first = first.trim();
    // Internal kind name (e.g. "flowchart-v2").
    let reason = first
        .strip_prefix("Diagram parse error (")
        .and_then(|rest| rest.split_once("): "));
    // The banner shows plain text, so code marks turn into quotes.
    reason.map_or(first, |(_, reason)| reason).replace('`', "\"")
}

fn quantize_raster_dim(desired: u32) -> u32 {
    for &tier in &RASTER_TIERS {
        if desired <= tier {
            return tier;
        }
    }
    MAX_RASTER_DIM
}

fn hash_source(source: &str) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    source.hash(&mut h);
    h.finish()
}

enum Lookup {
    Pending,
    Ready(Arc<CompiledDiagram>),
    Failed(String),
}

fn lookup_or_queue(
    ctx: &egui::Context,
    source: &str,
    p: &Palette,
    fit: Fit,
) -> (DiagramKey, Lookup) {
    let key = DiagramKey {
        source_hash: hash_source(source),
        theme: ThemeKey::from_palette(p),
    };
    let eng = engine();
    let now_tick = eng.tick.fetch_add(1, Ordering::Relaxed);
    let mut cache = eng.cache.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(entry) = cache.get_mut(&key) {
        entry.last_used = now_tick;
        let result = match &entry.state {
            CacheState::Pending => Lookup::Pending,
            CacheState::Ready(d) => Lookup::Ready(Arc::clone(d)),
            CacheState::Failed(err) => Lookup::Failed(err.clone()),
        };
        return (key, result);
    }

    if cache.len() >= MAX_CACHE_ENTRIES {
        // Evict the oldest quarter of cached entries to keep memory bounded.
        let mut ages: Vec<(DiagramKey, u64)> =
            cache.iter().map(|(&k, e)| (k, e.last_used)).collect();
        ages.sort_by_key(|&(_, tick)| tick);
        for (old_key, _) in ages.into_iter().take(MAX_CACHE_ENTRIES / 4) {
            cache.remove(&old_key);
        }
    }

    cache.insert(
        key,
        CacheEntry {
            state: CacheState::Pending,
            last_used: now_tick,
        },
    );
    drop(cache);

    let _ = eng.tx.send(WorkItem::Compile {
        key,
        source: Arc::from(source),
        fit,
        ctx: ctx.clone(),
    });
    (key, Lookup::Pending)
}

fn lookup_cached(key: DiagramKey) -> Option<Arc<CompiledDiagram>> {
    let eng = engine();
    let cache = eng.cache.lock().unwrap_or_else(|e| e.into_inner());
    match cache.get(&key).map(|e| &e.state) {
        Some(CacheState::Ready(d)) => Some(Arc::clone(d)),
        _ => None,
    }
}

fn copy_diagram_png(diagram: &CompiledDiagram) -> bool {
    let Some(img) = diagram.rasterize(CLIPBOARD_RASTER_DIM, CANVAS_PADDING) else {
        return false;
    };
    let pixels = img.pixels();
    let [w, h] = img.resolution();
    let mut rgba = Vec::with_capacity(pixels.len() * 4);
    for px in pixels {
        rgba.extend_from_slice(&px.to_srgba_unmultiplied());
    }
    crate::clipboard::write_clipboard_rgba(w, h, rgba)
}

// ---------------------------------------------------------------------------
// Interactive zoom / pan viewport state
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
struct ViewportState {
    zoom: f32,
    pan: Vec2,
    /// Last wheel/pinch zoom timestamp (input time).
    zoomed_at: f64,
}

impl Default for ViewportState {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            pan: Vec2::ZERO,
            zoomed_at: f64::NEG_INFINITY,
        }
    }
}

#[derive(Clone)]
struct LastGoodRender {
    source_prefix: String,
    key: DiagramKey,
    updated_at: f64,
}

#[derive(Clone, Default)]
struct FullscreenState {
    source: String,
    title: Option<String>,
    view: ViewportState,
}

fn fullscreen_id() -> Id {
    Id::unique("paseo_mermaid_fullscreen")
}

/// Whether the fullscreen Mermaid viewer covers the window.
pub fn is_fullscreen_open(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp::<FullscreenState>(fullscreen_id()).is_some())
}

fn open_fullscreen(ctx: &egui::Context, source: &str, title: Option<&str>) {
    ctx.data_mut(|d| {
        d.insert_temp(
            fullscreen_id(),
            FullscreenState {
                source: source.to_owned(),
                title: title.map(str::to_owned),
                view: ViewportState::default(),
            },
        );
    });
}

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
    format!("mermaid_source/{:016x}", mode_id.value())
}

/// Renders a Mermaid diagram block with live Preview/Source toggle, inline zoom/pan,
/// fullscreen lightbox, and one-click source/image copy.
pub fn show_mermaid_viewer(
    ui: &mut Ui,
    id_salt: impl Hash + std::fmt::Debug,
    source: &str,
    title_hint: Option<&str>,
    p: &Palette,
    code_font_size: f32,
) {
    let trimmed = source.trim();
    let mode_id = ui.make_persistent_id(("paseo_mermaid_mode", &id_salt));
    let view_id = ui.make_persistent_id(("paseo_mermaid_view", &id_salt));
    let last_good_id = ui.make_persistent_id(("paseo_mermaid_last_good", &id_salt));

    let preview_active = shows_preview(mode_id);
    let fit = Fit::inline(ui.available_width());

    let (key, lookup) = if !trimmed.is_empty() {
        lookup_or_queue(ui.ctx(), trimmed, p, fit)
    } else {
        (
            DiagramKey {
                source_hash: hash_source(trimmed),
                theme: ThemeKey::from_palette(p),
            },
            Lookup::Pending,
        )
    };

    let now = ui.input(|i| i.time);
    let mut streaming_fallback: Option<(DiagramKey, Arc<CompiledDiagram>)> = None;
    let mut is_updating = false;

    let ready_diagram: Option<(DiagramKey, Arc<CompiledDiagram>)> = match &lookup {
        Lookup::Ready(diagram) => {
            ui.data_mut(|d| {
                d.insert_temp(
                    last_good_id,
                    LastGoodRender {
                        source_prefix: trimmed.to_owned(),
                        key,
                        updated_at: now,
                    },
                );
            });
            Some((key, Arc::clone(diagram)))
        }
        Lookup::Pending => {
            if let Some(prev) = ui.data(|d| d.get_temp::<LastGoodRender>(last_good_id))
                && let Some(prev_diag) = lookup_cached(prev.key)
            {
                streaming_fallback = Some((prev.key, prev_diag));
                is_updating = true;
            }
            None
        }
        Lookup::Failed(_) => {
            if let Some(prev) = ui.data(|d| d.get_temp::<LastGoodRender>(last_good_id))
                && trimmed.starts_with(&prev.source_prefix)
                && now - prev.updated_at < STREAMING_GRACE_SECS
                && let Some(prev_diag) = lookup_cached(prev.key)
            {
                streaming_fallback = Some((prev.key, prev_diag));
                is_updating = true;
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(250));
            }
            None
        }
    };

    let active_diagram = ready_diagram.or(streaming_fallback);
    let title = match &active_diagram {
        // A narrow explorer has room for one word beside the buttons.
        Some((_, d)) if ui.available_width() < 400.0 => d.family.to_owned(),
        Some((_, d)) => format!("mermaid · {}", d.family),
        None => "mermaid".to_owned(),
    };

    titled_block(
        ui,
        p,
        &title,
        |ui| {
            copy_button(ui, p, "Copy source", source);
            if let Some((_, ref diagram)) = active_diagram {
                if IconButton::new(Icon::Maximize2, "Open fullscreen")
                    .small()
                    .show(ui, p)
                    .clicked()
                {
                    open_fullscreen(ui.ctx(), trimmed, title_hint);
                }
                let copy_img_id = mode_id.with("copy_png");
                let copied_at = ui.data(|d| d.get_temp::<f64>(copy_img_id.with("copied_at")));
                let recently_copied = copied_at.is_some_and(|at| now - at < 1.5);
                if recently_copied {
                    ui.ctx()
                        .request_repaint_after(std::time::Duration::from_millis(250));
                }
                let img_btn = if recently_copied {
                    IconButton::new(Icon::Check, "Copied image").small()
                } else {
                    IconButton::new(Icon::Image, "Copy image").small()
                };
                if img_btn.show(ui, p).clicked() && copy_diagram_png(diagram) {
                    mark_copied(ui, copy_img_id);
                }
            }
            preview_toggle(ui, p, mode_id);
        },
        |ui| {
            if !preview_active {
                let job = highlighted_source(ui, p, source, "mermaid", code_font_size);
                code_area(ui, ("mermaid_source", &id_salt), job);
                return;
            }

            if let Some((drawn, ref diagram)) = active_diagram {
                // Zen Mode has no curtain over a switch of themes, so the old picture must not show.
                let outdated = crate::motion::is_calm() && drawn.theme != key.theme;
                render_inline_canvas(
                    ui,
                    view_id,
                    diagram,
                    trimmed,
                    title_hint,
                    p,
                    is_updating,
                    outdated,
                );
                return;
            }

            if trimmed.is_empty() {
                let (rect, _) = ui.allocate_exact_size(
                    vec2(ui.available_width(), MIN_INLINE_HEIGHT),
                    Sense::hover(),
                );
                if ui.is_rect_visible(rect) {
                    ui.painter().text(
                        rect.center(),
                        Align2::CENTER_CENTER,
                        "Empty diagram",
                        ui_font(Weight::Regular, 12.5),
                        p.foreground_muted,
                    );
                }
                return;
            }

            match lookup {
                Lookup::Pending => {
                    let (rect, _) = ui.allocate_exact_size(
                        vec2(ui.available_width(), MIN_INLINE_HEIGHT),
                        Sense::hover(),
                    );
                    if ui.is_rect_visible(rect) {
                        paint_spinner(ui.painter(), rect.center(), 8.0, p.foreground_muted, now);
                        ui.ctx().request_repaint();
                    }
                }
                Lookup::Failed(err) => {
                    render_error_banner(ui, p, &err);
                    let job = highlighted_source(ui, p, source, "mermaid", code_font_size);
                    code_area(ui, ("mermaid_error_source", &id_salt), job);
                }
                Lookup::Ready(_) => {}
            }
        },
    );
}

#[allow(clippy::too_many_arguments)]
fn render_inline_canvas(
    ui: &mut Ui,
    view_id: Id,
    diagram: &Arc<CompiledDiagram>,
    source: &str,
    title_hint: Option<&str>,
    p: &Palette,
    is_updating: bool,
    outdated: bool,
) {
    let avail_w = ui.available_width().max(120.0);
    let size = Fit::inline(avail_w).size(diagram.natural_size);
    let box_h = (size.y + 2.0 * CANVAS_PADDING).max(MIN_INLINE_HEIGHT).round();

    let (rect, resp) = ui.allocate_exact_size(vec2(avail_w, box_h), Sense::click_and_drag());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let mut view = ui.data(|d| d.get_temp::<ViewportState>(view_id).unwrap_or_default());

    let inner_rect = rect.shrink(CANVAS_PADDING);

    crate::pane::wheel(rect, true);
    // Inline zoom activates on Ctrl+scroll or trackpad pinch so normal timeline scrolling works.
    if resp.hovered() {
        let zoom_factor = ui.input(|i| {
            let pinch = i.zoom_delta();
            if (pinch - 1.0).abs() > 0.001 {
                pinch
            } else if i.modifiers.ctrl || i.modifiers.command {
                let dy = i.smooth_scroll_delta.y;
                if dy.abs() > 0.1 {
                    (dy * 0.004).exp()
                } else {
                    1.0
                }
            } else {
                1.0
            }
        });
        if (zoom_factor - 1.0).abs() > 0.001 {
            let anchor = resp.hover_pos().unwrap_or(rect.center());
            view.zoomed_at = ui.input(|i| i.time);
            apply_zoom_at(
                &mut view,
                zoom_factor,
                anchor,
                rect.center(),
                INLINE_MIN_ZOOM,
                INLINE_MAX_ZOOM,
            );
        }
    }

    if resp.dragged() && view.zoom > 1.01 {
        view.pan += resp.drag_delta();
    }
    clamp_pan(&mut view, size, inner_rect.size());

    let painter = ui.painter_at(rect);
    if !outdated {
        diagram.paint(&painter, p, rect.center() + view.pan, size, &view);
    }

    if is_updating {
        let now = ui.input(|i| i.time);
        paint_spinner(
            &painter,
            pos2(rect.left() + 18.0, rect.top() + 18.0),
            6.0,
            p.foreground_muted,
            now,
        );
        ui.ctx().request_repaint();
    }

    // Floating zoom pill in bottom-right corner on hover or when zoomed.
    let zoomed = (view.zoom - 1.0).abs() > 0.02 || view.pan.length_sq() > 1.0;
    crate::pane::zone(rect);
    let pointer_in_box = ui
        .input(|i| i.pointer.hover_pos())
        .is_some_and(|pos| rect.contains(pos));
    let mut pill_clicked = false;
    if pointer_in_box || zoomed {
        pill_clicked = paint_zoom_pill(
            ui,
            p,
            view_id.with("pill"),
            pos2(rect.right() - 10.0, rect.bottom() - 10.0),
            &mut view,
            INLINE_MIN_ZOOM,
            INLINE_MAX_ZOOM,
        );
        clamp_pan(&mut view, size, inner_rect.size());
    }

    crate::media::image_menu(&resp, p, || copy_diagram_png(diagram));

    if !pill_clicked {
        if resp.double_clicked() {
            if zoomed {
                view = ViewportState::default();
            } else {
                open_fullscreen(ui.ctx(), source, title_hint);
            }
        } else if resp.clicked() && !zoomed {
            open_fullscreen(ui.ctx(), source, title_hint);
        }
    }

    if resp.hovered() && !pill_clicked {
        let cursor = if resp.dragged() && view.zoom > 1.01 {
            CursorIcon::Grabbing
        } else if view.zoom > 1.01 {
            CursorIcon::Grab
        } else if !zoomed {
            CursorIcon::ZoomIn
        } else {
            CursorIcon::Default
        };
        ui.ctx().set_cursor_icon(cursor);
    }

    if !zoomed && !pill_clicked && resp.contains_pointer() {
        let hint = if cfg!(target_os = "macos") {
            "Click to open fullscreen · ⌘+scroll to zoom"
        } else {
            "Click to open fullscreen · Ctrl+scroll to zoom"
        };
        resp.on_hover_ui_at_pointer(|ui| {
            tooltip_text(ui, p, hint, None);
        });
    }

    ui.data_mut(|d| d.insert_temp(view_id, view));
}

/// Draws the fullscreen Mermaid viewer overlay when open.
pub fn show_fullscreen_if_open(ctx: &egui::Context, p: &Palette) {
    let bar_height = ui_row(48.0);
    let id = fullscreen_id();
    let Some(mut state) = ctx.data(|d| d.get_temp::<FullscreenState>(id)) else {
        return;
    };

    // An open menu closes first.
    let mut close = !egui::Popup::is_any_open(ctx)
        && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
    let mut key_zoom: Option<f32> = None;
    let mut key_reset = false;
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
    });

    let screen = ctx.viewport_rect();
    let canvas_area = Rect::from_min_max(
        pos2(screen.left(), screen.top() + bar_height),
        screen.max,
    );
    let fit = Fit::fullscreen(canvas_area);
    let (_, lookup) = lookup_or_queue(ctx, &state.source, p, fit);
    let (diagram, render_error) = match lookup {
        Lookup::Ready(d) => (Some(d), None),
        Lookup::Failed(err) => (None, Some(err)),
        Lookup::Pending => (None, None),
    };

    if key_reset {
        state.view = ViewportState::default();
    } else if let Some(factor) = key_zoom {
        apply_zoom_at(
            &mut state.view,
            factor,
            canvas_area.center(),
            canvas_area.center(),
            FULLSCREEN_MIN_ZOOM,
            FULLSCREEN_MAX_ZOOM,
        );
    }

    egui::Area::new(id)
        .order(egui::Order::Foreground)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            // Keep pointer hit-tests, wheel scrolling, and focus off background panels.
            ctx.memory_mut(|m| m.set_modal_layer(ui.layer_id()));
            ui.set_min_size(screen.size());
            // Solid themed backdrop, so that the diagram blends in without flicker.
            ui.painter().rect_filled(screen, 0.0, p.block_fill());

            // Top bar
            let bar = Rect::from_min_size(screen.min, vec2(screen.width(), bar_height));
            ui.painter().rect_filled(bar, 0.0, p.surface0);
            ui.painter().hline(
                bar.x_range(),
                bar.bottom(),
                Stroke::new(1.0, p.border),
            );

            let cy = bar.center().y;
            // Right-aligned buttons with wider inter-group gaps.
            const PITCH: f32 = 34.0;
            const GROUP_GAP: f32 = 8.0;
            let mut x = bar.right() - 26.0;
            close |= IconButton::new(Icon::X, "Close")
                .shortcut("Esc")
                .show_at(ui, p, pos2(x, cy), id.with("close"))
                .clicked();
            x -= PITCH + GROUP_GAP;

            let copied = |ui: &Ui, id: Id| {
                let at = ui.data(|d| d.get_temp::<f64>(id.with("copied_at")));
                let recently = at.is_some_and(|at| ui.input(|i| i.time) - at < 1.5);
                if recently {
                    ctx.request_repaint_after(std::time::Duration::from_millis(250));
                }
                recently
            };
            let copy_src_id = id.with("copy_src");
            if copy_icon(ui, copy_src_id, "Copy source")
                .show_at(ui, p, pos2(x, cy), copy_src_id)
                .clicked()
            {
                crate::clipboard::write_clipboard_text(ctx, &state.source);
                mark_copied(ui, copy_src_id);
            }
            x -= PITCH;

            if let Some(diagram) = &diagram {
                let copy_img_id = id.with("copy_png");
                let button = if copied(ui, copy_img_id) {
                    IconButton::new(Icon::Check, "Copied image")
                } else {
                    IconButton::new(Icon::Image, "Copy image")
                };
                let clicked = button.show_at(ui, p, pos2(x, cy), copy_img_id).clicked();
                if clicked && copy_diagram_png(diagram) {
                    mark_copied(ui, copy_img_id);
                }
                x -= PITCH;

                let copy_svg_id = id.with("copy_svg");
                let button = if copied(ui, copy_svg_id) {
                    IconButton::new(Icon::Check, "Copied SVG")
                } else {
                    IconButton::new(Icon::File, "Copy SVG")
                };
                if button.show_at(ui, p, pos2(x, cy), copy_svg_id).clicked() {
                    crate::clipboard::write_clipboard_text(ctx, &diagram.svg);
                    mark_copied(ui, copy_svg_id);
                }
                x -= PITCH + GROUP_GAP;

                let mut zoom_by = None;
                if IconButton::new(Icon::Plus, "Zoom in")
                    .shortcut("+")
                    .show_at(ui, p, pos2(x, cy), id.with("zoom_in"))
                    .clicked()
                {
                    zoom_by = Some(1.25);
                }
                x -= 40.0;
                let pct_rect = Rect::from_center_size(pos2(x, cy), vec2(48.0, 28.0));
                let pct_resp = ui
                    .interact(pct_rect, id.with("zoom_pct"), Sense::click())
                    .on_hover_cursor(CursorIcon::PointingHand);
                if pct_resp.hovered() {
                    let radius = if p.win2k || p.nextstep { 0 } else { 6 };
                    ui.painter()
                        .rect_filled(pct_rect, CornerRadius::same(radius), hover_fill(p));
                }
                ui.painter().text(
                    pct_rect.center(),
                    Align2::CENTER_CENTER,
                    format!("{:.0}%", state.view.zoom * 100.0),
                    ui_font(Weight::Medium, 12.0),
                    p.foreground_muted,
                );
                if tooltip(pct_resp, p, "Reset zoom", Some("0")).clicked() {
                    state.view = ViewportState::default();
                }
                x -= 40.0;
                if IconButton::new(Icon::Minus, "Zoom out")
                    .shortcut("-")
                    .show_at(ui, p, pos2(x, cy), id.with("zoom_out"))
                    .clicked()
                {
                    zoom_by = Some(0.8);
                }
                if let Some(factor) = zoom_by {
                    let center = canvas_area.center();
                    let (min, max) = (FULLSCREEN_MIN_ZOOM, FULLSCREEN_MAX_ZOOM);
                    apply_zoom_at(&mut state.view, factor, center, center, min, max);
                }
            }

            let name = state.title.as_deref().unwrap_or("mermaid");
            let title = match &diagram {
                Some(diagram) => format!("{name} · {}", diagram.family),
                None => name.to_owned(),
            };
            let left = bar.left() + 20.0;
            let font = ui_font(Weight::Medium, 13.0);
            paint_truncated_text(
                ui.painter(),
                left,
                cy,
                (x - 34.0 - left).max(0.0),
                &title,
                font,
                p.foreground,
            );

            // Interactive fullscreen canvas
            let resp = ui.interact(canvas_area, id.with("canvas"), Sense::click_and_drag());
            if let Some(ref diagram) = diagram {
                crate::media::image_menu(&resp, p, || copy_diagram_png(diagram));
                let size = fit.size(diagram.natural_size);

                // Always zoom on wheel or pinch in fullscreen.
                let pointer_pos = ui.input(|i| i.pointer.hover_pos());
                let menu_open = egui::Popup::is_any_open(ctx);
                let can_wheel_zoom = !menu_open
                    && (resp.hovered()
                        || pointer_pos.is_none_or(|pos| canvas_area.contains(pos)));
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
                        let anchor = resp
                            .hover_pos()
                            .or(pointer_pos)
                            .unwrap_or(canvas_area.center());
                        state.view.zoomed_at = ui.input(|i| i.time);
                        apply_zoom_at(
                            &mut state.view,
                            zoom_factor,
                            anchor,
                            canvas_area.center(),
                            FULLSCREEN_MIN_ZOOM,
                            FULLSCREEN_MAX_ZOOM,
                        );
                    }
                }

                if resp.dragged() {
                    state.view.pan += resp.drag_delta();
                }
                if resp.double_clicked() {
                    state.view = ViewportState::default();
                }
                clamp_pan(&mut state.view, size, fit.bounds);

                let painter = ui.painter_at(canvas_area);
                let center = canvas_area.center() + state.view.pan;
                diagram.paint(&painter, p, center, size, &state.view);

                if resp.hovered() && state.view.zoom > 1.01 {
                    ctx.set_cursor_icon(if resp.dragged() {
                        CursorIcon::Grabbing
                    } else {
                        CursorIcon::Grab
                    });
                }
            } else if let Some(ref err) = render_error {
                let center = canvas_area.center();
                paint_icon(ui, Icon::CircleAlert, pos2(center.x, center.y - 16.0), 18.0, p.status_danger);
                let max_w = (canvas_area.width() - 64.0).max(120.0);
                let galley = ui.painter().layout(
                    err.clone(),
                    ui_font(Weight::Regular, 13.0),
                    p.foreground_muted,
                    max_w,
                );
                ui.painter().galley(
                    pos2(center.x - galley.size().x * 0.5, center.y + 4.0),
                    galley,
                    p.foreground_muted,
                );
            } else {
                let now = ui.input(|i| i.time);
                paint_spinner(ui.painter(), canvas_area.center(), 10.0, p.foreground_muted, now);
                ctx.request_repaint();
            }

            // Always consume wheel input while the fullscreen viewer is open.
            ui.input_mut(|i| {
                i.smooth_scroll_delta = Vec2::ZERO;
                i.events
                    .retain(|ev| !matches!(ev, egui::Event::MouseWheel { .. }));
            });
        });

    if close {
        ctx.data_mut(|d| d.remove_temp::<FullscreenState>(id));
    } else {
        ctx.data_mut(|d| d.insert_temp(id, state));
    }
}

fn apply_zoom_at(
    view: &mut ViewportState,
    factor: f32,
    anchor: Pos2,
    center: Pos2,
    min_zoom: f32,
    max_zoom: f32,
) {
    let old = view.zoom;
    let next = (old * factor).clamp(min_zoom, max_zoom);
    if (next - old).abs() <= f32::EPSILON {
        return;
    }
    let rel = anchor - center - view.pan;
    view.pan += rel * (1.0 - next / old);
    view.zoom = next;
}

fn clamp_pan(view: &mut ViewportState, base_size: Vec2, viewport_size: Vec2) {
    if view.zoom <= 1.0 {
        view.pan = Vec2::ZERO;
        return;
    }
    let scaled = base_size * view.zoom;
    let max_x = ((scaled.x - viewport_size.x * 0.35) * 0.5).max(0.0);
    let max_y = ((scaled.y - viewport_size.y * 0.35) * 0.5).max(0.0);
    view.pan.x = view.pan.x.clamp(-max_x, max_x);
    view.pan.y = view.pan.y.clamp(-max_y, max_y);
}

/// Paints a compact floating `- 100% +` zoom pill anchored at `bottom_right`.
/// Returns `true` if the pointer interacted with any pill control.
fn paint_zoom_pill(
    ui: &Ui,
    p: &Palette,
    id: Id,
    bottom_right: Pos2,
    view: &mut ViewportState,
    min_zoom: f32,
    max_zoom: f32,
) -> bool {
    const PILL_W: f32 = 96.0;
    const PILL_H: f32 = 24.0;
    let rect = Rect::from_min_size(
        pos2(bottom_right.x - PILL_W, bottom_right.y - PILL_H).round(),
        vec2(PILL_W, PILL_H),
    );
    let bg = if p.dark {
        Color32::from_rgba_unmultiplied(p.surface0.r(), p.surface0.g(), p.surface0.b(), 230)
    } else {
        Color32::from_rgba_unmultiplied(p.surface0.r(), p.surface0.g(), p.surface0.b(), 240)
    };
    let pill_radius = if p.win2k || p.nextstep { 0 } else { 6 };
    let pct_radius = if p.win2k || p.nextstep { 0 } else { 4 };
    ui.painter().rect(
        rect,
        CornerRadius::same(pill_radius),
        bg,
        Stroke::new(1.0, p.border_accent),
        StrokeKind::Inside,
    );

    let cy = rect.center().y;
    let minus_at = pos2(rect.left() + 13.0, cy);
    let plus_at = pos2(rect.right() - 13.0, cy);
    let pct_rect = Rect::from_min_max(
        pos2(rect.left() + 26.0, rect.top() + 2.0),
        pos2(rect.right() - 26.0, rect.bottom() - 2.0),
    );

    let minus = IconButton::new(Icon::Minus, "Zoom out")
        .tiny()
        .show_at(ui, p, minus_at, id.with("minus"));
    let plus = IconButton::new(Icon::Plus, "Zoom in")
        .tiny()
        .show_at(ui, p, plus_at, id.with("plus"));
    let pct = ui
        .interact(pct_rect, id.with("pct"), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    if pct.hovered() {
        ui.painter()
            .rect_filled(pct_rect, CornerRadius::same(pct_radius), hover_fill(p));
    }
    ui.painter().text(
        pct_rect.center(),
        Align2::CENTER_CENTER,
        format!("{:.0}%", view.zoom * 100.0),
        ui_font(Weight::Medium, 11.0),
        p.foreground_muted,
    );
    let pct = tooltip(pct, p, "Reset zoom", None);

    if minus.clicked() {
        apply_zoom_at(view, 0.8, Pos2::ZERO, Pos2::ZERO, min_zoom, max_zoom);
        return true;
    }
    if plus.clicked() {
        apply_zoom_at(view, 1.25, Pos2::ZERO, Pos2::ZERO, min_zoom, max_zoom);
        return true;
    }
    if pct.clicked() {
        *view = ViewportState::default();
        return true;
    }
    let pointer_in_pill = ui
        .input(|i| i.pointer.hover_pos())
        .is_some_and(|pos| rect.contains(pos));
    pointer_in_pill || minus.hovered() || plus.hovered() || pct.hovered()
}

fn render_error_banner(ui: &mut Ui, p: &Palette, error: &str) {
    let bg = Color32::from_rgba_unmultiplied(
        p.status_danger.r(),
        p.status_danger.g(),
        p.status_danger.b(),
        if p.dark { 24 } else { 18 },
    );
    let frame = egui::Frame::new()
        .fill(bg)
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let (rect, resp) =
                ui.allocate_exact_size(vec2(ui.available_width(), ui_row(18.0)), Sense::hover());
            let cy = rect.center().y;
            paint_icon(ui, Icon::CircleAlert, pos2(rect.left() + 8.0, cy), 14.0, p.status_danger);
            paint_truncated_text(
                ui.painter(),
                rect.left() + 24.0,
                cy,
                (rect.width() - 28.0).max(40.0),
                error,
                ui_font(Weight::Regular, 12.0),
                p.foreground,
            );
            tooltip(resp, p, error, None);
        });
    ui.painter().hline(
        frame.response.rect.x_range(),
        frame.response.rect.bottom(),
        Stroke::new(1.0, p.border),
    );
}

#[cfg(test)]
pub(crate) fn render_sync_for_test(source: &str, p: &Palette) -> Result<(String, &'static str, ColorImage), String> {
    let key = ThemeKey::from_palette(p);
    let theme = compile_theme_selection(key);
    let compiled = compile_diagram(&Renderer::new(), source, theme, key.canvas_color())?;
    let image = compiled
        .rasterize(1024, 0.0)
        .ok_or_else(|| "rasterization returned None".to_owned())?;
    Ok((compiled.svg.to_string(), compiled.family, image))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::ThemeKind;
    use crate::time::Instant;

    #[test]
    fn renders_all_paseo_themes_with_crisp_pixels() {
        let source = "flowchart LR\n  A[Prompt] --> B{Mermaid}\n  B -->|Fast| C[Native GPU]";
        for kind in ThemeKind::ALL {
            let p = Palette::for_theme(kind);
            let (svg, family, img) = render_sync_for_test(source, &p)
                .unwrap_or_else(|e| panic!("{kind:?} failed: {e}"));
            assert!(svg.contains("<svg"), "{kind:?} missing <svg");
            assert_eq!(family, "flowchart");
            assert!(img.resolution()[0] >= 64 && img.resolution()[1] >= 32);
            let bg = p.block_fill();
            assert_eq!(img.pixels()[0], bg, "{kind:?} shows an edge around the diagram");
            let non_bg = img.pixels().iter().filter(|&&px| px != bg).count();
            assert!(non_bg > 500, "{kind:?} rendered mostly blank ({non_bg} non-bg px)");
        }
    }

    #[test]
    fn a_diagram_of_another_theme_is_not_shown_in_zen_mode() {
        let (ctx, _state) = crate::ui::tests::test_ctx_and_state();
        let frame = |p: &Palette| {
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                show_mermaid_viewer(ui, "zen", "flowchart LR\n  Zen[Zen] --> Ink[Ink]", None, p, 13.0);
            });
            out.textures_delta.clear();
            let mut large = out.shapes.iter().filter(|s| s.shape.visual_bounding_rect().area() > 5000.0);
            large.find_map(|s| Some(s.shape.texture_id()).filter(|&id| id != egui::TextureId::default()))
        };
        let shown = |p: &Palette| {
            let start = Instant::now();
            loop {
                if let Some(id) = frame(p) {
                    return id;
                }
                assert!(start.elapsed().as_secs() < 60, "the diagram never came");
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };
        let old = shown(&Palette::for_theme(ThemeKind::Midnight));
        crate::motion::set_calm(true);
        let new = shown(&Palette::for_theme(ThemeKind::EInk));
        crate::motion::set_calm(false);
        assert_ne!(new, old, "the first picture on paper is the one drawn for it");
    }

    #[test]
    fn renders_major_diagram_families_fast() {
        let p = Palette::for_theme(ThemeKind::PaseoDark);
        let cases = [
            (
                "flowchart",
                "flowchart TD\n  Start([Start]) --> Check{Valid?}\n  Check -->|Yes| Run[Execute]\n  Check -->|No| Err[Report]",
            ),
            (
                "sequence",
                "sequenceDiagram\n  participant UI\n  participant Worker\n  UI->>Worker: Compile Mermaid\n  Worker-->>UI: Crisp Texture",
            ),
            (
                "class",
                "classDiagram\n  class Renderer {\n    +render_svg()\n  }\n  class Cache\n  Renderer --> Cache",
            ),
            (
                "state",
                "stateDiagram-v2\n  [*] --> Pending\n  Pending --> Ready\n  Pending --> Failed",
            ),
            (
                "er",
                "erDiagram\n  AGENT ||--o{ MESSAGE : sends\n  MESSAGE ||--o{ BLOCK : contains",
            ),
            (
                "pie",
                "pie title Frame Budget\n  \"Idle\" : 85\n  \"Layout\" : 10\n  \"Paint\" : 5",
            ),
            (
                "gantt",
                "gantt\n  title Release\n  dateFormat YYYY-MM-DD\n  section Build\n  Parse :a1, 2026-01-01, 2d\n  Ship :after a1, 3d",
            ),
            (
                "mindmap",
                "mindmap\n  root((Paseo))\n    Native\n      Fast\n      Crisp\n    Mermaid",
            ),
            (
                "gitGraph",
                "gitGraph\n  commit\n  branch feat\n  commit\n  checkout main\n  merge feat",
            ),
            (
                "xychart",
                "xychart-beta\n  title \"Render Latency (ms)\"\n  x-axis [Flow, Seq, ER, Pie]\n  y-axis \"ms\" 0 --> 10\n  bar [2, 3, 2, 1]",
            ),
        ];

        // Warm font database once.
        let _ = svg_options();

        let renderer = Renderer::new();
        let key = ThemeKey::from_palette(&p);
        let theme = compile_theme_selection(key);
        let start = Instant::now();
        for (expected_family, src) in cases {
            let compiled = compile_diagram(&renderer, src, theme.clone(), key.canvas_color())
                .unwrap_or_else(|e| panic!("{expected_family} failed: {e}"));
            assert_eq!(compiled.family, expected_family);
            let image = compiled.rasterize(1024, 0.0).expect("rasterized");
            assert_eq!(image.resolution().into_iter().max(), Some(1024));
        }
        let elapsed_ms = start.elapsed().as_secs_f64() * 1e3;
        eprintln!("Rendered + rasterized {} diagram families in {:.1} ms", cases.len(), elapsed_ms);
    }

    #[test]
    fn invalid_mermaid_returns_clean_diagnostic() {
        let p = Palette::for_theme(ThemeKind::PaseoDark);
        let err = render_sync_for_test("not a valid diagram at all @@@", &p).unwrap_err();
        assert!(!err.is_empty());
        assert!(!err.contains('\n'));
        let err = render_sync_for_test("flowchart TD\n  A[Start --> B{", &p).unwrap_err();
        assert!(err.starts_with("Unterminated node label") && !err.contains('`'), "{err}");
    }

    #[test]
    fn renders_real_world_llm_diagrams_with_subgraphs_and_br() {
        let p = Palette::for_theme(ThemeKind::PaseoDark);
        let samples = [
            (
                "subgraph_br",
                "flowchart TB\n  subgraph Client\n    A[User Input<br/>Markdown] --> B[Parser]\n  end\n  subgraph Worker\n    B --> C{Mermaid?}\n    C -->|Yes| D[Merman Layout]\n    D --> E[GPU Texture]\n  end",
            ),
            (
                "html_bold",
                "flowchart LR\n  A[\"<b>Fast</b><br/>Renderer\"] --> B[\"<i>Crisp</i> Output\"]",
            ),
            (
                "styled_nodes",
                "flowchart LR\n  A[Start] --> B[Process] --> C[Done]\n  classDef ok fill:#20744A,color:#fff,stroke:#7CCBA0\n  class C ok",
            ),
            (
                "sequence_rich",
                "sequenceDiagram\n  autonumber\n  actor User\n  participant UI as Paseo UI\n  participant Worker as Mermaid Thread\n  User->>UI: Open chat\n  activate UI\n  UI->>Worker: Compile diagram\n  alt Cache hit\n    Worker-->>UI: Instant Texture\n  else Cache miss\n    Worker->>Worker: Layout + Rasterize\n    Worker-->>UI: Crisp HiDPI Texture\n  end\n  Note over UI,Worker: Zero main-thread stalls\n  deactivate UI",
            ),
        ];
        for (name, src) in samples {
            let (svg, _, img) =
                render_sync_for_test(src, &p).unwrap_or_else(|e| panic!("{name} failed: {e}"));
            assert!(
                !svg.contains("<foreignObject"),
                "{name} still contains <foreignObject>"
            );
            assert!(img.resolution()[0] > 64 && img.resolution()[1] > 32);
        }
    }

    #[test]
    fn text_uses_the_interface_font() {
        let db = &svg_options().fontdb;
        let families = [usvg::fontdb::Family::Name("Inter")];
        let query = usvg::fontdb::Query { families: &families, ..Default::default() };
        let face = db.query(&query).and_then(|id| db.face(id)).expect("Inter");
        assert_eq!(face.families[0].0, "Inter");
    }

    #[test]
    fn a_diagram_is_cropped_to_what_it_draws() {
        let p = Palette::for_theme(ThemeKind::Light);
        let bg = ThemeKey::from_palette(&p).canvas_color();
        for source in [
            "pie title Time\n  \"Layout\" : 42\n  \"Text\" : 58",
            "gantt\n  title Old\n  dateFormat YYYY-MM-DD\n  section A\n  Work :a, 2020-01-01, 3d",
        ] {
            let (_, _, image) = render_sync_for_test(source, &p).unwrap();
            let [width, height] = image.resolution();
            let drawn = |x: usize, y: usize| image.pixels()[y * width + x] != bg;
            let row = |y: usize| (0..width).any(|x| drawn(x, y));
            let column = |x: usize| (0..height).any(|y| drawn(x, y));
            assert!(height > 100, "{source}");
            assert!((0..8).any(row) && (height - 8..height).any(row), "{source}");
            assert!((0..8).any(column) && (width - 8..width).any(column), "{source}");
        }
    }

    #[test]
    fn the_label_of_a_gantt_section_is_level_with_its_bar() {
        fn texts(group: &usvg::Group, found: &mut Vec<(String, f32)>) {
            for node in group.children() {
                match node {
                    usvg::Node::Group(group) => texts(group, found),
                    usvg::Node::Text(text) => {
                        let words = text.chunks().iter().map(|chunk| chunk.text()).collect();
                        let bounds = text.abs_bounding_box();
                        found.push((words, (bounds.top() + bounds.bottom()) * 0.5));
                    }
                    _ => {}
                }
            }
        }
        let p = Palette::for_theme(ThemeKind::Light);
        let key = ThemeKey::from_palette(&p);
        let source = "gantt\n  dateFormat YYYY-MM-DD\n  section Ship\n  Shop :a, 2026-01-01, 9d";
        let theme = compile_theme_selection(key);
        let diagram = compile_diagram(&Renderer::new(), source, theme, key.canvas_color()).unwrap();
        let mut found = Vec::new();
        texts(diagram.tree.root(), &mut found);
        let level = |words: &str| found.iter().find(|(text, _)| text == words).map(|(_, y)| *y).unwrap();
        assert!((level("Ship") - level("Shop")).abs() < 1.0, "{found:?}");
    }

    #[test]
    fn a_slice_stands_out_from_the_card_in_every_dark_theme() {
        let color = |hex: &str| Color32::from_hex(hex).unwrap();
        let source = "pie title Time\n  \"Layout\" : 42\n  \"Text\" : 58";
        for kind in ThemeKind::ALL {
            let p = Palette::for_theme(kind);
            if !p.dark {
                continue;
            }
            let (svg, _, _) = render_sync_for_test(source, &p).unwrap();
            let fills = dark_fills(p.high_contrast);
            for fill in &fills[..2] {
                assert!(svg.to_uppercase().contains(&fill.to_uppercase()), "{kind:?} {fill}");
            }
            for fill in &fills {
                assert!(contrast(color(fill), p.surface1) >= 2.0, "{kind:?} {fill}");
                assert!(contrast(color(fill), color("#F1F5F9")) >= p.least_contrast(), "{kind:?} {fill}");
            }
        }
    }

    #[test]
    fn the_label_of_an_active_gantt_bar_is_white_in_a_light_theme() {
        fn fill(group: &usvg::Group, words: &str) -> Option<usvg::Paint> {
            group.children().iter().find_map(|node| match node {
                usvg::Node::Group(group) => fill(group, words),
                usvg::Node::Text(text) if text.chunks()[0].text() == words => {
                    text.chunks()[0].spans()[0].fill().map(|fill| fill.paint().clone())
                }
                _ => None,
            })
        }
        let source = "gantt\n  dateFormat YYYY-MM-DD\n  section Ship\n  Shop :active, a, 2026-01-01, 9d";
        for kind in [ThemeKind::Light, ThemeKind::AntigravityLight] {
            let key = ThemeKey::from_palette(&Palette::for_theme(kind));
            let theme = compile_theme_selection(key);
            let diagram = compile_diagram(&Renderer::new(), source, theme, key.canvas_color()).unwrap();
            let white = usvg::Paint::Color(usvg::Color::new_rgb(255, 255, 255));
            assert_eq!(fill(diagram.tree.root(), "Shop"), Some(white), "{kind:?}");
        }
    }

    #[test]
    fn a_diagram_fits_its_space_and_keeps_its_shape() {
        let fit = Fit { bounds: vec2(400.0, 300.0), max_scale: 1.0 };
        assert_eq!(fit.size(vec2(200.0, 100.0)), vec2(200.0, 100.0));
        assert_eq!(fit.size(vec2(800.0, 100.0)), vec2(400.0, 50.0));
        assert_eq!(fit.size(vec2(100.0, 600.0)), vec2(50.0, 300.0));
        assert_eq!(exact_longest(vec2(200.0, 100.0), 1.5), 300);
    }

    #[test]
    fn quantize_tiers_are_monotonic() {
        assert_eq!(quantize_raster_dim(100), 512);
        assert_eq!(quantize_raster_dim(512), 512);
        assert_eq!(quantize_raster_dim(600), 768);
        assert_eq!(quantize_raster_dim(1200), 1536);
        assert_eq!(quantize_raster_dim(5000), MAX_RASTER_DIM);
    }
}
