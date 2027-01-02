//! Bottom-right frame counter, hover telemetry and quick settings.

use crate::diff_cache::format_file_size;
use crate::frame_stats::{FRAMES, Frame, FrameStats, SECONDS, percentiles};
use crate::{motion, perf};
use crate::state::{AppState, ConnectionState};
use crate::theme::{Palette, ui_font, ui_mono, ui_px, ui_row};
use crate::ui::widgets::{
    Tone, cached_no_wrap_galley, hairline, paint_cached_text, paint_truncated_text, row_galley_top,
    segmented_control, toggle_switch, truncated_galley,
};
use egui::emath::GuiRounding as _;
use egui::{Align2, Color32, CornerRadius, Mesh, Pos2, Rect, Sense, Shape, Stroke, Ui, Vec2};
use fastframe_fonts::Weight;
use std::time::Duration;

/// Idle refresh interval for the telemetry tooltip.
const REFRESH: Duration = Duration::from_millis(500);
/// 60 Hz frame deadline.
const SLOW_US: f32 = 1e6 / 60.0;
/// Width of half the popup.
const COLUMN: f32 = 172.0;
const GAP: f32 = 16.0;
const ROW: f32 = 16.0;
/// Height of a window that has room for the whole popup above the counter.
const FULL_HEIGHT: f32 = 564.0;
/// Distance from the window's right and bottom edges, which leaves the counter 6 px inside
/// the corner of the card.
const INSET: f32 = super::CARD_MARGIN + 6.0;

/// Height that pages leave free for the counter at the bottom of the card.
pub const STRIP: f32 = 28.0;

fn status_counter_anchor() -> Option<Pos2> {
    super::win2k_window::counter_anchor().or_else(super::winxp_window::counter_anchor)
}

pub fn strip(state: &AppState) -> f32 {
    if state.frame_stats.show_hud && status_counter_anchor().is_none() { STRIP } else { 0.0 }
}

#[inline]
pub(crate) fn hud_display_key(ema_us: f32, fps: f64) -> u64 {
    let time_part = if ema_us < 999.5 {
        (ema_us.round().max(0.0) as u64) << 1
    } else {
        (((ema_us / 10.0).round().max(0.0) as u64) << 1) | 1
    };
    let fps_part = if fps >= 1_000.0 {
        (((fps / 100.0).round().max(0.0) as u64) << 1) | 1
    } else {
        (fps.round().max(0.0) as u64) << 1
    };
    (time_part << 32) | (fps_part & 0xFFFF_FFFF)
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct HudBankKey {
    ctx_uid: u64,
    ppp_bits: u32,
    atlas_bits: u32,
    atlas_size: [usize; 2],
    font_size_bits: u32,
    screen_bits: [u32; 4],
    anchor: Option<(u32, u32)>,
    square_pill: bool,
    fill: Color32,
    border: Color32,
    fg: Color32,
}

struct HudGlyphQuad {
    ch: char,
    advance: f32,
    mesh: Mesh,
}

struct HudBank {
    key: HudBankKey,
    pill_rect: Rect,
    pill_mesh: Mesh,
    /// Digit vertical midpoint below line top.
    digit_mid: f32,
    glyphs: Vec<HudGlyphQuad>,
    ascii_map: [u8; 128],
    mu_idx: u8,
    last_patch: HudPatchState,
    last_mesh: Option<std::sync::Arc<Mesh>>,
}

impl HudBank {
    #[inline]
    fn glyph_for(&self, ch: char) -> Option<&HudGlyphQuad> {
        let idx = if (ch as u32) < 128 {
            self.ascii_map[ch as usize]
        } else if ch == 'µ' {
            self.mu_idx
        } else {
            u8::MAX
        };
        self.glyphs.get(idx as usize)
    }
}

/// Cached layout of each slot, for patching HUD digits bit-exactly in place while the character
/// count stays the same.
#[derive(Clone)]
pub struct HudPatchState {
    pub display_key: u64,
    pub pill_rect: Rect,
    bank_key: Option<HudBankKey>,
    text_y0: f32,
    label_len: u8,
    label_bytes: [u8; 48],
    char_v_off: [u16; 48],
    char_dx: [f32; 48],
    char_adv: [f32; 48],
}

impl Default for HudPatchState {
    fn default() -> Self {
        Self {
            display_key: u64::MAX,
            pill_rect: Rect::NOTHING,
            bank_key: None,
            text_y0: 0.0,
            label_len: 0,
            label_bytes: [0; 48],
            char_v_off: [u16::MAX; 48],
            char_dx: [0.0; 48],
            char_adv: [0.0; 48],
        }
    }
}

thread_local! {
    static HUD_BANK: std::cell::RefCell<Option<HudBank>> = const { std::cell::RefCell::new(None) };
}

fn hud_bank_key(
    ctx: &egui::Context,
    p: Palette,
    screen: Rect,
    ppp_bits: u32,
    atlas_bits: u32,
) -> (egui::FontId, HudBankKey) {
    let font = ui_mono(10.0);
    let key = HudBankKey {
        ctx_uid: crate::icon_atlas::ctx_uid(ctx),
        ppp_bits,
        atlas_bits,
        // Glyph UVs are normalized to the atlas size at tessellation time.
        atlas_size: ctx.fonts(|f| f.font_image_resolution()),
        font_size_bits: font.size.to_bits(),
        anchor: status_counter_anchor().map(|pos| (pos.x.to_bits(), pos.y.to_bits())),
        square_pill: p.win2k || p.macos9 || p.nextstep,
        screen_bits: [
            screen.min.x.to_bits(),
            screen.min.y.to_bits(),
            screen.max.x.to_bits(),
            screen.max.y.to_bits(),
        ],
        fill: p.surface1,
        border: p.border,
        fg: p.foreground_extra_muted,
    };
    (font, key)
}

fn ensure_hud_bank<'a>(
    guard: &'a mut Option<HudBank>,
    ctx: &egui::Context,
    p: Palette,
    screen: Rect,
    ppp_bits: u32,
    atlas_bits: u32,
) -> &'a mut HudBank {
    let (font, bank_key) = hud_bank_key(ctx, p, screen, ppp_bits, atlas_bits);
    let ppp = f32::from_bits(ppp_bits);
    let needs_rebuild = guard.as_ref().is_none_or(|b| b.key != bank_key);
    if needs_rebuild {
        const ALPHABET: &str = "0123456789.- µskmpf";
        let galleys: Vec<(char, std::sync::Arc<egui::Galley>)> = ctx.fonts_mut(|f| {
            let mut char_buf = [0u8; 4];
            ALPHABET
                .chars()
                .map(|ch| {
                    let s = ch.encode_utf8(&mut char_buf);
                    let galley = f.layout_no_wrap(
                        s.to_owned(),
                        font.clone(),
                        p.foreground_extra_muted,
                    );
                    (ch, galley)
                })
                .collect()
        });
        let mut glyphs: Vec<HudGlyphQuad> = Vec::with_capacity(galleys.len());
        let mut shapes: Vec<egui::epaint::ClippedShape> = Vec::with_capacity(galleys.len());
        for (idx, (ch, galley)) in galleys.into_iter().enumerate() {
            let advance = galley.size().x;
            glyphs.push(HudGlyphQuad {
                ch,
                advance,
                mesh: Mesh::default(),
            });
            // Distinct non-clipping clip_rect per glyph keeps each glyph in its own mesh while
            // running a single batched `ctx.tessellate` call.
            let tag_rect = Rect::from_min_max(
                Pos2::new(-100.0 - idx as f32, -100.0),
                screen.max,
            );
            shapes.push(egui::epaint::ClippedShape::new(
                tag_rect,
                Shape::Text(egui::epaint::TextShape::new(
                    Pos2::ZERO,
                    galley,
                    p.foreground_extra_muted,
                )),
            ));
        }
        for prim in ctx.tessellate(shapes, ppp) {
            if let egui::epaint::Primitive::Mesh(pm) = prim.primitive {
                let idx = (-100.0 - prim.clip_rect.min.x).round() as isize;
                if let Some(slot) = usize::try_from(idx).ok().and_then(|i| glyphs.get_mut(i)) {
                    slot.mesh.append(pm);
                }
            }
        }
        let mut ascii_map = [u8::MAX; 128];
        let mut mu_idx = u8::MAX;
        for (idx, g) in glyphs.iter().enumerate() {
            if (g.ch as u32) < 128 {
                ascii_map[g.ch as usize] = idx as u8;
            } else if g.ch == 'µ' {
                mu_idx = idx as u8;
            }
        }
        let pill_rect = counter_rect(screen, ppp);
        let pill_radius = if bank_key.square_pill {
            CornerRadius::ZERO
        } else {
            CornerRadius::same(5)
        };
        let prims = ctx.tessellate(
            vec![egui::epaint::ClippedShape::new(
                screen,
                if bank_key.anchor.is_some() { Shape::Noop } else { Shape::Rect(egui::epaint::RectShape::new(
                    pill_rect,
                    pill_radius,
                    p.surface1,
                    Stroke::new(1.0, p.border),
                    egui::StrokeKind::Inside,
                )) },
            )],
            ppp,
        );
        let mut pill_mesh = Mesh::default();
        for prim in prims {
            if let egui::epaint::Primitive::Mesh(pm) = prim.primitive {
                pill_mesh.append(pm);
            }
        }
        *guard = Some(HudBank {
            key: bank_key,
            pill_rect,
            pill_mesh,
            digit_mid: glyphs[0].mesh.calc_bounds().center().y,
            glyphs,
            ascii_map,
            mu_idx,
            last_patch: HudPatchState::default(),
            last_mesh: None,
        });
    }
    guard.as_mut().unwrap()
}

