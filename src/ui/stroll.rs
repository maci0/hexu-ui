//! The agents out for an evening stroll. Running ones walk along the promenade, the others stand or
//! sit where their state puts them, and a click on one opens it. What they do shows in bubbles, and a
//! finished turn sends up rockets.

mod art;
mod life;
mod sea;
mod sky;

use crate::display::relative_time;
use crate::icons::Icon;
use crate::protocol::AgentStatus;
use crate::state::{AppState, TimelineRowKind, tool_label};
use crate::theme::{Palette, ui_font, ui_row};
use crate::ui::question::asked;
use crate::ui::timeline::{tool_row_icon, tool_target};
use crate::ui::widgets::{IconButton, cached_no_wrap_galley, hover_fill, paint_icon, tooltip, truncated_galley};
use egui::{Align2, Color32, CornerRadius, Id, Key, Mesh, Painter, Pos2, Rect, Sense, Shape, Stroke, Ui, Vec2};
use fastframe_fonts::Weight;
use std::collections::HashMap;
use std::f32::consts::{PI, TAU};

/// Points a second at full size.
const PACE: f32 = 46.0;
/// Offscreen wrap margin for walkers.
const OFFSTAGE: f32 = 60.0;
const SEATS: usize = 3;
const MOST: usize = 60;
const RIPPLE_LIFE: f32 = 1.6;
const METEOR_LIFE: f32 = 0.85;
/// The parts of the height that the coast takes, and where it meets the water.
const COAST: (f32, f32) = (0.27, 0.50);
const SHORE: f32 = 0.487;
const INK: Color32 = Color32::from_rgb(38, 32, 46);
/// Seconds that a new errand shows above an agent, and how many do so at once.
const ERRAND_LIFE: f32 = 5.0;
const MOST_ERRANDS: usize = 4;
/// Seconds two who meet stop for.
const MEETING: f32 = 1.9;
const GREETINGS: [&str; 6] = ["¡Hola!", "Buenas", "Hi!", "¿Qué tal?", "Hey", "Nice evening"];
/// The time at which the scene stands still when motion is off.
const STILL_AT: f32 = 40.0;
const MAX_RIPPLES: usize = 12;
const MAX_METEORS: usize = 8;

#[derive(Clone, Default)]
struct Scene {
    art: std::sync::Arc<std::sync::OnceLock<art::Art>>,
    opened: f64,
    last: f64,
    walkers: HashMap<String, Walker>,
    /// Optional user-controlled hour of day (0..24); `None` follows local clock.
    hour_override: Option<f32>,
    /// Expanding water ripples from clicking the sea.
    ripples: Vec<Ripple>,
    /// Shooting stars from clicking the night sky.
    meteors: Vec<Meteor>,
    life: life::Life,
    dolphins: sea::Dolphins,
    show: sky::Fireworks,
    /// How far the pointer has moved the view, from -0.5 to 0.5.
    lean: f32,
    /// What those who work are at, and when that was last looked up.
    errands: HashMap<String, Errand>,
    looked: Option<f32>,
    /// How everyone was in the last frame, to see who finishes.
    statuses: HashMap<String, AgentStatus>,
    balloon_lift: f32,
    burner_until: f32,
    /// Accumulated boat travel offset (allows gentle breeze boosts when clicked).
    boat_phase: f32,
    boat_boost_until: f32,
}

#[derive(Clone)]
struct Errand {
    icon: Icon,
    text: String,
    since: f32,
}

#[derive(Clone, Copy)]
struct Ripple {
    at: Pos2,
    born: f32,
}

#[derive(Clone, Copy)]
struct Meteor {
    start: Pos2,
    vel: Vec2,
    born: f32,
}

impl Scene {
    fn nudge_hour(&mut self, base_hour: f32, delta: f32) {
        let cur = self.hour_override.unwrap_or(base_hour);
        self.hour_override = Some((cur + delta).rem_euclid(24.0));
    }

    fn cycle_time_preset(&mut self) {
        // Dawn -> Noon -> Sunset -> Midnight -> Live
        const PRESETS: [f32; 4] = [6.35, 12.5, 18.65, 22.5];
        self.hour_override = match self.hour_override {
            None => Some(PRESETS[0]),
            Some(h) => PRESETS.into_iter().find(|&p| p > h + 0.4),
        };
    }

    fn add_ripple(&mut self, at: Pos2, t: f32) {
        if self.ripples.len() >= MAX_RIPPLES {
            self.ripples.remove(0);
        }
        self.ripples.push(Ripple { at, born: t });
    }

    fn add_meteor(&mut self, start: Pos2, t: f32) {
        if self.meteors.len() >= MAX_METEORS {
            self.meteors.remove(0);
        }
        let seed = ((start.x as u32).wrapping_mul(31)) ^ (start.y as u32);
        let dir_x = if chance(seed) < 0.35 { -1.0 } else { 1.0 };
        let speed = 260.0 + 120.0 * chance(seed ^ 19);
        let vel = Vec2::new(dir_x * speed, 95.0 + 55.0 * chance(seed ^ 37));
        self.meteors.push(Meteor { start, vel, born: t });
    }

    /// Notes what everyone who works is at, a few times a second.
    fn look_up_errands(&mut self, state: &AppState, people: &[Person], t: f32) {
        if self.looked.is_some_and(|looked| t >= looked && t - looked < 0.4) {
            return;
        }
        self.looked = Some(t);
        self.errands.retain(|id, _| people.iter().any(|person| person.id == *id && person.status == AgentStatus::Running));
        for person in people.iter().filter(|person| person.status == AgentStatus::Running) {
            let Some((icon, text)) = errand(state, &person.id) else {
                continue;
            };
            if self.errands.get(&person.id).is_none_or(|old| old.text != text) {
                self.errands.insert(person.id.clone(), Errand { icon, text, since: t });
            }
        }
    }

    /// Celebrates those who have finished since the last frame.
    fn celebrate(&mut self, state: &AppState, people: &[Person], stage: &Stage, t: f32) {
        for person in people {
            let before = self.statuses.insert(person.id.clone(), person.status);
            let finished = before == Some(AgentStatus::Running) && matches!(person.status, AgentStatus::Unread | AgentStatus::Idle);
            if finished && let Some(walker) = self.walkers.get_mut(&person.id) {
                walker.cheers = 3.2;
                self.show.launch(stage, walker.at.x, 5, state.agents[&person.id].identity().0, t);
            }
        }
        self.statuses.retain(|id, _| state.agents.contains_key(id));
    }

    /// Lets two who come towards each other stop for a word.
    fn meet(&mut self, people: &[Person], stage: &Stage) {
        let out: Vec<&str> = people
            .iter()
            .filter(|person| person.status == AgentStatus::Running && person.follows.is_none() && person.place.is_none())
            .map(|person| person.id.as_str())
            .collect();
        for (i, a) in out.iter().enumerate() {
            for b in &out[i + 1..] {
                let (one, other) = (self.walkers[*a], self.walkers[*b]);
                let gap = (other.at.x - one.at.x) * one.dir;
                let shy = one.shy > 0.0 || other.shy > 0.0;
                if shy || one.dir == other.dir || !(34.0..58.0).contains(&gap) || !stage.view.contains(one.at) || !stage.view.contains(other.at) {
                    continue;
                }
                for (id, late) in [(a, 0.0), (b, 0.35)] {
                    let walker = self.walkers.get_mut(*id).expect("everyone out has a walker");
                    walker.talks = MEETING + late;
                    walker.shy = 24.0;
                    walker.words = walker.words.wrapping_add(1 + (seed_of(id) % 5) as u8);
                }
            }
        }
    }

    fn prune_effects(&mut self, t: f32) {
        self.ripples.retain(|r| t >= r.born && t - r.born < RIPPLE_LIFE);
        self.meteors.retain(|m| t >= m.born && t - m.born < METEOR_LIFE);
    }
}

#[derive(Clone, Copy, Default)]
struct Walker {
    at: Pos2,
    /// 1 to the right, -1 to the left.
    dir: f32,
    /// How far its legs have come.
    step: f32,
    /// Seconds left of a word with someone, until it stops for the next, and of joy.
    talks: f32,
    shy: f32,
    cheers: f32,
    /// Which greeting it uses.
    words: u8,
}

fn scene_id() -> Id {
    Id::unique("stroll")
}

pub fn is_open(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp::<Scene>(scene_id()).is_some())
}

pub fn open(ctx: &egui::Context) {
    let opened = ctx.input(|i| i.time);
    let art = art::load(ctx);
    ctx.data_mut(|d| d.insert_temp(scene_id(), Scene { art, opened, last: opened, ..Default::default() }));
    // Keys must not reach the message box behind the scene.
    ctx.memory_mut(|m| {
        if let Some(id) = m.focused() {
            m.surrender_focus(id);
        }
    });
}

/// Where an agent stands or walks.
#[cfg(test)]
pub fn where_is(ctx: &egui::Context, id: &str) -> Option<Pos2> {
    let scene = ctx.data(|d| d.get_temp::<Scene>(scene_id()))?;
    scene.walkers.get(id).map(|walker| walker.at)
}

fn close(ctx: &egui::Context, state: &mut AppState) {
    ctx.data_mut(|d| d.remove_temp::<Scene>(scene_id()));
    state.focus_composer = true;
}

/// A number from 0 to 1 that is always the same for `seed`.
fn chance(seed: u32) -> f32 {
    let mut x = seed.wrapping_mul(0x9E37_79B9) ^ 0x5bd1_e995;
    x ^= x >> 15;
    x = x.wrapping_mul(0x85eb_ca6b);
    x ^= x >> 13;
    (x % 10_007) as f32 / 10_006.0
}

fn seed_of(id: &str) -> u32 {
    id.bytes().fold(2_166_136_261, |hash, byte| (hash ^ u32::from(byte)).wrapping_mul(16_777_619))
}

/// The colour at the top of the sky, the one at the horizon, and how dark it is, by the hour.
fn sky(hour: f32) -> (Color32, Color32, f32) {
    const NIGHT: (Color32, Color32) = (Color32::from_rgb(9, 11, 32), Color32::from_rgb(44, 42, 86));
    const DAWN: (Color32, Color32) = (Color32::from_rgb(66, 74, 138), Color32::from_rgb(255, 176, 138));
    const DAY: (Color32, Color32) = (Color32::from_rgb(70, 146, 220), Color32::from_rgb(196, 228, 244));
    const DUSK: (Color32, Color32) = (Color32::from_rgb(58, 40, 108), Color32::from_rgb(255, 138, 92));
    let keys = [
        (0.0, NIGHT, 1.0),
        (5.3, NIGHT, 1.0),
        (6.5, DAWN, 0.45),
        (8.5, DAY, 0.0),
        (16.8, DAY, 0.0),
        (18.7, DUSK, 0.5),
        (20.5, NIGHT, 1.0),
        (24.0, NIGHT, 1.0),
    ];
    let at = keys.windows(2).find(|pair| hour <= pair[1].0).unwrap_or(&keys[6..]);
    let (from, to) = (at[0], at[1]);
    let t = ((hour - from.0) / (to.0 - from.0)).clamp(0.0, 1.0);
    let mix = |a: Color32, b: Color32| a.lerp_to_gamma(b, t);
    (mix(from.1.0, to.1.0), mix(from.1.1, to.1.1), egui::lerp(from.2..=to.2, t))
}

/// Where the parts of the scene lie.
struct Stage {
    view: Rect,
    horizon: f32,
    wall: f32,
    benches: f32,
    stand: f32,
    walk: f32,
    dark: f32,
    /// How far the pointer moves what is at the other side of the bay.
    far: f32,
    /// The sun or the moon, and how strongly it throws shadows.
    light: Option<(Pos2, f32)>,
}

impl Stage {
    fn new(view: Rect, dark: f32) -> Self {
        let y = |part: f32| (view.top() + view.height() * part).round();
        Self { view, horizon: y(0.47), wall: y(0.64), benches: y(0.695) + 18.0, stand: y(0.86), walk: y(0.95), dark, far: 0.0, light: None }
    }

