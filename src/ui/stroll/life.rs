//! The animals and the two who work on the promenade.

use super::{INK, Stage, Walker, art, chance};
use egui::{Color32, CornerRadius, Painter, Pos2, Rect, Shape, Stroke, Vec2};
use std::f32::consts::{PI, TAU};

const PIGEONS: u32 = 8;
/// Points a second.
const CAT_PACE: f32 = 26.0;
const DOG_PACE: f32 = 128.0;
const PURR: f32 = 2.8;
const BARK: f32 = 1.3;
/// How far the dog keeps behind the one it walks with.
const HEEL: f32 = 54.0;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Mood {
    Sits,
    Walks,
    Sleeps,
}

#[derive(Clone, Copy)]
pub(super) struct Cat {
    /// Parts of the width of the view.
    x: f32,
    goal: f32,
    mood: Mood,
    until: f32,
    dir: f32,
    choices: u32,
    purrs_since: Option<f32>,
    pub pets: u32,
}

impl Default for Cat {
    fn default() -> Self {
        Self { x: 0.34, goal: 0.34, mood: Mood::Sits, until: 9.0, dir: 1.0, choices: 0, purrs_since: None, pets: 0 }
    }
}

impl Cat {
    pub(super) fn pet(&mut self, t: f32) {
        self.purrs_since = Some(t);
        self.pets = self.pets.saturating_add(1);
        (self.mood, self.until) = (Mood::Sits, t + 8.0);
    }

    pub(super) fn is_purring(&self, t: f32) -> bool {
        self.purrs_since.is_some_and(|since| t - since < PURR)
    }

    fn advance(&mut self, stage: &Stage, t: f32, dt: f32) {
        if self.mood == Mood::Walks {
            let step = CAT_PACE * dt / stage.view.width().max(1.0);
            let left = self.goal - self.x;
            self.dir = left.signum();
            self.x += left.clamp(-step, step);
            if left.abs() > step {
                return;
            }
            (self.mood, self.until) = (Mood::Sits, t + 7.0 + 12.0 * chance(self.choices + 3));
        }
        if t < self.until {
            return;
        }
        self.choices += 1;
        let luck = chance(self.choices * 71);
        // It sleeps more at night.
        if self.mood == Mood::Sits && luck < 0.25 + 0.2 * stage.dark {
            (self.mood, self.until) = (Mood::Sleeps, t + 18.0 + 14.0 * luck);
        } else if self.mood == Mood::Sleeps {
            (self.mood, self.until) = (Mood::Sits, t + 5.0);
        } else {
            (self.mood, self.goal) = (Mood::Walks, 0.08 + 0.84 * chance(self.choices * 131 + 5));
        }
    }

    pub(super) fn describe(&self, t: f32) -> String {
        let pets = |mood: &str| if self.pets == 0 { mood.to_owned() } else { format!("{mood} · petted {}", self.pets) };
        match self.mood {
            _ if self.is_purring(t) => pets("Purring"),
            Mood::Sits => pets("Watching the pointer"),
            Mood::Walks => pets("Doing the evening round"),
            Mood::Sleeps => pets("Asleep"),
        }
    }

