//! The campaign table. Seats stay put through a replay, including when scrubbing backwards.
use super::*;
use std::collections::HashMap;

const SPEEDS: [(f64, &str); 4] = [(1.0, "1×"), (2.0, "2×"), (4.0, "4×"), (0.5, "0.5×")];
const PITCH: Vec2 = vec2(178.0, 150.0);
const CELL: f32 = 480.0;

#[derive(Default)]
pub(super) struct Hall {
    map: Map,
    camera: Option<Camera2d>,
    speed: usize,
    paper: Option<Paper>,
    visible: Vec<usize>,
}

#[derive(Default)]
struct Map {
    version: u64,
    filter: Option<usize>,
    extent: Vec2,
    chapters: Vec<Chapter>,
    seats: Vec<Seat>,
    cells: HashMap<(i32, i32), Vec<usize>>,
}

struct Chapter {
    name: String,
    center: Pos2,
    radius: Vec2,
    first: i64,
    members: Vec<usize>,
}

impl Chapter {
    fn hearth(&self) -> Pos2 {
        self.center - Vec2::Y * if self.members.len() == 1 { 54.0 } else { 0.0 }
    }
}

#[derive(Default)]
struct Seat {
    at: Pos2,
    chapter: usize,
    retire: Option<i64>,
    parent: Option<usize>,
    lineage: String,
    // Each route is drawn once, even if both endpoints are in the viewport.
    incoming: Vec<usize>,
    outgoing: Vec<usize>,
}

fn cell(p: Pos2) -> (i32, i32) {
    ((p.x / CELL).floor() as i32, (p.y / CELL).floor() as i32)
}

impl Map {
    // The roster invalidates on every galaxy rebuild, filter, archive toggle, agent
    // or workspace revision. Keep just the layout of that one generation.
    fn build(scene: &Scene<'_>, roster: &Roster) -> Self {
        let g = &scene.graph.galaxy;
        let mut map = Self {
            version: roster.version,
            filter: g.only(),
            seats: (0..g.bodies.len()).map(|_| Seat::default()).collect(),
            ..Default::default()
        };
        let mut groups = HashMap::new();
        for &i in &roster.order {
            let b = &g.bodies[i];
            let owner = b.provider_parent.as_ref().unwrap_or(&b.id);
            let snap = scene.graph.entry(&scene.state.agents, owner).map(|entry| &entry.snapshot);
            let ws = snap.and_then(|s| s.workspace_id.as_deref()).filter(|s| !s.is_empty());
            // Fall back to a project only for agents without a workspace.
            let key = (ws, ws.is_none().then_some(b.system));
            let chapter = *groups.entry(key).or_insert_with(|| {
                let name = ws.map_or(g.systems[b.system].name.as_str(), |id| {
                    scene.state.workspaces.get(id).map_or(id, |w| w.title.as_deref().unwrap_or(&w.name))
                });
                map.chapters.push(Chapter {
                    name: name.to_owned(),
                    center: Pos2::ZERO,
                    radius: Vec2::ZERO,
                    first: b.created,
                    members: Vec::new(),
                });
                map.chapters.len() - 1
            });
            let group = &mut map.chapters[chapter];
            group.first = group.first.min(b.created);
            group.members.push(i);
            let seat = &mut map.seats[i];
            seat.chapter = chapter;
            if b.archived {
                seat.retire = Some(
                    snap.and_then(|s| s.archived_at.as_deref())
                        .and_then(|s| s.parse::<jiff::Timestamp>().ok())
                        .map_or(b.updated, |at| at.as_second())
                        .max(b.created),
                );
            }
            seat.parent = roster.nodes[i].parent.filter(|&p| roster.nodes[p].position.is_some());
            if let Some(parent) = seat.parent {
                seat.lineage = format!("From {}", g.bodies[parent].title);
            }
        }
        for (n, link) in g.links.iter().enumerate() {
            if roster.nodes[link.to].position.is_none() || link.from.is_some_and(|i| roster.nodes[i].position.is_none())
            {
                continue;
            }
            map.seats[link.to].incoming.push(n);
            if let Some(i) = link.from {
                map.seats[i].outgoing.push(n);
            }
        }
        map.arrange();
        map
    }

    fn arrange(&mut self) {
        // Six more chairs fit on each successive ring. Offset alternate
        // rings so a large family still leaves lanes for the couriers.
        let mut area = 0.0;
        for group in &mut self.chapters {
            let n = group.members.len();
            let (mut first, mut ring) = (0, 1);
            while first < n {
                let count = (n - first).min(6 * ring);
                let radius = PITCH * ring as f32;
                for k in 0..count {
                    let phase = match count {
                        3 => FRAC_PI_2,
                        4 => PI * 0.25,
                        _ => (ring % 2 == 0) as u8 as f32 * PI / count as f32,
                    };
                    let angle = phase + TAU * k as f32 / count as f32;
                    let offset = if n == 1 { vec2(0.0, 46.0) } else { radius * Vec2::angled(angle) };
                    self.seats[group.members[first + k]].at = offset.to_pos2();
                }
                first += count;
                ring += 1;
                group.radius = match n {
                    1 => vec2(112.0, 125.0),
                    2 => vec2(252.0, 112.0),
                    _ => radius + vec2(78.0, 85.0),
                };
            }
            area += (2.0 * group.radius.x + 40.0) * (2.0 * group.radius.y + 74.0);
        }
        // Pack variable-width tables into centered rows, largest first.
        let mut order: Vec<_> = (0..self.chapters.len()).collect();
        order.sort_by(|&a, &b| self.chapters[b].radius.y.total_cmp(&self.chapters[a].radius.y));
        let mut order = order.as_slice();
        let target = (area * 2.1).sqrt();
        let mut y = 0.0;
        while !order.is_empty() {
            let mut width = 0.0;
            let mut end = 0;
            for &id in order {
                let next = width + 2.0 * self.chapters[id].radius.x + 32.0;
                if end > 0 && next > target {
                    break;
                }
                width = next;
                end += 1;
            }
            let height = 2.0 * self.chapters[order[0]].radius.y + 66.0;
            let mut x = -width * 0.5;
            for &id in &order[..end] {
                let group = &mut self.chapters[id];
                let half = group.radius.x + 16.0;
                group.center = pos2(x + half, y + height * 0.5 + 16.0);
                x += 2.0 * half;
            }
            self.extent.x = self.extent.x.max(width);
            y += height;
            order = &order[end..];
        }
        self.extent.y = y;
        for group in &mut self.chapters {
            group.center.y -= y * 0.5;
            for &i in &group.members {
                self.seats[i].at += group.center.to_vec2();
                self.cells.entry(cell(self.seats[i].at)).or_default().push(i);
            }
        }
    }

