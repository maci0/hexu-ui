//! Paints a [`Fight`] as a battle screen of a 16-bit role-playing game.

use super::art::{Art, STAGE, Set};
use super::canvas::{Canvas, LETTER_HEIGHT, fitted, text_width};
use super::{anime, antics};
use crate::arena::fight::{Banner, Burst, Feast, Fight, Fighter, MAX_HP, MoteKind, NumberKind, PIT_DEPTH, Pose, Thumb};
use egui::{Color32, Pos2, Rect, TextureHandle, Vec2, pos2, vec2};

pub(super) const MIDDLE: f32 = STAGE.x * 0.5;
/// The colours of the two corners: bright and dark.
pub(super) const TEAM: [[Color32; 2]; 2] = [
    [Color32::from_rgb(120, 190, 255), Color32::from_rgb(30, 78, 190)],
    [Color32::from_rgb(255, 140, 100), Color32::from_rgb(180, 34, 40)],
];
pub(super) const INK: Color32 = Color32::from_rgb(18, 12, 28);
pub(super) const CREAM: Color32 = Color32::from_rgb(255, 246, 220);
pub(super) const GOLD: Color32 = Color32::from_rgb(255, 214, 90);
const HUD_WIDTH: f32 = 134.0;
const HUD_HEIGHT: f32 = 50.0;
const CAPTION_HEIGHT: f32 = 21.0;
/// Between a window and the edge of the picture.
const EDGE: f32 = 4.0;
const SPARED: &str = "Both are spared!";

/// What the windows say about one side.
pub struct Card {
    pub name: String,
    pub status: String,
    pub badge: Option<TextureHandle>,
}

/// Visible stage crop in art pixels.
#[derive(Clone, Copy)]
pub struct View {
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
}

impl View {
    pub(super) fn middle(&self) -> Pos2 {
        pos2(self.left + self.width * 0.5, self.top + self.height * 0.5)
    }

    pub(super) fn right(&self) -> f32 {
        self.left + self.width
    }

    pub(super) fn bottom(&self) -> f32 {
        self.top + self.height
    }
}

pub fn paint(c: &mut Canvas, art: &Art, fight: &Fight, view: View, cards: &[Card; 2], notice: Option<&str>) {
    let jolt = fight.shake.min(9.0);
    let tremble = |speed: f32| ((fight.time * speed).sin() * jolt * 0.5).round();
    c.shift = vec2(tremble(71.0), tremble(97.0));
    c.close = fight.close().map(|(x, lift)| {
        // Picture must cover viewport.
        let (x, y) = (MIDDLE + x, art.set.ground - lift);
        let (wide, high) = (view.width * 0.25 + 6.0, view.height * 0.25 + 6.0);
        let at = pos2(x.clamp(view.left + wide, view.right() - wide), y.clamp(view.top + high, view.bottom() - high));
        (pos2(at.x.round(), at.y.round()), view.middle())
    });
    match fight.split() {
        Some(open) if open > 0.0 => {
            let kept = c.keep(|c| world(c, art, fight, view, cards));
            (c.shift, c.close) = (Vec2::ZERO, None);
            anime::split(c, &kept, view, art.set.ground, open);
        }
        Some(_) => {
            world(c, art, fight, view, cards);
            anime::cut(c, view, art.set.ground);
        }
        None => world(c, art, fight, view, cards),
    }
    (c.shift, c.close) = (Vec2::ZERO, None);
    if fight.flash > 0.0 {
        shade(c, view, Color32::from_white_alpha((fight.flash.min(1.0) * 170.0) as u8));
    }
    if let Some(way) = fight.face_off() {
        face_off(c, art, view, way, cards, fight.time);
    } else if let Some(close_up) = fight.close_up() {
        c.shift = vec2(0.0, tremble(97.0));
        verdict(c, art, view, close_up, fight, cards);
        anime::shouts(c, art, fight, view.bottom());
        c.shift = Vec2::ZERO;
    } else {
        if fight.is_lobby() {
            if let Some(part) = art.lettering(Banner::Versus).filter(|part| part.width() <= view.width) {
                antics::letters(c, art, fight, part, ((fight.time * 3.0).sin() * 1.4).round());
            }
            antics::overlay(c, art, fight, view);
        } else {
            windows(c, art, fight, view, cards);
        }
        if let Some((side, way)) = fight.cut_in() {
            cut_in(c, art, view, side, way, fight.time);
        }
        if let Some(text) = fight.technique().or(notice) {
            caption(c, art, view, Side::Top, view.width - 40.0, text, usize::MAX);
        }
    }
    if !fight.is_lobby()
        && let Some((banner, since)) = fight.banner()
    {
        lettering(c, art, view, fight, banner, since, cards);
    }
    c.flush();
}

