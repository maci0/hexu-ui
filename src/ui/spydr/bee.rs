//! The bee: how it is drawn and what its posture says. It is seen from the side and a little from
//! the front, so that it has a face. A bee is about thirty units long and looks to the right.

use super::ink::{Frame, Ink, bend};
use crate::spydr::Role;
use egui::{Color32, Pos2, Vec2, vec2};
use std::f32::consts::{FRAC_PI_2, PI, TAU};

/// What the posture of a bee says about its agent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Mood {
    /// At work: quick wings, open eyes.
    #[default]
    Busy,
    /// Waits for its turn: hovers and looks around.
    Idle,
    /// Waits for an answer: head tilted, a question over it.
    Asks,
    /// Paused: wings folded, eyes closed.
    Rests,
    /// Has just finished: eyes closed for joy.
    Cheers,
    /// Something failed: wings wide, antennae up.
    Alarmed,
}

impl Mood {
    #[cfg(test)]
    pub const ALL: [Self; 6] = [Self::Busy, Self::Idle, Self::Asks, Self::Rests, Self::Cheers, Self::Alarmed];

    /// How fast the wings beat, in radians per second.
    pub const fn beat(self) -> f32 {
        match self {
            Self::Busy => 46.0,
            Self::Cheers => 40.0,
            Self::Alarmed => 30.0,
            Self::Idle | Self::Asks => 24.0,
            Self::Rests => 0.0,
        }
    }
}

/// The colours of every bee in a theme.
#[derive(Clone, Copy, Debug, Hash)]
pub struct Coat {
    pub honey: Color32,
    /// Lit from above, and in the shade below.
    pub light: Color32,
    pub deep: Color32,
    /// The fur around the neck.
    pub fur: Color32,
    /// Stripes, outlines and eyes.
    pub ink: Color32,
    /// Legs and antennae, which have to show on the ground of the page.
    pub limb: Color32,
    /// The glint in an eye and on the back.
    pub glint: Color32,
    pub blush: Color32,
    pub wing: Color32,
    pub vein: Color32,
}

#[derive(Clone, Copy, Debug)]
pub struct Pose {
    pub mood: Mood,
    pub role: Role,
    pub is_queen: bool,
    /// From -1, to the left, to 1, to the right. In between it turns around.
    pub facing: f32,
    /// How far the nose points down, in radians.
    pub pitch: f32,
    /// Where the wings are in their beat, in radians.
    pub beat: f32,
    /// Seconds, for blinking and breathing. Zero stands still.
    pub clock: f32,
    /// From 0, in the air, to 1, on its feet.
    pub stands: f32,
    /// Carries a drop of nectar home.
    pub carries: bool,
}

/// How far the feet of a standing bee are below its middle, in units.
pub const LEGS: f32 = 9.6;
/// How much of a bee can be seen at its size on screen.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Detail {
    /// No room for a face.
    Small,
    /// Tufts, veins and round steps cannot be told apart.
    Plain,
    Fine,
}

impl Detail {
    /// `size` is in pixels per unit.
    fn of(size: f32) -> Self {
        if size < 0.62 { Self::Small } else if size < 1.0 { Self::Plain } else { Self::Fine }
    }

    fn pick<T>(self, small: T, plain: T, fine: T) -> T {
        match self {
            Self::Small => small,
            Self::Plain => plain,
            Self::Fine => fine,
        }
    }
}

/// The joint of the wings, and the middle of the head.
const SHOULDER: Vec2 = vec2(2.6, -4.8);
const HEAD: Vec2 = vec2(11.6, -3.0);
const NECK: Vec2 = vec2(7.4, -1.2);

/// The side of the abdomen that `along` (0 at the waist, 1 at the tail) and `across` (-1 on the
/// back, 1 on the belly) lead to.
fn abdomen(long: f32, along: f32, across: f32) -> Vec2 {
    let middle = |t: f32| vec2(3.4 - 16.4 * long * t, -0.4 + 4.4 * t.powf(1.5));
    let way = (middle((along + 0.02).min(1.0)) - middle((along - 0.02).max(0.0))).normalized();
    let thick = 7.7 * (PI * along.powf(0.78)).sin().max(0.0).powf(0.66);
    // Rings around a barrel bend away from who looks at its front.
    middle(along) + Vec2::new(way.y, -way.x) * thick * across + way * 2.1 * (1.0 - across * across)
}