    fn visible(&self, rect: Rect, g: &Galaxy, now: i64, out: &mut Vec<usize>) {
        out.clear();
        let occupied = rect.intersect(Rect::from_center_size(Pos2::ZERO, self.extent));
        let (left, top) = cell(occupied.min);
        let (right, bottom) = cell(occupied.max);
        for y in top..=bottom {
            for x in left..=right {
                if let Some(indices) = self.cells.get(&(x, y)) {
                    out.extend(
                        indices
                            .iter()
                            .copied()
                            .filter(|&i| g.bodies[i].created <= now && rect.contains(self.seats[i].at)),
                    );
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
struct Camera2d {
    focus: Pos2,
    zoom: f32,
}

impl Camera2d {
    fn fit(field: Rect, size: Vec2) -> Self {
        let scale = field.shrink(12.0).size() / size.max(Vec2::splat(1.0));
        Self { focus: Pos2::ZERO, zoom: scale.x.min(scale.y).clamp(0.04, 1.45) }
    }

    fn screen(self, field: Rect, at: Pos2) -> Pos2 {
        field.center() + (at - self.focus) * self.zoom
    }

    fn world(self, field: Rect, at: Pos2) -> Pos2 {
        self.focus + (at - field.center()) / self.zoom
    }

    fn zoom_at(&mut self, field: Rect, at: Pos2, by: f32) {
        let before = self.world(field, at);
        self.zoom = (self.zoom * by).clamp(0.04, 2.8);
        self.focus += before - self.world(field, at);
    }
}

// Historical travel is a pure function of the playhead. A paused dispatch
// stays on its arc, and seeking in either direction gives the same frame.
#[derive(Clone, Copy)]
struct Clock {
    time: f64,
    past: bool,
    trip: f64,
    phase: f32,
    motion: bool,
}

impl Clock {
    fn new(scene: &Scene<'_>, moves: bool) -> Self {
        let (first, last) = scene.graph.galaxy.span;
        let past = scene.graph.view.time;
        let time = past.unwrap_or_else(|| jiff::Timestamp::now().as_nanosecond() as f64 * 1e-9);
        let trip = if past.is_some() { (last - first) as f64 / REPLAY_SECS } else { 1.5 };
        Self {
            time,
            past: past.is_some(),
            trip: trip.max(1.0),
            phase: angle(scene.graph.view.animation, 1.0),
            motion: moves,
        }
    }

    fn now(self) -> i64 {
        if self.past { self.time as i64 } else { i64::MAX }
    }

    fn progress(self, at: i64) -> Option<f32> {
        let way = (self.time - at as f64) / self.trip;
        (0.0..1.0).contains(&way).then_some(way as f32)
    }

    fn retired(self, seat: &Seat) -> bool {
        seat.retire.is_some_and(|at| at <= self.now())
    }

    fn entries(self, b: &Body) -> Option<u64> {
        b.entries.map(|n| if self.past { b.entries_at(self.now()) as u64 } else { n })
    }

    fn status(self, seat: &Seat, body: &Body, p: Palette) -> (Color32, &'static str, bool) {
        if self.retired(seat) {
            (p.foreground_muted, "Retired", false)
        } else if self.past {
            let before = self.now().saturating_sub(self.trip.ceil() as i64);
            if body.entries_at(self.now()) > body.entries_at(before) {
                (p.dot_running, "Active", true)
            } else {
                (p.foreground_muted, "Resting", false)
            }
        } else {
            let (_, tint, state) = body_status(p, body, p.foreground_muted);
            (tint, state, body.status == AgentStatus::Running)
        }
    }
}

fn arc(a: Pos2, b: Pos2, t: f32) -> Pos2 {
    let d = b - a;
    a + d * t + d.rot90() * (0.95 * t * (1.0 - t))
}

pub(in crate::ui::agent_graph) fn show(scene: &mut Scene<'_>, ui: &mut Ui) -> Option<String> {
    let mut roster = std::mem::take(&mut scene.graph.view.roster);
    let mut hall = std::mem::take(&mut roster.guild);
    let p = scene.state.palette;
    let area = scene.view;
    let time = ui.input(|i| i.time);
    let moves = motion::effect(motion::Effect::GraphAndArena);
    let view = &mut scene.graph.view;
    let elapsed = (time - view.drawn).clamp(0.0, 0.1);
    view.drawn = time;
    view.rect = area;
    view.card = Rect::NOTHING;
    if moves {
        view.animation += elapsed;
    }

    ui.painter().rect_filled(area, 0, p.surface0);
    let top = area.with_max_y(area.top() + ui_row(52.0));
    let mut fit = toolbar(scene, ui, top, &mut hall.speed);
    let keys = !egui::Popup::is_any_open(ui.ctx()) && ui.memory(|m| m.focused().is_none());
    let pressed = |key| keys && ui.input_mut(|i| i.consume_key(Modifiers::NONE, key));
    if pressed(Key::Space) && !scene.graph.galaxy.bodies.is_empty() {
        scene.start_replay();
    }
    fit |= pressed(Key::F);
    // Resolve scrub, play and live before projecting even one hero or label.
    let was_past = scene.graph.view.time.is_some();
    if !scene.graph.galaxy.bodies.is_empty() {
        scene.play(elapsed * SPEEDS[hall.speed].0);
        if area.width() >= 200.0 {
            scene.show_time_line(ui);
        }
    }
    let clock = Clock::new(scene, moves);
    let g = &mut scene.graph.galaxy;
    g.hide_archived = !scene.graph.view.archived;
    // The shared engine queues wall-clock flights. Only consume those live:
    // historical paths below sample link.times at fractional replay time.
    if clock.past || was_past || !moves {
        g.flights.clear();
    } else if !g.flights.is_empty() {
        g.advance(elapsed as f32, None);
    }
    if (moves && !g.bodies.is_empty()) || scene.graph.view.playing {
        motion::next_frame(ui.ctx());
    }

    roster.sync(scene.state, scene.graph);
    if hall.map.version != roster.version {
        fit |= hall.map.filter != scene.graph.galaxy.only();
        hall.map = Map::build(scene, &roster);
    }
    if fit {
        hall.camera = None;
    }
    let space = area.with_min_y(top.bottom()).with_max_y(scene.time_line_rect().top() - 6.0);
    let footer = space.with_min_y(space.bottom() - ui_row(56.0));
    let field = space.with_max_y(footer.top());
    let open = if field.is_positive() { hall.draw(scene, ui, &roster, field, footer, clock, keys) } else { None };
    roster.guild = hall;
    scene.graph.view.roster = roster;
    open
}

fn toolbar(scene: &mut Scene<'_>, ui: &mut Ui, area: Rect, speed: &mut usize) -> bool {
    let p = scene.state.palette;
    let sky = std::mem::replace(&mut scene.p, p);
    let mut fit = false;
    let row = egui::UiBuilder::new()
        .max_rect(area.shrink2(vec2(10.0, 0.0)))
        .layout(egui::Layout::right_to_left(egui::Align::Center));
    ui.scope_builder(row, |ui| {
        ui.visuals_mut().override_text_color = Some(p.foreground);
        ui.spacing_mut().item_spacing.x = 4.0;
        scene.mode_menu(ui);
        scene.show_project_filter(ui, motion::now());
        let view = &mut scene.graph.view;
        let tip = if view.archived { "Hide archived agents" } else { "Show archived agents" };
        if IconButton::new(Icon::Archive, tip).active(view.archived).show(ui, &p).clicked() {
            view.archived = !view.archived;
            if !view.archived
                && view
                    .selected
                    .as_ref()
                    .and_then(|id| scene.graph.galaxy.find(id))
                    .is_some_and(|i| scene.graph.galaxy.bodies[i].archived)
            {
                view.selected = None;
                view.follows = false;
            }
            fit = true;
        }
        fit |= IconButton::new(Icon::Maximize2, "Show everything").shortcut("F").show(ui, &p).clicked();
        let button = TextButton::new(ButtonKind::Ghost, SPEEDS[*speed].1).icon(Icon::Gauge).show(ui, &p);
        if widgets::tooltip(button, &p, "Change replay speed", None).clicked() {
            *speed = (*speed + 1) % SPEEDS.len();
        }
        let room = ui.available_rect_before_wrap();
        if room.width() > 54.0 {
            paint_icon(ui, Icon::Swords, room.left_center() + Vec2::X * 14.0, 20.0, p.status_warning);
            text(ui.painter(), room.with_min_x(room.left() + 34.0), "Guild Hall", 17.0, p.foreground);
        }
    });
    scene.p = sky;
    fit
}

fn hit_rect(at: Pos2, zoom: f32) -> Rect {
    if zoom < 0.33 {
        Rect::from_center_size(at, Vec2::splat((88.0 * zoom).max(7.0)))
    } else {
        Rect::from_min_max(at - vec2(71.0, 48.0) * zoom, at + vec2(71.0, 78.0) * zoom)
    }
}

impl Hall {
    fn draw(
        &mut self,
        scene: &mut Scene<'_>,
        ui: &mut Ui,
        roster: &Roster,
        field: Rect,
        footer: Rect,
        clock: Clock,
        keys: bool,
    ) -> Option<String> {
        let p = scene.state.palette;
        let paint = &ui.painter().with_clip_rect(field.intersect(ui.clip_rect()));
        paint.add(Shape::Mesh(Paper::mesh(&mut self.paper, paint, field, p)));
        if roster.order.is_empty() {
            center(paint, field, "No agents in view", 14.0, p.foreground);
            return None;
        }
        let g = &scene.graph.galaxy;
        let view = &mut scene.graph.view;
        let map = &self.map;
        let present = |&i: &usize| roster.nodes[i].position.is_some() && g.bodies[i].created <= clock.now();
        let mut selected = view.selected.as_ref().and_then(|id| g.find(id)).filter(present);
        let mut open = false;
        let mut camera = self.camera.unwrap_or_else(|| Camera2d::fit(field, map.extent));
        let floor = ui.interact(field, ui.scope_id().with("campaign"), Sense::click_and_drag());
        floor.widget_info(|| WidgetInfo::labeled(egui::Role::Image, true, "Campaign map"));
        if floor.dragged() {
            camera.focus -= floor.drag_delta() / camera.zoom;
            self.camera = Some(camera);
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        } else if let Some(at) = ui.input(|i| i.pointer.hover_pos()).filter(|pt| field.contains(*pt))
            && !egui::Popup::is_any_open(ui.ctx())
        {
            let by = ui.input(|i| i.zoom_delta() * (i.smooth_scroll_delta.y * 0.0024).exp());
            if by != 1.0 {
                camera.zoom_at(field, at, by);
                self.camera = Some(camera);
            }
        }
        if floor.clicked() {
            view.selected = None;
            selected = None;
            view.follows = false;
        }
        if !egui::Popup::is_any_open(ui.ctx()) {
            let count = roster.order.len() as isize;
            let pressed = |key| keys && ui.input_mut(|i| i.consume_key(Modifiers::NONE, key));
            let delta = if let Some(key) = ScrollKey::pending(ui.ctx()) {
                ScrollKey::clear(ui.ctx());
                match key {
                    ScrollKey::Line(by) => by as isize,
                    ScrollKey::Page(by) => 6 * by as isize,
                    ScrollKey::End(by) => count * by as isize,
                }
            } else if pressed(Key::ArrowLeft) {
                -1
            } else if pressed(Key::ArrowRight) {
                1
            } else {
                0
            };
            open = pressed(Key::Enter);
            if delta != 0 {
                let mut candidates = roster.order.iter().copied().filter(present).peekable();
                let current = selected.or_else(|| candidates.peek().copied());
                let start = current.and_then(|i| candidates.clone().position(|j| j == i)).unwrap_or(0);
                let target = start.saturating_add_signed(delta);
                if let Some(i) = candidates.clone().nth(target).or_else(|| candidates.last()) {
                    selected = Some(i);
                    view.selected = Some(g.bodies[i].id.clone());
                    view.follows = false;
                    camera.focus = map.seats[i].at;
                    camera.zoom = camera.zoom.max(0.8);
                    self.camera = Some(camera);
                }
            }
        }

        let world = Rect::from_min_max(camera.world(field, field.min), camera.world(field, field.max));
        let bounds = world.expand(86.0);
        map.visible(bounds, g, clock.now(), &mut self.visible);
        let board = BoardMap { paint, p, field, camera, map, clock, g };
        for group in &map.chapters {
            if group.first <= clock.now() && Rect::from_center_size(group.center, group.radius * 2.0).intersects(bounds)
            {
                board.table(group);
            }
        }
        let mut hover = None;
        for &i in &self.visible {
            let b = &g.bodies[i];
            let at = camera.screen(field, map.seats[i].at);
            let r = hit_rect(at, camera.zoom).intersect(field);
            if !r.is_positive() {
                continue;
            }
            let resp = ui.interact(r, ui.scope_id().with(("hero", &b.id)), Sense::click());
            resp.widget_info(|| {
                WidgetInfo::selected(
                    egui::Role::Button,
                    true,
                    selected == Some(i),
                    format!("{}, {}", b.title, clock.status(&map.seats[i], b, p).1),
                )
            });
            if resp.clicked() || resp.double_clicked() {
                selected = Some(i);
                view.selected = Some(b.id.clone());
                view.follows = false;
                open |= resp.double_clicked() || !resp.clicked_by(PointerButton::Primary);
            }
            if (resp.hovered() || resp.has_focus()) && !floor.dragged() {
                hover = Some(i);
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
        }
        let focus = hover.or(selected);
        for &i in &self.visible {
            let seat = &map.seats[i];
            for &link in &seat.incoming {
                board.route(&g.links[link], focus);
            }
            for &link in &seat.outgoing {
                let l = &g.links[link];
                if !bounds.contains(map.seats[l.to].at) {
                    board.route(l, focus);
                }
            }
        }
        for &i in &self.visible {
            board.hero(i, Some(i) == selected, Some(i) == hover);
        }
        for flight in &g.flights {
            if present(&flight.to) && flight.from.as_ref().is_none_or(present) {
                board.dispatch(flight.from, flight.to, LinkKind::Wrote, flight.way);
            }
        }
        if let Some(i) = hover.filter(|_| !egui::Popup::is_any_open(ui.ctx())) {
            board.callout(i);
        }
        if let Some(i) = selected {
            let row = egui::UiBuilder::new()
                .max_rect(footer.shrink2(vec2(10.0, 0.0)))
                .layout(egui::Layout::right_to_left(egui::Align::Center));
            let b = &g.bodies[i];
            ui.scope_builder(row, |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if IconButton::new(Icon::X, "Close").show(ui, &p).clicked() {
                    view.selected = None;
                    view.follows = false;
                }
                open |= TextButton::new(ButtonKind::Primary, "Open agent").enabled(!b.archived).show(ui, &p).clicked();
                if let Some(parent) = map.seats[i].parent.filter(present)
                    && IconButton::new(Icon::ChevronUp, "Go to parent").show(ui, &p).clicked()
                {
                    view.selected = Some(g.bodies[parent].id.clone());
                    camera.focus = map.seats[parent].at;
                    self.camera = Some(camera);
                }
                let r = ui.available_rect_before_wrap().shrink2(vec2(4.0, 3.0));
                text(ui.painter(), half(r, false), &b.title, 14.0, p.foreground);
                detail(ui.painter(), half(r, true), &board.summary(i), p.foreground_muted);
            });
            if open && !b.archived {
                return Some(b.id.clone());
            }
        } else {
            let hint = if footer.width() > 520.0 {
                "Drag to pan    ·    Scroll to zoom    ·    Click to inspect    ·    Double-click to open"
            } else {
                "Drag to pan    ·    Scroll to zoom"
            };
            center(ui.painter(), footer, hint, 12.0, p.foreground_muted);
        }
        None
    }
}

struct BoardMap<'a> {
    paint: &'a Painter,
    p: Palette,
    field: Rect,
    camera: Camera2d,
    map: &'a Map,
    clock: Clock,
    g: &'a Galaxy,
}

// Engraved chart behind the moving pieces. Bake only the current sheet.
struct Paper {
    rect: Rect,
    palette: Palette,
    scale: f32,
    options: egui::epaint::TessellationOptions,
    mesh: Arc<Mesh>,
}

fn gold(p: Palette) -> Color32 {
    p.dot_warning.lerp_to_gamma(p.foreground, if p.dark { 0.44 } else { 0.24 })
}

fn polygon(points: impl Into<Vec<Pos2>>, color: Color32) -> Shape {
    Shape::convex_polygon(points.into(), color, Stroke::NONE)
}

// A triangle fan gives a soft falloff without textures or concentric bands.
fn glow(at: Pos2, radius: Vec2, color: Color32) -> Shape {
    let mut mesh = Mesh::default();
    mesh.colored_vertex(at, color);
    for i in 0..24 {
        mesh.colored_vertex(at + radius * Vec2::angled(TAU * i as f32 / 24.0), color.gamma_multiply(0.0));
        mesh.add_triangle(0, i + 1, (i + 1) % 24 + 1);
    }
    Shape::mesh(mesh)
}

fn rose(at: Pos2, span: Vec2, tint: Color32, mut add: impl FnMut(Shape)) {
    for i in 0..8 {
        let dir = Vec2::angled(i as f32 * TAU / 8.0);
        let end = at + dir * span * if i % 2 == 0 { 1.0 } else { 0.62 };
        let right = dir.rot90() * span * 0.115;
        add(polygon([at, end, at + right], tint));
        add(polygon([at, end, at - right], tint.gamma_multiply(0.42)));
    }
}

impl Paper {
    fn mesh(slot: &mut Option<Self>, paint: &Painter, rect: Rect, palette: Palette) -> Arc<Mesh> {
        let scale = paint.ctx().pixels_per_point();
        let options = paint.ctx().tessellation_options(|o| *o);
        if let Some(kept) = slot
            && (kept.rect, kept.palette, kept.scale, kept.options) == (rect, palette, scale, options)
        {
            return kept.mesh.clone();
        }
        let p = palette;
        let ink = gold(p);
        let parchment = if p.dark {
            p.surface0.lerp_to_gamma(p.dot_running, 0.055)
        } else {
            p.surface1.lerp_to_gamma(p.dot_warning, 0.18)
        };
        let mut art = vec![
            Shape::rect_filled(rect, 0, parchment),
            glow(rect.center(), rect.size() * 0.7, ink.gamma_multiply(0.095)),
        ];
        // Tributaries with fine contour lines on each bank.
        let river = |t: f32| {
            let x = t * rect.width();
            let y = rect.height() * (0.72 - 0.48 * t)
                + (x * 0.012).sin() * 41.0
                + (x * 0.031).sin() * 12.0
                + (x * 0.085).cos() * 3.0;
            rect.min + vec2(x, y)
        };
        for j in -6_i32..=6 {
            let points = (0..=220)
                .map(|i| river(i as f32 / 220.0) + vec2(0.0, j as f32 * (6.5 + (i as f32 * 0.13).cos())))
                .collect();
            let stroke = match j.abs() {
                0 => Stroke::new(8.0, p.dot_running.gamma_multiply(0.12)),
                1 => Stroke::new(1.0, ink.gamma_multiply(0.22)),
                _ => Stroke::new(0.8, ink.gamma_multiply(0.07)),
            };
            art.push(Shape::line(points, stroke));
        }
        for i in 0..42 {
            let xp = chance(i + 315);
            let c = rect.min + rect.size() * vec2(xp, chance(i + 185));
            if (river(xp).y - c.y).abs() < 44.0 {
                continue;
            }
            let mountain = i % 3 == 1;
            for j in 0..7 {
                let seed = i * 7 + j;
                let h = if mountain { 23.0 } else { 10.0 } * (0.6 + chance(seed));
                let foot = c + vec2((chance(seed + 291) - 0.5) * 136.0, j as f32 * 6.0);
                let tip = foot - Vec2::Y * h;
                let dx = Vec2::X * h * if mountain { 0.86 } else { 0.36 };
                art.push(polygon([foot - dx, tip, foot + dx], parchment));
                art.push(polygon([foot, tip, foot + dx], ink.gamma_multiply(0.12)));
                art.push(Shape::line(vec![foot - dx, tip, foot + dx], Stroke::new(1.0, ink.gamma_multiply(0.25))));
                if mountain {
                    for k in 1..5 {
                        let a = tip.lerp(foot, k as f32 * 0.2);
                        art.push(Shape::line_segment(
                            [a, a + vec2(0.12, 0.13) * h],
                            Stroke::new(1.0, ink.gamma_multiply(0.2)),
                        ));
                    }
                } else {
                    art.push(Shape::line_segment(
                        [foot, foot + Vec2::Y * 3.0],
                        Stroke::new(1.5, ink.gamma_multiply(0.22)),
                    ));
                }
            }
        }
        if rect.width() > 520.0 && rect.height() > 260.0 {
            let at = rect.left_bottom() + vec2(89.0, -85.0);
            for r in [31.0, 45.0, 49.0] {
                art.push(Shape::circle_stroke(at, r, Stroke::new(1.0, ink.gamma_multiply(0.36))));
            }
            for i in 0..32 {
                let d = Vec2::angled(i as f32 * TAU / 32.0);
                art.push(Shape::line_segment(
                    [at + d * 40.0, at + d * 45.0],
                    Stroke::new(1.0, ink.gamma_multiply(0.4)),
                ));
            }
            rose(at, Vec2::splat(63.0), ink.gamma_multiply(0.58), |s| art.push(s));
        }
        for inset in [5.0, 10.0] {
            art.push(Shape::rect_stroke(
                rect.shrink(inset),
                0,
                Stroke::new(1.0, ink.gamma_multiply(0.54)),
                StrokeKind::Inside,
            ));
        }
        for at in [rect.left_top(), rect.left_bottom(), rect.right_top(), rect.right_bottom()] {
            let offset = rect.center() - at;
            let dir = vec2(offset.x.signum(), offset.y.signum());
            let corner = at + dir * 10.0;
            let end = corner + dir * 28.0;
            art.push(Shape::line(
                vec![pos2(end.x, corner.y), corner + dir * 16.0, pos2(corner.x, end.y)],
                Stroke::new(2.0, ink),
            ));
            art.push(Shape::circle_filled(corner, 3.5, ink));
        }
        let mesh = Arc::new(tessellated(paint.ctx(), Shape::Vec(art)));
        *slot = Some(Self { rect, palette, scale, options, mesh: mesh.clone() });
        mesh
    }
}

impl BoardMap<'_> {
    fn screen(&self, at: Pos2) -> Pos2 {
        self.camera.screen(self.field, at)
    }

    fn table(&self, group: &Chapter) {
        let (pen, p, z) = (self.paint, self.p, self.camera.zoom);
        let at = self.screen(group.center);
        let radius = group.radius * z;
        let trim = gold(p);
        let wood = p.surface0.lerp_to_gamma(p.dot_warning, if p.dark { 0.1 } else { 0.28 });
        let rim = p.surface1.lerp_to_gamma(p.status_warning, 0.48);
        let board = radius * 0.94;
        pen.add(glow(at, radius * 1.35, p.dot_warning.gamma_multiply(0.22)));
        pen.add(Shape::ellipse_filled(at + Vec2::Y * (8.0 * z), board, rim));
        pen.add(Shape::ellipse_filled(at, board, wood));
        pen.add(glow(at, board, p.dot_warning.gamma_multiply(if p.dark { 0.24 } else { 0.16 })));
        pen.add(Shape::ellipse_stroke(at, board, Stroke::new(2.0 * z, trim)));
        if z > 0.18 {
            for i in -7..=7 {
                let y = i as f32 * 0.125;
                let dx = Vec2::X * board.x * (1.0 - y * y).sqrt();
                let mid = at + Vec2::Y * y * board.y;
                pen.line_segment([mid - dx, mid + dx], Stroke::new(1.0, rim.gamma_multiply(0.46)));
            }
            for r in [0.47, 0.84, 0.91, 0.97] {
                pen.add(Shape::ellipse_stroke(at, board * r, Stroke::new(z.max(0.7), trim.gamma_multiply(0.54))));
            }
            rose(at, board * 0.78, trim.gamma_multiply(0.29), |s| {
                pen.add(s);
            });
            for n in 0..32 {
                let v = Vec2::angled(TAU * n as f32 / 32.0) * board;
                pen.circle_filled(at + v * 0.94, 1.8 * z, trim);
                if n % 4 == 0 {
                    pen.line_segment([at + v * 0.76, at + v * 0.9], Stroke::new(1.5 * z, trim));
                }
            }
        }
        self.fire(self.screen(group.hearth()), z);
        if z < 0.2 {
            return;
        }
        // Folded pennant on the far edge of the table.
        let mid = at - Vec2::Y * radius.y;
        let w = (radius.x * 1.65).min(250.0 * z.clamp(0.68, 1.25));
        let h = (32.0 * z).clamp(19.0, 41.0);
        let r = Rect::from_center_size(mid, vec2(w, h));
        let sigil = [p.dot_danger, p.dot_running, p.dot_success, p.dot_rate_limit]
            [self.map.seats[group.members[0]].chapter % 4];
        let cloth = p.surface1.lerp_to_gamma(sigil, if p.dark { 0.27 } else { 0.13 });
        for sign in [-1.0, 1.0] {
            let a = mid + Vec2::X * sign * w * 0.5;
            let x = Vec2::X * sign * h;
            let y = Vec2::Y * h;
            pen.add(polygon(
                [a - y * 0.3, a + x * 0.68 - y * 0.3, a + x * 0.42 + y * 0.2, a - x * 0.18 + y * 0.68],
                rim,
            ));
            pen.add(polygon([a - x * 0.18 + y * 0.68, a + x * 0.42 + y * 0.2, a + x * 0.68 + y * 0.68], rim));
        }
        pen.rect_filled(r, 2, cloth);
        outline(pen, r, 2, 1.2, trim);
        for a in [r.left_center() + Vec2::X * 9.0, r.right_center() - Vec2::X * 9.0] {
            rose(a, Vec2::splat(5.0), trim, |s| {
                pen.add(s);
            });
        }
        center(pen, r.shrink2(vec2(18.0, 0.0)), &group.name, (16.0 * z).clamp(11.0, 19.0), p.foreground);
    }

    fn fire(&self, at: Pos2, z: f32) {
        let (pen, p, t) = (self.paint, self.p, self.clock.phase);
        let pulse = (t * 7.0 + at.x * 0.01).sin() + (t * 13.0).cos() * 0.42;
        let light = p.dot_warning.lerp_to_gamma(if p.dark { p.foreground } else { p.surface0 }, 0.7);
        pen.add(glow(at, Vec2::splat((114.0 + 7.0 * pulse) * z), p.dot_warning.gamma_multiply(0.55)));
        pen.add(glow(at, Vec2::splat(54.0 * z), light.gamma_multiply(0.7)));
        let metal = if p.dark { p.surface0 } else { p.foreground };
        let point = |x, y| at + vec2(x, y) * z;
        pen.add(Shape::ellipse_filled(point(0.0, 24.0), vec2(35.0, 8.0) * z, metal.gamma_multiply(0.32)));
        for x in [-1.0, 1.0] {
            pen.line_segment([point(x * 9.0, 12.0), point(x * 18.0, 25.0)], Stroke::new(5.0 * z, metal));
        }
        pen.add(polygon([point(-29.0, 3.0), point(29.0, 3.0), point(15.0, 19.0), point(-15.0, 19.0)], metal));
        pen.add(Shape::ellipse_filled(point(0.0, 3.0), vec2(29.0, 6.0) * z, p.dot_warning));
        for (x, h, color) in [
            (-13.0, 22.0, p.dot_danger),
            (13.0, 20.0, p.dot_danger),
            (0.0, 41.0, p.dot_warning),
            (-5.0, 24.0, light),
            (6.0, 15.0, light),
        ] {
            let tip = point(x + 5.0 * pulse, -h - 3.0 * pulse);
            pen.add(polygon(
                [point(x - 9.0, 1.0), point(x - 9.0, -9.0), tip, point(x + 9.0, -10.0), point(x + 8.0, 2.0)],
                color,
            ));
        }
        pen.line_segment([point(-25.0, 9.0), point(25.0, 9.0)], Stroke::new(2.0 * z, gold(p)));
        if z > 0.32 {
            for i in 0..12 {
                let f = (t / PI + chance(i)).fract();
                let x = 33.0 * (chance(i + 32) - 0.5) + (t * 3.0 + i as f32).sin() * 9.0;
                pen.circle_filled(point(x, -9.0 - 61.0 * f), 1.8 * z, light.gamma_multiply(1.0 - f));
            }
        }
    }

    fn ends(&self, from: Option<usize>, to: usize) -> (Pos2, Pos2) {
        let seat = &self.map.seats[to];
        let origin = from.map_or_else(|| self.map.chapters[seat.chapter].hearth(), |i| self.map.seats[i].at);
        (self.screen(origin), self.screen(seat.at))
    }

    fn route(&self, link: &Link, focus: Option<usize>) {
        let now = self.clock.now();
        let count = link.count_at(now);
        if count == 0
            || self.g.bodies[link.to].created > now
            || link.from.is_some_and(|i| self.g.bodies[i].created > now)
        {
            return;
        }
        let started = link.kind == LinkKind::Started;
        let focused = focus.is_some_and(|i| link.from == Some(i) || link.to == i);
        let moving = self.clock.progress(link.times[count - 1]).is_some();
        if !started && !focused && !moving {
            return;
        }
        let (a, b) = self.ends(link.from, link.to);
        let color = if started { gold(self.p) } else { self.p.dot_running };
        let pen = self.paint;
        let points = (0..=24).map(|n| arc(a, b, n as f32 / 24.0)).collect::<Vec<_>>();
        if focused || moving {
            pen.add(Shape::line(points.clone(), Stroke::new(6.0, color.gamma_multiply(0.16))));
        }
        let alpha = if focused || moving { 0.96 } else { 0.76 };
        pen.add(Shape::line(points, Stroke::new(if started { 1.65 } else { 1.25 }, color.gamma_multiply(alpha))));
        if self.camera.zoom > 0.28 {
            let mid = arc(a, b, 0.5);
            let d = (b - a).normalized() * 5.0;
            pen.add(polygon([mid + d * 1.6, mid - d + d.rot90(), mid - d - d.rot90()], color));
        }
        if !moving || !self.clock.motion {
            return;
        }
        // Batch same-second reports and bound a burst to its three latest seals.
        if !started && !self.clock.past && self.g.flights.iter().any(|f| f.from == link.from && f.to == link.to) {
            return;
        }
        let mut end = count;
        for _ in 0..3 {
            if end == 0 {
                break;
            }
            let stamp = link.times[end - 1];
            let Some(t) = self.clock.progress(stamp) else { break };
            self.dispatch(link.from, link.to, link.kind, t);
            end = link.times[..end].partition_point(|&time| time < stamp);
        }
    }

    fn dispatch(&self, from: Option<usize>, to: usize, kind: LinkKind, way: f32) {
        let (a, b) = self.ends(from, to);
        let pen = self.paint;
        let p = self.p;
        let pos = arc(a, b, way);
        let z = self.camera.zoom.clamp(0.58, 1.35);
        let flag = kind == LinkKind::Started;
        let tint = if flag { gold(p) } else { p.dot_running };
        pen.add(glow(pos, Vec2::splat(26.0 * z), tint.gamma_multiply(0.78)));
        for k in 1..=6 {
            let f = k as f32 / 7.0;
            pen.circle_filled(arc(a, b, (way - f * 0.18).max(0.0)), 3.0 * (1.0 - f) * z, tint.gamma_multiply(1.0 - f));
        }
        let at = |x, y| pos + vec2(x, y) * z;
        if flag {
            pen.line_segment([at(-6.0, 9.0), at(-6.0, -16.0)], Stroke::new(2.0, tint));
            pen.add(polygon([at(-5.0, -15.0), at(13.0, -11.0), at(-5.0, -2.0)], p.dot_danger));
            pen.circle_filled(at(-6.0, -16.0), 3.0 * z, tint);
        } else {
            let r = Rect::from_center_size(pos, vec2(19.0, 13.0) * z);
            let paper = if p.dark { p.foreground } else { p.surface0 };
            pen.rect_filled(r, 2, paper);
            outline(pen, r, 2, 1.0, p.status_warning);
            pen.add(Shape::line(vec![r.left_top(), pos, r.right_top()], Stroke::new(1.0, p.status_warning)));
            pen.circle_filled(pos, 2.8 * z, p.dot_danger);
        }
    }

    fn hero(&self, i: usize, selected: bool, hover: bool) {
        let (p, pen, z) = (self.p, self.paint, self.camera.zoom);
        let b = &self.g.bodies[i];
        let seat = &self.map.seats[i];
        let at = self.screen(seat.at);
        let retired = self.clock.retired(seat);
        let waiting = !retired && !self.clock.past && b.status == AgentStatus::NeedsInput;
        let (status, _, active) = self.clock.status(seat, b, p);
        let trim = if selected || hover {
            p.foreground
        } else if retired {
            p.foreground_muted
        } else {
            gold(p)
        };
        let phase = self.clock.phase + chance(b.seed) * TAU;
        let wave = (phase * 2.0).sin();
        if z < 0.33 {
            let size = (27.0 * z).max(3.0);
            pen.circle_filled(at, size, p.surface0);
            pen.circle_filled(at, size * 0.72, status);
            if selected || hover || waiting {
                pen.circle_stroke(at, size + 2.0, Stroke::new(1.5, trim));
            }
            return;
        }
        if self.clock.motion
            && let Some(t) = self.clock.progress(b.created)
        {
            let glow_color = p.dot_warning.gamma_multiply(1.0 - t);
            pen.add(glow(at, Vec2::splat(100.0 * z), glow_color));
            pen.circle_stroke(at, (33.0 + 40.0 * t) * z, Stroke::new(3.0 * z, glow_color));
        }
        if active || waiting || hover || selected {
            let tint = if hover || selected { trim } else { status };
            pen.add(glow(at, Vec2::splat((73.0 + 4.0 * wave) * z), tint.gamma_multiply(0.7)));
            pen.circle_stroke(at, 41.0 * z, Stroke::new(1.6 * z, tint));
            if active {
                for k in 0..6 {
                    let dir = Vec2::angled(phase + k as f32 * TAU / 6.0);
                    let c = at + dir * 42.0 * z;
                    let d = dir * 4.2 * z;
                    pen.add(polygon([c + d, c + d.rot90(), c - d, c - d.rot90()], tint));
                }
            }
        }
        pen.circle_filled(at, 37.0 * z, p.surface0);
        pen.circle_stroke(at, 36.0 * z, Stroke::new(2.5 * z, trim));
        let dye = [p.dot_running, p.dot_rate_limit, p.dot_success, p.dot_danger, p.dot_warning][b.seed as usize % 5];
        let dye = if retired { p.foreground_muted } else { dye };
        let shift = if retired {
            5.0
        } else if active {
            -2.0 + 2.4 * wave
        } else {
            1.5 + wave
        };
        portrait(pen, p, at + Vec2::Y * shift * z, z, b.seed, dye, retired);
        let mark = at + vec2(30.0, -24.0) * z;
        if waiting {
            pen.add(glow(mark, Vec2::splat((28.0 + wave * 4.0) * z), p.dot_warning));
            pen.circle_filled(mark, 13.0 * z, p.surface0);
            pen.circle_stroke(mark, 13.0 * z, Stroke::new(1.7, p.dot_warning));
            paint_cached_text(pen, mark, Align2::CENTER_CENTER, "!", ui_font(Weight::Bold, 20.0 * z), gold(p));
        } else {
            pen.circle_filled(mark, 7.0 * z, p.surface0);
            pen.circle_filled(mark, 4.5 * z, status);
        }
        let panel = p.surface0.lerp_to_gamma(p.status_warning, 0.08);
        let alpha = if retired { p.foreground_muted } else { p.foreground };
        let label = Rect::from_center_size(at + vec2(0.0, 44.0) * z, vec2(136.0 * z, (25.0 * z).max(14.0)));
        pen.rect_filled(label, 3, panel);
        outline(pen, label, 3, if selected { 2.0 } else { 1.0 }, trim);
        center(pen, label.shrink(4.0 * z), &b.title, (14.0 * z).clamp(10.5, 20.0), alpha);
        if z < 0.52 {
            return;
        }
        if !self.clock.past
            && !retired
            && let Some(context) = b.context
        {
            let bar = Rect::from_center_size(at + vec2(0.0, 57.0) * z, vec2(95.0, 5.0) * z);
            pen.rect_filled(bar.expand(1.0), 1, panel);
            pen.rect_filled(bar, 1, p.surface4);
            let tint = if context > 0.85 { p.dot_danger } else { p.dot_success };
            pen.rect_filled(bar.with_max_x(bar.left() + bar.width() * context.clamp(0.0, 1.0)), 1, tint);
        }
        if let Some(n) = self.clock.entries(b) {
            // Each doubling of history earns a level. The inspector gives the exact count.
            let level = format!("Lv {}", n.max(1).ilog2() + 1);
            let badge = Rect::from_center_size(at + vec2(-32.0, 21.0) * z, vec2(43.0, 17.0) * z);
            pen.rect_filled(badge, 3, panel);
            outline(pen, badge, 3, 1.0, trim);
            center(pen, badge, &level, (11.0 * z).clamp(9.0, 15.0), alpha);
        }
        if z >= 0.69 && seat.parent.is_some_and(|j| self.g.bodies[j].created <= self.clock.now()) {
            let size = (11.5 * z).clamp(10.0, 15.0);
            let title = truncated_galley(pen, &seat.lineage, ui_font(Weight::Medium, size), p.foreground, 126.0 * z);
            let line = Rect::from_center_size(at + vec2(0.0, 69.0) * z, title.size());
            pen.rect_filled(line.expand2(vec2(5.0, 1.0)), 3, panel.gamma_multiply(0.91));
            pen.galley(line.min.round(), title, p.foreground);
        }
    }

    fn summary(&self, i: usize) -> String {
        let b = &self.g.bodies[i];
        let seat = &self.map.seats[i];
        let (_, state, _) = self.clock.status(seat, b, self.p);
        let entries = self
            .clock
            .entries(b)
            .map_or_else(|| "Reading history".into(), |n| format!("{} entries", grouped(n as usize)));
        let messages = seat
            .incoming
            .iter()
            .chain(&seat.outgoing)
            .map(|&n| &self.g.links[n])
            .filter(|l| l.kind == LinkKind::Wrote)
            .map(|l| l.count_at(self.clock.now()))
            .sum::<usize>();
        let context = b
            .context
            .filter(|_| !self.clock.past && !self.clock.retired(seat))
            .map_or(String::new(), |n| format!(" · {:.0}% context", n * 100.0));
        format!(
            "{state} · {entries} · {}{context} · {}",
            plural(messages, "message"),
            self.map.chapters[seat.chapter].name
        )
    }

    fn callout(&self, i: usize) {
        let pen = self.paint;
        let seat = &self.map.seats[i];
        let at = self.screen(seat.at);
        let room = self.field.shrink(7.0);
        let size = vec2(room.width().clamp(1.0, 374.0), 60.0);
        let y = at.y - 52.0 * self.camera.zoom - size.y;
        let y = if y < room.top() { at.y + 80.0 * self.camera.zoom } else { y };
        let pos = pos2(
            (at.x - size.x * 0.5).min(room.right() - size.x).max(room.left()),
            y.min(room.bottom() - size.y).max(room.top()),
        );
        let r = Rect::from_min_size(pos, size);
        pen.rect_filled(r, 6, self.p.surface1);
        outline(pen, r, 6, 1.0, gold(self.p));
        let r = r.shrink2(vec2(10.0, 6.0));
        text(pen, half(r, false), &self.g.bodies[i].title, 14.0, self.p.foreground);
        detail(pen, half(r, true), &self.summary(i), self.p.foreground_muted);
    }
}

// Small heraldic busts. The silhouette and livery use different parts of
// the identity seed so family members remain distinguishable without text.
fn portrait(pen: &Painter, p: Palette, at: Pos2, z: f32, seed: u32, dye: Color32, retired: bool) {
    let shade = if p.dark { p.surface0 } else { p.foreground };
    let shine = if p.dark { p.foreground } else { p.surface0 };
    let light = dye.lerp_to_gamma(shine, 0.48);
    let fold = dye.lerp_to_gamma(shade, 0.53);
    let gilt = if retired { light } else { p.dot_warning.lerp_to_gamma(shine, 0.58) };
    let point = |(x, y)| at + vec2(x, y) * z;
    let facet = |color, points: &[(f32, f32)]| {
        pen.add(polygon(points.iter().copied().map(point).collect::<Vec<_>>(), color));
    };
    let class = seed.rotate_left(13) % 4;
    for sign in [-1.0, 1.0] {
        let x = sign;
        facet(fold, &[(0.0, 4.0), (20.0 * x, 8.0), (27.0 * x, 22.0), (12.0 * x, 31.0), (0.0, 30.0)]);
        facet(dye, &[(11.0 * x, 5.0), (23.0 * x, 9.0), (28.0 * x, 19.0), (14.0 * x, 15.0)]);
        facet(light, &[(12.0 * x, 5.0), (22.0 * x, 8.0), (27.0 * x, 14.0)]);
        facet(gilt, &[(0.0, 20.0), (16.0 * x, 11.0), (0.0, 25.0)]);
    }
    let mask = [(0.0, -28.0), (17.0, -19.0), (20.0, 4.0), (0.0, 17.0), (-20.0, 4.0), (-17.0, -19.0)];
    facet(dye, &mask);
    facet(fold, &[(0.0, -28.0), (17.0, -19.0), (20.0, 4.0), (0.0, 17.0)]);
    facet(shade, &[(-16.0, -10.0), (16.0, -10.0), (13.0, 6.0), (0.0, 13.0), (-13.0, 6.0)]);
    for x in [-1.0, 1.0] {
        let y = if retired { -1.0 } else { -4.0 };
        facet(gilt, &[(3.0 * x, -2.0), (12.0 * x, y), (10.0 * x, 0.0), (5.0 * x, 1.0)]);
    }
    match class {
        0 | 1 => {
            // Plumed helm or winged sallet.
            if class == 0 {
                facet(dye, &[(-6.0, -24.0), (-5.0, -38.0), (9.0, -45.0), (21.0, -38.0), (4.0, -24.0)]);
                facet(light, &[(-5.0, -38.0), (10.0, -45.0), (19.0, -40.0), (4.0, -39.0)]);
            }
            for x in [-1.0, 1.0] {
                let steel = if x < 0.0 { light } else { dye };
                if class == 1 {
                    facet(gilt, &[(12.0 * x, -9.0), (30.0 * x, -33.0), (25.0 * x, -13.0), (14.0 * x, -4.0)]);
                }
                facet(steel, &[(0.0, -27.0), (17.0 * x, -19.0), (19.0 * x, -9.0), (0.0, -5.0)]);
                facet(steel, &[(0.0, 2.0), (17.0 * x, -2.0), (14.0 * x, 10.0), (0.0, 18.0)]);
                for k in [5.0, 9.0] {
                    pen.line_segment([point((k * x, 4.0)), point((k * x, 10.0))], Stroke::new(1.6 * z, fold));
                }
            }
            facet(gilt, &[(-3.0, -24.0), (3.0, -24.0), (0.0, 6.0)]);
        }
        2 => {
            // Bent wizard hat and split beard.
            facet(dye, &[(-19.0, -11.0), (-5.0, -36.0), (10.0, -38.0), (19.0, -11.0)]);
            facet(light, &[(-5.0, -36.0), (10.0, -38.0), (23.0, -29.0), (6.0, -33.0)]);
            facet(fold, &[(-28.0, -8.0), (-13.0, -17.0), (15.0, -17.0), (28.0, -8.0)]);
            facet(gilt, &[(-28.0, -8.0), (28.0, -8.0), (0.0, -6.0)]);
            facet(light, &[(-15.0, 2.0), (14.0, 4.0), (-3.0, 23.0)]);
            facet(shine, &[(-12.0, 3.0), (0.0, 3.0), (-3.0, 19.0)]);
        }
        _ => {
            // Deep cowl with a peaked hood and scarf.
            facet(light, &[(-21.0, 2.0), (-18.0, -18.0), (0.0, -33.0), (0.0, -20.0)]);
            facet(dye, &[(0.0, -33.0), (18.0, -18.0), (21.0, 2.0), (0.0, -20.0)]);
            facet(dye, &[(-17.0, 2.0), (17.0, 5.0), (6.0, 16.0), (-10.0, 13.0)]);
            facet(light, &[(-17.0, 2.0), (17.0, 5.0), (0.0, 8.0)]);
        }
    }
    facet(gilt, &[(0.0, 18.0), (4.0, 22.0), (0.0, 27.0), (-4.0, 22.0)]);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_graph::{HistoryRead, Speaker, Talk};
    use crate::config::AppConfig;
    use crate::protocol::{AgentSnapshot, AgentUsage};
    use crate::state::{ActiveView, AgentEntry};
    use egui::Event;

    const FIRST: i64 = 1_767_225_600;
    const SIZE: Vec2 = vec2(1240.0, 760.0);

    struct Party {
        ctx: egui::Context,
        state: AppState,
        time: f64,
    }

    fn label(out: &egui::FullOutput, name: &str) -> Option<Pos2> {
        out.shapes.iter().find_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.text() == name => Some(t.pos + t.galley.size() * 0.5),
            _ => None,
        })
    }

    fn button(pos: Pos2, pressed: bool) -> Event {
        Event::PointerButton { pos, pressed, button: PointerButton::Primary, modifiers: Modifiers::NONE }
    }

    impl Party {
        fn new(theme: ThemeKind) -> Self {
            let ctx = egui::Context::default();
            egui_extras::install_image_loaders(&ctx);
            fastframe_icons::install::<Icon>(&ctx);
            let rendering = fastframe_text::detect();
            let mut fonts = fastframe_fonts::FontSetup::default()
                .primary(fastframe_fonts::Primary::Inter)
                .system_fallbacks(false)
                .definitions();
            rendering.apply_to(&mut fonts);
            ctx.set_fonts(fonts);
            crate::theme::apply_theme(&ctx, theme, &rendering);
            let mut state =
                AppState::new("ws://127.0.0.1:1/ws".into(), None, theme, rendering, None, AppConfig::default());
            state.config.agent_graph_mode = GraphMode::Guild;
            state.open_view(ActiveView::AgentGraph);
            let iso = |n| jiff::Timestamp::from_second(FIRST + n).unwrap().to_string();
            for (k, name) in ["Sable", "Finch", "Moss", "Hawthorn", "Flint", "Cinder", "Wren"].iter().enumerate() {
                let n = k as i64;
                let parent = match k {
                    1 | 2 | 3 => Some("Sable"),
                    5 => Some("Flint"),
                    _ => None,
                };
                let snapshot = AgentSnapshot {
                    id: name.to_string(),
                    title: Some(name.to_string()),
                    cwd: "/work/atlas".into(),
                    workspace_id: Some(if k < 4 { "Northwatch" } else { "Ember Vale" }.into()),
                    created_at: Some(iso(n * 10)),
                    updated_at: Some(iso(150)),
                    archived_at: (k == 6).then(|| iso(170)),
                    status: if k == 0 || k == 5 { "running" } else { "idle" }.into(),
                    last_usage: Some(AgentUsage {
                        context_window_used_tokens: Some(24 + k as u64 * 13),
                        context_window_max_tokens: Some(100),
                        ..Default::default()
                    }),
                    pending_permissions: (k == 1).then(|| vec![Default::default()]),
                    labels: parent.map(|id| [("paseo.parent-agent-id".to_owned(), id.to_owned())].into()),
                    ..Default::default()
                };
                let entry = AgentEntry::from_snapshot(snapshot, None);
                if k == 6 {
                    state.graph.add_archived([entry]);
                } else {
                    state.agents.insert(name.to_string(), entry);
                }
                let talks = match k {
                    1 => vec![Talk { from: Speaker::You, at: FIRST + 99, text: "Deploy".into() }],
                    4 => vec![Talk { from: Speaker::Agent("Sable".into()), at: FIRST + 100, text: "Ready".into() }],
                    _ => Vec::new(),
                };
                let read = HistoryRead {
                    entries: 200 + k as u64 * 151,
                    growth: vec![(FIRST + 92, 8)],
                    talks,
                    ..Default::default()
                };
                state.graph.learn(name.to_string(), Some(read));
            }
            state.graph.sync_when_due(&state.agents, |_| state.palette.accent);
            state.graph.galaxy.measure_activity(FIRST + 300);
            Self { ctx, state, time: 0.0 }
        }

        fn frame(&mut self, events: Vec<Event>) -> egui::FullOutput {
            let mut out = self.render(events);
            out.textures_delta.clear();
            out
        }

        fn render(&mut self, events: Vec<Event>) -> egui::FullOutput {
            self.time += 0.03;
            motion::tick(self.time, true);
            let input = egui::RawInput {
                time: Some(self.time),
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, SIZE)),
                events,
                ..Default::default()
            };
            self.ctx.run_ui(input, |ui| show_agent_graph(ui, &mut self.state))
        }