fn fill_hud_mesh_into(
    bank: &HudBank,
    ppp: f32,
    label: &str,
    display_key: u64,
    patch: &mut HudPatchState,
    dst: &mut Mesh,
) -> Rect {
    let bytes = label.as_bytes();
    // Patches digits bit-exactly in place when the label keeps its length and every changed byte is
    // a same-advance 4-vertex ASCII glyph (e.g. "812.3k" -> "812.4k").
    if patch.bank_key == Some(bank.key)
        && bytes.len() == patch.label_len as usize
        && bytes.len() <= 48
        && !dst.vertices.is_empty()
        && patch.pill_rect.is_positive()
    {
        let mut can_patch = true;
        let mut char_i = 0usize;
        let mut bi = 0usize;
        while bi < bytes.len() {
            let b = bytes[bi];
            let ob = patch.label_bytes[bi];
            if b < 128 && ob < 128 {
                if b != ob {
                    let g_idx = bank.ascii_map[b as usize];
                    let Some(g) = bank.glyphs.get(g_idx as usize) else {
                        can_patch = false;
                        break;
                    };
                    let v_off = patch.char_v_off[char_i];
                    if v_off == u16::MAX
                        || g.mesh.vertices.len() != 4
                        || g.advance.to_bits() != patch.char_adv[char_i].to_bits()
                        || (v_off as usize) + 4 > dst.vertices.len()
                    {
                        can_patch = false;
                        break;
                    }
                }
                bi += 1;
                char_i += 1;
            } else if b == ob {
                let step = if b >= 0xF0 {
                    4
                } else if b >= 0xE0 {
                    3
                } else {
                    2
                };
                if bi + step > bytes.len() || bytes[bi..bi + step] != patch.label_bytes[bi..bi + step] {
                    can_patch = false;
                    break;
                }
                bi += step;
                char_i += 1;
            } else {
                can_patch = false;
                break;
            }
        }
        if can_patch {
            let text_y0 = patch.text_y0;
            let mut char_i = 0usize;
            let mut bi = 0usize;
            while bi < bytes.len() {
                let b = bytes[bi];
                if b < 128 {
                    if b != patch.label_bytes[bi] {
                        let g = &bank.glyphs[bank.ascii_map[b as usize] as usize];
                        let v_off = patch.char_v_off[char_i] as usize;
                        let dx = patch.char_dx[char_i];
                        let target = &mut dst.vertices[v_off..v_off + 4];
                        for (dst_v, src_v) in target.iter_mut().zip(&g.mesh.vertices) {
                            let mut nv = *src_v;
                            nv.pos.x += dx;
                            nv.pos.y += text_y0;
                            *dst_v = nv;
                        }
                        patch.label_bytes[bi] = b;
                    }
                    bi += 1;
                    char_i += 1;
                } else {
                    let step = if b >= 0xF0 {
                        4
                    } else if b >= 0xE0 {
                        3
                    } else {
                        2
                    };
                    bi += step;
                    char_i += 1;
                }
            }
            patch.display_key = display_key;
            return patch.pill_rect;
        }
    }

    let text_w: f32 = label
        .chars()
        .filter_map(|ch| bank.glyph_for(ch))
        .map(|g| g.advance)
        .sum();

    let pill_rect = bank.pill_rect;
    let pill_mesh = &bank.pill_mesh;
    let text_x0 = (pill_rect.right() - 14.0 - text_w).max(pill_rect.left() + 3.0).round_to_pixels(ppp);
    let text_y0 = (pill_rect.center().y - bank.digit_mid).round_to_pixels(ppp);

    dst.texture_id = pill_mesh.texture_id;
    dst.vertices.clear();
    dst.indices.clear();
    dst.vertices.extend_from_slice(&pill_mesh.vertices);
    dst.indices.extend_from_slice(&pill_mesh.indices);
    dst.reserve_vertices(label.len() * 4);
    dst.reserve_triangles(label.len() * 2);
    let mut cursor_x = text_x0;
    let mut char_i = 0usize;
    for ch in label.chars() {
        if let Some(g) = bank.glyph_for(ch) {
            let dx = (cursor_x * ppp).round() / ppp;
            if char_i < 48 {
                patch.char_dx[char_i] = dx;
                patch.char_adv[char_i] = g.advance;
            }
            if !g.mesh.is_empty() {
                let base = dst.vertices.len() as u32;
                if char_i < 48 {
                    patch.char_v_off[char_i] = base.min(u16::MAX as u32) as u16;
                }
                for &idx in &g.mesh.indices {
                    dst.indices.push(idx + base);
                }
                for v in &g.mesh.vertices {
                    let mut nv = *v;
                    nv.pos.x += dx;
                    nv.pos.y += text_y0;
                    dst.vertices.push(nv);
                }
            } else if char_i < 48 {
                patch.char_v_off[char_i] = u16::MAX;
            }
            cursor_x += g.advance;
            char_i += 1;
        }
    }
    patch.display_key = display_key;
    patch.pill_rect = pill_rect;
    patch.bank_key = Some(bank.key);
    patch.text_y0 = text_y0;
    let copy_len = bytes.len().min(48);
    patch.label_len = copy_len as u8;
    patch.label_bytes[..copy_len].copy_from_slice(&bytes[..copy_len]);
    pill_rect
}

/// Where the counter stands, and its pre-tessellated `Shape::Mesh`. Pre-baked monospace glyph quads
/// let even frame-by-frame changes skip HarfBuzz shaping and `ctx.tessellate`.
#[allow(clippy::too_many_arguments)]
pub fn build_fast_hud_shape(
    ctx: &egui::Context,
    p: Palette,
    ema_us: f32,
    fps: f64,
    screen: Rect,
    ppp_bits: u32,
    atlas_bits: u32,
) -> (Rect, Shape) {
    let display_key = hud_display_key(ema_us, fps);
    let ppp = f32::from_bits(ppp_bits);

    HUD_BANK.with(|cell| {
        let mut guard = cell.borrow_mut();
        let bank = ensure_hud_bank(&mut guard, ctx, p, screen, ppp_bits, atlas_bits);

        // Same digits as in the previous frame: no formatting (~10 ns).
        if bank.last_patch.display_key == display_key
            && let Some(mesh) = &bank.last_mesh
        {
            return (bank.last_patch.pill_rect, Shape::Mesh(std::sync::Arc::clone(mesh)));
        }

        let mut buf = [0u8; 48];
        let label = format_hud_label(&mut buf, ema_us, fps);
        let mut patch = bank.last_patch.clone();
        let mut arc = bank
            .last_mesh
            .take()
            .unwrap_or_else(|| std::sync::Arc::new(Mesh::default()));
        let mesh_mut = std::sync::Arc::make_mut(&mut arc);
        let pill_rect = fill_hud_mesh_into(bank, ppp, label, display_key, &mut patch, mesh_mut);
        bank.last_patch = patch;
        bank.last_mesh = Some(std::sync::Arc::clone(&arc));
        (pill_rect, Shape::Mesh(arc))
    })
}

