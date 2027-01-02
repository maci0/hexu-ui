//! Motion for the interface.
//!
//! Most effects offset or tint the painted result. Zen panels also animate their layout.
//! Motion asks for no frames at rest.

use crate::config::AnimationEffects;
use crate::flow::{self, Slack};
use crate::protocol::AgentStatus;
use crate::state::ActiveView;
use crate::theme::Palette;
use egui::layers::ShapeIdx;
use egui::emath::TSTransform;
use egui::{Color32, CornerRadius, Id, LayerId, Order, Painter, Pos2, Rect, Shape, Stroke, Ui, Vec2};
use std::cell::{Cell, RefCell};
use std::f32::consts::TAU;
use crate::time::{Duration, Instant};

/// Motion starts this far in, so that the frame that starts it already moves.
pub const LEAD: f64 = 1.0 / 60.0;
/// Maximum animation step per frame.
const LONGEST_STEP: f64 = 1.0 / 40.0;
/// The time between two frames of what moves by itself in a window that the user is not at.
const AWAY_STEP: f64 = 1.0 / 30.0;
/// Hover fade duration after the pointer leaves.
const AFTERGLOW: f32 = 0.22;
const SPARKS: usize = 12;
const DONE_TIME: f32 = 0.65;
const ASK_TIME: f32 = 0.9;
const SHAKE_TIME: f32 = 0.45;
/// How far the edge of a menu or dialog travels as it opens.
const POP_TRAVEL: f32 = 26.0;
/// How far a page slides in.
const PAGE_TRAVEL: f32 = 32.0;
/// How far a sent message flies up.
const SENT_TRAVEL: f32 = 64.0;

thread_local! {
    static MOTION: RefCell<Motion> = RefCell::default();
    static ZEN_MOTION: Cell<bool> = const { Cell::new(false) };
    static CALM: Cell<bool> = const { Cell::new(false) };
    static DESATURATION: Cell<f32> = const { Cell::new(0.0) };
    /// True if last full frame still animates.
    static MOVING: Cell<bool> = const { Cell::new(false) };
}

#[derive(Default)]
struct Motion {
    on: bool,
    effects: AnimationEffects,
    /// Clamped animation clock so slow frames never skip ahead.
    now: f64,
    /// The time of the frame, and when that was.
    clock: f64,
    ticked: Option<Instant>,
    glides: Vec<Glide>,
    hovers: Vec<Touch>,
    presses: Vec<Touch>,
    pops: Vec<Pop>,
    moments: Vec<Moment>,
    /// Agents that were told to stop, so that their end is no success.
    stopped: Vec<String>,
    page: Option<(PageAt, f64, Vec2)>,
    /// Agents a message was just sent to, and when.
    sent: Vec<(String, f64)>,
}

/// A rectangle on its way from where it was last painted.
struct Glide {
    id: Id,
    key: u64,
    shown: Rect,
    from: Option<(Rect, f64)>,
    target: Rect,
    /// Remaining edge offsets when not stretching.
    slack: [Slack; 4],
}

/// Hovered widget or one left at `since`.
struct Touch {
    id: Id,
    held: bool,
    /// The last pass of [`flow`] that drew it.
    seen: u64,
    since: f64,
}

/// How the hover of a widget shows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Hover {
    On,
    /// The pointer left at this time of [`now`]. [`afterglow`] tells how strongly it still shows.
    Left(f64),
    Off,
}

struct Pop {
    layer: LayerId,
    seen: bool,
    since: f64,
    origin: Pos2,
}

#[derive(Clone, Copy, PartialEq)]
enum What {
    Done,
    Asks,
    Failed,
}

impl What {
    /// How long it shows, in seconds.
    const fn time(self) -> f32 {
        match self {
            Self::Done => DONE_TIME,
            Self::Asks => ASK_TIME,
            Self::Failed => SHAKE_TIME,
        }
    }
}

/// Agent outcome effect shown at its status mark.
struct Moment {
    agent: String,
    workspace: Option<String>,
    what: What,
    since: f64,
}

/// What the content card shows.
pub struct PageAt {
    pub view: ActiveView,
    pub workspace: Option<String>,
    pub agent: Option<String>,
}

/// The share of the way a spring has covered after `t` seconds. It starts at rest, and passes its
/// end when `damping` is below 1.
fn spring(t: f32, frequency: f32, damping: f32) -> f32 {
    let decay = damping * frequency;
    let turn = frequency * (1.0 - damping * damping).max(1e-4).sqrt();
    1.0 - (-decay * t).exp() * ((turn * t).cos() + decay / turn * (turn * t).sin())
}

/// Whether a spring is too close to its end to see.
fn spring_rests(t: f32, frequency: f32, damping: f32) -> bool {
    t * damping * frequency > 5.5
}

/// The share of a distance that is left after `t` seconds. Fastest in the first frame.
fn left_after(t: f32) -> f32 {
    (-28.0 * t).exp()
}

impl Motion {
    fn effect(&self, effect: Effect) -> bool {
        let mut preferences = self.effects;
        self.on && *effect.preference(&mut preferences)
    }

    fn ui_transitions(&self) -> bool {
        self.effect(Effect::UiTransitions)
    }

    fn since(&self, start: f64) -> f32 {
        (self.now - start + LEAD) as f32
    }

    fn glide(&mut self, id: Id, key: u64, target: Rect, stretch: bool) -> Rect {
        if !self.ui_transitions() {
            return target;
        }
        let Some(at) = self.glides.iter().position(|g| g.id == id) else {
            self.glides.push(Glide { id, key, shown: target, from: None, target, slack: Default::default() });
            return target;
        };
        let now = self.now;
        let glide = &mut self.glides[at];
        if !stretch {
            let before = std::mem::replace(&mut glide.target, target);
            let changed = std::mem::replace(&mut glide.key, key) != key;
            let (before, edges) = (edges(before), edges(target));
            let mut shown = edges;
            for (i, slack) in glide.slack.iter_mut().enumerate() {
                if changed {
                    slack.push(before[i] - edges[i], now);
                }
                shown[i] += slack.left(now, 0.3);
            }
            glide.shown = Rect::from_min_max(Pos2::new(shown[0], shown[1]), Pos2::new(shown[2], shown[3]));
            return glide.shown;
        }
        if glide.key != key {
            glide.key = key;
            glide.from = Some((glide.shown, now));
        }
        let Some((from, start)) = glide.from else {
            glide.shown = target;
            return target;
        };
        if has_landed(start, now) {
            glide.from = None;
            glide.shown = target;
            return target;
        }
        let shown = stretched(from, target, (now - start + LEAD) as f32);
        glide.shown = shown;
        MOVING.set(true);
        shown
    }

