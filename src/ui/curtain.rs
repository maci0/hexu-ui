//! A theme change that opens outward from the pointer. The new theme is live at once; the previous
//! frame stays around the growing opening, edged by a veil of accent light. After Zen Mode the previous
//! frame fades instead, in the pace of what else comes back.

use crate::motion;
use crate::render_cache::picture;
use crate::theme::Palette;
use egui::{
    Color32, CornerRadius, Direction, Id, LayerId, Order, Pos2, Rect, Shape, Stroke, StrokeKind,
    TextureHandle, TextureId, TextureOptions,
};
use std::cell::RefCell;
use std::sync::Arc;

mod snapshot;
#[cfg(feature = "bench")]
use crate::bench::render::{CurtainPhase, profile_curtain};

const TIME: f32 = 0.34;
/// Width of the light veil along each edge of the expanding aperture.
const GLOW: f32 = 44.0;

struct Curtain {
    /// The old frame as finished triangles.
    picture: Vec<(Rect, Shape)>,
    screen: Rect,
    glyphs: Glyphs,
    /// A copy of the glyph atlas, when the new theme starts another one.
    atlas: Option<TextureHandle>,
    snapshot: Option<snapshot::Snapshot>,
    #[cfg(feature = "bench")]
    retained: Option<crate::pane::RetainedPicture>,
    tried_acceleration: bool,
    origin: Pos2,
    /// It fades as a whole and has no opening.
    fades: bool,
    /// When it began to open.
    since: f64,
}

/// The glyph atlas that text in the picture points into. More glyphs may join it, but once it grows
/// or starts over the picture shows the wrong ones.
struct Glyphs {
    scale: f32,
    size: [usize; 2],
    atlas_generation: u32,
}

impl Glyphs {
    fn of(ctx: &egui::Context) -> Self {
        let scale = ctx.pixels_per_point();
        ctx.fonts(|f| Self {
            scale,
            size: f.font_image_resolution(),
            atlas_generation: f.font_atlas_generation(),
        })
    }

    fn still_holds(&self, now: &Self) -> bool {
        self.scale == now.scale && self.size == now.size && self.atlas_generation == now.atlas_generation
    }
}

thread_local! {
    static CURTAIN: RefCell<Option<Curtain>> = const { RefCell::new(None) };
}

/// A copy of the glyph atlas, if the style in effect from the next pass on starts another one.
fn old_atlas(ctx: &egui::Context) -> Option<TextureHandle> {
    let mut next = ctx.global_style().visuals.text_options;
    let image = ctx.fonts(|f| {
        next.max_texture_side = f.options().max_texture_side;
        (next != *f.options()).then(|| f.image())
    })?;
    if image.size[0] == 0 || image.size[1] == 0 {
        return None;
    }
    Some(ctx.load_texture("curtain_glyphs", image, TextureOptions::LINEAR))
}

/// Computes the expanding aperture window and the 4 disjoint outer strips covering `screen \ window`.
pub(crate) fn aperture_strips(screen: Rect, origin: Pos2, open: f32) -> (Rect, [Rect; 4]) {
    if !screen.is_positive() || !screen.is_finite() {
        return (Rect::NOTHING, [Rect::NOTHING; 4]);
    }
    let origin = if origin.is_finite() { origin } else { screen.center() };
    let open = if open.is_finite() { open.clamp(0.0, 1.0) } else { 1.0 };
    let left = egui::lerp(origin.x..=screen.left() - GLOW, open);
    let right = egui::lerp(origin.x..=screen.right() + GLOW, open);
    let top = egui::lerp(origin.y..=screen.top() - GLOW, open);
    let bottom = egui::lerp(origin.y..=screen.bottom() + GLOW, open);
    let window = Rect::from_min_max(Pos2::new(left, top), Pos2::new(right, bottom));

    let mid_top = top.clamp(screen.top(), screen.bottom());
    let mid_bottom = bottom.clamp(mid_top, screen.bottom());
    let strips = [
        // Top band across full width
        Rect::from_min_max(screen.min, Pos2::new(screen.right(), mid_top)),
        // Bottom band across full width
        Rect::from_min_max(Pos2::new(screen.left(), mid_bottom), screen.max),
        // Left band between top and bottom bands
        Rect::from_min_max(
            Pos2::new(screen.left(), mid_top),
            Pos2::new(left.clamp(screen.left(), screen.right()), mid_bottom),
        ),
        // Right band between top and bottom bands
        Rect::from_min_max(
            Pos2::new(right.clamp(screen.left(), screen.right()), mid_top),
            Pos2::new(screen.right(), mid_bottom),
        ),
    ];
    (window, strips)
}

