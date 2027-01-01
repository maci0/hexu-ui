//! A colony of agent families. The layout stays put as the playhead moves.
//! Only the shared graph clock determines which events can be seen.
use super::*;
use std::collections::{HashMap, HashSet};

const ROOT_3: f32 = 1.732_050_8;
const SPEEDS: [(f64, &str); 5] = [(1.0, "1×"), (2.0, "2×"), (4.0, "4×"), (0.25, "¼×"), (0.5, "½×")];
const FLIGHTS: usize = 80;

#[derive(Default)]
pub(super) struct Hive {
    comb: Comb,
    lattice: Option<(Lattice, Arc<Mesh>)>,
    camera: Option<Camera2d>,
    speed: usize,
}

/// Axial coordinates on a grid of point-up hexagons with unit circumradius.
#[derive(Clone, Copy, Debug, Default, Hash, Eq, PartialEq)]
struct Hex(i32, i32);

impl Hex {
    fn center(self) -> Vec2 {
        vec2(ROOT_3 * (self.0 as f32 + self.1 as f32 * 0.5), 1.5 * self.1 as f32)
    }

    fn contains(offset: Vec2, radius: f32) -> bool {
        let p = offset.abs();
        p.x <= radius * ROOT_3 * 0.5 && p.y + p.x / ROOT_3 <= radius
    }
}

/// Each parent keeps its own cursor so hundreds of siblings only walk each ring once.
#[derive(Default)]
struct Spiral {
    next: Hex,
    side: usize,
    step: i32,
    ring: i32,
}

impl Spiral {
    fn take(&mut self, origin: Hex, used: &mut HashSet<Hex, widgets::FxBuildHasher>) -> Hex {
        const DIR: [Hex; 6] = [Hex(-1, 1), Hex(-1, 0), Hex(0, -1), Hex(1, -1), Hex(1, 0), Hex(0, 1)];
        loop {
            let here = Hex(origin.0 + self.next.0, origin.1 + self.next.1);
            if self.ring == 0 || self.side == 6 {
                self.ring += 1;
                self.next = Hex(self.ring, 0);
                self.side = 0;
            } else {
                self.next.0 += DIR[self.side].0;
                self.next.1 += DIR[self.side].1;
                self.step += 1;
                if self.step == self.ring {
                    self.side += 1;
                    self.step = 0;
                }
            }
            if used.insert(here) {
                return here;
            }
        }
    }
}

#[derive(Default)]
struct Cell {
    hex: Hex,
    parent: Option<usize>,
    archived: Option<i64>,
    location: String,
    lineage: String,
}

/// One layout per roster. The roster version includes graph rebuilds, the project
/// filter, archive visibility, agent snapshots and workspace metadata.
#[derive(Default)]
struct Comb {
    version: Option<u64>,
    #[cfg(test)]
    builds: usize,
    cells: Vec<Cell>,
    routes: Vec<usize>,
    bounds: Option<Rect>,
    filter: Option<usize>,
}

impl Comb {
    fn sync(&mut self, scene: &Scene<'_>, version: u64, order: &[usize], nodes: &[Node]) -> bool {
        if self.version == Some(version) {
            return false;
        }
        let g = &scene.graph.galaxy;
        let changed_project = self.filter != g.only();
        self.filter = g.only();
        self.version = Some(version);
        #[cfg(test)]
        {
            self.builds += 1;
        }
        self.cells.clear();
        self.cells.resize_with(g.bodies.len(), Cell::default);
        self.routes.clear();
        let mut bounds = Rect::NOTHING;
        let mut used = HashSet::with_capacity_and_hasher(order.len(), widgets::FxBuildHasher);
        let mut family = HashMap::<_, Spiral>::new();
        let mut roots = Spiral::default();
        let mut workspaces = HashMap::new();
        for &i in order {
            let b = &g.bodies[i];
            let owner = b.provider_parent.as_ref().unwrap_or(&b.id);
            let snapshot = scene.graph.entry(&scene.state.agents, owner).map(|a| &a.snapshot);
            let ws = snapshot.and_then(|a| a.workspace_id.as_deref());
            let project = &g.systems[b.system].name;
            let location = ws
                .and_then(|id| scene.state.workspaces.get(id))
                .map_or(project.as_str(), |w| w.title.as_deref().unwrap_or(&w.name));
            let parent = nodes[i].parent.filter(|&j| nodes[j].position.is_some());
            let anchor = parent
                .filter(|&j| nodes[j].position < nodes[i].position)
                .or_else(|| ws.and_then(|id| workspaces.get(id).copied()));
            let hex = if let Some(j) = anchor {
                family.entry(j).or_default().take(self.cells[j].hex, &mut used)
            } else {
                roots.take(Hex::default(), &mut used)
            };
            if let Some(id) = ws {
                workspaces.entry(id).or_insert(i);
            }
            bounds.extend_with(hex.center().to_pos2());
            let archived = b.archived.then(|| {
                snapshot
                    .and_then(|s| s.archived_at.as_ref())
                    .and_then(|at| at.parse::<jiff::Timestamp>().ok())
                    .map_or(b.updated, |at| at.as_second())
                    .max(b.created)
            });
            let lineage = parent.map_or_else(String::new, |j| format!("From {}", g.bodies[j].title));
            self.cells[i] = Cell { hex, parent, archived, location: location.to_owned(), lineage };
        }
        self.bounds = bounds.is_finite().then(|| bounds.expand(1.12));
        for (index, link) in g.links.iter().enumerate() {
            if nodes[link.to].position.is_some() && link.from.is_none_or(|j| nodes[j].position.is_some()) {
                self.routes.push(index);
            }
        }
        changed_project
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Camera2d {
    focus: Vec2,
    scale: f32,
}

impl Camera2d {
    fn fit(field: Rect, bounds: Rect) -> Self {
        let ratio = field.size() / bounds.size();
        Self { focus: bounds.center().to_vec2(), scale: ratio.x.min(ratio.y).clamp(1.0, 148.0) }
    }

    fn project(self, field: Rect, pos: Vec2) -> Pos2 {
        field.center() + (pos - self.focus) * self.scale
    }

    fn pan(&mut self, delta: Vec2) {
        self.focus -= delta / self.scale;
    }

    fn zoom(&mut self, field: Rect, cursor: Pos2, factor: f32) {
        let next = (self.scale * factor).clamp(1.0, 270.0);
        self.focus += (cursor - field.center()) * (1.0 / self.scale - 1.0 / next);
        self.scale = next;
    }
}

/// In history one second of animation spans a share of the recorded interval.
/// Birth, capping and flights can be reconstructed even on a backwards seek.
#[derive(Clone, Copy)]
struct Clock {
    now: f64,
    unit: f64,
    past: bool,
    motion: bool,
    phase: f64,
}

impl Clock {
    fn new(scene: &Scene<'_>, motion: bool) -> Self {
        let (first, last) = scene.graph.galaxy.span;
        let view = &scene.graph.view;
        let (now, unit, phase) = if let Some(time) = view.time {
            let unit = ((last - first) as f64 / REPLAY_SECS).max(1.0);
            (time, unit, (time - first as f64) / unit)
        } else {
            (jiff::Timestamp::now().as_microsecond() as f64 * 1e-6, 1.0, view.animation)
        };
        Self { now, unit, past: view.time.is_some(), motion, phase: if motion { phase } else { 0.0 } }
    }

    fn age(self, at: i64) -> f32 {
        ((self.now - at as f64) / self.unit) as f32
    }

    fn growth(self, at: i64) -> f32 {
        if !self.motion {
            return 1.0;
        }
        smooth((self.age(at) / 0.68).clamp(0.0, 1.0))
    }

    fn contains(self, body: &Body) -> bool {
        !self.past || self.now >= body.created as f64
    }

    fn flights(self, link: &Link) -> impl Iterator<Item = f32> + '_ {
        let end = link.count_at(self.now.floor() as i64);
        link.times[..end].iter().rev().take(3).map(move |&at| self.age(at) / 1.55).take_while(|&way| way < 1.0)
    }
}

fn toolbar(scene: &mut Scene<'_>, ui: &mut Ui, header: Rect, stamp: f64, speed: &mut usize) -> (Rect, bool, f32) {
    let p = scene.p;
    let mut fit = false;
    let mut magnify = 1.0;
    let controls = egui::UiBuilder::new()
        .max_rect(header.shrink2(vec2(10.0, 0.0)))
        .layout(egui::Layout::right_to_left(egui::Align::Center));
    let title = ui
        .scope_builder(controls, |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            scene.mode_menu(ui);
            let archive = &mut scene.graph.view.archived;
            let tip = if *archive { "Hide archived agents" } else { "Show archived agents" };
            if IconButton::new(Icon::Archive, tip).active(*archive).show(ui, &p).clicked() {
                *archive = !*archive;
                fit = true;
            }
            scene.show_project_filter(ui, stamp);
            if IconButton::new(Icon::Maximize2, "Fit colony").shortcut("F").show(ui, &p).clicked() {
                fit = true;
            }
            if header.width() > ui_row(490.0) {
                if IconButton::new(Icon::Plus, "Zoom in").show(ui, &p).clicked() {
                    magnify = 1.25;
                }
                if IconButton::new(Icon::Minus, "Zoom out").show(ui, &p).clicked() {
                    magnify = 0.8;
                }
            }
            let rate = TextButton::new(ButtonKind::Secondary, SPEEDS[*speed].1).show(ui, &p);
            if widgets::tooltip(rate, &p, "Change replay speed", None).clicked() {
                *speed = (*speed + 1) % SPEEDS.len();
            }
            ui.available_rect_before_wrap().shrink2(vec2(8.0, 0.0))
        })
        .inner;
    (title, fit, magnify)
}