    /// Whether the hover of a widget shows.
    fn point(&mut self, id: Id, hot: bool) -> Hover {
        let now = self.now;
        let (at, seen) = find(&mut self.hovers, id);
        if hot {
            match at {
                Some(at) => {
                    let touch = &mut self.hovers[at];
                    (touch.held, touch.seen) = (true, seen);
                }
                None if self.ui_transitions() => self.hovers.push(Touch { id, held: true, seen, since: now }),
                None => {}
            }
            return Hover::On;
        }
        let Some(at) = at else {
            return Hover::Off;
        };
        let touch = &mut self.hovers[at];
        touch.seen = seen;
        if std::mem::take(&mut touch.held) {
            touch.since = now;
        }
        let since = touch.since;
        if self.afterglow(since) == 0.0 {
            self.hovers.swap_remove(at);
            return Hover::Off;
        }
        Hover::Left(since)
    }

    /// How strongly a hover still shows that ended at `since`.
    fn afterglow(&self, since: f64) -> f32 {
        let left = 1.0 - (self.now - since + LEAD) as f32 / AFTERGLOW;
        if self.ui_transitions() { left.max(0.0) * left } else { 0.0 }
    }

    /// How strongly a hover still shows: 1 under the pointer at once, then fading.
    fn hover(&mut self, id: Id, hot: bool) -> f32 {
        match self.point(id, hot) {
            Hover::On => 1.0,
            Hover::Off => 0.0,
            Hover::Left(since) => {
                MOVING.set(true);
                self.afterglow(since)
            }
        }
    }

    /// The scale of a control: smaller while it is held down, and past its size when let go.
    fn press(&mut self, id: Id, down: bool) -> f32 {
        const DEPTH: f32 = 0.14;
        const FREQUENCY: f32 = 44.0;
        const DAMPING: f32 = 0.38;
        let now = self.now;
        let (at, seen) = find(&mut self.presses, id);
        if down {
            match at {
                Some(at) => {
                    let touch = &mut self.presses[at];
                    (touch.held, touch.seen) = (true, seen);
                }
                None if self.ui_transitions() => self.presses.push(Touch { id, held: true, seen, since: now }),
                None => return 1.0,
            }
            return 1.0 - DEPTH;
        }
        let Some(at) = at else {
            return 1.0;
        };
        let touch = &mut self.presses[at];
        touch.seen = seen;
        if std::mem::take(&mut touch.held) {
            touch.since = now;
        }
        let t = (now - touch.since + LEAD) as f32;
        if spring_rests(t, FREQUENCY, DAMPING) || !self.ui_transitions() {
            self.presses.swap_remove(at);
            return 1.0;
        }
        MOVING.set(true);
        1.0 - DEPTH * (1.0 - spring(t, FREQUENCY, DAMPING))
    }
}

/// Recent `touches` entry for `id` (if not stale) and current pass.
fn find(touches: &mut Vec<Touch>, id: Id) -> (Option<usize>, u64) {
    let (pass, since) = flow::pass();
    let at = touches.iter().position(|t| t.id == id);
    if let Some(at) = at.filter(|at| touches[*at].seen < since) {
        touches.swap_remove(at);
        return (None, pass);
    }
    (at, pass)
}

/// Whether a selection that began to move at `start` is in place.
fn has_landed(start: f64, now: f64) -> bool {
    spring_rests((now - start + LEAD) as f32, 34.0, 0.86)
}

const fn edges(rect: Rect) -> [f32; 4] {
    [rect.min.x, rect.min.y, rect.max.x, rect.max.y]
}

/// The edge in front races ahead and the one behind catches up, so the shape stretches like a
/// drop on its way.
fn stretched(from: Rect, to: Rect, t: f32) -> Rect {
    let (front, back) = (spring(t, 54.0, 0.8), spring(t, 34.0, 0.86));
    let axis = |from: egui::Rangef, to: egui::Rangef| {
        let forward = to.center() >= from.center();
        let (low, high) = if forward { (back, front) } else { (front, back) };
        egui::Rangef::new(
            egui::lerp(from.min..=to.min, low),
            egui::lerp(from.max..=to.max, high),
        )
    };
    Rect::from_x_y_ranges(axis(from.x_range(), to.x_range()), axis(from.y_range(), to.y_range()))
}

/// Turns Zen Mode on or off. Returns whether that changed anything.
pub fn set_calm(calm: bool) -> bool {
    CALM.replace(calm) != calm
}

/// Sets mesh desaturation from full color (0) to the greys between ink and paper (1).
pub fn set_desaturation(amount: f32) {
    let amount = amount.clamp(0.0, 1.0);
    // One amount for the whole process, while tests that compare colours run side by side.
    #[cfg(not(test))]
    {
        #[cfg(not(target_os = "ios"))]
        eframe::egui_glow::set_greyscale(amount);
        eframe::egui_wgpu::set_greyscale(amount);
    }
    DESATURATION.set(amount);
}

/// Current mesh desaturation, also used by glass callbacks.
pub fn desaturation() -> f32 {
    DESATURATION.get()
}

/// Whether Zen Mode is on. General interface motion, spinners, pulses,
/// scrolling animations and the text cursor stand still in Zen Mode.
pub fn is_calm() -> bool {
    CALM.get()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    ThemeTransition,
    ZenTransition,
    UiTransitions,
    GlassLighting,
    AmbientMotion,
    StatusMotion,
    GraphAndArena,
}

impl Effect {
    pub fn preference(self, effects: &mut AnimationEffects) -> &mut bool {
        match self {
            Self::ThemeTransition => &mut effects.theme_transition,
            Self::ZenTransition => &mut effects.zen_transition,
            Self::UiTransitions => &mut effects.ui_transitions,
            Self::GlassLighting => &mut effects.glass_lighting,
            Self::AmbientMotion => &mut effects.ambient_motion,
            Self::StatusMotion => &mut effects.status_motion,
            Self::GraphAndArena => &mut effects.graph_and_arena,
        }
    }
}

pub fn effect(effect: Effect) -> bool {
    MOTION.with_borrow(|m| m.effect(effect))
}

/// Enables the panel transition and incoming text fade while other Zen effects stay still.
pub fn set_zen_motion(enabled: bool) {
    ZEN_MOTION.set(enabled);
}

pub fn zen_transition_on() -> bool {
    ZEN_MOTION.get()
}

pub fn zen_motion() -> bool {
    is_calm() && zen_transition_on()
}

#[derive(Clone, Copy)]
pub(crate) enum ZenControl {
    Vibe,
    Zen,
    Search,
}

/// A quadratic arc from the Zen slot (0) to the normal position (1) bends toward the top edge.
pub(crate) fn zen_control_position(home: Pos2, slot: Pos2, flight: f32) -> Pos2 {
    let bend = home.lerp(slot, 0.5).lerp(Pos2::new(home.x, slot.y), 0.6);
    slot.lerp(bend, flight).lerp(bend.lerp(home, flight), flight)
}

