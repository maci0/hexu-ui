//! The jokes of the stage before a round: what can be clicked, and the small things they need.

use super::art::{Art, Set};
use super::canvas::{Canvas, text_width};
use super::stage::{CREAM, GOLD, INK, MIDDLE, Side, TEAM, View, beast, caption, judge, scatter, shade};
use crate::arena::fight::{Fight, Letters, PIT_DEPTH, Pose, Prop, Speaker, WISH};
use egui::{Color32, Pos2, Rect, Vec2, pos2, vec2};

const DUCK: &[&str] = &[
    "......kkkk...",
    ".....kyyyyk..",
    ".....kywkyk..",
    ".....kyykyooo",
    "k....kyyyyoo.",
    "kyk..kyyyyk..",
    "kyykkyyyyyyk.",
    "kyyyyyddyyyk.",
    ".kyyyyyddyyk.",
    "..kddyyyydk..",
    "...kkkkkkk...",
];
const PIZZA: &[&str] = &[
    "bbbbbbbbbbbbb",
    "bBBBBBBBBBBBb",
    ".yyyyyyyyyyy.",
    ".yyrryyyyyyy.",
    "..yrryyrryy..",
    "..yyyyyrryy..",
    "...yygyyyy...",
    "...yyyyyyy...",
    "....yrryy....",
    "....yrryy....",
    ".....yyy.....",
    "......y......",
];
const TOMATO: &[&str] = &["..gg..", ".rggr.", "rwrrrr", "rrrrrr", "rrrrrd", ".rrdd."];
const HEART: &[&str] = &[".kk.kk.", "kpwkppk", "kwpppPk", "kppppPk", ".kppPk.", "..kPk..", "...k..."];
const NOTE: &[&str] = &["..www", "..w.w", "..w.w", "www.w", "wwwww", ".w.ww"];
const SHADES: &[&str] = &["yyyyyyyyy", "ykskdkskd", "ykkkdkkkd", ".dd...dd."];
const LARGE_SHADES: &[&str] = &[
    "kkkkkkkkkkkkkkkkkkkkkkk",
    "kkwwkwkkkkkkkwwkwkkkkkk",
    ".kwkwkkkkk.kkwkwkkkkkk.",
    ".kkwkkkkk...kkwkkkkkk..",
    "..kkkkkk.....kkkkkkk...",
    "...kkkk.......kkkkk....",
];
const CHUTE: &[&str] = &[
    "..........kkkkkkkk..........",
    "......kkkkrrrwwrrrkkkk......",
    "....kkrrrwwrrwwrrwwrrrkk....",
    "...krrrrwwrrrwwrrrwwrrrrk...",
    "..krrrrwwrrrrwwrrrrwwrrrrk..",
    ".krrrrwwrrrrrwwrrrrrwwrrrrk.",
    ".krrrrwwrrrrrwwrrrrrwwrrrrk.",
    "krrrrwwrrrrrrwwrrrrrrwwrrrrk",
    "kkkkkkkkkkkkkkkkkkkkkkkkkkkk",
];

fn paint_of(c: u8) -> Option<Color32> {
    Some(match c {
        b'k' => INK,
        b'w' => Color32::from_rgb(255, 252, 240),
        b'y' => Color32::from_rgb(255, 214, 64),
        b'd' => Color32::from_rgb(224, 160, 32),
        b'o' => Color32::from_rgb(255, 128, 40),
        b's' => Color32::from_rgb(120, 170, 220),
        b'r' => Color32::from_rgb(222, 52, 48),
        b'g' => Color32::from_rgb(76, 168, 72),
        b'b' => Color32::from_rgb(150, 84, 40),
        b'B' => Color32::from_rgb(214, 148, 80),
        b'p' => Color32::from_rgb(255, 104, 146),
        b'P' => Color32::from_rgb(206, 52, 108),
        _ => return None,
    })
}

/// Small sprite anchored at bottom center `at`.
fn pixels(c: &mut Canvas, rows: &[&str], at: Pos2, flip: bool) {
    let wide = rows[0].len();
    let corner = pos2((at.x - wide as f32 * 0.5).round(), at.y.round() - rows.len() as f32);
    for (y, row) in rows.iter().enumerate() {
        let row = row.as_bytes();
        let mut x = 0;
        while x < wide {
            let long = row[x..].iter().take_while(|dot| **dot == row[x]).count();
            if let Some(color) = paint_of(row[x]) {
                let left = if flip { wide - x - long } else { x };
                c.fill(corner.x + left as f32, corner.y + y as f32, long as f32, 1.0, color);
            }
            x += long;
        }
    }
}

