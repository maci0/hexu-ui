//! What the shaders share that draw with the textures, the colors and the blending of egui's renderer.

use eframe::egui_wgpu::RenderState;
use eframe::wgpu;

/// A shader that follows `egui.wgsl`, whose fragment shaders it uses. The first two groups of bindings are
/// those of egui's renderer. The third has the numbers of a frame, which only the vertex shader reads.
pub struct Shader {
    label: &'static str,
    render: RenderState,
    module: wgpu::ShaderModule,
    layout: wgpu::PipelineLayout,
    numbers: wgpu::BindGroupLayout,
    /// The bytes of the numbers.
    size: u64,
}

impl Shader {
    /// `None` for OpenGL, which may not have all that the shaders use, or when `size` is invalid
    /// for a uniform buffer binding.
    pub fn new(render: &RenderState, label: &'static str, code: &str, size: usize) -> Option<Self> {
        if render.adapter.get_info().backend == wgpu::Backend::Gl {
            return None;
        }
        let max_uniform = u64::from(render.device.limits().max_uniform_buffer_binding_size);
        let size = u64::try_from(size).ok()?;
        if size == 0 || !size.is_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT) || size > max_uniform {
            return None;
        }
        let device = &render.device;
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some(label),
            source: wgpu::ShaderSource::Wgsl([include_str!("../../vendor/egui-wgpu/src/egui.wgsl"), "\n", code].concat().into()),
        });
        let uniform = |size| wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: wgpu::BufferSize::new(size),
        };
        let group = |entries: &[(wgpu::ShaderStages, wgpu::BindingType)]| {
            let entries: Vec<_> = (0..)
                .zip(entries)
                .map(|(binding, &(visibility, ty))| wgpu::BindGroupLayoutEntry { binding, visibility, ty, count: None })
                .collect();
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: None, entries: &entries })
        };
        let texture = wgpu::BindingType::Texture {
            multisampled: false,
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
        };
        let sampler = wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering);
        let (vertex, fragment) = (wgpu::ShaderStages::VERTEX, wgpu::ShaderStages::FRAGMENT);
        let numbers = group(&[(vertex, uniform(size))]);
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some(label),
            bind_group_layouts: &[
                Some(&group(&[(vertex | fragment, uniform(24))])),
                Some(&group(&[(fragment, texture), (fragment, sampler), (fragment, uniform(16))])),
                Some(&numbers),
            ],
            immediate_size: 0,
        });
        Some(Self { label, render: render.clone(), module, layout, numbers, size })
    }

    pub fn pipeline(&self, entry: &str, buffers: &[Option<wgpu::VertexBufferLayout>]) -> wgpu::RenderPipeline {
        let format = self.render.target_format;
        self.pipeline_with_fragment(
            entry,
            if format.is_srgb() { "fs_main_linear_framebuffer" } else { "fs_main_gamma_framebuffer" },
            buffers,
        )
    }

    /// Fast color-only pipeline (`fs_main_gamma_fast` on hardware GPUs, `fs_main_gamma_sw` on
    /// software rasterizers to discard transparent empty texels) for non-sRGB targets when
    /// greyscale is off.
    pub fn fast_pipeline(&self, entry: &str, buffers: &[Option<wgpu::VertexBufferLayout>]) -> Option<wgpu::RenderPipeline> {
        let format = self.render.target_format;
        let is_sw = self.render.adapter.get_info().device_type == wgpu::DeviceType::Cpu;
        let frag = if is_sw { "fs_main_gamma_sw" } else { "fs_main_gamma_fast" };
        (!format.is_srgb()).then(|| self.pipeline_with_fragment(entry, frag, buffers))
    }

    fn pipeline_with_fragment(
        &self,
        entry: &str,
        fragment: &str,
        buffers: &[Option<wgpu::VertexBufferLayout>],
    ) -> wgpu::RenderPipeline {
        let format = self.render.target_format;
        self.render.device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(self.label),
            layout: Some(&self.layout),
            vertex: wgpu::VertexState {
                module: &self.module,
                entry_point: Some(entry),
                buffers,
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &self.module,
                entry_point: Some(fragment),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState {
                        color: wgpu::BlendComponent::OVER,
                        alpha: wgpu::BlendComponent {
                            src_factor: wgpu::BlendFactor::OneMinusDstAlpha,
                            dst_factor: wgpu::BlendFactor::One,
                            operation: wgpu::BlendOperation::Add,
                        },
                    }),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        })
    }

    /// Room for the numbers of a frame, and what binds it.
    pub fn numbers(&self) -> (wgpu::Buffer, wgpu::BindGroup) {
        let numbers = buffer(&self.render.device, self.label, self.size, wgpu::BufferUsages::UNIFORM);
        let binding = self.render.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(self.label),
            layout: &self.numbers,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: numbers.as_entire_binding() }],
        });
        (numbers, binding)
    }

    /// Uploads `bytes` into a new GPU buffer, zero-padding the tail to 4-byte alignment if needed.
    pub fn filled(&self, bytes: &[u8], usage: wgpu::BufferUsages) -> wgpu::Buffer {
        const ALIGN: usize = wgpu::COPY_BUFFER_ALIGNMENT as usize;
        let buf = buffer(&self.render.device, self.label, bytes.len() as u64, usage);
        let rem = bytes.len() % ALIGN;
        let aligned = bytes.len() - rem;
        if aligned > 0 {
            self.render.queue.write_buffer(&buf, 0, &bytes[..aligned]);
        }
        if rem > 0 {
            let mut tail = [0u8; ALIGN];
            tail[..rem].copy_from_slice(&bytes[aligned..]);
            self.render.queue.write_buffer(&buf, aligned as u64, &tail);
        }
        buf
    }
}

