use super::composer::{MarkdownColors, style_editor_markdown};
use super::{mode_rates, spelling};
use crate::icons::{BrandIcon, FileIcon, Icon, Under};
use crate::{eink, flow};
use crate::motion::{self, Effect, Hover};
use crate::pane;
use crate::protocol::{AgentModelDefinition, AgentStatus, ThinkingOption};
use crate::session::{kept_scroll, restore_focus};
use crate::sidebar_tree::identity_initial;
use crate::theme::{Palette, icon_px, identity_color, ui_font, ui_mono, ui_px, ui_row};
use crate::high_contrast;
use crate::macos9;
use crate::nextstep;
use crate::win2k::{self, Drawing, Edge, Glyph, Win2kIcon};
use crate::winxp::{self, XpButtonKind};
use egui::emath::GuiRounding as _;
use egui::{
    Align, Align2, Color32, CornerRadius, FontId, Id, Layout, Pos2, Rangef, Rect, RectAlign, Response,
    RichText, Sense, Stroke, StrokeKind, Ui, Vec2, WidgetInfo, Role,
};
use fastframe_fonts::Weight;
use std::collections::HashMap;
use std::f32::consts::TAU;
use std::ops::RangeInclusive;
use std::sync::Arc;

pub(super) fn category_height() -> f32 {
    ui_row(24.0)
}

pub(super) fn category_open(key: &str) -> bool {
    !crate::session::recall::<bool>(key).unwrap_or(false)
}

/// The title over a group of rows, which folds them. `inset` is the space beside the fill of the rows,
/// `left` where their icons start and `right` where their figures end. Returns whether the group is open.
pub(super) fn nav_category(
    ui: &mut Ui,
    p: &Palette,
    key: &str,
    title: &str,
    geometry: (f32, f32, f32),
) -> bool {
    nav_category_with_response(ui, p, key, title, geometry).0
}

/// Like [`nav_category`], also returning the header's response so callers can attach a context menu.
pub(super) fn nav_category_with_response(
    ui: &mut Ui,
    p: &Palette,
    key: &str,
    title: &str,
    (inset, left, right): (f32, f32, f32),
) -> (bool, Response) {
    let mut open = category_open(key);
    let (_, rect) = ui.allocate_space(Vec2::new(ui.available_width(), category_height()));
    let resp = ui.interact(rect, ui.make_persistent_id(key), Sense::click());
    crate::render_cache::record_widget(&resp);
    if resp.clicked() {
        open = !open;
        crate::session::remember_flag(key, !open);
        ui.ctx().request_repaint();
    }
    resp.widget_info(|| {
        let state = if open { "expanded" } else { "collapsed" };
        WidgetInfo::labeled(Role::Button, ui.is_enabled(), format!("{title}, {state}"))
    });
    let hot = resp.hovered() || resp.has_focus() || has_open_menu(ui, &resp);
    let row_rect = rect.shrink2(Vec2::new(inset, 0.0));
    paint_hover(ui, p, resp.id, row_rect, CONTROL_RADIUS, hot);
    paint_focus_ring(ui, p, row_rect, &resp);
    super::ping::mark(ui, &format!("sidebar.section.{key}"), row_rect);
    let tint = if hot { p.foreground } else { p.foreground_muted };
    let cy = rect.center().y;
    let arrow = if open { Icon::ChevronDown } else { Icon::ChevronRight };
    // The arrow fills the middle half of its square.
    let arrow_at = Pos2::new(rect.right() - right - 4.0, cy);
    paint_icon(ui, arrow, arrow_at, 14.0, tint);
    let room = arrow_at.x - 12.0 - rect.left() - left;
    paint_truncated_text(ui.painter(), rect.left() + left, cy, room, title, ui_font(Weight::Medium, 12.0), tint);
    (open, resp)
}

/// Height of buttons, fields, selects and segmented controls.
pub const CONTROL_HEIGHT: f32 = 28.0;
/// The inner margin of a tile with a figure, and the space between two of them.
pub const TILE_PAD: f32 = 16.0;
pub const TILE_GAP: f32 = 12.0;
pub const CONTROL_RADIUS: CornerRadius = CornerRadius::same(6);
pub const MENU_ROW_HEIGHT: f32 = 28.0;
pub const MENU_SEPARATOR_HEIGHT: f32 = 9.0;
/// Between the border of a field and its text.
pub const FIELD_PADDING: f32 = 9.0;
const MAX_MENU_WIDTH: f32 = 400.0;
/// More models than this get a filter.
const PLAIN_MODELS: usize = 15;

/// The rect of a `size` square centred on `center`, moved so its corner sits on a physical pixel.
#[inline]
fn snapped_square_ppp(ppp: f32, center: Pos2, size: f32) -> Rect {
    let snap = |v: f32| (v * ppp).round() / ppp;
    Rect::from_min_size(
        Pos2::new(snap(center.x - size * 0.5), snap(center.y - size * 0.5)),
        Vec2::splat(size),
    )
}

fn snapped_square(ui: &Ui, center: Pos2, size: f32) -> Rect {
    let (ppp_bits, _) = frame_render_metrics(ui.ctx());
    snapped_square_ppp(f32::from_bits(ppp_bits), center, size)
}

/// Zero-dependency FxHash (`rustc-hash` multiply-rotate `0x517cc1b727220a95`) for internal
/// non-adversarial UI caches, avoiding SipHash-1-3 overhead on every hot-path lookup.
#[derive(Clone, Copy, Default)]
pub struct FxBuildHasher;

#[derive(Default)]
pub struct FxHasher(u64);

impl std::hash::BuildHasher for FxBuildHasher {
    type Hasher = FxHasher;
    fn build_hasher(&self) -> Self::Hasher {
        FxHasher(0)
    }
}

impl std::hash::Hasher for FxHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let mut h = self.0;
        let mut chunks = bytes.chunks_exact(8);
        for chunk in &mut chunks {
            let word = u64::from_ne_bytes(chunk.try_into().unwrap());
            h = (h.rotate_left(5) ^ word).wrapping_mul(0x517cc1b727220a95);
        }
        let rem = chunks.remainder();
        if !rem.is_empty() {
            let mut tail = 0u64;
            for (i, &b) in rem.iter().enumerate() {
                tail |= u64::from(b) << (i * 8);
            }
            h = (h.rotate_left(5) ^ tail).wrapping_mul(0x517cc1b727220a95);
        }
        self.0 = h;
    }

    #[inline]
    fn write_u8(&mut self, i: u8) {
        self.0 = (self.0.rotate_left(5) ^ u64::from(i)).wrapping_mul(0x517cc1b727220a95);
    }

    #[inline]
    fn write_u16(&mut self, i: u16) {
        self.0 = (self.0.rotate_left(5) ^ u64::from(i)).wrapping_mul(0x517cc1b727220a95);
    }

    #[inline]
    fn write_u32(&mut self, i: u32) {
        self.0 = (self.0.rotate_left(5) ^ u64::from(i)).wrapping_mul(0x517cc1b727220a95);
    }

    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.0 = (self.0.rotate_left(5) ^ i).wrapping_mul(0x517cc1b727220a95);
    }

    #[inline]
    fn write_usize(&mut self, i: usize) {
        self.write_u64(i as u64);
    }
}

thread_local! {
    /// Per-frame cached `(ppp_bits, atlas_generation, ctx_uid)` to avoid repeated
    /// `egui::Context` RwLock acquisitions on every icon, label, and markdown block.
    static FRAME_RENDER_METRICS: std::cell::Cell<(u32, u32, u64)> =
        const { std::cell::Cell::new((0, 0, 0)) };
    /// True while inside `render_app`'s active frame guard, allowing lock-free metric reads.
    static IN_ACTIVE_FRAME: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// RAII guard enabling lock-free per-frame render metric reads during a single UI pass.
pub struct FrameMetricsGuard;

impl Drop for FrameMetricsGuard {
    #[inline]
    fn drop(&mut self) {
        IN_ACTIVE_FRAME.with(|f| f.set(false));
    }
}

/// Captures scale, atlas generation and context ID for UI and markdown caches.
pub fn begin_frame(ctx: &egui::Context) {
    let ppp_bits = ctx.pixels_per_point().to_bits();
    let ctx_uid = crate::icon_atlas::ctx_uid(ctx);
    let atlas_generation = ctx.fonts(|fonts| fonts.font_atlas_generation());
    FRAME_RENDER_METRICS.with(|c| c.set((ppp_bits, atlas_generation, ctx_uid)));
}

#[cfg(test)]
pub fn reset_atlas_next_pass(ctx: &egui::Context) {
    ctx.all_styles_mut(|style| {
        style.visuals.text_options.font_hinting = !style.visuals.text_options.font_hinting;
    });
}

/// Captures per-frame metrics and returns a guard enabling lock-free reads for the duration of the pass.
pub fn begin_frame_guard(ctx: &egui::Context) -> FrameMetricsGuard {
    begin_frame(ctx);
    IN_ACTIVE_FRAME.with(|f| f.set(true));
    FrameMetricsGuard
}

/// Returns `(ppp_bits, atlas_generation)` from the active frame or queries `ctx`.
#[inline]
pub fn frame_render_metrics(ctx: &egui::Context) -> (u32, u32) {
    if !IN_ACTIVE_FRAME.with(std::cell::Cell::get) {
        begin_frame(ctx);
    }
    let (ppp_bits, generation, _) = FRAME_RENDER_METRICS.with(std::cell::Cell::get);
    (ppp_bits, generation)
}

#[inline]
pub fn frame_ctx_uid() -> u64 {
    FRAME_RENDER_METRICS.with(std::cell::Cell::get).2
}

#[inline]
fn frame_ppp_and_ctx_uid(ctx: &egui::Context) -> (f32, u64) {
    if IN_ACTIVE_FRAME.with(std::cell::Cell::get) {
        let (ppp_bits, _, ctx_uid) = FRAME_RENDER_METRICS.with(std::cell::Cell::get);
        return (f32::from_bits(ppp_bits), ctx_uid);
    }
    let (ppp_bits, _) = frame_render_metrics(ctx);
    let (_, _, ctx_uid) = FRAME_RENDER_METRICS.with(std::cell::Cell::get);
    (f32::from_bits(ppp_bits), ctx_uid)
}

/// Paints an icon on whole pixels. Even sizes stay sharp inside even-sized controls. All icons
/// share one GPU sprite atlas, so they batch into one `TextureId`.
pub fn paint_icon(ui: &Ui, icon: Icon, center: Pos2, size: f32, tint: Color32) {
    if paint_classic_icon(ui.painter(), icon, center, size, tint) {
        return;
    }
    let size = icon_px(size);
    let (ppp, ctx_uid) = frame_ppp_and_ctx_uid(ui.ctx());
    let rect = snapped_square_ppp(ppp, center, size);
    if let Some(entry) = crate::icon_atlas::icon_entry(ui.ctx(), ctx_uid, icon, size, ppp) {
        ui.painter().image(entry.tex_id, rect, entry.uv, tint);
        return;
    }
    icon.image(tint, size).paint_at(ui, rect);
}

/// Paints the drawing that the Windows 2000 theme has for an icon. Returns whether it has one.
fn paint_classic_icon(painter: &egui::Painter, icon: Icon, center: Pos2, size: f32, tint: Color32) -> bool {
    if !win2k::is_active() {
        return false;
    }
    match win2k::drawing_in(icon, tint) {
        Drawing::Art(art) => paint_win2k_icon(painter, art, center, size, tint.a()),
        Drawing::Glyph(glyph) => win2k::paint_glyph(painter, glyph, center, tint),
        Drawing::Tinted => return false,
    }
    true
}

/// The chevron of an [`egui::CollapsingHeader`], as on all other rows that fold.
pub fn fold_icon(p: &Palette) -> impl FnOnce(&mut Ui, f32, &Response) + 'static {
    let tint = p.foreground_muted;
    move |ui, openness, response| {
        let icon = if openness < 0.5 { Icon::ChevronRight } else { Icon::ChevronDown };
        paint_icon(ui, icon, response.rect.center(), 14.0, tint);
    }
}

/// Paints an icon directly onto `painter` (for overlay layers without an [`Ui`]).
pub fn paint_icon_at(
    ctx: &egui::Context,
    painter: &egui::Painter,
    icon: Icon,
    center: Pos2,
    size: f32,
    tint: Color32,
) {
    if paint_classic_icon(painter, icon, center, size, tint) {
        return;
    }
    let size = icon_px(size);
    let (ppp, ctx_uid) = frame_ppp_and_ctx_uid(ctx);
    let rect = snapped_square_ppp(ppp, center, size);
    if let Some(entry) = crate::icon_atlas::icon_entry(ctx, ctx_uid, icon, size, ppp) {
        painter.image(entry.tex_id, rect, entry.uv, tint);
    }
}

/// Paints an icon of the Windows 2000 theme on whole pixels, close to `size`.
pub fn paint_win2k_icon(painter: &egui::Painter, icon: Win2kIcon, center: Pos2, size: f32, alpha: u8) {
    let ctx = painter.ctx();
    let (ppp, ctx_uid) = frame_ppp_and_ctx_uid(ctx);
    let size = Win2kIcon::size(size, ppp);
    if let Some(entry) = crate::icon_atlas::win2k_icon_entry(ctx, ctx_uid, icon, size, ppp) {
        let rect = snapped_square_ppp(ppp, center, size);
        painter.image(entry.tex_id, rect, entry.uv, Color32::from_white_alpha(alpha));
    }
}

/// Paints a file-type icon in its own colours, optionally dimmed with `alpha`.
pub fn paint_file_icon_alpha(ui: &Ui, icon: FileIcon, center: Pos2, size: f32, alpha: u8) {
    if win2k::is_active() {
        return paint_win2k_icon(ui.painter(), win2k::file_drawing(icon), center, size, alpha);
    }
    let size = icon_px(size);
    let (ppp, ctx_uid) = frame_ppp_and_ctx_uid(ui.ctx());
    let rect = snapped_square_ppp(ppp, center, size);
    let under = match (ui.visuals().dark_mode, super::glass::is_active()) {
        (false, _) => Under::Light,
        (true, false) => Under::Dark,
        (true, true) => Under::Glass,
    };
    let tint = Color32::from_white_alpha(alpha);
    if let Some(entry) = crate::icon_atlas::file_icon_entry(ui.ctx(), ctx_uid, icon, under, size, ppp)
    {
        ui.painter().image(entry.tex_id, rect, entry.uv, tint);
        return;
    }
    icon.image_on(under, size).tint(tint).paint_at(ui, rect);
}

/// Paints a file-type icon in its own colours, moved away from the surface where they are close to it.
pub fn paint_file_icon(ui: &Ui, icon: FileIcon, center: Pos2, size: f32) {
    paint_file_icon_alpha(ui, icon, center, size, 255);
}

/// Paints a provider or model brand mark in its own colours, darkened on light themes.
pub fn paint_brand_icon(ui: &Ui, icon: BrandIcon, center: Pos2, size: f32) {
    if win2k::is_active() {
        return paint_win2k_icon(ui.painter(), win2k::brand_drawing(icon), center, size, 255);
    }
    let size = icon_px(size);
    let (ppp, ctx_uid) = frame_ppp_and_ctx_uid(ui.ctx());
    let rect = snapped_square_ppp(ppp, center, size);
    let dark = ui.visuals().dark_mode;
    if let Some(entry) = crate::icon_atlas::brand_icon_entry(ui.ctx(), ctx_uid, icon, dark, size, ppp)
    {
        ui.painter().image(entry.tex_id, rect, entry.uv, Color32::WHITE);
        return;
    }
    icon.image_on(dark, size).paint_at(ui, rect);
}

/// Paints the brand mark of a provider, or its icon if it has none.
pub fn paint_provider(ui: &Ui, p: &Palette, provider: &str, center: Pos2, size: f32) {
    match BrandIcon::for_provider(provider) {
        Some(brand) => paint_brand_icon(ui, brand, center, size),
        None => paint_icon(ui, Icon::for_provider(provider), center, size, p.foreground_muted),
    }
}

/// Paints a project's image, or its initial on its identity colour.
pub fn paint_project_icon(
    ui: &Ui,
    center: Pos2,
    size: f32,
    image: Option<&(String, Arc<[u8]>)>,
    fallback: (Color32, char),
) {
    let size = icon_px(size);
    let rect = snapped_square(ui, center, size);
    let radius = CornerRadius::same((size * 0.22).round() as u8);
    if let Some((uri, bytes)) = image {
        egui::Image::from_bytes(
            std::borrow::Cow::Owned(uri.clone()),
            egui::load::Bytes::Shared(Arc::clone(bytes)),
        )
        .corner_radius(radius)
        .paint_at(ui, rect);
        return;
    }
    if win2k::is_active() {
        return paint_win2k_icon(ui.painter(), Win2kIcon::Folder, center, size, 255);
    }
    let (fill, initial) = fallback;
    let fill = if high_contrast::is_active() { high_contrast::under_white(fill) } else { fill };
    let fill = if eink::is_active() { eink::grey(fill) } else { fill };
    ui.painter().rect_filled(rect, radius, fill);
    let mut buf = [0u8; 4];
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        initial.encode_utf8(&mut buf),
        Weight::SemiBold.font_id((size * 0.6).round()),
        Color32::WHITE,
    );
}

/// Paints an agent's status: a rotating arc while running, a ringed amber dot for a pending
/// permission, and a plain dot for error, attention, and idle. Without colours and in the High Contrast
/// themes those are a cross, bars for a rate limit, a dot, and a small ring.
pub fn paint_status_indicator(
    painter: &egui::Painter,
    center: Pos2,
    status: AgentStatus,
    p: &Palette,
    anim_time: f64,
) {
    if p.win2k {
        let icon = match status {
            AgentStatus::NeedsInput => Win2kIcon::Question,
            AgentStatus::Running => {
                return paint_spinner(painter, center, 5.0, p.dot_running, anim_time);
            }
            AgentStatus::Failed => Win2kIcon::Error,
            AgentStatus::RateLimited => Win2kIcon::Warning,
            AgentStatus::Unread => Win2kIcon::Mail,
            AgentStatus::Idle => Win2kIcon::Text,
        };
        return paint_win2k_icon(painter, icon, center, 16.0, 255);
    }
    let is_gray = p.has_shaped_states();
    let has_shapes = is_gray || p.high_contrast;
    let ink = |hue: Color32, gray: Color32| if is_gray { gray } else { hue };
    match status {
        AgentStatus::NeedsInput => {
            painter.circle_filled(center, 3.5, p.dot_warning);
            painter.circle_stroke(
                center,
                5.5,
                Stroke::new(1.0, p.dot_warning.gamma_multiply(0.55)),
            );
        }
        AgentStatus::Running => paint_spinner(painter, center, 5.0, p.dot_running, anim_time),
        AgentStatus::Failed if has_shapes => {
            let stroke = Stroke::new(1.75, ink(p.dot_danger, p.foreground));
            for reach in [Vec2::splat(3.0), Vec2::new(3.0, -3.0)] {
                painter.line_segment([center - reach, center + reach], stroke);
            }
        }
        AgentStatus::RateLimited if has_shapes => {
            for x in [-2.0, 2.0] {
                let bar = Rect::from_center_size(center + Vec2::new(x, 0.0), Vec2::new(2.0, 7.0));
                painter.rect_filled(bar, CornerRadius::ZERO, ink(p.dot_rate_limit, p.foreground));
            }
        }
        AgentStatus::Idle if has_shapes => {
            painter.circle_stroke(center, 2.5, Stroke::new(1.0, ink(p.dot_idle, p.foreground_muted)));
        }
        AgentStatus::Failed => {
            painter.circle_filled(center, 3.5, p.dot_danger);
        }
        AgentStatus::RateLimited => {
            painter.circle_filled(center, 3.5, p.dot_rate_limit);
        }
        AgentStatus::Unread => {
            painter.circle_filled(center, 3.5, p.dot_success);
        }
        AgentStatus::Idle => {
            painter.circle_filled(center, 3.0, p.dot_idle);
        }
    }
}

/// A state as a dot of 5 points, for a row of them. Where a color alone is not enough, a failure is a cross, and
/// what waits for an answer is a ring.
pub fn paint_status_pip(painter: &egui::Painter, center: Pos2, status: AgentStatus, p: &Palette, color: Color32) {
    let has_shapes = p.has_shaped_states() || p.high_contrast;
    let ink = if p.has_shaped_states() { p.foreground } else { color };
    match status {
        AgentStatus::Failed if has_shapes => {
            for reach in [Vec2::splat(2.0), Vec2::new(2.0, -2.0)] {
                painter.line_segment([center - reach, center + reach], Stroke::new(1.5, ink));
            }
        }
        AgentStatus::NeedsInput if has_shapes => {
            painter.circle_stroke(center, 2.0, Stroke::new(1.0, ink));
        }
        _ => {
            painter.circle_filled(center, 2.5, color);
        }
    }
}

/// The status indicator over the corner of an icon, set off from it by a ring in the colour of
/// the row behind.
pub fn paint_status_badge(
    painter: &egui::Painter,
    center: Pos2,
    status: AgentStatus,
    p: &Palette,
    behind: Color32,
    anim_time: f64,
) {
    painter.circle_filled(center, 6.0, behind);
    if status == AgentStatus::Running {
        paint_spinner(painter, center, 3.75, p.dot_running, anim_time);
    } else if p.win2k {
        let dot = match status {
            AgentStatus::NeedsInput => p.dot_warning,
            AgentStatus::Failed => p.dot_danger,
            AgentStatus::RateLimited => p.dot_rate_limit,
            AgentStatus::Unread => p.dot_success,
            _ => p.dot_idle,
        };
        painter.circle(center, 3.5, dot, (1.0, Color32::BLACK));
    } else {
        paint_status_indicator(painter, center, status, p, anim_time);
    }
}

thread_local! {
    /// Whether this frame shows something that looks different in the next one.
    static ANIMATED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub fn until_next_second() -> std::time::Duration {
    let past = jiff::Timestamp::now().subsec_nanosecond().unsigned_abs();
    std::time::Duration::from_secs(1).saturating_sub(std::time::Duration::from_nanos(past.into()))
}

/// Asks for frames at the pace of [`motion::next_frame`].
pub fn keep_animated() {
    ANIMATED.set(!motion::is_calm());
}

/// Whether a spinner or a shimmer was in view since the last call.
pub fn take_animated() -> bool {
    ANIMATED.take()
}

/// A faint ring with a rotating arc. Every spinner shares one clock, so they stay in phase.
pub fn paint_spinner(
    painter: &egui::Painter,
    center: Pos2,
    radius: f32,
    color: Color32,
    anim_time: f64,
) {
    if !motion::effect(Effect::StatusMotion) {
        paint_waiting_ring(painter, center, radius, color);
        return;
    }
    let area = Rect::from_center_size(center, Vec2::splat(2.0 * radius + 4.0));
    painter.circle_stroke(center, radius, Stroke::new(1.5, color.gamma_multiply(0.25)));
    let spinner = pane::Spinner { center, radius, color };
    pane::spinner(painter, area, anim_time, spinner, move |painter, time| {
        let mut arc = (*spinner_arc(painter.ctx(), radius, color, time)).clone();
        arc.translate(center.to_vec2());
        let idx = painter.add(arc);
        if !motion::is_calm() {
            crate::render_cache::record_spinner_arc(painter, idx, center, radius, color);
        }
    });
}

/// The still ring of eight dashes that stands for waiting.
pub fn paint_waiting_ring(painter: &egui::Painter, center: Pos2, radius: f32, color: Color32) {
    const DASH: f32 = std::f32::consts::TAU / 16.0;
    for dash in 0..8_u8 {
        // A dash is centred on the top, which keeps the ring symmetric.
        let middle = f32::from(dash) * 2.0 * DASH;
        let points = [-0.5, -0.17, 0.17, 0.5].map(|at| center + radius * Vec2::angled(middle + at * DASH));
        painter.line(points.to_vec(), Stroke::new(1.5, color));
    }
}

/// The arc of a spinner at `anim_time` around the origin. Spinners that look the same share the work
/// in a frame.
pub fn spinner_arc(ctx: &egui::Context, radius: f32, color: Color32, anim_time: f64) -> Arc<egui::Mesh> {
    const MAX_ARCS: usize = 64;
    type Look = (u32, Color32, u32, bool, u32);
    thread_local! {
        static ARCS: std::cell::RefCell<(f64, Vec<(Look, Arc<egui::Mesh>)>)> = const { std::cell::RefCell::new((0.0, Vec::new())) };
    }
    let scale = ctx.pixels_per_point().to_bits();
    let (feathering, feathering_size) =
        ctx.tessellation_options(|o| (o.feathering, o.feathering_size_in_pixels.to_bits()));
    ARCS.with_borrow_mut(|(time, arcs)| {
        // Kept parts add how far their clock is ahead of the frame, which rounds differently.
        if (*time - anim_time).abs() > 1e-6 {
            *time = anim_time;
            arcs.clear();
        }
        let look = (radius.to_bits(), color, scale, feathering, feathering_size);
        if let Some((_, arc)) = arcs.iter().find(|(of, _)| *of == look) {
            return Arc::clone(arc);
        }
        #[cfg(test)]
        SPINNER_ARCS_MADE.set(SPINNER_ARCS_MADE.get() + 1);
        let arc = Arc::new(tessellated(ctx, spinner_line(radius, color, *time)));
        if arcs.len() >= MAX_ARCS {
            arcs.remove(0);
        }
        arcs.push((look, Arc::clone(&arc)));
        arc
    })
}

#[cfg(test)]
thread_local! {
    static SPINNER_ARCS_MADE: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// The triangles of a shape without text and circles.
pub fn tessellated(ctx: &egui::Context, shape: egui::Shape) -> egui::Mesh {
    let mut mesh = egui::Mesh::default();
    let options = ctx.tessellation_options(|options| *options);
    egui::epaint::Tessellator::new(ctx.pixels_per_point(), options, [1, 1], Vec::new()).tessellate_shape(shape, &mut mesh);
    mesh
}

fn spinner_line(radius: f32, color: Color32, anim_time: f64) -> egui::Shape {
    const STEPS: usize = 16;
    let start = (anim_time * 1.1 * f64::from(TAU)) as f32;
    let points = (0..=STEPS)
        .map(|i| {
            let angle = start + TAU * 0.32 * (i as f32 / STEPS as f32);
            (radius * Vec2::angled(angle)).to_pos2()
        })
        .collect();
    egui::Shape::line(points, Stroke::new(1.5, color))
}

/// A square button that shows only an icon.
#[must_use]
pub struct IconButton<'a> {
    icon: Icon,
    tooltip: &'a str,
    tooltip_palette: Option<&'a Palette>,
    shortcut: Option<&'a str>,
    size: f32,
    icon_size: f32,
    active: bool,
    accent: bool,
    warning: bool,
    pulse: bool,
    danger: bool,
    strong: bool,
}

impl<'a> IconButton<'a> {
    pub const fn new(icon: Icon, tooltip: &'a str) -> Self {
        Self {
            icon,
            tooltip,
            tooltip_palette: None,
            shortcut: None,
            size: 28.0,
            icon_size: 16.0,
            active: false,
            accent: false,
            warning: false,
            pulse: false,
            danger: false,
            strong: false,
        }
    }

    /// Theme palette for tooltips on custom-colored buttons.
    pub const fn tooltip_palette(mut self, p: &'a Palette) -> Self {
        self.tooltip_palette = Some(p);
        self
    }

    /// ` or ` separates keys that do the same.
    pub const fn shortcut(mut self, keys: &'a str) -> Self {
        self.shortcut = Some(keys);
        self
    }

    pub const fn active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }

    /// 24 pt button, 14 pt icon (panel rows/toolbars).
    pub const fn small(mut self) -> Self {
        self.size = 24.0;
        self.icon_size = 14.0;
        self
    }

    /// An 18 pt button with a 12 pt icon, for closing a tab or clearing a field.
    pub const fn tiny(mut self) -> Self {
        self.size = 18.0;
        self.icon_size = 12.0;
        self
    }

    /// Fills the button in the accent colour, for something that waits for a click.
    pub const fn accent(mut self, accent: bool) -> Self {
        self.accent = accent;
        self
    }

    /// Warning fill for active risky mode.
    pub const fn warning(mut self, warning: bool) -> Self {
        self.warning = warning;
        self
    }

    /// Pulses the button's fill and icon tint continuously while active.
    pub const fn pulse(mut self, pulse: bool) -> Self {
        self.pulse = pulse;
        self
    }

    /// 14 pt icon in standard-size button.
    pub const fn small_icon(mut self) -> Self {
        self.icon_size = 14.0;
        self
    }

    pub const fn strong(mut self) -> Self {
        self.strong = true;
        self
    }

    /// Tints the icon red on hover.
    pub const fn danger(mut self) -> Self {
        self.danger = true;
        self
    }

    pub fn show(self, ui: &mut Ui, p: &Palette) -> Response {
        let (rect, resp) = ui.allocate_exact_size(Vec2::splat(self.size), Sense::click());
        self.paint(ui, p, rect, resp)
    }

    pub fn show_draggable(self, ui: &mut Ui, p: &Palette) -> Response {
        let (rect, resp) = ui.allocate_exact_size(Vec2::splat(self.size), Sense::click_and_drag());
        self.paint(ui, p, rect, resp)
    }

    /// Paints and senses the button at `center` without taking layout space.
    pub fn show_at(self, ui: &Ui, p: &Palette, center: Pos2, id: Id) -> Response {
        let rect = snapped_square(ui, center, self.size);
        let resp = ui.interact(rect, id, Sense::click());
        self.paint(ui, p, rect, resp)
    }

    fn paint(self, ui: &Ui, p: &Palette, rect: Rect, resp: Response) -> Response {
        crate::render_cache::record_widget(&resp);
        if !self.tooltip.is_empty() {
            crate::render_cache::record_tooltip_rect(rect);
        }
        let hot = resp.hovered() || resp.has_focus();
        if p.win2k {
            let held = resp.is_pointer_button_down_on() && resp.hovered();
            let latched = self.active || self.accent || self.warning;
            paint_tool_button(ui, rect, hot, held, latched);
            let shift = if held || latched { win2k::line(ui.pixels_per_point()) } else { 0.0 };
            let center = rect.center() + Vec2::splat(shift);
            let tint = if hot || held || latched { p.on_own_surface().foreground } else { p.foreground };
            paint_icon(ui, self.icon, center, self.icon_size, tint);
            if resp.has_focus() {
                win2k::paint_focus(ui.painter(), rect.shrink(2.0), Color32::BLACK);
            }
            resp.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), self.tooltip));
            return tooltip(resp, self.tooltip_palette.unwrap_or(p), self.tooltip, self.shortcut);
        }
        if p.macos9 {
            let latched = self.active || self.accent || self.warning;
            let tint = if hot || latched {
                macos9::button(ui.painter(), rect, &resp, false, latched)
            } else { p.foreground };
            paint_icon(ui, self.icon, rect.center(), self.icon_size, tint);
            resp.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), self.tooltip));
            return tooltip(resp, self.tooltip_palette.unwrap_or(p), self.tooltip, self.shortcut);
        }
        if p.nextstep {
            let latched = self.active || self.accent || self.warning;
            if hot || latched {
                nextstep::button(ui.painter(), rect, &resp, false, latched);
            }
            paint_icon(ui, self.icon, rect.center(), self.icon_size, p.foreground);
            resp.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), self.tooltip));
            return tooltip(resp, self.tooltip_palette.unwrap_or(p), self.tooltip, self.shortcut);
        }
        if p.winxp {
            let held = resp.is_pointer_button_down_on() && resp.hovered();
            let latched = self.active || self.accent || self.warning;
            winxp::paint_button(
                ui.painter(),
                rect,
                XpButtonKind::Toolbar,
                resp.hovered(),
                held,
                resp.has_focus(),
                latched,
            );
            let shift = if held || latched { winxp::line(ui.pixels_per_point()) } else { 0.0 };
            let center = rect.center() + Vec2::splat(shift);
            let own = p.on_own_surface();
            let tint = if self.danger && hot {
                own.status_danger
            } else if self.warning {
                own.status_warning
            } else if self.accent {
                own.accent_bright
            } else if hot || held || latched {
                own.foreground
            } else if self.strong {
                p.foreground
            } else {
                p.foreground_muted
            };
            paint_icon(ui, self.icon, center, self.icon_size, tint);
            resp.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), self.tooltip));
            return tooltip(resp, self.tooltip_palette.unwrap_or(p), self.tooltip, self.shortcut);
        }
        let radius = if self.size < 20.0 { 4 } else { 6 };
        let pulses = self.pulse && self.warning && motion::effect(Effect::StatusMotion);
        let time = ui.input(|i| i.time);
        if pulses {
            crate::render_cache::mark_unbaked();
            let (color, alpha) = (p.dot_warning, if hot { (0.20, 0.22) } else { (0.08, 0.26) });
            pane::moving(ui.painter(), rect.expand(1.0), time, move |painter, time| {
                let phase = pulse_phase(time);
                let corners = CornerRadius::same(radius);
                painter.rect_filled(rect, corners, color.gamma_multiply(alpha.0 + alpha.1 * phase));
                let ring = Stroke::new(1.0, color.gamma_multiply(0.15 + 0.45 * phase));
                painter.rect_stroke(rect, corners, ring, StrokeKind::Inside);
            });
        } else if self.active || self.accent || self.warning {
            let fill = if self.warning {
                p.dot_warning.gamma_multiply(if hot { 0.3 } else { 0.18 })
            } else if self.accent {
                p.accent_bright.gamma_multiply(0.18 + 0.12 * motion::hover(resp.id, hot))
            } else {
                selected_fill(p)
            };
            paint_latched(ui.painter(), p, rect, radius, fill);
        } else {
            paint_hover(ui, p, resp.id, rect, CornerRadius::same(radius), hot);
        }
        paint_focus_ring(ui, p, rect, &resp);
        if p.high_contrast && !ui.is_enabled() {
            high_contrast::paint_unavailable(ui.painter(), p, rect);
        }
        let tint = if self.danger && hot {
            p.status_danger
        } else if self.warning {
            p.status_warning
        } else if self.accent {
            p.accent_bright
        } else if self.active || hot || self.strong {
            p.foreground
        } else {
            p.foreground_muted
        };
        motion::pressable(ui, &resp, || {
            if !pulses || self.danger && hot {
                paint_icon(ui, self.icon, rect.center(), self.icon_size, tint);
                return;
            }
            let dim = p.status_warning.gamma_multiply(0.5);
            let bright = if p.dark { p.dot_warning.lerp_to_gamma(p.foreground, 0.3) } else { p.dot_warning };
            let (icon, size) = (self.icon, self.icon_size);
            pane::moving(ui.painter(), rect, time, move |painter, time| {
                let tint = dim.lerp_to_gamma(bright, pulse_phase(time));
                paint_icon_at(painter.ctx(), painter, icon, rect.center(), size, tint);
            });
        });
        resp.widget_info(|| {
            WidgetInfo::labeled(Role::Button, ui.is_enabled(), self.tooltip)
        });
        tooltip(resp, self.tooltip_palette.unwrap_or(p), self.tooltip, self.shortcut)
    }
}

/// Paints a button of a Windows 2000 toolbar: flat, raised under the pointer, sunken while it is
/// held, and dithered while it is latched.
pub fn paint_tool_button(ui: &Ui, rect: Rect, hot: bool, held: bool, latched: bool) {
    let edge = if held || latched {
        Edge::SunkenThin
    } else if hot {
        Edge::RaisedThin
    } else {
        return;
    };
    win2k::paint_bevel(ui.painter(), rect, win2k::FACE, edge);
    if latched && !held && !hot {
        let inside = rect.shrink(win2k::line(ui.pixels_per_point()));
        win2k::paint_dither(ui.painter(), inside, win2k::HILIGHT);
    }
}

/// The `fill` of a button that is on, outside the Windows 2000 theme.
pub(super) fn paint_latched(painter: &egui::Painter, p: &Palette, rect: Rect, radius: u8, fill: Color32) {
    if let Some(g) = p.glass {
        let style = super::glass::GlassStyle::Pill;
        super::glass::paint_glass_control(painter, rect, f32::from(radius), p, g, style, fill, 1.0);
    } else {
        painter.rect_filled(rect, CornerRadius::same(radius), fill);
    }
}

/// A button with text that stays pressed while it is on, as high as a small [`IconButton`] and
/// painted like it.
pub fn tool_chip(ui: &mut Ui, p: &Palette, icon: Option<Icon>, label: &str, on: bool, tip: &str) -> Response {
    let font = ui_font(Weight::Medium, 12.0);
    let galley = cached_no_wrap_galley(ui.painter(), label, font, Color32::PLACEHOLDER);
    let mark = if icon.is_some() { 19.0 } else { 0.0 };
    let size = Vec2::new((galley.size().x + mark + 16.0).ceil(), ui_row(24.0));
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    crate::render_cache::record_widget(&resp);
    let hot = resp.hovered() || resp.has_focus();
    let mut color = if on || hot { p.foreground } else { p.foreground_muted };
    let mut inside = rect;
    if p.win2k {
        let held = resp.is_pointer_button_down_on() && resp.hovered();
        paint_tool_button(ui, rect, hot, held, on);
        if hot || held || on {
            color = p.on_own_surface().foreground;
        }
        if held || on {
            inside = rect.translate(Vec2::splat(win2k::line(ui.pixels_per_point())));
        }
        if resp.has_focus() {
            win2k::paint_focus(ui.painter(), rect.shrink(2.0), Color32::BLACK);
        }
    } else if p.macos9 {
        if hot || on {
            color = macos9::button(ui.painter(), rect, &resp, false, on);
        }
    } else if p.nextstep {
        if hot || on {
            nextstep::button(ui.painter(), rect, &resp, false, on);
        }
    } else if p.winxp {
        let held = resp.is_pointer_button_down_on() && resp.hovered();
        winxp::paint_button(
            ui.painter(),
            rect,
            XpButtonKind::Toolbar,
            resp.hovered(),
            held,
            resp.has_focus(),
            on,
        );
        if hot || held || on {
            color = p.on_own_surface().foreground;
        }
        if held || on {
            inside = rect.translate(Vec2::splat(winxp::line(ui.pixels_per_point())));
        }
    } else {
        if on {
            paint_latched(ui.painter(), p, rect, 6, selected_fill(p));
        } else {
            paint_hover(ui, p, resp.id, rect, CornerRadius::same(6), hot);
        }
        paint_focus_ring(ui, p, rect, &resp);
        if p.high_contrast && !ui.is_enabled() {
            high_contrast::paint_unavailable(ui.painter(), p, rect);
        }
    }
    if let Some(icon) = icon {
        paint_icon(ui, icon, Pos2::new(inside.left() + 15.0, inside.center().y), 14.0, color);
    }
    let at = Pos2::new(inside.left() + 8.0 + mark, row_galley_top(ui.painter(), inside.center().y, &galley));
    ui.painter().galley(at, galley, color);
    resp.widget_info(|| WidgetInfo::selected(Role::Button, ui.is_enabled(), on, label));
    tooltip(resp, p, tip, None)
}