/// Draws a bee with its middle at `at`, `size` points per unit. `tint` is the colour of its scarf.
pub fn paint(ink: &mut Ink, coat: &Coat, at: Pos2, size: f32, pose: &Pose, tint: Color32) {
    let (sin, cos) = pose.pitch.sin_cos();
    // Seen from the front for a moment as it turns around, but never as a line.
    let side = if pose.facing.abs() < 0.16 { 0.16_f32.copysign(pose.facing) } else { pose.facing };
    let body = Frame { at, x: vec2(side * cos, sin) * size, y: vec2(-side * sin, cos) * size };
    let detail = Detail::of(size * ink.pixels());
    let is_small = detail == Detail::Small;
    let breath = if pose.mood == Mood::Rests { 1.0 + 0.025 * (pose.clock * 1.9).sin() } else { 1.0 };
    let tilt = match pose.mood {
        Mood::Asks => -0.24 + 0.05 * (pose.clock * 2.2).sin(),
        Mood::Rests => 0.30,
        Mood::Alarmed => -0.10,
        Mood::Cheers => -0.16 + 0.10 * (pose.clock * 7.0).sin(),
        Mood::Idle => 0.07 * (pose.clock * 0.9).sin(),
        Mood::Busy => 0.0,
    };
    let head = body.turned(NECK, tilt);
    let bob = (pose.beat * 0.5).sin();

    wings(ink, coat, &body, pose, true, detail);
    if !is_small {
        legs(ink, coat, &body, pose, true);
        antenna(ink, coat, &head, pose, bob, true);
    }

    let belly = body.sized(vec2(-4.0, 3.0), Vec2::splat(breath));
    ink.stamp(("abdomen", detail, pose.is_queen), &belly, |ink, frame| abdomen_part(ink, coat, frame, detail, pose.is_queen));
    if !is_small {
        legs(ink, coat, &body, pose, false);
        tail(ink, coat, &body, pose, tint);
    }
    ink.stamp(("chest", detail, tint), &body, |ink, frame| chest(ink, coat, frame, tint, detail));
    // The eyes of a bee that waits wander, in steps too small to see.
    let look = if pose.mood == Mood::Idle { (4.0 * (pose.clock * 0.7).sin()).round() as i8 } else { 0 };
    let blinks = pose.clock != 0.0 && (pose.clock * 0.29 + pose.role as u8 as f32 * 0.21).fract() < 0.03;
    let key = ("head", detail, pose.is_queen, pose.mood, pose.role as u8, tint, look, blinks);
    ink.stamp(key, &head, |ink, frame| {
        face(ink, coat, frame, pose, tint, detail, f32::from(look) * 0.0875, blinks);
        if pose.is_queen {
            crown(ink, coat, frame);
        } else if pose.role == Role::Decomposer && !is_small {
            cap(ink, coat, frame, tint);
        }
    });
    if !is_small {
        antenna(ink, coat, &head, pose, bob, false);
    }
    wings(ink, coat, &body, pose, false, detail);
    signs(ink, coat, at, size, pose, tint);
}

/// The striped end of a bee, lit from above.
fn abdomen_part(ink: &mut Ink, coat: &Coat, frame: &Frame, detail: Detail, is_queen: bool) {
    let long = if is_queen { 1.26 } else { 1.0 };
    let sting = abdomen(long, 1.0, 0.0);
    let way = vec2(-2.4, 1.5);
    ink.line(frame, [(sting - way * 0.6, 2.2, coat.limb), (sting + way * 0.8, 0.3, coat.limb)], false);
    let half = detail.pick(6, 9, 15);
    let round = move |i: usize| {
        let t = i as f32 / half as f32;
        if i <= half { abdomen(long, t, -1.0) } else { abdomen(long, 2.0 - t, 1.0) }
    };
    let around = || (1..2 * half).map(round);
    let middle = abdomen(long, 0.45, 0.0);
    if detail == Detail::Small {
        ink.fill(frame, middle, around().map(|p| p + (p - middle).normalized()), |_| coat.ink);
    } else {
        ink.line(frame, around().map(|p| (p, 2.0, coat.ink)), true);
    }
    let shade = |p: Vec2| {
        let low = ((p.y + 5.5) / 13.0).clamp(0.0, 1.0);
        if low < 0.45 { coat.light.lerp_to_gamma(coat.honey, low / 0.45) } else { coat.honey.lerp_to_gamma(coat.deep, (low - 0.45) / 0.55) }
    };
    ink.fill(frame, middle, around(), shade);
    let bands: &[(f32, f32)] = match (detail == Detail::Small, is_queen) {
        (true, _) => &[(0.36, 2.7), (0.66, 2.7)],
        (false, false) => &[(0.33, 2.0), (0.555, 2.3), (0.775, 2.1)],
        (false, true) => &[(0.27, 2.0), (0.46, 2.3), (0.65, 2.3), (0.83, 1.9)],
    };
    let steps = detail.pick(2, 4, 8_u8);
    for (along, wide) in bands {
        let across = (0..=steps).map(|i| 2.0 * f32::from(i) / f32::from(steps) - 1.0);
        ink.line(frame, across.map(|v| (abdomen(long, *along, v * 0.97), wide * (1.0 - 0.22 * v * v), coat.ink)), false);
    }
    if detail != Detail::Small {
        // Light on the back, over the stripes too, as on lacquer.
        let steps = detail.pick(4, 4, 7_u8);
        let sheen = (0..=steps).map(|i| {
            let t = f32::from(i) / f32::from(steps);
            (abdomen(long, 0.17 + 0.52 * t, -0.62), 1.7 * (PI * t).sin().max(0.0).sqrt(), coat.glint.gamma_multiply(0.42))
        });
        ink.line(frame, sheen, false);
    }
}

