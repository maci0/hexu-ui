//! The sky and vinyl share one texture above an optional wgpu corona. With wgpu a shader works out their
//! triangles ([`gpu`]), otherwise they are one mesh.

mod corona;
mod fold;
mod gpu;
mod lens;
pub(super) use lens::Lens;
mod words;
pub use corona::set_target_format;

use super::{Groove, Mood, Touch, around};
use crate::agent_graph::chance;
use egui::epaint::Vertex;
use egui::{Color32, ColorImage, Mesh, Painter, Pos2, Rect, Shape, TextureHandle, TextureOptions, Vec2, pos2, vec2};
use std::f32::consts::{PI, TAU};

#[derive(Default)]
pub(super) struct Sky {
    pub lens: Lens,
    words: words::Trails,
    texture: Option<TextureHandle>,
    bound: gpu::Binding,
    last: f64,
    burst_at: f64,
    travel: f64,
    energy: f32,
}

#[derive(Default)]
struct Pulse {
    finished: Option<f64>,
    hit: f32,
    warp: f32,
    flares: Vec<Flare>,
}

struct Flare {
    age: f32,
    power: f32,
    color: Color32,
}

const FLARE_SECONDS: f32 = 1.1;
const BURST_SECONDS: f64 = 1.75;
const MOST_STARS: u32 = 2300;
/// How far outside the window a star is still drawn.
const SEEN: f32 = 80.0;
/// The strands of a current, and the pieces of each.
const STRANDS: u32 = 13;
const STEPS: usize = 80;
/// Of a small and a large record.
const SECTORS: [u32; 2] = [96, 256];

impl Pulse {
    fn at(clock: f64, grooves: &[Groove]) -> Self {
        let mut pulse = Self { warp: (1.0 - clock as f32 / 1.4).max(0.0).powi(2), ..Default::default() };
        for groove in grooves {
            for (i, note) in groove.notes.iter().enumerate().rev() {
                let age = (clock - note.at) as f32;
                if age > 1.4 {
                    break;
                }
                if age < 0.0 {
                    continue;
                }
                let power = match note.touch {
                    Touch::Done | Touch::Fail | Touch::Ask => 1.0,
                    Touch::Run | Touch::Start => 0.75,
                    Touch::Edit => 0.5 + 0.5 * note.weight,
                    _ => 0.3,
                };
                let attack = (age / 0.08).min(1.0);
                pulse.hit = pulse.hit.max(power * attack * (1.0 - age / 0.65).max(0.0).powi(2));
                if matches!(note.touch, Touch::Done | Touch::Start) {
                    pulse.warp = pulse.warp.max(attack * (1.0 - age / 1.4).powi(2));
                }
                // Only the first strike of each completion chord can start a wave.
                if note.touch == Touch::Done && (i == 0 || groove.notes[i - 1].touch != Touch::Done) {
                    pulse.finished = Some(pulse.finished.map_or(note.at, |at| at.max(note.at)));
                }
                if age < FLARE_SECONDS {
                    // Same-beat notes share one flare across agents.
                    let flare = Flare { age, power, color: groove.color };
                    if let Some(other) = pulse.flares.iter_mut().find(|other| other.age == age) {
                        if power > other.power {
                            *other = flare;
                        }
                    } else {
                        pulse.flares.push(flare);
                    }
                }
            }
        }
        pulse
    }
}

pub(super) struct Record {
    pub center: Pos2,
    pub radius: f32,
    pub label: f32,
    pub large: bool,
    pub edge: Color32,
    pub text: Color32,
    pub mood: Mood,
    pub dark: bool,
    /// How much the label glows from what the user said, from 0 to 1.
    pub heat: f32,
    /// The radius and strength of the ring that runs out from it.
    pub ring: Option<(f32, f32)>,
}

/// Light above the record, in the same texture.
pub(super) struct Light(Mesh);

impl Light {
    pub fn glow(&mut self, at: Pos2, half: Vec2, color: Color32) {
        halo(&mut self.0, at, half, color);
    }

