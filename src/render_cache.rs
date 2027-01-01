//! Retained pre-tessellated frame renderer for `hexu-ui`.
//!
//! While the layout and application state stay unchanged between frames, this module:
//! 1. Captures the settled frame's static `egui::Shape`s (without animated spinners, shimmer text,
//! and the FPS HUD), tessellates them once with `egui::Context::tessellate`, clips every triangle
//! exactly against its `clip_rect` on the CPU, and batches compatible meshes in an AABB-safe
//! painter's-order pass into a few `Arc<egui::Mesh>`es.
//! 2. Replays those meshes, live spinner and shimmer overlays, and widget hit registrations in a
//! few microseconds, with exact visuals and full `egui` interactivity, including clicks without
//! prior pointer movement.

use crate::diff_cache::{FNV_OFFSET, fnv_bytes};
use crate::state::{ActiveView, AppState, ConnectionState, TimelineRowKind};
use crate::ui::composer_light::Circling;
use egui::epaint::{ClippedPrimitive, ClippedShape, Primitive, Vertex};
use egui::{Color32, Id, LayerId, Mesh, Order, Pos2, Rect, Response, Sense, Shape, TextureId, Ui, Vec2};
use std::borrow::Cow;
use std::cell::RefCell;
use std::f32::consts::TAU;
use std::sync::Arc;

/// Layer id of the bottom-right FPS counter HUD (excluded from static bake, painted dynamically).
pub fn hud_layer_id() -> LayerId {
    LayerId::new(Order::Foreground, Id::unique("hexu_fps_hud_br"))
}

// ---------------------------------------------------------------------------
// Precomputed unit-circle LUT for zero-trig spinner arcs
// ---------------------------------------------------------------------------

const LUT_SIZE: usize = 64;

fn circle_lut() -> &'static [(f32, f32); LUT_SIZE] {
    use std::sync::OnceLock;
    static LUT: OnceLock<[(f32, f32); LUT_SIZE]> = OnceLock::new();
    LUT.get_or_init(|| {
        let mut arr = [(0.0f32, 0.0f32); LUT_SIZE];
        for (i, slot) in arr.iter_mut().enumerate() {
            let a = TAU * (i as f32 / LUT_SIZE as f32);
            *slot = (a.cos(), a.sin());
        }
        arr
    })
}

#[inline]
fn fast_cos_sin(angle: f32) -> (f32, f32) {
    let lut = circle_lut();
    let norm = (angle * (1.0 / TAU)).rem_euclid(1.0);
    let f = norm * LUT_SIZE as f32;
    let i0 = (f as usize) & (LUT_SIZE - 1);
    let i1 = (i0 + 1) & (LUT_SIZE - 1);
    let t = f - f.floor();
    let (c0, s0) = lut[i0];
    let (c1, s1) = lut[i1];
    (c0 + (c1 - c0) * t, s0 + (s1 - s0) * t)
}

// ---------------------------------------------------------------------------
// Recording hooks (active ONLY during a bake pass)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct ExcludedShape {
    layer: LayerId,
    idx: usize,
}

#[derive(Clone, Copy)]
pub struct SpinnerSlot {
    pub clip_rect: Rect,
    pub center: Pos2,
    pub radius: f32,
    pub color: Color32,
}

#[derive(Clone)]
struct PendingShimmer {
    clip_rect: Rect,
    pos: Pos2,
    galley: Arc<egui::Galley>,
    base: Color32,
    bright: Color32,
}

#[derive(Clone)]
struct BakedShimmer {
    clip_rect: Rect,
    pos: Pos2,
    width: f32,
    base: Color32,
    lut: Box<[Color32; 257]>,
    mesh: Arc<Mesh>,
}

/// Composer border light (only vertex positions change).
#[derive(Clone)]
struct BakedLight {
    clip_rect: Rect,
    light: Circling,
    mesh: Arc<Mesh>,
}

/// Pre-allocated spinner group sharing one `clip_rect` so vertex positions update in place
/// with zero heap allocations and zero index/color rewrites.
struct BakedSpinnerGroup {
    clip_rect: Rect,
    slots: Vec<SpinnerSlot>,
    mesh: Arc<Mesh>,
}

#[derive(Clone, Copy)]
pub struct RecordedWidget {
    pub id: Id,
    pub rect: Rect,
    pub sense: Sense,
}

#[derive(Default)]
struct FrameRecorder {
    excluded: Vec<ExcludedShape>,
    spinners: Vec<SpinnerSlot>,
    shimmers: Vec<PendingShimmer>,
    light: Option<(Rect, Circling)>,
    widgets: Vec<RecordedWidget>,
    tooltip_rects: Vec<Rect>,
    scrub_rects: Vec<Rect>,
    has_unbaked_anim: bool,
}

thread_local! {
    static RECORDER: RefCell<Option<FrameRecorder>> = const { RefCell::new(None) };
}

pub fn begin_recording() {
    RECORDER.with(|r| {
        *r.borrow_mut() = Some(FrameRecorder::default());
    });
}

/// Whether a frame recording pass is currently active.
#[inline]
pub fn is_recording() -> bool {
    RECORDER.with(|r| r.borrow().is_some())
}

fn take_recording() -> Option<FrameRecorder> {
    RECORDER.with(|r| r.borrow_mut().take())
}

/// Records an animated spinner arc painted at `shape_idx`, which the static baker skips and cached
/// frames replay live.
#[inline]
pub fn record_spinner_arc(
    painter: &egui::Painter,
    shape_idx: egui::layers::ShapeIdx,
    center: Pos2,
    radius: f32,
    color: Color32,
) {
    RECORDER.with(|r| {
        if let Some(rec) = r.borrow_mut().as_mut() {
            rec.excluded.push(ExcludedShape {
                layer: painter.layer_id(),
                idx: shape_idx.0,
            });
            rec.spinners.push(SpinnerSlot {
                clip_rect: painter.clip_rect(),
                center,
                radius,
                color,
            });
        }
    });
}

/// Records an animated shimmer text painted at `shape_idx`, which the static baker skips and cached
/// frames replay live.
#[inline]
pub fn record_shimmer_text(
    painter: &egui::Painter,
    shape_idx: egui::layers::ShapeIdx,
    pos: Pos2,
    galley: &Arc<egui::Galley>,
    base: Color32,
    bright: Color32,
) {
    RECORDER.with(|r| {
        if let Some(rec) = r.borrow_mut().as_mut() {
            rec.excluded.push(ExcludedShape {
                layer: painter.layer_id(),
                idx: shape_idx.0,
            });
            rec.shimmers.push(PendingShimmer {
                clip_rect: painter.clip_rect(),
                pos,
                galley: Arc::clone(galley),
                base,
                bright,
            });
        }
    });
}

/// Records the light on the border of the message box, painted at `shape_idx`, so that cached
/// frames leave it out of the static meshes and move it.
pub fn record_composer_light(
    painter: &egui::Painter,
    shape_idx: egui::layers::ShapeIdx,
    light: Circling,
) {
    RECORDER.with(|r| {
        if let Some(rec) = r.borrow_mut().as_mut() {
            rec.excluded.push(ExcludedShape {
                layer: painter.layer_id(),
                idx: shape_idx.0,
            });
            rec.light = Some((painter.clip_rect(), light));
        }
    });
}

/// Marks the frame as having a continuous animation that cannot be separated (e.g. a pulsing
/// label), so that it is not baked while that shows.
#[inline]
pub fn mark_dynamic_animation() {
    if crate::motion::is_calm() {
        return;
    }
    mark_transition();
}

pub(crate) fn mark_transition() {
    crate::pane::stays_live();
    mark_recording_unbaked();
}

/// Like [`mark_dynamic_animation`], for what [`crate::pane`] can paint anew by itself.
#[inline]
pub fn mark_unbaked() {
    if crate::motion::is_calm() {
        return;
    }
    mark_recording_unbaked();
}

fn mark_recording_unbaked() {
    RECORDER.with(|r| {
        if let Some(rec) = r.borrow_mut().as_mut() {
            rec.has_unbaked_anim = true;
        }
    });
}

/// Records a clickable or focusable widget, so that cached frames keep `egui`'s `prev_pass.widgets`
/// filled for clicks without a prior pointer move.
#[inline]
pub fn record_widget(resp: &Response) {
    if !(resp.sense.senses_click() || resp.sense.senses_drag() || resp.sense.is_focusable()) {
        return;
    }
    RECORDER.with(|r| {
        if let Some(rec) = r.borrow_mut().as_mut() {
            let rect = resp.interact_rect;
            if rect.is_positive() && rect.is_finite() {
                rec.widgets.push(RecordedWidget {
                    id: resp.id,
                    rect,
                    sense: resp.sense,
                });
            }
        }
    });
}

/// Records a widget rect that shows a tooltip on sustained hover.
#[inline]
pub fn record_tooltip_rect(rect: Rect) {
    RECORDER.with(|r| {
        if let Some(rec) = r.borrow_mut().as_mut()
            && rect.is_positive()
            && rect.is_finite()
        {
            rec.tooltip_rects.push(rect);
        }
    });
}

/// Records a scrubbable region (e.g. a live telemetry graph), in which pointer movement invalidates
/// retained replay immediately.
#[inline]
pub fn record_scrub_rect(rect: Rect) {
    crate::pane::scrub(rect);
    RECORDER.with(|r| {
        if let Some(rec) = r.borrow_mut().as_mut()
            && rect.is_positive()
            && rect.is_finite()
        {
            rec.scrub_rects.push(rect);
        }
    });
}

// ---------------------------------------------------------------------------
// Exact 2D Sutherland-Hodgman triangle clipping + AABB-safe batching
// ---------------------------------------------------------------------------

#[inline]
fn lerp_u8(a: u8, b: u8, t: f32) -> u8 {
    (f32::from(a) + (f32::from(b) - f32::from(a)) * t)
        .round()
        .clamp(0.0, 255.0) as u8
}

#[inline]
fn lerp_vertex(a: Vertex, b: Vertex, t: f32) -> Vertex {
    let [ar, ag, ab, aa] = a.color.to_array();
    let [br, bg, bb, ba] = b.color.to_array();
    Vertex {
        pos: Pos2::new(
            a.pos.x + (b.pos.x - a.pos.x) * t,
            a.pos.y + (b.pos.y - a.pos.y) * t,
        ),
        uv: Pos2::new(
            a.uv.x + (b.uv.x - a.uv.x) * t,
            a.uv.y + (b.uv.y - a.uv.y) * t,
        ),
        color: Color32::from_rgba_premultiplied(
            lerp_u8(ar, br, t),
            lerp_u8(ag, bg, t),
            lerp_u8(ab, bb, t),
            lerp_u8(aa, ba, t),
        ),
    }
}

#[inline]
fn clip_poly_plane(
    src: &[Vertex],
    dst: &mut [Vertex; 8],
    inside: impl Fn(Pos2) -> bool,
    t_of: impl Fn(Pos2, Pos2) -> f32,
) -> usize {
    let n = src.len();
    if n < 3 {
        return 0;
    }
    let mut out_len = 0usize;
    let mut prev = src[n - 1];
    let mut prev_in = inside(prev.pos);
    for &curr in src {
        let curr_in = inside(curr.pos);
        if curr_in {
            if !prev_in && out_len < 8 {
                let t = t_of(prev.pos, curr.pos).clamp(0.0, 1.0);
                dst[out_len] = lerp_vertex(prev, curr, t);
                out_len += 1;
            }
            if out_len < 8 {
                dst[out_len] = curr;
                out_len += 1;
            }
        } else if prev_in && out_len < 8 {
            let t = t_of(prev.pos, curr.pos).clamp(0.0, 1.0);
            dst[out_len] = lerp_vertex(prev, curr, t);
            out_len += 1;
        }
        prev = curr;
        prev_in = curr_in;
    }
    out_len
}

/// Clips all triangles of `src` strictly inside `clip`, returning the compacted mesh and its AABB.
pub(crate) fn clip_mesh_to_rect(src: &Mesh, clip: Rect) -> (Mesh, Rect) {
    clip_mesh(Cow::Borrowed(src), clip)
}

