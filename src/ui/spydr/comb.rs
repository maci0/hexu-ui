//! The comb: where each task has its cell, and how a cell is drawn. A cell fills with honey as its
//! task gets done, so a glance at the hive tells how far a run is.

use super::ink::{Frame, Ink};
use super::look::Look;
use crate::spydr::TaskId;
use egui::{Color32, Pos2, Rect, Vec2, pos2, vec2};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::f32::consts::{FRAC_PI_2, PI, TAU};

/// From the middle of a cell to each of its corners.
pub const RADIUS: f32 = 92.0;
/// The room between two cells.
const WALL: f32 = 13.0;
const SQRT3: f32 = 1.732_050_8;
/// From one cell to the next.
pub const PITCH: f32 = RADIUS * SQRT3 + WALL;
/// The box around a cell of the comb, and the plaque of a task in a tree.
pub const CELL: Vec2 = vec2(RADIUS * SQRT3, RADIUS * 2.0);
pub const PLAQUE: Vec2 = vec2(222.0, 76.0);
/// How far the points of a plaque stick out.
pub const POINT: f32 = 20.0;
/// The rim around the floor of a cell, and the thickness of the comb below it.
const RIM: f32 = 6.5;
const DEPTH: f32 = 8.0;
/// How many straight pieces the surface of the honey has.
const WAVES: usize = 10;

// -- Places --------------------------------------------------------------------------------------

/// A place in the comb. Rows are level, and every second one is shifted by half a cell.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Hex {
    pub q: i32,
    pub r: i32,
}

impl Hex {
    pub const AROUND: [Self; 6] = [
        Self { q: 1, r: 0 }, Self { q: 0, r: 1 }, Self { q: -1, r: 1 },
        Self { q: -1, r: 0 }, Self { q: 0, r: -1 }, Self { q: 1, r: -1 },
    ];

    pub const fn plus(self, other: Self, times: i32) -> Self {
        Self { q: self.q + other.q * times, r: self.r + other.r * times }
    }

    pub fn middle(self) -> Pos2 {
        pos2((self.q as f32 + self.r as f32 * 0.5) * PITCH, self.r as f32 * PITCH * SQRT3 * 0.5)
    }

    /// The cell around a point. A point in a wall belongs to the nearest cell.
    pub fn around(at: Pos2) -> Self {
        let r = at.y / (PITCH * SQRT3 * 0.5);
        let q = at.x / PITCH - r * 0.5;
        let s = -q - r;
        let (mut rq, mut rr, rs) = (q.round(), r.round(), s.round());
        let (dq, dr, ds) = ((rq - q).abs(), (rr - r).abs(), (rs - s).abs());
        if dq > dr && dq > ds {
            rq = -rr - rs;
        } else if dr > ds {
            rr = -rq - rs;
        }
        Self { q: rq as i32, r: rr as i32 }
    }

    /// The cells that are `far` steps away.
    fn ring(self, far: i32) -> impl Iterator<Item = Self> {
        let start = self.plus(Self::AROUND[4], far);
        (0..6).flat_map(move |side| {
            let corner = (0..side).fold(start, |at, side: usize| at.plus(Self::AROUND[side], far));
            let along = Self::AROUND[side];
            (0..far).map(move |step| corner.plus(along, step))
        })
    }
}

/// Whether a point is inside the cell, and not in the corners of the box around it.
pub fn is_inside(off: Vec2, radius: f32) -> bool {
    let (x, y) = (off.x.abs(), off.y.abs());
    x <= radius * SQRT3 * 0.5 && y <= radius - x / SQRT3
}

/// Gives every task of `order`, parents first, a free cell close to its parent. Cells in `homes` stay
/// where they are, so that a run that grows does not move what is there already.
pub fn settle<'a>(order: &[TaskId], children: impl Fn(TaskId) -> &'a [TaskId], homes: &mut BTreeMap<TaskId, Hex>) {
    // Each part of the run gets a slice of the circle around the root, as wide as it has leaves.
    let mut leaves = vec![0.0_f32; order.len()];
    let mut end = order.len();
    for (i, &id) in order.iter().enumerate().rev() {
        let start = end - children(id).len();
        leaves[i] = leaves[start..end].iter().sum::<f32>().max(1.0);
        end = start;
    }
    let first = leaves.get(1).map_or(0.0, |child| TAU * child / leaves[0]);
    let count = children(order[0]).len();
    let middle = match count {
        0 | 1 => 0.0,
        // An odd number is even around the root only if one of them stands on an axis of the comb.
        _ if count % 2 == 1 => ((-FRAC_PI_2 - first * 0.5) / (PI / 3.0)).round() * (PI / 3.0),
        _ => -FRAC_PI_2 - first * 0.5,
    };
    let mut slices = Vec::with_capacity(order.len());
    slices.push((middle - first * 0.5, TAU));

    let mut taken: HashSet<Hex> = homes.values().copied().collect();
    taken.insert(*homes.entry(order[0]).or_default());
    for (i, &id) in order.iter().enumerate() {
        let (mut from, wide) = slices[i];
        let parent = homes[&id];
        let start = slices.len();
        for (child, share) in children(id).iter().zip(&leaves[start..start + children(id).len()]) {
            let part = wide * share / leaves[i];
            slices.push((from, part));
            if !homes.contains_key(child) {
                let place = beside(parent, Vec2::angled(from + part * 0.5), &taken);
                homes.insert(*child, place);
                taken.insert(place);
            }
            from += part;
        }
    }
}