pub fn heart(c: &mut Canvas, at: Pos2) {
    pixels(c, HEART, at, false);
}

pub fn note(c: &mut Canvas, at: Pos2) {
    for by in [vec2(-1.0, 0.0), vec2(1.0, 0.0), vec2(0.0, 1.0), vec2(0.0, -1.0)] {
        c.fill(at.x + by.x - 2.5, at.y + by.y - 6.0, 5.0, 6.0, INK.gamma_multiply(0.35));
    }
    pixels(c, NOTE, at, false);
}

/// A coin that turns around itself.
pub fn coin(c: &mut Canvas, at: Pos2, turn: f32) {
    let half = (turn.cos().abs() * 3.0).round();
    c.fill(at.x - half - 1.0, at.y - 6.0, 2.0 * half + 2.0, 6.0, INK);
    c.fill(at.x - half, at.y - 7.0, 2.0 * half, 8.0, INK);
    if half > 0.0 {
        c.fill(at.x - half, at.y - 6.0, 2.0 * half, 6.0, GOLD);
        c.fill(at.x - half, at.y - 6.0, 1.0, 6.0, CREAM);
    } else {
        c.fill(at.x - 0.5, at.y - 6.0, 1.0, 6.0, GOLD);
    }
}

/// Resting center of large title letters.
pub fn letters_at(set: &Set) -> Pos2 {
    pos2(MIDDLE, set.ground - 22.0)
}

fn duck_at(set: &Set, x: f32, lift: f32, high: f32) -> Pos2 {
    pos2(MIDDLE + x, set.ground - lift - high)
}

fn pit_area(set: &Set) -> Rect {
    let half = set.roam + 46.0;
    Rect::from_min_max(pos2(MIDDLE - half, set.ground + 20.0), pos2(MIDDLE + half, set.pit + 4.0))
}

/// What is at a place of the stage, and the picture as the fighters see it: `x` and `lift`.
pub fn prop_at(art: &Art, fight: &Fight, at: Pos2) -> Option<(Prop, f32, f32)> {
    let set = art.set;
    let (x, lift) = (at.x - MIDDLE, set.ground - at.y);
    let prop = find(art, fight, at)?;
    // What a disc drops comes from its middle.
    let from = if let Prop::Disc(side) = prop { set.discs[side] } else { return Some((prop, x, lift)) };
    Some((prop, from.x - MIDDLE, set.ground - from.y))
}

fn find(art: &Art, fight: &Fight, at: Pos2) -> Option<Prop> {
    if fight.approval().is_some() {
        return None;
    }
    let set = art.set;
    let box_at = |foot: Pos2, half: f32, high: f32| Rect::from_min_max(foot - vec2(half, high), foot + vec2(half, 2.0));
    // The nearest duck is the last one painted.
    for duck in fight.antics().ducks.iter().rev() {
        // Bouncing duck hit-tests at its resting spot.
        let rest = if duck.high < 60.0 { duck.high } else { 0.0 };
        let foot = duck_at(set, duck.x, duck.lift, duck.high - rest);
        if box_at(foot, 8.0, 13.0 + rest).contains(at) {
            return Some(Prop::Duck(duck.number));
        }
    }
    for (side, fighter) in fight.fighters.iter().enumerate() {
        let foot = pos2(MIDDLE + fighter.x, set.ground - fighter.lift);
        let bounds = if art.theme == crate::arena::Theme::Atlantis {
            let offset = if fighter.left { 10.0 } else { -10.0 };
            Rect::from_center_size(foot + vec2(offset, -36.0), vec2(82.0, 48.0))
        } else {
            box_at(foot, 18.0, 62.0)
        };
        if fighter.pose != Pose::Gone && bounds.contains(at) {
            return Some(Prop::Fighter(side));
        }
    }
    if matches!(fight.letters(), Letters::Here(_))
        && let Some(part) = art.lettering(crate::arena::fight::Banner::Versus)
        && Rect::from_center_size(letters_at(set), part.size() - vec2(6.0, 8.0)).contains(at)
    {
        return Some(Prop::Versus);
    }
    if pit_area(set).contains(at) {
        // The one that is closer.
        let gap = |i: usize| beast(set, fight, i).map_or(f32::INFINITY, |(place, ..)| (place.x - at.x).abs());
        return Some(Prop::Beast(usize::from(gap(1) < gap(0))));
    }
    if box_at(set.throne, 17.0, 45.0).contains(at) {
        return Some(Prop::Judge);
    }
    let near = |place: Pos2, reach: f32| (place - at).length() <= reach;
    if set.flames.iter().any(|flame| flame.expand(4.0).contains(at)) || set.lamps.iter().any(|(lamp, _)| near(*lamp, 8.0)) {
        return Some(Prop::Lamp);
    }
    if let Some(side) = (0..2).find(|side| near(set.discs[*side], set.disc + 5.0)) {
        return Some(Prop::Disc(side));
    }
    if set.crowd.iter().any(|area| area.contains(at)) {
        return Some(Prop::Crowd);
    }
    if at.y < 34.0 {
        return Some(Prop::Sky);
    }
    // The walls and the edge of the pit do nothing.
    let edge = pit_area(set).expand2(vec2(28.0, 12.0));
    (at.y > set.ground - 26.0 && !edge.contains(at)).then_some(Prop::Floor)
}

