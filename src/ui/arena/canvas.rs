//! A picture of whole art pixels: every position is rounded to the grid before it is painted.

use super::art::Sheet;
use egui::{Color32, Mesh, Painter, Pos2, Rect, Shape, TextureHandle, TextureId, Vec2, pos2, vec2};

/// The rows of a letter: seven above the line and two for the tails below it.
const ROWS: usize = 9;

/// Letters are up to 5 pixels wide. One row a byte, the leftmost pixel in bit 4, from the space on.
/// The last one is the ellipsis.
#[rustfmt::skip]
const GLYPHS: [[u8; ROWS]; 96] = [
    [0, 0, 0, 0, 0, 0, 0, 0, 0], [4, 4, 4, 4, 4, 0, 4, 0, 0], [10, 10, 10, 0, 0, 0, 0, 0, 0],
    [10, 10, 31, 10, 31, 10, 10, 0, 0], [4, 15, 20, 14, 5, 30, 4, 0, 0], [24, 25, 2, 4, 8, 19, 3, 0, 0],
    [12, 18, 20, 8, 21, 18, 13, 0, 0], [4, 4, 8, 0, 0, 0, 0, 0, 0], [2, 4, 8, 8, 8, 4, 2, 0, 0],
    [8, 4, 2, 2, 2, 4, 8, 0, 0], [0, 4, 21, 14, 21, 4, 0, 0, 0], [0, 4, 4, 31, 4, 4, 0, 0, 0],
    [0, 0, 0, 0, 0, 12, 12, 4, 8], [0, 0, 0, 14, 0, 0, 0, 0, 0], [0, 0, 0, 0, 0, 12, 12, 0, 0],
    [0, 1, 2, 4, 8, 16, 0, 0, 0], [14, 17, 17, 17, 17, 17, 14, 0, 0], [4, 12, 4, 4, 4, 4, 14, 0, 0],
    [14, 17, 1, 2, 4, 8, 31, 0, 0], [31, 2, 4, 2, 1, 17, 14, 0, 0], [2, 6, 10, 18, 31, 2, 2, 0, 0],
    [31, 16, 30, 1, 1, 17, 14, 0, 0], [6, 8, 16, 30, 17, 17, 14, 0, 0], [31, 1, 2, 4, 8, 8, 8, 0, 0],
    [14, 17, 17, 14, 17, 17, 14, 0, 0], [14, 17, 17, 15, 1, 2, 12, 0, 0], [0, 12, 12, 0, 12, 12, 0, 0, 0],
    [0, 0, 12, 12, 0, 12, 12, 4, 8], [2, 4, 8, 16, 8, 4, 2, 0, 0], [0, 0, 31, 0, 31, 0, 0, 0, 0],
    [8, 4, 2, 1, 2, 4, 8, 0, 0], [14, 17, 1, 2, 4, 0, 4, 0, 0], [14, 17, 1, 13, 21, 21, 14, 0, 0],
    [14, 17, 17, 17, 31, 17, 17, 0, 0], [30, 17, 17, 30, 17, 17, 30, 0, 0], [14, 17, 16, 16, 16, 17, 14, 0, 0],
    [28, 18, 17, 17, 17, 18, 28, 0, 0], [31, 16, 16, 30, 16, 16, 31, 0, 0], [31, 16, 16, 30, 16, 16, 16, 0, 0],
    [14, 17, 16, 23, 17, 17, 15, 0, 0], [17, 17, 17, 31, 17, 17, 17, 0, 0], [14, 4, 4, 4, 4, 4, 14, 0, 0],
    [7, 2, 2, 2, 2, 18, 12, 0, 0], [17, 18, 20, 24, 20, 18, 17, 0, 0], [16, 16, 16, 16, 16, 16, 31, 0, 0],
    [17, 27, 21, 21, 17, 17, 17, 0, 0], [17, 17, 25, 21, 19, 17, 17, 0, 0], [14, 17, 17, 17, 17, 17, 14, 0, 0],
    [30, 17, 17, 30, 16, 16, 16, 0, 0], [14, 17, 17, 17, 21, 18, 13, 0, 0], [30, 17, 17, 30, 20, 18, 17, 0, 0],
    [15, 16, 16, 14, 1, 1, 30, 0, 0], [31, 4, 4, 4, 4, 4, 4, 0, 0], [17, 17, 17, 17, 17, 17, 14, 0, 0],
    [17, 17, 17, 17, 17, 10, 4, 0, 0], [17, 17, 17, 21, 21, 21, 10, 0, 0], [17, 17, 10, 4, 10, 17, 17, 0, 0],
    [17, 17, 17, 10, 4, 4, 4, 0, 0], [31, 1, 2, 4, 8, 16, 31, 0, 0], [14, 8, 8, 8, 8, 8, 14, 0, 0],
    [0, 16, 8, 4, 2, 1, 0, 0, 0], [14, 2, 2, 2, 2, 2, 14, 0, 0], [4, 10, 17, 0, 0, 0, 0, 0, 0],
    [0, 0, 0, 0, 0, 0, 31, 0, 0], [8, 4, 2, 0, 0, 0, 0, 0, 0], [0, 0, 14, 1, 15, 17, 15, 0, 0],
    [16, 16, 22, 25, 17, 17, 30, 0, 0], [0, 0, 14, 16, 16, 17, 14, 0, 0], [1, 1, 13, 19, 17, 17, 15, 0, 0],
    [0, 0, 14, 17, 31, 16, 14, 0, 0], [6, 9, 8, 28, 8, 8, 8, 0, 0], [0, 0, 15, 17, 17, 17, 15, 1, 14],
    [16, 16, 22, 25, 17, 17, 17, 0, 0], [4, 0, 12, 4, 4, 4, 14, 0, 0], [2, 0, 6, 2, 2, 2, 2, 18, 12],
    [16, 16, 18, 20, 24, 20, 18, 0, 0], [12, 4, 4, 4, 4, 4, 14, 0, 0], [0, 0, 26, 21, 21, 17, 17, 0, 0],
    [0, 0, 22, 25, 17, 17, 17, 0, 0], [0, 0, 14, 17, 17, 17, 14, 0, 0], [0, 0, 30, 17, 17, 17, 30, 16, 16],
    [0, 0, 15, 17, 17, 17, 15, 1, 1], [0, 0, 22, 25, 16, 16, 16, 0, 0], [0, 0, 14, 16, 14, 1, 30, 0, 0],
    [8, 8, 28, 8, 8, 9, 6, 0, 0], [0, 0, 17, 17, 17, 19, 13, 0, 0], [0, 0, 17, 17, 17, 10, 4, 0, 0],
    [0, 0, 17, 17, 21, 21, 10, 0, 0], [0, 0, 17, 10, 4, 10, 17, 0, 0], [0, 0, 17, 17, 17, 17, 15, 1, 14],
    [0, 0, 31, 2, 4, 8, 31, 0, 0], [2, 4, 4, 8, 4, 4, 2, 0, 0], [4, 4, 4, 4, 4, 4, 4, 0, 0],
    [8, 4, 4, 2, 4, 4, 8, 0, 0], [0, 0, 8, 21, 2, 0, 0, 0, 0], [0, 0, 0, 0, 0, 0, 21, 0, 0],
];
const FONT_COLS: usize = 16;
const CELL: usize = 10;