/// A ball of fur between the wings, and the scarf around it in the colour of the role.
fn chest(ink: &mut Ink, coat: &Coat, frame: &Frame, tint: Color32, detail: Detail) {
    let chest = vec2(4.2, -1.4);
    // Tufts need two points each.
    let (steps, tufts) = detail.pick((8_u8, 0.0), (14, 0.5), (30, 0.7));
    let fur = move |grow: f32| (0..steps).map(move |i| {
        let tuft = if i % 2 == 0 { 0.0 } else { tufts };
        chest + Vec2::angled(TAU * f32::from(i) / f32::from(steps)) * (5.2 + grow + tuft)
    });
    ink.fill(frame, chest, fur(0.95), |_| coat.ink);
    ink.fill(frame, chest, fur(0.0), |p| coat.fur.lerp_to_gamma(coat.honey, ((p.y + 5.0) / 9.0).clamp(0.0, 1.0)));
    let steps = detail.pick(2, 4, 6_u8);
    let around = || (0..=steps).map(|i| bend(vec2(6.2, -6.6), vec2(10.4, -0.6), vec2(5.6, 4.0), f32::from(i) / f32::from(steps)));
    ink.line(frame, around().map(|p| (p, 4.1, coat.ink)), false);
    ink.line(frame, around().map(|p| (p, 2.7, tint.lerp_to_gamma(coat.ink, 0.06 + 0.02 * (p.y + 6.0)))), false);
}

/// Both wings of one side. Those on the far side are fainter.
fn wings(ink: &mut Ink, coat: &Coat, body: &Frame, pose: &Pose, is_far: bool, detail: Detail) {
    let joint = SHOULDER + if is_far { vec2(2.4, -0.3) } else { Vec2::ZERO };
    let is_fine = detail == Detail::Fine;
    // Strokes that are too quick to see leave a fan.
    let ghosts: &[(f32, f32)] = match pose.mood {
        _ if pose.beat == 0.0 || pose.mood == Mood::Rests || detail == Detail::Small => &[(0.0, 1.0)],
        _ if !is_fine => &[(-1.1, 0.45), (0.0, 0.90)],
        Mood::Busy | Mood::Cheers => &[(-1.5, 0.30), (-0.75, 0.45), (0.0, 0.85)],
        _ => &[(-0.8, 0.40), (0.0, 0.95)],
    };
    for (is_fore, rest, swing) in [(false, -2.66_f32, 0.30), (true, -2.08, 0.44)] {
        for (late, strength) in ghosts {
            let angle = match pose.mood {
                Mood::Rests => if is_fore { -PI + 0.10 } else { -PI - 0.06 },
                Mood::Alarmed => rest + 0.30 + 0.20 * (pose.beat + late).sin(),
                _ => rest + swing * (pose.beat + late + if is_far { 0.7 } else { 0.0 }).sin(),
            };
            let strength = strength * if is_far { 0.62 } else { 1.0 };
            let is_ghost = *late != 0.0;
            let key = ("wing", is_far, is_fore, pose.is_queen, strength.to_bits(), is_ghost, detail);
            // The frame of a wing has its joint at the origin.
            let turned = body.turned(joint, angle);
            let frame = Frame { at: turned.to(joint), ..turned };
            ink.stamp(key, &frame, |ink, frame| {
                let size = if is_fore { vec2(16.5, 8.2) } else { vec2(11.5, 6.0) };
                let long = if pose.is_queen { 1.06 } else { 1.0 };
                let steps = detail.pick(8, 10, 18_u8);
                // The far edge of a wing is round, and its root a stalk.
                let outline = || (0..steps).map(move |i| {
                    let turn = TAU * f32::from(i) / f32::from(steps);
                    let (u, side) = (0.5 - 0.5 * turn.cos(), if i * 2 <= steps { -0.58 } else { 0.42 });
                    vec2(u * size.x * long, side * size.y * (PI * u.powf(1.5)).sin().max(0.0).powf(0.72) * 1.2)
                });
                let (root, tip) = (coat.wing.gamma_multiply(0.45 * strength), coat.wing.gamma_multiply(strength));
                let shade = |p: Vec2| root.lerp_to_gamma(tip, (p.x / size.x).clamp(0.0, 1.0));
                ink.fill(frame, vec2(size.x * 0.55, -0.4), outline(), shade);
                if is_ghost || !is_fine && (is_far || detail == Detail::Small) {
                    return;
                }
                let vein = coat.vein.gamma_multiply(strength * strength);
                ink.line(frame, outline().map(|p| (p, 0.62, vein)), true);
                if !is_far && is_fine {
                    let inner = (0..=5_u8).map(|i| bend(vec2(1.0, 0.0), vec2(size.x * 0.5, -1.4), vec2(size.x * 0.82, 0.9), f32::from(i) / 5.0));
                    ink.line(frame, inner.map(|p| (p, 0.45, vein.gamma_multiply(0.7))), false);
                }
            });
        }
    }
}