/// Hangs the frame that was just drawn over the ones that follow, which opens or `fades`. Runs once the new
/// theme is applied.
pub fn hang(ctx: &egui::Context, fades: bool) {
    #[cfg(feature = "bench")]
    {
        crate::bench::render::record_curtain_request();
        if crate::bench::render::bypass_curtain() {
            CURTAIN.set(None);
            return;
        }
    }
    let screen = ctx.viewport_rect();
    if !screen.is_positive() || !screen.is_finite() {
        CURTAIN.set(None);
        return;
    }
    let pointer = ctx.pointer_latest_pos().filter(|at| screen.contains(*at));
    let capture = || picture(ctx, screen);
    #[cfg(feature = "bench")]
    let mut picture = profile_curtain(CurtainPhase::Capture, capture);
    #[cfg(not(feature = "bench"))]
    let mut picture = capture();
    if picture.is_empty() {
        CURTAIN.set(None);
        return;
    }
    let uses_font_atlas = picture.iter().any(|(_, shape)| {
        matches!(shape, Shape::Mesh(mesh) if mesh.texture_id == TextureId::default())
    });
    let load_atlas = || uses_font_atlas.then(|| old_atlas(ctx)).flatten();
    #[cfg(feature = "bench")]
    let atlas = profile_curtain(CurtainPhase::Atlas, load_atlas);
    #[cfg(not(feature = "bench"))]
    let atlas = load_atlas();
    if let Some(atlas) = &atlas {
        for (_, shape) in &mut picture {
            if let Shape::Mesh(mesh) = shape
                && mesh.texture_id == TextureId::default()
            {
                Arc::make_mut(mesh).texture_id = atlas.id();
            }
        }
    }
    let curtain = Curtain {
        picture,
        screen,
        glyphs: Glyphs::of(ctx),
        atlas,
        snapshot: None,
        #[cfg(feature = "bench")]
        retained: None,
        tried_acceleration: false,
        origin: pointer.unwrap_or_else(|| screen.center()),
        fades,
        since: motion::now(),
    };
    CURTAIN.set(Some(curtain));
}

/// Lets go of the GPU before the thread of a test ends.
#[cfg(test)]
pub fn forget() {
    CURTAIN.set(None);
    snapshot::forget();
}