/// Whether a click stands alone. A button that confirms can appear under the pointer, where the rest of
/// a double or triple click is no answer.
pub fn clicked_alone(resp: &Response) -> bool {
    resp.clicked() && !resp.double_clicked() && !resp.triple_clicked()
}

/// Asks at the right end of a row before something is removed. Returns the answer once there is one.
/// Escape keeps it, see [`open_question`].
pub fn confirm_removal(ui: &mut Ui, p: &Palette, remove: &str) -> Option<bool> {
    ui.spacing_mut().item_spacing.x = 6.0;
    let remove_resp = TextButton::new(ButtonKind::Danger, remove).show(ui, p);
    let keep = TextButton::new(ButtonKind::Secondary, "Keep").show(ui, p);
    let seen_key = keep.id.with("confirm_removal_seen_pass");
    let pass = ui.ctx().cumulative_pass_nr();
    let just_opened = ui
        .data(|d| d.get_temp::<u64>(seen_key))
        .is_none_or(|prev| pass.saturating_sub(prev) > 2);
    if just_opened {
        keep.request_focus();
        ui.ctx().request_repaint();
    }
    let remove = clicked_alone(&remove_resp);
    let is_kept = ui.data_mut(|d| {
        d.insert_temp(egui::Id::unique("open_question"), keep.id);
        let kept = egui::Id::unique("kept_question");
        let is_kept = d.get_temp(kept) == Some(keep.id);
        if is_kept {
            d.remove::<egui::Id>(kept);
        }
        is_kept
    });
    let escaped = (keep.has_focus() || remove_resp.has_focus())
        && !egui::Popup::is_any_open(ui.ctx())
        && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
    let answer = (remove || keep.clicked() || is_kept || escaped).then_some(remove);
    if answer.is_some() {
        ui.data_mut(|d| d.remove::<u64>(seen_key));
    } else {
        ui.data_mut(|d| d.insert_temp(seen_key, pass));
    }
    answer
}

/// The last question of [`confirm_removal`] while it is on the screen.
pub fn open_question(ctx: &egui::Context) -> Option<egui::Id> {
    let keep = ctx.data(|d| d.get_temp(egui::Id::unique("open_question")))?;
    ctx.read_response(keep).map(|_| keep)
}

/// Answers a question from [`open_question`] like its "Keep" button.
pub fn keep_question(ctx: &egui::Context, question: egui::Id) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::unique("kept_question"), question));
}

/// The fill of an active button or a selected row on any surface. What is on such a row takes
/// its colours from [`Palette::on_selection`].
pub fn selected_fill(p: &Palette) -> Color32 {
    if p.macos9 || p.nextstep {
        return p.surface_selected;
    }
    if p.win2k {
        return win2k::SELECTION;
    }
    if p.winxp {
        return winxp::SELECTION;
    }
    if p.high_contrast {
        return p.surface_selected;
    }
    if p.has_two_accents() && p.glass.is_none() {
        return p.accent_tint(0.13);
    }
    p.foreground.gamma_multiply(if p.dark { 0.085 } else { 0.11 })
}

/// Paints `fill` behind a selected row, in the glass themes as the pill that the sidebar has.
pub fn paint_selection(painter: &egui::Painter, p: &Palette, rect: Rect, radius: u8, fill: Color32) {
    let Some(g) = p.glass else {
        painter.rect_filled(rect, if p.macos9 { 0 } else { radius }, fill);
        return;
    };
    // Light glass takes the color of the fill, and the channels of a translucent one are dark.
    let fill = if p.dark { fill } else { p.surface1.blend(fill) };
    painter.add(super::glass::glass_pill_shape(rect, f32::from(radius), fill, g));
}

/// Whether the pointer is in `rect`. The edge between two rows that touch belongs to the later one,
/// so that only one of them reacts.
pub fn pointer_in(ui: &Ui, rect: Rect) -> bool {
    pane::zone(rect);
    ui.rect_contains_pointer(rect)
        && ui
            .ctx()
            .pointer_hover_pos()
            .is_some_and(|at| at.x < rect.right() && at.y < rect.bottom())
}

/// A translucent wash that reads as hover on any surface, sidebar and menus included.
pub fn hover_fill(p: &Palette) -> Color32 {
    if p.high_contrast {
        return p.surface_hover;
    }
    p.foreground.gamma_multiply(if p.dark { 0.045 } else { 0.06 })
}

/// Tells the fades of scroll areas inside a `Ui` which `fill` was painted behind it. A
/// [`egui::Frame`] with a fill does this by itself.
pub fn painted_fill(fill: Color32) -> egui::UiStackInfo {
    egui::UiStackInfo::new(egui::UiKind::Frame).with_frame(egui::Frame::new().fill(fill))
}

/// Paints the fade of a scroll area at the edge of `view` where `direction` starts. `hidden` is
/// how far the content goes on past it, `fill` what is painted behind it.
pub fn paint_edge_fade(ui: &Ui, view: Rect, direction: egui::Direction, hidden: f32, fill: Color32) {
    let egui::style::ScrollFadeStyle { strength, size } = ui.spacing().scroll.fade;
    let shown = (hidden / size).clamp(0.0, 1.0) * strength;
    if shown == 0.0 {
        return;
    }
    let edge = match direction {
        egui::Direction::LeftToRight => view.with_max_x(view.left() + size),
        egui::Direction::RightToLeft => view.with_min_x(view.right() - size),
        egui::Direction::TopDown => view.with_max_y(view.top() + size),
        egui::Direction::BottomUp => view.with_min_y(view.bottom() - size),
    };
    let colors = [fill.gamma_multiply(shown), Color32::TRANSPARENT];
    ui.painter().add(egui::Shape::gradient_rect(edge, direction, colors));
}

/// `rect` with the room it needs above and below to be clear of the fades of its scroll area.
pub fn clear_of_fades(ui: &Ui, rect: Rect) -> Rect {
    let egui::style::ScrollFadeStyle { strength, size } = ui.spacing().scroll.fade;
    rect.expand2(Vec2::new(0.0, if strength > 0.0 { size } else { 0.0 }))
}

/// Scrolls a row of a list to where all of it is readable.
pub fn scroll_into_view(ui: &Ui, row: Rect) {
    ui.scroll_to_rect(clear_of_fades(ui, row), None);
}

/// Fades horizontal `text` overflow at `view` edges against background `fill`.
pub fn paint_text_fades(ui: &Ui, view: Rect, text: Rangef, fill: Color32) {
    let fill = ui.stack().bg_color().blend(fill);
    let before = (view.left() - text.min).min(text.span());
    paint_edge_fade(ui, view, egui::Direction::LeftToRight, before, fill);
    paint_edge_fade(ui, view, egui::Direction::RightToLeft, text.max - view.right(), fill);
}

/// Shows `area` with fades above and below only, for rows with a fill or a gutter that reaches the
/// sides. Their text gets [`paint_text_fades`].
pub fn show_with_end_fades<R>(
    ui: &mut Ui,
    area: egui::ScrollArea,
    content: impl FnOnce(&mut Ui, Rect) -> R,
) -> egui::scroll_area::ScrollAreaOutput<R> {
    let view = ui.available_rect_before_wrap();
    let strength = std::mem::take(&mut ui.spacing_mut().scroll.fade.strength);
    let output = area.show_viewport(ui, |ui, viewport| {
        ui.spacing_mut().scroll.fade.strength = strength;
        let inner = content(ui, viewport);
        let fill = ui.stack().bg_color();
        let below = ui.min_rect().height() - viewport.bottom();
        paint_edge_fade(ui, view, egui::Direction::TopDown, viewport.top(), fill);
        paint_edge_fade(ui, view, egui::Direction::BottomUp, below, fill);
        inner
    });
    ui.spacing_mut().scroll.fade.strength = strength;
    output
}

/// Column width for diff `+`/`-` sign.
pub fn diff_sign_width(font_size: f32) -> f32 {
    (font_size * 4.0 / 3.0).round()
}

/// The resting fill of neutral badges, meter tracks and disabled buttons on any surface.
pub fn neutral_fill(p: &Palette) -> Color32 {
    if p.high_contrast {
        return high_contrast::neutral(p);
    }
    p.foreground.gamma_multiply(if p.dark { 0.07 } else { 0.06 })
}

pub fn paint_focus_ring(ui: &Ui, p: &Palette, rect: Rect, resp: &Response) {
    if resp.has_focus() {
        let radius = if p.macos9 {
            CornerRadius::same(macos9::RADIUS)
        } else if p.winxp {
            CornerRadius::same(3)
        } else {
            CONTROL_RADIUS
        };
        ui.painter().rect_stroke(
            rect,
            radius,
            Stroke::new(1.0, p.border_focus),
            StrokeKind::Inside,
        );
    }
}

/// Names a hand-painted button for screen readers and frames it while it has the keyboard focus.
pub fn name_button(ui: &Ui, p: &Palette, resp: &Response, name: &str) {
    paint_focus_ring(ui, p, resp.rect, resp);
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), name));
}

/// Space inside a tooltip, on top of the margin every popup has.
pub const TOOLTIP_PAD: egui::Margin = egui::Margin::symmetric(4, 0);

/// Shows `text` on hover, with its keyboard shortcut in a key cap.
pub fn tooltip(resp: Response, p: &Palette, text: &str, shortcut: Option<&str>) -> Response {
    if !text.is_empty() {
        crate::render_cache::record_tooltip_rect(resp.interact_rect);
    }
    // Keyboard-opened overlay may cover a hovered widget.
    if text.is_empty() || !resp.contains_pointer() {
        return resp;
    }
    resp.on_hover_ui(|ui| tooltip_text(ui, p, text, shortcut))
}

/// Like [`tooltip`], beside a row of a list instead of over the next one.
pub fn side_tooltip(resp: Response, p: &Palette, text: &str) -> Response {
    if !text.is_empty() {
        crate::render_cache::record_tooltip_rect(resp.interact_rect);
    }
    if text.is_empty() || !resp.contains_pointer() {
        return resp;
    }
    let mut tip = egui::Tooltip::for_enabled(&resp);
    tip.popup = tip.popup.align(egui::RectAlign::RIGHT);
    tip.show(|ui| tooltip_text(ui, p, text, None));
    resp
}

/// The content of a tooltip: one line of text, with each of its keyboard shortcuts in a key cap. An
/// empty shortcut is that of an action the user took the keys from.
pub fn tooltip_text(ui: &mut Ui, p: &Palette, text: &str, shortcut: Option<&str>) {
    let p = &p.on_own_surface();
    let shortcut = shortcut.filter(|keys| !keys.is_empty());
    egui::Frame::new().inner_margin(TOOLTIP_PAD).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            if let Some(keys) = shortcut {
                key_cap_label(ui, text, p.foreground);
                for keys in keys.split(" or ") {
                    key_cap(ui, p, keys);
                }
                return;
            }
            ui.add(
                egui::Label::new(
                    RichText::new(text)
                        .font(ui_font(Weight::Regular, 12.0))
                        .color(p.foreground),
                )
                .extend(),
            );
        });
    });
}

/// Shows a longer text on hover, wrapped.
pub fn text_tooltip(resp: Response, p: &Palette, text: &str, font: FontId) -> Response {
    if !text.is_empty() {
        crate::render_cache::record_tooltip_rect(resp.interact_rect);
    }
    if text.is_empty() || !resp.contains_pointer() {
        return resp;
    }
    resp.on_hover_ui(|ui| tooltip_paragraphs(ui, p, text, font))
}

fn tooltip_paragraphs(ui: &mut Ui, p: &Palette, text: &str, font: FontId) {
    ui.set_max_width(520.0);
    egui::Frame::new().inner_margin(TOOLTIP_PAD).show(ui, |ui| {
        let galley = wrapped_galley(ui, text, font, p.on_own_surface().foreground, ui.available_width());
        ui.label(galley);
    });
}

/// A tooltip of prose lines and lines of code.
pub fn lines_tooltip(resp: Response, p: &Palette, lines: &[(String, bool)]) -> Response {
    if !lines.is_empty() {
        crate::render_cache::record_tooltip_rect(resp.interact_rect);
    }
    if lines.is_empty() || !resp.contains_pointer() {
        return resp;
    }
    let ink = p.on_own_surface().foreground;
    resp.on_hover_ui(|ui| {
        ui.set_max_width(520.0);
        egui::Frame::new().inner_margin(TOOLTIP_PAD).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for (line, is_code) in lines {
                let font = if *is_code { ui_mono(12.0) } else { ui_font(Weight::Regular, 12.0) };
                let galley = wrapped_galley(ui, line, font, ink, ui.available_width());
                ui.label(galley);
            }
        });
    })
}

/// A keyboard shortcut in a bordered cap.
pub fn key_cap(ui: &mut Ui, p: &Palette, keys: &str) {
    let p = &p.on_own_surface();
    let galley = cached_no_wrap_galley(
        ui.painter(),
        keys,
        ui_font(Weight::Medium, 11.0),
        p.foreground_muted,
    );
    let size = Vec2::new((galley.size().x + 10.0).ceil(), ui_row(KEY_CAP_HEIGHT));
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter().rect(
        rect,
        CornerRadius::same(4),
        p.surface2,
        Stroke::new(1.0, p.border),
        StrokeKind::Inside,
    );
    if let Some(g) = p.glass {
        super::glass::paint_top_specular_rim(ui.painter(), rect, 4.0, g.rim_top.gamma_multiply(0.65));
    }
    let left = rect.center().x - galley.size().x * 0.5;
    let top = key_cap_baseline(ui, rect) - first_baseline(&galley);
    ui.painter().galley(Pos2::new(left, top), galley, p.foreground_muted);
}

/// A text beside a [`key_cap`], on its baseline.
pub fn key_cap_label(ui: &mut Ui, text: &str, color: Color32) {
    let galley = cached_no_wrap_galley(ui.painter(), text, ui_font(Weight::Regular, 12.0), color);
    let size = Vec2::new(galley.size().x, ui_row(KEY_CAP_HEIGHT));
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let top = key_cap_baseline(ui, rect) - first_baseline(&galley);
    ui.painter().galley(Pos2::new(rect.left(), top), galley, color);
}

/// Keys and what they do, side by side for as far as there is room.
pub fn key_hints(ui: &mut Ui, p: &Palette, hints: &[(&str, &str)]) {
    const GAP: f32 = 6.0;
    ui.spacing_mut().item_spacing.x = GAP;
    for &(keys, label) in hints {
        let width = |text, weight, size| {
            cached_no_wrap_galley(ui.painter(), text, ui_font(weight, size), Color32::PLACEHOLDER).size().x
        };
        let cap = width(keys, Weight::Medium, 11.0) + 10.0;
        if cap + GAP + width(label, Weight::Regular, 12.0) > ui.available_width() {
            return;
        }
        key_cap(ui, p, keys);
        key_cap_label(ui, label, p.foreground_extra_muted);
        ui.add_space(8.0);
    }
}

const KEY_CAP_HEIGHT: f32 = 18.0;

/// The baseline that puts the capitals of a key cap in the middle of `rect`.
fn key_cap_baseline(ui: &Ui, rect: Rect) -> f32 {
    /// Cap-height per font point.
    const CAPITAL: f32 = 0.727;
    let height = ui_font(Weight::Medium, 11.0).size * CAPITAL;
    text_pixel(ui.painter(), rect.center().y + height * 0.5)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonKind {
    /// The one action a screen is for.
    Primary,
    /// An outlined alternative.
    Secondary,
    /// Text only, for quiet actions in rows.
    Ghost,
    /// An outlined destructive action.
    Danger,
    /// A destructive action among quiet ones, such as in a menu.
    GhostDanger,
}

impl ButtonKind {
    /// Horizontal padding inside button.
    pub const fn padding(self) -> f32 {
        match self {
            Self::Ghost | Self::GhostDanger => 8.0,
            Self::Primary | Self::Secondary | Self::Danger => 12.0,
        }
    }
}

/// A text button with an optional leading icon.
#[must_use]
pub struct TextButton<'a> {
    kind: ButtonKind,
    icon: Option<Icon>,
    busy: bool,
    enabled: bool,
    label: &'a str,
}

impl<'a> TextButton<'a> {
    pub const fn new(kind: ButtonKind, label: &'a str) -> Self {
        Self {
            kind,
            icon: None,
            busy: false,
            enabled: true,
            label,
        }
    }

    pub const fn icon(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self
    }

    /// Dims it and takes no clicks unless `enabled`.
    pub const fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    /// Replaces icon with spinner while action runs.
    pub const fn busy(mut self) -> Self {
        self.busy = true;
        self
    }

    fn galley(&self, ui: &Ui) -> Arc<egui::Galley> {
        cached_no_wrap_galley(ui.painter(), self.label, ui_font(Weight::Medium, 13.0), Color32::PLACEHOLDER)
    }

    const fn icon_width(&self) -> f32 {
        if self.busy || self.icon.is_some() { 20.0 } else { 0.0 }
    }

    /// How wide [`Self::show`] makes it.
    pub fn width(&self, ui: &Ui) -> f32 {
        (self.galley(ui).size().x + self.icon_width() + 2.0 * self.kind.padding()).ceil()
    }

    pub fn show(self, ui: &mut Ui, p: &Palette) -> Response {
        let size = Vec2::new(self.width(ui), ui_row(CONTROL_HEIGHT));
        if !self.enabled {
            // `add_enabled_ui` would not go to the next line of a wrapped row.
            let (_, rect) = ui.allocate_space(size);
            let slot = egui::UiBuilder::new().max_rect(rect).layout(Layout::left_to_right(Align::Min)).disabled();
            return self.enabled(true).paint(&mut ui.new_child(slot), p, size);
        }
        // Widgets after it keep their IDs when it is disabled, which takes one more for the child.
        ui.skip_ahead_auto_ids(1);
        self.paint(ui, p, size)
    }

    fn paint(self, ui: &mut Ui, p: &Palette, size: Vec2) -> Response {
        let galley = self.galley(ui);
        let icon_w = self.icon_width();
        let pad = self.kind.padding();
        let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
        crate::render_cache::record_widget(&resp);
        if p.win2k || p.macos9 || p.nextstep {
            self.paint_classic(ui, p, rect, &resp, galley, pad);
            return resp;
        }
        if p.winxp {
            self.paint_winxp(ui, p, rect, &resp, galley, pad);
            return resp;
        }
        let hot = resp.hovered() || resp.has_focus();
        let glow = motion::hover(resp.id, hot);
        // Its label would vanish in a dimmed accent.
        let kind = match self.kind {
            ButtonKind::Primary if !ui.is_enabled() => ButtonKind::Secondary,
            kind => kind,
        };
        let (fill, stroke, text) = match kind {
            ButtonKind::Primary => {
                let fill = p.accent.lerp_to_gamma(p.accent_hover, glow);
                (fill, Color32::TRANSPARENT, p.on_accent(fill))
            }
            ButtonKind::Secondary => (
                hover_fill(p).gamma_multiply(glow),
                p.border_accent,
                p.foreground,
            ),
            ButtonKind::Ghost => (
                hover_fill(p).gamma_multiply(glow),
                Color32::TRANSPARENT,
                if hot { p.foreground } else { p.foreground_muted },
            ),
            ButtonKind::Danger => (
                p.status_danger.gamma_multiply(0.14 * glow),
                p.border_accent.lerp_to_gamma(p.status_danger.gamma_multiply(0.5), glow),
                p.status_danger,
            ),
            ButtonKind::GhostDanger => (
                p.status_danger.gamma_multiply(0.14 * glow),
                Color32::TRANSPARENT,
                p.status_danger,
            ),
        };
        let stroke = match kind {
            _ if p.high_contrast && !ui.is_enabled() => {
                high_contrast::paint_unavailable(ui.painter(), p, rect);
                Color32::TRANSPARENT
            }
            ButtonKind::Ghost | ButtonKind::GhostDanger if p.high_contrast => p.border,
            _ => stroke,
        };
        if let Some(g) = p.glass {
            let style = match kind {
                ButtonKind::Primary => super::glass::GlassStyle::PrimaryButton,
                ButtonKind::Secondary => super::glass::GlassStyle::SecondaryButton,
                ButtonKind::Ghost => super::glass::GlassStyle::Hover,
                ButtonKind::Danger | ButtonKind::GhostDanger => super::glass::GlassStyle::DangerButton,
            };
            super::glass::paint_glass_control(
                ui.painter(),
                rect,
                f32::from(CONTROL_RADIUS.nw),
                p,
                g,
                style,
                fill,
                glow,
            );
        } else {
            ui.painter().rect(
                rect,
                CONTROL_RADIUS,
                fill,
                Stroke::new(1.0, stroke),
                StrokeKind::Inside,
            );
        }
        paint_focus_ring(ui, p, rect, &resp);
        let mut x = rect.left() + pad;
        let mark = Pos2::new(x + 7.0, rect.center().y);
        if self.busy {
            paint_spinner(ui.painter(), mark, 5.5, text, ui.input(|i| i.time));
        } else if let Some(icon) = self.icon {
            paint_icon(ui, icon, mark, 14.0, text);
        }
        x += icon_w;
        let y = row_galley_top(ui.painter(), rect.center().y, &galley);
        ui.painter()
            .galley_with_override_text_color(Pos2::new(x, y), galley, text);
        resp.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), self.label));
        resp
    }

    /// The main action is the default button, with a black frame around it.
    fn paint_classic(
        &self,
        ui: &Ui,
        p: &Palette,
        rect: Rect,
        resp: &Response,
        galley: Arc<egui::Galley>,
        pad: f32,
    ) {
        let w = win2k::line(ui.pixels_per_point());
        let held = resp.is_pointer_button_down_on() && resp.hovered();
        let is_flat = self.kind == ButtonKind::Ghost && !(held || resp.hovered() || resp.has_focus());
        let p = &if is_flat { *p } else { p.on_own_surface() };
        if p.macos9 {
            let ghost = matches!(self.kind, ButtonKind::Ghost | ButtonKind::GhostDanger);
            if !ghost || held || resp.hovered() || resp.has_focus() {
                macos9::button(ui.painter(), rect, resp, self.kind == ButtonKind::Primary, false);
            }
        } else if p.nextstep {
            let ghost = matches!(self.kind, ButtonKind::Ghost | ButtonKind::GhostDanger);
            if !ghost || held || resp.hovered() || resp.has_focus() {
                nextstep::button(ui.painter(), rect, resp, self.kind == ButtonKind::Primary, false);
            }
        } else if self.kind == ButtonKind::Ghost {
            paint_tool_button(ui, rect, resp.hovered() || resp.has_focus(), held, false);
        } else {
            let mut inside = rect;
            if self.kind == ButtonKind::Primary {
                win2k::paint_bevel(ui.painter(), rect, win2k::FACE, Edge::Flat);
                inside = rect.shrink(w);
            }
            let edge = if held { Edge::Pressed } else { Edge::Raised };
            win2k::paint_bevel(ui.painter(), inside, win2k::FACE, edge);
        }
        if p.win2k && resp.has_focus() {
            win2k::paint_focus(ui.painter(), rect.shrink(4.0 * w), Color32::BLACK);
        }
        let text = if p.macos9 && held {
            macos9::PAPER
        } else if self.kind == ButtonKind::Danger || (!p.win2k && self.kind == ButtonKind::GhostDanger) {
            p.status_danger
        } else { p.foreground };
        let shift = if held { w } else { 0.0 };
        let (mut x, cy) = (rect.left() + pad + shift, rect.center().y + shift);
        let mark = Pos2::new(x + 7.0, cy);
        if self.busy {
            paint_spinner(ui.painter(), mark, 5.5, text, ui.input(|i| i.time));
            x += 20.0;
        } else if let Some(icon) = self.icon {
            paint_icon(ui, icon, mark, 14.0, text);
            x += 20.0;
        }
        let y = row_galley_top(ui.painter(), cy, &galley);
        ui.painter().galley_with_override_text_color(Pos2::new(x, y), galley, text);
        resp.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), self.label));
    }

    /// Classic Windows XP Luna rounded button: cream/white sheen, `#003C74` border, warm orange
    /// inner glow on hover, sky-blue inner glow on keyboard focus, and Luna green primary fill.
    fn paint_winxp(
        &self,
        ui: &Ui,
        p: &Palette,
        rect: Rect,
        resp: &Response,
        galley: Arc<egui::Galley>,
        pad: f32,
    ) {
        let held = resp.is_pointer_button_down_on() && resp.hovered();
        let hovered = resp.hovered();
        let focused = resp.has_focus();
        let mut painter = ui.painter().clone();
        // Without a frame it fades like every other control.
        let is_flat = !ui.is_enabled() && !matches!(self.kind, ButtonKind::Ghost | ButtonKind::GhostDanger);
        if is_flat {
            painter.set_opacity(painter.opacity() / ui.visuals().disabled_alpha());
        }
        let kind = match self.kind {
            ButtonKind::Primary => XpButtonKind::Primary,
            ButtonKind::Secondary => XpButtonKind::Standard,
            ButtonKind::Ghost => XpButtonKind::Toolbar,
            ButtonKind::Danger | ButtonKind::GhostDanger => XpButtonKind::Danger,
        };
        let is_flat_ghost = self.kind == ButtonKind::Ghost && !(held || hovered || focused);
        let own = p.on_own_surface();
        if self.kind == ButtonKind::GhostDanger && !(held || hovered || focused) {
            // Keep ghost danger transparent until hovered/focused.
        } else if is_flat {
            winxp::paint_disabled_button(&painter, rect);
        } else {
            winxp::paint_button(ui.painter(), rect, kind, hovered, held, focused, false);
        }
        let text = match self.kind {
            _ if is_flat => winxp::DISABLED_TEXT,
            ButtonKind::Primary => Color32::WHITE,
            ButtonKind::Danger | ButtonKind::GhostDanger if hovered || held => Color32::WHITE,
            ButtonKind::Danger | ButtonKind::GhostDanger => own.status_danger,
            ButtonKind::Ghost if is_flat_ghost => p.foreground_muted,
            _ => own.foreground,
        };
        let shift = if held { winxp::line(ui.pixels_per_point()) } else { 0.0 };
        let (mut x, cy) = (rect.left() + pad + shift, rect.center().y + shift);
        let mark = Pos2::new(x + 7.0, cy);
        if self.busy {
            paint_spinner(&painter, mark, 5.5, text, ui.input(|i| i.time));
            x += 20.0;
        } else if let Some(icon) = self.icon {
            paint_icon_at(ui.ctx(), &painter, icon, mark, 14.0, text);
            x += 20.0;
        }
        let y = row_galley_top(&painter, cy, &galley);
        if self.kind == ButtonKind::Primary && !is_flat {
            painter.galley_with_override_text_color(
                Pos2::new(x + 1.0, y + 1.0),
                Arc::clone(&galley),
                Color32::from_rgba_premultiplied(12, 48, 12, 160),
            );
        }
        painter.galley_with_override_text_color(Pos2::new(x, y), galley, text);
        resp.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), self.label));
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Neutral,
    Accent,
    Info,
    Success,
    Warning,
    Danger,
}

impl Tone {
    pub const fn color(self, p: &Palette) -> Color32 {
        match self {
            Self::Neutral => p.foreground_muted,
            Self::Accent => p.accent_bright,
            Self::Info => p.dot_running,
            Self::Success => p.status_success,
            Self::Warning => p.status_warning,
            Self::Danger => p.status_danger,
        }
    }

    pub fn badge_fill(self, p: &Palette) -> Color32 {
        if self == Self::Neutral { neutral_fill(p) } else { self.fill(p).gamma_multiply(0.14) }
    }

    /// The stronger shade for bars and dots, which need less contrast than text.
    pub const fn fill(self, p: &Palette) -> Color32 {
        match self {
            Self::Success => p.dot_success,
            Self::Warning => p.dot_warning,
            Self::Danger => p.dot_danger,
            _ => self.color(p),
        }
    }
}

/// The box of a checkbox, 14 px wide.
pub fn paint_checkbox(ui: &Ui, p: &Palette, center: Pos2, checked: bool) {
    let rect = Rect::from_center_size(center, Vec2::splat(if p.winxp { 13.0 } else { 14.0 }));
    if p.macos9 || p.nextstep {
        pane::zone(rect);
    }
    let hovered = ui.rect_contains_pointer(rect);
    paint_checkbox_state(ui, p, center, checked, hovered, false);
}

fn paint_checkbox_state(ui: &Ui, p: &Palette, center: Pos2, checked: bool, hot: bool, down: bool) {
    if p.macos9 {
        return macos9::choice(ui.painter(), center, checked, false, hot, down);
    }
    if p.nextstep {
        return nextstep::choice(ui.painter(), center, checked, false, hot, down);
    }
    if p.win2k {
        let fill = if down { win2k::FACE } else { win2k::WINDOW };
        paint_classic_box(ui, center, fill, checked);
        return;
    }
    if p.winxp {
        winxp::paint_checkbox(ui.painter(), center, checked, hot, down);
        return;
    }
    let rect = Rect::from_center_size(center, Vec2::splat(14.0));
    let (fill, edge) =
        if checked { (p.accent, p.accent) } else { (Color32::TRANSPARENT, p.foreground_extra_muted) };
    let stroke = Stroke::new(1.5, edge);
    if checked && let Some(g) = p.glass {
        super::glass::paint_glass_control(
            ui.painter(),
            rect,
            3.0,
            p,
            g,
            super::glass::GlassStyle::PrimaryButton,
            fill,
            0.35,
        );
    } else {
        ui.painter().rect(rect, CornerRadius::same(3), fill, stroke, StrokeKind::Inside);
    }
    if checked {
        paint_icon(ui, Icon::Check, center, 11.0, p.on_accent(p.accent));
    }
}

/// The round button of one of several choices, 14 px wide.
pub fn paint_radio(ui: &Ui, p: &Palette, center: Pos2, picked: bool) {
    if p.macos9 {
        let rect = Rect::from_center_size(center, Vec2::splat(14.0));
        pane::zone(rect);
        return macos9::choice(ui.painter(), center, picked, true, ui.rect_contains_pointer(rect), false);
    }
    if p.nextstep {
        let rect = Rect::from_center_size(center, Vec2::splat(14.0));
        pane::zone(rect);
        return nextstep::choice(ui.painter(), center, picked, true, ui.rect_contains_pointer(rect), false);
    }
    if p.win2k {
        win2k::paint_radio(ui.painter(), center, picked);
        return;
    }
    if p.winxp {
        let hovered = ui.rect_contains_pointer(Rect::from_center_size(center, Vec2::splat(13.0)));
        winxp::paint_radio(ui.painter(), center, picked, hovered);
        return;
    }
    let edge = if picked { p.accent_bright } else { p.foreground_extra_muted };
    ui.painter().circle_stroke(center, 6.25, Stroke::new(1.5, edge));
    if picked {
        ui.painter().circle_filled(center, 3.5, p.accent_bright);
    }
}

/// One of several choices: a round button, the mark of `provider`, a title and what it means below.
/// A click anywhere on the row picks it.
pub fn radio_row(ui: &mut Ui, p: &Palette, picked: bool, provider: Option<&str>, title: &str, detail: &str) -> Response {
    let left = if provider.is_some() { 52.0 } else { 26.0 };
    let width = ui.available_width();
    let text = wrapped_galley(ui, detail, ui_font(Weight::Regular, 12.0), p.foreground_muted, (width - left).max(0.0));
    let line = text.rows.first().map_or(0.0, |row| row.height());
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, ui_row(36.0) + text.size().y - line), Sense::hover());
    let around = rect.expand2(Vec2::new(8.0, 6.0));
    let resp = ui.interact(around, ui.scope_id().with(("radio", title)), Sense::click());
    crate::render_cache::record_widget(&resp);
    let hot = resp.hovered() || resp.has_focus();
    paint_hover(ui, p, resp.id, around, CornerRadius::same(6), hot);
    paint_focus_ring(ui, p, around, &resp);
    if p.high_contrast && !ui.is_enabled() {
        high_contrast::paint_unavailable(ui.painter(), p, around);
    }
    let cy = rect.top() + ui_row(9.0);
    paint_radio(ui, p, Pos2::new(rect.left() + 7.0, cy), picked);
    if let Some(provider) = provider {
        paint_provider(ui, p, provider, Pos2::new(rect.left() + 35.0, cy), 16.0);
    }
    let font = ui_font(Weight::Medium, 13.0);
    paint_truncated_text(ui.painter(), rect.left() + left, cy, (width - left).max(0.0), title, font, p.foreground);
    let top = row_galley_top(ui.painter(), rect.top() + ui_row(27.0), &text);
    ui.painter().galley(Pos2::new(rect.left() + left, top), text, p.foreground_muted);
    resp.widget_info(|| WidgetInfo::selected(Role::RadioButton, ui.is_enabled(), picked, format!("{title}: {detail}")));
    resp
}

/// `button` as it looks while its action runs.
pub fn busy_button<'a>(button: TextButton<'a>, busy: bool) -> TextButton<'a> {
    if !busy {
        button
    } else if motion::effect(Effect::StatusMotion) {
        button.busy()
    } else {
        button.icon(Icon::Hourglass)
    }
}

/// A line that says what is being waited for.
pub fn loading_row(ui: &mut Ui, p: &Palette, text: &str) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        loading_mark(ui, p);
        ui.label(muted(p, text));
    });
}

/// A spinner in a square of 16 px, or a still ring without motion.
pub fn loading_mark(ui: &mut Ui, p: &Palette) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
    if motion::effect(Effect::StatusMotion) {
        paint_spinner(ui.painter(), rect.center(), 5.5, p.accent_bright, ui.input(|i| i.time));
    } else {
        paint_waiting_ring(ui.painter(), rect.center(), 5.5, p.foreground_muted);
    }
}

/// A box to tick with its text, both to be clicked.
pub fn checkbox(ui: &mut Ui, p: &Palette, value: &mut bool, label: &str) {
    let galley = wrapped_galley(ui, label, ui_font(Weight::Regular, 13.0), p.foreground, (ui.available_width() - 24.0).max(0.0));
    let size = Vec2::new(galley.size().x + 26.0, ui_row(24.0).max(galley.size().y + 4.0));
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    crate::render_cache::record_widget(&resp);
    if resp.clicked() {
        *value = !*value;
    }
    let hot = resp.hovered() || resp.has_focus();
    let hover_rect = rect.expand2(Vec2::new(4.0, 0.0));
    paint_hover(ui, p, resp.id, hover_rect, CornerRadius::same(5), hot);
    if p.win2k {
        if resp.has_focus() {
            win2k::paint_focus(ui.painter(), hover_rect, Color32::BLACK);
        }
    } else if !p.classic_controls() || p.winxp {
        paint_focus_ring(ui, p, hover_rect, &resp);
    }
    if p.high_contrast && !ui.is_enabled() {
        high_contrast::paint_unavailable(ui.painter(), p, hover_rect);
    }
    let held = resp.is_pointer_button_down_on() && resp.hovered();
    paint_checkbox_state(ui, p, Pos2::new(rect.left() + 7.0, rect.center().y), *value, hot, held);
    ui.painter().galley(Pos2::new(rect.left() + 24.0, rect.center().y - galley.size().y * 0.5), galley, p.foreground);
    let checked = *value;
    resp.widget_info(|| WidgetInfo::selected(Role::CheckBox, ui.is_enabled(), checked, label));
}

/// Space at both sides of the text of a badge, together.
const BADGE_PAD: f32 = 12.0;

/// The width of a [`badge`].
pub fn badge_width(ui: &Ui, text: &str) -> f32 {
    let galley = cached_no_wrap_galley(ui.painter(), text, ui_font(Weight::Medium, 11.0), Color32::PLACEHOLDER);
    (galley.size().x + BADGE_PAD).ceil()
}

/// A small tinted label.
pub fn badge(ui: &mut Ui, p: &Palette, tone: Tone, text: &str) -> Response {
    let fill = tone.badge_fill(p);
    let color = p.status_text(tone.color(p), p.surface1.blend(fill));
    let galley = cached_no_wrap_galley(ui.painter(), text, ui_font(Weight::Medium, 11.0), color);
    let size = Vec2::new((galley.size().x + BADGE_PAD).ceil(), ui_row(18.0));
    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
    if p.win2k {
        let fill = if tone == Tone::Neutral { win2k::FACE } else { win2k::WINDOW.blend(fill) };
        // A bevel would lose its white half on a white page.
        let frame = Stroke::new(1.0, win2k::SHADOW);
        ui.painter().rect(rect, CornerRadius::ZERO, fill, frame, StrokeKind::Inside);
    } else if let Some(g) = p.glass
        && g.kind == crate::theme::GlassKind::LiquidGlass
    {
        let r = (rect.height() * 0.5).round() as u8;
        ui.painter().rect(
            rect,
            CornerRadius::same(r),
            fill,
            Stroke::new(1.0, g.bevel_outer),
            StrokeKind::Inside,
        );
        super::glass::paint_top_specular_rim(ui.painter(), rect, f32::from(r), g.rim_top.gamma_multiply(0.70));
    } else {
        ui.painter().rect_filled(rect, CornerRadius::same(5), fill);
        if let Some(g) = p.glass {
            super::glass::paint_top_specular_rim(ui.painter(), rect, 5.0, g.rim_top.gamma_multiply(0.55));
        }
    }
    let pos = rect.center() - galley.size() * 0.5;
    ui.painter().galley(pos, galley, color);
    resp
}

/// Hover fill for row or button `id`. Appears immediately and fades on exit.
pub fn paint_hover(ui: &Ui, p: &Palette, id: Id, rect: Rect, radius: CornerRadius, hot: bool) {
    if let Some(g) = p.glass {
        let glow = motion::hover(id, hot);
        if glow > 0.0 {
            super::glass::paint_glass_control(
                ui.painter(),
                rect,
                f32::from(radius.nw),
                p,
                g,
                super::glass::GlassStyle::Hover,
                hover_fill(p),
                glow,
            );
        }
        return;
    }
    match motion::point(id, hot) {
        Hover::On => _ = ui.painter().rect_filled(rect, radius, hover_fill(p)),
        Hover::Left(since) => pane::fading(ui.painter(), rect, radius, hover_fill(p), since),
        Hover::Off => {}
    }
}

