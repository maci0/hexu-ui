//! The agents as a galaxy. Projects are star systems around the user, a working agent is a star
//! and a resting one a planet, its size is the length of its history, and messages fly between
//! them. The same picture turns between 3D and 2D, and the time line replays how it came about.

pub(in crate::ui) mod atlas;
pub(in crate::ui) mod gpu;
mod skybox;
mod views;

use crate::config::GraphMode;

use crate::agent_graph::{
    AgentGraph, BUCKETS, Body, Galaxy, Link, LinkKind, MOST_LINES, NameSide, System, Vec3, chance, radius_of,
};
use crate::display::{format_compact_count, plural, relative_time};
use crate::icons::Icon;
use crate::motion;
use crate::protocol::AgentStatus;
use crate::state::{AppState, ConnectionState};
use crate::theme::{Palette, ThemeKind, ui_font, ui_row};
use crate::ui::frame_stats::STRIP;
use crate::ui::widgets::{
    ButtonKind, IconButton, TextButton, cached_no_wrap_galley, elided_galley, hover_fill, menu_separator,
    paint_cached_text, paint_focus_ring, paint_icon, paint_icon_at, paint_meter, paint_meter_mark, paint_provider,
    paint_spinner, paint_truncated_text, segmented_control, tessellated, truncated_galley, MenuRow, menu_caption,
    menu_note, menu_row,
};
use atlas::{BALL, CIRCLE, Canvas, NEBULAE, Planet, RAYS, Wrap, light, surface_of};
use egui::{
    Align2, Color32, CornerRadius, Galley, Key, Mesh, Modifiers, Painter, PointerButton, Pos2, Rect,
    Sense, Shape, Stroke, TextureId, Ui, Vec2, WidgetInfo,
};
use fastframe_fonts::Weight;
use gpu::{LinkLook, Picture, Press};
use std::f32::consts::{FRAC_PI_2, PI, TAU};
use std::sync::{Arc, LazyLock};
use std::thread::JoinHandle;
use std::time::Duration;

const SKY: Color32 = Color32::from_rgb(6, 7, 12);
/// The light of the user.
const WARM: Color32 = Color32::from_rgb(255, 226, 178);
/// Size of the icon before the name of an agent that calls.
const STATUS_ICON: f32 = 14.0;

const MARGIN: f32 = 14.0;
const CARD_WIDTH: f32 = 296.0;
const BAR_HEIGHT: f32 = 58.0;
/// Full timeline replay duration (s).
const REPLAY_SECS: f64 = 30.0;
/// Bodies with a name at once.
const MOST_NAMES: usize = 26;
/// Text size of the names of agents.
const NAME_SIZE: f32 = 12.5;
/// Rows of connections in the card.
const LISTED: usize = 6;
/// How far above the middle of the view the camera looks in 3D, where the disc comes closer
/// towards the bottom. A share of the height.
const RAISED: f32 = 0.09;
/// Radius in points where a turning map replaces the small lit disc.
const DETAIL: f32 = 16.0;
/// How fast the dust turns, in radians a second.
const DUST_SPEED: f64 = 0.006;
/// How long the pointer rests on an agent before it lights up, and how long it stays lit after that.
const DWELL: f64 = 0.12;
const LINGER: f64 = 0.25;
/// How fast lights and names fade.
const FADE: f32 = 9.0;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Camera {
    yaw: f32,
    pitch: f32,
    dist: f32,
    target: Vec3,
    /// 0 in 3D, 1 in 2D.
    flat: f32,
}

/// Where a point is on the screen.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Seen {
    at: Pos2,
    /// Points per unit there.
    scale: f32,
    /// Away from the viewer, from the point the camera looks at.
    depth: f32,
}

impl Camera {
    /// The angles in use: 2D looks straight down with north up.
    fn angles(&self) -> (f32, f32) {
        let flat = smooth(self.flat);
        (self.yaw * (1.0 - flat), egui::lerp(self.pitch..=FRAC_PI_2, flat))
    }

    /// Camera look-at target.
    fn middle(&self, view: Rect) -> Pos2 {
        view.center() - Vec2::new(0.0, RAISED * view.height() * (1.0 - smooth(self.flat)))
    }

    #[cfg(test)]
    fn see(&self, view: Rect, at: Vec3) -> Option<Seen> {
        self.lens(view).see(at)
    }

    fn lens(&self, view: Rect) -> Lens {
        let (yaw, pitch) = self.angles();
        Lens {
            yaw: yaw.sin_cos(),
            pitch: pitch.sin_cos(),
            front: yaw.cos().atan2(yaw.sin()) + FRAC_PI_2,
            rise: 1.0 - smooth(self.flat),
            target: self.target,
            dist: self.dist,
            middle: self.middle(view),
            focal: focal(view),
        }
    }

    /// Whether it is still on its way to `goal`.
    fn differs(&self, goal: &Self, is_flat: bool) -> bool {
        (self.dist / goal.dist).ln().abs() > 0.004
            || (self.target - goal.target).length() > self.dist * 0.002
            || (self.yaw - goal.yaw).abs() > 0.02
            || (self.pitch - goal.pitch).abs() > 0.004
            || self.flat != f32::from(u8::from(is_flat))
    }

    fn zoom_at(&mut self, view: Rect, at: Pos2, dist: f32) {
        let offset = self.step(view, at - self.middle(view));
        self.target = self.target + offset * (1.0 - dist / self.dist);
        self.dist = dist;
    }

    /// The step on the plane of the screen that moves the picture by `by` points.
    fn step(&self, view: Rect, by: Vec2) -> Vec3 {
        let (yaw, pitch) = self.angles();
        let by = by * (self.dist / focal(view));
        let right = Vec3::new(yaw.cos(), 0.0, -yaw.sin());
        let up = Vec3::new(yaw.sin() * pitch.sin(), pitch.cos(), yaw.cos() * pitch.sin());
        right * by.x - up * by.y
    }
}

/// The camera of one frame, with what is the same for every point.
#[derive(Clone, Copy)]
struct Lens {
    /// Sine and cosine.
    yaw: (f32, f32),
    pitch: (f32, f32),
    /// Where a context ring starts, as an angle on the disc.
    front: f32,
    rise: f32,
    target: Vec3,
    dist: f32,
    middle: Pos2,
    focal: f32,
}

impl Lens {
    fn see(&self, at: Vec3) -> Option<Seen> {
        let ((yaw_sin, yaw_cos), (pitch_sin, pitch_cos)) = (self.yaw, self.pitch);
        let rel = at - self.target;
        let (x, y, z) = (rel.x * yaw_cos - rel.z * yaw_sin, rel.y * self.rise, rel.x * yaw_sin + rel.z * yaw_cos);
        let depth = z * pitch_cos - y * pitch_sin;
        let away = self.dist + depth * self.rise;
        if away < self.dist * 0.06 + 4.0 {
            return None;
        }
        let scale = self.focal / away;
        let up = y * pitch_cos + z * pitch_sin;
        Some(Seen { at: self.middle + Vec2::new(x, -up) * scale, scale, depth })
    }

    /// The part of a context ring between two shares of it.
    fn sweep(&self, from: f32, to: f32, steps: u16) -> Sweep {
        Sweep { start: self.front + from * TAU, end: self.front + to * TAU, steps }
    }

    /// Whether the camera sees every point within `radius` of `at`.
    fn clears(&self, at: Vec3, radius: f32) -> bool {
        self.see(at).is_some_and(|seen| {
            self.dist + (seen.depth - radius) * self.rise >= self.dist * 0.06 + 4.0
        })
    }
}

/// A part of a circle on the disc, between two angles.
struct Sweep {
    start: f32,
    end: f32,
    steps: u16,
}

impl Sweep {
    /// Cosine and sine of its points.
    fn points(&self) -> impl Iterator<Item = (f32, f32)> + use<> {
        let (ends, steps) = (self.start..=self.end, self.steps);
        (0..=steps).map(move |step| {
            let turn = egui::lerp(ends.clone(), f32::from(step) / f32::from(steps));
            (turn.cos(), turn.sin())
        })
    }
}

/// The way of a link: from one end to the other, pulled towards the point between them.
struct Curve {
    from: Vec3,
    middle: Vec3,
    to: Vec3,
}

impl Curve {
    fn at(&self, way: f32) -> Vec3 {
        self.from.lerp(self.middle, way).lerp(self.middle.lerp(self.to, way), way)
    }
}

/// A speck of the dust between the systems.
struct Dust {
    turn: f32,
    way: f32,
    lift: f32,
    size: f32,
    color: Color32,
}

/// Two arms of dust that wind around the user.
static DUST: LazyLock<Vec<Dust>> = LazyLock::new(|| {
    (0..900_u32)
        .map(|i| {
            let way = 0.06 + 1.05 * chance(i * 4 + 20).powf(0.7);
            let arm = f32::from(u8::from(i % 2 == 0)) * PI;
            let loose = (chance(i * 4 + 21) - 0.5) * (0.5 + 1.0 * chance(i * 4 + 22));
            let cool = Color32::from_rgb(116, 142, 214);
            let tint = WARM.lerp_to_gamma(cool, (way * 1.7).min(1.0));
            Dust {
                turn: arm + way * 4.6 + loose,
                way,
                lift: (chance(i * 4 + 23) - 0.5) * 34.0,
                size: 2.2 + 4.0 * chance(i + 60),
                color: light(tint, 0.15 + 0.15 * chance(i + 61)),
            }
        })
        .collect()
});

const WHOLE: Sweep = Sweep { start: 0.0, end: TAU, steps: 72 };
static ROUND: LazyLock<Vec<(f32, f32)>> = LazyLock::new(|| WHOLE.points().collect());

/// The bars of the time line, kept while they look the same.
#[derive(Default)]
struct Bars {
    /// Where they are, how many are past, the scale, colors, and how shapes become triangles.
    of: Option<(Rect, usize, f32, [Color32; 2], egui::epaint::TessellationOptions)>,
    activity: Vec<f32>,
    mesh: Arc<Mesh>,
}

impl Bars {
    fn mesh(
        &mut self,
        ctx: &egui::Context,
        rect: Rect,
        head: f32,
        activity: &[f32],
        past_color: Color32,
        future_color: Color32,
    ) -> Arc<Mesh> {
        let columns = ((rect.width() / 3.5) as usize).clamp(1, BUCKETS);
        let step = rect.width() / columns as f32;
        let left = |i: usize| rect.left() + i as f32 * step;
        let past = (0..columns).take_while(|i| left(*i) < head).count();
        let colors = [past_color, future_color];
        let of = Some((rect, past, ctx.pixels_per_point(), colors, ctx.tessellation_options(|options| *options)));
        if self.of != of || self.activity != activity {
            let bars = (0..columns).map(|i| {
                // Keep short activity spikes visible when several buckets share a column.
                let range = i * BUCKETS / columns..(i + 1) * BUCKETS / columns;
                let peak = activity[range].iter().copied().fold(0.0, f32::max).sqrt();
                let tall = 2.0 + (rect.height() - 2.0) * peak;
                let size = Vec2::new((step - 1.0).max(1.0), tall);
                let color = if i < past {
                    past_color.gamma_multiply(0.32 + peak * 0.64)
                } else {
                    future_color.gamma_multiply(0.20 + peak * 0.24)
                };
                Shape::rect_filled(Rect::from_min_size(Pos2::new(left(i), rect.bottom() - tall), size), 1.0, color)
            });
            self.mesh = Arc::new(tessellated(ctx, Shape::Vec(bars.collect())));
            (self.of, self.activity) = (of, activity.to_vec());
        }
        self.mesh.clone()
    }
}

/// The sign of an agent that waits. The alert is the error sign in the Windows 2000 theme.
fn waiting_icon() -> Icon {
    if crate::win2k::is_active() { Icon::MessageCircleQuestionMark } else { Icon::CircleAlert }
}

fn body_status(p: Palette, body: &Body, muted: Color32) -> (Icon, Color32, &'static str) {
    if body.archived {
        return (Icon::Archive, muted, "Archived");
    }
    match body.status {
        AgentStatus::NeedsInput => (waiting_icon(), p.dot_warning, "Waiting for you"),
        AgentStatus::Running => (Icon::Zap, p.dot_running, "Working"),
        AgentStatus::Failed => (Icon::CircleX, p.dot_danger, "Failed"),
        AgentStatus::RateLimited => (Icon::Gauge, p.dot_rate_limit, "Rate limited"),
        AgentStatus::Unread => (Icon::CircleCheck, p.dot_success, "Finished"),
        AgentStatus::Idle => (Icon::Circle, muted, "Idle"),
    }
}

fn focal(view: Rect) -> f32 {
    view.height().max(view.width() * 0.6)
}

fn smooth(t: f32) -> f32 {
    t * t * (3.0 - 2.0 * t)
}

/// What the thread that prepares the graph hands over: its atlas, the sky, and what draws them.
type Drawn = (skybox::Loaded, Option<skybox::Loaded>, Option<Press>);

/// Reusable per-frame scratch and text caches for [`View`].
#[derive(Default)]
struct FrameScratch {
    discs: Vec<NameDisc>,
    cells: Vec<usize>,
    links: Vec<(usize, usize)>,
    taken: Vec<Rect>,
    systems: Vec<usize>,
    system_named: Vec<bool>,
    body_sides: Vec<Option<NameSide>>,
    row_height: Option<(u32, u32, f32)>,
    title_rect: Option<Rect>,
    title_cache: Option<(TitleCacheKey, String, String)>,
    axis_cache: Option<((i64, i64, u32), String, [String; 3])>,
    clock_cache: Option<(i64, String, String)>,
}

#[derive(Clone, PartialEq, Eq)]
struct TitleCacheKey {
    only: Option<usize>,
    read: usize,
    all: usize,
    is_connected: bool,
    agents: usize,
    messages: usize,
    entries_bits: u64,
}

/// How the user looks at the graph.
pub struct View {
    now: Camera,
    goal: Camera,
    is_flat: bool,
    /// User moved camera manually (disables auto-framing).
    moved: bool,
    /// The camera stays with the chosen agent.
    follows: bool,
    selected: Option<String>,
    /// The agent under the pointer, and since when.
    aimed: (Option<String>, f64),
    /// The agent the pointer rests on.
    lit: Option<String>,
    /// Dimming behind the highlighted agent.
    dim: f32,
    /// The past moment on screen, in Unix seconds.
    time: Option<f64>,
    playing: bool,
    legend: bool,
    archived: bool,
    /// Last frame and interaction times (s since startup).
    drawn: f64,
    touched: f64,
    /// Elapsed motion time, excluding stalls and pauses.
    animation: f64,
    /// Frame scratch. Neither list retains projected values for the next frame.
    projected: Vec<Shown>,
    clarity: Vec<f32>,
    scratch: FrameScratch,
    /// Sky viewport rect.
    rect: Rect,
    /// Where the card was, so that the picture below it does not react.
    card: Rect,
    texture: Option<skybox::Texture>,
    skybox: Option<skybox::Texture>,
    drawing: Option<JoinHandle<Option<Drawn>>>,
    /// Detached workers finish only while their view can still receive the textures.
    owner: Arc<()>,
    /// Draws the picture on the GPU, if it can.
    press: Option<Arc<Press>>,
    /// The last two. The next one takes the memory of the older, as the newer may still be drawn.
    pictures: [Arc<Picture>; 2],
    mesh: Arc<Mesh>,
    /// How the surface lies on each planet, by body.
    wraps: Vec<Wrap>,
    bars: Bars,
    roster: views::Roster,
    platinum: views::platinum::Desktop,
    unix3d: views::unix3d::World,
}

impl Default for View {
    fn default() -> Self {
        let camera = Camera { yaw: 0.6, pitch: 0.56, dist: 60.0, target: Vec3::default(), flat: 0.0 };
        Self {
            now: camera,
            goal: camera,
            is_flat: false,
            moved: false,
            follows: false,
            selected: None,
            aimed: (None, 0.0),
            lit: None,
            dim: 0.0,
            time: None,
            playing: false,
            legend: false,
            archived: true,
            drawn: 0.0,
            animation: 0.0,
            projected: Vec::new(),
            clarity: Vec::new(),
            scratch: FrameScratch::default(),
            touched: 0.0,
            rect: Rect::NOTHING,
            card: Rect::NOTHING,
            texture: None,
            skybox: None,
            drawing: None,
            owner: Arc::new(()),
            press: None,
            pictures: Default::default(),
            mesh: Arc::default(),
            wraps: Vec::new(),
            bars: Bars::default(),
            roster: views::Roster::default(),
            platinum: Default::default(),
            unix3d: Default::default(),
        }
    }
}

impl View {
    /// Resets the camera framing and clears the active selection or timeline replay.
    pub(crate) fn reset_view(&mut self) {
        self.platinum = Default::default();
        self.unix3d = Default::default();
        self.moved = false;
        self.follows = false;
        self.selected = None;
        self.time = None;
        self.playing = false;
    }

    pub(crate) const fn is_flat(&self) -> bool {
        self.is_flat
    }

    pub(crate) fn set_flat(&mut self, flat: bool) {
        self.is_flat = flat;
    }

    /// Leaves the past or the chosen agent. Returns whether there was one.
    pub fn step_back(&mut self) -> bool {
        if self.time.take().is_some() {
            self.playing = false;
            return true;
        }
        self.follows = false;
        self.selected.take().is_some() || self.unix3d.clear_plaza()
    }

    /// Prepare the graph atlas and skybox off the UI thread on first open.
    pub(in crate::ui) fn texture(&mut self, ctx: &egui::Context) -> Option<TextureId> {
        if self.texture.is_none() {
            let done = self.drawing.take_if(|drawing| drawing.is_finished()).map(JoinHandle::join);
            let images = match done {
                Some(Ok(image)) => image,
                Some(Err(_)) => return None,
                None if self.drawing.is_some() => None,
                None => {
                    let thread = std::thread::Builder::new().name("hexu-graph".into());
                    let limit = ctx.input(|input| input.max_texture_side) as u32;
                    let render = crate::pane::render_state();
                    let owner = Arc::downgrade(&self.owner);
                    let draw = move || {
                        let render = render.as_ref();
                        let sky = skybox::image(limit);
                        let atlas = atlas::draw(|| owner.strong_count() != 0)?;
                        let sky = sky.map(|map| skybox::Loaded::new(map, true, render));
                        let press = render.and_then(|render| Press::new(render, &DUST));
                        Some((skybox::Loaded::new(atlas, false, render), sky, press))
                    };
                    self.drawing = thread.spawn(draw.clone()).ok();
                    self.drawing.is_none().then(draw).flatten()
                }
            };
            if let Some((atlas, sky, press)) = images {
                self.press = press.map(Arc::new);
                self.texture = Some(atlas.texture(ctx, "agent-graph"));
                self.skybox = sky.map(|map| map.texture(ctx, "agent-graph-skybox"));
            }
        }
        self.texture.as_ref().map(skybox::Texture::id)
    }

    /// Whether the pictures it draws with are there.
    #[cfg(feature = "bench")]
    pub fn is_ready(&self) -> bool {
        self.texture.is_some()
    }