/// Everything behind the windows.
fn world(c: &mut Canvas, art: &Art, fight: &Fight, view: View, cards: &[Card; 2]) {
    scenery(c, art, fight, cards);
    let gloom = fight.gloom();
    if gloom > 0.0 {
        shade(c, view, Color32::from_black_alpha((gloom * 255.0) as u8));
    }
    if fight.impact > 0.0 {
        shade(c, view, Color32::from_rgb(250, 236, 214));
    } else {
        anime::cracks(c, fight, art.set.ground);
        pit(c, art, fight);
        if fight.is_silent() {
            shade(c, view, Color32::from_black_alpha(190));
        }
        anime::backdrop(c, art, fight, view);
    }
    if fight.impact > 0.0 {
        pit(c, art, fight);
    }
    antics::ducks(c, art, fight, false);
    duel(c, art, fight);
    antics::ducks(c, art, fight, true);
    antics::props(c, art, fight);
    if fight.impact <= 0.0 {
        anime::rays(c, art, fight);
    }
    effects(c, art, fight);
    if fight.close_up().is_none() {
        anime::overlay(c, art, fight, view);
        anime::shouts(c, art, fight, art.set.ground);
    }
}

pub(super) fn shade(c: &mut Canvas, view: View, color: Color32) {
    // Wider than the view, so a tremble shows no edge.
    c.fill(view.left - 12.0, view.top - 12.0, view.width + 24.0, view.height + 24.0, color);
}

/// A number between 0 and 1 that depends only on `n`.
pub(super) fn scatter(n: u32) -> f32 {
    let n = n.wrapping_mul(0x9E37_79B9) ^ (n << 7);
    let n = (n ^ (n >> 15)).wrapping_mul(0x85EB_CA6B);
    ((n >> 9) & 0xFFFF) as f32 / 65536.0
}

fn current(c: &mut Canvas, art: &Art, time: f32) {
    // Refract the surface in shallow bands, leaving the playfield steady.
    for row in 0..10 {
        let y = row as f32 * 2.0;
        let drift = ((time * 2.8 + y * 0.6).sin() * 3.0).round();
        let strip = Rect::from_min_size(pos2(3.0 + drift, y), vec2(STAGE.x - 6.0, 2.0));
        c.slice(&art.stage, strip, pos2(3.0, y), false, Color32::WHITE);
    }
    glow(c, pos2(MIDDLE, 96.0), 24.0 + 4.0 * (time * 2.0).sin(), Color32::from_rgb(0, 56, 48));
    for i in 0..48 {
        let phase = (scatter(i + 100) + time * (0.08 + scatter(i + 200) * 0.12)).fract();
        let x = (scatter(i) * STAGE.x + 4.0 * (phase * 12.0 + i as f32).sin()).round();
        let y = (art.set.ground * (1.0 - phase)).round();
        let alpha = (180.0 * (phase * std::f32::consts::PI).sin()) as u8;
        let light = Color32::from_rgba_unmultiplied(170, 255, 252, alpha);
        c.fill(x, y, 1.0, 1.0, light);
        if i % 3 == 0 {
            c.fill(x - 1.0, y + 1.0, 1.0, 1.0, light);
            c.fill(x + 1.0, y + 1.0, 1.0, 1.0, light.gamma_multiply(0.5));
            c.fill(x, y + 2.0, 1.0, 1.0, light.gamma_multiply(0.5));
        }
    }
}

fn scenery(c: &mut Canvas, art: &Art, fight: &Fight, cards: &[Card; 2]) {
    let set = art.set;
    let whole = Rect::from_min_size(Pos2::ZERO, STAGE);
    c.slice(&art.stage, whole, Pos2::ZERO, false, Color32::WHITE);
    if art.theme == crate::arena::Theme::Atlantis {
        current(c, art, fight.time);
    }
    // The crowd: narrow strips that hop, wilder the harder the last blow was.
    let wild = 0.35 + 0.1 * fight.shake + if fight.is_over() || fight.party().is_some() { 0.5 } else { 0.0 };
    for area in set.crowd {
        const STRIP: f32 = 6.0;
        let count = (area.width() / STRIP) as u32;
        for i in 0..count {
            let x = area.left() + i as f32 * STRIP;
            let wave = (fight.time * 5.0 - x * 0.035).sin() + 0.8 * scatter(i) * (fight.time * 7.0 + i as f32).sin();
            if wave > 1.2 - wild {
                let part = Rect::from_min_size(pos2(x, area.top()), vec2(STRIP, area.height()));
                c.slice(&art.stage, part, pos2(x, area.top() - 1.0), false, Color32::WHITE);
            }
            let surge = (5.0 * fight.surge(x - MIDDLE)).round();
            if surge > 0.0 {
                let part = Rect::from_min_size(pos2(x, area.top()), vec2(STRIP, area.height()));
                c.slice(&art.stage, part, pos2(x, area.top() - surge), false, Color32::WHITE);
            }
        }
    }
    let beat = (fight.time * 9.0) as u32;
    for (i, flame) in set.flames.iter().enumerate() {
        let i = i as u32;
        if scatter(beat + i * 37) < 0.5 {
            c.slice(&art.stage, *flame, flame.min, true, Color32::WHITE);
        }
        glow(c, flame.center(), 9.0 + 2.0 * scatter(beat + i * 11), Color32::from_rgb(90, 44, 8));
    }
    for (i, (lamp, light)) in set.lamps.iter().enumerate() {
        glow(c, *lamp, 10.0 + 2.0 * scatter(beat / 3 + i as u32 * 11), *light);
    }
    for (side, card) in cards.iter().enumerate() {
        if let Some(badge) = &card.badge {
            let size = badge.resolution_vec2();
            let size = vec2((size.x * fight.disc_width(side)).round().max(1.0), size.y);
            let at = set.discs[side] - size * 0.5;
            let all = Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));
            c.image(badge.id(), Rect::from_min_size(at + vec2(0.0, 1.0), size), all, Color32::from_black_alpha(140));
            c.image(badge.id(), Rect::from_min_size(at, size), all, CREAM);
        }
    }
    let thumb = match fight.thumb() {
        Thumb::Calm => 0,
        Thumb::Sideways => 1,
        Thumb::Down => 2,
        Thumb::Up => 3,
    };
    c.sprite(&art.throne, thumb, set.throne, false, Color32::WHITE, false);
    antics::shades(c, art, fight);
}