/// The best free cell near `parent` for a task that should stand in `direction` from the root.
fn beside(parent: Hex, direction: Vec2, taken: &HashSet<Hex>) -> Hex {
    let home = parent.middle();
    let cost = |hex: Hex| {
        let at = hex.middle();
        let out = at.to_vec2() / PITCH;
        let aside = (out.x * direction.y - out.y * direction.x).abs();
        let behind = (-out.dot(direction)).max(0.0);
        let far = at.distance(home) / PITCH;
        // Straight through a neighbour, the way to the parent cannot be seen.
        let hidden = far > 1.9 && taken.contains(&Hex::around(home + (at - home) * 0.5));
        // A screen is wider than tall.
        far + 0.34 * aside + 0.6 * behind + 0.03 * vec2(out.x, out.y * 1.4).length() + if hidden { 0.5 } else { 0.0 }
    };
    let mut best = (f32::INFINITY, parent);
    for far in 1.. {
        // No cell of this ring is closer than its flat sides.
        if best.0 <= far as f32 * SQRT3 * 0.5 {
            break;
        }
        for hex in parent.ring(far).filter(|hex| !taken.contains(hex)) {
            let cost = cost(hex);
            if cost < best.0 {
                best = (cost, hex);
            }
        }
    }
    best.1
}

/// What stands around the cells of a run.
#[derive(Default)]
pub struct Ground {
    /// Empty cells next to the run, and how strongly they show.
    pub empty: Vec<(Pos2, f32)>,
    /// The sides where one branch of the run ends, as corners of the comb.
    pub borders: Vec<(TaskId, [Pos2; 2])>,
}

impl Ground {
    /// `branch` is the subtask of the root that a task belongs to, if that has subtasks itself.
    pub fn new(places: &BTreeMap<TaskId, Hex>, branch: impl Fn(TaskId) -> Option<TaskId>) -> Self {
        let owners: HashMap<Hex, Option<TaskId>> = places.iter().map(|(id, hex)| (*hex, branch(*id))).collect();
        let mut empty = Vec::new();
        let mut seen: HashSet<Hex> = owners.keys().copied().collect();
        let mut edge: Vec<Hex> = places.values().copied().collect();
        // A large run fills the view by itself.
        for strength in if places.len() > 60 { &[1.0][..] } else { &[1.0, 0.45, 0.16] } {
            let mut next = Vec::new();
            for hex in edge.iter().flat_map(|hex| Hex::AROUND.map(|way| hex.plus(way, 1))) {
                if seen.insert(hex) {
                    next.push(hex);
                    empty.push((hex.middle(), *strength));
                }
            }
            edge = next;
        }
        let mut borders = Vec::new();
        for (id, hex) in places {
            let Some(own) = owners[hex] else { continue };
            for (side, way) in Hex::AROUND.into_iter().enumerate() {
                if owners.get(&hex.plus(way, 1)).copied().flatten() != Some(own) {
                    let corner = |turn: f32| Vec2::angled(PI / 3.0 * (side as f32 + turn)) * (PITCH / SQRT3);
                    borders.push((*id, [corner(-0.5), corner(0.5)].map(|off| off.to_pos2())));
                }
            }
        }
        Self { empty, borders }
    }
}

// -- Drawing -------------------------------------------------------------------------------------

/// The outline of a cell or a plaque around its middle, clockwise from the top.
#[derive(Clone, Copy)]
pub struct Outline {
    corners: [Vec2; 6],
    round: f32,
    /// Tells a cell from a plaque in the keys of stamps.
    is_cell: bool,
}

impl Outline {
    pub fn cell() -> Self {
        let corners = std::array::from_fn(|i| Vec2::angled(-FRAC_PI_2 + PI / 3.0 * i as f32) * RADIUS);
        Self { corners, round: 11.0, is_cell: true }
    }

    pub fn plaque() -> Self {
        let (x, y, cut) = (PLAQUE.x * 0.5, PLAQUE.y * 0.5, PLAQUE.x * 0.5 - POINT);
        let corners = [vec2(-cut, -y), vec2(cut, -y), vec2(x, 0.0), vec2(cut, y), vec2(-cut, y), vec2(-x, 0.0)];
        Self { corners, round: 9.0, is_cell: false }
    }

    pub fn height(&self) -> f32 {
        self.corners.iter().map(|c| c.y).fold(0.0, f32::max)
    }

    /// Reaching less than this many points up from its middle, a cell has only its rim and its honey.
    fn far(&self) -> f32 {
        if self.is_cell { 30.0 } else { 20.0 }
    }