/// Whether the pointer shows that `prop` can be clicked. The rest is left to be found.
pub fn beckons(prop: Prop) -> bool {
    !matches!(prop, Prop::Sky | Prop::Floor)
}

/// Falling pit objects (painted between beasts).
pub fn food(c: &mut Canvas, art: &Art, fight: &Fight) {
    let bottom = art.set.ground + PIT_DEPTH - 14.0;
    if let Letters::Falling(way) = fight.letters()
        && let Some(part) = art.lettering(crate::arena::fight::Banner::Versus)
    {
        let from = letters_at(art.set);
        let y = from.y + (bottom - from.y) * way * way;
        c.stretched(&art.letters, part, pos2(from.x, y), Vec2::splat(1.0 - 0.45 * way));
    }
    if let Some(way) = fight.treat() {
        let y = -20.0 + (bottom + 20.0) * way;
        pixels(c, PIZZA, pos2(MIDDLE + (way * 9.0).sin() * 5.0, y), (way * 6.0) as u32 % 2 == 1);
    }
}

/// Large letters except while falling into the pit.
pub fn letters(c: &mut Canvas, art: &Art, fight: &Fight, part: Rect, bob: f32) {
    let place = letters_at(art.set);
    let (at, scale) = match fight.letters() {
        // They slam onto the picture from the front.
        Letters::Here(_) if fight.time > 0.0 && fight.time <= 0.10 => (place, Vec2::splat(if fight.time > 0.05 { 2.0 } else { 3.0 })),
        Letters::Here(wobble) => (place + vec2(0.0, bob), vec2(1.0 + wobble, 1.0 - wobble)),
        Letters::Raised(way) => (place - vec2(0.0, 220.0 * way), vec2(1.0 - 0.2 * way, 1.0 + 0.3 * way)),
        Letters::Back(way) => {
            let up = (PIT_DEPTH - 6.0) * (1.0 - way) - 150.0 * way * (1.0 - way);
            (place + vec2(0.0, up), Vec2::splat(0.5 + 0.5 * way))
        }
        Letters::Falling(_) | Letters::Eaten => return,
    };
    c.stretched(&art.letters, part, at, scale);
}

/// The ducks behind the fighters, or those in front of them.
pub fn ducks(c: &mut Canvas, art: &Art, fight: &Fight, front: bool) {
    let mut flock: Vec<_> = fight.antics().ducks.iter().filter(|duck| (duck.lift < 0.0) == front).collect();
    flock.sort_by(|a, b| b.lift.total_cmp(&a.lift));
    for duck in flock {
        let foot = duck_at(art.set, duck.x, duck.lift, 0.0);
        let half = (6.0 - duck.high * 0.03).max(2.0).round();
        c.fill(foot.x - half, foot.y - 1.0, 2.0 * half, 2.0, Color32::from_black_alpha(84));
        pixels(c, DUCK, foot - vec2(0.0, duck.high), duck.left);
    }
}

