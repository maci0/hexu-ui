//! Motion of what changes its size or place, and of what goes away.
//!
//! Follows the rule of [`crate::motion`]: a change is laid out and clickable at its final place at
//! once, and only what is painted lags behind. Everything here runs on one spring that starts and
//! ends at rest and keeps its speed when it is pushed again, so lines that stream in or a fold that
//! is closed halfway make no jerk.

use crate::{motion, pane};
use egui::emath::TSTransform;
use egui::epaint::ClippedShape;
use egui::layers::ShapeIdx;
use egui::scroll_area::ScrollAreaOutput;
use egui::{Color32, Id, IdMap, LayerId, Order, Rangef, Rect, Response, Shape, Ui, Vec2};
use std::cell::RefCell;
use std::ops::Range;

/// Spring stiffness (95% settled in 0.16 s).
const STIFFNESS: f32 = 30.0;
/// Initial time offset so the first frame already moves.
const LEAD: f64 = 1.0 / 60.0;
/// Exit fade duration for menus, dialogs, tooltips.
const LEAVE_TIME: f32 = 0.13;
/// Dialog backdrop fade-in duration.
const DIM_TIME: f32 = 0.12;
/// How far a list that follows its end lags behind at most.
const LONGEST_LAG: f32 = 150.0;
/// How long a header that was clicked waits for the content under it.
const PATIENCE: f64 = 1.0;

thread_local! {
    static FLOW: RefCell<Flow> = RefCell::default();
}

#[derive(Default)]
struct Flow {
    /// Counts the passes that draw everything.
    pass: u64,
    /// Previous paint pass of this [`pane`] part, with no missed passes since.
    last: Option<u64>,
    /// Wheel movement this pass, recorded before scroll areas consume it.
    wheeled: bool,
    values: IdMap<Value>,
    lists: IdMap<List>,
    trails: IdMap<Trail>,
    drawers: IdMap<Drawer>,
    clicked: Option<Clicked>,
    /// The column of the current list that stays where it is, see [`keep_still`].
    still: Option<Rangef>,
    /// Whether a click or a key can open or close something now.
    armed: bool,
    /// The page as it was then, and the pass that painted it.
    page: Vec<ClippedShape>,
    page_at: u64,
    layers: Vec<Layer>,
    leaving: Vec<Leaving>,
}

/// Remaining spring displacement.
#[derive(Clone, Copy, Default)]
pub struct Slack {
    left: f32,
    speed: f32,
    at: f64,
}

impl Slack {
    pub fn push(&mut self, by: f32, now: f64) {
        let rests = self.left == 0.0 && self.speed == 0.0;
        self.at = if rests { now - LEAD } else { self.at };
        self.left += by;
    }

    /// What is left at `now`. Less than `grain` is nothing.
    pub fn left(&mut self, now: f64, grain: f32) -> f32 {
        let t = (now - self.at) as f32;
        self.at = now;
        if self.left == 0.0 && self.speed == 0.0 {
            return 0.0;
        }
        let drive = self.speed + STIFFNESS * self.left;
        let decay = (-STIFFNESS * t).exp();
        self.left = (self.left + drive * t) * decay;
        self.speed = (self.speed - STIFFNESS * drive * t) * decay;
        if self.left.abs() < grain && self.speed.abs() < grain * STIFFNESS {
            (self.left, self.speed) = (0.0, 0.0);
            return 0.0;
        }
        motion::keep_moving();
        self.left
    }
}

struct Value {
    target: f32,
    slack: Slack,
    seen: u64,
}

/// A scroll area that follows its end.
struct Trail {
    seen: u64,
    content: f32,
    end: f32,
    offset: f32,
    /// Whether it is at its end, or on the way there.
    follows: bool,
    lag: Slack,
    /// Offset last supplied to the scroll area while gliding.
    given: Option<f32>,
}

/// A scroll area whose content moves when a part of it opens or closes.
struct List {
    seen: u64,
    view: Rect,
    content: f32,
    offset: f32,
    /// Where the content started in the last pass.
    start: f32,
    /// How far all of it is from its place.
    drift: Slack,
    /// What the scroll offset adds to `drift` in the next pass, which is the first one painted with it.
    next: f32,
    fold: Option<Fold>,
}

/// A part of a list that opens or closes. Distances are in points of the content.
struct Fold {
    /// Where the part starts.
    at: f32,
    /// The height it adds, or takes away when negative.
    grown: f32,
    slack: Slack,
    /// What was painted below `at` before.
    old: Vec<ClippedShape>,
    /// Where the content started when `old` was painted.
    old_start: f32,
}

struct Clicked {
    header: Rect,
    at: f64,
}

/// A part of the page that comes and goes at an edge.
struct Drawer {
    seen: u64,
    open: bool,
    slack: Slack,
    travel: Vec2,
    shapes: Vec<ClippedShape>,
}

/// A menu, dialog, tooltip or toast as it was last painted.
struct Layer {
    id: LayerId,
    /// Covers full window (e.g. dialog backdrop).
    covers: bool,
    since: f64,
    shapes: Vec<ClippedShape>,
}