    /// Keep the transition from fallback lines to textured silk outside measured frames.
    #[cfg(feature = "bench")]
    pub fn prepare_bench_texture(&mut self, ctx: &egui::Context) {
        let start = crate::time::Instant::now();
        while self.texture(ctx).is_none() {
            assert!(start.elapsed().as_secs() < 60, "graph texture did not load");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    fn select(&mut self, body: &Body) {
        self.selected = Some(body.id.clone());
        (self.follows, self.moved) = (true, true);
        self.goal.target = body.at;
        // Close enough to see its surface, far enough to see its neighbours.
        let size = radius_of(body.entries.unwrap_or(0) as f32);
        self.goal.dist = (focal(self.rect) * size / 58.0).max(210.0).min(self.goal.dist);
    }

    fn look_at(&mut self, at: Vec3, radius: f32) {
        (self.moved, self.follows) = (true, false);
        self.goal.target = at;
        self.goal.dist = fitting(self.rect, radius, self.is_flat);
    }

    fn orbiting(&self, time: f64) -> bool {
        !self.is_flat && !self.follows && self.lit.is_none() && time - self.touched > 3.0
    }

    /// Lights the agent `under` the pointer once it rests there. One that the pointer only passes does not
    /// count, and neither does one that turns below a pointer that was not `moved`.
    fn aim(&mut self, under: Option<&str>, moved: bool, now: f64) {
        if self.aimed.0.as_deref() != under {
            self.aimed = (under.map(ToOwned::to_owned), now);
        }
        let rested = now - self.aimed.1;
        let is_due = if under.is_some() { moved && rested >= DWELL } else { rested >= LINGER };
        if is_due && self.lit != self.aimed.0 {
            self.lit.clone_from(&self.aimed.0);
        }
    }

    /// Eases the camera to where it should be.
    fn glide(&mut self, galaxy: &Galaxy, extent: (Vec3, f32), dt: f32) {
        if !self.moved {
            let (middle, radius) = extent;
            self.goal.target = middle;
            self.goal.dist = fitting(self.rect, radius, self.is_flat);
        }
        if self.follows
            && let Some(at) = self.selected.as_ref().and_then(|id| galaxy.find(id))
            && self.time.is_none_or(|t| galaxy.bodies[at].created <= t as i64)
        {
            self.goal.target = galaxy.bodies[at].at;
        }
        let turned = (self.goal.yaw / TAU).round() * TAU;
        if turned != 0.0 {
            self.goal.yaw -= turned;
            self.now.yaw -= turned;
        }
        let ease = |speed: f32| 1.0 - (-dt * speed).exp();
        let (turn, travel) = (ease(11.0), ease(if self.follows { 4.2 } else { 7.0 }));
        self.now.yaw += (self.goal.yaw - self.now.yaw) * turn;
        self.now.pitch += (self.goal.pitch - self.now.pitch) * turn;
        // Ease distances by ratio for even zooming.
        self.now.dist *= (self.goal.dist / self.now.dist).powf(travel);
        self.now.target = self.now.target.lerp(self.goal.target, travel);
        let to = f32::from(u8::from(self.is_flat));
        let step = dt / 0.9;
        self.now.flat += (to - self.now.flat).clamp(-step, step);
    }
}

/// Camera distance framing a circle of `radius`.
fn fitting(view: Rect, radius: f32, is_flat: bool) -> f32 {
    let room = Vec2::new(view.width() - 40.0, view.height() - BAR_HEIGHT - 70.0).max(Vec2::splat(120.0));
    if is_flat {
        focal(view) * radius / (0.5 * room.min_elem())
    } else {
        focal(view) * radius / (0.5 * room.x.min(room.y * 1.5)) + radius * 0.32
    }
}

fn set_replay(graph: &mut AgentGraph, playing: bool) {
    graph.view.playing = playing;
    if playing && graph.view.time.is_none() {
        // Start just before the first timestamp so initial messages launch.
        graph.view.time = Some((graph.galaxy.span.0 - 1) as f64);
    }
}

pub(crate) fn manager_classic(
    state: &mut AppState,
    ctx: &egui::Context,
    flat: Option<bool>,
    replay: Option<bool>,
) -> Result<serde_json::Value, &'static str> {
    if !state.config.builtin_plugin_uis.use_agent_graph() {
        return Err("Agent Graph is disabled.");
    }
    if replay == Some(true) && state.graph.galaxy.span.0 >= state.graph.galaxy.span.1 {
        return Err("Open Agent Graph and wait for its history to load.");
    }
    state.config.agent_graph_mode = GraphMode::Classic;
    state.config.save();
    state.open_view(crate::state::ActiveView::AgentGraph);
    if let Some(flat) = flat {
        state.graph.view.is_flat = flat;
        state.graph.view.touched = ctx.input(|input| input.time);
    }
    if let Some(playing) = replay {
        set_replay(&mut state.graph, playing);
    }
    Ok(serde_json::json!({
        "dimension": if state.graph.view.is_flat { "2d" } else { "3d" },
        "playing": state.graph.view.playing
    }))
}

pub fn show_agent_graph(ui: &mut Ui, state: &mut AppState) {
    state.read_for_graph(ui.ctx());
    let mut graph = std::mem::take(&mut state.graph);
    let view = ui.available_rect_before_wrap();
    let steering = ui.input(|input| {
        input.pointer.any_down()
            || (input.pointer.hover_pos().is_some_and(|at| view.contains(at))
                && (input.smooth_scroll_delta.y != 0.0 || input.zoom_delta() != 1.0))
    });
    if state.config.agent_graph_mode != GraphMode::Classic || graph.galaxy.bodies.is_empty() || !steering {
        let wait = graph.sync_when_due_with_subagents(&state.agents, &state.provider_subagents, |entry| {
            state.project_icon_color_for_cwd(&entry.snapshot.cwd).unwrap_or_else(|| entry.identity().0)
        });
        if let Some(delay) = wait {
            ui.ctx().request_repaint_after(delay);
        }
    }
    let mut open = None;
    let mut mode = state.config.agent_graph_mode;
    let p = if mode == GraphMode::Classic && !state.palette.dark {
        Palette::for_theme(ThemeKind::PaseoDark)
    } else {
        state.palette
    };
    ui.scope_builder(egui::UiBuilder::new().max_rect(view), |ui| {
        ui.set_clip_rect(ui.clip_rect().intersect(view));
        if mode == GraphMode::Classic && !state.palette.dark {
            // The sky stays dark, so what lies on it needs light text and dark-mode brand icons on every theme.
            let visuals = ui.visuals_mut();
            visuals.dark_mode = true;
            visuals.override_text_color = Some(p.foreground);
        }
        let lens = graph.view.now.lens(view);
        let mut scene = Scene { state, graph: &mut graph, p, view, lens, mode: &mut mode };
        open = if *scene.mode == GraphMode::Classic {
            scene.show(ui)
        } else if *scene.mode == GraphMode::Guild {
            views::guild::show(&mut scene, ui)
        } else if *scene.mode == GraphMode::Platinum {
            views::platinum::show(ui, &mut scene)
        } else if *scene.mode == GraphMode::Unix3d {
            views::unix3d::show(ui, &mut scene)
        } else {
            scene.show_roster(ui)
        };
    });
    if mode != state.config.agent_graph_mode {
        // Every graph view shares the replay playhead, so switching views keeps playback state.
        state.config.agent_graph_mode = mode;
        state.config.save();
        state.changes.pane(crate::pane::Pane::Page);
        ui.ctx().request_repaint();
    }
    state.graph = graph;
    if let Some(id) = open {
        let provider_target = state.graph.galaxy.find(&id).and_then(|idx| {
            let body = state.graph.galaxy.bodies.get(idx)?;
            Some((body.provider_parent.clone()?, body.provider_subagent_id.clone()?))
        });
        if let Some((parent_id, sub_id)) = provider_target {
            state.open_provider_subagent(parent_id, sub_id);
        } else {
            state.select_agent(id);
        }
    }
}

struct Scene<'a> {
    state: &'a AppState,
    graph: &'a mut AgentGraph,
    mode: &'a mut GraphMode,
    p: Palette,
    view: Rect,
    lens: Lens,
}

/// The angle after `time` seconds at `speed` radians a second. An `f32` of the time itself would
/// advance in visible steps after some hours.
fn angle(time: f64, speed: f64) -> f32 {
    (time * speed).rem_euclid(std::f64::consts::TAU) as f32
}

/// A body on the screen.
struct Shown {
    body: usize,
    seen: Seen,
    /// Its radius in points.
    radius: f32,
    /// How clear it is: further away and beside the point is dimmer.
    clear: f32,
    name: Option<(Rect, Arc<Galley>)>,
}

type Label = (Rect, Arc<Galley>);

struct Names {
    user: Option<Label>,
    systems: Vec<(usize, Label)>,
}

