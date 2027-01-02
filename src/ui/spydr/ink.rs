//! Filled shapes and lines with soft edges, all in one mesh. Everything in the hive that moves is
//! drawn with it, so a frame adds no shape per bee or cell.

use crate::ui::widgets::{FxBuildHasher, FxHasher};
use egui::epaint::{Vertex, WHITE_UV};
use egui::{Color32, Mesh, Pos2, Vec2};
use std::cell::RefCell;
use std::collections::HashMap;
use std::f32::consts::TAU;
use std::hash::{Hash, Hasher};

/// A stamp is made anew when the size of its drawing changes by about one part in this many.
const SIZES: f32 = 20.0;
/// The most stamps that are kept. A hive in motion uses about a hundred.
const MOST_STAMPS: usize = 600;

thread_local! {
    static STAMPS: RefCell<HashMap<u64, Mesh, FxBuildHasher>> = RefCell::default();
}

/// Where a drawing stands: the place of its origin, and where its own axes point on screen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub at: Pos2,
    pub x: Vec2,
    pub y: Vec2,
}

impl Frame {
    pub const fn flat(at: Pos2, scale: f32) -> Self {
        Self { at, x: Vec2::new(scale, 0.0), y: Vec2::new(0.0, scale) }
    }

    pub fn to(&self, point: Vec2) -> Pos2 {
        self.at + self.x * point.x + self.y * point.y
    }

    /// The same drawing with a part of it turned by `angle` around `joint`.
    pub fn turned(&self, joint: Vec2, angle: f32) -> Self {
        let (sin, cos) = angle.sin_cos();
        let (x, y) = (self.x * cos + self.y * sin, self.y * cos - self.x * sin);
        Self { at: self.to(joint) - x * joint.x - y * joint.y, x, y }
    }

    /// The same drawing, larger or smaller around `joint`.
    pub fn sized(&self, joint: Vec2, by: Vec2) -> Self {
        let (x, y) = (self.x * by.x, self.y * by.y);
        Self { at: self.to(joint) - x * joint.x - y * joint.y, x, y }
    }

    /// Points on screen per unit of the drawing.
    pub fn scale(&self) -> f32 {
        self.y.length()
    }
}

pub struct Ink {
    pub mesh: Mesh,
    /// Half the width of the soft edge: half a pixel.
    soft: f32,
    /// Everything is drawn with this share of its strength, and with `behind` for the rest. What is made of
    /// several layers then fades as one, without the lower ones showing through.
    pub opacity: f32,
    pub behind: Color32,
    points: Vec<Pos2>,
    /// Stands for the colours that the drawings take from the theme.
    theme: u64,
}

impl Ink {
    pub fn new(pixels_per_point: f32, theme: u64) -> Self {
        let soft = 0.5 / pixels_per_point.max(0.1);
        Self { mesh: Mesh::default(), soft, opacity: 1.0, behind: Color32::TRANSPARENT, points: Vec::new(), theme }
    }

    /// Draws something that looks the same whenever `key` and the theme are the same. It is drawn once
    /// for each size, and copied from then on. `key` has to name all that `draw` depends on.
    pub fn stamp(&mut self, key: impl Hash, frame: &Frame, draw: impl FnOnce(&mut Self, &Frame)) {
        let step = (frame.scale().max(0.001).ln() * SIZES).round();
        let size = (step / SIZES).exp();
        let mut hasher = FxHasher::default();
        (key, step as i32, self.soft.to_bits(), self.theme).hash(&mut hasher);
        let key = hasher.finish();
        if !STAMPS.with_borrow(|stamps| stamps.contains_key(&key)) {
            let mut ink = Self::new(self.pixels(), self.theme);
            draw(&mut ink, &Frame::flat(Pos2::ZERO, size));
            STAMPS.with_borrow_mut(|stamps| {
                if stamps.len() >= MOST_STAMPS {
                    stamps.clear();
                }
                stamps.insert(key, ink.mesh);
            });
        }
        STAMPS.with_borrow(|stamps| {
            let stamp = &stamps[&key];
            let (at, x, y) = (frame.at, frame.x / size, frame.y / size);
            let first = self.mesh.vertices.len() as u32;
            let place = |v: &Vertex| Vertex { pos: at + x * v.pos.x + y * v.pos.y, uv: v.uv, color: v.color };
            self.mesh.vertices.extend(stamp.vertices.iter().map(place));
            if self.opacity < 1.0 {
                let (share, behind) = (self.opacity, self.behind);
                for v in &mut self.mesh.vertices[first as usize..] {
                    v.color = fade(v.color, share, behind);
                }
            }
            self.mesh.indices.extend(stamp.indices.iter().map(|i| first + i));
        });
    }

