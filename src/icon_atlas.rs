//! One GPU sprite atlas for all embedded UI and file-type SVG icons.
//!
//! With every rasterized icon in one `egui::TextureHandle`, icons need no `TextureId` switches of
//! their own, which would split tessellation and add GPU draw calls.

use crate::icons::{BrandIcon, FileIcon, Icon, SurfaceTone, Under};
use crate::ui::widgets::FxBuildHasher;
use egui::{ColorImage, Pos2, Rect, TextureHandle, TextureId, TextureOptions};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
#[cfg(not(test))]
use std::sync::{Mutex, OnceLock};

const MAX_PRELOADED_ICONS: usize = 256;
const MAX_ICON_PX: f32 = 512.0;

#[cfg(not(test))]
static PRELOADED_ICONS: OnceLock<Mutex<HashMap<(u16, u16), ColorImage, FxBuildHasher>>> =
    OnceLock::new();
/// Incremented by [`clear_preloaded_icons`] so an in-flight startup preload worker stops
/// immediately after frame 0 and never re-populates cleared images.
#[cfg(not(test))]
static PRELOAD_GENERATION: AtomicU64 = AtomicU64::new(0);

#[cfg(not(test))]
fn preloaded_store() -> &'static Mutex<HashMap<(u16, u16), ColorImage, FxBuildHasher>> {
    PRELOADED_ICONS.get_or_init(|| Mutex::new(HashMap::with_capacity_and_hasher(64, FxBuildHasher)))
}

