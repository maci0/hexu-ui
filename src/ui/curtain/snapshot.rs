use super::{Curtain, Shape};
#[cfg(feature = "bench")]
use eframe::egui_wgpu::damage;
use eframe::egui_wgpu::{Callback, CallbackResources, CallbackTrait, ScreenDescriptor};
use eframe::wgpu;
use egui::epaint::{ClippedPrimitive, Primitive};
use egui::{PaintCallbackInfo, Pos2, Rect};
use std::cell::RefCell;
use std::sync::Arc;
#[cfg(feature = "bench")]
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

const MAX_SNAPSHOT_PIXELS: u64 = 16 * 1024 * 1024;
#[cfg(feature = "bench")]
static NEXT_SNAPSHOT: AtomicU64 = AtomicU64::new(0);

/// Whether the opening of the curtain draws one too.
#[cfg(feature = "bench")]
pub(super) fn enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("HEXU_UI_BENCH_CURTAIN_SNAPSHOT").is_some())
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct BakerStats {
    pub hits: usize,
    pub misses: usize,
}

thread_local! {
    static BAKER: RefCell<Option<Baker>> = const { RefCell::new(None) };
    #[cfg(test)]
    static BAKER_STATS: std::cell::Cell<BakerStats> = const { std::cell::Cell::new(BakerStats { hits: 0, misses: 0 }) };
}

#[cfg(test)]
pub(super) fn forget() {
    BAKER.set(None);
    BAKER_STATS.set(BakerStats::default());
}

#[cfg(test)]
pub(super) fn baker_stats() -> BakerStats {
    BAKER_STATS.get()
}

struct Baker {
    device: wgpu::Device,
    format: wgpu::TextureFormat,
    layout: wgpu::BindGroupLayout,
    #[cfg(feature = "bench")]
    pipeline: wgpu::RenderPipeline,
    fading: wgpu::RenderPipeline,
}

/// A frame as one picture.
pub(super) struct Snapshot {
    #[cfg(feature = "bench")]
    pipeline: wgpu::RenderPipeline,
    fading: wgpu::RenderPipeline,
    texture: wgpu::BindGroup,
    #[cfg(feature = "bench")]
    generation: u64,
}

/// Blends the whole picture evenly, which its shapes one by one cannot do where they overlap.
struct Fade {
    pipeline: wgpu::RenderPipeline,
    texture: wgpu::BindGroup,
    opacity: f32,
}

impl CallbackTrait for Fade {
    fn paint(&self, info: PaintCallbackInfo, pass: &mut wgpu::RenderPass<'static>, _: &CallbackResources) {
        let [width, height] = info.screen_size_px;
        if width == 0 || height == 0 || !self.opacity.is_finite() {
            return;
        }
        let opacity = self.opacity.clamp(0.0, 1.0);
        if opacity <= 0.0 {
            return;
        }
        let [r, g, b, a] = [f64::from(opacity); 4];
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.texture, &[]);
        pass.set_blend_constant(wgpu::Color { r, g, b, a });
        pass.set_viewport(0.0, 0.0, width as f32, height as f32, 0.0, 1.0);
        pass.draw(0..3, 0..1);
    }
}

#[cfg(feature = "bench")]
struct CopyStrips {
    pipeline: wgpu::RenderPipeline,
    texture: wgpu::BindGroup,
    strips: [Rect; 4],
    generation: u64,
}

#[cfg(feature = "bench")]
impl CopyStrips {
    fn visible_strips(&self, info: &PaintCallbackInfo) -> [damage::Pixels; 4] {
        let [width, height] = info.screen_size_px;
        let scale = info.pixels_per_point;
        if width == 0 || height == 0 || !scale.is_finite() || scale <= 0.0 {
            return [[0; 4]; 4];
        }
        let screen = [0, 0, width.min(i32::MAX as u32) as i32, height.min(i32::MAX as u32) as i32];
        let clip = damage::overlap(screen, damage::pixels(info.clip_rect, scale));
        self.strips.map(|strip| damage::overlap(clip, damage::pixels(strip, scale)))
    }
}