    /// Pixels per point.
    pub fn pixels(&self) -> f32 {
        0.5 / self.soft
    }

    fn vertex(&mut self, pos: Pos2, color: Color32) -> u32 {
        let index = self.mesh.vertices.len() as u32;
        self.mesh.vertices.push(Vertex { pos, uv: WHITE_UV, color });
        index
    }

    fn faded(&self, color: Color32) -> Color32 {
        if self.opacity >= 1.0 { color } else { fade(color, self.opacity, self.behind) }
    }

    /// Fills an outline that can be seen whole from `middle`. `shade` colours a point of the drawing.
    pub fn fill(
        &mut self,
        frame: &Frame,
        middle: Vec2,
        outline: impl IntoIterator<Item = Vec2>,
        shade: impl Fn(Vec2) -> Color32,
    ) {
        let mut points = std::mem::take(&mut self.points);
        points.clear();
        let center = self.vertex(frame.to(middle), self.faded(shade(middle)));
        for point in outline {
            points.push(frame.to(point));
            let color = self.faded(shade(point));
            // Both rings start on the line. They move apart once the neighbours are known.
            self.vertex(points[points.len() - 1], color);
            self.vertex(points[points.len() - 1], Color32::TRANSPARENT);
        }
        let n = points.len();
        if n < 3 {
            self.mesh.vertices.truncate(center as usize);
            self.points = points;
            return;
        }
        let area: f32 = (0..n).map(|i| cross(points[i].to_vec2(), points[(i + 1) % n].to_vec2())).sum();
        let side = if area < 0.0 { -1.0 } else { 1.0 };
        for i in 0..n {
            let out = miter(points[(i + n - 1) % n], points[i], points[(i + 1) % n]) * side * self.soft;
            let at = center as usize + 1 + 2 * i;
            self.mesh.vertices[at].pos -= out;
            self.mesh.vertices[at + 1].pos += out;
            let (a, b) = (center + 1 + 2 * i as u32, center + 1 + 2 * ((i + 1) % n) as u32);
            self.mesh.indices.extend_from_slice(&[center, a, b, a, a + 1, b + 1, a, b + 1, b]);
        }
        self.points = points;
    }

    /// Like [`Self::fill`], with an edge that fades over `spread` units.
    pub fn blur(&mut self, frame: &Frame, middle: Vec2, outline: impl IntoIterator<Item = Vec2>, spread: f32, color: Color32) {
        let soft = std::mem::replace(&mut self.soft, spread * 0.5 * frame.scale());
        self.fill(frame, middle, outline, |_| color);
        self.soft = soft;
    }

    /// An ellipse of `half` size, turned by `turn`.
    pub fn oval(&mut self, frame: &Frame, at: Vec2, half: Vec2, turn: f32, shade: impl Fn(Vec2) -> Color32) {
        let steps = corners(half.max_elem() * frame.scale());
        let (sin, cos) = turn.sin_cos();
        let outline = (0..steps).map(|i| {
            let p = Vec2::angled(TAU * i as f32 / steps as f32) * half;
            at + Vec2::new(p.x * cos - p.y * sin, p.x * sin + p.y * cos)
        });
        self.fill(frame, at, outline, shade);
    }

    pub fn dot(&mut self, frame: &Frame, at: Vec2, radius: f32, color: Color32) {
        self.oval(frame, at, Vec2::splat(radius), 0.0, |_| color);
    }

    /// A soft point, for what is too small to have a shape.
    pub fn speck(&mut self, at: Pos2, radius: f32, color: Color32) {
        let middle = self.vertex(at, self.faded(color));
        for way in [Vec2::RIGHT, Vec2::DOWN, Vec2::LEFT, Vec2::UP] {
            self.vertex(at + way * (radius + self.soft) * 1.5, Color32::TRANSPARENT);
        }
        for i in 0..4 {
            self.mesh.add_triangle(middle, middle + 1 + i, middle + 1 + (i + 1) % 4);
        }
    }