/// The height of a capital.
pub const LETTER_HEIGHT: f32 = 7.0;

/// Precomputed `(left_col, width)` for every glyph in [`GLYPHS`].
const GLYPH_EXTENTS: [(usize, usize); 96] = {
    let mut table = [(0, 2); 96];
    let mut i = 0;
    while i < 96 {
        let rows = GLYPHS[i];
        let used = rows[0] | rows[1] | rows[2] | rows[3] | rows[4] | rows[5] | rows[6] | rows[7] | rows[8];
        if used != 0 {
            let left = used.leading_zeros() as usize - 3;
            table[i] = (left, 5 - used.trailing_zeros() as usize - left);
        }
        i += 1;
    }
    table
};

fn glyph_index(c: char) -> usize {
    // Model names come with typographic hyphens and dots.
    let c = match c {
        '\u{2010}'..='\u{2015}' => '-',
        '·' | '•' => '.',
        '…' => return GLYPHS.len() - 1,
        '\u{2018}' | '\u{2019}' => '\'',
        '\u{a0}' => ' ',
        ' '..='~' => c,
        _ => '?',
    };
    c as usize - ' ' as usize
}

pub fn text_width(text: &str) -> f32 {
    let width: usize = text.chars().map(|c| GLYPH_EXTENTS[glyph_index(c)].1 + 1).sum();
    width.saturating_sub(1) as f32
}