    /// How many points a corner has. Small cells need no round ones.
    fn steps(&self, size: f32) -> usize {
        if size < self.far() { 1 } else if size < 40.0 { 2 } else { 3 }
    }

    /// The corners after every side moved out by `grow`.
    fn moved(&self, grow: f32) -> [Vec2; 6] {
        std::array::from_fn(|i| {
            let [a, b, c] = [5, 0, 1].map(|by| self.corners[(i + by) % 6]);
            let normal = |from: Vec2, to: Vec2| { let way = (to - from).normalized(); vec2(way.y, -way.x) };
            let (before, after) = (normal(a, b), normal(b, c));
            b + (before + after) / (1.0 + before.dot(after)) * grow
        })
    }

    /// Points along the outline, moved out by `grow`, with `steps` points per corner.
    fn points(&self, grow: f32, steps: usize) -> impl Iterator<Item = Vec2> + Clone {
        let corners = self.moved(grow);
        let cut = (self.round + grow).max(3.0) * 0.6;
        (0..6 * steps).map(move |at| {
            let (i, step) = (at / steps, at % steps);
            let [a, b, c] = [5, 0, 1].map(|by| corners[(i + by) % 6]);
            if steps == 1 {
                return b;
            }
            let (from, to) = (b + (a - b).normalized() * cut, b + (c - b).normalized() * cut);
            super::ink::bend(from, b, to, step as f32 / (steps - 1) as f32)
        })
    }

    /// Fills the outline with one colour.
    pub fn stamp(&self, ink: &mut Ink, frame: &Frame, color: Color32) {
        ink.fill(frame, Vec2::ZERO, self.points(0.0, 1), |_| color);
    }

    /// Covers cells, each with its share of the walls around it, or plaques. Cells side by side leave no gap.
    pub fn shade(&self, ink: &mut Ink, scale: f32, cells: impl Iterator<Item = (Pos2, Color32)>) {
        let wall = if self.is_cell { WALL * 0.5 } else { 0.0 };
        let corners = self.moved(wall).map(|corner| {
            (corner + vec2(0.0, if corner.y > 0.0 { DEPTH + 1.0 - wall } else { 0.0 })) * scale
        });
        for (middle, color) in cells {
            let first = ink.mesh.vertices.len() as u32;
            for corner in corners {
                ink.mesh.colored_vertex(middle + corner, color);
            }
            for i in 1..5 {
                ink.mesh.add_triangle(first, first + i, first + i + 1);
            }
        }
    }

    /// The top of the outline above `x`, and how steep it is there.
    pub fn roof(&self, x: f32) -> (Vec2, f32) {
        for i in 0..6 {
            let (a, b) = (self.corners[i], self.corners[(i + 1) % 6]);
            if b.x > a.x && (a.x..=b.x).contains(&x) {
                return (a + (b - a) * ((x - a.x) / (b.x - a.x)), (b.y - a.y).atan2(b.x - a.x));
            }
        }
        (vec2(x, 0.0), 0.0)
    }
}

/// What a cell looks like in this frame.
#[derive(Clone, Copy, PartialEq)]
pub struct Cell {
    /// The colour of its rim, and how strongly the rim takes it.
    pub tint: Color32,
    pub strength: f32,
    /// How full of honey it is, from 0 to 1.
    pub level: f32,
    /// How much the honey moves, from 0 to 1.
    pub energy: f32,
    pub is_root: bool,
    pub is_dry: bool,
    /// How far it is lifted towards the pointer, from 0 to 1.
    pub lift: f32,
    pub ring: Option<Color32>,
    pub seed: f32,
}

impl Cell {
    /// Whether its honey moves. Far away nobody would see it, and an empty or a full cell has no surface.
    pub fn flows(&self, outline: &Outline, frame: &Frame) -> bool {
        self.energy > 0.0 && outline.height() * frame.scale() > outline.far() && self.level > 0.001 && self.level < 0.995
    }
}

/// Draws a cell with its middle at the origin of `frame`, whose unit is a point at full size. `time`
/// moves the honey of a cell that has energy.
pub fn draw(ink: &mut Ink, look: &Look, frame: &Frame, outline: &Outline, cell: &Cell, time: f32) {
    if cell.lift > 0.0 {
        base(ink, look, frame, outline, cell);
        honey(ink, look, frame, outline, cell, time);
        top(ink, look, frame, outline, cell);
        return;
    }
    // Steps that are too small to see, so that the same few stamps do for all cells of a hive.
    let (strength, level) = ((cell.strength * 64.0).round(), (cell.level * 160.0).round());
    let variant = cell.seed.rem_euclid(4.0).floor();
    let still = Cell { strength: strength / 64.0, level: level / 160.0, energy: 0.0, seed: variant * 1.7, ..*cell };
    let key = (outline.is_cell, cell.tint, strength as i32, cell.is_root, cell.ring);
    let dry = cell.is_dry.then_some(variant as i32);
    if cell.flows(outline, frame) {
        ink.stamp((key, "base"), frame, |ink, frame| base(ink, look, frame, outline, &still));
        honey(ink, look, frame, outline, cell, time);
        ink.stamp((key, dry, "top"), frame, |ink, frame| top(ink, look, frame, outline, &still));
    } else {
        let waves = if cell.level < 0.995 { variant as i32 } else { 0 };
        ink.stamp((key, dry, level as i32, waves, "cell"), frame, |ink, frame| {
            base(ink, look, frame, outline, &still);
            honey(ink, look, frame, outline, &still, 0.0);
            top(ink, look, frame, outline, &still);
        });
    }
}