    pub(super) fn paint(&self, art: &art::Art, painter: &Painter, stage: &Stage, pointer: Option<Pos2>, t: f32) -> Rect {
        let scale = stage.view.height() * 0.043;
        let foot = Pos2::new(stage.view.left() + stage.view.width() * self.x, stage.wall - stage.view.height() * 0.021);
        let purring = self.is_purring(t);
        let flip = self.dir < 0.0;
        let (frame, eyes, apart) = match self.mood {
            Mood::Sits => ((t * if purring { 14.0 } else { 5.0 }) as usize % 8, Vec2::new(0.0, 0.72), 0.075),
            Mood::Walks => (8 + (t * 11.0) as usize % 8, Vec2::new(0.475, 0.625), 0.05),
            Mood::Sleeps => (16 + (t * 0.55) as usize % 2, Vec2::new(0.28, 0.2), 0.07),
        };
        let flip = flip && self.mood == Mood::Walks;
        art.cat.stand(painter, foot, scale, stage.dark, frame, flip);
        let side = if flip { -1.0 } else { 1.0 };
        let face = foot + Vec2::new(eyes.x * side, -eyes.y) * scale;
        let amber = Color32::from_rgb(244, 214, 92);
        let blinks = (t * 0.37).sin() < -0.985;
        for way in [-1.0, 1.0] {
            let eye = face + Vec2::new(way * apart * scale, 0.0);
            let r = 0.043 * scale;
            if purring || blinks || self.mood == Mood::Sleeps {
                let bend = if purring { -0.8 * r } else { 0.6 * r };
                let arc = vec![eye + Vec2::new(-r, 0.0), eye + Vec2::new(0.0, bend), eye + Vec2::new(r, 0.0)];
                painter.add(Shape::line(arc, Stroke::new(1.2, amber.gamma_multiply(0.75))));
            } else {
                painter.circle_filled(eye, r, amber);
                let look = pointer.map_or(Vec2::new(0.4 * side, 0.0), |to| (to - face) / ((to - face).length() + 24.0));
                painter.add(Shape::ellipse_filled(eye + look * r * 0.55, Vec2::new(r * (0.3 + 0.28 * stage.dark), r * 0.72), INK));
            }
        }
        if let Some(since) = self.purrs_since.filter(|_| purring) {
            hearts(painter, face - Vec2::new(0.0, 0.3 * scale), (t - since) / PURR);
        }
        if self.mood == Mood::Sleeps {
            super::paint_snore(painter, face, t, 0.3);
        }
        let half = if self.mood == Mood::Sits { 0.32 } else { 0.6 };
        let high = if self.mood == Mood::Sleeps { 0.5 } else { 1.0 };
        Rect::from_min_max(foot - Vec2::new(half, high) * scale, foot + Vec2::new(half, 0.05) * scale)
    }
}

/// Hearts that rise from `from`. `part` goes from 0 to 1.
fn hearts(painter: &Painter, from: Pos2, part: f32) {
    for i in 0..3_u8 {
        let i = f32::from(i);
        let k = part * 1.35 - i * 0.17;
        if !(0.0..1.0).contains(&k) {
            continue;
        }
        let at = from + Vec2::new((k * 5.0 + i * 1.6).sin() * 5.0 + (i - 1.0) * 9.0, -k * 34.0);
        heart(painter, at, 3.4 + 1.6 * k, Color32::from_rgb(255, 122, 146).gamma_multiply((PI * k).sin()));
    }
}

fn heart(painter: &Painter, at: Pos2, size: f32, color: Color32) {
    for side in [-0.5, 0.5] {
        painter.circle_filled(at + Vec2::new(side, -0.3) * size, size * 0.56, color);
    }
    let tip = [(-1.0, -0.08), (1.0, -0.08), (0.0, 1.1)].map(|(x, y)| at + Vec2::new(x, y) * size);
    painter.add(Shape::convex_polygon(tip.to_vec(), color, Stroke::NONE));
}

#[derive(Clone, Default)]
pub(super) struct Dog {
    at: Option<Pos2>,
    dir: f32,
    step: f32,
    runs: bool,
    /// When it next goes for the pigeons, and until when it does.
    chase: Option<(f32, f32)>,
    barks_since: Option<f32>,
    pub friend: Option<String>,
    chases: u32,
}

impl Dog {
    pub(super) fn call(&mut self, t: f32) {
        self.barks_since = Some(t);
    }

    pub(super) fn at(&self) -> Option<Pos2> {
        self.at
    }