/// `text`, cut with an ellipsis where it is wider than `width` art pixels.
pub fn fitted(text: &str, width: f32) -> String {
    if text_width(text) <= width {
        return text.to_owned();
    }
    let ellipsis = GLYPH_EXTENTS[GLYPHS.len() - 1].1;
    if (ellipsis as f32) > width {
        return String::new();
    }
    let mut used = 0usize;
    let mut cut_at = 0usize;
    for (byte_idx, c) in text.char_indices() {
        let w = GLYPH_EXTENTS[glyph_index(c)].1;
        let next = if used == 0 { w } else { used + 1 + w };
        if !c.is_whitespace() && (next + 1 + ellipsis) as f32 <= width {
            cut_at = byte_idx + c.len_utf8();
        }
        used = next;
        if (used + 1 + ellipsis) as f32 > width {
            break;
        }
    }
    if cut_at == 0 {
        return String::new();
    }
    let mut fit = String::with_capacity(cut_at + '…'.len_utf8());
    fit.push_str(text[..cut_at].trim_end());
    fit.push('…');
    fit
}

pub fn font_image() -> egui::ColorImage {
    let size = [FONT_COLS * CELL, GLYPHS.len().div_ceil(FONT_COLS) * CELL];
    let mut image = egui::ColorImage::filled(size, Color32::TRANSPARENT);
    for (i, rows) in GLYPHS.iter().enumerate() {
        for (y, row) in rows.iter().enumerate() {
            for x in (0..5).filter(|x| row & (16 >> x) != 0) {
                image[((i % FONT_COLS) * CELL + x, (i / FONT_COLS) * CELL + y)] = Color32::WHITE;
            }
        }
    }
    image
}

pub struct Canvas {
    painter: Painter,
    /// Where the art pixel at `left`, 0 is on the screen.
    origin: Pos2,
    /// Points an art pixel takes.
    unit: f32,
    left: f32,
    /// Moves everything painted while it is set.
    pub shift: Vec2,
    /// Doubles the size of everything painted while it is set. This point goes to the second one.
    pub close: Option<(Pos2, Pos2)>,
    mesh: Mesh,
    /// Collects what is painted instead of showing it.
    kept: Option<Vec<Mesh>>,
}

/// Runs of neighbouring source pixels when `len` pixels are drawn `scale` times as wide, as
/// (first target pixel, first source pixel, length). Every target pixel is a whole source pixel.
fn runs(len: usize, scale: f32) -> Vec<(usize, usize, usize)> {
    if len == 0 || scale <= 0.0 {
        return Vec::new();
    }
    let mut runs: Vec<(usize, usize, usize)> = Vec::new();
    for to in 0..(len as f32 * scale).round() as usize {
        let from = (((to as f32 + 0.5) / scale) as usize).min(len - 1);
        match runs.last_mut() {
            Some((_, first, count)) if *first + *count == from => *count += 1,
            _ => runs.push((to, from, 1)),
        }
    }
    runs
}

impl Canvas {
    pub fn new(painter: Painter, origin: Pos2, unit: f32, left: f32) -> Self {
        Self { painter, origin, unit, left, shift: Vec2::ZERO, close: None, mesh: Mesh::default(), kept: None }
    }

    /// Keeps what `paint` paints for [`Self::show`].
    pub fn keep(&mut self, paint: impl FnOnce(&mut Self)) -> Vec<Mesh> {
        self.flush();
        self.kept = Some(Vec::new());
        paint(self);
        self.flush();
        self.kept.take().unwrap_or_default()
    }

    /// Shows the parts of a kept picture inside `areas`, moved by `by`. The areas stand side by side
    /// from left to right.
    pub fn show(&mut self, kept: &[Mesh], areas: &[Rect], by: Vec2) {
        self.flush();
        let areas: Vec<Rect> = areas.iter().map(|area| self.place(*area)).collect();
        let by = vec2(by.x.round(), by.y.round()) * self.unit;
        for mesh in kept {
            self.painter.add(Shape::mesh(cut(mesh, &areas, by)));
        }
    }

    fn place(&self, rect: Rect) -> Rect {
        let at = |p: Pos2| {
            let p = match self.close {
                Some((from, to)) => to + (vec2(p.x.round(), p.y.round()) - from.to_vec2()) * 2.0,
                None => p,
            } + self.shift;
            self.origin + vec2(p.x.round() - self.left, p.y.round()) * self.unit
        };
        Rect::from_min_max(at(rect.min), at(rect.max))
    }

    fn batch(&mut self, texture: TextureId) -> &mut Mesh {
        if self.mesh.texture_id != texture {
            self.flush();
            self.mesh.texture_id = texture;
        }
        &mut self.mesh
    }

