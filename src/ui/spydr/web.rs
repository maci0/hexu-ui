//! The picture of a Hive run: each task is a cell of the comb, or a plaque in a tree. Cells fill with
//! honey as their tasks get done. A bee stands for each agent, flies out from the parent of its task
//! and carries nectar back when it is done. The queen stays at the top-level task.

use super::bee::{self, Mood, Pose};
use super::comb::{self, CELL, Cell, Ground, Hex, Outline, PITCH, PLAQUE};
use super::flight::{Flight, Goal};
use super::ink::{Frame, Ink};
use super::{Action, Group, look::Look, task_menu};
use crate::agent_graph::chance;
use crate::flow;
use crate::icons::Icon;
use crate::motion;
use crate::spydr::{Role, SparseSlots, Status, Task, TaskId};
use crate::state::AppState;
use crate::theme::{Palette, ui_font, ui_mono};
use crate::ui::agent_graph::atlas::{Canvas, GLOW, NEBULAE, RAYS};
use crate::ui::widgets::{cached_no_wrap_galley, elided_galley, lines_tooltip, paint_icon, paint_truncated_text, truncated_galley};
use egui::{
    Align, Color32, CornerRadius, Mesh, Painter, Pos2, Rect, Response, Sense, Shape, Stroke, StrokeKind, TextureId, Ui, Vec2,
    WidgetInfo, pos2, vec2,
};
use fastframe_fonts::Weight;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::f32::consts::{FRAC_PI_2, PI, TAU};
use std::ops::RangeInclusive;
use std::sync::Arc;

const GAP: Vec2 = Vec2::new(COLUMN_GAP, 62.0);
/// More subtasks than this that are not split stand in a column below their parent.
const ROW_OF_LEAVES: usize = 2;
const COLUMN_INDENT: f32 = 26.0;
/// Room for a bee on top of a task, below the next one.
const COLUMN_GAP: f32 = 36.0;
const ZOOM: RangeInclusive<f32> = 0.12..=2.0;
/// From this zoom on a task shows all that is known about it. Below it is a title, then an icon.
const READABLE: f32 = 0.70;
const TITLED: f32 = 0.44;
const SMALLEST: f32 = 10.5;
/// Seconds that a result takes to its parent, and that a flash takes to fade.
const COMET: f64 = 1.1;
const FLASH: f64 = 1.0;
/// How long a bee waves for attention or cheers before it stands still, in seconds.
const ATTENTION: f64 = 12.0;
const CHEER: f64 = 0.9;
/// Points per unit of a bee at full size.
const BEE: f32 = 1.30;
const QUEEN: f32 = 1.66;
/// At most this many bees are on their way home.
const MOST_LEAVING: usize = 24;
/// How fast a picture that was let go slows down, and when it stands.
const DRAG: f32 = 5.5;
const STILL: f32 = 12.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    #[serde(rename = "hive")]
    Web,
    Tree,
    /// An outline, see [`super::outline`]. Where the picture has to be something, it is a tree.
    Text,
}

impl Mode {
    /// The box around a task at full size.
    pub const fn size(self) -> Vec2 {
        match self {
            Self::Web => CELL,
            Self::Tree | Self::Text => PLAQUE,
        }
    }

    fn outline(self) -> Outline {
        match self {
            Self::Web => Outline::cell(),
            Self::Tree | Self::Text => Outline::plaque(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    /// Canvas point centered in uncovered space.
    pub target: Pos2,
    pub zoom: f32,
}

impl Camera {
    pub fn see(self, free: Rect, at: Pos2) -> Pos2 {
        free.center() + (at - self.target) * self.zoom
    }

    fn place(self, free: Rect, at: Pos2) -> Pos2 {
        self.target + (at - free.center()) / self.zoom
    }

    fn node(self, free: Rect, at: Pos2, size: Vec2) -> Rect {
        Rect::from_center_size(self.see(free, at), size * self.zoom)
    }

    /// Zooms while keeping `at` stationary.
    pub fn zoom_at(&mut self, free: Rect, at: Pos2, by: f32) {
        let zoom = (self.zoom * by).clamp(*ZOOM.start(), *ZOOM.end());
        let off = at - free.center();
        self.target += off / self.zoom - off / zoom;
        self.zoom = zoom;
    }

    /// Has all of `bounds` in view, at full size at most.
    fn fitting(free: Rect, bounds: Rect) -> Self {
        let zoom = (free.size() / bounds.size().max(Vec2::splat(1.0))).min_elem();
        Self { target: bounds.center(), zoom: zoom.clamp(*ZOOM.start(), 1.0) }
    }
}

/// What the picture says about a task.
pub struct Card {
    pub role: Role,
    pub icon: Icon,
    pub group: Group,
    pub tint: Color32,
    pub text: std::borrow::Cow<'static, str>,
    /// How long it has taken, such as "2m 4s".
    pub time: String,
    pub status: Status,
    /// How far it is, from 0 to 1. Its cell holds that much honey.
    pub level: f32,
    /// Tasks below it that are folded away.
    pub hidden: usize,
    pub is_paused: bool,
    pub spiders: Vec<Spider>,
    /// How the bee feels that stays when no agent is at work.
    pub resident: Option<Mood>,
}

impl Card {
    fn asks(&self) -> bool {
        self.status == Status::AwaitingApproval || self.spiders.iter().any(|spider| spider.asks)
    }

    /// How busy its agents are, from 0 to 1.
    fn energy(&self) -> f32 {
        self.spiders.iter().map(|spider| spider.energy).fold(0.0, f32::max)
    }
}

pub struct Spider {
    pub role: Role,
    /// Its place among the workers on the task.
    pub seat: usize,
    /// It waits for an answer from the user.
    pub asks: bool,
    /// It set out just now, so that it is seen to arrive.
    pub is_new: bool,
    /// From 0, silent for a while, to 1, with a word or a tool call in the last seconds.
    pub energy: f32,
    /// Its chat can be opened.
    pub has_chat: bool,
}

#[derive(Default)]
struct Places {
    key: u64,
    at: BTreeMap<TaskId, Pos2>,
    bounds: Option<Rect>,
    /// The cells of the comb, kept for tasks that are folded away or not there yet in a replay.
    homes: BTreeMap<TaskId, Hex>,
    /// The run that they are for.
    root: TaskId,
    ground: Ground,
}

/// Which bee it is, among those at a task.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Who {
    Queen,
    Agent(Role, usize),
    Resident,
}

/// A bee that a task has in this frame.
struct Wanted {
    who: Who,
    task: TaskId,
    role: Role,
    mood: Mood,
    tint: Color32,
    energy: f32,
    is_new: bool,
    has_chat: bool,
}

struct Bee {
    flight: Flight,
    role: Role,
    tint: Color32,
    /// Where it was, for the pollen it loses on its way.
    trail: VecDeque<(Pos2, f64)>,
    seen: u64,
}

/// A bee on its way home.
struct Leaving {
    bee: Bee,
    since: f64,
    from: TaskId,
    to: TaskId,
    /// It was accepted, so there is nectar to bring.
    carries: bool,
}

/// A part of the comb, with all that it is drawn from.
#[derive(Clone, Copy, PartialEq)]
enum Piece {
    Empty { at: Pos2, strength: f32 },
    /// A side of a cell at `at` where a branch of the run ends.
    Border { at: Pos2, ends: [Pos2; 2] },
    Cell { frame: Frame, cell: Cell, clear: f32 },
    Door { at: Pos2, way: Hex, flows: bool, tint: Color32, clear: f32 },
}

/// The parts of the comb that do not move. They are drawn again only when one of them changes, so a
/// large run costs little while its bees fly. What the pointer changes is not part of it.
#[derive(Default)]
struct Still {
    pieces: Vec<Piece>,
    /// The theme, the pixels per point, the zoom and the mode, which all parts share.
    shared: Option<(u64, f32, f32, Mode)>,
    mesh: Arc<Mesh>,
    #[cfg(test)]
    drawn: usize,
}

impl Still {
    fn show(&mut self, sight: &Sight<'_>, pieces: Vec<Piece>, pixels_per_point: f32) -> Arc<Mesh> {
        let shared = Some((sight.scene.look.id, pixels_per_point, sight.zoom, sight.scene.mode));
        if self.shared != shared || self.pieces != pieces {
            let mut ink = Ink::new(pixels_per_point, sight.scene.look.id);
            ink.mesh.vertices.reserve(self.mesh.vertices.len());
            ink.mesh.indices.reserve(self.mesh.indices.len());
            sight.draw_pieces(&mut ink, &pieces);
            (self.pieces, self.shared, self.mesh) = (pieces, shared, Arc::new(ink.mesh));
            #[cfg(test)]
            {
                self.drawn += 1;
            }
        }
        self.mesh.clone()
    }
}

/// Persistent canvas state across frames.
#[derive(Default)]
pub struct Stage {
    /// Where the user moved it. Without it the whole run is in view.
    pub camera: Option<Camera>,
    /// Auto-frames active tasks.
    pub follows: bool,
    places: Places,
    now: Option<Camera>,
    selected: Option<TaskId>,
    /// The task that stays in view until the user moves the picture.
    reveal: Option<TaskId>,
    /// The status each task had, and when it changed.
    seen: HashMap<TaskId, (Status, f64)>,
    bees: HashMap<(TaskId, Who), Bee>,
    leaving: Vec<Leaving>,
    /// Counts the frames, and when the last one was.
    frame: u64,
    flown: Option<f64>,
    /// How fast the picture still glides after it was let go, in points per second.
    fling: Vec2,
    /// Tasks that are lifted towards the pointer, or sink back.
    lifted: Vec<TaskId>,
    /// Whether any node is dimmed or fading back after hover.
    dimmed: bool,
    still: Still,
    /// What the last click was on.
    clicked: Option<TaskId>,
    /// Whether the last frame asked for another one.
    #[cfg(test)]
    pub wants_frames: bool,
}

pub struct Clicked {
    /// `None` is a click beside the tasks.
    pub task: Option<TaskId>,
    pub is_double: bool,
}

pub struct Scene<'a> {
    pub tasks: &'a BTreeMap<TaskId, Task>,
    pub root: TaskId,
    pub cards: &'a BTreeMap<TaskId, Card>,
    pub selected: Option<TaskId>,
    pub mode: Mode,
    pub look: &'a Look,
    pub texture: Option<TextureId>,
    /// Full canvas rect and uncovered rect.
    pub view: Rect,
    pub free: Rect,
    pub replay_time: Option<f64>,
}

impl Stage {
    /// How often the cells that hold still were drawn.
    #[cfg(test)]
    pub fn comb_draws(&self) -> usize {
        self.still.drawn
    }

    /// Forgets where it was, for another run or a replay. A run keeps the cells its tasks have.
    pub fn reset(&mut self) {
        let places = Places { homes: std::mem::take(&mut self.places.homes), root: self.places.root, ..Places::default() };
        *self = Self { follows: self.follows, places, ..Self::default() };
    }

    /// Pans view to an offscreen task.
    pub fn go_to(&mut self, id: TaskId) {
        self.reveal = Some(id);
    }

    /// The user moves the picture.
    fn hold(&mut self, camera: Camera) {
        self.camera = Some(camera);
        self.follows = false;
        self.reveal = None;
    }

    pub fn zoom_by(&mut self, free: Rect, by: f32) {
        if let Some(mut camera) = self.now {
            camera.zoom_at(free, free.center(), by);
            self.hold(camera);
        }
    }