/// How far in from the outline the floor of a cell starts.
fn edge_of(cell: &Cell) -> f32 {
    -RIM - if cell.is_root { 1.5 } else { 0.0 }
}

/// The wax of a cell: its shadow, its walls and the floor.
fn base(ink: &mut Ink, look: &Look, frame: &Frame, outline: &Outline, cell: &Cell) {
    let size = outline.height() * frame.scale();
    let steps = outline.steps(size);
    let (wax, tall) = (&look.wax, outline.height());
    if size > outline.far() {
        // A soft edge wider than a corner is round would fold over itself.
        let (round, fall) = (Outline { round: 34.0, ..*outline }, vec2(0.0, 13.0 + 6.0 * cell.lift));
        ink.blur(frame, fall, round.points(-4.0, steps).map(|p| p + fall), 15.0 + 8.0 * cell.lift, look.shadow);
    }
    let rim = wax.rim.lerp_to_gamma(cell.tint, cell.strength);
    let (bright, dark) = (rim.lerp_to_gamma(look.coat.glint, 0.34), rim.lerp_to_gamma(look.coat.ink, 0.48));
    let side = rim.lerp_to_gamma(look.coat.ink, 0.66);
    ink.fill(frame, vec2(0.0, DEPTH), outline.points(0.0, steps).map(|p| p + vec2(0.0, DEPTH)), |_| side);
    // The light comes from above, a little from the left.
    let lit = |p: Vec2| {
        let sun = (p.normalized().dot(vec2(-0.42, -0.91)) * 0.5 + 0.5).clamp(0.0, 1.0);
        if sun > 0.5 { rim.lerp_to_gamma(bright, sun * 2.0 - 1.0) } else { dark.lerp_to_gamma(rim, sun * 2.0) }
    };
    ink.fill(frame, Vec2::ZERO, outline.points(0.0, steps), lit);
    if cell.is_root && size > outline.far() {
        // The queen's cell has a second rim.
        ink.line(frame, outline.points(-RIM * 0.5, steps).map(|p| (p, 1.3, look.coat.light)), true);
    }
    let floor = |p: Vec2| wax.pit.lerp_to_gamma(wax.floor, ((p.y / tall + 1.0) * 0.72).clamp(0.0, 1.0));
    ink.fill(frame, Vec2::ZERO, outline.points(edge_of(cell), steps), floor);
}

/// What lies over the honey: the shadow and the light of the rim, glass, cracks and the selection.
fn top(ink: &mut Ink, look: &Look, frame: &Frame, outline: &Outline, cell: &Cell) {
    let size = outline.height() * frame.scale();
    let (steps, edge, tall) = (outline.steps(size), edge_of(cell), outline.height());
    let soft = |color: Color32, share: f32| color.gamma_multiply(share.clamp(0.0, 1.0));
    if size > outline.far() {
        ink.line(frame, outline.points(edge - 1.6, steps).map(|p| {
            (p, 4.2, soft(look.coat.ink, look.wax.recess * (-p.y / tall * 0.8 + 0.35)))
        }), true);
    }
    if size > 40.0 {
        // The lower lip and the crest catch the light, each from one vertical side to the other.
        let bright = look.wax.rim.lerp_to_gamma(cell.tint, cell.strength).lerp_to_gamma(look.coat.glint, 0.34);
        let lip = outline.points(edge, steps).skip(2 * steps - 1).take(3 * steps + 2);
        ink.line(frame, lip.map(|p| (p, 1.0, soft(bright, p.y / tall * 0.8))), false);
        let crest = outline.points(-0.9, steps).cycle().skip(5 * steps - 1).take(3 * steps + 2);
        ink.line(frame, crest.map(|p| (p, 1.1, soft(look.coat.glint, -p.y / tall * look.wax.crest))), false);
    }
    if let (Some(glass), true) = (look.p.glass, size > outline.far()) {
        gloss(ink, frame, outline, edge, glass.sheen_top, glass.sheen_mid);
    }
    if cell.is_dry && size > outline.far() {
        cracks(ink, look, frame, outline, edge, cell.seed);
    }
    if let Some(color) = cell.ring {
        ink.line(frame, outline.points(6.5, steps.max(2)).map(|p| (p, 2.4, color)), true);
    }
}