/// Long flights dim at the midpoint. Stationary controls stay opaque.
pub(crate) fn zen_control_opacity(home: Pos2, slot: Pos2, flight: f32) -> f32 {
    let far = (home.distance(slot) / 240.0).min(1.0);
    1.0 - 2.0 * flight * (1.0 - flight) * far
}

/// Duration of a full transition in either direction, in seconds.
const ZEN_TIME: f64 = 1.2;

/// All curves share one clock so reversing midway retraces the same path.
#[derive(Default)]
pub struct ZenPanels {
    /// Last frame time and linear progress from normal (0) to Zen (1).
    last: Option<(f64, f64)>,
    homes: [Option<Pos2>; 3],
}

impl ZenPanels {
    pub fn update(&mut self, now: f64, zen: bool, enabled: bool) {
        let target = if zen { 1.0 } else { 0.0 };
        let depth = match self.last {
            Some((last, depth)) if enabled && depth != target => {
                let step = (now - last).clamp(0.0, 1.0 / 30.0) / ZEN_TIME;
                if (target - depth).abs() <= step + 1e-9 {
                    target
                } else {
                    depth + (target - depth).signum() * step
                }
            }
            _ => target,
        };
        self.last = Some((now, depth));
    }

    fn depth(&self) -> f64 {
        self.last.map_or(0.0, |(_, depth)| depth)
    }

    /// Goes from 0 to 1 while the window goes from `from` to `to`. Slow at both ends.
    fn eased(&self, from: f64, to: f64) -> f32 {
        let part = ((self.depth() - from) / (to - from)).clamp(0.0, 1.0);
        (part * part * (3.0 - 2.0 * part)) as f32
    }

    /// Both docks move together to avoid pushing the conversation from side to side.
    pub fn visibility(&self) -> f32 {
        1.0 - self.eased(0.05, 0.85)
    }

    /// The opacity of the tab strip and the panel buttons, which are gone before the controls pass.
    pub fn tabs(&self) -> f32 {
        1.0 - self.eased(0.0, 0.4)
    }

    /// How far the panel buttons have moved aside, from 0 to 1. They wait until the tabs beside them have
    /// nearly faded, and are out of the way before the controls land.
    pub fn room(&self) -> f32 {
        self.eased(0.25, 0.65)
    }

    /// Grayscale blend for [`set_desaturation`].
    pub fn desaturation(&self) -> f32 {
        self.eased(0.0, 0.8)
    }

    /// The opacity of the bar behind the controls in Zen Mode.
    pub fn bar(&self) -> f32 {
        self.eased(0.7, 1.0)
    }

    /// How far `control` is from its place in Zen Mode, for [`zen_control_position`]. They leave one
    /// after the other, the leaf first.
    pub(crate) fn flight(&self, control: ZenControl) -> f32 {
        let turn = match control {
            ZenControl::Zen => 0.0,
            ZenControl::Vibe => 1.0,
            ZenControl::Search => 2.0,
        };
        let start = 0.08 + 0.04 * turn;
        1.0 - self.eased(start, start + 0.8)
    }

    /// Hide the home illustration halfway through the transition.
    pub fn page_is_zen(&self) -> bool {
        self.depth() >= 0.5
    }

    /// Whether the controls are in transit.
    pub fn flying(&self) -> bool {
        self.depth() > 0.0 && self.depth() < 1.0
    }

    /// Whether the controls have settled in Zen Mode.
    pub fn in_zen(&self) -> bool {
        self.depth() == 1.0
    }

    pub(crate) fn record_home(&mut self, control: ZenControl, home: Pos2) {
        self.homes[control as usize] = Some(home);
    }

    pub(crate) fn home(&self, control: ZenControl, fallback: Pos2) -> Pos2 {
        self.homes[control as usize].unwrap_or(fallback)
    }

    pub fn moving(&self, zen: bool) -> bool {
        self.last.is_some_and(|(_, depth)| depth != if zen { 1.0 } else { 0.0 })
    }

    pub fn request_frame(&self, ctx: &egui::Context, zen: bool) {
        if self.moving(zen) {
            next_frame(ctx);
        }
    }
}

pub(crate) const ZEN_TEXT_FADE: f64 = 0.9;

pub(crate) fn incoming_text_opacity(age: f64, animate: bool, zen: bool) -> f32 {
    if !animate || !zen {
        return 1.0;
    }
    let progress = (age / ZEN_TEXT_FADE).clamp(0.0, 1.0) as f32;
    progress * progress * (3.0 - 2.0 * progress)
}

#[cfg(test)]
pub fn tick(now: f64, on: bool) {
    tick_effects(now, on, AnimationEffects::default());
}

/// Advances the animation clock and reports preference changes that invalidate retained paint.
pub fn tick_effects(now: f64, on: bool, effects: AnimationEffects) -> bool {
    MOTION.with_borrow_mut(|m| {
        m.now += (now - m.clock).clamp(0.0, LONGEST_STEP);
        m.clock = now;
        m.ticked = Some(Instant::now());
        let changed = m.on != on || m.effects != effects;
        if changed && (!on || !effects.ui_transitions) {
            m.glides.clear();
            m.hovers.clear();
            m.presses.clear();
            m.pops.clear();
            m.page = None;
            m.sent.clear();
        }
        if changed && (!on || !effects.status_motion) {
            m.moments.clear();
            m.stopped.clear();
        }
        m.on = on;
        m.effects = effects;
        changed
    })
}

/// Asks for the next frame of something that moves by itself, like a spinner or a scene.
///
/// While the user is at the window it comes with the next refresh of the display. A timer would run
/// against the refreshes, and some steps would last a refresh longer than others.
pub fn next_frame(ctx: &egui::Context) {
    let (at_it, rate) = ctx.input(|i| (i.focused || i.pointer.has_pointer(), i.viewport().monitor_refresh_rate));
    if at_it {
        // Without a delay egui adds a second frame, and takes the window for one that still settles.
        ctx.request_repaint_after(Duration::from_nanos(1));
        return;
    }
    let now = MOTION.with_borrow(|m| m.clock + m.ticked.map_or(0.0, |at| at.elapsed().as_secs_f64()));
    ctx.request_repaint_after(Duration::from_secs_f64(until_step(now, rate.map_or(60.0, f64::from))));
}

/// The time until the next step of a window that the user is not at. The steps are a whole number of
/// refreshes apart, counted from the start of the clock, so that late frames do not add up.
fn until_step(now: f64, rate: f64) -> f64 {
    let refresh = 1.0 / rate.clamp(20.0, 1000.0);
    let step = (AWAY_STEP / refresh).round().max(1.0) * refresh;
    let left = step - now.rem_euclid(step);
    // A frame in the refresh before the step stands for it.
    if left < 0.5 * refresh { left + step } else { left }
}