/// What is in the air or runs about in front of the fighters.
pub fn props(c: &mut Canvas, art: &Art, fight: &Fight) {
    let set = art.set;
    for (side, fighter) in fight.fighters.iter().enumerate() {
        if fight.floats(side) {
            let hand = pos2(MIDDLE + fighter.x, set.ground - fighter.lift - 58.0);
            for aside in [-13.0, -5.0, 5.0, 13.0] {
                c.line(hand, hand + vec2(aside, -24.0), 1.0, CREAM.gamma_multiply(0.8));
            }
            pixels(c, CHUTE, hand - vec2(0.0, 24.0), false);
        }
    }
    if let Some(beast) = fight.runaway() {
        let tick = (fight.time * 14.0) as usize;
        let frame = if beast.leaps { 5 } else { tick % 4 };
        let at = pos2(MIDDLE + beast.x, set.ground - beast.lift);
        c.sprite(&art.beasts, frame, at, beast.left, Color32::WHITE, false);
    }
    if let Some((x, lift)) = fight.tomato() {
        pixels(c, TOMATO, pos2(MIDDLE + x, set.ground - lift + 3.0), (fight.time * 12.0) as u32 % 2 == 0);
    }
    if let Some(((x, lift), age)) = fight.wish() {
        let way = age / WISH;
        let dir = if x > 0.0 { -1.0 } else { 1.0 };
        let head = pos2(MIDDLE + x + dir * 130.0 * way, set.ground - lift + 26.0 * way);
        let tail = head - vec2(dir * 42.0, 9.0) * (way * 4.0).min(1.0);
        let left = 1.0 - way * way;
        c.line(tail, head, 1.0, GOLD.gamma_multiply(0.5 * left));
        c.line(head + (tail - head) * 0.4, head, 2.0, CREAM.gamma_multiply(left));
        c.fill(head.x - 3.0, head.y - 0.5, 7.0, 1.0, CREAM.gamma_multiply(left));
        c.fill(head.x, head.y - 3.5, 1.0, 7.0, CREAM.gamma_multiply(left));
    }
}

/// The sunglasses come down onto the nose of the judge.
pub fn shades(c: &mut Canvas, art: &Art, fight: &Fight) {
    if let Some(way) = fight.shades() {
        let eyes = art.set.throne - vec2(0.0, art.set.eyes);
        pixels(c, SHADES, eyes + vec2(0.0, 1.0 - 60.0 * (1.0 - way)), false);
    }
}

/// Over everything else: the dark, the party and what they say.
pub fn overlay(c: &mut Canvas, art: &Art, fight: &Fight, view: View) {
    let dark = fight.darkness();
    if dark > 0.0 {
        shade(c, view, Color32::from_black_alpha((244.0 * dark) as u8));
    }
    if dark > 0.9 {
        eyes(c, art, fight);
    }
    if let Some(t) = fight.party() {
        party(c, art, view, t);
    }
    if let Some((since, left)) = fight.approval() {
        return approve(c, art, view, fight.time, since, left);
    }
    // Keep secret-banner area clear.
    let taken = if fight.technique().is_some() { 23.0 } else { 0.0 };
    let talk = View { top: view.top + taken, height: view.height - taken, ..view };
    for bubble in &fight.antics().bubbles {
        if let Some(at) = mouth(art, fight, bubble.from) {
            balloon(c, art, talk, at, bubble.text);
        }
    }
}

/// The judge close up, and cool.
fn approve(c: &mut Canvas, art: &Art, view: View, time: f32, since: f32, left: f32) {
    let (there, foot) = judge(c, art, view, (since, left), time, Color32::from_rgb(90, 200, 120), 3);
    if there < 1.0 && since < 1.0 {
        return;
    }
    let nose = foot - art.judge.anchor + art.set.gaze.to_vec2() + vec2(0.0, 4.0);
    // Slowly, as it has to be.
    let way = ((since - 0.6) / 0.9).clamp(0.0, 1.0);
    pixels(c, LARGE_SHADES, nose - vec2(0.0, ((1.0 - way) * 130.0).round()), false);
    if way >= 1.0 {
        let shine = ((since - 1.5) / 0.5).clamp(0.0, 1.0);
        let size = ((shine * std::f32::consts::PI).sin() * 9.0).round();
        let at = nose + vec2(8.0, -5.0);
        for (long, thick, color) in [(size, 3.0, GOLD), (size * 0.8, 1.0, CREAM)] {
            c.fill(at.x - long, at.y - thick * 0.5, 2.0 * long, thick, color);
            c.fill(at.x - thick * 0.5, at.y - long, thick, 2.0 * long, color);
        }
        if there >= 1.0 {
            caption(c, art, view, Side::Bottom, view.width - 40.0, "Looks good to me.", ((since - 1.5) * 30.0) as usize);
        }
    }
}