pub(super) fn show(scene: &mut Scene<'_>, ui: &mut Ui, roster: &mut Roster) -> Option<String> {
    let area = scene.view;
    let stamp = ui.input(|i| i.time);
    let motion = motion::effect(motion::Effect::GraphAndArena);
    let view = &mut scene.graph.view;
    let dt = (stamp - view.drawn).clamp(0.0, 0.1);
    view.drawn = stamp;
    view.rect = area;
    if motion {
        view.animation += dt;
    }

    let p = scene.state.palette;
    let paint = ui.painter().clone();
    paint.rect_filled(area, 0, p.surface0);
    let ground = paint.with_clip_rect(ui.clip_rect().intersect(area.with_min_y(area.top() + ui_row(52.0))));
    let background = ground.add(Shape::Noop);
    let header = area.with_max_y(area.top() + ui_row(52.0));
    let mut field = area.with_min_y(header.bottom());
    let was_past = scene.graph.view.time.is_some();
    let free = !egui::Popup::is_any_open(ui.ctx()) && ui.memory(|m| m.focused().is_none());
    let ctx = ui.ctx().clone();
    let pressed = |key| free && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, key));
    if !scene.graph.galaxy.bodies.is_empty() {
        if pressed(Key::Space) {
            scene.start_replay();
        }
        scene.play(dt * SPEEDS[roster.hive.speed].0);
        // Consume the slider before projecting any cells, including on backwards seeks.
        if area.width() >= 192.0 && area.height() > header.height() + 100.0 {
            field.set_bottom(scene.time_line_rect().top() - 6.0);
            scene.show_time_line(ui);
        }
    }
    scene.p = p;
    ui.visuals_mut().override_text_color = None;
    let (title, reset, mut magnify) = toolbar(scene, ui, header, stamp, &mut roster.hive.speed);
    let mut fit = reset || pressed(Key::F);
    roster.sync(scene.state, scene.graph);
    let hive = &mut roster.hive;
    let comb = &mut hive.comb;
    fit |= comb.sync(scene, roster.version, &roster.order, &roster.nodes);
    let clock = Clock::new(scene, motion);
    let (view, g) = (&mut scene.graph.view, &mut scene.graph.galaxy);
    g.hide_archived = !view.archived;
    // Replay flights are sampled directly from sorted timestamps. Live arrivals
    // use the graph's queue so delayed updates still depart when received.
    if clock.past || was_past || !motion {
        g.flights.clear();
    } else if !g.flights.is_empty() {
        g.advance(dt as f32, None);
    }
    if view.playing || (motion && !clock.past && !roster.order.is_empty()) {
        motion::next_frame(ui.ctx());
    }
    let count = roster.order.iter().filter(|&&i| clock.contains(&g.bodies[i])).count();
    let label = if title.width() > ui_row(175.0) {
        let project = g.only().map_or("Hive", |j| &g.systems[j].name);
        format!("{project}   /   {}", plural(count, "agent"))
    } else {
        "Hive".to_owned()
    };
    if title.width() >= ui_row(40.0) {
        paint_icon(ui, Icon::Hive, title.left_center() + vec2(10.0, 0.0), 20.0, p.dot_warning);
        text(&paint, title.with_min_x(title.left() + 28.0), &label, 16.0, p.foreground);
    }
    paint.hline(header.x_range(), header.bottom(), Stroke::new(1.0, p.border));
    if !field.is_positive() {
        return None;
    }

    let colors = Wax::new(p);
    let bounds = comb.bounds.unwrap_or(Rect::from_center_size(Pos2::ZERO, Vec2::splat(2.5)));
    if fit {
        hive.camera = None;
    }
    let mut camera = hive.camera.unwrap_or_else(|| Camera2d::fit(field, bounds));
    let canvas = ui.interact(field, ui.scope_id().with("comb"), Sense::click_and_drag());
    canvas.widget_info(|| WidgetInfo::labeled(egui::Role::Image, true, format!("Hive, {count} agents")));
    if canvas.dragged() {
        camera.pan(canvas.drag_delta());
        hive.camera = Some(camera);
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
    }
    let pointer = ui
        .input(|i| i.pointer.hover_pos())
        .filter(|at| field.contains(*at) && !view.card.contains(*at) && !egui::Popup::is_any_open(ui.ctx()));
    let mut pivot = field.center();
    if let Some(at) = pointer {
        magnify *= ui.input(|i| i.zoom_delta() * (i.smooth_scroll_delta.y * 0.0024).exp());
        pivot = at;
    }
    if magnify != 1.0 {
        camera.zoom(field, pivot, magnify);
        hive.camera = Some(camera);
    }
    let visible = |i: usize| roster.nodes[i].position.is_some() && clock.contains(&g.bodies[i]);
    let mut selected = view.selected.as_deref().and_then(|id| g.find(id)).filter(|&i| visible(i));
    let mut open = None;
    if !egui::Popup::is_any_open(ui.ctx()) && count > 0 {
        let delta = if let Some(key) = ScrollKey::pending(ui.ctx()) {
            ScrollKey::clear(ui.ctx());
            match key {
                ScrollKey::Line(d) => d as isize,
                ScrollKey::Page(d) => d as isize * 6,
                ScrollKey::End(d) => d as isize * count as isize,
            }
        } else if pressed(Key::ArrowRight) {
            1
        } else if pressed(Key::ArrowLeft) {
            -1
        } else {
            0
        };
        if delta != 0 {
            let mut shown = roster.order.iter().copied().filter(|&i| visible(i));
            let at = shown.clone().position(|i| Some(i) == selected).unwrap_or(0);
            selected = shown.nth(at.saturating_add_signed(delta).min(count - 1));
            if let Some(i) = selected {
                camera.focus = comb.cells[i].hex.center();
                hive.camera = Some(camera);
                view.selected = Some(g.bodies[i].id.clone());
                view.follows = false;
            }
        }
        if pressed(Key::Enter)
            && let Some(i) = selected.filter(|&i| !g.bodies[i].archived)
        {
            open = Some(g.bodies[i].id.clone());
        }
    }

    let lattice = Lattice {
        area: area.with_min_y(field.top()),
        camera,
        amber: colors.amber,
        shade: p.status_warning,
        dark: p.dark,
    };
    ground.set(background, Shape::Mesh(lattice.mesh(&mut hive.lattice)));
    ground.add(pollen(field, clock, colors));
    let pen = paint.with_clip_rect(field.intersect(ui.clip_rect()));
    let world = World { pen: &pen, field, camera, cells: &comb.cells, g, clock, colors };
    if count == 0 {
        let message = if roster.order.is_empty() { "No agents in view" } else { "Waiting for the first agent" };
        center(&pen, field, message, 14.0, p.foreground_muted);
    }
    let hit = world.draw(ui, &canvas, pointer, selected, &roster.order, &comb.routes);
    if let Some((i, activate)) = hit {
        let b = &g.bodies[i];
        if activate && !b.archived {
            open = Some(b.id.clone());
        }
        selected = Some(i);
        view.selected = Some(b.id.clone());
        view.follows = false;
    } else if canvas.clicked() {
        selected = None;
        view.selected = None;
        view.follows = false;
    }
    view.card = Rect::NOTHING;
    if let Some(i) = selected {
        open = world.inspect(ui, view, i).or(open);
    }
    open
}