impl Scene<'_> {
    /// Returns the agent to open.
    fn show(mut self, ui: &mut Ui) -> Option<String> {
        let now = ui.input(|i| i.time);
        let elapsed = (now - self.graph.view.drawn).clamp(0.0, 0.1);
        let dt = elapsed as f32;
        let moves = motion::effect(motion::Effect::GraphAndArena);
        if moves {
            self.graph.view.animation += elapsed;
        }
        let turn = self.graph.view.animation;
        self.graph.view.drawn = now;
        self.graph.view.rect = self.view;
        self.play(f64::from(dt));
        self.graph.galaxy.hide_archived = !self.graph.view.archived;
        let time = self.graph.view.time.map(|time| time as i64);
        if !moves {
            self.graph.galaxy.flights.clear();
        }
        self.graph.galaxy.advance(dt, time);

        let sky = ui.interact(self.view, ui.scope_id().with("sky"), Sense::click_and_drag());
        self.steer(ui, &sky, now, dt);
        // Snap the camera into place when motion is off.
        let galaxy = &self.graph.galaxy;
        let radius = galaxy.radius();
        let extent = galaxy.only().map_or((Vec3::default(), radius), |only| galaxy.systems[only].extent());
        self.graph.view.glide(galaxy, extent, if moves { dt } else { 60.0 });
        self.lens = self.graph.view.now.lens(self.view);

        let texture = self.graph.view.texture(ui.ctx());
        let mut shown = std::mem::take(&mut self.graph.view.projected);
        self.project(&mut shown, extent.1.max(1.0));
        let hovered = sky.hover_pos().filter(|at| !self.graph.view.card.contains(*at));
        let under = hovered.filter(|_| !sky.dragged()).and_then(|at| body_at(&shown, at));
        let selected = self.graph.view.selected.as_ref()
            .and_then(|id| self.graph.galaxy.find(id))
            .filter(|&at| self.graph.galaxy.bodies[at].created <= self.time());
        let (is_held, rest) = ui.input(|i| (i.pointer.any_down(), i.pointer.time_since_last_movement()));
        if !is_held {
            let id = under.map(|at| self.graph.galaxy.bodies[at].id.as_str());
            self.graph.view.aim(id, rest < 0.5, now);
        }
        // One that is not there yet at this moment leaves the others as they are.
        let is_shown = |at: &usize| shown.iter().any(|shown| shown.body == *at);
        let lit = self.graph.view.lit.as_ref().and_then(|id| self.graph.galaxy.find(id)).filter(is_shown);
        let focus = lit.or(selected.filter(is_shown));
        let fade = if moves { 1.0 - (-dt * FADE).exp() } else { 1.0 };
        let mut is_fading = self.shine(focus, fade);

        let painter = ui.painter().clone();
        painter.rect_filled(self.view, crate::ui::CARD_RADIUS, SKY);
        let gpu = texture.and_then(|atlas| self.gpu(&painter, atlas));
        if let Some(sky) = self.graph.view.skybox.as_ref().filter(|_| gpu.is_none()) {
            skybox::paint(&painter, self.view, self.graph.view.now, sky);
        }
        if let Some(texture) = texture {
            let mut canvas = if gpu.is_some() {
                let mut picture = Picture::over(std::mem::take(&mut self.graph.view.pictures[0]));
                let sky = self.graph.view.skybox.as_ref().map_or(1.0, skybox::Texture::height);
                picture.look(&self.lens, self.view, radius, angle(turn, DUST_SPEED), sky);
                Canvas::for_gpu(picture)
            } else {
                Canvas::over(texture, std::mem::take(&mut self.graph.view.mesh))
            };
            let mut wraps = std::mem::take(&mut self.graph.view.wraps);
            wraps.resize_with(self.graph.galaxy.bodies.len(), Wrap::default);
            self.draw_sky(&mut canvas, turn, radius);
            let mut clarity = std::mem::take(&mut self.graph.view.clarity);
            clarity.resize(self.graph.galaxy.bodies.len(), 0.0);
            self.draw_links(&mut canvas, &shown, turn, &mut clarity);
            self.graph.view.clarity = clarity;
            let halves = [0.0, 0.5].map(|from| {
                let sweep = self.lens.sweep(from, from + 0.5, 28);
                let points = if gpu.is_none() { sweep.points().collect() } else { Vec::new() };
                (sweep, points)
            });
            for body in &shown {
                self.draw_body(&mut canvas, &halves, &mut wraps[body.body], body, Some(body.body) == selected, turn);
            }
            self.graph.view.wraps = wraps;
            if let Some((picture, (press, textures))) = canvas.picture.zip(gpu) {
                let picture = Arc::new(picture.finish());
                self.graph.view.pictures.swap(0, 1);
                self.graph.view.pictures[1] = Arc::clone(&picture);
                gpu::paint(&painter, self.view, press, picture, textures);
            } else {
                self.graph.view.mesh = Arc::new(canvas.mesh);
                painter.add(Shape::Mesh(self.graph.view.mesh.clone()));
            }
        } else {
            let center = self.view.center();
            let muted = self.p.foreground_muted;
            paint_spinner(&painter, center - Vec2::new(0.0, 12.0), 10.0, muted, now);
            paint_cached_text(
                &painter,
                center + Vec2::new(0.0, 14.0),
                Align2::CENTER_CENTER,
                "Preparing galaxy…",
                ui_font(Weight::Regular, 12.5),
                muted,
            );
        }
        let mut scratch = std::mem::take(&mut self.graph.view.scratch);
        scratch.discs.clear();
        scratch.discs.reserve(shown.len() + 1);
        scratch.discs.extend(shown.iter().map(|s| {
            let radius = self.name_obstacle_radius(s, Some(s.body) == selected) + 4.0;
            (s.body, s.seen.at, radius, radius * radius)
        }));
        if let Some(sun) = self.lens.see(Vec3::default()) {
            let radius = 25.5 * sun.scale + 4.0;
            scratch.discs.push((usize::MAX, sun.at, radius, radius * radius));
        }
        let discs = NameDiscs::new_reusing(
            self.view,
            std::mem::take(&mut scratch.discs),
            std::mem::take(&mut scratch.cells),
            std::mem::take(&mut scratch.links),
        );
        // Names alone in the dark would be all there is until the first picture is ready.
        let mut system = None;
        if texture.is_some() {
            let (fading, names) = self.place_names(&painter, &mut shown, selected, fade, &discs, &mut scratch);
            is_fading |= fading;
            system = self.draw_names(ui, &painter, &shown, selected, hovered, names);
        }
        let (discs_buf, cells_buf, links_buf) = discs.into_parts();
        scratch.discs = discs_buf;
        scratch.cells = cells_buf;
        scratch.links = links_buf;
        self.graph.view.scratch = scratch;
        if let Some(shown) = shown.iter().find(|shown| Some(shown.body) == lit && lit != selected) {
            let mut painter = painter.clone();
            painter.multiply_opacity(self.graph.galaxy.bodies[shown.body].lit);
            self.draw_note(&painter, shown);
        }

        shown.clear();
        self.graph.view.projected = shown;
        let mut open = None;
        if let Some(at) = under {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            let body = &self.graph.galaxy.bodies[at];
            if sky.double_clicked() {
                open = (!body.archived).then(|| body.id.clone());
            } else if sky.clicked() {
                self.graph.view.select(body);
            }
        } else if let Some(system) = system {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            if sky.clicked() {
                self.focus_system(system, now);
            }
        } else if sky.clicked() {
            self.graph.view.selected = None;
            self.graph.view.follows = false;
        }
        let count: usize = self.graph.galaxy.systems.iter().map(|s| s.members).sum();
        sky.widget_info(|| WidgetInfo::labeled(egui::Role::Image, true, format!("Agent graph, {count} agents")));

        let controls_rect = self.show_controls(ui, now);
        self.show_title(&painter, controls_rect.left());
        self.show_time_line(ui);
        if self.graph.view.legend {
            self.show_legend(ui);
        }
        self.graph.view.card = Rect::NOTHING;
        if let Some(at) = selected {
            open = self.show_card(ui, at, controls_rect.bottom()).or(open);
        }
        let view = &self.graph.view;
        let is_busy = view.texture.is_none()
            || now - view.touched < 2.0
            || view.playing
            || is_fading
            // Frames only for the pointer would come unevenly.
            || hovered.is_some() && rest < 0.5
            || !self.graph.galaxy.flights.is_empty()
            || self.graph.galaxy.is_settling()
            || view.now.differs(&view.goal, view.is_flat);
        if is_busy || moves {
            motion::next_frame(ui.ctx());
        } else {
            ui.ctx().request_repaint_after(Duration::from_millis(500));
        }
        open
    }

    /// What draws the picture on the GPU. `None` when egui has to draw it, for example because it fades.
    fn gpu(&self, painter: &egui::Painter, atlas: TextureId) -> Option<(Arc<Press>, gpu::Textures)> {
        let view = &self.graph.view;
        let press = view.press.clone().filter(|_| painter.opacity() >= 1.0)?;
        Some((press, gpu::Textures::find(atlas, view.skybox.as_ref().map(skybox::Texture::id))?))
    }

    /// Fades the lights towards `focus` and what it has to do with. Returns whether they still change.
    fn shine(&mut self, focus: Option<usize>, fade: f32) -> bool {
        let near = focus.map(|at| self.graph.galaxy.around(at, self.time()));
        let mut is_fading = ease(&mut self.graph.view.dim, near.is_some(), fade);
        for (at, body) in self.graph.galaxy.bodies.iter_mut().enumerate() {
            is_fading |= ease(&mut body.lit, focus == Some(at), fade);
            is_fading |= ease(&mut body.dimmed, near.as_ref().is_some_and(|near| !near.contains(&at)), fade);
        }
        is_fading
    }

    /// Moves the time line on while it plays.
    fn play(&mut self, dt: f64) {
        let (first, last) = self.graph.galaxy.span;
        let Some(time) = self.graph.view.time.filter(|_| self.graph.view.playing) else {
            return;
        };
        // Quiet stretches pass faster than busy ones.
        let busy = self.graph.galaxy.activity[self.graph.galaxy.bucket(time as i64)].sqrt();
        let span = last - first;
        let rate = if span > 0 { span as f64 / REPLAY_SECS } else { 1.0 };
        let pace = rate / f64::from(0.35 + 1.3 * busy);
        let next = time + dt * pace;
        // These views position dispatches from the playhead, including on rewind.
        if !matches!(*self.mode, GraphMode::Platinum | GraphMode::Guild | GraphMode::Unix3d) {
            self.graph.galaxy.replay(time as i64, next as i64);
        }
        let is_over = next >= last as f64;
        self.graph.view.time = (!is_over).then_some(next);
        self.graph.view.playing = !is_over;
    }

    fn start_replay(&mut self) {
        let playing = !self.graph.view.playing;
        set_replay(self.graph, playing);
    }

    /// Turns pointer and keys into camera moves.
    fn steer(&mut self, ui: &Ui, sky: &egui::Response, now: f64, dt: f32) {
        let view = self.view;
        let over_card = sky.hover_pos().is_some_and(|at| self.graph.view.card.contains(at));
        let look = &mut self.graph.view;
        if sky.dragged() {
            let by = sky.drag_delta();
            let shift = ui.input(|i| i.modifiers.shift);
            if look.is_flat || shift || !sky.dragged_by(PointerButton::Primary) {
                look.goal.target = look.now.target - look.now.step(view, by);
                // Drag follows pointer directly without lag.
                look.now.target = look.goal.target;
                (look.moved, look.follows) = (true, false);
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            } else {
                look.goal.yaw = look.now.yaw - by.x * 0.006;
                look.goal.pitch = (look.now.pitch + by.y * 0.005).clamp(-0.25, 1.5);
                (look.now.yaw, look.now.pitch) = (look.goal.yaw, look.goal.pitch);
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            }
            look.touched = now;
        }
        if let Some(at) = sky.hover_pos().filter(|_| !over_card) {
            let (scroll, pinch) = ui.input(|i| (i.smooth_scroll_delta.y, i.zoom_delta()));
            let by = pinch * (scroll * 0.0024).exp();
            if by != 1.0 {
                let most = fitting(view, self.graph.galaxy.extent().1, look.is_flat) * 2.5;
                let dist = (look.goal.dist / by).clamp(24.0, most.max(400.0));
                if look.follows {
                    look.goal.dist = dist;
                } else {
                    look.goal.zoom_at(view, at, dist);
                }
                look.moved = true;
                look.touched = now;
            }
        }
        let is_free = ui.memory(|m| m.focused().is_none()) && !egui::Popup::is_any_open(ui.ctx());
        if is_free {
            let pressed = |key| ui.input_mut(|i| i.consume_key(Modifiers::NONE, key));
            if pressed(Key::Space) {
                self.start_replay();
            }
            let look = &mut self.graph.view;
            if pressed(Key::F) {
                (look.moved, look.follows) = (false, false);
            }
            for (key, is_flat) in [(Key::Num2, true), (Key::Num3, false)] {
                if pressed(key) {
                    look.is_flat = is_flat;
                    look.touched = now;
                }
            }
            let held = |key| f32::from(u8::from(ui.input(|i| i.modifiers.is_none() && i.key_down(key))));
            let way = Vec2::new(
                held(Key::ArrowRight) - held(Key::ArrowLeft),
                held(Key::ArrowDown) - held(Key::ArrowUp),
            );
            if way != Vec2::ZERO {
                look.touched = now;
                if look.is_flat {
                    look.goal.target = look.goal.target + look.goal.step(view, way * dt * 700.0);
                    (look.moved, look.follows) = (true, false);
                } else {
                    look.goal.yaw += way.x * dt * 1.3;
                    look.goal.pitch = (look.goal.pitch - way.y * dt).clamp(-0.25, 1.5);
                }
            }
        }
        let look = &mut self.graph.view;
        if motion::effect(motion::Effect::GraphAndArena) && look.orbiting(now) {
            look.goal.yaw += dt * 0.045;
        }
    }

    /// The bodies in view, those furthest away first.
    fn project(&self, shown: &mut Vec<Shown>, reach: f32) {
        let (camera, galaxy) = (self.graph.view.now, &self.graph.galaxy);
        shown.extend(galaxy
            .bodies
            .iter()
            .enumerate()
            .filter(|(_, body)| body.presence > 0.02)
            .filter_map(|(at, body)| {
                let seen = self.lens.see(body.at)?;
                let radius = body.radius * seen.scale * (0.4 + 0.6 * body.presence);
                if !self.view.expand(radius * 3.0 + 60.0).contains(seen.at) {
                    return None;
                }
                let fog = (seen.depth / reach).clamp(0.0, 1.0) * (1.0 - camera.flat) * 0.5;
                // Right in front of the camera a body would fill the view.
                let close = ((camera.dist + seen.depth) / (camera.dist * 0.3)).clamp(0.0, 1.0);
                let clear = body.presence * (1.0 - fog) * if camera.flat > 0.5 { 1.0 } else { close };
                let clear = clear * egui::lerp(1.0..=0.22, body.dimmed);
                Some(Shown {
                    body: at,
                    seen,
                    radius: radius.max(1.6),
                    clear,
                    name: None,
                })
            }));
        // Preserve body order at equal depth, including the flat view.
        if camera.flat < 1.0 {
            shown.sort_unstable_by(|a, b| b.seen.depth.total_cmp(&a.seen.depth).then(a.body.cmp(&b.body)));
        }
    }

    /// Galaxy dust, project nebulae, and the user at the center.
    fn draw_sky(&self, canvas: &mut Canvas, t: f64, reach: f32) {
        let (view, camera, galaxy) = (self.view, self.graph.view.now, &self.graph.galaxy);
        let pitch_sin = self.lens.pitch.0;
        let wide = view.size().max_elem();
        if self.graph.view.skybox.is_none() {
            canvas.glow(view.center(), wide * 0.85, light(Color32::from_rgb(22, 30, 58), 0.9));
        }
        // The shader has its own dust.
        let dust = if canvas.picture.is_none() { DUST.as_slice() } else { &[] };
        let rotation = angle(t, DUST_SPEED);
        for dust in dust {
            let turn = dust.turn - rotation;
            let at = Vec3::new(turn.cos() * dust.way * reach, dust.lift, turn.sin() * dust.way * reach);
            if let Some(seen) = self.lens.see(at).filter(|seen| view.contains(seen.at)) {
                canvas.glow(seen.at, (seen.scale * dust.size).clamp(1.6, 16.0), dust.color);
            }
        }
        // Nebulae and orbits add light, so they need no depth sort.
        let rotation = angle(t, 0.008);
        let tall = egui::lerp(0.55 + 0.45 * pitch_sin..=1.0, camera.flat);
        for (at, system) in galaxy.systems.iter().enumerate() {
            if system.members == 0 {
                continue;
            }
            let Some(seen) = self.lens.see(system.at) else { continue };
            let size = system.radius * seen.scale;
            if size < 32.0 {
                if view.expand(size * 2.0).contains(seen.at) {
                    let half = Vec2::new(size, size * pitch_sin.abs().max(0.12)) / 0.9;
                    canvas.glow(seen.at, size * 1.8, light(system.color, 0.22));
                    canvas.sprite(CIRCLE, seen.at, half, 0.0, light(system.color, 0.21));
                }
                continue;
            }
            let turn = at as f32 * 1.7 + rotation;
            for (cell, big, strength) in [(NEBULAE[at % 2], 2.0, 0.26), (NEBULAE[(at + 1) % 2], 1.35, 0.16)] {
                let half = Vec2::new(size * big, size * big * tall);
                canvas.sprite(cell, seen.at, half, turn * if big > 1.5 { 1.0 } else { -1.0 }, light(system.color, strength));
            }
            self.orbit(canvas, system.at, system.radius, &WHOLE, ROUND.iter().copied(), (1.1, light(system.color, 0.2)));
        }
        if let Some(seen) = self.lens.see(Vec3::default()) {
            let size = 15.0 * seen.scale;
            let beat = 1.0 + 0.04 * (t * 1.3).sin() as f32;
            canvas.glow(seen.at, size * 9.0 * beat, light(WARM, 0.30));
            canvas.glow(seen.at, size * 3.6, light(WARM, 0.55));
            canvas.sprite(RAYS, seen.at, Vec2::splat(size * 5.4 * beat), angle(t, 0.03), light(WARM, 0.75));
            canvas.glow(seen.at, size * 1.7, light(Color32::WHITE, 1.0));
        }
    }

    /// Draws a part of a circle on the disc. `points` are those of `sweep`.
    fn orbit(
        &self,
        canvas: &mut Canvas,
        center: Vec3,
        radius: f32,
        sweep: &Sweep,
        points: impl Iterator<Item = (f32, f32)>,
        (width, color): (f32, Color32),
    ) {
        if let Some(picture) = canvas.picture.as_mut().filter(|_| self.lens.clears(center, radius)) {
            picture.ring(center, radius, sweep, width, color);
            return;
        }
        canvas.line(points.filter_map(|(cos, sin)| {
            let at = center + Vec3::new(cos * radius, 0.0, sin * radius);
            Some((self.lens.see(at)?.at, width, color))
        }));
    }

    /// A link rises above the disc in 3D and bends right to keep both directions apart.
    fn link_curve(&self, link: &Link) -> Curve {
        let galaxy = &self.graph.galaxy;
        let from = link.from.map_or(Vec3::default(), |at| galaxy.bodies[at].at);
        let to = galaxy.bodies[link.to].at;
        let gap = to - from;
        let far = gap.length();
        let (rise, bend) = match link.kind {
            LinkKind::Started => (0.0, 0.05),
            LinkKind::Wrote => (0.30 * (1.0 - smooth(self.graph.view.now.flat)), 0.15),
        };
        let lift = Vec3::new(-gap.z * bend, far * rise, gap.x * bend);
        // Twice the lift, because the curve reaches half of what pulls it.
        Curve { from, middle: from.lerp(to, 0.5) + lift * 2.0, to }
    }

    fn draw_links(
        &self,
        canvas: &mut Canvas,
        shown: &[Shown],
        t: f64,
        clear: &mut [f32],
    ) {
        let galaxy = &self.graph.galaxy;
        let time = self.time();
        let project = |at| self.lens.see(at);
        clear.fill(0.0);
        let progress = (t * 0.16).fract() as f32;
        for body in shown {
            clear[body.body] = body.clear;
        }
        let recent = galaxy.span.1 - 86_400;
        let quiet_base = egui::lerp(0.62..=0.10, self.graph.view.dim);
        let is_present = self.graph.view.time.is_none();
        let link_clip = self.view.expand(80.0);
        for link in &galaxy.links {
            let to = &galaxy.bodies[link.to];
            let from = link.from.map(|at| &galaxy.bodies[at]);
            let lit = to.lit.max(from.map_or(0.0, |from| from.lit));
            let is_lit = lit > 0.0;
            if link.rank >= MOST_LINES && !is_lit {
                continue;
            }
            let count = link.count_at(time);
            let presence = to.presence.min(from.map_or(1.0, |from| from.presence));
            if count == 0 || presence < 0.05 {
                continue;
            }
            let mut quiet = quiet_base;
            // Everyone hears from the user, so only what is recent shows without a light.
            if link.from.is_none() {
                let is_old = link.times[count - 1] < recent && time == i64::MAX;
                if is_old && !is_lit {
                    continue;
                }
                quiet *= if is_old { 0.0 } else { 0.35 };
            }
            if link.rank >= MOST_LINES {
                quiet = 0.0;
            }
            let color = |at: Option<usize>| at.map_or(WARM, |at| galaxy.systems[galaxy.bodies[at].system].color);
            let (start, end) = match link.kind {
                LinkKind::Started => (self.p.foreground_muted, self.p.foreground_muted),
                LinkKind::Wrote => (color(link.from), color(Some(link.to))),
            };
            let sight = clear[link.to].max(link.from.map_or(0.0, |at| clear[at])).max(0.25);
            let strength = presence * egui::lerp(quiet * sight..=1.0, lit);
            let count_log2 = if link.kind == LinkKind::Wrote { (count as f32).log2() } else { 0.0 };
            let width = match link.kind {
                LinkKind::Started => 0.9,
                LinkKind::Wrote => 1.0 + 0.42 * count_log2,
            };
            let curve = self.link_curve(link);
            let seen = |way: f32| project(curve.at(way));
            let (Some(a), Some(b)) = (seen(0.0), seen(1.0)) else {
                continue;
            };
            if !link_clip.intersects(Rect::from_two_pos(a.at, b.at)) {
                continue;
            }
            let steps = ((a.at.distance(b.at) / 16.0) as u16).clamp(5, 26);
            let base = if link.kind == LinkKind::Started { 0.30 } else { gpu::WROTE };
            // Small lights show which way messages went.
            let has_lights = link.kind == LinkKind::Wrote
                && (link.from.is_some() || is_lit)
                && is_present;
            let lights = if has_lights { (1.0 + count_log2).min(f32::from(gpu::MOST_LIGHTS)) as u16 } else { 0 };
            // Neither another agent nor one more message moves the lights that are there.
            let own = chance(from.map_or(0, |from| from.seed.rotate_left(16)) ^ to.seed);
            let phase = progress + own;
            if let Some(picture) = canvas.picture.as_mut().filter(|_| project(curve.middle).is_some()) {
                let look = LinkLook { colors: [start, end], width, strength: strength * base, steps, lights, phase };
                picture.link(&curve, &look);
                continue;
            }
            canvas.line((0..=steps).filter_map(|step| {
                let way = f32::from(step) / f32::from(steps);
                let seen = seen(way)?;
                let tint = start.lerp_to_gamma(end, way);
                let wide = width * (seen.scale * 0.9).clamp(0.6, 1.8);
                Some((seen.at, wide, light(tint, strength * base * (0.55 + 0.65 * way))))
            }));
            for i in 0..lights {
                let way = (phase + f32::from(i) * 0.618_034).fract();
                if let Some(seen) = seen(way) {
                    let fade = (PI * way).sin().sqrt();
                    let tint = start.lerp_to_gamma(end, way).lerp_to_gamma(Color32::WHITE, 0.4);
                    let size = (3.2 * width.sqrt() * seen.scale).clamp(2.6, 11.0);
                    canvas.glow(seen.at, size, light(tint, strength * fade * 1.1));
                }
            }
        }
        for flight in &galaxy.flights {
            let link = Link::new(flight.from, flight.to, LinkKind::Wrote);
            let curve = self.link_curve(&link);
            let presence = galaxy.bodies[flight.to].presence;
            let color = flight.from.map_or(WARM, |at| galaxy.systems[galaxy.bodies[at].system].color);
            let head = smooth(flight.way.min(1.0));
            canvas.line((0..=12_u16).filter_map(|i| {
                let part = f32::from(i) / 12.0;
                let seen = project(curve.at((head - 0.24 * (1.0 - part)).max(0.0)))?;
                let wide = (0.6 + 3.2 * part) * seen.scale.clamp(0.6, 2.0);
                Some((seen.at, wide, light(color, presence * part * part)))
            }));
            if let Some(seen) = project(curve.at(head)) {
                let size = seen.scale.clamp(0.7, 2.2);
                canvas.glow(seen.at, 20.0 * size, light(color, presence * 0.9));
                canvas.glow(seen.at, 7.0 * size, light(Color32::WHITE, presence));
            }
        }
    }

    /// `halves` are the points of the front and the back half of a context ring.
    fn draw_body(
        &self,
        canvas: &mut Canvas,
        halves: &[(Sweep, Vec<(f32, f32)>); 2],
        wrap: &mut Wrap,
        shown: &Shown,
        is_selected: bool,
        t: f64,
    ) {
        let galaxy = &self.graph.galaxy;
        let body = &galaxy.bodies[shown.body];
        let (at, radius, clear) = (shown.seen.at, shown.radius, shown.clear);
        let past = self.graph.view.time.is_some();
        let own = galaxy.systems[body.system].color;
        let color = if !past && body.archived { own.lerp_to_gamma(Color32::from_rgb(92, 96, 112), 0.68) } else { own };
        let clear = if !past && body.archived && !is_selected { clear * 0.72 } else { clear };
        // Keep the wider projection for hit tests and label collisions, but skip invisible art.
        if radius < DETAIL && !is_selected && body.heat <= 0.02 && body.shock <= 0.0 && body.tasks == 0
            && self.lens.pitch.0 > 0.18
            && !self.view.expand((radius * 2.5 + 13.0).max((body.radius * 1.62 + 2.0) * shown.seen.scale * 1.2 + 3.0)).contains(at)
        {
            return;
        }
        let own_time = t + f64::from(body.seed as f32 % 97.0);

        // The air around a planet, and the glow of a star.
        if radius >= 5.0 {
            canvas.glow(at, radius * 2.1 + 3.0, light(color, clear * 0.38));
        }
        if body.heat > 0.02 {
            let beat = 1.0 + 0.06 * (own_time * 2.1).sin() as f32;
            let warm = color.lerp_to_gamma(Color32::WHITE, 0.25);
            canvas.glow(at, (radius * 5.2 + 10.0) * beat, light(color, clear * body.heat * 0.55));
            canvas.glow(at, radius * 2.7 + 5.0, light(warm, clear * body.heat * 0.75));
            let half = Vec2::splat((radius * 3.6 + 7.0) * beat);
            canvas.sprite(RAYS, at, half, angle(own_time, 0.09), light(warm, clear * body.heat * 0.6));
        }

        // The context window as a ring in the plane of the disc, filled from the front left.
        let ring = body.context.filter(|_| radius > 5.0 && !past);
        let ring_radius = body.radius * 1.62 + 2.0;
        let ring_width = (radius * 0.12).clamp(0.9, 4.5);
        // Fade in with radius to avoid pop-in while orbiting.
        let ring_clear = clear * ((radius - 5.0) / 3.0).clamp(0.0, 1.0);
        let half_ring = |canvas: &mut Canvas, from: f32| {
            let Some(used) = ring else {
                return;
            };
            let tint = color.lerp_to_gamma(Color32::WHITE, 0.45);
            if radius < DETAIL && self.lens.pitch.0 > 0.18 {
                let reach = ring_radius * shown.seen.scale;
                let half = Vec2::new(reach, reach * self.lens.pitch.0) * (31.0 / 28.0);
                let cell = atlas::dial((used - from) * 2.0);
                canvas.sprite(cell, at, if from == 0.0 { half } else { -half }, 0.0, light(tint, ring_clear));
                if let Some(mark) = body.compacts.filter(|mark| (from..from + 0.5).contains(mark)) {
                    let (y, x) = (mark * TAU).sin_cos();
                    canvas.glow(at + Vec2::new(-x, y * self.lens.pitch.0) * reach, 3.0, light(self.p.foreground, ring_clear));
                }
                return;
            }
            let (sweep, points) = &halves[usize::from(from > 0.0)];
            let track = (ring_width * 0.7, light(tint, ring_clear * 0.16));
            if points.is_empty() {
                self.orbit(canvas, body.at, ring_radius, sweep, sweep.points(), track);
            } else {
                self.orbit(canvas, body.at, ring_radius, sweep, points.iter().copied(), track);
            }
            let to = used.clamp(from, from + 0.5);
            if to > from {
                let sweep = self.lens.sweep(from, to, 28);
                self.orbit(canvas, body.at, ring_radius, &sweep, sweep.points(), (ring_width, light(tint, ring_clear * 0.95)));
            }
            // A short bright piece where the context compacts.
            if let Some(at) = body.compacts.filter(|at| (from..from + 0.5).contains(at)) {
                let sweep = self.lens.sweep(at - 0.008, at + 0.008, 4);
                self.orbit(canvas, body.at, ring_radius, &sweep, sweep.points(), (ring_width * 2.2, light(Color32::WHITE, ring_clear)));
            }
        };
        half_ring(canvas, 0.5);

        let surface = || if body.heat > 0.5 { 0 } else { surface_of(&body.provider) };
        if radius >= DETAIL {
            let tilt = (chance(body.seed ^ 5) - 0.5) * 0.9;
            canvas.planet(at, radius, &Planet {
                surface: surface(),
                color,
                spin: (own_time * f64::from(0.010 + 0.012 * chance(body.seed ^ 9))).fract() as f32,
                tilt,
                heat: smooth(body.heat.clamp(0.0, 1.0)),
                presence: clear,
            }, wrap);
            let half = Vec2::splat(radius * (127.0 / 108.0));
            let ice = color.lerp_to_gamma(self.p.foreground, 0.74);
            canvas.sprite(atlas::AIR, at, half, 0.0, light(ice, clear * 0.86));
            let power = 0.38 + 0.39 * body.lit + 0.23 * body.shock;
            canvas.sprite(atlas::AURORA, at, half, tilt, light(ice.lerp_to_gamma(self.p.dot_success, 0.52), clear * power));
            if body.heat > 0.02 {
                canvas.sprite(atlas::CORONA, at, half, angle(own_time, 0.16), light(WARM, clear * body.heat));
            }
        } else {
            let hot = color.lerp_to_gamma(Color32::WHITE, 0.22 + 0.54 * body.heat);
            let disc = if radius < 4.0 { BALL } else { atlas::disc(surface()) };
            canvas.sprite(disc, at, Vec2::splat(radius / 0.9), 0.0, hot.gamma_multiply(clear));
        }
        if body.heat > 0.02 {
            let shine = clear * smooth(body.heat.clamp(0.0, 1.0));
            canvas.glow(at, radius * 1.5, light(color, shine * 0.28));
        }
        half_ring(canvas, 0.0);

        if let Some(used) = ring.filter(|_| radius >= DETAIL) {
            let (y, x) = (self.lens.front + used * TAU).sin_cos();
            if let Some(tip) = self.lens.see(body.at + Vec3::new(x, 0.0, y) * ring_radius)
                && (used <= 0.5 || tip.at.distance_sq(at) > (radius + 2.4).powi(2))
            {
                canvas.glow(tip.at, 8.0, light(self.p.foreground, ring_clear));
                canvas.sprite(BALL, tip.at, Vec2::splat(2.4), 0.0, self.p.foreground.gamma_multiply(ring_clear));
            }
        }

        // Background tasks circle it as moons.
        let moons = if past { 0 } else { body.tasks.min(5) as u16 };
        for moon in 0..moons {
            let turn = angle(own_time, 0.7) + f32::from(moon) / f32::from(moons) * TAU;
            let out = body.radius * 2.05 + 5.0;
            let spot = body.at + Vec3::new(turn.cos() * out, 0.0, turn.sin() * out);
            if let Some(seen) = self.lens.see(spot) {
                let size = (radius * 0.16).clamp(1.8, 5.0);
                canvas.glow(seen.at, size * 3.0, light(color, clear * 0.7));
                canvas.sprite(BALL, seen.at, Vec2::splat(size), 0.0, self.p.foreground.gamma_multiply(clear));
            }
        }

        let alarm = match body.status {
            AgentStatus::NeedsInput => Some(self.p.dot_warning),
            AgentStatus::Failed => Some(self.p.dot_danger),
            AgentStatus::RateLimited => Some(self.p.dot_rate_limit),
            _ => None,
        };
        if let Some(alarm) = alarm.filter(|_| !past && !body.archived) {
            for shift in [0.0, 0.5] {
                let wave = (own_time * 0.55 + shift).fract() as f32;
                let half = Vec2::splat((radius + 5.0) * (1.1 + 1.3 * wave));
                canvas.sprite(CIRCLE, at, half, 0.0, light(alarm, clear * (1.0 - wave)));
            }
            canvas.sprite(CIRCLE, at, Vec2::splat(radius * 1.25 + 5.0), 0.0, light(alarm, clear));
        }
        if body.status == AgentStatus::Unread && !past && !body.archived {
            canvas.sprite(CIRCLE, at, Vec2::splat(radius * 1.25 + 5.0), 0.0, light(self.p.dot_success, clear));
        }
        if body.shock > 0.0 {
            let wave = 1.0 - body.shock;
            let half = Vec2::splat(radius * (1.2 + 3.4 * wave) + 22.0 * wave);
            canvas.sprite(CIRCLE, at, half, 0.0, light(own.lerp_to_gamma(Color32::WHITE, 0.5), body.shock * clear));
            canvas.glow(at, radius * 3.4 + 12.0, light(own, body.shock.powi(2) * clear * 0.8));
        }
        if is_selected {
            let reach = radius * 1.3 + 9.0;
            let tint = own.lerp_to_gamma(self.p.foreground, 0.45);
            for quarter in 0..4_u16 {
                let turn = f32::from(quarter) * FRAC_PI_2 + PI * 0.25;
                let unit = Vec2::angled(turn);
                let corner = at + unit * reach;
                let length = (reach * 0.38).clamp(5.0, 13.0);
                let points = [
                    corner - Vec2::new(unit.x.signum() * length, 0.0),
                    corner,
                    corner - Vec2::new(0.0, unit.y.signum() * length),
                ];
                canvas.beam(&points.map(|point| (point, 4.0, SKY.gamma_multiply(0.8))));
                canvas.beam(&points.map(|point| (point, 1.5, tint)));
            }
        }
    }

    /// Finds the names that fit and fades them in, and the others out. Returns whether some still change.
    fn place_names(
        &mut self,
        painter: &Painter,
        shown: &mut [Shown],
        selected: Option<usize>,
        fade: f32,
        discs: &NameDiscs,
        scratch: &mut FrameScratch,
    ) -> (bool, Names) {
        let view = self.view;
        let title_rect = scratch
            .title_rect
            .unwrap_or_else(|| Rect::from_min_size(view.min, Vec2::new(300.0, ui_row(58.0))));
        let taken = &mut scratch.taken;
        taken.clear();
        taken.extend_from_slice(&[
            title_rect,
            self.controls_room().expand(4.0),
            self.time_line_rect(),
            self.graph.view.card,
        ]);
        if self.graph.view.legend {
            taken.push(self.legend_rect().0);
        }
        let mut labels = Names { user: self.your_name(painter), systems: Vec::new() };
        if let Some((rect, _)) = &labels.user {
            taken.push(rect.expand(3.0));
        }
        // New labels need extra room so nearby names do not take turns as the view moves.
        let room = |rect: Rect, named: f32| if named > 0.0 { rect } else { rect.expand(4.0) };
        let fits = |taken: &mut Vec<Rect>, rect: Rect, named: f32, body: Option<usize>| {
            let room = room(rect, named);
            let is_free = view.contains_rect(rect)
                && !taken.iter().any(|t| t.intersects(room))
                && discs.miss(room, body);
            if is_free {
                taken.push(rect.expand(3.0));
            }
            is_free
        };
        let galaxy = &self.graph.galaxy;
        let systems = &mut scratch.systems;
        systems.clear();
        systems.extend((0..galaxy.systems.len()).filter(|&at| {
            let system = &galaxy.systems[at];
            let least = if system.named > 0.0 { 14.0 } else { 16.0 };
            system.members > 0 && self.lens.see(system.at).is_some_and(|middle| system.radius * middle.scale >= least)
        }));
        systems.sort_by(|a, b| {
            let key = |at: &usize| (galaxy.systems[*at].named > 0.0, galaxy.systems[*at].radius);
            let (a, b) = (key(a), key(b));
            b.0.cmp(&a.0).then(b.1.total_cmp(&a.1))
        });
        let system_named = &mut scratch.system_named;
        system_named.clear();
        system_named.resize(galaxy.systems.len(), false);
        for &at in systems.iter() {
            let system = &galaxy.systems[at];
            if let Some((rect, galley)) = self.system_name(painter, system, discs) {
                system_named[at] = fits(taken, rect, system.named, None);
                if system_named[at] || system.named > 0.0 {
                    labels.systems.push((at, (rect, galley)));
                }
            }
        }
        // First those one looks for, then those that show, then the largest.
        let is_dim = self.graph.view.dim > 0.5;
        let mut order: Vec<_> = shown.iter_mut()
            .filter(|s| s.clear > 0.3 && s.radius > 3.0)
            .filter_map(|s| {
                let body = &galaxy.bodies[s.body];
                let is_near = is_dim && body.dimmed < 0.5;
                let calls = self.calls(body);
                let is_large = s.radius >= if body.named > 0.0 { 8.0 } else { 9.0 };
                let priority = (Some(s.body) == selected, is_near, calls && !body.archived, body.named > 0.0);
                (is_near || !is_dim && (is_large || calls)).then_some((priority, s))
            })
            .collect();
        order.sort_by(|(a, x), (b, y)| b.cmp(a).then(y.radius.total_cmp(&x.radius)));
        let body_sides = &mut scratch.body_sides;
        body_sides.clear();
        body_sides.resize(galaxy.bodies.len(), None);
        let row_key = (
            painter.ctx().pixels_per_point().to_bits(),
            self.state.config.ui_font_size.to_bits(),
        );
        let row = match scratch.row_height {
            Some((p, f, h)) if (p, f) == row_key => h,
            _ => {
                let h = painter.fonts_mut(|fonts| {
                    [Weight::Medium, Weight::SemiBold]
                        .map(|weight| fonts.row_height(&ui_font(weight, NAME_SIZE)))
                        .into_iter()
                        .fold(f32::INFINITY, f32::min)
                });
                scratch.row_height = Some((row_key.0, row_key.1, h));
                h
            }
        };
        let mut names = 0;
        for ((is_selected, ..), shown) in order {
            if names == MOST_NAMES {
                break;
            }
            let body = &galaxy.bodies[shown.body];
            // Most have no room for any name, and to lay one out takes longer than to see that.
            let least = self.name_spots(shown, is_selected, Vec2::new(0.0, row - 1.0));
            let has_room = least.into_iter().flatten().any(|rect| {
                let room = room(rect, body.named);
                !taken.iter().any(|t| t.shrink(0.01).intersects(room)) && discs.may_miss(room, shown.body)
            });
            if !has_room {
                continue;
            }
            let Some((spots, galley)) = self.body_name(painter, shown, is_selected) else {
                continue;
            };
            let side = name_side(body.name_side, |side| {
                spots[side as usize].is_some_and(|rect| fits(taken, rect, body.named, Some(shown.body)))
            });
            if let Some(side) = side
                && let Some(rect) = spots[side as usize]
            {
                shown.name = Some((rect, galley));
                body_sides[shown.body] = Some(side);
                names += 1;
            }
        }
        let galaxy = &mut self.graph.galaxy;
        let mut is_fading = false;
        for (system, &named) in galaxy.systems.iter_mut().zip(system_named.iter()) {
            is_fading |= ease(&mut system.named, named, fade);
        }
        labels.systems.sort_unstable_by_key(|(at, _)| *at);
        let fade_out = 1.0 - (1.0 - fade).sqrt();
        for (body, &side) in galaxy.bodies.iter_mut().zip(body_sides.iter()) {
            if let Some(side) = side {
                body.name_side = side;
            }
            let fade = if side.is_some() { fade } else { fade_out };
            is_fading |= ease(&mut body.named, side.is_some(), fade);
        }
        (is_fading, labels)
    }

    /// True if small agent still displays its label.
    fn calls(&self, body: &Body) -> bool {
        let calls = matches!(body.status, AgentStatus::NeedsInput | AgentStatus::Failed | AgentStatus::RateLimited | AgentStatus::Running);
        calls && self.graph.view.time.is_none()
    }

    fn plate_bg(&self) -> Color32 {
        let base = self.p.surface1.to_opaque();
        if *self.mode == GraphMode::Classic {
            Color32::from_rgba_unmultiplied(base.r(), base.g(), base.b(), 230)
        } else {
            base
        }
    }

    fn plate_overlay(&self, painter: &Painter, rect: Rect) {
        painter.add(plate_shape(rect, self.plate_bg(), self.p.border_accent));
    }

    fn your_name(&self, painter: &Painter) -> Option<(Rect, Arc<Galley>)> {
        let seen = self.lens.see(Vec3::default()).filter(|seen| self.view.contains(seen.at))?;
        let galley = cached_no_wrap_galley(painter, "You", ui_font(Weight::SemiBold, 13.0), self.p.foreground);
        let at = seen.at + Vec2::new(-galley.size().x * 0.5, 15.0 * seen.scale + 6.0);
        Some((keep_name_in_view(Rect::from_min_size(at, galley.size()), self.view)?, galley))
    }

    fn system_name(&self, painter: &Painter, system: &System, discs: &NameDiscs) -> Option<(Rect, Arc<Galley>)> {
        // The point of the circle nearest to the viewer.
        let edge = system.at + Vec3::new(-self.lens.yaw.0, 0.0, -self.lens.yaw.1) * system.radius;
        let edge = self.lens.see(edge).filter(|edge| self.view.contains(edge.at))?;
        let galley = truncated_galley(painter, &system.name, ui_font(Weight::SemiBold, 13.0), self.p.foreground, 180.0);
        let size = galley.size() + Vec2::new(14.0, 0.0);
        let rect = Rect::from_min_size(Pos2::new(edge.at.x - size.x * 0.5, edge.at.y + 5.0), size);
        let rect = keep_name_in_view(rect, self.view)?;
        Some((keep_name_in_view(clear_project_name(rect, discs), self.view)?, galley))
    }

    fn name_obstacle_radius(&self, shown: &Shown, selected: bool) -> f32 {
        let body = &self.graph.galaxy.bodies[shown.body];
        let radius = shown.radius;
        let mut bound = if body.heat > 0.02 { radius * 1.75 } else { radius };
        if self.graph.view.time.is_none() {
            if radius > 5.0 && body.context.is_some() {
                let ring = (body.radius * 1.62 + 2.0) * shown.seen.scale;
                bound = bound.max(ring + (radius * 0.12).clamp(0.9, 4.5) * 1.1);
            }
            if !body.archived {
                bound = match body.status {
                    AgentStatus::NeedsInput | AgentStatus::Failed | AgentStatus::RateLimited =>
                        bound.max((radius + 5.0) * 2.4),
                    AgentStatus::Unread => bound.max(radius * 1.25 + 5.0),
                    _ => bound,
                };
            }
        }
        if selected {
            bound = bound.max(radius * 1.3 + 10.5);
        }
        bound
    }

    fn body_name(&self, painter: &Painter, shown: &Shown, is_selected: bool) -> Option<([Option<Rect>; 4], Arc<Galley>)> {
        if !self.view.contains(shown.seen.at) {
            return None;
        }
        let body = &self.graph.galaxy.bodies[shown.body];
        let weight = if is_selected || self.calls(body) { Weight::SemiBold } else { Weight::Medium };
        let galley = truncated_galley(painter, &body.title, ui_font(weight, NAME_SIZE), self.p.foreground, 170.0);
        Some((self.name_spots(shown, is_selected, galley.size()), galley))
    }

    /// Where a name of `size` can be, by [`NameSide`]. A larger one covers all that a smaller one does.
    fn name_spots(&self, shown: &Shown, is_selected: bool, size: Vec2) -> [Option<Rect>; 4] {
        let body = &self.graph.galaxy.bodies[shown.body];
        let calls = self.badge(body).is_some();
        let wide = size.x + if calls { STATUS_ICON + 5.0 } else { 0.0 };
        let high = size.y.max(if calls { crate::theme::icon_px(STATUS_ICON) } else { 0.0 });
        let below = self.name_obstacle_radius(shown, is_selected) + 7.0;
        spots_around(shown.seen.at, below, Vec2::new(wide, high), self.view)
    }

    /// Writes the names that show. Returns the project whose name is under the pointer.
    fn draw_names(
        &self,
        ui: &Ui,
        painter: &Painter,
        shown: &[Shown],
        selected: Option<usize>,
        pointer: Option<Pos2>,
        names: Names,
    ) -> Option<usize> {
        let galaxy = &self.graph.galaxy;
        let dim = self.graph.view.dim;
        let ink = self.p.foreground;
        let plate_bg = self.plate_bg();
        if let Some((rect, galley)) = names.user {
            write(painter, rect.min, galley, ink, egui::lerp(1.0..=0.45, dim));
        }
        let mut found = None;
        for (at, (rect, galley)) in names.systems {
            let system = &galaxy.systems[at];
            if system.named == 0.0 { continue; }
            let is_hot = pointer.is_some_and(|at| rect.expand(4.0).contains(at)) && system.named > 0.5;
            if is_hot {
                found = Some(at);
                painter.rect_filled(rect.expand2(Vec2::new(6.0, 3.0)), CornerRadius::same(6), plate_bg);
            }
            let clear = if is_hot { 0.95 } else { egui::lerp(0.95..=0.45, dim) * system.named };
            let dot = Pos2::new(rect.left() + 4.0, rect.center().y);
            painter.circle_filled(dot, 3.5, system.color.gamma_multiply(clear));
            write(painter, rect.min + Vec2::new(14.0, 0.0), galley, ink, clear);
        }
        for shown in shown {
            let body = &galaxy.bodies[shown.body];
            if body.named == 0.0 {
                continue;
            }
            let Some((rect, galley)) = shown.name.clone().or_else(|| {
                let (spots, galley) = self.body_name(painter, shown, Some(shown.body) == selected)?;
                let side = name_side(body.name_side, |side| spots[side as usize].is_some())?;
                Some((spots[side as usize]?, galley))
            }) else {
                continue;
            };
            let mut left = rect.left();
            if let Some((icon, color)) = self.badge(body) {
                let at = Pos2::new(left + STATUS_ICON * 0.5, rect.center().y);
                painter.circle_filled(at, STATUS_ICON * 0.65, plate_bg.gamma_multiply(body.named));
                paint_icon(ui, icon, at, STATUS_ICON, color.gamma_multiply(body.named));
                left += STATUS_ICON + 5.0;
            }
            write(painter, Pos2::new(left, rect.top()), galley, ink, (shown.clear + 0.2).min(0.92) * body.named);
        }
        found
    }

    fn badge(&self, body: &Body) -> Option<(Icon, Color32)> {
        if self.graph.view.time.is_none() && (self.calls(body) || body.archived || body.status == AgentStatus::Unread) {
            let (icon, color, _) = self.status(body);
            return Some((icon, color));
        }
        (body.depth > 0).then_some((Icon::GitFork, self.p.foreground_muted))
    }

    fn status(&self, body: &Body) -> (Icon, Color32, &'static str) {
        body_status(self.p, body, self.p.foreground_muted)
    }

    /// Who the body under the pointer is.
    fn draw_note(&self, painter: &Painter, shown: &Shown) {
        let body = &self.graph.galaxy.bodies[shown.body];
        let project = &self.graph.galaxy.systems[body.system].name;
        let about = if self.graph.view.time.is_some() {
            format!("{project} · {} entries", grouped(body.entries_at(self.time()) as usize))
        } else {
            let (_, _, status) = self.status(body);
            let size = body.entries.map_or("reading".to_owned(), |n| format!("{} entries", grouped(n as usize)));
            format!("{project} · {status} · {size}")
        };
        let rows = [
            truncated_galley(painter, &body.title, ui_font(Weight::SemiBold, 13.0), self.p.foreground, 300.0),
            truncated_galley(painter, &about, ui_font(Weight::Regular, 12.0), self.p.foreground_muted, 300.0),
        ];
        let wide = rows[0].size().x.max(rows[1].size().x) + 20.0;
        let tall = rows[0].size().y + rows[1].size().y + 16.0;
        let room = self.view.shrink(8.0);
        let mut min = shown.seen.at - Vec2::new(wide * 0.5, shown.radius + tall + 14.0);
        min.x = min.x.min(room.right() - wide).max(room.left());
        if min.y < room.top() {
            min.y = shown.seen.at.y + shown.radius + 14.0;
        }
        min.y = min.y.min(room.bottom() - tall).max(room.top());
        self.plate_overlay(painter, Rect::from_min_size(min, Vec2::new(wide, tall)));
        let mut y = min.y + 7.0;
        for row in rows {
            let next = y + row.size().y + 2.0;
            painter.galley(Pos2::new(min.x + 10.0, y), row, self.p.foreground);
            y = next;
        }
    }

    /// The moment on screen.
    fn time(&self) -> i64 {
        self.graph.view.time.map_or(i64::MAX, |time| time as i64)
    }

    fn show_title(&mut self, painter: &Painter, controls_left: f32) {
        let at = self.view.min + Vec2::new(MARGIN + 4.0, MARGIN);
        // The controls are to the right of it.
        let room = (controls_left - 12.0 - at.x).max(0.0);
        if room < 12.0 {
            return;
        }
        let (read, all) = self.graph.progress(&self.state.agents);
        let is_connected = matches!(self.state.connection, ConnectionState::Connected(_));
        let only = self.graph.galaxy.only();
        let totals = if all > 0 && (read >= all || !is_connected) {
            self.graph.galaxy.totals(self.time())
        } else {
            Default::default()
        };
        let key = TitleCacheKey {
            only,
            read,
            all,
            is_connected,
            agents: totals.agents,
            messages: totals.messages,
            entries_bits: totals.entries.to_bits(),
        };
        let needs_build = self
            .graph
            .view
            .scratch
            .title_cache
            .as_ref()
            .is_none_or(|(k, ..)| *k != key);
        if needs_build {
            let galaxy = &self.graph.galaxy;
            let title = only.map_or_else(
                || "Agent graph".to_owned(),
                |only| format!("Agent graph · {}", galaxy.systems[only].name),
            );
            let text = if all == 0 {
                if is_connected { "No agents yet" } else { "Waiting for the daemon" }.to_owned()
            } else if read < all && is_connected {
                format!("Reading agent histories · {read} of {all}")
            } else {
                let plural = |n: usize, what: &str| format!("{} {what}{}", grouped(n), if n == 1 { "" } else { "s" });
                [
                    plural(totals.agents, "agent"),
                    plural(totals.messages, "message"),
                    format!("{} history entries", format_compact_count(totals.entries as usize)),
                ]
                .join(" · ")
            };
            self.graph.view.scratch.title_cache = Some((key, title, text));
        }
        let (_, title_str, text_str) = self.graph.view.scratch.title_cache.as_ref().unwrap();
        let title = truncated_galley(painter, title_str, ui_font(Weight::SemiBold, 17.0), self.p.foreground, room);
        let below = at.y + title.size().y + 3.0;
        let title_w = title.size().x;
        write(painter, at, title, self.p.foreground, 1.0);
        let line = truncated_galley(painter, text_str, ui_font(Weight::Regular, 12.5), self.p.foreground_muted, room);
        let width = title_w.max(line.size().x);
        let bottom = below + line.size().y;
        write(painter, Pos2::new(at.x, below), line, self.p.foreground_muted, 1.0);
        self.graph.view.scratch.title_rect = Some(Rect::from_min_max(
            self.view.min,
            Pos2::new((at.x + width + 8.0).min(controls_left - 4.0), bottom + 8.0),
        ));
    }

    fn controls_room(&self) -> Rect {
        Rect::from_min_max(
            Pos2::new((self.view.right() - ui_row(304.0)).max(self.view.left() + MARGIN), self.view.top() + MARGIN),
            Pos2::new(self.view.right() - MARGIN, self.view.top() + MARGIN + ui_row(32.0)),
        )
    }

    fn show_controls(&mut self, ui: &mut Ui, now: f64) -> Rect {
        let (p, tips) = (self.p, &self.state.palette);
        let room = self.controls_room();
        let catch = ui.scope_id().with("controls_plate");
        let last = ui.data(|d| d.get_temp::<Rect>(catch)).unwrap_or_else(|| room.expand(4.0));
        // Absorb clicks in the padding and gaps between buttons so they do not fall through to the sky.
        ui.interact(last.intersect(room.expand(4.0)), catch.with("plate"), Sense::click_and_drag());
        let background = ui.painter().add(Shape::Noop);
        let controls = ui.scope_builder(egui::UiBuilder::new().max_rect(room), |ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let look = &mut self.graph.view;
                let choices = [(false, "3D"), (true, "2D")];
                if let Some(is_flat) = segmented_control(ui, &p, &choices, look.is_flat) {
                    look.is_flat = is_flat;
                    look.touched = now;
                }
                ui.add_space(4.0);
                let all = IconButton::new(Icon::Maximize2, "Show everything").shortcut("F").tooltip_palette(tips);
                if all.show(ui, &p).clicked() {
                    (look.moved, look.follows) = (false, false);
                }
                let tip = if look.archived { "Hide archived agents" } else { "Show archived agents" };
                if IconButton::new(Icon::Archive, tip).tooltip_palette(tips).active(look.archived).show(ui, &p).clicked() {
                    look.archived = !look.archived;
                    // One that is hidden cannot stay chosen.
                    let is_hidden = |id: &mut String| !look.archived && self.graph.archived.contains_key(id);
                    if look.selected.take_if(is_hidden).is_some() {
                        look.follows = false;
                    }
                }
                self.show_project_filter(ui, now);
                let look = &mut self.graph.view;
                let tip = if look.legend { "Hide legend" } else { "Show legend" };
                if IconButton::new(Icon::Info, tip).tooltip_palette(tips).active(look.legend).show(ui, &p).clicked() {
                    look.legend = !look.legend;
                }
                self.show_project_atlas(ui, now);
                self.mode_menu(ui);
            })
            .response
            .rect
        }).inner;
        let plate_rect = controls.expand(4.0);
        ui.data_mut(|d| d.insert_temp(catch, plate_rect));
        ui.painter().set(background, plate_shape(plate_rect, self.plate_bg(), p.border_accent));
        plate_rect
    }

    fn focus_system(&mut self, index: usize, now: f64) {
        let (middle, radius) = self.graph.galaxy.systems[index].extent();
        self.graph.view.look_at(middle, radius);
        self.graph.view.touched = now;
    }

    /// Shows one project without the others, or all of them again, and looks at all that is left.
    fn show_only(&mut self, only: Option<usize>, now: f64) {
        let (galaxy, view) = (&mut self.graph.galaxy, &mut self.graph.view);
        galaxy.show_only(only);
        // One that is hidden cannot stay chosen.
        view.selected.take_if(|id| galaxy.find(id).is_some_and(|at| !galaxy.is_inside(None, at)));
        (view.moved, view.follows) = (false, false);
        // The time line of a project begins with its first agent.
        view.time = view.time.map(|time| time.max(galaxy.span.0 as f64));
        view.touched = now;
    }

    /// The projects by name, with how many agents each has at `time`.
    fn projects(&self, time: i64) -> Vec<(usize, usize)> {
        let galaxy = &self.graph.galaxy;
        let mut projects: Vec<_> = (0..galaxy.systems.len()).map(|at| (at, 0)).collect();
        for body in &galaxy.bodies {
            if body.created <= time && (self.graph.view.archived || !body.archived) {
                projects[body.system].1 += 1;
            }
        }
        projects.sort_by(|(a, _), (b, _)| galaxy.systems[*a].name.cmp(&galaxy.systems[*b].name));
        projects
    }

    fn show_project_filter(&mut self, ui: &mut Ui, now: f64) {
        let only = self.graph.galaxy.only();
        let button = IconButton::new(Icon::ListFilter, "Filter by project").tooltip_palette(&self.state.palette);
        let response = button.active(only.is_some()).show(ui, &self.p);
        let mut choice = None;
        egui::Popup::menu(&response).align(egui::RectAlign::BOTTOM_END).gap(4.0).show(|ui| {
            let p = &self.state.palette;
            ui.set_width(ui_row(250.0).min(ui.ctx().content_rect().width() - 24.0));
            ui.spacing_mut().item_spacing.y = 0.0;
            menu_caption(ui, p, "Filter by project");
            // A replay does not change what there is to choose from.
            let mut projects = self.projects(i64::MAX);
            projects.retain(|(at, count)| *count != 0 || only == Some(*at));
            let detail = plural(projects.iter().map(|(_, count)| count).sum(), "agent");
            let row = MenuRow {
                icon: Some(Icon::Globe),
                label: "All projects",
                detail: &detail,
                selected: only.is_none(),
                ..Default::default()
            };
            if menu_row(ui, p, row).clicked() {
                choice = Some(None);
                ui.close();
            }
            if projects.is_empty() {
                menu_note(ui, p, "No projects yet");
            } else {
                menu_separator(ui, p);
                egui::ScrollArea::vertical().max_height(280.0).show(ui, |ui| {
                    for (at, count) in projects {
                        let system = &self.graph.galaxy.systems[at];
                        let detail = plural(count, "agent");
                        let row = MenuRow {
                            label: &system.name,
                            detail: &detail,
                            swatch: Some([system.color; 2]),
                            selected: only == Some(at),
                            ..Default::default()
                        };
                        if menu_row(ui, p, row).clicked() {
                            choice = Some(Some(at));
                            ui.close();
                        }
                    }
                });
            }
        });
        if let Some(only) = choice {
            self.show_only(only, now);
            ui.ctx().request_repaint();
        }
    }

    fn show_project_atlas(&mut self, ui: &mut Ui, now: f64) {
        let button = IconButton::new(Icon::Globe, "Project atlas").tooltip_palette(&self.state.palette);
        let response = button.show(ui, &self.p);
        let mut target = None;
        egui::Popup::menu(&response).align(egui::RectAlign::BOTTOM_END).gap(4.0).show(|ui| {
            let p = &self.state.palette;
            ui.set_width(ui_row(230.0).min(ui.ctx().content_rect().width() - 24.0));
            ui.spacing_mut().item_spacing.y = 0.0;
            menu_caption(ui, p, "Project atlas");
            let galaxy = &self.graph.galaxy;
            let mut projects = self.projects(self.time());
            projects.retain(|(at, count)| *count != 0 && galaxy.only().is_none_or(|only| only == *at));
            if projects.is_empty() {
                menu_note(ui, p, "No visible projects");
            } else {
                egui::ScrollArea::vertical().max_height(280.0).show(ui, |ui| {
                    for (index, count) in projects {
                        let system = &galaxy.systems[index];
                        let detail = plural(count, "agent");
                        let row = MenuRow {
                            label: &system.name,
                            detail: &detail,
                            detail_at_edge: true,
                            swatch: Some([system.color; 2]),
                            ..Default::default()
                        };
                        if menu_row(ui, p, row).clicked() {
                            target = Some(index);
                            ui.close();
                        }
                    }
                });
            }
        });
        if let Some(index) = target {
            self.focus_system(index, now);
        }
    }

    fn legend_rect(&self) -> (Rect, f32) {
        let row = ui_row(20.0);
        let tall = 7.0 * row + 14.0;
        let timeline = self.time_line_rect();
        let width = ui_row(232.0).min((self.view.width() - 2.0 * MARGIN).max(0.0));
        // Beside the time line if space permits, otherwise above.
        let is_beside = timeline.left() - self.view.left() > width + MARGIN + 10.0;
        let bottom = if is_beside || self.graph.galaxy.bodies.is_empty() {
            self.view.bottom() - MARGIN
        } else {
            timeline.top() - 10.0
        };
        (Rect::from_min_size(Pos2::new(self.view.left() + MARGIN, bottom - tall), Vec2::new(width, tall)), row)
    }

    fn show_legend(&self, ui: &Ui) {
        let p = self.p;
        let lines = [
            (Icon::Circle, p.foreground_muted, "Size: history length"),
            (Icon::Zap, p.dot_running, "Glow: working"),
            (waiting_icon(), p.dot_warning, "Halo: needs input or finished"),
            (Icon::Gauge, p.accent_bright, "Ring: context window usage"),
            (Icon::CircleDot, p.foreground, "Moons: background tasks"),
            (Icon::MessageSquare, p.dot_success, "Moving lights: messages"),
            (Icon::GitFork, p.foreground_muted, "Pale line: spawned subagent"),
        ];
        let (rect, row) = self.legend_rect();
        let clip = ui.clip_rect().intersect(self.view.with_min_y(self.view.top() + MARGIN + ui_row(46.0)));
        let visible = rect.intersect(clip);
        if !visible.is_positive() {
            return;
        }
        let painter = ui.painter().with_clip_rect(clip);
        ui.interact(visible, ui.scope_id().with("legend"), Sense::click_and_drag());
        self.plate_overlay(&painter, visible);
        for (at, (icon, tint, text)) in lines.into_iter().enumerate() {
            let y = rect.top() + 7.0 + (at as f32 + 0.5) * row;
            if y >= clip.top() + row * 0.5 {
                paint_icon_at(ui.ctx(), &painter, icon, Pos2::new(rect.left() + 16.0, y), 12.0, tint);
                let font = ui_font(Weight::Regular, 12.0);
                paint_truncated_text(&painter, rect.left() + 30.0, y, (rect.width() - 38.0).max(0.0), text, font, p.foreground);
            }
        }
    }

    fn time_line_rect(&self) -> Rect {
        let wide = (self.view.width() - 2.0 * MARGIN).min(720.0);
        let height = ui_row(BAR_HEIGHT);
        let left = self.view.center().x - wide * 0.5;
        // The frame counter is in the corner.
        let is_wide = self.view.right() - left - wide > 170.0;
        let below = if self.state.frame_stats.show_hud && !is_wide { STRIP } else { MARGIN };
        Rect::from_min_size(Pos2::new(left, self.view.bottom() - below - height), Vec2::new(wide, height))
    }

    /// The history of everyone, to drag through or to play.
    fn show_time_line(&mut self, ui: &Ui) {
        let (p, rect) = (self.p, self.time_line_rect());
        if self.graph.galaxy.bodies.is_empty() || rect.width() < 160.0 {
            return;
        }
        let painter = ui.painter();
        let plate_bg = self.plate_bg();
        let replay_accent = if p.dark { p.dot_warning } else { p.status_warning };
        let replay_text = p.status_text(replay_accent, plate_bg);
        self.plate_overlay(painter, rect);
        ui.interact(rect, ui.scope_id().with("time_plate"), Sense::click_and_drag());
        let playing = self.graph.view.playing;
        let (icon, tip) = if playing { (Icon::Pause, "Pause") } else { (Icon::Play, "Replay history") };
        let button = IconButton::new(icon, tip).shortcut("Space").tooltip_palette(&self.state.palette);
        let at = Pos2::new(rect.left() + 24.0, rect.center().y);
        painter.circle_filled(at, 16.0, replay_accent.gamma_multiply(if playing { 0.22 } else { 0.09 }));
        if button.show_at(ui, &p, at, ui.scope_id().with("play")).clicked() {
            self.start_replay();
        }

        let (first, last) = self.graph.galaxy.span;
        let bars = Rect::from_min_max(
            Pos2::new(rect.left() + ui_row(48.0), rect.top() + 8.0),
            Pos2::new(rect.right() - ui_row(104.0), rect.bottom() - ui_row(20.0)),
        );
        let bar_width = bars.width().max(1.0);
        let part_of = |time: f64| ((time - first as f64) / (last - first).max(1) as f64).clamp(0.0, 1.0) as f32;
        let time_at = |x: f32| {
            let part = f64::from(((x - bars.left()) / bar_width).clamp(0.0, 1.0));
            first as f64 + part * (last - first) as f64
        };
        let id = ui.scope_id().with("time_line");
        let resp = ui.interact(bars.expand2(Vec2::new(4.0, 8.0)), id, Sense::click_and_drag());
        paint_focus_ring(ui, &p, bars.expand2(Vec2::new(4.0, 4.0)), &resp);
        if resp.has_focus() {
            let step = ((last - first).max(1) as f64 * 0.05).max(1.0);
            let space = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Space));
            let left = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowLeft));
            let right = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowRight));
            let home = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Home));
            let end = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::End));
            if space {
                self.start_replay();
            } else if home {
                self.graph.view.time = Some(first as f64);
                self.graph.view.playing = false;
                self.graph.view.touched = ui.input(|i| i.time);
            } else if end {
                self.graph.view.time = None;
                self.graph.view.playing = false;
                self.graph.view.touched = ui.input(|i| i.time);
            } else if left || right {
                let current = self.graph.view.time.unwrap_or(last as f64);
                let next = (current + if right { step } else { -step }).clamp(first as f64, last as f64);
                self.graph.view.time = (next < last as f64 - 0.5).then_some(next);
                self.graph.view.playing = false;
                self.graph.view.touched = ui.input(|i| i.time);
            }
        }
        if let Some(at) = resp.interact_pointer_pos().filter(|_| resp.dragged() || resp.clicked()) {
            // The right end is now.
            let time = (at.x < bars.right() - 2.0).then(|| time_at(at.x));
            if let (Some(before), Some(after)) = (self.graph.view.time, time)
                && after > before
                && !matches!(*self.mode, GraphMode::Platinum | GraphMode::Guild | GraphMode::Unix3d)
            {
                self.graph.galaxy.replay(before as i64, after as i64);
            }
            self.graph.view.time = time;
            self.graph.view.touched = ui.input(|i| i.time);
            self.graph.view.playing &= time.is_some() && !resp.dragged();
        }
        let time = self.graph.view.time;
        let head = bars.left() + bars.width() * time.map_or(1.0, part_of);
        let accent = if time.is_some() { replay_accent } else { p.dot_success };
        let mesh = self.graph.view.bars.mesh(
            ui.ctx(),
            bars,
            head,
            &self.graph.galaxy.activity,
            replay_accent,
            p.foreground_muted,
        );
        painter.add(Shape::Mesh(mesh));
        let knob = Pos2::new(head, bars.top() + 1.0);
        painter.vline(head, knob.y..=bars.bottom() + 3.0, Stroke::new(5.0, accent.gamma_multiply(0.14)));
        painter.vline(head, knob.y..=bars.bottom() + 3.0, Stroke::new(1.5, accent));
        painter.circle_filled(knob, if resp.dragged() || resp.hovered() { 7.0 } else { 6.0 }, accent.gamma_multiply(0.22));
        painter.circle_filled(knob, 3.5, accent);

        let font = ui_font(Weight::Regular, 11.0);
        let below = rect.bottom() - ui_row(10.0);
        let mark = |x: f32, align: Align2, text: &str| {
            paint_cached_text(painter, Pos2::new(x, below), align, text, font.clone(), p.foreground_muted);
        };
        if resp.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
        }
        if let Some(at) = resp.hover_pos() {
            let x = at.x.clamp(bars.left(), bars.right());
            painter.vline(x, bars.y_range(), Stroke::new(1.0, p.foreground.gamma_multiply(0.45)));
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
            let half = 44.0_f32.min(bars.width() * 0.5);
            let label = moment(time_at(x) as i64);
            mark(x.clamp(bars.left() + half, bars.right() - half), Align2::CENTER_CENTER, &label);
        } else {
            let axis_key = (first, last, bars.width().to_bits());
            let rebuild_axis = self
                .graph
                .view
                .scratch
                .axis_cache
                .as_ref()
                .is_none_or(|(k, ..)| *k != axis_key);
            if rebuild_axis {
                let first_label = moment(first);
                let format = if last - first >= 172_800 { "%b %-d" } else { "%H:%M" };
                let ticks = [0.25_f32, 0.5, 0.75].map(|fraction| {
                    let x = bars.left() + bars.width() * fraction;
                    local(time_at(x) as i64, format)
                });
                self.graph.view.scratch.axis_cache = Some((axis_key, first_label, ticks));
            }
            let (_, first_label, ticks) = self.graph.view.scratch.axis_cache.as_ref().unwrap();
            if bars.width() > 120.0 {
                mark(bars.left(), Align2::LEFT_CENTER, first_label);
            }
            if bars.width() > 460.0 {
                for (fraction, label) in [0.25_f32, 0.5, 0.75].into_iter().zip(ticks.iter()) {
                    let x = bars.left() + bars.width() * fraction;
                    mark(x, Align2::CENTER_CENTER, label);
                }
            }
            mark(bars.right(), Align2::RIGHT_CENTER, "Now");
        }
        resp.widget_info(|| WidgetInfo::labeled(egui::Role::Slider, true, "Timeline"));

        let side = Rect::from_min_max(Pos2::new(bars.right() + 8.0, rect.top()), rect.right_bottom()).shrink(6.0);
        let Some(time) = time else {
            let live_font = ui_font(Weight::Medium, 13.0);
            let live_w = cached_no_wrap_galley(painter, "Live", live_font.clone(), p.foreground).size().x;
            let content_w = 7.0 + 7.5 + live_w;
            let pill_size = Vec2::new((content_w + 22.0).max(ui_row(66.0)).min(side.width()), ui_row(26.0).min(side.height()));
            let badge = Rect::from_center_size(side.center(), pill_size);
            painter.rect_filled(badge, pill_size.y * 0.5, accent.gamma_multiply(0.12));
            let at = Pos2::new(badge.center().x - content_w * 0.5 + 3.5, badge.center().y);
            painter.circle_filled(at, 6.5, accent.gamma_multiply(0.19));
            painter.circle_filled(at, 3.5, p.dot_success);
            paint_cached_text(
                painter,
                at + Vec2::new(11.0, 0.0),
                Align2::LEFT_CENTER,
                "Live",
                live_font,
                p.foreground,
            );
            return;
        };
        let resp = ui.interact(side, ui.scope_id().with("live"), Sense::click());
        let hot = resp.hovered() || resp.has_focus();
        painter.rect_filled(side, 6.0, replay_accent.gamma_multiply(if hot { 0.18 } else { 0.08 }));
        paint_focus_ring(ui, &p, side, &resp);
        if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        let secs = time as i64;
        let minute = secs.div_euclid(60);
        let rebuild_clock = self.graph.view.scratch.clock_cache.as_ref().is_none_or(|(m, ..)| *m != minute);
        if rebuild_clock {
            let (day, clock) = day_and_clock(secs);
            self.graph.view.scratch.clock_cache = Some((minute, day, clock));
        }
        let (_, day, clock) = self.graph.view.scratch.clock_cache.as_ref().unwrap();
        let label = if hot { "Go live" } else { day.as_str() };
        let dy = ui_row(8.0).min(side.height() * 0.28);
        for (y, text, color) in [(-dy, label, replay_text), (dy, clock.as_str(), p.foreground)] {
            let at = Pos2::new(side.center().x, side.center().y + y);
            paint_cached_text(painter, at, Align2::CENTER_CENTER, text, ui_font(Weight::Medium, 12.0), color);
        }
        resp.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, "Return to live"));
        if crate::ui::widgets::tooltip(resp, &self.state.palette, "Return to live", Some("Esc")).clicked() {
            (self.graph.view.time, self.graph.view.playing) = (None, false);
        }
    }

    /// Everything about the chosen agent. Returns the agent to open.
    fn show_card(&mut self, ui: &mut Ui, at: usize, controls_bottom: f32) -> Option<String> {
        let wide = ui_row(CARD_WIDTH).min(self.view.width() - 2.0 * MARGIN);
        let top = (controls_bottom + 8.0).max(self.view.top() + MARGIN + ui_row(42.0));
        let min = Pos2::new(self.view.right() - MARGIN - wide, top);
        let most = self.time_line_rect().top() - 12.0 - min.y;
        if wide < 160.0 || most < 140.0 {
            return None;
        }
        let mut open = None;
        let mut next = None;
        let mut close = false;
        let area = Rect::from_min_size(min, Vec2::new(wide, most));
        let shape = ui.painter().add(Shape::Noop);
        let catch = ui.scope_id().with("card");
        let last = ui.data(|d| d.get_temp::<Rect>(catch)).unwrap_or(area);
        // Clicks on the card do not reach the sky.
        ui.interact(last.intersect(area), catch.with("plate"), Sense::click_and_drag());
        let inner = area.shrink2(Vec2::new(14.0, 12.0));
        let used = ui
            .scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
                ui.set_clip_rect(ui.clip_rect().intersect(area));
                ui.set_width(inner.width());
                ui.spacing_mut().item_spacing = Vec2::new(6.0, 0.0);
                self.show_about(ui, at, &mut open, &mut close);
                next = self.show_connections(ui, at, inner.bottom());
            })
            .response
            .rect;
        let card = Rect::from_min_max(min, Pos2::new(min.x + wide, (used.bottom() + 12.0).min(area.bottom())));
        ui.data_mut(|d| d.insert_temp(catch, card));
        let body = &self.graph.galaxy.bodies[at];
        let tint = self.graph.galaxy.systems[body.system].color;
        ui.painter().set(shape, plate_shape(card, self.plate_bg(), tint.gamma_multiply(0.5)));
        self.graph.view.card = card;
        if let Some(at) = next {
            self.graph.view.select(&self.graph.galaxy.bodies[at]);
        } else if close {
            self.graph.view.step_back();
        }
        open
    }

    fn show_about(&self, ui: &mut Ui, at: usize, open: &mut Option<String>, close: &mut bool) {
        let p = self.p;
        let galaxy = &self.graph.galaxy;
        let body = &galaxy.bodies[at];
        let wide = ui.available_width();
        let font = ui_font(Weight::SemiBold, 14.0);
        let mut job = egui::text::LayoutJob::simple(body.title.clone(), font, p.foreground, (wide - ui_row(30.0)).max(0.0));
        job.wrap.max_rows = 2;
        let title = elided_galley(ui.painter(), job);
        let (rect, _) = ui.allocate_exact_size(Vec2::new(wide, title.size().y + 4.0), Sense::hover());
        ui.painter().galley(rect.min, title, p.foreground);
        let button = IconButton::new(Icon::X, "Close").shortcut("Esc").tooltip_palette(&self.state.palette).small();
        let corner = Pos2::new(rect.right() - ui_row(12.0), rect.top() + ui_row(10.0));
        *close = button.show_at(ui, &p, corner, ui.scope_id().with("close")).clicked();

        let entry = self.graph.entry(&self.state.agents, &body.id);
        let line = |ui: &mut Ui, paint: &dyn Fn(&Ui, f32, f32)| {
            let (rect, _) = ui.allocate_exact_size(Vec2::new(wide, ui_row(21.0)), Sense::hover());
            paint(ui, rect.left(), rect.center().y);
        };
        let small = ui_font(Weight::Regular, 12.5);
        let words = |ui: &Ui, x: f32, y: f32, text: &str, color: Color32| {
            let room = (rect.right() - x).max(0.0);
            paint_truncated_text(ui.painter(), x, y, room, text, small.clone(), color);
        };
        line(ui, &|ui, x, y| {
            ui.painter().circle_filled(Pos2::new(x + 6.0, y), 4.0, galaxy.systems[body.system].color);
            words(ui, x + 20.0, y, &galaxy.systems[body.system].name, p.foreground_muted);
        });
        line(ui, &|ui, x, y| {
            paint_provider(ui, &p, &body.provider, Pos2::new(x + 6.0, y), 14.0);
            let model = entry.and_then(|entry| entry.snapshot.model.as_deref()).unwrap_or(&body.provider);
            words(ui, x + 20.0, y, model, p.foreground_muted);
        });
        let (time, is_past) = (self.time(), self.graph.view.time.is_some());
        line(ui, &|ui, x, y| {
            if is_past {
                paint_icon(ui, Icon::Clock, Pos2::new(x + 6.0, y), 13.0, p.foreground_muted);
                words(ui, x + 20.0, y, &format!("As of {}", moment(time)), p.foreground);
                return;
            }
            let (icon, color, label) = self.status(body);
            paint_icon(ui, icon, Pos2::new(x + 6.0, y), 13.0, color);
            let active = relative_time(body.updated, self.state.frame_now_secs);
            let since = if active == "now" { "active now".to_owned() } else { format!("active {active} ago") };
            words(ui, x + 20.0, y, &format!("{label}, {since}"), p.foreground);
        });
        ui.add_space(6.0);
        // Above the figures, so that a low window cuts those off and not the button.
        let open_btn = TextButton::new(ButtonKind::Primary, "Open chat").enabled(!body.archived).show(ui, &p);
        if open_btn.clicked() {
            *open = Some(body.id.clone());
        }
        if body.archived {
            open_btn.on_disabled_hover_ui(|ui| {
                crate::ui::widgets::tooltip_text(ui, &self.state.palette, "Archived agents cannot be opened", None);
            });
        }
        ui.add_space(8.0);

        let figure = |ui: &mut Ui, label: &str, value: String| {
            let (rect, _) = ui.allocate_exact_size(Vec2::new(wide, ui_row(21.0)), Sense::hover());
            let y = rect.center().y;
            let font = ui_font(Weight::Medium, 12.5);
            let value_w = cached_no_wrap_galley(ui.painter(), &value, font.clone(), p.foreground).size().x;
            paint_cached_text(ui.painter(), Pos2::new(rect.right(), y), Align2::RIGHT_CENTER, value, font, p.foreground);
            let label_room = (rect.width() - value_w - 8.0).max(0.0);
            paint_truncated_text(ui.painter(), rect.left(), y, label_room, label, small.clone(), p.foreground_muted);
        };
        let entries = body.entries.map_or("Reading".to_owned(), |all| {
            let count = if is_past { body.entries_at(time) as usize } else { all as usize };
            format!("{} entries", grouped(count))
        });
        figure(ui, "History", entries);
        figure(ui, "Started", moment(body.created));
        let (mut from_you, mut from_agents, mut to_agents) = (0_usize, 0_usize, 0_usize);
        for link in &galaxy.links {
            if link.kind != LinkKind::Wrote {
                continue;
            }
            if link.to == at {
                let n = link.count_at(time);
                if link.from.is_none() {
                    from_you += n;
                } else {
                    from_agents += n;
                }
            }
            if link.from == Some(at) {
                to_agents += link.count_at(time);
            }
        }
        // Histories are read from their end, so older messages may be missing.
        let least = |count: usize| grouped(count) + if body.partial { "+" } else { "" };
        figure(ui, "Messages from you", least(from_you));
        figure(ui, "Messages from agents", least(from_agents));
        figure(ui, "Messages to agents", grouped(to_agents));
        if body.tasks > 0 && !is_past {
            figure(ui, "Background tasks", grouped(body.tasks));
        }
        if let Some(used) = body.context.filter(|_| !is_past) {
            figure(ui, "Context window", format!("{:.0}%", used * 100.0));
            let (rect, _) = ui.allocate_exact_size(Vec2::new(wide, 8.0), Sense::hover());
            let color = galaxy.systems[body.system].color;
            let bar = rect.with_max_y(rect.top() + 4.0);
            paint_meter(ui, &p, bar, used, color);
            if let Some(at) = body.compacts {
                paint_meter_mark(ui.painter(), &p, bar, at);
            }
        }
    }

    /// The agents that belong to this one, as far as there is room. Returns the one clicked.
    fn show_connections(&self, ui: &mut Ui, at: usize, bottom: f32) -> Option<usize> {
        let p = self.p;
        let galaxy = &self.graph.galaxy;
        let time = self.time();
        let mut rows: Vec<(usize, Icon, String, &str)> = Vec::new();
        for link in &galaxy.links {
            let count = link.count_at(time);
            let Some(from) = link.from.filter(|_| count > 0) else {
                continue;
            };
            if !galaxy.is_inside(Some(from), link.to) {
                continue;
            }
            let (other, is_out) = if from == at {
                (link.to, true)
            } else if link.to == at {
                (from, false)
            } else {
                continue;
            };
            let (icon, note) = match (link.kind, is_out) {
                (LinkKind::Started, true) => (Icon::GitFork, "started".to_owned()),
                (LinkKind::Started, false) => (Icon::GitFork, "parent".to_owned()),
                (LinkKind::Wrote, true) => (Icon::ArrowRight, grouped(count)),
                (LinkKind::Wrote, false) => (Icon::ArrowLeft, grouped(count)),
            };
            rows.push((other, icon, note, link.text_at(time)));
        }
        rows.sort_by_key(|(other, ..)| std::cmp::Reverse(galaxy.bodies[*other].updated));
        let (row, mut picked, mut listed) = (ui_row(26.0), None, 0);
        if rows.is_empty() || ui.cursor().top() + 14.0 + row > bottom {
            return None;
        }
        ui.add_space(6.0);
        menu_separator(ui, &p);
        for (other, icon, note, text) in &rows {
            if listed == LISTED || ui.cursor().top() + row > bottom {
                break;
            }
            listed += 1;
            let other_body = &galaxy.bodies[*other];
            let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), row), Sense::click());
            let row_rect = rect.expand2(Vec2::new(6.0, 0.0));
            if resp.hovered() || resp.has_focus() {
                ui.painter().rect_filled(row_rect, CornerRadius::same(5), hover_fill(&p));
                if resp.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
            }
            paint_focus_ring(ui, &p, row_rect, &resp);
            let y = rect.center().y;
            paint_icon(ui, *icon, Pos2::new(rect.left() + 6.0, y), 12.0, p.foreground_muted);
            let font = ui_font(Weight::Regular, 12.0);
            let end = Pos2::new(rect.right(), y);
            let taken = cached_no_wrap_galley(ui.painter(), note, font.clone(), p.foreground_muted).size().x;
            paint_cached_text(ui.painter(), end, Align2::RIGHT_CENTER, note.as_str(), font, p.foreground_muted);
            let left = rect.left() + 20.0;
            let font = ui_font(Weight::Regular, 12.5);
            let room = (rect.right() - taken - 8.0 - left).max(0.0);
            paint_truncated_text(ui.painter(), left, y, room, &other_body.title, font, p.foreground);
            resp.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, &other_body.title));
            let resp = if text.is_empty() { resp } else { crate::ui::widgets::tooltip(resp, &self.state.palette, text, None) };
            if resp.clicked() {
                picked = Some(*other);
            }
        }
        if rows.len() > listed && ui.cursor().top() + row <= bottom {
            let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), ui_row(20.0)), Sense::hover());
            let text = format!("{} more", rows.len() - listed);
            let at = Pos2::new(rect.left() + 20.0, rect.center().y);
            paint_cached_text(ui.painter(), at, Align2::LEFT_CENTER, text, ui_font(Weight::Regular, 12.0), p.foreground_muted);
        }
        picked
    }
}