    /// `friend` is the one it walks with, `flock` where most pigeons are.
    fn advance(&mut self, stage: &Stage, friend: Option<Walker>, flock: Option<Pos2>, t: f32, dt: f32) {
        let view = stage.view;
        let home = Pos2::new(view.center().x + stage.width() * 0.06, stage.stand - view.height() * 0.045);
        let at = *self.at.get_or_insert(friend.map_or(home, |friend| friend.at - Vec2::new(friend.dir * HEEL, -5.0)));
        let (next, until) = *self.chase.get_or_insert((t + 11.0, 0.0));
        if t > next {
            self.chases += 1;
            self.chase = Some((t + 26.0 + 22.0 * chance(self.chases * 17), t + 2.6));
        }
        let hunts = t < until;
        let goal = match (flock.filter(|_| hunts), friend) {
            (Some(flock), _) => flock,
            // Out of the view it waits for its friend to come back in.
            (None, Some(friend)) => {
                let x = friend.at.x - friend.dir * HEEL;
                Pos2::new(x.clamp(view.left() - 50.0, view.right() + 50.0), friend.at.y + 5.0)
            }
            (None, None) => home,
        };
        let way = goal - at;
        let far = way.length();
        // It lets its friend get a little ahead before it gets up.
        self.runs = far > if self.runs { 3.0 } else { 16.0 };
        if self.runs {
            let pace = if hunts { DOG_PACE * 1.7 } else { DOG_PACE.min(30.0 + far * 1.6) };
            let step = (pace * dt).min(far);
            self.at = Some(at + way / far.max(0.01) * step);
            self.step = (self.step + step * 0.115) % TAU;
            if way.x.abs() > 2.0 {
                self.dir = way.x.signum();
            }
        }
    }

    pub(super) fn paint(&self, art: &art::Art, painter: &Painter, stage: &Stage, t: f32) -> Option<Rect> {
        let scale = 47.0;
        let hop = self.barks_since.map_or(0.0, |since| {
            let part = (t - since) / BARK;
            if part < 1.0 { (part * PI * 3.0).sin().abs() * 7.0 * (1.0 - part) } else { 0.0 }
        });
        let ground = self.at?;
        let foot = ground - Vec2::new(0.0, hop);
        let frame = if self.runs { (self.step / TAU * 8.0) as usize % 8 } else { 8 + (t * 9.0) as usize % 4 };
        let flip = self.dir < 0.0;
        stage.cast_shadow(painter, &art.dog, ground, Vec2::new(1.35 * 176.0 / 144.0, 1.35) * scale, 0.44 * scale, frame, flip);
        painter.add(Shape::ellipse_filled(ground, Vec2::new(20.0, 4.0), Color32::from_black_alpha(60)));
        art.dog.stand(painter, foot, scale, stage.dark, frame, flip);
        if let Some(since) = self.barks_since.filter(|since| t - since < BARK) {
            let mouth = foot + Vec2::new(if flip { -34.0 } else { 34.0 }, -44.0);
            hearts(painter, mouth, (t - since) / BARK);
            super::paint_words(painter, mouth - Vec2::new(0.0, 8.0), "Woof!", 1.0 - ((t - since) / BARK).powi(4));
        }
        Some(Rect::from_min_max(ground - Vec2::new(30.0, 48.0), ground + Vec2::new(30.0, 4.0)))
    }
}

#[derive(Clone, Copy)]
pub(super) struct Bird {
    pub at: Pos2,
    /// Where it flies from and to, since when, and for how long.
    flight: Option<(Pos2, Pos2, f32, f32)>,
    dir: f32,
    seed: u32,
}

/// The pigeons, and what they know of.
#[derive(Clone, Default)]
pub(super) struct Flock {
    birds: Vec<Bird>,
    /// Where they are at home, in parts of the width.
    spot: f32,
    moves: u32,
}

impl Flock {
    fn place(&self, stage: &Stage, i: u32) -> Pos2 {
        let seed = i * 53 + self.moves * 101;
        let x = stage.view.left() + stage.view.width() * self.spot + (chance(seed) - 0.5) * 190.0;
        let y = stage.view.top() + stage.view.height() * (0.765 + 0.075 * chance(seed ^ 77));
        Pos2::new(x.clamp(stage.view.left() + 20.0, stage.view.right() - 20.0), y)
    }

    pub(super) fn middle(&self) -> Option<Pos2> {
        let ground: Vec<_> = self.birds.iter().filter(|bird| bird.flight.is_none()).collect();
        let sum = ground.iter().fold(Vec2::ZERO, |sum, bird| sum + bird.at.to_vec2());
        (!ground.is_empty()).then(|| (sum / ground.len() as f32).to_pos2())
    }