/// Two-step additive pixel halo around lamp.
fn glow(c: &mut Canvas, at: Pos2, radius: f32, color: Color32) {
    let [r, g, b, _] = color.to_array();
    for (reach, share) in [(radius, 0.35), (radius * 0.6, 0.45)] {
        let light = |v: u8| (f32::from(v) * share) as u8;
        let tint = Color32::from_rgba_premultiplied(light(r), light(g), light(b), 0);
        let rows = reach.round() as i32;
        for row in (-rows..rows).step_by(2) {
            let half = (reach * reach - (row as f32 + 1.0).powi(2)).max(0.0).sqrt().round();
            c.fill(at.x - half, at.y + row as f32, 2.0 * half, 2.0, tint);
        }
    }
}

/// Ping-pong in `[-1, 1]` and leftward-motion flag.
fn patrol(t: f32) -> (f32, bool) {
    let t = t.rem_euclid(2.0);
    if t < 1.0 { (2.0 * t - 1.0, false) } else { (3.0 - 2.0 * t, true) }
}

/// Pit beast position, sprite frame, and facing-left flag.
pub(super) fn beast(set: &Set, fight: &Fight, i: usize) -> Option<(Pos2, usize, bool)> {
    if fight.is_out(i) {
        return None;
    }
    let side = [-1.0, 1.0][i];
    let tick = |rate: f32| (fight.time * rate) as usize;
    let (x, frame, lift, left) = match fight.feast() {
        Feast::Petted(pet) if pet == i => (side * set.roam.min(26.0), if set.wet { 4 } else { 11 }, 0.0, i == 1),
        Feast::Prowling | Feast::Petted(_) => {
            let (way, left) = patrol(fight.time * 0.16 + i as f32 * 1.13);
            let roars = (fight.time + i as f32 * 4.7) % 9.0 < 1.1;
            let frame = match (set.wet, roars) {
                (false, true) => 6 + tick(5.0) % 2,
                (false, false) => (tick(6.0) + i) % 4,
                (true, true) => 4,
                (true, false) => (tick(3.0) + i) % 4,
            };
            (way * set.roam, frame, 0.0, left)
        }
        Feast::Watching => (side * set.roam, if set.wet { [4, 5][i] } else { [11, 7][i] }, 0.0, i == 1),
        Feast::Pouncing(way) => {
            let leap = (way * std::f32::consts::PI).sin();
            let near = side * set.roam * (1.0 - way) + side * set.roam.min(10.0);
            let frame = if way < 0.35 { 4 } else if set.wet { [6, 5][i] } else { 5 };
            (near, frame, leap * if set.wet { 6.0 } else { 22.0 }, i == 1)
        }
        Feast::Eating => {
            let frame = if set.wet { [8, 9, 6, 7][(tick(7.0) + 2 * i) % 4] } else { 8 + (tick(9.0) + i) % 2 };
            (side * set.roam.min(20.0) + (fight.time * 31.0 + i as f32).sin() * 2.0, frame, 0.0, i == 1)
        }
        Feast::Fed if !set.wet => (side * set.roam, [10, 6 + tick(3.0) % 2][i], 0.0, i == 1),
        Feast::Fed => {
            let (way, left) = patrol(fight.time * 0.12 + i as f32 * 1.13);
            (way * set.roam, (tick(3.0) + i) % 4, 0.0, left)
        }
    };
    Some((pos2(MIDDLE + x, set.pit - 3.0 * (1 - i) as f32 - lift), frame, left))
}