/// Like [`is_moving`], and forgets it.
pub fn take_moving() -> bool {
    MOVING.take()
}

/// Starts a pass, after [`flow::begin_pass`]. What is no longer drawn is forgotten.
pub fn begin_pass() {
    MOVING.set(false);
    MOTION.with_borrow_mut(|m| {
        if !m.hovers.is_empty() || !m.presses.is_empty() {
            let recent = flow::oldest();
            m.hovers.retain(|t| t.seen >= recent);
            m.presses.retain(|t| t.seen >= recent);
        }
        m.pops.retain_mut(|pop| std::mem::take(&mut pop.seen));
        let (now, on) = (m.now, m.effect(Effect::StatusMotion));
        m.moments.retain(|moment| on && now - moment.since < f64::from(moment.what.time()));
        // Request cleanup frame even if offscreen so sparks clear.
        if !m.moments.is_empty() {
            MOVING.set(true);
        }
    });
}

/// Whether something painted in the last full frame still moves, so that the next one differs.
pub fn is_moving() -> bool {
    MOVING.get()
}

/// Keeps frames coming for motion that is kept elsewhere.
pub fn keep_moving() {
    MOVING.set(true);
}

/// The time in seconds that motion runs on.
pub fn now() -> f64 {
    MOTION.with_borrow(|m| m.now)
}

pub fn is_on() -> bool {
    MOTION.with_borrow(|m| m.on)
}

/// Glide to `target` only when `key` changes. Otherwise follow `target` exactly through scrolling and
/// resizing.
pub fn settle(id: Id, key: u64, target: Rect) -> Rect {
    MOTION.with_borrow_mut(|m| m.glide(id, key, target, false))
}

/// Whether `settle(id, key, ..)` will glide on this pass (either `key` changed or slack remains).
pub fn is_settling(id: Id, key: u64) -> bool {
    MOTION.with_borrow(|m| {
        m.ui_transitions() && m.glides.iter().find(|g| g.id == id).is_some_and(|g| {
            g.key != key || g.shown != g.target || g.from.is_some()
        })
    })
}

/// Current widget hover-fill intensity.
pub fn hover(id: Id, hot: bool) -> f32 {
    MOTION.with_borrow_mut(|m| m.hover(id, hot))
}

/// Like [`hover`], for a fill that fades on its own ([`crate::pane::fading`]).
pub fn point(id: Id, hot: bool) -> Hover {
    MOTION.with_borrow_mut(|m| m.point(id, hot))
}

/// How strongly the hover fill of a widget still shows that the pointer left at `since`.
pub fn afterglow(since: f64) -> f32 {
    MOTION.with_borrow(|m| m.afterglow(since))
}

/// Current paint-order index for subsequent shapes.
pub fn mark(ui: &Ui) -> ShapeIdx {
    let layer = ui.layer_id();
    ui.ctx().graphics(|g| g.get(layer).map_or(ShapeIdx(0), |list| list.next_idx()))
}

/// Moves what was painted since `from` by `transform`, and cuts it off at `clip`.
pub fn shift(ui: &Ui, from: ShapeIdx, transform: TSTransform, clip: Rect) {
    shift_range(ui, from, mark(ui), transform, clip);
}

/// Like [`shift`], for what was painted between two marks.
pub fn shift_range(ui: &Ui, from: ShapeIdx, to: ShapeIdx, transform: TSTransform, clip: Rect) {
    let layer = ui.layer_id();
    ui.ctx().graphics_mut(|g| {
        let list = g.entry(layer);
        for idx in from.0..to.0 {
            list.mutate_shape(ShapeIdx(idx), |shape| {
                shape.clip_rect = transform.mul_rect(shape.clip_rect).intersect(clip);
                shape.transform_after_tessellation = transform * shape.transform_after_tessellation;
            });
        }
    });
}

fn scale_around(center: Pos2, scale: f32) -> TSTransform {
    TSTransform::new(center.to_vec2() * (1.0 - scale), scale)
}

/// Paints a control that gives under a press and springs back.
pub fn pressable(ui: &Ui, resp: &egui::Response, paint: impl FnOnce()) {
    let down = resp.is_pointer_button_down_on();
    let scale = MOTION.with_borrow_mut(|m| m.press(resp.id, down));
    if scale == 1.0 {
        paint();
        return;
    }
    let from = mark(ui);
    paint();
    shift(ui, from, scale_around(resp.rect.center(), scale), Rect::EVERYTHING);
}

/// Reserve a paint slot before drawing the rows or tabs. The selected item reports where to paint its fill.
pub struct Pill {
    id: Id,
    at: ShapeIdx,
    clip: Rect,
    target: Cell<Option<(Id, Rect, Rect)>>,
    place: Cell<Option<Rect>>,
}

impl Pill {
    pub fn new(ui: &Ui, id: Id) -> Self {
        Self {
            id,
            at: ui.painter().add(Shape::Noop),
            clip: ui.clip_rect(),
            target: Cell::new(None),
            place: Cell::new(None),
        }
    }

    /// Reports the selected row of a theme in which the row paints its own fill.
    pub fn select_unpainted(&self, rect: Rect) {
        self.place.set(Some(rect));
    }

    /// Reports the selected row or tab `key`. Returns whether the fill has yet to reach it when
    /// this frame is painted.
    pub fn select(&self, ui: &Ui, key: Id, rect: Rect) -> bool {
        self.target.set(Some((key, rect, ui.clip_rect())));
        self.place.set(Some(rect));
        MOTION.with_borrow(|m| {
            let glide = m.glides.iter().find(|g| g.id == self.id);
            m.ui_transitions() && glide.is_some_and(|g| {
                g.key != key.value() || g.from.is_some_and(|(_, start)| !has_landed(start, m.now))
            })
        })
    }

    /// Where the selected row or tab was reported.
    pub fn place(&self) -> Option<Rect> {
        self.place.get()
    }

    /// Moves the fill along with a row or tab that is on its way, and cuts it off at `clip`.
    pub fn carry(&self, by: Vec2, clip: Rect) {
        self.target.set(self.target.get().map(|(key, rect, old)| (key, rect.translate(by), old.intersect(clip))));
        self.place.set(self.place.get().map(|rect| rect.translate(by)));
    }

    /// Glides the fill from the previous selection when it changes.
    pub fn paint(self, ui: &Ui, radius: u8, fill: Color32) {
        self.paint_inner(ui, None, radius, fill);
    }

    /// Paints selection pill with theme material (Liquid Glass gel capsule when enabled).
    pub fn paint_styled(self, ui: &Ui, p: &Palette, radius: u8, fill: Color32) {
        // Light glass takes the color of the fill, and the channels of a translucent one are dark.
        let fill = if p.glass.is_some() && !p.dark { p.surface1.blend(fill) } else { fill };
        self.paint_inner(ui, p.glass, radius, fill);
    }