/// Palette-derived materials. Keep ink dark and wax highlights bright in either theme.
#[derive(Clone, Copy)]
struct Wax {
    p: Palette,
    ink: Color32,
    light: Color32,
    amber: Color32,
    gold: Color32,
    wax: Color32,
}

impl Wax {
    fn new(p: Palette) -> Self {
        let (ink, light) = if p.dark { (p.surface_sidebar, p.foreground) } else { (p.foreground, p.surface0) };
        let amber = p.dot_warning;
        let gold = amber.lerp_to_gamma(light, if p.dark { 0.29 } else { 0.18 });
        let wax = gold.lerp_to_gamma(light, 0.55);
        Self { p, ink, light, amber, gold, wax }
    }
}

fn corners(c: Pos2, r: f32) -> [Pos2; 6] {
    let x = r * ROOT_3 * 0.5;
    [
        c - vec2(0.0, r),
        c + vec2(x, -0.5 * r),
        c + vec2(x, 0.5 * r),
        c + vec2(0.0, r),
        c + vec2(-x, 0.5 * r),
        c + vec2(-x, -0.5 * r),
    ]
}

fn polygon(mesh: &mut Mesh, points: &[Pos2], color: impl Fn(Pos2) -> Color32) {
    let start = mesh.vertices.len() as u32;
    for &pt in points {
        mesh.colored_vertex(pt, color(pt));
    }
    for i in 2..points.len() as u32 {
        mesh.add_triangle(start, start + i - 1, start + i);
    }
}

fn glow(mesh: &mut Mesh, c: Pos2, size: Vec2, tint: Color32) {
    let index = mesh.vertices.len() as u32;
    mesh.colored_vertex(c, tint);
    for n in 0..18 {
        mesh.colored_vertex(c + Vec2::angled(TAU * n as f32 / 18.0) * size, tint.gamma_multiply(0.0));
        mesh.add_triangle(index, index + 1 + n, index + 1 + (n + 1) % 18);
    }
}

// Only the pollen moves when the camera is still. Keep one untextured
// lattice in logical points, independent of font atlas and display scale.
#[derive(Clone, Copy, PartialEq)]
struct Lattice {
    area: Rect,
    camera: Camera2d,
    amber: Color32,
    shade: Color32,
    dark: bool,
}

impl Lattice {
    fn mesh(self, slot: &mut Option<(Self, Arc<Mesh>)>) -> Arc<Mesh> {
        if let Some((key, mesh)) = slot
            && self == *key
        {
            return Arc::clone(mesh);
        }
        let mesh = Arc::new(self.build());
        *slot = Some((self, Arc::clone(&mesh)));
        mesh
    }

    fn build(self) -> Mesh {
        let Self { area, camera, amber, shade, dark } = self;
        let mut mesh = Mesh::default();
        let c = area.center();
        let sun = area.min + area.size() * vec2(0.33, 0.35);
        glow(&mut mesh, sun, area.size() * 0.86, amber.gamma_multiply(if dark { 0.18 } else { 0.14 }));
        glow(&mut mesh, area.max - area.size() * 0.18, area.size() * 0.66, shade.gamma_multiply(0.12));
        let r = (camera.scale * 0.32 + 26.0).max((area.area() / 1150.0).sqrt());
        let (dx, dy) = (r * ROOT_3, r * 1.5);
        let shift = -camera.focus * camera.scale * 0.24;
        let origin = c + vec2(shift.x.rem_euclid(dx), shift.y.rem_euclid(2.0 * dy));
        let rows = (area.height() / (2.0 * dy)).ceil() as i32 + 2;
        let cols = (area.width() / (2.0 * dx)).ceil() as i32 + 2;
        for row in -rows..=rows {
            for col in -cols..=cols {
                let at = origin + vec2(dx * (col as f32 + 0.5 * (row & 1) as f32), dy * row as f32);
                if !area.expand(r).contains(at) {
                    continue;
                }
                let seed = (row - 2 * (shift.y / (2.0 * dy)).floor() as i32)
                    .wrapping_mul(8191)
                    .wrapping_add(col - (shift.x / dx).floor() as i32) as u32;
                let weight = chance(seed);
                let hex = corners(at, r);
                if weight > 0.78 {
                    polygon(&mut mesh, &hex, |_| amber.gamma_multiply((weight - 0.78) * 0.24));
                }
                let line = amber.gamma_multiply(0.046 + weight * 0.09);
                for pair in hex[..4].windows(2) {
                    let normal = (pair[1] - pair[0]).rot90() * (0.5 / r);
                    polygon(
                        &mut mesh,
                        &[pair[0] - normal, pair[1] - normal, pair[1] + normal, pair[0] + normal],
                        |_| line,
                    );
                }
                if weight > 0.86 {
                    mesh.add_colored_rect(Rect::from_center_size(hex[0], Vec2::splat(2.5)), amber.gamma_multiply(0.36));
                }
            }
        }
        mesh
    }
}

fn pollen(area: Rect, clock: Clock, w: Wax) -> Shape {
    let mut mesh = Mesh::default();
    for k in 0..64 {
        let turn = angle(clock.phase, 0.38 + f64::from(chance(k)) * 0.32) + TAU * chance(k + 19);
        let at = area.min + area.size() * vec2(chance(k + 91), chance(k + 221)) + Vec2::angled(turn) * 11.0;
        let size = 0.5 + 1.4 * chance(k + 80);
        let tint = w.gold.gamma_multiply(0.4 + 0.24 * turn.cos());
        if k % 3 == 0 {
            glow(&mut mesh, at, Vec2::splat(size * 5.0), tint.gamma_multiply(0.38));
        }
        polygon(&mut mesh, &corners(at, size), |_| tint);
    }
    Shape::mesh(mesh)
}

struct World<'a> {
    pen: &'a Painter,
    field: Rect,
    camera: Camera2d,
    cells: &'a [Cell],
    g: &'a Galaxy,
    clock: Clock,
    colors: Wax,
}