/// Updates `dst_mesh` in-place when the displayed HUD digits change (zero allocations once warmed).
#[allow(clippy::too_many_arguments)]
pub fn update_hud_mesh_in_place(
    ctx: &egui::Context,
    p: Palette,
    ema_us: f32,
    fps: f64,
    screen: Rect,
    ppp_bits: u32,
    atlas_bits: u32,
    patch: &mut HudPatchState,
    dst_mesh: &mut Mesh,
) -> Rect {
    let display_key = hud_display_key(ema_us, fps);
    let (_, bank_key) = hud_bank_key(ctx, p, screen, ppp_bits, atlas_bits);
    if patch.display_key == display_key
        && patch.bank_key == Some(bank_key)
        && !dst_mesh.is_empty()
        && patch.pill_rect.is_positive()
    {
        return patch.pill_rect;
    }
    let ppp = f32::from_bits(ppp_bits);

    HUD_BANK.with(|cell| {
        let mut guard = cell.borrow_mut();
        let bank = ensure_hud_bank(&mut guard, ctx, p, screen, ppp_bits, atlas_bits);
        let mut buf = [0u8; 48];
        let label = format_hud_label(&mut buf, ema_us, fps);
        fill_hud_mesh_into(bank, ppp, label, display_key, patch, dst_mesh)
    })
}

pub(super) fn counter_rect(screen: Rect, ppp: f32) -> Rect {
    let size = Vec2::new(ui_px(102.0) + 14.0, ui_px(12.0) + 4.0);
    let max = match status_counter_anchor() {
        Some(pos) => pos + Vec2::new(7.0, size.y * 0.5),
        None => screen.max - Vec2::splat(INSET),
    };
    Rect::from_min_max(max - size, max).round_to_pixels(ppp)
}

pub fn show_frame_counter(ctx: &egui::Context, state: &mut AppState) {
    if !state.frame_stats.show_hud {
        return;
    }
    let mut p = state.palette;
    if state.vibe.active {
        p.surface1 = p.surface1.gamma_multiply(0.48);
        p.border = p.border.gamma_multiply(0.45);
        p.foreground_extra_muted = p.foreground.gamma_multiply(0.42);
    }
    let (ema_us, fps) = state.frame_stats.hud;

    let screen = ctx.viewport_rect();
    let (ppp_bits, atlas_bits) = crate::ui::widgets::frame_render_metrics(ctx);
    let (rect, shape) = build_fast_hud_shape(ctx, p, ema_us, fps, screen, ppp_bits, atlas_bits);
    let layer = crate::render_cache::hud_layer_id();
    ctx.graphics_mut(|g| {
        g.entry(layer).add(screen, shape);
    });
    let popup_id = layer.id.with("quick settings");
    let was_open = egui::Popup::is_id_open(ctx, popup_id);
    let counter = egui::Area::new(layer.id)
        .order(layer.order)
        .fixed_pos(rect.min)
        .fade_in(false)
        .show(ctx, |ui| {
            let (rect, response) = ui.allocate_exact_size(rect.size(), Sense::click());
            let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
            response.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), "Frame timing settings")
            });
            let outline = if response.has_focus() || was_open {
                Some(p.border_focus)
            } else if response.hovered() {
                Some(p.border_accent)
            } else {
                None
            };
            if let Some(color) = outline {
                let radius = if status_counter_anchor().is_some() || p.win2k || p.macos9 || p.nextstep {
                    CornerRadius::ZERO
                } else {
                    CornerRadius::same(5)
                };
                let stroke_w = if p.high_contrast && response.has_focus() { 2.0 } else { 1.0 };
                ui.painter().rect_stroke(rect, radius, Stroke::new(stroke_w, color), egui::StrokeKind::Inside);
            }
            response
        })
        .inner;
    let clicked = counter.clicked();
    if was_open || clicked {
        let palette = state.palette;
        let width = ui_px(280.0).min((ctx.content_rect().width() - 24.0).max(0.0));
        let popup_radius = if palette.win2k || palette.macos9 || palette.nextstep {
            0.0
        } else if palette.winxp {
            4.0
        } else {
            8.0
        };
        let popup_shadow = palette.shadow(ctx.style().visuals.popup_shadow);
        egui::Popup::from_toggle_button_response(&counter)
            .id(popup_id)
            .align(egui::RectAlign::TOP_END)
            .gap(4.0)
            .width(width)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .accessible_name("Frame timing settings")
            .frame(
                egui::Frame::new()
                    .fill(palette.surface1)
                    .stroke(Stroke::new(1.0, palette.border))
                    .corner_radius(popup_radius)
                    .shadow(popup_shadow)
                    .inner_margin(10),
            )
            .show(|ui| {
                ui.set_width(width);
                show_quick_settings(ui, state);
            });
    } else if counter.contains_pointer() {
        // An overlay opened from the keyboard can cover the counter the pointer still rests on.
        let mut details = egui::Tooltip::for_enabled(&counter);
        details.popup = details.popup.align(egui::RectAlign::TOP_END);
        details.show(|ui| show_details(ui, state));
    }
    let open = (was_open || clicked) && egui::Popup::is_id_open(ctx, popup_id);
    ctx.accesskit_node_builder(counter.id, |node| node.set_expanded(open));
}

fn show_quick_settings(ui: &mut Ui, state: &mut AppState) {
    let p = state.palette;
    let was_capped = state.config.effective_max_fps();
    let mut vsync_changed = false;
    let mut adaptive_sync_changed = false;
    let mut motion_changed = false;
    for (label, value, changed) in [
        ("VSync", &mut state.config.vsync, &mut vsync_changed),
        ("Adaptive Sync", &mut state.config.adaptive_sync, &mut adaptive_sync_changed),
        ("Motion", &mut state.config.animate_interface, &mut motion_changed),
    ] {
        ui.horizontal(|ui| {
            ui.set_min_height(ui_row(24.0));
            ui.label(egui::RichText::new(label).color(p.foreground).font(ui_font(Weight::Medium, 12.0)));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                *changed = toggle_switch(ui, &p, value, label);
            });
        });
    }
    ui.add_space(4.0);
    hairline(ui, &p);
    ui.add_space(4.0);
    ui.label(egui::RichText::new("Max FPS").color(p.foreground).font(ui_font(Weight::Medium, 12.0)));
    ui.add_space(4.0);
    let mut cap = segmented_control(ui, &p, super::settings::FPS_PRESETS, was_capped).unwrap_or(was_capped);
    if let Some(fps) = cap {
        cap = Some(super::settings::custom_fps_row(ui, &p, fps, ""));
    }

    let display_sync_changed = vsync_changed || adaptive_sync_changed;
    if display_sync_changed {
        state.on_vsync_changed(ui.ctx());
    }
    if cap != was_capped {
        state.config.max_fps = cap;
        state.sync_max_fps(ui.ctx());
    }
    if motion_changed {
        motion::set_zen_motion(state.config.animate_interface && state.config.animation_effects.zen_transition);
        motion::tick_effects(ui.input(|i| i.time), state.config.animates_interface() && !p.win2k, state.config.animation_effects);
        state.changes.everything();
        ui.ctx().request_repaint();
    }
    if display_sync_changed || motion_changed || cap != was_capped {
        state.config.save();
    }
}

#[inline]
fn push_bytes(buf: &mut [u8; 48], len: &mut usize, src: &[u8]) {
    let n = src.len().min(buf.len() - *len);
    buf[*len..*len + n].copy_from_slice(&src[..n]);
    *len += n;
}