#[cfg(feature = "bench")]
impl CallbackTrait for CopyStrips {
    fn note(&self, info: &PaintCallbackInfo, notes: &mut damage::Notes<'_>) -> bool {
        note_strips(self.visible_strips(info), self.generation, info.screen_size_px[0], notes);
        true
    }

    fn paint(&self, info: PaintCallbackInfo, pass: &mut wgpu::RenderPass<'static>, _: &CallbackResources) {
        let [width, height] = info.screen_size_px;
        if width == 0 || height == 0 {
            return;
        }
        let cuts = self.visible_strips(&info);
        if cuts.iter().all(|cut| damage::is_empty(*cut)) {
            return;
        }
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.texture, &[]);
        pass.set_viewport(0.0, 0.0, width as f32, height as f32, 0.0, 1.0);
        for cut in cuts {
            if !damage::is_empty(cut) {
                let [left, top, right, bottom] = cut.map(|n| n as u32);
                pass.set_scissor_rect(left, top, right - left, bottom - top);
                pass.draw(0..3, 0..1);
            }
        }
    }
}

#[cfg(feature = "bench")]
const ROW_HEIGHT: i32 = 40;
#[cfg(feature = "bench")]
const COLUMNS: u32 = 20;

#[cfg(feature = "bench")]
fn note_strips(strips: [damage::Pixels; 4], generation: u64, width: u32, notes: &mut damage::Notes<'_>) {
    let mut visible = strips.into_iter().filter(|area| !damage::is_empty(*area));
    let Some(first) = visible.next() else { return };
    let [left, top, right, bottom] = visible.fold(first, around);
    let column_width = width.div_ceil(COLUMNS).max(1) as i32;
    for y in ((top / ROW_HEIGHT * ROW_HEIGHT)..bottom).step_by(ROW_HEIGHT as usize) {
        let row = [left, y, right, y + ROW_HEIGHT];
        let strips = strips.map(|area| damage::overlap(area, row));
        let area = strips.into_iter().filter(|area| !damage::is_empty(*area)).reduce(around);
        if let Some(area) = area {
            let part = damage::Part { key: damage::key((generation, strips, column_width)), area };
            notes.add_many(part, || RowNote { generation, strips, column_width });
        }
    }
}

#[cfg(feature = "bench")]
fn around([l, t, r, b]: damage::Pixels, [left, top, right, bottom]: damage::Pixels) -> damage::Pixels {
    [l.min(left), t.min(top), r.max(right), b.max(bottom)]
}

#[cfg(feature = "bench")]
struct RowNote {
    generation: u64,
    strips: [damage::Pixels; 4],
    column_width: i32,
}

#[cfg(feature = "bench")]
impl damage::Parts for RowNote {
    fn add_to(&self, parts: &mut Vec<damage::Part>) {
        for [left, top, right, bottom] in self.strips {
            let width = self.column_width;
            for x in ((left / width * width)..right).step_by(width as usize) {
                let area = [left.max(x), top, right.min(x + width), bottom];
                if !damage::is_empty(area) {
                    parts.push(damage::Part { key: damage::key((self.generation, area)), area });
                }
            }
        }
    }
}

fn validate_target_size(screen: Rect, scale: f32, max_dim: u32) -> Result<[u32; 2], &'static str> {
    if !screen.is_positive() || !screen.is_finite() || !scale.is_finite() || scale <= 0.0 {
        return Err("target is outside the snapshot size limit");
    }
    let width_f = (f64::from(screen.width()) * f64::from(scale)).round();
    let height_f = (f64::from(screen.height()) * f64::from(scale)).round();
    if width_f < 1.0 || height_f < 1.0 || width_f > f64::from(max_dim) || height_f > f64::from(max_dim) {
        return Err("target is outside the snapshot size limit");
    }
    let [width, height] = [width_f as u32, height_f as u32];
    if u64::from(width) * u64::from(height) > MAX_SNAPSHOT_PIXELS {
        return Err("target is outside the snapshot size limit");
    }
    Ok([width, height])
}