        fn click(&mut self, at: Pos2) {
            self.frame(vec![Event::PointerMoved(at)]);
            self.frame(vec![button(at, true)]);
            self.frame(vec![button(at, false)]);
        }
    }

    #[test]
    fn seeking_hides_future_heroes_lineage_and_live_badges() {
        let mut party = Party::new(ThemeKind::HexuDark);
        party.state.graph.view.selected = Some("Finch".into());
        let live = party.frame(vec![]);
        assert!(label(&live, "!").is_some() && label(&live, "Open agent").is_some());
        assert!(label(&live, "From Sable").is_some());
        let layout = &party.state.graph.view.roster.guild.map;
        assert_eq!(layout.chapters.len(), 2);
        let version = layout.version;
        let seat = layout.seats[party.state.graph.galaxy.find("Finch").unwrap()].at;
        for (second, visible) in [(9, false), (10, true), (156, true), (3, false)] {
            party.state.graph.view.time = Some((FIRST + second) as f64);
            let out = party.frame(vec![]);
            assert_eq!(label(&out, "From Sable").is_some(), visible);
            assert_eq!(label(&out, "Open agent").is_some(), visible);
            assert_eq!(label(&out, "Finch").is_some(), visible);
            assert!(label(&out, "!").is_none());
            assert_eq!(party.state.graph.view.roster.guild.map.version, version);
            assert_eq!(
                party.state.graph.view.roster.guild.map.seats[party.state.graph.galaxy.find("Finch").unwrap()].at,
                seat
            );
        }
        let map = &party.state.graph.view.roster.guild.map;
        let retired = &map.seats[party.state.graph.galaxy.find("Wren").unwrap()];
        assert_eq!(retired.retire, Some(FIRST + 170));
        let mut clock = Clock { time: (FIRST + 169) as f64, past: true, trip: 10.0, phase: 0.0, motion: true };
        assert!(!clock.retired(retired));
        clock.time += 1.0;
        assert!(clock.retired(retired));
    }

    #[test]
    fn couriers_follow_fractional_history_in_both_directions() {
        let (a, b) = (pos2(-10.0, 40.0), pos2(90.0, 40.0));
        let mut clock = Clock { time: 0.0, past: true, trip: 2.0, phase: 0.0, motion: true };
        for (t, want) in [(9.9, None), (10.0, Some(0.0)), (10.5, Some(0.25)), (12.0, None), (11.0, Some(0.5))] {
            clock.time = t;
            assert_eq!(clock.progress(10), want);
        }
        assert_eq!((arc(a, b, 0.0), arc(a, b, 1.0)), (a, b));
        let mid = arc(a, b, clock.progress(10).unwrap());
        assert_eq!(mid.x, 40.0);
        assert!((mid.y - a.y).abs() > 20.0);
        assert_ne!(mid, arc(b, a, 0.5));
    }

    #[test]
    fn the_seal_tracks_the_message_and_vanishes_on_rewind() {
        let mut party = Party::new(ThemeKind::HexuDark);
        party.state.graph.view.time = Some((FIRST + 105) as f64);
        let out = party.frame(vec![]);
        let graph = &party.state.graph;
        let hall = &graph.view.roster.guild;
        let field = hall.paper.as_ref().unwrap().rect;
        let camera = Camera2d::fit(field, hall.map.extent);
        let point = |name| camera.screen(field, hall.map.seats[graph.galaxy.find(name).unwrap()].at);
        let mid = arc(point("Sable"), point("Flint"), 0.5);
        let wax = party.state.palette.dot_danger;
        let sealed = |frame: &egui::FullOutput| {
            frame
                .shapes
                .iter()
                .any(|s| matches!(&s.shape, Shape::Circle(c) if c.fill == wax && c.center.distance(mid) < 0.1))
        };
        assert!(sealed(&out));
        assert!(sealed(&party.frame(vec![])));
        party.state.graph.view.time = Some((FIRST + 99) as f64);
        assert!(!sealed(&party.frame(vec![])));
        party.state.graph.view.time = Some((FIRST + 105) as f64);
        assert!(sealed(&party.frame(vec![])));
    }

    #[test]
    fn crowded_tables_keep_seats_separate_and_cull_outside_the_camera() {
        let mut map = Map::default();
        for size in [1, 2, 3, 6, 7, 18, 19, 43, 150] {
            let first = map.seats.len();
            map.seats.resize_with(first + size, Seat::default);
            map.chapters.push(Chapter {
                name: format!("Table {size}"),
                center: Pos2::ZERO,
                radius: Vec2::ZERO,
                first: 0,
                members: (first..first + size).collect(),
            });
        }
        map.arrange();
        for (i, seat) in map.seats.iter().enumerate() {
            for other in &map.seats[..i] {
                assert!(seat.at.distance(other.at) > 110.0);
            }
        }
        let mut party = Party::new(ThemeKind::HexuDark);
        party.frame(vec![]);
        let graph = &party.state.graph;
        let map = &graph.view.roster.guild.map;
        let i = graph.galaxy.find("Finch").unwrap();
        let vicinity = Rect::from_center_size(map.seats[i].at, Vec2::splat(128.0));
        let mut visible = Vec::new();
        map.visible(vicinity, &graph.galaxy, FIRST + 10, &mut visible);
        assert_eq!(visible, [i]);
        map.visible(vicinity, &graph.galaxy, FIRST + 9, &mut visible);
        assert!(visible.is_empty());
    }

    #[test]
    fn timeline_buttons_speed_pause_scrub_and_return_live() {
        let mut party = Party::new(ThemeKind::Light);
        let initial = party.frame(vec![]);
        assert!(label(&initial, "Live").is_some());
        party.click(label(&initial, "1×").unwrap());
        assert_eq!(party.state.graph.view.roster.guild.speed, 1);
        let play = pos2(SIZE.x * 0.5 - 360.0 + 24.0, SIZE.y - MARGIN - BAR_HEIGHT * 0.5);
        party.click(play);
        assert!(party.state.graph.view.playing);
        let before = party.state.graph.view.time.unwrap();
        party.frame(vec![]);
        let after = party.state.graph.view.time.unwrap();
        assert!((after - before - 0.03 * 2.0 * 10.0 / 0.35).abs() < 0.001);
        party.click(play);
        let paused = party.state.graph.view.time;
        party.frame(vec![]);
        assert!(!party.state.graph.view.playing && party.state.graph.view.time == paused);
        party.click(play + Vec2::X * (24.0 + 284.0));
        assert_eq!(party.state.graph.view.time, Some((FIRST + 150) as f64));
        party.click(pos2(SIZE.x * 0.5 + 312.0, play.y));
        assert_eq!(party.state.graph.view.time, None);
    }

    #[test]
    fn pointer_anchor_pan_and_double_click_open_the_projected_hero() {
        let mut party = Party::new(ThemeKind::HexuDark);
        let live = party.frame(vec![]);
        let field = party.state.graph.view.roster.guild.paper.as_ref().unwrap().rect;
        let start = field.min + Vec2::splat(45.0);
        let end = start + vec2(84.0, 32.0);
        party.frame(vec![Event::PointerMoved(start)]);
        party.frame(vec![button(start, true)]);
        party.frame(vec![Event::PointerMoved(end)]);
        let moved = party.frame(vec![button(end, false)]);
        let delta = label(&moved, "Moss").unwrap() - label(&live, "Moss").unwrap();
        assert!((delta - (end - start)).length() < 2.0, "{delta:?}");
        let mut camera = party.state.graph.view.roster.guild.camera.unwrap();
        let anchor = camera.world(field, end);
        camera.zoom_at(field, end, 1.25);
        assert!((camera.screen(field, anchor) - end).length() < 0.001);
        party.state.graph.view.roster.guild.camera = Some(camera);
        let at = label(&party.frame(vec![]), "Moss").unwrap();
        party.click(at);
        assert_eq!(party.state.graph.view.selected.as_deref(), Some("Moss"));
        party.click(at);
        assert_eq!(party.state.active_view, ActiveView::Conversation);
        assert_eq!(party.state.selected_agent_id.as_deref(), Some("Moss"));
    }

    #[test]
    fn chart_mesh_reuses_only_matching_geometry_and_theme() {
        let ctx = egui::Context::default();
        let mut slot = None;
        ctx.run_ui(Default::default(), |ui| {
            let pen = ui.painter();
            let dark = Palette::for_theme(ThemeKind::HexuDark);
            let light = Palette::for_theme(ThemeKind::Light);
            let rect = Rect::from_min_size(Pos2::ZERO, SIZE);
            let a = Paper::mesh(&mut slot, pen, rect, dark);
            assert!(Arc::ptr_eq(&a, &Paper::mesh(&mut slot, pen, rect, dark)));
            let b = Paper::mesh(&mut slot, pen, rect, light);
            assert!(!Arc::ptr_eq(&a, &b));
            let c = Paper::mesh(&mut slot, pen, rect.shrink(2.0), light);
            assert!(!Arc::ptr_eq(&b, &c));
            ctx.tessellation_options_mut(|o| o.feathering = !o.feathering);
            assert!(!Arc::ptr_eq(&c, &Paper::mesh(&mut slot, pen, rect.shrink(2.0), light)));
        })
        .textures_delta
        .clear();
    }

    #[test]
    fn guild_renders_and_replays_in_dark_and_light() {
        use crate::ui::shader::offscreen;
        let Some(render) = offscreen::render_state() else { return };
        for (theme, name) in [(ThemeKind::HexuDark, "guild-dark"), (ThemeKind::Light, "guild-light")] {
            let mut party = Party::new(theme);
            let live = party.render(vec![]);
            assert!(label(&live, "Northwatch").is_some() && label(&live, "Ember Vale").is_some());
            let pixels = |party: &Party, out| offscreen::pixels(&party.ctx, &render, out, SIZE, Default::default());
            let live = pixels(&party, live);
            party.state.graph.view.time = Some((FIRST + 105) as f64);
            let past = party.render(vec![]);
            let replay = pixels(&party, past);
            let (_, changed) = offscreen::compare(name, &live, &replay, SIZE);
            assert!(changed > 5000);
        }
    }
}