struct Leaving {
    id: LayerId,
    covers: bool,
    since: f64,
    shapes: Vec<ClippedShape>,
}

impl Flow {
    /// What was seen in this pass or later was there the last time that this was painted.
    fn since(&self) -> u64 {
        let before = self.pass.saturating_sub(1);
        self.last.map_or(before, |last| last.min(before))
    }

    /// Oldest paint pass currently visible.
    fn oldest(&self) -> u64 {
        let before = self.pass.saturating_sub(1);
        pane::oldest().map_or(before, |oldest| oldest.min(before))
    }

    /// Glides toward `target` (snaps if absent last pass).
    fn toward(&mut self, id: Id, target: f32, grain: f32, now: f64, on: bool) -> f32 {
        let (pass, since) = (self.pass, self.since());
        let value = self.values.entry(id).or_insert(Value { target, slack: Slack::default(), seen: pass });
        if value.seen == pass && value.target != target {
            // Duplicate IDs would push each other forever.
            return target;
        }
        if !on || value.seen < since {
            value.slack = Slack::default();
        } else if value.target != target {
            value.slack.push(value.target - target, now);
        }
        (value.target, value.seen) = (target, pass);
        target + value.slack.left(now, grain)
    }
}

impl List {
    /// Starts a fold when the content height changes under a clicked header.
    fn fold(
        &mut self,
        clicked: &mut Option<Clicked>,
        before: &mut Vec<ClippedShape>,
        still: Option<Rangef>,
        grown: f32,
        now: f64,
    ) {
        let Some(header) = clicked.as_ref().map(|c| c.header) else {
            return;
        };
        if grown.abs() < 0.5 || !self.view.contains(header.center()) {
            return;
        }
        *clicked = None;
        let start = self.view.top() - self.offset;
        let at = header.bottom() - start;
        let page = self.view.expand(4.0);
        let old = std::mem::take(before)
            .into_iter()
            .filter(|s| page.contains_rect(s.clip_rect) && !is_scroll_bar(s, self.view))
            .filter(|s| {
                let bounds = bounds(s);
                if is_within(still, bounds) {
                    return false;
                }
                // The card around a part that closes belongs to it.
                let card = grown < 0.0 && bounds.top() >= header.top() - 1.0 && bounds.bottom() > header.bottom() + 1.0;
                bounds.top() >= header.bottom() - 0.5 || (card && matches!(s.shape, Shape::Rect(_)))
            })
            .collect();
        let mut slack = Slack::default();
        slack.push(grown.signum() * grown.abs().min(self.view.height()), now);
        self.fold = Some(Fold { at, grown, slack, old, old_start: start });
    }
}

/// Ends the frame before and starts a pass that draws everything. `wheeled` tells whether the wheel
/// turns in it.
pub fn begin_pass(wheeled: bool) {
    FLOW.with_borrow_mut(|f| {
        f.pass += 1;
        f.wheeled = wheeled;
        // Periodically prune unrendered state.
        if f.pass.is_multiple_of(256) {
            let recent = f.oldest();
            f.values.retain(|_, v| v.seen >= recent);
            f.lists.retain(|_, l| l.seen >= recent);
            f.trails.retain(|_, t| t.seen >= recent);
            f.drawers.retain(|_, d| d.seen >= recent);
        }
    });
}

/// This pass, and the first of those in which what is painted now must have been seen to go on from
/// there.
pub fn pass() -> (u64, u64) {
    FLOW.with_borrow(|f| (f.pass, f.since()))
}

/// The oldest pass that something on screen was painted in.
pub fn oldest() -> u64 {
    FLOW.with_borrow(Flow::oldest)
}

/// Starts to paint a part of [`pane`] that pass `last` painted before. One without that goes by the
/// part around it. Returns what [`end_part`] needs.
pub fn begin_part(last: Option<u64>) -> Option<u64> {
    FLOW.with_borrow_mut(|f| {
        let around = f.last;
        f.last = last.or(around);
        around
    })
}

/// Goes back to the part around it.
pub fn end_part(around: Option<u64>) {
    FLOW.with_borrow_mut(|f| f.last = around);
}

/// Whether something in a list opens or closes, which moves the shapes below it.
pub fn is_folding() -> bool {
    FLOW.with_borrow(|f| f.clicked.is_some() || f.lists.values().any(|l| l.fold.is_some()))
}

/// A number that glides to `target` when that changes. `grain` is the smallest step that shows.
pub fn toward(id: Id, target: f32, grain: f32) -> f32 {
    let (now, on) = (motion::now(), motion::effect(motion::Effect::UiTransitions));
    FLOW.with_borrow_mut(|f| f.toward(id, target, grain, now, on))
}

/// Pins `id` at `value` for this pass with no slack, so a later [`toward`] glides from here.
pub fn pin(id: Id, value: f32) {
    FLOW.with_borrow_mut(|f| {
        let pass = f.pass;
        f.values.insert(
            id,
            Value {
                target: value,
                slack: Slack::default(),
                seen: pass,
            },
        );
    });
}