/// Paints a horizontal fill bar for a `0.0..=1.0` fraction.
pub fn paint_meter(ui: &Ui, p: &Palette, rect: Rect, fraction: f32, color: Color32) {
    if p.win2k {
        return paint_blocks(ui, rect, fraction, color);
    }
    if p.macos9 {
        return macos9::meter(ui.painter(), rect, fraction, color);
    }
    if p.nextstep {
        return nextstep::meter(ui.painter(), rect, fraction, color);
    }
    if p.winxp {
        winxp::paint_meter(ui.painter(), rect, fraction, color);
        return;
    }
    let radius = CornerRadius::same((rect.height() * 0.5) as u8);
    let id = ui.scope_id().with(("meter", rect.left() as i32, rect.top() as i32));
    let fraction = flow::toward(id, fraction.clamp(0.0, 1.0), 0.3 / rect.width().max(1.0));
    if let Some(g) = p.glass {
        super::glass::paint_glass_meter(ui.painter(), rect, fraction, color, g);
        return;
    }
    ui.painter().rect_filled(rect, radius, neutral_fill(p));
    if fraction > 0.0 {
        let filled = Vec2::new(
            (rect.width() * fraction).max(rect.height()).min(rect.width()),
            rect.height(),
        );
        ui.painter()
            .rect_filled(Rect::from_min_size(rect.min, filled), radius, color);
    }
}

/// Marks a fraction of the bar `rect` of [`paint_meter`] with a small column across it.
pub fn paint_meter_mark(painter: &egui::Painter, p: &Palette, rect: Rect, fraction: f32) {
    let x = rect.left() + rect.width() * fraction.clamp(0.0, 1.0);
    let height = rect.height() + (rect.height() * 2.0).min(4.0);
    let column = Rect::from_center_size(Pos2::new(x, rect.center().y), Vec2::new(2.0, height));
    painter.rect_filled(column, CornerRadius::same(1), p.foreground_muted);
}

/// Anti-aliased clockwise quota ring from 12 o'clock.
pub fn paint_quota_ring(
    ui: &Ui,
    p: &Palette,
    center: Pos2,
    radius: f32,
    stroke_w: f32,
    fraction: f32,
    color: Color32,
) {
    let painter = ui.painter();
    let track = p.foreground.gamma_multiply(if p.dark { 0.16 } else { 0.14 });
    painter.circle_stroke(center, radius, Stroke::new(stroke_w, track));
    let id = ui.scope_id().with(("quota_ring", center.x as i32, center.y as i32));
    let frac = flow::toward(id, fraction.clamp(0.0, 1.0), 0.01);
    if frac <= 0.005 {
        return;
    }
    if frac >= 0.995 {
        painter.circle_stroke(center, radius, Stroke::new(stroke_w, color));
        return;
    }
    const MAX_SEGMENTS: usize = 32;
    let steps = ((frac * MAX_SEGMENTS as f32).ceil() as usize).max(4);
    let start = -std::f32::consts::FRAC_PI_2;
    let sweep = std::f32::consts::TAU * frac;
    let mut points = Vec::with_capacity(steps + 1);
    for i in 0..=steps {
        let angle = start + sweep * (i as f32 / steps as f32);
        points.push(Pos2::new(
            center.x + radius * angle.cos(),
            center.y + radius * angle.sin(),
        ));
    }
    let cap_r = stroke_w * 0.5;
    if let Some(&first) = points.first() {
        painter.circle_filled(first, cap_r, color);
    }
    if let Some(&last) = points.last() {
        painter.circle_filled(last, cap_r, color);
    }
    painter.add(egui::Shape::line(points, Stroke::new(stroke_w, color)));
}

/// Paints a progress bar of blocks in a sunken well, at least 10 points high.
fn paint_blocks(ui: &Ui, rect: Rect, fraction: f32, color: Color32) {
    let ppp = ui.pixels_per_point();
    let w = win2k::line(ppp);
    let rect = rect.expand2(Vec2::new(0.0, ((10.0 - rect.height()) * 0.5).max(0.0))).round_to_pixels(ppp);
    win2k::paint_bevel(ui.painter(), rect, win2k::FACE, Edge::SunkenThin);
    let inside = rect.shrink(2.0 * w);
    let block = (inside.height() * 0.75).max(4.0 * w).round_to_pixels(ppp);
    let step = block + w;
    let full = (inside.width() * fraction.clamp(0.0, 1.0)).round_to_pixels(ppp);
    let mut mesh = egui::Mesh::default();
    let mut x = 0.0;
    while x < full {
        let right = (x + block).min(inside.width());
        let span = inside.left() + x..=inside.left() + right;
        mesh.add_colored_rect(Rect::from_x_y_ranges(span, inside.y_range()), color);
        x += step;
    }
    ui.painter().add(egui::Shape::mesh(mesh));
}

/// Font and masking of a [`text_field`].
#[derive(Clone, Copy, Debug, Default)]
pub struct FieldStyle {
    pub mono: bool,
    pub password: bool,
    /// Left inset for caller overlays (e.g., `/`).
    pub inset: f32,
}

/// A single-line text field, `width` wide.
pub fn text_field(
    ui: &mut Ui,
    p: &Palette,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    text: &mut String,
    hint: &str,
    width: f32,
    style: FieldStyle,
) -> Response {
    let id = ui.make_persistent_id(id_salt);
    let size = Vec2::new(width, ui_row(CONTROL_HEIGHT));
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    paint_field_frame(ui, p, rect, id);
    let font = if style.mono {
        ui_mono(12.0)
    } else {
        ui_font(Weight::Regular, 13.0)
    };
    let left = rect.left() + FIELD_PADDING + style.inset;
    let right = (rect.right() - FIELD_PADDING).max(left);
    let inner = Rect::from_x_y_ranges(left..=right, rect.y_range());
    put_line_edit(ui, p, inner, id, text, hint, font, style.password)
}

/// `width`-wide input growing up to 8 lines before scrolling.
pub fn growing_field(
    ui: &mut Ui,
    p: &Palette,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    text: &mut String,
    hint: &str,
    width: f32,
) -> Response {
    let id = ui.make_persistent_id(id_salt);
    growing_field_with_id(ui, p, id, text, hint, width)
}

/// A [`growing_field`] that others find by its `id`.
pub fn growing_field_with_id(ui: &mut Ui, p: &Palette, id: Id, text: &mut String, hint: &str, width: f32) -> Response {
    const PAD_X: f32 = FIELD_PADDING;
    let font = ui_font(Weight::Regular, 13.0);
    let line = message_line(ui, font.size);
    // One line is as tall as a control and stands where a `text_field` puts it. The margin of the
    // frame is in whole points, which is too coarse for that.
    let top = ui.cursor().top();
    let pad_y = ui_row(CONTROL_HEIGHT) - line;
    let first = wrapped_galley(ui, "x", font.clone(), p.foreground, width);
    let pad_top = row_galley_top(ui.painter(), top + ui_row(CONTROL_HEIGHT) * 0.5, &first) - top;
    let under = ui.painter().add(egui::Shape::Noop);
    let shown = egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(PAD_X as i8, 0))
        .show(ui, |ui| {
            ui.set_width((width - 2.0 * PAD_X).max(0.0));
            // Minimum control height, taller than a line.
            ui.spacing_mut().interact_size.y = 0.0;
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.add_space(pad_top.max(0.0));
            let field = egui::ScrollArea::vertical()
                .id_salt(id)
                .max_height(line * 8.0)
                .min_scrolled_height(line * 8.0)
                .show(ui, |ui| message_editor(ui, p, text, id, font, hint, 1))
                .inner;
            ui.add_space((pad_y - pad_top).max(0.0));
            field
        });
    paint_under(ui, under, || paint_field_frame(ui, p, shown.response.rect, id));
    shown.inner
}

/// Moves what `paint` draws to `place`, a shape added before the contents that it belongs under.
fn paint_under(ui: &Ui, place: egui::layers::ShapeIdx, paint: impl FnOnce()) {
    let layer = ui.layer_id();
    let first = ui.ctx().graphics_mut(|g| g.entry(layer).next_idx().0);
    paint();
    ui.ctx().graphics_mut(|g| {
        let list = g.entry(layer);
        let mut shapes = Vec::new();
        for idx in first..list.next_idx().0 {
            list.mutate_shape(egui::layers::ShapeIdx(idx), |s| {
                shapes.push(std::mem::replace(&mut s.shape, egui::Shape::Noop));
            });
        }
        list.set(place, ui.clip_rect(), egui::Shape::Vec(shapes));
    });
}

/// A text field with a search icon, and a clear button once it holds text.
pub fn search_field(
    ui: &mut Ui,
    p: &Palette,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    text: &mut String,
    hint: &str,
    width: f32,
) -> Response {
    search_field_with_key(ui, p, id_salt, text, hint, width, None)
}

/// A [`search_field`] that shows, while it is empty and unfocused, the key that focuses it.
pub fn search_field_with_key(
    ui: &mut Ui,
    p: &Palette,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    text: &mut String,
    hint: &str,
    width: f32,
    key: Option<&str>,
) -> Response {
    let id = ui.make_persistent_id(id_salt);
    let size = Vec2::new(width, ui_row(CONTROL_HEIGHT));
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    paint_field_frame(ui, p, rect, id);
    paint_icon(
        ui,
        Icon::Search,
        Pos2::new(rect.left() + 15.0, rect.center().y),
        14.0,
        p.foreground_extra_muted,
    );
    let show_key = text.is_empty() && key.is_some() && !ui.memory(|m| m.has_focus(id));
    let right = if !text.is_empty() {
        28.0
    } else if let Some(key) = key.filter(|_| show_key) {
        let cap_w = (cached_no_wrap_galley(
            ui.painter(),
            key,
            ui_font(Weight::Medium, 11.0),
            Color32::PLACEHOLDER,
        )
        .size()
        .x + 10.0)
            .ceil();
        cap_w + 12.0
    } else {
        9.0
    };
    let left = rect.left() + 28.0;
    let inner = Rect::from_x_y_ranges(left..=(rect.right() - right).max(left), rect.y_range());
    let font = ui_font(Weight::Regular, 13.0);
    let mut resp = put_line_edit(ui, p, inner, id, text, hint, font, false);
    if !text.is_empty() {
        let center = Pos2::new(rect.right() - 14.0, rect.center().y);
        let clear = IconButton::new(Icon::X, "Clear").tiny();
        if clear.show_at(ui, p, center, id.with("clear")).clicked() {
            text.clear();
            resp.mark_changed();
        }
    } else if let Some(key) = key
        && !resp.has_focus()
    {
        let layout = egui::Layout::right_to_left(egui::Align::Center);
        let slot = rect.shrink2(Vec2::new(6.0, 0.0));
        let mut slot = ui.new_child(egui::UiBuilder::new().max_rect(slot).layout(layout));
        slot.multiply_opacity(if p.high_contrast { 1.0 } else { 0.6 });
        key_cap(&mut slot, p, key);
    }
    resp
}

fn paint_field_frame(ui: &Ui, p: &Palette, rect: Rect, id: Id) {
    if p.win2k {
        win2k::paint_bevel(ui.painter(), rect, field_fill(p), Edge::Sunken);
        return;
    }
    if p.winxp || p.macos9 || p.nextstep {
        pane::zone(rect);
        let focused = ui.memory(|m| m.has_focus(id));
        let hovered = ui.rect_contains_pointer(rect);
        if p.macos9 {
            return macos9::field(ui.painter(), rect, focused, hovered);
        }
        if p.nextstep {
            return nextstep::field(ui.painter(), rect, focused, hovered);
        }
        winxp::paint_field_frame(ui.painter(), rect, focused, hovered);
        return;
    }
    // Paint fill before stroke so translucent border blends over field, not background.
    let radius = if let Some(g) = p.glass {
        let r = super::glass::effective_radius(
            rect,
            f32::from(CONTROL_RADIUS.nw),
            g,
            super::glass::GlassStyle::Field,
        );
        super::glass::paint_glass_control(
            ui.painter(),
            rect,
            f32::from(CONTROL_RADIUS.nw),
            p,
            g,
            super::glass::GlassStyle::Field,
            field_fill(p),
            0.0,
        );
        CornerRadius::same(r.round() as u8)
    } else {
        ui.painter().rect_filled(rect, CONTROL_RADIUS, field_fill(p));
        CONTROL_RADIUS
    };
    let stroke = field_stroke(ui, p, rect, id);
    ui.painter().rect_stroke(rect, radius, stroke, StrokeKind::Inside);
}

fn field_stroke(ui: &Ui, p: &Palette, rect: Rect, id: Id) -> Stroke {
    pane::zone(rect);
    let color = if ui.memory(|m| m.has_focus(id)) {
        p.border_focus
    } else if ui.rect_contains_pointer(rect) {
        p.border_accent
    } else {
        p.border
    };
    Stroke::new(1.0, color)
}

/// Fields sit below the surface they are on: darker in dark themes, white in light ones.
pub fn field_fill(p: &Palette) -> Color32 {
    if p.macos9 {
        macos9::PAPER
    } else if p.nextstep {
        nextstep::PAPER
    } else if p.win2k {
        win2k::WINDOW
    } else if p.winxp {
        winxp::WINDOW
    } else if p.dark {
        Color32::from_black_alpha(46)
    } else {
        p.surface0
    }
}

/// Frameless single-line editor vertically centered in `rect`.
#[allow(clippy::too_many_arguments)]
pub fn put_line_edit(
    ui: &mut Ui,
    p: &Palette,
    rect: Rect,
    id: Id,
    text: &mut String,
    hint: &str,
    font: FontId,
    password: bool,
) -> Response {
    let row_h = ui.fonts_mut(|f| f.row_height(&font));
    let top = row_text_top(ui.painter(), rect.center().y, &font, row_h);
    let line = Rect::from_min_size(Pos2::new(rect.left(), top), Vec2::new(rect.width(), row_h));
    let under_caret = ui.painter().add(egui::Shape::Noop);
    restore_focus(ui.ctx(), id);
    let edit_font = font.clone();
    let (resp, _) = show_text_edit_inner(ui, p, id, text, false, password, Some(rect), None, |ui, text| {
        let edit = egui::TextEdit::singleline(text)
            .id(id)
            .font(edit_font)
            .password(password)
            .frame(egui::Frame::NONE)
            .margin(egui::Margin::ZERO)
            .desired_width(rect.width());
        // Child UI preserves caller layout cursor.
        (ui.new_child(egui::UiBuilder::new().max_rect(line)).put(line, edit), None)
    });
    if text.is_empty() {
        let color = p.foreground_extra_muted;
        let galley = truncated_galley(ui.painter(), hint, font, color, rect.width());
        paint_hint(ui, under_caret, id, line.min, galley);
    }
    resp
}

enum TextEditMenuAction {
    Correct(spelling::Correction),
    Cut,
    Copy,
    Paste,
    Delete,
    SelectAll,
}

#[cfg(test)]
thread_local! {
    static TEST_MENU_CLIPBOARD: std::cell::RefCell<Option<crate::clipboard::ClipboardPaste>> =
        const { std::cell::RefCell::new(None) };
}

fn write_menu_clipboard_text(ctx: &egui::Context, text: &str) {
    #[cfg(not(test))]
    crate::clipboard::write_clipboard_text(ctx, text);
    #[cfg(test)]
    {
        ctx.copy_text(text.to_owned());
        TEST_MENU_CLIPBOARD.with(|cell| {
            *cell.borrow_mut() = Some(crate::clipboard::ClipboardPaste::Text(text.to_owned()));
        });
    }
}

fn read_menu_clipboard_text() -> Option<String> {
    #[cfg(not(test))]
    {
        crate::clipboard::read_clipboard_text()
    }
    #[cfg(test)]
    {
        TEST_MENU_CLIPBOARD.with(|cell| match cell.borrow().as_ref() {
            Some(crate::clipboard::ClipboardPaste::Text(s)) if !s.is_empty() => Some(s.clone()),
            _ => None,
        })
    }
}

fn read_menu_clipboard_for_chat(next_id: u64) -> Option<crate::clipboard::ClipboardPaste> {
    #[cfg(not(test))]
    {
        crate::clipboard::read_clipboard_for_chat(next_id)
    }
    #[cfg(test)]
    {
        let _ = next_id;
        TEST_MENU_CLIPBOARD.with(|cell| cell.borrow().clone())
    }
}

fn clamped_cursor_range(
    state: &egui::text_edit::TextEditState,
    text: &str,
) -> egui::text::CCursorRange {
    let max = text.chars().count();
    match state.cursor.char_range() {
        Some(mut range) => {
            range.primary.index.0 = range.primary.index.0.min(max);
            range.secondary.index.0 = range.secondary.index.0.min(max);
            range
        }
        None => egui::text::CCursorRange::one(egui::text::CCursor::new(max)),
    }
}

/// Use the final layout (including scroll and selection) for prose editors only.
/// Search, password and configuration fields keep the ordinary editing menu.
pub fn show_message_line(
    ui: &mut Ui,
    p: &Palette,
    id: Id,
    text: &mut String,
    add_edit: impl FnOnce(&mut Ui, &mut String) -> egui::text_edit::TextEditOutput,
) -> Response {
    show_text_edit_inner(ui, p, id, text, false, false, None, None, |ui, text| {
        let out = add_edit(ui, text);
        let menu = spelling::paint(ui, p, &out);
        (out.response.response, menu)
    }).0
}

/// Preserves selection across right-click, keeps focus while clicking menu rows, and applies actions.
#[allow(clippy::too_many_arguments)]
fn show_text_edit_inner(
    ui: &mut Ui,
    p: &Palette,
    id: Id,
    text: &mut String,
    multiline: bool,
    password: bool,
    hit_rect: Option<Rect>,
    next_image_id: Option<u64>,
    add_edit: impl FnOnce(&mut Ui, &mut String) -> (Response, Option<Arc<spelling::Menu>>),
) -> (Response, Vec<crate::clipboard::PastedImage>) {
    // egui tracks one open popup per viewport; opening a context menu inside an existing menu
    // would replace and close the parent menu.
    let inside_menu = ui
        .stack()
        .iter()
        .any(|stack| matches!(stack.kind(), Some(egui::UiKind::Popup | egui::UiKind::Menu)));
    if inside_menu {
        return (add_edit(ui, text).0, Vec::new());
    }

    let popup_id = id.with("popup");
    let menu_open = egui::Popup::is_id_open(ui.ctx(), popup_id);
    let (secondary_pressed, secondary_down, secondary_released, secondary_clicked, primary_any) =
        ui.input(|i| {
            (
                i.pointer.button_pressed(egui::PointerButton::Secondary),
                i.pointer.button_down(egui::PointerButton::Secondary),
                i.pointer.button_released(egui::PointerButton::Secondary),
                i.pointer.secondary_clicked(),
                i.pointer.button_pressed(egui::PointerButton::Primary)
                    || i.pointer.button_down(egui::PointerButton::Primary)
                    || i.pointer.button_released(egui::PointerButton::Primary),
            )
        });
    let secondary_only = !primary_any && (secondary_pressed || secondary_down || secondary_released);
    let had_focus = (secondary_only || menu_open) && ui.memory(|m| m.has_focus(id));
    let pre_range = if had_focus && secondary_only {
        egui::TextEdit::load_state(ui.ctx(), id).and_then(|s| s.cursor.char_range())
    } else {
        None
    };

    // Clicking a menu row (or right-clicking field padding) must not surrender focus from the
    // TextEdit, which would collapse its selection before the menu action runs.
    let pointer_on_menu = menu_open
        && ui
            .ctx()
            .pointer_interact_pos()
            .and_then(|pos| ui.ctx().layer_id_at(pos))
            == Some(egui::LayerId::new(egui::PopupKind::Menu.order(), popup_id));
    let hit_hovered = secondary_only && hit_rect.is_some_and(|r| ui.rect_contains_pointer(r));
    let keep_focus = pointer_on_menu || (had_focus && hit_hovered);

    let prev_surrender = if keep_focus {
        let prev = ui.ctx().options(|o| o.input_options.surrender_focus_on);
        ui.ctx().options_mut(|o| {
            o.input_options.surrender_focus_on = egui::SurrenderFocusOn::Never;
        });
        Some(prev)
    } else {
        None
    };

    let (mut resp, spelling_menu) = add_edit(ui, text);

    if let Some(prev) = prev_surrender {
        ui.ctx().options_mut(|o| {
            o.input_options.surrender_focus_on = prev;
        });
    }

    // Preserve selection on right-click press and prevent right-drag wiggle from selecting text.
    if let Some(range) = pre_range
        && (resp.hovered() || hit_hovered)
    {
        let should_restore = !secondary_pressed || !range.is_empty();
        if should_restore && let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), id) {
            state.cursor.set_char_range(Some(range));
            state.store(ui.ctx(), id);
            ui.ctx().request_repaint();
        }
    }

    let padding_secondary_clicked =
        ui.is_enabled() && secondary_clicked && !resp.secondary_clicked() && hit_hovered;
    let open_menu = resp.secondary_clicked() || padding_secondary_clicked;
    if padding_secondary_clicked && !resp.has_focus() {
        resp.request_focus();
    }

    let mut pasted_images = Vec::new();
    if menu_open || open_menu {
        // Keep focus on Escape so Escape dismisses the menu without unfocusing the field.
        if ui.memory(|m| m.has_focus(id)) {
            ui.memory_mut(|m| {
                m.set_focus_lock_filter(
                    id,
                    egui::EventFilter {
                        escape: true,
                        tab: multiline,
                        horizontal_arrows: true,
                        vertical_arrows: true,
                    },
                );
            });
        }

        let editable = ui.is_enabled();
        let state = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
        let range = clamped_cursor_range(&state, text);
        let has_selection = !range.is_empty();
        let has_text = !text.is_empty();
        let mut action = None;

        egui::Popup::menu(&resp)
            .id(popup_id)
            .open_memory(if open_menu {
                Some(egui::SetOpenCommand::Bool(true))
            } else if resp.clicked() {
                Some(egui::SetOpenCommand::Bool(false))
            } else {
                None
            })
            .at_pointer_fixed()
            .show(|ui| {
                const NARROWEST: f32 = 150.0;
                ui.set_min_width(NARROWEST);
                ui.spacing_mut().item_spacing.y = 0.0;
                if let Some(menu) = &spelling_menu {
                    action = menu.show(ui, p, text).map(TextEditMenuAction::Correct);
                }
                let cut = MenuRow {
                    icon: Some(Icon::Scissors),
                    label: "Cut",
                    shortcut: "Ctrl+X",
                    ..Default::default()
                };
                if ui
                    .add_enabled_ui(editable && !password && has_selection, |ui| menu_row(ui, p, cut))
                    .inner
                    .clicked()
                {
                    action = Some(TextEditMenuAction::Cut);
                }
                let copy = MenuRow {
                    icon: Some(Icon::Copy),
                    label: "Copy",
                    shortcut: "Ctrl+C",
                    ..Default::default()
                };
                if ui
                    .add_enabled_ui(!password && has_selection, |ui| menu_row(ui, p, copy))
                    .inner
                    .clicked()
                {
                    action = Some(TextEditMenuAction::Copy);
                }
                let paste = MenuRow {
                    icon: Some(Icon::ClipboardPaste),
                    label: "Paste",
                    shortcut: "Ctrl+V",
                    ..Default::default()
                };
                if ui
                    .add_enabled_ui(editable, |ui| menu_row(ui, p, paste))
                    .inner
                    .clicked()
                {
                    action = Some(TextEditMenuAction::Paste);
                }
                let delete = MenuRow {
                    icon: Some(Icon::Trash),
                    label: "Delete",
                    ..Default::default()
                };
                if ui
                    .add_enabled_ui(editable && has_selection, |ui| menu_row(ui, p, delete))
                    .inner
                    .clicked()
                {
                    action = Some(TextEditMenuAction::Delete);
                }
                menu_separator(ui, p);
                let select_all = MenuRow {
                    icon: Some(Icon::ListChecks),
                    label: "Select all",
                    shortcut: "Ctrl+A",
                    ..Default::default()
                };
                if ui
                    .add_enabled_ui(has_text, |ui| menu_row(ui, p, select_all))
                    .inner
                    .clicked()
                {
                    action = Some(TextEditMenuAction::SelectAll);
                }
            });

        if let Some(action) = action {
            apply_text_edit_menu_action(
                ui,
                id,
                text,
                multiline,
                password,
                next_image_id,
                &mut resp,
                &mut pasted_images,
                action,
            );
        }
    }

    (resp, pasted_images)
}

#[allow(clippy::too_many_arguments)]
fn apply_text_edit_menu_action(
    ui: &Ui,
    id: Id,
    text: &mut String,
    multiline: bool,
    password: bool,
    next_image_id: Option<u64>,
    resp: &mut Response,
    pasted_images: &mut Vec<crate::clipboard::PastedImage>,
    action: TextEditMenuAction,
) {
    use egui::TextBuffer as _;
    use egui::text::{CCursor, CCursorRange};

    let ctx = ui.ctx();
    let mut state = egui::TextEdit::load_state(ctx, id).unwrap_or_default();
    let range = clamped_cursor_range(&state, text);
    let now = ui.input(|i| i.time);

    let record_undo = |state: &mut egui::text_edit::TextEditState,
                       before_range: CCursorRange,
                       before_text: String,
                       after_range: CCursorRange,
                       after_text: &str| {
        let mut undoer = state.undoer();
        undoer.add_undo(&(before_range, before_text));
        undoer.feed_state(now, &(after_range, after_text.to_owned()));
        state.set_undoer(undoer);
    };

    match action {
        TextEditMenuAction::Correct(edit) => {
            let before = text.clone();
            text.replace_range(edit.bytes, &edit.replacement);
            let mut after = range;
            let end = edit.chars.start + edit.replacement.chars().count();
            for cursor in [&mut after.primary, &mut after.secondary] {
                let index = &mut cursor.index.0;
                if *index >= edit.chars.end {
                    *index = end + (*index - edit.chars.end);
                } else if *index > edit.chars.start {
                    *index = end;
                }
            }
            record_undo(&mut state, range, before, after, text);
            state.cursor.set_char_range(Some(after));
            resp.mark_changed();
        }
        TextEditMenuAction::Copy => {
            if !password && !range.is_empty() {
                write_menu_clipboard_text(ctx, range.slice_str(text));
            }
        }
        TextEditMenuAction::Cut => {
            if !password && !range.is_empty() {
                write_menu_clipboard_text(ctx, range.slice_str(text));
                let before = text.clone();
                let cursor = text.delete_selected(&range);
                let after_range = CCursorRange::one(cursor);
                record_undo(&mut state, range, before, after_range, text);
                state.cursor.set_char_range(Some(after_range));
                resp.mark_changed();
            }
        }
        TextEditMenuAction::Delete => {
            if !range.is_empty() {
                let before = text.clone();
                let cursor = text.delete_selected(&range);
                let after_range = CCursorRange::one(cursor);
                record_undo(&mut state, range, before, after_range, text);
                state.cursor.set_char_range(Some(after_range));
                resp.mark_changed();
            }
        }
        TextEditMenuAction::Paste => {
            let pasted_text = if let Some(next_id) = next_image_id {
                match read_menu_clipboard_for_chat(next_id) {
                    Some(crate::clipboard::ClipboardPaste::Images(imgs)) => {
                        pasted_images.extend(imgs);
                        None
                    }
                    Some(crate::clipboard::ClipboardPaste::Files(paths)) => {
                        let joined = paths
                            .iter()
                            .map(|p| format!("@{}", p.display()))
                            .collect::<Vec<_>>()
                            .join(" ");
                        (!joined.is_empty()).then_some(joined)
                    }
                    Some(crate::clipboard::ClipboardPaste::Text(s)) => Some(s),
                    None => None,
                }
            } else {
                read_menu_clipboard_text()
            };
            if let Some(pasted) = pasted_text
                && !pasted.is_empty()
            {
                let before = text.clone();
                let mut cursor = text.delete_selected(&range);
                if multiline {
                    text.insert_text_at(&mut cursor, &pasted, usize::MAX);
                } else {
                    let single_line = pasted.replace(['\r', '\n'], " ");
                    text.insert_text_at(&mut cursor, &single_line, usize::MAX);
                }
                let after_range = CCursorRange::one(cursor);
                record_undo(&mut state, range, before, after_range, text);
                state.cursor.set_char_range(Some(after_range));
                resp.mark_changed();
            }
        }
        TextEditMenuAction::SelectAll => {
            let all = CCursorRange::two(CCursor::new(0), CCursor::new(text.chars().count()));
            state.cursor.set_char_range(Some(all));
        }
    }

    state.store(ctx, id);
    resp.request_focus();
    ctx.request_repaint();
}

/// Paints the hint of an empty field at `pos`. egui would place it up to a pixel off the text
/// that replaces it.
fn paint_hint(ui: &Ui, at: egui::layers::ShapeIdx, id: Id, pos: Pos2, hint: Arc<egui::Galley>) {
    ui.ctx()
        .accesskit_node_builder(id, |node| node.set_placeholder(hint.text()));
    let shape = egui::epaint::TextShape::new(pos, hint, Color32::PLACEHOLDER);
    ui.painter().set(at, shape);
}

/// How a [`select`] looks.
#[derive(Clone, Copy, Debug, Default)]
pub struct SelectStyle<'a> {
    pub icon: Option<Icon>,
    /// A coloured brand mark in place of `icon`.
    pub brand: Option<BrandIcon>,
    /// A project's icon in place of `icon`.
    pub project: Option<ProjectMark<'a>>,
    /// A status dot in place of an icon.
    pub dot: Option<Color32>,
    /// A radial quota ring (fraction `0.0..=1.0`, fill colour) in place of an icon.
    pub gauge: Option<(f32, Color32)>,
    pub tooltip: &'a str,
    /// `Some` draws a bordered field that wide; `None` draws a borderless pill around its text.
    pub width: Option<f32>,
    /// Maximum pill text width before truncation with an ellipsis.
    pub max_text_width: f32,
    pub menu_width: f32,
    /// An icon between the project mark and the label.
    pub companion: Option<Icon>,
    /// The content scrolls its own list below a fixed filter.
    pub inner_scroll: bool,
    /// Opens the menu above the control even where there is room below. Such a menu gets all the
    /// height there is, and scrolls only its own list.
    pub opens_up: bool,
    pub tint: Option<Color32>,
}

/// Select control displaying `text` with popup `content`.
pub fn select(
    ui: &mut Ui,
    p: &Palette,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    text: &str,
    style: SelectStyle<'_>,
    content: impl FnOnce(&mut Ui),
) -> Response {
    let framed = style.width.is_some();
    let pad = if framed { 9.0 } else { 8.0 };
    let icon_w = if style.icon.is_some()
        || style.brand.is_some()
        || style.project.is_some()
        || style.gauge.is_some()
    {
        20.0
    } else if style.dot.is_some() {
        16.0
    } else {
        0.0
    };
    let icon_w = icon_w + if style.companion.is_some() { 20.0 } else { 0.0 };
    let icon_only = text.is_empty() && !framed;
    let chevron_w = 16.0;
    let max_text = style.width.map_or(style.max_text_width, |w| {
        w - 2.0 * pad - icon_w - chevron_w
    });
    let galley = truncated_galley(
        ui.painter(),
        text,
        ui_font(Weight::Regular, 13.0),
        Color32::PLACEHOLDER,
        max_text,
    );
    let width = style.width.unwrap_or_else(|| {
        if icon_only {
            2.0 * pad + 14.0
        } else {
            (2.0 * pad + icon_w + galley.size().x + chevron_w).ceil()
        }
    });
    let (rect, resp) =
        ui.allocate_exact_size(Vec2::new(width, ui_row(CONTROL_HEIGHT)), Sense::click());
    crate::render_cache::record_widget(&resp);
    let popup_id = ui.make_persistent_id(id_salt);
    let open = egui::Popup::is_id_open(ui.ctx(), popup_id);
    let hot = resp.hovered() || resp.has_focus() || open;
    if p.macos9 {
        macos9::button(ui.painter(), rect, &resp, false, open);
    } else if p.nextstep {
        nextstep::button(ui.painter(), rect, &resp, false, open);
    } else if framed {
        let border_color = if resp.has_focus() {
            p.border_focus
        } else if hot {
            p.border_accent
        } else {
            p.border
        };
        if let Some(g) = p.glass {
            let r = super::glass::effective_radius(
                rect,
                f32::from(CONTROL_RADIUS.nw),
                g,
                super::glass::GlassStyle::Field,
            );
            super::glass::paint_glass_control(
                ui.painter(),
                rect,
                f32::from(CONTROL_RADIUS.nw),
                p,
                g,
                super::glass::GlassStyle::Field,
                field_fill(p),
                if hot { 1.0 } else { 0.0 },
            );
            ui.painter().rect_stroke(
                rect,
                CornerRadius::same(r.round() as u8),
                Stroke::new(1.0, border_color),
                StrokeKind::Inside,
            );
        } else {
            ui.painter().rect(
                rect,
                CONTROL_RADIUS,
                field_fill(p),
                Stroke::new(1.0, border_color),
                StrokeKind::Inside,
            );
        }
        if p.win2k {
            let button = drop_button(ui, rect);
            let edge = if open { Edge::SunkenThin } else { Edge::Window };
            win2k::paint_bevel(ui.painter(), button, win2k::FACE, edge);
            if resp.has_focus() {
                win2k::paint_focus(ui.painter(), rect.shrink(3.0), Color32::BLACK);
            }
        } else if p.winxp {
            let button = drop_button(ui, rect);
            let stops: [(f32, Color32); 3] = if open {
                [(0.0, winxp::rgb(0x98_B8_EC)), (0.5, winxp::rgb(0xB4_CE_F6)), (1.0, winxp::rgb(0xD2_E2_FA))]
            } else if hot {
                [(0.0, winxp::rgb(0xE0_EE_FF)), (0.5, winxp::rgb(0xC2_DC_FF)), (1.0, winxp::rgb(0xA4_C8_F6))]
            } else {
                [(0.0, winxp::rgb(0xDB_E8_FA)), (0.5, winxp::rgb(0xC0_D6_F4)), (1.0, winxp::rgb(0xA8_C4_EA))]
            };
            ui.painter().add(egui::Shape::mesh(winxp::vgrad_rounded_mesh(button, 1.5, 1.5, &stops)));
            ui.painter().rect_stroke(
                button,
                CornerRadius::same(1),
                Stroke::new(1.0, winxp::SCROLL_BORDER),
                StrokeKind::Inside,
            );
        }
    } else if p.win2k {
        paint_tool_button(ui, rect, hot, open, false);
        if resp.has_focus() {
            win2k::paint_focus(ui.painter(), rect.shrink(2.0), Color32::BLACK);
        }
    } else if p.winxp {
        winxp::paint_button(ui.painter(), rect, XpButtonKind::Toolbar, resp.hovered(), open, resp.has_focus(), open);
    } else {
        let radius = CornerRadius::same((rect.height() * 0.5) as u8);
        paint_hover(ui, p, resp.id, rect, radius, hot);
        if resp.has_focus() {
            ui.painter().rect_stroke(
                rect,
                radius,
                Stroke::new(1.0, p.border_focus),
                StrokeKind::Inside,
            );
        }
    }
    if p.high_contrast && !ui.is_enabled() {
        high_contrast::paint_unavailable(ui.painter(), p, rect);
    }
    let color = if p.macos9 && resp.is_pointer_button_down_on() && resp.hovered() {
        macos9::PAPER
    } else if hot || framed || p.win2k || p.nextstep {
        style.tint.unwrap_or(p.foreground)
    } else {
        style.tint.unwrap_or(p.foreground_muted)
    };
    let cy = rect.center().y;
    let mut x = rect.left() + pad;
    if let Some(project) = style.project {
        project.paint(ui, Pos2::new(x + 7.0, cy));
    } else if let Some((fraction, gauge_color)) = style.gauge {
        paint_quota_ring(ui, p, Pos2::new(x + 7.0, cy), 5.5, 1.8, fraction, gauge_color);
    } else if let Some(brand) = style.brand {
        paint_brand_icon(ui, brand, Pos2::new(x + 7.0, cy), 14.0);
    } else if let Some(icon) = style.icon {
        paint_icon(ui, icon, Pos2::new(x + 7.0, cy), 14.0, color);
    } else if let Some(dot) = style.dot {
        ui.painter().circle_filled(Pos2::new(x + 5.0, cy), 4.0, dot);
    }
    x += icon_w;
    if let Some(icon) = style.companion {
        paint_icon(ui, icon, Pos2::new(x - 13.0, cy), 14.0, color);
    }
    let pos = Pos2::new(x, row_galley_top(ui.painter(), cy, &galley));
    ui.painter()
        .galley_with_override_text_color(pos, galley, color);
    if p.nextstep && !icon_only {
        let at = if framed { drop_button(ui, rect).center() } else { Pos2::new(rect.right() - pad - 5.0, cy) };
        nextstep::pop_up_mark(ui.painter(), at);
    } else if (p.win2k || p.macos9) && framed {
        let center = drop_button(ui, rect).center();
        win2k::paint_glyph(ui.painter(), Glyph::Down, center, if p.macos9 { color } else { Color32::BLACK });
    } else if p.winxp && framed {
        let center = drop_button(ui, rect).center();
        paint_icon(ui, Icon::ChevronDown, center, 11.0, winxp::BORDER_DARK);
    } else if p.macos9 && !icon_only {
        win2k::paint_glyph(ui.painter(), Glyph::Down, Pos2::new(rect.right() - pad - 5.0, cy), color);
    } else if !icon_only {
        paint_icon(
            ui,
            Icon::ChevronDown,
            Pos2::new(rect.right() - pad - 5.0, cy),
            12.0,
            if p.win2k { p.foreground } else { p.foreground_muted },
        );
    }
    let name = if icon_only { style.tooltip } else { text };
    resp.widget_info(|| WidgetInfo::labeled(Role::ComboBox, ui.is_enabled(), name));

    let screen = ui.ctx().viewport_rect();
    let menu_width = style.menu_width.max(width).min((screen.width() - 16.0).max(0.0));
    let above = rect.top() - screen.top();
    let below = screen.bottom() - rect.bottom();
    let opens_up = style.opens_up || (style.inner_scroll && below < 430.0 && above > below);
    let align = if opens_up { RectAlign::TOP_START } else { RectAlign::BOTTOM_START };
    // Shift left if menu would overflow window right edge.
    let left = rect.left().min(screen.right() - 8.0 - menu_width).max(screen.left());
    egui::Popup::menu(&resp)
        .id(popup_id)
        .anchor(rect.with_min_x(left))
        .align(align)
        .gap(if p.win2k { 0.0 } else { 4.0 })
        // A row closes the menu when it is picked, and a filter in it stays open.
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            ui.set_width((menu_width - egui::Frame::menu(ui.style()).total_margin().sum().x).max(0.0));
            ui.spacing_mut().item_spacing.y = 0.0;
            let menu_style = ui.style().clone();
            // Less the gap, the frame and some space at the edge of the window.
            let (above, below) = ((above - 22.0).max(0.0), (below - 22.0).max(0.0));
            // Without a height of its own the menu would keep the one that it opened with.
            if style.inner_scroll {
                ui.set_max_height(above.max(below).min(408.0));
                content(ui);
            } else if style.opens_up {
                ui.set_max_height(above);
                content(ui);
            } else {
                ui.set_max_height(above.max(below).min(360.0));
                menu_scroll_bar(ui, p);
                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.set_style(menu_style);
                    content(ui)
                });
            }
        });
    if open {
        resp
    } else {
        tooltip(resp, p, style.tooltip, None)
    }
}

