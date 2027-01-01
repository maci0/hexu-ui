//! A patch panel for the agent graph. Rack addresses stay fixed during a seek.
//! Only the measured signals depend on the playhead, including packets in flight.
use super::*;
use std::collections::HashMap;

const BAYS: usize = 5;
const WIDTH: f32 = 314.0;
const PITCH: f32 = WIDTH + 144.0;
const SLOT: f32 = 74.0;
const HEADER: f32 = 46.0;
const SAMPLES: usize = 14;
const SPEEDS: [(f64, &str); 5] = [(1.0, "1×"), (2.0, "2×"), (4.0, "4×"), (0.25, "¼×"), (0.5, "½×")];

#[derive(Default)]
pub(super) struct Deck {
    plant: Plant,
    camera: Option<Camera2>,
    scope: Option<(Option<usize>, bool)>,
    speed: usize,
}

#[derive(Default)]
struct Plant {
    version: u64,
    racks: Vec<Rack>,
    slots: Vec<Slot>,
    tallest: usize,
}

struct Rack {
    name: String,
    members: Vec<usize>,
    first: i64,
}

#[derive(Default)]
struct Slot {
    rack: usize,
    bay: usize,
    archive: Option<i64>,
    links: Vec<usize>,
}

impl Plant {
    // Roster versions cover graph rebuilds, workspaces and both visibility filters.
    // Keep only this layout, with one slot per body and two indices per link at most.
    fn sync(&mut self, roster: &Roster, scene: &Scene<'_>) {
        if self.version == roster.version {
            return;
        }
        let g = &scene.graph.galaxy;
        self.version = roster.version;
        self.racks.clear();
        self.slots.clear();
        self.slots.resize_with(g.bodies.len(), Slot::default);
        self.tallest = 0;
        let mut zones = Vec::new();
        let mut index = HashMap::new();
        for &i in &roster.order {
            let b = &g.bodies[i];
            let owner = b.provider_parent.as_ref().unwrap_or(&b.id);
            let snap = scene.graph.entry(&scene.state.agents, owner).map(|e| &e.snapshot);
            if b.archived {
                self.slots[i].archive = snap
                    .and_then(|s| s.archived_at.as_deref())
                    .and_then(|s| s.parse::<jiff::Timestamp>().ok())
                    .map(|stamp| stamp.as_second().max(b.created));
            }
            let workspace = snap.and_then(|s| s.workspace_id.as_deref());
            let zone = index.entry((b.system, workspace)).or_insert_with(|| {
                zones.push((b.system, workspace, Vec::new()));
                zones.len() - 1
            });
            zones[*zone].2.push(i);
        }
        for (system, workspace, members) in zones {
            let project = &g.systems[system].name;
            let name = workspace
                .and_then(|id| scene.state.workspaces.get(id))
                .map(|w| w.title.as_deref().unwrap_or(&w.name))
                .filter(|s| !s.is_empty() && *s != project)
                .map_or_else(|| project.clone(), |s| format!("{project} / {s}"));
            let size = members.len().div_ceil(members.len().div_ceil(BAYS));
            self.tallest = self.tallest.max(size);
            for ids in members.chunks(size) {
                let mut first = i64::MAX;
                for (bay, &i) in ids.iter().enumerate() {
                    first = first.min(g.bodies[i].created);
                    self.slots[i].rack = self.racks.len();
                    self.slots[i].bay = bay;
                }
                self.racks.push(Rack { name: name.clone(), members: ids.to_vec(), first });
            }
        }
        let included = |i: usize| roster.nodes[i].position.is_some();
        for (id, link) in g.links.iter().enumerate() {
            if included(link.to) && link.from.is_none_or(included) {
                self.slots[link.to].links.push(id);
                if let Some(from) = link.from {
                    self.slots[from].links.push(id);
                }
            }
        }
    }
}

/// Seconds in the history per second of nominal replay. Pausing or jumping to
/// the same instant reproduces the same pulse, even across long quiet periods.
#[derive(Clone, Copy)]
struct Clock {
    now: f64,
    unit: f64,
    live: bool,
    motion: bool,
}

impl Clock {
    fn new(graph: &AgentGraph) -> Self {
        let (start, end) = graph.galaxy.span;
        let time = graph.view.time;
        Self {
            now: time.unwrap_or_else(|| jiff::Timestamp::now().as_millisecond() as f64 / 1000.0),
            unit: time.map_or(1.0, |_| ((end - start) as f64 / REPLAY_SECS).max(1.0)),
            live: time.is_none(),
            motion: motion::effect(motion::Effect::GraphAndArena),
        }
    }

    fn second(self) -> i64 {
        self.now.floor() as i64
    }

    fn phase(self, speed: f64) -> f32 {
        if self.motion { angle(self.now / self.unit, speed) } else { 0.0 }
    }

    fn age(self, timestamp: i64) -> f32 {
        ((self.now - timestamp as f64) / self.unit) as f32
    }

    fn archived(self, b: &Body, slot: &Slot) -> bool {
        if self.live { b.archived } else { slot.archive.is_some_and(|at| at <= self.second()) }
    }

    // Live histories arrive in batches several seconds apart. Keep the train
    // visible through a polling interval. Limit work independently of burst size.
    fn packets(self, link: &Link) -> impl Iterator<Item = f32> {
        let duration = if self.live { 5.5 } else { 1.35 };
        link.times[..link.count_at(self.second())]
            .iter()
            .rev()
            .take(4)
            .map(move |&at| self.age(at) / duration)
            .take_while(|&way| way < 1.0)
    }
}

struct Signal {
    samples: [f32; SAMPLES],
    load: f32,
    context: Option<f32>,
    archived: bool,
}

impl Signal {
    fn read(g: &Galaxy, id: usize, slot: &Slot, clock: Clock, overview: bool) -> Self {
        let b = &g.bodies[id];
        let archived = clock.archived(b, slot);
        let context = b.context.filter(|_| clock.live && !archived);
        let mut samples = [0.0_f32; SAMPLES];
        if !archived {
            let step = (clock.unit / 4.0).ceil().max(5.0) as i64;
            let bins = if overview { 1 } else { SAMPLES };
            let mut end = clock.second();
            let mut after = b.entries_at(end);
            for sample in samples.iter_mut().rev().take(bins) {
                if after == 0.0 {
                    break;
                }
                let before = b.entries_at(end - step);
                *sample = (after - before).max(0.0);
                (after, end) = (before, end - step);
            }
            // Traffic also covers agents without their own readable history.
            // Use the larger count, since a received message can also be an entry.
            let mut traffic = [0_usize; SAMPLES];
            for &index in &slot.links {
                let link = &g.links[index];
                let mut end = clock.second();
                let mut count = link.count_at(end);
                for total in traffic.iter_mut().rev().take(bins) {
                    if count == 0 || link.times[count - 1] <= clock.second() - bins as i64 * step {
                        break;
                    }
                    end -= step;
                    let before = link.count_at(end);
                    *total += count - before;
                    count = before;
                }
            }
            for (sample, count) in samples.iter_mut().zip(traffic) {
                *sample = sample.max(count as f32);
                *sample /= *sample + 3.0;
            }
        }
        let load = samples.iter().fold(0.0_f32, |recent, &v| (recent * 0.65).max(v));
        Self { samples, load, context, archived }
    }
}

#[derive(Clone, Copy)]
struct Grid {
    columns: usize,
    rows: usize,
    pitch: f32,
}

impl Grid {
    fn fit(plant: &Plant, field: Rect) -> (Self, Camera2) {
        let pitch = HEADER + SLOT * plant.tallest as f32 + 108.0;
        let n = plant.racks.len().max(1);
        let ideal = (n as f32 * pitch * field.width() / (PITCH * field.height())).sqrt();
        let fit = |columns: usize| {
            let columns = columns.clamp(1, n);
            let rows = n.div_ceil(columns);
            let z = (field.width() / (columns as f32 * PITCH)).min(field.height() / (rows as f32 * pitch));
            (Self { columns, rows, pitch }, Camera2 { zoom: z.clamp(0.06, 1.45), offset: Vec2::ZERO })
        };
        let a = fit(ideal.floor() as usize);
        let b = fit(ideal.ceil() as usize);
        if a.1.zoom > b.1.zoom { a } else { b }
    }