    /// `color` as it looks at this hour.
    fn lit(&self, color: Color32) -> Color32 {
        color.lerp_to_gamma(Color32::from_rgb(22, 24, 62), self.dark * 0.42)
    }

    fn benches(&self) -> impl Iterator<Item = f32> {
        let gap = self.width() * 7.4 * 1.5 / (38.0 * 2.4);
        let view = self.view;
        (-4..=4)
            .map(move |i| view.center().x + gap * i as f32)
            .filter(move |x| (x - view.center().x).abs() + 50.0 < view.width() * 0.5 || *x == view.center().x)
    }

    fn width(&self) -> f32 {
        self.view.width().max(self.view.height() * 1.65)
    }

    /// The other side of the bay. A little wider than the view, so that it can move.
    fn coast(&self) -> Rect {
        let rect = self.layer(COAST.0, COAST.1);
        rect.expand2(Vec2::new(rect.width() * 0.011, 0.0)).translate(Vec2::new(self.far, 0.0))
    }

    /// The middle of the ice cream cart.
    fn cart(&self) -> f32 {
        self.view.center().x + self.width() * 0.2487
    }

    /// Throws the shadow of a picture of `size`, whose middle is `middle` above `foot`, on the ground.
    #[expect(clippy::too_many_arguments, reason = "the same as for the picture")]
    fn cast_shadow(&self, painter: &Painter, sheet: &art::Sheet, foot: Pos2, size: Vec2, middle: f32, frame: usize, flip: bool) {
        let Some((light, strength)) = self.light else {
            return;
        };
        let aside = ((foot.x - light.x) / self.view.width() * 1.7).clamp(-1.2, 1.2);
        let high = ((self.horizon - light.y) / (self.horizon - self.view.top())).clamp(0.0, 1.0);
        let ahead = 0.62 - 0.34 * high;
        sheet.shade(painter, frame, flip, strength, |u, v| {
            let above = middle + (0.5 - v) * size.y;
            foot + Vec2::new((u - 0.5) * size.x + above * aside, above * ahead)
        });
    }

    fn layer(&self, top: f32, bottom: f32) -> Rect {
        let center = self.view.center().x;
        let y = |v| self.view.top() + self.view.height() * v;
        Rect::from_x_y_ranges(center - self.width() * 0.5..=center + self.width() * 0.5, y(top)..=y(bottom))
    }
}

/// Someone on the promenade.
struct Person {
    id: String,
    status: AgentStatus,
    /// Resting target when not walking.
    place: Option<Pos2>,
    size: f32,
    /// The walker it stays behind, and how far.
    follows: Option<(String, f32)>,
}

/// Gives everyone a place. Also returns how many found no seat.
fn cast(state: &AppState, stage: &Stage) -> (Vec<Person>, usize) {
    let seats: Vec<Pos2> = (0..SEATS)
        .flat_map(|seat| stage.benches().map(move |x| (x, seat)))
        .map(|(x, seat)| Pos2::new(x + (seat as f32 - (SEATS - 1) as f32 * 0.5) * (stage.width() * 0.021).clamp(26.0, 44.0), stage.benches))
        .collect();
    let stands = |status: AgentStatus| {
        matches!(status, AgentStatus::NeedsInput | AgentStatus::Failed | AgentStatus::Unread)
    };
    let (mut people, mut seated, mut stood, mut home, mut queued) = (Vec::new(), 0, 0, 0, 0_u8);
    let mut behind: HashMap<&str, usize> = HashMap::new();
    let mut standing_indices: Vec<usize> = Vec::new();
    for (id, status) in state
        .sorted_agent_ids
        .iter()
        .filter_map(|id| Some((id.as_str(), state.agents.get(id)?.snapshot.agent_status())))
    {
        let leader = state.subagents.owner(id);
        let (mut place, mut follows, mut size) = (None, None, 1.2);
        if status == AgentStatus::Running {
            if let Some(leader) = leader {
                size = 0.78;
                let runs = |a: &crate::state::AgentEntry| a.snapshot.agent_status() == AgentStatus::Running;
                if state.agents.get(leader).is_some_and(runs) {
                    let line = behind.entry(leader).or_default();
                    *line += 1;
                    follows = Some((leader.to_owned(), 12.0 + 32.0 * *line as f32));
                }
            }
        } else if stands(status) {
            place = Some(Pos2::new(0.0, stage.stand));
            stood += 1;
        } else if status == AgentStatus::RateLimited && queued < 12 {
            // While they wait for quota they queue for ice cream.
            let x = stage.cart() - 4.0 - 33.0 * f32::from(queued);
            place = Some(Pos2::new(x, stage.view.top() + stage.view.height() * 0.752));
            size = 1.05;
            queued += 1;
        } else if leader.is_some() {
            // Children who are done have gone to bed.
            continue;
        } else if let Some(seat) = seats.get(seated) {
            (place, size) = (Some(*seat), 1.0);
            seated += 1;
        } else {
            home += 1;
            continue;
        }
        if people.len() < MOST {
            if stands(status) {
                standing_indices.push(people.len());
            }
            people.push(Person { id: id.to_owned(), status, place, size, follows });
        } else {
            if stands(status) {
                stood -= 1;
            }
            home += 1;
        }
    }
    if stood > 0 {
        // They leave the guitarist in sight and spread evenly across the remaining width.
        let left = life::guitarist_at(stage).x.max(stage.view.left()) + 40.0;
        let span = (stage.view.right() - left).max(1.0);
        for (slot, index) in standing_indices.into_iter().enumerate() {
            let x = left + span * (slot as f32 + 0.5) / stood as f32;
            people[index].place = Some(Pos2::new(x, stage.stand));
        }
    }
    // Leaders go first, so that those behind them know where they went.
    people.sort_by_key(|person| person.follows.is_some());
    (people, home)
}

impl Scene {
    /// Lets everyone take the steps of the last `dt` seconds.
    fn advance(&mut self, people: &[Person], stage: &Stage, dt: f32) {
        let (left, right) = (stage.view.left() - OFFSTAGE, stage.view.right() + OFFSTAGE);
        self.walkers.retain(|id, _| people.iter().any(|person| person.id == *id));
        for person in people {
            let seed = seed_of(&person.id);
            let lead = person.follows.as_ref().and_then(|(id, gap)| Some((*self.walkers.get(id)?, *gap)));
            let lane = stage.walk + (chance(seed ^ 7) - 0.5) * stage.view.height() * 0.06;
            let walker = self.walkers.entry(person.id.clone()).or_insert_with(|| Walker {
                at: person.place.unwrap_or(Pos2::new(egui::lerp(left..=right, chance(seed)), lane)),
                dir: if chance(seed ^ 3) < 0.5 { -1.0 } else { 1.0 },
                step: chance(seed ^ 5) * TAU,
                shy: 4.0 * chance(seed ^ 9),
                words: seed as u8,
                ..Default::default()
            });
            walker.talks -= dt;
            walker.shy -= dt;
            walker.cheers -= dt;
            let pace = PACE * (0.8 + 0.4 * chance(seed ^ 11));
            let before = walker.at;
            if let Some((lead, gap)) = lead {
                walker.dir = lead.dir;
                let mut x = lead.at.x - lead.dir * gap;
                if x < left {
                    x += right - left;
                } else if x > right {
                    x -= right - left;
                }
                walker.at = Pos2::new(x, lead.at.y);
            } else if let Some(place) = person.place {
                let way = place - walker.at;
                let far = way.length();
                if far > 0.5 {
                    walker.at += way * (3.0 * pace * dt / far).min(1.0);
                    if way.x.abs() > 1.0 {
                        walker.dir = way.x.signum();
                    }
                }
            } else if walker.talks <= 0.0 {
                walker.at.x += walker.dir * pace * dt;
                walker.at.y += (lane - walker.at.y) * (dt * 1.5).min(1.0);
                if walker.at.x > right {
                    walker.at.x = left;
                } else if walker.at.x < left {
                    walker.at.x = right;
                }
            }
            let moved = (walker.at - before).length().min(3.0 * pace * dt);
            walker.step = (walker.step + moved * 0.17 / person.size) % TAU;
        }
        self.meet(people, stage);
    }
}

fn gradient(painter: &Painter, rect: Rect, top: Color32, bottom: Color32) {
    let mut mesh = Mesh::default();
    for (at, color) in [(rect.left_top(), top), (rect.right_top(), top), (rect.left_bottom(), bottom), (rect.right_bottom(), bottom)] {
        mesh.colored_vertex(at, color);
    }
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(1, 2, 3);
    painter.add(Shape::mesh(mesh));
}

/// Light that fades out from `center`, slower towards its rim.
fn glow(painter: &Painter, center: Pos2, radius: Vec2, color: Color32) {
    glow_with::<48, 6>(painter, center, radius, color);
}

/// [`glow`] with fewer corners, for small lights that there are many of.
fn small_glow(painter: &Painter, center: Pos2, radius: Vec2, color: Color32) {
    glow_with::<20, 4>(painter, center, radius, color);
}

/// An empty mesh with space for its points and triangles, so that it does not grow step by step.
fn mesh_for(vertices: u32, triangles: u32) -> Mesh {
    let mut mesh = Mesh::default();
    mesh.reserve_vertices(vertices as usize);
    mesh.reserve_triangles(triangles as usize);
    mesh
}

fn glow_with<const SIDES: u32, const RINGS: u32>(painter: &Painter, center: Pos2, radius: Vec2, color: Color32) {
    let mut mesh = mesh_for(SIDES * (RINGS + 1), SIDES * RINGS * 2);
    let ways: [Vec2; 48] = std::array::from_fn(|side| Vec2::angled(TAU * side as f32 / SIDES as f32) * radius);
    for ring in 0..=RINGS {
        let out = ring as f32 / RINGS as f32;
        let color = color.gamma_multiply((1.0 - out) * (1.0 - out));
        for side in 0..SIDES {
            mesh.colored_vertex(center + ways[side as usize] * out, color);
            if ring > 0 {
                let [a, b] = [side, (side + 1) % SIDES].map(|side| (ring - 1) * SIDES + side);
                mesh.add_triangle(a, b, a + SIDES);
                mesh.add_triangle(b, a + SIDES, b + SIDES);
            }
        }
    }
    painter.add(Shape::mesh(mesh));
}

fn celestial_pos(stage: &Stage, hour: f32) -> (Pos2, bool) {
    let view = stage.view;
    let by_day = (6.0..19.0).contains(&hour);
    let way = if by_day { (hour - 6.0) / 13.0 } else { ((hour + 5.0) % 24.0) / 11.0 };
    let high = (stage.horizon - view.top()) * 0.74;
    let at = Pos2::new(egui::lerp(view.left() + 90.0..=view.right() - 90.0, way), stage.horizon + 14.0 - high * (PI * way).sin());
    (at, by_day)
}

fn paint_clouds(painter: &Painter, stage: &Stage, art: &art::Art, t: f32) {
    let view = stage.view;
    let span = view.width() + 480.0;
    for i in 0..5_u32 {
        let speed = 3.0 + chance(i * 11 + 3) * 4.0;
        let near = 1.2 + chance(i * 13 + 7);
        let x = view.left() - 240.0 + (chance(i * 13 + 7) * span + t * speed) % span + stage.far * near;
        let y = view.top() + view.height() * (0.08 + 0.19 * chance(i * 17 + 5));
        let size = Vec2::new(360.0, 105.0) * (0.75 + 0.55 * chance(i * 23 + 9));
        art.clouds.draw(
            painter,
            Rect::from_center_size(Pos2::new(x, y), size),
            stage.dark,
            i as usize % 4,
            false,
            Color32::from_white_alpha(185),
        );
    }
}