    /// Paints the run. Returns what was clicked.
    pub(super) fn show(&mut self, ui: &mut Ui, scene: &Scene<'_>, folded: &HashSet<TaskId>, state: &AppState) -> (Option<Clicked>, Option<Action>) {
        let time = scene.replay_time.unwrap_or_else(|| ui.input(|i| i.time));
        let moves = motion::is_on();
        let is_live = scene.replay_time.is_none();
        let resp = ui.interact(scene.view, ui.scope_id().with("web"), Sense::click_and_drag());
        self.place(scene, folded);
        if self.selected != scene.selected {
            self.selected = scene.selected;
            self.reveal = scene.selected;
        }
        let camera = self.steer(ui, &resp, scene);
        self.now = Some(camera);
        let size = scene.mode.size();

        // A subtask comes out of its parent.
        let mut nodes = Nodes::new(&self.places.at);
        for (id, goal) in &self.places.at {
            let from = scene.tasks[id].parent.and_then(|parent| nodes.get(parent)).map_or(*goal, |node| node.at);
            let key = ui.scope_id().with(("node", *id));
            let glide = |axis: &str, from, to| {
                if is_live { flow::toward_from(key.with(axis), from, to, 0.5) } else { to }
            };
            let at = Pos2::new(glide("x", from.x, goal.x), glide("y", from.y, goal.y));
            nodes.push(*id, at, camera.node(scene.free, at, size));
        }

        let under = ui.input(|i| i.pointer.latest_pos()).and_then(|at| task_at(&nodes, scene.mode, camera.zoom, at));
        let mut clicked = resp.clicked().then(|| {
            // A tap comes without a pointer that was there before, so the corners of a cell are not known yet.
            let task = resp.interact_pointer_pos().and_then(|at| task_at(&nodes, scene.mode, camera.zoom, at));
            Clicked { task, is_double: resp.double_clicked() }
        });
        let mut hovered = None;
        let mut action = None;
        let menu_open = egui::Popup::is_any_open(ui.ctx());
        let mut visible = Vec::new();
        let focused_id = ui.memory(|m| m.focused());
        for (slot, Node { id, rect, .. }) in nodes.rows.iter().enumerate() {
            let is_visible = scene.view.intersects(rect.expand(12.0 * camera.zoom));
            let node_id = ui.scope_id().with(("click", *id));
            if !is_visible && scene.selected != Some(*id) && focused_id != Some(node_id) && !menu_open {
                continue;
            }
            let card = &scene.cards[id];
            let is_queen = *id == scene.root;
            // The boxes around two cells of the comb share their corners. Only the cell under the
            // pointer has its whole box, and all others the part that is theirs alone.
            let own = if scene.mode == Mode::Web && under != Some(*id) {
                rect.shrink2(vec2(0.0, rect.height() * 0.25))
            } else {
                *rect
            };
            let node = ui.interact(own, node_id, Sense::click());
            crate::render_cache::record_widget(&node);
            crate::render_cache::record_tooltip_rect(own);
            node.widget_info(|| {
                let label = if is_queen {
                    format!("Queen, {}, {}, {}", scene.tasks[id].title, card.role.label(), card.text)
                } else {
                    format!("{}, {}, {}", scene.tasks[id].title, card.role.label(), card.text)
                };
                WidgetInfo::selected(egui::Role::Button, true, scene.selected == Some(*id), label)
            });
            if node.gained_focus() && !scene.free.contains_rect(*rect) {
                self.go_to(*id);
            }
            if node.hovered() {
                hovered = Some(*id);
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if node.clicked() {
                clicked = Some(Clicked { task: Some(*id), is_double: node.double_clicked() });
            }
            if is_live && (menu_open || node.secondary_clicked()) {
                let is_folded = (!scene.tasks[id].children.is_empty()).then(|| folded.contains(id));
                action = task_menu::show(ui, &node, state, *id, task_menu::ChatTarget::Task, is_folded).or(action);
            }
            let node = if node.hovered() && !resp.dragged() && !menu_open {
                let more = if is_queen {
                    format!("Queen · {} · {}  {}", card.role.label(), card.text, card.time)
                } else {
                    format!("{} · {}  {}", card.role.label(), card.text, card.time)
                };
                let mut lines = vec![(scene.tasks[id].title.clone(), false), (more.trim_end().to_owned(), false)];
                let now = if is_live && node.hovered() { super::outline::now(state, &scene.tasks[id], *id, card) } else { None };
                lines.extend(now.map(|now| (now, false)));
                lines_tooltip(node, &scene.look.p, &lines)
            } else {
                node
            };
            if is_visible {
                visible.push((slot, node));
            }
        }
        let near = near(scene, hovered);
        if near.is_some() || self.dimmed {
            let mut any_dimmed = false;
            for node in &mut nodes.rows {
                let is_near = near.as_ref().is_none_or(|near| near.contains(&node.id));
                let target = if is_near { 1.0 } else { 0.55 };
                node.clear = if is_live { flow::toward(ui.scope_id().with(("clear", node.id)), target, 0.01) } else { target };
                any_dimmed |= node.clear < 0.999;
            }
            self.dimmed = near.is_some() || any_dimmed;
        }
        if let Some(id) = hovered.filter(|id| !self.lifted.contains(id)) {
            self.lifted.push(id);
        }
        self.lifted.retain(|id| {
            let target = f32::from(u8::from(hovered == Some(*id)));
            let lift = if is_live { flow::toward(ui.scope_id().with(("lift", *id)), target, 0.01) } else { target };
            if let Some(node) = nodes.get_mut(*id) {
                node.lift = lift;
            }
            lift > 0.0 || target > 0.0
        });

        let mut is_alive = is_live && self.watch(scene, time);
        let wanted = wanted(scene, camera.zoom);
        is_alive |= self.fly(scene, &nodes, &wanted, time, moves && is_live, camera);
        if is_live && !menu_open {
            action = self.show_bees(ui, scene, state, &wanted, camera).or(action);
        }

        let painter = ui.painter().clone();
        let card_radius = if scene.replay_time.is_some() {
            let r = crate::ui::CARD_RADIUS as u8;
            CornerRadius { nw: 0, ne: 0, sw: r, se: r }
        } else {
            CornerRadius::same(crate::ui::CARD_RADIUS as u8)
        };
        painter.rect_filled(scene.view, card_radius, scene.look.p.surface0);
        let sight = Sight {
            scene,
            nodes: &nodes,
            focus: hovered.or(scene.selected),
            zoom: camera.zoom,
            camera,
            // At rest everything holds one pose, also when the pointer asks for a frame.
            time: if moves && is_alive { time } else { 0.0 },
            moves: moves && is_alive,
            outline: scene.mode.outline(),
        };
        if let Some(texture) = scene.texture {
            let mut canvas = Canvas::new(texture);
            sight.draw_backdrop(&mut canvas);
            sight.draw_threads(&mut canvas, &self.places.homes);
            sight.draw_glows(&mut canvas);
            painter.add(Shape::mesh(canvas.mesh));
        } else {
            sight.draw_lines(&painter);
        }
        let (mut still, mut moving) = (Vec::with_capacity(self.still.pieces.len()), Vec::new());
        if scene.mode == Mode::Web {
            sight.place_ground(&mut still, &self.places.ground);
        }
        sight.place_cells(ui, &mut still, &mut moving, &visible, &self.places.homes);
        painter.add(Shape::mesh(self.still.show(&sight, still, ui.ctx().pixels_per_point())));
        let mut comb = Ink::new(ui.ctx().pixels_per_point(), scene.look.id);
        comb.behind = scene.look.p.surface0;
        let dimmed = visible.iter().map(|(slot, _)| &nodes.rows[*slot]).filter(|node| node.clear < 1.0);
        let veil = |node: &Node| scene.look.p.surface0.gamma_multiply(1.0 - node.clear);
        sight.outline.shade(&mut comb, camera.zoom, dimmed.map(|node| (node.rect.center(), veil(node))));
        sight.draw_pieces(&mut comb, &moving);
        painter.add(Shape::mesh(comb.mesh));
        let has_active_ping = crate::ui::ping::active_target(ui.ctx()).is_some();
        for (slot, _) in &visible {
            let node = &nodes.rows[*slot];
            sight.draw_label(ui, &painter, node);
            if has_active_ping {
                crate::ui::ping::mark_viewport(ui, &format!("hive.task.{}", node.id), node.rect);
            }
        }
        let mut swarm = Ink::new(ui.ctx().pixels_per_point(), scene.look.id);
        swarm.behind = scene.look.p.surface0;
        let mut lights = scene.texture.map(Canvas::new);
        if let Some(lights) = &mut lights {
            sight.draw_nectar(lights, &self.seen, &self.places.homes);
        }
        self.draw_bees(&sight, &mut swarm, lights.as_mut(), &wanted, time);
        if let Some(lights) = lights {
            painter.add(Shape::mesh(lights.mesh));
        }
        painter.add(Shape::mesh(swarm.mesh));
        #[cfg(test)]
        {
            self.wants_frames = is_alive && moves;
        }
        if is_alive && moves {
            motion::next_frame(ui.ctx());
        }
        if let Some(clicked) = &mut clicked {
            // The panel that the first click opens moves the picture away under the second one.
            if clicked.is_double {
                clicked.task = self.clicked;
            } else {
                self.clicked = clicked.task;
            }
        }
        let label = format!("The tasks of {}", scene.tasks[&scene.root].title);
        resp.widget_info(|| WidgetInfo::labeled(egui::Role::Image, true, label.as_str()));
        (clicked, action)
    }

    /// Lays the run out again when it changed.
    fn place(&mut self, scene: &Scene<'_>, folded: &HashSet<TaskId>) {
        use std::hash::{Hash, Hasher};
        let mut hasher = crate::ui::widgets::FxHasher::default();
        (scene.root, scene.mode).hash(&mut hasher);
        for id in scene.cards.keys() {
            (id, folded.contains(id), &scene.tasks[id].children).hash(&mut hasher);
        }
        let key = hasher.finish();
        if self.places.key == key && !self.places.at.is_empty() {
            return;
        }
        let mut homes = std::mem::take(&mut self.places.homes);
        if self.places.root != scene.root {
            homes.clear();
        } else if scene.replay_time.is_none() {
            homes.retain(|id, _| scene.tasks.contains_key(id));
        }
        let at = layout(scene.tasks, scene.root, folded, scene.mode, &mut homes);
        let ground = if scene.mode == Mode::Web {
            let shown = homes.iter().filter(|(id, _)| at.contains_key(id)).map(|(id, hex)| (*id, *hex)).collect();
            Ground::new(&shown, |mut id| {
                while let Some(parent) = scene.tasks[&id].parent.filter(|parent| *parent != scene.root) {
                    id = parent;
                }
                (id != scene.root && !scene.tasks[&id].children.is_empty() && !folded.contains(&id)).then_some(id)
            })
        } else {
            Ground::default()
        };
        // Bees stand on top of the tasks, and the queen is the largest.
        let mut bounds = comb::bounds_of(at.values().copied(), scene.mode.size());
        bounds.min.y -= 26.0;
        self.places = Places { key, at, bounds: Some(bounds), homes, root: scene.root, ground };
    }

    /// Turns pointer and wheel into moves of the picture, and returns where it is now.
    fn steer(&mut self, ui: &Ui, resp: &Response, scene: &Scene<'_>) -> Camera {
        let key = |axis: &str| ui.scope_id().with(("camera", axis));
        let free = scene.free;
        let size = scene.mode.size();
        let whole = self.places.bounds.unwrap_or(Rect::from_center_size(Pos2::ZERO, size));
        let goal = if self.follows {
            let is_busy = |id: &&TaskId| {
                let card = &scene.cards[id];
                !card.spiders.is_empty()
                    || card.status == Status::AwaitingApproval
                    || scene.selected == Some(**id)
            };
            let busy: Vec<_> = self.places.at.keys().filter(is_busy).map(|id| self.places.at[id]).collect();
            let near = if busy.is_empty() { whole } else { comb::bounds_of(busy.into_iter(), size).expand(70.0) };
            Camera::fitting(free, near)
        } else if let Some(camera) = &mut self.camera {
            // The panel covers more and more of the picture as it opens.
            if let Some(at) = self.reveal.and_then(|id| self.places.at.get(&id))
                && !free.contains_rect(camera.node(free, *at, size))
            {
                camera.target = *at;
            }
            *camera
        } else {
            Camera::fitting(free, whole)
        };
        let glide = |axis: &str, to, grain| {
            if scene.replay_time.is_some() { to } else { flow::toward(key(axis), to, grain) }
        };
        let mut camera = Camera {
            target: Pos2::new(glide("x", goal.target.x, 0.5), glide("y", goal.target.y, 0.5)),
            zoom: glide("zoom", goal.zoom, 0.0005),
        };
        let before = camera;
        let (dt, is_down) = ui.input(|i| (i.stable_dt.min(0.05), i.pointer.any_down()));
        if resp.dragged() {
            camera.target -= resp.drag_delta() / camera.zoom;
            self.fling = ui.input(|i| i.pointer.velocity());
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        } else if is_down || !motion::is_on() || self.fling.length() < STILL {
            self.fling = Vec2::ZERO;
        } else {
            // It glides on when it was let go in the middle of a move.
            camera.target -= self.fling * dt / camera.zoom;
            self.fling *= (-DRAG * dt).exp();
            motion::next_frame(ui.ctx());
        }
        // A task under the pointer must not stop the wheel, but a panel, menu, or modal on top does.
        let overlay_open = egui::Popup::is_any_open(ui.ctx()) || ui.ctx().memory(|m| m.top_modal_layer().is_some());
        if !overlay_open {
            crate::pane::wheel(free, true);
            let pointer = ui.input(|i| i.pointer.hover_pos()).filter(|at| free.contains(*at));
            if let Some(at) = pointer.filter(|_| resp.contains_pointer()) {
                let (scroll, pinch) = ui.input(|i| (i.smooth_scroll_delta.y, i.zoom_delta()));
                if scroll != 0.0 || (pinch - 1.0).abs() > 1e-6 {
                    camera.zoom_at(free, at, pinch * (scroll * 0.0024).exp());
                }
            }
        }
        if camera != before {
            // Drag follows pointer directly without lag.
            flow::pin(key("x"), camera.target.x);
            flow::pin(key("y"), camera.target.y);
            flow::pin(key("zoom"), camera.zoom);
            self.hold(camera);
        }
        camera
    }

    /// Notes what changed since the last frame. Returns whether something moves.
    fn watch(&mut self, scene: &Scene<'_>, time: f64) -> bool {
        // What is there when the page opens did not just happen.
        let is_first = self.seen.is_empty();
        self.seen.retain(|id, _| scene.tasks.contains_key(id));
        let long_ago = time - 1_000.0;
        let mut is_alive = false;
        for (id, card) in scene.cards {
            let new = (card.status, if is_first { long_ago } else { time });
            let seen = self.seen.entry(*id).or_insert(new);
            if seen.0 != card.status {
                *seen = (card.status, time);
            }
            let lasts = if card.status == Status::AwaitingApproval { ATTENTION } else { COMET + FLASH };
            is_alive |= !card.spiders.is_empty() || time - seen.1 < lasts;
        }
        is_alive
    }

    /// Moves every bee on by one frame. Returns whether one of them is still on its way.
    fn fly(&mut self, scene: &Scene<'_>, nodes: &Nodes, wanted: &[Wanted], time: f64, moves: bool, camera: Camera) -> bool {
        let is_first = self.flown.is_none();
        let dt = self.flown.map_or(0.0, |last| (time - last) as f32).clamp(0.0, 0.1);
        self.flown = Some(time);
        self.frame += 1;
        let mut is_alive = false;
        for bee in wanted {
            let Some(node) = nodes.get(bee.task) else { continue };
            let goal = goal(scene, node, bee, time, camera.zoom);
            let entry = self.bees.entry((bee.task, bee.who));
            let flying = entry.or_insert_with(|| {
                let flight = if moves && (bee.is_new || !is_first) {
                    // It sets out from the parent, and the queen comes in from above.
                    let from = scene.tasks[&bee.task].parent.and_then(|id| nodes.get(id)).map_or_else(
                        || camera.place(scene.free, pos2(camera.see(scene.free, node.at).x, scene.view.top() - 30.0)),
                        |parent| parent.at - vec2(0.0, scene.mode.size().y * 0.5),
                    );
                    Flight::starting(from, goal.at.x < from.x)
                } else {
                    Flight::at_rest(&goal)
                };
                Bee { flight, role: bee.role, tint: bee.tint, trail: VecDeque::new(), seen: 0 }
            });
            (flying.role, flying.tint, flying.seen) = (bee.role, bee.tint, self.frame);
            if moves {
                flying.go(&goal, dt, bee.mood.beat() * (0.55 + 0.45 * bee.energy), time);
                is_alive |= !flying.flight.is_there(&goal) || !flying.trail.is_empty();
            } else {
                flying.flight = Flight { beat: 0.0, ..Flight::at_rest(&goal) };
                flying.trail.clear();
            }
        }
        let frame = self.frame;
        for ((task, who), bee) in self.bees.extract_if(|_, bee| bee.seen != frame) {
            let home = scene.tasks.get(&task).and_then(|task| task.parent);
            let Some(to) = home.filter(|home| moves && matches!(who, Who::Agent(..)) && nodes.get(*home).is_some()) else { continue };
            if self.leaving.len() < MOST_LEAVING {
                let carries = scene.cards.get(&task).is_some_and(|card| card.status == Status::Closed);
                self.leaving.push(Leaving { bee, since: time, from: task, to, carries });
            }
        }
        self.leaving.retain_mut(|gone| {
            let Some(home) = nodes.get(gone.to).filter(|_| moves && time - gone.since < 6.0) else { return false };
            let cheers = gone.carries && time - gone.since < CHEER;
            let (to, lift) = if cheers { (nodes.get(gone.from).unwrap_or(home), 34.0) } else { (home, 6.0) };
            let at = to.at - vec2(0.0, scene.mode.size().y * 0.5 + lift / camera.zoom.max(0.5));
            let goal = Goal { at, ground: None, looks_left: gone.bee.flight.facing < 0.0, pace: 380.0 / camera.zoom.max(0.5) };
            gone.bee.go(&goal, dt, Mood::Cheers.beat(), time);
            cheers || gone.bee.flight.at.distance(at) > 16.0
        });
        is_alive || !self.leaving.is_empty()
    }

    /// Lets a click on a bee open the chat of its agent.
    fn show_bees(&self, ui: &Ui, scene: &Scene<'_>, state: &AppState, wanted: &[Wanted], camera: Camera) -> Option<Action> {
        let mut action = None;
        for bee in wanted.iter().filter(|bee| bee.has_chat) {
            let Some(flying) = self.bees.get(&(bee.task, bee.who)) else { continue };
            let at = camera.see(scene.free, flying.flight.at);
            let size = bee_size(bee.who, scene.mode, camera.zoom);
            let rect = Rect::from_center_size(at - vec2(0.0, 3.0) * size, vec2(30.0, 24.0) * size);
            if !scene.view.contains_rect(rect) {
                continue;
            }
            let resp = ui.interact(rect, ui.scope_id().with(("bee", bee.task, bee.role as usize, seat(bee.who))), Sense::click());
            crate::render_cache::record_widget(&resp);
            crate::render_cache::record_tooltip_rect(rect);
            crate::ui::widgets::paint_focus_ring(ui, &scene.look.p, rect, &resp);
            let task = &scene.tasks[&bee.task];
            let name = bee.role.label();
            resp.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, format!("Open the chat of the {name} on {}", task.title)));
            if resp.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if resp.clicked() {
                action = task_menu::open_chat(state, bee.task, task_menu::ChatTarget::Active(bee.role, seat(bee.who)));
            }
            if resp.contains_pointer() {
                let hint = if bee.mood == Mood::Asks { "Click to answer it" } else { "Click to open its chat" };
                lines_tooltip(resp, &scene.look.p, &[(format!("{name} on {}", task.title), false), (hint.to_owned(), false)]);
            }
        }
        action
    }