impl Snapshot {
    /// The picture with this opacity over `screen`, all of which it covers.
    pub(super) fn faded(&self, screen: Rect, opacity: f32) -> Shape {
        Shape::Callback(Callback::new_paint_callback(screen, Fade {
            pipeline: self.fading.clone(), texture: self.texture.clone(), opacity,
        }))
    }

    #[cfg(feature = "bench")]
    pub(super) fn strips(&self, screen: Rect, strips: [Rect; 4]) -> Shape {
        Shape::Callback(Callback::new_paint_callback(screen, CopyStrips {
            pipeline: self.pipeline.clone(), texture: self.texture.clone(), strips, generation: self.generation,
        }))
    }

    /// Draws the picture of `curtain` once, in the grey that Zen Mode has at the moment.
    pub(super) fn bake(curtain: &mut Curtain) -> Result<Self, &'static str> {
        let window = crate::pane::render_state().ok_or("window has no wgpu renderer")?;
        if curtain.screen.min != Pos2::ZERO || window.target_format.is_srgb() || curtain.picture.is_empty() {
            return Err("picture, viewport origin, or target format is unsupported");
        }
        let scale = curtain.glyphs.scale;
        let max = window.device.limits().max_texture_dimension_2d;
        let [width, height] = validate_target_size(curtain.screen, scale, max)?;
        // Parallel tests share `egui_wgpu`'s process-global greyscale; serialize reads against `pixels_in_zen`.
        #[cfg(test)]
        let _shades = crate::ui::shader::offscreen::SHADES.read().unwrap_or_else(|e| e.into_inner());
        // The window waits for this frame, so its renderer is free to draw the picture first.
        let mut painter = window.renderer.write();
        for (_, shape) in &curtain.picture {
            let Shape::Mesh(mesh) = shape else { return Err("picture contains a non-mesh shape") };
            painter.texture(&mesh.texture_id).ok_or("a picture texture has not been uploaded")?;
        }
        let texture = window.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Outgoing theme"),
            size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: window.target_format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let view = texture.create_view(&Default::default());
        let (
            layout,
            fading,
            #[cfg(feature = "bench")]
            pipeline,
        ) = BAKER.with_borrow_mut(|baker| {
            let hit = baker.as_ref().is_some_and(|b| b.device == window.device && b.format == window.target_format);
            if !hit {
                *baker = Some(Baker::new(&window.device, window.target_format));
            }
            #[cfg(test)]
            BAKER_STATS.update(|mut stats| {
                if hit { stats.hits += 1; } else { stats.misses += 1; }
                stats
            });
            let baker = baker.as_ref().unwrap();
            (
                baker.layout.clone(),
                baker.fading.clone(),
                #[cfg(feature = "bench")]
                baker.pipeline.clone(),
            )
        });
        let jobs: Vec<_> = curtain.picture.drain(..).map(|(clip_rect, shape)| {
            let Shape::Mesh(mesh) = shape else { unreachable!("validated picture") };
            ClippedPrimitive { clip_rect, primitive: Primitive::Mesh(Arc::unwrap_or_clone(mesh)) }
        }).collect();
        let screen = ScreenDescriptor { size_in_pixels: [width, height], pixels_per_point: scale };
        let mut encoder = window.device.create_command_encoder(&Default::default());
        let extra = painter.update_buffers(&window.device, &window.queue, &mut encoder, &jobs, &screen);
        #[cfg(feature = "bench")]
        let queries = crate::bench::render::curtain_queries();
        #[cfg(not(feature = "bench"))]
        let queries: Option<wgpu::QuerySet> = None;
        #[cfg(feature = "bench")]
        let statistics = crate::bench::render::curtain_stats();
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            timestamp_writes: queries.as_ref().map(|query_set| wgpu::RenderPassTimestampWrites {
                query_set,
                beginning_of_pass_write_index: Some(2),
                end_of_pass_write_index: Some(3),
            }),
            ..Default::default()
        }).forget_lifetime();
        #[cfg(feature = "bench")]
        if let Some(queries) = &statistics {
            pass.begin_pipeline_statistics_query(queries, 1);
        }
        painter.render(&mut pass, &jobs, &screen);
        #[cfg(feature = "bench")]
        if statistics.is_some() {
            pass.end_pipeline_statistics_query();
        }
        drop(pass);
        window.queue.submit(extra.into_iter().chain([encoder.finish()]));
        curtain.picture.extend(jobs.into_iter().map(|job| {
            let Primitive::Mesh(mesh) = job.primitive else { unreachable!("snapshot jobs are meshes") };
            (job.clip_rect, Shape::mesh(mesh))
        }));
        let texture = window.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Theme curtain texture"),
            layout: &layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) }],
        });
        Ok(Self {
            #[cfg(feature = "bench")]
            pipeline,
            fading,
            texture,
            #[cfg(feature = "bench")]
            generation: NEXT_SNAPSHOT.fetch_add(1, Relaxed),
        })
    }
}

