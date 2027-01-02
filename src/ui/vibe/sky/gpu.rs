//! Draws the sky and the vinyl on the GPU. `sky.wgsl` works out their triangles from lists that stay there,
//! so a frame sends only the numbers of [`Scene`]. Without it, [`Scene`] writes the same triangles itself.

use super::{Scene, fold};
use crate::agent_graph::chance;
use crate::ui::shader::Shader;
use eframe::egui_wgpu::{self, CallbackResources, RenderState, ScreenDescriptor};
use eframe::wgpu;
use egui::{Color32, Id, Painter, TextureHandle, Vec2};
use std::f32::consts::TAU;
use std::ops::Range;
use std::sync::{Arc, OnceLock};

/// Eight numbers for each star, rail, strand or rock. The last one says which it is.
type Entry = [f32; 8];

const STAR: u32 = 0;
const RAIL: u32 = 1;
const STRAND: u32 = 2;
const ROCK: u32 = 3;
const VINYL: u32 = 4;

/// The numbers of a frame, see `Sky` in `sky.wgsl`.
type Numbers = [f32; 204];

/// What stays on the GPU from frame to frame.
struct Press {
    pipeline: wgpu::RenderPipeline,
    fast_pipeline: Option<wgpu::RenderPipeline>,
    entries: wgpu::Buffer,
    triangles: wgpu::Buffer,
    numbers: wgpu::Buffer,
    binding: wgpu::BindGroup,
    lists: Lists,
    /// Original star indices (sorted) whose weight > 0.94 and therefore emit flare quads 2 & 3.
    bright_star_indices: Vec<u32>,
}

/// Which triangles and entries each part takes.
#[derive(Default)]
struct Lists {
    stars: [Range<u32>; 2],
    bright_stars: [Range<u32>; 2],
    chamber: [Range<u32>; 2],
    currents: [Range<u32>; 2],
    debris: [Range<u32>; 2],
    /// Of a small and a large record.
    vinyl: [[Range<u32>; 2]; 2],
}

/// `None` while a thread compiles the shader, which takes some milliseconds, and without wgpu.
type Slot = Arc<OnceLock<Option<Arc<Press>>>>;

fn press(ctx: &egui::Context) -> Option<Arc<Press>> {
    let id = Id::unique("vibe_sky");
    if let Some(slot) = ctx.data(|data| data.get_temp::<Slot>(id)) {
        return slot.get().cloned().flatten();
    }
    let render = crate::pane::render_state()?;
    let slot = Slot::default();
    ctx.data_mut(|data| data.insert_temp(id, Arc::clone(&slot)));
    let build = move || _ = slot.set(Press::new(&render).map(Arc::new));
    if let Err(error) = std::thread::Builder::new().name("vibe-sky".into()).spawn(build) {
        log::warn!("no thread for the sky of Vibe Mode: {error}");
    }
    None
}

/// The texture as the renderer has it, once it has it.
#[derive(Default)]
pub(super) struct Binding(Option<wgpu::BindGroup>);

struct Paint {
    press: Arc<Press>,
    binding: wgpu::BindGroup,
    /// Freeing it would destroy it, even while `binding` points to it.
    _texture: TextureHandle,
    numbers: Numbers,
    stars: u32,
    warp: f32,
    is_large: bool,
}

/// Returns whether the GPU draws `scene`. `stars` is how many it has.
pub(super) fn paint(painter: &Painter, scene: &Scene, texture: &TextureHandle, bound: &mut Binding, stars: u32) -> bool {
    let Some(press) = press(painter.ctx()) else {
        return false;
    };
    if bound.0.is_none() {
        bound.0 = crate::pane::texture_binding(texture.id());
    }
    let Some(binding) = bound.0.clone() else {
        return false;
    };
    let is_large = scene.record.large;
    let numbers = numbers(scene, painter.clip_rect(), painter.opacity());
    let paint = Paint { press, binding, _texture: texture.clone(), numbers, stars, warp: scene.warp, is_large };
    painter.add(egui_wgpu::Callback::new_paint_callback(painter.clip_rect(), paint));
    true
}