    fn draw_bees(&self, sight: &Sight<'_>, ink: &mut Ink, mut lights: Option<&mut Canvas>, wanted: &[Wanted], time: f64) {
        for bee in wanted {
            let (Some(flying), Some(node)) = (self.bees.get(&(bee.task, bee.who)), sight.nodes.get(bee.task)) else { continue };
            let since = self.seen.get(&bee.task).map_or(f64::INFINITY, |(_, since)| time - since);
            ink.opacity = node.clear;
            sight.draw_bee(ink, lights.as_deref_mut(), flying, bee.who, bee.mood, since as f32, false, time);
        }
        ink.opacity = 1.0;
        for gone in &self.leaving {
            let since = (time - gone.since) as f32;
            let mood = if gone.carries { Mood::Cheers } else { Mood::Busy };
            let who = Who::Agent(gone.bee.role, 0);
            sight.draw_bee(ink, lights.as_deref_mut(), &gone.bee, who, mood, since, gone.carries, time);
        }
    }

    /// The run in small with a frame around what is in view. A click moves there.
    pub fn show_map(&mut self, ui: &Ui, scene: &Scene<'_>, map: Rect) {
        let (Some(camera), Some(bounds)) = (self.now, self.places.bounds) else { return };
        let seen = Rect::from_center_size(camera.target, scene.free.size() / camera.zoom);
        if (self.camera.is_none() && !self.follows) || seen.expand(8.0).contains_rect(bounds) {
            return;
        }
        let inner = map.shrink(8.0);
        let scale = (inner.size() / bounds.size()).min_elem();
        let on_map = |at: Pos2| inner.center() + (at - bounds.center()) * scale;
        let (painter, look) = (ui.painter(), scene.look);
        plate(painter, &look.p, map, look.p.border_accent);
        if scene.mode == Mode::Tree {
            for (id, at) in &self.places.at {
                if let Some(parent) = scene.tasks[id].parent.and_then(|parent| self.places.at.get(&parent)) {
                    painter.line_segment([on_map(*parent), on_map(*at)], Stroke::new(1.0, look.silk.gamma_multiply(0.25)));
                }
            }
        }
        let mut dots = Ink::new(ui.ctx().pixels_per_point(), look.id);
        let outline = scene.mode.outline();
        for (id, at) in &self.places.at {
            let card = &scene.cards[id];
            let color = look.wax.rim.lerp_to_gamma(card.tint, if card.group == Group::Waiting { 0.15 } else { 0.85 });
            outline.stamp(&mut dots, &Frame::flat(on_map(*at), scale.max(0.02)), color);
        }
        painter.add(Shape::mesh(dots.mesh));
        let frame = Rect::from_min_max(on_map(seen.min), on_map(seen.max)).intersect(map.shrink(2.0));
        let frame_radius = if look.p.classic_controls() { 0 } else { 3 };
        painter.rect(
            frame,
            CornerRadius::same(frame_radius),
            look.p.foreground.gamma_multiply(0.08),
            Stroke::new(1.0, look.p.foreground.gamma_multiply(0.7)),
            StrokeKind::Inside,
        );
        let resp = ui.interact(map, ui.scope_id().with("map"), Sense::click_and_drag());
        crate::render_cache::record_widget(&resp);
        resp.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, "Center task map"));
        if resp.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        } else if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        let radius = plate_radius(&look.p);
        if resp.hovered() && !resp.has_focus() {
            painter.rect_stroke(map, CornerRadius::same(radius), Stroke::new(1.0, look.p.border_focus), StrokeKind::Inside);
        }
        crate::ui::widgets::paint_focus_ring(ui, &look.p, map, &resp);
        if resp.clicked() && resp.interact_pointer_pos().is_none() {
            self.hold(Camera { target: bounds.center(), zoom: camera.zoom });
        }
        if let Some(at) = resp.interact_pointer_pos() {
            let target = bounds.center() + (at - inner.center()) / scale;
            self.hold(Camera { target, zoom: camera.zoom });
        }
    }
}

const fn seat(who: Who) -> usize {
    match who {
        Who::Agent(_, seat) => seat,
        Who::Queen | Who::Resident => 0,
    }
}