/// Paints what is left of the curtain over everything else.
pub fn show(ctx: &egui::Context, p: &Palette) {
    CURTAIN.with_borrow_mut(|slot| {
        let Some(curtain) = slot else {
            return;
        };
        // The first frame already shows it open a little.
        let raw_elapsed = motion::now() - curtain.since;
        if !raw_elapsed.is_finite() {
            *slot = None;
            return;
        }
        let elapsed = raw_elapsed.max(0.0) as f32;
        let part = (elapsed + motion::LEAD as f32) / TIME;
        let now_glyphs = Glyphs::of(ctx);
        let same = curtain.screen == ctx.viewport_rect()
            && curtain.glyphs.scale == now_glyphs.scale
            && (curtain.atlas.is_some()
                || curtain.snapshot.is_some()
                || curtain.glyphs.still_holds(&now_glyphs));
        let moves = if curtain.fades { motion::zen_transition_on() } else { motion::effect(motion::Effect::ThemeTransition) };
        if !part.is_finite() || part >= 1.0 || !same || !moves {
            *slot = None;
            return;
        }
        motion::keep_moving();
        #[cfg(feature = "bench")]
        crate::bench::render::record_curtain_reveal();
        if curtain.fades {
            let opacity = (1.0 - part * part * (3.0 - 2.0 * part)).clamp(0.0, 1.0);
            let layer = LayerId::new(Order::Debug, Id::unique("paseo_curtain"));
            if !std::mem::replace(&mut curtain.tried_acceleration, true) {
                // `None` with OpenGL, and for a frame with a texture of someone else.
                curtain.snapshot = snapshot::Snapshot::bake(curtain).ok();
                if curtain.snapshot.is_some() {
                    // Baked texture is self-contained; release source meshes and temporary glyph atlas early.
                    curtain.picture.clear();
                    curtain.atlas = None;
                }
            }
            ctx.graphics_mut(|g| match &curtain.snapshot {
                Some(snapshot) => {
                    g.entry(layer).add(curtain.screen, snapshot.faded(curtain.screen, opacity));
                }
                None => fade(g.entry(layer), &curtain.picture, opacity),
            });
            return;
        }
        let open = (1.0 - (1.0 - part).powi(3)).clamp(0.0, 1.0);
        let screen = curtain.screen;
        let (window, strips) = aperture_strips(screen, curtain.origin, open);
        #[cfg(feature = "bench")]
        let accelerated = {
            if !curtain.tried_acceleration {
                curtain.tried_acceleration = true;
                profile_curtain(CurtainPhase::Upload, || {
                    if crate::bench::render::retain_curtain_mesh() {
                        curtain.retained = crate::pane::RetainedPicture::upload(ctx, &curtain.picture, screen);
                    } else if snapshot::enabled() {
                        match snapshot::Snapshot::bake(curtain) {
                            Ok(baked) => {
                                curtain.snapshot = Some(baked);
                                curtain.picture.clear();
                                curtain.atlas = None;
                            }
                            Err(reason) => eprintln!("Theme snapshot fallback: {reason}"),
                        }
                    }
                });
            }
            if let Some(snapshot) = &curtain.snapshot {
                Some(snapshot.strips(screen, strips))
            } else {
                let shape = curtain.retained.as_ref().and_then(|picture| picture.clipped(ctx, strips));
                if shape.is_some() {
                    crate::bench::render::record_retained_curtain();
                }
                shape
            }
        };
        let fade = (1.0 - part).clamp(0.0, 1.0);
        let light = if p.eink {
            Color32::TRANSPARENT
        } else {
            p.accent_bright.gamma_multiply(0.32 * fade)
        };
        let frame_stroke = Stroke::new(1.0, p.accent_bright.gamma_multiply(0.65 * fade));
        let corner = if p.eink || p.win2k || p.nextstep || p.macos9 {
            CornerRadius::ZERO
        } else {
            CornerRadius::same(4)
        };
        let layer = LayerId::new(Order::Debug, Id::unique("paseo_curtain"));
        let draw = || ctx.graphics_mut(|g| {
            let list = g.entry(layer);
            #[cfg(feature = "bench")]
            if let Some(shape) = accelerated {
                crate::bench::render::record_opaque_aperture(window, &shape);
                list.add(screen, shape);
            } else {
                replay(list, &curtain.picture, strips);
            }
            #[cfg(not(feature = "bench"))]
            replay(list, &curtain.picture, strips);
            let visible_window = window.intersect(screen);
            if visible_window.is_positive() {
                if !p.eink && light.a() > 0 {
                    let gx = GLOW.min(window.width() * 0.5);
                    let gy = GLOW.min(window.height() * 0.5);
                    let edges = [
                        (
                            Rect::from_min_max(
                                Pos2::new(window.left(), visible_window.top()),
                                Pos2::new(window.left() + gx, visible_window.bottom()),
                            ),
                            Direction::LeftToRight,
                        ),
                        (
                            Rect::from_min_max(
                                Pos2::new(window.right() - gx, visible_window.top()),
                                Pos2::new(window.right(), visible_window.bottom()),
                            ),
                            Direction::RightToLeft,
                        ),
                        (
                            Rect::from_min_max(
                                Pos2::new(visible_window.left(), window.top()),
                                Pos2::new(visible_window.right(), window.top() + gy),
                            ),
                            Direction::TopDown,
                        ),
                        (
                            Rect::from_min_max(
                                Pos2::new(visible_window.left(), window.bottom() - gy),
                                Pos2::new(visible_window.right(), window.bottom()),
                            ),
                            Direction::BottomUp,
                        ),
                    ];
                    for (edge, direction) in edges {
                        if edge.intersect(visible_window).is_positive() {
                            list.add(
                                visible_window,
                                Shape::gradient_rect(edge, direction, [light, Color32::TRANSPARENT]),
                            );
                        }
                    }
                }
                if frame_stroke.color.a() > 0 && !window.contains_rect(screen.expand(4.0)) {
                    list.add(
                        screen,
                        Shape::rect_stroke(window, corner, frame_stroke, StrokeKind::Inside),
                    );
                }
            }
        });
        #[cfg(feature = "bench")]
        profile_curtain(CurtainPhase::Draw, draw);
        #[cfg(not(feature = "bench"))]
        draw();
    });
}