    pub fn flush(&mut self) {
        if !self.mesh.is_empty() {
            let mesh = std::mem::take(&mut self.mesh);
            match &mut self.kept {
                Some(kept) => kept.push(mesh),
                None => _ = self.painter.add(Shape::mesh(mesh)),
            }
        }
    }

    pub fn image(&mut self, texture: TextureId, rect: Rect, uv: Rect, tint: Color32) {
        let rect = self.place(rect);
        self.batch(texture).add_rect_with_uv(rect, uv, tint);
    }

    pub fn fill(&mut self, x: f32, y: f32, w: f32, h: f32, color: Color32) {
        let rect = self.place(Rect::from_min_size(pos2(x, y), vec2(w, h)));
        self.batch(TextureId::default()).add_colored_rect(rect, color);
    }

    /// Frame anchored at `at` (`solid` paints silhouette).
    pub fn sprite(&mut self, sheet: &Sheet, frame: usize, at: Pos2, flip: bool, tint: Color32, solid: bool) {
        let size = sheet.cell;
        let anchor = if flip { vec2(size.x - sheet.anchor.x, sheet.anchor.y) } else { sheet.anchor };
        let min = pos2(at.x.round(), at.y.round()) - anchor;
        self.image(sheet.texture.id(), Rect::from_min_size(min, size), sheet.uv(frame, flip, solid), tint);
    }

    /// A [`Self::sprite`] stretched to `scale` without leaving the pixel grid.
    #[allow(clippy::too_many_arguments)]
    pub fn warped(&mut self, sheet: &Sheet, frame: usize, at: Pos2, flip: bool, tint: Color32, solid: bool, scale: Vec2) {
        let size = sheet.cell;
        let anchor = if flip { vec2(size.x - sheet.anchor.x, sheet.anchor.y) } else { sheet.anchor };
        let min = pos2((at.x - anchor.x * scale.x).round(), (at.y - anchor.y * scale.y).round());
        let uv = sheet.uv(frame, flip, solid);
        if scale == scale.round() {
            // Every pixel grows alike, so the sheet's own sampling keeps to the grid.
            return self.image(sheet.texture.id(), Rect::from_min_size(min, size * scale), uv, tint);
        }
        self.stretch(sheet.texture.id(), size, min, uv, tint, scale);
    }

    /// Paints `size` pixels of a texture at `scale`, every target pixel a whole source pixel.
    fn stretch(&mut self, texture: TextureId, size: Vec2, min: Pos2, uv: Rect, tint: Color32, scale: Vec2) {
        let step = vec2(uv.width() / size.x, uv.height() / size.y);
        let columns = runs(size.x as usize, scale.x);
        for (y, row, high) in runs(size.y as usize, scale.y) {
            for &(x, column, wide) in &columns {
                let part = vec2(wide as f32, high as f32);
                let from = uv.min + vec2(column as f32, row as f32) * step;
                let rect = Rect::from_min_size(min + vec2(x as f32, y as f32), part);
                self.image(texture, rect, Rect::from_min_max(from, from + part * step), tint);
            }
        }
    }

    /// A part of a one-frame sheet with its middle at `at`, stretched to `scale`.
    pub fn stretched(&mut self, sheet: &Sheet, part: Rect, at: Pos2, scale: Vec2) {
        let min = at - part.size() * scale * 0.5;
        let min = pos2(min.x.round(), min.y.round());
        let uv = sheet.part_uv(part);
        if scale == Vec2::splat(1.0) {
            return self.image(sheet.texture.id(), Rect::from_min_size(min, part.size()), uv, Color32::WHITE);
        }
        self.stretch(sheet.texture.id(), part.size(), min, uv, Color32::WHITE, scale);
    }

    /// A line of square dots, `thick` pixels wide.
    pub fn line(&mut self, from: Pos2, to: Pos2, thick: f32, color: Color32) {
        let way = to - from;
        let count = (way.x.abs().max(way.y.abs()) / thick).ceil().max(1.0);
        for i in 0..=count as u32 {
            let at = from + way * (i as f32 / count);
            self.fill(at.x - thick * 0.5, at.y - thick * 0.5, thick, thick, color);
        }
    }

    pub fn disc(&mut self, at: Pos2, radius: f32, color: Color32) {
        let rows = radius.round() as i32;
        for row in -rows..rows {
            let half = (radius * radius - (row as f32 + 0.5).powi(2)).max(0.0).sqrt().round();
            self.fill(at.x - half, at.y + row as f32, 2.0 * half, 1.0, color);
        }
    }