/// The honey in a cell, with its surface at `level`.
fn honey(ink: &mut Ink, look: &Look, frame: &Frame, outline: &Outline, cell: &Cell, time: f32) {
    if cell.level <= 0.001 {
        return;
    }
    let size = outline.height() * frame.scale();
    let (edge, steps) = (edge_of(cell), outline.steps(size));
    let wax = &look.wax;
    let (tall, tip) = (outline.height(), outline.height() + edge);
    let is_full = cell.level > 0.995;
    let top = tip - 2.0 * tip * cell.level.clamp(0.0, 1.0);
    let shade = |p: Vec2| wax.honey_top.lerp_to_gamma(wax.honey_low, ((p.y - top) / (1.3 * tall)).clamp(0.0, 1.0));
    if is_full {
        ink.fill(frame, Vec2::ZERO, outline.points(edge, steps), shade);
        if size > outline.far() {
            // A full cell is closed with wax, which shines along its upper side.
            let shine = outline.points(edge - 8.0, 5).skip(25).chain(outline.points(edge - 8.0, 5).take(5));
            let shine: Vec<_> = shine.collect();
            let last = (shine.len() - 1) as f32;
            ink.line(frame, shine.iter().enumerate().map(|(i, p)| {
                (*p, 3.4, look.coat.glint.gamma_multiply(wax.shine * (PI * i as f32 / last).sin().max(0.0)))
            }), false);
        }
        return;
    }
    let swell = if size > outline.far() { 1.2 + 2.6 * cell.energy } else { 0.0 };
    let wave = |x: f32| {
        let t = time * (1.1 + 1.6 * cell.energy) + cell.seed;
        swell * ((x * 0.052 + t).sin() + 0.5 * (x * 0.093 - t * 1.37).sin())
    };
    // What is below the surface of the outline, and the two places where the surface meets it.
    let ring: Vec<Vec2> = outline.points(edge, steps).collect();
    let mut below = Vec::with_capacity(ring.len() + 20);
    let mut shore = [0.0_f32; 2];
    for i in 0..ring.len() {
        let (a, b) = (ring[i], ring[(i + 1) % ring.len()]);
        if a.y >= top {
            below.push(a);
        }
        if (a.y >= top) != (b.y >= top) {
            let x = a.x + (b.x - a.x) * (top - a.y) / (b.y - a.y);
            below.push(vec2(x, top));
            if b.y < top {
                // The outline goes clockwise, so it comes out of the honey on the left.
                shore[0] = x;
                let right = (0..ring.len()).map(|k| (ring[k], ring[(k + 1) % ring.len()]))
                    .find(|(c, d)| c.y < top && d.y >= top)
                    .map_or(-x, |(c, d)| c.x + (d.x - c.x) * (top - c.y) / (d.y - c.y));
                shore[1] = right;
                below.extend((1..WAVES).map(|k| {
                    let x = egui::lerp(x..=right, k as f32 / WAVES as f32);
                    vec2(x, top + wave(x) * (PI * k as f32 / WAVES as f32).sin())
                }));
            }
        }
    }
    if below.len() < 3 {
        return;
    }
    let middle = vec2((shore[0] + shore[1]) * 0.5, top + (tip - top) * 0.45);
    ink.fill(frame, middle, below.iter().copied(), shade);
    if size > outline.far() {
        // There is text in the middle, which a bright line would strike through.
        let bright = |part: f32| {
            let side = (part * 2.0 - 1.0).powi(2);
            look.wax.surface.gamma_multiply(if outline.is_cell { 0.30 + 0.70 * side } else { 0.4 })
        };
        let surface = (0..=WAVES).map(|k| {
            let part = k as f32 / WAVES as f32;
            let x = egui::lerp(shore[0]..=shore[1], part);
            (vec2(x, top + wave(x) * (PI * part).sin()), 1.8, bright(part))
        });
        ink.line(frame, surface, false);
    }
    if cell.energy > 0.0 && size > 34.0 && time != 0.0 {
        for i in 0..4_u8 {
            let i = f32::from(i);
            let way = (time * (0.16 + 0.05 * i) * (0.5 + cell.energy) + cell.seed + i * 0.29).fract();
            let y = egui::lerp(tip * 0.86..=top + 5.0, way);
            let x = (i - 1.5) * 24.0 + 4.0 * (time * 1.7 + i).sin();
            if y > top + 4.0 && x.abs() < (tip - y) * 1.5 {
                let color = look.wax.surface.gamma_multiply(0.55 * (PI * way).sin().max(0.0));
                ink.oval(frame, vec2(x, y), Vec2::splat(1.5 + 0.7 * i * 0.5), 0.0, |_| color);
            }
        }
    }
}