fn numbers(scene: &Scene, screen: egui::Rect, opacity: f32) -> Numbers {
    let record = &scene.record;
    let rgb = |color: Color32| [color.r(), color.g(), color.b()].map(f32::from);
    let [near, far, edge] = [scene.near, scene.far, record.edge].map(rgb);
    let [currents, debris] = [scene.currents_tilt(), scene.debris_tilt()].map(Vec2::angled);
    let view = screen.expand(super::SEEN);
    let (shine, width) = scene.vinyl_light();
    // Only the large record has a lens.
    let lens = if record.large { scene.lens.strength } else { 0.0 };
    let start = [
        [record.center.x, record.center.y, record.radius, record.label],
        [scene.time, scene.travel, scene.energy, scene.warp],
        [near[0], near[1], near[2], f32::from(u8::from(record.dark))],
        [far[0], far[1], far[2], opacity],
        [edge[0], edge[1], edge[2], scene.sectors() as f32],
        [scene.lens.focus.x, scene.lens.focus.y, lens, scene.reach(screen)],
        [view.min.x, view.min.y, view.max.x, view.max.y],
        [currents.x, currents.y, debris.x, debris.y],
        [scene.currents_strength(), 1.0 + 0.36 * scene.energy, shine, width],
    ];
    let mut numbers = [0.0; 204];
    numbers[..36].copy_from_slice(start.as_flattened());
    if record.large {
        for layer in 0..fold::LAYERS {
            let (fade, nodes) = scene.frame(layer);
            numbers[36 + layer] = fade;
            for (to, node) in numbers[44 + layer * 32..].as_chunks_mut::<2>().0.iter_mut().zip(nodes) {
                *to = [node.x, node.y];
            }
        }
    }
    numbers
}

/// The entries that never change.
fn entries(lists: &mut Lists, bright_star_indices: &mut Vec<u32>) -> Vec<Entry> {
    let mut all: Vec<Entry> = Vec::new();
    let mut add = |list: &mut [Range<u32>; 2], part: &mut dyn Iterator<Item = Entry>| {
        let start = all.len() as u32;
        all.extend(part);
        list[1] = start..all.len() as u32;
    };
    let kind = |kind: u32| kind as f32;
    let mut bright = Vec::new();
    add(&mut lists.stars, &mut (0..super::MOST_STARS).map(|i| {
        let [turn, phase, speed, weight] = std::array::from_fn(|k| chance(i * 4 + k as u32));
        let w5 = weight.powi(5);
        let entry = [turn * TAU, phase, speed, w5, 0.0, 0.0, 0.0, kind(STAR)];
        if w5 > 0.94 {
            bright_star_indices.push(i);
            bright.push(entry);
        }
        entry
    }));
    add(&mut lists.bright_stars, &mut bright.into_iter());
    add(&mut lists.chamber, &mut (0..fold::LAYERS).flat_map(|layer| {
        fold::rails().map(move |(from, to, bit)| {
            let seed = (from * 16 + bit) as u32;
            let nodes = [from, to].map(|node| (layer * 16 + node) as f32);
            let gold = f32::from(u8::from(fold::is_gold(bit)));
            [chance(seed), chance(seed + 8192), nodes[0], nodes[1], layer as f32, gold, 0.0, kind(RAIL)]
        })
    }));
    add(&mut lists.currents, &mut [1.0, -1.0].into_iter().flat_map(|side| {
        (0..super::STRANDS).map(move |layer| {
            let super::Strand { hue, phase, speed, width, brightness } = super::Strand::new(layer);
            [hue, phase, speed, width, brightness, side, f32::from(u8::from(layer == 0)), kind(STRAND)]
        })
    }));
    add(&mut lists.debris, &mut (0..fold::ROCKS).map(|i| {
        let fold::Rock { radius, angle, height, weight, white } = fold::Rock::new(i);
        [radius, angle, height, weight, white, radius.powf(1.5).recip(), 0.0, kind(ROCK)]
    }));
    let [small, large] = &mut lists.vinyl;
    add(small, &mut std::iter::once([0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, kind(VINYL)]));
    large[1] = small[1].clone();
    all
}

/// The triangles of each part, as the indices that the shader knows its corners by.
fn triangles(lists: &mut Lists) -> Vec<u16> {
    let mut all: Vec<u16> = Vec::new();
    // Four corners, the first two on one side and the others across.
    let quad = |first: u16| [0, 1, 2, 2, 1, 3].map(|i| first + i);
    all.extend((0..4).flat_map(|i| quad(i * 4)));
    lists.stars[0] = 0..24;
    lists.bright_stars[0] = 12..24;
    lists.chamber[0] = 0..24;
    lists.debris[0] = 0..18;
    all.extend(quad(0).into_iter().chain((0..super::STEPS as u16).flat_map(|step| quad(4 + step * 2))));
    lists.currents[0] = 24..all.len() as u32;
    for (list, sectors) in lists.vinyl.iter_mut().zip(super::SECTORS) {
        let start = all.len() as u32;
        let sectors = sectors as u16;
        all.extend((1..=sectors).flat_map(|j| [0, 7 * j - 6, 7 * j + 1]));
        all.extend((1..=sectors).flat_map(|j| [2, 4, 6].into_iter().flat_map(move |part| {
            let i = 7 * j + part;
            [i - 7, i - 6, i, i, i - 6, i + 1]
        })));
        list[0] = start..all.len() as u32;
    }
    all
}