fn legs(ink: &mut Ink, coat: &Coat, body: &Frame, pose: &Pose, is_far: bool) {
    let back = if is_far { vec2(1.5, -0.5) } else { Vec2::ZERO };
    let color = if is_far { coat.limb.lerp_to_gamma(coat.ink, 0.35) } else { coat.limb };
    let sway = 0.5 * (pose.clock * 5.0 + if is_far { 1.0 } else { 0.0 }).sin() * (1.0 - pose.stands);
    for (i, root) in [vec2(-0.6, 4.4), vec2(3.2, 4.0), vec2(6.4, 2.6)].into_iter().enumerate() {
        let out = i as f32 - 1.0;
        let hangs = [root + vec2(-0.6 + 0.3 * out, 2.2), root + vec2(-2.2 + 0.2 * out + sway, 3.9)];
        let stands = [vec2(root.x + 1.3 * out + 0.4, 6.6), vec2(root.x + 2.1 * out, LEGS)];
        let [knee, foot] = [0, 1].map(|k| hangs[k] + (stands[k] - hangs[k]) * pose.stands);
        let (root, knee, foot) = (root + back, knee + back, foot + back * vec2(1.0, 0.0));
        ink.line(body, [(root, 1.15, color), (knee, 1.05, color), (foot, 0.75, color)], false);
        if i == 0 && !is_far && pose.role == Role::Worker && !pose.is_queen {
            // A worker gathers pollen on its hind legs.
            ink.stamp("pollen", &Frame { at: body.to(knee), ..*body }, |ink, frame| {
                ink.dot(frame, Vec2::ZERO, 2.25, coat.ink);
                ink.oval(frame, Vec2::ZERO, Vec2::splat(1.6), 0.0, |p| coat.light.lerp_to_gamma(coat.honey, (p.y + 1.6) / 3.2));
            });
        }
    }
    if !is_far && pose.carries {
        let drop = vec2(2.6, 10.4);
        nectar(ink, coat, &body.sized(drop, Vec2::splat(1.0)), drop, 3.0);
    }
}

/// A drop of nectar whose round part is at `at`.
pub fn nectar(ink: &mut Ink, coat: &Coat, frame: &Frame, at: Vec2, radius: f32) {
    let outline = move |grow: f32| (0..20_u8).map(move |i| {
        let turn = TAU * f32::from(i) / 20.0 - FRAC_PI_2;
        let p = Vec2::angled(turn) * (radius + grow);
        // The top of it is drawn out to a point.
        at + if i == 0 { vec2(0.0, -1.75 * radius - grow * 1.6) } else { p }
    });
    ink.fill(frame, at, outline(0.75), |_| coat.ink);
    ink.fill(frame, at, outline(0.0), |p| coat.light.lerp_to_gamma(coat.deep, ((p.y - at.y) / (2.2 * radius) + 0.45).clamp(0.0, 1.0)));
    ink.oval(frame, at + vec2(-0.35, -0.25) * radius, vec2(0.2, 0.34) * radius, 0.35, |_| coat.glint.gamma_multiply(0.85));
}