fn clip_mesh(src: Cow<'_, Mesh>, clip: Rect) -> (Mesh, Rect) {
    if src.is_empty() || !clip.is_positive() {
        return (Mesh::with_texture(src.texture_id), Rect::NOTHING);
    }

    // Fast path: check if entire mesh is already inside clip_rect.
    let mut bounds = Rect::NOTHING;
    for v in &src.vertices {
        bounds.extend_with(v.pos);
    }
    if !clip.intersects(bounds) {
        return (Mesh::with_texture(src.texture_id), Rect::NOTHING);
    }
    if clip.contains_rect(bounds) {
        return (src.into_owned(), bounds);
    }

    let mut out = Mesh::with_texture(src.texture_id);
    out.vertices.reserve(src.vertices.len());
    out.indices.reserve(src.indices.len());
    let mut out_bounds = Rect::NOTHING;

    // Keep shared vertex indices for triangles strictly inside `clip`, so that indexed meshes
    // (quads, rounded rects, glyph runs) keep about 1/3 of the vertices that separate triangles
    // would need.
    let mut remap = vec![u32::MAX; src.vertices.len()];

    let mut buf_a = [Vertex::untextured(Pos2::ZERO, Color32::TRANSPARENT); 8];
    let mut buf_b = [Vertex::untextured(Pos2::ZERO, Color32::TRANSPARENT); 8];

    for tri in src.indices.chunks_exact(3) {
        let (i0, i1, i2) = (tri[0] as usize, tri[1] as usize, tri[2] as usize);
        if i0 >= src.vertices.len() || i1 >= src.vertices.len() || i2 >= src.vertices.len() {
            continue;
        }
        let v0 = src.vertices[i0];
        let v1 = src.vertices[i1];
        let v2 = src.vertices[i2];

        let min_x = v0.pos.x.min(v1.pos.x).min(v2.pos.x);
        let max_x = v0.pos.x.max(v1.pos.x).max(v2.pos.x);
        let min_y = v0.pos.y.min(v1.pos.y).min(v2.pos.y);
        let max_y = v0.pos.y.max(v1.pos.y).max(v2.pos.y);

        // Strictly outside
        if max_x <= clip.min.x || min_x >= clip.max.x || max_y <= clip.min.y || min_y >= clip.max.y
        {
            continue;
        }
        // Strictly inside: reuse existing vertex slots via `remap`
        if min_x >= clip.min.x && max_x <= clip.max.x && min_y >= clip.min.y && max_y <= clip.max.y
        {
            let mut map_idx = |orig: usize, v: Vertex| -> u32 {
                let slot = &mut remap[orig];
                if *slot == u32::MAX {
                    let idx = out.vertices.len() as u32;
                    out.vertices.push(v);
                    *slot = idx;
                    idx
                } else {
                    *slot
                }
            };
            let o0 = map_idx(i0, v0);
            let o1 = map_idx(i1, v1);
            let o2 = map_idx(i2, v2);
            out.indices.extend_from_slice(&[o0, o1, o2]);
            out_bounds.extend_with(Pos2::new(min_x, min_y));
            out_bounds.extend_with(Pos2::new(max_x, max_y));
            continue;
        }

        // Sutherland-Hodgman against all 4 clip edges
        buf_a[0] = v0;
        buf_a[1] = v1;
        buf_a[2] = v2;
        let mut len = 3;

        len = clip_poly_plane(
            &buf_a[..len],
            &mut buf_b,
            |p| p.x >= clip.min.x,
            |a, b| (clip.min.x - a.x) / (b.x - a.x),
        );
        if len < 3 {
            continue;
        }
        len = clip_poly_plane(
            &buf_b[..len],
            &mut buf_a,
            |p| p.x <= clip.max.x,
            |a, b| (clip.max.x - a.x) / (b.x - a.x),
        );
        if len < 3 {
            continue;
        }
        len = clip_poly_plane(
            &buf_a[..len],
            &mut buf_b,
            |p| p.y >= clip.min.y,
            |a, b| (clip.min.y - a.y) / (b.y - a.y),
        );
        if len < 3 {
            continue;
        }
        len = clip_poly_plane(
            &buf_b[..len],
            &mut buf_a,
            |p| p.y <= clip.max.y,
            |a, b| (clip.max.y - a.y) / (b.y - a.y),
        );
        if len < 3 {
            continue;
        }

        let base = out.vertices.len() as u32;
        for v in &buf_a[..len] {
            out_bounds.extend_with(v.pos);
            out.vertices.push(*v);
        }
        for i in 1..(len as u32 - 1) {
            out.indices.extend_from_slice(&[base, base + i, base + i + 1]);
        }
    }

    (out, out_bounds)
}