/// The body under the pointer, the nearest to the viewer first. Small ones are easier to hit than
/// they look.
fn body_at(shown: &[Shown], at: Pos2) -> Option<usize> {
    let reach = |shown: &&Shown| (shown.radius + 3.0).max(9.0);
    let hit = |shown: &&Shown| shown.clear > 0.05 && shown.seen.at.distance(at) <= reach(shown);
    shown.iter().rev().find(hit).map(|shown| shown.body)
}

/// Moves `value` towards 1 or 0. Returns whether it is still on its way.
fn ease(value: &mut f32, is_on: bool, by: f32) -> bool {
    let to = f32::from(u8::from(is_on));
    *value += (to - *value) * by;
    if (to - *value).abs() < 0.01 {
        *value = to;
    }
    *value != to
}

fn name_side(previous: NameSide, mut fits: impl FnMut(NameSide) -> bool) -> Option<NameSide> {
    use NameSide::{Above, Below, Left, Right};
    std::iter::once(previous)
        .chain([Below, Above, Right, Left].into_iter().filter(|&side| side != previous))
        .find(|&side| fits(side))
}

type NameDisc = (usize, Pos2, f32, f32);

/// The spots for a name of `size` that is `below` away from the middle of its disc.
fn spots_around(at: Pos2, below: f32, size: Vec2, view: Rect) -> [Option<Rect>; 4] {
    let (wide, high) = (size.x, size.y);
    let spots = [
        Vec2::new(-wide * 0.5, below),
        Vec2::new(-wide * 0.5, -below - high),
        Vec2::new(below, -high * 0.5),
        Vec2::new(-below - wide, -high * 0.5),
    ];
    std::array::from_fn(|side| slide_body_name(Rect::from_min_size(at + spots[side], size), view, side < 2))
}