/// Like [`toward`], starting from `start` if absent last pass.
pub fn toward_from(id: Id, start: f32, target: f32, grain: f32) -> f32 {
    let (now, on) = (motion::now(), motion::effect(motion::Effect::UiTransitions));
    FLOW.with_borrow_mut(|f| {
        let known = f.values.get(&id).is_some_and(|v| v.seen >= f.since());
        if !known {
            f.values.insert(id, Value { target: start, slack: Slack::default(), seen: f.pass.saturating_sub(1) });
        }
        f.toward(id, target, grain, now, on)
    })
}

/// Notes that `id` is on screen. Returns whether it was in the last pass.
pub fn stays(id: Id) -> bool {
    FLOW.with_borrow_mut(|f| {
        let (pass, since) = (f.pass, f.since());
        let value = f.values.entry(id).or_insert(Value { target: 0.0, slack: Slack::default(), seen: 0 });
        std::mem::replace(&mut value.seen, pass) >= since
    })
}

/// How much of something shows that comes and goes, from 0 to 1.
pub fn presence(id: Id, shown: bool) -> f32 {
    toward(id, f32::from(u8::from(shown)), 0.004).clamp(0.0, 1.0)
}

/// Tells that a click on `header` opens or closes what is below it.
pub fn opens(header: &Response) {
    opens_below(header.rect, header);
}

/// Like [`opens`], for `control` toggling content below `header`.
pub fn opens_below(header: Rect, control: &Response) {
    // Capture pre-click page snapshot on button press.
    let could = pane::is_direct() && (control.hovered() || control.has_focus()) || control.clicked();
    if !motion::effect(motion::Effect::UiTransitions) || !could {
        return;
    }
    FLOW.with_borrow_mut(|f| {
        f.armed = true;
        if control.clicked() {
            f.clicked = Some(Clicked { header, at: motion::now() });
            if f.page_at + 1 < f.pass {
                f.page.clear();
            }
        }
    });
}

/// Where to scroll a list that is on its way to its end. Without an answer the list goes there itself.
pub fn trail(ui: &Ui, id: Id) -> Option<f32> {
    let now = motion::now();
    FLOW.with_borrow_mut(|f| {
        let since = f.since();
        let trail = f.trails.get_mut(&id).filter(|t| t.seen >= since && t.follows)?;
        // The last step has to end on the end.
        if trail.lag.left == 0.0 && trail.given.is_none() {
            return None;
        }
        let scale = ui.ctx().pixels_per_point();
        let lag = trail.lag.left(now, 0.3);
        let offset = if lag == 0.0 {
            trail.end
        } else {
            ((trail.end - lag) * scale).round() / scale
        };
        trail.given = Some(offset);
        Some(offset)
    })
}

/// Sends a list to its end over the last bit of the way. Returns whether it goes there.
pub fn go_to_end(id: Id) -> bool {
    let (now, on) = (motion::now(), motion::effect(motion::Effect::UiTransitions));
    FLOW.with_borrow_mut(|f| {
        let since = f.since();
        let Some(trail) = f.trails.get_mut(&id).filter(|t| on && t.seen >= since) else {
            return false;
        };
        if !trail.follows {
            trail.lag = Slack::default();
            trail.lag.push((trail.end - trail.offset).clamp(0.0, LONGEST_LAG), now);
            trail.follows = true;
        }
        true
    })
}

/// Notes that rows above the view of a list are `grown` taller. The view moves along with them, so
/// nothing glides.
pub fn grown_above(id: Id, grown: f32) {
    FLOW.with_borrow_mut(|f| {
        if let Some(trail) = f.trails.get_mut(&id) {
            (trail.content, trail.end, trail.offset) =
                (trail.content + grown, trail.end + grown, trail.offset + grown);
        }
        if let Some(list) = f.lists.get_mut(&id) {
            (list.content, list.offset) = (list.content + grown, list.offset + grown);
        }
    });
}

/// Records scroll position and returns the bottom gap attributable to the glide.
pub fn trailed<R>(ui: &Ui, id: Id, output: &ScrollAreaOutput<R>, follows: bool) -> f32 {
    let (now, on) = (motion::now(), motion::effect(motion::Effect::UiTransitions));
    let content = output.content_size.y;
    let end = (content - output.inner_rect.height()).max(0.0);
    let offset = output.state.clamped_offset().y;
    let by_hand = scrolls_by_hand(ui, output.inner_rect);
    FLOW.with_borrow_mut(|f| {
        let (pass, since) = (f.pass, f.since());
        let new = Trail { seen: pass, content, end, offset, follows: false, lag: Slack::default(), given: None };
        let trail = f.trails.entry(id).or_insert(new);
        let on = on && follows;
        let follows = on && !by_hand && trail.seen >= since && trail.follows;
        if follows {
            let room = LONGEST_LAG - trail.lag.left;
            // A view that changes its height glides by itself.
            let grown = (content - trail.content).min(end - trail.end.min(end));
            if grown > 0.0 {
                trail.lag.push(grown.min(room.max(0.0)), now);
            } else if grown < 0.0 {
                // Shorter content already ends in view.
                trail.lag.left = (trail.lag.left + grown).max(0.0);
            }
        } else {
            (trail.lag, trail.given) = (Slack::default(), None);
        }
        // While gliding, the scroll area receives an offset based on the previous
        // layout. Growth can leave a larger gap than the capped animation lag.
        let at_given = follows && trail.given.is_some_and(|given| (offset - given).abs() <= 0.5);
        let gap = end - offset;
        if trail.lag.left == 0.0 && !(at_given && gap > 0.5) {
            trail.given = None;
        }
        if trail.lag.left != 0.0 || trail.given.is_some() {
            motion::keep_moving();
        }
        trail.follows = follows || (on && offset >= end - 0.5);
        (trail.seen, trail.content, trail.end, trail.offset) = (pass, content, end, offset);
        if at_given { gap } else { trail.lag.left }
    })
}