impl Baker {
    fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Theme curtain texture"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }],
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Theme curtain texel copy"),
            source: wgpu::ShaderSource::Wgsl(include_str!("snapshot.wgsl").into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Theme curtain copy"), bind_group_layouts: &[Some(&layout)], immediate_size: 0,
        });
        let pipeline = |label, blend| device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(label), layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState { module: &shader, entry_point: None, buffers: &[], compilation_options: Default::default() },
            fragment: Some(wgpu::FragmentState {
                module: &shader, entry_point: None, compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(blend),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: Default::default(), depth_stencil: None, multisample: Default::default(), multiview_mask: None, cache: None,
        });
        let mixed = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::Constant,
            dst_factor: wgpu::BlendFactor::OneMinusConstant,
            operation: wgpu::BlendOperation::Add,
        };
        Self {
            device: device.clone(),
            format,
            #[cfg(feature = "bench")]
            pipeline: pipeline("Theme curtain copy", wgpu::BlendState {
                color: wgpu::BlendComponent::OVER,
                alpha: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::OneMinusDstAlpha,
                    dst_factor: wgpu::BlendFactor::One,
                    operation: wgpu::BlendOperation::Add,
                },
            }),
            fading: pipeline("Theme curtain fade", wgpu::BlendState { color: mixed, alpha: mixed }),
            layout,
        }
    }
}

#[cfg(test)]
mod unit_tests {
    use super::*;
    use crate::ui::shader::offscreen;
    use eframe::egui_wgpu::{self, RenderState};
    use egui::{Color32, LayerId, TextureId, Vec2, epaint::ClippedShape};

    struct GpuTestGuard;
    impl Drop for GpuTestGuard {
        fn drop(&mut self) {
            super::super::forget();
            crate::pane::use_gpu(None);
        }
    }

    fn test_curtain(ctx: &egui::Context, render: &RenderState, screen: Rect, scale: f32) -> Curtain {
        let mut curtain = None;
        let mut input = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
        input.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(scale);
        let out = ctx.run_ui(input, |ui| {
            let painter = ui.ctx().layer_painter(LayerId::background());
            painter.rect_filled(screen, 0.0, Color32::from_rgb(24, 36, 52));
            painter.rect_filled(
                Rect::from_min_size(Pos2::new(8.0, 8.0), Vec2::new(32.0, 24.0)),
                0.0,
                Color32::from_rgba_unmultiplied(40, 180, 130, 128),
            );
            painter.rect_filled(
                Rect::from_min_size(Pos2::new(20.0, 12.0), Vec2::new(32.0, 24.0)),
                0.0,
                Color32::from_rgba_unmultiplied(40, 180, 130, 128),
            );
            curtain = Some(Curtain {
                picture: crate::render_cache::picture(ui.ctx(), screen),
                screen,
                glyphs: super::super::Glyphs::of(ui.ctx()),
                atlas: None,
                snapshot: None,
                #[cfg(feature = "bench")]
                retained: None,
                tried_acceleration: false,
                origin: screen.center(),
                fades: true,
                since: 0.0,
            });
        });
        offscreen::pixels(ctx, render, out, screen.size() * scale, wgpu::Color::BLACK);
        curtain.unwrap()
    }