/// A borderless pill like [`select`]'s that switches instead of opening a menu. It is filled while
/// `on`, and only hoverable when not `clickable`. Pass an empty `text` to show the icon alone.
#[allow(clippy::too_many_arguments)]
pub fn toggle_pill(
    ui: &mut Ui,
    p: &Palette,
    icon: Icon,
    text: &str,
    max_text_width: f32,
    on: bool,
    clickable: bool,
    tip: &str,
) -> Response {
    const PAD: f32 = 8.0;
    let galley = truncated_galley(ui.painter(), text, ui_font(Weight::Regular, 13.0), Color32::PLACEHOLDER, max_text_width);
    let width = if text.is_empty() { 2.0 * PAD + 14.0 } else { (2.0 * PAD + 20.0 + galley.size().x).ceil() };
    let sense = if clickable { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, ui_row(CONTROL_HEIGHT)), sense);
    if clickable {
        crate::render_cache::record_widget(&resp);
    }
    let hot = clickable && (resp.hovered() || resp.has_focus());
    let radius = CornerRadius::same((rect.height() * 0.5) as u8);
    let mut macos9_ink = None;
    if p.macos9 {
        if clickable || on {
            macos9_ink = Some(macos9::button(ui.painter(), rect, &resp, false, on));
        }
    } else if p.nextstep {
        if clickable || on {
            nextstep::button(ui.painter(), rect, &resp, false, on);
        }
    } else if p.win2k {
        paint_tool_button(ui, rect, hot, on, false);
        if clickable && resp.has_focus() {
            win2k::paint_focus(ui.painter(), rect.shrink(2.0), Color32::BLACK);
        }
    } else if p.winxp {
        winxp::paint_button(ui.painter(), rect, XpButtonKind::Toolbar, hot, on, clickable && resp.has_focus(), on);
    } else {
        if on {
            ui.painter().rect(
                rect,
                radius,
                p.accent_bright.gamma_multiply(0.16),
                Stroke::new(1.0, p.accent_bright),
                StrokeKind::Inside,
            );
        }
        paint_hover(ui, p, resp.id, rect, radius, hot);
        if clickable && resp.has_focus() {
            ui.painter().rect_stroke(
                rect,
                radius,
                Stroke::new(1.0, p.border_focus),
                StrokeKind::Inside,
            );
        }
    }
    if p.high_contrast && clickable && !ui.is_enabled() {
        high_contrast::paint_unavailable(ui.painter(), p, rect);
    }
    let color = if let Some(ink) = macos9_ink {
        ink
    } else if on || hot || p.win2k || p.nextstep {
        p.foreground
    } else if clickable {
        p.foreground_muted
    } else {
        p.foreground_extra_muted
    };
    let x = rect.left() + PAD;
    let cy = rect.center().y;
    paint_icon(ui, icon, Pos2::new(x + 7.0, cy), 14.0, color);
    if !text.is_empty() {
        let pos = Pos2::new(x + 20.0, row_galley_top(ui.painter(), cy, &galley));
        ui.painter().galley_with_override_text_color(pos, galley, color);
    }
    resp.widget_info(|| WidgetInfo::selected(Role::CheckBox, clickable && ui.is_enabled(), on, tip));
    tooltip(resp, p, tip, None)
}

/// Gives the scroll bar of a menu room of its own, as a floating one would cover check marks.
fn menu_scroll_bar(ui: &mut Ui, p: &Palette) {
    let scroll = &mut ui.spacing_mut().scroll;
    scroll.floating = false;
    if p.classic_controls() {
        return;
    }
    scroll.foreground_color = false;
    scroll.bar_width = 6.0;
    scroll.bar_inner_margin = 3.0;
    let visuals = ui.visuals_mut();
    visuals.extreme_bg_color = Color32::TRANSPARENT;
    let widgets = &mut visuals.widgets;
    for (state, opacity) in [(&mut widgets.inactive, 0.3), (&mut widgets.hovered, 0.4), (&mut widgets.active, 0.5)] {
        state.bg_fill = p.dimmed(state.fg_stroke.color, opacity);
    }
}

/// Scrolls the rows of a menu that is taller than `max_height`.
pub(super) fn menu_scroll(ui: &mut Ui, p: &Palette, max_height: f32, rows: impl FnOnce(&mut Ui)) {
    let style = ui.style().clone();
    ui.scope(|ui| {
        menu_scroll_bar(ui, p);
        egui::ScrollArea::vertical().max_height(max_height).show(ui, |ui| {
            ui.set_style(style);
            rows(ui);
        });
    });
}

/// The arrow button at the right end of a combo box, inside its edge.
fn drop_button(ui: &Ui, rect: Rect) -> Rect {
    let inside = rect.shrink(2.0 * win2k::line(ui.pixels_per_point()));
    inside.with_min_x(inside.right() - win2k::SCROLL_BAR)
}

/// A disc in a theme's colours.
pub fn paint_swatch(ui: &Ui, p: &Palette, center: Pos2, swatch: [Color32; 2]) {
    const RADIUS: f32 = 6.0;
    if p.win2k || p.nextstep {
        let square = Rect::from_center_size(center, Vec2::splat(2.0 * RADIUS));
        win2k::paint_bevel(ui.painter(), square, swatch[0], Edge::Flat);
        let half = square.with_min_x(center.x).shrink(win2k::line(ui.pixels_per_point()));
        if swatch[0] != swatch[1] {
            ui.painter().rect_filled(half, 0.0, swatch[1]);
        }
        return;
    }
    let disc = Rect::from_center_size(center, Vec2::splat(2.0 * RADIUS + 2.0));
    let (left, right) = disc.split_left_right_at_fraction(0.5);
    for (half, color) in [left, right].into_iter().zip(swatch) {
        ui.painter()
            .with_clip_rect(half.intersect(ui.clip_rect()))
            .circle(center, RADIUS, color, Stroke::new(1.0, if p.high_contrast { p.border_accent } else { p.border_focus }));
    }
}

/// What stands for a project: its image, or else its initial on a colour of its own.
#[derive(Clone, Copy, Debug)]
pub struct ProjectMark<'a> {
    pub image: Option<&'a (String, Arc<[u8]>)>,
    pub name: &'a str,
}

impl ProjectMark<'_> {
    pub(super) fn paint(self, ui: &Ui, center: Pos2) {
        let fallback = (identity_color(self.name), identity_initial(self.name));
        paint_project_icon(ui, center, 16.0, self.image, fallback);
    }
}

/// One row of a menu.
#[derive(Clone, Copy, Debug, Default)]
pub struct MenuRow<'a> {
    pub icon: Option<Icon>,
    pub icon_size: Option<f32>,
    pub effort_bars: Option<u8>,
    pub usage_note: &'a str,
    /// A coloured brand mark in place of an icon.
    pub brand: Option<BrandIcon>,
    /// A project's icon in place of an icon.
    pub project: Option<ProjectMark<'a>>,
    /// A theme's colour disc in place of an icon.
    pub swatch: Option<[Color32; 2]>,
    /// A radial quota ring (fraction `0.0..=1.0`, fill colour) in place of an icon.
    pub gauge: Option<(f32, Color32)>,
    /// An agent's status, with the time of its animation, in place of an icon.
    pub status: Option<(AgentStatus, f64)>,
    /// A small dot before the label, such as the colour of a tab group.
    pub dot: Option<Color32>,
    pub label: &'a str,
    pub detail: &'a str,
    /// Puts the detail at the right edge, for menus without check marks.
    pub detail_at_edge: bool,
    /// Includes the detail in the accessible row name.
    pub announce_detail: bool,
    /// A key cap at the right edge, for menus without check marks.
    pub shortcut: &'a str,
    pub selected: bool,
    /// Shows a trailing chevron and keeps the parent menu open when clicked.
    pub submenu: bool,
    /// Optional tint for the leading icon/bars when not hovered as danger.
    pub icon_tint: Option<Color32>,
    pub danger: bool,
}

impl MenuRow<'_> {
    /// The width the row needs to show all of its text.
    fn natural_width(&self, ui: &Ui) -> f32 {
        let width = |text: &str, weight, size| {
            let font = ui_font(weight, size);
            cached_no_wrap_galley(ui.painter(), text, font, Color32::PLACEHOLDER).size().x
        };
        let mut total = 16.0 + width(self.label, Weight::Regular, 13.0);
        if self.icon.is_some()
            || self.effort_bars.is_some()
            || self.brand.is_some()
            || self.project.is_some()
            || self.swatch.is_some()
            || self.gauge.is_some()
            || self.status.is_some()
        {
            total += 22.0 + if self.dot.is_some() { 10.0 } else { 0.0 };
        } else if self.dot.is_some() {
            total += 22.0;
        }
        if !self.shortcut.is_empty() {
            total += 20.0 + 10.0 + width(self.shortcut, Weight::Medium, 11.0);
        }
        if !self.detail.is_empty() {
            total += 20.0 + width(self.detail, Weight::Regular, 12.0);
        }
        if self.selected || self.submenu || !(self.detail.is_empty() || self.detail_at_edge) {
            total += 22.0;
        }
        total.ceil() + 1.0
    }
}

/// Right-click menu sized to widest row.
pub fn context_menu(resp: &Response, rows: impl FnOnce(&mut Ui)) {
    const NARROWEST: f32 = 150.0;
    egui::Popup::context_menu(resp).show(|ui| {
        ui.set_min_width(NARROWEST);
        ui.spacing_mut().item_spacing.y = 0.0;
        rows(ui);
    });
}

/// A menu row that opens more rows beside the menu.
pub fn submenu_row(ui: &mut Ui, p: &Palette, icon: Icon, label: &str, rows: impl FnOnce(&mut Ui)) {
    let row = menu_row(ui, p, MenuRow { icon: Some(icon), label, submenu: true, ..Default::default() });
    egui::containers::menu::SubMenu::new().show(ui, &row, |ui| {
        ui.set_min_width(180.0);
        ui.spacing_mut().item_spacing.y = 0.0;
        rows(ui);
    });
}

/// A small heading above the rows of a menu.
pub fn menu_caption(ui: &mut Ui, p: &Palette, text: &str) {
    let p = &p.on_own_surface();
    let size = Vec2::new(ui.available_width(), ui_row(24.0));
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    paint_truncated_text(
        ui.painter(),
        rect.left() + 8.0,
        rect.center().y,
        (rect.width() - 16.0).max(0.0),
        text,
        ui_font(Weight::Medium, 11.0),
        p.foreground_extra_muted,
    );
}

/// A remark between the rows of a menu, in line with their text.
pub fn menu_note(ui: &mut Ui, p: &Palette, text: &str) {
    let p = &p.on_own_surface();
    // As wide as the menu, but no note makes a menu wider than 236.
    let menu = if ui.is_sizing_pass() { ui.min_rect().width() } else { ui.available_width() };
    let width = (menu - 16.0).max(220.0);
    egui::Frame::new().inner_margin(egui::Margin::symmetric(8, 5)).show(ui, |ui| {
        let font = ui_font(Weight::Regular, 12.0);
        ui.label(wrapped_galley(ui, text, font, p.foreground_muted, width));
    });
}

/// True while row's [`context_menu`] is open (keeps highlight).
pub fn has_open_menu(ui: &Ui, resp: &Response) -> bool {
    egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(resp))
}

/// Paints the mark in front of a row that opens: a chevron, or the box of a tree.
pub fn paint_disclosure(ui: &Ui, p: &Palette, center: Pos2, open: bool, tint: Color32) {
    if p.win2k {
        return win2k::paint_tree_box(ui.painter(), center, !open);
    }
    let chevron = if open { Icon::ChevronDown } else { Icon::ChevronRight };
    paint_icon(ui, chevron, center, 14.0, tint);
}

/// A row of a card that shows or hides the part below it, with `end` at its right.
pub fn fold_row(ui: &mut Ui, p: &Palette, title: &str, open: &mut bool, end: impl FnOnce(&mut Ui)) {
    let size = Vec2::new(ui.available_width(), ui_row(CONTROL_HEIGHT));
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    crate::render_cache::record_widget(&resp);
    if resp.clicked() {
        *open = !*open;
    }
    let hot = resp.hovered() || resp.has_focus();
    let hover_rect = rect.expand2(Vec2::new(8.0, 0.0));
    paint_hover(ui, p, resp.id, hover_rect, CONTROL_RADIUS, hot);
    paint_focus_ring(ui, p, hover_rect, &resp);
    let mut slot = ui.new_child(
        egui::UiBuilder::new().max_rect(rect).layout(Layout::right_to_left(Align::Center)),
    );
    end(&mut slot);
    let left = rect.left() + 16.0;
    let cy = rect.center().y;
    paint_disclosure(ui, p, Pos2::new(rect.left() + 4.0, cy), *open, if hot { p.foreground } else { p.foreground_muted });
    let room = slot.min_rect().left() - 8.0 - left;
    paint_truncated_text(ui.painter(), left, cy, room, title, ui_font(Weight::Medium, 13.0), p.foreground);
    let is_open = *open;
    resp.widget_info(|| WidgetInfo::selected(Role::DisclosureTriangle, ui.is_enabled(), is_open, title));
}

/// The height of a [`menu_row`].
pub fn menu_row_height() -> f32 {
    ui_row(if win2k::is_active() { 21.0 } else { MENU_ROW_HEIGHT })
}

/// Full-width menu row (checkmark when selected).
pub fn menu_row(ui: &mut Ui, p: &Palette, row: MenuRow<'_>) -> Response {
    menu_row_with_note(ui, p, row, || None)
}

fn menu_row_with_note(
    ui: &mut Ui,
    p: &Palette,
    row: MenuRow<'_>,
    extra_note: impl FnOnce() -> Option<String>,
) -> Response {
    let p = &p.on_own_surface();
    let width = if ui.is_sizing_pass() { row.natural_width(ui) } else { ui.available_width() };
    let size = Vec2::new(width, menu_row_height());
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let submenu_open = row.submenu
        && egui::containers::menu::MenuState::from_ui(ui, |state, _| {
            state.open_item == Some(egui::containers::menu::SubMenu::id_from_widget_id(resp.id))
        });
    let hot = resp.hovered() || resp.has_focus() || submenu_open;
    if p.classic_controls() && hot {
        let radius = if p.winxp { CornerRadius::same(2) } else { CornerRadius::ZERO };
        ui.painter().rect_filled(rect, radius, p.surface_selected);
    } else {
        paint_hover(ui, p, resp.id, rect, CornerRadius::same(5), hot);
        if resp.has_focus() {
            ui.painter().rect_stroke(
                rect,
                CornerRadius::same(5),
                Stroke::new(1.0, p.border_focus),
                StrokeKind::Inside,
            );
        }
    }
    if p.high_contrast && !ui.is_enabled() {
        high_contrast::paint_unavailable(ui.painter(), p, rect.shrink(2.0));
    }
    let cy = rect.center().y;
    let first = rect.left() + 8.0;
    let mut left = first;
    let mut right = rect.right() - 8.0;
    let p = &if p.classic_controls() && hot { p.on_selection() } else { p.in_row_on(hot, ui.stack().bg_color().blend(hover_fill(p))) };
    let row_bg = ui.stack().bg_color().blend(hover_fill(p));
    let icon_tint = if row.danger && hot {
        p.status_danger
    } else if let Some(tint) = row.icon_tint {
        if p.classic_controls() && hot {
            p.foreground
        } else {
            p.status_text(tint, row_bg)
        }
    } else {
        p.foreground_muted
    };
    let icon_size = row.icon_size.unwrap_or(14.0);
    if let Some((fraction, gauge_color)) = row.gauge {
        paint_quota_ring(ui, p, Pos2::new(left + 7.0, cy), 5.0, 1.7, fraction, gauge_color);
        left += 22.0;
    } else if let Some((status, time)) = row.status {
        paint_status_indicator(ui.painter(), Pos2::new(left + 7.0, cy), status, p, time);
        left += 22.0;
    } else if let Some(brand) = row.brand {
        paint_brand_icon(ui, brand, Pos2::new(left + 7.0, cy), icon_size);
        left += 22.0;
    } else if let Some(bars) = row.effort_bars {
        let scale = icon_px(14.0) / 14.0;
        let start = left + 7.0 - 6.7 * scale;
        let bottom = cy + 5.5 * scale;
        for i in 0..6 {
            let x = start + 2.4 * f32::from(i) * scale;
            let height = (3.0 + 1.6 * f32::from(i)) * scale;
            let bar = Rect::from_min_size(Pos2::new(x, bottom - height), Vec2::new(1.4 * scale, height));
            let fill = if i < bars { icon_tint } else { p.border };
            ui.painter().rect_filled(bar, CornerRadius::same(1), fill);
        }
        left += 22.0;
    } else if let Some(icon) = row.icon {
        paint_icon(ui, icon, Pos2::new(left + 7.0, cy), icon_size, icon_tint);
        left += 22.0;
    } else if let Some(project) = row.project {
        project.paint(ui, Pos2::new(left + 7.0, cy));
        left += 22.0;
    } else if let Some(swatch) = row.swatch {
        paint_swatch(ui, p, Pos2::new(left + 7.0, cy), swatch);
        left += 22.0;
    }
    if let Some(dot) = row.dot {
        // Alone it stands in the place of an icon.
        let (center, radius, width) = if left <= first { (7.0, 4.0, 22.0) } else { (2.0, 3.0, 10.0) };
        let dot = if p.classic_controls() && hot { p.status_text(dot, p.surface1) } else { dot };
        ui.painter().circle_filled(Pos2::new(left + center, cy), radius, dot);
        left += width;
    }
    if row.selected {
        paint_icon(
            ui,
            Icon::Check,
            Pos2::new(right - 7.0, cy),
            14.0,
            p.accent_bright,
        );
    } else if row.submenu {
        paint_icon(
            ui,
            Icon::ChevronRight,
            Pos2::new(right - 7.0, cy),
            12.0,
            p.foreground_muted,
        );
    }
    if !row.shortcut.is_empty() {
        let area = rect.with_max_x(right);
        let layout = Layout::right_to_left(Align::Center);
        let mut slot = ui.new_child(egui::UiBuilder::new().max_rect(area).layout(layout));
        key_cap(&mut slot, p, row.shortcut);
        right = slot.min_rect().left() - 10.0;
    }
    // Align details consistently regardless of checkmark.
    if row.selected || row.submenu || !(row.detail.is_empty() || row.detail_at_edge) {
        right -= 22.0;
    }
    let mut cut_off = false;
    if !row.detail.is_empty() {
        let avail = (right - left).max(0.0);
        let label_w = cached_no_wrap_galley(
            ui.painter(),
            row.label,
            ui_font(Weight::Regular, 13.0),
            Color32::PLACEHOLDER,
        )
        .size()
        .x;
        // The label is what the row is picked by, so it is cut after the detail.
        let max_detail = (avail - label_w.min(avail * 0.65) - 10.0).max(0.0);
        let galley = truncated_galley(
            ui.painter(),
            row.detail,
            ui_font(Weight::Regular, 12.0),
            p.foreground_extra_muted,
            max_detail,
        );
        let whole_w = cached_no_wrap_galley(
            ui.painter(),
            row.detail,
            ui_font(Weight::Regular, 12.0),
            Color32::PLACEHOLDER,
        )
        .size()
        .x;
        cut_off = label_w + whole_w + 10.0 > avail;
        right -= galley.size().x;
        ui.painter().galley(
            Pos2::new(right, row_galley_top(ui.painter(), cy, &galley)),
            galley,
            p.foreground_extra_muted,
        );
        right -= 10.0;
    }
    let label_color = if row.danger && hot {
        p.status_danger
    } else {
        p.foreground
    };
    paint_truncated_text(
        ui.painter(),
        left,
        cy,
        right - left,
        row.label,
        ui_font(Weight::Regular, 13.0),
        label_color,
    );
    resp.widget_info(|| {
        let mut info = WidgetInfo::selected(Role::Button, ui.is_enabled(), row.selected, row.label);
        if (row.announce_detail || !row.usage_note.is_empty() || row.effort_bars.is_some() || matches!(row.icon, Some(Icon::Brain)))
            && !row.detail.is_empty()
            && let Some(label) = &mut info.label
        {
            label.push_str(", ");
            label.push_str(row.detail);
        }
        info
    });
    if resp.clicked() && !row.submenu {
        ui.close();
    }
    if !resp.contains_pointer() {
        return resp;
    }
    if !cut_off {
        let label_w = cached_no_wrap_galley(
            ui.painter(),
            row.label,
            ui_font(Weight::Regular, 13.0),
            Color32::PLACEHOLDER,
        )
        .size()
        .x;
        cut_off = label_w > (right - left).max(0.0) + 0.5;
    }
    let extra_note = extra_note();
    if !cut_off && row.usage_note.is_empty() && extra_note.is_none() {
        return resp;
    }
    let mut whole = if row.detail.is_empty() {
        row.label.to_owned()
    } else {
        format!("{} · {}", row.label, row.detail)
    };
    if !row.usage_note.is_empty() {
        whole.push('\n');
        whole.push_str(row.usage_note);
    }
    if let Some(note) = extra_note {
        whole.push('\n');
        whole.push_str(&note);
    }
    // Beside the menu, whose other rows stay in view.
    let mut tip = egui::Tooltip::for_enabled(&resp).gap(8.0);
    tip.popup = tip.popup.align(egui::RectAlign::RIGHT_START);
    tip.show(|ui| tooltip_paragraphs(ui, p, &whole, ui_font(Weight::Regular, 12.0)));
    resp
}

/// Clamped menu width fitting `(label, detail)` rows.
pub fn menu_width<'a>(ui: &Ui, rows: impl Iterator<Item = (&'a str, &'a str)>) -> f32 {
    let width = |text: &str, size: f32| {
        let font = ui_font(Weight::Regular, size);
        let galley = cached_no_wrap_galley(ui.painter(), text, font, Color32::PLACEHOLDER);
        galley.size().x
    };
    let widest = rows
        .map(|(label, detail)| {
            let detail_w = if detail.is_empty() { 0.0 } else { width(detail, 12.0) + 16.0 };
            width(label, 13.0) + detail_w
        })
        .fold(0.0, f32::max);
    // The check mark, the row's padding and the menu's frame.
    (widest + 22.0 + 16.0 + 10.0).ceil().clamp(220.0, MAX_MENU_WIDTH)
}

/// The name of each model, with its source where another has the same name.
fn model_rows(models: &[AgentModelDefinition]) -> Vec<(&str, &str)> {
    let mut names: HashMap<&str, usize> = HashMap::new();
    for model in models {
        *names.entry(model.name()).or_default() += 1;
    }
    let source = |m: &AgentModelDefinition| names[m.name()] > 1;
    models.iter().map(|m| (m.name(), if source(m) { m.source() } else { "" })).collect()
}

fn thinking_menu_row<'a>(
    option: &'a ThinkingOption,
    selected: Option<&str>,
    provider: &str,
    model: &str,
    usage: mode_rates::Usage,
) -> MenuRow<'a> {
    let level = |key: &str| match key {
        "none" | "off" | "disabled" => Some((Some(0), "")),
        "minimal" | "low" | "light" => Some((Some(1), "Fewer tokens")),
        "medium" => Some((Some(2), "")),
        "high" => Some((Some(3), "More tokens")),
        "xhigh" | "extra-high" | "extra_high" | "extra high" | "extra" => Some((Some(4), "High token use")),
        "ultrathink" => Some((Some(4), "Deeper this turn")),
        "max" | "maximum" => Some((Some(5), "High token use")),
        "ultra" if matches!(provider, "codex" | "codex-cloud") => Some((Some(6), "Max + subagents")),
        "ultracode" | "ultra code" => Some((Some(6), "Extra agent work")),
        "ultra" => Some((Some(6), "High token use")),
        "persistent" => Some((None, "Longer runs")),
        "on" | "enabled" | "pro" => Some((None, "More tokens")),
        _ => None,
    };
    let (bars, fallback) = level(&option.id)
        .or_else(|| level(&option.label.to_ascii_lowercase()))
        .unwrap_or_default();
    let (detail, usage_note) = mode_rates::effort_hint(provider, model, &option.id)
        .unwrap_or_else(|| usage.hint(&option.id));
    MenuRow {
        effort_bars: bars,
        icon: bars.is_none().then_some(Icon::Brain),
        label: &option.label,
        detail: if detail.is_empty() { fallback } else { detail },
        usage_note,
        selected: selected == Some(option.id.as_str()),
        ..Default::default()
    }
}

pub fn thinking_menu_width() -> f32 {
    ui_row(298.0)
}

pub fn thinking_menu(
    ui: &mut Ui,
    p: &Palette,
    options: &[ThinkingOption],
    selected: Option<&str>,
    provider: &str,
    model: &str,
) -> Option<String> {
    let usage = mode_rates::lookup(provider, model);
    let mut picked = None;
    for option in options {
        let row = thinking_menu_row(option, selected, provider, model, usage);
        if menu_row(ui, p, row).clicked() {
            picked = Some(option.id.clone());
        }
    }
    if !usage.label.is_empty() {
        menu_separator(ui, p);
        menu_note(ui, p, &format!("{}\n{}", usage.label, usage.note));
    }
    picked
}

fn normalize_mode_id(id: &str) -> String {
    let base = id.rsplit('#').next().unwrap_or(id);
    base.trim()
        .chars()
        .filter(|c| !matches!(c, '-' | '_' | ' '))
        .flat_map(char::to_lowercase)
        .collect()
}

fn normalize_meta_token(raw: Option<&str>) -> Option<String> {
    let raw = raw?.trim();
    if raw.is_empty() {
        return None;
    }
    Some(
        raw.chars()
            .filter(|c| !matches!(c, '-' | '_' | ' '))
            .flat_map(char::to_lowercase)
            .collect(),
    )
}

fn is_planning_mode_id(norm: &str) -> bool {
    matches!(norm, "plan" | "planmode" | "planning" | "readonly" | "research")
}

fn is_dangerous_mode_id(norm: &str) -> bool {
    matches!(
        norm,
        "fullaccess"
            | "dangerfullaccess"
            | "bypasspermissions"
            | "bypass"
            | "allowall"
            | "autoapprove"
            | "yolo"
            | "full"
            | "unrestricted"
            | "loadtest"
    )
}

/// Visual tone bucket for a harness permission mode.
pub fn permission_mode_tone(mode: &crate::protocol::AgentMode) -> Tone {
    let norm = normalize_mode_id(&mode.id);
    let color_tier = normalize_meta_token(mode.color_tier.as_deref());
    let perm_tier = normalize_meta_token(mode.permission_tier.as_deref());
    if mode.is_unattended
        || color_tier.as_deref() == Some("dangerous")
        || is_dangerous_mode_id(&norm)
    {
        Tone::Danger
    } else if perm_tier.as_deref() == Some("dangerous") {
        Tone::Warning
    } else if is_planning_mode_id(&norm)
        || perm_tier.as_deref() == Some("planning")
        || color_tier.as_deref() == Some("planning")
    {
        Tone::Info
    } else {
        Tone::Neutral
    }
}

/// Contrast-safe tint for a mode selector pill in the composer toolbar.
/// Keeps attended dangerous modes neutral so warning/danger color stays focused on unattended access.
pub fn permission_mode_pill_tint(p: &Palette, mode: &crate::protocol::AgentMode) -> Option<Color32> {
    match permission_mode_tone(mode) {
        Tone::Danger => Some(p.status_text(p.status_danger, p.surface1)),
        Tone::Info => Some(p.status_text(p.dot_running, p.surface1)),
        _ => None,
    }
}

/// Contrast-safe tint for a mode row icon inside the dropdown menu.
pub fn permission_mode_menu_tint(p: &Palette, mode: &crate::protocol::AgentMode) -> Option<Color32> {
    match permission_mode_tone(mode) {
        Tone::Danger => Some(p.status_text(p.status_danger, p.surface1)),
        Tone::Warning => Some(p.status_text(p.status_warning, p.surface1)),
        Tone::Info => Some(p.status_text(p.dot_running, p.surface1)),
        _ => None,
    }
}

pub fn permission_mode_icon(id: &str) -> Icon {
    permission_mode_icon_from_parts(id, None, None, None, false)
}

pub fn permission_mode_icon_for(mode: &crate::protocol::AgentMode) -> Icon {
    permission_mode_icon_from_parts(
        &mode.id,
        mode.icon.as_deref(),
        mode.permission_tier.as_deref(),
        mode.color_tier.as_deref(),
        mode.is_unattended,
    )
}

fn permission_mode_icon_from_parts(
    id: &str,
    icon: Option<&str>,
    permission_tier: Option<&str>,
    color_tier: Option<&str>,
    is_unattended: bool,
) -> Icon {
    let norm = normalize_mode_id(id);
    let icon_norm = normalize_meta_token(icon);
    let perm_tier = normalize_meta_token(permission_tier);
    let color_tier = normalize_meta_token(color_tier);

    if is_planning_mode_id(&norm)
        || perm_tier.as_deref() == Some("planning")
        || color_tier.as_deref() == Some("planning")
        || matches!(
            icon_norm.as_deref(),
            Some("eye" | "shieldellipsis" | "listtodo" | "listchecks")
        )
    {
        return Icon::Eye;
    }

    if is_unattended
        || is_dangerous_mode_id(&norm)
        || color_tier.as_deref() == Some("dangerous")
        || matches!(icon_norm.as_deref(), Some("shieldoff" | "key" | "keyround"))
    {
        return Icon::KeyRound;
    }

    if matches!(
        norm.as_str(),
        "acceptedits" | "write" | "writeapproval" | "edit" | "edits"
    ) || icon_norm.as_deref() == Some("shieldplus")
    {
        return Icon::FolderPen;
    }

    if matches!(norm.as_str(), "build" | "code") {
        return Icon::Wrench;
    }

    if matches!(norm.as_str(), "strict" | "denyunmatched" | "locked")
        || icon_norm.as_deref() == Some("lock")
    {
        return Icon::Lock;
    }

    if matches!(norm.as_str(), "autoreview" | "smartapprove" | "promptunmatched")
        || icon_norm.as_deref() == Some("shieldquestionmark")
    {
        return Icon::ShieldQuestionMark;
    }

    if perm_tier.as_deref() == Some("dangerous")
        || matches!(icon_norm.as_deref(), Some("shieldalert" | "trianglealert"))
    {
        return Icon::TriangleAlert;
    }

    if norm == "auto" && icon_norm.as_deref() == Some("shield") {
        return Icon::ShieldCheck;
    }

    if norm == "auto" {
        return Icon::ShieldQuestionMark;
    }

    if matches!(
        norm.as_str(),
        "default" | "ask" | "askforpermission" | "alwaysask" | "onrequest" | "agent" | "approvaltest"
    ) || perm_tier.as_deref() == Some("safe")
        || color_tier.as_deref() == Some("safe")
        || matches!(icon_norm.as_deref(), Some("shield" | "shieldcheck"))
    {
        return Icon::ShieldCheck;
    }

    if perm_tier.as_deref() == Some("moderate") || color_tier.as_deref() == Some("moderate") {
        return Icon::ShieldQuestionMark;
    }

    Icon::ShieldCheck
}

#[derive(Clone, Copy)]
enum ModelTier {
    Frontier,
    Advanced,
    Standard,
    Light,
    Unclassified,
}

impl ModelTier {
    fn from_name(name: &str) -> Self {
        let name = name.to_ascii_lowercase();
        let has = |word| name.split(|c: char| !c.is_ascii_alphanumeric()).any(|part| part == word);
        if ["astra", "opus", "fable", "ultra", "flagship"].into_iter().any(has) {
            Self::Frontier
        } else if ["luna", "haiku", "lite", "mini", "nano", "small", "flashlite"].into_iter().any(has) {
            Self::Light
        } else if ["sol", "sonnet", "pro", "max", "large", "heavy"].into_iter().any(has) {
            Self::Advanced
        } else if ["terra", "flash", "medium", "standard", "fast"].into_iter().any(has) {
            Self::Standard
        } else {
            Self::Unclassified
        }
    }

    fn for_model(model: &AgentModelDefinition) -> Self {
        match Self::from_name(model.id.rsplit('/').next().unwrap_or(&model.id)) {
            Self::Unclassified => Self::from_name(model.name()),
            tier => tier,
        }
    }

    fn icon_size(self) -> f32 {
        match self {
            Self::Frontier => 18.0,
            Self::Advanced => 16.0,
            Self::Standard | Self::Unclassified => 14.0,
            Self::Light => 12.0,
        }
    }
}

fn model_family_version(id: &str) -> (&str, [u32; 3]) {
    let name = id.rsplit('/').next().unwrap_or(id);
    let version_start = name.find(|c: char| c.is_ascii_digit()).unwrap_or(name.len());
    let (family, version_text) = name.split_at(version_start);
    let family = family.trim_end_matches(['-', '_', '.', ' ']);
    let mut version = [0; 3];
    let mut parts = version_text
        .split(|c: char| !c.is_ascii_digit())
        .take_while(|part| !part.is_empty());
    for component in &mut version {
        *component = parts.next().and_then(|part| part.parse().ok()).unwrap_or_default();
    }
    (family, version)
}

fn featured_models(models: &[AgentModelDefinition], tiers: &[ModelTier]) -> [Option<usize>; 5] {
    let mut featured: [Option<usize>; 5] = [None; 5];
    for (i, tier) in tiers.iter().enumerate() {
        let slot = &mut featured[*tier as usize];
        // Version numbers only compare within a model family. Across families, use catalog order.
        if slot.is_none_or(|current| {
            let (family, version) = model_family_version(&models[i].id);
            let (current_family, current_version) = model_family_version(&models[current].id);
            !family.is_empty() && family.eq_ignore_ascii_case(current_family) && version > current_version
        }) {
            *slot = Some(i);
        }
    }
    if featured[..ModelTier::Unclassified as usize].iter().any(Option::is_some) {
        featured[ModelTier::Unclassified as usize] = None;
    }
    featured
}

/// The width of a menu with [`model_menu`] in it.
pub fn model_menu_width(ui: &Ui, provider: &str, models: &[AgentModelDefinition], allow_default: bool) -> f32 {
    if models.len() > PLAIN_MODELS {
        return MAX_MENU_WIDTH;
    }
    let default = allow_default.then(|| default_model_row(models, false));
    let has_rates = models.iter().any(|m| !mode_rates::lookup(provider, &m.id).label.is_empty());
    (menu_width(
        ui,
        model_rows(models)
            .into_iter()
            .chain(default.map(|row| (row.label, row.detail))),
    ) + 22.0 + 12.0)
        .max(default.map_or(0.0, |row| row.natural_width(ui) + 10.0))
        .max(if has_rates { ui_row(340.0) } else { 0.0 })
        .min(MAX_MENU_WIDTH)
}

fn default_model_row(models: &[AgentModelDefinition], selected: bool) -> MenuRow<'_> {
    let model = models.iter().find(|model| model.is_default == Some(true));
    let brand = model.and_then(|m| BrandIcon::for_model(&m.id, m.name(), &m.provider));
    MenuRow {
        icon: brand.is_none().then_some(Icon::Sparkles),
        brand,
        icon_size: model.map(|m| ModelTier::for_model(m).icon_size()),
        label: "Provider default",
        detail: model.map_or("", AgentModelDefinition::name),
        selected,
        ..Default::default()
    }
}

/// Returns a picked model ID, or `Some(None)` to follow the provider default. `below` is the height
/// of what the menu shows under the models. A long list leaves it free, or the menu would scroll
/// too, with a second bar over that of the list.
pub fn model_menu(
    ui: &mut Ui,
    p: &Palette,
    provider: &str,
    models: &[AgentModelDefinition],
    selected: Option<&str>,
    allow_default: bool,
    below: f32,
) -> Option<Option<String>> {
    const LIST_HEIGHT: f32 = 280.0;
    let mut picked_default = false;
    if allow_default {
        picked_default = menu_row(ui, p, default_model_row(models, selected.is_none())).clicked();
        if !models.is_empty() {
            menu_separator(ui, p);
        }
    }
    if models.is_empty() {
        if !allow_default {
            menu_message(ui, p, "No models reported");
        }
        return picked_default.then_some(None);
    }

    let rows = model_rows(models);
    let tiers: Vec<_> = models.iter().map(ModelTier::for_model).collect();
    let featured = featured_models(models, &tiers);
    let filter = (models.len() > PLAIN_MODELS).then(|| menu_filter(ui, p, "Filter models"));
    let searching = filter.as_ref().is_some_and(|filter| !filter.words.is_empty());
    let matches = |i: usize| {
        !searching || filter.as_ref().is_some_and(|filter| {
            filter.matches(&format!("{} {}", models[i].name(), models[i].id))
        })
    };
    let mut found: Vec<_> = featured.into_iter().flatten().filter(|&i| matches(i)).map(Some).collect();
    let mut more = (0..models.len())
        .filter(|i| !featured.contains(&Some(*i)) && matches(*i))
        .peekable();
    if !searching && more.peek().is_some() {
        found.push(None);
    }
    found.extend(more.map(Some));

    if found.is_empty() {
        menu_message(ui, p, "No model matches");
        return picked_default.then_some(None);
    }
    if filter.as_ref().is_some_and(|filter| filter.entered) {
        ui.close();
        return found.iter().flatten().next().map(|&i| Some(models[i].id.clone()));
    }
    let row_h = menu_row_height();
    let mut picked = None;
    let max_height = LIST_HEIGHT.min(ui.available_height() - below).max(row_h * 2.0);
    let mut area = egui::ScrollArea::vertical()
        .id_salt("model_list")
        .max_height(max_height)
        .min_scrolled_height(row_h)
        .auto_shrink([false, true]);
    if found.len() as f32 * row_h > max_height {
        area = area.scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible);
    }
    if filter.as_ref().map_or_else(|| menu_opened(ui), |filter| filter.opened || filter.changed) {
        area = area.vertical_scroll_offset(0.0);
    }
    let bench_store = crate::benchmarks::current();
    ui.scope(|ui| {
        menu_scroll_bar(ui, p);
        area.show_rows(ui, row_h, found.len(), |ui, shown| {
            for entry in &found[shown] {
                if let Some(i) = *entry {
                    let model = &models[i];
                    let brand = BrandIcon::for_model(&model.id, model.name(), &model.provider);
                    let (label, source) = rows[i];
                    let usage = mode_rates::lookup(provider, &model.id);
                    let combined;
                    let detail = match (source, usage.label) {
                        ("", rate) => rate,
                        (_, "") => source,
                        _ => {
                            combined = format!("{source} · {}", usage.label);
                            &combined
                        }
                    };
                    let row = MenuRow {
                        icon: brand.is_none().then_some(Icon::Sparkles),
                        brand,
                        icon_size: Some(tiers[i].icon_size()),
                        label,
                        detail,
                        usage_note: usage.note,
                        selected: selected == Some(model.id.as_str()),
                        ..Default::default()
                    };
                    if ui.push_id(&model.id, |ui| {
                        menu_row_with_note(ui, p, row, || bench_store.picker_note(provider, &model.id, model.name()))
                    }).inner.clicked() {
                        picked = Some(model.id.clone());
                    }
                } else {
                    let own = p.on_own_surface();
                    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), row_h), Sense::hover());
                    ui.painter().hline(rect.x_range(), rect.top() + 3.0, Stroke::new(1.0, own.border));
                    paint_truncated_text(
                        ui.painter(),
                        rect.left() + 8.0,
                        rect.center().y + 2.0,
                        (rect.width() - 16.0).max(0.0),
                        "Older and other models",
                        ui_font(Weight::Medium, 11.0),
                        own.foreground_extra_muted,
                    );
                }
            }
        });
    });
    picked.map(Some).or_else(|| picked_default.then_some(None))
}