/// Where the words of someone come from.
fn mouth(art: &Art, fight: &Fight, speaker: Speaker) -> Option<Pos2> {
    let set = art.set;
    Some(match speaker {
        Speaker::Fighter(side) => {
            let fighter = &fight.fighters[side];
            pos2(MIDDLE + fighter.x, set.ground - fighter.lift - 68.0)
        }
        Speaker::Beast(i) => beast(set, fight, i)?.0 - vec2(0.0, if set.wet { 44.0 } else { 56.0 }),
        Speaker::Judge => set.throne - vec2(0.0, 47.0),
        Speaker::Duck(number) => {
            let duck = fight.antics().ducks.iter().find(|duck| duck.number == number)?;
            duck_at(set, duck.x, duck.lift, duck.high) - vec2(0.0, 13.0)
        }
    })
}

fn balloon(c: &mut Canvas, art: &Art, view: View, at: Pos2, text: &str) {
    const HEIGHT: f32 = 13.0;
    const TAIL: f32 = 4.0;
    let width = text_width(text) + 10.0;
    let x = (at.x - width * 0.5).clamp(view.left + 2.0, (view.right() - width - 2.0).max(view.left + 2.0)).round();
    let y = (at.y - HEIGHT - TAIL).clamp(view.top + 2.0, view.bottom() - HEIGHT - TAIL).round();
    let tip = at.x.round().clamp(x + 6.0, x + width - 6.0);
    // Border then fill, both with open corners.
    for (inset, color) in [(-1.0, INK), (0.0, CREAM)] {
        let (w, h) = (width - 2.0 * inset, HEIGHT - 2.0 * inset);
        c.fill(x + inset + 1.0, y + inset, w - 2.0, h, color);
        c.fill(x + inset, y + inset + 1.0, w, h - 2.0, color);
        for row in 0..TAIL as u32 {
            let half = 3.0 - row as f32 - inset;
            c.fill(tip - half, y + HEIGHT + row as f32, 2.0 * half, 1.0, color);
        }
    }
    c.text(&art.font, x + 5.0, y + 3.0, 1.0, text, INK);
}

/// All that is seen in the dark.
fn eyes(c: &mut Canvas, art: &Art, fight: &Fight) {
    let set = art.set;
    let mut pair = |at: Pos2, n: u32, gap: f32, size: f32, color: Color32| {
        // Now and then they blink, each in its own time.
        if scatter((fight.time * 5.0 + scatter(n) * 20.0) as u32 * 13 + n) > 0.09 {
            c.fill(at.x - gap - size, at.y, size, size, color);
            c.fill(at.x + gap, at.y, size, size, color);
        }
    };
    for area in set.crowd {
        let count = (area.width() / 11.0) as u32;
        for i in 0..count {
            let n = i + area.left() as u32;
            let at = pos2(area.left() + (i as f32 + scatter(n)) * 11.0, area.top() + 3.0 + scatter(n + 7) * (area.height() - 8.0));
            pair(at, n, 1.0, 1.0, CREAM.gamma_multiply(0.8));
        }
    }
    for (side, fighter) in fight.fighters.iter().enumerate() {
        let ahead = if fighter.left { -5.0 } else { 5.0 };
        pair(pos2(MIDDLE + fighter.x + ahead, set.ground - 54.0), 900 + side as u32, 2.0, 3.0, CREAM);
    }
    for i in 0..2 {
        if let Some((at, _, left)) = beast(set, fight, i) {
            let ahead = if left { -20.0 } else { 20.0 };
            pair(at + vec2(ahead, if set.wet { -18.0 } else { -36.0 }), 950 + i as u32, 2.0, 3.0, GOLD);
        }
    }
    for duck in &fight.antics().ducks {
        let ahead = if duck.left { -2.0 } else { 2.0 };
        pair(duck_at(set, duck.x + ahead, duck.lift + 8.0, duck.high), 1000 + duck.number, 1.0, 1.0, CREAM);
    }
    pair(set.throne - vec2(0.0, set.eyes), 990, 1.0, 2.0, TEAM[1][0]);
}