    fn with_format(render: &RenderState, format: wgpu::TextureFormat) -> RenderState {
        let is_cpu = render.adapter.get_info().device_type == wgpu::DeviceType::Cpu;
        let renderer = egui_wgpu::Renderer::new_with_software(
            &render.device,
            format,
            egui_wgpu::RendererOptions::default(),
            is_cpu,
        );
        RenderState {
            adapter: render.adapter.clone(),
            available_adapters: Vec::new(),
            instance: render.instance.clone(),
            device: render.device.clone(),
            queue: render.queue.clone(),
            target_format: format,
            renderer: Arc::new(egui::mutex::RwLock::new(renderer)),
        }
    }

    #[test]
    fn validate_target_size_enforces_bounds() {
        let unit = Rect::from_min_size(Pos2::ZERO, Vec2::new(100.0, 100.0));
        assert_eq!(validate_target_size(unit, 1.5, 4096), Ok([150, 150]));
        assert_eq!(
            validate_target_size(Rect::from_min_size(Pos2::ZERO, Vec2::new(4096.0, 4096.0)), 1.0, 8192),
            Ok([4096, 4096]),
        );
        assert!(validate_target_size(Rect::from_min_size(Pos2::ZERO, Vec2::new(4097.0, 4096.0)), 1.0, 8192).is_err());
        assert!(validate_target_size(Rect::from_min_size(Pos2::ZERO, Vec2::new(5000.0, 10.0)), 1.0, 4096).is_err());
        assert!(validate_target_size(Rect::NOTHING, 1.0, 4096).is_err());
        assert!(validate_target_size(Rect::from_min_size(Pos2::ZERO, Vec2::new(0.0, 100.0)), 1.0, 4096).is_err());
        assert!(validate_target_size(unit, 0.0, 4096).is_err());
        assert!(validate_target_size(unit, -1.0, 4096).is_err());
        assert!(validate_target_size(unit, f32::NAN, 4096).is_err());
        assert!(validate_target_size(unit, f32::INFINITY, 4096).is_err());
    }

    #[test]
    fn bake_rejects_unsupported_inputs_without_dropping_picture() {
        let _guard = GpuTestGuard;
        let Some(render) = offscreen::render_state() else { return };
        crate::pane::use_gpu(Some(render.clone()));
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(64.0, 48.0));
        let mut curtain = test_curtain(&ctx, &render, screen, 1.0);
        let original_len = curtain.picture.len();
        assert!(original_len > 0);

        curtain.screen = Rect::from_min_size(Pos2::new(1.0, 0.0), Vec2::new(64.0, 48.0));
        assert!(Snapshot::bake(&mut curtain).is_err());
        assert_eq!(curtain.picture.len(), original_len);