#[cfg(test)]
thread_local! {
    static BATCH_DETAIL_SCANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Merges CPU-clipped primitives into the fewest `Arc<Mesh>` draw batches, keeping painter's
/// Z-order where sub-AABBs of different textures intersect.
fn batch_primitives(prims: Vec<ClippedPrimitive>, screen: Rect) -> Vec<(Rect, Shape)> {
    struct Batch {
        tex: TextureId,
        union_bounds: Rect,
        rects: Vec<Rect>,
        mesh: Mesh,
    }

    impl Batch {
        #[inline]
        fn overlaps_any(&self, other_union: Rect, other_rects: &[Rect]) -> bool {
            if !self.union_bounds.intersects(other_union) {
                return false;
            }
            for &a in &self.rects {
                if !a.intersects(other_union) {
                    continue;
                }
                for &b in other_rects {
                    if a.intersects(b) {
                        return true;
                    }
                }
            }
            false
        }
    }

    let mut texture = None;
    let one_texture = prims.iter().all(|job| {
        let Primitive::Mesh(mesh) = &job.primitive else { return true };
        *texture.get_or_insert(mesh.texture_id) == mesh.texture_id
    });
    let mut batches: Vec<Batch> = Vec::with_capacity(8);
    let mut sub_rects: Vec<Rect> = Vec::with_capacity(16);

    for prim in prims {
        let Primitive::Mesh(mesh) = prim.primitive else {
            continue;
        };
        let clip = prim.clip_rect.intersect(screen);
        let (clipped, bounds) = clip_mesh(Cow::Owned(mesh), clip);
        if clipped.is_empty() || !bounds.is_positive() {
            continue;
        }
        let tex = clipped.texture_id;

        // Split into tight AABBs per quad or triangle (once, at bake time), so that hollow borders
        // and card-edge masks do not collide with the icons inside them.
        sub_rects.clear();
        #[cfg(test)]
        BATCH_DETAIL_SCANS.update(|count| count + usize::from(!one_texture));
        if one_texture {
            sub_rects.push(bounds);
        } else if tex != TextureId::default() && clipped.vertices.len() % 4 == 0 {
            for quad in clipped.vertices.chunks_exact(4) {
                let mut r = Rect::NOTHING;
                for v in quad {
                    r.extend_with(v.pos);
                }
                if r.is_positive() {
                    sub_rects.push(r);
                }
            }
        } else {
            for tri in clipped.indices.chunks_exact(3) {
                if let (Some(v0), Some(v1), Some(v2)) = (
                    clipped.vertices.get(tri[0] as usize),
                    clipped.vertices.get(tri[1] as usize),
                    clipped.vertices.get(tri[2] as usize),
                ) {
                    let min_x = v0.pos.x.min(v1.pos.x).min(v2.pos.x);
                    let max_x = v0.pos.x.max(v1.pos.x).max(v2.pos.x);
                    let min_y = v0.pos.y.min(v1.pos.y).min(v2.pos.y);
                    let max_y = v0.pos.y.max(v1.pos.y).max(v2.pos.y);
                    if max_x > min_x && max_y > min_y {
                        sub_rects.push(Rect::from_min_max(
                            Pos2::new(min_x, min_y),
                            Pos2::new(max_x, max_y),
                        ));
                    }
                }
            }
        }
        if sub_rects.is_empty() {
            sub_rects.push(bounds);
        }

        // Walk backwards to find a same-texture batch we can merge into without crossing
        // any overlapping batch of another texture.
        let mut target_idx = None;
        for i in (0..batches.len()).rev() {
            if batches[i].tex == tex {
                target_idx = Some(i);
                break;
            }
            if batches[i].overlaps_any(bounds, &sub_rects) {
                break;
            }
        }

        if let Some(idx) = target_idx {
            batches[idx].mesh.append(clipped);
            batches[idx].union_bounds = batches[idx].union_bounds.union(bounds);
            batches[idx].rects.extend_from_slice(&sub_rects);
        } else {
            batches.push(Batch {
                tex,
                union_bounds: bounds,
                rects: sub_rects.clone(),
                mesh: clipped,
            });
        }
    }

    batches
        .into_iter()
        .filter(|b| !b.mesh.is_empty())
        .map(|b| {
            debug_assert!(b.mesh.is_valid(), "baked mesh must be valid");
            (screen, Shape::Mesh(Arc::new(b.mesh)))
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Dynamic overlay mesh builders (spinners & shimmer text)
// ---------------------------------------------------------------------------

const SPINNER_STEPS: usize = 16;
// Precomputed cos/sin of step_angle = TAU * 0.32 / 16.0 (0.04 * PI rad).
const STEP_COS: f32 = 0.992_114_7;
const STEP_SIN: f32 = 0.125_333_23;

/// The 17 unit-circle directions for the shared spinner clock, computed once per frame with one
/// trig lookup and 16 rotation FMAs.
#[inline]
fn spinner_dirs(anim_time: f64) -> [Vec2; SPINNER_STEPS + 1] {
    let start = (anim_time * 1.1 * f64::from(TAU)) as f32;
    let (mut c, mut s) = fast_cos_sin(start);
    let mut dirs = [Vec2::ZERO; SPINNER_STEPS + 1];
    dirs[0] = Vec2::new(c, s);
    for d in &mut dirs[1..] {
        let nc = c * STEP_COS - s * STEP_SIN;
        let ns = s * STEP_COS + c * STEP_SIN;
        c = nc;
        s = ns;
        *d = Vec2::new(c, s);
    }
    dirs
}

/// Appends a smooth 16-segment rotating arc directly into `mesh` using precomputed unit vectors.
fn append_spinner_arc(
    mesh: &mut Mesh,
    slot: &SpinnerSlot,
    dirs: &[Vec2; SPINNER_STEPS + 1],
    feather: f32,
) {
    const HALF_W: f32 = 0.75; // Stroke::new(1.5, color) -> half-width 0.75 pt

    let inner_r = (slot.radius - HALF_W).max(0.25);
    let outer_r = slot.radius + HALF_W;
    let feather_in = (inner_r - feather).max(0.0);
    let feather_out = outer_r + feather;
    let clear = Color32::TRANSPARENT;

    // 4 vertices per ring sample: [feather_in, inner, outer, feather_out] for crisp AA stroke
    let base = mesh.vertices.len() as u32;
    mesh.reserve_vertices((SPINNER_STEPS + 1) * 4);
    mesh.reserve_triangles(SPINNER_STEPS * 6);

    for &dir in dirs {
        mesh.colored_vertex(slot.center + dir * feather_in, clear);
        mesh.colored_vertex(slot.center + dir * inner_r, slot.color);
        mesh.colored_vertex(slot.center + dir * outer_r, slot.color);
        mesh.colored_vertex(slot.center + dir * feather_out, clear);
    }

    for i in 0..SPINNER_STEPS as u32 {
        let a = base + i * 4;
        let b = a + 4;
        // Inner AA feather
        mesh.add_triangle(a, a + 1, b);
        mesh.add_triangle(a + 1, b, b + 1);
        // Core solid stroke
        mesh.add_triangle(a + 1, a + 2, b + 1);
        mesh.add_triangle(a + 2, b + 1, b + 2);
        // Outer AA feather
        mesh.add_triangle(a + 2, a + 3, b + 2);
        mesh.add_triangle(a + 3, b + 2, b + 3);
    }
}

/// Pre-allocates a spinner group's vertex/index buffers (colors, UVs, and indices written once).
fn build_spinner_group_mesh(slots: &[SpinnerSlot], anim_time: f64, feather: f32) -> Mesh {
    let dirs = spinner_dirs(anim_time);
    let mut mesh = Mesh::default();
    mesh.reserve_vertices(slots.len() * (SPINNER_STEPS + 1) * 4);
    mesh.reserve_triangles(slots.len() * SPINNER_STEPS * 6);
    for slot in slots {
        append_spinner_arc(&mut mesh, slot, &dirs, feather);
    }
    mesh
}

/// Updates only the vertex positions of the spinners in `slots`, in place and without allocations.
#[inline]
fn update_spinner_positions_in_place(
    mesh: &mut Mesh,
    slots: &[SpinnerSlot],
    dirs: &[Vec2; SPINNER_STEPS + 1],
    feather: f32,
) {
    const HALF_W: f32 = 0.75;
    const VERTS_PER_SPINNER: usize = (SPINNER_STEPS + 1) * 4;
    for (slot, chunk) in slots
        .iter()
        .zip(mesh.vertices.chunks_exact_mut(VERTS_PER_SPINNER))
    {
        let inner_r = (slot.radius - HALF_W).max(0.25);
        let outer_r = slot.radius + HALF_W;
        let feather_in = (inner_r - feather).max(0.0);
        let feather_out = outer_r + feather;
        let c = slot.center;
        for (dir, quad) in dirs.iter().zip(chunk.chunks_exact_mut(4)) {
            let d = *dir;
            quad[0].pos = c + d * feather_in;
            quad[1].pos = c + d * inner_r;
            quad[2].pos = c + d * outer_r;
            quad[3].pos = c + d * feather_out;
        }
    }
}

/// Builds a 257-entry smoothstep color table at bake time, so that shimmer updates avoid
/// `Color32::lerp_to_gamma` and `roundf`.
fn build_shimmer_lut(base: Color32, bright: Color32) -> Box<[Color32; 257]> {
    let mut lut = Box::new([base; 257]);
    for (i, slot) in lut.iter_mut().enumerate() {
        let t = i as f32 * (1.0 / 256.0);
        let smooth = t * t * (3.0 - 2.0 * t);
        *slot = base.lerp_to_gamma(bright, smooth);
    }
    lut
}

/// Updates only the vertex colors of a shimmer text mesh, in place, from its LUT.
#[inline]
fn update_shimmer_colors_in_place(
    mesh: &mut Mesh,
    pos_x: f32,
    width: f32,
    base: Color32,
    lut: &[Color32; 257],
    anim_time: f64,
) {
    const PERIOD: f64 = 1.8;
    const HALF_WIDTH: f32 = 36.0;
    const INV_HW_256: f32 = 256.0 / HALF_WIDTH;
    let sweep = (anim_time / PERIOD).fract() as f32;
    let light = pos_x + egui::lerp(-HALF_WIDTH..=width + HALF_WIDTH, sweep);
    for v in &mut mesh.vertices {
        let d = (v.pos.x - light).abs();
        v.color = if d >= HALF_WIDTH {
            base
        } else {
            let idx = ((HALF_WIDTH - d) * INV_HW_256) as usize;
            lut[idx.min(256)]
        };
    }
}

// ---------------------------------------------------------------------------
// RetainedFrameCache
// ---------------------------------------------------------------------------

struct BakedFrame {
    key: u64,
    screen_rect: Rect,
    ppp: f32,
    atlas_bits: u32,
    ctx_uid: u64,
    cursor_icon: egui::CursorIcon,
    has_any_running: bool,
    static_meshes: Vec<(Rect, Shape)>,
    spinner_groups: Vec<BakedSpinnerGroup>,
    shimmers: Vec<BakedShimmer>,
    light: Option<BakedLight>,
    click_widgets: Vec<RecordedWidget>,
    hover_targets: Vec<Rect>,
    tooltip_targets: Vec<Rect>,
    scrub_targets: Vec<Rect>,
    last_hover_hash: u64,
    last_pointer_pos: Option<Pos2>,
    last_move_time: f64,
}

/// Retained primitives for `render_frame`, which bypass `egui::Context::run_ui` and the vertex
/// copies of `ctx.tessellate` on steady-state frames.
struct RetainedPrimitives {
    key: u64,
    screen_rect: Rect,
    ppp: f32,
    ppp_bits: u32,
    atlas_bits: u32,
    ctx_uid: u64,
    cursor_icon: egui::CursorIcon,
    has_any_running: bool,
    primitives: Vec<ClippedPrimitive>,
    spinner_slots: Vec<(usize, Vec<SpinnerSlot>)>,
    shimmer_slots: Vec<(usize, f32, f32, Color32, Box<[Color32; 257]>)>,
    light_slot: Option<(usize, Circling)>,
    hud_slot_idx: Option<usize>,
    hud_patch: crate::ui::frame_stats::HudPatchState,
    hover_targets: Vec<Rect>,
    tooltip_targets: Vec<Rect>,
    scrub_targets: Vec<Rect>,
    last_hover_hash: u64,
    last_pointer_pos: Option<Pos2>,
    last_move_time: f64,
    last_elapsed_secs: u64,
}

/// Output of one complete rendered frame (`layout + paint + tessellate`), ready for GPU upload.
pub struct RenderedFrame<'a> {
    pub primitives: &'a [ClippedPrimitive],
    pub textures_delta: egui::TexturesDelta,
    #[allow(dead_code)]
    pub pixels_per_point: f32,
    #[allow(dead_code)]
    pub cursor_icon: egui::CursorIcon,
    #[allow(dead_code)]
    pub has_any_running: bool,
    #[allow(dead_code)]
    pub retained_hit: bool,
}

#[inline]
fn hover_targets_hash(targets: &[Rect], pointer_pos: Option<Pos2>) -> u64 {
    let Some(pos) = pointer_pos else {
        return 0;
    };
    let mut h = FNV_OFFSET;
    for (i, r) in targets.iter().enumerate() {
        if r.contains(pos) {
            h = hash_u64(h, i as u64 + 1);
        }
    }
    h
}

/// Consolidated per-frame snapshot read in minimal `egui::Context` locks.
#[derive(Clone, Copy)]
pub struct FrameInputSnapshot {
    pub screen_rect: Rect,
    pub ppp_bits: u32,
    pub pointer_pos: Option<Pos2>,
    pub now_time: f64,
    pub has_wheel: bool,
    pub has_user_input: bool,
    pub input_eligible: bool,
    pub primary_press_pos: Option<Pos2>,
    pub primary_release_pos: Option<Pos2>,
}

/// Reads viewport rect, scale, pointer state, and event eligibility in ONE `ctx.input` lock.
pub fn snapshot_input(ctx: &egui::Context) -> FrameInputSnapshot {
    ctx.input(|i| {
        let screen_rect = i.viewport_rect();
        let ppp_bits = i.pixels_per_point.to_bits();
        let pointer_pos = i.pointer.hover_pos();
        let now_time = i.time;
        let mut has_wheel = i.smooth_scroll_delta != Vec2::ZERO;
        let mut has_user_input = has_wheel;
        let mut input_eligible = !(i.pointer.any_down()
            || i.pointer.any_pressed()
            || i.pointer.any_released()
            || has_wheel
            || !i.raw.hovered_files.is_empty()
            || !i.raw.dropped_files.is_empty());
        let mut primary_press_pos = None;
        let mut primary_release_pos = None;
        for ev in &i.events {
            match ev {
                egui::Event::PointerMoved(_) => {}
                egui::Event::MouseWheel { .. } => {
                    has_wheel = true;
                    has_user_input = true;
                    input_eligible = false;
                }
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    ..
                } => {
                    if *pressed {
                        primary_press_pos = Some(*pos);
                    } else {
                        primary_release_pos = Some(*pos);
                    }
                    has_user_input = true;
                    input_eligible = false;
                }
                egui::Event::Key { .. }
                | egui::Event::Text(_)
                | egui::Event::Paste(_)
                | egui::Event::PasteImage(_)
                | egui::Event::Copy
                | egui::Event::Cut
                | egui::Event::PointerButton { .. } => {
                    has_user_input = true;
                    input_eligible = false;
                }
                _ => {
                    input_eligible = false;
                }
            }
        }
        FrameInputSnapshot {
            screen_rect,
            ppp_bits,
            pointer_pos,
            now_time,
            has_wheel,
            has_user_input,
            input_eligible,
            primary_press_pos,
            primary_release_pos,
        }
    })
}

/// Per-`AppState` retained pre-tessellated frame cache.
#[derive(Default)]
pub struct RetainedFrameCache {
    /// Set to confirm 2 consecutive identical settled frames before baking.
    settled_key: Option<(u64, usize)>,
    baked: Option<BakedFrame>,
    /// Zero-copy retained primitives used by `render_frame`.
    retained: Option<RetainedPrimitives>,
    /// Backing storage for full-path primitives returned by `render_frame`.
    last_full_prims: Vec<ClippedPrimitive>,
    /// Generation counter incremented whenever `baked` is newly built.
    baked_gen: u64,
    retained_gen: u64,
    /// True if the previous pass replayed from cache (used to restore tessellation options
    /// and bridge clicks that arrive without a prior PointerMoved).
    replayed_last: bool,
    /// Click initiated directly from a replayed frame without prior hover: `(widget_id, press_pos)`.
    pending_synthetic_click: Option<(Id, Pos2)>,
}

impl RetainedFrameCache {
    /// Forces full immediate-mode pass next frame and rebakes once settled.
    #[cfg(test)]
    pub fn invalidate(&mut self) {
        crate::pane::changed();
        self.clear_retained_frames();
    }

    fn clear_retained_frames(&mut self) {
        self.settled_key = None;
        self.baked = None;
        self.retained = None;
        self.pending_synthetic_click = None;
    }

    #[cfg(test)]
    pub fn is_baked(&self) -> bool {
        self.baked.is_some()
    }
}

#[inline]
fn hash_u64(mut h: u64, v: u64) -> u64 {
    h ^= v;
    h.wrapping_mul(0x100000001b3)
}

#[inline]
fn hash_opt_str(h: u64, s: Option<&str>) -> u64 {
    match s {
        Some(s) => fnv_bytes(hash_u64(h, s.len() as u64 + 1), s.as_bytes()),
        None => hash_u64(h, 0),
    }
}

/// Computes a fast structural & content fingerprint of all state affecting rendered pixels.
pub fn compute_frame_key(
    ctx_uid: u64,
    screen: Rect,
    ppp_bits: u32,
    atlas_generation: u32,
    state: &AppState,
) -> u64 {
    let mut h = FNV_OFFSET;
    h = hash_u64(h, ctx_uid);
    h = hash_u64(h, u64::from(screen.min.x.to_bits()) | (u64::from(screen.min.y.to_bits()) << 32));
    h = hash_u64(h, u64::from(screen.max.x.to_bits()) | (u64::from(screen.max.y.to_bits()) << 32));
    h = hash_u64(h, u64::from(ppp_bits) | (u64::from(atlas_generation) << 32));

    let config = &state.config;
    let effects = config.animation_effects;
    let motion_flags = u64::from(config.zen_mode)
        | (u64::from(config.animate_interface) << 1)
        | (u64::from(config.animate_home) << 2)
        | (u64::from(effects.theme_transition) << 3)
        | (u64::from(effects.zen_transition) << 4)
        | (u64::from(effects.ui_transitions) << 5)
        | (u64::from(effects.glass_lighting) << 6)
        | (u64::from(effects.ambient_motion) << 7)
        | (u64::from(effects.status_motion) << 8)
        | (u64::from(effects.graph_and_arena) << 9);
    h = hash_u64(h, motion_flags);

    // Active view, layout flags, sidebar width, theme, config
    let view_tag: u64 = match state.active_view {
        ActiveView::Conversation => 1,
        ActiveView::NewWorkspace => 2,
        ActiveView::Tasks => 3,
        ActiveView::Schedules => 4,
        ActiveView::Processes => 5,
        ActiveView::Subscriptions => 6,
        ActiveView::Aliases => 7,
        ActiveView::Cleanup => 8,
        ActiveView::AotPlugin => 9,
        ActiveView::Settings => 10,
        ActiveView::AgentGraph => 11,
        ActiveView::Yolo => 12,
        ActiveView::Skills => 13,
        ActiveView::Terminal => 14,
        ActiveView::Browser => 15,
        ActiveView::Cua => 24,
        ActiveView::Arena => 16,
        ActiveView::Spydr => 17,
        ActiveView::Statistics => 18,
        ActiveView::Map => 19,
        ActiveView::Sweep => 20,
        ActiveView::ImportSessions => 21,
        ActiveView::BugReports => 22,
        ActiveView::VisualAsk => 23,
    };
    h = hash_u64(
        h,
        u64::from(
            state
                .arena
                .is_pinned_for_active(state.selected_workspace_id.as_deref()),
        ),
    );
    h = hash_u64(h, u64::from(state.has_spydr_tab()));
    h = hash_u64(h, u64::from(state.terminal_tabs.creating));
    for terminal in &state.terminal_tabs.entries {
        h = hash_opt_str(h, Some(&terminal.id));
        h = hash_opt_str(h, Some(terminal.title.as_deref().unwrap_or(&terminal.name)));
        let (tag, code) = match state.terminal_command_status(&terminal.id) {
            crate::terminal_osc::TerminalCommandStatus::Idle => (0u64, 0u64),
            crate::terminal_osc::TerminalCommandStatus::Working => (1u64, 0u64),
            crate::terminal_osc::TerminalCommandStatus::Done => (2u64, 0u64),
            crate::terminal_osc::TerminalCommandStatus::Failed(c) => (3u64, c as u64),
        };
        h = hash_u64(h, tag);
        h = hash_u64(h, code);
    }
    h = hash_u64(h, state.port_forwards.version);
    h = hash_u64(h, u64::from(state.browser.handle.is_some()));
    h = hash_opt_str(
        h,
        state
            .browser
            .active_isolated_profile
            .as_deref()
            .and_then(|p| p.to_str()),
    );
    for tab in &state.browser.tabs {
        h = hash_opt_str(h, Some(&tab.browser_id));
        h = hash_opt_str(h, Some(&tab.title));
        h = hash_opt_str(h, Some(&tab.url));
        h = hash_u64(h, u64::from(tab.is_loading));
    }
    let flags: u64 = view_tag
        | (u64::from(state.show_left_sidebar) << 8)
        | (u64::from(state.show_right_explorer) << 9)
        | (u64::from(state.focus_mode) << 10)
        | (u64::from(state.palette.dark) << 11)
        | (u64::from(state.frame_stats.show_hud) << 12)
        | (u64::from(state.update_ready) << 13)
        | (u64::from(state.block_details.is_some()) << 14)
        | (u64::from(state.config.show_overview) << 15)
        | (u64::from(state.config.show_cpu_use) << 16)
        | (u64::from(state.config.auto_expand_reasoning) << 17)
        | (u64::from(state.config.nested_workspaces) << 18)
        | (u64::from(state.config.sidebar_show_agents) << 19)
        | (u64::from(state.config.list_subagents) << 20)
        | (u64::from(state.config.experimental_aot_plugins) << 21)
        | (u64::from(state.config.builtin_plugin_uis.enabled) << 22)
        | (u64::from(state.config.builtin_plugin_uis.subscriptions) << 24)
        | (u64::from(state.config.builtin_plugin_uis.aliases) << 25)
        | (u64::from(state.config.builtin_plugin_uis.cleanup) << 26)
        | (u64::from(state.config.builtin_plugin_uis.nested_workspaces) << 27)
        | (u64::from(state.config.builtin_plugin_uis.daybreak) << 28)
        | (u64::from(state.yolo_mode) << 29)
        | (u64::from(state.vibe.active) << 30)
        | (u64::from(state.dictation.is_active()) << 31)
        | ((state.theme as u64) << 32)
        | ((state.sidebar_grouping as u64) << 40)
        | ((state.config.density as u64) << 44)
        | ((state.config.chat_display as u64) << 48)
        | ((state.config.sidebar_sort as u64) << 52)
        | ((state.config.sidebar_trailing as u64) << 56)
        | ((state.config.workspace_names as u64) << 60)
        | (u64::from(state.config.hide_whitespace) << 61)
        | (u64::from(state.config.builtin_plugin_uis.yolo) << 63);
    h = hash_u64(h, flags);
    h = hash_u64(h, state.config.alert_mode() as u64);
    h = hash_u64(h, u64::from(state.overview_over));
    h = hash_u64(h, u64::from(state.config.builtin_plugin_uis.statistics));
    h = hash_u64(
        h,
        u64::from(state.vibe.shows_dock_orb())
            | (u64::from(state.vibe.is_minimized()) << 1)
            | ((state.vibe.dock_mood() as u64) << 2),
    );
    h = hash_u64(
        h,
        match state.palette.glass.map(|g| g.kind) {
            None => 0,
            Some(crate::theme::GlassKind::VistaAero) => 1,
            Some(crate::theme::GlassKind::LiquidGlass) => 2,
        },
    );
    let sections = u64::from(state.inbox_open)
        | (u64::from(state.working_open) << 1)
        | (u64::from(state.tools_open) << 2)
        | (u64::from(state.config.tabs_on_left) << 3)
        | (u64::from(state.filter_open_tabs) << 4)
        | (u64::from(state.config.builtin_plugin_uis.spydr) << 5)
        | (u64::from(state.config.builtin_plugin_uis.skills) << 6)
        | (u64::from(state.config.builtin_plugin_uis.schedules) << 7)
        | (u64::from(state.config.builtin_plugin_uis.agent_graph) << 8)
        | (u64::from(state.config.builtin_plugin_uis.agent_arena) << 9)
        | (u64::from(state.config.builtin_plugin_uis.resources) << 10)
        | (u64::from(state.config.builtin_plugin_uis.map) << 11)
        | (u64::from(state.config.builtin_plugin_uis.sweep) << 12)
        | (u64::from(state.config.timeline_tasks.use_sidebar_tasks_card()) << 13)
        | (u64::from(state.config.builtin_plugin_uis.import_sessions) << 14)
        | (u64::from(state.config.builtin_plugin_uis.bug_reports) << 15)
        | (u64::from(state.config.builtin_plugin_uis.visual_ask) << 16);
    h = hash_u64(h, sections);
    let sidebar = {
        use std::hash::{Hash, Hasher};
        let mut key = crate::ui::widgets::FxHasher::default();
        config.sidebar.hash(&mut key);
        config.manager_pinned.hash(&mut key);
        config.manager_name.hash(&mut key);
        state.selected_aot_screen.hash(&mut key);
        key.finish()
    };
    h = hash_u64(h, sidebar);
    h = hash_u64(h, state.graph.revision());
    let badge = state.spydr.badge();
    h = hash_u64(h, badge.active as u64);
    h = hash_u64(h, badge.awaiting as u64);
    h = hash_u64(h, state.bug_reports.revision);
    h = hash_u64(h, state.update_toast.revision);
    h = hash_u64(h, state.config.titlebar_style as u64);
    if state.palette.win2k || state.palette.winxp || crate::ui::titlebar::is_active(state) {
        let tag = if state.palette.winxp { 0x7870 } else { 0 };
        h = hash_u64(h, tag ^ crate::ui::titlebar::look_key());
        h = fnv_bytes(h, state.last_window_title.as_bytes());
    }
    h = hash_u64(h, state.config.disabled_plugin_uis.len() as u64);
    for id in &state.config.disabled_plugin_uis {
        h = fnv_bytes(h, id.as_bytes());
        h = hash_u64(h, 0xff);
    }
    // A plugin's theme can have the surfaces of a built-in one, but not its code and controls.
    let p = &state.palette;
    for own_look in [p.tokyo_night, p.catppuccin, p.gruvbox, p.rose_pine, p.high_contrast, p.nextstep, p.eink] {
        h = hash_u64(h, u64::from(own_look));
    }
    h = hash_u64(
        h,
        u64::from(u32::from_ne_bytes(state.palette.surface0.to_array()))
            | (u64::from(u32::from_ne_bytes(state.palette.accent_bright.to_array())) << 32),
    );
    h = hash_u64(h, u64::from(state.left_sidebar_width.to_bits()));
    h = hash_u64(
        h,
        u64::from(state.config.ui_font_size.to_bits())
            | (u64::from(state.config.content_font_size.to_bits()) << 32),
    );
    h = hash_u64(
        h,
        u64::from(state.config.code_font_size.to_bits())
            | ((state.config.content_width as u64) << 32)
            | (u64::from(state.config.user_bubble_percent) << 40),
    );
    h = hash_u64(
        h,
        u64::from(state.config.terminal_font_size.to_bits())
            | ((state.config.terminal_theme as u64) << 32),
    );
    h = hash_u64(h, state.mono_font.changes);

    // Selection & connection
    h = hash_opt_str(h, state.selected_agent_id.as_deref());
    h = hash_opt_str(h, state.selected_workspace_id.as_deref());
    if let Some((p, s)) = &state.viewing_provider_subagent {
        h = hash_opt_str(h, Some(p.as_str()));
        h = hash_opt_str(h, Some(s.as_str()));
    }
    let conn_tag: u64 = match &state.connection {
        ConnectionState::Connected(_) => 1,
        ConnectionState::Connecting(_) => 2,
        ConnectionState::Disconnected(_) => 3,
    };
    h = hash_u64(h, conn_tag);
    h = hash_u64(h, state.rtt.map_or(u64::MAX, |rtt| rtt.as_nanos() as u64));
    if state.show_left_sidebar && !state.focus_mode && conn_tag == 1 {
        let wire = crate::turbopaseo::wire_telemetry_snapshot();
        h = hash_u64(h, wire.rx_frames);
        h = hash_u64(h, wire.tx_frames);
        for sample in state.frame_stats.seconds.iter().rev().take(crate::frame_stats::TRAFFIC_PREVIEW_SECONDS) {
            h = hash_u64(h, u64::from(sample.wire_bytes.to_bits()));
        }
    }

    // Collection & tree counts + draft/filter strings
    h = hash_u64(h, state.agents.len() as u64);
    h = hash_u64(h, state.workspaces.len() as u64);
    h = hash_u64(h, state.agents_version);
    h = hash_u64(h, state.workspaces_version);
    h = hash_u64(h, state.project_icons.len() as u64);
    h = hash_u64(h, state.project_icons_version);
    h = hash_u64(h, state.listed_agent_ids.len() as u64);
    h = hash_u64(h, state.sorted_workspace_ids.len() as u64);
    h = hash_u64(h, state.sidebar_tree.rows().len() as u64);
    h = hash_u64(h, state.collapsed_groups.len() as u64);
    h = hash_u64(h, state.pinned_ids.len() as u64);
    h = hash_u64(h, state.staged_switches.len() as u64);
    h = hash_u64(h, state.pasted_images.len() as u64);
    h = hash_u64(h, state.new_workspace_images.len() as u64);
    let remote_loaded = state
        .remote_images
        .values()
        .filter(|s| matches!(s, crate::state::RemoteImageState::Loaded(..)))
        .count() as u64;
    let remote_failed = state
        .remote_images
        .values()
        .filter(|s| matches!(s, crate::state::RemoteImageState::Failed(_)))
        .count() as u64;
    h = hash_u64(
        h,
        (state.remote_images.len() as u64)
            ^ (remote_loaded.wrapping_shl(20))
            ^ (remote_failed.wrapping_shl(40)),
    );
    h = hash_u64(h, state.plugins.len() as u64);
    h = hash_u64(h, state.providers.len() as u64);
    h = hash_u64(h, state.schedules.items.len() as u64);
    h = hash_u64(h, state.subscriptions.accounts.len() as u64);
    h = hash_u64(
        h,
        (state.subscriptions_revision << 1) | u64::from(state.subscriptions_refreshing),
    );
    h = hash_u64(h, state.aliases.aliases.len() as u64);
    h = hash_opt_str(h, state.focus_set.as_deref());
    h = hash_u64(h, u64::from(state.jump_hints.shown) | u64::from(state.config.bundle_workspaces) << 1);
    h = hash_opt_str(h, (!state.sidebar_filter.is_empty()).then_some(state.sidebar_filter.as_str()));
    h = hash_opt_str(h, (!state.composer_text.is_empty()).then_some(state.composer_text.as_str()));
    h = hash_opt_str(
        h,
        (!state.new_workspace.prompt.is_empty()).then_some(state.new_workspace.prompt.as_str()),
    );

    // Tab order, groups, split layout, and multi-tab broadcast state
    h = hash_u64(h, state.tab_order.len() as u64);
    for (ws, tabs) in &state.tab_order {
        h = fnv_bytes(h, ws.as_bytes());
        h = hash_u64(h, tabs.len() as u64);
        for t in tabs {
            h = fnv_bytes(h, t.as_bytes());
        }
    }
    let pinned_tabs = state.tab_groups.pinned_tabs();
    h = hash_u64(h, pinned_tabs.len() as u64);
    for id in pinned_tabs {
        h = hash_opt_str(h, Some(id.as_str()));
    }
    h = hash_u64(h, state.tab_groups.groups.len() as u64);
    for g in &state.tab_groups.groups {
        h = fnv_bytes(h, g.id.as_bytes());
        h = fnv_bytes(h, g.name.as_bytes());
        h = hash_u64(h, ((g.color as u64) << 1) | u64::from(g.collapsed));
        h = hash_u64(h, g.members.len() as u64);
        for m in &g.members {
            h = fnv_bytes(h, m.as_bytes());
        }
    }
    h = hash_u64(
        h,
        u64::from(state.broadcast.active) | ((state.broadcast.targets.len() as u64) << 1),
    );
    for t in &state.broadcast.targets {
        h = fnv_bytes(h, t.as_bytes());
    }
    if let Some(layout) = &state.split_layout {
        fn hash_split_node(mut h: u64, node: &crate::tabs_layout::SplitNode) -> u64 {
            match node {
                crate::tabs_layout::SplitNode::Leaf { pane_id, content } => {
                    h = hash_u64(h, (*pane_id << 1) | 1);
                    match content {
                        None => hash_u64(h, 0),
                        Some(crate::tabs_layout::PaneContent::Agent { id }) => {
                            hash_opt_str(hash_u64(h, 1), Some(id.as_str()))
                        }
                        Some(crate::tabs_layout::PaneContent::Terminal { id, workspace_id }) => {
                            let h = hash_opt_str(hash_u64(h, 2), id.as_deref());
                            hash_opt_str(h, workspace_id.as_deref())
                        }
                        Some(crate::tabs_layout::PaneContent::Browser { id }) => {
                            hash_opt_str(hash_u64(h, 3), id.as_deref())
                        }
                        Some(crate::tabs_layout::PaneContent::Cua { workspace_id }) => {
                            hash_opt_str(hash_u64(h, 4), workspace_id.as_deref())
                        }
                        Some(crate::tabs_layout::PaneContent::Unknown) => hash_u64(h, 5),
                    }
                }
                crate::tabs_layout::SplitNode::Split {
                    axis,
                    ratio,
                    first,
                    second,
                } => {
                    h = hash_u64(
                        h,
                        ((*axis as u64) << 33) | (u64::from(ratio.to_bits()) << 1),
                    );
                    h = hash_split_node(h, first);
                    hash_split_node(h, second)
                }
            }
        }
        h = hash_u64(h, layout.active_pane);
        h = hash_split_node(h, &layout.root);
    }

    // Selected agent + visible split pane timeline states (catches streaming text, status flips, permissions)
    let mut visible_ids: Vec<&str> = Vec::new();
    if let Some(id) = state.selected_agent_id.as_deref() {
        visible_ids.push(id);
    }
    if let Some(layout) = &state.split_layout {
        fn push_agents<'a>(node: &'a crate::tabs_layout::SplitNode, out: &mut Vec<&'a str>) {
            match node {
                crate::tabs_layout::SplitNode::Leaf {
                    content: Some(crate::tabs_layout::PaneContent::Agent { id }),
                    ..
                } => {
                    if !out.contains(&id.as_str()) {
                        out.push(id.as_str());
                    }
                }
                crate::tabs_layout::SplitNode::Leaf { .. } => {}
                crate::tabs_layout::SplitNode::Split { first, second, .. } => {
                    push_agents(first, out);
                    push_agents(second, out);
                }
            }
        }
        push_agents(&layout.root, &mut visible_ids);
    }
    for id in visible_ids {
        if let Some(a) = state.agents.get(id) {
            h = hash_opt_str(h, Some(a.snapshot.status.as_str()));
            h = hash_opt_str(h, a.snapshot.model.as_deref());
            h = hash_opt_str(h, a.snapshot.current_mode_id.as_deref());
            h = hash_opt_str(h, a.snapshot.thinking_option_id.as_deref());
            h = hash_u64(
                h,
                a.snapshot.pending_permissions.as_ref().map_or(0, Vec::len) as u64,
            );
            if let Some(progress) = a.snapshot.progress() {
                h = hash_u64(h, u64::from(progress.percent) | (1 << 8));
                h = hash_opt_str(h, progress.status.as_deref());
                h = hash_opt_str(h, progress.updated_at.as_deref());
            } else {
                h = hash_u64(h, 0);
            }
        }
        if let Some(tl) = state.timelines.get(id) {
            h = hash_u64(
                h,
                (tl.rows.len() as u64)
                    | (u64::from(tl.loaded) << 40)
                    | (u64::from(tl.stick_to_bottom) << 41)
                    | (u64::from(tl.to_end) << 42)
                    | (u64::from(tl.restoring.is_some()) << 43)
                    | (u64::from(tl.is_fetching_older()) << 44)
                    | (u64::from(tl.error.is_some()) << 45),
            );
            if let Some(last) = tl.rows.last() {
                h = hash_u64(h, last.id);
                let tail_len = match &last.kind {
                    TimelineRowKind::User { text, images, .. } => {
                        text.len() ^ (images.len() << 24)
                    }
                    TimelineRowKind::Assistant { md, .. } => md.source.len(),
                    TimelineRowKind::Reasoning { md, .. } => md.source.len(),
                    TimelineRowKind::ToolCall { status, .. } => status.len(),
                    _ => 0,
                };
                h = hash_u64(h, tail_len as u64);
            }
        }
    }

    // Relative-time bucket (1s) + Resources revisions & view state
    h = hash_u64(h, state.frame_now_secs as u64);
    h = hash_u64(h, state.processes.revision);
    h = hash_u64(h, state.fs_stats.revision);
    if state.active_view == ActiveView::Processes {
        h = hash_u64(h, state.process_page.state_hash());
        h = hash_u64(h, state.scratch.revision);
        h = hash_u64(h, state.agent_data.revision);
        h = hash_u64(h, state.folder_sizes.left() as u64);
        h = hash_u64(h, state.units.list().map_or(u64::MAX, |u| u.len() as u64));
    }
    h
}

/// Whether the Resources view is currently settled (no active loading spinner or modal) and
/// therefore eligible for zero-copy retained primitive replay.
fn processes_view_cache_eligible(state: &AppState) -> bool {
    if state.active_view != ActiveView::Processes {
        return true;
    }
    if state.process_page.has_prompt()
        || state.process_page.is_database_open()
        || !state.has_resources_view()
        || state.processes.snapshot.cores == 0
    {
        return false;
    }
    use crate::ui::processes::ProcessView;
    match state.process_page.view() {
        ProcessView::Running | ProcessView::AutoOptimize => true,
        ProcessView::Folders => state.folder_sizes.left() == 0,
        ProcessView::Filesystem => {
            state.fs_stats.snapshot.sampled_secs > 0
                && !state.fs_stats.is_pruning()
                && state.fs_stats.gc_running_repo().is_none()
        }
        ProcessView::Units => state.units.list().is_some(),
        ProcessView::Scratch => state
            .scratch
            .listing()
            .is_some_and(|l| l.progress == crate::scratch::Progress::Idle),
        ProcessView::AgentData => state
            .agent_data
            .listing()
            .is_some_and(|l| l.progress == crate::agent_data::Progress::Idle),
        ProcessView::Suggestions => {
            state.units.list().is_some()
                && state.folder_sizes.left() == 0
                && state
                    .agent_data
                    .listing()
                    .is_some_and(|l| l.progress == crate::agent_data::Progress::Idle)
                && state
                    .scratch
                    .listing()
                    .is_some_and(|l| l.progress == crate::scratch::Progress::Idle)
        }
    }
}

/// Checks whether this frame can replay or bake the retained cache.
pub fn check_cache_eligibility(
    ctx: &egui::Context,
    state: &AppState,
    snap: FrameInputSnapshot,
    had_state_updates: bool,
) -> bool {
    if crate::motion::is_moving()
        || !snap.input_eligible
        || had_state_updates
        || state.toast.is_some()
        || state.command_center.open
        || state.add_project.open
        || state.yolo_mode
        || state.yolo_confirm_open
        || !state.drop_workspace_confirm.is_empty()
        || state.is_asking()
        || state.vibe.active
        || state.next_look.is_some()
        || state.vibe.is_exiting()
        || state.vibe.is_transitioning()
        || (state.vibe.shows_dock_orb() && crate::motion::effect(crate::motion::Effect::AmbientMotion))
        || state.dictation.is_active()
        || state.find.open
        || state.focus_composer
        || state.cursor_to_end
        || state.restart_requested
        || state.wayland_dnd_hovering
        || state.wayland_dnd_rx.as_ref().is_some_and(|rx| !rx.is_empty())
        || state.scrolling.is_active()
        || state.active_view == ActiveView::Skills
        || state.active_view == ActiveView::Terminal
        || state.quick_terminal.is_visible()
        || state.active_view == ActiveView::Browser
        || state.active_view == ActiveView::Cua
        || (state.active_view == ActiveView::Conversation && state.is_split_showing_non_agent())
        || !processes_view_cache_eligible(state)
        || state.active_view == ActiveView::AgentGraph
        || state.active_view == ActiveView::Arena
        || state.active_view == ActiveView::Spydr
        || state.active_view == ActiveView::Settings
        || matches!(state.active_view, ActiveView::Statistics | ActiveView::Map | ActiveView::Sweep)
        || state.switcher.is_some()
        || state.active_view == ActiveView::AotPlugin
        || state.show_right_explorer
    {
        return false;
    }

    // Reject if any widget has keyboard focus (cursor blink / typing) or popup is open.
    if ctx.memory(|m| m.focused().is_some()) || egui::Popup::is_any_open(ctx) {
        return false;
    }

    // Reject if any overlay is open (AccessKit is checked at bake/full-frame time to avoid a
    // per-frame write lock on `egui::Context`).
    if crate::ui::stroll::is_open(ctx)
        || crate::ui::completions::is_open(ctx)
        || crate::media::is_lightbox_open(ctx)
        || crate::mermaid::is_fullscreen_open(ctx)
        || crate::plugin_aot::is_dialog_open(ctx)
    {
        return false;
    }

    true
}

/// Attempts to replay the cached retained frame.
/// Returns `Some(has_any_running)` if the frame was fully replayed (including HUD).
pub fn try_replay(
    ui: &mut Ui,
    state: &mut AppState,
    snap: FrameInputSnapshot,
    had_state_updates: bool,
) -> Option<bool> {
    if !*REPLAY {
        return None;
    }
    let ctx = ui.ctx();
    let (baked_ctx_uid, baked_atlas_bits) = match state.render_cache.baked.as_ref() {
        Some(b) => (b.ctx_uid, b.atlas_bits),
        None => return None,
    };

    if !ctx.can_reuse_font_atlas(baked_atlas_bits) {
        state.render_cache.clear_retained_frames();
        return None;
    }
    if !check_cache_eligibility(ctx, state, snap, had_state_updates) {
        return None;
    }

    let key = compute_frame_key(
        baked_ctx_uid,
        snap.screen_rect,
        snap.ppp_bits,
        baked_atlas_bits,
        state,
    );
    let anim_time = state.anim_time();
    let show_hud = state.frame_stats.show_hud;
    let palette = state.palette;
    let (ema_us, fps) = state.frame_stats.hud;

    let baked = state.render_cache.baked.as_mut()?;
    if baked.key != key {
        state.render_cache.baked = None;
        state.render_cache.settled_key = None;
        return None;
    }

    // Order-independent hash of all interactive rects containing `pointer_pos`, so that entering or
    // leaving any nested or overlapping one invalidates immediately.
    let hover_hash = hover_targets_hash(&baked.hover_targets, snap.pointer_pos);
    if hover_hash != baked.last_hover_hash {
        state.render_cache.baked = None;
        state.render_cache.settled_key = None;
        return None;
    }
    // A moving pointer cannot trigger tooltips. Resting over a widget with a tooltip invalidates
    // before egui's tooltip delay, so that the tooltip opens on time.
    if snap.pointer_pos != baked.last_pointer_pos {
        if snap
            .pointer_pos
            .is_some_and(|pos| baked.scrub_targets.iter().any(|r| r.contains(pos)))
            || baked
                .last_pointer_pos
                .is_some_and(|pos| baked.scrub_targets.iter().any(|r| r.contains(pos)))
        {
            state.render_cache.baked = None;
            state.render_cache.settled_key = None;
            return None;
        }
        baked.last_pointer_pos = snap.pointer_pos;
        baked.last_move_time = snap.now_time;
    } else if hover_hash != 0
        && snap.now_time - baked.last_move_time >= 0.20
        && snap
            .pointer_pos
            .is_some_and(|pos| baked.tooltip_targets.iter().any(|r| r.contains(pos)))
    {
        state.render_cache.baked = None;
        state.render_cache.settled_key = None;
        return None;
    }

    // Build fast pre-baked HUD mesh if HUD is enabled. Its popup needs a full frame.
    let hud_shape = if show_hud {
        let (rect, sh) = crate::ui::frame_stats::build_fast_hud_shape(
            ctx,
            palette,
            ema_us,
            fps,
            snap.screen_rect,
            snap.ppp_bits,
            baked_atlas_bits,
        );
        if snap.pointer_pos.is_some_and(|pos| rect.contains(pos)) {
            state.render_cache.baked = None;
            state.render_cache.settled_key = None;
            return None;
        }
        Some(sh)
    } else {
        None
    };

    // Cache hit.
    // 1. Disable vertex-scan culling in epaint: the baked meshes are already exact-clipped.
    if !state.render_cache.replayed_last {
        ctx.tessellation_options_mut(|o| o.coarse_tessellation_culling = false);
        state.render_cache.replayed_last = true;
    }

    let baked = state.render_cache.baked.as_mut()?;
    let has_any_running = baked.has_any_running;
    let cursor_icon = baked.cursor_icon;

    // Preserve cursor icon over links/handles/text fields.
    if cursor_icon != egui::CursorIcon::Default {
        ctx.set_cursor_icon(cursor_icon);
    }

    // 2. Register only the clickable widget under the pointer (if any), so that clicks and
    // right-clicks hit at O(1) cost. `prepare_full_frame` bridges clicks without a prior
    // PointerMoved.
    if let Some(pos) = snap.pointer_pos
        && let Some(w) = baked.click_widgets.iter().rev().find(|w| w.rect.contains(pos))
    {
        let _ = ui.interact(w.rect, w.id, w.sense);
    }

    // 3. Update the spinner and shimmer meshes in place (`Arc::make_mut` does not allocate, as the
    // previous frame's shapes were consumed and strong_count is 1) and emit static, dynamic and HUD
    // meshes in one `ctx.graphics_mut` lock.
    let feather = 1.0 / baked.ppp.max(1.0);
    if !baked.spinner_groups.is_empty() {
        let dirs = spinner_dirs(anim_time);
        for grp in &mut baked.spinner_groups {
            let mesh = Arc::make_mut(&mut grp.mesh);
            update_spinner_positions_in_place(mesh, &grp.slots, &dirs, feather);
        }
    }
    for sh in &mut baked.shimmers {
        let mesh = Arc::make_mut(&mut sh.mesh);
        update_shimmer_colors_in_place(mesh, sh.pos.x, sh.width, sh.base, &sh.lut, anim_time);
    }
    if let Some(baked) = &mut baked.light {
        baked.light.advance(Arc::make_mut(&mut baked.mesh), anim_time);
    }

    let layer = LayerId::background();
    let hud_layer = hud_layer_id();
    ctx.graphics_mut(|g| {
        let pl = g.entry(layer);
        for (clip, shape) in &baked.static_meshes {
            pl.add(*clip, shape.clone());
        }
        for grp in &baked.spinner_groups {
            pl.add(grp.clip_rect, Shape::Mesh(Arc::clone(&grp.mesh)));
        }
        for sh in &baked.shimmers {
            pl.add(sh.clip_rect, Shape::Mesh(Arc::clone(&sh.mesh)));
        }
        if let Some(light) = &baked.light {
            pl.add(light.clip_rect, Shape::Mesh(Arc::clone(&light.mesh)));
        }
        if let Some(hud) = hud_shape {
            g.entry(hud_layer).add(snap.screen_rect, hud);
        }
    });

    Some(has_any_running)
}

/// Restores `coarse_tessellation_culling = true` for a full uncached frame, and bridges clicks that
/// arrive right after a replayed frame without a prior PointerMoved.
pub fn prepare_full_frame(ctx: &egui::Context, state: &mut AppState, snap: FrameInputSnapshot) {
    let was_replayed = state.render_cache.replayed_last;
    if was_replayed {
        ctx.tessellation_options_mut(|o| o.coarse_tessellation_culling = true);
        state.render_cache.replayed_last = false;
    }

    // If a primary press arrives directly after a replayed frame where `prev_pass.widgets`
    // didn't contain the target widget (no prior PointerMoved), remember the hit widget so
    // the matching release delivers a native click via `AccessKitActionRequest(Action::Click)`.
    if was_replayed
        && let Some(press_pos) = snap.primary_press_pos
        && ctx.interaction_snapshot(|i| i.hovered.is_empty())
        && let Some(baked) = state.render_cache.baked.as_ref()
        && let Some(w) = baked
            .click_widgets
            .iter()
            .rev()
            .find(|w| w.rect.contains(press_pos))
    {
        state.render_cache.pending_synthetic_click = Some((w.id, press_pos));
    }

    if let Some((target_id, press_pos)) = state.render_cache.pending_synthetic_click {
        if let Some(release_pos) = snap.primary_release_pos {
            state.render_cache.pending_synthetic_click = None;
            let max_dist = ctx.options(|o| o.input_options.max_click_dist);
            if (release_pos - press_pos).length() <= max_dist
                && ctx.interaction_snapshot(|i| i.clicked.is_none())
            {
                ctx.input_mut(|i| {
                    i.events.push(egui::Event::AccessKitActionRequest(
                        egui::accesskit::ActionRequest {
                            action: egui::accesskit::Action::Click,
                            target_tree: egui::accesskit::TreeId::ROOT,
                            target_node: target_id.accesskit_id(),
                            data: None,
                        },
                    ));
                });
            }
        } else if !was_replayed && ctx.input(|i| !i.pointer.primary_down()) {
            state.render_cache.pending_synthetic_click = None;
        }
    }
}

/// Called after a full immediate-mode frame finishes; settles on frame 1 and bakes on frame 2.
#[allow(clippy::too_many_arguments)]
pub fn finish_full_frame(
    ctx: &egui::Context,
    state: &mut AppState,
    key: u64,
    ctx_uid: u64,
    screen_rect: Rect,
    ppp: f32,
    atlas_bits: u32,
    pointer_pos: Option<Pos2>,
    eligible: bool,
) {
    let recording = take_recording();
    // Do not bake if the previous pass requested an immediate repaint (e.g. scrollbar fade or
    // smooth scroll animation), if AccessKit is enabled, or if this pass will be discarded.
    if !eligible
        || ctx.will_discard()
        || ctx.requested_repaint_last_pass()
        || ctx.accesskit_node_builder(Id::NULL, |_| ()).is_some()
    {
        state.render_cache.settled_key = None;
        state.render_cache.baked = None;
        state.render_cache.retained = None;
        return;
    }

    // Count total shapes to confirm layout has settled between 2 consecutive frames.
    let layers = ordered_layers(ctx);
    let shape_count: usize = ctx.graphics(|g| {
        layers
            .iter()
            .filter_map(|l| g.get(*l))
            .map(|pl| pl.all_entries().len())
            .sum()
    });

    let Some(rec) = recording else {
        // First settled frame with this key: the next identical frame records and bakes.
        state.render_cache.settled_key = Some((key, shape_count));
        return;
    };

    if rec.has_unbaked_anim {
        state.render_cache.settled_key = None;
        return;
    }

    // Confirm layout didn't shift between settle frame and bake frame.
    if state.render_cache.settled_key != Some((key, shape_count)) {
        state.render_cache.settled_key = Some((key, shape_count));
        return;
    }

    // Extract all static ClippedShapes in exact paint order, skipping HUD layer & dynamic arcs/shimmers.
    let hud_layer = hud_layer_id();
    let mut static_shapes: Vec<ClippedShape> = Vec::with_capacity(shape_count);
    // Read before `ctx.graphics`: a context call inside its closure deadlocks.
    let mut has_non_identity_transform = layers.iter().any(|&layer_id| {
        layer_id != hud_layer
            && ctx
                .layer_transform_to_global(layer_id)
                .is_some_and(|t| t != egui::emath::TSTransform::IDENTITY)
    });
    ctx.graphics(|g| {
        for &layer_id in &layers {
            if layer_id == hud_layer {
                continue;
            }
            let Some(pl) = g.get(layer_id) else {
                continue;
            };
            for (idx, cs) in pl.all_entries().enumerate() {
                if rec
                    .excluded
                    .iter()
                    .any(|e| e.layer == layer_id && e.idx == idx)
                {
                    continue;
                }
                if matches!(cs.shape, Shape::Callback(_)) {
                    has_non_identity_transform = true;
                    return;
                }
                static_shapes.push(cs.clone());
            }
        }
    });

    if has_non_identity_transform || static_shapes.is_empty() {
        return;
    }

    // Tessellate the static shapes once with egui's exact tessellator.
    let prims = ctx.tessellate(static_shapes, ppp);
    let static_meshes = batch_primitives(prims, screen_rect);
    if static_meshes.is_empty() {
        return;
    }

    // Tessellate the shimmer texts once, so that cached frames only recolor their vertices.
    let mut shimmers = Vec::with_capacity(rec.shimmers.len());
    for sh in rec.shimmers {
        let shape = Shape::Text(egui::epaint::TextShape::new(sh.pos, sh.galley, sh.base));
        let mut s_prims = ctx.tessellate(vec![ClippedShape::new(sh.clip_rect, shape)], ppp);
        if let Some(ClippedPrimitive {
            primitive: Primitive::Mesh(mesh),
            ..
        }) = s_prims.pop()
        {
            let (clipped, bounds) = clip_mesh_to_rect(&mesh, sh.clip_rect.intersect(screen_rect));
            if !clipped.is_empty() && bounds.is_positive() {
                let width = (bounds.max.x - sh.pos.x).max(1.0);
                let tight_clip = bounds.expand(2.0).intersect(screen_rect);
                shimmers.push(BakedShimmer {
                    clip_rect: tight_clip,
                    pos: sh.pos,
                    width,
                    base: sh.base,
                    lut: build_shimmer_lut(sh.base, sh.bright),
                    mesh: Arc::new(clipped),
                });
            }
        }
    }

    // Group spinners by clip rect and pre-allocate their indexed meshes once.
    let anim_time = state.anim_time();
    let feather = 1.0 / ppp.max(1.0);
    let mut spinner_groups: Vec<BakedSpinnerGroup> = Vec::new();
    for slot in rec.spinners {
        let clip = slot.clip_rect.intersect(screen_rect);
        let r = slot.radius + 1.5 + feather;
        let spin_box = Rect::from_center_size(slot.center, Vec2::splat(r * 2.0));
        if !clip.intersects(spin_box) {
            continue;
        }
        // If strictly inside clip_rect, use tight bounding box so epaint never merges into static_meshes.
        let group_clip = if clip.contains_rect(spin_box) {
            spin_box.expand(2.0).intersect(screen_rect)
        } else {
            clip
        };
        if let Some(grp) = spinner_groups.iter_mut().find(|g| g.clip_rect == group_clip) {
            grp.slots.push(slot);
        } else {
            spinner_groups.push(BakedSpinnerGroup {
                clip_rect: group_clip,
                slots: vec![slot],
                mesh: Arc::new(Mesh::default()),
            });
        }
    }
    for grp in &mut spinner_groups {
        grp.mesh = Arc::new(build_spinner_group_mesh(&grp.slots, anim_time, feather));
    }

    let light = rec.light.map(|(clip, light)| BakedLight {
        clip_rect: clip.intersect(light.bounds()).intersect(screen_rect),
        light,
        mesh: Arc::new(light.mesh(anim_time)),
    });

    // Deduplicate recorded clickable widgets (keep last rect per Id) clipped to screen.
    let mut click_widgets: Vec<RecordedWidget> = Vec::with_capacity(rec.widgets.len());
    for w in rec.widgets {
        if !screen_rect.intersects(w.rect) {
            continue;
        }
        if let Some(existing) = click_widgets.iter_mut().find(|e| e.id == w.id) {
            *existing = w;
        } else {
            click_widgets.push(w);
        }
    }

    // Hover targets: union of all recorded interactive widgets + egui's interactive_rects_last_pass
    // (covers panel resize handles, scrollbars, HUD counter, etc.).
    let mut hover_targets: Vec<Rect> = ctx.interactive_rects_last_pass();
    for w in &click_widgets {
        hover_targets.push(w.rect);
    }
    let mut tooltip_targets = rec.tooltip_rects;
    let scrub_targets = rec.scrub_rects;
    // Always include the bottom-right HUD corner, so that hovering the FPS counter opens its popup
    // immediately.
    if state.frame_stats.show_hud {
        let hud_zone = Rect::from_min_max(
            Pos2::new(screen_rect.right() - 220.0, screen_rect.bottom() - 40.0),
            screen_rect.max,
        );
        hover_targets.push(hud_zone);
        tooltip_targets.push(hud_zone);
    }

    // Do not bake while the pointer rests over a widget with a tooltip, so that the tooltip opens
    // at egui's exact hover delay.
    if pointer_pos.is_some_and(|pos| tooltip_targets.iter().any(|r| r.contains(pos))) {
        return;
    }
    let last_hover_hash = hover_targets_hash(&hover_targets, pointer_pos);
    let now_time = ctx.input(|i| i.time);
    let cursor_icon = ctx.output(|o| o.cursor_icon);
    let has_any_running = state.has_any_running_agent()
        || !spinner_groups.is_empty()
        || !shimmers.is_empty()
        || light.is_some();

    state.render_cache.baked = Some(BakedFrame {
        key,
        screen_rect,
        ppp,
        atlas_bits,
        ctx_uid,
        cursor_icon,
        has_any_running,
        static_meshes,
        spinner_groups,
        shimmers,
        light,
        click_widgets,
        hover_targets,
        tooltip_targets,
        scrub_targets,
        last_hover_hash,
        last_pointer_pos: pointer_pos,
        last_move_time: now_time,
    });
    state.render_cache.baked_gen = state.render_cache.baked_gen.wrapping_add(1);
}

/// Preserve clip boundaries and draw order when replaying triangles through egui.
pub(crate) fn mesh_shapes(primitives: Vec<ClippedPrimitive>) -> impl Iterator<Item = ClippedShape> {
    primitives.into_iter().filter_map(|p| match p.primitive {
        Primitive::Mesh(mesh) => Some(ClippedShape::new(p.clip_rect, Shape::mesh(mesh))),
        Primitive::Callback(_) | Primitive::Clear(_) => None,
    })
}

/// The frame drawn so far as finished triangles, each clipped to where it shows.
pub fn picture(ctx: &egui::Context, screen: Rect) -> Vec<(Rect, Shape)> {
    let primitives = picture_primitives(ctx);
    #[cfg(feature = "bench")]
    {
        use crate::bench::render::{CurtainPhase, profile_curtain};
        profile_curtain(CurtainPhase::Batch, || batch_primitives(primitives, screen))
    }
    #[cfg(not(feature = "bench"))]
    batch_primitives(primitives, screen)
}

pub(crate) fn picture_primitives(ctx: &egui::Context) -> Vec<ClippedPrimitive> {
    let layers = ordered_layers(ctx);
    let shapes = ctx.graphics(|g| {
        let lists = layers.iter().filter_map(|layer| g.get(*layer));
        lists.flat_map(|list| list.all_entries().cloned()).collect()
    });
    ctx.tessellate(shapes, ctx.pixels_per_point())
}

/// Renders one complete frame (`layout + paint + tessellate`) into GPU-ready `&[ClippedPrimitive]`.
///
/// When `HEXU_UI_REPLAY` is enabled and no input, state or hover change requires layout, it bypasses
/// `egui::Context::run_ui` and the vertex copies of `ctx.tessellate`: static meshes stay in place
/// (O(1), zero copy) while spinners, shimmer text, and the FPS HUD update in place.
pub fn render_frame<'a>(
    ctx: &egui::Context,
    raw_input: egui::RawInput,
    state: &'a mut AppState,
) -> RenderedFrame<'a> {
    if *REPLAY && try_retained_frame_in_place(ctx, &raw_input, state) {
        let ret = state.render_cache.retained.as_ref().unwrap();
        return RenderedFrame {
            primitives: &ret.primitives,
            textures_delta: egui::TexturesDelta::default(),
            pixels_per_point: ret.ppp,
            cursor_icon: ret.cursor_icon,
            has_any_running: ret.has_any_running,
            retained_hit: true,
        };
    }

    // Full path: run `egui` and `tessellate`, then materialize retained primitives if a fresh bake
    // just completed.
    let mut out = ctx.run_ui(raw_input, |ui| crate::ui::render_app(ui, state));
    let shapes = std::mem::take(&mut out.shapes);
    let prims = ctx.tessellate(shapes, out.pixels_per_point);
    state.render_cache.last_full_prims = prims;

    if *REPLAY && state.render_cache.baked_gen != state.render_cache.retained_gen {
        materialize_retained_primitives(ctx, state);
        state.render_cache.retained_gen = state.render_cache.baked_gen;
    } else if state.render_cache.baked.is_none() {
        state.render_cache.retained = None;
    }

    RenderedFrame {
        primitives: &state.render_cache.last_full_prims,
        textures_delta: out.textures_delta,
        pixels_per_point: out.pixels_per_point,
        cursor_icon: out.platform_output.cursor_icon,
        has_any_running: state.has_any_running_agent(),
        retained_hit: false,
    }
}