/// The loose end of the scarf, in the wind.
fn tail(ink: &mut Ink, coat: &Coat, body: &Frame, pose: &Pose, tint: Color32) {
    let calm = pose.mood == Mood::Rests || pose.clock == 0.0;
    let wind = if calm { 0.0 } else { (pose.clock * 9.0).sin() };
    let knot = vec2(5.4, 3.6);
    let end = vec2(0.6, 6.9 + 0.6 * wind - 2.2 * (1.0 - pose.stands));
    let way = move |grow: f32, color: Color32| (0..=4_u8).map(move |i| {
        let t = f32::from(i) / 4.0;
        (bend(knot, vec2(3.4, 5.6 - 0.7 * wind), end, t), grow + 1.2 + 1.5 * t, color)
    });
    ink.line(body, way(1.5, coat.ink).chain([(end + vec2(-0.7, 0.3), 4.2, coat.ink)]), false);
    ink.line(body, way(0.0, tint.lerp_to_gamma(coat.ink, 0.22)), false);
}

#[allow(clippy::too_many_arguments)]
fn face(ink: &mut Ink, coat: &Coat, head: &Frame, pose: &Pose, tint: Color32, detail: Detail, look: f32, blinks: bool) {
    let half = vec2(5.9, 5.6);
    ink.oval(head, HEAD, half + Vec2::splat(0.95), 0.0, |_| coat.ink);
    ink.oval(head, HEAD, half, 0.0, |p| {
        let low = ((p.y - HEAD.y) / half.y * 0.5 + 0.5).clamp(0.0, 1.0);
        coat.light.lerp_to_gamma(coat.honey, low * low)
    });
    let (near, away) = (HEAD + vec2(0.9, 0.2), HEAD + vec2(4.2, 0.0));
    if detail == Detail::Small {
        ink.oval(head, near + vec2(0.8, 0.0), vec2(1.5, 2.1), 0.0, |_| coat.ink);
        return;
    }
    for (eye, size) in [(near, 1.0), (away, 0.84)] {
        let arc = |rise: f32, wide: f32| (0..=6_u8).map(move |i| {
            let t = f32::from(i) / 6.0;
            let reach = vec2(1.9 * size, 0.0);
            (bend(eye - reach, eye - vec2(0.0, rise), eye + reach, t), wide, coat.ink)
        });
        match pose.mood {
            Mood::Rests => ink.line(head, arc(-2.6, 0.95), false),
            Mood::Cheers => ink.line(head, arc(3.4, 1.15), false),
            _ if blinks => ink.line(head, arc(-1.2, 0.95), false),
            _ => {
                let open = match pose.mood {
                    Mood::Asks => vec2(1.75, 2.55),
                    Mood::Alarmed => vec2(1.6, 2.35),
                    _ => vec2(1.65, 2.3),
                };
                ink.oval(head, eye, open * vec2(size, 1.0), 0.0, |_| coat.ink);
                let look = vec2(look, 0.0);
                ink.dot(head, eye + look + vec2(-0.35, -0.85) * vec2(size, 1.0), 0.78 * size, coat.glint);
                if detail == Detail::Fine {
                    ink.dot(head, eye + look + vec2(0.5, 0.9) * vec2(size, 1.0), 0.36 * size, coat.glint.gamma_multiply(0.8));
                }
            }
        }
        if pose.mood == Mood::Alarmed {
            let inner = if eye == near { 1.0 } else { -1.0 };
            let brow = [eye + vec2(-1.7 * inner, -4.1), eye + vec2(1.5 * inner, -2.9)];
            ink.line(head, brow.map(|p| (p, 0.95, coat.ink)), false);
        }
    }
    ink.oval(head, near + vec2(-2.6, 2.7), vec2(1.35, 0.85), 0.0, |_| coat.blush);
    ink.oval(head, away + vec2(0.75, 2.6), vec2(0.7, 0.75), 0.0, |_| coat.blush);
    let mouth = HEAD + vec2(2.6, 2.7);
    let smile = |rise: f32, half: f32| (0..=6_u8).map(move |i| {
        (bend(mouth - vec2(half, 0.0), mouth + vec2(0.1, rise), mouth + vec2(half, -0.1), f32::from(i) / 6.0), 0.72, coat.ink)
    });
    match pose.mood {
        Mood::Cheers => {
            let open = (0..=8_u8).map(|i| mouth + Vec2::angled(PI * f32::from(i) / 8.0) * vec2(1.5, 1.9) - vec2(0.0, 0.5));
            ink.fill(head, mouth + vec2(0.0, 0.2), open, |_| coat.ink);
            ink.oval(head, mouth + vec2(0.0, 0.75), vec2(0.8, 0.5), 0.0, |_| coat.blush);
        }
        Mood::Asks => ink.oval(head, mouth + vec2(0.0, 0.2), vec2(0.62, 0.72), 0.0, |_| coat.ink),
        Mood::Alarmed => ink.line(head, smile(-1.3, 1.25), false),
        Mood::Rests => ink.line(head, smile(0.9, 0.9), false),
        Mood::Busy | Mood::Idle => ink.line(head, smile(1.7, 1.35), false),
    }
    if pose.role == Role::Reviewer && !pose.is_queen {
        // A reviewer looks through glasses.
        for (eye, size) in [(near, 3.3_f32), (away, 2.75)] {
            let rim = |wide: f32, color: Color32| (0..20_u8).map(move |i| (eye + Vec2::angled(TAU * f32::from(i) / 20.0) * size * vec2(0.92, 1.0), wide, color));
            ink.oval(head, eye, vec2(size * 0.92, size), 0.0, |_| coat.glint.gamma_multiply(0.14));
            ink.line(head, rim(1.25, coat.ink), true);
            ink.line(head, rim(0.62, tint), true);
        }
    }
}