    /// A soft line through points, each with half its width and its colour.
    pub fn ribbon(&mut self, points: impl Iterator<Item = (Pos2, f32, Color32)>) {
        let mesh = &mut self.0;
        let start = mesh.vertices.len() as u32;
        let mut before: Option<Pos2> = None;
        for (at, half, color) in points {
            if let Some(from) = before {
                let side = (at - from).normalized().rot90() * half;
                let index = mesh.vertices.len() as u32;
                for (pos, x) in [(at - side, 192.0), (at + side, 319.0)] {
                    mesh.vertices.push(Vertex { pos, uv: uv(x, 192.0), color });
                }
                if index > start {
                    mesh.add_triangle(index - 2, index - 1, index);
                    mesh.add_triangle(index, index - 1, index + 1);
                }
            }
            before = Some(at);
        }
    }

    pub fn paint(self, painter: &Painter) {
        if !self.0.is_empty() {
            painter.add(Shape::mesh(self.0));
        }
    }
}

impl Sky {
    /// Light to paint above the record, once that was painted.
    pub fn light(&self) -> Option<Light> {
        self.texture.as_ref().map(|texture| Light(Mesh::with_texture(texture.id())))
    }

    pub fn surging(&self) -> bool {
        self.words.active() || self.energy > 0.015 || self.last - self.burst_at < BURST_SECONDS
    }

    pub fn caption(&mut self, text: String) {
        self.words.caption(text, self.last);
    }

    pub fn paint(&mut self, painter: &Painter, record: Record, grooves: &[Groove], clock: f64, level: f32) {
        let texture = self
            .texture
            .get_or_insert_with(|| painter.ctx().load_texture("vibe", atlas(), TextureOptions::LINEAR_REPEAT));
        let dt = (clock - self.last).clamp(0.0, 0.1);
        let moving = crate::motion::is_on();
        if moving && record.large {
            self.words.update(grooves, self.last, clock);
        } else {
            self.words = words::Trails::default();
        }
        self.last = clock;
        let pulse = if moving { Pulse::at(clock, grooves) } else { Pulse::default() };
        // Let the current wave finish, including the one at clock zero.
        if let Some(at) = pulse.finished
            && at - self.burst_at >= BURST_SECONDS
        {
            self.burst_at = at;
        }
        // Integrate speed so a new note never moves a star backwards.
        if moving {
            let target = (level + 0.68 * pulse.hit + 0.35 * pulse.warp + 0.9 * record.heat).min(1.0);
            self.energy += (target - self.energy) * (1.0 - (-dt as f32 * 12.0).exp());
            self.travel += dt * f64::from(0.055 + 0.24 * self.energy + 1.65 * pulse.warp);
        } else {
            self.energy = 0.0;
        }
        let rgb = Color32::from_rgb;
        let (near, far) = match record.mood {
            Mood::Aurora => (rgb(43, 243, 193), rgb(112, 96, 255)),
            Mood::Ember => (rgb(255, 166, 59), rgb(237, 43, 78)),
            Mood::Mono => (rgb(225, 235, 247), rgb(137, 151, 178)),
        };
        let mut scene = Scene {
            lens: self.lens,
            mesh: Mesh::with_texture(texture.id()),
            time: if moving { clock as f32 } else { 0.0 },
            travel: self.travel as f32,
            energy: self.energy,
            warp: pulse.warp,
            burst: if moving { ((clock - self.burst_at) / BURST_SECONDS).clamp(0.0, 1.0) as f32 } else { 1.0 },
            near,
            far,
            record,
        };
        let screen = painter.clip_rect();
        let is_large = scene.record.large;
        if is_large {
            corona::paint(painter, &scene);
        }
        let stars = (screen.area() / 620.0).clamp(600.0, MOST_STARS as f32) as u32;
        if !gpu::paint(painter, &scene, texture, &mut self.bound, stars) {
            if is_large {
                scene.mesh.reserve_vertices(if pulse.warp > 0.0 { 31_000 } else { 22_000 });
                scene.mesh.reserve_triangles(22_000);
                scene.stars(screen, stars);
                scene.chamber();
                scene.currents();
                scene.debris();
            }
            scene.disc();
        }
        scene.needle();
        scene.strike();
        if is_large {
            for flare in pulse.flares {
                scene.flare(flare);
            }
            scene.gravity();
        }
        painter.add(Shape::mesh(scene.mesh));
        self.words.paint(painter, &scene.record, clock);
    }
}