/// Points on screen per unit of a bee. In a hive that is far away bees stay large enough to be seen.
fn bee_size(who: Who, mode: Mode, zoom: f32) -> f32 {
    zoom.clamp(0.46, 1.35) * match who {
        Who::Queen => QUEEN,
        _ if mode == Mode::Web => BEE,
        // Between two plaques there is less room.
        _ => BEE * 0.80,
    }
}

impl Bee {
    /// Flies on, and loses a little pollen on the way.
    fn go(&mut self, goal: &Goal, dt: f32, beat: f32, time: f64) {
        self.flight.fly(goal, dt, beat);
        while self.trail.front().is_some_and(|(_, at)| time - at > 0.75) {
            self.trail.pop_front();
        }
        let is_due = self.trail.back().is_none_or(|(_, at)| time - at > 0.045);
        if is_due && self.flight.speed.length() > 70.0 && self.flight.stands < 0.3 {
            self.trail.push_back((self.flight.at, time));
        }
    }
}

/// The task whose cell or plaque is under a point on screen.
fn task_at(nodes: &Nodes, mode: Mode, zoom: f32, at: Pos2) -> Option<TaskId> {
    let is_in = |node: &&Node| match mode {
        Mode::Web => comb::is_inside(at - node.rect.center(), comb::RADIUS * zoom),
        Mode::Tree | Mode::Text => node.rect.contains(at),
    };
    nodes.rows.iter().find(is_in).map(|node| node.id)
}

/// The bees that the tasks have now.
fn wanted(scene: &Scene<'_>, zoom: f32) -> Vec<Wanted> {
    let look = scene.look;
    let mut bees = Vec::new();
    for (id, card) in scene.cards {
        let is_root = *id == scene.root;
        for (index, spider) in card.spiders.iter().enumerate() {
            let who = if is_root && index == 0 { Who::Queen } else { Who::Agent(spider.role, spider.seat) };
            bees.push(Wanted {
                who,
                task: *id,
                role: spider.role,
                mood: if spider.asks { Mood::Asks } else { Mood::Busy },
                tint: if spider.asks { look.asks } else { look.role(spider.role) },
                energy: spider.energy,
                is_new: spider.is_new,
                has_chat: spider.has_chat,
            });
        }
        let Some(mood) = card.resident.filter(|_| card.spiders.is_empty()) else { continue };
        // From far away, a bee that only waits would be noise.
        if !is_root && mood == Mood::Idle && zoom < TITLED {
            continue;
        }
        let tint = match mood {
            Mood::Asks => look.asks,
            Mood::Alarmed => look.failed,
            _ => look.role(card.role),
        };
        let who = if is_root { Who::Queen } else { Who::Resident };
        bees.push(Wanted { who, task: *id, role: card.role, mood, tint, energy: 0.4, is_new: false, has_chat: false });
    }
    bees
}

/// Where a bee wants to be now, in the canvas.
fn goal(scene: &Scene<'_>, node: &Node, bee: &Wanted, time: f64, zoom: f32) -> Goal {
    let outline = scene.mode.outline();
    let half = scene.mode.size().x * 0.5;
    let size = bee_size(bee.who, scene.mode, zoom) / zoom;
    let seed = chance(node.id * 7 + seat(bee.who) as u32 * 13 + bee.role as u32);
    // Work goes on in several spots along the top of the cell, and faster with more activity.
    let hop = |dwell: f32| ((time as f32 / dwell + seed * 9.0).floor() * 0.618_034 + seed).rem_euclid(1.0) * 2.0 - 1.0;
    let reach = if bee.who == Who::Queen { 0.42 } else { 0.72 };
    let (x, hovers) = match bee.mood {
        Mood::Busy => (reach * hop(egui::lerp(5.2..=2.3, bee.energy)), false),
        Mood::Idle if bee.who == Who::Queen => (0.0, false),
        Mood::Idle => (0.34, false),
        Mood::Asks => (if bee.who == Who::Queen { 0.0 } else { 0.26 + 0.3 * seat(bee.who) as f32 }, false),
        Mood::Rests => (if bee.who == Who::Queen { 0.0 } else { -0.34 }, false),
        Mood::Cheers => (0.0, bee.who != Who::Queen),
        Mood::Alarmed => (if bee.who == Who::Queen { 0.0 } else { 0.36 }, false),
    };
    let (roof, slope) = outline.roof(x.min(0.9) * half);
    // On the very top there is no slope.
    let slope = if x == 0.0 { 0.0 } else { slope };
    let out = vec2(slope.sin(), -slope.cos());
    let looks_left = match bee.mood {
        Mood::Idle => seed < 0.4,
        _ => x > 0.0,
    };
    let sway = if hovers { vec2((time * 1.3 + f64::from(seed) * 9.0).sin() as f32 * 3.0, (time * 2.3).sin() as f32 * 2.4) * size } else { Vec2::ZERO };
    let high = if hovers { 20.0 } else { bee::LEGS };
    Goal {
        at: node.at + roof + out * high * size + sway,
        ground: (!hovers).then_some(slope),
        looks_left,
        pace: 430.0 / zoom.max(0.5),
    }
}

/// Hovered task with its ancestors and descendants, or `None`.
fn near(scene: &Scene<'_>, hovered: Option<TaskId>) -> Option<HashSet<TaskId>> {
    let mut near: Vec<TaskId> = vec![hovered?];
    let mut at = 0;
    while let Some(id) = near.get(at) {
        near.extend(&scene.tasks[id].children);
        at += 1;
    }
    let mut above = hovered;
    while let Some(id) = above {
        near.push(id);
        above = scene.tasks[&id].parent;
    }
    Some(near.into_iter().collect())
}

// -- Where the tasks stand -----------------------------------------------------------------------

/// The middle of each task in view. `homes` has the cells of a comb, and gets those of new tasks.
pub fn layout(
    tasks: &BTreeMap<TaskId, Task>,
    root: TaskId,
    folded: &HashSet<TaskId>,
    mode: Mode,
    homes: &mut BTreeMap<TaskId, Hex>,
) -> BTreeMap<TaskId, Pos2> {
    let children = |id: TaskId| -> &[TaskId] {
        if folded.contains(&id) { &[] } else { &tasks[&id].children }
    };
    // Parents before children so one reverse pass measures subtrees.
    let mut order = vec![root];
    let mut at = 0;
    while let Some(id) = order.get(at) {
        order.extend(children(*id));
        at += 1;
    }
    match mode {
        Mode::Web => {
            comb::settle(&order, children, homes);
            order.into_iter().map(|id| (id, homes[&id].middle())).collect()
        }
        Mode::Tree | Mode::Text => tree(&order, children),
    }
}

/// Places parents centered above their children's span.
fn tree<'a>(order: &[TaskId], children: impl Fn(TaskId) -> &'a [TaskId]) -> BTreeMap<TaskId, Pos2> {
    let is_column = |id: TaskId| {
        let below = children(id);
        below.len() > ROW_OF_LEAVES && below.iter().all(|child| children(*child).is_empty())
    };
    let row_width = |id: TaskId, widths: &BTreeMap<TaskId, f32>| {
        let below = children(id);
        below.iter().map(|child| widths[child]).sum::<f32>() + GAP.x * below.len().saturating_sub(1) as f32
    };
    let mut widths = BTreeMap::new();
    for id in order.iter().rev() {
        let width = if is_column(*id) { PLAQUE.x + COLUMN_INDENT } else { row_width(*id, &widths).max(PLAQUE.x) };
        widths.insert(*id, width);
    }
    // The left edge and the top of the room each task has.
    let mut rooms = BTreeMap::from([(order[0], Pos2::ZERO)]);
    let mut places = BTreeMap::new();
    for id in order {
        let room = rooms[id];
        if is_column(*id) {
            places.insert(*id, room + PLAQUE * 0.5);
            for (row, child) in children(*id).iter().enumerate() {
                let y = (PLAQUE.y + COLUMN_GAP) * (row + 1) as f32;
                rooms.insert(*child, room + Vec2::new(COLUMN_INDENT, y));
            }
            continue;
        }
        let middle = room.x + widths[id] * 0.5;
        places.insert(*id, Pos2::new(middle, room.y + PLAQUE.y * 0.5));
        let mut x = middle - row_width(*id, &widths) * 0.5;
        for child in children(*id) {
            rooms.insert(*child, Pos2::new(x, room.y + PLAQUE.y + GAP.y));
            x += widths[child] + GAP.x;
        }
    }
    places
}

// -- Painting ------------------------------------------------------------------------------------

/// A way from one task to another, as the four points of a curve.
#[derive(Clone, Copy)]
struct Thread([Pos2; 4]);

impl Thread {
    /// A way through the air, over what is between the two.
    fn over(from: Pos2, to: Pos2) -> Self {
        let up = vec2(0.0, -0.30 * from.distance(to));
        Self([from, from.lerp(to, 0.25) + up, from.lerp(to, 0.75) + up, to])
    }

    fn at(&self, way: f32) -> Pos2 {
        let [a, b, c, d] = self.0;
        let back = 1.0 - way;
        let sum = a.to_vec2() * (back * back * back)
            + b.to_vec2() * (3.0 * back * back * way)
            + c.to_vec2() * (3.0 * back * way * way)
            + d.to_vec2() * (way * way * way);
        sum.to_pos2()
    }
}

struct Node {
    id: TaskId,
    at: Pos2,
    rect: Rect,
    clear: f32,
    lift: f32,
    thread: std::cell::OnceCell<Option<Thread>>,
}

/// One frame in task ID order. Folded branches and interleaved runs can leave gaps.
struct Nodes {
    rows: Vec<Node>,
    sparse: Option<SparseSlots>,
}

impl Nodes {
    fn new<T>(order: &BTreeMap<TaskId, T>) -> Self {
        let mut ids = order.keys();
        let sparse = match (ids.next(), ids.next_back()) {
            (Some(first), Some(last)) if (last - first) as usize != order.len() - 1 => {
                Some(SparseSlots::new(order.len()))
            }
            _ => None,
        };
        Self { rows: Vec::with_capacity(order.len()), sparse }
    }

    fn push(&mut self, id: TaskId, at: Pos2, rect: Rect) {
        if let Some(slots) = &mut self.sparse {
            slots.insert(id, self.rows.len());
        }
        self.rows.push(Node { id, at, rect, clear: 1.0, lift: 0.0, thread: Default::default() });
    }

    fn slot(&self, id: TaskId) -> Option<usize> {
        match &self.sparse {
            Some(slots) => slots.get(id),
            None => id.checked_sub(self.rows.first()?.id).map(|slot| slot as usize),
        }
    }

    fn get(&self, id: TaskId) -> Option<&Node> {
        self.rows.get(self.slot(id)?)
    }

    fn get_mut(&mut self, id: TaskId) -> Option<&mut Node> {
        let slot = self.slot(id)?;
        self.rows.get_mut(slot)
    }
}

/// One frame of the picture.
struct Sight<'a> {
    scene: &'a Scene<'a>,
    nodes: &'a Nodes,
    /// The task whose way to the root is lit.
    focus: Option<TaskId>,
    zoom: f32,
    camera: Camera,
    time: f64,
    moves: bool,
    outline: Outline,
}