fn pit(c: &mut Canvas, art: &Art, fight: &Fight) {
    let set = art.set;
    let tint = if fight.impact > 0.0 { INK } else { Color32::WHITE };
    let solid = fight.impact > 0.0;
    let falling = fight.winner().map(|winner| &fight.fighters[1 - winner]).filter(|loser| !loser.gone && loser.lift < 0.0);
    for i in 0..2 {
        if i == 1 {
            if let Some(loser) = falling {
                body(c, art, fight, loser);
            }
            antics::food(c, art, fight);
        }
        if let Some((at, frame, left)) = beast(set, fight, i) {
            c.sprite(&art.beasts, frame, at, left, tint, solid);
        }
    }
    for fx in fight.fx.iter().filter(|fx| fx.lift < -20.0) {
        let at = pos2(MIDDLE + fx.x, set.pit - PIT_DEPTH - fx.lift);
        let frame = (fx.age / fx.life * 6.0) as usize;
        if set.wet {
            c.sprite(&art.beasts, 11, at + vec2(0.0, frame as f32 * 2.0 - 4.0), fx.flip, Color32::WHITE, false);
        } else {
            c.sprite(&art.fx, 24 + frame.min(5), at - vec2(0.0, 32.0), fx.flip, Color32::WHITE, false);
        }
    }
    if !solid {
        let shade = Color32::from_gray(255 - (fight.gloom() * 255.0) as u8);
        for rim in set.rims {
            c.slice(&art.stage, *rim, rim.min, false, shade);
        }
    }
}

pub(super) fn frame_of(pose: Pose, time: f32) -> usize {
    let two = |rate: f32| (time * rate) as usize % 2;
    match pose {
        Pose::Idle => two(2.4),
        Pose::Walk => 2 + two(7.0),
        Pose::Dash => 4,
        Pose::Guard => 5,
        Pose::Raise => 6,
        Pose::Chop => 7,
        Pose::Thrust => 8,
        Pose::Kick => 9,
        Pose::Leap => 10,
        Pose::Roar => 11,
        Pose::Land => 12,
        Pose::HitFace => 13,
        Pose::HitBelly => 14,
        Pose::Dazed => 15 + two(3.0),
        Pose::Thrown => 17,
        Pose::Down => 18,
        Pose::Win => 19,
        Pose::Gone => 0,
    }
}

pub(super) fn body(c: &mut Canvas, art: &Art, fight: &Fight, fighter: &Fighter) {
    let side = usize::from(std::ptr::eq(fighter, &fight.fighters[1]));
    let sheet = &art.fighters[side];
    let ground = art.set.ground;
    let frame = frame_of(fighter.pose, fight.time + side as f32 * 0.21);
    let mut at = pos2(MIDDLE + fighter.x, ground - fighter.lift);
    if art.theme == crate::arena::Theme::Atlantis {
        let direction = if fighter.left { -1.0 } else { 1.0 };
        if matches!(fighter.pose, Pose::Idle | Pose::Walk | Pose::Win) {
            let phase = fight.time * 2.8 + side as f32 * 1.7;
            at.y += (phase.sin() * 4.0).round();
            at.x += direction * (phase.cos() * 2.0).round();
        }
        if matches!(fighter.pose, Pose::Dash | Pose::Thrust | Pose::Kick | Pose::Chop) && fight.impact <= 0.0 {
            let tint = if side == 0 { Color32::from_rgb(113, 250, 255) } else { Color32::from_rgb(34, 9, 66) };
            for i in 0..18 {
                let age = (fight.time * 3.0 + scatter(i)).fract();
                let x = at.x - direction * (25.0 + age * 42.0);
                let y = at.y - 36.0 + (scatter(i + 20) - 0.5) * (10.0 + age * 32.0);
                let size = if side == 0 { 2.0 } else { 6.0 };
                c.fill(x.round(), y.round(), size + 2.0, size, tint.gamma_multiply(1.0 - age));
            }
        }
    }
    if fight.impact > 0.0 {
        if fighter.pose != Pose::Gone {
            c.sprite(sheet, frame, at, fighter.left, INK, true);
        }
        return;
    }
    for ghost in &fighter.ghosts {
        let fade = 1.0 - ghost.age / 0.22;
        let frame = frame_of(ghost.pose, fight.time);
        let at = pos2(MIDDLE + ghost.x, ground - ghost.lift);
        c.sprite(sheet, frame, at, ghost.left, TEAM[side][0].gamma_multiply(0.5 * fade), true);
    }
    if fighter.pose == Pose::Gone {
        return;
    }
    if fighter.aura > 0.0 {
        anime::flame(c, sheet, frame, at, fighter, side, fight.time);
        let pulse = if (fight.time * 16.0) as usize % 2 == 0 { TEAM[side][0] } else { CREAM };
        for ring in [2.0, 1.0] {
            let color = if ring > 1.0 { TEAM[side][1].gamma_multiply(0.8) } else { pulse };
            for step in [vec2(ring, 0.0), vec2(-ring, 0.0), vec2(0.0, ring), vec2(0.0, -ring)] {
                c.sprite(sheet, frame, at + step, fighter.left, color, true);
            }
        }
    }
    let scale = vec2(1.0 - 0.55 * fighter.squash + 0.45 * fighter.smear, 1.0 + fighter.squash - 0.14 * fighter.smear);
    if (scale - vec2(1.0, 1.0)).length() < 0.03 {
        c.sprite(sheet, frame, at, fighter.left, Color32::WHITE, false);
    } else {
        c.warped(sheet, frame, at, fighter.left, Color32::WHITE, false, scale);
    }
    if fighter.struck > 0.35 {
        c.warped(sheet, frame, at, fighter.left, Color32::from_white_alpha(230), true, scale);
    }
    if fighter.pose == Pose::Dazed {
        anime::dizzy(c, at, fight.time);
    }
}

