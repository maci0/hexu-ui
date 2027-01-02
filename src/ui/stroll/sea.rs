//! The bay: what the water mirrors, the light on it, and the dolphins.

use super::{COAST, Ripple, SHORE, Stage, art, chance, mesh_for};
use egui::{Color32, Painter, Pos2, Rect, Shape, Vec2};
use std::f32::consts::PI;

/// Seconds a leap takes, and from one visit of the dolphins to the next.
const LEAP: f32 = 1.5;
const VISIT: f32 = 34.0;
const MOST_LEAPS: usize = 12;

#[derive(Clone, Copy)]
struct Leap {
    x: f32,
    /// 1 to the right, -1 to the left.
    dir: f32,
    born: f32,
    /// How far down the bay, from 0 to 1.
    near: f32,
    splashes: u8,
}

#[derive(Clone, Default)]
pub(super) struct Dolphins {
    leaps: Vec<Leap>,
    next: Option<f32>,
    visits: u32,
}

impl Dolphins {
    /// Two or three of them jump around `x`.
    pub(super) fn call(&mut self, x: f32, t: f32) {
        self.visits += 1;
        let seed = self.visits.wrapping_mul(977);
        let dir = if chance(seed) < 0.5 { 1.0 } else { -1.0 };
        for i in 0..2 + seed % 2 {
            if self.leaps.len() >= MOST_LEAPS {
                self.leaps.remove(0);
            }
            let i = i as f32;
            self.leaps.push(Leap { x: x - dir * i * 46.0, dir, born: t + i * 0.32, near: 0.3 + 0.16 * i, splashes: 0 });
        }
        self.next = Some(t + VISIT * (0.7 + 0.6 * chance(seed ^ 3)));
    }

    /// Lets them come by themselves now and then, and returns where water splashes.
    pub(super) fn advance(&mut self, stage: &Stage, t: f32) -> Vec<Ripple> {
        let next = *self.next.get_or_insert(t + 6.0);
        if t >= next {
            self.call(stage.view.left() + stage.view.width() * (0.3 + 0.4 * chance(self.visits + 40)), t);
        }
        let mut splashes = Vec::new();
        for leap in &mut self.leaps {
            let part = (t - leap.born) / LEAP;
            for (n, (when, end)) in [(0.0, -1.0), (0.94, 1.0)].into_iter().enumerate() {
                if part >= when && usize::from(leap.splashes) == n {
                    leap.splashes += 1;
                    let at = Pos2::new(leap.x + leap.dir * end * leap.reach(), leap.surface(stage));
                    splashes.push(Ripple { at, born: t });
                }
            }
        }
        self.leaps.retain(|leap| t - leap.born < LEAP);
        splashes
    }

    pub(super) fn paint(&self, art: &art::Art, painter: &Painter, stage: &Stage, t: f32) {
        for leap in &self.leaps {
            let part = (t - leap.born) / LEAP;
            if !(0.0..1.0).contains(&part) {
                continue;
            }
            let scale = 21.0 + 13.0 * leap.near;
            let high = 40.0 + 24.0 * leap.near;
            let surface = leap.surface(stage);
            let at = Pos2::new(leap.x + leap.dir * leap.reach() * (part * 2.0 - 1.0), surface + 13.0 - (high + 13.0) * (PI * part).sin());
            // It points where it goes.
            let way = Vec2::new(leap.dir * leap.reach() * 2.0, -(high + 13.0) * PI * (PI * part).cos()).normalized();
            let down = if leap.dir > 0.0 { way.rot90() } else { -way.rot90() };
            let above = painter.with_clip_rect(painter.clip_rect().with_max_y(surface));
            let frame = if part < 0.33 { 0 } else if part < 0.66 { 1 } else { 2 };
            let size = Vec2::new(1.35 * 200.0 / 120.0, 1.35) * scale;
            art.dolphin.draw_bent(&above, (1, 1), stage.dark, frame, Color32::WHITE, |u, v| {
                (at + way * (u - 0.5) * size.x + down * (v - 0.5) * size.y, 1.0)
            });
            // Drops fall from it.
            for i in 0..9_u32 {
                let fall = part - 0.08 - 0.05 * i as f32;
                if fall > 0.0 {
                    let drop = Pos2::new(
                        leap.x + leap.dir * leap.reach() * ((0.08 + 0.05 * i as f32) * 2.0 - 1.0) + (chance(i) - 0.5) * 12.0,
                        surface - high * (PI * (0.08 + 0.05 * i as f32)).sin() + 210.0 * fall * fall,
                    );
                    if drop.y < surface {
                        above.circle_filled(drop, 1.3, Color32::from_white_alpha(190));
                    }
                }
            }
        }
    }
}