    /// A line through points, each with its width and colour. Widths are in units of the drawing.
    pub fn line(&mut self, frame: &Frame, points: impl IntoIterator<Item = (Vec2, f32, Color32)>, closed: bool) {
        let first = self.mesh.vertices.len();
        let mut line = std::mem::take(&mut self.points);
        line.clear();
        for (point, width, color) in points {
            let at = frame.to(point);
            line.push(at);
            let wide = width * 0.5 * frame.scale();
            // Thinner than a pixel, a line gets fainter instead.
            let color = self.faded(color.gamma_multiply((wide / self.soft).min(1.0)));
            let half = Vec2::new(wide.max(self.soft), 0.0);
            self.vertex(at + half, Color32::TRANSPARENT);
            self.vertex(at, color);
            self.vertex(at, color);
            self.vertex(at, Color32::TRANSPARENT);
        }
        let n = line.len();
        if n < 2 {
            self.mesh.vertices.truncate(first);
            self.points = line;
            return;
        }
        for i in 0..n {
            let (before, after) = if closed { ((i + n - 1) % n, (i + 1) % n) } else { (i.saturating_sub(1), (i + 1).min(n - 1)) };
            let out = miter(line[before], line[i], line[after]);
            let at = first + 4 * i;
            let wide = self.mesh.vertices[at].pos.x - line[i].x;
            for (k, far) in [wide + self.soft, wide - self.soft, self.soft - wide, -wide - self.soft].into_iter().enumerate() {
                self.mesh.vertices[at + k].pos = line[i] + out * far;
            }
            if i + 1 < n || closed {
                let (a, b) = (at as u32, (first + 4 * ((i + 1) % n)) as u32);
                for k in 0..3 {
                    self.mesh.indices.extend_from_slice(&[a + k, a + k + 1, b + k, b + k, a + k + 1, b + k + 1]);
                }
            }
        }
        self.points = line;
    }
}

/// `share` of a colour, and `behind` for the rest of it.
fn fade(mut color: Color32, share: f32, behind: Color32) -> Color32 {
    let share = (share.clamp(0.0, 1.0) * 256.0) as u32;
    let rest = (256 - share) * u32::from(color.a());
    for part in 0..4 {
        color[part] = ((u32::from(color[part]) * share + u32::from(behind[part]) * rest / 255) >> 8) as u8;
    }
    color
}

fn cross(a: Vec2, b: Vec2) -> f32 {
    a.x * b.y - a.y * b.x
}

/// How many corners make a circle of this radius on screen look round.
fn corners(radius: f32) -> usize {
    ((radius * 2.2).sqrt() * 4.0).clamp(8.0, 40.0) as usize
}

/// The way out of a corner, longer where it is sharp so that both sides move equally far.
fn miter(before: Pos2, at: Pos2, after: Pos2) -> Vec2 {
    let (a, b) = ((at - before).normalized(), (after - at).normalized());
    // At the end of a line one of the two is nothing.
    let (a, b) = (if a == Vec2::ZERO { b } else { a }, if b == Vec2::ZERO { a } else { b });
    let (a, b) = (Vec2::new(a.y, -a.x), Vec2::new(b.y, -b.x));
    (a + b) / (1.0 + a.dot(b)).max(0.35)
}