/// The picture with this opacity, one shape after the other. Where they overlap, more of it is left.
fn fade(list: &mut egui::layers::PaintList, picture: &[(Rect, Shape)], opacity: f32) {
    let opacity = (opacity.clamp(0.0, 1.0) * 255.0).round() as u8;
    if opacity == 0 {
        return;
    }
    for (clip, shape) in picture {
        if opacity == 255 {
            list.add(*clip, shape.clone());
            continue;
        }
        let mut shape = shape.clone();
        if let Shape::Mesh(mesh) = &mut shape {
            for vertex in &mut Arc::make_mut(mesh).vertices {
                vertex.color = vertex.color.gamma_multiply_u8(opacity);
            }
        }
        list.add(*clip, shape);
    }
}

fn replay(list: &mut egui::layers::PaintList, picture: &[(Rect, Shape)], strips: [Rect; 4]) {
    for (clip, shape) in picture {
        for strip in strips {
            let clip = clip.intersect(strip);
            if clip.is_positive() {
                list.add(clip, shape.clone());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::ThemeKind;

    struct CurtainCleanup;
    impl Drop for CurtainCleanup {
        fn drop(&mut self) {
            forget();
            motion::set_zen_motion(false);
        }
    }

    #[test]
    fn aperture_strips_are_disjoint_and_cover_outside_window() {
        let screen = Rect::from_min_max(Pos2::ZERO, Pos2::new(1000.0, 800.0));
        let origin = Pos2::new(300.0, 200.0);
        let (window, strips) = aperture_strips(screen, origin, 0.45);
        for i in 0..strips.len() {
            for j in i + 1..strips.len() {
                assert!(
                    !strips[i].intersect(strips[j]).is_positive(),
                    "strips {i} and {j} overlap"
                );
            }
            assert!(!strips[i].intersect(window).is_positive());
        }
        let strip_area: f32 = strips.iter().map(Rect::area).sum();
        let vis_win = window.intersect(screen);
        assert!((strip_area + vis_win.area() - screen.area()).abs() < 1.0);

        let (_, closed) = aperture_strips(screen, origin, 1.0);
        assert!(closed.iter().all(|s| !s.is_positive()));
    }

    #[test]
    fn aperture_strips_handles_degenerate_and_out_of_range_inputs() {
        let origin = Pos2::new(10.0, 10.0);
        for bad in [
            Rect::NOTHING,
            Rect::from_min_size(Pos2::ZERO, egui::vec2(0.0, 100.0)),
            Rect::from_min_size(Pos2::ZERO, egui::vec2(100.0, 0.0)),
            Rect::from_min_max(Pos2::new(f32::NAN, 0.0), Pos2::new(100.0, 100.0)),
        ] {
            let (window, strips) = aperture_strips(bad, origin, 0.5);
            assert!(!window.is_positive());
            assert!(strips.iter().all(|s| !s.is_positive()));
        }

        let screen = Rect::from_min_size(Pos2::ZERO, egui::vec2(400.0, 300.0));
        for (pt, open) in [
            (Pos2::new(f32::NAN, 50.0), 0.5),
            (Pos2::new(200.0, 150.0), -0.5),
            (Pos2::new(200.0, 150.0), 2.0),
            (Pos2::new(200.0, 150.0), f32::NAN),
        ] {
            let (window, strips) = aperture_strips(screen, pt, open);
            let strip_area: f32 = strips.iter().map(Rect::area).sum();
            let vis_win = window.intersect(screen);
            assert!((strip_area + vis_win.area() - screen.area()).abs() < 1.0);
        }
    }

    #[test]
    fn hang_ignores_empty_picture_and_forget_clears_active_curtain() {
        let _cleanup = CurtainCleanup;
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, egui::vec2(320.0, 240.0));
        let _ = ctx.run_ui(
            egui::RawInput { screen_rect: Some(screen), ..Default::default() },
            |ui| {
                hang(ui.ctx(), false);
                assert!(CURTAIN.with_borrow(Option::is_none), "empty frame must not hang a curtain");
                ui.painter().rect_filled(screen, 0.0, Palette::for_theme(ThemeKind::Midnight).surface0);
                hang(ui.ctx(), false);
                assert!(CURTAIN.with_borrow(Option::is_some));
            },
        );
        forget();
        assert!(CURTAIN.with_borrow(Option::is_none));
    }

    #[test]
    fn eink_suppresses_glow_veils_and_uses_square_aperture_frame() {
        let _cleanup = CurtainCleanup;
        let screen = Rect::from_min_size(Pos2::ZERO, egui::vec2(640.0, 480.0));
        let run_with_palette = |palette: Palette| -> Vec<Shape> {
            forget();
            motion::tick(10.0, true);
            let ctx = egui::Context::default();
            let _ = ctx.run_ui(
                egui::RawInput { screen_rect: Some(screen), ..Default::default() },
                |ui| {
                    ui.painter().rect_filled(screen, 0.0, palette.surface0);
                    hang(ui.ctx(), false);
                },
            );
            let mut shapes = Vec::new();
            let _ = ctx.run_ui(
                egui::RawInput { screen_rect: Some(screen), ..Default::default() },
                |ui| {
                    motion::tick(10.05, true);
                    show(ui.ctx(), &palette);
                    let layer = LayerId::new(Order::Debug, Id::unique("paseo_curtain"));
                    ui.ctx().graphics(|g| {
                        if let Some(list) = g.get(layer) {
                            shapes.extend(list.all_entries().map(|cs| cs.shape.clone()));
                        }
                    });
                },
            );
            shapes
        };

        let eink_shapes = run_with_palette(Palette::for_theme(ThemeKind::EInk));
        let color_shapes = run_with_palette(Palette::for_theme(ThemeKind::Midnight));
        // Color theme adds 4 gradient glow veils; E-ink suppresses all 4.
        assert_eq!(color_shapes.len(), eink_shapes.len() + 4);
        let eink_stroke = eink_shapes.iter().find_map(|s| match s {
            Shape::Rect(r) => Some(r),
            _ => None,
        }).expect("aperture frame stroke");
        assert_eq!(eink_stroke.corner_radius, CornerRadius::ZERO);
    }

    #[test]
    fn scale_change_invalidates_curtain_even_with_copied_atlas() {
        let _cleanup = CurtainCleanup;
        motion::tick(20.0, true);
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, egui::vec2(320.0, 240.0));
        let atlas = ctx.load_texture(
            "test_curtain_atlas",
            egui::ColorImage::filled([4, 4], Color32::WHITE),
            TextureOptions::LINEAR,
        );
        let mut input = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
        input.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(1.0);
        let _ = ctx.run_ui(input, |ui| {
            ui.painter().rect_filled(screen, 0.0, Palette::for_theme(ThemeKind::Midnight).surface0);
            hang(ui.ctx(), false);
        });
        CURTAIN.with_borrow_mut(|slot| {
            slot.as_mut().expect("curtain hung").atlas = Some(atlas);
        });
        let mut scaled = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
        scaled.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(2.0);
        let _ = ctx.run_ui(scaled, |ui| {
            motion::tick(20.05, true);
            show(ui.ctx(), &Palette::for_theme(ThemeKind::Midnight));
        });
        assert!(CURTAIN.with_borrow(Option::is_none), "DPI scale change must cancel curtain even with copied atlas");
    }

    #[test]
    fn fade_scales_mesh_colors_and_honors_endpoints() {
        let screen = Rect::from_min_size(Pos2::ZERO, egui::vec2(64.0, 48.0));
        let mut mesh = egui::Mesh::default();
        let src = Palette::for_theme(ThemeKind::Midnight).accent_bright;
        mesh.colored_vertex(Pos2::ZERO, src);
        mesh.colored_vertex(Pos2::new(10.0, 0.0), src);
        mesh.colored_vertex(Pos2::new(0.0, 10.0), src);
        mesh.add_triangle(0, 1, 2);
        let pic = vec![(screen, Shape::mesh(mesh))];

        let run = |opacity: f32| {
            let mut list = egui::layers::PaintList::default();
            fade(&mut list, &pic, opacity);
            list.all_entries().map(|cs| cs.shape.clone()).collect::<Vec<_>>()
        };

        assert!(run(0.0).is_empty(), "opacity 0 must emit no shapes");
        assert!(run(f32::NAN).is_empty(), "NaN opacity must emit no shapes");

        let full = run(1.0);
        assert_eq!(full.len(), 1);
        let Shape::Mesh(full_mesh) = &full[0] else { panic!("expected mesh") };
        assert_eq!(full_mesh.vertices[0].color, src);

        let half = run(0.5);
        assert_eq!(half.len(), 1);
        let Shape::Mesh(half_mesh) = &half[0] else { panic!("expected mesh") };
        assert_eq!(half_mesh.vertices[0].color, src.gamma_multiply_u8(128));
    }

    #[test]
    fn old_atlas_copies_only_when_text_options_change() {
        let _cleanup = CurtainCleanup;
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, egui::vec2(320.0, 240.0));
        let _ = ctx.run_ui(
            egui::RawInput { screen_rect: Some(screen), ..Default::default() },
            |ui| {
                ui.label("glyphs");
                assert!(old_atlas(ui.ctx()).is_none(), "matching text_options needs no atlas copy");
                ui.ctx().all_styles_mut(|s| {
                    s.visuals.text_options.font_hinting = !s.visuals.text_options.font_hinting;
                });
                let copied = old_atlas(ui.ctx());
                assert!(copied.is_some(), "changed text_options must copy the outgoing glyph atlas");
            },
        );
    }

    #[test]
    fn curtain_cancels_on_resize_disabled_motion_and_completion() {
        let _cleanup = CurtainCleanup;
        let palette = Palette::for_theme(ThemeKind::Midnight);
        let screen = Rect::from_min_size(Pos2::ZERO, egui::vec2(320.0, 240.0));
        let hang_fresh = |ctx: &egui::Context, fades: bool| {
            motion::tick(30.0, true);
            let _ = ctx.run_ui(
                egui::RawInput { screen_rect: Some(screen), ..Default::default() },
                |ui| {
                    ui.painter().rect_filled(screen, 0.0, palette.surface0);
                    hang(ui.ctx(), fades);
                },
            );
            assert!(CURTAIN.with_borrow(Option::is_some));
        };

        // 1. Viewport resize cancels the curtain.
        let ctx = egui::Context::default();
        hang_fresh(&ctx, false);
        let resized = Rect::from_min_size(Pos2::ZERO, egui::vec2(400.0, 240.0));
        let _ = ctx.run_ui(
            egui::RawInput { screen_rect: Some(resized), ..Default::default() },
            |ui| {
                motion::tick(30.02, true);
                show(ui.ctx(), &palette);
            },
        );
        assert!(CURTAIN.with_borrow(Option::is_none), "resize must cancel curtain");

        // 2. Disabling motion cancels both aperture and fade curtains.
        let ctx = egui::Context::default();
        hang_fresh(&ctx, false);
        let _ = ctx.run_ui(
            egui::RawInput { screen_rect: Some(screen), ..Default::default() },
            |ui| {
                motion::tick(30.02, false);
                show(ui.ctx(), &palette);
            },
        );
        assert!(CURTAIN.with_borrow(Option::is_none), "disabled motion must cancel aperture curtain");

        motion::set_zen_motion(false);
        hang_fresh(&ctx, true);
        let _ = ctx.run_ui(
            egui::RawInput { screen_rect: Some(screen), ..Default::default() },
            |ui| {
                motion::tick(30.02, true);
                show(ui.ctx(), &palette);
            },
        );
        assert!(CURTAIN.with_borrow(Option::is_none), "disabled zen motion must cancel fade curtain");

        // 3. Completing TIME clears the curtain cleanly.
        hang_fresh(&ctx, false);
        for step in 1..=20 {
            let _ = ctx.run_ui(
                egui::RawInput { screen_rect: Some(screen), ..Default::default() },
                |ui| {
                    motion::tick(30.0 + f64::from(step) * 0.02, true);
                    show(ui.ctx(), &palette);
                },
            );
        }
        assert!(CURTAIN.with_borrow(Option::is_none), "curtain must finish after TIME");
    }

    #[test]
    fn faded_curtain_releases_source_picture_and_atlas_after_baking_snapshot() {
        struct GpuCleanup;
        impl Drop for GpuCleanup {
            fn drop(&mut self) {
                forget();
                motion::set_zen_motion(false);
                crate::pane::use_gpu(None);
            }
        }
        let _cleanup = GpuCleanup;
        let Some(render) = crate::ui::shader::offscreen::render_state() else { return };
        crate::pane::use_gpu(Some(render.clone()));
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, egui::vec2(128.0, 96.0));
        let palette = Palette::for_theme(ThemeKind::Midnight);
        motion::tick(40.0, true);
        motion::set_zen_motion(true);
        let mut input = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
        input.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(1.0);
        let out = ctx.run_ui(input.clone(), |ui| {
            ui.painter().rect_filled(screen, 0.0, palette.surface0);
            ui.label("zen");
            ui.ctx().all_styles_mut(|s| {
                s.visuals.text_options.font_hinting = !s.visuals.text_options.font_hinting;
            });
            hang(ui.ctx(), true);
        });
        crate::ui::shader::offscreen::pixels(&ctx, &render, out, screen.size(), eframe::wgpu::Color::BLACK);
        CURTAIN.with_borrow(|slot| {
            let c = slot.as_ref().expect("faded curtain hung");
            assert!(!c.picture.is_empty());
            assert!(c.atlas.is_some());
            assert!(c.snapshot.is_none());
        });
        let _ = ctx.run_ui(input, |ui| {
            motion::tick(40.05, true);
            show(ui.ctx(), &palette);
        });
        CURTAIN.with_borrow(|slot| {
            let c = slot.as_ref().expect("faded curtain still active after bake");
            assert!(c.snapshot.is_some(), "wgpu faded curtain should bake snapshot");
            assert!(c.picture.is_empty(), "baked snapshot must release source meshes early");
            assert!(c.atlas.is_none(), "baked snapshot must release temporary glyph atlas early");
        });
    }
}