fn scrolls_by_hand(ui: &Ui, view: Rect) -> bool {
    FLOW.with_borrow(|f| f.wheeled) && ui.rect_contains_pointer(view)
        || ui.input(|i| i.pointer.is_decidedly_dragging())
}

/// Shifts `output` shapes since `from` during an active fold.
pub fn list<R>(ui: &Ui, id: Id, from: ShapeIdx, output: &ScrollAreaOutput<R>) {
    let (now, on) = (motion::now(), motion::effect(motion::Effect::UiTransitions));
    let (view, content) = (output.inner_rect, output.content_size.y);
    let offset = output.state.clamped_offset().y;
    let by_hand = scrolls_by_hand(ui, output.inner_rect);
    FLOW.with_borrow_mut(|f| {
        let (pass, since) = (f.pass, f.since());
        let fresh = |old: &List| !on || old.seen < since || old.view.width() != view.width();
        let still = f.still.take();
        let Some(list) = f.lists.get_mut(&id).filter(|old| !fresh(old)) else {
            let (drift, next, fold) = (Slack::default(), 0.0, None);
            let start = view.top() - offset;
            f.lists.insert(id, List { seen: pass, view, content, offset, start, drift, next, fold });
            return;
        };
        list.view = view;
        list.fold(&mut f.clicked, &mut f.page, still, content - list.content, now);
        list.drift.push(std::mem::take(&mut list.next), now);
        let drift = list.drift.left(now, 0.3);
        let start = view.top() - list.offset;
        list.start = start;
        let left = list.fold.as_mut().map_or(0.0, |fold| fold.slack.left(now, 0.3));
        if left == 0.0 {
            list.fold = None;
        }
        if drift != 0.0 || left != 0.0 {
            let fold = list.fold.as_ref();
            let shown = Shown { view, start, drift, left, fold, still, page: ui.clip_rect() };
            shown.apply(ui, from);
        }

        let moved = offset - list.offset;
        if moved != 0.0 {
            // Closing a section pulls list bottom up to viewport edge.
            if !by_hand && list.fold.is_some() {
                list.next = moved.clamp(-LONGEST_LAG, LONGEST_LAG);
                motion::keep_moving();
            }
            f.page.clear();
        }
        (list.seen, list.content, list.offset) = (pass, content, offset);
    });
}

/// Keep column `x` fixed while the rest of the visible list shifts as a section opens or closes.
pub fn keep_still(x: Rangef) {
    FLOW.with_borrow_mut(|f| f.still = Some(x));
}

fn is_within(column: Option<Rangef>, bounds: Rect) -> bool {
    column.is_some_and(|x| bounds.left() >= x.min - 1.0 && bounds.right() <= x.max + 1.0)
}

/// Visual offset and clip rect for item targeting `place`.
pub fn carried(id: Id, place: Rect) -> (Vec2, Rect) {
    FLOW.with_borrow(|f| {
        let Some(list) = f.lists.get(&id).filter(|list| list.seen == f.pass) else {
            return (Vec2::ZERO, Rect::EVERYTHING);
        };
        let (mut dy, mut floor) = (list.drift.left, f32::INFINITY);
        if let Some(fold) = &list.fold {
            let end = list.start + fold.at + fold.grown.max(0.0);
            if place.top() >= end - 0.5 {
                dy -= fold.slack.left;
            } else if place.top() >= list.start + fold.at - 0.5 {
                floor = end - fold.slack.left + dy;
            }
        }
        (Vec2::new(0.0, dy), Rect::EVERYTHING.with_max_y(floor))
    })
}

/// How a list is painted on its way.
struct Shown<'a> {
    view: Rect,
    /// Where its content starts on the screen.
    start: f32,
    drift: f32,
    left: f32,
    fold: Option<&'a Fold>,
    still: Option<Rangef>,
    /// What the scroll bars are cut off at.
    page: Rect,
}

