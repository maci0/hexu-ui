//! The Windows 2000 look, after win2kcss: system colours, bevels, glyphs, icons, scroll bars, fonts.
//!
//! Views draw rounded rects with a one-point border in every theme. This theme gives those borders
//! colours of their own, the pens, and [`dress`] turns what was drawn with one into a bevel at the
//! end of a frame. A pen is one step off the grey it stands for, so a line that is not turned into
//! a bevel still has the right colour.

use crate::icons::{BrandIcon, FileIcon, Icon};
use crate::{macos9, nextstep, winxp};
use egui::emath::GuiRounding as _;
use egui::epaint::{ClippedShape, RectShape};
use egui::layers::ShapeIdx;
use egui::{
    Color32, Context, CornerRadius, FontDefinitions, Id, LayerId, Mesh, Order, Painter, Pos2, Rect,
    Shape, StrokeKind, TextureId, Vec2,
};
use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;

pub const fn rgb(hex: u32) -> Color32 {
    let [_, r, g, b] = hex.to_be_bytes();
    Color32::from_rgb(r, g, b)
}

pub const FACE: Color32 = rgb(0xD4_D0_C8);
pub const HILIGHT: Color32 = rgb(0xFF_FF_FF);
pub const SHADOW: Color32 = rgb(0x80_80_80);
pub const DK_SHADOW: Color32 = rgb(0x40_40_40);
pub const INK: Color32 = Color32::BLACK;
pub const WINDOW: Color32 = rgb(0xFF_FF_FF);
pub const SELECTION: Color32 = rgb(0x0A_24_6A);
pub const INFO: Color32 = rgb(0xFF_FF_E1);
pub const DESKTOP: Color32 = rgb(0x3A_6E_A5);
/// Both ends of a caption, and the shade that keeps white text readable on the way.
pub const CAPTION: [Color32; 3] = [rgb(0x0A_24_6A), rgb(0x2B_47_86), rgb(0xA6_CA_F0)];
/// Inactive caption gradient, tuned so [`FACE`] caption text keeps >= 4.5:1 contrast across the title span.
pub const IDLE_CAPTION: [Color32; 3] = [rgb(0x54_54_54), rgb(0x58_58_58), rgb(0xA8_A8_A8)];

/// Borders: sunken around a field, raised around a control, etched around nothing.
pub const PEN: Color32 = rgb(0x81_80_80);
/// The outline of menus, dialogs and tooltips.
pub const PEN_WINDOW: Color32 = rgb(0x80_81_80);
/// Marks what has the keyboard focus.
pub const PEN_FOCUS: Color32 = rgb(0x80_80_81);
/// The dotted lines of a tree.
pub const PEN_TREE: Color32 = rgb(0x81_81_80);
/// The background and the handle of a scroll bar, as egui paints them.
pub const TRACK: Color32 = rgb(0xD4_D0_C9);
pub const THUMB: Color32 = rgb(0xD4_D1_C8);

/// Width of a scroll bar and length of its arrow buttons.
pub const SCROLL_BAR: f32 = 16.0;

thread_local! {
    static ACTIVE: Cell<bool> = const { Cell::new(false) };
}

/// The room that a scroll bar takes beside the content in the themes that never hide it.
pub fn scroll_bar_room() -> f32 {
    if is_active() || winxp::is_active() || macos9::is_active() || nextstep::is_active() { SCROLL_BAR } else { 0.0 }
}

/// Whether this frame is drawn in the Windows 2000 theme, for code that has no palette at hand.
pub fn is_active() -> bool {
    ACTIVE.with(Cell::get)
}

pub fn set_active(active: bool) {
    ACTIVE.with(|a| a.set(active));
}

/// The colours that bevels are made of.
#[derive(Clone, Copy, Debug)]
pub struct Tones {
    pub face: Color32,
    pub hilight: Color32,
    pub shadow: Color32,
    pub dk_shadow: Color32,
    pub window: Color32,
    pub info: Color32,
    /// The outer line of a window at the top left.
    pub frame: Color32,
}

const TONES: Tones = Tones {
    face: FACE,
    hilight: HILIGHT,
    shadow: SHADOW,
    dk_shadow: DK_SHADOW,
    window: WINDOW,
    info: INFO,
    frame: FACE,
};

/// A border of one or two lines, lit from the top left.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    /// A button.
    Raised,
    /// A button that is held down.
    Pressed,
    /// A window, a menu, or a part of a scroll bar.
    Window,
    /// A field or a list.
    Sunken,
    /// A group box.
    Etched,
    /// A toolbar button under the pointer, or a chip.
    RaisedThin,
    /// A latched toolbar button, or a pane of a status bar.
    SunkenThin,
    /// A tooltip.
    Flat,
}

impl Edge {
    /// The colours at the top left and at the bottom right, of the outer line and the inner one.
    const fn lines(self, t: &Tones) -> [Option<(Color32, Color32)>; 2] {
        match self {
            Self::Raised => [Some((t.hilight, t.dk_shadow)), Some((t.face, t.shadow))],
            Self::Pressed => [Some((t.dk_shadow, t.hilight)), Some((t.shadow, t.face))],
            Self::Window => [Some((t.frame, t.dk_shadow)), Some((t.hilight, t.shadow))],
            Self::Sunken => [Some((t.shadow, t.hilight)), Some((t.dk_shadow, t.face))],
            Self::Etched => [Some((t.shadow, t.hilight)), Some((t.hilight, t.shadow))],
            Self::RaisedThin => [Some((t.hilight, t.shadow)), None],
            Self::SunkenThin => [Some((t.shadow, t.hilight)), None],
            Self::Flat => [Some((Color32::BLACK, Color32::BLACK)), None],
        }
    }
}

/// The width of a bevel's line in points: one, rounded down to whole pixels.
pub fn line(ppp: f32) -> f32 {
    ppp.floor().max(1.0) / ppp
}

fn add_edge(mesh: &mut Mesh, tones: &Tones, rect: Rect, edge: Edge, ppp: f32) {
    let w = line(ppp);
    let mut r = rect;
    for (top_left, bottom_right) in edge.lines(tones).into_iter().flatten() {
        if r.width() < 2.0 * w || r.height() < 2.0 * w {
            return;
        }
        // Both far corners belong to the bottom right.
        mesh.add_colored_rect(Rect::from_min_max(r.min, Pos2::new(r.right() - w, r.top() + w)), top_left);
        mesh.add_colored_rect(
            Rect::from_min_max(Pos2::new(r.left(), r.top() + w), Pos2::new(r.left() + w, r.bottom() - w)),
            top_left,
        );
        mesh.add_colored_rect(Rect::from_min_max(Pos2::new(r.left(), r.bottom() - w), r.max), bottom_right);
        mesh.add_colored_rect(
            Rect::from_min_max(Pos2::new(r.right() - w, r.top()), Pos2::new(r.right(), r.bottom() - w)),
            bottom_right,
        );
        r = r.shrink(w);
    }
}

/// `rect` filled with `fill` inside `edge`.
fn bevel(rect: Rect, fill: Color32, edge: Edge, ppp: f32) -> Mesh {
    bevel_in(&TONES, rect, fill, edge, ppp)
}

/// `rect` filled with `fill` inside `edge`, whose lines have the colours of `tones`.
pub fn bevel_in(tones: &Tones, rect: Rect, fill: Color32, edge: Edge, ppp: f32) -> Mesh {
    let rect = rect.round_to_pixels(ppp);
    let mut mesh = Mesh::default();
    if fill != Color32::TRANSPARENT {
        mesh.add_colored_rect(rect, fill);
    }
    add_edge(&mut mesh, tones, rect, edge, ppp);
    mesh
}

/// Paints `rect` filled with `fill` inside `edge`.
pub fn paint_bevel(painter: &Painter, rect: Rect, fill: Color32, edge: Edge) {
    painter.add(bevel_shape(painter.ctx(), rect, fill, edge));
}

/// What [`paint_bevel`] paints, for a place kept free behind content that comes first.
pub fn bevel_shape(ctx: &Context, rect: Rect, fill: Color32, edge: Edge) -> Shape {
    Shape::mesh(bevel(rect, fill, edge, ctx.pixels_per_point()))
}

/// A white checkerboard with clear gaps.
fn checker(ctx: &Context) -> TextureId {
    let id = Id::unique("win2k_checker");
    if let Some(handle) = ctx.data(|d| d.get_temp::<egui::TextureHandle>(id)) {
        return handle.id();
    }
    let (on, off) = (Color32::WHITE, Color32::TRANSPARENT);
    let image = egui::ColorImage::new([2, 2], vec![on, off, off, on]);
    let handle = ctx.load_texture("win2k_checker", image, egui::TextureOptions::NEAREST_REPEAT);
    let texture = handle.id();
    ctx.data_mut(|d| d.insert_temp(id, handle));
    texture
}

/// Every other pixel of `rect` in `color`.
fn dither(texture: TextureId, rect: Rect, color: Color32, ppp: f32) -> Mesh {
    let rect = rect.round_to_pixels(ppp);
    let mut mesh = Mesh::with_texture(texture);
    if !rect.is_positive() {
        return mesh;
    }
    let period = 2.0 * line(ppp);
    let uv = Rect::from_min_max((rect.min.to_vec2() / period).to_pos2(), (rect.max.to_vec2() / period).to_pos2());
    mesh.add_rect_with_uv(rect, uv, color);
    mesh
}

/// Paints every other pixel of `rect` in `color`.
pub fn paint_dither(painter: &Painter, rect: Rect, color: Color32) {
    let ctx = painter.ctx();
    painter.add(Shape::mesh(dither(checker(ctx), rect, color, ctx.pixels_per_point())));
}

/// Darkens every other pixel of `rect`, as behind the dialog that shuts Windows down.
pub fn paint_dialog_shade(painter: &Painter, rect: Rect) {
    paint_dither(painter, rect, Color32::from_black_alpha(150));
}

fn add_dotted_frame(mesh: &mut Mesh, texture: TextureId, rect: Rect, color: Color32, ppp: f32) {
    let w = line(ppp);
    let r = rect.round_to_pixels(ppp);
    if r.width() < 2.0 * w || r.height() < 2.0 * w {
        return;
    }
    for side in [
        r.with_max_y(r.top() + w),
        r.with_min_y(r.bottom() - w),
        Rect::from_min_max(Pos2::new(r.left(), r.top() + w), Pos2::new(r.left() + w, r.bottom() - w)),
        Rect::from_min_max(Pos2::new(r.right() - w, r.top() + w), Pos2::new(r.right(), r.bottom() - w)),
    ] {
        mesh.append(dither(texture, side, color, ppp));
    }
}

/// Paints the dotted frame of what has the focus.
pub fn paint_focus(painter: &Painter, rect: Rect, color: Color32) {
    let ctx = painter.ctx();
    let texture = checker(ctx);
    let mut mesh = Mesh::with_texture(texture);
    add_dotted_frame(&mut mesh, texture, rect, color, ctx.pixels_per_point());
    if !mesh.is_empty() {
        painter.add(Shape::mesh(mesh));
    }
}