/// The glass of the themes that have some: bright down to a soft curve through the middle.
fn gloss(ink: &mut Ink, frame: &Frame, outline: &Outline, edge: f32, top: Color32, low: Color32) {
    let tall = outline.height();
    let base = -0.30 * tall;
    let upper = outline.points(edge - 2.0, 4).filter(move |p| p.y < base);
    // The outline starts at the top, so its left side comes last.
    let (mut left, right): (Vec<_>, Vec<_>) = upper.partition(|p| p.x < 0.0);
    left.extend(right);
    let (Some(from), Some(to)) = (left.first().copied(), left.last().copied()) else { return };
    left.extend((1..10_u8).map(|i| super::ink::bend(vec2(to.x, base), vec2(0.0, base + 0.26 * tall), vec2(from.x, base), f32::from(i) / 10.0)));
    let middle = vec2(0.0, base - 0.16 * tall);
    ink.fill(frame, middle, left, |p| top.lerp_to_gamma(low, ((p.y + tall) / (0.85 * tall)).clamp(0.0, 1.0)).gamma_multiply(0.8));
}

/// A failed cell is dry, and its floor has cracks.
fn cracks(ink: &mut Ink, look: &Look, frame: &Frame, outline: &Outline, edge: f32, seed: f32) {
    let (wide, tall) = (outline.corners.iter().map(|c| c.x).fold(0.0, f32::max) + edge, outline.height() + edge);
    let color = look.failed.gamma_multiply(0.42);
    for (from, turn) in [(vec2(0.62, -0.42), 2.5), (vec2(-0.55, 0.50), -0.55), (vec2(0.28, 0.66), -1.9)] {
        let mut at = from * vec2(wide, tall);
        let way = |i: u8| turn + 0.55 * (seed * 7.0 + f32::from(i) * 2.4).sin();
        let points: Vec<_> = (0..5_u8).map(|i| {
            let here = at;
            at += Vec2::angled(way(i)) * tall * 0.10;
            (here, 1.7 - 0.3 * f32::from(i), color)
        }).collect();
        ink.line(frame, points, false);
    }
}

/// An empty cell beside the run.
pub fn draw_empty(ink: &mut Ink, look: &Look, frame: &Frame, outline: &Outline, strength: f32) {
    let share = (strength * 32.0).round();
    ink.stamp(("empty", outline.is_cell, share as i32), frame, |ink, frame| {
        let (wax, strength) = (&look.wax, share / 32.0);
        let steps = outline.steps(outline.height() * frame.scale()).min(2);
        ink.fill(frame, Vec2::ZERO, outline.points(-1.0, steps), |p| {
            wax.hollow.gamma_multiply(strength * (0.75 - 0.35 * (p.y / outline.height())))
        });
        let line = |p: Vec2| wax.rim.gamma_multiply(strength * (0.42 - 0.22 * (p.y / outline.height())));
        ink.line(frame, outline.points(-1.0, steps).map(|p| (p, 1.3, line(p))), true);
    });
}

/// The opening between a cell and the one beside it in direction `way`, which is one of
/// [`Hex::AROUND`]. The origin of `frame` is half way between the two. Honey stands in it once work goes
/// through.
pub fn draw_door(ink: &mut Ink, look: &Look, frame: &Frame, way: Hex, flows: bool, tint: Color32) {
    let is_small = RADIUS * frame.scale() < 36.0;
    ink.stamp(("door", way, flows, tint, is_small), frame, |ink, frame| {
        let (wax, way) = (&look.wax, way.middle().to_vec2().normalized());
        let side = way.rot90();
        let half = WALL * 0.5 + RIM;
        let steps = if is_small { 2_u8 } else { 6 };
        // Honey between two walls draws in towards the middle, and swells a little where it comes out.
        let wall = move |t: f32, s: f32| way * t * half + side * s * (8.0 + 4.5 * t * t);
        let along = move |i: u8| 2.0 * f32::from(i) / f32::from(steps) - 1.0;
        let end = move |t: f32, s: f32| way * t * (half + 3.4 * (1.0 - s * s)) + side * s * 12.5;
        let outline = (0..=steps).map(|i| wall(along(i), 1.0))
            .chain((1..4_u8).map(|i| end(1.0, 1.0 - f32::from(i) / 2.0)))
            .chain((0..=steps).map(|i| wall(-along(i), -1.0)))
            .chain((1..4_u8).map(|i| end(-1.0, f32::from(i) / 2.0 - 1.0)));
        let (core, edge) = if flows { (wax.surface.lerp_to_gamma(wax.honey_top, 0.35), wax.honey_top) } else { (wax.pit, wax.pit) };
        ink.fill(frame, Vec2::ZERO, outline, |p| if p == Vec2::ZERO { core } else { edge });
        let rim = wax.rim.lerp_to_gamma(tint, 0.55).lerp_to_gamma(look.coat.ink, 0.38);
        for s in [1.0, -1.0] {
            ink.line(frame, (0..=steps).map(|i| (wall(along(i), s), 2.6, rim)), false);
        }
    });
}