/// The discs that names stay clear of, by the cells of a grid over the view that they touch.
struct NameDiscs {
    discs: Vec<NameDisc>,
    corner: Pos2,
    size: [usize; 2],
    /// The last link of each cell. Links count from 1, and 0 ends them.
    cells: Vec<usize>,
    /// A disc, and the link before in the same cell.
    links: Vec<(usize, usize)>,
}

impl NameDiscs {
    const CELL: f32 = 64.0;

    #[cfg(test)]
    fn new(view: Rect, discs: Vec<(usize, Pos2, f32)>) -> Self {
        let discs = discs.into_iter().map(|(id, c, r2)| (id, c, r2.sqrt(), r2)).collect();
        Self::new_reusing(view, discs, Vec::new(), Vec::new())
    }

    fn new_reusing(view: Rect, discs: Vec<NameDisc>, mut cells: Vec<usize>, mut links: Vec<(usize, usize)>) -> Self {
        let size = [view.width(), view.height()].map(|side| (side / Self::CELL) as usize + 1);
        cells.clear();
        cells.resize(size[0] * size[1], 0);
        links.clear();
        links.reserve(discs.len() * 4);
        let mut grid = Self { discs, corner: view.min, size, cells, links };
        for at in 0..grid.discs.len() {
            let (_, center, radius, _) = grid.discs[at];
            // A point more, because the grid rounds.
            let around = Rect::from_center_size(center, Vec2::splat(2.0 * radius + 2.0));
            for cell in grid.cells_of(around) {
                grid.links.push((at, grid.cells[cell]));
                grid.cells[cell] = grid.links.len();
            }
        }
        grid
    }