/// Fast path of `render_frame` without allocations: changes spinner, shimmer, and HUD
/// primitives in place and leaves static meshes untouched.
fn try_retained_frame_in_place(
    ctx: &egui::Context,
    raw_input: &egui::RawInput,
    state: &mut AppState,
) -> bool {
    let frame_start = crate::time::Instant::now();
    let Some(ret_ref) = state.render_cache.retained.as_ref() else {
        return false;
    };

    if !ctx.can_reuse_font_atlas(ret_ref.atlas_bits) {
        state.render_cache.clear_retained_frames();
        return false;
    }
    if state.mono_font.has_ready_update() {
        return false;
    }

    // 1. Validate raw_input.
    if let Some(sr) = raw_input.screen_rect
        && sr != ret_ref.screen_rect
    {
        return false;
    }
    if !raw_input.hovered_files.is_empty() || !raw_input.dropped_files.is_empty() {
        return false;
    }
    if let Some(vp) = raw_input.viewports.get(&raw_input.viewport_id)
        && let Some(nppp) = vp.native_pixels_per_point
        && nppp.to_bits() != ret_ref.ppp_bits
    {
        return false;
    }

    let mut pointer_pos = ret_ref.last_pointer_pos;
    for ev in &raw_input.events {
        match ev {
            egui::Event::PointerMoved(p) => pointer_pos = Some(*p),
            _ => return false,
        }
    }

    // 2. Validate AppState eligibility with zero egui::Context locks.
    if crate::motion::is_moving()
        || state.scrolling.is_active()
        || state.client.as_ref().is_some_and(|c| !c.event_rx.is_empty())
        || state.toast.is_some()
        || state.command_center.open
        || state.add_project.open
        || state.yolo_mode
        || state.yolo_confirm_open
        || !state.drop_workspace_confirm.is_empty()
        || state.is_asking()
        || state.vibe.active
        || state.next_look.is_some()
        || state.vibe.is_exiting()
        || state.vibe.is_transitioning()
        || (state.vibe.shows_dock_orb() && crate::motion::effect(crate::motion::Effect::AmbientMotion))
        || state.dictation.is_active()
        || state.find.open
        || state.focus_composer
        || state.cursor_to_end
        || state.restart_requested
        || state.wayland_dnd_hovering
        || state.wayland_dnd_rx.as_ref().is_some_and(|rx| !rx.is_empty())
        || state.active_view == ActiveView::Skills
        || !processes_view_cache_eligible(state)
        || state.active_view == ActiveView::AgentGraph
        || state.active_view == ActiveView::Arena
        || state.active_view == ActiveView::Spydr
        || state.active_view == ActiveView::Settings
        || matches!(state.active_view, ActiveView::Statistics | ActiveView::Map | ActiveView::Sweep)
        || state.switcher.is_some()
        || state.active_view == ActiveView::AotPlugin
        || state.show_right_explorer
        || state.theme == crate::theme::ThemeKind::Auto
        || state.config.experimental_aot_plugins
        || state.processes.has_pending()
        || state.fs_stats.has_pending()
    {
        return false;
    }

    // Advance 1-second timestamp bucket using the single `frame_start` clock read (zero extra syscalls).
    let elapsed = frame_start.saturating_duration_since(state.start_instant);
    let elapsed_secs = elapsed.as_secs();
    if elapsed_secs != ret_ref.last_elapsed_secs {
        state.frame_now_secs = jiff::Timestamp::now().as_second();
    }

    let key = compute_frame_key(
        ret_ref.ctx_uid,
        ret_ref.screen_rect,
        ret_ref.ppp_bits,
        ret_ref.atlas_bits,
        state,
    );
    if key != ret_ref.key {
        state.render_cache.retained = None;
        state.render_cache.baked = None;
        state.render_cache.settled_key = None;
        return false;
    }

    // 3. Validate pointer hover transitions & tooltip rest time.
    let anim_time = elapsed.as_secs_f64();
    let now_time = raw_input.time.unwrap_or(anim_time);
    let show_hud = state.frame_stats.show_hud;
    let palette = state.palette;
    let (ema_us, fps) = state.frame_stats.hud;

    let ret = state.render_cache.retained.as_mut().unwrap();
    let hover_hash = hover_targets_hash(&ret.hover_targets, pointer_pos);
    if hover_hash != ret.last_hover_hash {
        state.render_cache.retained = None;
        state.render_cache.baked = None;
        state.render_cache.settled_key = None;
        return false;
    }
    if pointer_pos != ret.last_pointer_pos {
        if pointer_pos
            .is_some_and(|pos| ret.scrub_targets.iter().any(|r| r.contains(pos)))
            || ret
                .last_pointer_pos
                .is_some_and(|pos| ret.scrub_targets.iter().any(|r| r.contains(pos)))
        {
            state.render_cache.retained = None;
            state.render_cache.baked = None;
            state.render_cache.settled_key = None;
            return false;
        }
        ret.last_pointer_pos = pointer_pos;
        ret.last_move_time = now_time;
    } else if hover_hash != 0
        && now_time - ret.last_move_time >= 0.20
        && pointer_pos.is_some_and(|pos| ret.tooltip_targets.iter().any(|r| r.contains(pos)))
    {
        state.render_cache.retained = None;
        state.render_cache.baked = None;
        state.render_cache.settled_key = None;
        return false;
    }

    // 4. Update the live parts in place, without allocations or static mesh copies.
    let feather = 1.0 / ret.ppp.max(1.0);
    if !ret.spinner_slots.is_empty() {
        let dirs = spinner_dirs(anim_time);
        for (prim_idx, slots) in &ret.spinner_slots {
            if let Some(ClippedPrimitive {
                primitive: Primitive::Mesh(mesh),
                ..
            }) = ret.primitives.get_mut(*prim_idx)
            {
                update_spinner_positions_in_place(mesh, slots, &dirs, feather);
            }
        }
    }
    for (prim_idx, pos_x, width, base, lut) in &ret.shimmer_slots {
        if let Some(ClippedPrimitive {
            primitive: Primitive::Mesh(mesh),
            ..
        }) = ret.primitives.get_mut(*prim_idx)
        {
            update_shimmer_colors_in_place(mesh, *pos_x, *width, *base, lut, anim_time);
        }
    }
    if let Some((prim_idx, light)) = &ret.light_slot
        && let Some(ClippedPrimitive {
            primitive: Primitive::Mesh(mesh),
            ..
        }) = ret.primitives.get_mut(*prim_idx)
    {
        light.advance(mesh, anim_time);
    }
    if show_hud && let Some(hud_idx) = ret.hud_slot_idx {
        let display_key = crate::ui::frame_stats::hud_display_key(ema_us, fps);
        let rect = if ret.hud_patch.display_key == display_key && ret.hud_patch.pill_rect.is_positive() {
            ret.hud_patch.pill_rect
        } else if let Some(ClippedPrimitive {
            primitive: Primitive::Mesh(hud_mesh),
            ..
        }) = ret.primitives.get_mut(hud_idx)
        {
            crate::ui::frame_stats::update_hud_mesh_in_place(
                ctx,
                palette,
                ema_us,
                fps,
                ret.screen_rect,
                ret.ppp_bits,
                ret.atlas_bits,
                &mut ret.hud_patch,
                hud_mesh,
            )
        } else {
            ret.hud_patch.pill_rect
        };
        if pointer_pos.is_some_and(|pos| rect.contains(pos)) {
            state.render_cache.retained = None;
            state.render_cache.baked = None;
            state.render_cache.settled_key = None;
            return false;
        }
    }

    state.render_cache.replayed_last = true;
    state.frame_stats.record_pass(frame_start.elapsed(), true);
    true
}