struct Scene {
    lens: Lens,
    mesh: Mesh,
    time: f32,
    travel: f32,
    energy: f32,
    warp: f32,
    burst: f32,
    near: Color32,
    far: Color32,
    record: Record,
}

fn light(color: Color32, power: f32) -> Color32 {
    Color32::from_rgb_additive(color.r(), color.g(), color.b()).gamma_multiply(power)
}

/// Light on something dark, and a tint on something bright.
pub(super) fn ink(dark: bool, color: Color32, power: f32) -> Color32 {
    if dark { light(color, power) } else { color.lerp_to_gamma(Color32::BLACK, 0.3).gamma_multiply(power) }
}

fn halo(mesh: &mut Mesh, at: Pos2, half: Vec2, color: Color32) {
    let uv = Rect::from_min_max(uv(0.5, 132.5), uv(127.5, 255.5));
    mesh.add_rect_with_uv(Rect::from_center_size(at, half * 2.0), uv, color);
}

/// One strand of a current. The strands in each arm share a bend but flow at different speeds.
struct Strand {
    hue: f32,
    phase: f32,
    speed: f32,
    width: f32,
    brightness: f32,
}

impl Strand {
    fn new(layer: u32) -> Self {
        let seed = layer * 3;
        let hue = chance(seed);
        let (width, brightness) = match layer {
            0 => (0.75, 0.40),
            1 => (0.40, 0.63),
            2..=4 => (0.16, 0.56),
            _ => (0.012 + 0.05 * hue, 0.56),
        };
        Self { hue, phase: chance(seed + 1) * TAU, speed: 0.42 + chance(seed + 2), width, brightness }
    }
}

/// `sky.wgsl` draws the stars, the chamber, the currents, the debris and the disc as they are here.
impl Scene {
    /// How far out the stars go, in radii.
    fn reach(&self, screen: Rect) -> f32 {
        (screen.size().length() * 0.57 / self.record.radius).max(1.1)
    }

    fn currents_tilt(&self) -> f32 {
        -0.22 + 0.12 * (self.time * 0.32).sin()
    }

    fn currents_strength(&self) -> f32 {
        0.74 + self.energy * 0.42 + self.warp * 0.25
    }

    fn sectors(&self) -> u32 {
        SECTORS[usize::from(self.record.large)]
    }

    /// Where the vinyl shines, and how wide its halo is.
    fn vinyl_light(&self) -> (f32, f32) {
        let shine = 0.44 + 0.2 * (self.time * 0.72).sin() + self.travel * 0.38;
        (shine, self.record.radius * (0.19 + 0.12 * self.energy))
    }

    fn ink(&self, color: Color32, power: f32) -> Color32 {
        ink(self.record.dark, color, power)
    }

    fn glow(&mut self, at: Pos2, half: Vec2, color: Color32) {
        halo(&mut self.mesh, at, half, color);
    }

    /// One cross section of a textured strip. U repeats along its length.
    fn strip(&mut self, start: bool, p: Pos2, side: Vec2, u: f32, color: Color32) {
        let index = self.mesh.vertices.len() as u32;
        for (pos, v) in [(p - side, 0.5), (p + side, 127.5)] {
            self.mesh.vertices.push(Vertex { pos, uv: uv(u, v), color });
        }
        if !start {
            self.mesh.add_triangle(index - 2, index - 1, index);
            self.mesh.add_triangle(index, index - 1, index + 1);
        }
    }