fn antenna(ink: &mut Ink, coat: &Coat, head: &Frame, pose: &Pose, bob: f32, is_far: bool) {
    let root = HEAD + if is_far { vec2(2.3, -5.0) } else { vec2(-0.9, -5.3) };
    let (middle, tip) = match pose.mood {
        Mood::Rests => (vec2(1.2, -3.6), vec2(4.6, -1.0)),
        Mood::Alarmed => (vec2(0.2, -3.6), vec2(1.2 + 0.2 * bob, -7.6)),
        Mood::Asks => (vec2(-0.2, -4.4), vec2(2.4, -6.8)),
        _ => (vec2(0.1, -4.6), vec2(3.6 + 0.3 * bob, -5.9 + 0.35 * bob)),
    };
    let color = if is_far { coat.limb.lerp_to_gamma(coat.ink, 0.25) } else { coat.limb };
    ink.line(head, (0..=4_u8).map(|i| (root + bend(Vec2::ZERO, middle, tip, f32::from(i) / 4.0), 1.05, color)), false);
    ink.stamp(("tip", is_far), &Frame { at: head.to(root + tip), ..*head }, |ink, frame| ink.dot(frame, Vec2::ZERO, 1.35, color));
}

/// The cap of a scout, for the one that splits the work.
fn cap(ink: &mut Ink, coat: &Coat, head: &Frame, tint: Color32) {
    let cap = head.turned(HEAD, -0.20);
    let dome = |grow: f32| (0..=12_u8).map(move |i| HEAD + vec2(0.0, -3.1) + Vec2::angled(PI + PI * f32::from(i) / 12.0) * (vec2(4.5, 4.1) + Vec2::splat(grow)));
    ink.fill(&cap, HEAD + vec2(0.0, -4.5), dome(0.85), |_| coat.ink);
    ink.line(&cap, [(HEAD + vec2(-4.9, -3.1), 2.3, coat.ink), (HEAD + vec2(7.6, -2.9), 1.9, coat.ink)], false);
    ink.fill(&cap, HEAD + vec2(0.0, -4.5), dome(0.0), |p| tint.lerp_to_gamma(coat.glint, ((-p.y - 6.5) / 14.0).clamp(0.0, 0.3)));
    ink.line(&cap, [(HEAD + vec2(-4.5, -3.2), 1.1, tint), (HEAD + vec2(7.1, -3.0), 0.8, tint)], false);
}

fn crown(ink: &mut Ink, coat: &Coat, head: &Frame) {
    let crown = head.turned(HEAD, -0.16);
    let base = HEAD + vec2(0.2, -5.0);
    let points = [
        vec2(-3.5, 0.6), vec2(-4.5, -4.3), vec2(-2.0, -2.2), vec2(0.0, -5.9), vec2(2.0, -2.2), vec2(4.5, -4.3), vec2(3.5, 0.6),
    ];
    ink.line(&crown, points.map(|p| (base + p, 1.9, coat.ink)), true);
    ink.fill(&crown, base + vec2(0.0, -0.9), points.map(|p| base + p), |p| coat.light.lerp_to_gamma(coat.honey, ((p.y - base.y + 5.0) / 6.0).clamp(0.0, 1.0)));
    for (jewel, size) in [(points[1], 0.95), (points[3], 1.15), (points[5], 0.95)] {
        ink.dot(&crown, base + jewel, size + 0.6, coat.ink);
        ink.dot(&crown, base + jewel, size, coat.glint);
    }
    ink.line(&crown, [vec2(-3.0, -0.3), vec2(3.0, -0.3)].map(|p| (base + p, 0.7, coat.deep)), false);
}