pub fn bounds_of(places: impl Iterator<Item = Pos2>, size: Vec2) -> Rect {
    places.fold(Rect::NOTHING, |all, at| all.union(Rect::from_center_size(at, size)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn comb(shape: &[(TaskId, &[TaskId])]) -> (Vec<TaskId>, BTreeMap<TaskId, Vec<TaskId>>) {
        let tree: BTreeMap<_, _> = shape.iter().map(|(id, below)| (*id, below.to_vec())).collect();
        let mut order = vec![shape[0].0];
        let mut at = 0;
        while let Some(id) = order.get(at) {
            order.extend(tree.get(id).into_iter().flatten());
            at += 1;
        }
        (order, tree)
    }

    fn settled(order: &[TaskId], tree: &BTreeMap<TaskId, Vec<TaskId>>) -> BTreeMap<TaskId, Hex> {
        let mut homes = BTreeMap::new();
        settle(order, |id| tree.get(&id).map_or(&[], Vec::as_slice), &mut homes);
        homes
    }

    #[test]
    fn every_point_of_a_cell_leads_back_to_it() {
        for q in -4..=4 {
            for r in -4..=4 {
                let hex = Hex { q, r };
                for turn in 0..12 {
                    let off = Vec2::angled(TAU * turn as f32 / 12.0) * RADIUS * 0.85;
                    assert_eq!(Hex::around(hex.middle() + off), hex, "{off:?}");
                }
            }
        }
    }

    #[test]
    fn the_corners_of_the_box_around_a_cell_are_outside_of_it() {
        let box_corner = CELL * 0.5;
        assert!(is_inside(Vec2::ZERO, RADIUS) && is_inside(vec2(box_corner.x - 0.1, 0.0), RADIUS));
        assert!(is_inside(vec2(0.0, box_corner.y - 0.1), RADIUS) && is_inside(vec2(-box_corner.x + 0.1, RADIUS * 0.49), RADIUS));
        for (x, y) in [(1.0, 1.0), (-1.0, 1.0), (1.0, -1.0), (-1.0, -1.0)] {
            assert!(!is_inside(box_corner * vec2(x, y) * 0.95, RADIUS));
        }
    }

    #[test]
    fn a_ring_has_six_cells_per_step_and_all_are_as_far_away() {
        let hex = Hex { q: 2, r: -3 };
        for far in 1..6 {
            let ring: HashSet<_> = hex.ring(far).collect();
            assert_eq!(ring.len(), 6 * far as usize);
            for other in ring {
                let (q, r) = (other.q - hex.q, other.r - hex.r);
                assert_eq!(q.abs().max(r.abs()).max((q + r).abs()), far);
            }
        }
    }

    #[test]
    fn up_to_six_subtasks_touch_the_root_and_are_even_around_it() {
        for n in 1..=6 {
            let below: Vec<TaskId> = (2..2 + n).collect();
            let (order, tree) = comb(&[(1, &below)]);
            let homes = settled(&order, &tree);
            let cells: HashSet<_> = homes.values().copied().collect();
            assert_eq!(cells.len(), homes.len());
            assert!(below.iter().all(|id| (homes[id].middle().to_vec2().length() - PITCH).abs() < 0.1), "{homes:?}");
            if matches!(n, 2 | 3 | 4 | 6) {
                let sum = below.iter().fold(Vec2::ZERO, |sum, id| sum + homes[id].middle().to_vec2());
                assert!(sum.length() < 0.5, "{n}: {homes:?}");
            }
        }
    }

    #[test]
    fn subtasks_touch_their_parent_in_a_run_of_a_usual_size() {
        let (order, tree) = comb(&[(1, &[2, 3, 4, 5]), (2, &[6, 7, 8]), (4, &[9, 10]), (5, &[11, 12, 13])]);
        let homes = settled(&order, &tree);
        for (parent, below) in &tree {
            for id in below {
                let far = homes[id].middle().distance(homes[parent].middle()) / PITCH;
                assert!(far < 1.01, "{id} is {far} cells from {parent}: {homes:?}");
            }
        }
    }

    #[test]
    fn a_run_that_grows_keeps_every_cell_where_it_is() {
        let (order, mut tree) = comb(&[(1, &[2, 3, 4, 5])]);
        let mut homes = settled(&order, &tree);
        let before = homes.clone();
        tree.insert(3, vec![6, 7, 8]);
        settle(&[1, 2, 3, 4, 5, 6, 7, 8], |id| tree.get(&id).map_or(&[], Vec::as_slice), &mut homes);
        assert!(before.iter().all(|(id, hex)| homes[id] == *hex));
        assert_eq!(homes.values().collect::<HashSet<_>>().len(), 8);
        assert!([6, 7, 8].iter().all(|id| homes[id].middle().distance(homes[&3].middle()) < PITCH * 1.01), "{homes:?}");
    }

    #[test]
    fn large_runs_stay_compact_without_sharing_a_cell() {
        let tree: BTreeMap<TaskId, Vec<TaskId>> = (0..85).map(|id| (id, (1..=4).map(|i| id * 4 + i).collect())).collect();
        let order: Vec<TaskId> = (0..341).collect();
        let homes = settled(&order, &tree);
        assert_eq!(homes.values().collect::<HashSet<_>>().len(), 341);
        let far = homes.values().map(|hex| hex.middle().to_vec2().length()).fold(0.0, f32::max) / PITCH;
        // The smallest round comb with 341 cells reaches about 10 cells out.
        assert!(far < 16.0, "{far}");
    }

    #[test]
    fn borders_go_around_each_branch_and_empty_cells_around_the_run() {
        let (order, tree) = comb(&[(1, &[2, 3]), (2, &[4])]);
        let homes = settled(&order, &tree);
        let ground = Ground::new(&homes, |id| matches!(id, 2 | 4).then_some(2));
        // Two cells that touch have ten sides to the outside.
        assert_eq!(ground.borders.len(), 10);
        let taken: HashSet<_> = homes.values().copied().collect();
        assert!(ground.empty.iter().all(|(at, _)| !taken.contains(&Hex::around(*at))));
        assert!(Hex::AROUND.iter().all(|way| {
            let hex = homes[&1].plus(*way, 1);
            taken.contains(&hex) || ground.empty.iter().any(|(at, _)| Hex::around(*at) == hex)
        }));
    }

    #[test]
    fn the_roof_follows_the_upper_sides() {
        let cell = Outline::cell();
        let (top, slope) = cell.roof(-40.0);
        assert!(top.y < 0.0 && (slope + PI / 6.0).abs() < 1e-3, "{top:?} {slope}");
        assert!((cell.roof(40.0).1 - PI / 6.0).abs() < 1e-3);
        let (top, slope) = Outline::plaque().roof(10.0);
        assert!((top.y + PLAQUE.y * 0.5).abs() < 1e-3 && slope.abs() < 1e-3);
    }

    #[test]
    fn honey_rises_with_the_level_and_never_leaves_the_cell() {
        let look = Look::new(crate::theme::Palette::for_theme(crate::theme::ThemeKind::HexuDark));
        let frame = Frame::flat(Pos2::ZERO, 1.0);
        let mut last = f32::INFINITY;
        for level in [0.02, 0.2, 0.5, 0.8, 1.0] {
            for outline in [Outline::cell(), Outline::plaque()] {
                let cell = Cell {
                    tint: look.done, strength: 0.0, level, energy: 1.0, is_root: false, is_dry: false, lift: 0.0, ring: None, seed: 0.3,
                };
                let mut ink = Ink::new(1.0, look.id);
                honey(&mut ink, &look, &frame, &outline, &cell, 2.0);
                assert!(ink.mesh.is_valid() && !ink.mesh.is_empty());
                let bounds = Rect::from_points(&ink.mesh.vertices.iter().map(|v| v.pos).collect::<Vec<_>>());
                let most = bounds_of([Pos2::ZERO].into_iter(), if outline.is_cell { CELL } else { PLAQUE });
                assert!(most.contains_rect(bounds), "{level}: {bounds:?}");
                if outline.is_cell {
                    assert!(bounds.top() < last, "{level}: {bounds:?}");
                    last = bounds.top();
                }
            }
        }
    }

    #[test]
    fn a_still_cell_is_one_stamp_and_a_busy_one_moves_its_honey_only() {
        let look = Look::new(crate::theme::Palette::for_theme(crate::theme::ThemeKind::Light));
        let cell = |level: f32, energy: f32, lift: f32| Cell {
            tint: look.done, strength: 0.4, level, energy, is_root: false, is_dry: false, lift, ring: None, seed: 2.0,
        };
        let mesh = |cell: &Cell, time: f32| {
            let mut ink = Ink::new(1.5, look.id);
            draw(&mut ink, &look, &Frame::flat(pos2(40.0, 30.0), 1.0), &Outline::cell(), cell, time);
            assert!(ink.mesh.is_valid());
            ink.mesh.vertices.iter().map(|v| (v.pos, v.color)).collect::<Vec<_>>()
        };
        assert_eq!(mesh(&cell(0.5, 0.0, 0.0), 1.0), mesh(&cell(0.5, 0.0, 0.0), 2.0));
        let (a, b) = (mesh(&cell(0.5, 1.0, 0.0), 1.0), mesh(&cell(0.5, 1.0, 0.0), 1.1));
        let moved = a.iter().zip(&b).filter(|(a, b)| a != b).count();
        assert!(a.len() == b.len() && moved > 0 && moved < a.len() / 2, "{moved} of {}", a.len());
        // All that a cell shows is in the key of its stamp.
        let plain = mesh(&cell(0.5, 0.0, 0.0), 0.0);
        let others = [
            cell(0.7, 0.0, 0.0),
            Cell { tint: look.failed, ..cell(0.5, 0.0, 0.0) },
            Cell { strength: 0.9, ..cell(0.5, 0.0, 0.0) },
            Cell { is_root: true, ..cell(0.5, 0.0, 0.0) },
            Cell { is_dry: true, ..cell(0.5, 0.0, 0.0) },
            Cell { ring: Some(look.core), ..cell(0.5, 0.0, 0.0) },
            cell(0.5, 0.0, 1.0),
        ];
        for other in others {
            assert_ne!(mesh(&other, 0.0), plain);
        }
    }
}