    fn center(self, rack: usize) -> Vec2 {
        vec2(
            (rack % self.columns) as f32 - (self.columns - 1) as f32 * 0.5,
            (rack / self.columns) as f32 - (self.rows - 1) as f32 * 0.5,
        ) * vec2(PITCH, self.pitch)
    }

    fn face(self, rack: usize, members: usize) -> Rect {
        let size = vec2(WIDTH, HEADER + SLOT * members as f32 + 16.0);
        Rect::from_center_size(self.center(rack).to_pos2() + vec2(-7.0, 7.0), size)
    }

    fn blade(self, plant: &Plant, id: usize) -> Rect {
        let slot = &plant.slots[id];
        let face = self.face(slot.rack, plant.racks[slot.rack].members.len());
        let start = face.min + vec2(10.0, HEADER + SLOT * slot.bay as f32);
        Rect::from_min_size(start, vec2(WIDTH - 20.0, SLOT - 4.0))
    }

    fn visible(self, field: Rect, camera: Camera2, count: usize) -> impl Iterator<Item = usize> {
        let pitch = vec2(PITCH, self.pitch);
        let start = self.center(0) - pitch * 0.5;
        let first = (camera.world(field, field.min) - start) / pitch;
        let last = (camera.world(field, field.max) - start) / pitch;
        let cols = first.x as usize..(last.x.ceil() as usize).min(self.columns);
        (first.y as usize..(last.y.ceil() as usize).min(self.rows))
            .flat_map(move |row| cols.clone().map(move |col| row * self.columns + col))
            .take_while(move |&rack| rack < count)
    }
}

#[derive(Clone, Copy, Debug)]
struct Camera2 {
    zoom: f32,
    offset: Vec2,
}

impl Camera2 {
    fn world(self, field: Rect, at: Pos2) -> Vec2 {
        (at - field.center() - self.offset) / self.zoom
    }

    fn screen(self, field: Rect, at: Pos2) -> Pos2 {
        field.center() + self.offset + at.to_vec2() * self.zoom
    }

    fn rect(self, field: Rect, r: Rect) -> Rect {
        Rect::from_min_size(self.screen(field, r.min), r.size() * self.zoom)
    }

    fn zoom_at(&mut self, field: Rect, at: Pos2, factor: f32) {
        let fixed = self.world(field, at);
        self.zoom = (self.zoom * factor).clamp(0.06, 2.8);
        self.offset = at - field.center() - fixed * self.zoom;
    }
}

pub(super) fn show(scene: &mut Scene<'_>, ui: &mut Ui) -> Option<String> {
    let mut roster = std::mem::take(&mut scene.graph.view.roster);
    let mut deck = std::mem::take(&mut roster.sortie);
    let open = deck.frame(scene, ui, &mut roster);
    roster.sortie = deck;
    scene.graph.view.roster = roster;
    open
}

impl Deck {
    fn frame(&mut self, scene: &mut Scene<'_>, ui: &mut Ui, roster: &mut Roster) -> Option<String> {
        let area = scene.view;
        let p = scene.state.palette;
        let now = ui.input(|i| i.time);
        let view = &mut scene.graph.view;
        view.rect = area;
        view.card = Rect::NOTHING;
        let dt = (now - view.drawn).clamp(0.0, 0.1);
        view.drawn = now;
        let free = !egui::Popup::is_any_open(ui.ctx()) && ui.memory(|m| m.focused().is_none());
        let key = |ui: &Ui, k| free && ui.input_mut(|i| i.consume_key(Modifiers::NONE, k));
        let populated = !scene.graph.galaxy.bodies.is_empty();
        ui.painter().rect_filled(area, 0, p.surface0);
        if populated {
            scene.play(dt * SPEEDS[self.speed].0);
            if key(ui, Key::Space) {
                scene.start_replay();
            }
            // Resolve seeks before projection so no future blade survives a rewind.
            if area.width() > 200.0 && area.height() > 136.0 {
                scene.show_time_line(ui);
            }
            // The sky queue uses wall-time flight progress. Sortie samples the same
            // links by playhead instead, so paused and reverse seeks are exact.
            scene.graph.galaxy.flights.clear();
        }
        scene.p = p;
        ui.visuals_mut().override_text_color = None;
        let bar = area.with_max_y(area.top() + ui_row(52.0));
        let heading = self.toolbar(scene, ui, bar, now);
        if key(ui, Key::F) {
            self.camera = None;
        }
        scene.graph.galaxy.hide_archived = !scene.graph.view.archived;
        let scope = (scene.graph.galaxy.only(), scene.graph.view.archived);
        if self.scope.replace(scope) != Some(scope) {
            self.camera = None;
        }
        roster.sync(scene.state, scene.graph);
        self.plant.sync(roster, scene);
        let clock = Clock::new(scene.graph);
        if scene.graph.view.playing || clock.motion && populated && clock.live {
            motion::next_frame(ui.ctx());
        } else if clock.live {
            ui.ctx().request_repaint_after(Duration::from_secs(1));
        }
        let bottom = if populated { scene.time_line_rect().top() - 6.0 } else { area.bottom() };
        let info = area.with_max_y(bottom).with_min_y(bottom - ui_row(52.0));
        let field = area.with_min_y(bar.bottom()).with_max_y(info.top());
        if !field.is_positive() {
            return None;
        }
        let (grid, fit) = Grid::fit(&self.plant, field);
        let g = &scene.graph.galaxy;
        let view = &mut scene.graph.view;
        let mut chosen = view
            .selected
            .as_deref()
            .and_then(|id| g.find(id))
            .filter(|&i| roster.nodes[i].position.is_some() && g.bodies[i].created <= clock.second());
        let mut open = key(ui, Key::Enter);
        if let Some(i) = navigate(ui, roster, g, clock, chosen, free) {
            chosen = Some(i);
            view.selected = Some(g.bodies[i].id.clone());
            view.follows = false;
            let camera = self.camera.get_or_insert(fit);
            if camera.zoom < 0.55 {
                camera.zoom = (field.width() / PITCH).clamp(0.55, 1.0);
            }
            camera.offset = -grid.blade(&self.plant, i).center().to_vec2() * camera.zoom;
            ui.ctx().request_repaint();
        }
        let canvas = ui.interact(field, ui.scope_id().with("sortie"), Sense::click_and_drag());
        canvas.widget_info(|| WidgetInfo::labeled(egui::Role::Canvas, true, "Sortie cluster map"));
        if canvas.dragged() {
            self.camera.get_or_insert(fit).offset += canvas.drag_delta();
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        }
        if let Some(at) = ui.input(|i| i.pointer.hover_pos()).filter(|at| field.contains(*at))
            && !egui::Popup::is_any_open(ui.ctx())
        {
            let factor = ui.input(|i| i.zoom_delta() * (i.smooth_scroll_delta.y * 0.003).exp());
            if factor != 1.0 {
                self.camera.get_or_insert(fit).zoom_at(field, at, factor);
            }
        }
        let map = Map {
            field,
            camera: self.camera.unwrap_or(fit),
            grid,
            clock,
            g,
            plant: &self.plant,
            roster,
            p,
            pen: ui.painter().with_clip_rect(field.intersect(ui.clip_rect())),
            chosen,
        };
        map.floor();
        let mut hit = Hit::default();
        if !self.plant.racks.is_empty() {
            map.paint(ui, &mut hit);
            if heading.width() > ui_row(520.0) {
                let mut counts = format!("{}   /   {}", plural(hit.racks, "rack"), plural(hit.agents, "agent"));
                if hit.alerts != 0 {
                    counts.push_str(&format!("   /   {}", plural(hit.alerts, "alert")));
                }
                paint_cached_text(
                    ui.painter(),
                    heading.right_center() - vec2(18.0, 0.0),
                    Align2::RIGHT_CENTER,
                    counts,
                    ui_mono(12.0),
                    if hit.alerts > 0 { p.status_warning } else { p.foreground_muted },
                );
            }
        } else {
            center(&map.pen, field, "No agents in view", 14.0, p.foreground_muted);
        }
        if let Some(at) = hit.clicked {
            view.selected = Some(g.bodies[at].id.clone());
            view.follows = false;
            chosen = Some(at);
            open |= hit.open;
            ui.ctx().request_repaint();
        } else if canvas.clicked() {
            view.selected = None;
            view.follows = false;
            chosen = None;
        }
        if let Some(at) = chosen.or(hit.preview) {
            let (enter, close) = map.inspector(ui, info, at, chosen.is_some());
            open |= enter;
            if close {
                view.selected = None;
                view.follows = false;
                ui.ctx().request_repaint();
            }
            if open && !g.bodies[at].archived {
                return Some(g.bodies[at].id.clone());
            }
        } else {
            map.legend(ui, info);
        }
        None
    }