    /// Those near `from` fly off, and the others go with them.
    pub(super) fn startle(&mut self, stage: &Stage, from: Pos2, reach: f32, t: f32) -> bool {
        if !self.birds.iter().any(|bird| bird.flight.is_none() && bird.at.distance(from) < reach) {
            return false;
        }
        self.moves += 1;
        // At the other side of the promenade it is quiet.
        let away = if (from.x - stage.view.left()) / stage.view.width().max(1.0) < 0.5 { 0.56 } else { 0.1 };
        self.spot = away + 0.32 * chance(self.moves * 37);
        for i in 0..self.birds.len() {
            if self.birds[i].flight.is_some() {
                continue;
            }
            let to = self.place(stage, i as u32);
            let bird = &mut self.birds[i];
            let late = 0.012 * bird.at.distance(from) / 4.0 + 0.2 * chance(bird.seed + self.moves);
            bird.flight = Some((bird.at, to, t + late, 1.9 + 1.1 * chance(bird.seed * 3 + self.moves)));
        }
        true
    }

    fn advance(&mut self, stage: &Stage, t: f32, dt: f32) {
        if self.birds.is_empty() {
            self.spot = 0.62;
            for i in 0..PIGEONS {
                let dir = if chance(i + 4) < 0.5 { -1.0 } else { 1.0 };
                self.birds.push(Bird { at: self.place(stage, i), flight: None, dir, seed: i * 19 + 1 });
            }
        }
        let (left, right) = (stage.view.left() + 12.0, stage.view.right() - 12.0);
        let (prom_top, prom_bottom) = (
            stage.view.top() + stage.view.height() * 0.765,
            stage.view.top() + stage.view.height() * 0.84,
        );
        for bird in &mut self.birds {
            if let Some((from, to, since, time)) = bird.flight {
                let k = ((t - since) / time).clamp(0.0, 1.0);
                let ease = k * k * (3.0 - 2.0 * k);
                bird.dir = if to.x < from.x { -1.0 } else { 1.0 };
                bird.at = from.lerp(to, ease) - Vec2::new(0.0, (PI * ease).sin() * stage.view.height() * (0.16 + 0.1 * chance(bird.seed)));
                if k >= 1.0 {
                    (bird.at, bird.flight) = (to, None);
                }
            } else {
                if bird.steps(t) {
                    bird.at.x += bird.dir * 13.0 * dt;
                    if bird.at.x < left || bird.at.x > right {
                        bird.dir = -bird.dir;
                    }
                } else if chance(bird.seed ^ (t * 0.7) as u32) < 0.12 && (t * 0.7).fract() < dt * 0.7 {
                    bird.dir = -bird.dir;
                }
                bird.at.x = bird.at.x.clamp(left, right.max(left));
                bird.at.y = bird.at.y.clamp(prom_top, prom_bottom.max(prom_top));
            }
        }
    }

    pub(super) fn birds(&self) -> &[Bird] {
        &self.birds
    }
}

impl Bird {
    /// Its time is cut into short pieces. In each it walks, pecks or looks around.
    fn does(&self, t: f32) -> f32 {
        chance(self.seed * 311 + (t * 0.8 + chance(self.seed)) as u32)
    }

    fn steps(&self, t: f32) -> bool {
        self.does(t) < 0.4
    }