/// Paints a caption: `colors` from left to right.
pub fn paint_caption(painter: &Painter, rect: Rect, colors: [Color32; 3]) {
    let rect = rect.round_to_pixels(painter.ctx().pixels_per_point());
    if !rect.is_positive() {
        return;
    }
    let mut mesh = Mesh::default();
    let middle = rect.left() + rect.width() * 0.65;
    for (x, color) in [rect.left(), middle, rect.right()].into_iter().zip(colors) {
        mesh.colored_vertex(Pos2::new(x, rect.top()), color);
        mesh.colored_vertex(Pos2::new(x, rect.bottom()), color);
    }
    for i in [0, 2] {
        mesh.add_triangle(i, i + 1, i + 2);
        mesh.add_triangle(i + 1, i + 2, i + 3);
    }
    painter.add(Shape::mesh(mesh));
}

/// A drawing in whole pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Glyph {
    Up,
    Down,
    Left,
    Right,
    Tick,
    Cross,
    Plus,
    Minus,
    Minimize,
    Maximize,
    Restore,
}

impl Glyph {
    const fn rows(self) -> &'static [&'static str] {
        match self {
            Self::Up => &["   #   ", "  ###  ", " ##### ", "#######"],
            Self::Down => &["#######", " ##### ", "  ###  ", "   #   "],
            Self::Left => &["   #", "  ##", " ###", "####", " ###", "  ##", "   #"],
            Self::Right => &["#   ", "##  ", "### ", "####", "### ", "##  ", "#   "],
            Self::Tick => &["      #", "     ##", "#   ###", "## ### ", "#####  ", " ###   ", "  #    "],
            Self::Cross => &[
                "##    ##", " ##  ## ", "  ####  ", "   ##   ", "  ####  ", " ##  ## ", "##    ##",
            ],
            Self::Plus => &["  #  ", "  #  ", "#####", "  #  ", "  #  "],
            Self::Minus => &["#####"],
            Self::Minimize => &["      ", "      ", "      ", "      ", "      ", "      ", "######", "######"],
            Self::Maximize => &[
                "#########", "#########", "#       #", "#       #", "#       #", "#       #", "#       #",
                "#       #", "#########",
            ],
            Self::Restore => &[
                "  ######", "  ######", "  #    #", "###### #", "###### #", "#    ###", "#    #  ", "#    #  ",
                "######  ",
            ],
        }
    }
}

fn add_glyph(mesh: &mut Mesh, glyph: Glyph, center: Pos2, color: Color32, ppp: f32) {
    let cell = line(ppp);
    let rows = glyph.rows();
    let columns = rows.iter().map(|row| row.len()).max().unwrap_or(0);
    let size = Vec2::new(columns as f32, rows.len() as f32) * cell;
    let origin = (center - size * 0.5).round_to_pixels(ppp);
    for (y, row) in rows.iter().enumerate() {
        let mut x = 0;
        // One rect for each run of pixels.
        for run in row.split_inclusive(' ') {
            let on = run.trim_end().len();
            if on > 0 {
                let min = origin + Vec2::new(x as f32, y as f32) * cell;
                mesh.add_colored_rect(Rect::from_min_size(min, Vec2::new(on as f32, 1.0) * cell), color);
            }
            x += run.len();
        }
    }
}

/// Adds the squares of a drawing in rows that are `mark`, each `cell` wide, from `min` on.
pub fn add_rows(mesh: &mut Mesh, rows: &[&str], mark: char, min: Pos2, color: Color32, cell: f32) {
    for (y, row) in rows.iter().enumerate() {
        let mut from = 0;
        // One rect for each run of squares.
        while let Some(start) = row[from..].find(mark).map(|at| from + at) {
            let len = row[start..].chars().take_while(|c| *c == mark).count();
            let at = min + Vec2::new(start as f32, y as f32) * cell;
            mesh.add_colored_rect(Rect::from_min_size(at, Vec2::new(len as f32, 1.0) * cell), color);
            from = start + len;
        }
    }
}

/// Paints `glyph` around `center`.
pub fn paint_glyph(painter: &Painter, glyph: Glyph, center: Pos2, color: Color32) {
    let mut mesh = Mesh::default();
    add_glyph(&mut mesh, glyph, center, color, painter.ctx().pixels_per_point());
    painter.add(Shape::mesh(mesh));
}

/// Paints the tab of a property sheet whose page starts at the bottom of `rect`. The active one
/// covers the edge of the page.
pub fn paint_tab(painter: &Painter, rect: Rect, active: bool) {
    let ppp = painter.ctx().pixels_per_point();
    let w = line(ppp);
    let mut r = rect.round_to_pixels(ppp);
    if active {
        r.max.y += w;
    }
    if r.width() < 4.0 * w || r.height() < 3.0 * w {
        return;
    }
    let mut mesh = Mesh::default();
    let mut part = |x0: f32, y0: f32, x1: f32, y1: f32, color: Color32| {
        mesh.add_colored_rect(Rect::from_min_max(Pos2::new(x0, y0), Pos2::new(x1, y1)), color);
    };
    let (left, top, right, bottom) = (r.left(), r.top(), r.right(), r.bottom());
    part(left + w, top + 2.0 * w, right - w, bottom, FACE);
    part(left + 2.0 * w, top + w, right - 2.0 * w, top + 2.0 * w, FACE);
    part(left, top + 2.0 * w, left + w, bottom, HILIGHT);
    part(left + w, top + w, left + 2.0 * w, top + 2.0 * w, HILIGHT);
    part(left + 2.0 * w, top, right - 2.0 * w, top + w, HILIGHT);
    part(right - 2.0 * w, top + w, right - w, top + 2.0 * w, DK_SHADOW);
    part(right - w, top + 2.0 * w, right, bottom, DK_SHADOW);
    part(right - 2.0 * w, top + 2.0 * w, right - w, bottom, SHADOW);
    painter.add(Shape::mesh(mesh));
}

/// Paints the round mark of a choice of which one is picked.
pub fn paint_radio(painter: &Painter, center: Pos2, picked: bool) {
    painter.add(round_mark(&TONES, center, picked, painter.ctx().pixels_per_point()));
}

/// Paints the box in front of a branch of a tree, with a plus while the branch is closed.
pub fn paint_tree_box(painter: &Painter, center: Pos2, closed: bool) {
    let ppp = painter.ctx().pixels_per_point();
    let w = line(ppp);
    let min = (center - Vec2::splat(4.5 * w)).round_to_pixels(ppp);
    let rect = Rect::from_min_size(min, Vec2::splat(9.0 * w));
    let mut mesh = Mesh::default();
    mesh.add_colored_rect(rect, SHADOW);
    mesh.add_colored_rect(rect.shrink(w), WINDOW);
    let glyph = if closed { Glyph::Plus } else { Glyph::Minus };
    add_glyph(&mut mesh, glyph, rect.center(), Color32::BLACK, ppp);
    painter.add(Shape::mesh(mesh));
}

/// The bit of [`lines_below`] for the line under the icons at `level`.
fn tree_bit(level: u16) -> u32 {
    1_u32.checked_shl(level.into()).unwrap_or(0)
}

/// Which vertical lines of a tree go on below a row of `levels` levels, a bit for each level and
/// one for the line to its own children. `below` are the levels of the rows that follow it.
pub fn lines_below(levels: u16, below: impl IntoIterator<Item = u16>) -> u32 {
    let mut below = below.into_iter().peekable();
    let has_children = below.peek().is_some_and(|depth| *depth > levels);
    let mut open = if has_children { tree_bit(levels) } else { 0 };
    let mut left = levels;
    for depth in below {
        if left == 0 || depth == 0 {
            break;
        }
        if depth <= left {
            left = depth - 1;
            open |= tree_bit(left);
        }
    }
    open
}

/// Paints the lines of a tree around `icon`: one below each of the `levels` rows around it, `step`
/// apart, the one that leads to it and ends at `to`, and the one to its children. `open` comes from
/// [`lines_below`]. Without `to`, for what a row shows below itself, only those lines are painted.
pub fn paint_tree_lines(
    painter: &Painter,
    icon: Rect,
    to: Option<f32>,
    y: egui::Rangef,
    step: f32,
    levels: u16,
    open: u32,
) {
    let ctx = painter.ctx();
    let ppp = ctx.pixels_per_point();
    let w = line(ppp);
    let texture = checker(ctx);
    let mut mesh = Mesh::with_texture(texture);
    let mut dots = |rect: Rect| {
        if rect.is_positive() {
            mesh.append(dither(texture, rect, SHADOW, ppp));
        }
    };
    let at = icon.center();
    if open & tree_bit(levels) != 0 {
        let x = at.x.round_to_pixels(ppp);
        dots(Rect::from_x_y_ranges(x..=x + w, icon.bottom()..=y.max));
    }
    for level in 0..levels {
        let x = (at.x - f32::from(levels - level) * step).round_to_pixels(ppp);
        let goes_on = open & tree_bit(level) != 0;
        if goes_on || (to.is_some() && level + 1 == levels) {
            let bottom = if goes_on { y.max } else { at.y };
            dots(Rect::from_x_y_ranges(x..=x + w, y.min..=bottom));
        }
    }
    if let Some(to) = to
        && levels > 0
    {
        let x = (at.x - step).round_to_pixels(ppp);
        let mid_y = at.y.round_to_pixels(ppp);
        dots(Rect::from_x_y_ranges(x..=to, mid_y..=mid_y + w));
    }
    if !mesh.is_empty() {
        painter.add(Shape::mesh(mesh));
    }
}

/// A sunken disc of 12 pixels, with a dot in it when it is `picked`.
pub fn round_mark(tones: &Tones, center: Pos2, picked: bool, ppp: f32) -> Shape {
    const SIDE: i32 = 12;
    let w = line(ppp);
    let min = (center - Vec2::splat(SIDE as f32 * 0.5 * w)).round_to_pixels(ppp);
    let color = |x: i32, y: i32| {
        let (dx, dy) = (x as f32 - 5.5, y as f32 - 5.5);
        let lit = x + y >= SIDE - 1;
        // The squares of the distances at which the rings of a disc on whole pixels end.
        Some(match dx * dx + dy * dy {
            d if d > 35.0 => return None,
            d if d > 25.0 => if lit { tones.hilight } else { tones.shadow },
            d if d > 16.0 => if lit { tones.face } else { tones.dk_shadow },
            d if d < 3.0 && picked => Color32::BLACK,
            _ => tones.window,
        })
    };
    let mut mesh = Mesh::default();
    for y in 0..SIDE {
        let mut x = 0;
        while x < SIDE {
            let (start, fill) = (x, color(x, y));
            while x < SIDE && color(x, y) == fill {
                x += 1;
            }
            if let Some(fill) = fill {
                let at = min + w * Vec2::new(start as f32, y as f32);
                mesh.add_colored_rect(Rect::from_min_size(at, w * Vec2::new((x - start) as f32, 1.0)), fill);
            }
        }
    }
    Shape::mesh(mesh)
}