    fn into_parts(self) -> (Vec<NameDisc>, Vec<usize>, Vec<(usize, usize)>) {
        (self.discs, self.cells, self.links)
    }

    /// What is outside the view counts to the cells at its edge.
    fn cells_of(&self, rect: Rect) -> impl Iterator<Item = usize> + use<> {
        let [columns, rows] = self.size;
        let cell = |at: f32, count: usize| ((at / Self::CELL) as usize).min(count - 1);
        let (min, max) = (rect.min - self.corner, rect.max - self.corner);
        let across = cell(min.x, columns)..=cell(max.x, columns);
        (cell(min.y, rows)..=cell(max.y, rows)).flat_map(move |row| across.clone().map(move |at| row * columns + at))
    }

    /// Whether `rect` and each disc pass `clears`, with the square of the distance between them and
    /// the square of its radius. It sees only discs near `rect`, and not `own`.
    fn all_near(&self, rect: Rect, own: Option<usize>, clears: impl Fn(f32, f32) -> bool) -> bool {
        self.cells_of(rect).all(|cell| {
            let mut link = self.cells[cell];
            while link > 0 {
                let (at, before) = self.links[link - 1];
                let (id, center, _, radius_squared) = self.discs[at];
                if Some(id) != own && !clears(rect.clamp(center).distance_sq(center), radius_squared) {
                    return false;
                }
                link = before;
            }
            true
        })
    }

    /// Checks whether the label clears other padded discs.
    fn miss(&self, rect: Rect, own: Option<usize>) -> bool {
        self.all_near(rect, own, |far, radius| far >= radius)
    }

    /// False only if no rectangle around `rect` can `miss`, with some room for rounding.
    fn may_miss(&self, rect: Rect, own: usize) -> bool {
        self.all_near(rect, Some(own), |far, radius| far >= radius * 0.999)
    }
}

fn clear_project_name(rect: Rect, discs: &NameDiscs) -> Rect {
    let (page, line) = (rect.width() + 10.0, rect.height());
    [
        Vec2::ZERO,
        Vec2::new(0.0, line),
        Vec2::new(0.0, 2.0 * line),
        Vec2::new(-page, 0.0),
        Vec2::new(page, 0.0),
    ]
    .into_iter()
    .map(|offset| rect.translate(offset))
    .find(|rect| discs.miss(rect.expand(4.0), None))
    .unwrap_or(rect)
}

/// A single text pass over a compact dark backing keeps the strokes sharp over bright stars.
fn write(painter: &Painter, at: Pos2, galley: Arc<Galley>, color: Color32, clear: f32) {
    let back = Rect::from_min_size(at, galley.size()).expand2(Vec2::new(4.0, 1.0));
    painter.rect_filled(back, CornerRadius::same(3), SKY.gamma_multiply(0.78 * clear));
    painter.galley_with_override_text_color(at, galley, color.gamma_multiply(clear));
}

fn plate_shape(rect: Rect, fill: Color32, border: Color32) -> Shape {
    let stroke = Stroke::new(1.0, border);
    let radius = CornerRadius::same(10);
    Shape::Rect(egui::epaint::RectShape::new(rect, radius, fill, stroke, egui::StrokeKind::Inside))
}