    fn toolbar(&mut self, scene: &mut Scene<'_>, ui: &mut Ui, bar: Rect, now: f64) -> Rect {
        let p = scene.p;
        let controls = egui::UiBuilder::new()
            .max_rect(bar.shrink2(vec2(10.0, 0.0)))
            .layout(egui::Layout::right_to_left(egui::Align::Center));
        ui.scope_builder(controls, |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            scene.mode_menu(ui);
            let view = &mut scene.graph.view;
            let label = if view.archived { "Hide archived agents" } else { "Show archived agents" };
            if IconButton::new(Icon::Archive, label).active(view.archived).show(ui, &p).clicked() {
                view.archived = !view.archived;
                let g = &scene.graph.galaxy;
                if !view.archived
                    && view.selected.take_if(|id| g.find(id).is_some_and(|i| g.bodies[i].archived)).is_some()
                {
                    view.follows = false;
                }
            }
            scene.show_project_filter(ui, now);
            if IconButton::new(Icon::Maximize2, "Fit cluster").shortcut("F").show(ui, &p).clicked() {
                self.camera = None;
            }
            let speed = TextButton::new(ButtonKind::Ghost, SPEEDS[self.speed].1).icon(Icon::Gauge).show(ui, &p);
            let speed = widgets::tooltip(speed, &p, "Replay speed", None);
            egui::Popup::menu(&speed).align(egui::RectAlign::BOTTOM_END).show(|ui| {
                ui.set_width(ui_row(145.0));
                menu_caption(ui, &p, "Replay speed");
                for i in [3, 4, 0, 1, 2] {
                    let row = MenuRow { label: SPEEDS[i].1, selected: self.speed == i, ..Default::default() };
                    if menu_row(ui, &p, row).clicked() {
                        self.speed = i;
                        ui.close();
                    }
                }
            });
            let room = ui.available_rect_before_wrap();
            if room.width() > 82.0 {
                paint_icon(ui, Icon::Server, room.left_center() + vec2(14.0, 0.0), 18.0, p.dot_running);
                let name = scene.graph.galaxy.only().map_or_else(
                    || "Sortie".to_owned(),
                    |s| format!("Sortie  /  {}", scene.graph.galaxy.systems[s].name),
                );
                let end = if room.width() > ui_row(520.0) { room.right() - ui_row(300.0) } else { room.right() };
                text(ui.painter(), room.with_min_x(room.left() + 33.0).with_max_x(end), &name, 17.0, p.foreground);
            }
            room
        })
        .inner
    }
}

fn navigate(ui: &Ui, roster: &Roster, g: &Galaxy, clock: Clock, selected: Option<usize>, free: bool) -> Option<usize> {
    if egui::Popup::is_any_open(ui.ctx()) {
        return None;
    }
    let delta = if let Some(key) = ScrollKey::pending(ui.ctx()) {
        ScrollKey::clear(ui.ctx());
        match key {
            ScrollKey::Page(by) => BAYS as isize * by as isize,
            ScrollKey::Line(by) => by as isize,
            ScrollKey::End(by) => roster.order.len() as isize * by as isize,
        }
    } else if free {
        let pressed = |key| ui.input_mut(|i| i.consume_key(Modifiers::NONE, key));
        if pressed(Key::ArrowRight) {
            1
        } else if pressed(Key::ArrowLeft) {
            -1
        } else {
            0
        }
    } else {
        0
    };
    if delta == 0 {
        return None;
    }
    let shown: Vec<_> = roster.order.iter().copied().filter(|&i| g.bodies[i].created <= clock.second()).collect();
    let at = shown.iter().position(|&i| Some(i) == selected).unwrap_or(0);
    shown.get(at.saturating_add_signed(delta).min(shown.len().saturating_sub(1))).copied()
}

#[derive(Default)]
struct Hit {
    racks: usize,
    agents: usize,
    alerts: usize,
    preview: Option<usize>,
    clicked: Option<usize>,
    open: bool,
}

struct Map<'a> {
    field: Rect,
    camera: Camera2,
    grid: Grid,
    clock: Clock,
    g: &'a Galaxy,
    plant: &'a Plant,
    roster: &'a Roster,
    pen: Painter,
    p: Palette,
    chosen: Option<usize>,
}

// Soft falloff in one triangle fan. Shared by the radar and the optical transceivers.
fn halo(mesh: &mut Mesh, at: Pos2, radius: f32, tint: Color32) {
    let base = mesh.vertices.len() as u32;
    mesh.colored_vertex(at, tint);
    let steps = if radius > 40.0 { 48 } else { 12 };
    for i in 0..=steps {
        mesh.colored_vertex(at + Vec2::angled(TAU * i as f32 / steps as f32) * radius, tint.gamma_multiply(0.0));
        if i > 0 {
            mesh.add_triangle(base, base + i, base + i + 1);
        }
    }
}

fn wire(p: Palette, kind: LinkKind) -> Color32 {
    match kind {
        LinkKind::Started => p.dot_warning.lerp_to_gamma(p.status_warning, 0.15),
        LinkKind::Wrote => p.dot_running.lerp_to_gamma(p.dot_success, 0.24),
    }
}