/// A scroll bar on screen. egui lets its handle run over the whole track; here an arrow button
/// takes each end, and the handle is drawn between them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bar {
    layer: LayerId,
    /// It is seen and pressed only in here.
    clip: Rect,
    vertical: bool,
    track: Rect,
    back: Rect,
    on: Rect,
    thumb: Rect,
    /// Both arrows are at the far end, as in NeXTSTEP.
    paired: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BarPart {
    /// An arrow button; `on` leads to the end of the content.
    Arrow { on: bool },
    /// The track on one side of the handle.
    Page { on: bool },
    Thumb,
}

impl Bar {
    fn new(layer: LayerId, clip: Rect, track: Rect, handle: Rect, ppp: f32, paired: bool) -> Self {
        let vertical = track.height() > track.width();
        let at = |rect: Rect| if vertical { rect.y_range() } else { rect.x_range() };
        let (whole, handle) = (at(track), at(handle));
        let cross = if vertical { track.width() } else { track.height() };
        let span = whole.span().max(0.0);
        let arrow = cross.min(span * 0.5).max(0.0);
        let scale = if span > 0.0 { ((span - 2.0 * arrow) / span).max(0.0) } else { 0.0 };
        let before = if paired { 0.0 } else { arrow };
        let place = |v: f32| whole.min + before + (v - whole.min) * scale;
        let part = |from: f32, to: f32| {
            let rect = if vertical {
                Rect::from_x_y_ranges(track.x_range(), from..=to)
            } else {
                Rect::from_x_y_ranges(from..=to, track.y_range())
            };
            rect.round_to_pixels(ppp)
        };
        Self {
            layer,
            clip,
            vertical,
            track: track.round_to_pixels(ppp),
            back: if paired {
                part(whole.max - 2.0 * arrow, whole.max - arrow)
            } else {
                part(whole.min, whole.min + arrow)
            },
            on: part(whole.max - arrow, whole.max),
            thumb: part(place(handle.min), place(handle.max)),
            paired,
        }
    }

    pub const fn vertical(&self) -> bool {
        self.vertical
    }

    pub const fn back(&self) -> Rect {
        self.back
    }

    pub const fn on(&self) -> Rect {
        self.on
    }

    pub const fn thumb(&self) -> Rect {
        self.thumb
    }

    /// Where egui has what is drawn at `pos`, as its handle runs over the whole track.
    fn as_egui(&self, pos: Pos2) -> Pos2 {
        let stretch = |v: f32, from: f32, whole: f32, arrows: f32| from + (v - from) * whole / (whole - arrows).max(1.0);
        if self.vertical {
            let arrows = self.back.height() + self.on.height();
            Pos2::new(pos.x, stretch(pos.y, self.track.top(), self.track.height(), arrows))
        } else {
            let arrows = self.back.width() + self.on.width();
            Pos2::new(stretch(pos.x, self.track.left(), self.track.width(), arrows), pos.y)
        }
    }

    fn moved(&self, by: Vec2, clip: Rect) -> Self {
        Self {
            clip: self.clip.translate(by).intersect(clip),
            track: self.track.translate(by),
            back: self.back.translate(by),
            on: self.on.translate(by),
            thumb: self.thumb.translate(by),
            ..*self
        }
    }

    fn part_at(&self, pos: Pos2) -> BarPart {
        let before = if self.vertical { pos.y < self.thumb.top() } else { pos.x < self.thumb.left() };
        if self.back.contains(pos) {
            BarPart::Arrow { on: false }
        } else if self.on.contains(pos) {
            BarPart::Arrow { on: true }
        } else if self.thumb.contains(pos) {
            BarPart::Thumb
        } else {
            BarPart::Page { on: !before }
        }
    }

    /// How far one step on `part` scrolls, as a wheel reports it.
    fn step(&self, part: BarPart) -> Vec2 {
        const LINE: f32 = 48.0;
        let length = if self.vertical { self.track.height() } else { self.track.width() };
        let (on, by) = match part {
            BarPart::Arrow { on } => (on, LINE),
            BarPart::Page { on } => (on, (length - LINE).max(LINE)),
            BarPart::Thumb => return Vec2::ZERO,
        };
        let by = if on { -by } else { by };
        if self.vertical { Vec2::new(0.0, by) } else { Vec2::new(by, 0.0) }
    }
}

/// What the pointer holds down on a scroll bar.
#[derive(Clone, Copy, Debug)]
struct Held {
    at: Pos2,
    part: BarPart,
    /// When to scroll by another step.
    next: f64,
}

fn bars_id() -> Id {
    Id::unique("win2k_scroll_bars")
}

fn held_id() -> Id {
    Id::unique("win2k_scroll_held")
}

fn grabbed_id() -> Id {
    Id::unique("win2k_scroll_grabbed")
}

/// The bar at `pos` that no other layer covers.
fn bar_at<'a>(ctx: &Context, bars: &'a [Bar], pos: Pos2) -> Option<&'a Bar> {
    let layer = ctx.layer_id_at(pos).unwrap_or(LayerId::background());
    bars.iter().rev().find(|bar| bar.track.intersect(bar.clip).contains(pos) && bar.layer == layer)
}

/// Moves the pointer to where egui has the handle while one is dragged that is drawn far from there.
/// Without this it would jump at the press, by up to the length of both arrows.
fn follow_paired_handle(ctx: &Context, input: &mut egui::RawInput, bars: &[Bar]) {
    let mut grabbed: Option<Bar> = ctx.data(|d| d.get_temp(grabbed_id()));
    if grabbed.is_none() && !bars.iter().any(|bar| bar.paired) {
        return;
    }
    let mut events = Vec::with_capacity(input.events.len() + 1);
    for mut event in std::mem::take(&mut input.events) {
        let mut released_at = None;
        match &mut event {
            egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, .. } => {
                if *pressed {
                    let bar = bar_at(ctx, bars, *pos);
                    grabbed = bar.filter(|bar| bar.paired && bar.part_at(*pos) == BarPart::Thumb).copied();
                }
                if let Some(bar) = &grabbed {
                    released_at = (!*pressed).then_some(*pos);
                    *pos = bar.as_egui(*pos);
                }
            }
            egui::Event::PointerMoved(pos) => {
                if let Some(bar) = &grabbed {
                    *pos = bar.as_egui(*pos);
                }
            }
            _ => {}
        }
        events.push(event);
        if let Some(pos) = released_at {
            grabbed = None;
            events.push(egui::Event::PointerMoved(pos));
        }
    }
    input.events = events;
    ctx.data_mut(|d| match grabbed {
        Some(bar) => {
            d.insert_temp(grabbed_id(), bar);
        }
        None => d.remove::<Bar>(grabbed_id()),
    });
}

/// Turns presses on the arrows and the track of a scroll bar into steps, before egui sees them as
/// a jump to that place.
pub fn steer_scroll_bars(ctx: &Context, input: &mut egui::RawInput) {
    let bars: Arc<Vec<Bar>> = ctx.data(|d| d.get_temp(bars_id())).unwrap_or_default();
    steer_presses(ctx, input, &bars);
    follow_paired_handle(ctx, input, &bars);
}

fn steer_presses(ctx: &Context, input: &mut egui::RawInput, bars: &[Bar]) {
    const DELAY: f64 = 0.35;
    const REPEAT: f64 = 0.05;
    let mut held: Option<Held> = ctx.data(|d| d.get_temp(held_id()));
    if bars.is_empty() && held.is_none() {
        return;
    }
    let bar_at = |pos: Pos2| bar_at(ctx, bars, pos);
    let now = input.time.unwrap_or_else(|| ctx.input(|i| i.time));
    let mut steps = Vec::new();
    input.events.retain(|event| {
        let egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, .. } = event else {
            return true;
        };
        if !pressed {
            return held.take().is_none();
        }
        let Some(bar) = bar_at(*pos) else {
            return true;
        };
        let part = bar.part_at(*pos);
        if part == BarPart::Thumb {
            return true;
        }
        steps.push(bar.step(part));
        held = Some(Held { at: *pos, part, next: now + DELAY });
        false
    });
    if let Some(held) = &mut held {
        if now >= held.next {
            // A page stops where the handle has reached the pointer.
            if let Some(bar) = bar_at(held.at).filter(|bar| bar.part_at(held.at) == held.part) {
                steps.push(bar.step(held.part));
            }
            held.next = now + REPEAT;
        }
        ctx.request_repaint_after(std::time::Duration::from_secs_f64((held.next - now).max(0.0)));
    }
    input.events.extend(steps.into_iter().map(|delta| egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta,
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
        modifiers: egui::Modifiers::NONE,
    }));
    ctx.data_mut(|d| {
        if let Some(held) = held {
            d.insert_temp(held_id(), held);
        } else {
            d.remove::<Held>(held_id());
        }
    });
}

/// The least side of a card that is a group box in the Mac OS 9 theme. Key caps are smaller.
const SMALLEST_GROUP: f32 = 30.0;

/// Whether `rect` has round corners and is neither a pill nor a disc.
fn is_rounded_box(rect: &RectShape) -> bool {
    rect.corner_radius != CornerRadius::ZERO && rect.rect.size().min_elem() > 2.0 * rect.corner_radius.average()
}

/// Where the border of `rect` ends.
fn bordered(rect: &RectShape) -> Rect {
    match rect.stroke_kind {
        StrokeKind::Inside => rect.rect,
        StrokeKind::Middle => rect.rect.expand(rect.stroke.width * 0.5),
        StrokeKind::Outside => rect.rect.expand(rect.stroke.width),
    }
}

struct Dresser {
    ppp: f32,
    checker: TextureId,
    layer: LayerId,
    clip: Rect,
    held: Option<Held>,
    bars: Vec<Bar>,
    /// The track of a scroll bar whose handle comes next.
    track: Option<Rect>,
    /// Whether this is the Windows XP theme, of which only the scroll bars are dressed.
    winxp: bool,
    macos9: bool,
    nextstep: bool,
    tones: &'static Tones,
}

impl Dresser {
    fn new(ctx: &Context) -> Self {
        let winxp = winxp::is_active();
        let macos9 = macos9::is_active();
        Self {
            ppp: ctx.pixels_per_point(),
            checker: if winxp || macos9 { TextureId::default() } else { checker(ctx) },
            layer: LayerId::background(),
            clip: Rect::NOTHING,
            held: ctx.data(|d| d.get_temp(held_id())),
            bars: Vec::new(),
            track: None,
            winxp,
            macos9,
            nextstep: nextstep::is_active(),
            tones: if nextstep::is_active() { &nextstep::TONES } else { &TONES },
        }
    }

    fn clipped(&mut self, clipped: &mut ClippedShape) {
        self.clip = clipped.clip_rect;
        self.shape(&mut clipped.shape);
    }

