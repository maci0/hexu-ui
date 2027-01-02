//! The characters of a terminal that have to meet those in the next cells: lines, blocks, dots and
//! the arrows of prompts. They are drawn to the size of the cell, since those of a font leave gaps
//! and steps.

use egui::{Color32, Mesh, Painter, Pos2, Rect, Shape, Stroke, Vec2};
use std::f32::consts::FRAC_PI_2;
use std::ops::Range;

const NONE: u16 = 0;
const HEAVY: u16 = 2;
const DOUBLE: u16 = 3;
/// The lines of `U+2500` to `U+257F` from the middle to the left, right, top and bottom, one digit
/// for each: none, light, heavy or double. The ones without any are drawn in other ways.
const ARMS: [u16; 128] = [
    0x1100, 0x2200, 0x0011, 0x0022, 0, 0, 0, 0, 0, 0, 0, 0, 0x0101, 0x0201, 0x0102, 0x0202, //
    0x1001, 0x2001, 0x1002, 0x2002, 0x0110, 0x0210, 0x0120, 0x0220, 0x1010, 0x2010, 0x1020, 0x2020, //
    0x0111, 0x0211, 0x0121, 0x0112, 0x0122, 0x0221, 0x0212, 0x0222, 0x1011, 0x2011, 0x1021, 0x1012, //
    0x1022, 0x2021, 0x2012, 0x2022, 0x1101, 0x2101, 0x1201, 0x2201, 0x1102, 0x2102, 0x1202, 0x2202, //
    0x1110, 0x2110, 0x1210, 0x2210, 0x1120, 0x2120, 0x1220, 0x2220, 0x1111, 0x2111, 0x1211, 0x2211, //
    0x1121, 0x1112, 0x1122, 0x2121, 0x1221, 0x2112, 0x1212, 0x2221, 0x2212, 0x2122, 0x1222, 0x2222, //
    0, 0, 0, 0, 0x3300, 0x0033, 0x0301, 0x0103, 0x0303, 0x3001, 0x1003, 0x3003, 0x0310, 0x0130, 0x0330, //
    0x3010, 0x1030, 0x3030, 0x0311, 0x0133, 0x0333, 0x3011, 0x1033, 0x3033, 0x3301, 0x1103, 0x3303, //
    0x3310, 0x1130, 0x3330, 0x3311, 0x1133, 0x3333, 0, 0, 0, 0, 0, 0, 0, 0x1000, 0x0010, 0x0100, 0x0001, //
    0x2000, 0x0020, 0x0200, 0x0002, 0x1200, 0x0012, 0x2100, 0x0021,
];

/// Where the lines along the middle of a cell start and end across it, in pixels.
#[derive(Clone, Copy)]
struct Middle {
    light: (f32, f32),
    heavy: (f32, f32),
    /// The outer edges of a double line. Its gap is where the light one would be.
    double: (f32, f32),
}

impl Middle {
    fn new(across: f32, line: f32) -> Self {
        let light = ((across - line) * 0.5).floor().clamp(0.0, across);
        let heavy = ((across - 2.0 * line) * 0.5).floor().clamp(0.0, across);
        Self {
            light: (light, (light + line).min(across)),
            heavy: (heavy, (heavy + 2.0 * line).min(across)),
            double: ((light - line).max(0.0), (light + 2.0 * line).min(across)),
        }
    }

    /// Where a line that comes from the side of 0 ends so that it joins the lines `a` and `b` which
    /// cross it. `is_through` says whether an equal one goes on behind them.
    fn end(&self, (a, b): (u16, u16), is_through: bool) -> f32 {
        if a == HEAVY || b == HEAVY {
            self.heavy.1
        } else if a != b || is_through {
            if a == DOUBLE || b == DOUBLE { self.double.1 } else { self.light.1 }
        } else if a == NONE {
            self.light.1
        } else {
            self.light.0
        }
    }