impl Shown<'_> {
    fn apply(&self, ui: &Ui, from: ShapeIdx) {
        let to = motion::mark(ui);
        let layer = ui.layer_id();
        ui.ctx().graphics_mut(|g| {
            let list = g.entry(layer);
            for idx in from.0..to.0 {
                list.mutate_shape(ShapeIdx(idx), |shape| self.place(shape));
            }
            let Some(fold) = self.fold else {
                return;
            };
            let edge = self.edge(fold);
            for old in &fold.old {
                let mut shape = old.clone();
                let mut dy = self.start - fold.old_start + self.drift;
                if fold.grown > 0.0 {
                    dy += fold.grown - self.left;
                    shape.clip_rect = self.cut(shape.clip_rect, dy);
                    shape.clip_rect.min.y = shape.clip_rect.min.y.max(edge);
                } else {
                    let part = self.start + fold.at + self.drift;
                    let bounds = down(dy).mul_rect(bounds(&shape));
                    shape.clip_rect = self.cut(shape.clip_rect, dy);
                    if bounds.top() < part - 0.5 {
                        stretch(&mut shape.shape, edge - bounds.bottom());
                        shape.clip_rect.min.y = shape.clip_rect.min.y.max(part);
                    }
                    shape.clip_rect.max.y = shape.clip_rect.max.y.min(edge);
                }
                if shape.clip_rect.is_positive() {
                    shape.transform_after_tessellation = down(dy) * shape.transform_after_tessellation;
                    let idx = list.add(shape.clip_rect, Shape::Noop);
                    list.mutate_shape(idx, |slot| *slot = shape);
                }
            }
        });
    }

    /// Current screen Y of opened fold edge.
    fn edge(&self, fold: &Fold) -> f32 {
        let grown = fold.grown.max(0.0);
        self.start + fold.at + grown - self.left + self.drift
    }

    fn place(&self, shape: &mut ClippedShape) {
        if matches!(shape.shape, Shape::Noop) || (shape.clip_rect == self.page && is_scroll_bar(shape, self.view)) {
            return;
        }
        if self.still.is_some() && is_within(self.still, bounds(shape)) {
            return;
        }
        let mut dy = self.drift;
        let mut floor = f32::INFINITY;
        if let Some(fold) = self.fold {
            let bounds = bounds(shape);
            let end = self.start + fold.at + fold.grown.max(0.0);
            // Hover fill and closed cards match header height.
            let framed = matches!(&shape.shape, Shape::Rect(rect) if !rect.stroke.is_empty());
            let spans = bounds.top() < self.start + fold.at - 0.5
                && bounds.bottom() >= if framed { end - 0.5 } else { end + 0.5 };
            if spans && stretch(&mut shape.shape, -self.left) {
                // A card around the part grows with it.
            } else if bounds.top() >= end - 0.5 {
                // Rows pushed offscreen exist only in the pre-fold snapshot.
                if fold.grown > 0.0 && !fold.old.is_empty() {
                    shape.clip_rect = Rect::NOTHING;
                    return;
                }
                dy -= self.left;
            } else if fold.grown > 0.0 && bounds.bottom() <= end + 0.5 {
                floor = self.edge(fold);
            }
        }
        if dy != 0.0 {
            shape.clip_rect = self.cut(shape.clip_rect, dy);
            shape.transform_after_tessellation = down(dy) * shape.transform_after_tessellation;
        }
        shape.clip_rect.max.y = shape.clip_rect.max.y.min(floor);
    }

    /// Moves a clip rectangle, except for the edges it has from the view.
    fn cut(&self, clip: Rect, dy: f32) -> Rect {
        let (top, bottom) = (self.view.top(), self.view.bottom());
        let min = if clip.top() <= top + 0.5 { clip.top().max(top - 3.0) } else { clip.top() + dy };
        let max = if clip.bottom() >= bottom - 0.5 { clip.bottom().min(bottom + 3.0) } else { clip.bottom() + dy };
        Rect::from_x_y_ranges(clip.x_range(), min.max(top - 3.0)..=max.min(bottom + 3.0))
    }
}

/// Moves the lower edge of a card or a vertical line. Returns whether it is one.
fn stretch(shape: &mut Shape, by: f32) -> bool {
    match shape {
        Shape::Rect(rect) => rect.rect.max.y += by,
        Shape::LineSegment { points: [a, b], .. } if a.x == b.x => b.y += by,
        Shape::Vec(shapes) => {
            let mut any = false;
            for shape in shapes {
                any |= stretch(shape, by);
            }
            return any;
        }
        _ => return false,
    }
    true
}

fn down(y: f32) -> TSTransform {
    TSTransform::from_translation(Vec2::new(0.0, y))
}

fn bounds(shape: &ClippedShape) -> Rect {
    shape.transform_after_tessellation.mul_rect(shape.shape.visual_bounding_rect())
}

/// Whether a scroll area painted `shape` over its content: a bar at the right, or a fade at an end.
fn is_scroll_bar(shape: &ClippedShape, view: Rect) -> bool {
    let b = bounds(shape);
    let bar = b.width() <= 12.0 && b.right() >= view.right() - 16.0 && matches!(shape.shape, Shape::Rect(_));
    let at_end = (b.top() - view.top()).abs() < 0.5 || (b.bottom() - view.bottom()).abs() < 0.5;
    bar || (at_end && matches!(shape.shape, Shape::Mesh(_)) && b.width() >= view.width() - 1.0)
}

/// Keyed rows gliding to new positions on insert/remove/reorder.
#[derive(Default)]
pub struct Rows {
    /// Newly inserted rows since the last existing row.
    came: Vec<Range<usize>>,
    /// The way that the row before has to go.
    last: Slack,
}