fn paint_meteors(painter: &Painter, stage: &Stage, meteors: &[Meteor], t: f32) {
    let stars = ((stage.dark - 0.35) / 0.65).clamp(0.0, 1.0);
    if stars <= 0.0 {
        return;
    }
    let draw = |start: Pos2, vel: Vec2, age: f32| {
        if !(0.0..1.0).contains(&age) {
            return;
        }
        let fade = (PI * age).sin() * stars;
        let head = start + vel * (age * METEOR_LIFE);
        let tail = head - vel * 0.22;
        let steps = 6_u32;
        for s in 0..steps {
            let a = s as f32 / steps as f32;
            let b = (s + 1) as f32 / steps as f32;
            let p0 = tail.lerp(head, a);
            let p1 = tail.lerp(head, b);
            let c = Color32::from_rgb(236, 244, 255).gamma_multiply(fade * b * 0.9);
            painter.line_segment([p0, p1], Stroke::new(0.6 + 1.6 * b, c));
        }
        painter.circle_filled(head, 2.0, Color32::WHITE.gamma_multiply(fade));
    };

    // Occasional ambient shooting star every ~9 seconds at night.
    let cycle = (t / 9.0).floor() as u32;
    let phase = (t % 9.0) / METEOR_LIFE;
    if phase < 1.0 {
        let view = stage.view;
        let sx = view.left() + view.width() * (0.15 + 0.7 * chance(cycle * 29 + 1));
        let sy = view.top() + (stage.horizon - view.top()) * (0.08 + 0.35 * chance(cycle * 31 + 2));
        let dir = if chance(cycle * 37) < 0.45 { -1.0 } else { 1.0 };
        draw(Pos2::new(sx, sy), Vec2::new(dir * 300.0, 110.0), phase);
    }

    for meteor in meteors {
        draw(meteor.start, meteor.vel, (t - meteor.born) / METEOR_LIFE);
    }
}

fn paint_lighthouse(painter: &Painter, stage: &Stage, t: f32) {
    let view = stage.view;
    let lantern = Pos2::new(stage.coast().center().x + stage.coast().width() * 0.209, view.top() + view.height() * 0.406);

    // Sweeping golden lighthouse beam at dusk and night.
    if stage.dark > 0.22 {
        let sweep = (t * 0.55).sin();
        let dir = Vec2::new(sweep * 0.92, 0.22 + (1.0 - sweep.abs()) * 0.12).normalized();
        let perp = dir.rot90();
        let reach = (view.width() * 0.36).clamp(160.0, 380.0);
        let spread = 34.0;
        let tip = lantern + dir * reach;
        let near_c = Color32::from_rgb(255, 232, 168).gamma_multiply(0.28 * stage.dark);
        let far_c = Color32::TRANSPARENT;
        let mut mesh = Mesh::default();
        mesh.colored_vertex(lantern, near_c);
        mesh.colored_vertex(tip + perp * spread, far_c);
        mesh.colored_vertex(tip - perp * spread, far_c);
        mesh.add_triangle(0, 1, 2);
        painter.add(Shape::mesh(mesh));
    }

    let pulse = 0.65 + 0.35 * (t * 1.1).cos().abs();
    let lamp = Color32::from_rgb(255, 236, 172).gamma_multiply(0.45 + 0.55 * stage.dark * pulse);
    if stage.dark > 0.22 {
        glow(painter, lantern, Vec2::splat(22.0), lamp.gamma_multiply(0.45));
    }
    painter.circle_filled(lantern, 2.2, lamp);
}

fn paint_gulls(art: &art::Art, painter: &Painter, stage: &Stage, t: f32) {
    let day = (1.0 - stage.dark * 1.25).clamp(0.0, 1.0);
    if day <= 0.01 {
        return;
    }
    let view = stage.view;
    let span = view.width() + 180.0;
    for i in 0..6_u32 {
        let dir = if i % 2 == 0 { 1.0 } else { -1.0 };
        let near = chance(i * 5 + 2);
        let speed = 20.0 + 22.0 * near;
        let raw = (chance(i * 23 + 11) * span + t * speed * dir).rem_euclid(span);
        let x = view.left() - 90.0 + raw;
        let y = stage.horizon - 34.0 - 150.0 * chance(i * 29 + 7) + (t * 0.55 + i as f32 * 2.1).sin() * 16.0;
        // They beat their wings a few times and then glide.
        let beats = (t * 0.31 + chance(i + 40)).fract() < 0.55;
        let frame = 12 + if beats { (t * (9.0 + 3.0 * near) + i as f32) as usize % 6 } else { 1 };
        let scale = 17.0 + 17.0 * near;
        let size = Vec2::new(112.0 / 96.0, 1.0) * 1.1 * scale;
        let tint = Color32::WHITE.gamma_multiply(day);
        art.birds.draw(painter, Rect::from_center_size(Pos2::new(x, y), size), stage.dark, frame, dir < 0.0, tint);
    }
}

fn paint_ripples(painter: &Painter, ripples: &[Ripple], light: Color32, t: f32) {
    for ripple in ripples {
        let age = ((t - ripple.born) / RIPPLE_LIFE).clamp(0.0, 1.0);
        let fade = (1.0 - age).powi(2);
        for ring in 0..2 {
            let k = (age - ring as f32 * 0.16).clamp(0.0, 1.0);
            if k <= 0.0 {
                continue;
            }
            let rx = 6.0 + k * 54.0;
            let ry = 2.0 + k * 14.0;
            let color = light.gamma_multiply(fade * (1.0 - k * 0.4) * 0.72);
            painter.add(Shape::ellipse_stroke(ripple.at, Vec2::new(rx, ry), Stroke::new(1.3 - 0.5 * k, color)));
        }
    }
}

fn paint_fireflies(painter: &Painter, stage: &Stage, t: f32) {
    let night = ((stage.dark - 0.42) / 0.58).clamp(0.0, 1.0);
    if night <= 0.01 {
        return;
    }
    let view = stage.view;
    let warm = Color32::from_rgb(255, 232, 134);
    for i in 0..18_u32 {
        let bx = view.left() + view.width() * (0.04 + 0.92 * chance(i * 41 + 3));
        let by = egui::lerp(stage.wall - 24.0..=stage.benches + 18.0, chance(i * 43 + 7));
        let x = bx + (t * (0.35 + 0.3 * chance(i + 1)) + i as f32 * 1.9).sin() * 24.0;
        let y = by + (t * (0.55 + 0.35 * chance(i + 9)) + i as f32 * 2.7).cos() * 14.0;
        let pulse = (0.5 + 0.5 * (t * (1.4 + 1.2 * chance(i + 17)) + i as f32 * 3.1).sin()).powi(2);
        let alpha = night * (0.12 + 0.88 * pulse);
        let at = Pos2::new(x, y);
        painter.circle_filled(at, 5.5, warm.gamma_multiply(alpha * 0.24));
        painter.circle_filled(at, 1.6, Color32::from_rgb(255, 248, 200).gamma_multiply(alpha));
    }
}

fn paint_sky(
    art: &art::Art,
    painter: &Painter,
    stage: &Stage,
    colors: (Color32, Color32),
    (hour, moon): (f32, f32),
    t: f32,
    scene: &Scene,
) -> (Rect, Rect) {
    let view = stage.view;
    let (top, low) = colors;
    gradient(painter, view.with_max_y(stage.horizon), top, low);
    let stars = ((stage.dark - 0.4) / 0.6).max(0.0);
    if stars > 0.0 {
        let mut mesh = mesh_for(230 * 4, 230 * 2);
        for i in 0..230_u32 {
            // Every third star is in the milky way.
            let (x, y) = if i % 3 == 0 {
                let along = chance(i * 3);
                let off = (chance(i * 3 + 1) + chance(i * 7 + 4) - 1.0) * 0.2;
                (along, (0.78 - 0.62 * along + off).clamp(0.0, 1.0))
            } else {
                (chance(i * 3), chance(i * 3 + 1).powf(1.4))
            };
            let at = view.min + Vec2::new(x * view.width() + stage.far * 0.4, y * (stage.horizon - view.top()) * 0.9);
            let twinkle = 0.62 + 0.38 * (t * (0.6 + chance(i) * 2.4) + i as f32).sin();
            let shine = stars * twinkle * (1.0 - y * 0.7);
            let tone = [Color32::WHITE, Color32::from_rgb(190, 212, 255), Color32::from_rgb(255, 226, 190)][i as usize % 3];
            let size = if i % 3 == 0 { 0.8 } else { 0.9 + chance(i * 3 + 2) * 1.5 };
            let first = mesh.vertices.len() as u32;
            for way in [Vec2::new(0.0, -size), Vec2::new(size, 0.0), Vec2::new(0.0, size), Vec2::new(-size, 0.0)] {
                mesh.colored_vertex(at + way, tone.gamma_multiply(shine));
            }
            mesh.add_triangle(first, first + 1, first + 2);
            mesh.add_triangle(first, first + 2, first + 3);
        }
        painter.add(Shape::mesh(mesh));
    }
    paint_meteors(painter, stage, &scene.meteors, t);
    // The sun is up from 6 to 19, the moon for the rest of the day.
    let (at, by_day) = celestial_pos(stage, hour);
    let light = if by_day { Color32::from_rgb(255, 232, 170) } else { Color32::from_rgb(236, 238, 255) };
    let at = at + Vec2::new(stage.far * 0.5, 0.0);
    // At dawn and dusk the light spreads along the horizon.
    let low_sun = if by_day { 1.0 - (stage.dark * 2.0 - 1.0).abs() } else { 0.0 };
    if low_sun > 0.05 {
        let ember = Color32::from_rgb(255, 132, 74).gamma_multiply(0.5 * low_sun);
        let above = painter.with_clip_rect(painter.clip_rect().with_max_y(stage.horizon));
        glow(&above, Pos2::new(at.x, stage.horizon), Vec2::new(view.width() * 0.62, view.height() * 0.3), ember);
    }
    if by_day {
        glow(painter, at, Vec2::splat(150.0), light.gamma_multiply(0.42 + 0.2 * low_sun));
        painter.circle_filled(at, 24.0, light);
    } else {
        // A full moon gives more light.
        let full = 0.5 - 0.5 * (TAU * moon).cos();
        glow(painter, at, Vec2::splat(130.0), light.gamma_multiply(0.14 + 0.28 * full));
        sky::paint_moon(painter, at, 24.0, moon, light);
    }
    paint_clouds(painter, stage, art, t);
    let sea = Rect::from_x_y_ranges(view.x_range(), stage.horizon..=stage.wall);
    let deep = stage.lit(Color32::from_rgb(24, 92, 138));
    gradient(painter, sea, low.lerp_to_gamma(deep, 0.55), deep);
    sea::paint_mirror(art, painter, stage, sea, t);
    art.coast.draw(painter, stage.coast(), stage.dark, 0, false, Color32::WHITE);
    paint_lighthouse(painter, stage, t);
    sea::paint_glints(painter, sea, at, light, t);
    paint_gulls(art, painter, stage, t);
    paint_ripples(painter, &scene.ripples, light, t);
    (Rect::from_center_size(at, Vec2::splat(64.0)), sea)
}

fn paint_boat(art: &art::Art, painter: &Painter, stage: &Stage, phase: f32, boosting: bool, t: f32) -> Rect {
    let span = stage.view.width() + 200.0;
    let x = stage.view.left() - 100.0 + (phase + span * 0.3).rem_euclid(span);
    let at = Pos2::new(x, stage.horizon + stage.view.height() * 0.068 + (t * 0.9).sin() * 1.2);
    let tilt = (t * 0.7).sin() * 1.5 + if boosting { 3.5 } else { 0.0 };
    // Gentle wake trailing behind the hull.
    let wake_len = if boosting { 44.0 } else { 24.0 };
    let wake_alpha = if boosting { 0.45 } else { 0.24 };
    let wake_color = Color32::WHITE.gamma_multiply(wake_alpha * (1.0 - stage.dark * 0.4));
    for (dy, scale) in [(3.0, 1.0), (5.5, 0.7)] {
        painter.hline(at.x - 14.0 - wake_len * scale..=at.x - 11.0, at.y + dy, Stroke::new(1.2, wake_color));
    }
    let rect = Rect::from_center_size(at + Vec2::new(tilt, -32.0), Vec2::new(76.0, 91.2));
    art.boat.draw_bent(painter, (1, 14), stage.dark, 0, Color32::WHITE, |u, v| {
        let deep = (1.0 - v) * rect.height() * 0.5;
        let wave = (deep * 0.8 - t * 2.6).sin() * (0.5 + deep * 0.06);
        (Pos2::new(egui::lerp(rect.x_range(), u) + wave, rect.bottom() - 10.0 + deep), 0.4 * v)
    });
    art.boat.draw(painter, rect, stage.dark, 0, false, Color32::WHITE);
    if stage.dark > 0.3 {
        small_glow(painter, at + Vec2::new(tilt - 9.0, -12.0), Vec2::splat(16.0), Color32::from_rgb(255, 196, 110).gamma_multiply(0.6 * stage.dark));
    }
    rect
}