    fn stars(&mut self, screen: Rect, count: u32) {
        let Record { center, radius, .. } = self.record;
        let reach = self.reach(screen);
        let drift = self.travel;
        for i in 0..count {
            let seed = i * 4;
            let angle = chance(seed) * TAU + drift * 0.045;
            let out = Vec2::angled(angle);
            let phase = (chance(seed + 1) + drift * (0.18 + 0.36 * chance(seed + 2))).fract();
            let distance = radius * reach / (reach - (reach - 1.0) * phase);
            let at = center + out * distance;
            if !screen.expand(SEEN).contains(at) {
                continue;
            }
            let weight = chance(seed + 3).powi(5);
            let edge = ((1.0 - phase) * 10.0).min(1.0) * (phase * 20.0).min(1.0);
            let shine = 0.74 + 0.26 * (angle * 9.0 + self.time * 2.0).cos();
            let tint = self.far.lerp_to_gamma(Color32::WHITE, chance(seed + 2));
            let power = edge * shine * (0.34 + 0.65 * weight);
            let size = 1.5 + 2.4 * weight;
            let tail = self.warp * distance * phase * (0.08 + 0.24 * weight);
            let color = self.ink(tint, power);
            if tail > 0.5 {
                let side = out.rot90() * size * 0.55;
                self.strip(true, at - out * tail, side, 0.0, Color32::TRANSPARENT);
                self.strip(false, at, side, 0.0, color);
            }
            self.glow(at, Vec2::splat(size), color);
            if weight > 0.94 {
                self.glow(at, vec2(18.0, 1.8), self.ink(tint, power * 0.52));
                self.glow(at, Vec2::splat(13.0), self.ink(tint, power * 0.23));
            }
        }
    }

    /// A pair of spirals seen almost edge on. The strands in each arm share a bend but flow
    /// at different speeds, so the bright knots form, overtake one another and dissolve.
    fn currents(&mut self) {
        let Record { center, radius, .. } = self.record;
        let t = self.time;
        let spin = self.travel;
        let tilt = self.currents_tilt();
        let strength = self.currents_strength();
        for side in [1.0, -1.0] {
            let axis = Vec2::angled(tilt) * (side * radius);
            let up = axis.rot90();
            let a = center + axis * 1.12;
            self.glow(a, Vec2::splat(radius * 1.85), self.ink(self.far, 0.35 * strength));
            // Keep the cross sections parallel so even the widest strands cannot fold over.
            let path: [_; STEPS + 1] = std::array::from_fn(|j| {
                let u = j as f32 / STEPS as f32;
                let x = (u.min(0.5) * PI).sin() + 0.75 * u.powi(3) + 3.1 * u.powi(7);
                let y = 0.86 * (u * PI).cos() + 0.08 + 0.17 * (u * 6.0 - t * 0.72 + side).sin();
                let spread = (0.04 + 0.22 * u) * (1.0 + 0.36 * self.energy);
                (u, center + axis * x + up * y, spread, (u * PI).sin().max(0.0))
            });
            for layer in 0..STRANDS {
                let Strand { hue, phase, speed, width, brightness } = Strand::new(layer);
                let start = phase + t * speed * 0.66 + side * 1.5;
                let flow = spin * 820.0 * speed + phase * 130.0;
                for (j, &(u, pos, spread, fade)) in path.iter().enumerate() {
                    let wave = (start - u * 9.0).sin() + 0.5 * (start * 1.4 - u * 15.0).sin();
                    let at = pos + up * (spread * wave);
                    let half = up * (width * (0.08 + 1.25 * u));
                    let tint = self.near.lerp_to_gamma(self.far, (hue + 1.3 * u - 0.62).clamp(0.0, 1.0));
                    let color = self.ink(tint, brightness * fade * strength);
                    self.strip(j == 0, at, half, u * 780.0 - flow, color);
                }
            }
        }
    }

    /// The lights leave the needle together and meet on the opposite rim.
    fn flare(&mut self, flare: Flare) {
        let Record { center, radius, .. } = self.record;
        let t = flare.age / FLARE_SECONDS;
        let power = flare.power * (t * PI).sin().max(0.0);
        let color = flare.color.lerp_to_gamma(self.near, 0.4);
        let reach = radius + 2.0 + 9.0 * power;
        let scale = (radius / 300.0).min(1.3);
        let core = if self.record.dark { Color32::WHITE } else { color };
        for sign in [-1.0, 1.0] {
            let angle = sign * PI * (1.0 - (1.0 - t).powf(1.5));
            let at = around(center, reach, angle);
            for j in 0..=24 {
                let u = j as f32 / 24.0;
                let dir = Vec2::angled(angle - PI * 0.5 - sign * (1.0 - u) * angle.abs().min(1.0));
                self.strip(j == 0, center + dir * reach, dir * (1.0 + 7.0 * u), 0.0, self.ink(color, u * u * power));
            }
            self.glow(at, Vec2::splat(76.0 * scale), self.ink(color, power * 0.68));
            self.glow(at, vec2(160.0 * scale, 3.0), self.ink(color, power));
            self.glow(at, Vec2::splat(12.0 * scale), self.ink(core, power));
        }
    }