/// Materializes `RetainedPrimitives` once from the freshly baked `BakedFrame`.
fn materialize_retained_primitives(ctx: &egui::Context, state: &mut AppState) {
    let Some(baked) = state.render_cache.baked.as_ref() else {
        state.render_cache.retained = None;
        return;
    };
    let mut primitives: Vec<ClippedPrimitive> =
        Vec::with_capacity(baked.static_meshes.len() + baked.spinner_groups.len() + baked.shimmers.len() + 1);
    for (clip, shape) in &baked.static_meshes {
        if let Shape::Mesh(arc_mesh) = shape {
            primitives.push(ClippedPrimitive {
                clip_rect: *clip,
                primitive: Primitive::Mesh((**arc_mesh).clone()),
            });
        }
    }
    let mut spinner_slots = Vec::with_capacity(baked.spinner_groups.len());
    for grp in &baked.spinner_groups {
        let idx = primitives.len();
        primitives.push(ClippedPrimitive {
            clip_rect: grp.clip_rect,
            primitive: Primitive::Mesh((*grp.mesh).clone()),
        });
        spinner_slots.push((idx, grp.slots.clone()));
    }
    let mut shimmer_slots = Vec::with_capacity(baked.shimmers.len());
    for sh in &baked.shimmers {
        let idx = primitives.len();
        primitives.push(ClippedPrimitive {
            clip_rect: sh.clip_rect,
            primitive: Primitive::Mesh((*sh.mesh).clone()),
        });
        shimmer_slots.push((idx, sh.pos.x, sh.width, sh.base, sh.lut.clone()));
    }
    let light_slot = baked.light.as_ref().map(|baked| {
        primitives.push(ClippedPrimitive {
            clip_rect: baked.clip_rect,
            primitive: Primitive::Mesh((*baked.mesh).clone()),
        });
        (primitives.len() - 1, baked.light)
    });
    let mut hud_patch = crate::ui::frame_stats::HudPatchState::default();
    let hud_slot_idx = if state.frame_stats.show_hud {
        let mut hud_mesh = Mesh::default();
        let _ = crate::ui::frame_stats::update_hud_mesh_in_place(
            ctx,
            state.palette,
            state.frame_stats.hud.0,
            state.frame_stats.hud.1,
            baked.screen_rect,
            baked.ppp.to_bits(),
            baked.atlas_bits,
            &mut hud_patch,
            &mut hud_mesh,
        );
        let idx = primitives.len();
        primitives.push(ClippedPrimitive {
            clip_rect: baked.screen_rect,
            primitive: Primitive::Mesh(hud_mesh),
        });
        Some(idx)
    } else {
        None
    };

    state.render_cache.retained = Some(RetainedPrimitives {
        key: baked.key,
        screen_rect: baked.screen_rect,
        ppp: baked.ppp,
        ppp_bits: baked.ppp.to_bits(),
        atlas_bits: baked.atlas_bits,
        ctx_uid: baked.ctx_uid,
        cursor_icon: baked.cursor_icon,
        has_any_running: baked.has_any_running,
        primitives,
        spinner_slots,
        shimmer_slots,
        light_slot,
        hud_slot_idx,
        hud_patch,
        hover_targets: baked.hover_targets.clone(),
        tooltip_targets: baked.tooltip_targets.clone(),
        scrub_targets: baked.scrub_targets.clone(),
        last_hover_hash: baked.last_hover_hash,
        last_pointer_pos: baked.last_pointer_pos,
        last_move_time: baked.last_move_time,
        last_elapsed_secs: state.start_instant.elapsed().as_secs(),
    });
}