fn shader() -> String {
    use std::fmt::Write as _;
    let mut code = String::new();
    for (name, kind) in [("STAR", STAR), ("RAIL", RAIL), ("STRAND", STRAND), ("ROCK", ROCK)] {
        let _ = writeln!(code, "const {name} = {kind}u;");
    }
    code + include_str!("sky.wgsl")
}

impl Press {
    fn new(render: &RenderState) -> Option<Self> {
        let shader = Shader::new(render, "Vibe sky", &shader(), size_of::<Numbers>())?;
        let buffers = &[Some(wgpu::VertexBufferLayout {
            array_stride: size_of::<Entry>() as u64,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4],
        })];
        let pipeline = shader.pipeline("vs_sky", buffers);
        let fast_pipeline = shader.fast_pipeline("vs_sky", buffers);
        let (numbers, binding) = shader.numbers();
        let mut lists = Lists::default();
        let mut bright_star_indices = Vec::new();
        let entries = shader.filled(
            bytemuck::cast_slice(&entries(&mut lists, &mut bright_star_indices)),
            wgpu::BufferUsages::VERTEX,
        );
        let mut triangles = triangles(&mut lists);
        // The GPU takes them four bytes at a time.
        triangles.resize(triangles.len().next_multiple_of(2), 0);
        let triangles = shader.filled(bytemuck::cast_slice(&triangles), wgpu::BufferUsages::INDEX);
        Some(Self { pipeline, fast_pipeline, entries, triangles, numbers, binding, lists, bright_star_indices })
    }
}

impl egui_wgpu::CallbackTrait for Paint {
    fn prepare(
        &self,
        _: &wgpu::Device,
        queue: &wgpu::Queue,
        _: &ScreenDescriptor,
        _: &mut wgpu::CommandEncoder,
        _: &mut CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        queue.write_buffer(&self.press.numbers, 0, bytemuck::cast_slice(&self.numbers));
        Vec::new()
    }

    fn paint(&self, info: egui::PaintCallbackInfo, pass: &mut wgpu::RenderPass<'static>, _: &CallbackResources) {
        let press = &self.press;
        let [width, height] = info.screen_size_px;
        // The renderer has bound its own numbers, such as the size of the window, as the first group.
        pass.set_viewport(0.0, 0.0, width as f32, height as f32, 0.0, 1.0);
        let active_pipeline = if !egui_wgpu::is_greyscale()
            && let Some(fast) = &press.fast_pipeline
        {
            fast
        } else {
            &press.pipeline
        };
        pass.set_pipeline(active_pipeline);
        pass.set_bind_group(1, &self.binding, &[]);
        pass.set_bind_group(2, &press.binding, &[]);
        pass.set_vertex_buffer(0, press.entries.slice(..));
        pass.set_index_buffer(press.triangles.slice(..), wgpu::IndexFormat::Uint16);
        let Lists { stars, bright_stars, chamber, currents, debris, vinyl } = &press.lists;
        let mut draw = |[triangles, entries]: &[Range<u32>; 2]| pass.draw_indexed(triangles.clone(), 0, entries.clone());
        if self.is_large {
            let [_, all] = stars;
            // Draw only core star quad (and warp tail when warping); bright star cross/halo quads
            // (~1.2% of stars) are drawn separately to avoid 75% degenerate vertex invocations.
            let star_tris = if self.warp > 0.0 { 0..12 } else { 6..12 };
            draw(&[star_tris, all.start..all.start + self.stars]);
            let bright_n = press.bright_star_indices.partition_point(|&orig| orig < self.stars) as u32;
            if bright_n > 0 {
                let [bt, ba] = bright_stars;
                draw(&[bt.clone(), ba.start..ba.start + bright_n]);
            }
            draw(chamber);
            draw(currents);
            draw(debris);
        }
        draw(&vinyl[usize::from(self.is_large)]);
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Lens, MOST_STARS, Mood, Record, Sky, atlas};
    use super::*;
    use crate::ui::shader::offscreen;
    use egui::{Mesh, Pos2, Rect, Shape, TextureOptions, pos2};
    use crate::time::{Duration, Instant};

    const SIZE: Vec2 = Vec2::new(1280.0, 800.0);