impl Sight<'_> {
    fn thread(&self, node: &Node) -> Option<Thread> {
        *node.thread.get_or_init(|| self.make_thread(node.id, node.rect))
    }

    fn make_thread(&self, id: TaskId, child: Rect) -> Option<Thread> {
        let parent_id = self.scene.tasks[&id].parent?;
        let parent = self.nodes.get(parent_id)?.rect;
        Some(Thread(match self.scene.mode {
            Mode::Web => {
                let (from, to) = (parent.center(), child.center());
                [from, from.lerp(to, 0.33), from.lerp(to, 0.67), to]
            }
            Mode::Tree | Mode::Text if self.has_column(parent_id) => {
                let from = Pos2::new(parent.left() + COLUMN_INDENT * 0.5 * self.zoom, parent.center().y);
                let to = child.left_center();
                let corner = Pos2::new(from.x, to.y);
                [from, corner, corner, to]
            }
            Mode::Tree | Mode::Text => {
                let (from, to) = (parent.center_bottom(), child.center_top());
                let half = Vec2::new(0.0, (to.y - from.y) * 0.55);
                [from, from + half, to - half, to]
            }
        }))
    }

    /// True if subtasks stack vertically (as in [`tree`]).
    fn has_column(&self, id: TaskId) -> bool {
        let below = |id: &TaskId| self.scene.tasks[id].children.iter().filter(|id| self.nodes.get(**id).is_some());
        below(&id).count() > ROW_OF_LEAVES && below(&id).all(|child| below(child).next().is_none())
    }

    /// From far away the cells of a comb hide the lines between them. Only those that matter now are drawn.
    fn is_covered(&self, node: &Node) -> bool {
        self.scene.mode == Mode::Web
            && self.zoom < TITLED
            && self.scene.cards[&node.id].spiders.is_empty()
            && !self.is_lit(node.id)
    }

    /// Whether a task touches its parent in the comb, so that there is a door and no thread.
    fn has_door(&self, id: TaskId, homes: &BTreeMap<TaskId, Hex>) -> bool {
        let parent = self.scene.tasks[&id].parent;
        self.scene.mode == Mode::Web
            && parent.and_then(|parent| homes.get(&parent)).zip(homes.get(&id)).is_some_and(|(a, b)| {
                Hex::AROUND.iter().any(|way| a.plus(*way, 1) == *b)
            })
    }

    /// Warm mist, drifting pollen, and a comb far behind the hive that moves less than it.
    fn draw_backdrop(&self, canvas: &mut Canvas) {
        let (view, look) = (self.scene.view, self.scene.look);
        let wide = view.size().max_elem();
        let middle = self.nodes.get(self.scene.root).map_or(view.center(), |node| node.rect.center());
        canvas.sprite(NEBULAE[0], middle, Vec2::splat(wide * 0.62), 0.4, look.mist(look.coat.honey, 0.34));
        canvas.sprite(NEBULAE[1], view.right_bottom(), Vec2::splat(wide * 0.5), 1.9, look.mist(look.coat.deep, 0.26));
        canvas.glow(middle, wide * 0.5, look.mist(look.coat.honey, 0.24));
        let drift = self.camera.target.to_vec2() * self.camera.zoom;
        for i in 0..90_u32 {
            // Distant pollen motes drift more slowly than the hive.
            let drift = drift * (0.05 + 0.1 * chance(i + 900));
            let rise = if self.moves { self.time as f32 * (1.5 + 3.0 * chance(i + 700)) } else { 0.0 };
            let x = (chance(i * 3 + 1) * view.width() - drift.x).rem_euclid(view.width());
            let y = (chance(i * 3 + 2) * view.height() - drift.y - rise).rem_euclid(view.height());
            let size = 1.2 + 2.0 * chance(i * 3 + 3).powi(3);
            canvas.glow(view.min + Vec2::new(x, y), size, look.light(look.silk, 0.18 + 0.40 * chance(i + 500)));
        }
        let (middle, cell, strength) = match self.scene.mode {
            Mode::Web => (view.center() - drift * 0.35, 70.0, 0.085),
            // A cluster in the corner behind the tree.
            Mode::Tree | Mode::Text => (view.right_top(), (view.size().min_elem() * 0.06).clamp(28.0, 56.0), 0.20),
        };
        let rings = if self.scene.mode == Mode::Web { (wide / (cell * 2.6)).ceil().min(9.0) as i32 } else { 5 };
        Honeycomb { middle, cell, rings }.draw(canvas, look, view, strength);
    }

    /// Empty cells around the run, and the line around each branch of it.
    fn place_ground(&self, still: &mut Vec<Piece>, ground: &Ground) {
        let view = self.scene.view.expand(comb::RADIUS * self.zoom);
        for (at, strength) in &ground.empty {
            let at = self.camera.see(self.scene.free, *at);
            if view.contains(at) {
                still.push(Piece::Empty { at, strength: *strength });
            }
        }
        for (id, ends) in &ground.borders {
            let Some(node) = self.nodes.get(*id).filter(|node| view.contains(node.rect.center())) else { continue };
            still.push(Piece::Border { at: node.rect.center(), ends: *ends });
        }
    }

    fn draw_pieces(&self, ink: &mut Ink, pieces: &[Piece]) {
        let look = self.scene.look;
        for piece in pieces {
            match *piece {
                Piece::Empty { at, strength } => {
                    comb::draw_empty(ink, look, &Frame::flat(at, self.zoom), &self.outline, strength);
                }
                Piece::Border { at, ends } => {
                    // Far away the line has to hold the branches apart by itself.
                    let (wide, color) = (2.0 / self.zoom.clamp(0.35, 1.0), look.coat.honey.gamma_multiply(0.50));
                    ink.line(&Frame::flat(at, self.zoom), ends.map(|end| (end.to_vec2(), wide, color)), false);
                }
                Piece::Cell { frame, cell, clear } => {
                    ink.opacity = clear;
                    comb::draw(ink, look, &frame, &self.outline, &cell, self.time as f32);
                }
                Piece::Door { at, way, flows, tint, clear } => {
                    ink.opacity = clear;
                    comb::draw_door(ink, look, &Frame::flat(at, self.zoom), way, flows, tint);
                }
            }
            ink.opacity = 1.0;
        }
    }

    fn is_lit(&self, id: TaskId) -> bool {
        let mut at = self.focus;
        while let Some(task) = at {
            if task == id {
                return true;
            }
            at = self.scene.tasks[&task].parent;
        }
        false
    }

    /// The lines of a tree, and those to cells that do not touch their parent.
    fn draw_threads(&self, canvas: &mut Canvas, homes: &BTreeMap<TaskId, Hex>) {
        let look = self.scene.look;
        for node in &self.nodes.rows {
            let id = &node.id;
            let card = &self.scene.cards[id];
            let is_lit = self.is_lit(*id);
            let is_busy = !card.spiders.is_empty();
            if self.is_covered(node) || self.has_door(*id, homes) {
                continue;
            }
            let Some(thread) = self.thread(node) else { continue };
            // The curve stays in its control bounds. The largest glow extends 9 × 1.4 pt.
            if !self.scene.view.intersects(Rect::from_points(&thread.0).expand(13.0)) {
                continue;
            }
            let clear = node.clear;
            let strength = clear * if is_lit { 1.0 } else if is_busy || card.status.is_terminal() { 0.8 } else { 0.5 };
            let width = if is_lit { 4.2 } else { 3.0 } * self.zoom.clamp(0.5, 1.3);
            let honey = look.coat.honey;
            let tint = if is_lit && !is_busy && !card.status.is_terminal() { look.coat.light } else { card.tint };
            // A curve of a few pixels needs few points to look round.
            let steps = (thread.0[0].distance(thread.0[3]) / 12.0).clamp(4.0, 22.0) as u16;
            canvas.line((0..=steps).map(|step| {
                let way = f32::from(step) / f32::from(steps);
                (thread.at(way), width, look.light(honey.lerp_to_gamma(tint, 0.15 + 0.65 * way), strength))
            }));
            if self.moves && is_busy {
                let size = self.zoom.clamp(0.6, 1.4);
                for i in 0..3_u16 {
                    let way = ((self.time * 0.42) as f32 + f32::from(i) / 3.0 + chance(*id)).fract();
                    let fade = (PI * way).sin().max(0.0).sqrt() * clear;
                    canvas.glow(thread.at(way), 9.0 * size, look.light(honey, fade * 0.9));
                    canvas.glow(thread.at(way), 3.6 * size, look.light(look.core, fade * 0.8));
                }
            }
        }
    }

    /// The light around tasks at which something happens.
    fn draw_glows(&self, canvas: &mut Canvas) {
        let look = self.scene.look;
        for Node { id, rect, clear, .. } in &self.nodes.rows {
            let card = &self.scene.cards[id];
            let beat = if self.moves { 0.5 + 0.5 * (self.time * 2.6).sin() as f32 } else { 0.5 };
            let strength = if card.asks() {
                0.60 + 0.30 * beat
            } else if !card.spiders.is_empty() {
                0.40 + 0.16 * beat * card.energy()
            } else if card.status == Status::Failed {
                0.42
            } else if card.status == Status::Closed {
                0.16
            } else {
                continue;
            };
            let half = Vec2::new(rect.width() * 0.92, rect.height() * if self.scene.mode == Mode::Web { 0.86 } else { 1.45 });
            let has_rays = *id == self.scene.root && matches!(card.status, Status::AwaitingApproval | Status::Closed);
            let reach = if has_rays { half.max(Vec2::splat(rect.width() * 1.35)) } else { half };
            if !self.scene.view.intersects(Rect::from_center_size(rect.center(), reach * 2.0)) {
                continue;
            }
            let tint = if card.status == Status::Closed { look.coat.honey } else { card.tint };
            canvas.sprite(GLOW, rect.center(), half, 0.0, look.light(tint, strength * clear));
            if has_rays {
                let half = Vec2::splat(rect.width() * 1.35);
                canvas.sprite(RAYS, rect.center(), half, 0.0, look.light(look.coat.honey, 0.85 * clear));
            }
        }
    }

    /// Nectar on its way through the doors, results on their way up, and the flash where one arrives.
    fn draw_nectar(&self, canvas: &mut Canvas, seen: &HashMap<TaskId, (Status, f64)>, homes: &BTreeMap<TaskId, Hex>) {
        if !self.moves {
            return;
        }
        let look = self.scene.look;
        let size = self.zoom.clamp(0.5, 1.4);
        for node in &self.nodes.rows {
            let (id, card) = (&node.id, &self.scene.cards[&node.id]);
            let parent = self.scene.tasks[id].parent.and_then(|parent| self.nodes.get(parent));
            if let Some(parent) = parent.filter(|_| !card.spiders.is_empty() && self.has_door(*id, homes)) {
                // Work goes down, in drops that swell in the middle of the door.
                let (from, to) = (parent.rect.center(), node.rect.center());
                if self.scene.view.intersects(Rect::from_two_pos(from, to).expand(12.0 * size)) {
                    for i in 0..3_u16 {
                        let way = ((self.time * 0.55) as f32 + f32::from(i) / 3.0 + chance(*id)).fract();
                        let fade = (PI * way).sin().max(0.0) * node.clear;
                        let at = from.lerp(to, 0.5 + 0.22 * (way - 0.5));
                        canvas.glow(at, 9.0 * size, look.light(look.coat.honey, fade));
                        canvas.glow(at, 4.0 * size, look.light(look.core, fade * 0.9));
                    }
                }
            }
            let since = seen.get(id).map_or(f64::INFINITY, |(_, since)| self.time - since);
            if let Some(parent) = parent.filter(|_| card.status == Status::Closed && since < COMET) {
                // The result goes back up in an arc over the comb.
                let arc = Thread::over(node.rect.center(), parent.rect.center());
                if self.scene.view.intersects(Rect::from_points(&arc.0).expand(32.0 * size)) {
                    let head = ease((since / COMET) as f32);
                    let tail = (0..=14_u16).map(|i| {
                        let part = f32::from(i) / 14.0;
                        let way = (head - 0.34 * (1.0 - part)).max(0.0);
                        (arc.at(way), (1.0 + 5.0 * part) * size, look.light(look.coat.honey, part * part))
                    });
                    canvas.line(tail);
                    canvas.glow(arc.at(head), 30.0 * size, look.light(look.coat.honey, 0.9));
                    canvas.glow(arc.at(head), 10.0 * size, look.light(look.core, 1.0));
                }
            }
            if card.status.is_terminal() || card.status == Status::AwaitingApproval {
                let tint = if card.status == Status::Closed { look.coat.honey } else { card.tint };
                self.draw_flash(canvas, *id, node.rect, tint, since / FLASH);
            }
            // A parent flashes as the result of a subtask arrives.
            for child in &self.scene.tasks[id].children {
                if let Some((Status::Closed, since)) = seen.get(child) {
                    let part = (self.time - since - COMET + 0.1) / (FLASH * 0.7);
                    self.draw_flash(canvas, *child, node.rect, look.coat.honey, part);
                }
            }
        }
    }

    /// A hexagon that grows out of a task, and sparks around it. `part` goes from 0 to 1.
    fn draw_flash(&self, canvas: &mut Canvas, seed: TaskId, rect: Rect, tint: Color32, part: f64) {
        if !(0.0..1.0).contains(&part) {
            return;
        }
        let reach = rect.width().min(rect.height() * 1.4);
        if !self.scene.view.intersects(rect.expand(reach + 10.0)) {
            return;
        }
        let look = self.scene.look;
        let part = part as f32;
        let out = 1.0 - (1.0 - part).powi(3);
        let fade = (1.0 - part).powi(2);
        let half = rect.size() * 0.5 + Vec2::splat(reach * (0.08 + 0.36 * out));
        let width = 1.0 + 3.0 * fade;
        let color = look.light(tint, fade);
        let ring = std::array::from_fn::<_, 7, _>(|step| {
            let angle = -FRAC_PI_2 + TAU * (step % 6) as f32 / 6.0;
            (rect.center() + Vec2::angled(angle) * vec2(half.x * 1.155, half.y), width, color)
        });
        canvas.beam(&ring);
        canvas.glow(rect.center(), rect.width() * 0.9, look.light(tint, fade * 0.7));
        for i in 0..18_u32 {
            let turn = TAU * (i as f32 + chance(seed * 31 + i)) / 18.0;
            let far = 0.5 + (0.25 + 0.5 * chance(seed * 17 + i)) * out;
            let at = rect.center() + Vec2::angled(turn) * (rect.size() + Vec2::splat(reach * 0.3)) * far;
            canvas.glow(at, 6.0 * self.zoom.max(0.6), look.light(tint.lerp_to_gamma(look.core, 0.5), fade));
        }
    }

    /// Plain threads until glow texture loads.
    fn draw_lines(&self, painter: &Painter) {
        for node in self.nodes.rows.iter().filter(|node| !self.is_covered(node)) {
            if let Some(Thread(points)) = self.thread(node) {
                if !self.scene.view.intersects(Rect::from_points(&points).expand(2.0)) {
                    continue;
                }
                let stroke = Stroke::new(1.0, self.scene.cards[&node.id].tint.gamma_multiply(0.6));
                let curve = egui::epaint::CubicBezierShape::from_points_stroke(points, false, Color32::TRANSPARENT, stroke);
                painter.add(curve);
            }
        }
    }

    /// Where a task is drawn. Under the pointer it rises a little.
    fn face(&self, node: &Node) -> Rect {
        let rise = vec2(0.0, -4.0 * node.lift * self.zoom);
        Rect::from_center_size(node.rect.center() + rise, node.rect.size() * (1.0 + 0.025 * node.lift))
    }

    /// Sorts the cells and the doors between them into those that hold `still` and those `moving`, which
    /// are drawn over them. A cell that is lifted is in both, so that the pointer changes no still one.
    fn place_cells(
        &self,
        ui: &Ui,
        still: &mut Vec<Piece>,
        moving: &mut Vec<Piece>,
        visible: &[(usize, Response)],
        homes: &BTreeMap<TaskId, Hex>,
    ) {
        let look = self.scene.look;
        let mut is_moving = vec![false; self.nodes.rows.len()];
        let mut lifted = Vec::new();
        for (slot, resp) in visible {
            let node = &self.nodes.rows[*slot];
            let card = &self.scene.cards[&node.id];
            let rect = self.face(node);
            let is_quiet = card.spiders.is_empty() && card.group == Group::Waiting;
            let strength = match card.group {
                Group::Waiting if is_quiet => 0.10,
                Group::Done => 0.0,
                Group::AtWork | Group::Waiting => 0.60,
                Group::NeedsYou | Group::Failed => 0.85,
            };
            let level = if self.scene.replay_time.is_some() {
                card.level
            } else {
                flow::toward(ui.scope_id().with(("level", node.id)), card.level, 0.002)
            };
            let is_selected = self.scene.selected == Some(node.id);
            let ring = if resp.has_focus() {
                Some(look.p.border_focus)
            } else if is_selected {
                Some(look.p.foreground)
            } else {
                None
            };
            let mut cell = Cell {
                tint: if card.status == Status::Closed { look.coat.honey } else { card.tint },
                strength: if card.status == Status::Closed { 0.72 } else { strength },
                level,
                energy: if self.moves { card.energy() } else { 0.0 },
                is_root: node.id == self.scene.root,
                is_dry: card.status == Status::Failed,
                lift: node.lift,
                ring,
                seed: chance(node.id) * 40.0,
            };
            let frame = Frame::flat(rect.center(), self.zoom * rect.width() / node.rect.width());
            let flows = cell.flows(&self.outline, &frame);
            is_moving[*slot] = flows || cell.lift > 0.0;
            if is_moving[*slot] {
                // What is lifted lies over its neighbours.
                if cell.lift > 0.0 { &mut lifted } else { &mut *moving }.push(Piece::Cell { frame, cell, clear: node.clear });
            }
            if !flows {
                (cell.energy, cell.lift) = (0.0, 0.0);
                still.push(Piece::Cell { frame: Frame::flat(node.rect.center(), self.zoom), cell, clear: 1.0 });
            }
        }
        moving.append(&mut lifted);
        // Doors go through the walls of both cells, so they come last.
        for (slot, node) in self.nodes.rows.iter().enumerate() {
            let card = &self.scene.cards[&node.id];
            let above = self.scene.tasks[&node.id].parent.and_then(|parent| self.nodes.slot(parent));
            let Some(above) = above.filter(|_| self.has_door(node.id, homes)) else { continue };
            let parent = &self.nodes.rows[above];
            let middle = parent.rect.center().lerp(node.rect.center(), 0.5);
            if !self.scene.view.expand(30.0).contains(middle) {
                continue;
            }
            let (from, to) = (homes[&parent.id], homes[&node.id]);
            let way = Hex { q: to.q - from.q, r: to.r - from.r };
            let door = |flows: bool, clear: f32| {
                let tint = if card.status == Status::Closed || flows && card.spiders.is_empty() { look.coat.honey } else { card.tint };
                Piece::Door { at: middle, way, flows, tint, clear }
            };
            let flows = !card.spiders.is_empty() || card.status == Status::Closed;
            still.push(door(flows, 1.0));
            let is_lit = !flows && self.is_lit(node.id);
            if is_lit || is_moving[slot] || is_moving[above] {
                moving.push(door(flows || is_lit, node.clear.min(parent.clear)));
            }
        }
    }

    /// What is written on a task. The closer it is, the more.
    fn draw_label(&self, ui: &Ui, painter: &Painter, node: &Node) {
        let card = &self.scene.cards[&node.id];
        let look = self.scene.look;
        let rect = self.face(node);
        let mut painter = painter.clone();
        painter.set_opacity(node.clear);
        if self.zoom < TITLED {
            // From far away only the state is left.
            if rect.width() > 26.0 {
                let size = (rect.height() * 0.34).clamp(11.0, 22.0);
                let ink = look.p.status_text(card.tint, self.ground(card));
                paint_icon(ui, card.icon, rect.center(), size, ink.gamma_multiply(node.clear));
            }
            return;
        }
        match self.scene.mode {
            Mode::Web => self.draw_cell_label(ui, &painter, node, card, rect),
            Mode::Tree | Mode::Text => self.draw_plaque_label(ui, &painter, node, card, rect),
        }
    }

    /// The colour behind the text of a task, at its hardest to read.
    fn ground(&self, card: &Card) -> Color32 {
        let wax = &self.scene.look.wax;
        if card.level > 0.3 { wax.honey_top } else { wax.floor }
    }

    fn inks(&self, card: &Card) -> (Color32, Color32, Color32) {
        let p = &self.scene.look.p;
        let ground = self.ground(card);
        let soft = p.status_text(p.foreground_muted, ground);
        let bright = if card.is_paused { soft } else { p.foreground };
        let is_quiet = card.spiders.is_empty() && matches!(card.group, Group::Waiting | Group::Done);
        (bright, soft, if is_quiet { soft } else { p.status_text(card.tint, ground) })
    }

    fn draw_cell_label(&self, ui: &Ui, painter: &Painter, node: &Node, card: &Card, rect: Rect) {
        let look = self.scene.look;
        let scale = self.zoom * comb::RADIUS;
        let at = |y: f32| rect.center() + vec2(0.0, y * scale);
        let (bright, soft, label) = self.inks(card);
        let is_root = node.id == self.scene.root;
        let role_ink = look.p.status_text(look.task_role(card.role).ink, self.ground(card));
        let size = |points: f32| ((points * self.zoom * 2.0).round() * 0.5).max(SMALLEST);
        let is_close = self.zoom >= READABLE;
        // One line of text at a height, cut to the width that the cell has there.
        let line = |y: f32, text: &str, font: egui::FontId, ink: Color32, room: f32| {
            let galley = truncated_galley(painter, text, font, ink, room);
            painter.galley(at(y) - galley.size() * 0.5, galley, ink);
        };

        let title = ui_font(Weight::Medium, size(13.5));
        let mut job = egui::text::LayoutJob::simple(self.scene.tasks[&node.id].title.clone(), title, bright, scale * 1.44);
        job.halign = Align::Center;
        job.wrap.max_rows = if is_close { 2 } else { 3 };
        let title = elided_galley(painter, job);
        let middle = if is_close { -0.12 } else { 0.08 };
        painter.galley(at(middle) - vec2(0.0, title.size().y * 0.5), title, bright);

        let icon = if is_close { -0.66 } else { -0.60 };
        if is_root {
            crown(painter, at(icon), self.zoom.clamp(0.6, 1.4), look.p.status_text(look.coat.honey, self.ground(card)).gamma_multiply(node.clear));
        } else {
            paint_icon(ui, look.task_role(card.role).icon, at(icon), (15.0 * self.zoom).max(11.0), role_ink.gamma_multiply(node.clear));
        }
        if !is_close {
            return;
        }
        let name = if is_root { std::borrow::Cow::Owned(format!("Queen · {}", card.role.label())) } else { card.role.label().into() };
        line(-0.455, &name, ui_font(Weight::Medium, size(10.5)), role_ink, scale * 1.46);

        let font = ui_font(Weight::Regular, size(11.5));
        let gap = 15.0 * self.zoom;
        let galley = truncated_galley(painter, &card.text, font, label, scale * 1.56 - gap);
        let left = at(0.30).x - (galley.size().x + gap) * 0.5;
        paint_icon(ui, card.icon, pos2(left + 5.5 * self.zoom, at(0.30).y), 12.0 * self.zoom, label.gamma_multiply(node.clear));
        painter.galley(pos2(left + gap, at(0.30).y - galley.size().y * 0.5), galley, label);
        let mut foot = card.time.clone();
        if card.hidden > 0 {
            if !foot.is_empty() {
                foot.push_str("  ");
            }
            foot.push_str(&format!("+{}", card.hidden));
        }
        if !foot.is_empty() {
            line(0.555, &foot, ui_mono(size(10.5)), soft, scale * 1.2);
        }
    }

    fn draw_plaque_label(&self, ui: &Ui, painter: &Painter, node: &Node, card: &Card, rect: Rect) {
        let look = self.scene.look;
        let zoom = self.zoom;
        let (bright, soft, label) = self.inks(card);
        let role = look.task_role(card.role);
        let role_ink = look.p.status_text(role.ink, self.ground(card));
        let is_root = node.id == self.scene.root;
        // Whole half points, so that a zoom does not fill the font atlas with sizes.
        let size = |points: f32| ((points * zoom * 2.0).round() * 0.5).max(SMALLEST);
        let emblem = pos2(rect.left() + 27.0 * zoom, rect.center().y);
        let left = emblem.x + 17.0 * zoom;
        let right = rect.right() - 22.0 * zoom;
        if is_root {
            crown(painter, emblem, zoom.clamp(0.6, 1.4) * 1.15, look.p.status_text(look.coat.honey, self.ground(card)).gamma_multiply(node.clear));
        } else {
            paint_icon(ui, role.icon, emblem, (17.0 * zoom).max(11.0), role_ink.gamma_multiply(node.clear));
        }
        let mut job = egui::text::LayoutJob::simple(
            self.scene.tasks[&node.id].title.clone(), ui_font(Weight::Medium, size(13.5)), bright, (right - left).max(20.0),
        );
        if zoom < READABLE {
            job.wrap.max_rows = 2;
            let title = elided_galley(painter, job);
            painter.galley(pos2(left, rect.center().y - title.size().y * 0.5), title, bright);
            return;
        }
        job.wrap.max_rows = 1;
        painter.galley(pos2(left, rect.top() + 10.0 * zoom), elided_galley(painter, job), bright);
        let name = if is_root { std::borrow::Cow::Owned(format!("Queen · {}", card.role.label())) } else { card.role.label().into() };
        let name = truncated_galley(painter, &name, ui_font(Weight::Medium, size(10.5)), role_ink, (right - left).max(20.0));
        painter.galley(pos2(left, rect.top() + 29.5 * zoom), name, role_ink);

        let y = rect.bottom() - 18.0 * zoom;
        paint_icon(ui, card.icon, pos2(left + 6.0 * zoom, y), 12.5 * zoom, label.gamma_multiply(node.clear));
        let mut edge = right;
        let hidden = if card.hidden > 0 { format!("+{}", card.hidden) } else { String::new() };
        for text in [&hidden, &card.time] {
            if !text.is_empty() {
                let galley = cached_no_wrap_galley(painter, text, ui_mono(size(10.5)), soft);
                edge -= galley.size().x;
                painter.galley(pos2(edge, y - galley.size().y * 0.5), galley, soft);
                edge -= 8.0 * zoom;
            }
        }
        let from = left + 17.0 * zoom;
        paint_truncated_text(painter, from, y, edge - from, &card.text, ui_font(Weight::Regular, size(11.5)), label);
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_bee(&self, ink: &mut Ink, lights: Option<&mut Canvas>, bee: &Bee, who: Who, mood: Mood, since: f32, carries: bool, time: f64) {
        let look = self.scene.look;
        let flight = &bee.flight;
        let see = |at: Pos2| self.camera.see(self.scene.free, at);
        let size = bee_size(who, self.scene.mode, self.zoom);
        let mut at = see(flight.at);
        if !self.scene.view.expand(40.0 * size).contains(at) {
            return;
        }
        let clock = if self.moves { time as f32 } else { 0.0 };
        if mood == Mood::Alarmed && self.moves && since < 0.9 {
            at.x += (since * 46.0).sin() * 2.4 * size * (1.0 - since / 0.9);
        }
        // Pollen falls behind it and fades.
        for (i, (place, when)) in bee.trail.iter().enumerate() {
            let age = ((time - when) / 0.75) as f32;
            let seed = i as f32 * 2.4 + *when as f32 * 31.0;
            let off = vec2(seed.sin() * 3.0, 5.0 + 9.0 * age * age) * size;
            let color = look.coat.light.lerp_to_gamma(look.coat.honey, seed.sin().abs()).gamma_multiply((1.0 - age).clamp(0.0, 1.0));
            ink.speck(see(*place) + off, 1.25 * (1.0 - 0.6 * age) * size, color);
        }
        if let Some(lights) = lights {
            lights.glow(at, 26.0 * size, look.light(bee.tint, 0.42 * ink.opacity));
        }
        // Its shadow is further away the higher it is.
        let high = 1.0 - flight.stands;
        let ground = at + vec2(4.0 * high, bee::LEGS + 1.0 + 13.0 * high) * size;
        let shadow = Frame::flat(ground, size);
        let steps = if size < 0.9 { 8_u8 } else { 16 };
        let oval = (0..steps).map(|i| Vec2::angled(TAU * f32::from(i) / f32::from(steps)) * vec2(8.5, 1.8 + 1.0 * high));
        ink.blur(&shadow, Vec2::ZERO, oval, 3.5 + 2.5 * high, look.shadow.gamma_multiply(0.85 - 0.35 * high));

        let works = mood == Mood::Busy && self.moves;
        // On its feet, it dips into the cell.
        let dip = if works { flight.stands * 0.13 * (1.0 + (clock * 5.0 + bee.role as u8 as f32).sin()) } else { 0.0 };
        let pose = Pose {
            mood,
            role: bee.role,
            is_queen: who == Who::Queen,
            facing: flight.facing,
            pitch: flight.pitch + dip,
            beat: flight.beat,
            clock,
            stands: flight.stands,
            carries,
        };
        bee::paint(ink, &look.coat, at, size, &pose, bee.tint);
    }
}