    pub(super) fn paint(&self, art: &art::Art, painter: &Painter, stage: &Stage, t: f32) {
        let scale = 36.0;
        let flip = self.dir < 0.0;
        let beat = t * 24.0 + self.seed as f32;
        if let Some((from, to, since, _)) = self.flight.filter(|flight| t > flight.2) {
            let ground = Pos2::new(self.at.x, egui::remap_clamp(self.at.x, from.x.min(to.x)..=from.x.max(to.x) + 0.1, from.y..=to.y));
            let high = ((ground.y - self.at.y) / 120.0).clamp(0.0, 1.0);
            painter.add(Shape::ellipse_filled(ground, Vec2::new(7.0, 2.0), Color32::from_black_alpha((50.0 * (1.0 - 0.75 * high)) as u8)));
            // Feathers fall where it took off.
            let age = t - since;
            if age < 1.6 && self.seed % 3 == 1 {
                let feather = from + Vec2::new((age * 6.0).sin() * 7.0, -26.0 + age * 16.0);
                let color = Color32::from_rgb(208, 214, 226).gamma_multiply(1.0 - age / 1.6);
                painter.line_segment([feather - Vec2::new(3.0, 0.8), feather + Vec2::new(3.0, 0.8)], Stroke::new(1.5, stage.lit(color)));
            }
            art.birds.stand(painter, self.at, scale, stage.dark, 6 + beat as usize % 6, flip);
            return;
        }
        let does = self.does(t);
        let frame = if self.steps(t) {
            [1, 0, 2, 0][(t * 9.0) as usize % 4]
        } else if does < 0.8 {
            [3, 4, 5, 4, 3, 0][(t * 7.0 + self.seed as f32) as usize % 6]
        } else {
            0
        };
        painter.add(Shape::ellipse_filled(self.at, Vec2::new(8.0, 2.0), Color32::from_black_alpha(56)));
        art.birds.stand(painter, self.at, scale, stage.dark, frame, flip);
    }
}

#[derive(Clone, Default)]
pub(super) struct Life {
    pub cat: Cat,
    pub dog: Dog,
    pub flock: Flock,
    /// Until when the guitarist plays an encore.
    pub encore: f32,
}

impl Life {
    /// `walkers` are all who are out, and `leader` is the one the dog goes with.
    pub(super) fn advance<'a>(
        &mut self,
        stage: &Stage,
        walkers: impl Iterator<Item = &'a Walker>,
        leader: Option<(&str, Walker)>,
        t: f32,
        dt: f32,
    ) {
        self.cat.advance(stage, t, dt);
        self.flock.advance(stage, t, dt);
        if self.dog.friend.as_deref() != leader.map(|(id, _)| id) {
            self.dog.friend = leader.map(|(id, _)| id.to_owned());
        }
        self.dog.advance(stage, leader.map(|(_, walker)| walker), self.flock.middle(), t, dt);
        let feet = walkers.map(|walker| (walker.at, 26.0)).chain(self.dog.at().map(|at| (at, 62.0)));
        for (at, reach) in feet {
            if self.flock.startle(stage, at, reach, t) {
                break;
            }
        }
    }
}

/// Draws the eyes and the mouth of a figure from the folk sheet.
fn face(painter: &Painter, foot: Pos2, scale: f32, closed: bool) {
    let at = |x: f32, z: f32| foot + Vec2::new(x, -z) * scale;
    for side in [-0.09, 0.09] {
        let eye = at(side, 1.115);
        if closed {
            let r = 0.045 * scale;
            painter.add(Shape::line(
                vec![eye + Vec2::new(-r, 0.0), eye + Vec2::new(0.0, 0.8 * r), eye + Vec2::new(r, 0.0)],
                Stroke::new(1.3, INK),
            ));
        } else {
            painter.circle_filled(eye, 0.037 * scale, INK);
        }
    }
    painter.add(Shape::line(vec![at(-0.065, 1.0), at(0.0, 0.955), at(0.065, 1.0)], Stroke::new(1.3, INK)));
}

pub(super) fn guitarist_at(stage: &Stage) -> Pos2 {
    Pos2::new(stage.view.center().x - stage.width() * 0.31, stage.view.top() + stage.view.height() * 0.785)
}