/// A curve through `a` and `c` that bends towards `b`.
pub fn bend(a: Vec2, b: Vec2, c: Vec2, way: f32) -> Vec2 {
    let back = 1.0 - way;
    a * (back * back) + b * (2.0 * back * way) + c * (way * way)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_fades_keeps_its_cover_and_takes_the_colour_behind_it() {
        let (ink, paper) = (Color32::from_gray(40), Color32::from_gray(240));
        assert_eq!(fade(ink, 1.0, paper), ink);
        assert_eq!(fade(ink, 0.0, paper), paper);
        let half = fade(ink, 0.5, paper);
        assert!(half.a() >= 254 && half.r().abs_diff(140) < 2, "{half:?}");
        // Without a colour behind it, it gets transparent, and the soft edge of a shape stays clear.
        assert!(fade(ink, 0.5, Color32::TRANSPARENT).a().abs_diff(128) < 2);
        assert_eq!(fade(Color32::TRANSPARENT, 0.5, paper), Color32::TRANSPARENT);
    }

    #[test]
    fn shapes_have_a_soft_edge_of_one_pixel_outside_and_inside() {
        for turn in [1.0, -1.0] {
            let mut ink = Ink::new(2.0, 0);
            let square = [(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)].map(|(x, y)| Vec2::new(x * turn, y));
            ink.fill(&Frame::flat(Pos2::ZERO, 1.0), Vec2::new(5.0 * turn, 5.0), square, |_| Color32::RED);
            let solid = ink.mesh.vertices.iter().filter(|v| v.color == Color32::RED).map(|v| v.pos);
            let clear = ink.mesh.vertices.iter().filter(|v| v.color == Color32::TRANSPARENT).map(|v| v.pos);
            let (solid, clear) = (egui::Rect::from_points(&solid.collect::<Vec<_>>()), egui::Rect::from_points(&clear.collect::<Vec<_>>()));
            assert!((solid.width() - 9.5).abs() < 1e-3 && (clear.width() - 10.5).abs() < 1e-3, "{solid:?} {clear:?}");
            assert!(ink.mesh.is_valid());
        }
    }

    #[test]
    fn a_frame_turns_and_grows_around_its_joint() {
        let frame = Frame::flat(Pos2::new(3.0, 4.0), 2.0);
        let joint = Vec2::new(5.0, -1.0);
        for other in [frame.turned(joint, 0.7), frame.sized(joint, Vec2::new(0.4, 2.0))] {
            assert!((other.to(joint) - frame.to(joint)).length() < 1e-3);
        }
        let quarter = frame.turned(Vec2::ZERO, TAU / 4.0).to(Vec2::X);
        assert!((quarter - Pos2::new(3.0, 6.0)).length() < 1e-3, "{quarter:?}");
    }

    #[test]
    fn lines_thinner_than_a_pixel_get_fainter_and_empty_ones_draw_nothing() {
        let mut ink = Ink::new(1.0, 0);
        let frame = Frame::flat(Pos2::ZERO, 1.0);
        ink.line(&frame, [(Vec2::ZERO, 1.0, Color32::RED)], false);
        ink.fill(&frame, Vec2::ZERO, [Vec2::X, Vec2::Y], |_| Color32::RED);
        assert!(ink.mesh.is_empty() && ink.mesh.vertices.is_empty());
        ink.line(&frame, [(Vec2::ZERO, 0.25, Color32::RED), (Vec2::X * 9.0, 0.25, Color32::RED)], false);
        let most = ink.mesh.vertices.iter().map(|v| v.color.a()).max().unwrap();
        assert!((60..=68).contains(&most), "{most}");
    }

    #[test]
    fn a_stamp_is_drawn_once_and_looks_like_the_drawing_wherever_it_stands() {
        let drawn = std::cell::Cell::new(0);
        let square = |ink: &mut Ink, frame: &Frame| {
            drawn.set(drawn.get() + 1);
            ink.fill(frame, Vec2::splat(5.0), [Vec2::ZERO, Vec2::X * 10.0, Vec2::splat(10.0), Vec2::Y * 10.0], |_| Color32::RED);
        };
        let frames = [Frame::flat(Pos2::new(7.0, 9.0), 1.5), Frame::flat(Pos2::new(70.0, -9.0), 1.5).turned(Vec2::X, 0.4)];
        for frame in frames {
            let (mut live, mut stamped) = (Ink::new(2.0, 77), Ink::new(2.0, 77));
            square(&mut live, &frame);
            stamped.stamp("square", &frame, square);
            assert_eq!(live.mesh.indices, stamped.mesh.indices);
            for (a, b) in live.mesh.vertices.iter().zip(&stamped.mesh.vertices) {
                assert!(a.pos.distance(b.pos) < 0.02 && a.color == b.color, "{a:?} {b:?}");
            }
        }
        // Two that were drawn for comparison, and the stamp.
        assert_eq!(drawn.get(), 3);
        for (key, theme, pixels, size) in [("other", 77, 2.0, 1.5), ("square", 78, 2.0, 1.5), ("square", 77, 1.0, 1.5), ("square", 77, 2.0, 1.8)] {
            let before = drawn.get();
            for _ in 0..3 {
                Ink::new(pixels, theme).stamp(key, &Frame::flat(Pos2::ZERO, size), square);
            }
            assert_eq!(drawn.get(), before + 1, "{key} {theme} {pixels} {size}");
        }
    }

    #[test]
    fn the_number_of_stamps_is_bounded() {
        let mut ink = Ink::new(1.0, 5);
        for i in 0..MOST_STAMPS * 2 + 10 {
            ink.stamp(i, &Frame::flat(Pos2::ZERO, 1.0), |ink, frame| ink.dot(frame, Vec2::ZERO, 1.0, Color32::RED));
            assert!(STAMPS.with_borrow(HashMap::len) <= MOST_STAMPS);
        }
    }
}