        curtain.screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(5000.0, 5000.0));
        assert!(Snapshot::bake(&mut curtain).is_err());
        assert_eq!(curtain.picture.len(), original_len);

        curtain.screen = screen;
        curtain.picture.push((screen, Shape::Noop));
        assert!(Snapshot::bake(&mut curtain).is_err());
        curtain.picture.pop();

        let mut missing_tex_mesh = egui::Mesh::with_texture(TextureId::User(999));
        missing_tex_mesh.colored_vertex(Pos2::ZERO, Color32::WHITE);
        curtain.picture.push((screen, Shape::mesh(missing_tex_mesh)));
        assert!(Snapshot::bake(&mut curtain).is_err());
        curtain.picture.pop();

        let srgb = with_format(&render, wgpu::TextureFormat::Rgba8UnormSrgb);
        crate::pane::use_gpu(Some(srgb));
        assert!(Snapshot::bake(&mut curtain).is_err());
        assert_eq!(curtain.picture.len(), original_len);

        crate::pane::use_gpu(Some(render));
        curtain.picture.clear();
        assert!(Snapshot::bake(&mut curtain).is_err());
    }

    #[test]
    fn baker_cache_hits_on_same_device_and_format_and_invalidates_on_change() {
        let _guard = GpuTestGuard;
        let Some(render_a) = offscreen::render_state() else { return };
        let Some(render_b) = offscreen::render_state() else { return };
        super::forget();

        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(64.0, 48.0));
        let ctx_a = egui::Context::default();
        crate::pane::use_gpu(Some(render_a.clone()));
        let mut curtain_a = test_curtain(&ctx_a, &render_a, screen, 1.0);

        let snap1 = Snapshot::bake(&mut curtain_a).expect("first bake");
        assert_eq!(baker_stats(), BakerStats { hits: 0, misses: 1 });
        let snap2 = Snapshot::bake(&mut curtain_a).expect("second bake hits cache");
        assert_eq!(baker_stats(), BakerStats { hits: 1, misses: 1 });
        drop((snap1, snap2));

        // Changing target format invalidates BAKER even on the same device.
        let render_bgra = with_format(&render_a, wgpu::TextureFormat::Bgra8Unorm);
        crate::pane::use_gpu(Some(render_bgra.clone()));
        let ctx_bgra = egui::Context::default();
        let mut curtain_bgra = test_curtain(&ctx_bgra, &render_bgra, screen, 1.0);
        let snap3 = Snapshot::bake(&mut curtain_bgra).expect("bgra format miss");
        assert_eq!(baker_stats(), BakerStats { hits: 1, misses: 2 });
        let snap4 = Snapshot::bake(&mut curtain_bgra).expect("bgra format hit");
        assert_eq!(baker_stats(), BakerStats { hits: 2, misses: 2 });
        drop((snap3, snap4));

        // Changing device invalidates BAKER even with a matching format.
        let render_b_bgra = with_format(&render_b, wgpu::TextureFormat::Bgra8Unorm);
        crate::pane::use_gpu(Some(render_b_bgra.clone()));
        let ctx_b = egui::Context::default();
        let mut curtain_b = test_curtain(&ctx_b, &render_b_bgra, screen, 1.0);
        let snap5 = Snapshot::bake(&mut curtain_b).expect("new device miss");
        assert_eq!(baker_stats(), BakerStats { hits: 2, misses: 3 });
        drop(snap5);

        // `snapshot::forget()` tears down BAKER so the next bake starts cold.
        super::forget();
        let snap6 = Snapshot::bake(&mut curtain_b).expect("cold bake after forget");
        assert_eq!(baker_stats(), BakerStats { hits: 0, misses: 1 });
        drop(snap6);
    }

    #[test]
    fn faded_snapshot_blends_evenly_and_honors_endpoints() {
        let _guard = GpuTestGuard;
        let Some(render) = offscreen::render_state() else { return };
        crate::pane::use_gpu(Some(render.clone()));
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(64.0, 48.0));
        let mut curtain = test_curtain(&ctx, &render, screen, 1.0);
        let snapshot = Snapshot::bake(&mut curtain).expect("bake snapshot");

        let draw = |opacity: f32| {
            let output = egui::FullOutput {
                pixels_per_point: 1.0,
                shapes: vec![ClippedShape::new(screen, snapshot.faded(screen, opacity))],
                ..Default::default()
            };
            offscreen::pixels(&ctx, &render, output, screen.size(), wgpu::Color::WHITE)
        };
        let at_zero = draw(0.0);
        assert!(at_zero.iter().all(|&b| b == 255), "opacity 0 must leave ground untouched");
        assert!(draw(-0.5).iter().all(|&b| b == 255), "negative opacity must leave ground untouched");
        assert!(draw(f32::NAN).iter().all(|&b| b == 255), "NaN opacity must leave ground untouched");

        let at_full = draw(1.0);
        let at_half = draw(0.5);
        // Sample the background-only corner (2, 2) and the double-overlap region (24, 16).
        for (x, y) in [(2usize, 2usize), (24, 16)] {
            let i = (y * 64 + x) * 4;
            for c in 0..3 {
                let expected = ((u16::from(at_full[i + c]) + 255) / 2) as u8;
                assert!(
                    at_half[i + c].abs_diff(expected) <= 2,
                    "channel {c} at ({x},{y}): got {}, expected ~{expected} (full={})",
                    at_half[i + c],
                    at_full[i + c],
                );
            }
        }
    }
}