/// Decoration: a tessellated hexagonal honeycomb lattice fading radially from `middle`.
struct Honeycomb {
    middle: Pos2,
    cell: f32,
    rings: i32,
}

impl Honeycomb {
    fn draw(&self, canvas: &mut Canvas, look: &Look, view: Rect, strength: f32) {
        let sqrt3 = 3.0_f32.sqrt();
        let dx = self.cell * sqrt3;
        let dy = self.cell * 1.5;
        let half_dx = dx * 0.5;
        let half_r = self.cell * 0.5;
        let max_rings = self.rings.max(1);
        let bounds = view.expand(self.cell * 1.2);
        let glow_bounds = view.expand(4.0);
        for r_ax in -max_rings..=max_rings {
            let q_min = (-max_rings).max(-r_ax - max_rings);
            let q_max = max_rings.min(-r_ax + max_rings);
            for q in q_min..=q_max {
                let ring = q.abs().max(r_ax.abs()).max((q + r_ax).abs());
                let center = self.middle + Vec2::new(dx * (q as f32 + r_ax as f32 * 0.5), dy * r_ax as f32);
                if !bounds.contains(center) {
                    continue;
                }
                let fade = (1.0 - ring as f32 / (max_rings as f32 + 1.0)).powf(1.25);
                let color = look.light(look.silk, strength * fade);
                let v0 = center + Vec2::new(0.0, -self.cell);
                let v1 = center + Vec2::new(half_dx, -half_r);
                let v2 = center + Vec2::new(half_dx, half_r);
                let v3 = center + Vec2::new(0.0, self.cell);
                // Drawing the three right-hand edges per cell covers every shared interior edge once.
                canvas.beam(&[(v0, 1.0, color), (v1, 1.0, color), (v2, 1.0, color), (v3, 1.0, color)]);
                // Close the left-hand rim on the outer border of the cluster.
                if q == q_min || r_ax == max_rings || q + r_ax == -max_rings {
                    let v4 = center + Vec2::new(-half_dx, half_r);
                    let v5 = center + Vec2::new(-half_dx, -half_r);
                    canvas.beam(&[(v3, 1.0, color), (v4, 1.0, color), (v5, 1.0, color), (v0, 1.0, color)]);
                }
                if glow_bounds.contains(v0) && (q + r_ax).rem_euclid(2) == 0 {
                    canvas.glow(v0, 3.0, look.light(look.silk, strength * fade * 1.4));
                }
            }
        }
    }
}