impl Map<'_> {
    fn floor(&self) {
        let (pen, r, p) = (&self.pen, self.field, self.p);
        let c = r.center() + self.camera.offset;
        let ice = wire(p, LinkKind::Wrote);
        let mut mesh = Mesh::default();
        let bg = if p.dark { p.surface_sidebar } else { p.surface2 };
        mesh.add_colored_rect(r, bg.lerp_to_gamma(p.dot_running, 0.035));
        let radius = r.width().hypot(r.height()) * 0.5;
        halo(&mut mesh, r.center(), radius, ice.gamma_multiply(0.13));
        let step = 32.0 * self.camera.zoom * 2.0_f32.powf(-self.camera.zoom.log2().floor());
        let start = r.min + vec2((c.x - r.left()).rem_euclid(step), (c.y - r.top()).rem_euclid(step));
        let faint = p.foreground.gamma_multiply(0.045);
        for x in 0..=(r.width() / step) as u32 {
            let x = start.x + x as f32 * step;
            mesh.add_colored_rect(Rect::from_min_size(pos2(x, r.top()), vec2(1.0, r.height())), faint);
            for y in 0..=(r.height() / step) as u32 {
                let y = start.y + y as f32 * step;
                if x == start.x {
                    mesh.add_colored_rect(Rect::from_min_size(pos2(r.left(), y), vec2(r.width(), 1.0)), faint);
                }
                mesh.add_colored_rect(Rect::from_center_size(pos2(x, y), Vec2::splat(2.0)), ice.gamma_multiply(0.23));
            }
        }
        let sweep = self.clock.phase(0.48);
        if self.clock.motion {
            let base = mesh.vertices.len() as u32;
            mesh.colored_vertex(c, ice.gamma_multiply(0.045));
            for i in 0..=24 {
                let a = i as f32 / 24.0;
                let at = c + Vec2::angled(sweep - 0.8 * (1.0 - a)) * radius;
                mesh.colored_vertex(at, ice.gamma_multiply(a * a * 0.12));
                if i > 0 {
                    mesh.add_triangle(base, base + i, base + i + 1);
                }
            }
        }
        pen.add(Shape::mesh(mesh));
        for scale in [0.33, 0.61, 0.9] {
            pen.circle_stroke(c, radius * scale, Stroke::new(1.0, ice.gamma_multiply(0.13)));
        }
        if self.clock.motion {
            pen.line_segment([c, c + Vec2::angled(sweep) * radius], Stroke::new(1.0, ice.gamma_multiply(0.25)));
        }
        // Clock ticks and paired traces on the perimeter of the backplane.
        for side in [-1.0, 1.0] {
            let x = r.center().x + side * (r.width() * 0.5 - 12.0);
            for i in 0..(r.height() / 13.0) as i32 {
                let at = pos2(x, r.top() + 8.0 + i as f32 * 13.0);
                let width = if i % 5 == 0 { 8.0 } else { 3.0 };
                pen.line_segment([at, at - vec2(side * width, 0.0)], Stroke::new(1.0, ice.gamma_multiply(0.38)));
            }
            for edge in [-1.0, 1.0] {
                let start = pos2(x, r.center().y + edge * (r.height() * 0.5 - 8.0));
                let d = vec2(-side, -edge);
                for i in 0..4 {
                    let n = i as f32 * 7.0;
                    let at = start + d * vec2(30.0 + n, 126.0 - n);
                    let end = start + d * vec2(126.0 + 23.0 * i as f32, 8.0 + n);
                    let points =
                        vec![at, start + d * vec2(30.0 + n, 51.0 + n), start + d * vec2(73.0 + n, 8.0 + n), end];
                    let line = Stroke::new(1.0, ice.gamma_multiply(0.21));
                    pen.add(Shape::line(points, line));
                    pen.circle_stroke(at, 2.5, line);
                    pen.circle_filled(end, 2.0, line.color);
                }
            }
        }
    }

    fn paint(&self, ui: &Ui, hit: &mut Hit) {
        let racks = &self.plant.racks;
        let visible = || self.grid.visible(self.field, self.camera, racks.len());
        let in_view = |r: usize| {
            let cell = Rect::from_center_size(self.grid.center(r).to_pos2(), vec2(PITCH, self.grid.pitch));
            self.camera.rect(self.field, cell).intersects(self.field)
        };
        for rack in visible() {
            for &i in &racks[rack].members {
                if self.g.bodies[i].created > self.clock.second() {
                    continue;
                }
                for &idx in &self.plant.slots[i].links {
                    let link = &self.g.links[idx];
                    // Draw once, also when only the sending rack is in the viewport.
                    if i != link.to && in_view(self.plant.slots[link.to].rack) {
                        continue;
                    }
                    let focus = self.chosen.is_some_and(|j| link.to == j || link.from == Some(j));
                    if link.rank >= MOST_LINES && !focus || link.count_at(self.clock.second()) == 0 {
                        continue;
                    }
                    self.fiber(link, focus);
                }
            }
        }
        for rack in visible() {
            if racks[rack].first <= self.clock.second() {
                self.rack(ui, hit, rack);
            }
        }
    }

    // Each column reserves a service aisle on either side. Local cables fold
    // back on the same rack. Cross-row runs use the gutter above the source.
    fn route(&self, link: &Link) -> Vec<Pos2> {
        let slot = |i: usize| &self.plant.slots[i];
        let grid = self.grid;
        let port = |i: usize, side: f32| {
            let blade = grid.blade(self.plant, i);
            let reach = WIDTH * 0.5 + if side > 0.0 { 19.0 } else { 2.0 };
            blade.center() + vec2(side * reach, if link.kind == LinkKind::Started { -7.0 } else { 7.0 })
        };
        let dest = slot(link.to);
        let lane = 22.0 + 6.0 * dest.bay as f32;
        let Some(from) = link.from else {
            let b = port(link.to, 1.0);
            let a = pos2(b.x, grid.blade(self.plant, link.to).top() - dest.bay as f32 * SLOT - 28.0);
            return vec![
                a,
                a + vec2(lane, 0.0),
                a + vec2(lane + 8.0, 8.0),
                b + vec2(lane + 8.0, -8.0),
                b + vec2(lane, 0.0),
                b,
            ];
        };
        let src = slot(from);
        let dx = grid.center(dest.rack).x - grid.center(src.rack).x;
        let side = if dx != 0.0 {
            dx.signum()
        } else if link.kind == LinkKind::Started {
            -1.0
        } else {
            1.0
        };
        let a = port(from, side);
        let b = port(link.to, if dx == 0.0 { side } else { -side });
        if dx == 0.0 || (dx.abs() == PITCH && src.rack / grid.columns == dest.rack / grid.columns) {
            let x = if dx == 0.0 { a.x + side * lane } else { (a.x + b.x) * 0.5 + side * (lane - 34.0) };
            let h = ((b.y - a.y) * 0.5).clamp(-10.0, 10.0);
            if h == 0.0 {
                return vec![a, b];
            }
            let turn = side * h.abs();
            return vec![
                a,
                pos2(x - turn, a.y),
                pos2(x, a.y + h),
                pos2(x, b.y - h),
                pos2(x + if dx == 0.0 { -turn } else { turn }, b.y),
                b,
            ];
        }
        let y = grid.center(src.rack).y - grid.pitch * 0.5 + 12.0 + dest.bay as f32 * 4.0;
        let (x1, x2, k) = (a.x + side * lane, b.x - side * lane, 8.0 * side);
        let h = (b.y - y).signum() * 8.0;
        vec![
            a,
            pos2(x1 - k, a.y),
            pos2(x1, a.y - 8.0),
            pos2(x1, y + 8.0),
            pos2(x1 + k, y),
            pos2(x2 - k, y),
            pos2(x2, y + h),
            pos2(x2, b.y - h),
            pos2(x2 + k, b.y),
            b,
        ]
    }

    fn fiber(&self, link: &Link, focus: bool) {
        let mut path = self.route(link);
        for point in &mut path {
            *point = self.camera.screen(self.field, *point);
        }
        let pen = &self.pen;
        let tint = wire(self.p, link.kind);
        let z = self.camera.zoom;
        let offline = |i| self.clock.archived(&self.g.bodies[i], &self.plant.slots[i]);
        let dark = offline(link.to) || link.from.is_some_and(offline);
        let strength = if focus {
            1.0
        } else if dark {
            0.23
        } else if self.chosen.is_some() {
            0.3
        } else {
            0.73
        };
        let w = if link.kind == LinkKind::Started { 2.3 } else { 1.55 };
        if z > 0.35 {
            pen.add(Shape::line(path.clone(), Stroke::new(7.0 * z, tint.gamma_multiply(0.14 * strength))));
        }
        pen.add(Shape::line(path.clone(), Stroke::new((w * z).max(0.8), tint.gamma_multiply(strength))));
        if dark || !self.clock.motion {
            return;
        }
        let mut light = Mesh::default();
        for way in self.clock.packets(link) {
            let at = point_along(&path, way);
            let head = tint.lerp_to_gamma(self.p.foreground, 0.58);
            halo(&mut light, at, 18.0 * z.max(0.55), tint.gamma_multiply(0.8));
            for i in 0..5 {
                let t = way - i as f32 * 0.027;
                if t < 0.0 {
                    break;
                }
                let pos = point_along(&path, t);
                let width = (4.8 - i as f32 * 0.68) * z.max(0.55);
                light.add_colored_rect(Rect::from_center_size(pos, Vec2::splat(width)), head);
            }
            for (at, phase) in [(path[0], way * 3.0), (path[path.len() - 1], (way - 0.68) * 3.125)] {
                if (0.0..1.0).contains(&phase) {
                    let glow = tint.gamma_multiply(1.0 - phase);
                    pen.circle_stroke(at, (5.0 + phase * 20.0) * z, Stroke::new(1.8, glow));
                    halo(&mut light, at, z * 18.0, glow);
                }
            }
        }
        if !light.is_empty() {
            pen.add(Shape::mesh(light));
        }
    }
}