    fn shape(&mut self, shape: &mut Shape) {
        match shape {
            Shape::Vec(shapes) => {
                for shape in shapes {
                    self.shape(shape);
                }
            }
            Shape::Rect(rect) if self.macos9 => {
                if rect.blur_width > 0.0 {
                    *shape = Shape::Noop;
                } else if rect.fill == macos9::TRACK_PEN {
                    self.track = Some(rect.rect);
                    *shape = Shape::Noop;
                } else if [macos9::THUMB_PEN, macos9::HOT_PEN, macos9::DOWN_PEN].contains(&rect.fill)
                    && let Some(track) = self.track.take()
                {
                    *shape = self.scroll_bar(track, rect.rect, rect.fill);
                } else if is_rounded_box(rect) {
                    let is_group = rect.stroke.width > 0.0
                        && rect.stroke.color == macos9::SHADOW
                        && rect.rect.size().min_elem() >= SMALLEST_GROUP;
                    if is_group {
                        *shape = Shape::mesh(macos9::group(bordered(rect), rect.fill, line(self.ppp)));
                    } else {
                        rect.corner_radius = rect.corner_radius.at_most(macos9::RADIUS);
                    }
                }
            }
            Shape::Rect(rect) if self.winxp => {
                if rect.fill == winxp::SCROLL_TRACK {
                    self.track = Some(rect.rect);
                    *shape = Shape::Noop;
                } else if winxp::is_scroll_thumb(rect.fill)
                    && let Some(track) = self.track.take()
                {
                    let fill = rect.fill;
                    *shape = self.scroll_bar(track, rect.rect, fill);
                }
            }
            _ if self.winxp || self.macos9 => {}
            Shape::Rect(rect) if self.nextstep && rect.fill == nextstep::TRACK_PEN => {
                self.track = Some(rect.rect);
                *shape = Shape::Noop;
            }
            Shape::Rect(rect)
                if self.nextstep
                    && self.track.is_some()
                    && [nextstep::KNOB_PEN, nextstep::HOT_PEN, nextstep::DOWN_PEN].contains(&rect.fill) =>
            {
                let track = self.track.take().unwrap_or(rect.rect);
                *shape = self.scroll_bar(track, rect.rect, rect.fill);
            }
            Shape::Rect(rect) => {
                if let Some(dressed) = self.rect(rect) {
                    *shape = dressed;
                }
            }
            Shape::LineSegment { points: [from, to], stroke }
                if stroke.width > 0.0 && matches!(stroke.color, PEN | PEN_WINDOW | PEN_FOCUS) =>
            {
                let half = stroke.width * 0.5;
                let line = Rect::from_two_pos(*from, *to);
                if from.y == to.y {
                    *shape = self.groove(line.expand2(Vec2::new(0.0, half)));
                } else if from.x == to.x {
                    *shape = self.groove(line.expand2(Vec2::new(half, 0.0)));
                }
            }
            Shape::Circle(circle)
                if !self.nextstep
                    && circle.stroke.width > 0.0
                    && matches!(circle.stroke.color, PEN | PEN_WINDOW | PEN_FOCUS) =>
            {
                *shape = round_mark(self.tones, circle.center, false, self.ppp);
            }
            _ => {}
        }
    }

    /// An etched line that starts at the top left of `rect` and is as long as it.
    fn groove(&self, rect: Rect) -> Shape {
        let w = line(self.ppp);
        let rect = rect.round_to_pixels(self.ppp);
        let mut mesh = Mesh::default();
        let (dark, light) = if rect.width() >= rect.height() {
            let dark = rect.with_max_y(rect.top() + w);
            (dark, dark.translate(Vec2::new(0.0, w)))
        } else {
            let dark = rect.with_max_x(rect.left() + w);
            (dark, dark.translate(Vec2::new(w, 0.0)))
        };
        mesh.add_colored_rect(dark, self.tones.shadow);
        mesh.add_colored_rect(light, self.tones.hilight);
        Shape::mesh(mesh)
    }

    fn rect(&mut self, rect: &mut RectShape) -> Option<Shape> {
        if rect.blur_width > 0.0 {
            return Some(Shape::Noop);
        }
        rect.corner_radius = CornerRadius::ZERO;
        if rect.brush.is_some() {
            return None;
        }
        match rect.fill {
            TRACK => {
                self.track = Some(rect.rect);
                return Some(Shape::Noop);
            }
            THUMB => {
                let track = self.track.take()?;
                return Some(self.scroll_bar(track, rect.rect, THUMB));
            }
            PEN if rect.rect.size().min_elem() < 2.0 => return Some(self.groove(rect.rect)),
            PEN_TREE => return Some(Shape::mesh(dither(self.checker, rect.rect, self.tones.shadow, self.ppp))),
            _ => {}
        }
        if rect.stroke.width <= 0.0 {
            return None;
        }
        let outline = bordered(rect);
        let fill = rect.fill;
        let edge = match rect.stroke.color {
            PEN_WINDOW if self.layer.order == Order::Tooltip => {
                return Some(Shape::mesh(bevel_in(self.tones, outline, self.tones.info, Edge::Flat, self.ppp)));
            }
            PEN_FOCUS if fill == Color32::TRANSPARENT && self.nextstep => Edge::Flat,
            PEN_FOCUS if fill == Color32::TRANSPARENT => {
                let mut mesh = Mesh::with_texture(self.checker);
                add_dotted_frame(&mut mesh, self.checker, outline.shrink(2.0), Color32::BLACK, self.ppp);
                return Some(Shape::mesh(mesh));
            }
            PEN | PEN_WINDOW | PEN_FOCUS if fill == Color32::TRANSPARENT => Edge::Etched,
            PEN | PEN_WINDOW | PEN_FOCUS if fill == WINDOW => Edge::Sunken,
            PEN | PEN_FOCUS => Edge::RaisedThin,
            PEN_WINDOW => Edge::Window,
            _ => return None,
        };
        Some(Shape::mesh(bevel_in(self.tones, outline, fill, edge, self.ppp)))
    }

    fn scroll_bar(&mut self, track: Rect, handle: Rect, fill: Color32) -> Shape {
        let bar = Bar::new(self.layer, self.clip, track, handle, self.ppp, self.nextstep);
        if !self.clip.intersects(bar.track) {
            return Shape::Noop;
        }
        let held = self.held.filter(|held| bar.track.contains(held.at)).map(|held| held.part);
        if self.winxp {
            let mut shapes = vec![Shape::mesh(winxp::scroll_track(bar.track, bar.vertical, self.ppp))];
            for (rect, on) in [(bar.back, false), (bar.on, true)] {
                let down = held == Some(BarPart::Arrow { on });
                shapes.extend(winxp::scroll_arrow(rect, bar.vertical, on, down, self.ppp));
            }
            if bar.thumb.is_positive() {
                shapes.extend(winxp::scroll_thumb(bar.thumb, bar.vertical, fill, self.ppp));
            }
            self.bars.push(bar);
            return Shape::Vec(shapes);
        }
        let mut mesh = Mesh::default();
        if self.macos9 {
            let w = line(self.ppp);
            macos9::bevel(&mut mesh, bar.track, macos9::TRACK, true, w);
            let (back, on) = if bar.vertical { (Glyph::Up, Glyph::Down) } else { (Glyph::Left, Glyph::Right) };
            for (rect, glyph, on) in [(bar.back, back, false), (bar.on, on, true)] {
                let down = held == Some(BarPart::Arrow { on });
                let face = if down { macos9::THUMB } else { macos9::FACE };
                macos9::bevel(&mut mesh, rect, face, down, w);
                add_glyph(&mut mesh, glyph, rect.center(), macos9::INK, self.ppp);
            }
            if bar.thumb.is_positive() {
                macos9::thumb(&mut mesh, bar.thumb, bar.vertical, fill, self.ppp);
            }
            self.bars.push(bar);
            return Shape::mesh(mesh);
        }
        mesh.add_colored_rect(bar.track, self.tones.face);
        let dots = if self.nextstep { self.tones.shadow } else { self.tones.hilight };
        let mut shapes = vec![
            Shape::mesh(mesh),
            Shape::mesh(dither(self.checker, bar.track, dots, self.ppp)),
        ];
        let mut mesh = Mesh::default();
        if self.nextstep {
            let down = held.and_then(|part| match part {
                BarPart::Arrow { on } => Some(on),
                _ => None,
            });
            nextstep::add_scroller(&mut mesh, &bar, down, fill, self.ppp);
            shapes.push(Shape::mesh(mesh));
            self.bars.push(bar);
            return Shape::Vec(shapes);
        }
        let (back, on) = if bar.vertical { (Glyph::Up, Glyph::Down) } else { (Glyph::Left, Glyph::Right) };
        for (rect, glyph, is_on) in [(bar.back, back, false), (bar.on, on, true)] {
            let down = held == Some(BarPart::Arrow { on: is_on });
            let edge = if down { Edge::SunkenThin } else { Edge::Window };
            mesh.append(bevel(rect, FACE, edge, self.ppp));
            let shift = if down { line(self.ppp) } else { 0.0 };
            add_glyph(&mut mesh, glyph, rect.center() + Vec2::splat(shift), INK, self.ppp);
        }
        if bar.thumb.is_positive() {
            mesh.append(bevel(bar.thumb, FACE, Edge::Window, self.ppp));
        }
        shapes.push(Shape::mesh(mesh));
        self.bars.push(bar);
        Shape::Vec(shapes)
    }
}

/// Squares off everything drawn in this frame, drops its soft shadows, and turns pens into bevels.
/// Windows XP and Mac OS 9 share the scrollbar pass. Mac OS 9 also suppresses blurred shadows.
pub fn dress(ctx: &Context) {
    let mut layers: Vec<LayerId> = ctx.memory(|m| m.layer_ids().collect());
    if !layers.contains(&LayerId::background()) {
        layers.push(LayerId::background());
    }
    let mut dresser = Dresser::new(ctx);
    ctx.graphics_mut(|graphics| {
        for layer in layers {
            let Some(list) = graphics.get_mut(layer) else {
                continue;
            };
            dresser.layer = layer;
            dresser.track = None;
            for i in 0..list.next_idx().0 {
                list.mutate_shape(ShapeIdx(i), |clipped| dresser.clipped(clipped));
            }
        }
    });
    let mut bars = PART_BARS.take();
    bars.append(&mut dresser.bars);
    ctx.data_mut(|d| d.insert_temp(bars_id(), Arc::new(bars)));
}

thread_local! {
    /// The scroll bars in the parts of this pass that are kept, see [`dress_part`].
    static PART_BARS: RefCell<Vec<Bar>> = const { RefCell::new(Vec::new()) };
}

/// Does the work of [`dress`] for a part of the window that is kept ([`crate::pane`]), as it is stored as
/// triangles. In the Windows 2000 theme no part is.
pub fn dress_part(ctx: &Context, layer: LayerId, shapes: &mut [ClippedShape]) {
    if !winxp::is_active() && !macos9::is_active() && !nextstep::is_active() {
        return;
    }
    let mut dresser = Dresser { layer, ..Dresser::new(ctx) };
    shapes.iter_mut().for_each(|clipped| dresser.clipped(clipped));
    PART_BARS.with_borrow_mut(|bars| bars.append(&mut dresser.bars));
}

/// How many scroll bars the kept parts of this pass have so far.
pub fn part_bar_count() -> usize {
    PART_BARS.with_borrow(Vec::len)
}