#[cfg(all(test, feature = "bench"))]
mod tests {
    use super::*;
    use crate::ui::shader::offscreen;
    use eframe::egui_wgpu::RenderState;
    use egui::{Color32, LayerId, TextureOptions, Vec2, epaint::ClippedShape};

    #[test]
    fn reveal_damage_covers_the_moving_edge_and_keeps_the_outer_tiles() {
        let screen = Rect::from_min_size(Pos2::ZERO, egui::vec2(1280.0, 820.0));
        let strips = |open| {
            let (_, strips) = super::super::aperture_strips(screen, screen.center(), open);
            strips.map(|rect| damage::pixels(rect, 1.0))
        };
        let note = |areas: [damage::Pixels; 4], generation| {
            let mut notes = damage::Notes { items: Vec::new(), jobs: Vec::new(), before: &[] };
            note_strips(areas, generation, 1280, &mut notes);
            notes.items
        };
        let before = strips(0.25);
        let after = strips(0.28);
        let changed = damage::between(&note(before, 1), &note(after, 1), true);
        let contains = |areas: &[damage::Pixels], x, y| {
            areas.iter().any(|&[l, t, r, b]| (l..r).contains(&x) && (t..b).contains(&y))
        };
        let mut uncovered = 0;
        for y in 0..820 {
            for x in 0..1280 {
                if contains(&before, x, y) != contains(&after, x, y) && !contains(&changed.areas, x, y) {
                    uncovered += 1;
                }
            }
        }
        assert_eq!(uncovered, 0);
        assert!(!contains(&changed.areas, 0, 0));
        assert!(damage::covered(&changed.areas) < 1280 * 820 * 3 / 10);
        let replaced = damage::between(&note(before, 1), &note(before, 2), true);
        assert!(contains(&replaced.areas, 0, 0));
    }

    #[test]
    fn opaque_snapshot_keeps_pixels_and_replaces_replayed_triangles() {
        let Some(render) = offscreen::render_state() else { return };
        for scale in [1.0, 1.25, 1.75] {
            check_pixels(&render, scale, 255);
        }
    }

    #[test]
    fn retained_picture_keeps_translucent_blending() {
        let Some(render) = offscreen::render_state() else { return };
        check_pixels(&render, 1.25, 126);
    }