/// Mirror ball, colored light, duck row (flicker-free).
fn party(c: &mut Canvas, art: &Art, view: View, t: f32) {
    const LIGHTS: [[f32; 3]; 6] =
        [[1.0, 0.2, 0.4], [1.0, 0.7, 0.1], [0.3, 1.0, 0.3], [0.2, 0.8, 1.0], [0.4, 0.4, 1.0], [1.0, 0.3, 1.0]];
    let set = art.set;
    let there = (t / 0.8).min((12.0 - t) / 0.6).clamp(0.0, 1.0);
    shade(c, view, Color32::from_black_alpha((96.0 * there) as u8));
    let ball = pos2(MIDDLE, view.top - 14.0 + 40.0 * there);
    let floor = set.ground + 14.0;
    for (i, light) in LIGHTS.iter().enumerate() {
        let sweep = (t * 0.8 + i as f32 * std::f32::consts::TAU / 6.0).sin();
        let foot = pos2(MIDDLE + sweep * view.width * 0.44, floor + 8.0 * (t * 0.6 + i as f32).cos());
        let color = |share: f32| {
            let [r, g, b] = light.map(|v| (v * 120.0 * share * there) as u8);
            Color32::from_rgba_premultiplied(r, g, b, 0)
        };
        let rows = ((foot.y - ball.y) / 2.0) as u32;
        for row in 4..rows {
            let way = row as f32 / rows as f32;
            let half = (1.0 + 13.0 * way).round();
            c.fill((ball.x + (foot.x - ball.x) * way - half).round(), ball.y + row as f32 * 2.0, 2.0 * half, 2.0, color(0.5));
        }
        for (half, high, share) in [(20.0, 3.0, 0.7), (14.0, 5.0, 0.7)] {
            c.fill(foot.x - half, foot.y - high * 0.5, 2.0 * half, high, color(share));
        }
    }
    c.fill(ball.x - 0.5, view.top - 12.0, 1.0, ball.y - view.top + 6.0, CREAM);
    c.disc(ball, 11.0, INK);
    c.disc(ball, 10.0, Color32::from_rgb(120, 128, 160));
    for i in 0..60_u32 {
        let (column, row) = ((i % 10) as f32, (i / 10) as f32);
        let at = vec2(column * 2.0 - 9.0, row * 3.0 - 8.0);
        if at.length() < 8.5 {
            // The mirrors turn slowly past the light.
            let shine = 0.5 + 0.5 * (t * 2.0 + column * 0.9 + row * 1.7).sin();
            c.fill(ball.x + at.x, ball.y + at.y, 1.0, 2.0, Color32::WHITE.gamma_multiply(shine));
        }
    }
    let lead = view.left - 20.0 + (t - 1.0) * (view.width + 220.0) / 10.5;
    for i in 0..9_u32 {
        let step = (t * 7.0 + i as f32 * 0.9).sin();
        let at = pos2(lead - i as f32 * 20.0, view.bottom() - 4.0 - (step * 2.0).max(0.0));
        pixels(c, DUCK, at, false);
    }
    let text = "SHIP IT!";
    let zoom = 4.0;
    let at = pos2(MIDDLE - text_width(text) * zoom * 0.5, set.ground + 26.0 + ((t * 4.0).sin() * 3.0).round());
    if there >= 1.0 {
        for by in [vec2(2.0, 2.0), vec2(-2.0, 0.0), vec2(2.0, 0.0), vec2(0.0, -2.0), vec2(0.0, 3.0)] {
            c.text(&art.font, at.x + by.x, at.y + by.y, zoom, text, INK);
        }
        c.outlined(&art.font, at, zoom, text, GOLD, Color32::from_rgb(170, 34, 30));
    }
}