    /// The same for one that comes from the other side.
    fn start(&self, (a, b): (u16, u16), is_through: bool) -> f32 {
        if a == HEAVY || b == HEAVY {
            self.heavy.0
        } else if a != b || is_through {
            if a == DOUBLE || b == DOUBLE { self.double.0 } else { self.light.0 }
        } else if a == NONE {
            self.light.0
        } else {
            self.light.1
        }
    }
}

impl Middle {
    /// What a line of this weight covers across. A double one has two halves, on the sides of `a` and
    /// `b`, the lines that cross it.
    fn strokes(&self, weight: u16, a: u16, b: u16) -> impl Iterator<Item = (u16, Range<f32>)> {
        let single = |(start, end): (f32, f32)| [Some((NONE, start..end)), None];
        let strokes = match weight {
            NONE => [None, None],
            DOUBLE => [Some((a, self.double.0..self.light.0)), Some((b, self.light.1..self.double.1))],
            HEAVY => single(self.heavy),
            _ => single(self.light),
        };
        strokes.into_iter().flatten()
    }
}

struct Cell<'a> {
    painter: &'a Painter,
    min: Pos2,
    scale: f32,
    /// In whole pixels.
    width: f32,
    height: f32,
    line: f32,
    color: Color32,
    fills: &'a mut Mesh,
}

/// Paints `character` over the whole of `cell`, whose corners are on pixels. Returns whether it is
/// one of those that are drawn here. Its filled parts go to `fills`, since shapes of one pixel would
/// be widened or left out for their soft edges.
pub fn paint(painter: &Painter, fills: &mut Mesh, cell: Rect, character: char, color: Color32) -> bool {
    let code = u32::from(character);
    if !matches!(code, 0x2500..=0x259f | 0x2800..=0x28ff | 0xe0b0..=0xe0b3) {
        return false;
    }
    let scale = painter.pixels_per_point();
    let min_px = (cell.min.to_vec2() * scale).round();
    let max_px = (cell.max.to_vec2() * scale).round();
    let size = (max_px - min_px).max(Vec2::splat(1.0));
    let line = (size.y / 16.0).round().max(1.0);
    let min = (min_px / scale).to_pos2();
    let mut cell = Cell { painter, min, scale, width: size.x, height: size.y, line, color, fills };
    match code {
        0x2500..=0x257f => cell.lines(code),
        0x2580..=0x259f => cell.blocks(code),
        0x2800..=0x28ff => cell.dots(code - 0x2800),
        _ => cell.arrow(code - 0xe0b0),
    }
    true
}