impl Leap {
    fn reach(&self) -> f32 {
        44.0 + 22.0 * self.near
    }

    fn surface(&self, stage: &Stage) -> f32 {
        egui::lerp(stage.horizon..=stage.wall, 0.2 + 0.5 * self.near)
    }
}

/// The town upside down in the water, broken up by the waves.
pub(super) fn paint_mirror(art: &art::Art, painter: &Painter, stage: &Stage, sea: Rect, t: f32) {
    let coast = stage.coast();
    let shore = stage.view.top() + stage.view.height() * SHORE;
    // Water seen at a flat angle shows a shorter picture.
    let squash = 0.62;
    let above = (SHORE - COAST.0) / (COAST.1 - COAST.0);
    let water = painter.with_clip_rect(painter.clip_rect().intersect(sea));
    art.coast.draw_bent(&water, (1, 34), stage.dark, 0, Color32::WHITE, |u, v| {
        let deep = (above - v) * coast.height() * squash;
        let wave = (deep * 0.75 - t * 2.3).sin() * (0.6 + deep * 0.045) + (deep * 0.31 + t * 1.3).sin() * deep * 0.03;
        let stays = if v > above { 0.0 } else { (0.52 * (1.0 - deep / (coast.height() * squash))).max(0.0) };
        (Pos2::new(egui::lerp(coast.x_range(), u) + wave, shore + deep), stays)
    });
}

/// Short bright waves. Those under the sun or the moon at `at` shine most.
pub(super) fn paint_glints(painter: &Painter, sea: Rect, at: Pos2, light: Color32, t: f32) {
    let mut mesh = mesh_for(190 * 4, 190 * 2);
    for i in 0..190_u32 {
        let depth = chance(i + 50);
        let below = i % 2 == 0;
        let drift = (t * (0.35 + 0.3 * chance(i + 7)) + i as f32).sin() * 5.0;
        let x = if below { at.x + (chance(i + 90) - 0.5) * (30.0 + 170.0 * depth) } else { sea.left() + chance(i + 90) * sea.width() };
        let y = sea.top() + 3.0 + depth * (sea.height() - 6.0);
        let shine = (t * (0.7 + chance(i)) + i as f32 * 1.7).sin().max(0.0);
        if shine < 0.02 {
            continue;
        }
        let half = Vec2::new(4.0 + 13.0 * depth, 0.7 + 1.0 * depth);
        let color = light.gamma_multiply(shine * if below { 0.68 } else { 0.2 });
        let first = mesh.vertices.len() as u32;
        let rim = color.gamma_multiply(0.15);
        for (way, color) in [(Vec2::new(-1.0, 0.0), rim), (Vec2::new(0.0, -1.0), color), (Vec2::new(1.0, 0.0), rim), (Vec2::new(0.0, 1.0), color)] {
            mesh.colored_vertex(Pos2::new(x + drift, y) + way * half, color);
        }
        mesh.add_triangle(first, first + 1, first + 3);
        mesh.add_triangle(first + 1, first + 2, first + 3);
    }
    painter.add(Shape::mesh(mesh));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dolphins_come_by_themselves_and_splash_twice() {
        let stage = Stage::new(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 820.0)), 0.0);
        let mut dolphins = Dolphins::default();
        let (mut splashes, mut jumped) = (0, 0);
        for i in 0..100_u16 {
            splashes += dolphins.advance(&stage, f32::from(i) / 10.0).len();
            jumped = jumped.max(dolphins.leaps.len());
        }
        assert!(jumped >= 2);
        assert_eq!(splashes, jumped * 2);
        assert!(dolphins.leaps.is_empty());
    }

    #[test]
    fn dolphin_leaps_stay_bounded_on_repeated_calls() {
        let mut dolphins = Dolphins::default();
        for i in 0..20 {
            dolphins.call(400.0 + i as f32 * 10.0, 1.0);
        }
        assert!(dolphins.leaps.len() <= MOST_LEAPS);
    }
}