/// A small crown, the mark of the top-level task.
fn crown(painter: &Painter, center: Pos2, scale: f32, color: Color32) {
    let points = [(-5.4, 4.0), (-6.4, -3.0), (-2.8, 0.2), (0.0, -5.0), (2.8, 0.2), (6.4, -3.0), (5.4, 4.0)];
    let points = points.map(|(x, y)| center + vec2(x, y) * scale);
    let stroke = Stroke::new((1.4 * scale).max(1.0), color);
    painter.add(Shape::closed_line(points.to_vec(), stroke));
    painter.circle_filled(points[3], 1.3 * scale, color);
}

fn ease(t: f32) -> f32 {
    t * t * (3.0 - 2.0 * t)
}

/// The backdrop of the form: a comb in both upper corners, partly full, and the queen over the form.
/// She rises as `ready` goes to 1.
pub fn paint_empty(ui: &Ui, look: &Look, view: Rect, texture: Option<TextureId>, anchor: Pos2, ready: f32) {
    let painter = ui.painter();
    painter.rect_filled(view, crate::ui::CARD_RADIUS, look.p.surface0);
    if view.width() < crate::theme::ui_row(520.0) {
        return;
    }
    let moves = motion::is_on();
    let time = if moves { ui.input(|i| i.time) } else { 0.0 };
    let sway = if moves { vec2((time * 1.1).sin() as f32 * 8.0, (time * 2.2).sin() as f32 * 4.0) } else { Vec2::ZERO };
    let at = anchor + sway - vec2(0.0, 16.0 * ready);
    if let Some(texture) = texture {
        let mut canvas = Canvas::new(texture);
        let wide = view.size().max_elem();
        canvas.sprite(NEBULAE[0], view.center_top(), Vec2::splat(wide * 0.6), 0.7, look.mist(look.coat.honey, 0.40));
        canvas.sprite(NEBULAE[1], view.left_bottom(), Vec2::splat(wide * 0.5), 1.2, look.mist(look.coat.deep, 0.30));
        for i in 0..90_u32 {
            let place = Vec2::new(chance(i * 3 + 1) * view.width(), chance(i * 3 + 2) * view.height());
            let size = 1.2 + 1.8 * chance(i * 3 + 3).powi(3);
            canvas.glow(view.min + place, size, look.light(look.silk, 0.22 + 0.48 * chance(i + 500)));
        }
        canvas.glow(at, 92.0, look.light(look.coat.honey, 0.30));
        painter.add(Shape::mesh(canvas.mesh));
    }
    let mut ink = Ink::new(ui.ctx().pixels_per_point(), look.id);
    let outline = Outline::cell();
    let scale = (view.size().min_elem() * 0.00058).clamp(0.34, 0.62);
    for (corner, side) in [(view.left_top(), 1.0), (view.right_top(), -1.0)] {
        for r in 0..4 {
            for q in -2..4 {
                let hex = Hex { q, r };
                let off = hex.middle().to_vec2() * scale * vec2(side, 1.0);
                let far = off.length() / (PITCH * scale);
                let fade = 1.0 - far / 3.3;
                let seed = (q + 9) as u32 * 31 + r as u32 * 7 + if side > 0.0 { 0 } else { 400 };
                if fade <= 0.05 {
                    continue;
                }
                let frame = Frame::flat(corner + off, scale);
                if chance(seed) > 0.52 || far > 2.2 {
                    comb::draw_empty(&mut ink, look, &frame, &outline, fade);
                    continue;
                }
                let level = (chance(seed + 1) * 1.5).min(1.0);
                let cell = Cell {
                    tint: look.coat.honey, strength: 0.35 * level, level, energy: if moves && level < 1.0 { 0.25 } else { 0.0 },
                    is_root: false, is_dry: false, lift: 0.0, ring: None, seed: seed as f32,
                };
                ink.opacity = (fade * 1.5).min(1.0);
                comb::draw(&mut ink, look, &frame, &outline, &cell, time as f32);
                ink.opacity = 1.0;
            }
        }
    }
    let is_ready = ready > 0.5;
    let pose = Pose {
        mood: if is_ready { Mood::Busy } else { Mood::Idle },
        role: Role::Decomposer,
        is_queen: true,
        facing: -1.0,
        pitch: if moves { 0.07 + 0.06 * (time * 1.1).cos() as f32 } else { 0.0 },
        beat: if moves { (time * 30.0 % f64::from(TAU)) as f32 + 0.001 } else { 0.0 },
        clock: time as f32,
        stands: 0.0,
        carries: false,
    };
    bee::paint(&mut ink, &look.coat, at, 2.15, &pose, look.role(Role::Decomposer).lerp_to_gamma(look.done, ready));
    painter.add(Shape::mesh(ink.mesh));
    if moves {
        motion::next_frame(ui.ctx());
    }
}