#[inline]
fn push_u64(buf: &mut [u8; 48], len: &mut usize, mut n: u64) {
    let mut tmp = [0u8; 20];
    let mut i = tmp.len();
    loop {
        i -= 1;
        tmp[i] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    push_bytes(buf, len, &tmp[i..]);
}

fn format_hud_label(buf: &mut [u8; 48], ema_us: f32, fps: f64) -> &str {
    if ema_us == 0.0 && fps == 0.0 {
        return "-- µs  -- fps";
    }
    let mut len = 0usize;
    if ema_us < 999.5 {
        let us = ema_us.round().max(0.0) as u64;
        push_u64(buf, &mut len, us);
        push_bytes(buf, &mut len, " µs  ".as_bytes());
    } else {
        let centi_ms = (ema_us / 10.0).round().max(0.0) as u64;
        push_u64(buf, &mut len, centi_ms / 100);
        let frac = centi_ms % 100;
        push_bytes(
            buf,
            &mut len,
            &[b'.', b'0' + (frac / 10) as u8, b'0' + (frac % 10) as u8],
        );
        push_bytes(buf, &mut len, b" ms  ");
    }
    if fps >= 1_000.0 {
        let tenths_k = (fps / 100.0).round().max(0.0) as u64;
        push_u64(buf, &mut len, tenths_k / 10);
        push_bytes(buf, &mut len, &[b'.', b'0' + (tenths_k % 10) as u8]);
        push_bytes(buf, &mut len, b"k fps");
    } else {
        push_u64(buf, &mut len, fps.round().max(0.0) as u64);
        push_bytes(buf, &mut len, b" fps");
    }
    std::str::from_utf8(&buf[..len]).unwrap_or("")
}

fn show_details(ui: &mut Ui, state: &AppState) {
    ui.ctx().request_repaint_after(REFRESH);
    let (p, stats) = (&state.palette, &state.frame_stats);
    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(8, 6))
        .show(ui, |ui| {
            let max_w = (ui.ctx().viewport_rect().width() - 32.0).max(200.0);
            let width = (ui_px(COLUMN) * 2.0 + GAP).min(max_w);
            let column = ((width - GAP) * 0.5).max(80.0);
            ui.set_width(width);
            ui.spacing_mut().item_spacing = Vec2::new(GAP, 8.0);

            let frames = format!("last {FRAMES} frames");
            for (title, time) in [
                ("Layout", (|f| f.layout_us) as fn(&Frame) -> f32),
                ("Render", Frame::render_us),
            ] {
                Graph {
                    title,
                    span: &frames,
                    slots: FRAMES,
                    values: stats.frames.iter().map(time).collect(),
                    cut_spikes: true,
                    format: time_text,
                }
                .show(ui, p, width);
            }
            let seconds = format!("last {SECONDS} s");
            ui.horizontal(|ui| {
                Graph {
                    title: "Frames per second",
                    span: &seconds,
                    slots: SECONDS,
                    values: stats.seconds.iter().map(|s| s.frames as f32).collect(),
                    cut_spikes: false,
                    format: |n| format!("{n:.0}"),
                }
                .show(ui, p, column);
                Graph {
                    title: "CPU, of one core",
                    span: &seconds,
                    slots: SECONDS,
                    values: stats.seconds.iter().filter_map(|s| s.cpu).collect(),
                    cut_spikes: false,
                    format: |n| format!("{n:.1}%"),
                }
                .show(ui, p, column);
            });

            hairline(ui, p);
            show_wire_strip(ui, state, width, &seconds);
            hairline(ui, p);
            show_percentiles(ui, p, stats, width);
            if ui.ctx().viewport_rect().height() >= ui_px(FULL_HEIGHT) {
                hairline(ui, p);
                show_facts(ui, state, column);
            }
        });
}

fn show_wire_strip(ui: &mut Ui, state: &AppState, width: f32, span: &str) {
    let (p, stats) = (&state.palette, &state.frame_stats);
    let wire = crate::turbopaseo::wire_telemetry_snapshot();
    let tp_ver = match &state.connection {
        ConnectionState::Connected(info) => {
            crate::turbopaseo::negotiate_protocol_version(info.features.turbopaseo)
                .max(wire.protocol_version)
        }
        _ => wire.protocol_version,
    };
    let is_tp = tp_ver > 0;

    // Protocol pill + live decode/batching/transport summary header
    let header_h = ui_px(20.0);
    let (hdr, _) = ui.allocate_exact_size(Vec2::new(width, header_h), Sense::hover());
    let transport_tag = match wire.transport_kind {
        crate::turbopaseo::TP_TRANSPORT_SHM => "SHM",
        crate::turbopaseo::TP_TRANSPORT_UNIX => "Unix",
        crate::turbopaseo::TP_TRANSPORT_WT => "WT",
        _ => "WS",
    };
    let (badge_label, dot_color, badge_fg) = match &state.connection {
        ConnectionState::Connected(_) if tp_ver >= 3 => {
            (format!("TP3 · {transport_tag}"), p.accent_bright, p.accent_text())
        }
        ConnectionState::Connected(_) if is_tp => {
            (format!("TP1 · {transport_tag}"), p.accent_bright, p.accent_text())
        }
        ConnectionState::Connected(_) => ("Legacy JSON".to_owned(), p.foreground_muted, p.foreground_muted),
        ConnectionState::Connecting(_) => ("Connecting".to_owned(), p.foreground_muted, p.foreground_muted),
        ConnectionState::Disconnected(_) => ("Offline".to_owned(), p.foreground_extra_muted, p.foreground_extra_muted),
    };
    let pill_fill = if is_tp && matches!(state.connection, ConnectionState::Connected(_)) {
        p.accent_tint(if p.dark { 0.14 } else { 0.10 })
    } else {
        p.surface1
    };
    let pill_border = if is_tp && matches!(state.connection, ConnectionState::Connected(_)) {
        p.accent_tint(0.45)
    } else {
        p.border
    };
    let badge_fg = p.status_text(badge_fg, p.surface1.blend(pill_fill));
    let badge_font = ui_font(Weight::Medium, 10.5);
    let badge_galley = cached_no_wrap_galley(ui.painter(), &badge_label, badge_font, badge_fg);
    let pill_w = 18.0 + badge_galley.size().x + 8.0;
    let pill_rect = Rect::from_min_size(
        Pos2::new(hdr.left(), hdr.center().y - header_h * 0.44),
        Vec2::new(pill_w, header_h * 0.88),
    )
    .round_to_pixels(ui.pixels_per_point());
    let pill_radius = if p.win2k || p.macos9 || p.nextstep {
        CornerRadius::ZERO
    } else {
        CornerRadius::same((pill_rect.height() * 0.5).round() as u8)
    };
    ui.painter().rect(
        pill_rect,
        pill_radius,
        pill_fill,
        Stroke::new(1.0, pill_border),
        egui::StrokeKind::Inside,
    );
    ui.painter()
        .circle_filled(Pos2::new(pill_rect.left() + 9.0, pill_rect.center().y), 3.0, dot_color);
    ui.painter().galley(
        Pos2::new(
            pill_rect.left() + 16.0,
            row_galley_top(ui.painter(), pill_rect.center().y, &badge_galley),
        ),
        badge_galley,
        badge_fg,
    );

    let summary = if wire.rx_messages > 0 {
        let avg_us = (wire.rx_decode_ns as f64 / wire.rx_messages as f64) / 1000.0;
        let dec = if avg_us < 10.0 {
            format!("{avg_us:.1} µs/msg")
        } else {
            format!("{avg_us:.0} µs/msg")
        };
        let ratio = if wire.rx_uncompressed_bytes > wire.rx_wire_bytes && wire.rx_uncompressed_bytes > 0 {
            let pct = ((1.0 - wire.rx_wire_bytes as f64 / wire.rx_uncompressed_bytes as f64) * 100.0).round() as u32;
            format!(" · -{pct}%")
        } else {
            String::new()
        };
        let batch = if wire.rx_frames > 0 && wire.rx_messages > wire.rx_frames {
            format!(" · {:.1}x", wire.rx_messages as f64 / wire.rx_frames as f64)
        } else {
            String::new()
        };
        format!(
            "↓{} ↑{}{}{} · {}",
            format_file_size(wire.rx_wire_bytes),
            format_file_size(wire.tx_wire_bytes),
            ratio,
            batch,
            dec,
        )
    } else {
        format!(
            "↓{} ↑{}",
            format_file_size(wire.rx_wire_bytes),
            format_file_size(wire.tx_wire_bytes),
        )
    };
    let room = (hdr.right() - pill_rect.right() - 8.0).max(0.0);
    let summary_galley = truncated_galley(ui.painter(), &summary, ui_mono(10.5), p.foreground_muted, room);
    ui.painter().galley(
        Pos2::new(
            hdr.right() - summary_galley.size().x,
            row_galley_top(ui.painter(), hdr.center().y, &summary_galley),
        ),
        summary_galley,
        p.foreground_muted,
    );

    Graph {
        title: "Wire traffic",
        span,
        slots: SECONDS,
        values: stats.seconds.iter().map(|s| s.wire_bytes).collect(),
        cut_spikes: true,
        format: wire_rate_text,
    }
    .show(ui, p, width);
}