    /// The light of what the user said. It lies on the vinyl, which is dark in every theme.
    fn strike(&mut self) {
        let Record { center, radius, label, edge, heat, ring, .. } = self.record;
        let hot = edge.lerp_to_gamma(Color32::WHITE, 0.55);
        if heat > 0.004 {
            self.glow(center, Vec2::splat(label * 2.4 + radius * 1.1 * heat), light(edge, heat));
            self.glow(center, Vec2::splat(label * (2.4 + 3.2 * heat)), light(edge, heat));
            self.glow(center, Vec2::splat(label * (1.7 + 1.3 * heat)), light(hot, heat));
            self.glow(center, vec2(radius * (0.4 + 0.8 * heat), 3.0 + label * 0.09), light(hot, heat * 0.85));
        }
        if let Some((at, power)) = ring {
            let half = label * 0.42;
            let start = self.mesh.vertices.len() as u32;
            for j in 0..=128 {
                let out = Vec2::angled(j as f32 / 128.0 * TAU);
                // A sharp front, and a long tail towards the middle.
                let front = edge.lerp_to_gamma(Color32::WHITE, 0.5 * power);
                for (r, x, color) in
                    [(at - half * 2.4, 192.0, edge), (at, 255.5, front), (at + half * 0.5, 319.0, front)]
                {
                    let pos = center + out * r.max(0.0);
                    self.mesh.vertices.push(Vertex { pos, uv: uv(x, 192.0), color: light(color, power) });
                }
                if j > 0 {
                    let index = start + 3 * j;
                    for i in [index, index + 1] {
                        self.mesh.add_triangle(i - 3, i - 2, i);
                        self.mesh.add_triangle(i, i - 2, i + 1);
                    }
                }
            }
        }
    }

    fn disc(&mut self) {
        let Record { center, radius, label, edge, .. } = self.record;
        let sectors = self.sectors();
        let base = Color32::from_rgb(4, 7, 13);
        let (shine, width) = self.vinyl_light();
        let origin = self.mesh.vertices.len() as u32;
        let white = uv(64.0, 194.0);
        self.mesh.vertices.push(Vertex { pos: center, uv: white, color: base });
        // Each sector has an opaque wedge and three pairs of vertices for the grooves, halo and rim.
        for j in 0..=sectors {
            let angle = j as f32 * TAU / sectors as f32;
            let out = Vec2::angled(angle);
            let across = (angle - shine).cos().powi(16);
            let sheen = (angle - shine - 0.36).cos().powi(48);
            let hue = 0.5 + 0.5 * (angle * 2.0 - self.time * 0.5).sin();
            let tint = self.near.lerp_to_gamma(self.far, hue);
            let hot = (angle * 2.0 - self.time * 1.42).cos() * 0.5 + 0.5;
            let power = (0.25 + 0.5 * hot + 0.24 * self.energy) * (0.45 + 0.55 * out.x.abs());
            let gloss = 0.05 + 0.15 * across + 0.07 * sheen;
            let ink = light(tint.lerp_to_gamma(Color32::WHITE, 0.35), gloss);
            let rim = light(edge.lerp_to_gamma(Color32::WHITE, hot), 0.5 + 0.5 * power);
            let mut vertex = |r, uv, color| self.mesh.vertices.push(Vertex { pos: center + out * r, uv, color });
            vertex(radius, white, base);
            vertex(label, uv(0.0, 129.5), ink.gamma_multiply(0.45));
            vertex(radius, uv((radius - label) * 2.0, 129.5), ink);
            for (half, color) in [(width, light(tint, power * 0.85)), (3.0, rim)] {
                vertex(radius - half, uv(192.0, 192.0), color);
                vertex(radius + half, uv(319.0, 192.0), color);
            }
            if j > 0 {
                let index = origin + 1 + 7 * j;
                self.mesh.add_triangle(origin, index - 7, index);
            }
        }
        for j in 1..=sectors {
            let index = origin + 1 + 7 * j;
            for i in [index + 1, index + 3, index + 5] {
                self.mesh.add_triangle(i - 7, i - 6, i);
                self.mesh.add_triangle(i, i - 6, i + 1);
            }
        }
    }