fn paint_promenade(painter: &Painter, stage: &Stage, art: &art::Art, t: f32) {
    for (i, x) in [-24.6, -11.1, 11.1, 24.6].into_iter().enumerate() {
        let scale = stage.view.height() / 30.0;
        let lean = if i % 2 == 0 { 0.78 } else { -0.48 };
        let center = Pos2::new(
            stage.view.center().x + stage.width() * x / 72.0 + scale * lean,
            stage.horizon - scale * 0.8,
        );
        let rect = Rect::from_center_size(center, Vec2::new(13.5, 15.0) * scale);
        // The trunk bends in the wind and the leaves flutter, each a little later than the one before.
        let i = i as f32;
        let wind = (t * 0.7 + i * 0.9).sin() + 0.5 * (t * 1.63 + i * 2.1).sin();
        art.palms.draw_bent(painter, (9, 9), stage.dark, i as usize % 2, Color32::WHITE, |u, v| {
            let high = 1.0 - v;
            let leaf = (high - 0.35).max(0.0) * (u - 0.5).abs() * 2.0;
            let x = wind * 0.09 * high * high + (t * 2.6 + u * 6.0 + i).sin() * 0.07 * leaf;
            let y = (t * 2.1 + u * 9.0 + v * 4.0 + i * 1.7).sin() * 0.2 * leaf;
            (rect.min + Vec2::new(u, v) * rect.size() + Vec2::new(x, y) * scale, 1.0)
        });
    }
    art.promenade.draw(painter, stage.layer(0.42, 1.0), stage.dark, 0, false, Color32::WHITE);
    paint_lamplight(painter, stage, t);
}

/// The halos of the street lamps at night and the light below them.
fn paint_lamplight(painter: &Painter, stage: &Stage, t: f32) {
    let lit = ((stage.dark - 0.3) / 0.7).clamp(0.0, 1.0);
    if lit <= 0.0 {
        return;
    }
    let warm = Color32::from_rgb(255, 206, 132);
    let view = stage.view;
    let y = |part: f32| view.top() + view.height() * part;
    for i in -6..6_i8 {
        let x = view.center().x + stage.width() * 0.115_625 * (f32::from(i) + 0.5);
        if x < view.left() - 90.0 || x > view.right() + 90.0 {
            continue;
        }
        let flicker = 0.93 + 0.07 * (t * 3.1 + f32::from(i) * 1.7).sin();
        small_glow(painter, Pos2::new(x, y(0.514)), Vec2::splat(view.height() * 0.085), warm.gamma_multiply(0.4 * lit * flicker));
        small_glow(painter, Pos2::new(x, y(0.715)), Vec2::new(stage.width() * 0.06, view.height() * 0.032), warm.gamma_multiply(0.26 * lit * flicker));
    }
}

struct Look {
    status: AgentStatus,
    color: Color32,
    icon: Icon,
    size: f32,
    /// Whether it is on its way somewhere.
    moves: bool,
    seated: bool,
    /// Whether it waves at someone, and whether it has its ice cream.
    waves: bool,
    cone: bool,
    seed: u32,
}

/// Draws someone standing at `walker.at` and returns the space that takes.
fn paint_person(art: &art::Art, ui: &Ui, stage: &Stage, walker: &Walker, look: &Look, t: f32) -> Rect {
    let painter = ui.painter();
    let s = look.size;
    let v = |x: f32, y: f32| Vec2::new(x, y) * s;
    let foot = walker.at;
    let flip = look.moves && walker.dir < 0.0;
    let pose = if look.moves {
        // The walk frames are stored in reverse stride order.
        15 - (walker.step / TAU * 16.0) as usize % 16
    } else {
        match look.status {
            _ if look.waves => 16 + (t * 10.0) as usize % 6,
            _ if look.cone => 23,
            AgentStatus::NeedsInput => 16 + (t * 8.0) as usize % 6,
            AgentStatus::Unread => 23,
            AgentStatus::Idle => 24,
            AgentStatus::Failed => 25,
            _ => 22,
        }
    };
    if !look.seated {
        stage.cast_shadow(painter, &art.coats, foot, v(55.0, 65.0), 21.0 * s, pose, flip);
        let kind = (look.seed % 3) as usize + if look.moves { 3 } else { 0 };
        stage.cast_shadow(painter, &art.heads, foot, v(44.0, 44.0), 48.0 * s, kind, flip);
        painter.add(Shape::ellipse_filled(foot, v(16.0, 4.0), Color32::from_black_alpha(66)));
    }
    let body = Rect::from_center_size(foot - v(0.0, 21.0), v(55.0, 65.0));
    art.coats.draw(painter, body, stage.dark, pose, flip, look.color);
    art.limbs.draw(painter, body, stage.dark, pose, flip, Color32::WHITE);
    let turn = if look.moves { walker.dir * 4.0 } else { 0.0 };
    let bob = if look.moves { (walker.step * 2.0).cos() } else { (t * 1.6 + chance(look.seed) * TAU).sin() * 0.6 };
    let hand = foot + v(19.0, -40.0);
    paint_icon(ui, look.icon, foot + v(turn, -27.0), 12.0 * s, Color32::WHITE);
    let head = foot + v(turn * 0.6, -44.0 - bob);
    let kind = (look.seed % 3) as usize + if look.moves { 3 } else { 0 };
    art.heads.draw(painter, Rect::from_center_size(head - v(0.0, 4.0), v(44.0, 44.0)), stage.dark, kind, flip, Color32::WHITE);
    let blinks = (t * 0.9 + chance(look.seed) * 20.0) % 4.0 < 0.12;
    for side in [-4.0, 4.0] {
        let eye = head + v(side + turn, -0.5);
        if look.seated || blinks {
            painter.hline(eye.x - 2.0 * s..=eye.x + 2.0 * s, eye.y, Stroke::new(1.3 * s, INK));
        } else {
            painter.circle_filled(eye, 1.7 * s, INK);
        }
    }
    let curve = match look.status {
        AgentStatus::Failed => -2.0,
        AgentStatus::NeedsInput | AgentStatus::RateLimited | AgentStatus::Idle => 0.0,
        _ => 2.2,
    };
    let mouth = [-3.0, 0.0, 3.0].map(|x: f32| head + v(x + turn, 4.5 + if x == 0.0 { curve } else { 0.0 }));
    painter.add(Shape::line(mouth.to_vec(), Stroke::new(1.3 * s, INK)));

    let mut space = Rect::from_min_max(head - v(17.0, 20.0), foot + v(16.0, 3.0));
    if look.moves {
        return space;
    }
    let above = head - v(0.0, 19.0);
    if look.cone {
        let size = Vec2::new(0.28, 0.42) * 44.0 * s;
        art.icecream.draw(painter, Rect::from_center_size(hand + v(4.0, -3.0), size), stage.dark, 0, false, Color32::WHITE);
    }
    match look.status {
        AgentStatus::NeedsInput => {
            let bubble = Rect::from_center_size(above + v(-20.0, -16.0 + (t * 3.0).sin() * 1.5), v(26.0, 24.0));
            let amber = Color32::from_rgb(255, 196, 64);
            painter.rect_filled(bubble, CornerRadius::same((8.0 * s) as u8), amber);
            let tip = [(4.0, 0.0), (10.0, 0.0), (13.0, 8.0)].map(|(x, y)| bubble.center_bottom() + v(x, y - 1.0));
            painter.add(Shape::convex_polygon(tip.to_vec(), amber, Stroke::NONE));
            let font = Weight::Bold.font_id(17.0 * s);
            painter.text(bubble.center(), Align2::CENTER_CENTER, "!", font, Color32::BLACK);
            space = space.union(bubble);
        }
        AgentStatus::Failed => {
            let cloud = above + v((t * 0.7).sin() * 3.0, -22.0);
            for i in 0..7_u32 {
                let fall = (t * 1.5 + chance(i + look.seed) * 3.0).fract();
                let drop = cloud + v(i as f32 * 6.0 - 18.0, 8.0 + fall * 44.0);
                let blue = Color32::from_rgb(120, 176, 240).gamma_multiply(1.0 - fall);
                painter.line_segment([drop, drop + v(-1.0, 6.0)], Stroke::new(1.5 * s, blue));
            }
            for (x, y, r) in [(-13.0, 2.0, 8.0), (-2.0, -4.0, 11.0), (11.0, 1.0, 9.0), (0.0, 4.0, 8.0)] {
                painter.circle_filled(cloud + v(x, y), r * s, stage.lit(Color32::from_rgb(134, 140, 160)));
            }
            space = space.union(Rect::from_center_size(cloud, v(44.0, 26.0)));
        }
        AgentStatus::Unread => {
            let balloon = hand + v(6.0 + (t * 0.9 + look.seed as f32 % 3.0).sin() * 4.0, -52.0);
            painter.line_segment([hand, balloon + v(0.0, 14.0)], Stroke::new(1.0, Color32::from_white_alpha(170)));
            let green = Color32::from_rgb(64, 200, 118);
            painter.add(Shape::ellipse_filled(balloon, v(12.0, 15.0), green));
            painter.add(Shape::ellipse_filled(balloon - v(4.0, 5.0), v(2.5, 4.0), Color32::from_white_alpha(120)));
            space = space.union(Rect::from_center_size(balloon, v(26.0, 32.0)));
        }
        AgentStatus::Idle => {
            paint_snore(painter, head, t, chance(look.seed));
        }
        AgentStatus::RateLimited | AgentStatus::Running => {}
    }
    space
}

fn paint_snore(painter: &Painter, head: Pos2, t: f32, shift: f32) {
    for i in 0..2_u8 {
        let rise = (t * 0.28 + shift + f32::from(i) * 0.5).fract();
        let fade = (PI * rise).sin() * 0.8;
        let font = ui_font(Weight::SemiBold, 9.0 + rise * 5.0);
        let at = head + Vec2::new(9.0 + rise * 10.0, -10.0 - rise * 24.0);
        painter.text(at, Align2::CENTER_CENTER, "z", font, Color32::WHITE.gamma_multiply(fade));
    }
}

/// Something said out loud above `bottom`.
fn paint_words(painter: &Painter, bottom: Pos2, words: &str, shown: f32) {
    let shown = shown.clamp(0.0, 1.0);
    if shown <= 0.01 {
        return;
    }
    let ink = INK.gamma_multiply(shown);
    let galley = cached_no_wrap_galley(painter, words, ui_font(Weight::SemiBold, 12.0), ink);
    let rect = life::bubble(painter, bottom, galley.size() + Vec2::new(18.0, 8.0), Color32::from_white_alpha((236.0 * shown) as u8));
    painter.galley(rect.min + Vec2::new(9.0, 4.0), galley, ink);
}

/// The space that the bubble with an errand above `bottom` takes.
fn errand_width(painter: &Painter, errand: &Errand) -> (std::sync::Arc<egui::Galley>, Vec2) {
    let galley = truncated_galley(painter, &errand.text, ui_font(Weight::Medium, 12.0), INK, ui_row(190.0));
    let size = Vec2::new(galley.size().x + 38.0, galley.size().y + 10.0);
    (galley, size)
}