/// Signs over the head. They are never mirrored, so that they can be read.
fn signs(ink: &mut Ink, coat: &Coat, at: Pos2, size: f32, pose: &Pose, tint: Color32) {
    let side = if pose.facing < 0.0 { -1.0 } else { 1.0 };
    let over = Frame::flat(at + vec2(side * 12.0, -21.0) * size, size);
    match pose.mood {
        Mood::Asks => {
            let hop = Frame { at: over.at - vec2(0.0, 1.2 * size * (pose.clock * 4.4).sin().abs()), ..over };
            let hook = |wide: f32, color: Color32, longer: f32| (0..=9_u8).map(move |i| {
                let turn = PI * (-1.02 - longer + (1.45 + longer) * f32::from(i) / 9.0);
                vec2(0.0, -4.6) + Vec2::angled(turn) * 2.5
            }).chain([vec2(0.0, -0.9), vec2(0.0, 0.1 + 5.0 * longer)]).map(move |p| (p, wide, color));
            ink.line(&hop, hook(3.0, coat.ink, 0.12), false);
            ink.line(&hop, hook(1.5, tint, 0.0), false);
            ink.dot(&hop, vec2(0.0, 2.7), 1.75, coat.ink);
            ink.dot(&hop, vec2(0.0, 2.7), 1.0, tint);
        }
        Mood::Alarmed => {
            ink.line(&over, [(vec2(0.0, -7.4), 3.4, coat.ink), (vec2(0.0, 0.4), 3.4, coat.ink)], false);
            ink.line(&over, [(vec2(0.0, -6.6), 1.9, tint), (vec2(0.0, -0.4), 1.9, tint)], false);
            ink.dot(&over, vec2(0.0, 2.7), 1.85, coat.ink);
            ink.dot(&over, vec2(0.0, 2.7), 1.1, tint);
        }
        Mood::Rests => {
            for i in 0..3_u8 {
                let i = f32::from(i);
                let way = if pose.clock == 0.0 { (i + 0.6) / 3.0 } else { (pose.clock * 0.22 + i / 3.0).fract() };
                let z = Frame::flat(over.at + vec2(side * (2.0 + 9.0 * way), 9.0 - 15.0 * way) * size, size * (0.45 + 0.55 * way));
                let color = coat.limb.gamma_multiply((PI * way).sin().max(0.0).sqrt());
                let points = [vec2(-1.7, -1.9), vec2(1.7, -1.9), vec2(-1.7, 1.9), vec2(1.7, 1.9)];
                ink.line(&z, points.map(|p| (p, 1.0, color)), false);
            }
        }
        Mood::Cheers => {
            for i in 0..7_u8 {
                let i = f32::from(i);
                let way = if pose.clock == 0.0 { 0.5 } else { (pose.clock * 0.9 + i * 0.37).fract() };
                let place = at + Vec2::angled(TAU * i / 7.0 - 0.5) * (15.0 + 7.0 * way) * vec2(1.25, 1.0) * size;
                star(ink, &Frame::flat(place, size), 2.9 * (PI * way).sin().max(0.0), if i as u8 % 2 == 0 { coat.light } else { tint });
            }
        }
        Mood::Busy | Mood::Idle => {}
    }
}