impl Rows {
    /// Paints a row whose top is at `place` in the content and at `top` on the screen. Returns how
    /// far it is from there.
    pub fn row(&mut self, ui: &Ui, key: Id, place: f32, top: f32, paint: impl FnOnce()) -> f32 {
        let (now, on) = (motion::now(), motion::effect(motion::Effect::UiTransitions));
        let (known, slip) = FLOW.with_borrow_mut(|f| {
            let seen = f.values.get(&key).map(|v| v.seen);
            if seen == Some(f.pass) {
                return (true, 0.0);
            }
            let known = seen.is_some_and(|seen| seen >= f.since());
            // A fold moves the rows itself.
            let on = on && f.clicked.is_none() && f.lists.values().all(|l| l.fold.is_none() || l.seen + 1 < f.pass);
            // Rows entering behind upward-moving rows glide with them.
            let follows = !known && on && self.last.left > 0.0;
            if follows {
                f.values.insert(key, Value { target: place, slack: self.last, seen: f.pass.saturating_sub(1) });
            }
            let slip = f.toward(key, place, 0.3, now, on) - place;
            self.last = f.values[&key].slack;
            (known || follows, slip)
        });
        let from = motion::mark(ui);
        paint();
        if slip != 0.0 {
            motion::shift(ui, from, down(slip), ui.clip_rect());
        }
        if !known {
            self.came.push(from.0..motion::mark(ui).0);
        } else if !self.came.is_empty() {
            // They come out from under the row below them.
            let layer = ui.layer_id();
            ui.ctx().graphics_mut(|g| {
                let list = g.entry(layer);
                for idx in self.came.drain(..).flatten() {
                    list.mutate_shape(ShapeIdx(idx), |s| s.clip_rect.max.y = s.clip_rect.max.y.min(top + slip));
                }
            });
        }
        slip
    }
}

/// Whether `drawer` with `id` is currently gliding in or out, or about to toggle.
pub fn is_drawer_moving(id: Id, open: bool) -> bool {
    if !motion::is_on() {
        return false;
    }
    FLOW.with_borrow(|f| {
        let Some(drawer) = f.drawers.get(&id) else {
            return false;
        };
        if drawer.seen < f.since() {
            return false;
        }
        drawer.open != open || drawer.slack.left != 0.0 || drawer.slack.speed != 0.0
    })
}

/// Lets a part of the page glide in by `travel` and out again. `drawn` is what it painted, or
/// nothing while it is closed, when it keeps the `travel` it had. Runs after everything it covers is
/// painted.
pub fn drawer(ui: &Ui, id: Id, drawn: Option<Range<ShapeIdx>>, travel: Vec2, fades: bool) {
    let (now, on) = (motion::now(), motion::effect(motion::Effect::UiTransitions));
    let (layer, clip) = (ui.layer_id(), ui.clip_rect());
    FLOW.with_borrow_mut(|f| {
        let (pass, since) = (f.pass, f.since());
        let open = drawn.is_some();
        let drawer = f.drawers.entry(id).or_insert(Drawer { seen: pass, open, slack: Slack::default(), travel, shapes: Vec::new() });
        if open {
            drawer.travel = travel;
        }
        if !on || drawer.seen < since {
            drawer.slack = Slack::default();
        } else if drawer.open != open {
            drawer.slack.push(if open { 1.0 } else { -1.0 }, now);
        }
        (drawer.seen, drawer.open) = (pass, open);
        let away = drawer.slack.left(now, 0.004).abs().min(1.0);
        // How far it is out: a closing one starts in place.
        let out = if open { away } else { 1.0 - away };
        let shift = TSTransform::from_translation(drawer.travel * out);
        let show = |shape: &mut ClippedShape| {
            shape.clip_rect = shift.mul_rect(shape.clip_rect).intersect(clip);
            shape.transform_after_tessellation = shift * shape.transform_after_tessellation;
            if fades {
                fade(&mut shape.shape, 1.0 - out);
            }
        };
        ui.ctx().graphics_mut(|g| {
            let list = g.entry(layer);
            match drawn {
                Some(drawn) => {
                    drawer.shapes.clear();
                    if on {
                        let count = drawn.end.0 - drawn.start.0;
                        drawer.shapes.extend(list.all_entries().skip(drawn.start.0).take(count).cloned());
                    }
                    if out != 0.0 {
                        for idx in drawn.start.0..drawn.end.0 {
                            list.mutate_shape(ShapeIdx(idx), show);
                        }
                    }
                }
                None if away == 0.0 => drawer.shapes.clear(),
                None => {
                    for shape in &drawer.shapes {
                        let mut shape = shape.clone();
                        show(&mut shape);
                        let idx = list.add(clip, Shape::Noop);
                        list.mutate_shape(idx, |slot| *slot = shape);
                    }
                }
            }
        });
    });
}

/// Makes what was painted since `from` see-through.
pub fn fade_since(ui: &Ui, from: ShapeIdx, opacity: f32) {
    if opacity >= 1.0 {
        return;
    }
    let (layer, to) = (ui.layer_id(), motion::mark(ui));
    ui.ctx().graphics_mut(|g| {
        let list = g.entry(layer);
        for idx in from.0..to.0 {
            list.mutate_shape(ShapeIdx(idx), |s| fade(&mut s.shape, opacity));
        }
    });
}