    fn paint_inner(self, ui: &Ui, glass: Option<crate::theme::GlassMaterial>, radius: u8, fill: Color32) {
        let Some((key, target, clip)) = self.target.get() else {
            // With nothing selected in view the next selection appears in place.
            MOTION.with_borrow_mut(|m| m.glides.retain(|g| g.id != self.id));
            return;
        };
        let shown = MOTION.with_borrow_mut(|m| m.glide(self.id, key.value(), target, true));
        let clip = if shown == target { clip } else { self.clip };
        let shape = match glass {
            Some(g) => crate::ui::glass::glass_pill_shape(shown, f32::from(radius), fill, g),
            None => Shape::rect_filled(shown, CornerRadius::same(radius), fill),
        };
        ui.painter().with_clip_rect(clip).set(self.at, shape);
    }
}

/// How far the page is from its place. `toward` tells from where a new one comes, as a unit vector.
pub fn page_offset(
    view: ActiveView,
    workspace: Option<&str>,
    agent: Option<&str>,
    toward: impl FnOnce(&PageAt) -> Vec2,
) -> Vec2 {
    MOTION.with_borrow_mut(|m| {
        let now = m.now;
        let stays = m.page.as_ref().is_some_and(|(at, ..)| {
            at.view == view && at.agent.as_deref() == agent && at.workspace.as_deref() == workspace
        });
        if !stays {
            let at = PageAt {
                view,
                workspace: workspace.map(ToOwned::to_owned),
                agent: agent.map(ToOwned::to_owned),
            };
            m.page = Some(match &m.page {
                Some((before, ..)) => {
                    let from = toward(before);
                    (at, now, from)
                }
                None => (at, f64::NEG_INFINITY, Vec2::ZERO),
            });
        }
        let Some((_, since, from)) = &m.page else {
            return Vec2::ZERO;
        };
        let left = PAGE_TRAVEL * left_after(m.since(*since));
        if !m.ui_transitions() || left < 0.4 {
            return Vec2::ZERO;
        }
        MOVING.set(true);
        *from * left
    })
}

/// Notes that a message was sent to an agent.
pub fn message_sent(agent: &str) {
    MOTION.with_borrow_mut(|m| {
        m.sent.retain(|(id, _)| id != agent);
        if m.ui_transitions() {
            m.sent.push((agent.to_owned(), m.now));
        }
    });
}

/// How the message that was just sent to an agent is moved around the corner it hangs on, until it is in place.
pub fn sent_transform(agent: &str, corner: Pos2) -> Option<TSTransform> {
    const FREQUENCY: f32 = 32.0;
    const DAMPING: f32 = 0.74;
    MOTION.with_borrow_mut(|m| {
        let at = m.sent.iter().position(|(id, _)| id == agent)?;
        let t = m.since(m.sent[at].1);
        if !m.ui_transitions() || spring_rests(t, FREQUENCY, DAMPING) {
            m.sent.swap_remove(at);
            return None;
        }
        MOVING.set(true);
        let left = 1.0 - spring(t, FREQUENCY, DAMPING);
        let fly = TSTransform::from_translation(Vec2::new(0.0, SENT_TRAVEL * left));
        Some(fly * scale_around(corner, 1.0 - 0.12 * left))
    })
}

/// Whether a message to an agent may still be on its way.
pub fn has_sent(agent: &str) -> bool {
    MOTION.with_borrow(|m| m.sent.iter().any(|(id, _)| id == agent))
}

/// Lets menus, dialogs, tooltips and toasts that opened grow out of the pointer beside them, or
/// out of their upper edge. Runs after everything is drawn.
pub fn pop_in(ctx: &egui::Context, skip: &[LayerId]) {
    const FREQUENCY: f32 = 50.0;
    const DAMPING: f32 = 0.62;
    if !effect(Effect::UiTransitions) {
        return;
    }
    let screen = ctx.viewport_rect();
    let opened: Vec<(LayerId, Rect)> = ctx.memory(|m| {
        m.layer_ids()
            .filter(|l| matches!(l.order, Order::Middle | Order::Foreground | Order::Tooltip) && !skip.contains(l))
            .filter(|l| m.areas().is_visible(l))
            .filter_map(|l| Some((l, m.area_rect(l.id)?)))
            // One that covers the window is a backdrop or a picture.
            .filter(|(_, r)| r.width() < screen.width() * 0.9 || r.height() < screen.height() * 0.9)
            .collect()
    });
    if opened.is_empty() {
        return;
    }
    let pointer = ctx.pointer_latest_pos();
    let moves = MOTION.with_borrow_mut(|m| {
        let now = m.now;
        let mut moves = Vec::new();
        for (layer, rect) in opened {
            let at = m.pops.iter().position(|pop| pop.layer == layer).unwrap_or_else(|| {
                m.pops.push(Pop { layer, seen: true, since: now, origin: Pos2::ZERO });
                m.pops.len() - 1
            });
            let pop = &mut m.pops[at];
            pop.seen = true;
            if pop.since == now {
                pop.origin = pop_origin(rect, pointer, layer.order);
            }
            let t = (now - pop.since + LEAD) as f32;
            if spring_rests(t, FREQUENCY, DAMPING) {
                continue;
            }
            let shrink = (POP_TRAVEL / rect.size().max_elem().max(1.0)).min(0.14);
            let scale = 1.0 - shrink * (1.0 - spring(t, FREQUENCY, DAMPING));
            moves.push((layer, scale_around(pop.origin, scale)));
        }
        moves
    });
    if moves.is_empty() {
        return;
    }
    MOVING.set(true);
    ctx.graphics_mut(|g| {
        for (layer, transform) in moves {
            g.entry(layer).transform_after_rounding(transform);
        }
    });
}

/// The point that stays in place while `rect` grows.
fn pop_origin(rect: Rect, pointer: Option<Pos2>, order: Order) -> Pos2 {
    const NEAR: f32 = 36.0;
    // A pointer well inside did not open it.
    let beside = |at: &Pos2| rect.expand(NEAR).contains(*at) && !rect.shrink(4.0).contains(*at);
    match pointer.filter(beside) {
        Some(at) => rect.clamp(at),
        None if order == Order::Tooltip => rect.center_bottom() + Vec2::new(0.0, NEAR),
        None => rect.center_top(),
    }
}

/// Notes that an agent was told to stop.
pub fn agent_stopped(agent: &str) {
    MOTION.with_borrow_mut(|m| {
        if m.effect(Effect::StatusMotion) && !m.stopped.iter().any(|id| id == agent) {
            m.stopped.push(agent.to_owned());
        }
    });
}