/// Shows what those who work have just begun, newest first and never on top of each other.
fn paint_errands(ui: &Ui, scene: &Scene, heads: &[(&str, Rect)], t: f32) {
    let mut fresh: Vec<(&Errand, Rect)> = heads
        .iter()
        .filter(|(_, space)| ui.clip_rect().x_range().contains(space.center().x))
        .filter_map(|(id, space)| Some((scene.errands.get(*id)?, *space)))
        .filter(|(errand, _)| (0.0..ERRAND_LIFE).contains(&(t - errand.since)))
        .collect();
    fresh.sort_by(|a, b| b.0.since.total_cmp(&a.0.since));
    let mut taken: Vec<Rect> = Vec::new();
    let painter = ui.painter();
    for (errand, space) in fresh {
        let age = t - errand.since;
        let shown = (age / 0.18).min((ERRAND_LIFE - age) / 0.5).clamp(0.0, 1.0);
        let (galley, size) = errand_width(painter, errand);
        let bottom = space.center_top() + Vec2::new(0.0, -3.0 + 7.0 * (1.0 - shown));
        // At the edge of the view it stays inside.
        let within = ui.clip_rect().shrink(6.0 + size.x * 0.5);
        let bottom = Pos2::new(bottom.x.max(within.left()).min(within.right().max(within.left())), bottom.y);
        let area = Rect::from_min_size(bottom - Vec2::new(size.x * 0.5, size.y + 6.0), size);
        if taken.len() == MOST_ERRANDS || taken.iter().any(|other| other.expand(3.0).intersects(area)) {
            continue;
        }
        taken.push(area);
        let rect = life::bubble(painter, bottom, size, Color32::from_white_alpha((240.0 * shown) as u8));
        paint_icon(ui, errand.icon, rect.left_center() + Vec2::new(17.0, 0.0), 14.0, INK.gamma_multiply(shown));
        let text_y = rect.top() + (rect.height() - galley.size().y) * 0.5;
        painter.galley_with_override_text_color(Pos2::new(rect.left() + 29.0, text_y), galley, INK.gamma_multiply(shown));
    }
}

/// The call that an agent waits for, or else what it says it is doing.
fn errand(state: &AppState, id: &str) -> Option<(Icon, String)> {
    let snap = &state.agents.get(id)?.snapshot;
    let row = state.timelines.get(id).and_then(|timeline| timeline.active_running_tool_row());
    if let Some(TimelineRowKind::ToolCall { name, detail, summary, .. }) = row.map(|row| &row.kind) {
        let detail = detail.as_deref();
        let label = tool_label(name, detail);
        let (target, is_path) = tool_target(summary.lines().next().unwrap_or_default(), detail, Some(&snap.cwd));
        let target = if is_path { target.rsplit(['/', '\\']).next().unwrap_or_default() } else { &target };
        let text = if target.trim().is_empty() { label.clone() } else { format!("{label} {}", target.trim()) };
        return Some((tool_row_icon(&label, detail, true), text));
    }
    let progress = snap.progress()?;
    let percent = progress.percent;
    Some((Icon::Sparkles, progress.status.map_or_else(|| format!("{percent}%"), |status| format!("{status} · {percent}%"))))
}

/// What an agent is up to, for the note above it.
#[cfg(test)]
fn doing(state: &AppState, id: &str) -> String {
    doing_at(state, id, jiff::Timestamp::now().as_second())
}

fn doing_at(state: &AppState, id: &str, now_secs: i64) -> String {
    let snap = &state.agents[id].snapshot;
    let first_non_empty = |text: &str| text.lines().map(str::trim).find(|line| !line.is_empty());
    match snap.agent_status() {
        AgentStatus::NeedsInput => {
            let request = snap.pending_permissions.iter().flatten().next();
            let detail = request.map(asked).unwrap_or_default();
            match first_non_empty(&detail) {
                Some(line) => format!("Waiting for you: {line}"),
                None => "Waiting for your input".to_owned(),
            }
        }
        AgentStatus::Running => errand(state, id).map_or_else(|| "Walking and working".to_owned(), |(_, text)| text),
        AgentStatus::RateLimited => "Has an ice cream until there is quota again".to_owned(),
        AgentStatus::Failed => snap
            .last_error
            .as_deref()
            .and_then(first_non_empty)
            .unwrap_or("Failed")
            .to_owned(),
        AgentStatus::Unread => "Finished, and has something to show you".to_owned(),
        AgentStatus::Idle => match state.agents[id].updated_secs {
            Some(secs) => match relative_time(secs, now_secs).as_str() {
                "now" => "Just sat down".to_owned(),
                ago => format!("Dozing for {ago}"),
            },
            None => "Dozing".to_owned(),
        },
    }
}

fn note_radius(p: &Palette) -> CornerRadius {
    if p.macos9 || p.win2k || p.nextstep {
        CornerRadius::ZERO
    } else if p.winxp {
        CornerRadius::same(4)
    } else {
        CornerRadius::same(10)
    }
}

fn note_chrome(p: &Palette) -> (Color32, Color32, CornerRadius) {
    let alpha = if p.high_contrast || p.eink || p.win2k || p.macos9 || p.nextstep { 255 } else { 232 };
    let fill = Color32::from_rgba_unmultiplied(p.surface1.r(), p.surface1.g(), p.surface1.b(), alpha);
    let border = if p.high_contrast { p.border_focus } else { p.surface1.blend(p.border_accent) };
    (fill, border, note_radius(p))
}

fn paint_focus_outline(painter: &Painter, p: &Palette, rect: Rect) {
    let radius = if p.macos9 || p.win2k || p.nextstep { CornerRadius::ZERO } else { CornerRadius::same(8) };
    painter.rect_stroke(
        rect.expand(4.0),
        radius,
        Stroke::new(2.0, p.surface0.gamma_multiply(0.8)),
        egui::StrokeKind::Outside,
    );
    painter.rect_stroke(rect.expand(3.0), radius, Stroke::new(1.5, p.border_focus), egui::StrokeKind::Outside);
}

/// Layouts and paints a themed overlay card inside `within`, delegating vertical placement to `place_top`.
fn paint_note_box(
    painter: &Painter,
    p: &Palette,
    within: Rect,
    most: f32,
    lines: &[(&str, f32, Color32)],
    place: impl FnOnce(Rect, Vec2) -> Pos2,
) -> Rect {
    let inner = within.shrink(8.0);
    if inner.width() <= 24.0 || inner.height() <= 14.0 {
        return Rect::NOTHING;
    }
    let max_text = most.min(inner.width() - 24.0);
    let font = |i: usize, size| ui_font(if i == 0 { Weight::SemiBold } else { Weight::Regular }, size);
    let rows: Vec<_> = lines
        .iter()
        .filter(|(text, _, _)| !text.is_empty())
        .enumerate()
        .map(|(i, (text, size, color))| (truncated_galley(painter, text, font(i, *size), *color, max_text), *color))
        .collect();
    if rows.is_empty() {
        return Rect::NOTHING;
    }
    let size = Vec2::new(
        (rows.iter().map(|(row, _)| row.size().x).fold(0.0, f32::max) + 24.0).min(inner.width()),
        rows.iter().map(|(row, _)| row.size().y + 2.0).sum::<f32>() + 14.0,
    );
    let min = place(inner, size);
    let rect = Rect::from_min_size(min.round(), size);
    let (fill, border, radius) = note_chrome(p);
    painter.rect(rect, radius, fill, Stroke::new(1.0, border), egui::StrokeKind::Inside);
    if let Some(g) = p.glass {
        super::glass::paint_glass_overlay_chrome(painter, rect, f32::from(radius.nw), g, 0.85);
    }
    let mut y = rect.top() + 8.0;
    for (row, color) in rows {
        let next = y + row.size().y + 2.0;
        painter.galley(Pos2::new(rect.left() + 12.0, y), row, color);
        y = next;
    }
    rect
}

/// Places a themed overlay label above `anchor` when there is clear room above the top HUD
/// (`top_clearance`), otherwise flips it below `anchor` so high sky props (sun, moon, balloon)
/// never cover themselves or the top HUD.
fn paint_note_near(
    painter: &Painter,
    p: &Palette,
    anchor: Rect,
    within: Rect,
    top_clearance: f32,
    most: f32,
    lines: &[(&str, f32, Color32)],
) -> Rect {
    paint_note_box(painter, p, within, most, lines, |inner, size| {
        let left = (anchor.center().x - size.x * 0.5).min(inner.right() - size.x).max(inner.left());
        let above_top = anchor.top() - 8.0 - size.y;
        let below_top = anchor.bottom() + 8.0;
        let top = if above_top >= top_clearance.max(inner.top()) {
            above_top
        } else if below_top + size.y <= inner.bottom() {
            below_top
        } else {
            above_top.max(inner.top()).min((inner.bottom() - size.y).max(inner.top()))
        };
        Pos2::new(left, top)
    })
}

/// A themed overlay label above `bottom` with lines up to `most` wide, kept inside `within`.
fn paint_note(painter: &Painter, p: &Palette, bottom: Pos2, within: Rect, most: f32, lines: &[(&str, f32, Color32)]) -> Rect {
    paint_note_box(painter, p, within, most, lines, |inner, size| {
        let left = (bottom.x - size.x * 0.5).min(inner.right() - size.x).max(inner.left());
        let top = (bottom.y - size.y).max(inner.top());
        Pos2::new(left, top)
    })
}

fn show_close_button(ui: &mut Ui, p: &Palette, hud_bounds: Rect) -> (Rect, bool) {
    let close_box = ui_row(34.0);
    let close_rect = Rect::from_min_size(
        Pos2::new(hud_bounds.right() - 8.0 - close_box, hud_bounds.top() + 8.0).round(),
        Vec2::splat(close_box),
    );
    let (close_fill, close_border, close_radius) = note_chrome(p);
    ui.painter().rect(close_rect, close_radius, close_fill, Stroke::new(1.0, close_border), egui::StrokeKind::Inside);
    if let Some(g) = p.glass {
        super::glass::paint_glass_overlay_chrome(ui.painter(), close_rect, f32::from(close_radius.nw), g, 0.85);
    }
    let clicked = IconButton::new(Icon::X, "Close stroll")
        .shortcut("Esc")
        .show_at(ui, p, close_rect.center(), ui.scope_id().with("stroll_close"))
        .clicked();
    (close_rect, clicked)
}

fn summary(people: &[Person], home: usize) -> String {
    let count = |status| people.iter().filter(|person| person.status == status).count();
    let parts = [
        (count(AgentStatus::Running), "walking"),
        (count(AgentStatus::NeedsInput), "waving at you"),
        (count(AgentStatus::Failed), "in the rain"),
        (count(AgentStatus::Unread), "with a balloon for you"),
        (count(AgentStatus::RateLimited), "in the queue for ice cream"),
        (count(AgentStatus::Idle), "dozing"),
        (home, "at home"),
    ];
    let some = parts.into_iter().filter(|(n, _)| *n > 0).map(|(n, what)| format!("{n} {what}"));
    let text = some.collect::<Vec<_>>().join(", ");
    if text.is_empty() { "Nobody is out but the cat".to_owned() } else { text }
}

/// The local time, as far as the scene goes by it.
struct Now {
    hour: f32,
    secs: i64,
    /// On the last evening of the year, and in the first hours of the next one, true once it has begun.
    new_year: Option<bool>,
}

impl Now {
    fn read() -> Self {
        let now = jiff::Timestamp::now().to_zoned_datetime(jiff::tz::TimeZone::system());
        Self {
            hour: f32::from(now.hour()) + f32::from(now.minute()) / 60.0,
            secs: now.timestamp().as_second(),
            new_year: new_year(now.month(), now.day(), now.hour()),
        }
    }
}

fn new_year(month: i8, day: i8, hour: i8) -> Option<bool> {
    match (month, day) {
        (12, 31) if hour >= 18 => Some(false),
        (1, 1) if hour < 4 => Some(true),
        _ => None,
    }
}