    /// The outline of an ellipse.
    pub fn ring(&mut self, at: Pos2, radius: Vec2, thick: f32, color: Color32) {
        let half = |row: f32, r: Vec2| r.x * (1.0 - (row / r.y).powi(2)).max(0.0).sqrt();
        let inner = vec2((radius.x - thick).max(0.1), (radius.y - thick).max(0.1));
        let rows = radius.y.round() as i32;
        for row in -rows..rows {
            let y = row as f32 + 0.5;
            let (out, hole) = (half(y, radius).round(), if y.abs() < inner.y { half(y, inner).round() } else { 0.0 });
            self.fill(at.x - out, at.y + row as f32, out - hole, 1.0, color);
            self.fill(at.x + hole, at.y + row as f32, out - hole, 1.0, color);
        }
    }

    /// A part of a one-frame sheet, painted at `at`.
    pub fn slice(&mut self, sheet: &Sheet, part: Rect, at: Pos2, flip: bool, tint: Color32) {
        let mut uv = sheet.part_uv(part);
        if flip {
            std::mem::swap(&mut uv.min.x, &mut uv.max.x);
        }
        self.image(sheet.texture.id(), Rect::from_min_size(at, part.size()), uv, tint);
    }

    /// Pixel letters with their top left at `x`, `y`, each art pixel `zoom` pixels wide.
    pub fn text(&mut self, font: &TextureHandle, x: f32, y: f32, zoom: f32, text: &str, color: Color32) {
        let size = font.resolution_vec2();
        let mut x = x.round();
        for c in text.chars() {
            let index = glyph_index(c);
            let (left, width) = GLYPH_EXTENTS[index];
            if c != ' ' {
                let cell = vec2((index % FONT_COLS * CELL + left) as f32, (index / FONT_COLS * CELL) as f32);
                let ink = vec2(width as f32, ROWS as f32);
                let uv = Rect::from_min_size((cell / size).to_pos2(), ink / size);
                self.image(font.id(), Rect::from_min_size(pos2(x, y), ink * zoom), uv, color);
            }
            x += (width as f32 + 1.0) * zoom;
        }
    }

    /// Dark-outlined text legible on any background.
    pub fn outlined(&mut self, font: &TextureHandle, at: Pos2, zoom: f32, text: &str, color: Color32, edge: Color32) {
        for (dx, dy) in [(-1.0, 0.0), (1.0, 0.0), (0.0, -1.0), (0.0, 1.0), (1.0, 1.0), (-1.0, 1.0), (1.0, -1.0), (-1.0, -1.0)] {
            self.text(font, at.x + dx, at.y + dy, zoom, text, edge);
        }
        self.text(font, at.x, at.y, zoom, text, color);
    }

    /// 16-bit RPG-style menu frame.
    pub fn window(&mut self, rect: Rect) {
        const BANDS: usize = 8;
        let Rect { min, .. } = rect;
        let (w, h) = (rect.width(), rect.height());
        let edge = |canvas: &mut Self, inset: f32, color: Color32| {
            // The corners stay open, which reads as round.
            let (x, y, w, h) = (min.x + inset, min.y + inset, w - 2.0 * inset, h - 2.0 * inset);
            canvas.fill(x + 1.0, y, w - 2.0, h, color);
            canvas.fill(x, y + 1.0, w, h - 2.0, color);
        };
        edge(self, 0.0, Color32::from_rgb(20, 16, 40));
        edge(self, 1.0, Color32::from_rgb(236, 232, 248));
        edge(self, 2.0, Color32::from_rgb(120, 124, 176));
        let (x, y, w, h) = (min.x + 3.0, min.y + 3.0, w - 6.0, h - 6.0);
        for band in 0..BANDS {
            let way = band as f32 / (BANDS - 1) as f32;
            let mix = |from: f32, to: f32| (from + (to - from) * way) as u8;
            let color = Color32::from_rgb(mix(58.0, 16.0), mix(70.0, 18.0), mix(168.0, 74.0));
            let (top, bottom) = ((h * band as f32 / BANDS as f32).round(), (h * (band + 1) as f32 / BANDS as f32).round());
            self.fill(x, y + top, w, bottom - top, color);
        }
    }