/// Records agent status change for sidebar/tab indicators.
pub fn status_changed(agent: &str, workspace: Option<&str>, before: AgentStatus, after: AgentStatus) {
    let what = match (before, after) {
        (AgentStatus::Running, AgentStatus::Idle | AgentStatus::Unread) => What::Done,
        (AgentStatus::NeedsInput | AgentStatus::Failed, _) if before == after => return,
        (_, AgentStatus::NeedsInput) => What::Asks,
        (AgentStatus::Running | AgentStatus::NeedsInput, AgentStatus::Failed) => What::Failed,
        _ => return,
    };
    MOTION.with_borrow_mut(|m| {
        let stopped = m.stopped.iter().position(|id| id == agent);
        if let Some(at) = stopped {
            m.stopped.swap_remove(at);
        }
        if !m.effect(Effect::StatusMotion) || (what == What::Done && stopped.is_some()) {
            return;
        }
        m.moments.retain(|moment| moment.agent != agent);
        m.moments.push(Moment {
            agent: agent.to_owned(),
            workspace: workspace.map(ToOwned::to_owned),
            what,
            since: m.now,
        });
    });
}

/// The color of what just happened to an agent, and how much of its time has passed, from 0 to 1.
pub fn outcome(p: &Palette, agent: &str) -> Option<(Color32, f32)> {
    MOTION.with_borrow(|m| {
        let moment = m.moments.iter().find(|moment| moment.agent == agent)?;
        let color = match moment.what {
            What::Done => p.dot_success,
            What::Asks => p.dot_warning,
            What::Failed => p.dot_danger,
        };
        Some((color, (m.since(moment.since) / moment.what.time()).min(1.0)))
    })
}

/// Paints what just happened to the agent or workspace `owner` around its status mark at `center`:
/// sparks when it finished, ripples when it asks. Returns how far a failure shakes the mark.
pub fn paint_moment(painter: &Painter, p: &Palette, center: Pos2, owner: &str) -> Vec2 {
    MOTION.with_borrow(|m| {
        let is_owner = |moment: &&Moment| {
            moment.agent == owner || moment.workspace.as_deref() == Some(owner)
        };
        let Some(moment) = m.moments.iter().rev().find(is_owner) else {
            return Vec2::ZERO;
        };
        MOVING.set(true);
        let t = m.since(moment.since);
        match moment.what {
            What::Done => paint_sparks(painter, p, center, (t / DONE_TIME).min(1.0)),
            What::Asks => {
                for delay in [0.0, 0.22] {
                    let part = (t - delay) / (ASK_TIME - 0.25);
                    if (0.0..1.0).contains(&part) {
                        let grown = 1.0 - (1.0 - part).powi(3);
                        let color = p.dot_warning.gamma_multiply(0.8 * (1.0 - part));
                        let stroke = Stroke::new(1.5, color);
                        painter.circle_stroke(center, 5.0 + 13.0 * grown, stroke);
                    }
                }
            }
            What::Failed => {
                let left = (1.0 - t / SHAKE_TIME).max(0.0);
                return Vec2::new((t * TAU * 9.0).sin() * 4.0 * left, 0.0);
            }
        }
        Vec2::ZERO
    })
}