fn format_clock(hour: f32) -> String {
    let total_mins = ((hour.rem_euclid(24.0)) * 60.0).round() as u32 % (24 * 60);
    format!("{:02}:{:02}", total_mins / 60, total_mins % 60)
}

/// Full-window promenade overlay when open.
pub fn show(ctx: &egui::Context, state: &mut AppState) {
    if state.command_center.open {
        // The palette takes the focus; keep the scene intact while it is open.
        return;
    }
    // It is put back at the end of the frame, which saves a copy.
    let Some(mut scene) = ctx.data_mut(|d| d.remove_temp::<Scene>(scene_id())) else {
        return;
    };
    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape)) {
        close(ctx, state);
        return;
    }
    let clock = Now::read();
    let live_hour = clock.hour;
    let mut wants_fireworks = false;
    ctx.input_mut(|i| {
        if i.consume_key(egui::Modifiers::NONE, Key::ArrowRight) {
            scene.nudge_hour(live_hour, 0.5);
        }
        if i.consume_key(egui::Modifiers::NONE, Key::ArrowLeft) {
            scene.nudge_hour(live_hour, -0.5);
        }
        if i.consume_key(egui::Modifiers::NONE, Key::T) {
            scene.cycle_time_preset();
        }
        if i.consume_key(egui::Modifiers::NONE, Key::R) {
            scene.hour_override = None;
        }
        wants_fireworks = i.consume_key(egui::Modifiers::NONE, Key::F);
        let wheel = i.smooth_scroll_delta.y;
        if wheel.abs() > 0.5 {
            scene.nudge_hour(live_hour, -wheel * 0.008);
        }
    });
    let now = ctx.input(|i| i.time);
    let still = !crate::motion::is_on();
    let dt = if still { 0.0 } else { (now - scene.last).clamp(0.0, 0.1) as f32 };
    let t = if still { STILL_AT } else { (now - scene.opened) as f32 };
    scene.last = now;
    scene.prune_effects(t);
    let boosting = t < scene.boat_boost_until;
    scene.boat_phase += dt * if boosting { 24.0 } else { 5.0 };

    let screen = ctx.viewport_rect();
    if !screen.is_positive() {
        ctx.data_mut(|d| d.insert_temp(scene_id(), scene));
        return;
    }
    let hour = scene.hour_override.unwrap_or(live_hour);
    let (top, low, dark) = sky(hour);
    let mut stage = Stage::new(screen, dark);
    let pointer = ctx.pointer_hover_pos();
    let toward = pointer.map_or(0.0, |at| (0.5 - (at.x - screen.left()) / screen.width().max(1.0)).clamp(-0.5, 0.5));
    scene.lean += (toward - scene.lean) * (1.0 - (-3.5 * dt).exp());
    // The other side of the bay also slides into place when the scene opens.
    let arrival = if still { 0.0 } else { (-2.6 * t).exp() };
    stage.far = (scene.lean * 16.0 + arrival * 9.0).clamp(-12.0, 12.0);
    let (orb, by_day) = celestial_pos(&stage, hour);
    let above = ((stage.horizon - orb.y) / 90.0).clamp(0.0, 1.0);
    let moon = sky::moon_phase(clock.secs);
    stage.light = (above > 0.0).then_some((orb, above * if by_day { 0.34 - 0.12 * dark } else { 0.16 }));
    let (people, home) = cast(state, &stage);
    scene.advance(&people, &stage, dt);
    if still {
        for person in &people {
            if let (Some(place), Some(walker)) = (person.place, scene.walkers.get_mut(&person.id)) {
                walker.at = place;
            }
        }
    }
    scene.look_up_errands(state, &people, t);
    let leader = people
        .iter()
        .find(|person| scene.life.dog.friend.as_ref() == Some(&person.id) && person.status == AgentStatus::Running)
        .or_else(|| people.iter().find(|person| person.status == AgentStatus::Running && person.follows.is_none()))
        .and_then(|person| Some((person.id.as_str(), *scene.walkers.get(&person.id)?)));
    scene.life.advance(&stage, scene.walkers.values(), leader, t, dt);
    if !still {
        scene.celebrate(state, &people, &stage, t);
        for splash in scene.dolphins.advance(&stage, t) {
            scene.add_ripple(splash.at, splash.born);
        }
        // On the night of the year the town sends up its own.
        let pause = match clock.new_year {
            Some(true) => 1.6,
            Some(false) => 9.0,
            None => f32::INFINITY,
        };
        let turn = t / pause;
        if wants_fireworks || (turn.floor() > ((t - dt) / pause).floor() && pause.is_finite()) {
            let x = if wants_fireworks { 0.5 } else { 0.12 + 0.76 * chance(turn as u32 * 3 + 1) };
            let gold = Color32::from_rgb(255, 205, 96);
            scene.show.launch(&stage, screen.left() + screen.width() * x, if wants_fireworks { 5 } else { 2 }, gold, t);
        }
        scene.show.prune(t);
    }
    let burns = t < scene.burner_until;
    scene.balloon_lift += (f32::from(u8::from(burns)) - scene.balloon_lift) * (1.0 - (-dt * if burns { 0.9 } else { 0.12 }).exp());

    let p = state.palette;
    let mut chosen = None;
    let mut wants_close = false;
    egui::Area::new(Id::unique("stroll_area")).fade_in(!still).order(egui::Order::Foreground).fixed_pos(screen.min).show(ctx, |ui| {
        ui.set_opacity(if still { 1.0 } else { (t / 0.35).clamp(0.0, 1.0) });
        // Block focus and clicks behind the scene.
        ctx.memory_mut(|m| m.set_modal_layer(ui.layer_id()));
        let bg_resp = ui.allocate_response(screen.size(), Sense::click());
        let painter = ui.painter().clone();
        let hud_bounds = screen.shrink(8.0);
        let Some(art) = scene.art.get() else {
            gradient(&painter, screen, top, low);
            let spinner_color = if dark < 0.35 { INK } else { Color32::WHITE };
            super::widgets::paint_spinner(&painter, screen.center(), 13.0, spinner_color, now);
            let loading_lines = [("Loading stroll…", 13.0, p.foreground)];
            paint_note(&painter, &p, screen.center() + Vec2::new(0.0, ui_row(58.0)), screen, ui_row(200.0), &loading_lines);
            let (_, closed) = show_close_button(ui, &p, hud_bounds);
            wants_close = closed;
            return;
        };
        let (orb_rect, sea_rect) = paint_sky(art, &painter, &stage, (top, low), (hour, moon), t, &scene);
        let fire = if burns { 1.0 } else { (0.6 * dark * (t * 0.8).sin() - 0.35).max(0.0) };
        let balloon_rect = sky::paint_balloon(art, &painter, &stage, scene.balloon_lift, fire, t);
        scene.show.paint(&painter, &stage, t);
        scene.dolphins.paint(art, &painter, &stage, t);
        let boat_rect = paint_boat(art, &painter, &stage, scene.boat_phase, boosting, t);
        paint_promenade(&painter, &stage, art, t);
        let cat_rect = scene.life.cat.paint(art, &painter, &stage, pointer, t);
        let queue = people.iter().any(|person| person.status == AgentStatus::RateLimited);
        let cart_rect = life::paint_vendor(art, &painter, &stage, queue, t);
        paint_fireflies(&painter, &stage, t);

        // Those in front cover those behind them. People always take a click first.
        let works = people.iter().any(|person| person.status == AgentStatus::Running);
        let encore = t < scene.life.encore;
        let orb_name = if by_day { "The sun" } else { sky::moon_name(moon) };
        let orb_resp = ui.interact(orb_rect, ui.scope_id().with("stroll_orb"), Sense::click_and_drag());
        orb_resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, orb_name));
        if orb_resp.has_focus() {
            paint_focus_outline(&painter, &p, orb_rect);
        }
        let balloon_resp = thing(ui, &p, balloon_rect, "Hot-air balloon");
        let boat_resp = thing(ui, &p, boat_rect, "Bay sloop");
        let cart_resp = thing(ui, &p, cart_rect, "Ice cream cart");
        let cat_resp = thing(ui, &p, cat_rect, "The sea-wall cat");

        enum Actor<'a> {
            Person(&'a Person),
            Bird(&'a life::Bird),
            Guitarist,
            Dog,
        }
        let mut order: Vec<(f32, Actor)> = people.iter().map(|person| (scene.walkers[&person.id].at.y, Actor::Person(person))).collect();
        order.extend(scene.life.flock.birds().iter().map(|bird| (bird.at.y, Actor::Bird(bird))));
        order.push((life::guitarist_at(&stage).y, Actor::Guitarist));
        order.extend(scene.life.dog.at().map(|at| (at.y, Actor::Dog)));
        order.sort_by(|a, b| a.0.total_cmp(&b.0));
        let (mut guitar_resp, mut dog_resp) = (None, None);
        let mut heads: Vec<(&str, Rect)> = Vec::new();
        let mut note = None;
        let mut hovered_any_person = false;
        for (_, actor) in order {
            let person = match actor {
                Actor::Person(person) => person,
                Actor::Bird(bird) => {
                    bird.paint(art, &painter, &stage, t);
                    continue;
                }
                Actor::Guitarist => {
                    let rect = life::paint_guitarist(art, &painter, &stage, works || encore, encore, t);
                    guitar_resp = Some((rect, thing(ui, &p, rect, "The guitarist")));
                    continue;
                }
                Actor::Dog => {
                    if let Some(rect) = scene.life.dog.paint(art, &painter, &stage, t) {
                        dog_resp = Some((rect, thing(ui, &p, rect, "The dog")));
                    }
                    continue;
                }
            };
            let walker = &scene.walkers[&person.id];
            let entry = &state.agents[&person.id];
            let arrived = person.place.is_some_and(|place| place.distance(walker.at) < 1.0);
            let look = Look {
                status: person.status,
                color: entry.identity().0,
                icon: Icon::for_provider(&entry.snapshot.provider),
                size: person.size,
                moves: !arrived && !(walker.talks > 0.0 && person.place.is_none()),
                seated: arrived && person.status == AgentStatus::Idle,
                waves: walker.talks > 0.0 && person.place.is_none(),
                cone: arrived && person.status == AgentStatus::RateLimited,
                seed: seed_of(&person.id),
            };
            if state.selected_agent_id.as_ref() == Some(&person.id) {
                // The chat that the user came from.
                let ring = Vec2::new(22.0, 6.5) * (1.0 + 0.05 * (t * 2.4).sin()) * person.size;
                let color = look.color.lerp_to_gamma(Color32::WHITE, 0.45);
                painter.add(Shape::ellipse_stroke(walker.at, ring, Stroke::new(2.0, color.gamma_multiply(0.9))));
            }
            let space = paint_person(art, ui, &stage, walker, &look, t);
            let bottom = space.center_top() - Vec2::new(0.0, 2.0);
            if walker.cheers > 0.0 {
                paint_words(&painter, bottom, "Done!", walker.cheers * 2.0);
            } else if look.waves {
                let words = GREETINGS[usize::from(walker.words) % GREETINGS.len()];
                paint_words(&painter, bottom, words, (walker.talks * 5.0).min((MEETING - walker.talks) * 6.0));
            } else if person.status == AgentStatus::Running {
                heads.push((person.id.as_str(), space));
            }
            let resp = ui.interact(space, ui.scope_id().with(&person.id), Sense::click());
            let title = entry.snapshot.display_title();
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, title));
            if resp.has_focus() {
                paint_focus_outline(&painter, &p, space);
            } else if resp.hovered() && state.selected_agent_id.as_ref() != Some(&person.id) {
                let ring = Vec2::new(20.0, 5.8) * person.size;
                painter.add(Shape::ellipse_stroke(walker.at, ring, Stroke::new(1.5, p.border_focus.gamma_multiply(0.75))));
            }
            if resp.hovered() || resp.has_focus() {
                hovered_any_person = true;
                ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
                note = Some((person.id.clone(), space));
            }
            if resp.clicked() {
                chosen = Some(person.id.clone());
            }
        }

        paint_errands(ui, &scene, &heads, t);

        if !hovered_any_person && (orb_resp.hovered() || orb_resp.dragged()) {
            ctx.set_cursor_icon(if orb_resp.dragged() { egui::CursorIcon::Grabbing } else { egui::CursorIcon::Grab });
        }
        if orb_resp.dragged() {
            let dx = orb_resp.drag_delta().x;
            let span = (screen.width() - 180.0).max(1.0);
            scene.nudge_hour(live_hour, dx / span * 13.0);
        } else if orb_resp.clicked() {
            scene.cycle_time_preset();
        }

        // What to say about the thing at the pointer or with the focus.
        let mut about: Option<(Rect, &str, String)> = None;
        let mut touched = |resp: &egui::Response, rect: Rect, name: &'static str, text: &dyn Fn() -> String| {
            if resp.hovered() || resp.has_focus() {
                about = Some((rect, name, text()));
            }
            resp.clicked()
        };
        if (orb_resp.hovered() || orb_resp.has_focus()) && !orb_resp.dragged() {
            touched(&orb_resp, orb_rect, orb_name, &|| "Drag to scrub time · click to cycle".to_owned());
        }
        if touched(
            &balloon_resp,
            balloon_rect,
            "Hot-air balloon",
            &|| if still { "Drifting across the bay" } else { "Click to fire the burner" }.to_owned(),
        ) && !still
        {
            scene.burner_until = t + 2.6;
        }
        if touched(
            &boat_resp,
            boat_rect,
            "Bay sloop",
            &|| if still { "Sailing across the bay" } else { "Click for a gust of wind" }.to_owned(),
        ) && !still
        {
            scene.boat_boost_until = t + 2.4;
            scene.add_ripple(boat_rect.center_bottom(), t);
        }
        let waiting = || match people.iter().filter(|person| person.status == AgentStatus::RateLimited).count() {
            0 => "Agents without quota queue here".to_owned(),
            1 => "1 agent waits for quota".to_owned(),
            n => format!("{n} agents wait for quota"),
        };
        touched(&cart_resp, cart_rect, "Ice cream cart", &waiting);
        let cat = scene.life.cat;
        if touched(&cat_resp, cat_rect, "The sea-wall cat", &|| cat.describe(t)) && !still {
            scene.life.cat.pet(t);
        }
        if let Some((rect, resp)) = guitar_resp {
            let mood = || match (works, still) {
                (true, true) => "Plays while your agents work",
                (false, true) => "Rests until someone works",
                (true, false) => "Plays while your agents work · click for an encore",
                (false, false) => "Rests until someone works · click for a song",
            }
            .to_owned();
            if touched(&resp, rect, "The guitarist", &mood) && !still {
                scene.life.encore = t + 7.0;
            }
        }
        if let Some((rect, resp)) = dog_resp {
            let friend = scene.life.dog.friend.as_ref().and_then(|id| state.agents.get(id));
            let mood = || friend.map_or_else(|| "Waits for someone to walk with".to_owned(), |entry| format!("Walks with {}", entry.snapshot.display_title()));
            if touched(&resp, rect, "The dog", &mood) && !still {
                scene.life.dog.call(t);
            }
        }

        let greeting = match hour {
            _ if clock.new_year == Some(true) => "¡Feliz año nuevo!",
            _ if clock.new_year == Some(false) => "The last stroll of the year",
            5.0..12.0 => "A morning stroll",
            12.0..18.0 => "An afternoon stroll",
            _ => "An evening stroll",
        };
        let text = summary(&people, home);
        let lines = [(greeting, 17.0, p.foreground), (text.as_str(), 13.0, p.foreground_muted)];
        let (close_rect, closed) = show_close_button(ui, &p, hud_bounds);
        wants_close = closed;
        let show_hint = screen.width() >= 480.0;
        let hint_rect = if show_hint {
            let clock_label = format_clock(hour);
            let time_line =
                if scene.hour_override.is_some() { format!("{clock_label} · T cycle · R live") } else { format!("{clock_label} · T / ← → time") };
            let keys = if still { "Esc back" } else { "F fireworks · Esc back" };
            let hint = [(time_line.as_str(), 12.0, p.foreground), (keys, 11.5, p.foreground_muted)];
            let hint_within = hud_bounds.with_max_x((close_rect.left() - 2.0).max(hud_bounds.left() + 80.0));
            let hint_max = (screen.width() * 0.42).clamp(ui_row(160.0), ui_row(260.0));
            let rect = paint_note(&painter, &p, hint_within.right_top(), hint_within, hint_max, &hint);
            if rect.is_positive() {
                let hint_resp = ui.interact(rect, ui.scope_id().with("stroll_time_hud"), Sense::click());
                hint_resp.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::Role::Button, true, format!("Time of day: {clock_label}"))
                });
                if hint_resp.has_focus() {
                    paint_focus_outline(&painter, &p, rect);
                } else if hint_resp.hovered() {
                    ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
                    let border = if p.high_contrast { p.border_focus } else { p.border_accent };
                    painter.rect_filled(rect, note_radius(&p), hover_fill(&p));
                    painter.rect_stroke(rect, note_radius(&p), Stroke::new(1.0, border), egui::StrokeKind::Inside);
                }
                if hint_resp.clicked() {
                    scene.cycle_time_preset();
                } else if hint_resp.secondary_clicked() {
                    scene.hour_override = None;
                }
                tooltip(hint_resp, &p, "Click to cycle time · Right-click for live time", None);
            }
            rect
        } else {
            Rect::NOTHING
        };
        let title_right = if hint_rect.is_positive() {
            hint_rect.left() - 10.0
        } else {
            close_rect.left() - 10.0
        }
        .max(hud_bounds.left() + 96.0);
        let title_within = hud_bounds.with_max_x(title_right);
        let title_max = (title_within.width() - 40.0).max(80.0);
        let title_rect = paint_note(&painter, &p, title_within.left_top(), title_within, title_max, &lines);
        if title_rect.is_positive() {
            let _ = ui.interact(title_rect, ui.scope_id().with("stroll_title_hud"), Sense::click());
        }

        // Paint hover/focus tooltips above the top HUD and flip below high sky props so nothing collides.
        let hud_bottom = title_rect
            .bottom()
            .max(hint_rect.bottom())
            .max(close_rect.bottom())
            + 8.0;
        if let Some((id, space)) = &note {
            let entry = &state.agents[id];
            let project_color = p.status_text(entry.identity().0, p.surface1);
            let lines = [
                (entry.snapshot.display_title(), 14.0, p.foreground),
                (&doing_at(state, id, clock.secs), 12.5, p.foreground_muted),
                (&entry.project_label, 12.0, project_color),
            ];
            paint_note_near(&painter, &p, *space, screen, hud_bottom, ui_row(340.0), &lines);
        } else if let Some((rect, name, text)) = &about {
            if !still && *name != "Ice cream cart" && !orb_resp.hovered() {
                ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            let lines = [(*name, 13.5, p.foreground), (text.as_str(), 12.0, p.foreground_muted)];
            paint_note_near(&painter, &p, *rect, screen, hud_bottom, ui_row(320.0), &lines);
        }

        // Click water for ripples, the night sky for a shooting star, and near the pigeons to scare them.
        if !still
            && bg_resp.clicked()
            && let Some(pos) = bg_resp.interact_pointer_pos()
            && !close_rect.contains(pos)
            && !hint_rect.contains(pos)
            && !title_rect.contains(pos)
        {
            if sea_rect.contains(pos) {
                scene.add_ripple(pos, t);
                // Whoever splashes about gets visitors.
                if scene.ripples.len() >= 3 && scene.ripples.len() % 3 == 0 {
                    scene.dolphins.call(pos.x, t + 0.5);
                }
            } else if pos.y < stage.horizon && stage.dark > 0.35 {
                scene.add_meteor(pos, t);
            } else if pos.y > stage.wall {
                scene.life.flock.startle(&stage, pos, 120.0, t);
            }
        }
    });
    if wants_close {
        close(ctx, state);
        return;
    }
    ctx.data_mut(|d| d.insert_temp(scene_id(), scene));
    if !still {
        crate::motion::next_frame(ctx);
    }
    if let Some(id) = chosen {
        close(ctx, state);
        state.select_agent(id);
    }
}