impl World<'_> {
    fn draw(
        &self,
        ui: &Ui,
        canvas: &egui::Response,
        pointer: Option<Pos2>,
        selected: Option<usize>,
        order: &[usize],
        routes: &[usize],
    ) -> Option<(usize, bool)> {
        let (g, clock, pen, field, colors) = (self.g, self.clock, self.pen, self.field, self.colors);
        let p = colors.p;
        let mut flights = Vec::new();
        for &index in routes {
            let link = &g.links[index];
            if !clock.contains(&g.bodies[link.to]) || link.from.is_some_and(|i| !clock.contains(&g.bodies[i])) {
                continue;
            }
            if link.kind == LinkKind::Started {
                if let (Some(from), Some(&start)) = (link.from, link.times.first())
                    && clock.age(start) >= 0.0
                {
                    self.bridge(from, link.to, start);
                }
            } else if clock.motion && flights.len() < FLIGHTS {
                if !clock.past && g.flights.iter().any(|f| f.from == link.from && f.to == link.to) {
                    continue;
                }
                for way in clock.flights(link).take(FLIGHTS - flights.len()) {
                    flights.push((link.from, link.to, way));
                }
            }
        }
        let mut hit = None;
        let mut activate = false;
        let mut guards = Vec::new();
        let mut distant = Mesh::default();
        if self.camera.scale < ui_row(50.0) {
            let capacity = order.len().min((field.area() / self.camera.scale.powi(2)) as usize);
            distant.reserve_vertices(capacity * 18);
            distant.reserve_triangles(capacity * 12);
        }
        let mut preview = None;
        for &i in order {
            let b = &g.bodies[i];
            if !clock.contains(b) {
                continue;
            }
            let at = self.at(i);
            let radius = self.radius(i);
            if !field.expand(radius + 24.0).contains(at) {
                continue;
            }
            let hot = pointer.is_some_and(|pt| Hex::contains(pt - at, radius));
            let mut focus = false;
            // The inscribed rectangle gives each readable cell a tab stop. The
            // canvas handles the six sloping edges and drag gestures between cells.
            if radius >= ui_row(43.0) || hot || selected == Some(i) {
                let rect = Rect::from_center_size(at, vec2(1.55, 0.95) * radius).intersect(field);
                if rect.is_positive() {
                    let resp = ui.interact(rect, ui.scope_id().with(("hive_cell", &b.id)), Sense::click());
                    resp.widget_info(|| WidgetInfo::selected(egui::Role::Button, true, selected == Some(i), &b.title));
                    focus = resp.has_focus();
                    if resp.clicked() || resp.double_clicked() {
                        hit = Some(i);
                        activate = resp.double_clicked()
                            || (focus && selected == Some(i) && !resp.clicked_by(PointerButton::Primary));
                    }
                }
            }
            if hot {
                if !canvas.dragged() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                if canvas.clicked() || canvas.double_clicked() {
                    hit = Some(i);
                    activate = canvas.double_clicked();
                }
            }
            if (hot || focus) && radius < ui_row(76.0) {
                preview = Some((i, at, radius));
            }
            if self.cell(&mut distant, i, at, radius, selected == Some(i), hot || focus) && guards.len() < 36 {
                guards.push((i, at, radius));
            }
        }
        for (i, at, radius) in guards {
            self.sentinel(&mut distant, i, at, radius);
        }
        if !distant.is_empty() {
            pen.add(Shape::mesh(distant));
        }
        for (from, to, way) in flights {
            self.dispatch(from, to, way);
        }
        for f in &g.flights {
            if g.is_inside(f.from, f.to)
                && !(g.hide_archived && (g.bodies[f.to].archived || f.from.is_some_and(|j| g.bodies[j].archived)))
            {
                self.dispatch(f.from, f.to, f.way);
            }
        }
        if let Some((i, at, r)) = preview {
            let label = format!("{}  ·  {}", g.bodies[i].title, self.status(i).1);
            let galley =
                truncated_galley(pen, &label, ui_font(Weight::Medium, 12.0), p.foreground, field.width().min(260.0));
            let above = at.y - r - 20.0;
            let y = if above < field.top() + 14.0 { at.y + r + 20.0 } else { above };
            let rect = Rect::from_center_size(pos2(at.x, y), galley.size() + vec2(18.0, 10.0));
            let rect = rect
                .translate(vec2((field.left() - rect.left()).max(0.0) + (field.right() - rect.right()).min(0.0), 0.0));
            pen.rect_filled(rect, 7, p.surface1);
            outline(pen, rect, 7, 1.0, colors.amber);
            pen.galley((rect.center() - galley.size() * 0.5).round(), galley, p.foreground);
        }
        hit.map(|i| (i, activate))
    }

    fn at(&self, i: usize) -> Pos2 {
        self.camera.project(self.field, self.cells[i].hex.center())
    }

    fn radius(&self, i: usize) -> f32 {
        let growth = self.clock.growth(self.g.bodies[i].created);
        self.camera.scale * (if self.cells[i].parent.is_none() { 0.92 } else { 0.86 }) * (0.14 + 0.86 * growth)
    }

    fn parent(&self, i: usize) -> Option<usize> {
        self.cells[i].parent.filter(|&j| self.clock.contains(&self.g.bodies[j]))
    }

    fn working(&self, i: usize) -> bool {
        let b = &self.g.bodies[i];
        if self.clock.past {
            b.entries_at(self.clock.now as i64) > b.entries_at((self.clock.now - self.clock.unit) as i64)
        } else {
            b.status == AgentStatus::Running
        }
    }

    fn status(&self, i: usize) -> (Color32, &'static str) {
        let body = &self.g.bodies[i];
        let p = self.colors.p;
        if !self.clock.past {
            let (_, color, text) = body_status(p, body, p.foreground_muted);
            (color, text)
        } else if self.cells[i].archived.is_some_and(|at| self.clock.age(at) >= 0.0) {
            (p.foreground_muted, "Archived")
        } else if self.working(i) {
            (p.dot_running, "Active")
        } else {
            (p.foreground_muted, "At rest")
        }
    }

    fn inspect(&self, ui: &mut Ui, view: &mut View, i: usize) -> Option<String> {
        let p = self.colors.p;
        let b = &self.g.bodies[i];
        let height = ui_row(62.0);
        if self.field.height() < height + 12.0 || self.field.width() < 190.0 {
            return None;
        }
        let width = (self.field.width() - 24.0).min(720.0);
        let card =
            Rect::from_center_size(self.field.center_bottom() - vec2(0.0, height * 0.5 + 3.0), vec2(width, height));
        view.card = card;
        ui.interact(card, ui.scope_id().with("hive_inspector"), Sense::click_and_drag())
            .widget_info(|| WidgetInfo::labeled(egui::Role::Group, true, "Agent details"));
        self.pen.rect_filled(card, 12, p.surface1);
        outline(self.pen, card, 12, 1.0, self.colors.amber.gamma_multiply(0.55));
        let layout = egui::UiBuilder::new()
            .max_rect(card.shrink2(vec2(10.0, 0.0)))
            .layout(egui::Layout::right_to_left(egui::Align::Center));
        ui.scope_builder(layout, |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if IconButton::new(Icon::X, "Close details").show(ui, &p).clicked() {
                view.selected = None;
            }
            let open = TextButton::new(ButtonKind::Primary, "Open agent").enabled(!b.archived).show(ui, &p).clicked();
            if width > 360.0
                && let Some(parent) = self.parent(i)
                && IconButton::new(Icon::ChevronUp, "Go to parent").show(ui, &p).clicked()
            {
                view.selected = Some(self.g.bodies[parent].id.clone());
            }
            let area = ui.available_rect_before_wrap().shrink2(vec2(6.0, 7.0));
            if area.width() > 20.0 {
                let (color, status) = self.status(i);
                let head = half(area, false);
                self.pen.circle_filled(head.left_center() + vec2(4.0, 0.0), 3.5, color);
                text(
                    self.pen,
                    head.with_min_x(head.left() + 15.0),
                    &format!("{}  ·  {status}", b.title),
                    14.0,
                    p.foreground,
                );
                let time = if self.clock.past { self.clock.now as i64 } else { i64::MAX };
                let mut info = self.cells[i].location.clone();
                if self.parent(i).is_some() {
                    info.push_str(&format!("  ·  {}", self.cells[i].lineage));
                }
                if b.entries.is_some() {
                    info.push_str(&format!("  ·  {} entries", grouped(b.entries_at(time) as usize)));
                }
                let messages = self
                    .g
                    .links
                    .iter()
                    .filter(|l| l.kind == LinkKind::Wrote && (l.to == i || l.from == Some(i)))
                    .map(|l| l.count_at(time))
                    .sum();
                info.push_str(&format!("  ·  {}", plural(messages, "message")));
                if let Some(used) = b.context.filter(|_| !self.clock.past) {
                    info.push_str(&format!("  ·  {:.0}% context", used * 100.0));
                }
                detail(self.pen, half(area, true), &info, p.foreground_muted);
            }
            open.then(|| b.id.clone())
        })
        .inner
    }

    /// Paint the wax rim and the liquid below a horizontal meniscus. Text and
    /// status stay upright at every zoom. Only the largest cells show history.
    fn cell(&self, distant: &mut Mesh, i: usize, c: Pos2, r: f32, selected: bool, hot: bool) -> bool {
        let (pen, w, p) = (self.pen, self.colors, self.colors.p);
        let b = &self.g.bodies[i];
        let cell = &self.cells[i];
        let queen = self.parent(i).is_none();
        let (signal, status) = self.status(i);
        let archived = cell.archived.filter(|&at| !self.clock.past || self.clock.age(at) >= 0.0);
        let cap = archived.map_or(0.0, |at| self.clock.growth(at));
        let waiting = !self.clock.past && !b.archived && b.status == AgentStatus::NeedsInput;
        let active = archived.is_none() && (waiting || self.working(i));
        let beat = if self.clock.motion && (active || r >= ui_row(43.0)) {
            (angle(self.clock.phase, if waiting { 4.4 } else { 1.85 }) + chance(b.seed) * TAU).sin() * 0.5 + 0.5
        } else {
            0.5
        };
        let tint = if selected {
            p.accent_bright
        } else if hot {
            p.foreground
        } else if archived.is_some() {
            p.foreground_muted
        } else if queen {
            w.gold
        } else {
            w.amber
        };
        // The whole overview shares one mesh. Avoid per-agent paths, text
        // layout and tessellation when the cells cannot fit a name.
        if r < ui_row(43.0) {
            let rim = if waiting { w.amber } else { tint };
            if active && r > 8.0 {
                polygon(distant, &corners(c, r * (1.04 + 0.09 * beat)), |_| rim.gamma_multiply(0.35));
            }
            polygon(distant, &corners(c, r), |pt| {
                let top = (c.y - pt.y) / r;
                rim.lerp_to_gamma(p.surface2, 0.24 - top * 0.21)
            });
            if r > 4.0 {
                let inside = if selected || hot { 0.76 } else { 0.87 };
                polygon(distant, &corners(c, r * inside), |pt| {
                    let depth = (pt.y - c.y) / r;
                    let intensity = if archived.is_some() {
                        0.06
                    } else if active {
                        0.39
                    } else {
                        0.21
                    };
                    p.surface1.lerp_to_gamma(rim, intensity * (1.0 + depth))
                });
                let mark = if queen { w.gold } else { signal };
                polygon(distant, &corners(c, r * if queen { 0.26 } else { 0.16 }), |_| mark);
            }
            return active && r > 14.0;
        }
        let mut mesh = Mesh::default();
        if queen || active || hot || selected {
            let alpha = if active { 0.32 + 0.22 * beat } else { 0.28 };
            glow(&mut mesh, c, Vec2::splat(r * 1.54), tint.gamma_multiply(alpha));
        }
        let shadow = corners(c + vec2(0.0, r * 0.06), r);
        polygon(&mut mesh, &shadow, |_| w.ink.gamma_multiply(if p.dark { 0.72 } else { 0.15 }));
        let outer = corners(c, r);
        let inner = corners(c, r * 0.91);
        let edge = tint.lerp_to_gamma(p.surface2, if selected || hot || queen { 0.08 } else { 0.35 });
        let bevel = [0.87, 0.60, 0.35, 0.42, 0.69, 1.0];
        for (n, amount) in bevel.into_iter().enumerate() {
            let j = (n + 1) % 6;
            let facet = [outer[n], outer[j], inner[j], inner[n]];
            let side = p.surface2.lerp_to_gamma(edge, amount);
            polygon(&mut mesh, &facet, |at| {
                if at == inner[j] || at == inner[n] { side.lerp_to_gamma(w.ink, 0.24) } else { side }
            });
        }
        let basin = p.surface1.lerp_to_gamma(w.amber, if active { 0.16 } else { 0.065 });
        polygon(&mut mesh, &inner, |pt| basin.lerp_to_gamma(p.surface0, (c.y - pt.y + r) / (2.0 * r)));
        let time = if self.clock.past { self.clock.now as i64 } else { i64::MAX };
        let entries = b.entries_at(time);
        let context = b.context.filter(|_| !self.clock.past && !b.archived);
        let level = context.unwrap_or_else(|| {
            let history = (entries + 1.0).log10() / 5.0;
            (0.10 + 0.53 * history + if active { 0.22 } else { 0.0 }).min(0.94)
        });
        let depth = level.clamp(0.0, 1.0) * (1.0 - cap);
        let r0 = r * 0.90;
        let line = c.y + r0 * (1.0 - 2.0 * depth);
        let half = (r0 - (line - c.y).abs()).min(r0 * 0.5).max(0.0) * ROOT_3;
        let left = pos2(c.x - half, line);
        let right = pos2(c.x + half, line);
        if depth > 0.0 {
            let hex = corners(c, r0);
            let mut liquid = vec![left, right];
            liquid.extend(hex[1..].iter().copied().filter(|pt| pt.y > line));
            polygon(&mut mesh, &liquid, |pt| {
                let h = (pt.y - line) / (2.0 * depth * r0);
                let honey = w.amber.lerp_to_gamma(w.gold, 1.0 - h);
                basin.lerp_to_gamma(honey, if active { 0.34 } else { 0.23 } + h * 0.24)
            });
        }
        pen.add(Shape::mesh(mesh));
        if half > 3.0 {
            let width = if (line - c.y).abs() > r * 0.65 { 0.5 } else { 0.13 };
            for (edge, other) in [(left, right), (right, left)] {
                pen.line_segment([edge, edge.lerp(other, width)], Stroke::new(1.2, w.gold.gamma_multiply(0.76)));
            }
            let a = beat * width * 0.45;
            pen.line_segment([left.lerp(right, a), left.lerp(right, a + width * 0.5)], Stroke::new(1.5, w.wax));
            // Suspended bubbles rise beside the walls, clear of the text.
            if r > 62.0 {
                for k in 0..7 {
                    let seed = b.seed.wrapping_add(k);
                    let rise = (chance(seed) + angle(self.clock.phase, 0.65) / TAU).fract();
                    let y = egui::lerp(0.9 * r0..=line - c.y, rise);
                    let edge = (r0 - y.abs()).min(r0 * 0.5) * ROOT_3;
                    let x = edge * (0.82 + 0.11 * chance(seed ^ 53)) * if k % 2 == 0 { 1.0 } else { -1.0 };
                    let color = w.wax.gamma_multiply(0.56 * (rise * PI).sin());
                    pen.circle_filled(c + vec2(x, y), 0.75 + 1.45 * chance(seed ^ 77), color);
                }
            }
        }
        if cap > 0.0 {
            let seal = p.surface3.lerp_to_gamma(p.surface1, 0.45);
            pen.add(Shape::convex_polygon(inner.to_vec(), seal.gamma_multiply(cap), Stroke::NONE));
            for n in 0..6 {
                pen.line_segment(
                    [inner[n], c.lerp(inner[n], 0.75)],
                    Stroke::new(1.0, p.foreground_muted.gamma_multiply(cap * 0.3)),
                );
            }
        }
        let stroke = |r, width, color| pen.add(Shape::closed_line(corners(c, r).to_vec(), Stroke::new(width, color)));
        stroke(
            r,
            if selected { 2.6 } else { 1.2 },
            tint.gamma_multiply(if queen || hot || selected { 1.0 } else { 0.66 }),
        );
        stroke(r * 0.91, 1.2, w.ink.gamma_multiply(0.5));
        if waiting {
            stroke(r + 3.0 + 5.0 * beat, 2.5, w.amber.gamma_multiply(0.98 - beat * 0.44));
            stroke(r + 4.0 + 5.0 * beat, 7.0, w.amber.gamma_multiply(0.14));
        }
        let rich = r >= ui_row(76.0);
        let large = r >= ui_row(109.0);
        let icon = c - vec2(0.0, r * if rich { 0.53 } else { 0.43 });
        if archived.is_some() {
            pen.circle_stroke(icon, 6.0, Stroke::new(1.5, signal));
            pen.line_segment([icon - vec2(3.0, 0.0), icon + vec2(3.0, 0.0)], Stroke::new(1.5, signal));
        } else if queen {
            self.crown(icon, (r * 0.155).min(21.0));
        } else {
            let mark = (r * 0.085).clamp(4.0, 10.0);
            pen.add(Shape::closed_line(corners(icon, mark).to_vec(), Stroke::new(1.6, w.amber)));
            pen.circle_filled(icon, 0.42 * mark, signal);
        }
        let label = |dy: f32, width: f32, s: &str, size: f32, weight, color| {
            let galley = truncated_galley(pen, s, ui_font(weight, size), color, width * r);
            pen.galley((c + vec2(0.0, dy) - galley.size() * 0.5).round(), galley, color);
        };
        let minor = p.foreground.lerp_to_gamma(basin, 0.17);
        let title_size = if large {
            16.0
        } else if rich {
            14.0
        } else {
            11.5
        };
        label(if rich { -r * 0.17 } else { 0.0 }, 1.46, &b.title, title_size, Weight::SemiBold, p.foreground);
        if rich {
            label(0.065 * r, 1.45, if queen { &cell.location } else { &cell.lineage }, 11.5, Weight::Regular, minor);
            if large {
                let detail = if let Some(context) = context {
                    format!("{:.0}% context", context * 100.0)
                } else if b.entries.is_some() {
                    format!("{} entries", format_compact_count(entries as usize))
                } else {
                    String::new()
                };
                label(0.25 * r, 1.4, &detail, 11.5, Weight::Regular, minor);
            }
            let at = c + vec2(0.0, if large { 0.49 } else { 0.38 } * r);
            let status = truncated_galley(pen, status, ui_font(Weight::Medium, 11.5), p.foreground, r * 1.23 - 9.0);
            let start = at - vec2(status.size().x * 0.5 + 6.0, 0.0);
            pen.circle_filled(start, 3.5, signal);
            pen.galley((start + vec2(10.0, -status.size().y * 0.5)).round(), status, p.foreground);
        } else {
            pen.circle_filled(c + vec2(0.0, r * 0.39), 3.4, signal);
        }
        active
    }

    fn crown(&self, c: Pos2, size: f32) {
        let w = self.colors;
        let at = |x, y| c + vec2(x, y) * size;
        let points = [
            at(-0.85, 0.32),
            at(-1.0, -0.48),
            at(-0.46, -0.08),
            at(0.0, -0.76),
            at(0.46, -0.08),
            at(1.0, -0.48),
            at(0.85, 0.32),
        ];
        let mut shape = Mesh::default();
        for segment in points.windows(2) {
            polygon(
                &mut shape,
                &[at(0.0, 0.32), segment[0], segment[1]],
                |pt| if pt.y < c.y { w.wax } else { w.amber },
            );
        }
        self.pen.add(Shape::mesh(shape));
        self.pen.add(Shape::line(points.to_vec(), Stroke::new(1.3, w.amber)));
        self.pen.line_segment([at(-0.82, 0.54), at(0.82, 0.54)], Stroke::new((size * 0.16).max(1.0), w.amber));
        for n in [1, 3, 5] {
            self.pen.circle_filled(points[n], size * 0.13, w.gold);
        }
    }

    fn bridge(&self, from: usize, to: usize, start: i64) {
        let (a, b) = (self.at(from), self.at(to));
        if !Rect::from_two_pos(a, b).expand(28.0).intersects(self.field) {
            return;
        }
        let w = self.colors;
        let t = self.clock.growth(start);
        let width = (self.camera.scale * 0.115).clamp(2.0, 15.0);
        let reach = a.lerp(b, t);
        let axis = (b - a).normalized();
        let side = axis.rot90();
        for (scale, tint) in [(1.65, w.amber.gamma_multiply(0.22)), (1.0, w.amber), (0.42, w.wax)] {
            self.pen.line_segment([a, reach], Stroke::new(width * scale, tint));
        }
        let age = self.clock.age(start);
        if self.clock.motion && age < 1.5 {
            let tip = (age / 0.68).min(1.0);
            let end = (age / 1.5).powi(2);
            let path: Vec<_> = (0..=28)
                .map(|k| {
                    let way = egui::lerp(end..=tip, k as f32 / 28.0);
                    a.lerp(b, way) + side * width * (way * TAU * 3.0).sin()
                })
                .collect();
            self.pen.add(Shape::line(path, Stroke::new(2.0, w.gold)));
            self.pen.circle_filled(reach, width * 1.4, w.gold.gamma_multiply(0.26));
            self.pen.circle_filled(reach, width * 0.5, w.wax);
        }
    }

    fn dispatch(&self, from: Option<usize>, to: usize, way: f32) {
        let b = self.at(to);
        let a = from.map_or_else(|| b - vec2(1.15, 1.28) * self.camera.scale, |i| self.at(i));
        // Bank towards the outside of the colony. Crossing dispatches are
        // then less likely to obscure the queen or one another.
        let origin = self.camera.project(self.field, Vec2::ZERO);
        let direction = (b - a).normalized();
        let side = if direction.rot90().dot(a.lerp(b, 0.5) - origin) < 0.0 { -1.0 } else { 1.0 };
        let offset = direction * self.camera.scale * 0.47;
        let route = Route { a: a + offset, b: b - offset, side };
        let (at, dir) = route.pose(way);
        if !self.field.expand(70.0).contains(at) {
            return;
        }
        let size = (self.camera.scale * 0.105).clamp(5.0, 14.0);
        let mut path = Vec::with_capacity(18);
        for k in 0..=17 {
            let t = (way - 0.012 * (17 - k) as f32).max(0.0);
            let pt = route.point(t);
            path.push(pt);
            if k % 2 == 0 {
                let dust = pt + dir.rot90() * (chance(k) - 0.5) * size;
                self.pen.circle_filled(dust, 0.65 + 1.4 * chance(k + 7), self.colors.gold);
            }
        }
        self.pen.add(Shape::line(path, Stroke::new(2.0, self.colors.amber.gamma_multiply(0.7))));
        self.bee(at, dir, size, way * TAU);
    }

    fn sentinel(&self, distant: &mut Mesh, i: usize, c: Pos2, r: f32) {
        let phase = chance(self.g.bodies[i].seed) * TAU;
        let t = angle(self.clock.phase, 1.3) + phase;
        let dir = Vec2::angled(t);
        let at = c + dir * (r * 0.94 + 3.0 * (t * 4.0).sin());
        if r >= ui_row(43.0) {
            self.bee(at, -dir.rot90(), (0.086 * r).clamp(3.6, 11.0), phase);
            return;
        }
        // At overview scale the stripes are a pixel wide. Batch the workers
        // directly into the cell mesh instead of tessellating tiny outlines.
        let w = self.colors;
        let flap = 3.9 + (angle(self.clock.phase, 61.0) + phase).sin();
        let pt = |x: f32, y: f32| at + dir * y - dir.rot90() * x;
        for y in [flap, -flap] {
            polygon(distant, &[pt(1.5, 0.0), pt(0.7, y), pt(-1.8, y * 0.85), pt(-0.7, 0.0)], |_| w.wax);
        }
        polygon(
            distant,
            &[pt(-4.2, 0.0), pt(-2.0, -1.9), pt(2.0, -1.9), pt(4.0, 0.0), pt(2.0, 1.9), pt(-2.0, 1.9)],
            |_| w.ink,
        );
        for x in [-2.1, 0.4] {
            polygon(distant, &[pt(x, -1.7), pt(x + 1.3, -1.7), pt(x + 1.3, 1.7), pt(x, 1.7)], |_| w.gold);
        }
    }

    fn bee(&self, c: Pos2, forward: Vec2, size: f32, phase: f32) {
        let (w, pen) = (self.colors, self.pen);
        let flap = 0.78 + 0.27 * (angle(self.clock.phase, 61.0) + phase).sin();
        let at = |x, y| c + (forward * x + forward.rot90() * y) * size;
        let mut body = Mesh::default();
        glow(&mut body, c, Vec2::splat(2.4 * size), w.gold.gamma_multiply(0.42));
        polygon(&mut body, &[at(-1.38, 0.0), at(-0.88, 0.28), at(-0.88, -0.28)], |_| w.ink);
        let sides =
            [(-1.12, 0.05), (-0.96, 0.31), (-0.71, 0.48), (-0.48, 0.54), (-0.18, 0.53), (0.04, 0.46), (0.33, 0.28)];
        for (k, pair) in sides.windows(2).enumerate() {
            let [(x, y), (u, v)] = [pair[0], pair[1]];
            let color = if k % 2 == 0 { w.ink } else { w.gold };
            polygon(&mut body, &[at(x, -y), at(u, -v), at(u, v), at(x, y)], |pt| {
                if (pt - c).dot(forward.rot90()) > 0.0 { color } else { color.lerp_to_gamma(w.ink, 0.34) }
            });
        }
        pen.add(Shape::mesh(body));
        let mut edge: Vec<_> = sides.iter().map(|&(x, y)| at(x, y)).collect();
        edge.extend(sides.iter().rev().map(|&(x, y)| at(x, -y)));
        pen.add(Shape::closed_line(edge, Stroke::new(1.0, w.ink)));
        pen.circle_filled(at(0.35, 0.0), size * 0.5, w.ink);
        pen.circle_filled(at(0.38, 0.0), size * 0.34, w.amber);
        pen.circle_filled(at(0.9, 0.0), size * 0.37, w.ink);
        for sign in [-1.0, 1.0] {
            let wing = |x, y| at(x, sign * y * flap);
            let glass = w.light.lerp_to_gamma(w.p.dot_running, 0.14);
            let points = vec![
                wing(0.33, 0.20),
                wing(0.47, 0.88),
                wing(0.31, 1.31),
                wing(-0.08, 1.48),
                wing(-0.48, 1.30),
                wing(-0.52, 0.94),
                wing(-0.26, 0.52),
            ];
            let edge = if w.p.dark { w.wax } else { w.ink.gamma_multiply(0.6) };
            pen.add(Shape::convex_polygon(points, glass.gamma_multiply(0.76), Stroke::new(0.9, edge)));
            pen.line_segment([wing(0.27, 0.3), wing(-0.10, 1.24)], Stroke::new(0.9, edge.gamma_multiply(0.7)));
            pen.circle_filled(at(1.02, 0.17 * sign), (size * 0.09).max(0.6), w.wax);
            if size > 6.0 {
                let tip = at(1.52, 0.44 * sign);
                pen.line_segment([at(1.1, 0.13 * sign), tip], Stroke::new(1.1, w.ink));
                pen.circle_filled(tip, 1.2, w.amber);
            }
        }
    }
}