/// He plays while somebody works, and faster with `rush`.
pub(super) fn paint_guitarist(art: &art::Art, painter: &Painter, stage: &Stage, plays: bool, rush: bool, t: f32) -> Rect {
    let scale = 47.0;
    let foot = guitarist_at(stage);
    let speed = if rush { 15.0 } else { 9.0 };
    let frame = if plays { (t * speed) as usize % 6 } else { 0 };
    let size = Vec2::new(1.75 * 224.0 / 256.0, 1.75) * scale;
    stage.cast_shadow(painter, &art.folk, foot + Vec2::new(0.06 * scale, 0.0), size, 0.76 * scale, frame, false);
    painter.add(Shape::ellipse_filled(foot, Vec2::new(17.0, 4.0), Color32::from_black_alpha(70)));
    art.folk.stand(painter, foot + Vec2::new(0.06 * scale, 0.0), scale, stage.dark, frame, false);
    let nod = if plays { (TAU * frame as f32 / 6.0).sin() * 0.012 * scale } else { 0.0 };
    face(painter, foot + Vec2::new(nod, 0.0), scale, plays);
    // The hat for the coins.
    let hat = foot + Vec2::new(36.0, 3.0);
    let straw = stage.lit(Color32::from_rgb(196, 146, 74));
    painter.add(Shape::ellipse_filled(hat, Vec2::new(13.0, 4.4), straw));
    painter.add(Shape::ellipse_filled(hat - Vec2::new(0.0, 0.8), Vec2::new(8.5, 2.6), straw.lerp_to_gamma(Color32::BLACK, 0.55)));
    for (x, y) in [(-3.0, -0.6), (1.5, 0.2), (4.0, -1.0)] {
        painter.add(Shape::ellipse_filled(hat + Vec2::new(x, y), Vec2::new(1.7, 0.9), Color32::from_rgb(250, 208, 92)));
    }
    if plays {
        let count = if rush { 9_u32 } else { 4 };
        for i in 0..count {
            let k = (t * 0.26 + i as f32 / count as f32).fract();
            let turn = (t * 0.26 + i as f32 / count as f32).floor() as u32;
            let hue = chance(i * 7 + turn * 3);
            let color: Color32 = egui::ecolor::Hsva::new(0.08 + 0.9 * hue, 0.42, 1.0, 1.0).into();
            let at = foot + Vec2::new(18.0 + 34.0 * k + (k * 7.0 + i as f32).sin() * 9.0 + (hue - 0.5) * 30.0, -58.0 - 82.0 * k);
            note(painter, at, 4.0 + 1.6 * hue, hue > 0.5, color.gamma_multiply((PI * k).sin()));
        }
    }
    Rect::from_min_max(foot - Vec2::new(28.0, 72.0), foot + Vec2::new(34.0, 5.0))
}

fn note(painter: &Painter, at: Pos2, size: f32, pair: bool, color: Color32) {
    let stem = Stroke::new(1.5, color);
    let heads: &[f32] = if pair { &[0.0, 1.9] } else { &[0.0] };
    for x in heads {
        let head = at + Vec2::new(x * size, 0.0);
        painter.add(Shape::ellipse_filled(head, Vec2::new(size * 0.66, size * 0.5), color));
        painter.line_segment([head + Vec2::new(size * 0.6, 0.0), head + Vec2::new(size * 0.6, -size * 2.3)], stem);
    }
    let top = at + Vec2::new(size * 0.6, -size * 2.3);
    let end = if pair { top + Vec2::new(size * 1.9, 0.0) } else { top + Vec2::new(size * 0.85, size * 0.9) };
    painter.line_segment([top, end], Stroke::new(if pair { 2.6 } else { 1.8 }, color));
}

/// Stands beside the cart and holds up a cone for those who wait.
pub(super) fn paint_vendor(art: &art::Art, painter: &Painter, stage: &Stage, serves: bool, t: f32) -> Rect {
    let scale = stage.view.height() * 0.047;
    let foot = Pos2::new(stage.cart() - stage.width() * 0.034, stage.view.top() + stage.view.height() * 0.664);
    let frame = if serves || (t * 0.23).fract() < 0.3 { 7 } else { 6 };
    painter.add(Shape::ellipse_filled(foot, Vec2::new(14.0, 3.4), Color32::from_black_alpha(70)));
    art.folk.stand(painter, foot + Vec2::new(0.06 * scale, 0.0), scale, stage.dark, frame, false);
    face(painter, foot, scale, (t * 0.31).fract() < 0.03);
    Rect::from_min_max(foot - Vec2::new(16.0, 1.5 * scale), Pos2::new(stage.cart() + stage.width() * 0.036, foot.y + 4.0))
}