    fn needle(&mut self) {
        let Record { center, radius, label, large, edge, .. } = self.record;
        let needle = around(center, radius + if large { 12.0 } else { 6.0 }, 0.0);
        self.glow(needle, Vec2::splat(24.0 + self.energy * 40.0), self.ink(edge, 0.8));
        self.glow(center, Vec2::splat(label * 2.8), light(edge, 0.5 + self.energy * 0.45));
    }
}

fn uv(x: f32, y: f32) -> Pos2 {
    pos2(x / 512.0, y / 256.0)
}

/// Six octaves of noise, 512 by 128, seamless from left to right.
fn fog() -> Vec<f32> {
    let mut fog = vec![0.0; 512 * 128];
    for (octave, size) in [64, 32, 16, 8, 4, 2].into_iter().enumerate() {
        let ease = |n| {
            let f = n as f32 / size as f32;
            f * f * (3.0 - 2.0 * f)
        };
        let eases: Vec<f32> = (0..size).map(ease).collect();
        let row = |j: usize| -> Vec<f32> {
            let cell = |i| chance((octave * 100_000 + j * 512 + i % (512 / size)) as u32);
            let cells: Vec<f32> = (0..=512 / size).map(cell).collect();
            (0..512).map(|x| egui::lerp(cells[x / size]..=cells[x / size + 1], eases[x % size])).collect()
        };
        let mut next = row(0);
        for (j, band) in fog.chunks_mut(512 * size).enumerate() {
            let above = std::mem::replace(&mut next, row(j + 1));
            for (line, down) in band.chunks_mut(512).zip(&eases) {
                for ((fog, above), below) in line.iter_mut().zip(&above).zip(&next) {
                    *fog += egui::lerp(*above..=*below, *down) / (octave + 1) as f32;
                }
            }
        }
    }
    fog
}