    pub fn bar(&mut self, x: f32, y: f32, w: f32, share: f32, light: Color32, dark: Color32) {
        if w <= 0.0 {
            return;
        }
        self.fill(x - 1.0, y - 1.0, w + 2.0, 5.0, Color32::from_rgb(16, 14, 32));
        self.fill(x, y, w, 3.0, Color32::from_rgb(56, 48, 72));
        let full = (w * share.clamp(0.0, 1.0)).round();
        if full > 0.0 {
            self.fill(x, y, full, 3.0, dark);
            self.fill(x, y, full, 1.0, light);
        }
    }
}

/// Clips axis-aligned rect mesh to `areas`, offset by `by`.
fn cut(mesh: &Mesh, areas: &[Rect], by: Vec2) -> Mesh {
    let mut part = Mesh::with_texture(mesh.texture_id);
    for quad in mesh.vertices.as_chunks::<4>().0 {
        let (whole, uv) = (Rect::from_min_max(quad[0].pos, quad[3].pos), Rect::from_min_max(quad[0].uv, quad[3].uv));
        let first = areas.partition_point(|area| area.right() <= whole.left());
        for area in areas[first..].iter().take_while(|area| area.left() < whole.right()) {
            let seen = whole.intersect(*area);
            if seen.is_positive() {
                let at = |p: Pos2| uv.min + (p - whole.min) / whole.size() * uv.size();
                let uv = Rect::from_min_max(at(seen.min), at(seen.max));
                part.add_rect_with_uv(seen.translate(by), uv, quad[0].color);
            }
        }
    }
    part
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stretched_pixels_stay_whole_and_none_is_lost() {
        for (len, scale) in [(96, 1.0), (96, 1.4), (74, 0.7), (74, 1.13), (5, 3.0)] {
            let runs = runs(len, scale);
            let mut next = 0;
            for &(to, from, count) in &runs {
                assert_eq!(to, next, "no gap in the target");
                assert!(from + count <= len);
                next += count;
            }
            assert_eq!(next, (len as f32 * scale).round() as usize);
            assert!(scale != 1.0 || runs == [(0, 0, len)]);
            let seen: std::collections::HashSet<_> = runs.iter().flat_map(|(_, from, count)| *from..from + count).collect();
            assert!(scale < 1.0 || seen.len() == len, "every pixel shows when nothing shrinks");
        }
    }

    #[test]
    fn a_cut_picture_keeps_every_pixel_and_its_place_in_the_sheet() {
        let mut mesh = Mesh::default();
        let whole = Rect::from_min_size(pos2(2.0, 1.0), vec2(16.0, 8.0));
        // A flipped sprite reads its sheet from the right.
        mesh.add_rect_with_uv(whole, Rect::from_min_max(pos2(0.8, 0.2), pos2(0.4, 0.6)), Color32::WHITE);
        let rows = |i: usize| 3.0 + (i % 3) as f32;
        let strip = |i: usize, top: f32, bottom: f32| Rect::from_min_max(pos2(i as f32 * 5.0, top), pos2((i + 1) as f32 * 5.0, bottom));
        let upper: Vec<Rect> = (0..6).map(|i| strip(i, 0.0, rows(i))).collect();
        let lower: Vec<Rect> = (0..6).map(|i| strip(i, rows(i), 20.0)).collect();
        let by = vec2(7.0, -3.0);
        let mut area = 0.0;
        for (half, by) in [(cut(&mesh, &upper, by), by), (cut(&mesh, &lower, -by), -by)] {
            for quad in half.vertices.as_chunks::<4>().0 {
                area += Rect::from_min_max(quad[0].pos, quad[3].pos).area();
                for vertex in quad {
                    let from = vertex.pos - by;
                    assert!((vertex.uv.x - (0.8 - 0.4 * (from.x - 2.0) / 16.0)).abs() < 1e-5);
                    assert!((vertex.uv.y - (0.2 + 0.4 * (from.y - 1.0) / 8.0)).abs() < 1e-5);
                }
            }
        }
        assert_eq!(area, whole.area());
    }

    #[test]
    fn letters_are_as_wide_as_their_ink_and_long_names_are_cut() {
        assert_eq!(text_width("I"), 3.0);
        assert_eq!(text_width("HP"), 11.0);
        assert_eq!(text_width("GPT\u{2011}6"), text_width("GPT-6"), "typographic hyphens are drawn");
        let cut = fitted("Claude Opus with a long name", 60.0);
        assert!(text_width(&cut) <= 60.0 && cut.starts_with("Claude") && cut.ends_with('…'), "{cut}");
        assert_eq!(fitted("Claude", 60.0), "Claude");
        assert_eq!(fitted("Claude", 2.0), "");
        assert_eq!(text_width(""), 0.0);
    }
}