/// Something in the scene that does something when it is clicked.
fn thing(ui: &Ui, p: &Palette, rect: Rect, name: &'static str) -> egui::Response {
    let resp = ui.interact(rect, ui.scope_id().with(name), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
    if resp.has_focus() {
        paint_focus_outline(ui.painter(), p, rect);
    }
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stage() -> Stage {
        Stage::new(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 820.0)), 1.0)
    }

    fn person(id: &str, place: Option<Pos2>, follows: Option<(String, f32)>) -> Person {
        Person { id: id.into(), status: AgentStatus::Running, place, size: 1.0, follows }
    }

    #[test]
    fn waiting_for_art_settles_when_motion_is_off() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        crate::motion::tick(0.0, false);
        ctx.data_mut(|d| d.insert_temp(scene_id(), Scene::default()));
        for _ in 0..5 {
            ctx.run_ui(Default::default(), |ui| show(ui.ctx(), &mut state)).drop_without_applying_deltas();
        }
        assert!(is_open(&ctx));
        assert!(!ctx.has_requested_repaint());
    }

    #[test]
    fn the_sky_is_dark_at_night_and_changes_without_a_jump() {
        assert_eq!(sky(23.9).2, 1.0);
        assert_eq!(sky(12.0).2, 0.0);
        let mut last = sky(0.0).2;
        for i in 1..=2400_u16 {
            let dark = sky(f32::from(i) / 100.0).2;
            assert!((dark - last).abs() < 0.02, "at {i}");
            last = dark;
        }
    }

    #[test]
    fn someone_who_stops_working_walks_to_a_place_and_stays() {
        let (mut scene, stage) = (Scene::default(), stage());
        scene.advance(&[person("a", None, None)], &stage, 0.03);
        let place = Pos2::new(640.0, stage.benches);
        let start = scene.walkers["a"].at;
        let rests = [person("a", Some(place), None)];
        scene.advance(&rests, &stage, 0.03);
        assert!(scene.walkers["a"].at.distance(start) < 6.0);
        for _ in 0..600 {
            scene.advance(&rests, &stage, 0.03);
        }
        assert!(scene.walkers["a"].at.distance(place) < 1.0);
    }

    #[test]
    fn walkers_stay_around_the_view_and_children_keep_behind() {
        let (mut scene, stage) = (Scene::default(), stage());
        let people = [person("a", None, None), person("b", None, Some(("a".into(), 44.0)))];
        for _ in 0..5000 {
            scene.advance(&people, &stage, 0.05);
            let (a, b) = (scene.walkers["a"], scene.walkers["b"]);
            for x in [a.at.x, b.at.x] {
                assert!((-OFFSTAGE - 4.0..=1280.0 + OFFSTAGE + 4.0).contains(&x), "{x}");
            }
            let gap = (a.at.x - b.at.x).abs();
            assert!((gap - 44.0).abs() < 1.0 || gap > 1280.0, "{gap}");
        }
        scene.advance(&[], &stage, 0.05);
        assert!(scene.walkers.is_empty());
    }

    #[test]
    fn time_scrubbing_presets_and_effects_behave_cleanly() {
        let mut scene = Scene::default();
        scene.nudge_hour(23.75, 0.5);
        assert!((scene.hour_override.unwrap() - 0.25).abs() < 1e-4);
        assert_eq!(format_clock(scene.hour_override.unwrap()), "00:15");

        scene.hour_override = None;
        scene.cycle_time_preset();
        assert!(scene.hour_override.is_some());
        for _ in 0..4 {
            scene.cycle_time_preset();
        }
        assert!(scene.hour_override.is_none());

        scene.add_ripple(Pos2::new(100.0, 200.0), 1.0);
        scene.add_meteor(Pos2::new(300.0, 80.0), 1.0);
        scene.prune_effects(1.5);
        assert_eq!(scene.ripples.len(), 1);
        assert_eq!(scene.meteors.len(), 1);
        scene.prune_effects(3.0);
        assert!(scene.ripples.is_empty());
        assert!(scene.meteors.is_empty());
    }

    #[test]
    fn two_who_meet_stop_for_a_word_and_go_on() {
        let (mut scene, stage) = (Scene::default(), stage());
        let people = [person("a", None, None), person("b", None, None)];
        scene.advance(&people, &stage, 0.0);
        for (id, x, dir) in [("a", 500.0, 1.0), ("b", 600.0, -1.0)] {
            *scene.walkers.get_mut(id).unwrap() = Walker { at: Pos2::new(x, stage.walk), dir, ..Default::default() };
        }
        let (mut stood, mut talked) = (0.0, false);
        for _ in 0..400 {
            let before = scene.walkers["a"].at.x;
            scene.advance(&people, &stage, 0.02);
            if scene.walkers["a"].at.x == before {
                stood += 0.02;
                talked |= scene.walkers["b"].talks > 0.0;
            }
        }
        assert!(talked && (1.0..3.0).contains(&stood), "{stood}");
        assert!(scene.walkers["a"].at.x > scene.walkers["b"].at.x, "they passed each other");
    }

    #[test]
    fn a_finished_turn_sends_up_rockets_and_a_failed_one_does_not() {
        let (_, mut state) = crate::ui::tests::test_ctx_and_state();
        let stage = stage();
        for (status, wants) in [("idle", true), ("error", false)] {
            let mut scene = Scene::default();
            for status in ["running", status] {
                state.agents.get_mut("agent-0").unwrap().snapshot.status = status.into();
                let (people, _) = cast(&state, &stage);
                scene.advance(&people, &stage, 0.02);
                scene.celebrate(&state, &people, &stage, 1.0);
            }
            assert_eq!(!scene.show.is_empty(), wants, "{status}");
        }
    }

    #[test]
    fn an_agent_says_what_it_reports_and_only_news_shows_again() {
        let (_, mut state) = crate::ui::tests::test_ctx_and_state();
        let report = |state: &mut AppState, percent: u8, status: &str| {
            let progress = serde_json::json!({ "percent": percent, "status": status });
            state.agents.get_mut("agent-0").unwrap().snapshot.metadata.insert(crate::protocol::AGENT_PROGRESS_METADATA_KEY.into(), progress);
        };
        assert!(errand(&state, "agent-0").is_none());
        report(&mut state, 40, "Writing tests");
        let (people, _) = cast(&state, &stage());
        let mut scene = Scene::default();
        scene.look_up_errands(&state, &people, 1.0);
        scene.look_up_errands(&state, &people, 3.0);
        assert_eq!((scene.errands["agent-0"].text.as_str(), scene.errands["agent-0"].since), ("Writing tests · 40%", 1.0));
        report(&mut state, 60, "Fixing lints");
        scene.look_up_errands(&state, &people, 5.0);
        assert_eq!(scene.errands["agent-0"].since, 5.0);
    }

    #[test]
    fn the_year_ends_in_the_evening_and_begins_at_midnight() {
        assert_eq!(new_year(12, 31, 17), None);
        assert_eq!(new_year(12, 31, 23), Some(false));
        assert_eq!(new_year(1, 1, 0), Some(true));
        assert_eq!(new_year(1, 1, 4), None);
        assert_eq!(new_year(6, 30, 23), None);
    }

    #[test]
    fn needs_input_without_permission_detail_has_clean_copy() {
        let (_, mut state) = crate::ui::tests::test_ctx_and_state();
        let entry = state.agents.get_mut("agent-0").unwrap();
        entry.snapshot.status = "running".into();
        entry.snapshot.pending_permissions = Some(vec![crate::protocol::AgentPermissionRequest {
            id: "p1".into(),
            title: Some(String::new()),
            ..Default::default()
        }]);
        let line = doing(&state, "agent-0");
        assert_eq!(line, "Waiting for your input");
        assert!(!line.ends_with(':'));
    }

    #[test]
    fn close_button_exits_stroll_and_hud_uses_stroll_copy() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        ctx.enable_accesskit();
        open(&ctx);
        let run = |state: &mut AppState, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(980.0, 720.0))),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| show(ui.ctx(), state));
            let tree = out.platform_output.accesskit_update.take().unwrap();
            let texts: Vec<String> = out
                .shapes
                .iter()
                .filter_map(|item| match &item.shape {
                    egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                    _ => None,
                })
                .collect();
            out.drop_without_applying_deltas();
            (tree, texts)
        };
        let (tree, texts) = run(&mut state, vec![]);
        assert!(is_open(&ctx));
        assert!(
            !texts.iter().any(|t| t.to_ascii_lowercase().contains("paseo")),
            "HUD copy should use stroll rather than paseo: {texts:?}"
        );
        let close_pos = tree
            .nodes
            .iter()
            .find_map(|(_, node)| {
                (node.label() == Some("Close stroll")).then(|| {
                    let b = node.bounds().unwrap();
                    Pos2::new((b.x0 + b.x1) as f32 * 0.5, (b.y0 + b.y1) as f32 * 0.5)
                })
            })
            .expect("Close stroll button");
        run(&mut state, vec![egui::Event::PointerMoved(close_pos)]);
        for pressed in [true, false] {
            run(
                &mut state,
                vec![egui::Event::PointerButton {
                    pos: close_pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
        }
        assert!(!is_open(&ctx));
    }

    #[test]
    fn standing_agents_spread_evenly_when_capped() {
        let (_, mut state) = crate::ui::tests::test_ctx_and_state();
        state.agents.clear();
        state.sorted_agent_ids.clear();
        // 50 running + 20 failed = 70 total, so only 10 failed fit in MOST (60).
        for i in 0..70 {
            let id = format!("agent-{i}");
            let status = if i < 50 { "running" } else { "error" };
            let snap = serde_json::from_value(serde_json::json!({
                "id": id,
                "title": id,
                "status": status,
                "cwd": "/repo",
            }))
            .unwrap();
            state.agents.insert(id.clone(), crate::state::AgentEntry::from_snapshot(snap, None));
            state.sorted_agent_ids.push(id);
        }
        let stage = stage();
        let (people, home) = cast(&state, &stage);
        assert_eq!(people.len(), MOST);
        assert_eq!(home, 10);
        let xs: Vec<f32> = people
            .iter()
            .filter(|person| person.status == AgentStatus::Failed)
            .map(|person| person.place.unwrap().x)
            .collect();
        assert_eq!(xs.len(), 10);
        let left = life::guitarist_at(&stage).x.max(stage.view.left()) + 40.0;
        let expected_mid = (left + stage.view.right()) * 0.5;
        let actual_mid = (xs.first().unwrap() + xs.last().unwrap()) * 0.5;
        assert!((actual_mid - expected_mid).abs() < 1.0, "{actual_mid} vs {expected_mid}");
    }

    #[test]
    fn time_hud_click_cycles_preset_and_loading_state_exposes_close_button() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        ctx.enable_accesskit();

        // Loading state (no art yet) still exposes Close stroll button.
        ctx.data_mut(|d| d.insert_temp(scene_id(), Scene::default()));
        let run = |state: &mut AppState, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(980.0, 720.0))),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| show(ui.ctx(), state));
            let tree = out.platform_output.accesskit_update.take().unwrap();
            out.drop_without_applying_deltas();
            tree
        };
        let tree = run(&mut state, vec![]);
        let close_pos = tree
            .nodes
            .iter()
            .find_map(|(_, node)| {
                (node.label() == Some("Close stroll")).then(|| {
                    let b = node.bounds().unwrap();
                    Pos2::new((b.x0 + b.x1) as f32 * 0.5, (b.y0 + b.y1) as f32 * 0.5)
                })
            })
            .expect("Close stroll button while loading");
        run(&mut state, vec![egui::Event::PointerMoved(close_pos)]);
        for pressed in [true, false] {
            run(
                &mut state,
                vec![egui::Event::PointerButton {
                    pos: close_pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
        }
        assert!(!is_open(&ctx));

        // Loaded scene: clicking the time HUD cycles the time preset, secondary click resets to live.
        open(&ctx);
        let tree = run(&mut state, vec![]);
        let time_pos = tree
            .nodes
            .iter()
            .find_map(|(_, node)| {
                node.label()
                    .is_some_and(|label| label.starts_with("Time of day:"))
                    .then(|| {
                        let b = node.bounds().unwrap();
                        Pos2::new((b.x0 + b.x1) as f32 * 0.5, (b.y0 + b.y1) as f32 * 0.5)
                    })
            })
            .expect("Time of day HUD button");
        run(&mut state, vec![egui::Event::PointerMoved(time_pos)]);
        for pressed in [true, false] {
            run(
                &mut state,
                vec![egui::Event::PointerButton {
                    pos: time_pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
        }
        assert!(ctx.data(|d| d.get_temp::<Scene>(scene_id())).unwrap().hour_override.is_some());

        for pressed in [true, false] {
            run(
                &mut state,
                vec![egui::Event::PointerButton {
                    pos: time_pos,
                    button: egui::PointerButton::Secondary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
        }
        assert!(ctx.data(|d| d.get_temp::<Scene>(scene_id())).unwrap().hour_override.is_none());
    }

    #[test]
    fn doing_falls_back_cleanly_on_blank_errors_and_multiline_permissions() {
        let (_, mut state) = crate::ui::tests::test_ctx_and_state();
        let entry = state.agents.get_mut("agent-0").unwrap();
        entry.snapshot.status = "error".into();
        entry.snapshot.last_error = Some("   \n\t  ".into());
        assert_eq!(doing(&state, "agent-0"), "Failed");

        entry.snapshot.last_error = Some("\n  Connection reset  \nstack trace".into());
        assert_eq!(doing(&state, "agent-0"), "Connection reset");
    }

    #[test]
    fn errand_lookup_recovers_after_backward_clock_jump() {
        let (_, mut state) = crate::ui::tests::test_ctx_and_state();
        let report = |state: &mut AppState, status: &str| {
            let progress = serde_json::json!({ "percent": 50, "status": status });
            state.agents.get_mut("agent-0").unwrap().snapshot.metadata.insert(crate::protocol::AGENT_PROGRESS_METADATA_KEY.into(), progress);
        };
        report(&mut state, "Still step");
        let (people, _) = cast(&state, &stage());
        let mut scene = Scene::default();
        scene.look_up_errands(&state, &people, STILL_AT);
        assert_eq!(scene.errands["agent-0"].text, "Still step · 50%");

        report(&mut state, "Live step");
        scene.look_up_errands(&state, &people, 2.0);
        assert_eq!(scene.errands["agent-0"].text, "Live step · 50%");
        assert_eq!(scene.errands["agent-0"].since, 2.0);
    }

    #[test]
    fn hover_note_flips_below_high_sky_props_to_clear_top_hud() {
        let (ctx, state) = crate::ui::tests::test_ctx_and_state();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(980.0, 720.0));
        let high_orb = Rect::from_center_size(Pos2::new(490.0, 70.0), Vec2::splat(64.0));
        let mut placed = Rect::NOTHING;
        let out = ctx.run_ui(
            egui::RawInput { screen_rect: Some(screen), ..Default::default() },
            |ui| {
                let lines = [
                    ("The sun", 13.5, state.palette.foreground),
                    ("Drag to scrub time", 12.0, state.palette.foreground_muted),
                ];
                placed = paint_note_near(ui.painter(), &state.palette, high_orb, screen, 76.0, 320.0, &lines);
            },
        );
        out.drop_without_applying_deltas();
        assert!(
            placed.top() >= high_orb.bottom(),
            "tooltip {placed:?} should flip below high sky prop {high_orb:?}"
        );
    }
}