/// Whether the menu around `ui` opened in this pass.
pub fn menu_opened(ui: &Ui) -> bool {
    let id = ui.scope_id().with("menu_last_pass");
    let pass = ui.ctx().cumulative_pass_nr();
    let last = ui.data_mut(|d| std::mem::replace(d.get_temp_mut_or(id, 0), pass));
    pass > last + 2
}

/// What was typed into the filter above the rows of a menu.
pub struct MenuFilter {
    words: Vec<String>,
    pub query: String,
    /// The field that is typed into.
    pub field: Id,
    /// The menu opened in this pass.
    pub opened: bool,
    pub changed: bool,
    /// Enter was pressed to pick the first match.
    pub entered: bool,
}

impl MenuFilter {
    pub fn matches(&self, text: &str) -> bool {
        let text = text.to_lowercase();
        self.words.iter().all(|word| text.contains(word))
    }
}

/// Auto-focused filter field cleared on menu open.
pub fn menu_filter(ui: &mut Ui, p: &Palette, hint: &str) -> MenuFilter {
    let id = ui.scope_id().with("menu_filter_text");
    let opened = menu_opened(ui);
    let kept = ui.data(|d| d.get_temp::<String>(id));
    let mut query = kept.filter(|_| !opened).unwrap_or_default();
    let field = search_field(ui, p, "menu_filter", &mut query, hint, ui.available_width());
    if opened {
        field.request_focus();
    }
    ui.add_space(4.0);
    let words: Vec<_> = query.split_whitespace().map(str::to_lowercase).collect();
    let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
    ui.data_mut(|d| d.insert_temp(id, query.clone()));
    MenuFilter { query, field: field.id, opened, changed: field.changed(), entered: enter && !words.is_empty(), words }
}

/// A line in place of the rows of a menu.
pub fn menu_message(ui: &mut Ui, p: &Palette, text: &str) {
    let p = &p.on_own_surface();
    let size = Vec2::new(ui.available_width(), menu_row_height());
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let font = ui_font(Weight::Regular, 13.0);
    let (left, width) = (rect.left() + 8.0, (rect.width() - 16.0).max(0.0));
    let color = p.foreground_muted;
    paint_truncated_text(ui.painter(), left, rect.center().y, width, text, font, color);
}

/// A rule between groups of menu rows.
pub fn menu_separator(ui: &mut Ui, p: &Palette) {
    let p = &p.on_own_surface();
    let width = if ui.is_sizing_pass() { 0.0 } else { ui.available_width() };
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, MENU_SEPARATOR_HEIGHT), Sense::hover());
    ui.painter()
        .hline(rect.x_range(), rect.center().y, Stroke::new(1.0, p.border));
}

/// A row of exclusive choices. Returns the choice that was clicked.
pub fn segmented_control<T: Copy + PartialEq>(
    ui: &mut Ui,
    p: &Palette,
    choices: &[(T, &str)],
    current: T,
) -> Option<T> {
    segmented_control_inner(ui, p, choices, current, false)
}

/// Like [`segmented_control`], and when `focus_current` is true scrolls the control into view and
/// focuses the active option.
pub fn segmented_control_focus<T: Copy + PartialEq>(
    ui: &mut Ui,
    p: &Palette,
    choices: &[(T, &str)],
    current: T,
    focus_current: bool,
) -> Option<T> {
    segmented_control_inner(ui, p, choices, current, focus_current)
}

fn segmented_control_inner<T: Copy + PartialEq>(
    ui: &mut Ui,
    p: &Palette,
    choices: &[(T, &str)],
    current: T,
    focus_current: bool,
) -> Option<T> {
    if choices.is_empty() {
        return None;
    }
    const PAD_X: f32 = 10.0;
    const TIGHT_PAD_X: f32 = 5.0;
    // Classic segmented controls have no track around them.
    let inset = if p.classic_controls() { 0.0 } else { 2.0 };
    let galleys = |font: &FontId| -> Vec<_> {
        choices
            .iter()
            .map(|(_, label)| cached_no_wrap_galley(ui.painter(), label, font.clone(), Color32::PLACEHOLDER))
            .collect()
    };
    let widths = |galleys: &[Arc<egui::Galley>], pad: f32| -> Vec<f32> {
        galleys.iter().map(|g| (g.size().x + 2.0 * pad).ceil()).collect()
    };
    let room = (ui.available_width() - 2.0 * inset).max(0.0);
    let mut font = ui_font(Weight::Medium, 12.0);
    let mut texts = galleys(&font);
    let mut cells = widths(&texts, PAD_X);
    // Large interface text in a narrow window: first less padding, then smaller text.
    if cells.iter().sum::<f32>() > room {
        let text_w: f32 = texts.iter().map(|g| g.size().x).sum();
        // Every cell may lose up to a point to rounding.
        let cell_room = room / cells.len() as f32 - 1.0;
        let pad = (cell_room - text_w / cells.len() as f32) * 0.5;
        if pad < TIGHT_PAD_X && text_w > 0.0 {
            font.size *= ((cell_room - 2.0 * TIGHT_PAD_X) * cells.len() as f32 / text_w).max(0.6);
            texts = galleys(&font);
        }
        cells = widths(&texts, pad.clamp(TIGHT_PAD_X, PAD_X));
    }
    let (galleys, widths) = (texts, cells);
    let size = Vec2::new(
        widths.iter().sum::<f32>() + 2.0 * inset,
        ui_row(CONTROL_HEIGHT),
    );
    let (rect, slot) = ui.allocate_exact_size(size, Sense::hover());
    if !p.classic_controls() {
        ui.painter().rect(
            rect,
            CONTROL_RADIUS,
            if p.dark {
                field_fill(p)
            } else {
                p.surface3.gamma_multiply(0.7)
            },
            Stroke::new(1.0, p.border),
            StrokeKind::Inside,
        );
    }
    if p.high_contrast && !ui.is_enabled() {
        high_contrast::paint_unavailable(ui.painter(), p, rect);
    }
    let mut picked = None;
    let pill = motion::Pill::new(ui, slot.id.with("pill"));
    let mut x = rect.left() + inset;
    for (((value, label), galley), width) in choices.iter().zip(galleys).zip(widths) {
        let cell = Rect::from_min_size(
            Pos2::new(x, rect.top() + inset),
            Vec2::new(width, rect.height() - 2.0 * inset),
        );
        x += width;
        let resp = ui.interact(cell, slot.id.with(*label), Sense::click());
        crate::render_cache::record_widget(&resp);
        let selected = *value == current;
        if focus_current && selected {
            resp.request_focus();
            ui.scroll_to_rect(rect.expand(12.0), Some(Align::Center));
        }
        let held = resp.is_pointer_button_down_on() && resp.hovered();
        if p.macos9 {
            macos9::button(ui.painter(), cell, &resp, false, selected);
        } else if p.nextstep {
            nextstep::button(ui.painter(), cell, &resp, false, selected);
        } else if p.win2k {
            // Toggle buttons side by side, of which one is latched.
            let edge = if selected || held { Edge::Pressed } else { Edge::Raised };
            win2k::paint_bevel(ui.painter(), cell, win2k::FACE, edge);
            if selected {
                let inside = cell.shrink(2.0 * win2k::line(ui.pixels_per_point()));
                win2k::paint_dither(ui.painter(), inside, win2k::HILIGHT);
            }
            if resp.has_focus() {
                win2k::paint_focus(ui.painter(), cell.shrink(4.0), Color32::BLACK);
            }
        } else if p.winxp {
            winxp::paint_button(
                ui.painter(),
                cell,
                XpButtonKind::Standard,
                resp.hovered(),
                held,
                resp.has_focus(),
                selected,
            );
            if selected {
                ui.painter().hline(
                    cell.left() + 2.0..=cell.right() - 2.0,
                    cell.top() + 1.5,
                    Stroke::new(2.0, winxp::HOVER_GOLD),
                );
            }
        } else {
            let bare = !selected || pill.select(ui, resp.id, cell);
            let hot = bare && (resp.hovered() || resp.has_focus());
            paint_hover(ui, p, resp.id, cell, CornerRadius::same(4), hot);
            if resp.has_focus() {
                ui.painter().rect_stroke(
                    cell,
                    CornerRadius::same(4),
                    Stroke::new(1.0, p.border_focus),
                    StrokeKind::Inside,
                );
            }
        }
        let pos = Pos2::new(
            cell.center().x - galley.size().x * 0.5,
            row_galley_top(ui.painter(), cell.center().y, &galley),
        );
        let text_color = if p.macos9 && held {
            macos9::PAPER
        } else if selected || resp.hovered() || resp.has_focus() || p.classic_controls() {
            p.foreground
        } else {
            p.foreground_muted
        };
        ui.painter().galley_with_override_text_color(pos, galley, text_color);
        resp.widget_info(|| {
            WidgetInfo::selected(Role::RadioButton, ui.is_enabled(), selected, *label)
        });
        if resp.clicked() && !selected {
            picked = Some(*value);
        }
    }
    let fill = if p.high_contrast {
        p.surface_selected
    } else if p.dark {
        p.surface3
    } else {
        p.surface0
    };
    pill.paint_styled(ui, p, 4, fill);
    picked
}

/// An on/off switch. Returns whether it was flipped.
pub fn toggle_switch(ui: &mut Ui, p: &Palette, value: &mut bool, label: &str) -> bool {
    // The classic themes draw a check box, which is narrower.
    let width = if p.classic_controls() { 16.0 } else { 34.0 };
    let (rect, mut resp) = ui.allocate_exact_size(Vec2::new(width, 20.0), Sense::click());
    crate::render_cache::record_widget(&resp);
    if resp.clicked() {
        *value = !*value;
        resp.mark_changed();
    }
    let held = resp.is_pointer_button_down_on() && resp.hovered();
    if p.win2k {
        paint_check_box(ui, p, rect, &resp, *value);
        resp.widget_info(|| WidgetInfo::selected(Role::CheckBox, ui.is_enabled(), *value, label));
        return resp.changed();
    }
    if p.macos9 {
        let center = Pos2::new(rect.right() - 8.0, rect.center().y);
        macos9::choice(ui.painter(), center, *value, false, resp.hovered() || resp.has_focus(), held);
        resp.widget_info(|| WidgetInfo::selected(Role::CheckBox, ui.is_enabled(), *value, label));
        return resp.changed();
    }
    if p.nextstep {
        let center = Pos2::new(rect.right() - 8.0, rect.center().y);
        let hot = resp.hovered() || resp.has_focus();
        nextstep::choice(ui.painter(), center, *value, false, hot, held);
        resp.widget_info(|| WidgetInfo::selected(Role::CheckBox, ui.is_enabled(), *value, label));
        return resp.changed();
    }
    if p.winxp {
        let center = Pos2::new(rect.right() - 8.0, rect.center().y);
        winxp::paint_checkbox(
            ui.painter(),
            center,
            *value,
            resp.hovered() || resp.has_focus(),
            held,
        );
        if resp.has_focus() {
            paint_focus_ring(ui, p, rect, &resp);
        }
        resp.widget_info(|| WidgetInfo::selected(Role::CheckBox, ui.is_enabled(), *value, label));
        return resp.changed();
    }
    let on = flow::presence(resp.id.with("on"), *value);
    let (off_fill, off_knob) = if p.high_contrast || p.eink {
        (p.surface0, p.foreground)
    } else {
        (
            if p.dark { p.surface3 } else { p.surface4 },
            if p.dark { p.foreground } else { p.surface0 },
        )
    };
    let fill = off_fill.lerp_to_gamma(p.accent, on);
    if let Some(g) = p.glass {
        if on > 0.5 {
            let style = super::glass::GlassStyle::PrimaryButton;
            super::glass::paint_glass_control(ui.painter(), rect, 10.0, p, g, style, fill, on * 0.6);
        } else {
            // A field is as white as the knob in a light theme.
            if p.dark {
                let style = super::glass::GlassStyle::Field;
                super::glass::paint_glass_control(ui.painter(), rect, 10.0, p, g, style, fill, 0.0);
            } else {
                ui.painter().rect_filled(rect, CornerRadius::same(10), fill);
            }
            ui.painter().rect_stroke(
                rect,
                CornerRadius::same(10),
                Stroke::new(1.0, p.border_accent),
                StrokeKind::Inside,
            );
        }
    } else {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(10), fill);
    }
    if p.high_contrast || p.eink {
        if ui.is_enabled() {
            let edge = Stroke::new(1.0, p.border_accent);
            ui.painter().rect_stroke(rect, CornerRadius::same(10), edge, StrokeKind::Inside);
        } else if p.high_contrast {
            high_contrast::paint_unavailable(ui.painter(), p, rect);
        }
    }
    if resp.has_focus() {
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(10),
            Stroke::new(1.0, p.border_focus),
            StrokeKind::Inside,
        );
    } else if resp.hovered() {
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(10),
            Stroke::new(1.0, p.hover_border()),
            StrokeKind::Inside,
        );
    }
    let x = egui::lerp(rect.left() + 10.0..=rect.right() - 10.0, on);
    let knob = off_knob.lerp_to_gamma(p.on_accent(p.accent), on);
    if let Some(g) = p.glass {
        super::glass::paint_glass_orb(ui.painter(), Pos2::new(x, rect.center().y), 7.0, knob, g, 0.8);
    } else {
        ui.painter().circle_filled(Pos2::new(x, rect.center().y), 7.0, knob);
    }
    resp.widget_info(|| {
        WidgetInfo::selected(Role::CheckBox, ui.is_enabled(), *value, label)
    });
    resp.changed()
}

/// A check box at the right end of `rect`.
fn paint_check_box(ui: &Ui, p: &Palette, rect: Rect, resp: &Response, on: bool) {
    let center = Pos2::new(rect.right() - CLASSIC_BOX * 0.5 - 1.0, rect.center().y);
    let fill = if resp.is_pointer_button_down_on() && resp.hovered() { win2k::FACE } else { win2k::WINDOW };
    let square = paint_classic_box(ui, center, fill, on);
    if resp.has_focus() {
        win2k::paint_focus(ui.painter(), square.expand(2.0), Color32::BLACK);
    } else if resp.hovered() {
        ui.painter().rect_stroke(square.expand(1.0), 0, Stroke::new(1.0, p.border_focus), StrokeKind::Outside);
    }
}

/// The width of a checkbox in the Windows 2000 theme.
const CLASSIC_BOX: f32 = 13.0;

/// Paints that checkbox. Returns its place, which is on whole pixels.
fn paint_classic_box(ui: &Ui, center: Pos2, fill: Color32, on: bool) -> Rect {
    let square = snapped_square(ui, center, CLASSIC_BOX);
    win2k::paint_bevel(ui.painter(), square, fill, Edge::Sunken);
    if on {
        win2k::paint_glyph(ui.painter(), Glyph::Tick, square.center(), Color32::BLACK);
    }
    square
}

/// A bordered surface that spans the available width.
pub fn card<R>(ui: &mut Ui, p: &Palette, content: impl FnOnce(&mut Ui) -> R) -> R {
    let fill = if p.win2k || p.nextstep {
        Color32::TRANSPARENT
    } else if p.glass.is_some() {
        Color32::from_rgba_unmultiplied(p.surface1.r(), p.surface1.g(), p.surface1.b(), 212)
    } else {
        p.surface1
    };
    let shown = egui::Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(if p.winxp { 4 } else { 8 }))
        .inner_margin(egui::Margin::symmetric(16, 14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            content(ui)
        });
    if let Some(g) = p.glass {
        super::glass::paint_glass_overlay_chrome(ui.painter(), shown.response.rect, 8.0, g, 0.78);
    }
    shown.inner
}

/// A bordered block of code or a preview: a bar with a muted title and buttons, a rule, and the
/// content edge to edge below it.
pub fn titled_block(
    ui: &mut Ui,
    p: &Palette,
    title: &str,
    actions: impl FnOnce(&mut Ui),
    content: impl FnOnce(&mut Ui),
) {
    const BAR_HEIGHT: f32 = 32.0;
    let stroke = Stroke::new(1.0, p.border);
    let radius = CornerRadius::same(8);
    let block = egui::Frame::new()
        .fill(p.block_fill())
        .inner_margin(if p.win2k { 2.0 } else { 1.0 })
        .corner_radius(radius)
        .show(ui, |ui| {
            let width = ui.available_width();
            ui.set_width(width);
            ui.spacing_mut().item_spacing.y = 0.0;
            let (bar, _) =
                ui.allocate_exact_size(Vec2::new(width, ui_row(BAR_HEIGHT)), Sense::hover());
            if p.win2k {
                win2k::paint_bevel(ui.painter(), bar, win2k::FACE, Edge::RaisedThin);
            }
            let mut child = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(bar.shrink2(Vec2::new(4.0, 0.0)))
                    .layout(egui::Layout::right_to_left(Align::Center)),
            );
            child.spacing_mut().item_spacing.x = 4.0;
            actions(&mut child);
            let right = child.min_rect().left();
            paint_truncated_text(
                ui.painter(),
                bar.left() + 12.0,
                bar.center().y,
                right - bar.left() - 24.0,
                title,
                ui_font(Weight::Medium, 12.0),
                p.foreground_muted,
            );
            if !p.win2k {
                hairline(ui, p);
            }
            content(ui);
        });
    if p.win2k {
        win2k::paint_bevel(ui.painter(), block.response.rect, Color32::TRANSPARENT, Edge::Sunken);
        return;
    }
    // Paint last so horizontal scroll fades don't cover corners.
    if let Some(g) = p.glass {
        super::glass::paint_glass_overlay_chrome(ui.painter(), block.response.rect, 8.0, g, 0.72);
    }
    // Painted last: the fade of code that scrolls sideways would cover it at the corners.
    ui.painter()
        .rect_stroke(block.response.rect, radius, stroke, StrokeKind::Inside);
}

/// A command to run in a terminal, with a button that copies it.
pub fn command_box(ui: &mut Ui, p: &Palette, text: &str) {
    let width = ui.available_width();
    let galley = wrapped_galley(ui, text, ui_mono(12.0), p.foreground, (width - 52.0).max(0.0));
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, (galley.size().y + 16.0).round()), Sense::hover());
    ui.painter().rect(rect, 6, field_fill(p), Stroke::new(1.0, p.border), StrokeKind::Inside);
    let first_row = galley.rows.first().map_or(galley.size().y, |row| row.height());
    ui.painter().galley(rect.min + Vec2::new(12.0, 8.0), galley, p.foreground);
    let button = Rect::from_center_size(
        Pos2::new(rect.right() - 20.0, (rect.top() + 8.0 + first_row / 2.0).round()),
        Vec2::splat(24.0),
    );
    // A scope would let the next row start below the button instead of the box.
    copy_button(&mut ui.new_child(egui::UiBuilder::new().max_rect(button)), p, "Copy the command", text);
}

/// A copy button that shows a check mark for a moment after a click.
pub fn copy_button(ui: &mut Ui, p: &Palette, tooltip: &str, text: &str) {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(24.0), Sense::click());
    show_copy_button(ui, p, rect, resp, tooltip, text);
}

/// A [`copy_button`] that takes no space in the layout.
pub fn copy_button_at(ui: &Ui, p: &Palette, rect: Rect, id: egui::Id, tooltip: &str, text: &str) {
    let resp = ui.interact(rect, id, Sense::click());
    show_copy_button(ui, p, rect, resp, tooltip, text);
}

fn show_copy_button(ui: &Ui, p: &Palette, rect: Rect, resp: Response, tooltip: &str, text: &str) {
    if resp.clicked() {
        crate::clipboard::write_clipboard_text(ui.ctx(), text);
        mark_copied(ui, resp.id);
    }
    copy_icon(ui, resp.id, tooltip)
        .small()
        .paint(ui, p, rect, resp);
}

/// The copy button `id` as it looks now: a check mark for a moment after [`mark_copied`].
pub fn copy_icon<'a>(ui: &Ui, id: egui::Id, tooltip: &'a str) -> IconButton<'a> {
    const FEEDBACK_SECS: f64 = 1.5;
    let now = ui.input(|i| i.time);
    let copied_at = ui.data(|d| d.get_temp::<f64>(id.with("copied_at")));
    if copied_at.is_some_and(|at| now - at < FEEDBACK_SECS) {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(250));
        IconButton::new(Icon::Check, "Copied")
    } else {
        IconButton::new(Icon::Copy, tooltip)
    }
}

pub fn mark_copied(ui: &Ui, id: egui::Id) {
    let now = ui.input(|i| i.time);
    ui.data_mut(|d| d.insert_temp(id.with("copied_at"), now));
}

/// A rule across the available width.
pub fn hairline(ui: &mut Ui, p: &Palette) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    paint_hairline(ui, p, rect);
}

/// Paints a [`hairline`] at the top of `rect`.
pub fn paint_hairline(ui: &Ui, p: &Palette, rect: Rect) {
    if p.winxp {
        winxp::paint_divider(ui.painter(), rect);
        return;
    }
    for (y, share) in pixel_line(rect.top(), ui.pixels_per_point()) {
        let rect = Rect::from_x_y_ranges(rect.x_range(), y);
        ui.painter().rect_filled(rect, CornerRadius::ZERO, p.border.gamma_multiply(share));
    }
}

/// The whole pixels of a line one point thick that starts at `at`, and the pixel after them with
/// the share of it that the line covers. Borders look the same. Fills round their edges the same
/// way, so one that ends at `at` touches the line.
fn pixel_line(at: f32, ppp: f32) -> impl Iterator<Item = (Rangef, f32)> {
    let start = (at * ppp).round();
    let whole = ppp.floor().max(1.0);
    let part = (ppp - whole).max(0.0);
    [(start, whole, 1.0), (start + whole, 1.0, part)]
        .into_iter()
        .filter(|(_, _, share)| *share > 0.0)
        .map(move |(from, pixels, share)| (Rangef::new(from / ppp, (from + pixels) / ppp), share))
}

/// A vertical rule one point wide with its left edge at `x`. It ends on whole pixels, so the pieces
/// that adjacent rows draw meet without a gap or an overlap.
pub fn paint_vertical_rule(ui: &Ui, x: f32, y: Rangef, color: Color32) {
    for (rect, share) in vertical_rule_rects(x, y, ui.pixels_per_point()) {
        ui.painter().rect_filled(rect, CornerRadius::ZERO, color.gamma_multiply(share));
    }
}

fn vertical_rule_rects(x: f32, y: Rangef, ppp: f32) -> impl Iterator<Item = (Rect, f32)> {
    let snap = |v: f32| (v * ppp).round() / ppp;
    let y = Rangef::new(snap(y.min), snap(y.max));
    pixel_line(x, ppp).map(move |(x, share)| (Rect::from_x_y_ranges(x, y), share))
}

/// Scroll key delta (negative = up).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ScrollKey {
    Line(f32),
    Page(f32),
    End(f32),
}

const SCROLL_KEY: &str = "scroll_key";
const SCROLL_JUMP: &str = "scroll_jump";

impl ScrollKey {
    /// Takes a key press that no text field needs. Fields use Home, End and the arrows, and so
    /// does a focused button the arrows.
    pub fn take(ctx: &egui::Context) -> Option<Self> {
        let focused = ctx.memory(|m| m.focused());
        let typing = focused.is_some_and(|id| egui::TextEdit::load_state(ctx, id).is_some());
        ctx.input_mut(|i| {
            let mut pressed = |key| i.consume_key(egui::Modifiers::NONE, key);
            if pressed(egui::Key::PageUp) {
                Some(Self::Page(-1.0))
            } else if pressed(egui::Key::PageDown) {
                Some(Self::Page(1.0))
            } else if !typing && pressed(egui::Key::Home) {
                Some(Self::End(-1.0))
            } else if !typing && pressed(egui::Key::End) {
                Some(Self::End(1.0))
            } else if focused.is_none() && pressed(egui::Key::ArrowUp) {
                Some(Self::Line(-1.0))
            } else if focused.is_none() && pressed(egui::Key::ArrowDown) {
                Some(Self::Line(1.0))
            } else {
                None
            }
        })
    }

    /// Queues key for next [`scroll_with_key`] this frame.
    pub fn set(self, ctx: &egui::Context) {
        let frame = ctx.cumulative_frame_nr();
        ctx.data_mut(|d| {
            d.insert_temp(egui::Id::unique(SCROLL_KEY), self);
            if matches!(self, Self::End(_)) {
                d.insert_temp(egui::Id::unique(SCROLL_JUMP), frame);
            }
        });
    }

    /// The key left to the next [`scroll_with_key`] of this frame.
    pub fn pending(ctx: &egui::Context) -> Option<Self> {
        ctx.data(|d| d.get_temp(egui::Id::unique(SCROLL_KEY)))
    }

    /// Whether this frame's key jumps to an end. An area that animates its scrolling would get
    /// there two frames later, so it must not.
    pub fn jumps(ctx: &egui::Context) -> bool {
        ctx.data(|d| d.get_temp(egui::Id::unique(SCROLL_JUMP))) == Some(ctx.cumulative_frame_nr())
    }

    /// Takes an arrow key pressed in this frame, for a page on which the arrows do not scroll.
    pub fn take_line(ctx: &egui::Context) -> Option<f32> {
        let Self::Line(by) = Self::pending(ctx)? else { return None };
        Self::clear(ctx);
        Some(by)
    }

    pub fn clear(ctx: &egui::Context) {
        ctx.data_mut(|d| d.remove::<Self>(egui::Id::unique(SCROLL_KEY)));
    }
}

/// Scrolls by the key pressed in this frame. Call it in a scroll area that shows `height` points,
/// after its content, or right before the area. An area that is told to scroll but cannot shows a
/// fade for a moment, so `can_scroll` tells whether its content is higher.
pub fn scroll_with_key(ui: &Ui, height: f32, can_scroll: bool) {
    const LINE: f32 = 48.0;
    /// What a page keeps of the one before.
    const OVERLAP: f32 = 48.0;
    let key = ScrollKey::pending(ui.ctx());
    ScrollKey::clear(ui.ctx());
    if !can_scroll {
        return;
    }
    let down = match key {
        Some(ScrollKey::Line(n)) => n * LINE,
        Some(ScrollKey::Page(n)) => n * (height - OVERLAP).max(LINE),
        Some(ScrollKey::End(n)) => {
            // The area moves after its content is laid out.
            ui.ctx().request_discard("jumping to an end");
            // Further than any content.
            n * 1e7
        }
        None => return,
    };
    ui.scroll_with_delta(Vec2::new(0.0, -down));
}

/// Scrolls a centred column at most `max_width` wide, with the same margins on both sides.
pub fn page(ui: &mut Ui, id_salt: &str, max_width: f32, content: impl FnOnce(&mut Ui)) {
    page_shifted(ui, id_salt, max_width, 0.0, content);
}

/// Like [`page`], with the column `shift` further to the left.
pub fn page_shifted(ui: &mut Ui, id_salt: &str, max_width: f32, shift: f32, content: impl FnOnce(&mut Ui)) {
    let avail = ui.available_width();
    let width = page_column(avail, max_width);
    let left = (((avail - width) * 0.5).floor() - shift).max(0.0);
    let area = egui::ScrollArea::vertical().auto_shrink([false, false]);
    kept_scroll(ui, id_salt, area, |ui, area| {
        area.show(ui, |ui| {
            let bounds = ui.max_rect();
            let column = Rect::from_min_size(
                bounds.min + Vec2::new(left, 24.0),
                Vec2::new(width, (bounds.height() - 56.0).max(0.0)),
            );
            ui.scope_builder(
                egui::UiBuilder::new()
                    .max_rect(column)
                    .layout(egui::Layout::top_down(Align::Min)),
                |ui| {
                    ui.set_width(width);
                    content(ui);
                },
            );
            ui.add_space(32.0);
            let height = ui.clip_rect().height();
            scroll_with_key(ui, height, ui.min_rect().height() > height);
        })
    });
}

/// Content column width within `avail`.
pub fn page_column(avail: f32, max_width: f32) -> f32 {
    let margin = if avail < 560.0 { 16.0 } else { 24.0 };
    (avail - 2.0 * margin).clamp(200.0, max_width).floor()
}

/// A screen's title and one-line purpose, with actions on the right.
pub fn page_header(
    ui: &mut Ui,
    p: &Palette,
    title: &str,
    subtitle: &str,
    actions: impl FnOnce(&mut Ui),
) {
    ui.horizontal(|ui| {
        ui.set_min_height(ui_row(CONTROL_HEIGHT));
        ui.label(
            RichText::new(title)
                .font(ui_font(Weight::SemiBold, 20.0))
                .color(p.foreground),
        );
        ui.add_space(10.0);
        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            actions(ui);
        });
    });
    if !subtitle.is_empty() {
        ui.add_space(-2.0);
        ui.label(muted(p, subtitle));
    }
    if p.win2k {
        // The line under the name of a folder in its web view.
        ui.add_space(6.0);
        let size = Vec2::new(ui.available_width(), 2.0);
        let (line, _) = ui.allocate_exact_size(size, Sense::hover());
        win2k::paint_caption(ui.painter(), line, [win2k::SELECTION, win2k::DESKTOP, win2k::FACE]);
    }
    ui.add_space(14.0);
}

/// Secondary text at the interface size.
pub fn muted(p: &Palette, text: impl Into<String>) -> RichText {
    RichText::new(text)
        .font(ui_font(Weight::Regular, 13.0))
        .color(p.foreground_muted)
}

/// Key of the thread-local galley cache, with which steady-state frames shape no fonts and allocate
/// no `String` or `LayoutJob` for repeated labels, sidebar rows and tool headers.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct UiGalleyKey {
    /// 0 = truncated single-line, 1 = wrapped, 2 = no-wrap
    kind: u8,
    text_hash: u64,
    text_len: u32,
    font_size_bits: u32,
    family_hash: u64,
    color_u32: u32,
    max_width_q: u32,
    ppp_bits: u32,
    atlas_resets: u32,
    ctx_uid: u64,
}

fn fnv1a_str(s: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.as_bytes() {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn font_family_hash(family: &egui::FontFamily) -> u64 {
    match family {
        egui::FontFamily::Proportional => 1,
        egui::FontFamily::Monospace => 2,
        egui::FontFamily::Name(name) => fnv1a_str(name),
    }
}

type GalleyMap = std::collections::HashMap<UiGalleyKey, (Box<str>, Arc<egui::Galley>), FxBuildHasher>;

/// Laid out texts. What was not looked up since the newer half filled up is dropped.
#[derive(Default)]
struct GalleyCache {
    newer: GalleyMap,
    older: GalleyMap,
}

impl GalleyCache {
    const HALF: usize = 1024;

    fn get(&mut self, key: &UiGalleyKey, text: &str) -> Option<Arc<egui::Galley>> {
        if let Some((stored, galley)) = self.newer.get(key) {
            return (stored.as_ref() == text).then(|| Arc::clone(galley));
        }
        let (stored, galley) = self.older.remove(key)?;
        let found = (stored.as_ref() == text).then(|| Arc::clone(&galley));
        self.insert(*key, stored, galley);
        found
    }

    fn insert(&mut self, key: UiGalleyKey, text: Box<str>, galley: Arc<egui::Galley>) {
        if self.newer.len() >= Self::HALF {
            std::mem::swap(&mut self.newer, &mut self.older);
            self.newer.clear();
        }
        self.newer.insert(key, (text, galley));
    }
}

thread_local! {
    static UI_GALLEY_CACHE: std::cell::RefCell<GalleyCache> = std::cell::RefCell::default();
}

fn cached_galley(
    painter: &egui::Painter,
    kind: u8,
    text: &str,
    font_id: FontId,
    color: Color32,
    max_width: f32,
    build: impl FnOnce(FontId) -> Arc<egui::Galley>,
) -> Arc<egui::Galley> {
    let (ppp_bits, atlas_resets) = frame_render_metrics(painter.ctx());
    let ctx_uid = frame_ctx_uid();
    let key = UiGalleyKey {
        kind,
        text_hash: fnv1a_str(text),
        text_len: text.len() as u32,
        font_size_bits: font_id.size.to_bits(),
        family_hash: font_family_hash(&font_id.family),
        color_u32: u32::from_le_bytes(color.to_array()),
        max_width_q: if max_width.is_finite() {
            (max_width.max(0.0) * 2.0).round() as u32
        } else {
            u32::MAX
        },
        ppp_bits,
        atlas_resets,
        ctx_uid,
    };
    if let Some(hit) = UI_GALLEY_CACHE.with_borrow_mut(|cache| cache.get(&key, text)) {
        return hit;
    }
    let galley = build(font_id);
    UI_GALLEY_CACHE.with_borrow_mut(|cache| cache.insert(key, text.into(), Arc::clone(&galley)));
    galley
}

/// How many texts that begin with `start` this thread laid out and still keeps.
#[cfg(test)]
pub fn laid_out(start: &str) -> usize {
    UI_GALLEY_CACHE.with_borrow(|cache| {
        cache.newer.values().chain(cache.older.values()).filter(|(text, _)| text.starts_with(start)).count()
    })
}

/// Returns a cached single-line unwrapped galley.
pub fn cached_no_wrap_galley(
    painter: &egui::Painter,
    text: &str,
    font_id: FontId,
    color: Color32,
) -> Arc<egui::Galley> {
    cached_galley(painter, 2, text, font_id, color, f32::INFINITY, |fid| {
        painter.layout_no_wrap(text.to_owned(), fid, color)
    })
}

/// The top of a line of text on a row centred on `center_y`. Code, and other text up to 14 px,
/// stands on the baseline of 13 px text, so that the texts of a row line up. Larger text is centred.
pub fn row_text_top(painter: &egui::Painter, center_y: f32, font_id: &FontId, height: f32) -> f32 {
    if stands_on_row_baseline(font_id) {
        let galley = cached_no_wrap_galley(painter, "x", font_id.clone(), Color32::PLACEHOLDER);
        row_baseline(painter, center_y) - first_baseline(&galley)
    } else {
        text_pixel(painter, center_y - height * 0.5)
    }
}

/// The top of text that is already laid out, with its first line where [`row_text_top`] puts it.
pub fn row_galley_top(painter: &egui::Painter, center_y: f32, galley: &egui::Galley) -> f32 {
    let section = galley.job.sections.first();
    if section.is_some_and(|section| stands_on_row_baseline(&section.format.font_id)) {
        row_baseline(painter, center_y) - first_baseline(galley)
    } else {
        text_pixel(painter, center_y - galley.size().y * 0.5)
    }
}

fn stands_on_row_baseline(font_id: &FontId) -> bool {
    font_id.size <= ui_px(14.0) || font_id.family == egui::FontFamily::Monospace
}

/// The baseline of 13 px text centred on `center_y`.
fn row_baseline(painter: &egui::Painter, center_y: f32) -> f32 {
    let font = ui_font(Weight::Regular, 13.0);
    let galley = cached_no_wrap_galley(painter, "x", font, Color32::PLACEHOLDER);
    text_pixel(painter, center_y - galley.size().y * 0.5) + first_baseline(&galley)
}

/// How far the baseline of the first line is below the top of `galley`.
pub fn first_baseline(galley: &egui::Galley) -> f32 {
    let glyph = galley.rows.first().and_then(|row| Some((row, row.glyphs.first()?)));
    glyph.map_or(0.0, |(row, glyph)| row.pos.y + glyph.pos.y)
}

/// The whole pixel nearest to `y`. A half goes down the page even when `y` is a rounding error
/// short of it, or texts of one row could end up a pixel apart.
fn text_pixel(painter: &egui::Painter, y: f32) -> f32 {
    let scale = f32::from_bits(frame_render_metrics(painter.ctx()).0);
    (y * scale + 0.05).round() / scale
}

/// Paints single-line text using the thread-local galley cache. Returns the painted rect.
pub fn paint_cached_text(
    painter: &egui::Painter,
    pos: Pos2,
    anchor: Align2,
    text: impl AsRef<str>,
    font_id: FontId,
    color: Color32,
) -> Rect {
    let text = text.as_ref();
    if text.is_empty() {
        return Rect::from_min_size(pos, Vec2::ZERO);
    }
    // Colored when it is painted, so that another theme needs no other layout.
    let galley = cached_no_wrap_galley(painter, text, font_id.clone(), Color32::PLACEHOLDER);
    let mut rect = anchor.anchor_size(pos, galley.size());
    if anchor.y() == egui::Align::Center {
        let top = row_text_top(painter, pos.y, &font_id, rect.height());
        rect = rect.translate(Vec2::new(0.0, top - rect.top()));
    }
    painter.galley(rect.min, galley, color);
    rect
}

/// Cached wrapped galley at `width` using message line height.
pub fn wrapped_galley(
    ui: &Ui,
    text: &str,
    font_id: FontId,
    color: Color32,
    width: f32,
) -> Arc<egui::Galley> {
    let painter = ui.painter();
    cached_galley(painter, 1, text, font_id, color, width, |fid| {
        painter.layout_job(wrapped_job(text, fid, color, width))
    })
}

/// A [`wrapped_galley`] that is cut after `lines` lines.
pub fn lines_galley(
    ui: &Ui,
    text: &str,
    font_id: FontId,
    color: Color32,
    width: f32,
    lines: usize,
) -> Arc<egui::Galley> {
    let mut job = wrapped_job(text, font_id, color, width);
    job.wrap.max_rows = lines;
    elided_galley(ui.painter(), job)
}

/// A [`wrapped_galley`] with each line centred on the place where it is painted.
pub fn centered_galley(ui: &Ui, text: &str, font_id: FontId, color: Color32, width: f32) -> Arc<egui::Galley> {
    let painter = ui.painter();
    cached_galley(painter, 8, text, font_id, color, width, |fid| {
        let mut job = wrapped_job(text, fid, color, width);
        job.halign = egui::Align::Center;
        painter.layout_job(job)
    })
}

fn wrapped_job(text: &str, font_id: FontId, color: Color32, width: f32) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::single_section(
        text.to_owned(),
        egui::TextFormat {
            line_height: Some(crate::markdown::line_height(font_id.size, 1.4)),
            font_id,
            color,
            ..Default::default()
        },
    );
    job.wrap.max_width = width;
    job
}

/// Whole-pixel line height for [`message_editor`].
fn message_line(ui: &Ui, font_size: f32) -> f32 {
    crate::markdown::line_height(font_size, 1.4).round_to_pixels(ui.pixels_per_point())
}

/// Largest height of a message box: the whole lines that fit in 40 % of the window. A longer draft
/// scrolls instead of pushing the conversation out of view.
pub fn message_box_height(ui: &Ui, font_size: f32) -> f32 {
    let space = (ui.ctx().viewport_rect().height() * 0.4).max(96.0);
    let line = message_line(ui, font_size);
    (space / line).floor() * line
}

#[cfg(test)]
thread_local! {
    static COMPOSER_MARKDOWN_LAYOUTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// A text area for messages, at least `rows` lines tall, on the same line height as message text.
pub fn message_editor(
    ui: &mut Ui,
    p: &Palette,
    text: &mut String,
    id: egui::Id,
    font: FontId,
    hint: &str,
    rows: usize,
) -> Response {
    message_editor_inner(ui, p, text, id, font, hint, rows, None, None).0
}

/// Message textarea that also attaches clipboard images on context-menu Paste.
#[allow(clippy::too_many_arguments)]
pub fn message_editor_for_chat(
    ui: &mut Ui,
    p: &Palette,
    text: &mut String,
    id: egui::Id,
    font: FontId,
    hint: &str,
    rows: usize,
    next_image_id: u64,
) -> (Response, Vec<crate::clipboard::PastedImage>) {
    let markdown = MarkdownColors::for_palette(p);
    message_editor_inner(ui, p, text, id, font, hint, rows, Some(next_image_id), Some(markdown))
}

#[allow(clippy::too_many_arguments)]
fn message_editor_inner(
    ui: &mut Ui,
    p: &Palette,
    text: &mut String,
    id: egui::Id,
    font: FontId,
    hint: &str,
    rows: usize,
    next_image_id: Option<u64>,
    markdown: Option<MarkdownColors>,
) -> (Response, Vec<crate::clipboard::PastedImage>) {
    let hint_color = p.foreground_extra_muted;
    let hint = wrapped_galley(ui, hint, font.clone(), hint_color, ui.available_width());
    let mut min_height = message_line(ui, font.size) * rows as f32;
    if text.is_empty() {
        min_height = min_height.max(hint.size().y);
    }
    let under_caret = ui.painter().add(egui::Shape::Noop);
    let color = p.foreground;
    let (ppp_bits, atlas_resets) = frame_render_metrics(ui.ctx());
    let ctx_uid = frame_ctx_uid();
    // On edited frames TextEdit lays out the previous draft before processing input.
    // Reuse its galley. Masked layouts keep the exact source for the cache comparison.
    let reveal_id = id.with("reveal_secrets");
    let revealed_draft = markdown
        .and_then(|_| ui.ctx().data(|data| data.get_temp::<Arc<str>>(reveal_id)));
    let mut has_secret = false;
    #[derive(PartialEq)]
    struct GalleyKey {
        id: Id,
        font: FontId,
        color: Color32,
        markdown: Option<MarkdownColors>,
        revealed: bool,
        width: u32,
        ppp: u32,
        atlas: u32,
        ctx_uid: u64,
    }
    thread_local! {
        static LAST_EDITOR_GALLEY: std::cell::RefCell<Option<(GalleyKey, Arc<egui::Galley>, Option<String>)>> =
            const { std::cell::RefCell::new(None) };
    }
    let edit_font = font.clone();
    let mut layouter = |ui: &Ui, text: &dyn egui::TextBuffer, width: f32| {
        let s = text.as_str();
        let revealed = revealed_draft.as_deref() == Some(s);
        let key = GalleyKey {
            id,
            font: font.clone(),
            color,
            markdown,
            revealed,
            width: width.to_bits(),
            ppp: ppp_bits,
            atlas: atlas_resets,
            ctx_uid,
        };
        if let Some(hit) = LAST_EDITOR_GALLEY.with(|cell| {
            let guard = cell.borrow();
            let (cached_key, galley, source) = guard.as_ref()?;
            let matches = *cached_key == key && source.as_deref().unwrap_or(&galley.job.text) == s;
            matches.then(|| (Arc::clone(galley), source.is_some()))
        }) {
            has_secret = hit.1;
            return hit.0;
        }
        let masked = markdown.and_then(|_| crate::secret_mask::mask(s));
        has_secret = masked.is_some();
        let display = if revealed { s } else { masked.as_deref().unwrap_or(s) };
        let mut job = wrapped_job(display, font.clone(), color, width);
        let ready = markdown.is_none_or(|markdown| {
            #[cfg(test)]
            COMPOSER_MARKDOWN_LAYOUTS.with(|count| count.set(count.get() + 1));
            style_editor_markdown(&mut job, markdown, ui.ctx())
        });
        let galley = ui.painter().layout_job(job);
        if !ready {
            return galley;
        }
        LAST_EDITOR_GALLEY.with(|cell| {
            *cell.borrow_mut() = Some((key, Arc::clone(&galley), has_secret.then(|| s.to_owned())));
        });
        galley
    };
    let (resp, images) = show_text_edit_inner(
        ui,
        p,
        id,
        text,
        true,
        false,
        None,
        next_image_id,
        |ui, text| {
            let out = egui::TextEdit::multiline(text)
                .id(id)
                .font(edit_font)
                .layouter(&mut layouter)
                .frame(egui::Frame::NONE)
                .margin(egui::Margin::ZERO)
                .desired_rows(1)
                .min_size(Vec2::new(0.0, min_height))
                .desired_width(f32::INFINITY)
                .show(ui);
            let menu = spelling::paint(ui, p, &out);
            (out.response.response, menu)
        },
    );
    if text.is_empty() {
        paint_hint(ui, under_caret, id, resp.rect.min, hint);
    }
    let revealed = revealed_draft.as_deref() == Some(text.as_str());
    if revealed_draft.is_some() && !revealed {
        ui.ctx().data_mut(|data| data.remove::<Arc<str>>(reveal_id));
    }
    if has_secret && !text.is_empty() {
        let label = if revealed { "Hide secrets" } else { "Reveal secrets" };
        if TextButton::new(ButtonKind::Ghost, label).show(ui, p).clicked() {
            ui.ctx().data_mut(|data| {
                if revealed {
                    data.remove::<Arc<str>>(reveal_id);
                } else {
                    data.insert_temp(reveal_id, Arc::<str>::from(text.as_str()));
                }
            });
            ui.ctx().request_repaint();
        }
    }
    (resp, images)
}

/// Shows selectable text at `pos` without moving the layout cursor.
pub fn label_at(ui: &mut Ui, pos: Pos2, galley: Arc<egui::Galley>) {
    let rect = Rect::from_min_size(pos, galley.size());
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect));
    child.add(egui::Label::new(galley).selectable(true));
}