fn duel(c: &mut Canvas, art: &Art, fight: &Fight) {
    let ground = art.set.ground;
    if fight.impact <= 0.0 {
        for fighter in fight.fighters.iter().filter(|fighter| !fighter.gone && fighter.lift >= 0.0 && fighter.pose != Pose::Gone) {
            // Smaller the higher the fighter is.
            let wide = (15.0 - fighter.lift * 0.08).max(5.0).round();
            let shadow = Color32::from_black_alpha(84);
            let x = MIDDLE + fighter.x;
            c.fill(x - wide + 3.0, ground - 2.0, 2.0 * wide - 6.0, 1.0, shadow);
            c.fill(x - wide, ground - 1.0, 2.0 * wide, 2.0, shadow);
            c.fill(x - wide + 3.0, ground + 1.0, 2.0 * wide - 6.0, 1.0, shadow);
        }
    }
    for (side, fighter) in fight.fighters.iter().enumerate() {
        if fighter.aura > 0.0 && fight.impact <= 0.0 {
            let x = MIDDLE + fighter.x;
            for i in 0..12_u32 {
                let n = i + side as u32 * 40;
                let rise = (fight.time * (1.4 + scatter(n)) + scatter(n + 9)).fract();
                let color = TEAM[side][usize::from(i % 3 == 0)].gamma_multiply(1.0 - rise);
                c.fill(x - 24.0 + 48.0 * scatter(n + 3), ground - rise * 70.0, 1.0, 4.0 + 4.0 * scatter(n + 5), color);
            }
        }
    }
    if let Some(side) = fight.spirit()
        && fight.impact <= 0.0
    {
        anime::spirit(c, art, fight, side);
    }
    // Whoever strikes stands in front.
    let strikes = |fighter: &Fighter| matches!(fighter.pose, Pose::Chop | Pose::Thrust | Pose::Kick | Pose::Leap);
    let order = if strikes(&fight.fighters[0]) { [1, 0] } else { [0, 1] };
    for side in order {
        let fighter = &fight.fighters[side];
        if !fighter.gone && fighter.lift >= 0.0 {
            body(c, art, fight, fighter);
        }
    }
}

fn effects(c: &mut Canvas, art: &Art, fight: &Fight) {
    let ground = art.set.ground;
    let solid = fight.impact > 0.0;
    let tint = if solid { INK } else { Color32::WHITE };
    for fx in fight.fx.iter().filter(|fx| fx.lift >= -20.0) {
        let (row, standing) = match fx.burst {
            Burst::Slash => (0, false),
            Burst::Spark => (1, false),
            Burst::Bolt => (2, true),
            Burst::Fire => (3, true),
            Burst::Dust => (4, true),
        };
        let frame = row * 6 + ((fx.age / fx.life * 6.0) as usize).min(5);
        let feet = if standing { 35.0 } else { 0.0 };
        let at = pos2(MIDDLE + fx.x, ground - fx.lift - feet);
        if fx.burst == Burst::Bolt && fx.age < fx.life * 0.7 {
            // The sheet has the foot of the bolt. The rest comes down from the sky.
            let wobble = scatter((fight.time * 30.0) as u32) * 4.0 - 2.0;
            c.fill(MIDDLE + fx.x - 5.0 + wobble, 0.0, 10.0, at.y - 30.0, Color32::from_rgb(40, 110, 255).gamma_multiply(0.6));
            c.fill(MIDDLE + fx.x - 2.0 + wobble, 0.0, 5.0, at.y - 30.0, Color32::from_rgb(230, 250, 255));
        }
        c.sprite(&art.fx, frame, at, fx.flip, tint, solid);
        if fx.size >= 1.2 && !standing {
            c.sprite(&art.fx, frame, at + vec2(if fx.flip { -9.0 } else { 9.0 }, -7.0), !fx.flip, tint, solid);
        }
    }
    for mote in &fight.motes {
        let left = 1.0 - mote.age / mote.life;
        let at = pos2(MIDDLE + mote.x, ground - mote.lift);
        match mote.kind {
            MoteKind::Spark => {
                let color = if left > 0.6 { CREAM } else if left > 0.3 { GOLD } else { Color32::from_rgb(220, 90, 30) };
                let size = if mote.seed > 0.6 { 2.0 } else { 1.0 };
                c.fill(at.x, at.y, size, size, color);
            }
            MoteKind::Rock => {
                let size = 2.0 + (mote.seed * 3.0).floor();
                c.fill(at.x, at.y - size, size, size, Color32::from_rgb(58, 42, 48));
                c.fill(at.x, at.y - size, size - 1.0, size - 1.0, Color32::from_rgb(148, 118, 104));
            }
            MoteKind::Heal => {
                let color = Color32::from_rgb(130, 255, 150).gamma_multiply(left);
                c.fill(at.x - 1.0, at.y, 3.0, 1.0, color);
                c.fill(at.x, at.y - 1.0, 1.0, 3.0, color);
            }
            MoteKind::Petal => {
                let colors = [GOLD, Color32::from_rgb(214, 48, 64), CREAM, Color32::from_rgb(255, 150, 60)];
                let color = colors[(mote.seed * 4.0) as usize % 4];
                let turned = (mote.age * 6.0 + mote.seed * 9.0).sin() > 0.0;
                let (w, h) = if turned { (2.0, 1.0) } else { (1.0, 2.0) };
                c.fill(at.x, at.y, w, h, color);
            }
            MoteKind::Heart => antics::heart(c, at),
            MoteKind::Note => antics::note(c, at),
            MoteKind::Coin => antics::coin(c, at, mote.age * 9.0 + mote.seed * 6.0),
            MoteKind::Juice => {
                let size = 2.0 + (mote.seed * 2.0).floor();
                c.fill(at.x, at.y, size, size, Color32::from_rgb(214, 44, 40));
            }
        }
    }
    for number in &fight.numbers {
        let hop = |t: f32, from: f32, to: f32, high: f32| {
            let way = ((t - from) / (to - from)).clamp(0.0, 1.0);
            4.0 * high * way * (1.0 - way)
        };
        let lift = number.lift + hop(number.age, 0.0, 0.3, 16.0) + hop(number.age, 0.3, 0.48, 6.0);
        let (zoom, color) = match number.kind {
            NumberKind::Heavy => (2.0, GOLD),
            NumberKind::Hit => (2.0, CREAM),
            NumberKind::Blocked => (1.0, Color32::from_rgb(190, 200, 220)),
            NumberKind::Heal => (2.0, Color32::from_rgb(130, 255, 150)),
        };
        if number.age < 0.9 || (number.age * 20.0) as usize % 2 == 0 {
            let x = MIDDLE + number.x - text_width(&number.text) * zoom * 0.5;
            c.outlined(&art.font, pos2(x, ground - lift - 7.0 * zoom), zoom, &number.text, color, INK);
        }
    }
}