    /// The pixels of what `add` paints.
    fn picture(ctx: &egui::Context, render: &RenderState, dark: bool, mut add: impl FnMut(&Painter)) -> Vec<u8> {
        let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, SIZE));
        let out = ctx.run_ui(egui::RawInput { screen_rect, ..Default::default() }, |ui| add(ui.painter()));
        let ground = if dark { wgpu::Color { r: 0.02, g: 0.03, b: 0.05, a: 1.0 } } else { wgpu::Color::WHITE };
        offscreen::pixels(ctx, render, out, SIZE, ground)
    }

    fn scene(time: f32, energy: f32, warp: f32, pull: f32, dark: bool, large: bool, texture: egui::TextureId) -> Scene {
        let mut lens = Lens::default();
        (lens.focus, lens.strength) = (pos2(700.0, 210.0), pull);
        Scene {
            lens,
            mesh: Mesh::with_texture(texture),
            time,
            travel: time * 0.31,
            energy,
            warp,
            burst: 1.0,
            near: Color32::from_rgb(43, 243, 193),
            far: Color32::from_rgb(112, 96, 255),
            record: Record {
                center: pos2(640.0, 352.0),
                radius: if large { 286.0 } else { 110.0 },
                label: if large { 57.2 } else { 25.0 },
                large,
                edge: Color32::from_rgb(92, 205, 168),
                text: if dark { Color32::WHITE } else { Color32::BLACK },
                mood: Mood::Aurora,
                dark,
                heat: 0.0,
                ring: None,
            },
        }
    }

    #[test]
    fn the_shader_draws_the_same_sky_as_the_mesh() {
        let Some(render) = offscreen::render_state() else {
            return;
        };
        crate::pane::use_gpu(Some(render.clone()));
        let ctx = egui::Context::default();
        let texture = ctx.load_texture("vibe", atlas(), TextureOptions::LINEAR_REPEAT);
        let mut bound = Binding::default();
        let began = Instant::now();
        let mut is_ready = false;
        while !is_ready {
            assert!(began.elapsed() < Duration::from_secs(120), "no shader");
            let scene = scene(0.0, 0.0, 0.0, 0.0, true, true, texture.id());
            picture(&ctx, &render, true, |painter| is_ready = paint(painter, &scene, &texture, &mut bound, 600));
            std::thread::sleep(Duration::from_millis(5));
        }
        for (name, time, energy, warp, pull, dark, large) in [
            ("calm", 3.0, 0.1, 0.0, 0.0, true, true),
            ("late", 4000.0, 0.7, 0.0, 0.0, true, true),
            ("warp", 41.7, 1.0, 0.9, 0.0, true, true),
            ("lens", 12.4, 0.4, 0.2, 1.0, true, true),
            ("light", 8.2, 0.5, 0.5, 0.6, false, true),
            ("small", 5.5, 0.6, 0.0, 1.0, true, false),
        ] {
            let scene = || scene(time, energy, warp, pull, dark, large, texture.id());
            let ours = picture(&ctx, &render, dark, |painter| {
                assert!(paint(painter, &scene(), &texture, &mut bound, MOST_STARS), "{name}");
            });
            let theirs = picture(&ctx, &render, dark, |painter| {
                let mut scene = scene();
                if large {
                    scene.stars(painter.clip_rect(), MOST_STARS);
                    scene.chamber();
                    scene.currents();
                    scene.debris();
                }
                scene.disc();
                if large {
                    let lens = scene.lens;
                    scene.mesh.vertices.iter_mut().for_each(|vertex| vertex.pos = lens.pull(vertex.pos));
                }
                painter.add(Shape::mesh(scene.mesh));
            });
            let (mean, off) = offscreen::compare(name, &ours, &theirs, SIZE);
            assert!(theirs.chunks(4).any(|pixel| pixel != &theirs[..4]), "{name} shows something");
            assert!(mean < 0.02 && off < ours.len() / 2000, "{name}: mean {mean}, {off} values are off");
        }

        // The whole sky, as Vibe Mode paints it, once the renderer has its texture.
        let mut sky = Sky::default();
        let record = || scene(0.0, 0.0, 0.0, 0.0, true, true, texture.id()).record;
        for clock in [1.0, 1.1] {
            picture(&ctx, &render, true, |painter| sky.paint(painter, record(), &[], clock, 0.6));
        }
        let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, SIZE));
        let mut out = ctx.run_ui(egui::RawInput { screen_rect, ..Default::default() }, |ui| {
            sky.paint(ui.painter(), record(), &[], 1.2, 0.6);
        });
        out.textures_delta.clear();
        let vertices = |shape: &egui::epaint::ClippedShape| if let Shape::Mesh(mesh) = &shape.shape { mesh.vertices.len() } else { 0 };
        let written: usize = out.shapes.iter().map(vertices).sum();
        assert!((1..1000).contains(&written), "the CPU wrote {written} vertices");
        crate::pane::use_gpu(None);
    }
}