#[cfg(test)]
thread_local! {
    static TEST_PRELOADED_ICONS: RefCell<HashMap<(u16, u16), ColorImage, FxBuildHasher>> =
        RefCell::new(HashMap::with_capacity_and_hasher(64, FxBuildHasher));
    static TEST_PRELOAD_GENERATION: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

fn preload_generation() -> u64 {
    #[cfg(not(test))]
    {
        PRELOAD_GENERATION.load(Ordering::Acquire)
    }
    #[cfg(test)]
    {
        TEST_PRELOAD_GENERATION.with(std::cell::Cell::get)
    }
}

fn bump_preload_generation() {
    #[cfg(not(test))]
    {
        PRELOAD_GENERATION.fetch_add(1, Ordering::AcqRel);
    }
    #[cfg(test)]
    {
        TEST_PRELOAD_GENERATION.with(|g| g.set(g.get().wrapping_add(1)));
    }
}

fn flush_preloaded_batch(generation: u64, batch: &mut Vec<((u16, u16), ColorImage)>) -> bool {
    #[cfg(not(test))]
    {
        if let Ok(mut store) = preloaded_store().lock() {
            if PRELOAD_GENERATION.load(Ordering::Acquire) != generation {
                return false;
            }
            for (k, img) in batch.drain(..) {
                if store.len() >= MAX_PRELOADED_ICONS {
                    return false;
                }
                store.entry(k).or_insert(img);
            }
            store.len() < MAX_PRELOADED_ICONS
        } else {
            false
        }
    }
    #[cfg(test)]
    {
        TEST_PRELOADED_ICONS.with(|cell| {
            if preload_generation() != generation {
                return false;
            }
            let mut store = cell.borrow_mut();
            for (k, img) in batch.drain(..) {
                if store.len() >= MAX_PRELOADED_ICONS {
                    return false;
                }
                store.entry(k).or_insert(img);
            }
            store.len() < MAX_PRELOADED_ICONS
        })
    }
}

fn take_preloaded(key: (u16, u16)) -> Option<ColorImage> {
    #[cfg(not(test))]
    {
        PRELOADED_ICONS
            .get()
            .and_then(|lock| lock.try_lock().ok())
            .and_then(|mut store| store.remove(&key))
    }
    #[cfg(test)]
    {
        TEST_PRELOADED_ICONS.with(|cell| cell.borrow_mut().remove(&key))
    }
}

/// Computes the physical pixel size for an icon, clamping non-finite or out-of-range inputs safely.
#[inline]
fn target_px(size: f32, ppp: f32) -> u16 {
    if !size.is_finite() || !ppp.is_finite() || size <= 0.0 || ppp <= 0.0 {
        return 1;
    }
    let raw = size * ppp;
    if !raw.is_finite() {
        return 1;
    }
    raw.round().clamp(1.0, MAX_ICON_PX) as u16
}

/// Computes the even-step icon logical size for a given `ui_font_size` without mutating global
/// theme state (safe to run from background startup threads and isolated tests).
#[inline]
fn icon_size_for_font(size: f32, ui_font_size: f32) -> f32 {
    let scale = if ui_font_size.is_finite() && ui_font_size > 0.0 {
        (ui_font_size / crate::config::DEFAULT_UI_FONT_SIZE).clamp(0.85, 1.17)
    } else {
        1.0
    };
    (size * scale * 0.5).round() * 2.0
}

/// Returns the expected scale factor first, followed by any distinct common desktop scales so
/// stale saved scale factors still hit pre-rasterized icons on frame 0.
fn startup_scales(expected_ppp: f32) -> Vec<f32> {
    let expected = if expected_ppp.is_finite() && expected_ppp > 0.0 {
        expected_ppp.clamp(0.2, 16.0)
    } else {
        1.0
    };
    let mut scales = Vec::with_capacity(5);
    scales.push(expected);
    for candidate in [1.0f32, 2.0, 1.25, 1.5] {
        if !scales.iter().any(|s| (s - candidate).abs() < 0.01) {
            scales.push(candidate);
        }
    }
    scales
}

/// Pre-rasterizes the shell's initial SVG icons on a background startup thread so frame 0 can
/// pack them straight into the GPU atlas without invoking `resvg` on the UI thread.
///
/// Rasterizes `pixels_per_point` first and flushes each scale incrementally so matched startups
/// hit immediately while stale saved scales still fall back to common desktop scales.
pub fn preload_startup_icons(ui_font_size: f32, pixels_per_point: f32) {
    let generation = preload_generation();
    const SHELL_16: &[Icon] = &[
        Icon::PanelLeft,
        Icon::SquarePen,
        Icon::Search,
        Icon::PanelRight,
        Icon::Maximize2,
        Icon::Plus,
        Icon::ListFilter,
        Icon::FolderPlus,
        Icon::FolderOpen,
        Icon::MessageSquare,
    ];
    const SHELL_14: &[Icon] = &[
        Icon::Settings,
        Icon::Palette,
        Icon::RefreshCw,
        Icon::CircleArrowUp,
        Icon::Zap,
        Icon::Disc3,
        Icon::Leaf,
        Icon::CircleQuestionMark,
        Icon::Bell,
        Icon::BellOff,
        Icon::ClipboardPaste,
        Icon::Plus,
        Icon::ListFilter,
        Icon::FolderPlus,
        Icon::ChevronDown,
        Icon::ChevronRight,
        Icon::ChevronLeft,
        Icon::ChevronUp,
        Icon::Bot,
        Icon::Search,
        Icon::Eye,
        Icon::Wrench,
        Icon::Sparkles,
        Icon::Check,
        Icon::GitBranch,
        Icon::SquareTerminal,
        Icon::FileText,
    ];
    const SHELL_12: &[Icon] = &[
        Icon::X,
        Icon::ChevronRight,
        Icon::ChevronDown,
        Icon::Bot,
        Icon::Pin,
    ];

    let s16 = icon_size_for_font(16.0, ui_font_size);
    let s14 = icon_size_for_font(14.0, ui_font_size);
    let s12 = icon_size_for_font(12.0, ui_font_size);
    let opts = resvg::usvg::Options::default();

    let mut seen: HashSet<(u16, u16), FxBuildHasher> =
        HashSet::with_capacity_and_hasher(64, FxBuildHasher);
    let mut batch: Vec<((u16, u16), ColorImage)> = Vec::with_capacity(36);
    for ppp in startup_scales(pixels_per_point) {
        if preload_generation() != generation {
            return;
        }
        for &(icons, size) in &[(SHELL_16, s16), (SHELL_14, s14), (SHELL_12, s12)] {
            let px = target_px(size, ppp);
            let hint = egui::SizeHint::Size {
                width: u32::from(px),
                height: u32::from(px),
                maintain_aspect_ratio: true,
            };
            for &icon in icons {
                if preload_generation() != generation {
                    return;
                }
                let key = (icon as u16, px);
                if !seen.insert(key) {
                    continue;
                }
                if let Ok(img) =
                    egui_extras::image::load_svg_bytes_with_size(icon.bytes(), hint, &opts)
                {
                    batch.push((key, img));
                }
            }
        }
        // Flush each scale incrementally so frame 0 hits as soon as the expected scale finishes.
        if !flush_preloaded_batch(generation, &mut batch) {
            return;
        }
    }
}

/// Releases any unused pre-rasterized startup icon images after frame 0 has drawn and cancels
/// any still-running background preload pass.
pub fn clear_preloaded_icons() {
    bump_preload_generation();
    #[cfg(not(test))]
    if let Some(lock) = PRELOADED_ICONS.get()
        && let Ok(mut store) = lock.lock()
    {
        store.clear();
        store.shrink_to_fit();
    }
    #[cfg(test)]
    TEST_PRELOADED_ICONS.with(|cell| {
        let mut store = cell.borrow_mut();
        store.clear();
        store.shrink_to_fit();
    });
}

const DEFAULT_ATLAS_DIM: usize = 512;
const MAX_ATLAS_DIM: usize = 1024;
const MAX_PAGES_PER_CTX: usize = 8;
const MAX_CTXS: usize = 16;
const PAD: usize = 2;

static NEXT_CTX_UID: AtomicU64 = AtomicU64::new(1);

/// The set that an icon's number belongs to, and the surface treatment it is drawn in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Kind {
    Ui,
    Win2k,
    File(SurfaceTone),
    Brand(SurfaceTone),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct AtlasKey {
    ctx_uid: u64,
    kind: Kind,
    discriminant: u16,
    px: u16,
}

#[derive(Clone, Copy, Debug)]
pub struct AtlasEntry {
    pub tex_id: TextureId,
    pub uv: Rect,
}

struct AtlasPage {
    handle: TextureHandle,
    tex_id: TextureId,
    dim: usize,
    cursor_x: usize,
    cursor_y: usize,
    row_h: usize,
    last_used: u64,
}

impl AtlasPage {
    fn new(ctx: &egui::Context, page_uid: u64, dim: usize, last_used: u64) -> Self {
        let blank = ColorImage::new(
            [dim, dim],
            vec![egui::Color32::TRANSPARENT; dim * dim],
        );
        let handle = ctx.load_texture(
            format!("hexu_ui_icon_atlas_{page_uid}"),
            blank,
            TextureOptions::LINEAR,
        );
        let tex_id = handle.id();
        Self {
            handle,
            tex_id,
            dim,
            cursor_x: PAD,
            cursor_y: PAD,
            row_h: 0,
            last_used,
        }
    }

    fn can_fit(&self, w: usize, h: usize) -> bool {
        if w == 0 || h == 0 || w + PAD * 2 > self.dim || h + PAD * 2 > self.dim {
            return false;
        }
        if self.cursor_x + w + PAD <= self.dim {
            self.cursor_y + h + PAD <= self.dim
        } else {
            self.cursor_y + self.row_h + PAD + h + PAD <= self.dim
        }
    }

    fn try_insert(&mut self, img: ColorImage) -> Option<AtlasEntry> {
        let [w, h] = img.resolution();
        if !self.can_fit(w, h) {
            return None;
        }
        if self.cursor_x + w + PAD > self.dim {
            self.cursor_x = PAD;
            self.cursor_y += self.row_h + PAD;
            self.row_h = 0;
        }
        let x = self.cursor_x;
        let y = self.cursor_y;
        self.cursor_x += w + PAD;
        self.row_h = self.row_h.max(h);

        self.handle.set_partial([x, y], img, TextureOptions::LINEAR);
        let inv = 1.0 / self.dim as f32;
        let uv = Rect::from_min_max(
            Pos2::new(x as f32 * inv, y as f32 * inv),
            Pos2::new((x + w) as f32 * inv, (y + h) as f32 * inv),
        );
        Some(AtlasEntry {
            tex_id: self.tex_id,
            uv,
        })
    }
}

/// Keeps evicted texture handles alive until the next pass so draw commands emitted earlier in
/// the same frame never reference a freed `TextureId`.
struct RetiredPage {
    ctx_uid: u64,
    pass_nr: u64,
    _handle: TextureHandle,
}

struct AtlasStore {
    pages_by_ctx: HashMap<u64, Vec<AtlasPage>, FxBuildHasher>,
    entries: HashMap<AtlasKey, AtlasEntry, FxBuildHasher>,
    retired: Vec<RetiredPage>,
    next_page_uid: u64,
    use_clock: u64,
    hits: u64,
    misses: u64,
    preload_hits: u64,
}

impl Default for AtlasStore {
    fn default() -> Self {
        Self {
            pages_by_ctx: HashMap::with_capacity_and_hasher(4, FxBuildHasher),
            entries: HashMap::with_capacity_and_hasher(256, FxBuildHasher),
            retired: Vec::new(),
            next_page_uid: 1,
            use_clock: 0,
            hits: 0,
            misses: 0,
            preload_hits: 0,
        }
    }
}

impl AtlasStore {
    #[inline]
    fn tick_clock(&mut self) -> u64 {
        self.use_clock = self.use_clock.wrapping_add(1);
        self.use_clock
    }

    #[inline]
    fn touch_page(&mut self, ctx_id: u64, tex_id: TextureId, clock: u64) {
        if let Some(pages) = self.pages_by_ctx.get_mut(&ctx_id)
            && let Some(page) = pages.iter_mut().find(|p| p.tex_id == tex_id)
        {
            page.last_used = clock;
        }
    }

    fn sweep_retired(&mut self, ctx_id: u64, current_pass: u64) {
        self.retired
            .retain(|page| page.ctx_uid != ctx_id || page.pass_nr == current_pass);
        if self.retired.len() > MAX_PAGES_PER_CTX * 2 {
            let excess = self.retired.len() - MAX_PAGES_PER_CTX * 2;
            self.retired.drain(..excess);
        }
    }

    fn enforce_ctx_bound(&mut self, active_ctx_id: u64) {
        if self.pages_by_ctx.contains_key(&active_ctx_id) {
            return;
        }
        // Evict only the least-recently-used stale context(s) so active sibling contexts stay warm.
        while self.pages_by_ctx.len() >= MAX_CTXS {
            let Some((&lru_ctx_id, _)) = self
                .pages_by_ctx
                .iter()
                .filter(|&(&id, _)| id != active_ctx_id)
                .min_by_key(|(_, pages)| {
                    pages.iter().map(|p| p.last_used).max().unwrap_or(0)
                })
            else {
                break;
            };
            self.pages_by_ctx.remove(&lru_ctx_id);
            self.entries.retain(|k, _| k.ctx_uid != lru_ctx_id);
            self.retired.retain(|p| p.ctx_uid != lru_ctx_id);
        }
    }

    fn evict_lru_page(&mut self, ctx_id: u64, current_pass: u64) {
        if let Some(pages) = self.pages_by_ctx.get_mut(&ctx_id)
            && let Some((lru_idx, _)) = pages
                .iter()
                .enumerate()
                .min_by_key(|(_, page)| page.last_used)
        {
            let evicted = pages.remove(lru_idx);
            let evicted_tex = evicted.tex_id;
            self.entries
                .retain(|k, v| !(k.ctx_uid == ctx_id && v.tex_id == evicted_tex));
            self.retired.push(RetiredPage {
                ctx_uid: ctx_id,
                pass_nr: current_pass,
                _handle: evicted.handle,
            });
        }
    }
}

thread_local! {
    static ATLAS: RefCell<AtlasStore> = RefCell::new(AtlasStore::default());
    static ICON_USVG_OPTS: resvg::usvg::Options<'static> = resvg::usvg::Options::default();
}

/// Returns a stable per-`egui::Context` identifier stored in context temp data.
pub fn ctx_uid(ctx: &egui::Context) -> u64 {
    let id = egui::Id::unique("hexu_ui_icon_atlas_ctx_uid");
    ctx.data_mut(|d| {
        *d.get_temp_mut_or_insert_with(id, || NEXT_CTX_UID.fetch_add(1, Ordering::Relaxed))
    })
}

fn rasterize_svg(svg_bytes: &[u8], px: u32) -> Option<ColorImage> {
    let t0 = crate::startup_perf::is_enabled().then(crate::time::Instant::now);
    let hint = egui::SizeHint::Size {
        width: px,
        height: px,
        maintain_aspect_ratio: true,
    };
    let out = ICON_USVG_OPTS.with(|opts| {
        egui_extras::image::load_svg_bytes_with_size(svg_bytes, hint, opts).ok()
    });
    if let Some(t0) = t0 {
        crate::startup_perf::add_icon_raster(t0.elapsed().as_nanos() as u64);
    }
    out
}

fn lookup_or_pack(
    ctx: &egui::Context,
    ctx_id: u64,
    kind: Kind,
    discriminant: u16,
    px: u16,
    rasterize: impl FnOnce(u32) -> Option<ColorImage>,
) -> Option<AtlasEntry> {
    let key = AtlasKey {
        ctx_uid: ctx_id,
        kind,
        discriminant,
        px,
    };
    if let Some(entry) = ATLAS.with(|a| {
        let mut store = a.borrow_mut();
        if let Some(&entry) = store.entries.get(&key) {
            store.hits = store.hits.wrapping_add(1);
            let clock = store.tick_clock();
            store.touch_page(ctx_id, entry.tex_id, clock);
            if !store.retired.is_empty() {
                store.sweep_retired(ctx_id, ctx.cumulative_pass_nr());
            }
            Some(entry)
        } else {
            None
        }
    }) {
        return Some(entry);
    }
    let preloaded = if kind == Kind::Ui {
        take_preloaded((discriminant, px))
    } else {
        None
    };
    let used_preload = preloaded.is_some();
    let img = preloaded.or_else(|| rasterize(u32::from(px.max(1))))?;
    let [w, h] = img.resolution();
    if w == 0
        || h == 0
        || w.saturating_add(PAD * 2) > MAX_ATLAS_DIM
        || h.saturating_add(PAD * 2) > MAX_ATLAS_DIM
    {
        return None;
    }
    let current_pass = ctx.cumulative_pass_nr();
    ATLAS.with(|a| {
        let mut store = a.borrow_mut();
        store.misses = store.misses.wrapping_add(1);
        if used_preload {
            store.preload_hits = store.preload_hits.wrapping_add(1);
        }
        let clock = store.tick_clock();
        store.sweep_retired(ctx_id, current_pass);
        store.enforce_ctx_bound(ctx_id);

        let existing_page = store
            .pages_by_ctx
            .get_mut(&ctx_id)
            .and_then(|pages| pages.iter_mut().rev().find(|p| p.can_fit(w, h)));

        let entry = if let Some(page) = existing_page {
            page.last_used = clock;
            page.try_insert(img)?
        } else {
            let page_count = store
                .pages_by_ctx
                .get(&ctx_id)
                .map_or(0, Vec::len);
            if page_count >= MAX_PAGES_PER_CTX {
                store.evict_lru_page(ctx_id, current_pass);
            }
            let page_uid = store.next_page_uid;
            store.next_page_uid = store.next_page_uid.wrapping_add(1);
            let needed = w.max(h).saturating_add(PAD * 2);
            let base_dim = if page_count > 0 {
                MAX_ATLAS_DIM
            } else {
                DEFAULT_ATLAS_DIM
            };
            let dim = needed
                .next_power_of_two()
                .clamp(base_dim, MAX_ATLAS_DIM);
            let mut page = AtlasPage::new(ctx, page_uid, dim, clock);
            let e = page.try_insert(img)?;
            store.pages_by_ctx.entry(ctx_id).or_default().push(page);
            e
        };
        store.entries.insert(key, entry);
        Some(entry)
    })
}

#[inline]
pub fn icon_entry(
    ctx: &egui::Context,
    ctx_id: u64,
    icon: Icon,
    size: f32,
    ppp: f32,
) -> Option<AtlasEntry> {
    let px = target_px(size, ppp);
    lookup_or_pack(ctx, ctx_id, Kind::Ui, icon as u16, px, |p| {
        rasterize_svg(icon.bytes(), p)
    })
}

#[inline]
pub fn win2k_icon_entry(
    ctx: &egui::Context,
    ctx_id: u64,
    icon: crate::win2k::Win2kIcon,
    size: f32,
    ppp: f32,
) -> Option<AtlasEntry> {
    let px = target_px(size, ppp);
    lookup_or_pack(ctx, ctx_id, Kind::Win2k, icon as u16, px, |p| {
        rasterize_svg(&icon.svg(p), p)
    })
}

#[inline]
pub fn file_icon_entry(
    ctx: &egui::Context,
    ctx_id: u64,
    icon: FileIcon,
    under: Under,
    size: f32,
    ppp: f32,
) -> Option<AtlasEntry> {
    let px = target_px(size, ppp);
    let tone = SurfaceTone::for_under(under);
    lookup_or_pack(ctx, ctx_id, Kind::File(tone), icon as u16, px, |p| {
        rasterize_svg(icon.svg_for_tone(tone).as_bytes(), p)
    })
}

#[inline]
pub fn brand_icon_entry(
    ctx: &egui::Context,
    ctx_id: u64,
    icon: BrandIcon,
    dark: bool,
    size: f32,
    ppp: f32,
) -> Option<AtlasEntry> {
    let px = target_px(size, ppp);
    let tone = SurfaceTone::for_brand(dark);
    lookup_or_pack(ctx, ctx_id, Kind::Brand(tone), icon as u16, px, |p| {
        rasterize_svg(icon.svg_for_tone(tone).as_bytes(), p)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{Palette, ThemeKind};
    use crate::win2k::Win2kIcon;

    fn reset_theme_flags() {
        crate::eink::set_active(false);
        crate::ui::glass::set_active(false);
        crate::nextstep::set_active(false);
        crate::macos9::set_active(false);
        crate::high_contrast::set_active(&Palette::for_theme(ThemeKind::PaseoDark));
    }

    fn atlas_stats() -> (u64, u64, u64) {
        ATLAS.with(|a| {
            let s = a.borrow();
            (s.hits, s.misses, s.preload_hits)
        })
    }

    /// Each set counts its icons from zero, and a change of theme keeps the atlas.
    #[test]
    fn icons_of_different_sets_never_share_an_entry() {
        reset_theme_flags();
        let ctx = egui::Context::default();
        let id = ctx_uid(&ctx);
        let brand = BrandIcon::OpenAi;
        let classic = *Win2kIcon::ALL
            .iter()
            .find(|icon| **icon as u16 == brand as u16)
            .expect("as many icons");
        let file = *FileIcon::ALL
            .iter()
            .find(|icon| **icon as u16 == brand as u16)
            .expect("as many icons");
        let ui = *Icon::ALL
            .iter()
            .find(|icon| **icon as u16 == brand as u16)
            .expect("as many icons");
        let entries = [
            icon_entry(&ctx, id, ui, 16.0, 1.0),
            win2k_icon_entry(&ctx, id, classic, 16.0, 1.0),
            file_icon_entry(&ctx, id, file, Under::Light, 16.0, 1.0),
            file_icon_entry(&ctx, id, file, Under::Dark, 16.0, 1.0),
            file_icon_entry(&ctx, id, file, Under::Glass, 16.0, 1.0),
            brand_icon_entry(&ctx, id, brand, false, 16.0, 1.0),
            brand_icon_entry(&ctx, id, brand, true, 16.0, 1.0),
        ]
        .map(|entry| entry.expect("a drawing"));
        for (i, a) in entries.iter().enumerate() {
            assert!(
                entries[i + 1..]
                    .iter()
                    .all(|b| (a.tex_id, a.uv) != (b.tex_id, b.uv)),
                "entry {i}"
            );
        }
        let again = win2k_icon_entry(&ctx, id, classic, 16.0, 1.0).expect("a drawing");
        assert_eq!(
            (again.tex_id, again.uv),
            (entries[1].tex_id, entries[1].uv),
            "packed once"
        );
    }

    #[test]
    fn cross_frame_cache_hits_avoid_re_rasterization() {
        reset_theme_flags();
        let ctx = egui::Context::default();
        let id = ctx_uid(&ctx);
        let (_, misses_before, _) = atlas_stats();

        let first_ui = icon_entry(&ctx, id, Icon::Search, 16.0, 2.0).expect("ui icon");
        let first_file =
            file_icon_entry(&ctx, id, FileIcon::Rust, Under::Dark, 16.0, 2.0).expect("file icon");
        let first_brand =
            brand_icon_entry(&ctx, id, BrandIcon::Claude, true, 16.0, 2.0).expect("brand icon");
        let (hits_after_pack, misses_after_pack, _) = atlas_stats();
        assert_eq!(misses_after_pack, misses_before + 3);

        // Repeated lookups across frames must hit the atlas with zero new misses.
        for _ in 0..4 {
            let out = ctx.run_ui(egui::RawInput::default(), |ui| {
                let again_ui = icon_entry(ui.ctx(), id, Icon::Search, 16.0, 2.0).unwrap();
                let again_file =
                    file_icon_entry(ui.ctx(), id, FileIcon::Rust, Under::Dark, 16.0, 2.0).unwrap();
                let again_brand =
                    brand_icon_entry(ui.ctx(), id, BrandIcon::Claude, true, 16.0, 2.0).unwrap();
                assert_eq!((again_ui.tex_id, again_ui.uv), (first_ui.tex_id, first_ui.uv));
                assert_eq!(
                    (again_file.tex_id, again_file.uv),
                    (first_file.tex_id, first_file.uv)
                );
                assert_eq!(
                    (again_brand.tex_id, again_brand.uv),
                    (first_brand.tex_id, first_brand.uv)
                );
            });
            out.drop_without_applying_deltas();
        }
        let (hits_after_frames, misses_after_frames, _) = atlas_stats();
        assert_eq!(misses_after_frames, misses_after_pack);
        assert_eq!(hits_after_frames, hits_after_pack + 12);
    }

    #[test]
    fn theme_surface_tones_key_distinct_entries_and_hit_on_switch_back() {
        reset_theme_flags();
        let ctx = egui::Context::default();
        let id = ctx_uid(&ctx);

        let light = brand_icon_entry(&ctx, id, BrandIcon::Zai, false, 16.0, 1.0).unwrap();
        let dark = brand_icon_entry(&ctx, id, BrandIcon::Zai, true, 16.0, 1.0).unwrap();

        crate::ui::glass::set_active(true);
        let light_glass = brand_icon_entry(&ctx, id, BrandIcon::Zai, false, 16.0, 1.0).unwrap();
        let dark_glass = brand_icon_entry(&ctx, id, BrandIcon::Zai, true, 16.0, 1.0).unwrap();
        crate::ui::glass::set_active(false);

        crate::eink::set_active(true);
        let eink = brand_icon_entry(&ctx, id, BrandIcon::Zai, false, 16.0, 1.0).unwrap();
        crate::eink::set_active(false);

        crate::high_contrast::set_active(&Palette::for_theme(ThemeKind::HighContrastLight));
        let hc_light = brand_icon_entry(&ctx, id, BrandIcon::Zai, false, 16.0, 1.0).unwrap();
        crate::high_contrast::set_active(&Palette::for_theme(ThemeKind::HighContrastDark));
        let hc_dark = brand_icon_entry(&ctx, id, BrandIcon::Zai, true, 16.0, 1.0).unwrap();
        reset_theme_flags();

        crate::nextstep::set_active(true);
        let nextstep = brand_icon_entry(&ctx, id, BrandIcon::Zai, false, 16.0, 1.0).unwrap();
        crate::nextstep::set_active(false);

        crate::macos9::set_active(true);
        let macos9 = brand_icon_entry(&ctx, id, BrandIcon::Zai, false, 16.0, 1.0).unwrap();
        reset_theme_flags();

        let all = [
            light,
            dark,
            light_glass,
            dark_glass,
            eink,
            hc_light,
            hc_dark,
            nextstep,
            macos9,
        ];
        for (i, a) in all.iter().enumerate() {
            assert!(
                all[i + 1..].iter().all(|b| (a.tex_id, a.uv) != (b.tex_id, b.uv)),
                "surface tone {i} collided"
            );
        }

        // Switching back hits the cached dark-glass entry with zero extra misses.
        crate::ui::glass::set_active(true);
        let (hits_before, misses_before, _) = atlas_stats();
        let dark_glass_again =
            brand_icon_entry(&ctx, id, BrandIcon::Zai, true, 16.0, 1.0).unwrap();
        let (hits_after, misses_after, _) = atlas_stats();
        reset_theme_flags();
        assert_eq!((dark_glass_again.tex_id, dark_glass_again.uv), (dark_glass.tex_id, dark_glass.uv));
        assert_eq!(misses_after, misses_before);
        assert_eq!(hits_after, hits_before + 1);
    }

    #[test]
    fn per_context_atlas_pages_stay_bounded_under_eviction() {
        reset_theme_flags();
        let ctx = egui::Context::default();
        let id = ctx_uid(&ctx);

        // Pack enough large icons (300 px each; max 9 per 1024x1024 page) to exceed MAX_PAGES_PER_CTX.
        let total = (MAX_PAGES_PER_CTX + 3) * 9;
        for i in 0..total {
            let icon = Icon::ALL[i % Icon::ALL.len()];
            let size = 300.0 + (i / Icon::ALL.len()) as f32;
            assert!(icon_entry(&ctx, id, icon, size, 1.0).is_some());
        }
        ATLAS.with(|a| {
            let store = a.borrow();
            let pages = store.pages_by_ctx.get(&id).expect("ctx pages");
            assert!(
                pages.len() <= MAX_PAGES_PER_CTX,
                "pages grew past cap: {}",
                pages.len()
            );
            let live_tex: HashSet<TextureId> = pages.iter().map(|p| p.tex_id).collect();
            assert!(
                store
                    .entries
                    .iter()
                    .filter(|(k, _)| k.ctx_uid == id)
                    .all(|(_, v)| live_tex.contains(&v.tex_id)),
                "stale entry pointing to evicted page"
            );
        });
    }

    #[test]
    fn preload_satisfies_initial_pack_and_clear_releases_unused_images() {
        reset_theme_flags();
        clear_preloaded_icons();
        preload_startup_icons(crate::config::DEFAULT_UI_FONT_SIZE, 1.0);
        let ctx = egui::Context::default();
        let id = ctx_uid(&ctx);
        let (_, _, preload_before) = atlas_stats();
        let entry = icon_entry(&ctx, id, Icon::PanelLeft, 16.0, 1.0);
        assert!(entry.is_some());
        let (_, _, preload_after) = atlas_stats();
        assert_eq!(preload_after, preload_before + 1);

        clear_preloaded_icons();
        let remaining = TEST_PRELOADED_ICONS.with(|cell| cell.borrow().len());
        assert_eq!(remaining, 0);
    }

    #[test]
    fn lru_eviction_keeps_hot_page_resident_and_hits_sweep_retired_pages() {
        reset_theme_flags();
        let ctx = egui::Context::default();
        let id = ctx_uid(&ctx);

        // Pack a hot shell icon and trigger eviction inside pass 0 so retired handles stay
        // alive until pass 0 ends and are then swept on pass 1 even on a pure cache hit.
        let mut hot = None;
        let pass0 = ctx.run_ui(egui::RawInput::default(), |ui| {
            let h = icon_entry(ui.ctx(), id, Icon::Search, 16.0, 1.0).expect("hot icon");
            // Fill MAX_PAGES_PER_CTX + 2 additional pages with 500px icons while touching `hot`
            // periodically so the initial page remains MRU and is never evicted.
            for i in 0..((MAX_PAGES_PER_CTX + 2) * 4) {
                let icon = Icon::ALL[i % Icon::ALL.len()];
                let size = 490.0 + (i / Icon::ALL.len()) as f32;
                assert!(icon_entry(ui.ctx(), id, icon, size, 1.0).is_some());
                let touched = icon_entry(ui.ctx(), id, Icon::Search, 16.0, 1.0).expect("hot hit");
                assert_eq!((touched.tex_id, touched.uv), (h.tex_id, h.uv));
            }
            hot = Some(h);
        });
        pass0.drop_without_applying_deltas();
        let hot = hot.expect("hot icon");

        ATLAS.with(|a| {
            let store = a.borrow();
            assert!(
                store.retired.iter().any(|p| p.ctx_uid == id),
                "evicted pages should stay retired until the next pass"
            );
        });

        // Retired textures from eviction are swept on the next pass even on a pure cache hit.
        let out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let (hits_before, misses_before, _) = atlas_stats();
            let touched = icon_entry(ui.ctx(), id, Icon::Search, 16.0, 1.0).expect("hot hit");
            let (hits_after, misses_after, _) = atlas_stats();
            assert_eq!((touched.tex_id, touched.uv), (hot.tex_id, hot.uv));
            assert_eq!(misses_after, misses_before);
            assert_eq!(hits_after, hits_before + 1);
        });
        out.drop_without_applying_deltas();

        ATLAS.with(|a| {
            let store = a.borrow();
            assert!(
                store.retired.iter().all(|p| p.ctx_uid != id),
                "retired pages for ctx should be swept on the next pass"
            );
        });
    }

    #[test]
    fn multi_context_store_stays_bounded_by_max_ctxs_and_evicts_lru_only() {
        reset_theme_flags();
        let mut ctxs = Vec::with_capacity(MAX_CTXS + 4);
        for _ in 0..(MAX_CTXS + 4) {
            let ctx = egui::Context::default();
            let id = ctx_uid(&ctx);
            assert!(icon_entry(&ctx, id, Icon::Plus, 16.0, 1.0).is_some());
            ctxs.push((ctx, id));
        }
        let (warm_ctx, warm_id) = &ctxs[ctxs.len() - 2];
        let (_, last_id) = &ctxs[ctxs.len() - 1];
        let (_, oldest_id) = &ctxs[0];
        ATLAS.with(|a| {
            let store = a.borrow();
            assert!(
                store.pages_by_ctx.len() <= MAX_CTXS,
                "contexts grew past cap: {}",
                store.pages_by_ctx.len()
            );
            assert!(!store.pages_by_ctx.contains_key(oldest_id));
            assert!(store.pages_by_ctx.contains_key(warm_id));
            assert!(store.pages_by_ctx.contains_key(last_id));
        });
        // Recent sibling context must still hit the cache with zero misses.
        let (hits_before, misses_before, _) = atlas_stats();
        assert!(icon_entry(warm_ctx, *warm_id, Icon::Plus, 16.0, 1.0).is_some());
        let (hits_after, misses_after, _) = atlas_stats();
        assert_eq!(misses_after, misses_before);
        assert_eq!(hits_after, hits_before + 1);
    }

    #[test]
    fn scale_factors_pack_exact_physical_pixel_extents_and_hit_cache() {
        reset_theme_flags();
        let ctx = egui::Context::default();
        let id = ctx_uid(&ctx);
        let scales = [1.0f32, 1.25, 1.5, 2.0, 3.0];
        let entries: Vec<_> = scales
            .iter()
            .map(|&ppp| {
                let entry = icon_entry(&ctx, id, Icon::Sparkles, 16.0, ppp).expect("icon");
                let px = f32::from(target_px(16.0, ppp));
                let page_dim = ATLAS.with(|a| {
                    a.borrow()
                        .pages_by_ctx
                        .get(&id)
                        .and_then(|pages| pages.iter().find(|p| p.tex_id == entry.tex_id))
                        .map(|p| p.dim as f32)
                        .expect("page exists")
                });
                assert!((entry.uv.width() * page_dim - px).abs() < 1e-3);
                assert!((entry.uv.height() * page_dim - px).abs() < 1e-3);
                entry
            })
            .collect();
        for (i, a) in entries.iter().enumerate() {
            assert!(
                entries[i + 1..].iter().all(|b| (a.tex_id, a.uv) != (b.tex_id, b.uv)),
                "scale factor {i} collided"
            );
        }
        let (hits_before, misses_before, _) = atlas_stats();
        for (&ppp, expected) in scales.iter().zip(&entries) {
            let again = icon_entry(&ctx, id, Icon::Sparkles, 16.0, ppp).expect("cached");
            assert_eq!((again.tex_id, again.uv), (expected.tex_id, expected.uv));
        }
        let (hits_after, misses_after, _) = atlas_stats();
        assert_eq!(misses_after, misses_before);
        assert_eq!(hits_after, hits_before + scales.len() as u64);
    }

    #[test]
    fn every_embedded_svg_rasterizes_to_exact_square_pixels_at_common_scales() {
        for px in [16u32, 20, 24, 32] {
            for bytes in Icon::ALL
                .iter()
                .map(|i| i.bytes())
                .chain(FileIcon::ALL.iter().map(|i| i.bytes()))
                .chain(BrandIcon::ALL.iter().map(|i| i.bytes()))
            {
                let img = rasterize_svg(bytes, px).expect("svg rasterizes");
                assert_eq!(img.resolution(), [px as usize, px as usize]);
            }
        }
    }

    #[test]
    fn target_px_and_startup_scales_handle_edge_cases() {
        assert_eq!(target_px(16.0, 1.0), 16);
        assert_eq!(target_px(16.0, 1.25), 20);
        assert_eq!(target_px(16.0, 1.5), 24);
        assert_eq!(target_px(16.0, 2.0), 32);
        assert_eq!(target_px(128.0, 3.0), 384);
        assert_eq!(target_px(f32::NAN, 1.0), 1);
        assert_eq!(target_px(16.0, f32::INFINITY), 1);
        assert_eq!(target_px(-4.0, 2.0), 1);
        assert_eq!(target_px(-4.0, -2.0), 1);
        assert_eq!(target_px(0.0, 2.0), 1);

        assert_eq!(startup_scales(1.0), vec![1.0, 2.0, 1.25, 1.5]);
        assert_eq!(startup_scales(1.5), vec![1.5, 1.0, 2.0, 1.25]);
        assert_eq!(startup_scales(1.75), vec![1.75, 1.0, 2.0, 1.25, 1.5]);
        assert_eq!(startup_scales(0.05), vec![0.2, 1.0, 2.0, 1.25, 1.5]);
        assert_eq!(startup_scales(0.0), vec![1.0, 2.0, 1.25, 1.5]);
        assert_eq!(startup_scales(-2.0), vec![1.0, 2.0, 1.25, 1.5]);
        assert_eq!(startup_scales(f32::NAN), vec![1.0, 2.0, 1.25, 1.5]);
    }
}