fn wire_rate_text(bytes_per_sec: f32) -> String {
    format!("{}/s", format_file_size(bytes_per_sec.max(0.0).round() as u64))
}

/// Time-series plot line (newest value on the right).
struct Graph<'a> {
    title: &'a str,
    /// What a full graph covers.
    span: &'a str,
    /// How many values fill the width.
    slots: usize,
    values: Vec<f32>,
    /// Whether rare large values may leave the plot, so that the others keep their detail.
    cut_spikes: bool,
    format: fn(f32) -> String,
}

impl Graph<'_> {
    fn show(self, ui: &mut Ui, p: &Palette, width: f32) {
        let (head, foot, plot) = (ui_px(ROW), ui_px(13.0), 34.0);
        let size = Vec2::new(width, head + plot + foot);
        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
        let [_, usual, _, largest] = percentiles(self.values.iter().copied());
        let top = graph_top(usual, largest, self.cut_spikes);
        let latest = self.values.last().map(|v| (self.format)(*v));

        let y = rect.top() + head * 0.5 - 1.0;
        let (latest_text, latest_color) = match latest.as_deref() {
            Some(text) => (text, p.foreground),
            None => ("No data", p.foreground_muted),
        };
        let latest_rect = paint_cached_text(
            ui.painter(),
            Pos2::new(rect.right(), y),
            Align2::RIGHT_CENTER,
            latest_text,
            ui_mono(11.0),
            latest_color,
        );
        paint_truncated_text(
            ui.painter(),
            rect.left(),
            y,
            (latest_rect.left() - rect.left() - 6.0).max(0.0),
            self.title,
            ui_font(Weight::Medium, 11.0),
            p.foreground,
        );

        let plot = Rect::from_x_y_ranges(rect.x_range(), rect.top() + head..=rect.bottom() - foot);
        let border = Stroke::new(1.0, p.border);
        let ppp = ui.pixels_per_point();
        ui.painter().hline(plot.x_range(), plot.top().round_to_pixels(ppp), border);
        ui.painter().hline(plot.x_range(), plot.bottom().round_to_pixels(ppp), border);
        let points = graph_points(plot, self.slots, &self.values, top);
        if points.len() == 1 {
            ui.painter().circle_filled(points[0], 1.5, p.meter());
        } else if points.len() >= 2 {
            ui.painter().add(area_under(
                &points,
                plot.bottom(),
                p.meter().gamma_multiply(0.14),
            ));
            ui.painter()
                .add(Shape::line(points, Stroke::new(1.25, p.meter())));
        }

        let y = rect.bottom() - foot * 0.5 - 1.0;
        let small = ui_font(Weight::Regular, 10.0);
        let quiet = p.foreground_extra_muted;
        let span_right = if !self.values.is_empty() {
            let mut scale = format!("max {}", (self.format)(largest));
            if top < largest {
                scale = format!("top {}, {scale}", (self.format)(top));
            }
            paint_cached_text(
                ui.painter(),
                Pos2::new(rect.right(), y),
                Align2::RIGHT_CENTER,
                &scale,
                small.clone(),
                quiet,
            )
            .left()
                - 6.0
        } else {
            rect.right()
        };
        paint_truncated_text(
            ui.painter(),
            rect.left(),
            y,
            (span_right - rect.left()).max(0.0),
            self.span,
            small,
            quiet,
        );
    }
}

/// Upper plot bound: caps outliers at `3× median` when `cut_spikes` is set, unless the
/// median is zero (e.g. bursty traffic after an idle period) so spikes still render.
fn graph_top(usual: f32, largest: f32, cut_spikes: bool) -> f32 {
    if cut_spikes && usual > 0.0 {
        largest.min(usual * 3.0)
    } else {
        largest
    }
}

/// Maps `values` into `plot` (`slots` wide, capped at `top`).
fn graph_points(plot: Rect, slots: usize, values: &[f32], top: f32) -> Vec<Pos2> {
    let step = plot.width() / (slots.max(2) - 1) as f32;
    let share = |v: f32| if top > 0.0 { (v / top).min(1.0) } else { 0.0 };
    let newest_first = values.iter().rev().take(slots).enumerate();
    newest_first
        .map(|(age, v)| {
            let x = plot.right() - age as f32 * step;
            Pos2::new(x, plot.bottom() - share(*v) * plot.height())
        })
        .collect()
}

fn area_under(points: &[Pos2], bottom: f32, color: Color32) -> Mesh {
    let mut mesh = Mesh::default();
    for (i, point) in (0u32..).zip(points) {
        mesh.colored_vertex(*point, color);
        mesh.colored_vertex(Pos2::new(point.x, bottom), color);
        if i > 0 {
            let at = i * 2;
            mesh.add_triangle(at - 2, at - 1, at);
            mesh.add_triangle(at - 1, at, at + 1);
        }
    }
    mesh
}

fn show_percentiles(ui: &mut Ui, p: &Palette, stats: &FrameStats, width: f32) {
    type Time = fn(&Frame) -> f32;
    let mut rows: Vec<(&str, Time)> = vec![
        ("Layout", |f| f.layout_us),
        ("Render", Frame::render_us),
        ("Whole frame", |f| f.total_us),
    ];
    if stats.frames.iter().any(|f| f.drawing_us > 0.0) {
        rows.push(("Render thread", |f| f.drawing_us));
    }
    let row = ui_px(ROW);
    let height = row * (rows.len() + 1) as f32;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    let label_w = (width * 0.28).max(ui_px(84.0));
    let cell = (width - label_w) / 4.0;
    let right = |column: usize| rect.left() + label_w + cell * (column + 1) as f32;
    let small = ui_font(Weight::Regular, 11.0);

    let y = rect.top() + row * 0.5;
    let quiet = p.foreground_extra_muted;
    paint_truncated_text(
        ui.painter(),
        rect.left(),
        y,
        (label_w - 4.0).max(0.0),
        "CPU time",
        small.clone(),
        quiet,
    );
    let cell_max = (cell - 4.0).max(0.0);
    for (i, name) in ["Median", "95%", "99%", "Max"].into_iter().enumerate() {
        let galley = truncated_galley(ui.painter(), name, small.clone(), quiet, cell_max);
        ui.painter().galley(
            Pos2::new(
                right(i) - galley.size().x,
                row_galley_top(ui.painter(), y, &galley),
            ),
            galley,
            quiet,
        );
    }
    for (i, (name, time)) in rows.into_iter().enumerate() {
        let y = y + row * (i + 1) as f32;
        paint_truncated_text(
            ui.painter(),
            rect.left(),
            y,
            (label_w - 4.0).max(0.0),
            name,
            small.clone(),
            p.foreground_muted,
        );
        if stats.frames.is_empty() {
            for col in 0..4 {
                text(ui, right(col), y, Align2::RIGHT_CENTER, "-", ui_mono(11.0), p.foreground_muted);
            }
            continue;
        }
        let values = percentiles(stats.frames.iter().map(time));
        for (col, value) in values.into_iter().enumerate() {
            let value = time_text(value);
            let galley = truncated_galley(ui.painter(), &value, ui_mono(11.0), p.foreground, cell_max);
            ui.painter().galley(
                Pos2::new(
                    right(col) - galley.size().x,
                    row_galley_top(ui.painter(), y, &galley),
                ),
                galley,
                p.foreground,
            );
        }
    }
}