    fn check_pixels(render: &RenderState, scale: f32, alpha: u8) {
        struct BenchCleanup;
        impl Drop for BenchCleanup {
            fn drop(&mut self) {
                super::forget();
                crate::pane::use_gpu(None);
            }
        }
        let _cleanup = BenchCleanup;
        crate::pane::use_gpu(Some(render.clone()));
        let ctx = egui::Context::default();
        let size = Vec2::new(144.0, 108.0);
        let physical_size = size * scale;
        let screen = Rect::from_min_size(Pos2::ZERO, size);
        let layer = LayerId::background();
        let icon = ctx.load_texture(
            "snapshot fixture",
            egui::ColorImage::filled([5, 6], Color32::from_rgb(38, 72, 120)),
            TextureOptions::NEAREST,
        );
        let mut curtain = None;
        let mut input = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
        input.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(scale);
        let out = ctx.run_ui(input, |ui| {
            let painter = ui.ctx().layer_painter(layer);
            painter.rect_filled(screen, 0.0, Color32::from_rgba_unmultiplied(20, 30, 41, alpha));
            for y in 0..8 {
                for x in 0..9 {
                    let rect = Rect::from_min_size(Pos2::new(16.0 * x as f32, 13.0 * y as f32), egui::vec2(11.0, 9.0));
                    painter.rect_filled(rect, 3.0, Color32::from_rgba_unmultiplied(28, 201, 157, 117));
                }
            }
            painter.image(
                icon.id(),
                Rect::from_min_size(Pos2::new(12.0, 16.0), egui::vec2(25.0, 19.0)),
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                Color32::WHITE,
            );
            curtain = Some(Curtain {
                picture: crate::render_cache::picture(ui.ctx(), screen),
                screen,
                glyphs: super::super::Glyphs::of(ui.ctx()),
                atlas: None,
                snapshot: None,
                retained: None,
                tried_acceleration: false,
                origin: Pos2::new(47.0, 35.0),
                fades: false,
                since: 0.0,
            });
        });
        assert_eq!(out.pixels_per_point, scale);
        offscreen::pixels(&ctx, render, out, physical_size, wgpu::Color::BLACK);
        let mut curtain = curtain.unwrap();
        let buffers = |curtain: &Curtain| curtain.picture.iter().map(|(_, shape)| {
            let Shape::Mesh(mesh) = shape else { panic!("expected triangles") };
            (mesh.vertices.as_ptr(), mesh.indices.as_ptr())
        }).collect::<Vec<_>>();
        let original_buffers = buffers(&curtain);
        let snapshot = (alpha == 255).then(|| Snapshot::bake(&mut curtain).expect("supported frame with managed textures"));
        assert_eq!(buffers(&curtain), original_buffers, "snapshot copied an owned source mesh");
        let retained = crate::pane::RetainedPicture::upload(&ctx, &curtain.picture, screen).expect("retained source geometry");
        for (origin, open) in [(curtain.origin, 0.31), (Pos2::ZERO, 0.18), (screen.center(), 0.57)] {
            let (_, strips) = super::super::aperture_strips(screen, origin, open);
            let mut original = egui::FullOutput { pixels_per_point: scale, ..Default::default() };
            let mut original_indices = 0;
            for (clip, shape) in &curtain.picture {
                for strip in strips {
                    let rect = clip.intersect(strip);
                    if rect.is_positive() {
                        let Shape::Mesh(mesh) = shape else { panic!("expected triangles") };
                        original_indices += mesh.indices.len();
                        original.shapes.push(ClippedShape::new(rect, shape.clone()));
                    }
                }
            }
            let baked_vertices = strips.iter().filter(|&r| !damage::is_empty(damage::pixels(*r, scale))).count() * 3;
            assert!((3..=12).contains(&baked_vertices));
            assert!(baked_vertices * 100 < original_indices, "{baked_vertices} vertices versus {original_indices} indices");
            let original = offscreen::pixels(&ctx, render, original, physical_size, wgpu::Color::WHITE);
            let check = |label: &str, shape| {
                let output = egui::FullOutput {
                    pixels_per_point: scale,
                    shapes: vec![ClippedShape::new(screen, shape)],
                    ..Default::default()
                };
                let cached = offscreen::pixels(&ctx, render, output, physical_size, wgpu::Color::WHITE);
                let changed = cached.iter().zip(&original).filter(|(a, b)| a != b).count();
                assert_eq!(changed, 0, "{label}: changed channels at {scale}×, origin {origin:?}, aperture {open}");
            };
            if let Some(snapshot) = &snapshot {
                check("snapshot", snapshot.strips(screen, strips));
            }
            check("retained mesh", retained.clipped(&ctx, strips).expect("same renderer and scale"));
        }
        let (_, strips) = super::super::aperture_strips(screen, screen.center(), 0.31);
        let replacement = egui::epaint::ImageDelta::full(
            egui::ColorImage::filled([7, 8], Color32::WHITE),
            TextureOptions::NEAREST,
        );
        render.renderer.write().update_texture(&render.device, &render.queue, icon.id(), &replacement);
        let invalidated = retained.clipped(&ctx, strips).is_none();
        drop(retained);
        drop(snapshot);
        BAKER.set(None);
        crate::pane::use_gpu(None);
        assert!(invalidated, "a replaced texture invalidates the retained draw");
    }
}