/// The scroll bars of the kept parts after the first `count`.
pub fn part_bars_after(count: usize) -> Vec<Bar> {
    PART_BARS.with_borrow(|bars| bars.get(count..).unwrap_or_default().to_vec())
}

/// Adds the scroll bars of a part that is shown again `by` from where it was, cut off at `clip`.
pub fn add_part_bars(bars: &[Bar], by: Vec2, clip: Rect) {
    PART_BARS.with_borrow_mut(|all| all.extend(bars.iter().map(|bar| bar.moved(by, clip))));
}

/// Forgets the scroll bars, so that presses reach those of another theme.
pub fn undress(ctx: &Context) {
    ctx.data_mut(|d| {
        d.remove::<Arc<Vec<Bar>>>(bars_id());
        d.remove::<Held>(held_id());
        d.remove::<Bar>(grabbed_id());
    });
}

/// How this theme draws an [`Icon`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Drawing {
    Art(Win2kIcon),
    Glyph(Glyph),
    /// The icon of every theme, in the colour of the text.
    Tinted,
}

include!(concat!(env!("OUT_DIR"), "/win2k_icons.rs"));

impl Win2kIcon {
    /// The drawing for a square of `px` pixels. The file shows the one of 32 pixels.
    pub fn svg(self, px: u32) -> Vec<u8> {
        if px >= 24 {
            return self.bytes().to_vec();
        }
        let svg = std::str::from_utf8(self.bytes()).unwrap_or_default();
        svg.replacen(r#"<g class="l""#, r#"<g class="l" display="none""#, 1)
            .replacen(r#"<g class="s" display="none""#, r#"<g class="s""#, 1)
            .into_bytes()
    }

    /// The size in points at which an icon meant to be `size` points wide keeps its pixels.
    pub fn size(size: f32, ppp: f32) -> f32 {
        let px = size * ppp;
        let px = if px < 19.0 {
            16.0
        } else if px < 28.0 && ppp > 1.0 {
            24.0
        } else {
            32.0 * (px / 32.0).round().max(1.0)
        };
        px / ppp
    }
}

/// The drawing for `icon` in `tint`. The error sign is red, so an alert in amber gets the warning sign.
pub fn drawing_in(icon: Icon, tint: Color32) -> Drawing {
    let [r, g, b, _] = tint.to_array().map(u32::from);
    let is_amber = r > g && g * 2 > r && g * 10 > b * 13;
    match icon {
        Icon::CircleAlert | Icon::CircleX if is_amber => Drawing::Art(Win2kIcon::Warning),
        _ => drawing(icon),
    }
}

pub const fn drawing(icon: Icon) -> Drawing {
    use Win2kIcon as W;
    let art = match icon {
        Icon::Activity => W::MonitorGraph,
        Icon::Gauge => W::Gauge,
        Icon::Archive => W::FileArchive,
        Icon::ArrowDown => W::Down,
        Icon::ArrowLeft => W::Back,
        Icon::ArrowLeftRight | Icon::ArrowRightLeft => W::Swap,
        Icon::ArrowRight => W::Forward,
        Icon::ArrowUp => W::Send,
        Icon::Bell => W::Bell,
        Icon::BellDot => W::Question,
        Icon::BellOff => W::BellOff,
        Icon::Blocks => W::AddRemove,
        Icon::BookOpen => W::Book,
        Icon::Bot => W::Robot,
        Icon::Brain => W::Lightbulb,
        Icon::BrushCleaning => W::DiskClean,
        Icon::Bug => W::Bug,
        Icon::CalendarDays => W::Calendar,
        Icon::ChartColumn => W::Chart,
        Icon::CircleAlert | Icon::CircleX => W::Error,
        Icon::CircleArrowUp => W::Update,
        Icon::CircleCheck => W::Check,
        Icon::CirclePause | Icon::Pause => W::Pause,
        Icon::CirclePlay | Icon::Play => W::Play,
        Icon::CircleQuestionMark => W::Help,
        Icon::CircleStop => W::Stop,
        Icon::CircleUserRound => W::User,
        Icon::ClipboardPaste => W::Paste,
        Icon::Clock => W::Clock,
        Icon::Cloud => W::Cloud,
        Icon::Columns2 => W::SplitColumns,
        Icon::Copy => W::Copy,
        Icon::Cpu | Icon::Microchip => W::Chip,
        Icon::Database => W::Database,
        Icon::ExternalLink => W::NewWindow,
        Icon::Eye => W::PrintPreview,
        Icon::File => W::File,
        Icon::FileDiff => W::FileChanges,
        Icon::FileText => W::Text,
        Icon::Folder => W::Folder,
        Icon::FolderGit2 => W::FolderBranch,
        Icon::FolderOpen => W::FolderOpen,
        Icon::FolderOutput => W::MoveToFolder,
        Icon::FolderPen => W::Rename,
        Icon::FolderPlus => W::NewFolder,
        Icon::GitBranch | Icon::GitFork => W::Branch,
        Icon::GitMerge => W::Merge,
        Icon::GitPullRequest => W::PullRequest,
        Icon::GitPullRequestClosed => W::PullRequestClosed,
        Icon::GitPullRequestDraft => W::PullRequestDraft,
        Icon::Globe => W::Globe,
        Icon::Gpu | Icon::Monitor => W::Display,
        Icon::Group => W::Programs,
        Icon::HardDrive => W::Drive,
        Icon::Hive => W::Workgroup,
        Icon::Hourglass => W::Hourglass,
        Icon::Image => W::Image,
        Icon::ImageOff => W::ImageMissing,
        Icon::Import => W::CopyToFolder,
        Icon::Info => W::Info,
        Icon::Issue | Icon::Target => W::Flag,
        Icon::KeyRound => W::Key,
        Icon::Keyboard => W::Keyboard,
        Icon::LayoutGrid => W::ViewIcons,
        Icon::Leaf => W::Tree,
        Icon::Link => W::Link,
        Icon::ListChecks => W::Properties,
        Icon::ListChevronsDownUp | Icon::ListCollapse => W::CollapseAll,
        Icon::ListChevronsUpDown => W::ExpandAll,
        Icon::ListFilter => W::Filter,
        Icon::ListOrdered => W::ListNumbers,
        Icon::Lock => W::Lock,
        Icon::LogIn => W::LogOn,
        Icon::LogOut => W::LogOff,
        Icon::Maximize2 | Icon::Minimize2 => W::FullScreen,
        Icon::MemoryStick => W::MemoryCard,
        Icon::MessageCircleQuestionMark => W::Question,
        Icon::MessageSquare => W::Chat,
        Icon::MicVocal => W::Microphone,
        Icon::Network => W::Network,
        Icon::Palette => W::Paint,
        Icon::PanelLeft => W::PaneLeft,
        Icon::PanelRight => W::PaneRight,
        Icon::Pencil => W::Edit,
        Icon::Pilcrow => W::Paragraph,
        Icon::Pin => W::Pin,
        Icon::PinOff => W::Unpin,
        Icon::Minus | Icon::SquareMinus => W::Remove,
        Icon::Plug => W::Plug,
        Icon::Plus => W::Add,
        Icon::Puzzle => W::Package,
        Icon::Quote => W::Quote,
        Icon::RefreshCw => W::Refresh,
        Icon::RotateCcw => W::Restart,
        Icon::Route => W::NetworkConnection,
        Icon::Rows2 => W::SplitRows,
        Icon::Scissors => W::Cut,
        Icon::Search => W::Search,
        Icon::Waypoints => W::Workgroup,
        Icon::Disc3 => W::CdAudio,
        Icon::Volume2 => W::Speaker,
        Icon::VolumeX => W::SpeakerOff,
        Icon::Server => W::Server,
        Icon::Settings => W::Gear,
        Icon::ShieldCheck => W::Shield,
        Icon::ShieldQuestionMark => W::Lock,
        Icon::SlidersHorizontal => W::Settings,
        Icon::Smartphone => W::Smartphone,
        Icon::Sparkles => W::Wizard,
        Icon::SquareDot => W::Edit,
        Icon::SquareKanban => W::FolderTasks,
        Icon::SquarePen => W::NewChat,
        Icon::SquarePlus => W::Add,
        Icon::SquareSlash => W::Keyboard,
        Icon::SquareTerminal => W::Terminal,
        Icon::Star => W::Favorites,
        Icon::Summary => W::View,
        Icon::Sunrise => W::Sunrise,
        Icon::Swords => W::Gamepad,
        Icon::TextWrap => W::WordWrap,
        Icon::TimerReset => W::DateTime,
        Icon::Trash => W::Trash,
        Icon::TriangleAlert => W::Warning,
        Icon::Type => W::Fonts,
        Icon::Undo2 => W::Undo,
        Icon::Unlink => W::Unlink,
        Icon::Users => W::Users,
        Icon::Wallet => W::CreditCard,
        Icon::Wrench => W::AdminTools,
        Icon::Zap => W::Lightning,
        Icon::BrandAntigravity => W::BrandAntigravity,
        Icon::BrandClaude => W::BrandClaude,
        Icon::BrandCursor => W::BrandCursor,
        Icon::BrandCopilot => W::BrandCopilot,
        Icon::BrandGemini => W::BrandGemini,
        Icon::BrandGrok => W::BrandGrok,
        Icon::BrandMicroagent => W::BrandMicroagent,
        Icon::BrandMistral => W::BrandMistral,
        Icon::BrandMuse => W::BrandMuse,
        Icon::BrandOpenAi => W::BrandOpenAi,
        Icon::BrandOpenCode => W::BrandOpenCode,
        Icon::BrandPi => W::BrandPi,
        Icon::BrandQwen => W::BrandQwen,
        Icon::BrandZai => W::BrandZai,
        Icon::Check => return Drawing::Glyph(Glyph::Tick),
        Icon::ChevronDown => return Drawing::Glyph(Glyph::Down),
        Icon::ChevronLeft => return Drawing::Glyph(Glyph::Left),
        Icon::ChevronRight => return Drawing::Glyph(Glyph::Right),
        Icon::ChevronUp => return Drawing::Glyph(Glyph::Up),
        Icon::X => return Drawing::Glyph(Glyph::Cross),
        _ => return Drawing::Tinted,
    };
    Drawing::Art(art)
}

/// The mark of a provider or model.
pub const fn brand_drawing(brand: BrandIcon) -> Win2kIcon {
    match brand {
        BrandIcon::Antigravity => Win2kIcon::BrandAntigravity,
        BrandIcon::Claude => Win2kIcon::BrandClaude,
        BrandIcon::Cursor => Win2kIcon::BrandCursor,
        BrandIcon::Copilot => Win2kIcon::BrandCopilot,
        BrandIcon::Gemini => Win2kIcon::BrandGemini,
        BrandIcon::Grok => Win2kIcon::BrandGrok,
        BrandIcon::Microagent => Win2kIcon::BrandMicroagent,
        BrandIcon::Mistral => Win2kIcon::BrandMistral,
        BrandIcon::Muse => Win2kIcon::BrandMuse,
        BrandIcon::OpenAi => Win2kIcon::BrandOpenAi,
        BrandIcon::OpenCode => Win2kIcon::BrandOpenCode,
        BrandIcon::Pi => Win2kIcon::BrandPi,
        BrandIcon::Qwen => Win2kIcon::BrandQwen,
        BrandIcon::Zai => Win2kIcon::BrandZai,
    }
}

/// The icon for a file, by what the file holds.
pub const fn file_drawing(icon: FileIcon) -> Win2kIcon {
    match icon {
        FileIcon::Console | FileIcon::Makefile => Win2kIcon::FileBatch,
        FileIcon::Css | FileIcon::Html | FileIcon::Less | FileIcon::Sass | FileIcon::Svelte | FileIcon::Vue => {
            Win2kIcon::FileWeb
        }
        FileIcon::Database => Win2kIcon::Database,
        FileIcon::Document | FileIcon::Log | FileIcon::Markdown => Win2kIcon::Text,
        FileIcon::Docker
        | FileIcon::Git
        | FileIcon::Gradle
        | FileIcon::Hcl
        | FileIcon::Json
        | FileIcon::Settings
        | FileIcon::Terraform
        | FileIcon::Toml
        | FileIcon::Xml
        | FileIcon::Yaml => Win2kIcon::FileConfig,
        FileIcon::File => Win2kIcon::File,
        FileIcon::Image | FileIcon::Svg => Win2kIcon::Image,
        FileIcon::Lock => Win2kIcon::Lock,
        _ => Win2kIcon::Script,
    }
}

/// Tahoma where it is installed, or a face with its widths. None may be shipped with the app.
fn faces() -> Option<[PathBuf; 2]> {
    const DIRECTORIES: [&str; 12] = [
        "C:/Windows/Fonts",
        "/System/Library/Fonts/Supplemental",
        "/usr/share/fonts/TTF",
        "/usr/share/fonts/tahoma",
        "/usr/share/fonts/truetype/msttcorefonts",
        "/usr/share/wine/fonts",
        "/opt/wine-stable/share/wine/fonts",
        "/opt/wine-staging/share/wine/fonts",
        "/usr/share/fonts/truetype/dejavu",
        "/usr/share/fonts/dejavu-sans-fonts",
        "/usr/share/fonts/dejavu",
        "/usr/local/share/fonts/dejavu",
    ];
    const NAMES: [[&str; 2]; 4] = [
        ["tahoma.ttf", "tahomabd.ttf"],
        ["Tahoma.ttf", "Tahoma Bold.ttf"],
        ["Tahoma.ttf", "Tahomabd.ttf"],
        ["DejaVuSansCondensed.ttf", "DejaVuSansCondensed-Bold.ttf"],
    ];
    NAMES.into_iter().find_map(|names| {
        DIRECTORIES
            .iter()
            .map(|directory| names.map(|name| PathBuf::from(directory).join(name)))
            .find(|files| files.iter().all(|file| file.is_file()))
    })
}

/// The big-endian number of `N` bytes at `at` of a font.
fn number<const N: usize>(font: &[u8], at: usize) -> Option<usize> {
    let bytes = font.get(at..at.checked_add(N)?)?;
    Some(bytes.iter().fold(0, |n, byte| n << 8 | usize::from(*byte)))
}

/// Where the table `tag` of a font starts.
fn table(font: &[u8], tag: &[u8; 4]) -> Option<usize> {
    let mut entries = (0..number::<2>(font, 4)?).map(|i| 12 + 16 * i);
    let entry = entries.find(|at| font.get(*at..at + 4).is_some_and(|name| name == tag))?;
    number::<4>(font, entry + 8)
}

/// Where the outline of `character` lies in a font with a Unicode `cmap` of format 4.
fn outline(font: &[u8], character: char) -> Option<Range<usize>> {
    let code = usize::from(u16::try_from(character).ok()?);
    let cmap = table(font, b"cmap")?;
    let mut records = (0..number::<2>(font, cmap + 2)?).map(|i| cmap + 4 + 8 * i);
    let unicode = records.find(|at| number::<4>(font, *at) == Some(0x3_0001))?;
    let map = cmap.checked_add(number::<4>(font, unicode + 4)?)?;
    if number::<2>(font, map)? != 4 {
        return None;
    }
    let segments = number::<2>(font, map.checked_add(6)?)?;
    let ends = map + 14;
    let end = (ends..ends + segments).step_by(2).find(|at| number::<2>(font, *at).is_some_and(|end| code <= end))?;
    let start = end + segments + 2;
    let in_segment = code.checked_sub(number::<2>(font, start)?)?;
    let delta = number::<2>(font, start + segments)?;
    let offset_at = start + 2 * segments;
    let glyph = match number::<2>(font, offset_at)? {
        0 => code + delta,
        offset => number::<2>(font, offset_at + offset + 2 * in_segment)? + delta,
    } & 0xFFFF;

    let (glyphs, places) = (table(font, b"glyf")?, table(font, b"loca")?);
    let long = number::<2>(font, table(font, b"head")?.checked_add(50)?)? == 1;
    let place = |glyph: usize| {
        let place = if long {
            number::<4>(font, places + 4 * glyph)?
        } else {
            2 * number::<2>(font, places + 2 * glyph)?
        };
        glyphs.checked_add(place)
    };
    let outline = place(glyph)?..place(glyph + 1)?;
    font.get(outline.clone()).filter(|bytes| !bytes.is_empty())?;
    Some(outline)
}

/// Wine's Tahoma has its `·` at the top of the small letters. Its `∙` is at their middle, and its
/// outline replaces the other one. `None` where the font has no such pair.
fn lower_middle_dot(font: &mut [u8]) -> Option<()> {
    let (dot, operator) = (outline(font, '·')?, outline(font, '∙')?);
    let height = |at: usize| number::<2>(font, at).map(|height| height as u16 as i16);
    let (bottom, top) = (height(dot.start + 4)?, height(operator.start + 8)?);
    if bottom <= top || operator.len() > dot.len() {
        return None;
    }
    font.copy_within(operator, dot.start);
    Some(())
}

/// Renames the `liga` features of a font, so that text keeps separate letters as in Windows 2000.
/// `None` where the tables are not as expected, which leaves the rest as it is.
fn split_ligatures(font: &mut [u8]) -> Option<()> {
    let table = table(font, b"GSUB")?;
    let features = table.checked_add(number::<2>(font, table.checked_add(6)?)?)?;
    for i in 0..number::<2>(font, features)? {
        let at = features + 2 + 6 * i;
        let tag = font.get_mut(at..at + 4)?;
        if tag == b"liga" {
            tag.copy_from_slice(b"----");
        }
    }
    Some(())
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
struct ClassicFontCache {
    entries: Vec<([PathBuf; 2], Option<[Arc<egui::FontData>; 2]>)>,
}

#[cfg(not(target_arch = "wasm32"))]
impl ClassicFontCache {
    const LIMIT: usize = 4;

    fn get_or_load(
        &mut self,
        paths: [PathBuf; 2],
        load: impl FnOnce(&[PathBuf; 2]) -> Option<[Arc<egui::FontData>; 2]>,
    ) -> Option<[Arc<egui::FontData>; 2]> {
        if let Some((_, cached)) = self.entries.iter().find(|(key, _)| *key == paths) {
            return cached.clone();
        }
        let loaded = load(&paths);
        if self.entries.len() >= Self::LIMIT {
            self.entries.remove(0);
        }
        self.entries.push((paths, loaded.clone()));
        loaded
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn read_patched_face(file: &PathBuf) -> Option<Arc<egui::FontData>> {
    let mut font = std::fs::read(file).ok()?;
    let _ = split_ligatures(&mut font);
    let _ = lower_middle_dot(&mut font);
    Some(Arc::new(egui::FontData::from_owned(font)))
}

/// The interface fonts of this theme and of Windows XP: Tahoma in front of those of the other themes.
pub fn fonts() -> FontDefinitions {
    #[cfg(target_arch = "wasm32")]
    {
        fastframe_fonts::FontSetup::default()
            .primary(fastframe_fonts::Primary::Inter)
            .system_fallbacks(false)
            .definitions()
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
    use fastframe_fonts::Weight;
    static DETECTED_FACES: std::sync::OnceLock<Option<[PathBuf; 2]>> = std::sync::OnceLock::new();
    static LOADED_FACES: std::sync::OnceLock<std::sync::Mutex<ClassicFontCache>> = std::sync::OnceLock::new();
    let mut fonts = fastframe_fonts::FontSetup::default().definitions();
    let Some(paths) = DETECTED_FACES.get_or_init(faces).clone() else {
        return fonts;
    };
    let loaded = LOADED_FACES
        .get_or_init(|| std::sync::Mutex::new(ClassicFontCache::default()))
        .lock()
        .ok()
        .and_then(|mut cache| {
            cache.get_or_load(paths, |[regular, bold]| {
                Some([read_patched_face(regular)?, read_patched_face(bold)?])
            })
        });
    let Some([regular, bold]) = loaded else {
        return fonts;
    };
    for (name, data, weights) in [
        ("tahoma", regular, [Weight::Regular, Weight::Medium]),
        ("tahoma-bold", bold, [Weight::SemiBold, Weight::Bold]),
    ] {
        fonts.font_data.insert(name.to_owned(), data);
        for weight in weights {
            fonts.families.entry(weight.family()).or_default().insert(0, name.to_owned());
        }
    }
    fonts
    }
}

/// How text is drawn in this theme: sharp along the lines of text and evenly spaced in them.
pub fn text_rendering(desktop: &fastframe_text::TextRendering) -> fastframe_text::TextRendering {
    fastframe_text::TextRendering {
        hinting: fastframe_text::Hinting::Slight,
        subpixel_positioning: true,
        ..*desktop
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::Stroke;

    fn dresser(order: Order) -> Dresser {
        Dresser {
            ppp: 1.0,
            checker: TextureId::default(),
            layer: LayerId::new(order, Id::unique("test")),
            clip: Rect::EVERYTHING,
            winxp: false,
            macos9: false,
            nextstep: false,
            tones: &TONES,
            held: None,
            bars: Vec::new(),
            track: None,
        }
    }

    fn drawn(order: Order, fill: Color32, pen: Color32) -> Shape {
        let rect = Rect::from_min_size(Pos2::new(10.0, 10.0), Vec2::splat(20.0));
        let mut shape = Shape::Rect(RectShape::new(rect, 6, fill, Stroke::new(1.0, pen), StrokeKind::Inside));
        dresser(order).shape(&mut shape);
        shape
    }

    /// The colour a mesh of axis-aligned rects leaves at `at`.
    fn pixel(shape: &Shape, at: Pos2) -> Option<Color32> {
        let Shape::Mesh(mesh) = shape else {
            return None;
        };
        let quads = mesh.vertices.chunks(4).rev();
        let at = at + Vec2::splat(0.5);
        let mut found = quads.filter(|q| Rect::from_two_pos(q[0].pos, q[3].pos).contains(at));
        found.next().map(|q| q[0].color)
    }

    #[test]
    fn pens_become_bevels_that_fit_what_they_surround() {
        let corners = |shape: &Shape| {
            [(10.0, 10.0), (11.0, 11.0), (28.0, 28.0), (29.0, 29.0), (20.0, 20.0)]
                .map(|(x, y)| pixel(shape, Pos2::new(x, y)).unwrap_or(Color32::TRANSPARENT))
        };
        let field = drawn(Order::Middle, WINDOW, PEN);
        assert_eq!(corners(&field), [SHADOW, DK_SHADOW, FACE, HILIGHT, WINDOW]);
        let menu = drawn(Order::Foreground, FACE, PEN_WINDOW);
        assert_eq!(corners(&menu), [FACE, HILIGHT, SHADOW, DK_SHADOW, FACE]);
        let group = drawn(Order::Middle, Color32::TRANSPARENT, PEN);
        assert_eq!(corners(&group), [SHADOW, HILIGHT, SHADOW, HILIGHT, Color32::TRANSPARENT]);
        let chip = drawn(Order::Middle, FACE, PEN);
        assert_eq!(corners(&chip), [HILIGHT, FACE, FACE, SHADOW, FACE]);
        let tip = drawn(Order::Tooltip, FACE, PEN_WINDOW);
        assert_eq!(corners(&tip), [Color32::BLACK, INFO, INFO, Color32::BLACK, INFO]);
    }

    #[test]
    fn other_shapes_lose_their_round_corners_and_their_shadow() {
        let Shape::Rect(rect) = drawn(Order::Middle, Color32::RED, Color32::GREEN) else {
            panic!("a rect without a pen stays a rect");
        };
        assert_eq!(rect.corner_radius, CornerRadius::ZERO);
        let shadow = egui::Shadow { offset: [0, 6], blur: 20, spread: 0, color: Color32::BLACK };
        let mut shape = Shape::from(shadow.as_shape(Rect::from_min_size(Pos2::ZERO, Vec2::splat(40.0)), 8));
        dresser(Order::Middle).shape(&mut shape);
        assert_eq!(shape, Shape::Noop);
    }

    #[test]
    fn a_font_loses_its_ligatures_and_a_broken_one_stays_as_it_is() {
        // One table, GSUB at 28, whose features start 10 bytes in: `kern` and `liga`.
        let mut font = vec![0; 12];
        font[5] = 1;
        font.extend(b"GSUB\0\0\0\0\0\0\0\x1c\0\0\0\x18");
        font.extend([0, 1, 0, 0, 0, 10, 0, 10, 0, 0, 0, 2]);
        font.extend(b"kern\0\0liga\0\0");
        let mut split = font.clone();
        assert_eq!(split_ligatures(&mut split), Some(()));
        assert!(split.ends_with(b"kern\0\0----\0\0"));
        assert_eq!(split.len(), font.len());
        for len in 0..font.len() - 2 {
            let mut cut = font[..len].to_vec();
            assert_eq!(split_ligatures(&mut cut), None, "{len}");
        }
        let mut far = font.clone();
        far[20..24].fill(0xFF);
        assert_eq!(split_ligatures(&mut far), None);
    }

    #[test]
    fn a_middle_dot_that_is_too_high_gets_the_outline_of_the_dot_operator() {
        let words = |words: &[u16]| words.iter().flat_map(|word| word.to_be_bytes()).collect::<Vec<u8>>();
        // An outline of 12 bytes: one contour, the box, and a mark to tell it by.
        let glyph = |bottom: u16, top: u16, mark: u16| words(&[1, 0, bottom, 9, top, mark]);
        // Glyph 1 is `·` through the offset of its segment, glyph 2 is `∙` through its delta.
        let font = |dot: Vec<u8>, operator: Vec<u8>| {
            let mut cmap = words(&[0, 1, 3, 1, 0, 12]);
            cmap.extend(words(&[4, 42, 0, 6, 0, 0, 0]));
            cmap.extend(words(&[0xB7, 0x2219, 0xFFFF, 0, 0xB7, 0x2219, 0xFFFF]));
            cmap.extend(words(&[0, 0xDDE9, 1, 6, 0, 0, 1]));
            let places = words(&[0, 0, 6, 12]);
            let mut font = words(&[0, 1, 4, 0, 0, 0]);
            let tables = [(b"cmap", cmap), (b"glyf", [dot, operator].concat()), (b"head", vec![0; 54]), (b"loca", places)];
            let mut at = 12 + 16 * tables.len();
            for (tag, table) in &tables {
                font.extend(*tag);
                font.extend([0; 4]);
                font.extend((at as u32).to_be_bytes());
                font.extend((table.len() as u32).to_be_bytes());
                at += table.len();
            }
            font.extend(tables.into_iter().flat_map(|(_, table)| table));
            font
        };
        let mut high = font(glyph(831, 1118, 7), glyph(540, 794, 8));
        for len in 0..high.len() {
            assert_eq!(lower_middle_dot(&mut high[..len].to_vec()), None, "{len}");
        }
        assert_eq!(lower_middle_dot(&mut high), Some(()));
        assert_eq!(high, font(glyph(540, 794, 8), glyph(540, 794, 8)));
        let centred = font(glyph(518, 905, 7), glyph(468, 849, 8));
        let mut same = centred.clone();
        assert_eq!(lower_middle_dot(&mut same), None);
        assert_eq!(same, centred);
    }

    #[test]
    fn a_radio_mark_is_round_and_shows_its_dot_when_picked() {
        let area = |picked: bool, color: Color32| {
            let Shape::Mesh(mesh) = round_mark(&TONES, Pos2::new(20.0, 20.0), picked, 1.0) else {
                panic!("a mark is a mesh");
            };
            assert_eq!(mesh.calc_bounds(), Rect::from_center_size(Pos2::new(20.0, 20.0), Vec2::splat(12.0)));
            let quads = mesh.vertices.as_chunks::<4>().0.iter().filter(|quad| quad[0].color == color);
            quads.map(|quad| (quad[3].pos - quad[0].pos).x * (quad[3].pos - quad[0].pos).y).sum::<f32>()
        };
        assert_eq!(area(false, Color32::BLACK), 0.0);
        assert_eq!(area(true, Color32::BLACK), 12.0);
        assert_eq!(area(true, WINDOW), area(false, WINDOW) - 12.0);
    }

    #[test]
    fn a_scroll_bar_keeps_its_ends_for_the_arrows() {
        let track = Rect::from_min_size(Pos2::ZERO, Vec2::new(16.0, 200.0));
        let layer = LayerId::background();
        let at = |top: f32, bottom: f32| {
            Bar::new(layer, Rect::EVERYTHING, track, Rect::from_x_y_ranges(track.x_range(), top..=bottom), 1.0, false)
        };
        assert_eq!(at(0.0, 50.0).thumb.top(), 16.0);
        assert_eq!(at(150.0, 200.0).thumb.bottom(), 184.0);
        let bar = at(100.0, 150.0);
        let part = |y: f32| bar.part_at(Pos2::new(8.0, y));
        assert_eq!(part(4.0), BarPart::Arrow { on: false });
        assert_eq!(part(196.0), BarPart::Arrow { on: true });
        assert_eq!(part(30.0), BarPart::Page { on: false });
        assert_eq!(part(120.0), BarPart::Thumb);
        assert_eq!(part(170.0), BarPart::Page { on: true });
        assert!(bar.step(part(196.0)).y < 0.0 && bar.step(part(30.0)).y > 0.0);
    }

    #[test]
    fn cards_are_group_boxes_in_mac_os_9_and_pills_stay_round() {
        let mut d = dresser(Order::Background);
        d.macos9 = true;
        let mut drawn = |size: Vec2, radius: u8, outline: Color32| {
            let rect = Rect::from_min_size(Pos2::new(10.0, 10.0), size);
            let stroke = Stroke::new(1.0, outline);
            let mut shape = Shape::Rect(RectShape::new(rect, radius, macos9::FACE, stroke, StrokeKind::Inside));
            d.shape(&mut shape);
            shape
        };
        let card = drawn(Vec2::new(200.0, 80.0), 8, macos9::SHADOW);
        for (at, color) in [(10.0, macos9::SHADOW), (11.0, macos9::PAPER), (12.0, macos9::FACE)] {
            assert_eq!(pixel(&card, Pos2::new(at, at)), Some(color), "at {at}");
        }
        for (size, radius, outline, left) in [
            (Vec2::new(200.0, 80.0), 18, macos9::INK, macos9::RADIUS),
            (Vec2::new(120.0, 26.0), 8, macos9::SHADOW, macos9::RADIUS),
            (Vec2::new(18.0, 18.0), 3, macos9::SHADOW, 3),
            (Vec2::new(90.0, 24.0), 12, macos9::INK, 12),
            (Vec2::splat(32.0), 16, macos9::SHADOW, 16),
        ] {
            let Shape::Rect(shape) = drawn(size, radius, outline) else { panic!("{size:?} is no longer a rectangle") };
            assert_eq!(shape.corner_radius, CornerRadius::same(left), "{size:?}");
        }
    }

    #[test]
    fn macos9_scrollbars_register_both_axes_and_clear_held_arrows() {
        let ctx = Context::default();
        let mut d = dresser(Order::Background);
        d.macos9 = true;
        for vertical in [true, false] {
            let size = if vertical { Vec2::new(16.0, 200.0) } else { Vec2::new(200.0, 16.0) };
            let track = Rect::from_min_size(Pos2::ZERO, size);
            let thumb = if vertical { track.with_max_y(60.0) } else { track.with_max_x(60.0) };
            for (rect, pen) in [(track, macos9::TRACK_PEN), (thumb, macos9::THUMB_PEN)] {
                let mut shape = Shape::rect_filled(rect, 0, pen);
                d.shape(&mut shape);
            }
            let bar = d.bars.last().unwrap();
            assert_eq!(bar.vertical, vertical);
            assert_eq!(bar.part_at(bar.thumb.center()), BarPart::Thumb);
            assert_eq!(bar.part_at(bar.on.center()), BarPart::Arrow { on: true });
        }
        let held = Held { at: d.bars[0].on.center(), part: BarPart::Arrow { on: true }, next: 1.0 };
        ctx.data_mut(|data| {
            data.insert_temp(held_id(), held);
            data.insert_temp(bars_id(), Arc::new(d.bars));
        });
        undress(&ctx);
        assert!(ctx.data(|data| data.get_temp::<Held>(held_id())).is_none());
        assert!(ctx.data(|data| data.get_temp::<Arc<Vec<Bar>>>(bars_id())).is_none());
    }

    #[test]
    fn a_nextstep_scroll_bar_has_both_arrows_at_its_end_and_few_shapes() {
        for vertical in [true, false] {
            let mut d = Dresser { nextstep: true, tones: &nextstep::TONES, ..dresser(Order::Background) };
            let size = if vertical { Vec2::new(16.0, 2000.0) } else { Vec2::new(2000.0, 16.0) };
            let track = Rect::from_min_size(Pos2::ZERO, size);
            let handle = if vertical { track.with_min_y(1900.0) } else { track.with_min_x(1900.0) };
            let mut shapes = [(track, nextstep::TRACK_PEN), (handle, nextstep::KNOB_PEN)]
                .map(|(rect, pen)| Shape::rect_filled(rect, 0, pen));
            shapes.iter_mut().for_each(|shape| d.shape(shape));
            let bar = *d.bars.last().unwrap();
            let end = |rect: Rect| if vertical { rect.bottom() } else { rect.right() };
            assert_eq!([bar.back, bar.on, bar.thumb].map(end), [1984.0, 2000.0, 1968.0]);
            assert_eq!(bar.part_at(bar.back.center()), BarPart::Arrow { on: false });
            assert_eq!(bar.part_at(bar.on.center()), BarPart::Arrow { on: true });
            assert_eq!(bar.part_at(Pos2::new(4.0, 4.0)), BarPart::Page { on: false });
            let [Shape::Noop, Shape::Vec(parts)] = &shapes else { panic!("{shapes:?}") };
            let vertices = parts.iter().map(|part| match part {
                Shape::Mesh(mesh) => mesh.vertices.len(),
                _ => panic!("{part:?}"),
            });
            // The dots are one rectangle with a texture, however long the track is.
            assert_eq!(vertices.clone().take(2).collect::<Vec<_>>(), [4, 4]);
            assert!(vertices.sum::<usize>() < 400);
        }
    }

    #[test]
    fn dragging_a_nextstep_knob_keeps_it_under_the_pointer() {
        let ctx = Context::default();
        let track = Rect::from_min_size(Pos2::new(100.0, 0.0), Vec2::new(16.0, 200.0));
        let handle = track.with_min_y(150.0);
        let bar = Bar::new(LayerId::background(), Rect::EVERYTHING, track, handle, 1.0, true);
        assert_eq!(bar.thumb.bottom(), 168.0);
        ctx.data_mut(|d| d.insert_temp(bars_id(), Arc::new(vec![bar])));
        let button = |y: f32, pressed: bool| egui::Event::PointerButton {
            pos: Pos2::new(108.0, y),
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let steered = |events: Vec<egui::Event>| {
            let mut input = egui::RawInput { time: Some(1.0), events, ..Default::default() };
            steer_scroll_bars(&ctx, &mut input);
            input.events
        };
        let at = |event: &egui::Event| match event {
            egui::Event::PointerButton { pos, .. } | egui::Event::PointerMoved(pos) => pos.y,
            _ => panic!("{event:?}"),
        };
        let press = steered(vec![button(bar.thumb.top(), true)]);
        assert!(handle.expand(0.1).contains(Pos2::new(108.0, at(&press[0]))), "{press:?}");
        let moved = steered(vec![egui::Event::PointerMoved(Pos2::new(108.0, 84.0))]);
        assert_eq!(at(&moved[0]), 100.0);
        let released = steered(vec![button(84.0, false)]);
        assert_eq!(released.iter().map(at).collect::<Vec<_>>(), [100.0, 84.0]);
        let free = steered(vec![egui::Event::PointerMoved(Pos2::new(108.0, 84.0))]);
        assert_eq!(at(&free[0]), 84.0);
    }

    #[test]
    fn a_press_on_an_arrow_scrolls_instead_of_jumping() {
        let ctx = Context::default();
        let track = Rect::from_min_size(Pos2::new(100.0, 0.0), Vec2::new(16.0, 200.0));
        let bar = Bar::new(LayerId::background(), Rect::EVERYTHING, track, track.with_max_y(50.0), 1.0, false);
        ctx.data_mut(|d| d.insert_temp(bars_id(), Arc::new(vec![bar])));
        let press = |y: f32, pressed: bool, time: f64| egui::RawInput {
            time: Some(time),
            events: vec![egui::Event::PointerButton {
                pos: Pos2::new(108.0, y),
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        };
        let wheel = |input: &egui::RawInput| match input.events.as_slice() {
            [egui::Event::MouseWheel { delta, .. }] => delta.y,
            _ => 0.0,
        };
        let mut input = press(195.0, true, 1.0);
        steer_scroll_bars(&ctx, &mut input);
        assert_eq!(wheel(&input), -48.0);
        let mut wait = egui::RawInput { time: Some(1.1), ..Default::default() };
        steer_scroll_bars(&ctx, &mut wait);
        assert!(wait.events.is_empty());
        let mut repeat = egui::RawInput { time: Some(1.5), ..Default::default() };
        steer_scroll_bars(&ctx, &mut repeat);
        assert_eq!(wheel(&repeat), -48.0);
        let mut release = press(195.0, false, 1.6);
        steer_scroll_bars(&ctx, &mut release);
        assert!(release.events.is_empty());
        let mut thumb = press(30.0, true, 2.0);
        steer_scroll_bars(&ctx, &mut thumb);
        assert_eq!(thumb.events.len(), 1, "the handle is dragged by egui");
    }

    #[test]
    fn both_drawings_of_every_icon_paint_something() {
        let options = Default::default();
        for icon in Win2kIcon::ALL {
            for px in [16, 32] {
                let hint = egui::SizeHint::Size { width: px, height: px, maintain_aspect_ratio: true };
                let image = egui_extras::image::load_svg_bytes_with_size(&icon.svg(px), hint, &options)
                    .unwrap_or_else(|e| panic!("{icon:?} at {px}: {e}"));
                let solid = image.pixels().iter().filter(|px| px.a() == 255).count();
                assert!(solid > 20, "{icon:?} at {px} is blank");
            }
            assert_ne!(icon.svg(16), icon.svg(32), "{icon:?} has one drawing");
        }
    }

    #[test]
    fn every_icon_of_the_set_is_used() {
        let used: Vec<Win2kIcon> = Icon::ALL
            .iter()
            .filter_map(|icon| match drawing(*icon) {
                Drawing::Art(art) => Some(art),
                _ => None,
            })
            .chain(FileIcon::ALL.iter().map(|icon| file_drawing(*icon)))
            .chain(DIRECT.iter().copied())
            .collect();
        for icon in Win2kIcon::ALL {
            assert!(used.contains(icon), "{icon:?}");
        }
    }

    /// Icons that views name themselves.
    const DIRECT: &[Win2kIcon] = &[Win2kIcon::Computer, Win2kIcon::Mail];

    #[test]
    fn lines_of_a_tree_end_at_the_last_row() {
        // a, a/b, a/b/c, a/b/d, a/e, f
        let depths = [0, 1, 2, 2, 1, 0];
        let lines = |row: usize| lines_below(depths[row], depths[row + 1..].iter().copied());
        assert_eq!([0, 1, 2, 3, 4, 5].map(lines), [0b1, 0b11, 0b11, 0b1, 0b0, 0b0]);
        assert_eq!(lines_below(40, [40, 1]), 0b1, "levels past the bits have no line");
        assert_eq!(lines_below(1, [2, 1]), 0b11, "the line to the children starts at the row itself");
    }

    #[test]
    fn an_alert_that_only_warns_is_no_error() {
        let p = crate::theme::Palette::for_theme(crate::theme::ThemeKind::Windows2000);
        let art = |tint| match drawing_in(Icon::CircleX, tint) {
            Drawing::Art(art) => art,
            _ => panic!("no drawing"),
        };
        for warning in [p.status_warning, p.dot_warning, p.on_face().status_warning] {
            assert_eq!(art(warning), Win2kIcon::Warning);
        }
        for error in [p.status_danger, p.dot_danger, p.foreground, p.foreground_muted] {
            assert_eq!(art(error), Win2kIcon::Error);
        }
    }

    #[test]
    fn no_win2k_surface_collides_with_a_pen_or_scrollbar_token() {
        let p = crate::theme::Palette::for_theme(crate::theme::ThemeKind::Windows2000);
        let surfaces = [
            p.surface0,
            p.surface1,
            p.surface2,
            p.surface3,
            p.surface4,
            p.surface_sidebar,
            p.surface_hover,
            p.surface_selected,
            p.dot_idle,
        ];
        for pen in [PEN, PEN_WINDOW, PEN_FOCUS, PEN_TREE, TRACK, THUMB] {
            assert!(!surfaces.contains(&pen), "surface collides with pen {pen:?}");
        }
    }

    #[test]
    fn active_and_idle_captions_keep_text_readable() {
        use crate::theme::contrast;
        for shade in [CAPTION[0], CAPTION[1]] {
            assert!(contrast(HILIGHT, shade) >= 4.5, "active caption contrast on {shade:?}");
        }
        for shade in [IDLE_CAPTION[0], IDLE_CAPTION[1]] {
            assert!(contrast(FACE, shade) >= 4.5, "idle caption contrast on {shade:?}");
        }
    }

    #[test]
    fn paint_tree_lines_batches_into_a_single_mesh_and_handles_dpi() {
        let ctx = Context::default();
        for ppp in [1.0_f32, 1.25, 1.5, 2.0] {
            let input = egui::RawInput {
                viewports: [(
                    egui::ViewportId::ROOT,
                    egui::ViewportInfo { native_pixels_per_point: Some(ppp), ..Default::default() },
                )]
                .into_iter()
                .collect(),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                let icon = Rect::from_min_size(Pos2::new(60.0, 20.0), Vec2::splat(16.0));
                paint_tree_lines(ui.painter(), icon, Some(58.0), egui::Rangef::new(10.0, 50.0), 16.0, 3, 0b1111);
            });
            out.textures_delta.clear();
            assert_eq!(out.shapes.len(), 1, "tree lines should batch into one textured mesh at ppp={ppp}");
            let Shape::Mesh(mesh) = &out.shapes[0].shape else {
                panic!("expected batched mesh");
            };
            assert!(mesh.is_valid() && !mesh.is_empty());
        }
    }

    #[test]
    fn zero_size_scroll_track_never_produces_nan() {
        let track = Rect::from_min_size(Pos2::new(10.0, 10.0), Vec2::ZERO);
        let bar = Bar::new(LayerId::background(), Rect::EVERYTHING, track, track, 1.5, false);
        assert!(bar.thumb.min.x.is_finite() && bar.thumb.min.y.is_finite());
        assert!(bar.thumb.max.x.is_finite() && bar.thumb.max.y.is_finite());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn classic_font_cache_hits_and_stays_bounded() {
        let mut cache = ClassicFontCache::default();
        let mut loads = 0usize;
        let fake_pair = |n: usize| [PathBuf::from(format!("reg_{n}.ttf")), PathBuf::from(format!("bold_{n}.ttf"))];
        let dummy = || Some([Arc::new(egui::FontData::from_owned(vec![1])), Arc::new(egui::FontData::from_owned(vec![2]))]);

        let first = cache.get_or_load(fake_pair(0), |_| {
            loads += 1;
            dummy()
        }).unwrap();
        let second = cache.get_or_load(fake_pair(0), |_| {
            loads += 1;
            dummy()
        }).unwrap();
        assert_eq!(loads, 1, "second request must hit classic font cache");
        assert!(Arc::ptr_eq(&first[0], &second[0]));
        assert!(Arc::ptr_eq(&first[1], &second[1]));

        for i in 1..=ClassicFontCache::LIMIT + 3 {
            cache.get_or_load(fake_pair(i), |_| {
                loads += 1;
                dummy()
            });
        }
        assert_eq!(cache.entries.len(), ClassicFontCache::LIMIT, "cache size must stay bounded");
    }
}