/// Constant distance per tick, including on the short chamfers.
fn point_along(path: &[Pos2], way: f32) -> Pos2 {
    let length: f32 = path.windows(2).map(|s| s[0].distance(s[1])).sum();
    let mut left = way * length;
    for s in path.windows(2) {
        let leg = s[0].distance(s[1]);
        if left <= leg && leg > 0.0 {
            return s[0].lerp(s[1], left / leg);
        }
        left -= leg;
    }
    path[path.len() - 1]
}

impl Map<'_> {
    fn rack(&self, ui: &Ui, hit: &mut Hit, id: usize) {
        let (pen, p, z) = (&self.pen, self.p, self.camera.zoom);
        let rack = &self.plant.racks[id];
        let face = self.camera.rect(self.field, self.grid.face(id, rack.members.len()));
        if !face.expand(19.0 * z).intersects(self.field) {
            return;
        }
        hit.racks += 1;
        let d = vec2(18.0, -14.0) * z;
        let ice = wire(p, LinkKind::Wrote);
        let steel = p.surface3.lerp_to_gamma(p.dot_running, 0.14);
        let edge = p.foreground.gamma_multiply(0.29);
        let lid = face.translate(d);
        let under = if p.dark { p.surface_sidebar } else { p.foreground_extra_muted };
        pen.rect_filled(face.translate(vec2(5.0, 7.0) * z).expand(4.0 * z), 4, under.gamma_multiply(0.22));
        for (a, b, color) in [
            (face.left_top(), face.right_top(), steel),
            (face.right_top(), face.right_bottom(), p.surface4.lerp_to_gamma(p.surface0, 0.50)),
        ] {
            pen.add(Shape::convex_polygon(vec![a, a + d, b + d, b], color, Stroke::new(1.0, edge)));
        }
        pen.rect_filled(face, 3, p.surface1.lerp_to_gamma(p.dot_running, 0.06));
        outline(pen, face, 3, 1.0, edge);
        let mut mesh = Mesh::default();
        if z > 0.44 {
            for i in 0..14 {
                let at = lid.left_top() + vec2(12.0 + i as f32 * 6.0, 3.0) * z;
                pen.line_segment([at, at - d * 0.55], Stroke::new(2.5 * z, under.gamma_multiply(0.78)));
            }
            for i in 0..8 {
                let at = lid.right_bottom() - vec2(4.0, 12.0 + i as f32 * 5.0) * z;
                pen.line_segment([at, at - d * 0.56], Stroke::new(2.0 * z, edge));
            }
            let header = face.with_max_y(face.top() + HEADER * z);
            let tag = header.left_center() + vec2(31.0 * z, 0.0);
            let plate = Rect::from_center_size(tag, vec2(44.0, 23.0) * z);
            pen.rect_filled(plate, 2, ice.gamma_multiply(0.16));
            paint_cached_text(
                pen,
                tag,
                Align2::CENTER_CENTER,
                format!("R{:02}", id + 1),
                ui_mono((11.0 * z).clamp(8.0, 15.0)),
                p.foreground,
            );
            let label = header.with_min_x(plate.right() + 10.0 * z).with_max_x(header.right() - 48.0 * z);
            text(pen, label, &rack.name, (13.0 * z).clamp(10.0, 18.0), p.foreground);
            let bottom = face.bottom() - 9.0 * z;
            for x in [face.left() + 11.0 * z, face.right() - 11.0 * z] {
                pen.circle_filled(pos2(x, bottom), 2.2 * z, edge);
            }
            let vent = face.center().x - 31.0 * z;
            for j in 0..12 {
                let at = pos2(vent + j as f32 * 5.5 * z, bottom);
                mesh.add_colored_rect(Rect::from_center_size(at, vec2(2.5, 5.0) * z), edge);
            }
        }
        let mut load = 0.0_f32;
        let mut alarm = false;
        for &i in &rack.members {
            let b = &self.g.bodies[i];
            let r = self.camera.rect(self.field, self.grid.blade(self.plant, i));
            if b.created > self.clock.second() {
                pen.rect_filled(r, 2, under.gamma_multiply(0.25));
                continue;
            }
            let overview = z < 0.39;
            let signal = Signal::read(self.g, i, &self.plant.slots[i], self.clock, overview);
            load = load.max(signal.load);
            alarm |= self.warning(b, &signal);
            if !r.intersects(self.field) {
                continue;
            }
            hit.agents += 1;
            hit.alerts += usize::from(self.warning(b, &signal));
            let active = self.chosen == Some(i);
            let response =
                ui.interact(r.intersect(self.field), ui.scope_id().with(("sortie-blade", &b.id)), Sense::click());
            let hot = response.hovered() || response.has_focus();
            response.widget_info(|| {
                WidgetInfo::selected(
                    egui::Role::Button,
                    true,
                    active,
                    format!("{} / {} / {}", b.title, rack.name, self.status(b, &signal).1),
                )
            });
            if response.clicked() || response.double_clicked() {
                hit.clicked = Some(i);
                hit.open = response.double_clicked() || !response.clicked_by(PointerButton::Primary);
            }
            if hot {
                hit.preview = Some(i);
                response.on_hover_cursor(egui::CursorIcon::PointingHand);
            }
            if overview {
                // A whole bank of status LEDs fits into the rack mesh at this scale.
                let (tint, _) = self.status(b, &signal);
                let led = if self.warning(b, &signal) { p.dot_warning } else { tint };
                let strength = if signal.archived { 0.12 } else { 0.5 + signal.load * 0.5 };
                mesh.add_colored_rect(r, p.surface2);
                mesh.add_colored_rect(r.shrink2(vec2(35.0, 25.0) * z), led.gamma_multiply(strength));
                if active || hot {
                    pen.rect_stroke(r, 1, Stroke::new(1.5, p.dot_running), StrokeKind::Outside);
                }
            } else {
                self.blade(i, r, &signal, active, hot);
            }
        }
        let light = if alarm { p.dot_warning } else { ice };
        let pulse =
            (self.clock.phase(if alarm { 5.5 } else { 2.0 + 9.0 * f64::from(load) }) + id as f32).sin() * 0.5 + 0.5;
        let beacon = face.right_top() + vec2(-18.0, HEADER * 0.5) * z;
        halo(&mut mesh, beacon, (12.0 + 9.0 * pulse) * z.max(0.45), light.gamma_multiply(0.3 + 0.4 * pulse));
        mesh.add_colored_rect(Rect::from_center_size(beacon, vec2(8.0, 8.0) * z.max(0.3)), light);
        for i in 0..3 {
            let at = beacon - vec2(11.0 + 5.0 * i as f32, 0.0) * z;
            let lit = load * 3.0 + pulse > (i + 1) as f32;
            mesh.add_colored_rect(Rect::from_center_size(at, vec2(2.5, 8.0) * z), if lit { light } else { edge });
        }
        pen.add(Shape::mesh(mesh));
    }

    fn warning(&self, b: &Body, s: &Signal) -> bool {
        self.clock.live && !s.archived && matches!(b.status, AgentStatus::NeedsInput | AgentStatus::Failed)
    }

    fn status(&self, b: &Body, s: &Signal) -> (Color32, &'static str) {
        let p = self.p;
        if s.archived {
            return (p.foreground_extra_muted, "Archived");
        }
        if !self.clock.live {
            return if s.load > 0.1 { (p.dot_running, "Active") } else { (p.dot_idle, "Idle") };
        }
        let (_, tint, text) = body_status(p, b, p.foreground_extra_muted);
        (tint, text)
    }

    fn blade(&self, id: usize, r: Rect, signal: &Signal, active: bool, hot: bool) {
        let (pen, p, z) = (&self.pen, self.p, self.camera.zoom);
        let b = &self.g.bodies[id];
        let (tint, status) = self.status(b, signal);
        let alert = self.warning(b, signal);
        let slot = &self.plant.slots[id];
        let age = self.clock.age(b.created);
        let boot = if signal.archived {
            1.0 - slot.archive.map_or(1.0, |t| self.clock.age(t)).clamp(0.0, 1.0)
        } else {
            age.clamp(0.0, 1.0)
        };
        let led = if alert { p.dot_warning } else { tint };
        let strength = if signal.archived { 0.0 } else { signal.context.unwrap_or(0.0).max(signal.load) };
        let pulse = (self.clock.phase(4.0 + 9.0 * f64::from(strength)) + chance(b.seed) * TAU).sin() * 0.5 + 0.5;
        let cell = if signal.archived {
            p.surface0
        } else if active || hot {
            p.surface2.lerp_to_gamma(p.dot_running, 0.20)
        } else {
            p.surface2.lerp_to_gamma(tint, 0.04 + strength * 0.07)
        };
        pen.rect_filled(r, 2, cell);
        let mut mesh = Mesh::default();
        let chip = r.left_center() + vec2(19.0 * z, 0.0);
        if !signal.archived && (alert || strength > 0.0 || b.status == AgentStatus::Running && self.clock.live) {
            halo(&mut mesh, chip, z * (16.0 + pulse * 8.0), led.gamma_multiply(0.24 + pulse * 0.42));
        }
        let strip = Rect::from_center_size(chip, vec2(5.0, 34.0 * boot) * z);
        mesh.add_colored_rect(strip, led);
        let bright = if active {
            p.dot_running
        } else if hot {
            p.foreground
        } else if alert {
            led
        } else {
            p.border_accent
        };
        outline(pen, r, 2, if active || hot { 2.0 } else { 1.0 }, bright);
        let rail = wire(p, LinkKind::Wrote);
        {
            let graph = r.shrink2(vec2(13.0, 16.0) * z).with_min_x(r.right() - 83.0 * z);
            let bottom = graph.center().y + 3.0 * z;
            for (i, &level) in signal.samples.iter().enumerate() {
                let left = graph.left() + i as f32 * 5.0 * z;
                let height = (2.0 + 22.0 * level) * z;
                let bar = Rect::from_min_size(pos2(left, bottom - height), vec2(3.4 * z, height));
                mesh.add_colored_rect(bar, if level > 0.0 { rail } else { p.border_focus });
            }
            if let Some(context) = signal.context {
                let color = if context >= b.compacts.unwrap_or(0.85) { p.dot_warning } else { p.dot_success };
                let meter = graph.with_min_y(graph.bottom() - 4.0 * z);
                mesh.add_colored_rect(meter, p.border_accent);
                mesh.add_colored_rect(meter.with_max_x(meter.left() + meter.width() * context), color);
            } else if z >= 0.84 && !signal.archived && !alert {
                paint_cached_text(
                    pen,
                    graph.right_bottom() + vec2(0.0, 3.0 * z),
                    Align2::RIGHT_BOTTOM,
                    status,
                    ui_mono((10.5 * z).clamp(9.0, 14.0)),
                    p.foreground_muted,
                );
            }
            for side in [-1.0, 1.0] {
                let socket = r.center() + vec2(side * (r.width() * 0.5 + 5.0 * z), 0.0);
                mesh.add_colored_rect(Rect::from_center_size(socket, vec2(5.0, 24.0) * z), p.surface4);
                for (dy, kind) in [(-7.0, LinkKind::Started), (7.0, LinkKind::Wrote)] {
                    let at = socket + vec2(0.0, dy * z);
                    let light =
                        wire(p, kind).gamma_multiply(if signal.archived { 0.15 } else { 0.5 + pulse * strength * 0.5 });
                    mesh.add_colored_rect(Rect::from_center_size(at, vec2(3.0, 5.0) * z), light);
                }
            }
        }
        if self.clock.motion && boot > 0.0 && boot < 1.0 {
            let x = r.left() + boot * r.width();
            let strip = r.with_min_x(x - z).with_max_x(x + z);
            let glow = if signal.archived { p.dot_warning } else { rail };
            mesh.add_colored_rect(strip.expand2(vec2(6.0 * z, 0.0)), glow.gamma_multiply(0.24));
            mesh.add_colored_rect(strip, glow);
        }
        pen.add(Shape::mesh(mesh));
        let label = r.with_min_x(chip.x + 16.0 * z).with_max_x(r.right() - 92.0 * z);
        let ink = if signal.archived { p.foreground_muted } else { p.foreground };
        if z < 0.77 {
            text(pen, label, &b.title, (14.0 * z).max(10.0), ink);
            return;
        }
        let offset = vec2(0.0, 11.0 * z);
        text(pen, label.translate(-offset), &b.title, (14.0 * z).clamp(11.0, 20.0), ink);
        let parent = self.roster.nodes[id]
            .parent
            .filter(|&i| self.roster.nodes[i].position.is_some() && self.g.bodies[i].created <= self.clock.second());
        let note = if alert || signal.archived {
            status.to_owned()
        } else if let Some(i) = parent {
            format!("From {}", self.g.bodies[i].title)
        } else if let Some(context) = signal.context {
            format!("{status}  ·  {:.0}% context", context * 100.0)
        } else if b.entries.is_some() {
            format!("{} entries", format_compact_count(b.entries_at(self.clock.second()) as usize))
        } else {
            "Reading history".to_owned()
        };
        paint_truncated_text(
            pen,
            label.left(),
            label.center().y + offset.y,
            label.width(),
            &note,
            ui_font(Weight::Regular, (11.5 * z).clamp(10.0, 16.0)),
            if alert { p.status_warning } else { p.foreground_muted },
        );
    }

    fn inspector(&self, ui: &mut Ui, info: Rect, i: usize, selected: bool) -> (bool, bool) {
        let (p, g) = (self.p, self.g);
        let b = &g.bodies[i];
        let slot = &self.plant.slots[i];
        let signal = Signal::read(g, i, slot, self.clock, false);
        let (color, status) = self.status(b, &signal);
        let now = self.clock.second();
        let messages: usize = slot
            .links
            .iter()
            .map(|&j| &g.links[j])
            .filter(|l| l.kind == LinkKind::Wrote)
            .map(|l| l.count_at(now))
            .sum();
        let history = b.entries.map_or_else(
            || "Reading history".to_owned(),
            |_| format!("{} entries", grouped(b.entries_at(now) as usize)),
        );
        let mut summary =
            format!("{}  ·  {history}  ·  {}", self.plant.racks[slot.rack].name, plural(messages, "message"));
        if let Some(context) = signal.context {
            summary.push_str(&format!("  ·  {:.0}% context", context * 100.0));
        }
        let controls = egui::UiBuilder::new()
            .max_rect(info.shrink2(vec2(12.0, 0.0)))
            .layout(egui::Layout::right_to_left(egui::Align::Center));
        ui.scope_builder(controls, |ui| {
            let close = selected && IconButton::new(Icon::X, "Close inspector").show(ui, &p).clicked();
            let enter = selected
                && TextButton::new(ButtonKind::Primary, "Open agent").enabled(!b.archived).show(ui, &p).clicked();
            let r = ui.available_rect_before_wrap();
            ui.painter().circle_filled(r.left_center() + vec2(6.0, 0.0), 4.0, color);
            let label = r.with_min_x(r.left() + 20.0);
            text(ui.painter(), half(label, false), &format!("{}   /   {status}", b.title), 13.0, p.foreground);
            detail(ui.painter(), half(label, true), &summary, p.foreground_muted);
            (enter, close)
        })
        .inner
    }

    fn legend(&self, ui: &Ui, r: Rect) {
        let pen = ui.painter().with_clip_rect(r);
        let mut at = r.left_center() + vec2(16.0, 0.0);
        for (kind, label) in [(LinkKind::Started, "Provisioning"), (LinkKind::Wrote, "Messages")] {
            let color = wire(self.p, kind);
            pen.line_segment([at, at + vec2(20.0, 0.0)], Stroke::new(2.0, color));
            pen.circle_filled(at + vec2(16.0, 0.0), 3.0, color);
            let rect = paint_cached_text(
                &pen,
                at + vec2(28.0, 0.0),
                Align2::LEFT_CENTER,
                label,
                ui_font(Weight::Medium, 12.0),
                self.p.foreground_muted,
            );
            at.x = rect.right() + 24.0;
        }
        if r.right() - at.x > ui_row(340.0) {
            paint_cached_text(
                &pen,
                r.right_center() - vec2(16.0, 0.0),
                Align2::RIGHT_CENTER,
                "Drag to pan   ·   Scroll to zoom   ·   Double-click to open",
                ui_font(Weight::Regular, 12.0),
                self.p.foreground_muted,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_graph::{HistoryRead, Speaker, Talk};
    use crate::config::AppConfig;
    use crate::protocol::{AgentSnapshot, AgentUsage};
    use crate::state::{ActiveView, AgentEntry};
    use crate::ui::shader::offscreen;
    use egui::{Event, FullOutput};

    struct Lab {
        ctx: egui::Context,
        state: AppState,
        first: i64,
        tick: f64,
        size: Vec2,
    }

    impl Lab {
        fn new(theme: ThemeKind) -> Self {
            let ctx = egui::Context::default();
            fastframe_icons::install::<Icon>(&ctx);
            egui_extras::install_image_loaders(&ctx);
            let text = fastframe_text::detect();
            let mut fonts = fastframe_fonts::FontSetup::default()
                .primary(fastframe_fonts::Primary::Inter)
                .system_fallbacks(false)
                .definitions();
            text.apply_to(&mut fonts);
            ctx.set_fonts(fonts);
            crate::theme::apply_theme(&ctx, theme, &text);
            let config = AppConfig { agent_graph_mode: GraphMode::Sortie, ..Default::default() };
            let mut state = AppState::new("ws://127.0.0.1:1/ws".to_owned(), None, theme, text, None, config);
            let first = jiff::Timestamp::now().as_second() - 120;
            let stamp = |s| jiff::Timestamp::from_second(first + s).unwrap().to_string();
            for (i, (project, title, parent)) in [
                ("Navigation", "Flight director", None),
                ("Navigation", "Guidance", Some(0)),
                ("Navigation", "Rendezvous", Some(0)),
                ("Navigation", "Orbital relay", Some(1)),
                ("Telemetry", "Spectrum", Some(0)),
                ("Telemetry", "Ground station", Some(4)),
                ("Telemetry", "Downlink", Some(4)),
                ("Payload", "Survey control", Some(4)),
                ("Payload", "Imaging", Some(7)),
                ("Payload", "Sampler", Some(7)),
                ("Payload", "Diagnostics", None),
            ]
            .into_iter()
            .enumerate()
            {
                let id = i.to_string();
                let snap = AgentSnapshot {
                    id: id.clone(),
                    title: Some(title.into()),
                    cwd: format!("/lab/{project}"),
                    created_at: Some(stamp(6 * i as i64)),
                    updated_at: Some(stamp(119)),
                    archived_at: (i == 10).then(|| stamp(100)),
                    pending_permissions: (i == 8).then(|| vec![Default::default()]),
                    labels: parent.map(|n: usize| [("paseo.parent-agent-id".into(), n.to_string())].into()),
                    status: match i {
                        2 => "error",
                        3 | 6 => "idle",
                        _ => "running",
                    }
                    .into(),
                    last_usage: Some(AgentUsage {
                        context_window_used_tokens: Some(13 + i as u64 * 8),
                        context_window_max_tokens: Some(100),
                        ..Default::default()
                    }),
                    ..Default::default()
                };
                state.agents.insert(id.clone(), AgentEntry::from_snapshot(snap, None));
                let from = if i % 3 == 0 { Speaker::You } else { Speaker::Agent(((i + 3) % 10).to_string()) };
                let talks = [77, 86, 116 + i as i64 % 4].map(|t| Talk {
                    from: from.clone(),
                    at: first + t,
                    text: "Status".into(),
                });
                let mut entries = 0;
                let growth = (0..14)
                    .map(|j| {
                        entries += (j * 7 + i as u64 * 3) % 9;
                        (first + 65 + j as i64 * 4, entries)
                    })
                    .collect();
                state
                    .graph
                    .learn(id, Some(HistoryRead { entries, talks: talks.to_vec(), growth, ..Default::default() }));
            }
            state.rebuild_sorted_agents();
            state.open_view(ActiveView::AgentGraph);
            Self { ctx, state, first, tick: 0.0, size: vec2(1360.0, 800.0) }
        }

        fn frame(&mut self, events: Vec<Event>) -> FullOutput {
            let mut out = self.render(events);
            out.textures_delta.clear();
            out
        }

        fn render(&mut self, events: Vec<Event>) -> FullOutput {
            self.tick += 1.0 / 60.0;
            motion::tick(self.tick, true);
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
                time: Some(self.tick),
                events,
                ..Default::default()
            };
            self.ctx.run_ui(input, |ui| show_agent_graph(ui, &mut self.state))
        }

        fn click(&mut self, at: Pos2) -> FullOutput {
            self.frame(vec![Event::PointerMoved(at)]);
            self.frame(vec![button(at, true)]);
            self.frame(vec![button(at, false)])
        }
    }

    fn button(pos: Pos2, pressed: bool) -> Event {
        Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE }
    }

    fn label(frame: &FullOutput, value: &str) -> Option<Pos2> {
        frame.shapes.iter().find_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.text() == value => Some(t.pos + t.galley.size() * 0.5),
            _ => None,
        })
    }

    #[test]
    fn packets_respect_both_ends_of_the_window_and_follow_cable_distance() {
        let mut link = Link::new(Some(0), 1, LinkKind::Wrote);
        link.times = vec![70, 90, 97, 97, 101];
        let clock = Clock { now: 100.0, unit: 10.0, live: false, motion: true };
        let positions: Vec<_> = clock.packets(&link).collect();
        assert_eq!(positions.len(), 3);
        assert!((positions[0] - 3.0 / 13.5).abs() < 0.001);
        assert_eq!(positions[0], positions[1]);
        assert!(positions[2] > positions[0]);
        assert_eq!(Clock { now: 69.99, ..clock }.packets(&link).count(), 0);
        assert_eq!(Clock { now: 70.0, ..clock }.packets(&link).next(), Some(0.0));
        assert_eq!(Clock { now: 83.5, ..clock }.packets(&link).count(), 0);
        let path = [Pos2::ZERO, pos2(10.0, 0.0), pos2(10.0, 30.0)];
        assert_eq!(point_along(&path, 0.5), pos2(10.0, 10.0));
        assert_eq!(point_along(&path, 1.0), path[2]);
    }

    #[test]
    fn rewind_filters_creation_traffic_archive_and_live_only_telemetry() {
        let mut lab = Lab::new(ThemeKind::HexuDark);
        lab.frame(vec![]);
        let graph = &mut lab.state.graph;
        let g = &graph.galaxy;
        let child = g.find("2").unwrap();
        let expired = g.find("10").unwrap();
        let plant = &graph.view.roster.sortie.plant;
        let clock = Clock { now: lab.first as f64 + 62.0, unit: 4.0, live: false, motion: true };
        let read = |i: usize, clock| Signal::read(g, i, &plant.slots[i], clock, false);
        let now = Clock { now: lab.first as f64 + 120.0, live: true, ..clock };
        assert_eq!(read(child, now).context, Some(0.29));
        assert_eq!(read(child, clock).context, None);
        assert_eq!(read(child, clock).samples[SAMPLES - 1], 0.0);
        assert!(read(child, clock).load < 0.01);
        assert!(read(child, now).load > 0.0);
        assert!(!read(expired, clock).archived);
        assert!(read(expired, Clock { now: lab.first as f64 + 100.0, ..clock }).archived);
        assert_eq!(read(expired, now).load, 0.0);
        graph.view.selected = Some("2".into());
        graph.view.time = Some(lab.first as f64 + 13.0);
        let after = lab.frame(vec![]);
        assert!(label(&after, "Rendezvous").is_some());
        assert!(label(&after, "Open agent").is_some());
        assert!(label(&after, "Failed").is_none());
        lab.state.graph.view.time = Some(lab.first as f64 + 11.0);
        let before = lab.frame(vec![]);
        assert!(label(&before, "Rendezvous").is_none());
        assert!(label(&before, "Open agent").is_none());
        assert!(label(&before, "Guidance").is_some());
    }

    #[test]
    fn real_scrubber_plays_pauses_scales_speed_and_returns_to_live() {
        let mut lab = Lab::new(ThemeKind::Light);
        let frame = lab.frame(vec![]);
        assert!(label(&frame, "Live").is_some());
        let rect = lab.state.graph.view.rect;
        let play = pos2(rect.center().x - 336.0, rect.bottom() - MARGIN - BAR_HEIGHT * 0.5);
        let bar = play + vec2(24.0 + 568.0 * 0.25, 0.0);
        lab.click(bar);
        let paused = lab.state.graph.view.time.unwrap();
        assert!((paused - lab.first as f64 - 30.0).abs() < 2.0);
        let paused_frame = lab.frame(vec![]);
        assert_eq!(lab.state.graph.view.time, Some(paused));
        assert!(label(&paused_frame, "Imaging").is_none());
        lab.click(play);
        assert!(lab.state.graph.view.playing);
        lab.frame(vec![]);
        let normal = lab.state.graph.view.time.unwrap() - paused;
        assert!(normal > 0.0);
        lab.click(play);
        assert!(!lab.state.graph.view.playing);
        lab.state.graph.view.time = Some(paused);
        lab.state.graph.view.roster.sortie.speed = 1;
        lab.click(play);
        lab.frame(vec![]);
        assert!((lab.state.graph.view.time.unwrap() - paused - normal * 2.0).abs() < 0.001);
        lab.click(play + vec2(648.0, 0.0));
        assert_eq!(lab.state.graph.view.time, None);
        assert!(!lab.state.graph.view.playing);
    }

    #[test]
    fn anchor_drag_selection_and_double_click_use_the_same_projection() {
        let mut lab = Lab::new(ThemeKind::Light);
        let frame = lab.frame(vec![]);
        let anchor = label(&frame, "Guidance").unwrap();
        let camera = Camera2 { zoom: 0.7, offset: vec2(125.0, -37.0) };
        let mut moved = camera;
        let view = lab.state.graph.view.rect;
        moved.zoom_at(view, anchor, 2.5);
        assert!((moved.world(view, anchor) - camera.world(view, anchor)).length() < 0.001);
        let start = pos2(40.0, 170.0);
        let delta = vec2(47.0, 38.0);
        lab.frame(vec![Event::PointerMoved(start), button(start, true)]);
        lab.frame(vec![Event::PointerMoved(start + delta)]);
        let shifted = lab.frame(vec![button(start + delta, false)]);
        let target = label(&shifted, "Guidance").unwrap();
        assert!((target - anchor - delta).length() < 1.0);
        lab.click(target);
        assert_eq!(lab.state.graph.view.selected.as_deref(), Some("1"));
        lab.click(target);
        assert_eq!(lab.state.active_view, ActiveView::Conversation);
        assert_eq!(lab.state.selected_agent_id.as_deref(), Some("1"));
    }

    #[test]
    fn pinch_zoom_survives_history_refresh_but_refits_a_project() {
        let mut lab = Lab::new(ThemeKind::HexuDark);
        let initial = lab.frame(vec![]);
        let anchor = label(&initial, "Spectrum").unwrap();
        lab.frame(vec![Event::PointerMoved(anchor), Event::Zoom(1.7)]);
        let scale = lab.state.graph.view.roster.sortie.camera.unwrap().zoom;
        assert!(scale > 1.4);
        lab.state.graph.view.invalidate_roster();
        lab.frame(vec![]);
        assert_eq!(lab.state.graph.view.roster.sortie.camera.unwrap().zoom, scale);
        lab.state.graph.galaxy.show_only(Some(1));
        lab.frame(vec![]);
        assert!(lab.state.graph.view.roster.sortie.camera.is_none());
    }

    #[test]
    fn camera_culls_invisible_rows_and_the_missing_tail_of_a_rack_row() {
        let grid = Grid { columns: 40, rows: 30, pitch: 460.0 };
        let field = Rect::from_min_size(pos2(70.0, 40.0), vec2(900.0, 620.0));
        for rack in [0, 430, 1181] {
            let camera = Camera2 { zoom: 1.3, offset: -grid.center(rack) * 1.3 };
            let visible: Vec<_> = grid.visible(field, camera, 1182).collect();
            assert!(visible.contains(&rack));
            assert!(visible.len() <= 9);
            assert!(visible.iter().all(|&r| r < 1182));
        }
    }

    #[test]
    fn topology_is_reused_until_membership_or_scope_changes() {
        let mut lab = Lab::new(ThemeKind::Light);
        lab.frame(vec![]);
        let plant = &lab.state.graph.view.roster.sortie.plant;
        let version = plant.version;
        let address = plant.racks[0].members.as_ptr();
        assert_eq!(plant.racks.len(), 3);
        lab.state.graph.view.time = Some(lab.first as f64);
        lab.frame(vec![]);
        let plant = &lab.state.graph.view.roster.sortie.plant;
        assert_eq!(plant.version, version);
        assert_eq!(plant.racks[0].members.as_ptr(), address);
        lab.state.graph.galaxy.show_only(Some(0));
        lab.frame(vec![]);
        let plant = &lab.state.graph.view.roster.sortie.plant;
        assert!(plant.version > version);
        assert_eq!(plant.racks.len(), 1);
        lab.state.graph.galaxy.show_only(None);
        lab.state.graph.view.archived = false;
        lab.frame(vec![]);
        let plant = &lab.state.graph.view.roster.sortie.plant;
        assert_eq!(plant.racks.iter().map(|r| r.members.len()).sum::<usize>(), 10);
    }

    #[test]
    fn dark_and_light_cluster_frames_reach_the_renderer() {
        let Some(render) = offscreen::render_state() else { return };
        // Switch themes on the same window so retained galleys keep their font atlas.
        let mut lab = Lab::new(ThemeKind::HexuDark);
        let size = lab.size;
        let mut picture = |theme| {
            lab.state.palette = Palette::for_theme(theme);
            crate::theme::apply_theme(&lab.ctx, theme, &lab.state.text_rendering);
            let frame = lab.render(vec![]);
            let title = label(&frame, "Flight director");
            let legend = label(&frame, "Provisioning");
            let pixels = offscreen::pixels(&lab.ctx, &render, frame, size, eframe::wgpu::Color::default());
            // A text shape alone does not guarantee that its glyphs reached the GPU.
            for at in [title.unwrap(), legend.unwrap()] {
                let x = at.x as usize;
                let y = at.y as usize;
                let ink = (y - 7..=y + 7).any(|row| {
                    (x - 24..=x + 24).any(|col| {
                        let red = pixels[(row * size.x as usize + col) * 4];
                        if lab.state.palette.dark { red > 135 } else { red < 125 }
                    })
                });
                assert!(ink, "missing text at {at:?} in {theme:?}");
            }
            pixels
        };
        let dark = picture(ThemeKind::HexuDark);
        let light = picture(ThemeKind::Light);
        let (mean, _) = offscreen::compare("sortie", &dark, &light, size);
        assert!(mean > 75.0);
    }
}