/// A spark with four points.
pub fn star(ink: &mut Ink, frame: &Frame, radius: f32, color: Color32) {
    let outline = (0..8_u8).map(|i| Vec2::angled(TAU * f32::from(i) / 8.0) * if i % 2 == 0 { radius } else { radius * 0.3 });
    ink.fill(frame, Vec2::ZERO, outline, |_| color);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{Palette, ThemeKind};
    use crate::ui::spydr::look::Look;
    use egui::{Mesh, Rect};

    const AT: Pos2 = Pos2::new(300.0, 200.0);

    fn pose(mood: Mood) -> Pose {
        Pose { mood, role: Role::Worker, is_queen: false, facing: 1.0, pitch: 0.0, beat: 0.9, clock: 3.1, stands: 1.0, carries: false }
    }

    fn draw(size: f32, pose: &Pose, theme: ThemeKind) -> Mesh {
        let look = Look::new(Palette::for_theme_resolved(theme, false));
        let mut ink = Ink::new(2.0, look.id);
        paint(&mut ink, &look.coat, AT, size, pose, look.role(pose.role));
        let mesh = ink.mesh;
        assert!(mesh.is_valid() && !mesh.is_empty(), "{pose:?}");
        assert!(mesh.vertices.iter().all(|v| v.pos.is_finite()), "{pose:?}");
        mesh
    }

    fn places(mesh: &Mesh) -> Vec<Pos2> {
        mesh.vertices.iter().map(|v| v.pos).collect()
    }

    /// Where something solid is drawn.
    fn bounds(mesh: &Mesh) -> Rect {
        Rect::from_points(&mesh.vertices.iter().filter(|v| v.color.a() > 200).map(|v| v.pos).collect::<Vec<_>>())
    }

    #[test]
    fn each_mood_has_a_posture_of_its_own_in_every_role_and_theme() {
        for theme in [ThemeKind::HexuDark, ThemeKind::Light, ThemeKind::VistaAero, ThemeKind::LiquidGlass] {
            for role in Role::ALL {
                for is_queen in [false, true] {
                    let all = Mood::ALL.map(|mood| places(&draw(1.0, &Pose { role, is_queen, ..pose(mood) }, theme)));
                    for (i, one) in all.iter().enumerate() {
                        assert!(all[i + 1..].iter().all(|other| other != one), "{role:?} {:?}", Mood::ALL[i]);
                    }
                }
            }
        }
    }

    #[test]
    fn a_bee_keeps_its_size_and_stands_on_its_feet() {
        for mood in [Mood::Busy, Mood::Idle] {
            let space = bounds(&draw(2.0, &pose(mood), ThemeKind::HexuDark));
            assert!((44.0..=76.0).contains(&space.width()), "{space:?}");
            assert!((space.bottom() - AT.y - LEGS * 2.0).abs() < 3.0, "{space:?}");
        }
    }

    #[test]
    fn a_bee_that_looks_left_is_the_mirror_of_one_that_looks_right() {
        let right = draw(1.0, &pose(Mood::Busy), ThemeKind::Light);
        let left = draw(1.0, &Pose { facing: -1.0, ..pose(Mood::Busy) }, ThemeKind::Light);
        let (right, left) = (bounds(&right), bounds(&left));
        assert!((right.left() - AT.x + left.right() - AT.x).abs() < 1.0, "{right:?} {left:?}");
        assert!((right.right() - AT.x + left.left() - AT.x).abs() < 1.0, "{right:?} {left:?}");
        // Half way through a turn it is narrow, but not gone.
        let front = bounds(&draw(1.0, &Pose { facing: 0.0, ..pose(Mood::Busy) }, ThemeKind::Light));
        assert!(front.width() > 3.0 && front.width() < right.width() * 0.6, "{front:?}");
    }

    #[test]
    fn a_small_bee_has_far_fewer_points_and_the_queen_is_longer() {
        let all = draw(1.0, &pose(Mood::Busy), ThemeKind::HexuDark);
        let small = draw(0.25, &pose(Mood::Busy), ThemeKind::HexuDark);
        assert!(small.vertices.len() * 2 < all.vertices.len(), "{} {}", small.vertices.len(), all.vertices.len());
        assert!(all.vertices.len() < 2_200, "{}", all.vertices.len());
        let queen = draw(1.0, &Pose { is_queen: true, ..pose(Mood::Busy) }, ThemeKind::HexuDark);
        assert!(bounds(&queen).width() > bounds(&all).width() + 2.0);
    }

    #[test]
    fn wings_beat_and_a_bee_at_rest_holds_still() {
        let at = |mood: Mood, beat: f32, clock: f32| places(&draw(1.0, &Pose { beat, clock, ..pose(mood) }, ThemeKind::HexuDark));
        assert_ne!(at(Mood::Busy, 0.4, 0.0), at(Mood::Busy, 1.9, 0.0));
        // Closed eyes are part of a stamp, so they have to be part of its key.
        let points = |clock: f32| draw(1.0, &Pose { clock, ..pose(Mood::Busy) }, ThemeKind::HexuDark).vertices.len();
        assert!(points(2.76) < points(2.4) && points(2.4) == points(2.5));
        assert_eq!(at(Mood::Rests, 0.4, 0.0), at(Mood::Rests, 1.9, 0.0));
        assert_eq!(Mood::Rests.beat(), 0.0);
        assert!(Mood::Busy.beat() > Mood::Idle.beat());
    }
}