/// Dims the window behind the dialog of the area `panel`, and keeps the pointer and the Tab key
/// off it. Returns whether it was clicked, which closes the dialog.
pub fn dialog_backdrop(ctx: &egui::Context, p: &Palette, panel: egui::Id) -> bool {
    let order = egui::Order::Foreground;
    let screen = ctx.viewport_rect();
    let area = egui::Area::new(panel.with("backdrop")).order(order).fixed_pos(screen.min);
    let shown = area.show(ctx, |ui| {
        ctx.memory_mut(|m| m.set_modal_layer(ui.layer_id()));
        if p.win2k {
            win2k::paint_dialog_shade(ui.painter(), screen);
        } else {
            let alpha = if p.dark { 128 } else { 72 };
            ui.painter().rect_filled(screen, 0.0, Color32::from_black_alpha(alpha));
        }
        ui.allocate_response(screen.size(), Sense::click()).clicked()
    });
    // A click raises the backdrop. Without this it would cover the dialog that opens next.
    ctx.set_sublayer(shown.response.layer_id, egui::LayerId::new(order, panel));
    shown.inner
}

/// A dialog with a question, `width` wide where the window allows it. Returns the answer once there
/// is one. Escape and a click beside the dialog mean no.
pub fn confirm_dialog(
    ctx: &egui::Context,
    p: &Palette,
    id: &'static str,
    width: f32,
    title: &str,
    content: impl FnOnce(&mut Ui),
    confirm: TextButton,
) -> Option<bool> {
    let seen_key = Id::unique(id).with("confirm_dialog_seen_pass");
    let pass = ctx.cumulative_pass_nr();
    let just_opened = ctx
        .data(|d| d.get_temp::<u64>(seen_key))
        .is_none_or(|prev| pass.saturating_sub(prev) > 2);
    let answer = dialog_with_actions(ctx, p, id, width, title, content, |ui| {
        let response = confirm.show(ui, p);
        let cancel_resp = TextButton::new(ButtonKind::Secondary, "Cancel").show(ui, p);
        if just_opened && ui.ctx().memory(|m| m.focused()).is_none() {
            cancel_resp.request_focus();
            ui.ctx().request_repaint();
        }
        let accepted = clicked_alone(&response);
        (accepted || cancel_resp.clicked()).then_some(accepted)
    });
    if answer.is_some() {
        ctx.data_mut(|d| d.remove::<u64>(seen_key));
    } else {
        ctx.data_mut(|d| d.insert_temp(seen_key, pass));
    }
    answer
}

pub fn dialog_with_actions(
    ctx: &egui::Context,
    p: &Palette,
    id: &'static str,
    width: f32,
    title: &str,
    content: impl FnOnce(&mut Ui),
    actions: impl FnOnce(&mut Ui) -> Option<bool>,
) -> Option<bool> {
    const PAD: f32 = 20.0;
    let panel = Id::unique(id);
    let seen_key = panel.with("dialog_seen_pass");
    if !egui::Popup::is_any_open(ctx)
        && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
    {
        ctx.data_mut(|d| d.remove::<u64>(seen_key));
        return Some(false);
    }
    let pass = ctx.cumulative_pass_nr();
    let just_opened = ctx
        .data(|d| d.get_temp::<u64>(seen_key))
        .is_none_or(|prev| pass.saturating_sub(prev) > 2);
    if just_opened && let Some(old) = ctx.memory(|m| m.focused()) {
        ctx.memory_mut(|m| m.surrender_focus(old));
    }
    let mut cancel = dialog_backdrop(ctx, p, panel);
    let mut confirmed = false;
    let width = ((ctx.viewport_rect().width() - 32.0).min(width).floor() - 2.0 * PAD).max(0.0);
    let dialog = |ui: &mut Ui| {
        ui.set_width(width);
        ui.spacing_mut().item_spacing.y = 4.0;
        if p.winxp {
            cancel |= super::winxp_window::dialog_caption(ui, title, PAD);
            ui.add_space(6.0);
        } else {
            ui.label(RichText::new(title).font(ui_font(Weight::SemiBold, 15.0)).color(p.foreground));
            ui.add_space(8.0);
        }
        content(ui);
        ui.add_space(12.0);
        dialog_buttons(ui, |ui| {
            if let Some(answer) = actions(ui) {
                confirmed = answer;
                cancel |= !answer;
            }
        });
    };
    egui::Area::new(panel)
        .order(egui::Order::Foreground)
        .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
        .show(ctx, |ui| {
            let shown = egui::Frame::new()
                .fill(p.surface1)
                .stroke(Stroke::new(1.0, p.surface1.blend(p.border_accent)))
                .corner_radius(if p.macos9 || p.win2k || p.nextstep {
                    CornerRadius::ZERO
                } else if p.winxp {
                    CornerRadius::same(4)
                } else {
                    CornerRadius::same(12)
                })
                .shadow(ui.visuals().window_shadow)
                .inner_margin(egui::Margin::same(PAD as i8))
                .show(ui, dialog);
            if let Some(g) = p.glass {
                super::glass::paint_glass_overlay_chrome(ui.painter(), shown.response.rect, 12.0, g, 0.92);
            }
        });
    let answer = (confirmed || cancel).then_some(confirmed);
    if answer.is_some() {
        ctx.data_mut(|d| d.remove::<u64>(seen_key));
    } else {
        ctx.data_mut(|d| d.insert_temp(seen_key, pass));
    }
    answer
}

/// Scrolls the content of a dialog that is taller than `most`. The bar lies in the padding of the
/// dialog, beside the content.
pub fn dialog_scroll(ui: &mut Ui, most: f32, content: impl FnOnce(&mut Ui)) {
    // What a hovered row reaches beyond the text of the dialog.
    const OVERHANG: i8 = 4;
    const BAR_ROOM: f32 = 18.0;
    let (at, width) = (ui.cursor().min, ui.available_width());
    let overhang = f32::from(OVERHANG);
    let area = Rect::from_min_size(at - Vec2::new(overhang, 0.0), Vec2::new(overhang + width + BAR_ROOM, most));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(area));
    egui::ScrollArea::vertical().max_height(most).auto_shrink([false, true]).show(&mut child, |ui| {
        egui::Frame::new().inner_margin(egui::Margin { left: OVERHANG, ..Default::default() }).show(ui, |ui| {
            ui.set_width(width);
            content(ui);
        });
    });
    ui.advance_cursor_after_rect(Rect::from_min_size(at, Vec2::new(width, child.min_rect().height())));
}

/// The buttons below the content of a dialog, from the right. The row has a height of its own, as a
/// centred layout would fill the height that the dialog had before.
pub fn dialog_buttons(ui: &mut Ui, buttons: impl FnOnce(&mut Ui)) {
    let size = Vec2::new(ui.available_width(), ui_row(CONTROL_HEIGHT));
    ui.allocate_ui_with_layout(size, egui::Layout::right_to_left(Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        buttons(ui);
    });
}

/// The size of a stepper whose number has a room of `width`: 40 px in [`stepper`].
pub fn stepper_size(width: f32) -> Vec2 {
    Vec2::new(ui_row(width + 48.0) + 8.0, ui_row(24.0))
}

/// A number that can be typed or dragged, between two buttons.
pub fn stepper(ui: &mut Ui, p: &Palette, name: &str, value: &mut usize, range: RangeInclusive<usize>, step: usize) {
    stepper_in_words(ui, p, name, value, range, step, 40.0, |number| number.to_string());
}

/// A [`stepper`] that shows its number as `words`, in a room of `width`. The buttons go to the next
/// multiple of `step`.
#[allow(clippy::too_many_arguments)]
pub fn stepper_in_words(
    ui: &mut Ui,
    p: &Palette,
    name: &str,
    value: &mut usize,
    range: RangeInclusive<usize>,
    step: usize,
    width: f32,
    words: impl Fn(usize) -> String,
) {
    let (least, most, now) = (*range.start(), *range.end(), *value);
    let button = |ui: &mut Ui, icon, tooltip: String, is_on: bool| {
        let button = IconButton::new(icon, &tooltip).small();
        ui.add_enabled_ui(is_on, |ui| button.show(ui, p)).inner.clicked()
    };
    ui.allocate_ui_with_layout(stepper_size(width), egui::Layout::left_to_right(Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        if button(ui, Icon::Minus, format!("{name}: less"), now > least) {
            *value = (now.saturating_sub(1) / step * step).max(least);
        }
        ui.scope(|ui| {
            let style = ui.style_mut();
            // Its usual padding makes the number larger than its room, which moves the second button.
            style.spacing.button_padding = Vec2::new(2.0, 0.0);
            style.text_styles.insert(style.drag_value_text_style.clone(), ui_font(Weight::Medium, 13.0));
            let visuals = &mut style.visuals;
            visuals.override_text_color = Some(p.foreground);
            visuals.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
            visuals.widgets.inactive.bg_stroke = Stroke::NONE;
            let digits = |text: &str| text.chars().filter(char::is_ascii_digit).collect::<String>().parse().ok();
            let number = egui::DragValue::new(&mut *value)
                .range(range)
                .speed(0.05 * step as f32)
                .custom_formatter(|number, _| words(number as usize))
                .custom_parser(digits);
            let resp = ui.add_sized(Vec2::new(ui_row(width), ui_row(22.0)), number);
            resp.widget_info(|| WidgetInfo { label: Some(name.into()), ..WidgetInfo::drag_value(true, *value as f64) });
        });
        if button(ui, Icon::Plus, format!("{name}: more"), now < most) {
            *value = ((now / step + 1) * step).min(most);
        }
    });
}

/// A name with its value beside it, or below it where there is little room.
pub fn fact_row(ui: &mut Ui, p: &Palette, name: &str, value: &str) {
    let width = ui.available_width();
    let font = ui_font(Weight::Regular, 13.0);
    if width < ui_row(380.0) {
        ui.label(RichText::new(name).font(ui_font(Weight::Regular, 12.0)).color(p.foreground_muted));
        ui.add(egui::Label::new(RichText::new(value).font(font).color(p.foreground)).wrap());
        ui.add_space(4.0);
        return;
    }
    let column = ui_row(160.0);
    let galley = wrapped_galley(ui, value, font.clone(), p.foreground, (width - column).max(0.0));
    let line = galley.rows.first().map_or(0.0, |row| row.height());
    let size = Vec2::new(width, ui_row(24.0) + galley.size().y - line);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let center = rect.top() + ui_row(12.0);
    paint_truncated_text(
        ui.painter(),
        rect.left(),
        center,
        (column - 12.0).max(0.0),
        name,
        font,
        p.foreground_muted,
    );
    let top = row_galley_top(ui.painter(), center, &galley);
    label_at(ui, Pos2::new(rect.left() + column, top), galley);
}

/// A tinted message with an icon.
pub fn notice(ui: &mut Ui, p: &Palette, icon: Icon, tone: Tone, message: &str) {
    let (fill, border) = if p.win2k {
        (win2k::INFO, Color32::BLACK)
    } else if p.winxp {
        (winxp::INFO, winxp::BORDER)
    } else if p.high_contrast {
        (high_contrast::neutral(p), tone.color(p))
    } else {
        (tone.fill(p).gamma_multiply(0.1), tone.fill(p).gamma_multiply(0.25))
    };
    let tint = p.status_text(tone.color(p), p.surface1.blend(fill));
    egui::Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(CornerRadius::same(if p.winxp { 4 } else { 8 }))
        .inner_margin(egui::Margin::symmetric(12, 8))
        .show(ui, |ui| icon_line(ui, p, icon, tint, message));
}

/// Full-width text with leading icon on first line.
pub fn icon_line(ui: &mut Ui, p: &Palette, icon: Icon, tint: Color32, text: &str) {
    let width = ui.available_width();
    let font = ui_font(Weight::Regular, 13.0);
    let galley = wrapped_galley(ui, text, font, p.foreground, (width - 24.0).max(0.0));
    let first_row = galley.rows.first().map_or(18.0, |row| row.size.y);
    let size = Vec2::new(width, galley.size().y);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let icon_at = Pos2::new(rect.left() + 8.0, rect.top() + first_row * 0.5);
    paint_icon(ui, icon, icon_at, 16.0, tint);
    label_at(ui, rect.min + Vec2::new(24.0, 0.0), galley);
}

/// Widest line of an empty state's hint.
const EMPTY_STATE_WIDTH: f32 = 440.0;
const EMPTY_STATE_MARGIN: f32 = 16.0;

/// An icon, a title and a hint in the middle of the remaining space. Returns whether the action
/// button was clicked.
pub fn empty_state(
    ui: &mut Ui,
    p: &Palette,
    icon: Icon,
    title: &str,
    detail: &str,
    action: Option<TextButton<'_>>,
) -> bool {
    let block = 44.0
        + 12.0
        + ui_row(20.0)
        + if detail.is_empty() { 0.0 } else { ui_row(22.0) }
        + if action.is_some() { 16.0 + ui_row(CONTROL_HEIGHT) } else { 0.0 };
    ui.add_space(((ui.available_height() - block) * 0.46).max(24.0));
    let mut clicked = false;
    ui.vertical_centered(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(44.0), Sense::hover());
        if p.win2k {
            paint_icon(ui, icon, rect.center(), 32.0, p.foreground);
        } else {
            ui.painter().rect(
                rect,
                CornerRadius::same(12),
                p.surface1,
                Stroke::new(1.0, p.border),
                StrokeKind::Inside,
            );
            paint_icon(ui, icon, rect.center(), 20.0, p.foreground_muted);
        }
        ui.add_space(12.0);
        ui.label(
            RichText::new(title)
                .font(ui_font(Weight::Medium, 14.0))
                .color(p.foreground),
        );
        if !detail.is_empty() {
            ui.add_space(4.0);
            ui.scope(|ui| {
                ui.set_max_width((ui.available_width() - 2.0 * EMPTY_STATE_MARGIN).max(0.0).min(EMPTY_STATE_WIDTH));
                ui.add(egui::Label::new(muted(p, detail)).selectable(true));
            });
        }
        if let Some(action) = action {
            ui.add_space(16.0);
            clicked = action.show(ui, p).clicked();
        }
    });
    clicked
}

/// Smooth `0.0..=1.0` pulse phase for active warning indicators. Halfway in Zen Mode.
pub fn pulse_phase(anim_time: f64) -> f32 {
    if !motion::effect(Effect::StatusMotion) {
        return 0.5;
    }
    ((anim_time * 3.5).sin() * 0.5 + 0.5) as f32
}

/// [`paint_truncated_text`] pulsing between two tints (running tool label).
#[allow(clippy::too_many_arguments)]
pub fn paint_pulsing_text(
    painter: &egui::Painter,
    left_x: f32,
    center_y: f32,
    max_width: f32,
    text: &str,
    font_id: FontId,
    base: Color32,
    bright: Color32,
    anim_time: f64,
) -> f32 {
    if max_width <= 8.0 || text.is_empty() {
        return 0.0;
    }
    let galley = truncated_galley(painter, text, font_id.clone(), base, max_width);
    let size = galley.size();
    let pos = Pos2::new(left_x, row_text_top(painter, center_y, &font_id, size.y));
    if !motion::effect(Effect::StatusMotion) {
        painter.galley(pos, galley, base);
        return size.x;
    }
    let area = Rect::from_min_size(pos, size);
    crate::render_cache::mark_unbaked();
    pane::moving(painter, area, anim_time, move |painter, time| {
        let phase = ((time * 2.2).sin() * 0.5 + 0.5) as f32;
        painter.galley_with_override_text_color(pos, Arc::clone(&galley), base.lerp_to_gamma(bright, phase));
    });
    size.x
}

/// Paints vertically centered line at `at` with sweeping highlight.
pub fn paint_shimmer_text(
    painter: &egui::Painter,
    at: Pos2,
    text: String,
    font: FontId,
    base: Color32,
    bright: Color32,
    anim_time: f64,
) {
    let galley = cached_no_wrap_galley(painter, &text, font, base);
    let pos = Pos2::new(at.x, row_galley_top(painter, at.y, &galley));
    if !motion::effect(Effect::StatusMotion) {
        painter.galley(pos, galley, base);
        return;
    }
    let area = Rect::from_min_size(pos, galley.size());
    pane::moving(painter, area, anim_time, move |painter, time| {
        let idx = painter.add(shimmer_shape(pos, &galley, base, bright, time));
        if !motion::is_calm() {
            crate::render_cache::record_shimmer_text(painter, idx, pos, &galley, base, bright);
        }
    });
}

/// A text at `anim_time` with a light that sweeps along it.
fn shimmer_shape(
    pos: Pos2,
    base_galley: &Arc<egui::Galley>,
    base: Color32,
    bright: Color32,
    anim_time: f64,
) -> egui::Shape {
    const PERIOD: f64 = 1.8;
    const HALF_WIDTH: f32 = 36.0;
    let size = base_galley.size();
    let sweep = (anim_time / PERIOD).fract() as f32;
    let light = egui::lerp(-HALF_WIDTH..=size.x + HALF_WIDTH, sweep);
    let mut galley = (**base_galley).clone();
    for row in &mut galley.rows {
        for vertex in &mut Arc::make_mut(&mut row.row).visuals.mesh.vertices {
            let near = 1.0 - ((vertex.pos.x - light).abs() / HALF_WIDTH).min(1.0);
            vertex.color = base.lerp_to_gamma(bright, near * near * (3.0 - 2.0 * near));
        }
    }
    egui::epaint::TextShape::new(pos, Arc::new(galley), base).into()
}

pub fn truncated_galley(
    painter: &egui::Painter,
    text: &str,
    font_id: FontId,
    color: Color32,
    max_width: f32,
) -> Arc<egui::Galley> {
    cached_galley(painter, 0, text, font_id, color, max_width, |fid| {
        let mut job = egui::text::LayoutJob::single_section(
            text.to_owned(),
            egui::TextFormat {
                font_id: fid,
                color,
                ..Default::default()
            },
        );
        job.wrap = egui::text::TextWrapping::truncate_at_width(max_width.max(0.0));
        elided_galley(painter, job)
    })
}

/// Lays out text that `job` cuts with an ellipsis, without a space or another dot before it.
pub fn elided_galley(painter: &egui::Painter, job: egui::text::LayoutJob) -> Arc<egui::Galley> {
    let galley = painter.layout_job(job);
    if !galley.elided {
        return galley;
    }
    let chars = |row: &egui::epaint::text::PlacedRow| row.char_count_including_newline().0;
    let shown: usize = galley.rows.iter().map(chars).sum();
    let kept: String = galley.job.text.chars().take(shown.saturating_sub(1)).collect();
    let trimmed = kept.trim_end_matches(|c: char| c.is_whitespace() || matches!(c, '.' | ',' | '·'));
    if trimmed.len() == kept.len() || trimmed.is_empty() {
        return galley;
    }
    let mut job = (*galley.job).clone();
    job.text = format!("{trimmed}…");
    // The ellipsis has the format of the text before it.
    job.sections.retain(|section| section.byte_range.start.0 < trimmed.len());
    if let Some(last) = job.sections.last_mut() {
        last.byte_range.end = egui::text::ByteIndex(job.text.len());
    }
    let mut galley = painter.layout_job(job);
    Arc::make_mut(&mut galley).elided = true;
    galley
}

/// Keeps the end of a path or filename when cutting it to one line.
pub fn middle_elided_galley(
    painter: &egui::Painter,
    text: &str,
    font: FontId,
    color: Color32,
    width: f32,
) -> Arc<egui::Galley> {
    middle_elided_galley_inner(painter, text, font, color, width, false)
}

/// Like [`middle_elided_galley`], rendered in italics for secondary entries such as ignored files.
pub fn middle_elided_galley_italic(
    painter: &egui::Painter,
    text: &str,
    font: FontId,
    color: Color32,
    width: f32,
) -> Arc<egui::Galley> {
    middle_elided_galley_inner(painter, text, font, color, width, true)
}

fn middle_elided_galley_inner(
    painter: &egui::Painter,
    text: &str,
    font: FontId,
    color: Color32,
    width: f32,
    italics: bool,
) -> Arc<egui::Galley> {
    let kind = if italics { 9 } else { 7 };
    cached_galley(painter, kind, text, font, color, width, |font| {
        let width = (width.max(0.0) * 2.0).round() * 0.5;
        let layout = |text: String| {
            let mut job = egui::text::LayoutJob::simple_singleline(text, font.clone(), color);
            if italics {
                for section in &mut job.sections {
                    section.format.italics = true;
                }
            }
            job.break_on_newline = false;
            painter.layout_job(job)
        };
        let full = layout(text.to_owned());
        if full.size().x <= width {
            return full;
        }
        let ellipsis = layout("…".into());
        let budget = width - ellipsis.size().x;
        if budget <= 0.0 {
            return layout(String::new());
        }
        let indices: Vec<_> = text.char_indices().map(|(i, _)| i).collect();
        let Some(row) = full.rows.first().filter(|row| row.glyphs.len() == indices.len()) else {
            return ellipsis;
        };
        let glyphs = &row.glyphs;
        let tail_width = |i: usize| glyphs.last().unwrap().max_x() - glyphs[i].pos.x;
        let tail_start = text.rfind(['/', '\\']).unwrap_or(0);
        let mut tail = indices.partition_point(|&i| i < tail_start);
        if tail == 0 || tail == indices.len() || tail_width(tail) > budget {
            tail = (0..indices.len())
                .rev()
                .take_while(|&i| tail_width(i) <= budget * 0.65)
                .last()
                .unwrap_or(indices.len() - 1);
        }
        let prefix_room = budget - tail_width(tail);
        let head = glyphs[..tail].partition_point(|glyph| glyph.max_x() <= prefix_room);
        let suffix = &text[indices[tail]..];
        // Kerning beside the ellipsis can make the line wider than the sum of its parts.
        (0..=head)
            .rev()
            .map(|head| layout(format!("{}…{suffix}", &text[..indices[head]])))
            .find(|line| line.size().x <= width)
            .unwrap_or(ellipsis)
    })
}

/// Paints one line from `left_x`, centred on `center_y` and cut with an ellipsis at `max_width`.
/// Returns the width it took.
pub fn paint_truncated_text(
    painter: &egui::Painter,
    left_x: f32,
    center_y: f32,
    max_width: f32,
    text: &str,
    font_id: FontId,
    color: Color32,
) -> f32 {
    if max_width <= 8.0 || text.is_empty() {
        return 0.0;
    }
    let galley = truncated_galley(painter, text, font_id.clone(), Color32::PLACEHOLDER, max_width);
    let size = galley.size();
    let top = row_text_top(painter, center_y, &font_id, size.y);
    painter.galley(Pos2::new(left_x, top), galley, color);
    size.x
}

/// Like [`paint_truncated_text`], but cut in the middle: the end of a path says the most. Returns
/// the width it took and whether it was cut.
pub fn paint_path(
    painter: &egui::Painter,
    left_x: f32,
    center_y: f32,
    max_width: f32,
    path: &str,
    font_id: FontId,
    color: Color32,
) -> (f32, bool) {
    if max_width <= 8.0 || path.is_empty() {
        return (0.0, !path.is_empty());
    }
    let galley = middle_elided_galley(painter, path, font_id.clone(), color, max_width);
    let (size, is_cut) = (galley.size(), galley.text() != path);
    painter.galley(Pos2::new(left_x, row_text_top(painter, center_y, &font_id, size.y)), galley, color);
    (size.x, is_cut)
}

/// `text` as a `RichText` at an interface size.
pub fn ui_text(text: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(text).size(ui_px(size)).color(color)
}