/// A number with a comma between each three digits.
fn grouped(n: usize) -> String {
    let digits = n.to_string();
    let mut text = String::with_capacity(digits.len() + digits.len() / 3);
    for (at, digit) in digits.chars().enumerate() {
        if at > 0 && (digits.len() - at).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

fn local(secs: i64, format: &str) -> String {
    let at = jiff::Timestamp::from_second(secs).unwrap_or(jiff::Timestamp::UNIX_EPOCH);
    at.to_zoned_datetime(jiff::tz::TimeZone::system()).strftime(format).to_string()
}

fn moment(secs: i64) -> String {
    local(secs, "%b %-d, %H:%M")
}

fn day_and_clock(secs: i64) -> (String, String) {
    (local(secs, "%b %-d"), local(secs, "%H:%M"))
}

fn keep_name_in_view(rect: Rect, view: Rect) -> Option<Rect> {
    let size = rect.size();
    if size.x > view.width() || size.y > view.height() {
        return None;
    }
    let min = rect.min.clamp(view.min, view.max - size);
    Some(Rect::from_min_size(min, size))
}

fn slide_body_name(rect: Rect, view: Rect, horizontal: bool) -> Option<Rect> {
    let fitted = keep_name_in_view(rect, view)?;
    let fits = if horizontal { fitted.top() == rect.top() } else { fitted.left() == rect.left() };
    fits.then_some(fitted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_graph::{HistoryRead, Speaker, Talk};
    use crate::config::AppConfig;
    use crate::protocol::AgentSnapshot;
    use crate::state::{ActiveView, AgentEntry};
    use crate::ui::shader::offscreen;
    use eframe::egui_wgpu::RenderState;
    use eframe::wgpu;
    use crate::time::Instant;

    #[test]
    fn graph_name_keeps_its_full_width_at_the_edge() {
        let view = Rect::from_min_max(Pos2::ZERO, Pos2::new(100.0, 100.0));
        let size = Vec2::new(20.0, 10.0);
        let rect = Rect::from_min_size(Pos2::new(96.0, 93.0), size);
        let fitted = keep_name_in_view(rect, view).unwrap();
        assert_eq!(fitted.min, Pos2::new(80.0, 90.0));
        assert_eq!(fitted.size(), size);
    }

    #[test]
    fn body_name_prefers_above_a_disc_at_the_bottom_edge() {
        let view = Rect::from_min_max(Pos2::ZERO, Pos2::new(100.0, 100.0));
        let center = Pos2::new(50.0, 95.0);
        let disc = Rect::from_center_size(center, Vec2::splat(10.0));
        let size = Vec2::new(20.0, 10.0);
        let below = Rect::from_min_size(Pos2::new(40.0, 107.0), size);
        let above = Rect::from_min_size(Pos2::new(40.0, 73.0), size);
        let spots = [slide_body_name(below, view, true), slide_body_name(above, view, true), None, None];
        let side = name_side(NameSide::Below, |side| spots[side as usize].is_some()).unwrap();
        assert_eq!(side, NameSide::Above);
        assert!(!spots[side as usize].unwrap().intersects(disc));
    }

    const VIEW: Rect = Rect { min: Pos2::new(300.0, 0.0), max: Pos2::new(1500.0, 900.0) };

    fn camera(flat: f32) -> Camera {
        Camera { yaw: 0.7, pitch: 0.5, dist: 500.0, target: Vec3::new(20.0, 5.0, -40.0), flat }
    }

    #[test]
    fn turning_is_even_in_a_window_that_is_open_for_a_month() {
        let (month, frame, speed) = (30.0 * 86_400.0, 1.0 / 144.0, 0.7);
        for i in 0..144 {
            let now = month + f64::from(i) * frame;
            let step = (angle(now + frame, speed) - angle(now, speed)).rem_euclid(TAU);
            assert!((f64::from(step) - speed * frame).abs() < 1e-5, "frame {i} turned by {step}");
        }
    }

    #[test]
    fn zoom_keeps_the_point_under_the_pointer() {
        for flat in [0.0, 1.0] {
            let mut camera = camera(flat);
            let at = VIEW.center() + Vec2::new(150.0, -80.0);
            let point = camera.target + camera.step(VIEW, at - camera.middle(VIEW));
            for dist in [250.0, 800.0] {
                camera.zoom_at(VIEW, at, dist);
                assert!(camera.see(VIEW, point).unwrap().at.distance(at) < 0.01);
            }
        }
    }

    #[test]
    fn dragging_moves_the_picture_with_the_pointer() {
        for flat in [0.0, 1.0] {
            let camera = camera(flat);
            let by = Vec2::new(37.0, -22.0);
            let before = camera.see(VIEW, camera.target).unwrap();
            assert_eq!(before.at, camera.middle(VIEW));
            let moved = Camera { target: camera.target - camera.step(VIEW, by), ..camera };
            let after = moved.see(VIEW, camera.target).unwrap();
            assert!((after.at - before.at - by).length() < 0.1, "{flat}: {:?}", after.at - before.at);
        }
    }

    #[test]
    fn height_shows_in_3d_only_and_what_is_near_looks_larger() {
        let (low, high) = (Vec3::new(60.0, 0.0, 10.0), Vec3::new(60.0, 80.0, 10.0));
        let flat = camera(1.0);
        let (a, b) = (flat.see(VIEW, low).unwrap(), flat.see(VIEW, high).unwrap());
        assert!(a.at.distance(b.at) < 0.01 && a.scale == b.scale);
        let deep = camera(0.0);
        assert!(deep.see(VIEW, high).unwrap().at.y < deep.see(VIEW, low).unwrap().at.y - 20.0);

        let ahead = Vec3::new(deep.yaw.sin(), 0.0, deep.yaw.cos());
        let (near, far) = (deep.target - ahead * 200.0, deep.target + ahead * 200.0);
        let (near, far) = (deep.see(VIEW, near).unwrap(), deep.see(VIEW, far).unwrap());
        assert!(near.scale > far.scale && near.depth < far.depth && near.at.y > far.at.y);
        assert_eq!(deep.see(VIEW, deep.target - ahead * 5000.0), None, "behind the viewer");
    }

    #[test]
    fn the_whole_galaxy_fits_into_the_view() {
        for size in [Vec2::new(1200.0, 900.0), Vec2::new(420.0, 700.0), Vec2::new(1900.0, 600.0)] {
            let view = Rect::from_min_size(Pos2::ZERO, size);
            for flat in [0.0, 1.0] {
                let dist = fitting(view, 640.0, flat == 1.0);
                let camera = Camera { target: Vec3::default(), dist, ..camera(flat) };
                for i in 0..64_u16 {
                    let turn = f32::from(i) / 64.0 * TAU;
                    let at = Vec3::new(turn.cos() * 640.0, 0.0, turn.sin() * 640.0);
                    let seen = camera.see(view, at).expect("in front of the viewer");
                    assert!(view.expand(size.x * 0.06).contains(seen.at), "{size:?} {flat} {:?}", seen.at);
                }
            }
        }
    }

    #[test]
    fn kept_bars_are_the_same_as_new_ones() {
        type Change = fn(&egui::Context, &mut Rect, &mut f32, &mut Vec<f32>, &mut [Color32; 2]);
        let dark = Palette::for_theme(ThemeKind::PaseoDark);
        // Each differs from the one before in one thing.
        let changes: [Change; 8] = [
            |_, _, _, _, _| {},
            |_, rect, _, _, _| *rect = rect.translate(Vec2::new(0.0, 7.3)),
            |_, rect, _, _, _| rect.max.x -= 90.0,
            |_, _, head, _, _| *head -= 120.0,
            |_, _, _, activity, _| activity[40] = 1.0,
            |_, _, _, _, colors| {
                let light = Palette::for_theme(ThemeKind::Light);
                *colors = [light.status_warning, light.foreground_muted];
            },
            |ctx, _, _, _, _| ctx.tessellation_options_mut(|options| options.feathering = false),
            |ctx, _, _, _, _| {
                ctx.set_pixels_per_point(1.5);
                ctx.begin_pass(egui::RawInput::default());
                ctx.end_pass().textures_delta.clear();
            },
        ];
        let ctx = egui::Context::default();
        let mut rect = Rect::from_min_size(Pos2::new(48.2, 700.0), Vec2::new(560.0, 30.0));
        let (mut head, mut activity) = (500.0, vec![0.2; BUCKETS]);
        let mut colors = [dark.dot_warning, dark.foreground_muted];
        let (mut kept, mut before) = (Bars::default(), Vec::new());
        for (i, change) in changes.iter().enumerate() {
            change(&ctx, &mut rect, &mut head, &mut activity, &mut colors);
            let mesh = kept.mesh(&ctx, rect, head, &activity, colors[0], colors[1]);
            let anew = Bars::default().mesh(&ctx, rect, head, &activity, colors[0], colors[1]);
            assert_eq!(mesh.vertices, anew.vertices, "change {i}");
            assert_eq!(mesh.indices, anew.indices, "change {i}");
            assert_ne!(mesh.vertices, before, "change {i} is to be seen");
            before = mesh.vertices.clone();
            let again = kept.mesh(&ctx, rect, head - 0.01, &activity, colors[0], colors[1]);
            assert!(Arc::ptr_eq(&mesh, &again), "nothing changed after {i}");
        }
    }

    #[test]
    fn a_label_keeps_its_side_when_an_earlier_side_opens() {
        use NameSide::{Above, Below, Right};
        let side = name_side(Below, |side| matches!(side, Above | Right)).unwrap();
        assert_eq!(side, Above);
        assert_eq!(name_side(side, |_| true), Some(Above));
        assert_eq!(name_side(side, |side| side == Right), Some(Right));
        assert_eq!(name_side(side, |_| false), None);
    }

    #[test]
    fn a_project_name_moves_its_dot_clear_of_a_nearby_ring() {
        let rect = Rect::from_min_size(Pos2::new(20.0, 23.0), Vec2::new(80.0, 14.0));
        let view = Rect::from_min_size(Pos2::ZERO, Vec2::splat(200.0));
        let discs = NameDiscs::new(view, vec![(0, Pos2::new(20.0, 20.0), 18.0_f32.powi(2))]);
        let moved = clear_project_name(rect, &discs);
        assert!(moved.top() > rect.top());
        assert!(discs.miss(moved.expand(4.0), None));

        let tall_ring = NameDiscs::new(view, vec![(0, Pos2::new(43.0, 30.0), 40.0_f32.powi(2))]);
        let moved = clear_project_name(rect, &tall_ring);
        assert_ne!(moved.left(), rect.left());
        assert!(tall_ring.miss(moved.expand(4.0), None));
    }

    #[test]
    fn the_grid_finds_the_same_discs_as_a_look_at_all() {
        let view = Rect::from_min_size(Pos2::new(300.0, 40.0), Vec2::new(1000.0, 700.0));
        let part = |seed: u32| crate::agent_graph::chance(seed);
        // Some lie outside the view, and some are larger than it.
        let at = |seed: u32| view.min + Vec2::new(part(seed) * 1600.0 - 300.0, part(seed + 1) * 1100.0 - 200.0);
        let list: Vec<(usize, Pos2, f32)> =
            (0..20).map(|i| (i as usize, at(i * 5), (part(i * 5 + 2).powi(8) * 600.0 + 1.0).powi(2))).collect();
        let grid = NameDiscs::new(view, list.clone());
        let mut free = 0;
        for i in 0..4000 {
            let (seed, own) = (1000 + i * 5, Some(i as usize % 20));
            let rect = Rect::from_min_size(at(seed), Vec2::new(part(seed + 2), part(seed + 3) * 0.2) * 180.0);
            let is_free = list.iter().all(|&(id, center, radius_squared)| {
                Some(id) == own || rect.clamp(center).distance_sq(center) >= radius_squared
            });
            assert_eq!(grid.miss(rect, own), is_free, "{rect:?}");
            free += u32::from(is_free);
        }
        assert!((400..3600).contains(&free), "{free}");
    }

    #[test]
    fn a_name_covers_what_a_smaller_one_at_the_same_disc_covers() {
        let view = Rect::from_min_size(Pos2::new(300.0, 40.0), Vec2::new(500.0, 300.0));
        let part = |seed: u32| crate::agent_graph::chance(seed);
        let mut both = 0;
        for i in 0..4000 {
            let [x, y, below, wide, high, less] = [0, 1, 2, 3, 4, 5].map(|salt| part(i * 6 + salt));
            let at = view.min + Vec2::new(x, y) * view.size();
            let size = Vec2::new(wide * 520.0, high * 40.0);
            let [large, small] = [size, size * less].map(|size| spots_around(at, 8.0 + below * 60.0, size, view));
            for (large, small) in large.into_iter().zip(small) {
                if let Some(large) = large {
                    let small = small.expect("a smaller one fits too");
                    assert!(large.expand(0.01).contains_rect(small), "{large:?} {small:?}");
                    both += 1;
                }
            }
        }
        assert!(both > 4000, "{both}");
    }

    #[test]
    fn distant_context_rings_and_faces_share_one_draw() {
        let mut app = App::new();
        app.state.open_view(ActiveView::AgentGraph);
        app.frame(Vec::new());
        let mut graph = std::mem::take(&mut app.state.graph);
        let body = &mut graph.galaxy.bodies[0];
        body.context = Some(0.45);
        body.radius = 10.0;
        body.heat = 0.0;
        body.shock = 0.0;
        let view = Rect::from_min_size(Pos2::ZERO, app.size);
        let lens = camera(0.0).lens(view);
        let mut mode = GraphMode::Classic;
        let scene = Scene { state: &app.state, graph: &mut graph, mode: &mut mode, p: app.state.palette, view, lens };
        let halves = [0.0, 0.5].map(|from| (scene.lens.sweep(from, from + 0.5, 28), Vec::new()));
        let draw = |at| {
            let mut canvas = Canvas::for_gpu(Picture::default());
            let seen = Seen { at, scale: 1.0, depth: 0.0 };
            let shown = Shown { body: 0, seen, radius: 10.0, clear: 1.0, name: None };
            for _ in 0..100 {
                scene.draw_body(&mut canvas, &halves, &mut Wrap::default(), &shown, false, 0.0);
            }
            canvas.picture.unwrap().finish().work()
        };
        assert_eq!(draw(view.center()), (1, 400));
        assert_eq!(draw(Pos2::new(-60.0, 200.0)), (0, 0));
    }

    #[test]
    fn names_without_room_are_not_laid_out() {
        // In one heap, where nearly all are between others.
        let mut app = crowd_of(400, 1);
        let texts = app.frame(Vec::new());
        let named: std::collections::HashSet<&str> =
            texts.iter().map(|(text, _)| text.as_str()).filter(|text| text.starts_with("Name of")).collect();
        let laid_out = crate::ui::widgets::laid_out("Name of");
        assert!(named.len() > 5 && laid_out < 100, "{} named, {laid_out} laid out", named.len());

        // This much the early look takes for granted.
        let font = ui_font(Weight::Regular, NAME_SIZE);
        let row = app.ctx.fonts_mut(|fonts| fonts.row_height(&font));
        for title in ["", "a", "Ж 漢 🦀", "x\ny"] {
            let galley = truncated_galley(&app.ctx.debug_painter(), title, font.clone(), app.state.palette.foreground, 170.0);
            assert!(galley.size().y > row - 1.0, "{title:?}");
        }
    }

    #[test]
    fn a_disc_blocks_labels_within_four_points() {
        let center = Pos2::new(20.0, 20.0);
        let view = Rect::from_min_size(Pos2::ZERO, Vec2::splat(200.0));
        let discs = NameDiscs::new(view, vec![(0, center, (10.0_f32 + 4.0).powi(2))]);
        let label = |x, y| Rect::from_min_size(Pos2::new(x, y), Vec2::new(20.0, 10.0));
        assert!(!discs.miss(label(15.0, 33.0), Some(1)));
        assert!(discs.miss(label(15.0, 34.0), Some(1)));
        assert!(discs.miss(label(31.0, 31.0), Some(1)));
        assert!(discs.miss(label(15.0, 33.0), Some(0)));
    }

    #[test]
    fn the_pointer_takes_the_nearest_body_and_small_ones_are_easy_to_hit() {
        let shown = |body: usize, x: f32, radius: f32, clear: f32| Shown {
            body,
            seen: Seen { at: Pos2::new(x, 0.0), scale: 1.0, depth: -(body as f32) },
            radius,
            clear,
            name: None,
        };
        // In the order they are drawn: the last one is nearest.
        let all = [shown(0, 0.0, 30.0, 1.0), shown(1, 20.0, 12.0, 1.0), shown(2, 100.0, 2.0, 1.0), shown(3, 0.0, 40.0, 0.0)];
        assert_eq!(body_at(&all, Pos2::new(18.0, 0.0)), Some(1));
        assert_eq!(body_at(&all, Pos2::new(-10.0, 0.0)), Some(0));
        assert_eq!(body_at(&all, Pos2::new(107.0, 0.0)), Some(2));
        assert_eq!(body_at(&all, Pos2::new(60.0, 0.0)), None);
    }

    #[test]
    fn large_numbers_get_commas() {
        let texts = [0, 12, 999, 1_000, 45_678, 1_234_567].map(grouped);
        assert_eq!(texts, ["0", "12", "999", "1,000", "45,678", "1,234,567"]);
    }

    #[test]
    fn frame_scratch_caches_hit_and_invalidate() {
        let mut app = App::new();
        app.state.open_view(ActiveView::AgentGraph);
        app.settle();
        let title_ptr = app.state.graph.view.scratch.title_cache.as_ref().unwrap().1.as_ptr();
        let axis_ptr = app.state.graph.view.scratch.axis_cache.as_ref().unwrap().1.as_ptr();
        app.frame(Vec::new());
        assert_eq!(app.state.graph.view.scratch.title_cache.as_ref().unwrap().1.as_ptr(), title_ptr);
        assert_eq!(app.state.graph.view.scratch.axis_cache.as_ref().unwrap().1.as_ptr(), axis_ptr);

        // Changing project filter invalidates title_cache.
        app.state.graph.galaxy.show_only(Some(0));
        app.frame(Vec::new());
        assert_ne!(app.state.graph.view.scratch.title_cache.as_ref().unwrap().1.as_ptr(), title_ptr);

        // Entering replay populates clock_cache and hits within the same minute, then invalidates on minute change.
        let start = app.state.graph.galaxy.span.0;
        app.state.graph.view.time = Some(start as f64);
        app.frame(Vec::new());
        let clock_ptr = app.state.graph.view.scratch.clock_cache.as_ref().unwrap().1.as_ptr();
        app.state.graph.view.time = Some((start + 5) as f64);
        app.frame(Vec::new());
        assert_eq!(app.state.graph.view.scratch.clock_cache.as_ref().unwrap().1.as_ptr(), clock_ptr);
        app.state.graph.view.time = Some((start + 120) as f64);
        app.frame(Vec::new());
        assert_ne!(app.state.graph.view.scratch.clock_cache.as_ref().unwrap().1.as_ptr(), clock_ptr);
    }

    struct App {
        ctx: egui::Context,
        state: AppState,
        time: f64,
        size: Vec2,
    }

    impl App {
        fn new() -> Self {
            let ctx = egui::Context::default();
            egui_extras::install_image_loaders(&ctx);
            fastframe_icons::install::<Icon>(&ctx);
            let text_rendering = fastframe_text::detect();
            let mut fonts = fastframe_fonts::FontSetup::default()
                .primary(fastframe_fonts::Primary::Inter)
                .system_fallbacks(false)
                .definitions();
            text_rendering.apply_to(&mut fonts);
            ctx.set_fonts(fonts);
            let theme = ThemeKind::PaseoDark;
            crate::theme::apply_theme(&ctx, theme, &text_rendering);
            let url = "ws://127.0.0.1:1/ws".to_owned();
            let mut state = AppState::new(url, None, theme, text_rendering, None, AppConfig::default());
            for (id, project, parent) in [("a", "p", None), ("b", "p", Some("a")), ("c", "q", None)] {
                let snapshot = AgentSnapshot {
                    id: id.into(),
                    title: Some(format!("Agent {id}")),
                    cwd: format!("/work/{project}"),
                    status: "idle".into(),
                    created_at: Some("2026-01-01T00:00:00Z".into()),
                    updated_at: Some("2026-01-02T00:00:00Z".into()),
                    labels: parent.map(|p: &str| [("paseo.parent-agent-id".to_owned(), p.to_owned())].into()),
                    ..Default::default()
                };
                state.agents.insert(id.into(), AgentEntry::from_snapshot(snapshot, None));
            }
            state.rebuild_sorted_agents();
            let talks = vec![Talk { from: Speaker::Agent("c".into()), at: 1_767_250_000, text: "ping".into() }];
            let read = HistoryRead { entries: 12_345, talks, ..Default::default() };
            state.graph.learn("a".into(), Some(read));
            Self { ctx, state, time: 0.0, size: Vec2::new(1280.0, 820.0) }
        }

        /// The texts on screen after a frame with `events`.
        fn frame(&mut self, events: Vec<egui::Event>) -> Vec<(String, Pos2)> {
            self.time += 0.1;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
                time: Some(self.time),
                events,
                ..Default::default()
            };
            let state = &mut self.state;
            let mut out = self.ctx.run_ui(input, |ui| crate::ui::render_app(ui, state));
            out.textures_delta.clear();
            let text = |shape: &egui::epaint::ClippedShape| match &shape.shape {
                Shape::Text(text) => Some((text.galley.text().to_owned(), text.pos + text.galley.size() * 0.5)),
                _ => None,
            };
            out.shapes.iter().filter_map(text).collect()
        }

        fn click(&mut self, pos: Pos2) -> Vec<(String, Pos2)> {
            let press = |pressed| egui::Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            self.frame(vec![egui::Event::PointerMoved(pos)]);
            self.frame(vec![press(true)]);
            self.frame(vec![press(false)]);
            self.frame(Vec::new())
        }

        fn key(&mut self, key: Key) -> Vec<(String, Pos2)> {
            self.frame(vec![egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }]);
            self.frame(Vec::new())
        }

        fn wait_for_atlas(&mut self) {
            // Name tests need the atlas before the first frame of the fixture.
            let give_up = crate::time::Instant::now() + Duration::from_secs(120);
            while self.state.graph.view.texture(&self.ctx).is_none() {
                assert!(crate::time::Instant::now() < give_up, "the picture is never drawn");
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        fn settle(&mut self) -> Vec<(String, Pos2)> {
            for _ in 0..160 {
                self.frame(Vec::new());
            }
            self.frame(Vec::new())
        }

        fn place(&self, id: &str) -> Pos2 {
            let (galaxy, view) = (&self.state.graph.galaxy, &self.state.graph.view);
            let at = galaxy.bodies[galaxy.find(id).unwrap()].at;
            view.now.see(view.rect, at).unwrap().at
        }
    }

    fn find(texts: &[(String, Pos2)], text: &str) -> Option<Pos2> {
        texts.iter().find(|(t, _)| t == text).map(|(_, at)| *at)
    }

    const LIVE_VIEWS: [GraphMode; 4] = [GraphMode::Guild, GraphMode::Platinum, GraphMode::Sortie, GraphMode::Spydr];

    #[test]
    fn graph_mode_round_trips_and_unknown_views_keep_other_settings() {
        let load = |json: &str| serde_json::from_str::<AppConfig>(json).unwrap();
        assert_eq!(load("{}").agent_graph_mode, GraphMode::Classic);
        let later = load(r#"{"agentGraphMode":"future","zenMode":true}"#);
        assert_eq!(later.agent_graph_mode, GraphMode::Classic);
        assert!(later.zen_mode);
        for mode in LIVE_VIEWS.into_iter().chain([GraphMode::Classic]) {
            let config = AppConfig { agent_graph_mode: mode, ..AppConfig::default() };
            let json = serde_json::to_string(&config).unwrap();
            assert_eq!(load(&json).agent_graph_mode, mode);
        }
    }

    #[test]
    fn graph_menu_keeps_selection_and_returns_to_classic() {
        let mut app = App::new();
        app.state.open_view(ActiveView::AgentGraph);
        app.state.graph.view.selected = Some("b".into());
        app.settle();
        for (label, mode) in [
            ("Guild Hall", GraphMode::Guild), ("Platinum", GraphMode::Platinum),
            ("Sortie", GraphMode::Sortie), ("Hive", GraphMode::Spydr), ("Classic", GraphMode::Classic),
        ] {
            let rect = app.state.graph.view.rect;
            let classic = app.state.config.agent_graph_mode == GraphMode::Classic;
            let button = rect.right_top() + if classic { Vec2::new(-272.0, 30.0) } else { Vec2::new(-23.0, 28.0) };
            app.click(button);
            let menu = app.settle();
            let row = menu.iter().rev().find(|(s, _)| s == label).unwrap_or_else(|| panic!("{label}: {menu:?}"));
            app.click(row.1);
            assert_eq!(app.state.config.agent_graph_mode, mode, "{label} at {:?}: {menu:?}", row.1);
            assert_eq!(app.state.graph.view.selected.as_deref(), Some("b"));
        }
    }

    #[test]
    fn live_views_render_direct_family_and_open_the_hit_agent() {
        for mode in LIVE_VIEWS {
            let mut app = App::new();
            app.state.config.agent_graph_mode = mode;
            app.state.show_left_sidebar = false;
            app.state.open_view(ActiveView::AgentGraph);
            let texts = app.settle();
            assert!(texts.iter().any(|(s, _)| s.contains("From Agent a")), "{mode:?}: {texts:?}");
            app.click(find(&texts, "Agent b").unwrap());
            assert_eq!(app.state.graph.view.selected.as_deref(), Some("b"), "{mode:?}");
            let texts = app.frame(Vec::new());
            app.click(find(&texts, "Open agent").unwrap());
            assert_eq!(app.state.active_view, ActiveView::Conversation);
            assert_eq!(app.state.selected_agent_id.as_deref(), Some("b"));
        }
    }

    #[test]
    fn live_views_page_by_keyboard_and_filter_the_current_family() {
        for mode in LIVE_VIEWS {
            let mut app = App::new();
            app.state.show_left_sidebar = false;
            app.size = Vec2::new(390.0, 420.0);
            app.state.config.agent_graph_mode = mode;
            app.state.open_view(ActiveView::AgentGraph);
            app.settle();
            let page = app.key(Key::PageDown);
            assert!(matches!(app.state.graph.view.selected.as_deref(), Some("b" | "c")), "{mode:?}: {page:?}");
            app.key(Key::End);
            assert_eq!(app.state.graph.view.selected.as_deref(), Some("c"), "{mode:?}");
            let system = app.state.graph.galaxy.bodies[0].system;
            app.state.graph.galaxy.show_only(Some(system));
            let texts = app.frame(Vec::new());
            assert!(find(&texts, "Agent a").is_some() && find(&texts, "Agent c").is_none(), "{mode:?}: {texts:?}");
            app.key(Key::ArrowRight);
            assert_eq!(app.state.graph.view.selected.as_deref(), Some("b"));
        }
    }

    #[test]
    fn roster_reuses_unchanged_families_and_tracks_new_history() {
        let mut app = App::new();
        app.state.config.agent_graph_mode = GraphMode::Guild;
        app.state.open_view(ActiveView::AgentGraph);
        app.settle();
        let version = app.state.graph.view.roster.version;
        for _ in 0..3 {
            app.frame(Vec::new());
        }
        assert_eq!(app.state.graph.view.roster.version, version);
        app.state.graph.view.selected = Some("b".into());
        app.state.graph.learn("b".into(), Some(HistoryRead { entries: 321, ..Default::default() }));
        let changed = app.settle();
        assert!(changed.iter().any(|(text, _)| text.contains("321 entries")));
        assert_eq!(app.state.graph.view.roster.version, version + 1);
        app.state.graph.view.invalidate_roster();
        let fresh = app.frame(Vec::new());
        assert_eq!(fresh, changed);
    }

    #[test]
    fn the_sidebar_opens_the_graph_and_a_click_on_an_agent_tells_about_it() {
        let mut app = App::new();
        app.frame(Vec::new());
        let texts = app.frame(Vec::new());
        app.click(find(&texts, "Tools").expect("tools section"));
        let texts = app.frame(Vec::new());
        app.click(find(&texts, "Agent graph").expect("a row in the sidebar"));
        assert_eq!(app.state.active_view, ActiveView::AgentGraph);
        app.key(Key::Num2);
        let texts = app.settle();
        assert!(find(&texts, "3 agents · 1 message · 12.3k history entries").is_some(), "{texts:?}");

        let texts = app.click(app.place("a"));
        assert_eq!(app.state.graph.view.selected.as_deref(), Some("a"));
        for text in ["12,345 entries", "Messages from agents", "Open chat"] {
            assert!(find(&texts, text).is_some(), "{text} in {texts:?}");
        }

        // Escape exits replay, then agent, then graph.
        app.key(Key::Space);
        assert!(app.state.graph.view.time.is_some());
        app.key(Key::Escape);
        assert!(app.state.graph.view.time.is_none() && app.state.graph.view.selected.is_some());
        app.key(Key::Escape);
        assert!(app.state.graph.view.selected.is_none());
        assert_eq!(app.state.active_view, ActiveView::AgentGraph);
        app.key(Key::Escape);
        assert_eq!(app.state.active_view, ActiveView::Conversation);
    }

    #[test]
    fn rotating_tracks_the_pointer_in_the_same_frame() {
        let mut app = App::new();
        app.state.open_view(ActiveView::AgentGraph);
        app.settle();
        let pos = app.state.graph.view.rect.center();
        app.frame(vec![egui::Event::PointerMoved(pos)]);
        app.frame(vec![egui::Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        }]);
        let yaw = app.state.graph.view.now.yaw;
        app.frame(vec![egui::Event::PointerMoved(pos + Vec2::new(40.0, 12.0))]);
        let view = &app.state.graph.view;
        assert!((view.now.yaw - yaw + 40.0 * 0.006).abs() < 0.001);
        assert_eq!(view.now.pitch, view.goal.pitch);
    }

    #[test]
    fn the_switch_turns_the_picture_flat_and_back() {
        let mut app = App::new();
        app.state.open_view(ActiveView::AgentGraph);
        let texts = app.settle();
        app.click(find(&texts, "2D").expect("the switch"));
        assert!(app.state.graph.view.is_flat);
        app.settle();
        assert_eq!(app.state.graph.view.now.flat, 1.0);
        app.click(find(&texts, "3D").unwrap());
        assert!(!app.state.graph.view.is_flat);
        app.key(Key::Num2);
        assert!(app.state.graph.view.is_flat);
    }

    #[test]
    fn the_card_opens_the_chat() {
        let mut app = App::new();
        app.state.open_view(ActiveView::AgentGraph);
        app.settle();
        app.state.graph.view.selected = Some("c".into());
        app.frame(Vec::new());
        let texts = app.frame(Vec::new());
        app.click(find(&texts, "Open chat").expect("the button"));
        assert_eq!(app.state.active_view, ActiveView::Conversation);
        assert_eq!(app.state.selected_agent_id.as_deref(), Some("c"));
    }

    #[test]
    fn the_chosen_agent_and_the_counts_stay_the_same_in_every_mode() {
        let mut app = App::new();
        let old = AgentSnapshot {
            id: "old".into(),
            title: Some("Agent old".into()),
            cwd: "/work/p".into(),
            status: "idle".into(),
            created_at: Some("2026-01-01T00:00:00Z".into()),
            updated_at: Some("2026-01-02T00:00:00Z".into()),
            archived_at: Some("2026-01-03T00:00:00Z".into()),
            ..Default::default()
        };
        app.state.graph.add_archived([AgentEntry::from_snapshot(old, None)]);
        let talk = |at| Talk { from: Speaker::Agent("old".into()), at, text: "ping".into() };
        // Two in one second, and one older than its agent.
        let talks = vec![talk(1_767_250_000), talk(1_767_250_000), talk(5)];
        app.state.graph.learn("b".into(), Some(HistoryRead { entries: 55, talks, ..Default::default() }));
        app.state.open_view(ActiveView::AgentGraph);

        let all = "4 agents · 4 messages · 12.4k history entries";
        let has = |app: &mut App, text: &str| {
            let texts = app.settle();
            assert!(find(&texts, text).is_some(), "{text} in {texts:?}");
            texts
        };
        has(&mut app, all);
        app.click(app.place("a"));
        for key in [Key::Num2, Key::Num3] {
            app.key(key);
            let texts = has(&mut app, all);
            assert!(find(&texts, "12,345 entries").is_some(), "{texts:?}");
            assert_eq!(app.state.graph.view.selected.as_deref(), Some("a"));
        }
        app.key(Key::Space);
        for _ in 0..4 {
            app.settle();
        }
        assert!(app.state.graph.view.time.is_none());
        has(&mut app, all);
        assert_eq!(app.state.graph.view.selected.as_deref(), Some("a"));

        // Hidden agents do not count, and none of them stays chosen.
        app.state.graph.view.selected = Some("old".into());
        app.settle();
        let archive = app.state.graph.view.rect.right_top() + Vec2::new(-146.0, 30.0);
        app.click(archive);
        assert!(!app.state.graph.view.archived && app.state.graph.view.selected.is_none());
        has(&mut app, "3 agents · 1 message · 12.4k history entries");
    }

    #[test]
    fn the_replay_clock_returns_to_live() {
        let mut app = App::new();
        app.state.open_view(ActiveView::AgentGraph);
        let texts = app.settle();
        assert!(find(&texts, "Live").is_some());
        let start = app.state.graph.galaxy.span.0;
        app.state.graph.view.time = Some(start as f64);
        let texts = app.frame(Vec::new());
        let at = find(&texts, &day_and_clock(start).1).unwrap();
        let texts = app.frame(vec![egui::Event::PointerMoved(at)]);
        assert!(find(&texts, "Go live").is_some());
        app.click(at);
        assert!(app.state.graph.view.time.is_none());
        assert!(find(&app.frame(Vec::new()), "Live").is_some());
    }

    #[test]
    fn rewinding_hides_the_selected_agents_card_immediately() {
        let mut app = App::new();
        app.state.open_view(ActiveView::AgentGraph);
        app.settle();
        app.click(app.place("a"));
        let start = app.state.graph.galaxy.span.0;
        app.state.graph.view.time = Some((start - 1) as f64);
        let texts = app.frame(Vec::new());
        assert!(find(&texts, "Open chat").is_none());
        assert_eq!(app.state.graph.view.selected.as_deref(), Some("a"));
        app.state.graph.view.time = Some(start as f64);
        let texts = app.frame(Vec::new());
        assert!(find(&texts, "Open chat").is_some());
        assert!(find(&texts, "12,345 entries").is_none());
    }

    #[test]
    fn the_replay_ends_in_the_present() {
        let mut app = App::new();
        app.state.open_view(ActiveView::AgentGraph);
        app.frame(Vec::new());
        app.key(Key::Space);
        let start = app.state.graph.view.time.expect("a past moment");
        for _ in 0..20 {
            app.frame(Vec::new());
        }
        assert!(app.state.graph.view.time.expect("still on its way") > start);
        for _ in 0..4 {
            app.settle();
        }
        assert!(app.state.graph.view.time.is_none() && !app.state.graph.view.playing);
    }

    #[test]
    fn replay_finishes_when_all_agents_share_one_timestamp() {
        let mut app = App::new();
        app.state.open_view(ActiveView::AgentGraph);
        app.frame(Vec::new());
        let moment = app.state.graph.galaxy.span.0;
        app.state.graph.galaxy.span = (moment, moment);
        app.key(Key::Space);
        assert!(app.state.graph.view.playing);
        for _ in 0..20 {
            app.frame(Vec::new());
        }
        assert!(app.state.graph.view.time.is_none() && !app.state.graph.view.playing);
    }

    #[test]
    fn the_graph_draws_without_agents_and_in_the_smallest_window() {
        let mut app = App::new();
        app.state.agents.clear();
        app.state.rebuild_sorted_agents();
        app.state.graph = AgentGraph::default();
        app.state.open_view(ActiveView::AgentGraph);
        assert!(find(&app.settle(), "Waiting for the daemon").is_some());

        let mut app = App::new();
        app.size = Vec2::new(640.0, 440.0);
        app.state.open_view(ActiveView::AgentGraph);
        app.state.graph.view.selected = Some("a".into());
        app.settle();
        let view = &app.state.graph.view;
        assert!(view.card == Rect::NOTHING || view.rect.contains_rect(view.card), "{:?}", view.card);
    }

    /// 60 agents in 6 projects at 60 FPS.
    fn crowd() -> App {
        crowd_of(60, 6)
    }

    fn crowd_of(agents: u64, projects: u64) -> App {
        let mut app = App::new();
        app.state.agents.clear();
        for i in 0..agents {
            let id = format!("agent-{i}");
            let snapshot = AgentSnapshot {
                id: id.clone(),
                title: Some(format!("Name of agent {i}")),
                cwd: format!("/work/project-{}", i % projects),
                status: if i % 3 == 0 { "running" } else { "idle" }.into(),
                created_at: Some(format!("2026-01-01T{:02}:{:02}:00Z", i / 60, i % 60)),
                updated_at: Some("2026-01-02T00:00:00Z".into()),
                ..Default::default()
            };
            app.state.agents.insert(id.clone(), AgentEntry::from_snapshot(snapshot, None));
            let read = HistoryRead { entries: 200 + i * i * 4, ..Default::default() };
            app.state.graph.learn(id, Some(read));
        }
        app.state.rebuild_sorted_agents();
        app.state.open_view(ActiveView::AgentGraph);
        app.wait_for_atlas();
        app.settle();
        app
    }

    /// How often a name comes and goes within a third of a second while the view turns once around.
    fn blinks(app: &mut App) -> usize {
        let mut since: std::collections::HashMap<String, (bool, u32)> = Default::default();
        let mut blinks = 0;
        for frame in 0..600_u32 {
            app.state.graph.view.goal.yaw += TAU / 600.0;
            app.time -= 0.1 - 1.0 / 60.0;
            let texts = app.frame(Vec::new());
            let is_there: std::collections::HashSet<&str> =
                texts.iter().map(|(text, _)| text.as_str()).filter(|text| text.starts_with("Name of")).collect();
            for i in 0..60 {
                let name = format!("Name of agent {i}");
                let is_there = is_there.contains(name.as_str());
                let (was_there, at) = since.entry(name).or_insert((is_there, 0));
                if is_there != *was_there {
                    blinks += usize::from(*at > 0 && frame - *at < 20);
                    (*was_there, *at) = (is_there, frame);
                }
            }
        }
        blinks
    }

    #[test]
    fn names_do_not_blink_while_the_view_turns() {
        let mut app = crowd();
        let texts = app.frame(Vec::new());
        assert!(texts.iter().any(|(text, _)| text.starts_with("Name of")));
        let blinks = blinks(&mut app);
        assert!(blinks < 5, "{blinks} blinks");
    }

    #[test]
    fn only_an_agent_the_pointer_rests_on_lights_up() {
        let mut app = App::new();
        app.state.open_view(ActiveView::AgentGraph);
        app.key(Key::Num2);
        app.settle();
        let (a, away) = (app.place("a"), app.state.graph.view.rect.left_bottom() + Vec2::new(20.0, -150.0));
        let step = |app: &mut App, at: Option<Pos2>| {
            app.time -= 0.1 - 1.0 / 60.0;
            app.frame(at.map(egui::Event::PointerMoved).into_iter().collect())
        };
        for at in [away, a, away, a, away] {
            step(&mut app, Some(at));
            assert_eq!((&app.state.graph.view.lit, app.state.graph.view.dim), (&None, 0.0));
        }
        step(&mut app, Some(a));
        let mut most = 0.0_f32;
        for _ in 0..60 {
            let before = app.state.graph.view.dim;
            step(&mut app, None);
            most = most.max(app.state.graph.view.dim - before);
        }
        let galaxy = |app: &App, id: &str| app.state.graph.galaxy.bodies[app.state.graph.galaxy.find(id).unwrap()].clone();
        assert_eq!(app.state.graph.view.lit.as_deref(), Some("a"));
        assert!(app.state.graph.view.dim == 1.0 && most < 0.2, "the light comes in steps of {most}");
        assert_eq!((galaxy(&app, "a").lit, galaxy(&app, "b").dimmed), (1.0, 0.0), "b was started by a");
        // On the way over another place it stays lit.
        step(&mut app, Some(away));
        step(&mut app, Some(a));
        assert_eq!(app.state.graph.view.dim, 1.0);
        step(&mut app, Some(away));
        for _ in 0..90 {
            step(&mut app, None);
        }
        assert_eq!((&app.state.graph.view.lit, app.state.graph.view.dim), (&None, 0.0));
    }

    #[test]
    fn an_agent_that_turns_below_a_still_pointer_does_not_light_up() {
        let mut view = View::default();
        for now in [1.0, 2.0, 3.0] {
            view.aim(Some("a"), false, now);
        }
        assert_eq!(view.lit, None);
        view.aim(Some("a"), true, 4.0);
        assert_eq!(view.lit.as_deref(), Some("a"));
        assert!(!view.orbiting(100.0), "it holds still while one looks at an agent");
    }

    #[test]
    fn the_filter_shows_one_project_and_all_of_them_again() {
        let mut app = App::new();
        app.state.open_view(ActiveView::AgentGraph);
        app.wait_for_atlas();
        app.key(Key::Num2);
        app.settle();
        app.click(app.place("a"));
        assert_eq!(app.state.graph.view.selected.as_deref(), Some("a"));
        let filter = app.state.graph.view.rect.right_top() + Vec2::new(-178.0, 30.0);
        let middle = |app: &App| app.state.graph.view.now.target;
        // The sidebar lists them too.
        let is_drawn = |app: &App, texts: &[(String, Pos2)], text: &str| {
            texts.iter().any(|(t, at)| t == text && app.state.graph.view.rect.contains(*at))
        };

        let texts = app.click(filter);
        assert!(find(&texts, "All projects").is_some() && find(&texts, "3 agents").is_some(), "{texts:?}");
        // The name in the sky comes before the row in the menu.
        let row = texts.iter().rfind(|(text, _)| text == "q").expect("a row for each project").1;
        app.click(row);
        let texts = app.settle();
        for text in ["Agent graph · q", "1 agent · 0 messages · 0 history entries"] {
            assert!(find(&texts, text).is_some(), "{text} in {texts:?}");
        }
        assert!(is_drawn(&app, &texts, "Agent c") && !is_drawn(&app, &texts, "Agent a"), "{texts:?}");
        let galaxy = &app.state.graph.galaxy;
        let q = galaxy.systems[galaxy.only().unwrap()].at;
        assert!((middle(&app) - q).length() < 1.0, "the camera goes there");
        assert_eq!(app.state.graph.view.selected, None, "one that is hidden is no longer chosen");
        assert_eq!(body_at_place(&mut app, "a"), None, "and cannot be chosen");

        // Back to all of the project after looking elsewhere.
        app.state.graph.view.look_at(Vec3::default(), 50.0);
        app.settle();
        app.key(Key::F);
        app.settle();
        assert!((middle(&app) - q).length() < 1.0);

        let texts = app.click(filter);
        app.click(find(&texts, "All projects").expect("the way back"));
        let texts = app.settle();
        assert!(find(&texts, "Agent graph · q").is_none() && is_drawn(&app, &texts, "Agent a"), "{texts:?}");
        assert!(app.state.graph.galaxy.only().is_none() && middle(&app).length() < 1.0);
    }

    /// The agent that a click where `id` is chooses.
    fn body_at_place(app: &mut App, id: &str) -> Option<String> {
        let at = app.place(id);
        if app.state.graph.view.rect.contains(at) {
            app.click(at);
        }
        app.state.graph.view.selected.clone()
    }

    #[test]
    fn a_project_chosen_before_it_began_shows_its_beginning() {
        let mut app = App::new();
        let late = AgentSnapshot {
            id: "late".into(),
            title: Some("Agent late".into()),
            cwd: "/work/late".into(),
            status: "idle".into(),
            created_at: Some("2026-01-05T00:00:00Z".into()),
            updated_at: Some("2026-01-06T00:00:00Z".into()),
            ..Default::default()
        };
        app.state.agents.insert("late".into(), AgentEntry::from_snapshot(late, None));
        app.state.rebuild_sorted_agents();
        app.state.open_view(ActiveView::AgentGraph);
        app.settle();
        let galaxy = &app.state.graph.galaxy;
        let created = galaxy.bodies[galaxy.find("late").unwrap()].created;
        app.state.graph.view.time = Some(galaxy.span.0 as f64);
        let filter = app.state.graph.view.rect.right_top() + Vec2::new(-178.0, 30.0);
        let texts = app.click(filter);
        let row = texts.iter().rfind(|(text, _)| text == "late").expect("a row for a project of later").1;
        assert!(app.state.graph.view.rect.contains(row), "in the menu, not in the sidebar");
        app.click(row);
        let graph = &app.state.graph;
        assert_eq!((graph.galaxy.span.0, graph.view.time), (created, Some(created as f64)));
    }

    #[test]
    fn the_title_ends_before_the_controls_in_a_narrow_window() {
        for width in [1280.0, 640.0, 390.0, 360.0] {
            let mut app = App::new();
            app.size = Vec2::new(width, 800.0);
            app.state.show_left_sidebar = false;
            app.state.open_view(ActiveView::AgentGraph);
            app.settle();
            app.state.graph.galaxy.show_only(Some(0));
            app.frame(Vec::new());
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, app.size)),
                time: Some(app.time + 0.1),
                ..Default::default()
            };
            let state = &mut app.state;
            let mut out = app.ctx.run_ui(input, |ui| crate::ui::render_app(ui, state));
            out.textures_delta.clear();
            let rects = |is_it: &dyn Fn(&Galley) -> bool| -> Vec<Rect> {
                out.shapes.iter().filter_map(|shape| match &shape.shape {
                    Shape::Text(text) if is_it(&text.galley) => Some(text.galley.rect.translate(text.pos.to_vec2())),
                    _ => None,
                }).collect()
            };
            // The only text of this size, which a narrow window cuts.
            let title = rects(&|galley| galley.job.sections.first().is_some_and(|part| part.format.font_id.size == 17.0));
            let switch = rects(&|galley| galley.text() == "3D");
            // Five buttons are to the left of the switch.
            let controls = switch[0].left() - 10.0 - 4.0 - 5.0 * 32.0;
            assert!(!title.is_empty() && title.iter().all(|title| title.right() <= controls), "{width}: {title:?} {controls}");
        }
    }

    impl App {
        /// The pixels of a frame, which moves nothing but the time by `step`.
        fn picture(&mut self, render: &RenderState, step: f64) -> Vec<u8> {
            self.time += step;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
                time: Some(self.time),
                ..Default::default()
            };
            let state = &mut self.state;
            let out = self.ctx.run_ui(input, |ui| crate::ui::render_app(ui, state));
            offscreen::pixels(&self.ctx, render, out, self.size, wgpu::Color::BLACK)
        }
    }

    #[test]
    fn the_shader_draws_what_egui_would_draw() {
        let Some(render) = offscreen::render_state() else {
            return;
        };
        crate::pane::use_gpu(Some(render.clone()));
        let mut app = App::new();
        let agents: Vec<_> = (0..40).map(|i| (format!("n{i}"), i)).collect();
        for (id, i) in &agents {
            let snapshot = AgentSnapshot {
                id: id.clone(),
                title: Some(format!("Agent {id}")),
                provider: ["claude", "codex", "copilot", "opencode", "gemini"][i % 5].into(),
                cwd: format!("/work/{}", i % 7),
                status: "idle".into(),
                created_at: Some("2026-01-01T00:00:00Z".into()),
                updated_at: Some("2026-01-02T00:00:00Z".into()),
                ..Default::default()
            };
            app.state.agents.insert(id.clone(), AgentEntry::from_snapshot(snapshot, None));
            let talk = |from| Talk { from, at: 1_767_250_000 + *i as i64, text: "ping".into() };
            let talks = vec![talk(Speaker::You), talk(Speaker::Agent(format!("n{}", (i * 7 + 3) % 40)))];
            let read = HistoryRead { entries: 900 * (*i as u64 % 23), talks, ..Default::default() };
            app.state.graph.learn(id.clone(), Some(read));
        }
        app.state.rebuild_sorted_agents();
        app.state.open_view(ActiveView::AgentGraph);
        let began = Instant::now();
        while app.state.graph.view.press.is_none() {
            assert!(began.elapsed() < Duration::from_secs(120), "no shader");
            app.picture(&render, 0.0);
            std::thread::sleep(Duration::from_millis(10));
        }
        for _ in 0..160 {
            app.picture(&render, 0.1);
        }
        let press = app.state.graph.view.press.clone();
        let statuses = [AgentStatus::NeedsInput, AgentStatus::Failed, AgentStatus::Unread, AgentStatus::Idle];
        // Each changes what the frame before it showed.
        type Change = fn(&mut View);
        let scenes: [(&str, Change); 6] = [
            ("around", |_| {}),
            ("near", |view| (view.now.dist, view.now.yaw) = (170.0, 2.1)),
            ("inside", |view| (view.now.dist, view.now.target) = (60.0, Vec3::new(140.0, 0.0, 30.0))),
            ("flat", |view| (view.now.dist, view.now.target, view.now.flat, view.is_flat) = (900.0, Vec3::default(), 1.0, true)),
            ("lit", |view| (view.lit, view.dim) = (Some("n3".into()), 1.0)),
            ("chosen", |view| (view.selected, view.now.flat, view.is_flat) = (Some("n5".into()), 0.0, false)),
        ];
        for (name, change) in scenes {
            change(&mut app.state.graph.view);
            app.state.graph.view.goal = app.state.graph.view.now;
            app.state.graph.view.moved = true;
            for (i, body) in app.state.graph.galaxy.bodies.iter_mut().enumerate() {
                (body.heat, body.tasks) = (f32::from(u8::from(i % 4 == 0)) * 0.8, i % 6);
                (body.context, body.compacts) = (Some(i as f32 / 41.0), Some(0.83));
                (body.shock, body.archived) = (if i % 9 == 0 { 0.6 } else { 0.0 }, i % 11 == 0);
                body.status = statuses[i % 4];
            }
            app.state.graph.view.press.clone_from(&press);
            let ours = app.picture(&render, 0.0);
            assert!(!app.state.graph.view.pictures[1].is_empty(), "{name} was drawn by the shader");
            app.state.graph.view.press = None;
            let theirs = app.picture(&render, 0.0);
            let (mean, off) = offscreen::compare(name, &ours, &theirs, app.size);
            assert!(ours.iter().any(|value| *value > 200), "{name} is dark");
            assert!(mean < 0.02 && off < ours.len() / 10_000, "{name} differs");
        }
        crate::pane::use_gpu(None);
    }
}