fn fade(shape: &mut Shape, opacity: f32) {
    match shape {
        Shape::Text(text) => text.opacity_factor *= opacity,
        Shape::Vec(shapes) => shapes.iter_mut().for_each(|s| fade(s, opacity)),
        shape => egui::epaint::shape_transform::adjust_colors(shape, move |color| {
            if *color != Color32::PLACEHOLDER {
                *color = color.gamma_multiply(opacity);
            }
        }),
    }
}

/// Fades menus, dialogs, tooltips and toasts out once they are closed, and the dimming behind a
/// dialog in. Runs after everything else is painted. `skip` stays as it is.
pub fn end_pass(ctx: &egui::Context, skip: &[LayerId]) {
    if ctx.will_discard() {
        return;
    }
    let (now, on) = (motion::now(), motion::effect(motion::Effect::UiTransitions));
    let screen = ctx.viewport_rect();
    let floating: Vec<(LayerId, bool)> = ctx.memory(|m| {
        let covers = |id| {
            m.area_rect(id).is_some_and(|r| r.width() >= screen.width() * 0.9 && r.height() >= screen.height() * 0.9)
        };
        m.layer_ids()
            .filter(|l| !matches!(l.order, Order::Background | Order::Debug) && !skip.contains(l))
            .map(|l| (l, covers(l.id)))
            .collect()
    });
    FLOW.with_borrow_mut(|f| {
        if !on {
            f.layers.clear();
            f.leaving.clear();
            f.page.clear();
            f.clicked = None;
            return;
        }
        ctx.graphics_mut(|g| {
            f.clicked.take_if(|c| now - c.at > PATIENCE);
            // Keep pre-click snapshot until clicked target changes height.
            if f.clicked.is_none() {
                f.page.clear();
                if let Some(page) = g.get(LayerId::background()).filter(|_| f.armed) {
                    f.page.extend(page.all_entries().filter(|s| !matches!(s.shape, Shape::Noop)).cloned());
                    f.page_at = f.pass;
                }
            }
            f.armed = false;

            let mut before = std::mem::take(&mut f.layers);
            for (id, covers) in floating {
                let Some(list) = g.get(id).filter(|list| !list.is_empty()) else {
                    continue;
                };
                let known = before.iter().position(|l| l.id == id).map(|at| before.swap_remove(at));
                let mut layer = known.unwrap_or(Layer { id, covers, since: now, shapes: Vec::new() });
                f.leaving.retain(|l| l.id != id);
                layer.shapes.clear();
                layer.shapes.extend(list.all_entries().cloned());
                let part = (now - layer.since + LEAD) as f32 / DIM_TIME;
                if covers && part < 1.0 {
                    motion::keep_moving();
                    let to = list.next_idx().0;
                    let list = g.entry(id);
                    for idx in 0..to {
                        list.mutate_shape(ShapeIdx(idx), |s| fade(&mut s.shape, part));
                    }
                }
                f.layers.push(layer);
            }
            // The dimming of a dialog that opens in place of another stays.
            let dimmed = f.layers.iter().any(|l| l.covers);
            before.sort_by_key(|l| !l.covers);
            let gone = before.into_iter().filter(|l| !(l.covers && dimmed));
            f.leaving.extend(gone.map(|Layer { id, covers, shapes, .. }| Leaving { id, covers, since: now, shapes }));

            f.leaving.retain(|l| ((now - l.since) as f32) < LEAVE_TIME);
            if f.leaving.is_empty() {
                return;
            }
            motion::keep_moving();
            let list = g.entry(LayerId::new(Order::Foreground, Id::unique("hexu_leaving")));
            for leaving in &f.leaving {
                let left = 1.0 - (now - leaving.since + LEAD) as f32 / (LEAVE_TIME + LEAD as f32);
                let rect = leaving.shapes.iter().fold(Rect::NOTHING, |all, s| all.union(bounds(s)));
                let scale = if leaving.covers { 1.0 } else { 1.0 - 0.03 * (1.0 - left) };
                let shrink = TSTransform::new(rect.center().to_vec2() * (1.0 - scale), scale);
                for shape in &leaving.shapes {
                    let mut shape = shape.clone();
                    fade(&mut shape.shape, left * left);
                    shape.clip_rect = shrink.mul_rect(shape.clip_rect);
                    shape.transform_after_tessellation = shrink * shape.transform_after_tessellation;
                    let idx = list.add(shape.clip_rect, Shape::Noop);
                    list.mutate_shape(idx, |slot| *slot = shape);
                }
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::Pos2;

    const FRAME: f64 = 1.0 / 120.0;

    #[test]
    fn jumping_to_the_end_keeps_following_when_content_grows_during_the_glide() {
        let ctx = egui::Context::default();
        let id = Id::unique("growing_timeline");
        let mut following = false;
        let mut frame = |now, height, viewport, jump| {
            motion::tick(now, true);
            begin_pass(false);
            let mut gap = 0.0;
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                if jump {
                    assert!(go_to_end(id));
                    following = true;
                }
                let offset = if following { trail(ui, id) } else { Some(0.0) };
                let mut area = egui::ScrollArea::vertical().max_height(viewport);
                if let Some(offset) = offset {
                    area = area.vertical_scroll_offset(offset);
                }
                let output = area.show(ui, |ui| ui.set_min_height(height));
                gap = output.content_size.y - output.inner_rect.height() - output.state.clamped_offset().y;
                following = gap - trailed(ui, id, &output, following) <= 40.0;
            });
            output.textures_delta.clear();
            gap
        };
        frame(1.0, 800.0, 200.0, false);
        assert!(frame(1.0 + FRAME, 1200.0, 80.0, true) > LONGEST_LAG + 40.0);
        let mut gap = f32::INFINITY;
        for step in 2..60 {
            gap = frame(1.0 + f64::from(step) * FRAME, 1200.0, 80.0, false);
        }
        assert!(gap <= 0.5, "remaining gap: {gap}");
    }

    fn way(slack: &mut Slack, now: &mut f64, frames: usize) -> Vec<f32> {
        (0..frames)
            .map(|_| {
                *now += FRAME;
                slack.left(*now, 0.3)
            })
            .collect()
    }

    #[test]
    fn a_way_starts_and_ends_slowly_and_never_turns_back() {
        let (mut slack, mut now) = (Slack::default(), 1.0);
        slack.push(100.0, now);
        let shown = way(&mut slack, &mut now, 60);
        let steps: Vec<f32> = shown.windows(2).map(|w| w[0] - w[1]).collect();
        assert!(steps.iter().all(|s| *s >= 0.0), "{steps:?}");
        let fastest = steps.iter().position(|s| *s == steps.iter().copied().fold(0.0, f32::max));
        assert!(fastest.is_some_and(|at| (1..8).contains(&at)), "{fastest:?}");
        assert_eq!(shown.last(), Some(&0.0));
        assert!(shown[19] < 5.0, "95 % after 0.16 s: {}", shown[19]);
    }

    #[test]
    fn a_push_on_the_way_changes_the_speed_without_a_jerk() {
        let (mut slack, mut now) = (Slack::default(), 1.0);
        slack.push(20.0, now);
        let before = way(&mut slack, &mut now, 6);
        slack.push(20.0, now);
        let after = way(&mut slack, &mut now, 6);
        let last = before[4] - before[5];
        let first = before[5] + 20.0 - after[0];
        assert!((first - last).abs() < 1.5, "{last} then {first}");
    }

    #[test]
    fn frames_of_any_length_lead_to_the_same_place() {
        let run = |step: f64| {
            let mut slack = Slack::default();
            slack.push(100.0, 1.0);
            let mut left = 0.0;
            for i in 1..=(0.1 / step).round() as usize {
                left = slack.left(1.0 + i as f64 * step, 0.01);
            }
            left
        };
        assert!((run(0.1) - run(0.005)).abs() < 0.05);
    }

    #[test]
    fn a_still_column_does_not_make_way_for_a_part_that_opens() {
        let view = Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 400.0));
        let at = |x: f32| ClippedShape {
            clip_rect: view,
            shape: Shape::rect_filled(
                Rect::from_min_size(Pos2::new(x, 200.0), Vec2::new(50.0, 20.0)),
                0.0,
                Color32::RED,
            ),
            transform_after_tessellation: TSTransform::IDENTITY,
        };
        let header = Rect::from_min_size(Pos2::new(200.0, 80.0), Vec2::new(300.0, 20.0));
        let mut list = List {
            seen: 1,
            view,
            content: 400.0,
            offset: 0.0,
            start: 0.0,
            drift: Slack::default(),
            next: 0.0,
            fold: None,
        };
        let still = Some(Rangef::new(0.0, 180.0));
        let mut before = vec![at(10.0), at(200.0)];
        list.fold(&mut Some(Clicked { header, at: 1.0 }), &mut before, still, 60.0, 1.0);
        let fold = list.fold.as_ref().expect("fold");
        assert_eq!(fold.old.len(), 1);
        let shown = Shown { view, start: 0.0, drift: 0.0, left: 40.0, fold: Some(fold), still, page: view };
        // Draw displaced content from old snapshot.
        let stays = |x: f32| {
            let mut shape = at(x);
            shown.place(&mut shape);
            shape.clip_rect == view && shape.transform_after_tessellation == TSTransform::IDENTITY
        };
        assert!(stays(10.0));
        assert!(!stays(200.0));
    }

    #[test]
    fn a_value_is_in_place_at_first_and_when_it_was_away() {
        let mut f = Flow { pass: 1, ..Default::default() };
        let id = Id::unique("value");
        assert_eq!(f.toward(id, 10.0, 0.3, 1.0, true), 10.0);
        f.pass = 2;
        let shown = f.toward(id, 50.0, 0.3, 1.01, true);
        assert!(shown > 10.0 && shown < 50.0, "{shown}");
        f.pass = 9;
        assert_eq!(f.toward(id, 90.0, 0.3, 1.02, true), 90.0);
        f.pass = 10;
        assert_eq!(f.toward(id, 20.0, 0.3, 1.03, false), 20.0);
    }
}