fn windows(c: &mut Canvas, art: &Art, fight: &Fight, view: View, cards: &[Card; 2]) {
    let width = hud_width(view);
    let y = view.bottom() - HUD_HEIGHT - EDGE;
    for (side, card) in cards.iter().enumerate() {
        let fighter = &fight.fighters[side];
        let x = if side == 0 { view.left + EDGE } else { view.right() - EDGE - width };
        c.window(Rect::from_min_size(pos2(x, y), vec2(width, HUD_HEIGHT)));
        let roomy = width >= 112.0;
        let mut text_x = x + 7.0;
        if roomy {
            let face = pos2(if side == 0 { x + 7.0 } else { x + width - 41.0 }, y + 8.0);
            c.fill(face.x - 1.0, face.y - 1.0, 36.0, 36.0, INK);
            let tint = if fighter.gone { Color32::from_gray(90) } else { Color32::WHITE };
            c.slice(&art.faces, art.faces.part(side), face, side == 1, tint);
            if side == 0 {
                text_x += 38.0;
            }
        }
        let room = width - 14.0 - if roomy { 38.0 } else { 0.0 };
        shadowed(c, &art.font, pos2(text_x, y + 7.0), &fitted(&card.name, room), TEAM[side][0]);
        shadowed(c, &art.font, pos2(text_x, y + 17.0), &fitted(&card.status, room), Color32::from_rgb(200, 204, 232));
        let mut gauge = |y: f32, label: &str, share: f32, number: i32, color: Color32, [light, dark]: [Color32; 2]| {
            let number = number.to_string();
            shadowed(c, &art.font, pos2(text_x, y), label, GOLD);
            shadowed(c, &art.font, pos2(text_x + room - text_width(&number), y), &number, color);
            c.bar(text_x + 15.0, y + 2.0, room - 35.0, share, light, dark);
        };
        let (color, bar) = if fighter.hp < MAX_HP / 4 {
            (Color32::from_rgb(255, 150, 110), [Color32::from_rgb(255, 170, 120), Color32::from_rgb(214, 60, 40)])
        } else {
            (CREAM, [Color32::from_rgb(170, 255, 150), Color32::from_rgb(60, 190, 80)])
        };
        gauge(y + 27.0, "HP", fighter.shown_hp / MAX_HP as f32, fighter.shown_hp.round() as i32, color, bar);
        // Whoever lost has no strength left.
        let strength = if fighter.gone { 0.0 } else { fighter.gauge };
        let blinks = strength >= 1.0 && !fight.is_over() && (fight.time * 8.0) as usize % 2 == 0;
        let bar = if blinks { [CREAM, GOLD] } else { [Color32::from_rgb(255, 232, 140), Color32::from_rgb(224, 160, 40)] };
        gauge(y + 37.0, "MP", strength, (strength * 100.0) as i32, CREAM, bar);
    }
}