pub const fn plate_radius(p: &Palette) -> u8 {
    if p.win2k || p.macos9 || p.nextstep {
        0
    } else if p.winxp {
        4
    } else {
        12
    }
}

pub fn plate(painter: &Painter, p: &Palette, rect: Rect, border: Color32) {
    let radius = plate_radius(p);
    painter.rect(rect, CornerRadius::same(radius), p.surface1, Stroke::new(1.0, border), StrokeKind::Inside);
    if let Some(g) = p.glass {
        super::super::glass::paint_glass_overlay_chrome(painter, rect, f32::from(radius), g, 0.78);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spydr::{Draft, Place, Spydr};
    use egui::{pos2, vec2};

    fn run() -> (Spydr, TaskId, Vec<TaskId>) {
        let mut spydr = Spydr::default();
        let place = Place { workspace: "ws".into(), cwd: "/repo".into() };
        let root = spydr.submit(&Draft { title: "t".into(), ..Default::default() }, place);
        let first = spydr.grow(root, &["a", "b", "c", "d"]);
        let second = spydr.grow(first[1], &["e", "f", "g"]);
        spydr.grow(second[0], &["h", "i"]);
        spydr.grow(first[3], &["j", "k", "l", "m"]);
        (spydr, root, first)
    }

    #[test]
    fn frame_nodes_preserve_order_across_gaps() {
        for ids in [[5, 6, 7], [5, 7, TaskId::MAX]] {
            let order: BTreeMap<_, _> = ids.map(|id| (id, ())).into();
            let mut nodes = Nodes::new(&order);
            assert_eq!(nodes.sparse.is_some(), ids[1] == 7);
            for id in ids {
                assert!(nodes.get(id).is_none());
                nodes.push(id, Pos2::ZERO, Rect::NOTHING);
            }
            assert!(nodes.rows.iter().map(|n| n.id).eq(ids));
            for id in 0..10 {
                assert_eq!(nodes.get(id).map(|n| n.id), ids.contains(&id).then_some(id));
            }
            assert_eq!(nodes.get(ids[2]).unwrap().id, ids[2]);
        }
    }

    #[test]
    fn offscreen_threads_emit_no_vertices_but_crossings_still_draw() {
        let (_, mut state) = crate::ui::tests::test_ctx_and_state();
        let (spydr, root, first) = run();
        state.spydr = spydr;
        let p = state.palette;
        let look = Look::new(p);
        let mut view = std::mem::take(&mut state.spydr.view);
        let page = super::super::Page { state: &state, p, look, texture: None, view: &mut view };
        let cards = page.cards(root, state.spydr.tasks(), None, None);
        let area = Rect::from_min_size(Pos2::ZERO, vec2(100.0, 100.0));
        let scene = Scene {
            tasks: state.spydr.tasks(), root, cards: &cards, selected: None, mode: Mode::Tree,
            look: &look, texture: None, view: area, free: area, replay_time: None,
        };
        let vertices = |x: f32| {
            let mut nodes = Nodes::new(&cards);
            for &id in cards.keys() {
                let at = pos2(if id == first[0] { x } else { -300.0 }, 50.0);
                nodes.push(id, at, Rect::from_center_size(at, PLAQUE));
            }
            let sight = Sight {
                scene: &scene, nodes: &nodes, focus: None, zoom: 1.0, camera: Camera { target: Pos2::ZERO, zoom: 1.0 },
                time: 0.0, moves: false, outline: Outline::plaque(),
            };
            let mut canvas = Canvas::new(TextureId::default());
            sight.draw_threads(&mut canvas, &BTreeMap::new());
            assert!(nodes.rows.iter().all(|node| node.thread.get().is_some()));
            canvas.mesh.vertices.len()
        };
        assert_eq!(vertices(-200.0), 0);
        assert!(vertices(400.0) > 0);
    }

    #[test]
    fn offscreen_glows_emit_no_vertices() {
        let (_, mut state) = crate::ui::tests::test_ctx_and_state();
        let (mut spydr, root, first) = run();
        spydr.offer(first[0], "Ready");
        state.spydr = spydr;
        let p = state.palette;
        let look = Look::new(p);
        let mut view = std::mem::take(&mut state.spydr.view);
        let page = super::super::Page { state: &state, p, look, texture: None, view: &mut view };
        let cards = page.cards(root, state.spydr.tasks(), None, None);
        let area = Rect::from_min_size(Pos2::ZERO, vec2(200.0, 200.0));
        let scene = Scene {
            tasks: state.spydr.tasks(), root, cards: &cards, selected: None, mode: Mode::Web,
            look: &look, texture: None, view: area, free: area, replay_time: None,
        };
        let glow_vertices = |pos: Pos2| {
            let mut nodes = Nodes::new(&cards);
            for &id in cards.keys() {
                let at = if id == first[0] { pos } else { pos2(-2000.0, -2000.0) };
                nodes.push(id, at, Rect::from_center_size(at, CELL));
            }
            let sight = Sight {
                scene: &scene, nodes: &nodes, focus: None, zoom: 1.0, camera: Camera { target: Pos2::ZERO, zoom: 1.0 },
                time: 0.0, moves: false, outline: Outline::cell(),
            };
            let mut canvas = Canvas::new(TextureId::default());
            sight.draw_glows(&mut canvas);
            canvas.mesh.vertices.len()
        };
        assert_eq!(glow_vertices(pos2(-2000.0, -2000.0)), 0);
        assert!(glow_vertices(pos2(100.0, 100.0)) > 0);
    }

    #[test]
    fn tasks_never_overlap_and_folding_hides_what_is_below() {
        let (spydr, root, first) = run();
        for mode in [Mode::Web, Mode::Tree] {
            let mut homes = BTreeMap::new();
            let places = layout(spydr.tasks(), root, &HashSet::new(), mode, &mut homes);
            assert_eq!(places.len(), spydr.tasks().len());
            let all: Vec<_> = places.values().copied().collect();
            for (i, a) in all.iter().enumerate() {
                for b in &all[i + 1..] {
                    match mode {
                        Mode::Web => assert!(a.distance(*b) > PITCH - 0.1, "{places:?}"),
                        Mode::Tree | Mode::Text => {
                            let room = Rect::from_center_size(*a, PLAQUE).expand(COLUMN_GAP - 0.1);
                            assert!(!room.intersects(Rect::from_center_size(*b, PLAQUE).shrink(0.1)), "{places:?}");
                        }
                    }
                }
            }
            let folded = layout(spydr.tasks(), root, &HashSet::from([first[1], first[3]]), mode, &mut homes);
            assert_eq!(folded.keys().copied().collect::<Vec<_>>(), [vec![root], first.clone()].concat());
            // What stays in view stays where it was.
            assert!(mode == Mode::Tree || folded.iter().all(|(id, at)| places[id] == *at));
        }
    }

    #[test]
    fn everything_fits_and_zoom_keeps_the_point_under_the_pointer() {
        let free = Rect::from_min_size(pos2(40.0, 60.0), vec2(700.0, 500.0));
        let places = [Pos2::ZERO, pos2(2000.0, 300.0)];
        let mut camera = Camera::fitting(free, comb::bounds_of(places.into_iter(), CELL));
        for at in places {
            assert!(free.expand(0.1).contains_rect(camera.node(free, at, CELL)));
        }
        let pointer = pos2(200.0, 150.0);
        let under = camera.place(free, pointer);
        camera.zoom_at(free, pointer, 1.7);
        assert!((camera.see(free, under) - pointer).length() < 0.1);
    }

    #[test]
    fn the_corners_around_a_cell_belong_to_its_neighbours() {
        let homes = [(1, Hex::default()), (2, Hex { q: 1, r: 0 }), (3, Hex { q: 0, r: 1 })];
        for zoom in [0.2, 1.0, 1.7] {
            let mut nodes = Nodes::new(&BTreeMap::from(homes));
            for (id, hex) in homes {
                let at = (hex.middle().to_vec2() * zoom).to_pos2();
                nodes.push(id, hex.middle(), Rect::from_center_size(at, CELL * zoom));
            }
            for (id, hex) in homes {
                let middle = hex.middle().to_vec2() * zoom;
                assert_eq!(task_at(&nodes, Mode::Web, zoom, middle.to_pos2()), Some(id));
                for way in Hex::AROUND {
                    let near = middle + way.middle().to_vec2() * zoom * 0.45;
                    assert_eq!(task_at(&nodes, Mode::Web, zoom, near.to_pos2()), Some(id));
                }
            }
            // In the box of the first cell, and in the cell below it.
            let corner = pos2(CELL.x * 0.5 - 4.0, CELL.y * 0.5 - 6.0);
            let first = Rect::from_center_size(Pos2::ZERO, CELL);
            assert!(first.contains(corner));
            assert_eq!(task_at(&nodes, Mode::Web, zoom, (corner.to_vec2() * zoom).to_pos2()), Some(3));
        }
    }

    #[test]
    fn a_bee_works_on_the_roof_and_a_faster_one_moves_more_often() {
        let (_, mut state) = crate::ui::tests::test_ctx_and_state();
        let (spydr, root, first) = run();
        state.spydr = spydr;
        let p = state.palette;
        let look = Look::new(p);
        let mut view = std::mem::take(&mut state.spydr.view);
        let page = super::super::Page { state: &state, p, look, texture: None, view: &mut view };
        let cards = page.cards(root, state.spydr.tasks(), None, None);
        let area = Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0));
        let mut nodes = Nodes::new(&cards);
        for &id in cards.keys() {
            nodes.push(id, Pos2::ZERO, Rect::from_center_size(Pos2::ZERO, CELL));
        }
        for mode in [Mode::Web, Mode::Tree] {
            let scene = Scene {
                tasks: state.spydr.tasks(), root, cards: &cards, selected: None, mode,
                look: &look, texture: None, view: area, free: area, replay_time: None,
            };
            let hops = |energy: f32| {
                let bee = Wanted {
                    who: Who::Agent(Role::Worker, 0), task: first[0], role: Role::Worker, mood: Mood::Busy,
                    tint: look.done, energy, is_new: false, has_chat: false,
                };
                let places: Vec<_> = (0..600).map(|i| goal(&scene, nodes.get(first[0]).unwrap(), &bee, f64::from(i) * 0.1, 1.0)).collect();
                for place in &places {
                    assert!(place.ground.is_some() && place.at.y < 0.0);
                    assert!(place.at.x.abs() <= mode.size().x * 0.5 + bee::LEGS * 2.0, "{:?}", place.at);
                }
                places.windows(2).filter(|pair| pair[0].at != pair[1].at).count()
            };
            assert!(hops(0.0) >= 8);
            assert!(hops(1.0) > hops(0.0) * 3 / 2);
        }
    }

    #[test]
    fn hive_mode_and_state_deserialize_cleanly() {
        assert_eq!(serde_json::from_str::<Mode>("\"hive\"").unwrap(), Mode::Web);
        assert_eq!(serde_json::from_str::<Mode>("\"tree\"").unwrap(), Mode::Tree);
        assert_eq!(serde_json::from_str::<Mode>("\"text\"").unwrap(), Mode::Text);
        assert!(serde_json::from_str::<Mode>("\"web\"").is_err());
        assert_eq!(
            serde_json::from_str::<crate::config::GraphMode>("\"hive\"").unwrap(),
            crate::config::GraphMode::Spydr
        );
        assert_eq!(
            serde_json::from_str::<crate::config::GraphMode>("\"spydr\"").unwrap(),
            crate::config::GraphMode::Classic
        );
        assert_eq!(
            serde_json::from_str::<crate::state::ActiveView>("\"Hive\"").unwrap(),
            crate::state::ActiveView::Spydr
        );
        assert!(serde_json::from_str::<crate::state::ActiveView>("\"Spydr\"").is_err());
    }
}