/// Seamless turbulence above, point lights and a radial groove profile below.
fn atlas() -> ColorImage {
    let mut pixels = vec![Color32::TRANSPARENT; 512 * 256];
    let white = |x: f32| Color32::from_white_alpha((x * 255.0).round() as u8);
    let fog = fog();
    for y in 0..128 {
        let v = (y as f32 - 63.5) / 63.5;
        for x in 0..512 {
            let gas = ((fog[y * 512 + x] - 0.65) * 0.96).max(0.0);
            pixels[y * 512 + x] = white(gas * gas * (1.0 - v * v).powi(3));
        }
        for x in 0..128 {
            let u = (x as f32 - 63.5) / 63.5;
            let glow = |d: f32| (1.0 - d).max(0.0).powi(2) / (1.0 + 9.0 * d);
            let start = (128 + y) * 512;
            if y >= 4 {
                let v = (y as f32 - 65.5) / 61.5;
                pixels[start + x] = white(glow(u * u + v * v));
            }
            pixels[start + 192 + x] = white(glow(u * u));
        }
    }
    for x in 0..512 {
        pixels[129 * 512 + x] = white(if x % 8 < 2 { 1.0 } else { 0.48 });
    }
    ColorImage::new([512, 256], pixels)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::band::Note;
    use crate::protocol::AgentStatus;

    #[test]
    fn scheduled_notes_wait_and_simultaneous_notes_share_the_strongest_flare() {
        let groove = |touch, color| Groove {
            id: String::new(),
            title: String::new(),
            status: AgentStatus::Running,
            color,
            notes: [Note { at: 4.0, touch, weight: 0.5, hz: 440.0, pan: 0.0 }].into(),
        };
        let grooves = [groove(Touch::Look, Color32::RED), groove(Touch::Done, Color32::GREEN)];
        assert!(Pulse::at(3.99, &grooves).flares.is_empty());
        let pulse = Pulse::at(4.1, &grooves);
        assert_eq!(pulse.flares.len(), 1);
        assert_eq!(pulse.flares[0].color, Color32::GREEN);
        assert!(pulse.hit > 0.0 && pulse.warp > 0.0);
        let quiet = Pulse::at(5.5, &grooves);
        assert!(quiet.flares.is_empty());
        assert_eq!((quiet.hit, quiet.warp), (0.0, 0.0));
    }

    #[test]
    fn another_agents_completion_can_launch_a_wave_while_the_previous_chord_decays() {
        let chord = |start| Groove {
            id: String::new(),
            title: String::new(),
            status: AgentStatus::Idle,
            color: Color32::GREEN,
            notes: (0..4)
                .map(|i| Note { at: start + 0.25 * i as f64, touch: Touch::Done, weight: 0.5, hz: 440.0, pan: 0.0 })
                .collect(),
        };
        let grooves = [chord(4.0), chord(5.8)];
        assert_eq!(Pulse::at(4.9, &grooves).finished, Some(4.0));
        assert_eq!(Pulse::at(5.6, &grooves).finished, None);
        assert_eq!(Pulse::at(5.8, &grooves).finished, Some(5.8));
    }

    #[test]
    fn fog_is_the_sum_of_its_octaves_at_each_point() {
        let at = |x: usize, y: usize| {
            let mut sum = 0.0;
            for (octave, size) in [64, 32, 16, 8, 4, 2].into_iter().enumerate() {
                let cell = |i, j| chance((octave * 100_000 + j * 512 + i % (512 / size)) as u32);
                let ease = |n| {
                    let f = (n % size) as f32 / size as f32;
                    f * f * (3.0 - 2.0 * f)
                };
                let row = |j| egui::lerp(cell(x / size, j)..=cell(x / size + 1, j), ease(x));
                sum += egui::lerp(row(y / size)..=row(y / size + 1), ease(y)) / (octave + 1) as f32;
            }
            sum
        };
        let fog = fog();
        assert_eq!(fog.len(), 512 * 128);
        for (i, fog) in fog.iter().enumerate() {
            assert_eq!(*fog, at(i % 512, i / 512), "at {i}");
        }
    }

    #[test]
    fn the_sky_reuses_one_texture_and_stops_with_motion_off() {
        let ctx = egui::Context::default();
        let mut sky = Sky::default();
        let mut frame = |clock, moving| {
            crate::motion::tick(clock, moving);
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1280.0, 800.0))),
                time: Some(clock),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                let record = Record {
                    center: pos2(640.0, 352.0),
                    radius: 286.0,
                    label: 57.2,
                    large: true,
                    edge: Color32::WHITE,
                    text: Color32::WHITE,
                    mood: Mood::Aurora,
                    dark: true,
                    heat: 0.0,
                    ring: None,
                };
                sky.paint(ui.painter(), record, &[], clock, 0.6);
            });
            out.textures_delta.clear();
            let Shape::Mesh(mesh) = out.shapes.pop().unwrap().shape else { panic!("expected sky mesh") };
            assert!(mesh.is_valid() && !mesh.is_empty());
            assert!(mesh.vertices.iter().all(|v| v.pos.is_finite() && v.uv.is_finite()));
            mesh
        };
        let a = frame(0.0, true);
        let b = frame(0.15, true);
        assert_eq!(a.texture_id, b.texture_id);
        assert!(a.vertices != b.vertices);
        assert!(frame(0.2, false) == frame(2.0, false));
    }

    #[test]
    fn light_theme_flares_use_visible_alpha_ink() {
        let mut scene = Scene {
            lens: Lens::default(),
            mesh: Mesh::default(),
            time: 1.0,
            travel: 0.0,
            energy: 0.5,
            warp: 0.0,
            burst: 1.0,
            near: Color32::from_rgb(43, 243, 193),
            far: Color32::from_rgb(112, 96, 255),
            record: Record {
                center: pos2(640.0, 352.0),
                radius: 260.0,
                label: 52.0,
                large: true,
                edge: Color32::from_rgb(92, 205, 168),
                text: Color32::BLACK,
                mood: Mood::Aurora,
                dark: false,
                heat: 0.0,
                ring: None,
            },
        };
        scene.flare(Flare { age: 0.3, power: 1.0, color: Color32::from_rgb(43, 243, 193) });
        assert!(scene.mesh.vertices.iter().any(|v| v.color.a() > 0), "light theme flares must not be additive-only");
    }
}