/// The windows leave the pit free.
fn hud_width(view: View) -> f32 {
    HUD_WIDTH.min(view.width * 0.5 - 76.0).max(68.0).floor()
}

fn shadowed(c: &mut Canvas, font: &TextureHandle, at: Pos2, text: &str, color: Color32) {
    c.text(font, at.x + 1.0, at.y + 1.0, 1.0, text, INK);
    c.text(font, at.x, at.y, 1.0, text, color);
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Side {
    Top,
    Bottom,
}

/// The window for everything the picture announces, of which the first `shown` letters are there.
pub(super) fn caption(c: &mut Canvas, art: &Art, view: View, side: Side, room: f32, text: &str, shown: usize) {
    const PAD: f32 = 12.0;
    let room = room.max(24.0);
    let text = fitted(text, (room - 2.0 * PAD).max(0.0));
    let width = (text_width(&text) + 2.0 * PAD).clamp(110.0_f32.min(room), room);
    let y = if side == Side::Top { view.top + EDGE } else { view.bottom() - EDGE - CAPTION_HEIGHT };
    c.window(Rect::from_min_size(pos2((MIDDLE - width * 0.5).round(), y), vec2(width, CAPTION_HEIGHT)));
    let left = (MIDDLE - text_width(&text) * 0.5).round();
    let shown: String = text.chars().take(shown).collect();
    shadowed(c, &art.font, pos2(left, y + 7.0), &shown, CREAM);
}

/// How the picture names the winner.
fn wins(card: &Card) -> String {
    format!("{} wins!", card.name)
}

/// Streaks that rush across `area`, to the right for a positive `dir`.
pub(super) fn rush(c: &mut Canvas, area: Rect, time: f32, dir: f32, color: Color32) {
    let count = (area.height() / 5.0) as u32;
    for i in 0..count {
        let speed = 1.2 + 2.2 * scatter(i * 3 + 1);
        let long = 30.0 + 90.0 * scatter(i * 3 + 2);
        let way = (time * speed + scatter(i * 3)).fract();
        let way = if dir > 0.0 { way } else { 1.0 - way };
        let x = area.left() - long + (area.width() + long) * way;
        let y = area.top() + (i as f32 + 0.5) * 5.0;
        let from = x.max(area.left());
        let to = (x + long).min(area.right());
        if to > from {
            c.fill(from, y, to - from, 1.0 + (i % 3 == 0) as u8 as f32, color);
        }
    }
}

/// Slides in at once, rests, and leaves at once: 0 is away, 1 is in place.
fn slide(way: f32, inwards: f32, outwards: f32) -> f32 {
    let into = (way / inwards).clamp(0.0, 1.0);
    let out = ((1.0 - way) / outwards).clamp(0.0, 1.0);
    (1.0 - (1.0 - into).powi(3)).min(1.0 - (1.0 - out).powi(3))
}

fn face_off(c: &mut Canvas, art: &Art, view: View, way: f32, cards: &[Card; 2], time: f32) {
    let there = slide(way, 0.16, 0.1);
    let half = (view.width * 0.5 * there).round();
    let (top, height) = (view.top, view.height);
    for side in 0..2 {
        let left = if side == 0 { view.left } else { view.right() - half };
        let area = Rect::from_min_size(pos2(left, top), vec2(half, height));
        c.fill(area.left(), top, half, height, TEAM[side][1].lerp_to_gamma(INK, 0.35));
        rush(c, area, time, [1.0, -1.0][side], TEAM[side][0].gamma_multiply(0.35));
        let inner = if side == 0 { area.right() } else { area.left() };
        let dir = [-1.0, 1.0][side];
        let drift = way * 10.0;
        let size = 128.0;
        let x = inner + dir * (78.0 + drift) - size * 0.5;
        let y = top + ((height - size) * 0.5 - 12.0).round();
        c.fill(x - 3.0, y - 3.0, size + 6.0, size + 6.0, INK);
        c.fill(x - 2.0, y - 2.0, size + 4.0, size + 4.0, GOLD);
        c.fill(x - 1.0, y - 1.0, size + 2.0, size + 2.0, INK);
        c.slice(&art.busts, art.busts.part(side), pos2(x, y), side == 1, Color32::WHITE);
        let name = fitted(&cards[side].name, 74.0);
        let at = pos2(x + size * 0.5 - text_width(&name), y + size + 8.0);
        c.outlined(&art.font, at, 2.0, &name, CREAM, INK);
    }
    if there >= 1.0 {
        c.fill(MIDDLE - 1.0, top, 2.0, height, CREAM);
    }
}

/// Pre-strike portrait cut-in across stage.
fn cut_in(c: &mut Canvas, art: &Art, view: View, side: usize, way: f32, time: f32) {
    const HEIGHT: f32 = 78.0;
    let there = slide(way, 0.16, 0.14);
    let high = (HEIGHT * there).round();
    let y = view.top + 20.0 + ((HEIGHT - high) * 0.5).round();
    let area = Rect::from_min_size(pos2(view.left, y), vec2(view.width, high));
    c.fill(view.left, y - 2.0, view.width, high + 4.0, INK);
    c.fill(view.left, y - 1.0, view.width, high + 2.0, CREAM);
    c.fill(view.left, y, view.width, high, TEAM[side][1].lerp_to_gamma(INK, 0.3));
    rush(c, area, time, [1.0, -1.0][side], TEAM[side][0].gamma_multiply(0.6));
    let dir = [1.0, -1.0][side];
    let x = MIDDLE - dir * (90.0 - 60.0 * there) + dir * way * 14.0 - 64.0;
    let frame = side as f32;
    // The eyes are in the upper half of the portrait.
    let part = Rect::from_min_size(pos2(frame * 128.0, 18.0 + ((HEIGHT - high) * 0.5).round()), vec2(128.0, high));
    c.slice(&art.busts, part, pos2(x, y), side == 1, Color32::WHITE);
}

/// The judge close up before rushing lines. Returns how far it has come into the picture, 0 to 1,
/// and where its feet are.
pub(super) fn judge(c: &mut Canvas, art: &Art, view: View, (since, left): (f32, f32), time: f32, color: Color32, frame: usize) -> (f32, Pos2) {
    let there = (since / 0.3).min(left / 0.2).clamp(0.0, 1.0);
    let there = 1.0 - (1.0 - there).powi(3);
    shade(c, view, INK.gamma_multiply(0.82 * there));
    let whole = Rect::from_min_size(pos2(view.left, view.top), vec2(view.width, view.height));
    rush(c, whole, time, 1.0, color.gamma_multiply(0.45 * there));
    let foot = pos2(MIDDLE, view.bottom() + 14.0 + (1.0 - there) * 200.0);
    c.sprite(&art.judge, frame, foot, false, Color32::WHITE, false);
    (there, foot)
}

fn verdict(c: &mut Canvas, art: &Art, view: View, (since, left, turned): (f32, f32, bool), fight: &Fight, cards: &[Card; 2]) {
    let (color, frame) = match (turned, fight.thumb()) {
        (true, Thumb::Up) => (Color32::from_rgb(90, 200, 120), 3),
        (true, _) => (Color32::from_rgb(214, 40, 40), 2),
        _ => (Color32::from_rgb(120, 100, 180), 1),
    };
    let (there, _) = judge(c, art, view, (since, left), fight.time, color, frame);
    let text = match (turned, fight.sentence()) {
        (false, _) => "The judge has seen enough…".to_owned(),
        (true, Some(winner)) => wins(&cards[winner]),
        (true, None) => SPARED.to_owned(),
    };
    if there >= 1.0 {
        // Letter by letter, as such windows do.
        let shown = ((since - if turned { fight.thumb_time() } else { 0.3 }) * 45.0) as usize;
        caption(c, art, view, Side::Bottom, view.width - 40.0, &text, shown);
    }
}

fn lettering(c: &mut Canvas, art: &Art, view: View, fight: &Fight, banner: Banner, since: f32, cards: &[Card; 2]) {
    let middle = view.top + view.height * 0.5;
    let y = match banner {
        Banner::Versus => middle + 28.0,
        Banner::Fight | Banner::Finish => middle - 44.0,
        Banner::Pit | Banner::Victory | Banner::Spared | Banner::NoContest => view.top + 34.0,
    };
    // It slams onto the picture from the front.
    let zoom = if fight.time == 0.0 || since > 0.10 { 1.0 } else if since > 0.05 { 2.0 } else { 3.0 };
    match art.lettering(banner).filter(|part| part.width() <= view.width) {
        Some(part) => {
            let size = part.size() * zoom;
            let bob = if zoom == 1.0 { ((since * 3.0).sin() * 1.4).round() } else { 0.0 };
            let at = pos2(MIDDLE, y + bob) - size * 0.5;
            let rect = Rect::from_min_size(pos2(at.x.round(), at.y.round()), size);
            c.image(art.letters.texture.id(), rect, art.letters.part_uv(part), Color32::WHITE);
        }
        None => {
            let text = match banner {
                Banner::Versus => "VS",
                Banner::Fight => "FIGHT!",
                Banner::Finish => "FINISH HIM!",
                Banner::Pit => art.set.cry,
                Banner::Victory => "VICTORY",
                Banner::Spared => "SPARED",
                Banner::NoContest => "NO CONTEST",
            };
            let zoom = 3.0;
            let at = pos2(MIDDLE - text_width(text) * zoom * 0.5, y - LETTER_HEIGHT * zoom * 0.5);
            c.outlined(&art.font, at, zoom, text, GOLD, INK);
        }
    }
    let text = match (banner, fight.winner()) {
        (Banner::Victory, Some(winner)) => wins(&cards[winner]),
        (Banner::Spared, _) => SPARED.to_owned(),
        _ => return,
    };
    if since > 0.25 {
        // Between the windows of the fighters.
        let room = view.width - 2.0 * (hud_width(view) + 2.0 * EDGE);
        caption(c, art, view, Side::Bottom, room, &text, usize::MAX);
    }
}