/// True if the next full frame should record (the previous frame settled on the same key).
#[inline]
pub fn should_record_next(state: &AppState, key: u64) -> bool {
    *REPLAY
        && state
            .render_cache
            .settled_key
            .is_some_and(|(k, _)| k == key)
}

/// Frame replay is off unless `HEXU_UI_REPLAY` is set, until its frames are checked against full ones.
static REPLAY: std::sync::LazyLock<bool> =
    std::sync::LazyLock::new(|| std::env::var_os("HEXU_UI_REPLAY").is_some());

pub fn is_replay_enabled() -> bool {
    *REPLAY
}

fn ordered_layers(ctx: &egui::Context) -> Vec<LayerId> {
    let mut layers: Vec<LayerId> = ctx.memory(|m| m.layer_ids().collect());
    // Ensure background layer is included even if not in areas order
    let bg = LayerId::background();
    if !layers.contains(&bg) {
        layers.insert(0, bg);
    }
    layers.sort_by_key(|l| l.order);
    layers
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batching_skips_detail_scans_when_no_texture_boundaries_can_overlap() {
        let screen = Rect::from_min_max(Pos2::ZERO, Pos2::new(100.0, 100.0));
        let job = |texture, shift: f32| {
            let mut mesh = Mesh::with_texture(texture);
            let bounds = Rect::from_min_max(Pos2::new(10.0 + shift, 10.0), Pos2::new(40.0 + shift, 50.0));
            mesh.add_rect_with_uv(bounds, Rect::ZERO, Color32::WHITE);
            ClippedPrimitive { clip_rect: screen, primitive: Primitive::Mesh(mesh) }
        };
        let jobs = vec![job(TextureId::default(), 0.0), job(TextureId::default(), 20.0)];
        BATCH_DETAIL_SCANS.set(0);
        let fast = batch_primitives(jobs.clone(), screen);
        assert_eq!(BATCH_DETAIL_SCANS.take(), 0);
        let mut mixed = jobs;
        mixed.push(job(TextureId::Managed(1), 200.0));
        assert_eq!(batch_primitives(mixed, screen), fast);
        assert_eq!(BATCH_DETAIL_SCANS.take(), 2);
    }

    #[test]
    fn batching_keeps_the_buffers_of_a_mesh_inside_its_clip() {
        let screen = Rect::from_min_max(Pos2::ZERO, Pos2::new(100.0, 100.0));
        let bounds = Rect::from_min_max(Pos2::new(10.0, 20.0), Pos2::new(40.0, 50.0));
        let mut mesh = Mesh::default();
        mesh.add_colored_rect(bounds, Color32::WHITE);
        let vertices = mesh.vertices.as_ptr();
        let indices = mesh.indices.as_ptr();
        let picture = batch_primitives(vec![ClippedPrimitive { clip_rect: screen, primitive: Primitive::Mesh(mesh) }], screen);
        let [(clip, Shape::Mesh(mesh))] = picture.as_slice() else { panic!("expected one batch") };
        assert_eq!(*clip, screen);
        assert_eq!(mesh.calc_bounds(), bounds);
        assert_eq!(mesh.vertices.as_ptr(), vertices);
        assert_eq!(mesh.indices.as_ptr(), indices);
    }

    #[test]
    fn clip_mesh_preserves_inside_culls_outside_and_clips_straddling() {
        let mut mesh = Mesh::default();
        // Fully inside (10..30, 10..30)
        mesh.add_colored_rect(
            Rect::from_min_max(Pos2::new(10.0, 10.0), Pos2::new(30.0, 30.0)),
            Color32::RED,
        );
        // Fully outside (200..220, 200..220)
        mesh.add_colored_rect(
            Rect::from_min_max(Pos2::new(200.0, 200.0), Pos2::new(220.0, 220.0)),
            Color32::GREEN,
        );
        // Straddling right/bottom edge (80..120, 80..120) against clip (0..100, 0..100)
        mesh.add_colored_rect(
            Rect::from_min_max(Pos2::new(80.0, 80.0), Pos2::new(120.0, 120.0)),
            Color32::BLUE,
        );

        let clip = Rect::from_min_max(Pos2::ZERO, Pos2::new(100.0, 100.0));
        let (clipped, bounds) = clip_mesh_to_rect(&mesh, clip);
        assert!(clipped.is_valid());
        assert!(!clipped.is_empty());
        assert!(clip.contains_rect(bounds), "bounds {bounds:?} must fit in {clip:?}");
        for v in &clipped.vertices {
            assert!(
                v.pos.x >= clip.min.x - 1e-4
                    && v.pos.x <= clip.max.x + 1e-4
                    && v.pos.y >= clip.min.y - 1e-4
                    && v.pos.y <= clip.max.y + 1e-4,
                "vertex {:?} outside clip {clip:?}",
                v.pos
            );
        }
        // Outside green triangle must be completely dropped.
        assert!(clipped.vertices.iter().all(|v| v.color != Color32::GREEN));
    }

    #[test]
    fn batch_primitives_preserves_overlapping_z_order_and_merges_non_overlapping() {
        let screen = Rect::from_min_max(Pos2::ZERO, Pos2::new(500.0, 500.0));
        let make_rect = |r: Rect, tex: TextureId| {
            let mut m = Mesh::with_texture(tex);
            m.add_rect_with_uv(r, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
            ClippedPrimitive {
                clip_rect: screen,
                primitive: Primitive::Mesh(m),
            }
        };
        let t0 = TextureId::Managed(0);
        let t1 = TextureId::Managed(1);
        // Two non-overlapping rects of t0 separated by a non-overlapping icon of t1 -> merge into 2
        // batches.
        let prims = vec![
            make_rect(Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(50.0, 50.0)), t0),
            make_rect(Rect::from_min_max(Pos2::new(60.0, 0.0), Pos2::new(80.0, 20.0)), t1),
            make_rect(Rect::from_min_max(Pos2::new(100.0, 0.0), Pos2::new(150.0, 50.0)), t0),
        ];
        let merged = batch_primitives(prims, screen);
        assert_eq!(merged.len(), 2, "non-overlapping batches should merge to 2 draw calls");

        // Overlapping rect of t0 on top of t1 -> MUST NOT reorder (3 batches).
        let prims_overlap = vec![
            make_rect(Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(100.0, 100.0)), t0),
            make_rect(Rect::from_min_max(Pos2::new(20.0, 20.0), Pos2::new(40.0, 40.0)), t1),
            make_rect(Rect::from_min_max(Pos2::new(25.0, 25.0), Pos2::new(50.0, 50.0)), t0),
        ];
        let kept = batch_primitives(prims_overlap, screen);
        assert_eq!(kept.len(), 3, "overlapping different-texture batches must preserve Z-order");
    }

    #[test]
    fn clip_mesh_preserves_shared_vertex_indices() {
        let mut mesh = Mesh::default();
        // Two indexed quads: one inside, one straddling -> triggers the clipping loop.
        mesh.add_colored_rect(
            Rect::from_min_max(Pos2::new(10.0, 10.0), Pos2::new(30.0, 30.0)),
            Color32::RED,
        );
        mesh.add_colored_rect(
            Rect::from_min_max(Pos2::new(90.0, 10.0), Pos2::new(120.0, 30.0)),
            Color32::BLUE,
        );
        let clip = Rect::from_min_max(Pos2::ZERO, Pos2::new(100.0, 100.0));
        let (clipped, _) = clip_mesh_to_rect(&mesh, clip);
        assert!(clipped.is_valid());
        let red_verts = clipped
            .vertices
            .iter()
            .filter(|v| v.color == Color32::RED)
            .count();
        assert_eq!(red_verts, 4, "inside quad must keep 4 shared vertices, not 6");
    }

    #[test]
    fn hover_targets_hash_detects_nested_rect_transitions() {
        let outer = Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(200.0, 40.0));
        let inner = Rect::from_min_max(Pos2::new(10.0, 10.0), Pos2::new(30.0, 30.0));
        // Order: inner before outer (worst case for rposition)
        let targets = [inner, outer];
        let h_none = hover_targets_hash(&targets, None);
        let h_outer = hover_targets_hash(&targets, Some(Pos2::new(100.0, 20.0)));
        let h_both = hover_targets_hash(&targets, Some(Pos2::new(20.0, 20.0)));
        assert_ne!(h_none, h_outer);
        assert_ne!(h_outer, h_both);
    }

    #[test]
    fn frame_key_tracks_theme_scale_time_and_layout() {
        let tr = fastframe_text::detect();
        let mut state = AppState::new(
            "ws://127.0.0.1:6767/ws".into(),
            None,
            crate::theme::ThemeKind::HexuDark,
            tr,
            None,
            crate::config::AppConfig::default(),
        );
        let screen = Rect::from_min_max(Pos2::ZERO, Pos2::new(1280.0, 820.0));
        let k0 = compute_frame_key(1, screen, 1.0f32.to_bits(), 0, &state);
        // Scale change
        let k_scale = compute_frame_key(1, screen, 1.5f32.to_bits(), 0, &state);
        assert_ne!(k0, k_scale);
        // 1-second timestamp tick (relative times advance)
        state.frame_now_secs += 1;
        let k_time = compute_frame_key(1, screen, 1.0f32.to_bits(), 0, &state);
        assert_ne!(k0, k_time);
        state.frame_now_secs -= 1;
        // Theme change
        state.theme = crate::theme::ThemeKind::Light;
        let k_theme = compute_frame_key(1, screen, 1.0f32.to_bits(), 0, &state);
        assert_ne!(k0, k_theme);
        state.theme = crate::theme::ThemeKind::HexuDark;
        // The own look of a built-in theme, where a plugin's theme has the same surfaces
        let plain = state.palette;
        for own_look in [
            crate::theme::Palette { tokyo_night: true, ..plain },
            crate::theme::Palette { catppuccin: true, ..plain },
            crate::theme::Palette { gruvbox: true, ..plain },
            crate::theme::Palette { rose_pine: true, ..plain },
            crate::theme::Palette { high_contrast: true, ..plain },
            crate::theme::Palette { nextstep: true, ..plain },
            crate::theme::Palette { eink: true, ..plain },
        ] {
            state.palette = own_look;
            assert_ne!(k0, compute_frame_key(1, screen, 1.0f32.to_bits(), 0, &state));
        }
        state.palette = plain;
        // Sidebar resize
        state.left_sidebar_width += 10.0;
        let k_resize = compute_frame_key(1, screen, 1.0f32.to_bits(), 0, &state);
        assert_ne!(k0, k_resize);
        state.left_sidebar_width -= 10.0;
        // Pages of the sidebar that are turned off
        for id in ["hexu-ui-skills", "hexu-ui-schedules", "hexu-ui-agent-graph", "hexu-ui-agent-arena", "hexu-ui-resources", "hexu-ui-map", "hexu-ui-sweep", "hexu-ui-import-sessions", "hexu-ui-bug-reports"] {
            state.config.builtin_plugin_uis.set_builtin_for(id, false);
            assert_ne!(k0, compute_frame_key(1, screen, 1.0f32.to_bits(), 0, &state), "{id}");
            state.config.builtin_plugin_uis.set_builtin_for(id, true);
            assert_eq!(k0, compute_frame_key(1, screen, 1.0f32.to_bits(), 0, &state), "{id}");
        }
        // Sidebar edits invalidate replay even when the active page stays the same.
        state.config.sidebar.toggle_pin("hexu-ui-map");
        let pinned = compute_frame_key(1, screen, 1.0f32.to_bits(), 0, &state);
        assert_ne!(k0, pinned);
        state.config.sidebar.hidden_categories.insert(crate::config::ToolCategory::Views);
        assert_ne!(pinned, compute_frame_key(1, screen, 1.0f32.to_bits(), 0, &state));
        state.config.sidebar = Default::default();
        assert_eq!(k0, compute_frame_key(1, screen, 1.0f32.to_bits(), 0, &state));
        // Width of the user's messages
        state.config.user_bubble_percent += 5;
        let k_bubble = compute_frame_key(1, screen, 1.0f32.to_bits(), 0, &state);
        assert_ne!(k0, k_bubble);
    }

    #[test]
    fn dynamic_spinner_and_shimmer_animate_across_timestamps() {
        let slot = SpinnerSlot {
            clip_rect: Rect::from_min_max(Pos2::ZERO, Pos2::new(100.0, 100.0)),
            center: Pos2::new(50.0, 50.0),
            radius: 5.0,
            color: Color32::WHITE,
        };
        let mut m0 = build_spinner_group_mesh(&[slot], 0.0, 1.0);
        let pos0 = m0.vertices[1].pos;
        update_spinner_positions_in_place(&mut m0, &[slot], &spinner_dirs(0.25), 1.0);
        assert!(m0.is_valid());
        assert_ne!(pos0, m0.vertices[1].pos);

        let mut shimmer_mesh = Mesh::default();
        shimmer_mesh.add_colored_rect(
            Rect::from_min_max(Pos2::new(10.0, 10.0), Pos2::new(70.0, 24.0)),
            Color32::GRAY,
        );
        let base = Color32::from_rgb(100, 100, 100);
        let bright = Color32::WHITE;
        let lut = build_shimmer_lut(base, bright);
        update_shimmer_colors_in_place(&mut shimmer_mesh, 10.0, 60.0, base, &lut, 0.1);
        let c0: Vec<Color32> = shimmer_mesh.vertices.iter().map(|v| v.color).collect();
        update_shimmer_colors_in_place(&mut shimmer_mesh, 10.0, 60.0, base, &lut, 0.9);
        let c1: Vec<Color32> = shimmer_mesh.vertices.iter().map(|v| v.color).collect();
        assert!(shimmer_mesh.is_valid());
        assert_ne!(c0, c1);
    }

    #[test]
    fn focused_field_never_bakes_replay_cache() {
        let ctx = egui::Context::default();
        let tr = fastframe_text::detect();
        let state = AppState::new(
            "ws://127.0.0.1:6767/ws".into(),
            None,
            crate::theme::ThemeKind::HexuDark,
            tr,
            None,
            crate::config::AppConfig::default(),
        );
        let id = Id::unique("test_focused_input");
        ctx.memory_mut(|m| m.request_focus(id));
        let screen = Rect::from_min_max(Pos2::ZERO, Pos2::new(1280.0, 820.0));
        let input = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        let out = ctx.run_ui(input, |ui| {
            let _ = ui.interact(
                Rect::from_min_size(Pos2::new(10.0, 10.0), Vec2::new(100.0, 24.0)),
                id,
                Sense::click(),
            );
            let snap = snapshot_input(ui.ctx());
            assert!(!check_cache_eligibility(ui.ctx(), &state, snap, false));
        });
        out.drop_without_applying_deltas();
        assert!(!state.render_cache.is_baked());
    }

    fn make_test_ctx_and_state() -> (egui::Context, AppState) {
        let ctx = egui::Context::default();
        egui_extras::install_image_loaders(&ctx);
        fastframe_icons::install::<crate::icons::Icon>(&ctx);
        fastframe_icons::install::<crate::icons::FileIcon>(&ctx);
        let mut fonts = fastframe_fonts::FontSetup::default()
            .primary(fastframe_fonts::Primary::Inter)
            .system_fallbacks(false)
            .definitions();
        let tr = fastframe_text::detect();
        tr.apply_to(&mut fonts);
        ctx.set_fonts(fonts);
        crate::theme::apply_theme(&ctx, crate::theme::ThemeKind::HexuDark, &tr);
        let mut state = AppState::new(
            "ws://127.0.0.1:6767/ws".into(),
            None,
            crate::theme::ThemeKind::HexuDark,
            tr,
            None,
            crate::config::AppConfig::default(),
        );
        let snap = crate::protocol::AgentSnapshot {
            id: "agent-0".into(),
            provider: "claude".into(),
            cwd: "/home/user/projects/repo-0".into(),
            model: Some("claude-sonnet-4-5".into()),
            status: "running".into(),
            title: Some("Test running agent".into()),
            updated_at: Some("2026-12-27T02:50:00Z".into()),
            ..Default::default()
        };
        state
            .agents
            .insert(snap.id.clone(), crate::state::AgentEntry::from_snapshot(snap, None));
        state.rebuild_sorted_agents();
        state.select_agent("agent-0".into());
        if let Some(tl) = state.timelines.get_mut("agent-0") {
            tl.loaded = true;
            tl.push_item(
                crate::protocol::TimelineItem::UserMessage {
                    text: "Hello".into(),
                    message_id: None,
                    client_message_id: None,
                    images: Vec::new(),
                },
                "2026-12-27T02:50:00Z",
                None,
            );
        }
        (ctx, state)
    }

    #[test]
    fn replayed_frames_move_the_light_on_the_message_box() {
        let (ctx, mut state) = make_test_ctx_and_state();
        state.start_instant -= std::time::Duration::from_secs(60);
        let raw_input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 820.0))),
            ..Default::default()
        };
        for _ in 0..20 {
            let mut out = ctx.run_ui(raw_input.clone(), |ui| {
                begin_recording();
                crate::ui::render_app(ui, &mut state);
            });
            out.textures_delta.clear();
        }
        assert!(state.render_cache.baked.is_some(), "the frame bakes");
        materialize_retained_primitives(&ctx, &mut state);
        let light = |state: &AppState| -> Vec<Vertex> {
            let ret = state.render_cache.retained.as_ref().unwrap();
            let (at, _) = ret.light_slot.as_ref().expect("the agent works");
            match &ret.primitives[*at].primitive {
                Primitive::Mesh(mesh) => mesh.vertices.clone(),
                _ => Vec::new(),
            }
        };
        let before = light(&state);
        state.start_instant -= std::time::Duration::from_millis(100);
        assert!(try_retained_frame_in_place(&ctx, &raw_input, &mut state));
        let after = light(&state);
        assert!(before.iter().zip(&after).all(|(a, b)| a.color == b.color && a.pos != b.pos));

        let mut fonts = ctx.fonts(|fonts| fonts.definitions().clone());
        fonts.families.get_mut(&egui::FontFamily::Proportional).unwrap().reverse();
        ctx.set_fonts(fonts);
        assert!(!try_retained_frame_in_place(&ctx, &raw_input, &mut state));
        assert!(state.render_cache.retained.is_none());
        assert!(!state.render_cache.is_baked());
    }

    #[test]
    fn render_frame_retained_path_animates_and_invalidates_cleanly() {
        let (ctx, mut state) = make_test_ctx_and_state();
        let raw_input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 820.0))),
            ..Default::default()
        };

        // Always test the retained path directly regardless of HEXU_UI_REPLAY env var.
        for _ in 0..8 {
            let mut out = ctx.run_ui(raw_input.clone(), |ui| crate::ui::render_app(ui, &mut state));
            let shapes = std::mem::take(&mut out.shapes);
            let _ = ctx.tessellate(shapes, out.pixels_per_point);
            out.textures_delta.clear();
        }
        if state.render_cache.baked.is_none() {
            // When HEXU_UI_REPLAY is unset, force one record+bake cycle so this test always exercises
            // `materialize_retained_primitives` and `try_retained_frame_in_place`.
            let _ = ctx.run_ui(raw_input.clone(), |ui| {
                begin_recording();
                crate::ui::render_app(ui, &mut state);
            });
            let _ = ctx.run_ui(raw_input.clone(), |ui| {
                begin_recording();
                crate::ui::render_app(ui, &mut state);
            });
        }
        if state.render_cache.baked.is_some() {
            materialize_retained_primitives(&ctx, &mut state);
            assert!(try_retained_frame_in_place(&ctx, &raw_input, &mut state));
            let ret = state.render_cache.retained.as_ref().unwrap();
            assert!(!ret.primitives.is_empty());
            assert!(
                ret.primitives
                    .iter()
                    .all(|p| matches!(&p.primitive, Primitive::Mesh(m) if m.is_valid())),
                "all retained primitives must be valid meshes"
            );

            // Resize must invalidate immediately.
            let resized = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1024.0, 768.0))),
                ..Default::default()
            };
            assert!(!try_retained_frame_in_place(&ctx, &resized, &mut state));

            // Key press must invalidate immediately.
            let mut with_key = raw_input.clone();
            with_key.events.push(egui::Event::Key {
                key: egui::Key::K,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::CTRL,
            });
            assert!(!try_retained_frame_in_place(&ctx, &with_key, &mut state));

            // PointerButton click must invalidate immediately.
            let mut with_click = raw_input.clone();
            with_click.events.push(egui::Event::PointerButton {
                pos: Pos2::new(50.0, 50.0),
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            });
            assert!(!try_retained_frame_in_place(&ctx, &with_click, &mut state));

            // Theme change must invalidate immediately.
            state.theme = crate::theme::ThemeKind::Light;
            assert!(!try_retained_frame_in_place(&ctx, &raw_input, &mut state));
        }
    }

    #[test]
    fn winxp_frame_key_and_theme_switching_produce_distinct_valid_frames() {
        use crate::theme::{Palette, ThemeKind};
        let (ctx, mut state) = make_test_ctx_and_state();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 820.0));
        let raw_input = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        let themes = [
            ThemeKind::Light,
            ThemeKind::HexuDark,
            ThemeKind::VistaAero,
            ThemeKind::LiquidGlass,
            ThemeKind::Windows2000,
            ThemeKind::WinXp,
        ];
        let mut keys = Vec::new();
        for kind in themes {
            state.theme = kind;
            state.palette = Palette::for_theme(kind);
            crate::theme::apply_theme(&ctx, kind, &state.text_rendering);
            let mut out = ctx.run_ui(raw_input.clone(), |ui| crate::ui::render_app(ui, &mut state));
            let shapes = std::mem::take(&mut out.shapes);
            let prims = ctx.tessellate(shapes, out.pixels_per_point);
            assert!(!prims.is_empty(), "{kind:?} produced empty primitives");
            out.textures_delta.clear();
            let key = compute_frame_key(1, screen, 1.0_f32.to_bits(), 0, &state);
            keys.push((kind, key));
        }
        let xp_key = keys.iter().find(|(k, _)| *k == ThemeKind::WinXp).unwrap().1;
        for (kind, key) in &keys {
            if *kind != ThemeKind::WinXp {
                assert_ne!(xp_key, *key, "WinXp frame key must differ from {kind:?}");
            }
        }
        // Switch back from WinXp -> Light -> WinXp cleanly with zero panics or stale state.
        for kind in [ThemeKind::Light, ThemeKind::WinXp, ThemeKind::Windows2000, ThemeKind::WinXp] {
            state.theme = kind;
            state.palette = Palette::for_theme(kind);
            crate::theme::apply_theme(&ctx, kind, &state.text_rendering);
            let mut out = ctx.run_ui(raw_input.clone(), |ui| crate::ui::render_app(ui, &mut state));
            let shapes = std::mem::take(&mut out.shapes);
            let _ = ctx.tessellate(shapes, out.pixels_per_point);
            out.textures_delta.clear();
        }
    }
}