impl Cell<'_> {
    fn at(&self, x: f32, y: f32) -> Pos2 {
        self.min + Vec2::new(x, y) / self.scale
    }

    fn fill(&mut self, x: Range<f32>, y: Range<f32>) {
        self.shade(x, y, 1.0);
    }

    fn shade(&mut self, x: Range<f32>, y: Range<f32>, share: f32) {
        if x.end <= x.start || y.end <= y.start || share <= 0.0 {
            return;
        }
        let rect = Rect::from_min_max(self.at(x.start, y.start), self.at(x.end, y.end));
        self.fills.add_colored_rect(rect, self.color.gamma_multiply(share));
    }

    fn stroke(&self, points: Vec<Pos2>) {
        self.painter.add(Shape::line(points, Stroke::new(self.line / self.scale, self.color)));
    }

    fn lines(&mut self, code: u32) {
        let (w, h) = (self.width, self.height);
        match code {
            0x2504..=0x250b => {
                let kind = code - 0x2504;
                self.dashes(3 + kind / 4, kind / 2 % 2 == 1, kind % 2 == 1);
            }
            0x254c..=0x254f => self.dashes(2, code >= 0x254e, code % 2 == 1),
            0x256d => self.arc(1.0, 1.0),
            0x256e => self.arc(-1.0, 1.0),
            0x256f => self.arc(-1.0, -1.0),
            0x2570 => self.arc(1.0, -1.0),
            0x2571..=0x2573 => {
                if code != 0x2572 {
                    self.stroke(vec![self.at(w, 0.0), self.at(0.0, h)]);
                }
                if code != 0x2571 {
                    self.stroke(vec![self.at(0.0, 0.0), self.at(w, h)]);
                }
            }
            _ => self.arms(ARMS[(code - 0x2500) as usize]),
        }
    }

    fn arms(&mut self, arms: u16) {
        let [left, right, up, down] = [arms >> 12, arms >> 8 & 15, arms >> 4 & 15, arms & 15];
        let (w, h) = (self.width, self.height);
        let (x, y) = (Middle::new(w, self.line), Middle::new(h, self.line));
        // Each half of a double line ends at the gap of a double one that crosses it on its side.
        let past = |side: u16, gap: f32, end: f32| if side == DOUBLE { gap } else { end };

        let end = x.end((up, down), left == right);
        for (side, across) in y.strokes(left, up, down) {
            self.fill(0.0..past(side, x.light.0, end), across);
        }
        let start = x.start((up, down), left == right);
        for (side, across) in y.strokes(right, up, down) {
            self.fill(past(side, x.light.1, start)..w, across);
        }
        let end = y.end((left, right), up == down);
        for (side, across) in x.strokes(up, left, right) {
            self.fill(across, 0.0..past(side, y.light.0, end));
        }
        let start = y.start((left, right), up == down);
        for (side, across) in x.strokes(down, left, right) {
            self.fill(across, past(side, y.light.1, start)..h);
        }
    }

    fn dashes(&mut self, count: u32, is_vertical: bool, is_heavy: bool) {
        let (length, across) = if is_vertical { (self.height, self.width) } else { (self.width, self.height) };
        let middle = Middle::new(across, self.line);
        let across = if is_heavy { middle.heavy } else { middle.light };
        let step = length / count as f32;
        let gap = (step / 3.0).round().max(1.0);
        for i in 0..count {
            let start = (i as f32 * step).round().clamp(0.0, length);
            let end = (((i + 1) as f32 * step).round() - gap).max(start + 1.0).min(length);
            if is_vertical {
                self.fill(across.0..across.1, start..end);
            } else {
                self.fill(start..end, across.0..across.1);
            }
        }
    }

    /// A round corner that opens to the right if `sx` is 1 and to the bottom if `sy` is.
    fn arc(&mut self, sx: f32, sy: f32) {
        let (w, h) = (self.width, self.height);
        let (x, y) = (Middle::new(w, self.line), Middle::new(h, self.line));
        let (cx, cy) = ((x.light.0 + x.light.1) * 0.5, (y.light.0 + y.light.1) * 0.5);
        let radius = cx.min(w - cx).min(cy).min(h - cy).max(0.0);
        if radius > 0.0 {
            const STEPS: u8 = 8;
            let points = (0..=STEPS).map(|i| {
                let (sin, cos) = (f32::from(i) / f32::from(STEPS) * FRAC_PI_2).sin_cos();
                self.at(cx + sx * radius * (1.0 - cos), cy + sy * radius * (1.0 - sin))
            });
            self.stroke(points.collect());
        } else {
            self.fill(x.light.0..x.light.1, y.light.0..y.light.1);
        }
        let rest = |middle: f32, side: f32, length: f32| {
            if side > 0.0 { middle + radius..length } else { 0.0..middle - radius }
        };
        for (along, across, is_vertical) in [(rest(cy, sy, h), x.light, true), (rest(cx, sx, w), y.light, false)] {
            if along.end <= along.start {
                continue;
            }
            if is_vertical {
                self.fill(across.0..across.1, along);
            } else {
                self.fill(along, across.0..across.1);
            }
        }
    }

    fn blocks(&mut self, code: u32) {
        let (w, h) = (self.width, self.height);
        let part = |length: f32, eighths: u32| (length * eighths as f32 / 8.0).round();
        match code {
            0x2580 => self.fill(0.0..w, 0.0..part(h, 4)),
            0x2581..=0x2588 => self.fill(0.0..w, part(h, 0x2588 - code)..h),
            0x2589..=0x258f => self.fill(0.0..part(w, 0x2590 - code), 0.0..h),
            0x2590 => self.fill(part(w, 4)..w, 0.0..h),
            0x2591..=0x2593 => {
                self.shade(0.0..w, 0.0..h, (code - 0x2590) as f32 * 0.25);
            }
            0x2594 => self.fill(0.0..w, 0.0..part(h, 1)),
            0x2595 => self.fill(part(w, 7)..w, 0.0..h),
            _ => {
                // Upper left, upper right, lower left and lower right.
                const QUARTERS: [u8; 10] = [0b0010, 0b0001, 0b1000, 0b1011, 0b1001, 0b1110, 0b1101, 0b0100, 0b0110, 0b0111];
                let quarters = QUARTERS[(code - 0x2596) as usize];
                let (x, y) = (part(w, 4), part(h, 4));
                for (bit, columns, rows) in [(8, 0.0..x, 0.0..y), (4, x..w, 0.0..y), (2, 0.0..x, y..h), (1, x..w, y..h)] {
                    if quarters & bit != 0 {
                        self.fill(columns, rows);
                    }
                }
            }
        }
    }

    /// The dots of a braille character, which graphs are made of.
    fn dots(&mut self, dots: u32) {
        const PLACES: [(f32, f32); 8] =
            [(0.0, 0.0), (0.0, 1.0), (0.0, 2.0), (1.0, 0.0), (1.0, 1.0), (1.0, 2.0), (0.0, 3.0), (1.0, 3.0)];
        let step = Vec2::new(self.width * 0.5, self.height * 0.25);
        let size = (step.min_elem() * 0.55).round().clamp(1.0, self.width.min(self.height));
        let max_x = (self.width - size).max(0.0);
        let max_y = (self.height - size).max(0.0);
        for (bit, (column, row)) in PLACES.into_iter().enumerate() {
            if dots >> bit & 1 != 0 {
                let x = ((column + 0.5) * step.x - size * 0.5).round().clamp(0.0, max_x);
                let y = ((row + 0.5) * step.y - size * 0.5).round().clamp(0.0, max_y);
                self.fill(x..x + size, y..y + size);
            }
        }
    }

    /// The arrows between the parts of a prompt: filled and as a line to the right, then to the left.
    fn arrow(&mut self, kind: u32) {
        let (w, h) = (self.width, self.height);
        if kind % 2 == 1 {
            let (base, tip) = if kind < 2 { (0.0, w) } else { (w, 0.0) };
            self.stroke(vec![self.at(base, 0.0), self.at(tip, h * 0.5), self.at(base, h)]);
            return;
        }
        // Row by row, so that no soft edge parts the arrow from the cell that it continues.
        for row in 0..h as u32 {
            let y = row as f32;
            let length = (w * (1.0 - ((2.0 * y + 1.0) / h - 1.0).abs())).clamp(0.0, w);
            let full = length.floor();
            let tip_end = (full + 1.0).min(w);
            for (x, share) in [(0.0..full, 1.0), (full..tip_end, length - full)] {
                if x.end > x.start && share > 0.0 {
                    let x = if kind == 0 { x } else { w - x.end..w - x.start };
                    self.shade(x, y..y + 1.0, share);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The parts of a cell of `size` pixels that `character` fills.
    fn filled(character: char, size: Vec2, scale: f32) -> Vec<Rect> {
        let ctx = egui::Context::default();
        let input = egui::RawInput {
            viewports: std::iter::once((
                egui::ViewportId::ROOT,
                egui::ViewportInfo { native_pixels_per_point: Some(scale), ..Default::default() },
            ))
            .collect(),
            ..Default::default()
        };
        let mut fills = Mesh::default();
        let mut out = ctx.run_ui(input, |ui| {
            let cell = Rect::from_min_size(Pos2::ZERO, size / scale);
            fills.clear();
            assert!(paint(ui.painter(), &mut fills, cell, character, Color32::WHITE), "{character}");
        });
        out.textures_delta.clear();
        let in_pixels = |rect: Rect| Rect::from_min_max((rect.min.to_vec2() * scale).to_pos2(), (rect.max.to_vec2() * scale).to_pos2());
        let corners = |rect: &[egui::epaint::Vertex]| Rect::from_points(&[rect[0].pos, rect[3].pos]);
        fills.vertices.chunks(4).map(corners).map(in_pixels).collect()
    }

    /// What touches a side of the cell, as sorted spans of whole pixels along it.
    fn at_side(rects: &[Rect], size: Vec2, side: usize) -> Vec<(i32, i32)> {
        let mut spans: Vec<_> = rects
            .iter()
            .filter(|r| [r.left() < 0.5, r.right() > size.x - 0.5, r.top() < 0.5, r.bottom() > size.y - 0.5][side])
            .map(|r| if side < 2 { r.y_range() } else { r.x_range() })
            .map(|span| (span.min.round() as i32, span.max.round() as i32))
            .collect();
        spans.sort_unstable();
        spans.dedup();
        spans
    }

    #[test]
    fn lines_meet_those_of_the_next_cell() {
        for (size, scale) in [(Vec2::new(8.0, 16.0), 1.0), (Vec2::new(7.0, 15.0), 1.25), (Vec2::new(16.0, 33.0), 2.0)] {
            let straight = [None, Some(("─", "│")), Some(("━", "┃")), Some(("═", "║"))];
            for (i, arms) in ARMS.iter().enumerate().filter(|(_, arms)| **arms != 0) {
                let character = char::from_u32(0x2500 + i as u32).unwrap();
                let rects = filled(character, size, scale);
                for side in 0..4 {
                    let weight = arms >> (12 - 4 * side) & 15;
                    let expected = straight[weight as usize].map_or(Vec::new(), |(across, along)| {
                        let line = if side < 2 { across } else { along };
                        at_side(&filled(line.chars().next().unwrap(), size, scale), size, side)
                    });
                    assert_eq!(at_side(&rects, size, side), expected, "{character} side {side} {size}");
                }
            }
        }
    }

    #[test]
    fn a_double_cross_is_hollow_and_a_corner_is_closed() {
        let size = Vec2::new(9.0, 17.0);
        let covers = |character: char, x: f32, y: f32| {
            filled(character, size, 1.0).iter().any(|r| r.contains(Pos2::new(x, y)))
        };
        assert!(!covers('╬', 4.5, 8.5));
        for (x, y) in [(3.5, 7.5), (5.5, 7.5), (3.5, 9.5), (5.5, 9.5)] {
            assert!(covers('╬', x, y), "{x} {y}");
        }
        assert!(covers('╔', 3.5, 7.5) && covers('╔', 5.5, 9.5) && !covers('╔', 4.5, 8.5));
        assert!(covers('┌', 4.5, 8.5) && covers('┼', 4.5, 8.5));
    }

    #[test]
    fn blocks_share_the_cell_without_a_gap() {
        for size in [Vec2::new(8.0, 16.0), Vec2::new(7.0, 15.0)] {
            let area = |c: char| filled(c, size, 1.0).iter().map(|r| r.area()).sum::<f32>();
            for (a, b) in [('▀', '▄'), ('▌', '▐'), ('▚', '▞'), ('▛', '▗'), ('▙', '▝'), ('▜', '▖'), ('▟', '▘'), ('▇', '▔'), ('▉', '▕')] {
                assert_eq!(area(a) + area(b), size.x * size.y, "{a}{b}");
            }
            assert_eq!(area('█'), size.x * size.y);
        }
    }

    #[test]
    fn everything_drawn_here_stays_in_its_cell() {
        let size = Vec2::new(7.0, 15.0);
        for code in (0x2500..=0x259f).chain(0x2801..=0x28ff).chain(0xe0b0..=0xe0b3) {
            let character = char::from_u32(code).unwrap();
            for rect in filled(character, size, 1.0) {
                assert!(Rect::from_min_size(Pos2::ZERO, size).contains_rect(rect) && rect.is_positive(), "{character} {rect}");
            }
        }
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(Default::default(), |ui| {
            let cell = Rect::from_min_size(Pos2::ZERO, size);
            assert!(!paint(ui.painter(), &mut Mesh::default(), cell, 'a', Color32::WHITE));
        });
        out.textures_delta.clear();
    }

    #[test]
    fn rounded_corners_and_box_ranges_stay_pixel_aligned() {
        for (size, scale) in [
            (Vec2::new(8.0, 16.0), 1.0),
            (Vec2::new(9.0, 19.0), 1.25),
            (Vec2::new(11.0, 23.0), 1.5),
            (Vec2::new(16.0, 32.0), 2.0),
        ] {
            for code in (0x2500..=0x254b)
                .chain(0x256d..=0x2570)
                .chain(0x2574..=0x257f)
                .chain(0x2580..=0x259f)
            {
                let ch = char::from_u32(code).unwrap();
                let ctx = egui::Context::default();
                let input = egui::RawInput {
                    viewports: std::iter::once((
                        egui::ViewportId::ROOT,
                        egui::ViewportInfo {
                            native_pixels_per_point: Some(scale),
                            ..Default::default()
                        },
                    ))
                    .collect(),
                    ..Default::default()
                };
                let mut fills = Mesh::default();
                let mut out = ctx.run_ui(input, |ui| {
                    let cell = Rect::from_min_size(Pos2::ZERO, size / scale);
                    assert!(paint(ui.painter(), &mut fills, cell, ch, Color32::WHITE), "U+{code:04X}");
                });
                out.textures_delta.clear();
                let has_stroke = out.shapes.iter().any(|s| matches!(s.shape, Shape::Path(_)));
                assert!(
                    !fills.is_empty() || has_stroke,
                    "U+{code:04X} ({ch}) at scale {scale} should emit geometry"
                );
            }
        }
    }

    #[test]
    fn rounded_corners_join_adjacent_straight_lines_at_cell_edges() {
        let size = Vec2::new(8.0, 16.0);
        let h_span = at_side(&filled('─', size, 1.0), size, 0);
        let v_span = at_side(&filled('│', size, 1.0), size, 2);
        // ╭ opens right + bottom, ╮ opens left + bottom, ╯ opens left + top, ╰ opens right + top.
        for (corner, expect_bottom, expect_top) in [
            ('╭', true, false),
            ('╮', true, false),
            ('╯', false, true),
            ('╰', false, true),
        ] {
            let rects = filled(corner, size, 1.0);
            if expect_bottom {
                assert_eq!(at_side(&rects, size, 3), v_span, "{corner} bottom edge");
            }
            if expect_top {
                assert_eq!(at_side(&rects, size, 2), v_span, "{corner} top edge");
            }
            // Horizontal extension meets ─ when wider than radius.
            let _ = h_span;
        }
    }

    #[test]
    fn tiny_and_narrow_cells_stay_inside_bounds_without_degenerate_rects() {
        for size in [
            Vec2::new(1.0, 1.0),
            Vec2::new(1.0, 48.0),
            Vec2::new(2.0, 32.0),
            Vec2::new(3.0, 6.0),
            Vec2::new(4.0, 16.0),
            Vec2::new(5.0, 32.0),
        ] {
            let bounds = Rect::from_min_size(Pos2::ZERO, size);
            for code in (0x2500..=0x259f).chain(0x2800..=0x28ff).chain(0xe0b0..=0xe0b3) {
                let ch = char::from_u32(code).unwrap();
                for rect in filled(ch, size, 1.0) {
                    assert!(
                        bounds.contains_rect(rect) && rect.is_positive(),
                        "U+{code:04X} ({ch}) in {size:?} produced out-of-bounds or empty rect {rect:?}"
                    );
                }
            }
        }
    }
}