fn show_facts(ui: &mut Ui, state: &AppState, column: f32) {
    let (p, stats, ctx) = (&state.palette, &state.frame_stats, ui.ctx().clone());
    let slow = stats.frames.iter().filter(|f| f.total_us > SLOW_US).count();
    let layers: Vec<_> = ctx.memory(|m| m.layer_ids().collect());
    let shapes: usize = ctx.graphics(|g| {
        let lists = layers.iter().filter_map(|layer| g.get(*layer));
        lists.map(|list| list.all_entries().len()).sum()
    });
    let texts = ctx.fonts(|f| f.num_galleys_in_cache());
    let scale = ctx.pixels_per_point();
    let window = ctx.viewport_rect().size() * scale;
    let (textures, texture_bytes) = {
        let manager = ctx.tex_manager();
        let manager = manager.read();
        let bytes: usize = manager.allocated().map(|(_, meta)| meta.bytes_used()).sum();
        (manager.num_allocated(), bytes as u64)
    };
    let is_local = match &state.connection {
        ConnectionState::Connected(info) => is_local_daemon_connection(state, info),
        _ => false,
    };
    let daemon_target = match &state.connection {
        ConnectionState::Connected(info) if is_local => Some(perf::DaemonTarget {
            server_id: info.server_id.clone(),
            daemon_url: state.daemon_url.clone(),
        }),
        _ => None,
    };
    let usage = perf::popup_usage_snapshot(daemon_target, REFRESH, &ctx);
    let known = |value: Option<String>| value.unwrap_or_else(|| "Unknown".into());
    let ping = match (&state.connection, state.rtt) {
        (ConnectionState::Connected(_), Some(rtt)) => crate::display::format_latency(rtt),
        (ConnectionState::Connected(_), None) => "Unknown".into(),
        _ => "Offline".into(),
    };
    let wire = crate::turbopaseo::wire_telemetry_snapshot();
    let tp_ver = match &state.connection {
        ConnectionState::Connected(info) => {
            crate::turbopaseo::negotiate_protocol_version(info.features.turbopaseo)
                .max(wire.protocol_version)
        }
        _ => wire.protocol_version,
    };
    let is_tp = tp_ver > 0;
    let tp_label = if tp_ver >= 3 { "TP3 messages" } else { "TP1 messages" };
    let running = state.start_instant.elapsed().as_secs();
    let facts = [
        ("Frames drawn", stats.frames_drawn.to_string()),
        ("hexu memory", format_hexu_ui_memory(&usage)),
        ("Extra passes", stats.extra_passes.to_string()),
        ("Threads", format_hexu_ui_threads(&usage)),
        ("Over 16.7 ms", format!("{slow} of {}", stats.frames.len())),
        (
            "CPU time",
            known(perf::cpu_time().map(|s| format!("{s:.1} s"))),
        ),
        ("Shapes", shapes.to_string()),
        ("Running for", duration_text(running)),
        ("Cached texts", texts.to_string()),
        (
            "Textures",
            format!("{textures}, {}", format_file_size(texture_bytes)),
        ),
        (
            "Pixels",
            format!("{:.0}×{:.0} at {scale}x", window.x, window.y),
        ),
        ("Daemon ping", ping),
        ("Wire frames", format!("↓{} ↑{}", wire.rx_frames, wire.tx_frames)),
        (
            "Daemon memory",
            format_daemon_memory(&state.connection, is_local, &usage),
        ),
        (
            tp_label,
            if is_tp && wire.rx_messages > 0 {
                wire.rx_messages.to_string()
            } else {
                "-".to_owned()
            },
        ),
    ];

    let row = ui_px(ROW);
    let width = column * 2.0 + GAP;
    let rows = facts.len().div_ceil(2) + usize::from(stats.gpu.is_some());
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, row * rows as f32), Sense::hover());
    let label = |x: f32, y: f32, name: &str| {
        let font = ui_font(Weight::Regular, 11.0);
        text(
            ui,
            x,
            y,
            Align2::LEFT_CENTER,
            name,
            font,
            p.foreground_muted,
        );
    };
    for (i, (name, value)) in facts.iter().enumerate() {
        let x = rect.left() + (column + GAP) * (i % 2) as f32;
        let y = rect.top() + row * ((i / 2) as f32 + 0.5);
        let value_color = if *name == tp_label && is_tp && wire.rx_messages > 0 {
            p.accent_text()
        } else if *name == "Over 16.7 ms" && slow > 0 {
            if slow * 4 >= stats.frames.len().max(1) {
                Tone::Danger.color(p)
            } else {
                Tone::Warning.color(p)
            }
        } else if value == "-" {
            p.foreground_muted
        } else {
            p.foreground
        };
        let max_val_w = (column - ui_px(48.0)).max(40.0);
        let val_galley = truncated_galley(ui.painter(), value, ui_mono(11.0), value_color, max_val_w);
        let val_left = x + column - val_galley.size().x;
        ui.painter().galley(
            Pos2::new(val_left, row_galley_top(ui.painter(), y, &val_galley)),
            val_galley,
            value_color,
        );
        paint_truncated_text(
            ui.painter(),
            x,
            y,
            (val_left - x - 6.0).max(0.0),
            name,
            ui_font(Weight::Regular, 11.0),
            p.foreground_muted,
        );
    }
    if let Some(gpu) = &stats.gpu {
        let y = rect.bottom() - row * 0.5;
        label(rect.left(), y, "Graphics");
        let room = (width - ui_px(72.0)).max(0.0);
        let galley = truncated_galley(ui.painter(), gpu, ui_mono(11.0), p.foreground, room);
        let at = Pos2::new(rect.right() - galley.size().x, row_galley_top(ui.painter(), y, &galley));
        ui.painter().galley(at, galley, p.foreground);
    }
}

fn is_local_daemon_connection(state: &AppState, info: &crate::protocol::ServerInfo) -> bool {
    let url = state.daemon_url.trim();
    let local_url = crate::local_diff::is_local_daemon(url)
        || url.starts_with("tp3+unix://")
        || url.starts_with("tp3+shm://");
    if !local_url {
        return false;
    }
    if info.hostname.is_empty() {
        true
    } else {
        state.processes.runs_here(&info.hostname)
    }
}

fn format_hexu_ui_memory(snapshot: &perf::PopupUsageSnapshot) -> String {
    if !snapshot.sampled {
        "-".into()
    } else {
        snapshot
            .hexu_ui
            .map_or_else(|| "Unknown".into(), |u| format_file_size(u.memory))
    }
}

fn format_hexu_ui_threads(snapshot: &perf::PopupUsageSnapshot) -> String {
    if !snapshot.sampled {
        "-".into()
    } else {
        snapshot
            .hexu_ui
            .map_or_else(|| "Unknown".into(), |u| u.threads.to_string())
    }
}

fn format_daemon_memory(
    connection: &ConnectionState,
    is_local: bool,
    snapshot: &perf::PopupUsageSnapshot,
) -> String {
    match connection {
        ConnectionState::Connected(_) if !is_local => "Remote".into(),
        ConnectionState::Connected(_) => {
            if !snapshot.daemon_sampled {
                "-".into()
            } else {
                snapshot
                    .daemon
                    .map_or_else(|| "Unknown".into(), |d| format_file_size(d.memory))
            }
        }
        ConnectionState::Connecting(_) | ConnectionState::Disconnected(_) => "Offline".into(),
    }
}

fn text(ui: &Ui, x: f32, y: f32, align: Align2, text: &str, font: egui::FontId, color: Color32) {
    paint_cached_text(ui.painter(), Pos2::new(x, y), align, text, font, color);
}

/// `820 µs` or `3.14 ms`.
fn time_text(us: f32) -> String {
    if us < 999.5 {
        format!("{us:.0} µs")
    } else {
        format!("{:.2} ms", us / 1000.0)
    }
}