/// Baselines, in physical pixels, of the texts that `content` paints at `ppp` pixels per point.
#[cfg(test)]
pub fn text_baselines(ppp: f32, mut content: impl FnMut(&mut Ui)) -> Vec<f32> {
    let ctx = egui::Context::default();
    let fonts = fastframe_fonts::FontSetup::default().primary(fastframe_fonts::Primary::Inter);
    ctx.set_fonts(fonts.definitions());
    let mut baselines = Vec::new();
    // The scale takes effect in the second frame.
    for _ in 0..2 {
        let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0)));
        let mut input = egui::RawInput { screen_rect, ..Default::default() };
        input.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(ppp);
        let output = ctx.run_ui(input, &mut content);
        let texts = output.shapes.iter().filter_map(|clipped| match &clipped.shape {
            egui::Shape::Text(text) if !text.galley.text().is_empty() => Some(text),
            _ => None,
        });
        baselines = texts.map(|text| ((text.pos.y + first_baseline(&text.galley)) * ppp).round()).collect();
        output.drop_without_applying_deltas();
    }
    baselines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_scrolled_to_is_clear_of_the_fades() {
        let ctx = egui::Context::default();
        let spacing = ctx.global_style().spacing.clone();
        let clear = spacing.scroll.fade.size..=spacing.scroll.fade.size + spacing.item_spacing.y;
        let row_of = |shown: usize| {
            let mut place = (Rect::NOTHING, Rect::NOTHING);
            for pass in 0..40 {
                let output = ctx.run_ui(egui::RawInput::default(), |ui| {
                    let list = egui::ScrollArea::vertical().max_height(120.0).animated(false).show(ui, |ui| {
                        for i in 0..20 {
                            let (row, _) = ui.allocate_exact_size(Vec2::new(100.0, 30.0), Sense::hover());
                            if i == shown {
                                place.0 = row;
                                if pass == 1 {
                                    scroll_into_view(ui, row);
                                }
                            }
                        }
                    });
                    place.1 = list.inner_rect;
                });
                output.drop_without_applying_deltas();
            }
            place
        };
        let (row, view) = row_of(10);
        assert!(clear.contains(&(view.bottom() - row.bottom())), "{row:?} in {view:?}");
        let (row, view) = row_of(4);
        assert!(clear.contains(&(row.top() - view.top())), "{row:?} in {view:?}");
        let (row, view) = row_of(0);
        assert_eq!(row.top(), view.top());
    }

    #[test]
    fn a_disabled_button_wraps_like_an_enabled_one() {
        let ctx = egui::Context::default();
        let p = Palette::for_theme(ThemeKind::Light);
        for width in [150.0, 180.0, 330.0, 600.0] {
            let mut places = Vec::new();
            for enabled in [true, false] {
                let output = ctx.run_ui(egui::RawInput::default(), |ui| {
                    ui.set_max_width(width);
                    ui.horizontal_wrapped(|ui| {
                        for label in ["Check for updates", "Update all (2)", "Restart"] {
                            let button = TextButton::new(ButtonKind::Secondary, label).enabled(enabled);
                            places.push((button.show(ui, &p).rect, None));
                        }
                    });
                    let next = ui.button("Next");
                    places.push((next.rect, Some(next.id)));
                });
                output.drop_without_applying_deltas();
            }
            let (enabled, disabled) = places.split_at(places.len() / 2);
            assert_eq!(enabled, disabled, "{width}");
        }
    }

    #[test]
    fn a_disabled_main_action_keeps_a_readable_label() {
        for theme in [ThemeKind::Light, ThemeKind::PaseoDark, ThemeKind::Zinc, ThemeKind::LiquidGlass] {
            let p = Palette::for_theme(theme);
            let draw = |kind| {
                let ctx = egui::Context::default();
                let mut out = ctx.run_ui(Default::default(), |ui| {
                    TextButton::new(kind, "Add account").enabled(false).show(ui, &p);
                });
                out.textures_delta.clear();
                format!("{:?}", out.shapes)
            };
            assert_eq!(draw(ButtonKind::Primary), draw(ButtonKind::Secondary), "{theme:?}");
        }
    }

    #[test]
    fn a_click_on_the_description_picks_a_choice() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let p = Palette::for_theme(ThemeKind::Light);
        let mut picked = 0;
        let mut frame = |events| {
            let input = egui::RawInput { events, ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| {
                for (index, name) in ["Codex", "Grok"].into_iter().enumerate() {
                    if radio_row(ui, &p, picked == index, Some("codex"), name, "What it does").clicked() {
                        picked = index;
                    }
                    ui.add_space(24.0);
                }
            });
            let at = out.shapes.iter().filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == "What it does" => Some(text.visual_bounding_rect().center()),
                _ => None,
            });
            let at = at.last().unwrap();
            let nodes = out.platform_output.accesskit_update.take().unwrap().nodes;
            out.drop_without_applying_deltas();
            let chosen = nodes.iter().find(|(_, node)| node.is_selected() == Some(true) || node.toggled() == Some(egui::accesskit::Toggled::True));
            (at, chosen.and_then(|(_, node)| node.label().map(str::to_owned)))
        };
        let (at, name) = frame(vec![]);
        assert_eq!(name.as_deref(), Some("Codex: What it does"));
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(vec![egui::Event::PointerMoved(at)]);
        frame(vec![button(true)]);
        frame(vec![button(false)]);
        assert_eq!(frame(vec![]).1.as_deref(), Some("Grok: What it does"));
    }

    #[test]
    fn a_stepper_keeps_its_width_for_every_number() {
        let ctx = egui::Context::default();
        ctx.set_fonts(
            fastframe_fonts::FontSetup::default()
                .primary(fastframe_fonts::Primary::Inter)
                .definitions(),
        );
        let p = Palette::for_theme(crate::theme::ThemeKind::Light);
        for (width, words) in [(44.0, "100%"), (72.0, "Automatic")] {
            let mut size = Vec2::ZERO;
            let output = ctx.run_ui(Default::default(), |ui| {
                let show = |ui: &mut Ui| stepper_in_words(ui, &p, "Share", &mut 5, 0..=9, 1, width, |_| words.into());
                size = ui.scope(show).response.rect.size();
            });
            output.drop_without_applying_deltas();
            assert_eq!(size, Vec2::new(ui_row(width + 48.0) + 8.0, ui_row(24.0)), "{words}");
        }
    }

    fn assert_picker_detail(output: &egui::FullOutput, label: &str, detail: &str) {
        let position = |value: &str| {
            output.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Text(t) if t.galley.text() == value => Some(t.visual_bounding_rect().center()),
                _ => None,
            }).expect(value)
        };
        let name = position(label);
        let rate = position(detail);
        assert!(rate.x > name.x && (rate.y - name.y).abs() < 3.0, "{label} · {detail}");
    }

    #[test]
    fn reasoning_and_speed_are_separate_in_the_picker() {
        let (ctx, state) = crate::ui::tests::test_ctx_and_state();
        let options: Vec<ThinkingOption> = serde_json::from_str(
            r#"[{"id":"high"}, {"id":"max"}, {"id":"ultra"}, {"id":"ultrafast","label":"Ultrafast"}]"#,
        ).unwrap();
        let mut output = ctx.run_ui(Default::default(), |ui| {
            ui.set_width(thinking_menu_width() - 10.0);
            thinking_menu(ui, &state.palette, &options, Some("max"), "codex", "gpt-6.2-astra");
        });
        output.textures_delta.clear();
        for (label, detail) in [
            ("High", "More tokens"), ("Max", "High token use"),
            ("Ultra", "Max + subagents"), ("Ultrafast", "6× included"),
        ] {
            assert_picker_detail(&output, label, detail);
        }
    }

    #[test]
    fn opus_sample_is_visible_next_to_max() {
        let (ctx, state) = crate::ui::tests::test_ctx_and_state();
        let options: Vec<ThinkingOption> = serde_json::from_str(r#"[{"id":"xhigh"}, {"id":"max"}]"#).unwrap();
        let mut output = ctx.run_ui(Default::default(), |ui| {
            ui.set_width(thinking_menu_width() - 10.0);
            thinking_menu(ui, &state.palette, &options, Some("max"), "claude", "claude-opus-5-5");
        });
        output.textures_delta.clear();
        assert_picker_detail(&output, "Max", "5–10× vs Extra high (sample)");
        assert_picker_detail(&output, "Extra high", "Ultrathink · more tokens");
    }

    #[test]
    fn model_picker_shows_usage_even_without_reasoning_options() {
        let (ctx, state) = crate::ui::tests::test_ctx_and_state();
        let id = "grok-4.7";
        let models = [AgentModelDefinition { id: id.into(), label: "Grok 4.7".into(), ..Default::default() }];
        let mut output = ctx.run_ui(Default::default(), |ui| {
            ui.set_width(model_menu_width(ui, "grok", &models, false) - 10.0);
            model_menu(ui, &state.palette, "grok", &models, Some(id), false, 0.0);
        });
        output.textures_delta.clear();
        assert_picker_detail(&output, "Grok 4.7", "Fast 2× · 3× over 256K");
    }

    #[test]
    fn picker_features_one_newest_model_per_tier() {
        let models = [
            "gpt-6.2-astra", "gpt-6.1-sol", "gpt-6.3-astra", "gpt-6.2-sol",
            "gpt-6.1-terra", "gpt-5.6-luna", "gpt-6-luna", "custom",
        ].map(|id| AgentModelDefinition { id: id.into(), ..Default::default() });
        let tiers = models.each_ref().map(ModelTier::for_model);
        assert_eq!(featured_models(&models, &tiers), [Some(2), Some(3), Some(4), Some(6), None]);
        assert!(tiers[2].icon_size() > tiers[3].icon_size());
        assert!(tiers[3].icon_size() > tiers[4].icon_size());
        assert!(tiers[4].icon_size() > tiers[6].icon_size());
    }

    #[test]
    fn picker_handles_catalog_names_from_other_providers() {
        let models = [
            "anthropic/claude-opus-5-5", "anthropic/claude-opus-5-6",
            "anthropic/claude-sonnet-5", "google/gemini-3-flash",
            "google/gemini-3-flash-lite", "custom",
        ].map(|id| AgentModelDefinition { id: id.into(), ..Default::default() });
        let tiers = models.each_ref().map(ModelTier::for_model);
        assert_eq!(featured_models(&models, &tiers), [Some(1), Some(2), Some(3), Some(4), None]);
        assert_eq!(featured_models(&models[5..], &tiers[5..]), [None, None, None, None, Some(0)]);
    }

    use crate::theme::ThemeKind;

    const SCALES: [f32; 5] = [1.0, 1.25, 1.5, 1.75, 2.0];

    /// Kept parts were painted at different times, so each adds another number to the time of the frame.
    #[test]
    fn spinners_that_look_the_same_share_one_arc_in_a_frame() {
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(Default::default(), |ui| {
            let made = |now: f64| {
                let before = SPINNER_ARCS_MADE.get();
                for started in [0.1, 0.7, 12.3, 456.789] {
                    let ahead = 500.0 - started;
                    spinner_arc(ui.ctx(), 5.0, Color32::RED, now + started + ahead - 500.0);
                }
                SPINNER_ARCS_MADE.get() - before
            };
            assert_eq!([made(1000.1), made(1000.1 + 1.0 / 120.0)], [1, 1]);
            let of = |radius, color| spinner_arc(ui.ctx(), radius, color, 3.0);
            assert_ne!(of(5.0, Color32::RED), of(6.0, Color32::RED));
            assert_ne!(of(5.0, Color32::RED), of(5.0, Color32::BLUE));
        });
        output.textures_delta.clear();
    }

    #[test]
    fn a_cut_text_has_neither_a_space_nor_a_dot_before_its_ellipsis() {
        let ctx = egui::Context::default();
        let mut recut = 0;
        let output = ctx.run_ui(Default::default(), |ui| {
            for text in ["One two three four", "One. Two. Three. Four.", "a · b · c · d · e · f"] {
                for width in 30..90 {
                    let font = FontId::proportional(13.0);
                    let galley =
                        truncated_galley(ui.painter(), text, font, Color32::WHITE, width as f32);
                    assert!(galley.size().x <= width as f32 + 0.5, "{text} at {width}");
                    // The text that was cut again says so itself.
                    let Some(shown) = galley.job.text.strip_suffix('…') else { continue };
                    recut += 1;
                    assert!(galley.elided && shown.ends_with(char::is_alphanumeric), "{shown:?}");
                }
            }
        });
        output.drop_without_applying_deltas();
        assert!(recut > 10, "{recut}");
    }

    #[test]
    fn middle_elision_keeps_path_and_file_endings_and_reuses_the_galley() {
        let ctx = egui::Context::default();
        frame(&ctx, Vec::new(), |ui| {
            let galley = |text, size, color, width| {
                middle_elided_galley(ui.painter(), text, FontId::proportional(size), color, width)
            };
            for (text, tail) in [
                ("/workspace/very-long/project-name/checkout", "checkout"),
                ("account-履歴-very-long-file-description.json", ".json"),
            ] {
                let cut = galley(text, 13.0, Color32::WHITE, 100.0);
                assert!(cut.text().contains('…') && cut.text().ends_with(tail), "{}", cut.text());
                assert!(cut.size().x <= 100.0);
                assert!(Arc::ptr_eq(&cut, &galley(text, 13.0, Color32::WHITE, 100.0)));
                for changed in [
                    galley(text, 13.0, Color32::WHITE, 500.0),
                    galley(text, 17.0, Color32::WHITE, 100.0),
                    galley(text, 13.0, Color32::BLACK, 100.0),
                ] {
                    assert!(!Arc::ptr_eq(&cut, &changed));
                }
                assert_eq!(galley(text, 13.0, Color32::WHITE, 500.0).text(), text);
            }
        });
    }

    #[test]
    fn middle_elision_fills_the_line_at_every_width() {
        let ctx = egui::Context::default();
        ctx.set_fonts(crate::theme::fonts_of(false));
        let name = "a-very-long-file-name-that-needs-truncation-in-the-dock.test.tsx";
        frame(&ctx, Vec::new(), |ui| {
            for width in 100..300 {
                let width = width as f32;
                let color = Color32::WHITE;
                let cut = middle_elided_galley(ui.painter(), name, ui_font(Weight::Regular, 13.0), color, width);
                let (text, size) = (cut.text(), cut.size().x);
                assert!(text.starts_with("a-") && text.ends_with(".tsx"), "{text} at {width}");
                assert!(size <= width && size > width - 14.0, "{text} is {size} wide at {width}");
            }
        });
    }

    const SCREEN: Rect = Rect::from_min_max(Pos2::ZERO, Pos2::new(600.0, 400.0));

    fn frame(ctx: &egui::Context, events: Vec<egui::Event>, content: impl FnMut(&mut Ui)) {
        let input = egui::RawInput {
            screen_rect: Some(SCREEN),
            events,
            ..Default::default()
        };
        ctx.run_ui(input, content).drop_without_applying_deltas();
    }

    #[test]
    fn a_double_click_opens_the_question_but_does_not_answer_it() {
        let ctx = egui::Context::default();
        let p = Palette::for_theme(ThemeKind::Light);
        let row = Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 40.0));
        let at = Pos2::new(378.0, 20.0);
        let (mut asks, mut removed) = (false, false);
        let mut time = 0.0;
        let mut click = |clicks: usize, asks: &mut bool, removed: &mut bool| {
            for pressed in [false, true, false].into_iter().cycle().take(clicks * 3) {
                let button = egui::PointerButton::Primary;
                let modifiers = egui::Modifiers::NONE;
                time += 0.03;
                let input = egui::RawInput {
                    screen_rect: Some(SCREEN),
                    time: Some(time),
                    events: vec![
                        egui::Event::PointerMoved(at),
                        egui::Event::PointerButton { pos: at, button, pressed, modifiers },
                    ],
                    ..Default::default()
                };
                let output = ctx.run_ui(input, |ui| {
                    let layout = Layout::right_to_left(Align::Center);
                    let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(row).layout(layout));
                    if !*asks {
                        *asks = IconButton::new(Icon::Trash, "Remove").show(&mut ui, &p).clicked();
                    } else if let Some(remove) = confirm_removal(&mut ui, &p, "Remove") {
                        *asks = false;
                        *removed = remove;
                    }
                });
                output.drop_without_applying_deltas();
            }
            time += 2.0;
        };
        for clicks in [2, 3] {
            asks = false;
            click(clicks, &mut asks, &mut removed);
            assert!(asks && !removed, "{clicks} clicks: asks {asks}, removed {removed}");
        }
        click(1, &mut asks, &mut removed);
        assert!(!asks && removed, "asks {asks}, removed {removed}");
    }

    #[test]
    fn the_dot_of_a_menu_row_is_visible_under_the_pointer() {
        for kind in ThemeKind::ALL {
            let p = Palette::for_theme(kind);
            let row_fill = if p.classic_controls() { p.on_selection().surface1 } else { p.surface1.blend(hover_fill(&p)) };
            for (name, ..) in crate::theme::PROFILE_COLORS {
                let ctx = egui::Context::default();
                let mut dots = Vec::new();
                for _ in 0..2 {
                    let input = egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(200.0, 60.0))),
                        events: vec![egui::Event::PointerMoved(Pos2::new(60.0, 10.0))],
                        ..Default::default()
                    };
                    let mut out = ctx.run_ui(input, |ui| {
                        menu_row(ui, &p, MenuRow { label: name, dot: p.profile_color(name), ..Default::default() });
                    });
                    out.textures_delta.clear();
                    dots = out.shapes.iter().filter_map(|clipped| match &clipped.shape {
                        egui::Shape::Circle(circle) => Some(circle.fill),
                        _ => None,
                    }).collect();
                }
                assert_eq!(dots.len(), 1, "{name} in {kind:?}");
                assert!(crate::theme::contrast(dots[0], row_fill) >= 3.0, "{name} in {kind:?}");
            }
        }
    }

    #[test]
    fn an_open_menu_grows_with_its_rows() {
        let ctx = egui::Context::default();
        let p = Palette::for_theme(ThemeKind::Light);
        let mut heights = Vec::new();
        for pass in 0..12 {
            let rows = if pass < 6 { 2 } else { 9 };
            frame(&ctx, Vec::new(), |ui| {
                if pass == 0 {
                    egui::Popup::open_id(ui.ctx(), ui.make_persistent_id("menu"));
                }
                select(ui, &p, "menu", "Menu", SelectStyle::default(), |ui| {
                    for _ in 0..rows {
                        menu_row(ui, &p, MenuRow { label: "Row", ..Default::default() });
                    }
                    heights.push((ui.clip_rect().height(), ui.min_rect().height()));
                });
            });
        }
        let (visible, all) = heights[heights.len() - 1];
        assert!(all > 200.0 && visible >= all, "{heights:?}");
    }

    #[test]
    fn a_menu_is_as_wide_as_its_field_in_every_theme() {
        for kind in [ThemeKind::Light, ThemeKind::Windows2000, ThemeKind::WinXp, ThemeKind::MacOs9] {
            let ctx = egui::Context::default();
            crate::theme::apply_theme(&ctx, kind, &fastframe_text::detect());
            let p = Palette::for_theme(kind);
            let mut widths = (0.0, 0.0);
            for pass in 0..3 {
                frame(&ctx, Vec::new(), |ui| {
                    let id = ui.make_persistent_id("menu");
                    if pass == 0 {
                        egui::Popup::open_id(ui.ctx(), id);
                    }
                    let style = SelectStyle { width: Some(300.0), ..Default::default() };
                    let field = select(ui, &p, "menu", "Menu", style, |ui| {
                        menu_row(ui, &p, MenuRow { label: "Row", ..Default::default() });
                    });
                    let menu = ui.ctx().memory(|m| m.area_rect(id));
                    widths = (field.rect.width(), menu.map_or(0.0, |menu| menu.width()));
                });
            }
            assert_eq!(widths.0, widths.1, "{kind:?}");
        }
    }

    #[test]
    fn a_long_model_menu_scrolls_only_its_models() {
        // The height of the window, where in it the control is, and whether a row follows the models.
        for (window, top, has_row_below) in
            [(900.0, 40.0, true), (900.0, 840.0, true), (900.0, 840.0, false), (300.0, 40.0, true)]
        {
            let case = format!("control at {top} of {window}, row below: {has_row_below}");
            let ctx = egui::Context::default();
            crate::theme::apply_theme(&ctx, ThemeKind::PaseoDark, &fastframe_text::detect());
            let p = Palette::for_theme(ThemeKind::PaseoDark);
            let models: Vec<_> = (0..30)
                .map(|i| AgentModelDefinition { id: format!("model-{i}"), ..Default::default() })
                .collect();
            let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, window));
            let mut shapes = Vec::new();
            for pass in 0..6 {
                let input = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
                let mut output = ctx.run_ui(input, |ui| {
                    ui.add_space(top);
                    if pass == 0 {
                        egui::Popup::open_id(ui.ctx(), ui.make_persistent_id("model"));
                    }
                    let style = SelectStyle { max_text_width: 100.0, ..Default::default() };
                    select(ui, &p, "model", "Model", style, |ui| {
                        let row = MENU_SEPARATOR_HEIGHT + ui_row(MENU_ROW_HEIGHT);
                        model_menu(ui, &p, "codex", &models, None, true, if has_row_below { row } else { 0.0 });
                        if has_row_below {
                            menu_separator(ui, &p);
                            menu_row(ui, &p, MenuRow { label: "Below", ..Default::default() });
                        }
                    });
                });
                output.textures_delta.clear();
                shapes = output.shapes;
            }
            let text = |wanted: &str| {
                let shown = shapes.iter().find_map(|item| match &item.shape {
                    egui::Shape::Text(text) if text.galley.text() == wanted => {
                        Some((text.visual_bounding_rect(), item.clip_rect))
                    }
                    _ => None,
                });
                let (rect, clip) = shown.unwrap_or_else(|| panic!("{case}: no {wanted}"));
                assert!(screen.intersect(clip).contains_rect(rect), "{case}: {wanted} is cut off");
                rect
            };
            // Slim and see-through, as the floating ones of pages.
            let bars: Vec<_> = shapes
                .iter()
                .filter_map(|item| match &item.shape {
                    egui::Shape::Rect(bar) if (1..160).contains(&bar.fill.a()) && bar.rect.width() < 9.0 => Some(bar.rect),
                    _ => None,
                })
                .filter(|bar| bar.height() > 9.0)
                .collect();
            assert_eq!(bars.len(), 1, "{case}: {bars:?}");
            assert!(bars[0].top() > text("Filter models").bottom(), "{case}: {bars:?}");
            if has_row_below {
                assert!(bars[0].bottom() < text("Below").top(), "{case}: {bars:?}");
            }
        }
    }

    #[test]
    fn segments_fit_the_width_they_are_given() {
        let ctx = egui::Context::default();
        ctx.set_fonts(fastframe_fonts::FontSetup::default().definitions());
        let p = Palette::for_theme(ThemeKind::Light);
        let choices = [(0, "Running"), (1, "Disk space"), (2, "Systemd units"), (3, "Scratch files")];
        for width in [240.0, 290.0, 330.0, 600.0] {
            let mut used = 0.0;
            frame(&ctx, vec![], |ui| {
                ui.set_width(width);
                used = ui.vertical(|ui| {
                    ui.set_max_width(width);
                    segmented_control(ui, &p, &choices, 1);
                }).response.rect.width();
            });
            assert!(used <= width && used > 200.0, "{used} in {width}");
        }
    }

    fn press(key: egui::Key) -> Vec<egui::Event> {
        vec![egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }]
    }

    #[test]
    fn a_scroll_key_shows_a_fade_only_on_a_page_that_scrolls() {
        for (height, scrolls) in [(100.0, false), (2000.0, true)] {
            for key in [ScrollKey::Page(1.0), ScrollKey::End(1.0), ScrollKey::End(-1.0)] {
                let ctx = egui::Context::default();
                let frame = |key: Option<ScrollKey>| {
                    if let Some(key) = key {
                        key.set(&ctx);
                    }
                    let input = egui::RawInput { screen_rect: Some(SCREEN), ..Default::default() };
                    let mut output = ctx.run_ui(input, |ui| {
                        page(ui, "test page", 400.0, |ui| ui.add_space(height));
                    });
                    output.textures_delta.clear();
                    let is_mesh = |shape: &egui::epaint::ClippedShape| matches!(shape.shape, egui::Shape::Mesh(_));
                    output.shapes.iter().any(is_mesh)
                };
                frame(None);
                frame(Some(key));
                let fades = (0..5).filter(|_| frame(None)).count();
                assert_eq!(fades > 0, scrolls, "{height}");
            }
        }
    }

    #[test]
    fn the_rules_of_adjacent_rows_meet_on_a_pixel() {
        for ppp in SCALES {
            let rows: Vec<Rect> = (0..20)
                .map(|row| 172.0 + 29.0 * row as f32)
                .filter_map(|top| vertical_rule_rects(24.0, Rangef::new(top, top + 29.0), ppp).next())
                .map(|(rect, _)| rect)
                .collect();
            for pair in rows.windows(2) {
                assert_eq!(pair[0].bottom(), pair[1].top(), "at {ppp}");
            }
            for edge in [rows[1].left(), rows[1].right(), rows[1].top()] {
                let pixel = edge * ppp;
                assert!((pixel - pixel.round()).abs() < 1e-3, "{pixel} at {ppp}");
            }
        }
    }

    #[test]
    fn a_rule_is_one_point_thick_at_every_scale() {
        for ppp in SCALES {
            let pieces: Vec<_> = pixel_line(40.3, ppp).collect();
            let thickness: f32 = pieces.iter().map(|(y, share)| y.span() * share).sum();
            assert!((thickness - 1.0).abs() < 1e-3, "{thickness} at {ppp}");
            assert_eq!(pieces.len(), if ppp.fract() == 0.0 { 1 } else { 2 }, "at {ppp}");
            assert!(pieces.windows(2).all(|pair| pair[0].0.max == pair[1].0.min), "at {ppp}");
        }
    }

    /// Runs `content` twice at `ppp` pixels per point and returns what it returned the second time.
    fn at_scale<R>(ppp: f32, mut content: impl FnMut(&mut Ui) -> R) -> R {
        let ctx = egui::Context::default();
        let mut shown = None;
        for _ in 0..2 {
            let mut input = egui::RawInput { screen_rect: Some(SCREEN), ..Default::default() };
            input.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(ppp);
            ctx.run_ui(input, |ui| shown = Some(content(ui))).drop_without_applying_deltas();
        }
        assert_eq!(ctx.pixels_per_point(), ppp);
        shown.expect("content did not run")
    }

    #[test]
    fn a_long_message_scrolled_to_its_end_starts_with_a_whole_line() {
        let p = Palette::for_theme(ThemeKind::Light);
        for ppp in SCALES {
            for size in [13.0, 15.0, 18.0] {
                let hidden_lines = at_scale(ppp, |ui| {
                    let mut text = ["line"; 40].join("\n");
                    let font = FontId::proportional(size);
                    let area = egui::ScrollArea::vertical().max_height(message_box_height(ui, size));
                    let id = egui::Id::unique("message");
                    let shown = area.show(ui, |ui| message_editor(ui, &p, &mut text, id, font, "", 2));
                    let line = shown.content_size.y / 40.0;
                    assert!(shown.inner_rect.height() <= SCREEN.height() * 0.4 + 0.1);
                    (shown.content_size.y - shown.inner_rect.height()) / line
                });
                let cut = (hidden_lines - hidden_lines.round()).abs();
                assert!(hidden_lines > 20.0 && cut < 0.02, "{hidden_lines} at {ppp} and {size}");
            }
        }
    }

    #[test]
    fn a_growing_field_has_the_frame_of_a_text_field_under_its_text() {
        fn flat(shape: egui::Shape, out: &mut Vec<egui::Shape>) {
            match shape {
                egui::Shape::Vec(shapes) => shapes.into_iter().for_each(|shape| flat(shape, out)),
                egui::Shape::Noop => {}
                egui::Shape::Rect(rect) if rect.fill == Color32::TRANSPARENT && rect.stroke.width == 0.0 => {}
                shape => out.push(shape),
            }
        }
        for kind in ThemeKind::ALL {
            let p = Palette::for_theme(kind);
            win2k::set_active(p.win2k);
            let [line, growing] = [false, true].map(|grows| {
                let ctx = egui::Context::default();
                let output = ctx.run_ui(egui::RawInput::default(), |ui| {
                    let mut text = "one".to_owned();
                    if grows {
                        growing_field(ui, &p, "f", &mut text, "", 200.0);
                    } else {
                        text_field(ui, &p, "f", &mut text, "", 200.0, FieldStyle::default());
                    }
                });
                let mut shapes = Vec::new();
                output.shapes.iter().for_each(|s| flat(s.shape.clone(), &mut shapes));
                output.drop_without_applying_deltas();
                let text = shapes.iter().position(|s| matches!(s, egui::Shape::Text(_))).expect("the text");
                shapes.truncate(text);
                shapes
            });
            assert!(!line.is_empty(), "{kind:?}");
            assert_eq!(line, growing, "{kind:?}");
        }
        win2k::set_active(false);
    }

    #[test]
    fn a_growing_field_with_one_line_is_as_tall_as_a_control() {
        let p = Palette::for_theme(ThemeKind::Light);
        for ppp in SCALES {
            let height = at_scale(ppp, |ui| {
                let field = |ui: &mut Ui| growing_field(ui, &p, "f", &mut "one".to_owned(), "", 200.0);
                ui.scope(field).response.rect.height()
            });
            assert!((height - ui_row(CONTROL_HEIGHT)).abs() < 0.05, "{height} at {ppp}");
        }
    }

    #[test]
    fn a_jump_to_an_end_shows_there_in_the_same_frame() {
        let ctx = egui::Context::default();
        let shown = |key: Option<egui::Key>| {
            let mut top = 0.0;
            frame(&ctx, key.map_or_else(Vec::new, press), |ui| {
                if let Some(key) = ScrollKey::take(ui.ctx()) {
                    key.set(ui.ctx());
                }
                page(ui, "test", 400.0, |ui| {
                    top = ui.max_rect().top();
                    ui.add_space(3000.0);
                });
            });
            top
        };
        let start = shown(None);
        let end = shown(Some(egui::Key::End));
        assert!(end < start - 2000.0, "{end}");
        assert_eq!(shown(None), end);
        assert_eq!(shown(Some(egui::Key::Home)), start);
    }

    #[test]
    fn keys_scroll_a_page() {
        let ctx = egui::Context::default();
        // Presses `key` and returns settled scroll offset.
        let scrolled = |key: Option<egui::Key>| {
            let mut top = 0.0;
            for i in 0..90 {
                let events = key.filter(|_| i == 0).map_or_else(Vec::new, press);
                frame(&ctx, events, |ui| {
                    ScrollKey::clear(ui.ctx());
                    if let Some(key) = ScrollKey::take(ui.ctx()) {
                        key.set(ui.ctx());
                    }
                    page(ui, "test", 400.0, |ui| {
                        top = ui.max_rect().top();
                        ui.add_space(3000.0);
                    });
                });
            }
            (24.0 - top).round()
        };
        assert_eq!(scrolled(None), 0.0);
        assert_eq!(scrolled(Some(egui::Key::ArrowDown)), 48.0);
        assert_eq!(scrolled(Some(egui::Key::PageDown)), 400.0);
        assert_eq!(scrolled(Some(egui::Key::PageUp)), 48.0);
        let end = scrolled(Some(egui::Key::End));
        assert!((2600.0..2700.0).contains(&end), "{end}");
        assert_eq!(scrolled(Some(egui::Key::PageDown)), end);
        assert_eq!(scrolled(Some(egui::Key::Home)), 0.0);
    }

    #[test]
    fn a_text_field_keeps_the_keys_it_uses() {
        let ctx = egui::Context::default();
        let mut text = "draft".to_owned();
        let mut taken = |key: Option<egui::Key>| {
            let mut taken = None;
            frame(&ctx, key.map_or_else(Vec::new, press), |ui| {
                taken = ScrollKey::take(ui.ctx());
                ui.text_edit_multiline(&mut text).request_focus();
            });
            taken
        };
        taken(None);
        taken(None);
        for key in [egui::Key::Home, egui::Key::End, egui::Key::ArrowDown] {
            assert_eq!(taken(Some(key)), None, "{key:?}");
        }
        assert_eq!(taken(Some(egui::Key::PageDown)), Some(ScrollKey::Page(1.0)));
    }

    #[test]
    fn the_edge_between_two_rows_belongs_to_one() {
        let ctx = egui::Context::default();
        let (above, below) = SCREEN.split_top_bottom_at_y(100.0);
        let mut hovered = (false, false);
        for _ in 0..2 {
            let events = vec![egui::Event::PointerMoved(Pos2::new(50.0, 100.0))];
            frame(&ctx, events, |ui| {
                hovered = (pointer_in(ui, above), pointer_in(ui, below));
            });
        }
        assert_eq!(hovered, (false, true));
    }

    #[test]
    fn texts_and_controls_on_one_row_share_a_baseline() {
        let p = Palette::for_theme(ThemeKind::Light);
        for ppp in SCALES {
            for top in [40.0_f32, 53.5, 167.3] {
                let top = (top * ppp).round() / ppp;
                let row = Rect::from_min_size(Pos2::new(0.0, top), Vec2::new(90.0, ui_row(CONTROL_HEIGHT)));
                let cy = row.center().y;
                let baselines = text_baselines(ppp, |ui| {
                    for size in [11.0, 12.0, 13.0, 14.0] {
                        for font in [ui_font(Weight::Regular, size), FontId::monospace(size)] {
                            let (painter, at) = (ui.painter(), Pos2::new(10.0, cy));
                            paint_cached_text(painter, at, Align2::LEFT_CENTER, "x", font.clone(), p.foreground);
                            paint_truncated_text(painter, at.x, cy, 90.0, "x", font, p.foreground);
                        }
                    }
                    let wrapped = wrapped_galley(ui, "x", ui_font(Weight::Regular, 13.0), p.foreground, 90.0);
                    let at = Pos2::new(10.0, row_galley_top(ui.painter(), cy, &wrapped));
                    ui.painter().galley(at, wrapped, p.foreground);
                    let place = || egui::UiBuilder::new().max_rect(row);
                    for (text, hint) in [("x", ""), ("", "x")] {
                        for mono in [false, true] {
                            let style = FieldStyle { mono, ..Default::default() };
                            text_field(&mut ui.new_child(place()), &p, (text, mono), &mut text.to_owned(), hint, 90.0, style);
                        }
                        growing_field(&mut ui.new_child(place()), &p, text, &mut text.to_owned(), hint, 90.0);
                    }
                    TextButton::new(ButtonKind::Primary, "x").show(&mut ui.new_child(place()), &p);
                });
                assert_eq!(baselines.len(), 24, "at {ppp}");
                assert!(baselines.iter().all(|y| *y == baselines[0]), "{baselines:?} at {ppp}, {top}");
            }
        }
    }

    #[test]
    fn a_key_cap_and_its_label_share_a_baseline_in_the_middle() {
        let p = Palette::for_theme(ThemeKind::Light);
        for ppp in SCALES {
            for cy in [54.0, 67.5, 81.3] {
                let baselines = text_baselines(ppp, |ui| {
                    let row = Rect::from_center_size(Pos2::new(100.0, cy), Vec2::new(200.0, 28.0));
                    let layout = Layout::left_to_right(Align::Center);
                    let mut row = ui.new_child(egui::UiBuilder::new().max_rect(row).layout(layout));
                    key_cap(&mut row, &p, "Enter");
                    key_cap_label(&mut row, "open", p.foreground);
                });
                assert_eq!(baselines.len(), 2);
                assert_eq!(baselines[0], baselines[1], "at {ppp}, {cy}");
                // Capitals are 8 pt tall.
                assert!((baselines[0] - (cy + 4.0) * ppp).abs() <= 0.6, "{baselines:?} at {ppp}, {cy}");
            }
        }
    }

    fn find_text_center_in_shape(shape: &egui::Shape, needle: &str) -> Option<Pos2> {
        match shape {
            egui::Shape::Text(t) if t.galley.text() == needle => {
                Some(t.visual_bounding_rect().center())
            }
            egui::Shape::Vec(v) => v.iter().find_map(|s| find_text_center_in_shape(s, needle)),
            _ => None,
        }
    }

    fn find_menu_label(output: &egui::FullOutput, label: &str) -> Option<Pos2> {
        output
            .shapes
            .iter()
            .find_map(|cs| find_text_center_in_shape(&cs.shape, label))
    }

    fn run_step(
        ctx: &egui::Context,
        time: &mut f64,
        events: Vec<egui::Event>,
        content: impl FnMut(&mut Ui),
    ) -> egui::FullOutput {
        *time += 0.05;
        let input = egui::RawInput {
            screen_rect: Some(SCREEN),
            time: Some(*time),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, content);
        out.textures_delta.clear();
        out
    }

    fn right_click_with_wiggle(
        ctx: &egui::Context,
        time: &mut f64,
        at: Pos2,
        mut content: impl FnMut(&mut Ui),
    ) -> egui::FullOutput {
        let mods = egui::Modifiers::NONE;
        let btn = egui::PointerButton::Secondary;
        // Hover
        run_step(ctx, time, vec![egui::Event::PointerMoved(at)], &mut content);
        // Secondary press
        run_step(
            ctx,
            time,
            vec![
                egui::Event::PointerMoved(at),
                egui::Event::PointerButton { pos: at, button: btn, pressed: true, modifiers: mods },
            ],
            &mut content,
        );
        // Hold + 2px wiggle before release (must not drag-select or drop selection)
        let wiggled = at + Vec2::new(2.0, 0.0);
        run_step(ctx, time, vec![egui::Event::PointerMoved(wiggled)], &mut content);
        // Secondary release -> opens popup
        run_step(
            ctx,
            time,
            vec![
                egui::Event::PointerMoved(wiggled),
                egui::Event::PointerButton {
                    pos: wiggled,
                    button: btn,
                    pressed: false,
                    modifiers: mods,
                },
            ],
            &mut content,
        );
        // Extra frame so popup exits sizing pass and is laid out for hit-testing
        run_step(ctx, time, vec![egui::Event::PointerMoved(wiggled)], &mut content)
    }

    fn left_click(
        ctx: &egui::Context,
        time: &mut f64,
        at: Pos2,
        mut content: impl FnMut(&mut Ui),
    ) -> egui::FullOutput {
        let mods = egui::Modifiers::NONE;
        let btn = egui::PointerButton::Primary;
        run_step(ctx, time, vec![egui::Event::PointerMoved(at)], &mut content);
        run_step(
            ctx,
            time,
            vec![
                egui::Event::PointerMoved(at),
                egui::Event::PointerButton { pos: at, button: btn, pressed: true, modifiers: mods },
            ],
            &mut content,
        );
        run_step(
            ctx,
            time,
            vec![
                egui::Event::PointerMoved(at),
                egui::Event::PointerButton { pos: at, button: btn, pressed: false, modifiers: mods },
            ],
            &mut content,
        )
    }

    fn set_test_clipboard(val: Option<crate::clipboard::ClipboardPaste>) {
        TEST_MENU_CLIPBOARD.with(|cell| *cell.borrow_mut() = val);
    }

    fn test_clipboard_text() -> Option<String> {
        TEST_MENU_CLIPBOARD.with(|cell| match cell.borrow().as_ref() {
            Some(crate::clipboard::ClipboardPaste::Text(s)) => Some(s.clone()),
            _ => None,
        })
    }

    fn spellcheck_waves(output: &egui::FullOutput, p: &Palette) -> Vec<Pos2> {
        output
            .shapes
            .iter()
            .filter_map(|cs| match &cs.shape {
                egui::Shape::Path(path)
                    if path.stroke.color == egui::epaint::color::ColorMode::Solid(p.status_danger) =>
                {
                    let center = path.visual_bounding_rect().center();
                    assert!(cs.clip_rect.contains(center));
                    Some(center)
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn spellcheck_right_click_replaces_exact_occurrence_and_undo_restores_selection() {
        let ctx = egui::Context::default();
        let id = Id::unique("spellcheck_chat");
        let p = Palette::for_theme(ThemeKind::Light);
        let original = "🌍 speling, `speling`\n**speling** here";
        let mut text = original.to_owned();
        let mut time = 0.0;
        let render = |ui: &mut Ui, text: &mut String| {
            message_editor_for_chat(ui, &p, text, id, FontId::proportional(15.0), "", 2, 1);
        };
        run_step(&ctx, &mut time, vec![], |ui| render(ui, &mut text));
        spelling::flush(&ctx);
        ctx.memory_mut(|m| m.request_focus(id));
        let mut state = egui::TextEdit::load_state(&ctx, id).unwrap();
        let count = text.chars().count();
        state.cursor.set_char_range(Some(egui::text::CCursorRange::two(
            egui::text::CCursor::new(count - 4),
            egui::text::CCursor::new(count),
        )));
        state.store(&ctx, id);
        let out = run_step(&ctx, &mut time, vec![], |ui| render(ui, &mut text));
        let waves = spellcheck_waves(&out, &p);
        assert_eq!(waves.len(), 2);
        right_click_with_wiggle(&ctx, &mut time, waves[1], |ui| render(ui, &mut text));
        spelling::flush(&ctx);
        run_step(&ctx, &mut time, vec![], |ui| render(ui, &mut text));
        let out = run_step(&ctx, &mut time, vec![], |ui| render(ui, &mut text));
        for label in ["Ignore", "Add to dictionary", "Cut", "Copy", "Paste"] {
            assert!(find_menu_label(&out, label).is_some(), "missing {label}");
        }
        let at = find_menu_label(&out, "spelling").expect("first suggestion");
        left_click(&ctx, &mut time, at, |ui| render(ui, &mut text));
        assert_eq!(text, "🌍 speling, `speling`\n**spelling** here");
        let selection = || {
            egui::TextEdit::load_state(&ctx, id)
                .unwrap()
                .cursor
                .char_range()
                .unwrap()
        };
        assert_eq!(selection().slice_str(&text), "here");
        assert!(ctx.memory(|m| m.has_focus(id)));
        let undo = egui::Event::Key {
            key: egui::Key::Z,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::COMMAND,
        };
        run_step(&ctx, &mut time, vec![undo], |ui| render(ui, &mut text));
        assert_eq!(text, original);
        assert_eq!(selection().slice_str(&text), "here");
    }

    #[test]
    fn spellcheck_single_line_toggle_stale_menu_and_session_ignore() {
        let ctx = egui::Context::default();
        let id = Id::unique("spellcheck_single");
        let mut time = 0.0;
        let mut text = "wrold".to_owned();
        let render = |ui: &mut Ui, p: &Palette, text: &mut String| {
            show_message_line(ui, p, id, text, |ui, text| {
                egui::TextEdit::singleline(text).id(id).show(ui)
            });
        };
        let p = Palette::for_theme(ThemeKind::PaseoDark);
        spelling::configure(&ctx, false);
        let out = run_step(&ctx, &mut time, vec![], |ui| render(ui, &p, &mut text));
        assert!(spellcheck_waves(&out, &p).is_empty());
        spelling::configure(&ctx, true);
        run_step(&ctx, &mut time, vec![], |ui| render(ui, &p, &mut text));
        spelling::flush(&ctx);
        let classic = Palette::for_theme(ThemeKind::Windows2000);
        let out = run_step(&ctx, &mut time, vec![], |ui| render(ui, &classic, &mut text));
        assert_eq!(spellcheck_waves(&out, &classic).len(), 1);
        let out = run_step(&ctx, &mut time, vec![], |ui| render(ui, &p, &mut text));
        let at = spellcheck_waves(&out, &p)[0];
        right_click_with_wiggle(&ctx, &mut time, at, |ui| render(ui, &p, &mut text));
        text = "hello".to_owned();
        spelling::flush(&ctx);
        let out = run_step(&ctx, &mut time, vec![], |ui| render(ui, &p, &mut text));
        assert!(find_menu_label(&out, "world").is_none());
        assert!(find_menu_label(&out, "Ignore").is_none());
        egui::Popup::close_all(&ctx);
        text = "wrold".to_owned();
        run_step(&ctx, &mut time, vec![], |ui| render(ui, &p, &mut text));
        spelling::flush(&ctx);
        right_click_with_wiggle(&ctx, &mut time, at, |ui| render(ui, &p, &mut text));
        spelling::flush(&ctx);
        run_step(&ctx, &mut time, vec![], |ui| render(ui, &p, &mut text));
        let out = run_step(&ctx, &mut time, vec![], |ui| render(ui, &p, &mut text));
        let ignore = find_menu_label(&out, "Ignore").unwrap();
        left_click(&ctx, &mut time, ignore, |ui| render(ui, &p, &mut text));
        text = "Wrold wrold".to_owned();
        run_step(&ctx, &mut time, vec![], |ui| render(ui, &p, &mut text));
        spelling::flush(&ctx);
        let out = run_step(&ctx, &mut time, vec![], |ui| render(ui, &p, &mut text));
        assert!(spellcheck_waves(&out, &p).is_empty());
    }

    #[test]
    fn text_field_context_menu_copy_cut_paste_delete_select_all_and_undo() {
        set_test_clipboard(None);
        let ctx = egui::Context::default();
        let p = Palette::for_theme(ThemeKind::Light);
        let mut text = "hello world".to_owned();
        let mut time = 0.0;
        let field_id = std::cell::Cell::new(Id::NULL);
        let field_rect = std::cell::Cell::new(Rect::NOTHING);
        let changed = std::cell::Cell::new(false);

        let render = |ui: &mut Ui, text: &mut String| {
            let resp = text_field(ui, &p, "ctx_test", text, "hint", 240.0, FieldStyle::default());
            field_id.set(resp.id);
            field_rect.set(resp.rect);
            changed.set(resp.changed());
        };

        // Initial render + focus + select "world" (6..11).
        run_step(&ctx, &mut time, vec![], |ui| render(ui, &mut text));
        let id = field_id.get();
        ctx.memory_mut(|m| m.request_focus(id));
        run_step(&ctx, &mut time, vec![], |ui| render(ui, &mut text));
        let mut state = egui::TextEdit::load_state(&ctx, id).unwrap_or_default();
        state.cursor.set_char_range(Some(egui::text::CCursorRange::two(
            egui::text::CCursor::new(6),
            egui::text::CCursor::new(11),
        )));
        state.store(&ctx, id);
        run_step(&ctx, &mut time, vec![], |ui| render(ui, &mut text));

        // 1. Right-click (with wiggle) preserves selection and opens menu; click Copy.
        let out = right_click_with_wiggle(&ctx, &mut time, field_rect.get().center(), |ui| {
            render(ui, &mut text)
        });
        assert_eq!(
            egui::TextEdit::load_state(&ctx, id)
                .and_then(|s| s.cursor.char_range())
                .map(|r| {
                    let s = r.as_sorted_char_range();
                    s.start.0..s.end.0
                }),
            Some(6..11),
            "right-click must preserve selection"
        );
        let copy_pos = find_menu_label(&out, "Copy").expect("Copy row should be visible");
        left_click(&ctx, &mut time, copy_pos, |ui| render(ui, &mut text));
        assert_eq!(test_clipboard_text().as_deref(), Some("world"));
        assert_eq!(text, "hello world");
        assert!(ctx.memory(|m| m.has_focus(id)), "Copy keeps focus");

        // 2. Right-click and Cut "world", then Undo with Ctrl+Z.
        let out = right_click_with_wiggle(&ctx, &mut time, field_rect.get().center(), |ui| {
            render(ui, &mut text)
        });
        let cut_pos = find_menu_label(&out, "Cut").expect("Cut row should be visible");
        left_click(&ctx, &mut time, cut_pos, |ui| render(ui, &mut text));
        assert_eq!(text, "hello ");
        assert!(changed.get(), "Cut marks response changed");
        assert_eq!(test_clipboard_text().as_deref(), Some("world"));
        assert!(ctx.memory(|m| m.has_focus(id)), "Cut keeps focus");

        // Ctrl+Z restores "hello world".
        let undo_ev = vec![egui::Event::Key {
            key: egui::Key::Z,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::COMMAND,
        }];
        run_step(&ctx, &mut time, undo_ev, |ui| render(ui, &mut text));
        assert_eq!(text, "hello world", "Ctrl+Z should undo context-menu Cut");

        // 3. Select all + Paste single-line with newline normalized to space.
        let out = right_click_with_wiggle(&ctx, &mut time, field_rect.get().center(), |ui| {
            render(ui, &mut text)
        });
        let select_all_pos =
            find_menu_label(&out, "Select all").expect("Select all row should be visible");
        left_click(&ctx, &mut time, select_all_pos, |ui| render(ui, &mut text));
        assert_eq!(
            egui::TextEdit::load_state(&ctx, id)
                .and_then(|s| s.cursor.char_range())
                .map(|r| {
                    let s = r.as_sorted_char_range();
                    s.start.0..s.end.0
                }),
            Some(0..11)
        );
        set_test_clipboard(Some(crate::clipboard::ClipboardPaste::Text("line1\nline2".to_owned())));
        let out = right_click_with_wiggle(&ctx, &mut time, field_rect.get().center(), |ui| {
            render(ui, &mut text)
        });
        let paste_pos = find_menu_label(&out, "Paste").expect("Paste row should be visible");
        left_click(&ctx, &mut time, paste_pos, |ui| render(ui, &mut text));
        assert_eq!(text, "line1 line2", "single-line paste replaces newlines with spaces");
        assert!(changed.get());

        // 4. Select all + Delete clears text without overwriting clipboard.
        let out = right_click_with_wiggle(&ctx, &mut time, field_rect.get().center(), |ui| {
            render(ui, &mut text)
        });
        let select_all_pos = find_menu_label(&out, "Select all").unwrap();
        left_click(&ctx, &mut time, select_all_pos, |ui| render(ui, &mut text));
        let out = right_click_with_wiggle(&ctx, &mut time, field_rect.get().center(), |ui| {
            render(ui, &mut text)
        });
        let delete_pos = find_menu_label(&out, "Delete").expect("Delete row should be visible");
        left_click(&ctx, &mut time, delete_pos, |ui| render(ui, &mut text));
        assert_eq!(text, "");
        assert_eq!(test_clipboard_text().as_deref(), Some("line1\nline2"));
    }

    #[test]
    fn password_field_disables_copy_and_cut() {
        set_test_clipboard(Some(crate::clipboard::ClipboardPaste::Text("prior".to_owned())));
        let ctx = egui::Context::default();
        let p = Palette::for_theme(ThemeKind::Light);
        let mut text = "secret123".to_owned();
        let mut time = 0.0;
        let field_id = std::cell::Cell::new(Id::NULL);
        let field_rect = std::cell::Cell::new(Rect::NOTHING);
        let style = FieldStyle { password: true, ..Default::default() };

        let render = |ui: &mut Ui, text: &mut String| {
            let resp = text_field(ui, &p, "pw_test", text, "password", 240.0, style);
            field_id.set(resp.id);
            field_rect.set(resp.rect);
        };

        run_step(&ctx, &mut time, vec![], |ui| render(ui, &mut text));
        let id = field_id.get();
        ctx.memory_mut(|m| m.request_focus(id));
        run_step(&ctx, &mut time, vec![], |ui| render(ui, &mut text));
        let mut state = egui::TextEdit::load_state(&ctx, id).unwrap_or_default();
        state.cursor.set_char_range(Some(egui::text::CCursorRange::two(
            egui::text::CCursor::new(0),
            egui::text::CCursor::new(9),
        )));
        state.store(&ctx, id);
        run_step(&ctx, &mut time, vec![], |ui| render(ui, &mut text));

        let out = right_click_with_wiggle(&ctx, &mut time, field_rect.get().center(), |ui| {
            render(ui, &mut text)
        });
        let copy_pos = find_menu_label(&out, "Copy").unwrap();
        left_click(&ctx, &mut time, copy_pos, |ui| render(ui, &mut text));
        assert_eq!(test_clipboard_text().as_deref(), Some("prior"), "Copy must not leak password");

        let out = right_click_with_wiggle(&ctx, &mut time, field_rect.get().center(), |ui| {
            render(ui, &mut text)
        });
        let cut_pos = find_menu_label(&out, "Cut").unwrap();
        left_click(&ctx, &mut time, cut_pos, |ui| render(ui, &mut text));
        assert_eq!(text, "secret123", "Cut must not mutate password");
        assert_eq!(test_clipboard_text().as_deref(), Some("prior"), "Cut must not leak password");
    }

    #[test]
    fn multiline_chat_editor_pastes_newlines_and_images_and_escape_keeps_focus() {
        let ctx = egui::Context::default();
        let p = Palette::for_theme(ThemeKind::Light);
        let id = Id::unique("chat_ctx_test");
        let font = ui_font(Weight::Regular, 14.0);
        let mut text = String::new();
        let mut time = 0.0;
        let rect = std::cell::Cell::new(Rect::NOTHING);
        let mut got_images = Vec::new();

        let render = |ui: &mut Ui,
                      text: &mut String,
                      got_images: &mut Vec<crate::clipboard::PastedImage>| {
            let (resp, imgs) =
                message_editor_for_chat(ui, &p, text, id, font.clone(), "Message", 2, 1);
            rect.set(resp.rect);
            got_images.extend(imgs);
        };

        run_step(&ctx, &mut time, vec![], |ui| render(ui, &mut text, &mut got_images));

        // Paste multiline text preserves newlines.
        set_test_clipboard(Some(crate::clipboard::ClipboardPaste::Text("a\nb\nc".to_owned())));
        let out = right_click_with_wiggle(&ctx, &mut time, rect.get().center(), |ui| {
            render(ui, &mut text, &mut got_images)
        });
        let paste_pos = find_menu_label(&out, "Paste").expect("Paste row visible");
        left_click(&ctx, &mut time, paste_pos, |ui| render(ui, &mut text, &mut got_images));
        assert_eq!(text, "a\nb\nc");
        assert!(ctx.memory(|m| m.has_focus(id)));

        // Paste clipboard image returns PastedImage without overwriting text.
        let color_img = egui::ColorImage::filled([2, 2], Color32::RED);
        let pasted_img = crate::clipboard::pasted_image_from_color_image(1, &color_img).unwrap();
        set_test_clipboard(Some(crate::clipboard::ClipboardPaste::Images(vec![pasted_img])));
        let out = right_click_with_wiggle(&ctx, &mut time, rect.get().center(), |ui| {
            render(ui, &mut text, &mut got_images)
        });
        let paste_pos = find_menu_label(&out, "Paste").unwrap();
        left_click(&ctx, &mut time, paste_pos, |ui| render(ui, &mut text, &mut got_images));
        assert_eq!(got_images.len(), 1);
        assert_eq!(text, "a\nb\nc");

        // Escape dismisses context menu without unfocusing the field.
        let out = right_click_with_wiggle(&ctx, &mut time, rect.get().center(), |ui| {
            render(ui, &mut text, &mut got_images)
        });
        assert!(find_menu_label(&out, "Paste").is_some());
        run_step(&ctx, &mut time, press(egui::Key::Escape), |ui| {
            render(ui, &mut text, &mut got_images)
        });
        let out = run_step(&ctx, &mut time, vec![], |ui| {
            render(ui, &mut text, &mut got_images)
        });
        assert!(find_menu_label(&out, "Paste").is_none(), "Escape should close context menu");
        assert!(ctx.memory(|m| m.has_focus(id)), "Escape closing menu should keep textbox focus");
    }

    #[test]
    fn composer_secret_mask_reveals_hides_and_sends_original_paste() {
        let (ctx, mut state) = super::super::tests::test_ctx_and_state();
        let (cmd_tx, mut commands) = tokio::sync::mpsc::unbounded_channel();
        let (_events, event_rx) = crossbeam_channel::unbounded();
        state.client = Some(crate::client::DaemonClientHandle { cmd_tx, event_rx });
        state.connection = crate::state::ConnectionState::Connected(Default::default());

        let p = Palette::for_theme(ThemeKind::Light);
        let id = Id::unique("composer_secret_mask_test");
        let mut time = 0.0;
        let secret = "ghp_FIXTURE848";
        let pasted = format!("Example: {secret}");
        let masked = format!("Example: {}", "•".repeat(secret.len()));
        {
            let mut render = |ui: &mut Ui| {
                message_editor_for_chat(
                    ui,
                    &p,
                    &mut state.composer_text,
                    id,
                    FontId::proportional(14.0),
                    "Message",
                    2,
                    1,
                );
            };
            run_step(&ctx, &mut time, vec![], &mut render);
            ctx.memory_mut(|memory| memory.request_focus(id));
            let out = run_step(&ctx, &mut time, vec![egui::Event::Paste(pasted.clone())], &mut render);
            assert!(find_menu_label(&out, &masked).is_some());
            assert!(find_menu_label(&out, &pasted).is_none());
            let reveal = find_menu_label(&out, "Reveal secrets").unwrap();

            let cached = |output: &egui::FullOutput| {
                output.shapes.iter().find_map(|shape| match &shape.shape {
                    egui::Shape::Text(shape) if shape.galley.text() == masked => Some(shape.galley.clone()),
                    _ => None,
                }).unwrap()
            };
            let next = run_step(&ctx, &mut time, vec![], &mut render);
            assert!(Arc::ptr_eq(&cached(&out), &cached(&next)));

            left_click(&ctx, &mut time, reveal, &mut render);
            let out = run_step(&ctx, &mut time, vec![], &mut render);
            assert!(find_menu_label(&out, &pasted).is_some());
            let hide = find_menu_label(&out, "Hide secrets").unwrap();
            left_click(&ctx, &mut time, hide, &mut render);
            let out = run_step(&ctx, &mut time, vec![], &mut render);
            assert!(find_menu_label(&out, &masked).is_some());
        }
        assert_eq!(state.composer_text, pasted);
        state.send_composer_message();
        assert!(std::iter::from_fn(|| commands.try_recv().ok()).any(
            |command| matches!(command, crate::client::UiCommand::SendMessage { text, .. } if text == pasted)
        ));
    }

    #[test]
    fn fenced_sql_is_colored_in_the_composer_and_chat() {
        use crate::highlight::{Token, is_ready};
        use crate::markdown::{CachedMarkdown, MdStyle};

        let ctx = egui::Context::default();
        let id = Id::unique("composer_sql_test");
        let code = "SELECT seq_start, item_type, row FROM timeline_rows WHERE rowid IN ( \
                    SELECT rowid FROM timeline_rows WHERE scope_id = ?1 AND retired_by IS NULL \
                    ORDER BY seq_start DESC LIMIT ?2 ) ORDER BY rowid ASC";
        let source = format!("```sql\n{code}\n```");
        let mut draft = source.clone();
        let mut chat = CachedMarkdown::from_text(source.clone());
        let mut time = 0.0;
        let mut draw = |p: &Palette| {
            run_step(&ctx, &mut time, vec![], |ui| {
                let style = MdStyle { font_size: 14.0, code_font_size: 13.0, muted: false };
                chat.render(ui, p, style, None);
                message_editor_for_chat(ui, p, &mut draft, id, FontId::proportional(14.0), "", 1, 1);
            })
        };
        let light = Palette::for_theme(ThemeKind::Light);
        draw(&light);
        let start = std::time::Instant::now();
        while !is_ready("sql", code, &ctx) {
            assert!(start.elapsed().as_secs() < 30);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let dark = Palette::for_theme(ThemeKind::PaseoDark);
        for p in [light, dark, Palette { tokyo_night: true, ..dark }] {
            let out = draw(&p);
            for text in [source.as_str(), code] {
                let galley = out.shapes.iter().find_map(|shape| match &shape.shape {
                    egui::Shape::Text(t) if t.galley.text() == text => Some(&t.galley),
                    _ => None,
                }).expect("SQL in composer and chat");
                let keyword = Token::Keyword.color(&p);
                let colors: std::collections::HashSet<_> = galley.rows.iter()
                    .flat_map(|row| row.visuals.mesh.vertices.iter().map(|v| v.color))
                    .collect();
                assert!(colors.contains(&keyword), "expected {keyword:?} in {text:?}, got {colors:?}");
            }
            let layouts = COMPOSER_MARKDOWN_LAYOUTS.get();
            draw(&p);
            assert_eq!(COMPOSER_MARKDOWN_LAYOUTS.get(), layouts);
        }
        assert_eq!(draft, source);
    }

    #[test]
    fn composer_styles_on_the_closing_keystroke_and_reuses_matching_galley() {
        fn text_galley(shape: &egui::Shape, text: &str) -> Option<Arc<egui::Galley>> {
            match shape {
                egui::Shape::Text(shape) if shape.galley.text() == text => Some(Arc::clone(&shape.galley)),
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|shape| text_galley(shape, text)),
                _ => None,
            }
        }

        let ctx = egui::Context::default();
        let mut p = Palette::for_theme(ThemeKind::Light);
        let id = Id::unique("composer_markdown_test");
        let font = FontId::proportional(14.0);
        let mut text = "`👩‍🔬".to_owned();
        let mut time = 0.0;
        let mut draw = |text: &mut String, p: &Palette, events| {
            let output = run_step(&ctx, &mut time, events, |ui| {
                message_editor_for_chat(ui, p, text, id, font.clone(), "Message", 2, 1);
            });
            output.shapes.iter().find_map(|shape| text_galley(&shape.shape, text)).unwrap()
        };
        assert_eq!(draw(&mut text, &p, vec![]).job.sections.len(), 1);
        ctx.memory_mut(|memory| memory.request_focus(id));
        super::super::composer::set_cursor_to_end(&ctx, id, &text);

        let styled = draw(&mut text, &p, vec![egui::Event::Text("`".into())]);
        assert_eq!(text, "`👩‍🔬`");
        assert_eq!(styled.job.sections[1].format.font_id, crate::markdown::inline_code_font(14.0));
        assert_eq!(styled.job.sections[1].format.background, p.surface2);
        assert_eq!(super::super::composer::cursor_char_index(&ctx, id), Some(text.chars().count()));
        let layouts = COMPOSER_MARKDOWN_LAYOUTS.with(std::cell::Cell::get);
        draw(&mut text, &p, vec![]);
        assert_eq!(COMPOSER_MARKDOWN_LAYOUTS.with(std::cell::Cell::get), layouts);

        p.surface2 = p.surface3;
        let recolored = draw(&mut text, &p, vec![]);
        assert_eq!(recolored.job.sections[1].format.background, p.surface2);
        p.foreground_muted = p.foreground_extra_muted;
        let recolored = draw(&mut text, &p, vec![]);
        assert_eq!(recolored.job.sections[0].format.color, p.status_text(p.foreground_muted, p.surface2));

        let plain = draw(&mut text, &p, press(egui::Key::Backspace));
        assert_eq!(text, "`👩‍🔬");
        assert_eq!(plain.job.sections.len(), 1);
        assert_eq!(super::super::composer::cursor_char_index(&ctx, id), Some(text.chars().count()));
    }

    #[test]
    fn right_clicking_text_field_padding_opens_context_menu() {
        set_test_clipboard(Some(crate::clipboard::ClipboardPaste::Text("from_pad".to_owned())));
        let ctx = egui::Context::default();
        let p = Palette::for_theme(ThemeKind::Light);
        let mut text = String::new();
        let mut time = 0.0;
        let outer_rect = std::cell::Cell::new(Rect::NOTHING);

        let render = |ui: &mut Ui, text: &mut String| {
            let start = ui.cursor().min;
            let _ = text_field(ui, &p, "pad_test", text, "hint", 240.0, FieldStyle::default());
            outer_rect.set(Rect::from_min_size(start, Vec2::new(240.0, ui_row(CONTROL_HEIGHT))));
        };

        run_step(&ctx, &mut time, vec![], |ui| render(ui, &mut text));
        // Click 2px inside the top edge (vertical padding above the 18px line rect).
        let r = outer_rect.get();
        let pad_pos = Pos2::new(r.center().x, r.top() + 2.0);
        let out = right_click_with_wiggle(&ctx, &mut time, pad_pos, |ui| render(ui, &mut text));
        let paste_pos = find_menu_label(&out, "Paste").expect("Menu should open from field padding");
        left_click(&ctx, &mut time, paste_pos, |ui| render(ui, &mut text));
        assert_eq!(text, "from_pad");
    }

    #[test]
    fn right_clicking_field_inside_popup_keeps_parent_menu_open() {
        let ctx = egui::Context::default();
        let p = Palette::for_theme(ThemeKind::Light);
        let mut time = 0.0;
        let anchor_rect = std::cell::Cell::new(Rect::NOTHING);
        let filter_rect = std::cell::Cell::new(Rect::NOTHING);
        let menu_visible = std::cell::Cell::new(false);

        let render = |ui: &mut Ui| {
            let resp = ui.button("Open menu");
            anchor_rect.set(resp.rect);
            menu_visible.set(false);
            egui::Popup::menu(&resp)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .show(|ui| {
                    menu_visible.set(true);
                    ui.set_width(200.0);
                    let start = ui.cursor().min;
                    let _ = menu_filter(ui, &p, "Filter");
                    filter_rect.set(Rect::from_min_size(start, Vec2::new(200.0, ui_row(CONTROL_HEIGHT))));
                });
        };

        run_step(&ctx, &mut time, vec![], render);
        left_click(&ctx, &mut time, anchor_rect.get().center(), render);
        run_step(&ctx, &mut time, vec![], render);
        assert!(menu_visible.get(), "parent menu should be open");

        right_click_with_wiggle(&ctx, &mut time, filter_rect.get().center(), render);
        assert!(menu_visible.get(), "right-clicking menu_filter must not close parent menu");
    }

    #[test]
    fn permission_mode_icons_and_tones_normalize_across_all_harnesses() {
        use crate::protocol::AgentMode;
        use std::collections::HashSet;

        let mode = |id: &str,
                    label: &str,
                    icon: Option<&str>,
                    perm: Option<&str>,
                    color: Option<&str>,
                    unattended: bool| AgentMode {
            id: id.into(),
            label: label.into(),
            description: None,
            icon: icon.map(str::to_owned),
            permission_tier: perm.map(str::to_owned),
            color_tier: color.map(str::to_owned),
            is_unattended: unattended,
        };

        // Claude
        let claude = [
            mode("plan", "Plan Mode", Some("ShieldEllipsis"), Some("planning"), Some("planning"), false),
            mode("default", "Always Ask", Some("Shield"), Some("safe"), Some("safe"), false),
            mode("acceptEdits", "Accept File Edits", Some("ShieldPlus"), Some("moderate"), Some("moderate"), false),
            mode("auto", "Auto mode", Some("ShieldCheck"), Some("moderate"), Some("moderate"), false),
            mode("bypassPermissions", "Bypass", Some("ShieldOff"), Some("dangerous"), Some("dangerous"), true),
        ];
        assert_eq!(
            claude.iter().map(permission_mode_icon_for).collect::<Vec<_>>(),
            vec![Icon::Eye, Icon::ShieldCheck, Icon::FolderPen, Icon::ShieldQuestionMark, Icon::KeyRound]
        );
        assert_eq!(permission_mode_tone(&claude[0]), Tone::Info);
        assert_eq!(permission_mode_tone(&claude[1]), Tone::Neutral);
        assert_eq!(permission_mode_tone(&claude[4]), Tone::Danger);

        // Codex
        let codex = [
            mode("auto", "Default permissions", Some("Shield"), Some("moderate"), Some("moderate"), false),
            mode("auto-review", "Auto-review", Some("ShieldCheck"), Some("moderate"), Some("moderate"), false),
            mode("full-access", "Full access", Some("ShieldOff"), Some("dangerous"), Some("dangerous"), true),
        ];
        assert_eq!(
            codex.iter().map(permission_mode_icon_for).collect::<Vec<_>>(),
            vec![Icon::ShieldCheck, Icon::ShieldQuestionMark, Icon::KeyRound]
        );

        // Antigravity
        let antigravity = [
            mode("default", "Default", Some("Shield"), Some("safe"), None, false),
            mode("accept-edits", "Accept edits", Some("ShieldPlus"), Some("moderate"), None, false),
            mode("auto", "Auto", Some("ShieldAlert"), Some("dangerous"), None, false),
            mode("plan", "Plan", Some("ShieldEllipsis"), Some("safe"), None, false),
            mode("full-access", "Full access", Some("ShieldOff"), Some("dangerous"), Some("dangerous"), true),
        ];
        assert_eq!(
            antigravity.iter().map(permission_mode_icon_for).collect::<Vec<_>>(),
            vec![Icon::ShieldCheck, Icon::FolderPen, Icon::TriangleAlert, Icon::Eye, Icon::KeyRound]
        );
        // Attended dangerous "auto" stays neutral in the toolbar pill and warns in the menu.
        let p = Palette::for_theme(ThemeKind::PaseoDark);
        assert_eq!(permission_mode_tone(&antigravity[2]), Tone::Warning);
        assert_eq!(permission_mode_pill_tint(&p, &antigravity[2]), None);
        assert_eq!(
            permission_mode_menu_tint(&p, &antigravity[2]),
            Some(p.status_text(p.status_warning, p.surface1))
        );
        assert_eq!(
            permission_mode_pill_tint(&p, &antigravity[4]),
            Some(p.status_text(p.status_danger, p.surface1))
        );

        // OpenCode, Copilot, OMP, Mistral Vibe, Muse, GLM/ACP
        let opencode = [
            mode("build", "Build", Some("Shield"), Some("moderate"), Some("moderate"), false),
            mode("plan", "Plan", Some("ShieldEllipsis"), Some("planning"), Some("planning"), false),
        ];
        assert_eq!(
            opencode.iter().map(permission_mode_icon_for).collect::<Vec<_>>(),
            vec![Icon::Wrench, Icon::Eye]
        );

        let copilot = [
            mode("https://agentclientprotocol.com/protocol/session-modes#agent", "Agent", Some("Shield"), Some("moderate"), Some("moderate"), false),
            mode("https://agentclientprotocol.com/protocol/session-modes#plan", "Plan", Some("ShieldEllipsis"), Some("planning"), Some("planning"), false),
            mode("allow-all", "Allow all", Some("ShieldOff"), Some("dangerous"), Some("dangerous"), true),
        ];
        assert_eq!(
            copilot.iter().map(permission_mode_icon_for).collect::<Vec<_>>(),
            vec![Icon::ShieldCheck, Icon::Eye, Icon::KeyRound]
        );

        let omp = [
            mode("ask", "Always ask", Some("ShieldCheck"), Some("safe"), Some("safe"), false),
            mode("write", "Write approval", Some("ShieldAlert"), Some("moderate"), Some("moderate"), false),
            mode("full", "Full access", Some("ShieldOff"), Some("dangerous"), Some("dangerous"), true),
        ];
        assert_eq!(
            omp.iter().map(permission_mode_icon_for).collect::<Vec<_>>(),
            vec![Icon::ShieldCheck, Icon::FolderPen, Icon::KeyRound]
        );

        let vibe = [
            mode("ask", "Ask", Some("Shield"), Some("safe"), Some("safe"), false),
            mode("accept-edits", "Accept edits", Some("ShieldPlus"), Some("moderate"), Some("moderate"), false),
            mode("smart-approve", "Smart approve", Some("ShieldCheck"), Some("moderate"), Some("moderate"), false),
            mode("auto-approve", "Auto approve", Some("ShieldOff"), Some("dangerous"), Some("dangerous"), true),
        ];
        assert_eq!(
            vibe.iter().map(permission_mode_icon_for).collect::<Vec<_>>(),
            vec![Icon::ShieldCheck, Icon::FolderPen, Icon::ShieldQuestionMark, Icon::KeyRound]
        );

        let muse = [
            mode("onRequest", "Default", Some("ShieldCheck"), Some("safe"), Some("safe"), false),
            mode("promptUnmatched", "Ask", Some("ShieldAlert"), Some("moderate"), Some("moderate"), false),
            mode("denyUnmatched", "Strict", Some("ShieldCheck"), Some("safe"), Some("safe"), false),
            mode("allowAll", "Full access", Some("ShieldOff"), Some("dangerous"), Some("dangerous"), true),
        ];
        assert_eq!(
            muse.iter().map(permission_mode_icon_for).collect::<Vec<_>>(),
            vec![Icon::ShieldCheck, Icon::ShieldQuestionMark, Icon::Lock, Icon::KeyRound]
        );

        // Pi / custom metadata-only modes and legacy ID-only fallbacks
        let custom_danger = mode("custom-mode", "Custom", None, None, Some("dangerous"), false);
        assert_eq!(permission_mode_icon_for(&custom_danger), Icon::KeyRound);
        assert_eq!(permission_mode_tone(&custom_danger), Tone::Danger);
        let custom_plan = mode("explore", "Explore", None, Some("planning"), None, false);
        assert_eq!(permission_mode_icon_for(&custom_plan), Icon::Eye);
        assert_eq!(permission_mode_tone(&custom_plan), Tone::Info);
        assert_eq!(permission_mode_icon("ask-for-permission"), Icon::ShieldCheck);
        assert_eq!(permission_mode_icon("read-only"), Icon::Eye);
        assert_eq!(permission_mode_icon("yolo"), Icon::KeyRound);
        assert_eq!(permission_mode_icon("bypassPermissions"), Icon::KeyRound);

        // Every harness above has 100% distinct icons across its own modes.
        for modes in [
            claude.as_slice(),
            codex.as_slice(),
            antigravity.as_slice(),
            opencode.as_slice(),
            copilot.as_slice(),
            omp.as_slice(),
            vibe.as_slice(),
            muse.as_slice(),
        ] {
            let unique: HashSet<_> = modes.iter().map(permission_mode_icon_for).collect();
            assert_eq!(unique.len(), modes.len(), "duplicate icons in mode set {modes:?}");
        }

        // All tints come strictly from Palette contrast-checked helpers across themes.
        for kind in ThemeKind::ALL {
            let palette = Palette::for_theme(kind);
            assert_eq!(
                permission_mode_pill_tint(&palette, &antigravity[4]),
                Some(palette.status_text(palette.status_danger, palette.surface1))
            );
            assert_eq!(
                permission_mode_menu_tint(&palette, &antigravity[3]),
                Some(palette.status_text(palette.dot_running, palette.surface1))
            );
        }
    }

    #[test]
    fn toggle_switch_hover_does_not_use_focus_color_in_high_contrast() {
        for kind in [ThemeKind::HighContrastDark, ThemeKind::HighContrastLight] {
            let p = Palette::for_theme(kind);
            let ctx = egui::Context::default();
            let mut value = false;
            let mut time = 0.0;
            let rect = std::cell::Cell::new(Rect::NOTHING);
            let mut draw = |events| {
                run_step(&ctx, &mut time, events, |ui| {
                    let start = ui.cursor().min;
                    toggle_switch(ui, &p, &mut value, "Enable");
                    rect.set(Rect::from_min_size(start, Vec2::new(34.0, 20.0)));
                })
            };
            draw(vec![]);
            let out = draw(vec![egui::Event::PointerMoved(rect.get().center())]);
            let strokes: Vec<_> = out
                .shapes
                .iter()
                .filter_map(|cs| match &cs.shape {
                    egui::Shape::Rect(r) if r.stroke.width > 0.0 => Some(r.stroke.color),
                    _ => None,
                })
                .collect();
            assert!(!strokes.contains(&p.border_focus), "{kind:?}: hover must not draw focus color");
            assert!(strokes.contains(&p.hover_border()), "{kind:?}: hover should draw hover_border");
        }
    }

    #[test]
    fn checkbox_grows_for_wrapped_label_and_draws_focus_ring() {
        let ctx = egui::Context::default();
        let p = Palette::for_theme(ThemeKind::PaseoDark);
        let mut value = false;
        let mut time = 0.0;
        let mut rect = Rect::NOTHING;
        let label = "A checkbox label long enough to wrap onto multiple lines inside a narrow column";
        let out = run_step(&ctx, &mut time, vec![], |ui| {
            ui.set_max_width(140.0);
            let start = ui.cursor().min;
            checkbox(ui, &p, &mut value, label);
            rect = Rect::from_min_max(start, ui.min_rect().max);
        });
        assert!(rect.height() > ui_row(24.0), "wrapped checkbox must grow beyond single row height: {rect:?}");
        assert!(!out.shapes.is_empty());
    }

    #[test]
    fn notice_uses_high_contrast_border_in_high_contrast_themes() {
        for kind in [ThemeKind::HighContrastDark, ThemeKind::HighContrastLight] {
            let p = Palette::for_theme(kind);
            let ctx = egui::Context::default();
            let mut time = 0.0;
            let out = run_step(&ctx, &mut time, vec![], |ui| {
                notice(ui, &p, Icon::Info, Tone::Warning, "Check settings");
            });
            let border = out.shapes.iter().find_map(|cs| match &cs.shape {
                egui::Shape::Rect(r) if r.stroke.width > 0.0 => Some(r.stroke.color),
                _ => None,
            });
            assert_eq!(border, Some(Tone::Warning.color(&p)), "{kind:?}");
        }
    }

    #[test]
    fn confirm_dialog_defaults_focus_to_cancel_and_enter_never_confirms_destructive_action() {
        let ctx = egui::Context::default();
        let p = Palette::for_theme(ThemeKind::PaseoDark);
        let mut time = 0.0;
        let bg_id = std::cell::Cell::new(Id::NULL);
        let mut answer = None;

        // First focus a background button before opening the dialog.
        run_step(&ctx, &mut time, vec![], |ui| {
            let resp = ui.button("Background");
            bg_id.set(resp.id);
            resp.request_focus();
        });
        assert!(ctx.memory(|m| m.has_focus(bg_id.get())));

        let show = |ui: &mut Ui, answer: &mut Option<bool>| {
            let _ = ui.button("Background");
            *answer = confirm_dialog(
                ui.ctx(),
                &p,
                "destructive_test_dialog",
                420.0,
                "Delete everything?",
                |ui| {
                    ui.label(muted(&p, "This cannot be undone."));
                },
                TextButton::new(ButtonKind::Danger, "Delete"),
            );
        };

        // Frame 1: dialog opens -> background focus surrendered, Cancel receives focus.
        let out = run_step(&ctx, &mut time, vec![], |ui| show(ui, &mut answer));
        assert_eq!(answer, None);
        assert!(!ctx.memory(|m| m.has_focus(bg_id.get())), "modal must surrender background focus");
        assert!(ctx.memory(|m| m.focused()).is_some(), "Cancel should receive default focus");

        // Frame 2: pressing Enter immediately activates Cancel (Some(false)), never Delete.
        run_step(&ctx, &mut time, press(egui::Key::Enter), |ui| show(ui, &mut answer));
        assert_eq!(answer, Some(false), "Enter on freshly opened confirm_dialog must cancel");

        // Re-opening immediately on the next frame still focuses Cancel and Escape cancels.
        answer = None;
        run_step(&ctx, &mut time, vec![], |ui| show(ui, &mut answer));
        assert_eq!(answer, None);
        assert!(ctx.memory(|m| m.focused()).is_some());
        run_step(&ctx, &mut time, press(egui::Key::Escape), |ui| show(ui, &mut answer));
        assert_eq!(answer, Some(false), "Escape must cancel confirm_dialog");

        // Re-opening and single-clicking Delete confirms.
        answer = None;
        let out = run_step(&ctx, &mut time, vec![], |ui| show(ui, &mut answer));
        let delete_pos = find_menu_label(&out, "Delete").expect("Delete button should be visible");
        left_click(&ctx, &mut time, delete_pos, |ui| show(ui, &mut answer));
        assert_eq!(answer, Some(true), "explicit single click on Delete must confirm");
    }

    #[test]
    fn confirm_dialog_preserves_content_input_focus_when_requested() {
        let ctx = egui::Context::default();
        let p = Palette::for_theme(ThemeKind::Light);
        let mut time = 0.0;
        let mut draft = String::new();
        let field_id = std::cell::Cell::new(Id::NULL);
        let mut is_new = true;

        run_step(&ctx, &mut time, vec![], |ui| {
            let _ = confirm_dialog(
                ui.ctx(),
                &p,
                "prompt_focus_test_dialog",
                420.0,
                "Enter a name",
                |ui| {
                    let resp = text_field(ui, &p, "prompt_field", &mut draft, "Name", 240.0, FieldStyle::default());
                    field_id.set(resp.id);
                    if std::mem::take(&mut is_new) {
                        resp.request_focus();
                    }
                },
                TextButton::new(ButtonKind::Primary, "Save"),
            );
        });
        assert!(
            ctx.memory(|m| m.has_focus(field_id.get())),
            "Cancel default focus must not steal focus explicitly requested by dialog content"
        );
    }

    #[test]
    fn confirm_removal_defaults_focus_to_keep_and_handles_enter_and_escape() {
        let ctx = egui::Context::default();
        let p = Palette::for_theme(ThemeKind::Light);
        let mut time = 0.0;
        let mut answer = None;

        // Opening confirm_removal focuses Keep, so pressing Enter chooses Keep (Some(false)).
        run_step(&ctx, &mut time, vec![], |ui| {
            answer = confirm_removal(ui, &p, "Remove");
        });
        assert_eq!(answer, None);
        run_step(&ctx, &mut time, press(egui::Key::Enter), |ui| {
            answer = confirm_removal(ui, &p, "Remove");
        });
        assert_eq!(answer, Some(false), "Enter on freshly opened confirm_removal must keep");

        // Re-opening and pressing Escape also chooses Keep (Some(false)).
        answer = None;
        run_step(&ctx, &mut time, vec![], |ui| {
            answer = confirm_removal(ui, &p, "Remove");
        });
        assert_eq!(answer, None);
        run_step(&ctx, &mut time, press(egui::Key::Escape), |ui| {
            answer = confirm_removal(ui, &p, "Remove");
        });
        assert_eq!(answer, Some(false), "Escape on focused confirm_removal must keep");
    }

    #[test]
    fn spinner_arc_cache_invalidates_on_tessellation_options_and_is_bounded() {
        let ctx = egui::Context::default();
        let a = spinner_arc(&ctx, 5.0, Color32::RED, 42.0);
        let b = spinner_arc(&ctx, 5.0, Color32::RED, 42.0);
        assert!(Arc::ptr_eq(&a, &b), "identical spinner arc inputs must hit cache");

        ctx.tessellation_options_mut(|o| o.feathering = !o.feathering);
        let c = spinner_arc(&ctx, 5.0, Color32::RED, 42.0);
        assert!(!Arc::ptr_eq(&a, &c), "tessellation option change must invalidate spinner arc cache");

        // Filling beyond the cache bound evicts cleanly and still hits for recent entries.
        for i in 0..80u8 {
            let _ = spinner_arc(&ctx, 5.0, Color32::from_rgb(i, 10, 20), 42.0);
        }
        let recent_a = spinner_arc(&ctx, 5.0, Color32::from_rgb(79, 10, 20), 42.0);
        let recent_b = spinner_arc(&ctx, 5.0, Color32::from_rgb(79, 10, 20), 42.0);
        assert!(Arc::ptr_eq(&recent_a, &recent_b));
    }

    #[test]
    fn segmented_control_handles_empty_choices_and_reuses_cached_galleys() {
        let ctx = egui::Context::default();
        let p = Palette::for_theme(ThemeKind::PaseoDark);
        let mut time = 0.0;
        let empty: [(u8, &str); 0] = [];
        run_step(&ctx, &mut time, vec![], |ui| {
            assert_eq!(segmented_control(ui, &p, &empty, 0), None);
        });

        let choices = [(0u8, "seg_cache_alpha"), (1u8, "seg_cache_beta")];
        run_step(&ctx, &mut time, vec![], |ui| {
            let _ = segmented_control(ui, &p, &choices, 0);
        });
        let count_after_first = laid_out("seg_cache_");
        assert_eq!(count_after_first, 2);
        run_step(&ctx, &mut time, vec![], |ui| {
            let _ = segmented_control(ui, &p, &choices, 0);
        });
        assert_eq!(laid_out("seg_cache_"), count_after_first, "segmented control must reuse cached galleys");
    }

    #[test]
    fn toggle_switch_in_eink_uses_high_contrast_paper_and_ink() {
        let ctx = egui::Context::default();
        let p = Palette::for_theme(ThemeKind::EInk);
        let mut value = false;
        let mut time = 0.0;
        let out = run_step(&ctx, &mut time, vec![], |ui| {
            toggle_switch(ui, &p, &mut value, "Flat paper switch");
        });
        let knob = out.shapes.iter().find_map(|cs| match &cs.shape {
            egui::Shape::Circle(c) => Some(c.fill),
            _ => None,
        });
        assert_eq!(knob, Some(p.foreground), "E-ink off toggle knob must use ink foreground");
        let border = out.shapes.iter().find_map(|cs| match &cs.shape {
            egui::Shape::Rect(r) if r.stroke.width > 0.0 => Some(r.stroke.color),
            _ => None,
        });
        assert_eq!(border, Some(p.border_accent), "E-ink off toggle track must have border_accent outline");
    }

    #[test]
    fn search_field_with_key_reserves_space_for_shortcut_cap() {
        let ctx = egui::Context::default();
        let p = Palette::for_theme(ThemeKind::PaseoDark);
        let mut text = String::new();
        let mut time = 0.0;
        let hint = "Filter all workspaces and recent agents";
        let out = run_step(&ctx, &mut time, vec![], |ui| {
            let _ = search_field_with_key(ui, &p, "search_cap_overlap", &mut text, hint, 160.0, Some("Ctrl+K"));
        });
        let find_rect = |needle: &str| {
            out.shapes.iter().find_map(|cs| match &cs.shape {
                egui::Shape::Text(t) if t.galley.text().starts_with(needle) => Some(t.visual_bounding_rect()),
                _ => None,
            })
        };
        let hint_rect = find_rect("Filter").expect("hint text should be visible");
        let cap_rect = find_rect("Ctrl+K").expect("shortcut key cap should be visible");
        assert!(
            hint_rect.right() < cap_rect.left(),
            "hint {hint_rect:?} must not overlap key cap {cap_rect:?}"
        );
    }
}