pub fn buffer(device: &wgpu::Device, label: &str, size: u64, usage: wgpu::BufferUsages) -> wgpu::Buffer {
    let aligned = size
        .max(wgpu::COPY_BUFFER_ALIGNMENT)
        .next_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT);
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: aligned,
        usage: usage | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

/// Pictures without a window.
#[cfg(test)]
pub mod offscreen {
    use super::*;
    use eframe::egui_wgpu;
    use egui::Vec2;
    use std::sync::{Arc, RwLock};

    /// The renderers of all tests take out one share of the colour.
    pub static SHADES: RwLock<()> = RwLock::new(());

    /// A GPU of this computer, or its software driver, with the renderer that windows have.
    pub fn render_state() -> Option<RenderState> {
        let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
        descriptor.backends = wgpu::Backends::PRIMARY;
        let instance = wgpu::Instance::new(descriptor);
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let adapter = runtime.block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).ok();
        let Some(adapter) = adapter else {
            // CI installs a software driver for Vulkan.
            assert!(std::env::var_os("CI").is_none(), "no driver for Vulkan");
            eprintln!("did not run: no driver for Vulkan");
            return None;
        };
        let (device, queue) = runtime.block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).unwrap();
        let target_format = wgpu::TextureFormat::Rgba8Unorm;
        let is_cpu = adapter.get_info().device_type == wgpu::DeviceType::Cpu;
        let renderer = egui_wgpu::Renderer::new_with_software(
            &device,
            target_format,
            egui_wgpu::RendererOptions::default(),
            is_cpu,
        );
        let renderer = Arc::new(egui::mutex::RwLock::new(renderer));
        Some(RenderState { adapter, available_adapters: Vec::new(), instance, device, queue, target_format, renderer })
    }

    /// The pixels of a frame over `ground`.
    pub fn pixels(ctx: &egui::Context, render: &RenderState, out: egui::FullOutput, size: Vec2, ground: wgpu::Color) -> Vec<u8> {
        let _shades = SHADES.read().unwrap_or_else(|e| e.into_inner());
        drawn(ctx, render, out, size, ground)
    }

    /// The pixels of a frame that has lost `share` of its colour, as on the way to Zen Mode.
    pub fn pixels_in_zen(ctx: &egui::Context, render: &RenderState, out: egui::FullOutput, size: Vec2, share: f32) -> Vec<u8> {
        struct ResetGreyscale;
        impl Drop for ResetGreyscale {
            fn drop(&mut self) {
                egui_wgpu::set_greyscale(0.0);
            }
        }
        let _shades = SHADES.write().unwrap_or_else(|e| e.into_inner());
        let _reset = ResetGreyscale;
        let share = if share.is_finite() { share.clamp(0.0, 1.0) } else { 0.0 };
        egui_wgpu::set_greyscale(share);
        drawn(ctx, render, out, size, wgpu::Color::BLACK)
    }

    fn drawn(ctx: &egui::Context, render: &RenderState, mut out: egui::FullOutput, size: Vec2, ground: wgpu::Color) -> Vec<u8> {
        if !size.is_finite() || size.x <= 0.0 || size.y <= 0.0 {
            return Vec::new();
        }
        let max_dim = render.device.limits().max_texture_dimension_2d;
        let [width_f, height_f] = [f64::from(size.x).round(), f64::from(size.y).round()];
        if width_f < 1.0 || height_f < 1.0 || width_f > f64::from(max_dim) || height_f > f64::from(max_dim) {
            return Vec::new();
        }
        let [width, height] = [width_f as u32, height_f as u32];
        let Some(row) = width
            .checked_mul(4)
            .and_then(|bytes| bytes.checked_next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT))
        else {
            return Vec::new();
        };
        let ppp = if out.pixels_per_point.is_finite() && out.pixels_per_point > 0.0 {
            out.pixels_per_point
        } else {
            1.0
        };
        let RenderState { device, queue, renderer, .. } = render;
        let mut renderer = renderer.write();
        for (id, deltas) in out.textures_delta.set.drain() {
            for delta in deltas {
                renderer.update_texture(device, queue, id, &delta);
            }
        }
        let jobs = ctx.tessellate(std::mem::take(&mut out.shapes), ppp);
        let screen = egui_wgpu::ScreenDescriptor { size_in_pixels: [width, height], pixels_per_point: ppp };
        let extent = wgpu::Extent3d { width, height, depth_or_array_layers: 1 };
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: render.target_format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        let extra = renderer.update_buffers(device, queue, &mut encoder, &jobs, &screen);
        let view = target.create_view(&Default::default());
        let mut pass = encoder
            .begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(ground), store: wgpu::StoreOp::Store },
                })],
                ..Default::default()
            })
            .forget_lifetime();
        renderer.render(&mut pass, &jobs, &screen);
        drop(pass);
        let pixels = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(row) * u64::from(height),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let layout = wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: None };
        encoder.copy_texture_to_buffer(target.as_image_copy(), wgpu::TexelCopyBufferInfo { buffer: &pixels, layout }, extent);
        queue.submit(extra.into_iter().chain([encoder.finish()]));
        for id in out.textures_delta.free.drain() {
            renderer.free_texture(&id);
        }
        let (tx, rx) = std::sync::mpsc::channel();
        pixels.slice(..).map_async(wgpu::MapMode::Read, move |done| {
            let _ = tx.send(done);
        });
        device.poll(wgpu::PollType::wait_indefinitely()).expect("the GPU");
        rx.recv().expect("map_async callback").expect("the picture");
        let copied = {
            let bytes = pixels.slice(..).get_mapped_range().expect("the picture");
            bytes
                .chunks_exact(row as usize)
                .flat_map(|line| &line[..width as usize * 4])
                .copied()
                .collect()
        };
        pixels.unmap();
        copied
    }

    /// Compares two pictures, prints how far they are apart and saves both in the folder `HEXU_UI_SHOTS`.
    /// Returns the mean difference and how many values are off by more than 3.
    pub fn compare(name: &str, ours: &[u8], theirs: &[u8], size: Vec2) -> (f64, usize) {
        assert_eq!(ours.len(), theirs.len(), "{name}: image buffer sizes differ");
        let far = ours.iter().zip(theirs).map(|(a, b)| a.abs_diff(*b));
        let (most, sum) = far.clone().fold((0, 0_u64), |(most, sum), n| (most.max(n), sum + u64::from(n)));
        let off = far.filter(|n| *n > 3).count();
        let mean = if ours.is_empty() { 0.0 } else { sum as f64 / ours.len() as f64 };
        eprintln!("{name}: mean {mean:.4}, most {most}, {off} of {} values are off by more than 3", ours.len());
        if let Some(folder) = std::env::var_os("HEXU_UI_SHOTS")
            && !ours.is_empty()
            && size.is_finite()
            && size.x > 0.0
            && size.y > 0.0
        {
            let (w, h) = (size.x.round() as u32, size.y.round() as u32);
            if w > 0 && h > 0 && usize::try_from(u64::from(w) * u64::from(h) * 4).ok() == Some(ours.len()) {
                for (kind, pixels) in [("ours", ours), ("theirs", theirs)] {
                    let path = std::path::Path::new(&folder).join(format!("{name}-{kind}.png"));
                    image::save_buffer(path, pixels, w, h, image::ColorType::Rgba8).unwrap();
                }
            }
        }
        (mean, off)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui_wgpu;
    use std::sync::Arc;

    const MINIMAL_VS: &str = r#"
@group(2) @binding(0) var<uniform> u_frame: vec4<f32>;

@vertex
fn vs_test(@builtin(vertex_index) idx: u32) -> VertexOutput {
    var out: VertexOutput;
    out.tex_coord = vec2<f32>(0.0, 0.0);
    out.color = u_frame;
    out.position = vec4<f32>(0.0, 0.0, 0.0, 1.0);
    return out;
}
"#;

    #[test]
    fn shader_validates_uniform_size_aligns_buffers_and_selects_pipelines() {
        let Some(render) = offscreen::render_state() else { return };
        let max_uniform = render.device.limits().max_uniform_buffer_binding_size as usize;

        assert!(Shader::new(&render, "zero", MINIMAL_VS, 0).is_none());
        assert!(Shader::new(&render, "unaligned", MINIMAL_VS, 3).is_none());
        assert!(Shader::new(&render, "unaligned_6", MINIMAL_VS, 6).is_none());
        if let Some(over) = max_uniform.checked_add(4) {
            assert!(Shader::new(&render, "too_big", MINIMAL_VS, over).is_none());
        }

        let shader = Shader::new(&render, "test_gamma", MINIMAL_VS, 16).expect("valid gamma shader");
        let _main = shader.pipeline("vs_test", &[]);
        assert!(shader.fast_pipeline("vs_test", &[]).is_some(), "non-sRGB target supports fast pipeline");
        let (uniform_buf, _bg) = shader.numbers();
        assert_eq!(uniform_buf.size(), 16);

        // `filled` and `buffer` round up to 4-byte alignment without panicking on empty or unaligned inputs.
        assert_eq!(shader.filled(&[], wgpu::BufferUsages::VERTEX).size(), 4);
        assert_eq!(shader.filled(&[1, 2, 3], wgpu::BufferUsages::VERTEX).size(), 4);
        assert_eq!(shader.filled(&[1, 2, 3, 4, 5], wgpu::BufferUsages::VERTEX).size(), 8);
        assert_eq!(buffer(&render.device, "zero_buf", 0, wgpu::BufferUsages::VERTEX).size(), 4);

        // sRGB targets must fall back to the linear framebuffer shader and disable fast_pipeline.
        let srgb_renderer = egui_wgpu::Renderer::new(
            &render.device,
            wgpu::TextureFormat::Rgba8UnormSrgb,
            egui_wgpu::RendererOptions::default(),
        );
        let srgb_render = RenderState {
            adapter: render.adapter.clone(),
            available_adapters: Vec::new(),
            instance: render.instance.clone(),
            device: render.device.clone(),
            queue: render.queue.clone(),
            target_format: wgpu::TextureFormat::Rgba8UnormSrgb,
            renderer: Arc::new(egui::mutex::RwLock::new(srgb_renderer)),
        };
        let srgb_shader = Shader::new(&srgb_render, "test_srgb", MINIMAL_VS, 16).expect("valid sRGB shader");
        let _linear = srgb_shader.pipeline("vs_test", &[]);
        assert!(srgb_shader.fast_pipeline("vs_test", &[]).is_none(), "sRGB target must not use gamma fast pipeline");
    }

    #[test]
    fn offscreen_guards_degenerate_sizes_and_empty_compare() {
        assert_eq!(offscreen::compare("empty", &[], &[], egui::Vec2::ZERO), (0.0, 0));
        assert_eq!(offscreen::compare("diff", &[10, 20, 30, 255], &[10, 25, 30, 255], egui::vec2(1.0, 1.0)), (1.25, 1));

        let Some(render) = offscreen::render_state() else { return };
        let ctx = egui::Context::default();
        let over = render.device.limits().max_texture_dimension_2d as f32 + 1.0;
        for bad in [
            egui::Vec2::ZERO,
            egui::vec2(-8.0, 8.0),
            egui::vec2(f32::NAN, 8.0),
            egui::vec2(over, 8.0),
            egui::vec2(8.0, over),
        ] {
            let pixels = offscreen::pixels(&ctx, &render, egui::FullOutput::default(), bad, wgpu::Color::BLACK);
            assert!(pixels.is_empty());
        }
        // `FullOutput::default()` has `pixels_per_point == 0.0`; `offscreen::pixels` must safely fall back to 1.0.
        let cleared = offscreen::pixels(&ctx, &render, egui::FullOutput::default(), egui::vec2(4.0, 4.0), wgpu::Color::WHITE);
        assert_eq!(cleared.len(), 4 * 4 * 4);
        assert!(cleared.iter().all(|&b| b == 255));
        // Non-finite Zen desaturation share must not panic or poison subsequent renders.
        let zen_nan = offscreen::pixels_in_zen(&ctx, &render, egui::FullOutput::default(), egui::vec2(4.0, 4.0), f32::NAN);
        assert_eq!(zen_nan.len(), 4 * 4 * 4);
    }
}