struct Route {
    a: Pos2,
    b: Pos2,
    side: f32,
}

impl Route {
    fn point(&self, way: f32) -> Pos2 {
        let delta = self.b - self.a;
        let bend = (delta.length() * 0.32).min(120.0);
        let arc = (PI * way).sin() * (1.0 + 0.14 * (way * TAU * 2.0).sin());
        self.a.lerp(self.b, way) + delta.normalized().rot90() * (self.side * bend * arc)
    }

    fn pose(&self, way: f32) -> (Pos2, Vec2) {
        let before = self.point((way - 0.002).max(0.0));
        let after = self.point((way + 0.002).min(1.0));
        (self.point(way), (after - before).normalized())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_graph::{HistoryRead, Speaker, Talk};
    use crate::config::AppConfig;
    use crate::protocol::{AgentPermissionRequest, AgentSnapshot, AgentUsage};
    use crate::state::{ActiveView, AgentEntry};
    use crate::ui::shader::offscreen;
    use egui::Event;

    #[test]
    fn rings_are_unique_compact_and_have_exact_corner_hits() {
        let mut ring = Spiral::default();
        let mut used = HashSet::with_hasher(widgets::FxBuildHasher);
        let origin = Hex(-3, 8);
        assert_eq!(ring.take(origin, &mut used), origin);
        for _ in 0..6 {
            assert!(((ring.take(origin, &mut used).center() - origin.center()).length() - ROOT_3).abs() < 1e-5);
        }
        for _ in 7..91 {
            assert!((ring.take(origin, &mut used).center() - origin.center()).length() <= 5.0 * ROOT_3 + 1e-5);
        }
        assert_eq!(used.len(), 91);
        for pt in corners(Pos2::ZERO, 80.0) {
            assert!(Hex::contains(pt.to_vec2() * 0.999, 80.0));
            assert!(!Hex::contains(pt.to_vec2() * 1.001, 80.0));
        }
        assert!(!Hex::contains(vec2(65.0, 65.0), 80.0));
    }

    #[test]
    fn lattice_reuses_one_mesh_until_the_camera_size_or_material_changes() {
        let p = Palette::for_theme(ThemeKind::HexuDark);
        let mut key = Lattice {
            area: Rect::from_min_size(Pos2::ZERO, vec2(750.0, 420.0)),
            camera: Camera2d { scale: 50.0, focus: Vec2::ZERO },
            amber: p.dot_warning,
            shade: p.status_warning,
            dark: true,
        };
        let mut slot = None;
        let mut mesh = key.mesh(&mut slot);
        assert!(Arc::ptr_eq(&mesh, &key.mesh(&mut slot)));
        for change in 0..6 {
            match change {
                0 => key.camera.focus.x = 1.0,
                1 => key.camera.scale = 30.0,
                2 => key.area.max.x += 5.0,
                3 => key.amber = p.foreground,
                4 => key.shade = p.foreground,
                _ => key.dark = false,
            }
            let changed = key.mesh(&mut slot);
            assert!(!Arc::ptr_eq(&mesh, &changed));
            mesh = changed;
        }
    }

    #[test]
    fn drag_and_zoom_preserve_the_anchor_even_at_limits() {
        let field = Rect::from_min_size(pos2(40.0, 18.0), vec2(750.0, 530.0));
        let mut cam = Camera2d::fit(field, Rect::from_center_size(pos2(1.0, 0.0), Vec2::splat(5.0)));
        let world = Hex(-1, 1).center();
        let old = cam.project(field, world);
        let drag = vec2(18.0, -53.0);
        cam.pan(drag);
        for by in [1.4, 33.0, 0.001] {
            cam.zoom(field, old + drag, by);
            assert!(cam.project(field, world).distance(old + drag) < 0.001);
        }
    }

    #[test]
    fn flights_match_the_playhead_in_both_directions_and_bank_into_the_turn() {
        let mut link = Link::new(Some(0), 1, LinkKind::Wrote);
        link.times = vec![80, 100, 109, 200];
        let clock = |now| Clock { now, unit: 10.0, past: true, phase: 0.0, motion: true };
        let sample = |now| clock(now).flights(&link).collect::<Vec<_>>();
        assert!(sample(99.9).is_empty());
        assert_eq!(sample(100.0), vec![0.0]);
        let halfway = sample(107.75);
        assert_eq!(halfway, vec![0.5]);
        assert_eq!(sample(109.0).len(), 2);
        assert!(sample(125.0).is_empty());
        assert_eq!(sample(107.75), halfway);
        assert_eq!(clock(100.0).growth(100), 0.0);
        assert!(clock(103.0).growth(100) < clock(108.0).growth(100));
        let route = Route { a: pos2(0.0, 0.0), b: pos2(100.0, 0.0), side: 1.0 };
        assert_eq!(route.pose(0.0).0, route.a);
        assert!(route.pose(1.0).0.distance(route.b) < 0.001);
        assert!(route.pose(0.5).0.y.abs() > 25.0);
        assert!(route.pose(0.0).1.y * route.pose(1.0).1.y < 0.0);
        for n in 0..=20 {
            let (_, dir) = route.pose(n as f32 / 20.0);
            assert!(dir.x > 0.0 && (1.0 - dir.length()).abs() < 0.0001);
        }
    }

    const START: i64 = 1_767_225_600;
    const SIZE: Vec2 = vec2(1280.0, 850.0);

    struct Fixture {
        state: AppState,
        ctx: egui::Context,
        time: f64,
    }

    impl Fixture {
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
            let mut state = AppState::new(String::new(), None, theme, rendering, None, AppConfig::default());
            state.config.agent_graph_mode = GraphMode::Spydr;
            let stamp = |offset| jiff::Timestamp::from_second(START + offset).unwrap().to_string();
            let names = ["Orchard", "Scout", "Saffron", "Willow", "Juniper", "Linden", "Briar"];
            for (n, &name) in names.iter().enumerate() {
                let snapshot = AgentSnapshot {
                    id: name.into(),
                    title: Some(name.into()),
                    cwd: "/work/meadow".into(),
                    status: if n == 0 || n == 3 { "running" } else { "idle" }.into(),
                    created_at: Some(stamp(n as i64 * 20)),
                    updated_at: Some(stamp(275)),
                    archived_at: (n == 5).then(|| stamp(300)),
                    labels: (n > 0).then(|| [("paseo.parent-agent-id".into(), names[0].into())].into()),
                    pending_permissions: (n == 2).then(|| vec![AgentPermissionRequest::default()]),
                    last_usage: Some(AgentUsage {
                        context_window_max_tokens: Some(100),
                        context_window_used_tokens: Some((23 + n as u64 * 17) % 100),
                        ..Default::default()
                    }),
                    ..Default::default()
                };
                state.agents.insert(name.into(), AgentEntry::from_snapshot(snapshot, None));
                let talks = if n == 2 || n == 4 {
                    vec![Talk { from: Speaker::Agent(names[n + 2].into()), at: START + 224, text: "Progress".into() }]
                } else {
                    Vec::new()
                };
                state.graph.learn(
                    name.into(),
                    Some(HistoryRead {
                        entries: 2300,
                        growth: vec![(START + 120, 100), (START + 215 + n as i64 * 4, 900), (START + 275, 2300)],
                        talks,
                        ..Default::default()
                    }),
                );
            }
            state.rebuild_sorted_agents();
            state.open_view(ActiveView::AgentGraph);
            state.graph.sync_when_due(&state.agents, |_| state.palette.dot_warning);
            state.graph.galaxy.measure_activity(START + 600);
            Self { ctx, state, time: 0.0 }
        }

        fn frame(&mut self, events: Vec<Event>) -> egui::FullOutput {
            let mut output = self.render(events);
            output.textures_delta.clear();
            output
        }

        fn render(&mut self, events: Vec<Event>) -> egui::FullOutput {
            self.time += 1.0 / 60.0;
            motion::tick(self.time, true);
            let input = egui::RawInput {
                time: Some(self.time),
                events,
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, SIZE)),
                ..Default::default()
            };
            self.ctx.run_ui(input, |ui| show_agent_graph(ui, &mut self.state))
        }

        fn click(&mut self, pos: Pos2) -> egui::FullOutput {
            self.frame(vec![Event::PointerMoved(pos)]);
            self.frame(vec![button(pos, true)]);
            self.frame(vec![button(pos, false)])
        }
    }

    fn button(pos: Pos2, pressed: bool) -> Event {
        Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE }
    }

    fn find(frame: &egui::FullOutput, s: &str) -> Option<Pos2> {
        frame.shapes.iter().find_map(|item| match &item.shape {
            Shape::Text(t) if t.galley.text().contains(s) => Some(t.pos + t.galley.size() * 0.5),
            _ => None,
        })
    }

    #[test]
    fn rewind_hides_future_cells_messages_and_selection_and_reuses_geometry() {
        let mut app = Fixture::new(ThemeKind::HexuDark);
        app.state.graph.view.selected = Some("Saffron".into());
        let live = app.frame(vec![]);
        assert!(find(&live, "Waiting for you").is_some());
        assert!(find(&live, "1 message").is_some());
        assert!(find(&live, "Archived").is_some());
        let builds = app.state.graph.view.roster.hive.comb.builds;
        let past = |app: &mut Fixture, offset: i64| {
            app.state.graph.view.time = Some((START + offset) as f64);
            app.frame(vec![])
        };
        let before = past(&mut app, 39);
        assert!(find(&before, "Saffron").is_none() && find(&before, "Open agent").is_none());
        assert_eq!(app.state.graph.view.selected.as_deref(), Some("Saffron"));
        let after = past(&mut app, 220);
        assert!(find(&after, "Open agent").is_some() && find(&after, "0 messages").is_some());
        assert!(find(&after, "Waiting for you").is_none());
        assert!(find(&after, "Archived").is_none() && find(&after, "% context").is_none());
        assert!(find(&past(&mut app, 225), "1 message").is_some());
        assert!(find(&past(&mut app, 310), "Archived").is_some());
        assert_eq!(builds, app.state.graph.view.roster.hive.comb.builds);
        app.state.graph.view.archived = false;
        assert!(find(&app.frame(vec![]), "Linden").is_none());
        assert_eq!(builds + 1, app.state.graph.view.roster.hive.comb.builds);
    }

    #[test]
    fn real_scrubber_speed_pause_and_live_tail() {
        let mut app = Fixture::new(ThemeKind::Light);
        let live = app.frame(vec![]);
        app.click(find(&live, "1×").unwrap());
        assert_eq!(app.state.graph.view.roster.hive.speed, 1);
        let rect = app.state.graph.view.rect;
        let bar = pos2(rect.center().x - 28.0, rect.bottom() - MARGIN - BAR_HEIGHT * 0.5);
        app.click(bar);
        let time = app.state.graph.view.time.unwrap();
        assert!((time - START as f64 - 300.0).abs() < 2.0);
        let play = pos2(rect.center().x - 336.0, bar.y);
        app.click(play);
        assert!(app.state.graph.view.playing);
        app.frame(vec![]);
        assert!(app.state.graph.view.time.unwrap() > time);
        app.click(play);
        assert!(!app.state.graph.view.playing);
        let paused = app.state.graph.view.time;
        app.frame(vec![]);
        assert_eq!(app.state.graph.view.time, paused);
        app.click(pos2(rect.center().x + 310.0, bar.y));
        assert!(app.state.graph.view.time.is_none() && !app.state.graph.view.playing);
        assert!(find(&app.frame(vec![]), "Live").is_some());
        app.state.graph.view.time = Some((START + 600) as f64 - 0.01);
        app.state.graph.view.playing = true;
        app.frame(vec![]);
        assert!(app.state.graph.view.time.is_none() && !app.state.graph.view.playing);
    }

    #[test]
    fn cell_pointer_pan_zoom_and_double_click_open_the_conversation() {
        let mut app = Fixture::new(ThemeKind::Light);
        let first = app.frame(vec![]);
        let original = find(&first, "Scout").unwrap();
        let start = pos2(100.0, 200.0);
        let delta = vec2(34.0, 18.0);
        app.frame(vec![Event::PointerMoved(start), button(start, true)]);
        app.frame(vec![Event::PointerMoved(start + delta)]);
        let moved = app.frame(vec![button(start + delta, false)]);
        let target = find(&moved, "Scout").unwrap();
        assert!(target.distance(original + delta) < 2.0);
        let prev = app.state.graph.view.roster.hive.camera.unwrap();
        let zoomed = app.frame(vec![Event::PointerMoved(target), Event::Zoom(1.2)]);
        assert!(app.state.graph.view.roster.hive.camera.unwrap().scale > prev.scale);
        let at = find(&zoomed, "Scout").unwrap();
        app.click(at);
        assert_eq!(app.state.graph.view.selected.as_deref(), Some("Scout"));
        app.click(at);
        assert_eq!(app.state.active_view, ActiveView::Conversation);
        assert_eq!(app.state.selected_agent_id.as_deref(), Some("Scout"));
    }

    #[test]
    fn dark_and_light_hives_render_live_and_in_replay() {
        let Some(render) = offscreen::render_state() else {
            return;
        };
        for (name, theme) in [("hive-dark", ThemeKind::HexuDark), ("hive-light", ThemeKind::Light)] {
            let mut app = Fixture::new(theme);
            let mut pixels = |time| {
                app.state.graph.view.time = time;
                let output = app.render(vec![]);
                offscreen::pixels(&app.ctx, &render, output, SIZE, eframe::wgpu::Color::default())
            };
            let live = pixels(None);
            let past = pixels(Some((START + 239) as f64));
            let (mean, changed) = offscreen::compare(name, &live, &past, SIZE);
            assert!(mean > 0.4 && changed > 5000);
            let corner = &live[4 * 1280 * 300..][..3];
            assert_eq!(corner[0] < 128, theme == ThemeKind::HexuDark);
        }
    }
}