/// A ring that opens and sparks that fly off and fall. `part` runs from 0 to 1.
fn paint_sparks(painter: &Painter, p: &Palette, center: Pos2, part: f32) {
    let out = 1.0 - (1.0 - part).powi(3);
    let left = 1.0 - part;
    let ring = Stroke::new(2.0 * left, p.dot_success.gamma_multiply(left));
    painter.circle_stroke(center, 4.0 + 11.0 * out, ring);
    let colors = [p.dot_success, p.accent_bright, p.dot_warning];
    for i in 0..SPARKS {
        // Uneven, and the same every time.
        let uneven = (i as f32 * 0.618_034).fract();
        let angle = (i as f32 + 0.6 * uneven) / SPARKS as f32 * TAU;
        let far = 13.0 + 13.0 * uneven;
        let fall = Vec2::new(0.0, 9.0 * part * part);
        let at = center + Vec2::angled(angle) * far * out + fall;
        let color = colors[i % colors.len()].gamma_multiply(left.sqrt());
        painter.circle_filled(at, (0.9 + 1.1 * uneven) * left.sqrt(), color);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn master_motion_and_each_effect_gate_independently() {
        let effects = [
            Effect::ThemeTransition, Effect::ZenTransition, Effect::UiTransitions,
            Effect::GlassLighting, Effect::AmbientMotion, Effect::StatusMotion, Effect::GraphAndArena,
        ];
        for disabled in effects {
            let mut prefs = AnimationEffects::default();
            *disabled.preference(&mut prefs) = false;
            tick_effects(0.0, true, prefs);
            for item in effects {
                assert_eq!(effect(item), item != disabled, "{item:?} with {disabled:?} disabled");
            }
            tick_effects(1.0, false, prefs);
            assert!(!is_on());
            assert!(effects.into_iter().all(|item| !effect(item)));
        }
    }

    use super::*;

    const HOME: Pos2 = Pos2::new(70.0, 790.0);
    const SLOT: Pos2 = Pos2::new(1200.0, 25.0);
    const CONTROLS: [ZenControl; 3] = [ZenControl::Zen, ZenControl::Vibe, ZenControl::Search];

    /// Everything that the window reads from the transition, each going from 0 to 1 into Zen Mode.
    fn zen_look(panels: &ZenPanels) -> [f32; 8] {
        let [zen, vibe, search] = CONTROLS.map(|control| 1.0 - panels.flight(control));
        let [docks, tabs] = [panels.visibility(), panels.tabs()].map(|shown| 1.0 - shown);
        [docks, tabs, panels.desaturation(), panels.bar(), panels.room(), zen, vibe, search]
    }

    /// Sample at 60 Hz, reversing direction after each frame listed in `turns`.
    fn zen_looks(frames: usize, turns: &[usize]) -> Vec<[f32; 8]> {
        let mut panels = ZenPanels::default();
        panels.update(0.0, false, true);
        let frame = |frame: usize| {
            let zen = turns.iter().filter(|turn| **turn < frame).count() % 2 == 1;
            panels.update(frame as f64 / 60.0, zen, true);
            zen_look(&panels)
        };
        (0..=frames).map(frame).collect()
    }

    #[test]
    fn leaving_zen_mode_plays_entering_it_backwards() {
        let looks = zen_looks(144, &[0, 72]);
        assert_eq!(looks[0], [0.0; 8]);
        assert_eq!(looks[72], [1.0; 8], "all parts arrive with the last frame");
        assert_eq!(looks[144], [0.0; 8]);
        assert!(looks[71] != [1.0; 8]);
        for frame in 1..=72 {
            for part in 0..8 {
                let (before, now) = (looks[frame - 1][part], looks[frame][part]);
                assert!(now >= before, "part {part} goes back in frame {frame}");
                assert!((now - looks[144 - frame][part]).abs() < 1e-4, "part {part} in frame {frame}");
            }
        }
    }

    #[test]
    fn turning_back_midway_never_jumps() {
        for turn in [1, 5, 20, 36, 50, 71] {
            let looks = zen_looks(2 * turn + 1, &[0, turn]);
            for (frame, pair) in looks.windows(2).enumerate() {
                for part in 0..8 {
                    // The bar fades in fastest: at most 1.5 times its average step.
                    let step = (pair[1][part] - pair[0][part]).abs();
                    assert!(step <= 1.5 / (0.3 * 72.0) + 1e-4, "part {part} jumps by {step} in frame {frame}");
                }
            }
            assert_eq!(looks[2 * turn], [0.0; 8], "it takes as long back as it came");
        }
    }

    #[test]
    fn color_leaves_first_and_the_tabs_make_way_for_the_controls() {
        let looks = zen_looks(72, &[0]);
        let [panels, tabs, color, bar, room, leaf, .., search] = looks[4];
        assert!(color > 0.0 && tabs > 0.0, "the first frames answer the key");
        assert_eq!([bar, room, leaf, search], [0.0; 4]);
        assert!(panels < 0.01, "{panels}");
        for [_, tabs, _, bar, room, leaf, vibe, search] in looks {
            assert!(leaf < 0.5 || tabs == 1.0, "the leaf passes over tabs");
            assert!(leaf >= vibe && vibe >= search);
            assert!(bar == 0.0 || leaf > 0.8, "the bar is there before the leaf");
            assert!(room == 0.0 || tabs > 0.6, "the buttons move over the tabs");
            assert!(room == 1.0 || leaf < 0.82, "the leaf lands on the buttons");
        }
    }

    #[test]
    fn controls_pass_beside_the_page_and_end_exactly_in_place() {
        let at = |flight| zen_control_position(HOME, SLOT, flight);
        assert_eq!((at(1.0), at(0.0)), (HOME, SLOT));
        let mut before = HOME;
        for step in 1..=100 {
            let now = at(1.0 - step as f32 / 100.0);
            assert!(now.x >= before.x && now.y <= before.y, "it turns back at step {step}");
            before = now;
        }
        // Halfway it is well above the straight line between the two.
        assert!(at(0.5).y < HOME.lerp(SLOT, 0.5).y - 100.0);
        let level = Pos2::new(300.0, SLOT.y);
        assert_eq!(zen_control_position(level, SLOT, 0.4).y, SLOT.y);

        let opacity = |home, flight| zen_control_opacity(home, SLOT, flight);
        assert_eq!([opacity(HOME, 0.0), opacity(HOME, 0.5), opacity(HOME, 1.0)], [1.0, 0.5, 1.0]);
        assert_eq!(opacity(SLOT, 0.5), 1.0, "a control that stays does not blink");
    }

    #[test]
    fn zen_motion_clamps_stalls_and_requests_frames_only_while_moving() {
        let ctx = egui::Context::default();
        for _ in 0..3 {
            ctx.run_ui(egui::RawInput::default(), |_| {}).drop_without_applying_deltas();
        }
        let mut stalled = ZenPanels::default();
        let mut capped = ZenPanels::default();
        let mut step = |time, zen, enabled| {
            stalled.update(time, zen, enabled);
            let out = ctx.run_ui(egui::RawInput::default(), |ui| stalled.request_frame(ui.ctx(), zen));
            let delay = out.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
            out.drop_without_applying_deltas();
            (zen_look(&stalled), delay)
        };

        assert_eq!(step(0.0, false, true), ([0.0; 8], Duration::MAX));
        capped.update(0.0, false, true);
        capped.update(1.0 / 30.0, true, true);
        assert!(capped.desaturation() > 0.0);
        assert_eq!(step(20.0, true, true), (zen_look(&capped), Duration::from_nanos(1)));
        assert_eq!(step(20.01, true, false), ([1.0; 8], Duration::MAX));
        assert_eq!(step(20.02, false, false), ([0.0; 8], Duration::MAX));

        assert_eq!(step(21.0, true, true).1, Duration::from_nanos(1));
        for frame in 1..70 {
            assert_eq!(step(21.0 + f64::from(frame) / 60.0, true, true).1, Duration::from_nanos(1));
        }
        assert_eq!(step(22.2, true, true), ([1.0; 8], Duration::MAX));
        assert_eq!(step(23.0, true, true), ([1.0; 8], Duration::MAX));
    }

    #[test]
    fn zen_motion_incoming_text_gently_fades_from_clear_to_opaque() {
        let opacity = |age| incoming_text_opacity(age, true, true);
        assert_eq!(opacity(0.0), 0.0);
        assert!(opacity(0.1) > 0.0 && opacity(0.1) < 0.1);
        assert!(opacity(0.6) > opacity(0.1) && opacity(0.6) < 1.0);
        assert_eq!(opacity(ZEN_TEXT_FADE), 1.0);
        assert_eq!(incoming_text_opacity(0.1, true, false), 1.0);
        assert_eq!(incoming_text_opacity(0.1, false, true), 1.0);
    }

    const A: Rect = Rect { min: Pos2::new(0.0, 0.0), max: Pos2::new(100.0, 28.0) };
    const B: Rect = Rect { min: Pos2::new(200.0, 0.0), max: Pos2::new(320.0, 28.0) };

    fn motion(on: bool) -> Motion {
        Motion { on, now: 1.0, ..Default::default() }
    }

    #[test]
    fn a_selection_moves_in_its_first_frame_and_lands_on_its_target() {
        let mut m = motion(true);
        let id = Id::unique("pill");
        assert_eq!(m.glide(id, 1, A, true), A);
        let first = m.glide(id, 2, B, true);
        assert!(first.right() > A.right() && first.right() < B.right(), "{first:?}");
        m.now += 0.03;
        let next = m.glide(id, 2, B, true);
        assert!(next.width() > B.width(), "the front runs ahead: {next:?}");
        m.now += 0.3;
        assert_eq!(m.glide(id, 2, B, true), B);
        // Scrolling moves the target without a new selection.
        let scrolled = B.translate(Vec2::new(-40.0, 0.0));
        assert_eq!(m.glide(id, 2, scrolled, true), scrolled);
    }

    #[test]
    fn frames_of_a_window_that_the_user_is_not_at_stay_evenly_spaced() {
        for rate in [59.94, 60.0, 119.99, 144.0, 165.0, 240.0] {
            let refresh = 1.0 / rate;
            let mut now = 1000.0;
            now += until_step(now, rate);
            let first = now;
            let mut steps = Vec::new();
            for i in 0..600 {
                // Each frame wakes a little late, and asks after it was laid out.
                let late = f64::from(i % 7) * 1e-4;
                let asked = now + late + 0.0009;
                let next = asked + until_step(asked, rate);
                steps.push((next - now) / refresh);
                now = next;
            }
            let whole = steps[0].round();
            assert!(steps.iter().all(|step| (step - whole).abs() < 1e-6), "{rate}: {steps:?}");
            assert!((now - first - 600.0 * whole * refresh).abs() < 1e-6, "no drift at {rate}");
            assert!((0.025..0.042).contains(&(whole * refresh)), "{rate}: {whole}");
        }
    }

    #[test]
    fn what_moves_follows_the_display_only_while_the_user_is_at_the_window() {
        let delay = |focused: bool| {
            let ctx = egui::Context::default();
            let input = || egui::RawInput { focused, ..Default::default() };
            for _ in 0..3 {
                ctx.run_ui(input(), |_| {}).drop_without_applying_deltas();
            }
            let out = ctx.run_ui(input(), |ui| {
                tick(ui.input(|i| i.time), true);
                next_frame(ui.ctx());
            });
            let delay = out.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
            out.drop_without_applying_deltas();
            delay
        };
        assert_eq!(delay(true), Duration::from_nanos(1));
        let away = delay(false);
        assert!(away > Duration::from_millis(5) && away < Duration::from_millis(45), "{away:?}");
    }

    #[test]
    fn a_hover_is_forgotten_once_a_pass_does_not_draw_it() {
        let mut m = motion(true);
        let id = Id::unique("row");
        flow::begin_pass(false);
        assert_eq!(m.hover(id, true), 1.0);
        flow::begin_pass(false);
        assert!(m.hover(id, false) > 0.0, "it fades");
        flow::begin_pass(false);
        flow::begin_pass(false);
        assert_eq!(m.hover(id, false), 0.0);
    }

    #[test]
    fn a_tab_knows_in_the_frame_of_the_landing_that_the_fill_is_there() {
        let ctx = egui::Context::default();
        let id = Id::unique("tab_fill");
        let frame = |now: f64, key: &str, place: Rect| {
            tick(now, true);
            begin_pass();
            let mut on_its_way = false;
            ctx.run_ui(egui::RawInput::default(), |ui| {
                let pill = Pill::new(ui, id);
                on_its_way = pill.select(ui, Id::unique(key), place);
                pill.paint(ui, 6, egui::Color32::GRAY);
            })
            .drop_without_applying_deltas();
            (on_its_way, is_moving())
        };
        frame(1.0, "a", A);
        assert_eq!(frame(1.01, "b", B), (true, true));
        // No frame follows the first one in which nothing moves, so its picture is the final one.
        let last = (2..200).map(|i| frame(1.0 + f64::from(i) * 0.01, "b", B)).find(|(_, moves)| !moves);
        assert_eq!(last, Some((false, false)));
    }

    #[test]
    fn a_hover_is_full_at_once_and_fades_after() {
        let mut m = motion(true);
        let id = Id::unique("row");
        assert_eq!(m.hover(id, false), 0.0);
        assert_eq!(m.hover(id, true), 1.0);
        let left = m.hover(id, false);
        assert!(left > 0.5 && left < 1.0, "{left}");
        m.now += 0.5;
        assert_eq!(m.hover(id, false), 0.0);
        assert!(m.hovers.is_empty());
    }

    #[test]
    fn a_control_gives_at_once_and_springs_past_its_size() {
        let mut m = motion(true);
        let id = Id::unique("button");
        assert!(m.press(id, true) < 0.9);
        let mut widest = 0.0_f32;
        for _ in 0..60 {
            widest = widest.max(m.press(id, false));
            m.now += 1.0 / 120.0;
        }
        assert!(widest > 1.01, "{widest}");
        assert_eq!(m.press(id, false), 1.0);
        assert!(m.presses.is_empty());
    }

    #[test]
    fn nothing_moves_when_motion_is_off() {
        let mut m = motion(false);
        let id = Id::unique("off");
        m.glide(id, 1, A, true);
        assert_eq!(m.glide(id, 2, B, true), B);
        assert_eq!(m.hover(id, true), 1.0);
        assert_eq!(m.hover(id, false), 0.0);
        assert_eq!(m.press(id, true), 1.0);
        assert!(m.hovers.is_empty() && m.presses.is_empty());
    }

    #[test]
    fn motion_that_is_turned_off_midway_stops() {
        let mut m = motion(true);
        let id = Id::unique("midway");
        m.hover(id, true);
        m.press(id, true);
        m.on = false;
        assert_eq!(m.hover(id, false), 0.0);
        assert_eq!(m.press(id, false), 1.0);
    }

    #[test]
    fn a_menu_grows_from_the_pointer_beside_it() {
        let menu = Rect::from_min_size(Pos2::new(100.0, 100.0), Vec2::new(200.0, 300.0));
        let origin = |at| pop_origin(menu, at, Order::Foreground);
        assert_eq!(origin(Some(Pos2::new(120.0, 90.0))), Pos2::new(120.0, 100.0));
        assert_eq!(origin(Some(Pos2::new(200.0, 250.0))), menu.center_top());
        assert_eq!(origin(None), menu.center_top());
    }

    #[test]
    fn only_news_about_an_agent_makes_a_moment() {
        use AgentStatus::{Failed, Idle, NeedsInput, Running, Unread};
        tick(1.0, true);
        let count = || MOTION.with_borrow(|m| m.moments.len());
        for (before, after) in [(Idle, Idle), (Idle, Running), (Unread, Idle), (NeedsInput, NeedsInput)] {
            status_changed("a", None, before, after);
        }
        assert_eq!(count(), 0);
        status_changed("a", Some("w"), Running, Unread);
        status_changed("a", Some("w"), Running, NeedsInput);
        assert_eq!(count(), 1, "the latest replaces the one before");
        status_changed("a", Some("w"), NeedsInput, Failed);
        assert!(MOTION.with_borrow(|m| m.moments[0].what == What::Failed));
        begin_pass();
        assert!(is_moving());
        (1..=40).for_each(|frame| tick(1.0 + f64::from(frame) / 40.0, true));
        begin_pass();
        assert!(!is_moving());
        assert_eq!(count(), 0);
        agent_stopped("a");
        status_changed("a", None, Running, Idle);
        assert_eq!(count(), 0, "a stop is no success");
        status_changed("a", None, Running, Idle);
        assert_eq!(count(), 1);
        let mut prefs = AnimationEffects::default();
        prefs.status_motion = false;
        tick_effects(2.0, true, prefs);
        assert_eq!(count(), 0, "disabling status motion clears pending moments");
    }
}