/// White words in a dark bubble above `bottom`.
pub(super) fn bubble(painter: &Painter, bottom: Pos2, size: Vec2, fill: Color32) -> Rect {
    let rect = Rect::from_min_size(Pos2::new(bottom.x - size.x * 0.5, bottom.y - size.y - 6.0).round(), size);
    painter.rect_filled(rect.translate(Vec2::new(0.0, 1.5)), CornerRadius::same(10), Color32::from_black_alpha(fill.a() / 5));
    painter.rect_filled(rect, CornerRadius::same(10), fill);
    let tail = [Vec2::new(-5.0, -7.0), Vec2::new(5.0, -7.0), Vec2::ZERO].map(|way| bottom + way);
    painter.add(Shape::convex_polygon(tail.to_vec(), fill, Stroke::NONE));
    rect
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stage() -> Stage {
        Stage::new(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 820.0)), 0.0)
    }

    #[test]
    fn pigeons_fly_from_whoever_comes_near_and_land_elsewhere() {
        let (stage, mut flock) = (stage(), Flock::default());
        flock.advance(&stage, 0.0, 0.02);
        let from = flock.middle().unwrap();
        assert!(!flock.startle(&stage, Pos2::new(-900.0, 0.0), 60.0, 0.0));
        assert!(flock.startle(&stage, flock.birds()[0].at, 60.0, 0.0));
        assert!(flock.middle().is_none());
        for i in 1..=300_u16 {
            flock.advance(&stage, f32::from(i) * 0.02, 0.02);
        }
        let to = flock.middle().unwrap();
        assert!((to.x - from.x).abs() > 150.0, "{from:?} {to:?}");
        assert!(flock.birds().iter().all(|bird| stage.view.contains(bird.at)));
    }

    #[test]
    fn the_dog_catches_up_with_its_friend_and_chases_the_pigeons_now_and_then() {
        let (stage, mut life) = (stage(), Life::default());
        let friend = Walker { at: Pos2::new(900.0, stage.walk), dir: 1.0, ..Default::default() };
        life.dog.at = Some(Pos2::new(100.0, stage.walk));
        let mut flew = false;
        for i in 0..1000_u16 {
            life.advance(&stage, [friend].iter(), Some(("a", friend)), f32::from(i) * 0.02, 0.02);
            flew |= life.flock.birds().iter().any(|bird| bird.flight.is_some());
        }
        assert!(flew);
        let dog = life.dog.at().unwrap();
        assert!((dog.x - (900.0 - HEEL)).abs() < 20.0, "{dog:?}");
    }

    #[test]
    fn the_cat_walks_the_wall_sleeps_and_wakes_when_petted() {
        let (stage, mut cat) = (stage(), Cat::default());
        let mut moods = Vec::new();
        for i in 0..12_000_u16 {
            let t = f32::from(i) * 0.05;
            cat.advance(&stage, t, 0.05);
            assert!((0.05..=0.95).contains(&cat.x), "{}", cat.x);
            if !moods.contains(&cat.mood) {
                moods.push(cat.mood);
            }
        }
        assert_eq!(moods.len(), 3);
        cat.mood = Mood::Sleeps;
        cat.pet(600.0);
        assert_eq!(cat.mood, Mood::Sits);
        assert!(cat.is_purring(601.0) && !cat.is_purring(604.0));
    }

    #[test]
    fn resizing_stage_keeps_perched_pigeons_within_promenade() {
        let large = stage();
        let mut flock = Flock::default();
        flock.advance(&large, 0.0, 0.02);
        let small = Stage::new(Rect::from_min_size(Pos2::ZERO, Vec2::new(420.0, 360.0)), 0.0);
        flock.advance(&small, 0.02, 0.02);
        let (min_y, max_y) = (360.0 * 0.765, 360.0 * 0.84);
        for bird in flock.birds() {
            assert!(small.view.contains(bird.at), "{:?} outside {:?}", bird.at, small.view);
            assert!((min_y..=max_y).contains(&bird.at.y), "y={} not in {min_y}..={max_y}", bird.at.y);
        }
    }
}