/// `42 s`, `5 min 3 s` or `2 h 14 min`.
fn duration_text(seconds: u64) -> String {
    let (minutes, hours) = (seconds / 60, seconds / 3600);
    match (hours, minutes) {
        (0, 0) => format!("{seconds} s"),
        (0, _) => format!("{minutes} min {} s", seconds % 60),
        _ => format!("{hours} h {} min", minutes % 60),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{ThemeKind, contrast};

    const HUD_SCREEN: Rect = Rect::from_min_max(Pos2::ZERO, Pos2::new(800.0, 600.0));

    fn hud_fixture() -> (egui::Context, AppState) {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        ctx.enable_accesskit();
        crate::theme::apply_theme(&ctx, state.theme, &state.text_rendering);
        state.frame_stats.show_hud = true;
        (ctx, state)
    }

    fn hud_pass(ctx: &egui::Context, state: &mut AppState, events: Vec<egui::Event>) -> egui::FullOutput {
        let mut out = ctx.run_ui(
            egui::RawInput { screen_rect: Some(HUD_SCREEN), events, ..Default::default() },
            |_| show_frame_counter(ctx, state),
        );
        out.textures_delta.clear();
        out
    }

    fn hud_click(ctx: &egui::Context, state: &mut AppState, pos: Pos2) {
        hud_pass(ctx, state, vec![egui::Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            hud_pass(ctx, state, vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            }]);
        }
    }

    fn hud_popup_id() -> egui::Id {
        crate::render_cache::hud_layer_id().id.with("quick settings")
    }

    fn hud_control(out: &egui::FullOutput, label: &str) -> Pos2 {
        let update = out.platform_output.accesskit_update.as_ref().unwrap();
        let (_, node) = update.nodes.iter().find(|(_, node)| {
            node.label() == Some(label) && node.supports_action(egui::accesskit::Action::Click)
        }).unwrap_or_else(|| panic!("Missing {label}"));
        let bounds = node.bounds().unwrap();
        Pos2::new(bounds.x0.midpoint(bounds.x1) as f32, bounds.y0.midpoint(bounds.y1) as f32)
    }

    #[test]
    fn frame_hud_popup_opens_and_dismisses() {
        let (ctx, mut state) = hud_fixture();
        hud_pass(&ctx, &mut state, vec![]);
        let pill = counter_rect(HUD_SCREEN, ctx.pixels_per_point());
        let open = || egui::Popup::is_id_open(&ctx, hud_popup_id());

        hud_click(&ctx, &mut state, pill.center());
        assert!(open());
        hud_pass(&ctx, &mut state, vec![]);
        assert!(ctx.read_response(hud_popup_id()).unwrap().rect.bottom() <= pill.top());

        hud_click(&ctx, &mut state, Pos2::new(50.0, 50.0));
        assert!(!open());
        hud_click(&ctx, &mut state, pill.center());
        assert!(open());
        hud_pass(&ctx, &mut state, crate::ui::tests::key_press(egui::Key::Escape));
        assert!(!open());

        hud_click(&ctx, &mut state, pill.center());
        assert!(open());
        hud_click(&ctx, &mut state, pill.center());
        assert!(!open());
    }

    #[test]
    fn frame_hud_popup_applies_live_preferences() {
        let (ctx, mut state) = hud_fixture();
        state.config.vsync = true;
        state.config.animate_interface = false;
        state.config.max_fps = Some(60);
        state.sync_max_fps(&ctx);
        motion::set_calm(false);
        motion::tick(0.0, false);
        hud_pass(&ctx, &mut state, vec![]);
        hud_click(&ctx, &mut state, counter_rect(HUD_SCREEN, ctx.pixels_per_point()).center());

        let out = hud_pass(&ctx, &mut state, vec![]);
        hud_click(&ctx, &mut state, hud_control(&out, "VSync"));
        assert!(!state.config.vsync);
        hud_click(&ctx, &mut state, hud_control(&out, "Adaptive Sync"));
        assert!(state.config.adaptive_sync);
        hud_click(&ctx, &mut state, hud_control(&out, "Motion"));
        assert!(state.config.animate_interface);
        assert!(motion::is_on());

        hud_click(&ctx, &mut state, hud_control(&out, "360"));
        assert_eq!(state.config.max_fps, Some(360));
        assert_eq!(state.frame_pacer.max_fps(), Some(360));

        let dir = std::env::temp_dir().join(format!("hexu-ui-frame-hud-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");
        let save = |config: &crate::config::AppConfig, base| {
            crate::config::save_config_merged(&path, &serde_json::to_string(config).unwrap(), base).unwrap()
        };
        let base = save(&state.config, None);
        let load = || serde_json::from_slice::<crate::config::AppConfig>(&std::fs::read(&path).unwrap()).unwrap();
        let saved = load();
        assert!(!saved.vsync);
        assert!(saved.adaptive_sync);
        assert!(saved.animate_interface);
        assert_eq!(saved.max_fps, Some(360));

        let out = hud_pass(&ctx, &mut state, vec![]);
        hud_click(&ctx, &mut state, hud_control(&out, "Uncapped"));
        assert_eq!(state.config.max_fps, None);
        assert_eq!(state.frame_pacer.max_fps(), None);
        save(&state.config, Some(&base));
        assert_eq!(load().max_fps, None);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_graph_ends_with_the_newest_value_and_fits_its_plot() {
        let plot = Rect::from_min_max(Pos2::new(10.0, 20.0), Pos2::new(110.0, 60.0));
        let points = graph_points(plot, 5, &[4.0, 0.0, 2.0], 4.0);
        assert_eq!(
            points,
            [
                Pos2::new(110.0, 40.0),
                Pos2::new(85.0, 60.0),
                Pos2::new(60.0, 20.0)
            ]
        );
        // A spike stops at the top.
        assert_eq!(graph_points(plot, 5, &[9.0], 4.0), [Pos2::new(110.0, 20.0)]);
        // An idle app has nothing to scale by.
        assert_eq!(graph_points(plot, 5, &[0.0], 0.0), [Pos2::new(110.0, 60.0)]);
        assert!(graph_points(plot, 5, &[], 0.0).is_empty());
        // Bursty traffic with a zero median must still scale to its peak instead of flattening to zero.
        assert_eq!(graph_top(0.0, 50_000.0, true), 50_000.0);
        assert_eq!(graph_top(100.0, 1_000.0, true), 300.0);
        assert_eq!(graph_top(100.0, 1_000.0, false), 1_000.0);
    }

    #[test]
    fn times_and_durations_read_short() {
        assert_eq!(time_text(181.6), "182 µs");
        assert_eq!(time_text(999.7), "1.00 ms");
        assert_eq!(duration_text(42), "42 s");
        assert_eq!(duration_text(303), "5 min 3 s");
        assert_eq!(duration_text(8070), "2 h 14 min");
    }

    #[test]
    fn digits_stand_in_the_middle_of_the_counter_at_every_scale() {
        for scale in [1.0, 1.25, 1.5, 2.0] {
            let ctx = egui::Context::default();
            ctx.set_fonts(fastframe_fonts::FontSetup::default().definitions());
            ctx.set_pixels_per_point(scale);
            for _ in 0..2 {
                ctx.run_ui(Default::default(), |_| {}).drop_without_applying_deltas();
            }
            let p = Palette::for_theme(ThemeKind::Light);
            let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 820.0));
            let (rect, shape) =
                build_fast_hud_shape(&ctx, p, 6110.0, 164.0, screen, scale.to_bits(), 0);
            let Shape::Mesh(mesh) = shape else { panic!("{shape:?}") };
            let mut text = mesh.vertices.iter().filter(|v| v.uv != egui::epaint::WHITE_UV);
            let mut digit = Rect::NOTHING;
            text.by_ref().take(4).for_each(|v| digit.extend_with(v.pos));
            let off = (digit.center().y - rect.center().y).abs() * scale;
            assert!(off <= 0.51, "{off} pixels at {scale}: {digit:?} in {rect:?}");
            assert!(text.all(|v| rect.contains(v.pos)), "{scale}: text leaves {rect:?}");
        }
    }

    #[test]
    fn counter_shows_cost_and_rate() {
        let mut buf = [0; 48];
        assert_eq!(format_hud_label(&mut buf, 0.0, 0.0), "-- µs  -- fps");
        assert_eq!(format_hud_label(&mut buf, 232.0, 59.94), "232 µs  60 fps");
        assert_eq!(format_hud_label(&mut buf, 1110.0, 120.0), "1.11 ms  120 fps");
    }

    #[test]
    fn in_place_hud_digit_patch_is_bit_exact() {
        let ctx = egui::Context::default();
        ctx.set_fonts(fastframe_fonts::FontSetup::default().definitions());
        for scale in [1.0f32, 1.5] {
            ctx.set_pixels_per_point(scale);
            for _ in 0..2 {
                ctx.run_ui(Default::default(), |_| {}).drop_without_applying_deltas();
            }
            let p = Palette::for_theme(ThemeKind::PaseoDark);
            let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 820.0));
            let mut patch = HudPatchState::default();
            let mut patched_mesh = Mesh::default();
            let pairs = [
                (1.0f32, 812_300.0f64),
                (1.0, 812_400.0),
                (0.4, 2_000_000.0),
                (182.0, 5_494.5),
                (6110.0, 163.7),
                (6120.0, 163.4),
                (999.4, 1000.6),
                (999.5, 1000.5),
                (1000.6, 999.4),
                (100_000.0, 10.0),
            ];
            let mut fixed = None;
            for (ema_us, fps) in pairs {
                let r_patched = update_hud_mesh_in_place(
                    &ctx,
                    p,
                    ema_us,
                    fps,
                    screen,
                    scale.to_bits(),
                    0,
                    &mut patch,
                    &mut patched_mesh,
                );
                let mut fresh_patch = HudPatchState::default();
                let mut fresh_mesh = Mesh::default();
                let r_fresh = update_hud_mesh_in_place(
                    &ctx,
                    p,
                    ema_us,
                    fps,
                    screen,
                    scale.to_bits(),
                    0,
                    &mut fresh_patch,
                    &mut fresh_mesh,
                );
                assert_eq!(r_patched, r_fresh);
                assert_eq!(r_patched, *fixed.get_or_insert(r_fresh), "{ema_us} µs, {fps} fps");
                assert!(fresh_mesh.vertices.iter().filter(|v| v.uv != egui::epaint::WHITE_UV)
                    .all(|v| r_fresh.contains(v.pos)));
                assert_eq!(patched_mesh.texture_id, fresh_mesh.texture_id);
                assert_eq!(patched_mesh.indices, fresh_mesh.indices);
                assert_eq!(patched_mesh.vertices, fresh_mesh.vertices);
            }
        }
    }

    #[test]
    fn graph_lines_show_in_every_theme() {
        for kind in ThemeKind::ALL {
            let p = Palette::for_theme(kind);
            let ratio = contrast(p.meter(), p.surface1);
            assert!(ratio >= 3.0, "{kind:?}: {ratio}");
        }
    }

    #[test]
    fn hexu_ui_and_daemon_memory_labels_handle_all_connection_states() {
        let unsampled = perf::PopupUsageSnapshot::default();
        assert_eq!(format_hexu_ui_memory(&unsampled), "-");
        assert_eq!(format_hexu_ui_threads(&unsampled), "-");

        let sampled_known = perf::PopupUsageSnapshot {
            sampled: true,
            hexu_ui: Some(perf::ProcessUsage {
                memory: 145_408 * 1024,
                threads: 14,
            }),
            daemon_sampled: true,
            daemon: Some(perf::DaemonMemory {
                memory: 354_000 * 1024,
                processes: 3,
            }),
        };
        assert_eq!(
            format_hexu_ui_memory(&sampled_known),
            format_file_size(145_408 * 1024)
        );
        assert_eq!(format_hexu_ui_threads(&sampled_known), "14");

        let sampled_missing = perf::PopupUsageSnapshot {
            sampled: true,
            hexu_ui: None,
            daemon_sampled: true,
            daemon: None,
        };
        assert_eq!(format_hexu_ui_memory(&sampled_missing), "Unknown");
        assert_eq!(format_hexu_ui_threads(&sampled_missing), "Unknown");

        let connected = ConnectionState::Connected(crate::protocol::ServerInfo::default());
        let connecting = ConnectionState::Connecting("ws://127.0.0.1:6767/ws".into());
        let disconnected = ConnectionState::Disconnected("closed".into());

        assert_eq!(format_daemon_memory(&disconnected, true, &sampled_known), "Offline");
        assert_eq!(format_daemon_memory(&connecting, true, &sampled_known), "Offline");
        assert_eq!(format_daemon_memory(&connected, false, &sampled_known), "Remote");
        assert_eq!(format_daemon_memory(&connected, true, &unsampled), "-");
        assert_eq!(format_daemon_memory(&connected, true, &sampled_missing), "Unknown");
        assert_eq!(
            format_daemon_memory(&connected, true, &sampled_known),
            format_file_size(354_000 * 1024)
        );
    }

    #[test]
    fn local_daemon_detection_checks_url_and_hostname() {
        let text = fastframe_text::detect();
        let config = crate::config::AppConfig::default();
        let mut state = AppState::new(
            "ws://127.0.0.1:6767/ws".into(),
            None,
            ThemeKind::PaseoDark,
            text,
            None,
            config,
        );
        let local_host = state.processes.hostname().to_owned();
        let mut info = crate::protocol::ServerInfo {
            hostname: local_host.clone(),
            ..Default::default()
        };
        if !local_host.is_empty() {
            assert!(is_local_daemon_connection(&state, &info));
        }

        // Empty hostname falls back to URL check.
        info.hostname.clear();
        assert!(is_local_daemon_connection(&state, &info));

        // SSH-forwarded localhost URL with different remote hostname is remote.
        info.hostname = "some-other-host-xyz.lan".into();
        assert!(!is_local_daemon_connection(&state, &info));

        // Non-local URL is always remote.
        state.daemon_url = "wss://relay.paseo.sh/ws?serverId=srv_1".into();
        info.hostname = local_host.clone();
        assert!(!is_local_daemon_connection(&state, &info));

        // tp3+unix URL on local host is local.
        state.daemon_url = "tp3+unix:///home/user/.paseo/tp3.sock".into();
        info.hostname.clear();
        assert!(is_local_daemon_connection(&state, &info));
    }

    #[test]
    fn hud_bank_reuses_cached_mesh_and_invalidates_on_theme_or_size_change() {
        let ctx = egui::Context::default();
        ctx.set_fonts(fastframe_fonts::FontSetup::default().definitions());
        for _ in 0..2 {
            ctx.run_ui(Default::default(), |_| {}).drop_without_applying_deltas();
        }
        let dark = Palette::for_theme(ThemeKind::PaseoDark);
        let light = Palette::for_theme(ThemeKind::Light);
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 820.0));
        let resized = Rect::from_min_size(Pos2::ZERO, Vec2::new(1440.0, 900.0));
        let ppp = 1.0f32.to_bits();

        let (r1, Shape::Mesh(m1)) = build_fast_hud_shape(&ctx, dark, 240.0, 60.0, screen, ppp, 0) else {
            panic!("expected mesh");
        };
        let (r2, Shape::Mesh(m2)) = build_fast_hud_shape(&ctx, dark, 240.0, 60.0, screen, ppp, 0) else {
            panic!("expected mesh");
        };
        assert_eq!(r1, r2);
        assert!(std::sync::Arc::ptr_eq(&m1, &m2), "identical HUD inputs must reuse cached mesh");

        let (_, Shape::Mesh(m_light)) = build_fast_hud_shape(&ctx, light, 240.0, 60.0, screen, ppp, 0) else {
            panic!("expected mesh");
        };
        assert!(!std::sync::Arc::ptr_eq(&m1, &m_light), "theme change must invalidate HUD bank");

        let mut square_light = light;
        square_light.macos9 = true;
        let (_, Shape::Mesh(m_square)) =
            build_fast_hud_shape(&ctx, square_light, 240.0, 60.0, screen, ppp, 0)
        else {
            panic!("expected mesh");
        };
        assert!(
            !std::sync::Arc::ptr_eq(&m_light, &m_square),
            "square classic pill style must invalidate HUD bank"
        );

        let mut patch = HudPatchState::default();
        let mut mesh = Mesh::default();
        let r_a = update_hud_mesh_in_place(&ctx, dark, 240.0, 60.0, screen, ppp, 0, &mut patch, &mut mesh);
        let r_b = update_hud_mesh_in_place(&ctx, dark, 240.0, 60.0, resized, ppp, 0, &mut patch, &mut mesh);
        assert_ne!(r_a, r_b, "screen resize must invalidate HudPatchState even at identical digits");
    }
}
