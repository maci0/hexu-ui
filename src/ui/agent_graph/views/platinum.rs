//! A workstation on the graph clock. World coordinates are independent of the
//! galaxy camera, so changing views preserves both framing and the playhead.
use super::*;
use egui::emath::GuiRounding as _;
use std::collections::HashMap;

const WIDTH: f32 = 248.0;
const HEIGHT: f32 = 124.0;
const TITLE: f32 = 26.0;
const PITCH: f32 = WIDTH + 32.0;
const SPEEDS: [(f64, &str); 5] = [(1.0, "1×"), (2.0, "2×"), (4.0, "4×"), (0.25, "0.25×"), (0.5, "0.5×")];

#[derive(Default)]
pub(in crate::ui::agent_graph) struct Desktop {
    speed: usize,
    camera: Option<Camera2d>,
    project: Option<usize>,
    layout: DesktopLayout,
}

#[derive(Clone, Copy)]
struct Clock {
    // Use the same historical second as Scene::time for counts, and the
    // fractional playhead for motion. Pausing freezes even a half-open window.
    time: i64,
    now: f64,
    unit: f64,
    moves: bool,
}

impl Clock {
    fn new(scene: &Scene<'_>) -> Self {
        let (first, last) = scene.graph.galaxy.span;
        let time = scene.graph.view.time;
        Self {
            time: scene.time(),
            now: time.unwrap_or_else(|| jiff::Timestamp::now().as_microsecond() as f64 / 1e6),
            unit: if time.is_some() { ((last - first) as f64 / REPLAY_SECS).max(1.0) } else { 1.0 },
            moves: motion::effect(motion::Effect::GraphAndArena),
        }
    }

    fn live(self) -> bool {
        self.time == i64::MAX
    }

    fn phase(self, at: i64, duration: f64) -> Option<f32> {
        let age = (self.now - at as f64) / self.duration(duration);
        (self.moves && (0.0..1.0).contains(&age)).then_some(age as f32)
    }

    fn duration(self, seconds: f64) -> f64 {
        // Live snapshot times have second precision. Leave a full second for
        // that rounding so even a launch at the end of a second is visible.
        if self.live() { seconds + 1.0 } else { seconds * self.unit }
    }

    fn cycle(self, body: &Body) -> f32 {
        if self.moves { ((self.now / self.unit + 6.0 * f64::from(chance(body.seed))) % 60.0) as f32 } else { 0.0 }
    }

    fn working(self, body: &Body) -> bool {
        let before = self.time.saturating_sub((self.unit * 1.5).ceil() as i64);
        body.entries_at(self.time) > body.entries_at(before)
    }
}

#[derive(Clone, Copy, Debug)]
struct Camera2d {
    origin: Pos2,
    zoom: f32,
}

impl Camera2d {
    fn fit(field: Rect, extent: Vec2, overview: bool) -> Self {
        let room = (field.size() - Vec2::splat(24.0)).max(Vec2::splat(1.0));
        let scale = (room / extent.max(Vec2::splat(1.0))).min_elem();
        let zoom = scale.clamp(if overview { 0.04 } else { 0.58 }, 1.35);
        let origin = field.center() - extent * (0.5 * zoom);
        Self { origin: origin.max(field.min + Vec2::splat(8.0)), zoom }
    }

    fn screen(self, rect: Rect) -> Rect {
        Rect::from_min_size(self.origin + rect.min.to_vec2() * self.zoom, rect.size() * self.zoom)
    }

    fn world(self, at: Pos2) -> Pos2 {
        ((at - self.origin) / self.zoom).to_pos2()
    }

    fn zoom_at(&mut self, at: Pos2, factor: f32) {
        let anchor = self.world(at);
        self.zoom = (self.zoom * factor).clamp(0.04, 3.0);
        self.origin = at - anchor.to_vec2() * self.zoom;
    }

    fn reveal(&mut self, field: Rect, rect: Rect) {
        if !field.contains_rect(self.screen(rect)) {
            self.origin = field.center() - rect.center().to_vec2() * self.zoom;
        }
    }
}

struct Zone {
    name: String,
    members: Vec<usize>,
    frame: Rect,
}

impl Zone {
    fn folder(&self) -> Rect {
        Rect::from_min_size(self.frame.min + vec2(12.0, 7.0), vec2(26.0, 21.0))
    }
}

struct Process {
    zone: usize,
    frame: Rect,
    archive: Option<i64>,
    links: Vec<usize>,
    parent: Option<usize>,
    lineage: String,
}

/// One spatial index for the current roster, including its workspace and filter
/// revisions. Repack only at births, completed window shades and column changes.
/// A rewind across a boundary invalidates the same interval as a forward seek.
#[derive(Default)]
struct DesktopLayout {
    version: u64,
    columns: usize,
    unit: f64,
    live: bool,
    valid: std::ops::Range<f64>,
    processes: Vec<Option<Process>>,
    zones: Vec<Zone>,
    order: Vec<usize>,
    by_y: Vec<usize>,
    extent: Vec2,
    focus: Option<usize>,
    #[cfg(test)]
    builds: usize,
}

impl DesktopLayout {
    fn process(&self, i: usize) -> &Process {
        self.processes[i].as_ref().unwrap()
    }

    fn sync(&mut self, scene: &Scene<'_>, roster: &Roster, clock: Clock, field: Rect) {
        let aspect = field.width() / field.height().max(1.0);
        let columns = ((roster.order.len() as f32 * aspect * 0.62).sqrt().ceil() as usize)
            .clamp(1, ((field.width() / 166.0) as usize).clamp(2, 10));
        let unit = if clock.moves { clock.unit } else { 0.0 };
        let now = clock.now;
        let folding = if clock.moves { clock.duration(SHADE) } else { 0.0 };
        if self.version == roster.version
            && self.columns == columns
            && self.unit == unit
            && self.live == clock.live()
            && self.valid.contains(&now)
        {
            return;
        }

        let g = &scene.graph.galaxy;
        *self = Self {
            version: roster.version,
            columns,
            unit,
            live: clock.live(),
            #[cfg(test)]
            builds: self.builds + 1,
            valid: f64::NEG_INFINITY..f64::INFINITY,
            ..Default::default()
        };
        self.processes.resize_with(g.bodies.len(), || None);
        let mut boundary = |at: f64| {
            if at > now {
                self.valid.end = self.valid.end.min(at);
            } else {
                self.valid.start = self.valid.start.max(at);
            }
        };
        let mut groups = HashMap::new();
        for &i in &roster.order {
            let b = &g.bodies[i];
            boundary(b.created as f64);
            if b.created > clock.time {
                continue;
            }
            // When a long desktop cannot fit legibly, frame a live job or
            // the latest launch. A user-controlled camera always takes priority.
            let priority = |b: &Body| {
                (
                    clock.live() && !b.archived && matches!(b.status, AgentStatus::Running | AgentStatus::NeedsInput),
                    !clock.live() || !b.archived,
                    b.created,
                )
            };
            if self.focus.is_none_or(|j| priority(b) > priority(&g.bodies[j])) {
                self.focus = Some(i);
            }
            let owner = b.provider_parent.as_ref().unwrap_or(&b.id);
            let snapshot = scene.graph.entry(&scene.state.agents, owner).map(|a| &a.snapshot);
            let workspace = snapshot.and_then(|s| s.workspace_id.as_deref());
            let zone = *groups.entry((b.system, workspace)).or_insert_with(|| {
                let project = &g.systems[b.system].name;
                let name = workspace
                    .map(|id| scene.state.workspaces.get(id).map_or(id, |w| w.title.as_deref().unwrap_or(&w.name)))
                    .filter(|s| !s.is_empty() && *s != project)
                    .map_or_else(|| project.clone(), |name| format!("{project} / {name}"));
                let index = self.zones.len();
                self.zones.push(Zone { name, members: Vec::new(), frame: Rect::NOTHING });
                index
            });
            let archive = b.archived.then(|| {
                snapshot
                    .and_then(|s| s.archived_at.as_deref()?.parse::<jiff::Timestamp>().ok())
                    .map_or(b.updated, jiff::Timestamp::as_second)
                    .max(b.created)
            });
            if let Some(at) = archive {
                boundary(at as f64 + folding);
            }
            let parent = roster.nodes[i]
                .parent
                .filter(|&j| roster.nodes[j].position.is_some() && g.bodies[j].created <= clock.time);
            let lineage = parent.map_or_else(
                || {
                    if b.provider.is_empty() { "Independent".into() } else { b.provider.clone() }
                },
                |j| format!("From {}", g.bodies[j].title),
            );
            self.zones[zone].members.push(i);
            self.order.push(i);
            self.processes[i] =
                Some(Process { zone, frame: Rect::NOTHING, archive, links: Vec::new(), parent, lineage });
        }
        for (k, link) in g.links.iter().enumerate() {
            if self.processes[link.to].is_none() || link.from.is_some_and(|j| self.processes[j].is_none()) {
                continue;
            }
            self.processes[link.to].as_mut().unwrap().links.push(k);
            if let Some(j) = link.from {
                self.processes[j].as_mut().unwrap().links.push(k);
            }
        }

        // Pack small workspaces side by side. Shaded windows occupy only a
        // title bar, with a separate row so they never obscure a running job.
        let (mut x, mut y, mut bottom) = (0, 0.0, 0.0);
        for zone in &mut self.zones {
            let wide = zone.members.len().min(columns);
            if x + wide > columns {
                x = 0;
                y = bottom + 20.0;
            }
            let left = x as f32 * PITCH;
            let mut top = y + 42.0;
            for shaded in [false, true] {
                let mut n = 0;
                let height = if shaded { TITLE } else { HEIGHT };
                for &i in &zone.members {
                    let process = self.processes[i].as_mut().unwrap();
                    if process.archive.is_some_and(|at| at as f64 + folding <= now) != shaded {
                        continue;
                    }
                    let col = n % wide;
                    let offset = vec2(col as f32 * PITCH, (n / wide) as f32 * (height + 26.0) + (col % 3) as f32 * 6.0);
                    process.frame = Rect::from_min_size(pos2(left + 12.0, top) + offset, vec2(WIDTH, height));
                    n += 1;
                }
                top += n.div_ceil(wide) as f32 * (height + 26.0);
            }
            zone.frame = Rect::from_min_max(pos2(left, y), pos2(left + wide as f32 * PITCH - 8.0, top));
            self.extent = self.extent.max(zone.frame.max.to_vec2());
            bottom = self.extent.y;
            x += wide;
        }
        self.by_y.clone_from(&self.order);
        self.by_y.sort_unstable_by_key(|&i| self.processes[i].as_ref().unwrap().frame.top() as i32);
    }

    fn visible_zones(&self, camera: Camera2d, field: Rect) -> &[Zone] {
        let top = camera.world(field.min).y;
        let bottom = camera.world(field.max).y;
        // Zones share a top within a shelf. The last shelf starting above
        // the viewport can contain one tall workspace that is still visible.
        let first = self.zones.partition_point(|zone| zone.frame.top() < top);
        let first = if first == 0 {
            0
        } else {
            let shelf = self.zones[first - 1].frame.top();
            self.zones.partition_point(|zone| zone.frame.top() < shelf)
        };
        let end = self.zones.partition_point(|zone| zone.frame.top() < bottom);
        &self.zones[first..end]
    }

    fn visible(&self, camera: Camera2d, field: Rect) -> impl Iterator<Item = usize> + '_ {
        let top = camera.world(field.min).y;
        let bottom = camera.world(field.max).y;
        let start = self.by_y.partition_point(|&i| self.process(i).frame.top() + HEIGHT < top);
        self.by_y[start..]
            .iter()
            .copied()
            .take_while(move |&i| self.process(i).frame.top() < bottom)
            .filter(move |&i| camera.screen(self.process(i).frame).intersects(field))
    }
}

const SHADE: f64 = 0.45;
const FLIGHT: f64 = 1.5;

/// Pixel-aligned facets, drawn in batches. Derive both edges from the current
/// palette, including on themes whose surfaces are translucent.
struct Chrome {
    mesh: Mesh,
    ppp: f32,
    light: Color32,
    dark: Color32,
    rim: Color32,
    face: Color32,
}

impl Chrome {
    fn new(paint: &Painter, p: Palette) -> Self {
        let (paper, ink) = if p.dark { (p.foreground, p.surface0) } else { (p.surface0, p.foreground) };
        let face = p.surface2.to_opaque().lerp_to_gamma(p.foreground, if p.dark { 0.08 } else { 0.04 });
        let light = face.lerp_to_gamma(paper.to_opaque(), if p.dark { 0.4 } else { 1.0 });
        let dark = face.lerp_to_gamma(ink.to_opaque(), 0.55);
        Self { mesh: Mesh::default(), ppp: paint.ctx().pixels_per_point(), light, dark, rim: ink.to_opaque(), face }
    }

    fn fill(&mut self, r: Rect, color: Color32) {
        if r.is_positive() {
            self.mesh.add_colored_rect(r.round_to_pixels(self.ppp), color);
        }
    }

    fn box_at(&mut self, r: Rect, color: Color32, inset: bool) {
        let w = 1.0 / self.ppp;
        let (hi, lo) = if inset { (self.dark, self.light) } else { (self.light, self.dark) };
        self.fill(r, self.rim);
        let inner = r.shrink(w);
        self.fill(inner, lo);
        self.fill(inner.with_max_y(inner.top() + w), hi);
        self.fill(inner.with_max_x(inner.left() + w), hi);
        self.fill(inner.shrink(w), color);
    }

    fn computer(&mut self, r: Rect, tint: Color32, status: AgentStatus, blink: bool) {
        let s = r.width() / 40.0;
        let tile = |x, y, w, h| Rect::from_min_size(r.min + vec2(x, y) * s, vec2(w, h) * s);
        self.box_at(tile(3.0, 36.0, 34.0, 8.0), self.dark, false);
        self.box_at(tile(0.0, 0.0, 40.0, 40.0), self.face, false);
        self.box_at(tile(5.0, 5.0, 30.0, 24.0), self.light.lerp_to_gamma(tint, 0.55), true);
        for x in [13.0, 24.0] {
            self.fill(tile(x, 12.0, 3.0, if blink { 1.0 } else { 5.0 }), self.rim);
        }
        let sad = matches!(status, AgentStatus::Failed | AgentStatus::RateLimited);
        self.fill(tile(16.0, if sad { 20.0 } else { 22.0 }, 8.0, 2.0), self.rim);
        if status != AgentStatus::NeedsInput {
            for x in [14.0, 24.0] {
                self.fill(tile(x, if sad { 22.0 } else { 20.0 }, 2.0, 2.0), self.rim);
            }
        }
        self.fill(tile(18.0, 33.0, 15.0, 2.0), self.rim);
        self.fill(tile(6.0, 32.0, 5.0, 4.0), if blink { self.light } else { tint });
    }

    fn folder(&mut self, r: Rect, tint: Color32) {
        self.box_at(r.with_max_x(r.center().x), tint, false);
        self.box_at(r.with_min_y(r.top() + r.height() * 0.18), tint, false);
        self.box_at(r.with_min_y(r.top() + r.height() * 0.37), self.light.lerp_to_gamma(tint, 0.6), false);
    }

    fn finish(self, painter: &Painter) {
        painter.add(Shape::mesh(self.mesh));
    }
}

fn wallpaper(paint: &Painter, field: Rect, camera: Camera2d, p: Palette) {
    let blue = p.dot_running.lerp_to_gamma(p.dot_success, 0.45);
    let desk = p.surface0.to_opaque().lerp_to_gamma(blue, if p.dark { 0.26 } else { 0.36 });
    let dot = desk.lerp_to_gamma(p.foreground, 0.19);
    let mut mesh = Mesh::default();
    mesh.add_colored_rect(field, desk);
    let step = (24.0 * camera.zoom).clamp(16.0, 48.0);
    let offset = camera.origin - field.min;
    let start = vec2(offset.x.rem_euclid(step), offset.y.rem_euclid(step));
    let mut y = field.top() + start.y;
    while y < field.bottom() {
        let mut x = field.left() + start.x;
        while x < field.right() {
            let point = pos2(x, y).round();
            mesh.add_colored_rect(Rect::from_min_size(point, Vec2::splat(1.0)), dot);
            x += step;
        }
        y += step;
    }
    paint.add(Shape::mesh(mesh));
}

fn workspace(paint: &Painter, zone: &Zone, camera: Camera2d, p: Palette) {
    let r = camera.screen(zone.frame);
    if !paint.clip_rect().intersects(r) {
        return;
    }
    let z = camera.zoom;
    paint.rect_filled(r, 0, p.surface0.gamma_multiply(0.15));
    outline(paint, r, 0, 1.0, p.foreground.gamma_multiply(0.22));
    if z < 0.32 {
        return;
    }
    let folder = camera.screen(zone.folder());
    let mut chrome = Chrome::new(paint, p);
    chrome.folder(folder, p.dot_running);
    chrome.finish(paint);
    let row = r.with_max_y(r.top() + 36.0 * z).shrink2(vec2(12.0 * z, 0.0));
    let count = paint_cached_text(
        paint,
        row.right_center(),
        Align2::RIGHT_CENTER,
        format!("{:02}", zone.members.len()),
        ui_mono(12.0 * z),
        p.foreground,
    );
    paint_truncated_text(
        paint,
        folder.right() + 8.0 * z,
        row.center().y,
        count.left() - folder.right() - 16.0 * z,
        &zone.name,
        ui_font(Weight::Bold, 14.0 * z),
        p.foreground,
    );
}

fn shade(process: &Process, clock: Clock) -> f32 {
    let Some(at) = process.archive.filter(|&at| at <= clock.time) else { return 0.0 };
    clock.phase(at, SHADE).map_or(1.0, smooth)
}

fn window_rect(process: &Process, clock: Clock, camera: Camera2d) -> Rect {
    let r = process.frame;
    let h = egui::lerp(HEIGHT..=TITLE, shade(process, clock));
    camera.screen(r.with_max_y(r.top() + h))
}

/// An orthogonal pipe with a constant-speed packet, including through corners.
struct Pipe([Pos2; 4]);

impl Pipe {
    fn between(a: Rect, b: Rect) -> Self {
        let d = b.center() - a.center();
        // Carry longer runs in the gutters so a sibling in the middle
        // cannot appear to be the source of a spawn or a message.
        let gap = 0.035 * b.width();
        if d.x.abs() > b.width() * 1.5 && d.y.abs() < b.height() {
            let y = a.top().min(b.top()) - gap;
            Self([a.center_top(), pos2(a.center().x, y), pos2(b.center().x, y), b.center_top()])
        } else if d.y.abs() > a.height().max(b.height()) * 1.5 && d.x.abs() < b.width() * 0.5 {
            let x = a.right().max(b.right()) + gap;
            Self([a.right_center(), pos2(x, a.center().y), pos2(x, b.center().y), b.right_center()])
        } else if d.x.abs() > d.y.abs() && (a.right() <= b.left() || b.right() <= a.left()) {
            let (a, b) =
                if d.x > 0.0 { (a.right_center(), b.left_center()) } else { (a.left_center(), b.right_center()) };
            let x = (a.x + b.x) * 0.5;
            Self([a, pos2(x, a.y), pos2(x, b.y), b])
        } else {
            let (a, b) =
                if d.y > 0.0 { (a.center_bottom(), b.center_top()) } else { (a.center_top(), b.center_bottom()) };
            let y = (a.y + b.y) * 0.5;
            Self([a, pos2(a.x, y), pos2(b.x, y), b])
        }
    }

    fn point(&self, t: f32) -> Pos2 {
        let mut distance = self.0.windows(2).map(|s| s[0].distance(s[1])).sum::<f32>() * t;
        for pair in self.0.windows(2) {
            let length = pair[0].distance(pair[1]);
            if length > 0.0 && distance < length {
                return pair[0].lerp(pair[1], distance / length);
            }
            distance -= length;
        }
        self.0[3]
    }

    fn draw(&self, paint: &Painter, color: Color32, edge: Color32) {
        for (w, tint) in [(4.0, edge), (2.0, color)] {
            paint.add(Shape::line(self.0.to_vec(), Stroke::new(w, tint)));
        }
        for at in [self.0[0], self.0[3]] {
            paint.rect_filled(Rect::from_center_size(at, Vec2::splat(7.0)), 0, edge);
            paint.rect_filled(Rect::from_center_size(at, Vec2::splat(4.0)), 0, color);
        }
    }
}

fn envelope(paint: &Painter, at: Pos2, p: Palette) {
    let r = Rect::from_center_size(at.round(), vec2(18.0, 13.0));
    paint.rect_filled(r.expand(4.0), 5, p.dot_warning.gamma_multiply(0.22));
    paint.rect_filled(r, 0, p.surface0.to_opaque().lerp_to_gamma(p.dot_warning, 0.45));
    outline(paint, r, 0, 1.0, p.foreground);
    paint.add(Shape::line(
        vec![r.left_top(), r.center() + vec2(0.0, 1.0), r.right_top()],
        Stroke::new(1.5, p.foreground),
    ));
}

struct Desk<'a> {
    g: &'a Galaxy,
    layout: &'a DesktopLayout,
    camera: Camera2d,
    clock: Clock,
    paint: Painter,
    p: Palette,
    selected: Option<usize>,
}

impl Desk<'_> {
    fn rect(&self, i: usize) -> Rect {
        window_rect(self.layout.process(i), self.clock, self.camera)
    }

    fn source(&self, from: Option<usize>, to: usize) -> Rect {
        from.map_or_else(
            || self.camera.screen(self.layout.zones[self.layout.process(to).zone].folder()),
            |i| self.rect(i),
        )
    }

    // Bound simultaneous envelopes per route. In replay the suffix is enough
    // to reconstruct even a direct seek from Live into the middle of a burst.
    fn packets(&self, link: &Link, count: usize) -> [Option<f32>; 3] {
        let mut phases = [None; 3];
        if link.kind == LinkKind::Wrote && self.clock.moves {
            if self.clock.live() {
                let flights = self.g.flights.iter().rev().filter(|f| f.from == link.from && f.to == link.to);
                for (slot, flight) in phases.iter_mut().zip(flights) {
                    *slot = Some(flight.way);
                }
            } else {
                for (slot, &at) in phases.iter_mut().zip(link.times[..count].iter().rev()) {
                    *slot = self.clock.phase(at, FLIGHT);
                }
            }
        }
        phases
    }

    fn bus(&self, visible: &[usize]) -> Vec<Pos2> {
        let mut packets = Vec::new();
        let mut left = MOST_LINES;
        for &i in visible {
            for &k in &self.layout.process(i).links {
                let link = &self.g.links[k];
                if i != link.to && self.rect(link.to).intersects(self.paint.clip_rect()) {
                    continue;
                }
                let count = link.count_at(self.clock.time);
                if count == 0 {
                    continue;
                }
                let focus = self.selected.is_some_and(|j| j == link.to || Some(j) == link.from);
                let phases = self.packets(link, count);
                let sending = phases[0].is_some();
                if !sending && !focus && link.kind == LinkKind::Wrote {
                    continue;
                }
                let pipe = Pipe::between(self.source(link.from, link.to), self.rect(link.to));
                let wire = if sending {
                    self.p.dot_warning
                } else if focus {
                    self.p.dot_running
                } else {
                    self.p.foreground_muted
                };
                pipe.draw(&self.paint, wire, self.p.surface0.to_opaque());
                for t in phases.into_iter().flatten() {
                    packets.push(pipe.point(t));
                }
                left -= 1;
                if left == 0 {
                    return packets;
                }
            }
        }
        packets
    }

    fn launch(&self, i: usize) -> bool {
        let process = self.layout.process(i);
        let Some(t) = self.clock.phase(self.g.bodies[i].created, 0.7) else { return false };
        let src = self.source(process.parent, i);
        let dest = self.rect(i);
        for offset in [0.0, 0.1, 0.2] {
            let step = (t - offset) / 0.8;
            if (0.0..1.0).contains(&step) {
                let r = src.lerp_towards(&dest, smooth(step));
                outline(&self.paint, r.expand(1.0), 0, 1.0, self.p.surface0);
                outline(&self.paint, r, 0, 1.0, self.p.foreground);
            }
        }
        true
    }
}

impl Desk<'_> {
    fn activity(&self, i: usize) -> (usize, &str) {
        let mut count = 0;
        let mut latest = (i64::MIN, "");
        for &k in &self.layout.process(i).links {
            let link = &self.g.links[k];
            if link.kind == LinkKind::Wrote {
                let n = link.count_at(self.clock.time);
                count += n;
                if link.to == i && n > 0 && link.times[n - 1] > latest.0 {
                    latest = (link.times[n - 1], link.text_at(self.clock.time));
                }
            }
        }
        (count, latest.1)
    }

    fn status(&self, i: usize) -> (AgentStatus, Color32, &'static str) {
        let b = &self.g.bodies[i];
        if shade(self.layout.process(i), self.clock) > 0.0 {
            return (AgentStatus::Idle, self.p.foreground_muted, "Archived");
        }
        if self.clock.live() {
            let (_, tint, label) = body_status(self.p, b, self.p.foreground_muted);
            return (b.status, tint, label);
        }
        if self.clock.working(b) {
            (AgentStatus::Running, self.p.dot_running, "Working")
        } else {
            (AgentStatus::Idle, self.p.foreground_muted, "Idle")
        }
    }

    fn window(&self, i: usize, hot: bool) -> bool {
        let r = self.rect(i);
        let b = &self.g.bodies[i];
        let mut layer = self.paint.clone();
        if let Some(t) = self.clock.phase(b.created, 0.7) {
            layer.multiply_opacity(0.25 + 0.75 * smooth(t));
        }
        let (p, paint, z) = (self.p, &layer, self.camera.zoom);
        let process = self.layout.process(i);
        let focused = self.selected == Some(i);
        let (status, tint, label) = self.status(i);
        let work = status == AgentStatus::Running;
        let alert = status == AgentStatus::NeedsInput;
        let cycle = self.clock.cycle(b);
        let mut chrome = Chrome::new(paint, p);
        if z >= 0.3 {
            let quads = if work { 192 } else { 120 };
            chrome.mesh.reserve_vertices(quads * 4);
            chrome.mesh.reserve_triangles(quads * 2);
        }
        let face = chrome.face;
        let lit = face.lerp_to_gamma(p.dot_running, 0.21);
        let title_fill = if focused || hot { lit } else { face };
        let title = r.with_max_y(r.top() + TITLE * z);
        let tile = |x, y, w, h| Rect::from_min_size(r.min + vec2(x, y) * z, vec2(w, h) * z);
        let shade = shade(process, self.clock);
        let moving = work || alert || (0.0 < shade && shade < 1.0);
        chrome.fill(r.translate(vec2(3.0, 4.0) * z), chrome.rim.gamma_multiply(0.55));
        if focused || hot {
            chrome.fill(r.expand(2.0), if focused { p.dot_running } else { p.foreground_muted });
        }
        chrome.box_at(r, face, false);
        if z < 0.3 {
            chrome.fill(title.shrink(1.0), tint);
            chrome.finish(paint);
            return moving;
        }
        chrome.fill(title.shrink(2.0), title_fill);
        let name = truncated_galley(paint, &b.title, ui_font(Weight::Bold, 13.5 * z), p.foreground, (WIDTH - 68.0) * z);
        let gap = name.size().x * 0.5 + 7.0 * z;
        let ridges = title.shrink2(vec2(25.0 * z, 0.0));
        let edge = if focused { p.foreground } else { chrome.dark };
        for side in [ridges.with_max_x(title.center().x - gap), ridges.with_min_x(title.center().x + gap)] {
            for stripe in 0..6 {
                let at = side.left_center() + vec2(0.0, (stripe as f32 - 2.5) * 3.0 * z);
                let line = Rect::from_min_size(at, vec2(side.width(), z));
                chrome.fill(line, edge);
                chrome.fill(line.translate(vec2(0.0, z)), chrome.light);
            }
        }
        chrome.box_at(tile(7.0, 6.0, 13.0, 13.0), tint, true);
        // The disk flashes on history writes and incoming mail.
        let writing = work || self.g.flights.iter().any(|flight| flight.to == i);
        let flash = writing && self.clock.moves && (cycle * 2.0).fract() < 0.4;
        chrome.fill(tile(WIDTH - 20.0, 6.0, 13.0, 13.0), chrome.rim);
        chrome.fill(tile(WIDTH - 18.0, 7.0, 9.0, 5.0), if flash { p.dot_warning } else { chrome.light });
        chrome.fill(tile(WIDTH - 12.0, 7.0, 2.0, 4.0), chrome.rim);
        chrome.fill(tile(WIDTH - 18.0, 14.0, 9.0, 4.0), if flash { tint } else { face });
        if shade > 0.0 {
            chrome.finish(paint);
            paint.galley((title.center() - name.size() * 0.5).round(), name, p.foreground);
            return moving;
        }
        chrome.box_at(tile(5.0, TITLE, WIDTH - 10.0, 68.0), p.surface1.to_opaque(), true);
        let blink = cycle % 6.0;
        if !moving && self.clock.live() && self.clock.moves {
            let next = if blink < 0.16 { 0.16 } else { 6.0 };
            paint.ctx().request_repaint_after(Duration::from_secs_f32(next - blink));
        }
        chrome.computer(tile(17.0, 38.0, 40.0, 44.0), tint, status, self.clock.moves && blink < 0.16);
        let row = |y| tile(70.0, y, WIDTH - 86.0, 18.0);
        let mut status_line = row(33.0);
        if alert {
            let pulse = 0.30 + 0.10 * (cycle * std::f32::consts::PI).sin();
            chrome.box_at(status_line.expand(2.0 * z), face.lerp_to_gamma(p.dot_warning, pulse), false);
            let sign = status_line.left_center() + vec2(12.0 * z, 0.0);
            let triangle = [vec2(0.0, -7.0), vec2(8.0, 6.0), vec2(-8.0, 6.0)];
            for v in triangle {
                chrome.mesh.colored_vertex(sign + v * z, p.dot_warning);
            }
            let last = chrome.mesh.vertices.len() as u32;
            chrome.mesh.add_triangle(last - 3, last - 2, last - 1);
            chrome.fill(tile(81.0, 39.0, 2.0, 4.0), chrome.rim);
            chrome.fill(tile(81.0, 44.0, 2.0, 2.0), chrome.rim);
            status_line.set_left(status_line.left() + 26.0 * z);
        }
        let bar = tile(70.0, 77.0, WIDTH - 86.0, 8.0);
        chrome.box_at(bar, face, true);
        let track = bar.shrink(1.5 * z);
        if work {
            chrome.fill(track, tint);
            let step = 13.0 * z;
            for band in -1..=13 {
                for dy in 0..5 {
                    let dx = (band as f32 + (cycle * 1.8).fract()) * step - dy as f32 * z;
                    let stripe = Rect::from_min_size(track.min + vec2(dx, dy as f32 * z), vec2(6.0 * z, z));
                    chrome.fill(stripe.intersect(track), chrome.light.lerp_to_gamma(tint, 0.28));
                }
            }
        } else if let Some(f) = b.context.filter(|_| self.clock.live()) {
            chrome.fill(track.with_max_x(track.left() + f * track.width()), tint);
        }
        let terminal = tile(5.0, 97.0, WIDTH - 10.0, 22.0);
        chrome.box_at(terminal, p.surface0.to_opaque(), true);
        chrome.finish(paint);
        paint.galley((title.center() - name.size() * 0.5).round(), name, p.foreground);
        text(paint, status_line, label, 13.0 * z, p.foreground);
        text(paint, row(54.0), &process.lineage, 12.0 * z, p.foreground_muted);
        let (messages, latest) = self.activity(i);
        let line = if !latest.is_empty() {
            format!("> {latest}")
        } else if b.entries.is_some() {
            let count = format_compact_count(b.entries_at(self.clock.time) as usize);
            format!("> {count} entries  {messages} msg")
        } else {
            format!("> {}", plural(messages, "message"))
        };
        let left = terminal.left() + 7.0 * z;
        let used = paint_truncated_text(
            paint,
            left,
            terminal.center().y,
            terminal.width() - 22.0 * z,
            &line,
            ui_mono(11.5 * z),
            p.foreground,
        );
        if work && cycle.fract() < 0.6 {
            paint.rect_filled(
                Rect::from_center_size(pos2(left + used + 5.0 * z, terminal.center().y), vec2(6.0, 11.0) * z),
                0,
                tint,
            );
        }
        moving
    }
}

fn strip(ui: &mut Ui, p: Palette, r: Rect, contents: impl FnOnce(&mut Ui)) {
    let mut chrome = Chrome::new(ui.painter(), p);
    chrome.box_at(r, chrome.face, false);
    chrome.finish(ui.painter());
    let inner = r.shrink2(vec2(10.0, 0.0));
    ui.scope_builder(
        egui::UiBuilder::new().max_rect(inner).layout(egui::Layout::right_to_left(egui::Align::Center)),
        |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            contents(ui);
        },
    );
}

impl Desktop {
    fn menu(&mut self, ui: &mut Ui, scene: &mut Scene<'_>, r: Rect, now: f64) -> bool {
        let p = scene.p;
        let mut fit = false;
        strip(ui, p, r, |ui| {
            scene.mode_menu(ui);
            let view = &mut scene.graph.view;
            let tip = if view.archived { "Hide archived agents" } else { "Show archived agents" };
            if IconButton::new(Icon::Archive, tip).active(view.archived).show(ui, &p).clicked() {
                view.archived = !view.archived;
                if !view.archived && view.selected.as_ref().is_some_and(|id| scene.graph.archived.contains_key(id)) {
                    view.selected = None;
                    view.follows = false;
                }
                self.camera = None;
            }
            scene.show_project_filter(ui, now);
            if self.project != scene.graph.galaxy.only() {
                self.project = scene.graph.galaxy.only();
                self.camera = None;
            }
            fit = IconButton::new(Icon::Maximize2, "Show everything").shortcut("F").show(ui, &p).clicked();
            let speed = TextButton::new(ButtonKind::Secondary, SPEEDS[self.speed].1).show(ui, &p);
            let speed = widgets::tooltip(speed, &p, "Replay speed", None);
            egui::Popup::menu(&speed).align(egui::RectAlign::BOTTOM_END).gap(4.0).show(|ui| {
                ui.set_width(ui_row(140.0));
                menu_caption(ui, &p, "Replay speed");
                for i in [3, 4, 0, 1, 2] {
                    let row = MenuRow { label: SPEEDS[i].1, selected: self.speed == i, ..Default::default() };
                    if menu_row(ui, &p, row).clicked() {
                        self.speed = i;
                        ui.close();
                    }
                }
            });
            let space = ui.available_rect_before_wrap();
            let mut chrome = Chrome::new(ui.painter(), p);
            if space.width() > 36.0 {
                let face = Rect::from_center_size(space.left_center() + vec2(16.0, 0.0), vec2(26.0, 29.0));
                chrome.computer(face, p.dot_running, AgentStatus::Idle, false);
                chrome.finish(ui.painter());
            }
            let brand = space.with_min_x(space.left() + 38.0);
            text(ui.painter(), brand, "Platinum", 16.0, p.foreground);
            if brand.width() > ui_row(310.0) {
                let state = if scene.graph.view.playing {
                    "Playing"
                } else if scene.graph.view.time.is_some() {
                    "Paused"
                } else {
                    "Live"
                };
                let project = scene.graph.galaxy.only().map_or("All projects", |i| &scene.graph.galaxy.systems[i].name);
                detail(
                    ui.painter(),
                    brand.with_min_x(brand.left() + ui_row(94.0)),
                    &format!("{state}   /   {project}"),
                    p.foreground_muted,
                );
            }
        });
        fit
    }
}

impl Desk<'_> {
    fn inspector(&self, ui: &mut Ui, r: Rect, choose: &mut Option<usize>, open: &mut bool) {
        let p = self.p;
        strip(ui, p, r, |ui| {
            let Some(i) = self.selected else {
                let mut space = ui.available_rect_before_wrap();
                if space.width() > ui_row(460.0) {
                    let info = format!(
                        "{}   /   {:.0}%",
                        plural(self.layout.order.len(), "process"),
                        self.camera.zoom * 100.0
                    );
                    let info = paint_cached_text(
                        ui.painter(),
                        space.right_center(),
                        Align2::RIGHT_CENTER,
                        info,
                        ui_mono(12.0),
                        p.foreground,
                    );
                    space.set_right(info.left() - 12.0);
                }
                let hint = if space.width() >= ui_row(440.0) {
                    "Drag to pan   ·   Scroll to zoom   ·   Double-click to open an agent"
                } else {
                    "Drag to pan   ·   Scroll to zoom"
                };
                detail(ui.painter(), space, hint, p.foreground);
                return;
            };
            let b = &self.g.bodies[i];
            let process = self.layout.process(i);
            if TextButton::new(ButtonKind::Primary, "Open agent").enabled(!b.archived).show(ui, &p).clicked() {
                *open = true;
            }
            if let Some(parent) = process.parent
                && IconButton::new(Icon::ChevronUp, "Go to parent").show(ui, &p).clicked()
            {
                *choose = Some(parent);
            }
            let space = ui.available_rect_before_wrap().shrink2(vec2(4.0, 1.0));
            let (_, tint, label) = self.status(i);
            let title = format!("{}   /   {label}", b.title);
            ui.painter().rect_filled(Rect::from_center_size(space.left_center(), Vec2::splat(8.0)), 0, tint);
            let space = space.with_min_x(space.left() + 12.0);
            text(ui.painter(), half(space, false), &title, 13.0, p.foreground);
            let zone = &self.layout.zones[process.zone];
            let count = format_compact_count(b.entries_at(self.clock.time) as usize);
            let messages = plural(self.activity(i).0, "message");
            let mut info = format!("{}   ·   {}   ·   {count} entries   ·   {messages}", zone.name, process.lineage);
            if let Some(context) = b.context.filter(|_| self.clock.live()) {
                info.push_str(&format!("   ·   {:.0}% context", context * 100.0));
            }
            detail(ui.painter(), half(space, true), &info, p.foreground_muted);
        });
    }
}

fn navigation(ui: &Ui, layout: &DesktopLayout, selected: Option<usize>, open: &mut bool) -> Option<usize> {
    if egui::Popup::is_any_open(ui.ctx()) {
        return None;
    }
    let n = layout.order.len() as isize;
    let delta = if let Some(key) = ScrollKey::pending(ui.ctx()) {
        ScrollKey::clear(ui.ctx());
        match key {
            ScrollKey::Line(by) => by as isize,
            ScrollKey::Page(by) => by as isize * layout.columns as isize,
            ScrollKey::End(by) => by as isize * n,
        }
    } else if ui.memory(|m| m.focused().is_none()) {
        let key = |key| ui.input_mut(|i| i.consume_key(Modifiers::NONE, key));
        *open |= key(Key::Enter);
        isize::from(key(Key::ArrowRight)) - isize::from(key(Key::ArrowLeft))
    } else {
        0
    };
    if delta == 0 || n == 0 {
        return None;
    }
    let pos = selected.and_then(|i| layout.order.iter().position(|&j| i == j)).unwrap_or(0);
    Some(layout.order[pos.saturating_add_signed(delta).min(n as usize - 1)])
}

pub(in crate::ui::agent_graph) fn show(ui: &mut Ui, scene: &mut Scene<'_>) -> Option<String> {
    let mut desktop = std::mem::take(&mut scene.graph.view.platinum);
    let view = scene.view;
    let now = ui.input(|input| input.time);
    let dt = (now - scene.graph.view.drawn).clamp(0.0, 0.1);
    scene.graph.view.drawn = now;
    scene.graph.view.rect = view;
    scene.graph.view.card = Rect::NOTHING;
    let free = ui.memory(|m| m.focused().is_none()) && !egui::Popup::is_any_open(ui.ctx());
    let pressed = |key| free && ui.input_mut(|i| i.consume_key(Modifiers::NONE, key));
    let p = scene.state.palette;
    ui.painter().rect_filled(view, 0, p.surface2);
    let top = view.with_max_y(view.top() + ui_row(48.0));
    let transport = scene.time_line_rect();
    let bottom = view.with_min_y(transport.top() - ui_row(52.0)).with_max_y(transport.top() - 5.0);
    let field = view.with_min_y(top.bottom()).with_max_y(bottom.top());
    if !scene.graph.galaxy.bodies.is_empty() {
        if pressed(Key::Space) {
            scene.start_replay();
        }
        scene.play(dt * SPEEDS[desktop.speed].0);
        if transport.width() > 160.0 {
            scene.show_time_line(ui);
        }
    }
    let fit_key = pressed(Key::F);
    scene.p = p;
    ui.visuals_mut().override_text_color = Some(p.foreground);
    let fit = desktop.menu(ui, scene, top, now) || fit_key;
    let clock = Clock::new(scene);
    let graph = &mut *scene.graph;
    graph.galaxy.hide_archived = !graph.view.archived;
    if !clock.live() || !clock.moves {
        // Historical packets come directly from the timestamped links, so a
        // pause or a backwards seek never leaves a later flight in motion.
        graph.galaxy.flights.clear();
    } else {
        // Advance the graph's bounded live queue without running the offscreen
        // galaxy's collision solver or touching the positions of its bodies.
        graph.galaxy.flights.retain_mut(|flight| {
            flight.way += (dt / FLIGHT) as f32;
            flight.way < 1.0
        });
    }
    let mut roster = std::mem::take(&mut graph.view.roster);
    roster.sync(scene.state, graph);
    desktop.layout.sync(scene, &roster, clock, field);
    let graph = &mut *scene.graph;
    graph.view.roster = roster;
    let layout = &desktop.layout;
    let g = &graph.galaxy;
    let selected = graph.view.selected.as_deref().and_then(|id| g.find(id)).filter(|&i| layout.processes[i].is_some());
    let mut camera = desktop.camera.unwrap_or_else(|| {
        let mut camera = Camera2d::fit(field, layout.extent, false);
        if let Some(i) = selected.or(layout.focus) {
            camera.reveal(field, layout.process(i).frame);
        }
        camera
    });
    if fit {
        camera = Camera2d::fit(field, layout.extent, true);
        desktop.camera = Some(camera);
    }
    let mut open = false;
    let mut jump = navigation(ui, layout, selected, &mut open);
    let mut choose = None;
    let mut animate = false;
    if field.is_positive() {
        let canvas = ui.interact(field, ui.scope_id().with("platinum"), Sense::click_and_drag());
        canvas.widget_info(|| WidgetInfo::labeled(egui::Role::Image, true, "Platinum desktop"));
        if canvas.dragged() {
            camera.origin += canvas.drag_delta();
            desktop.camera = Some(camera);
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        }
        if canvas.container_contains_pointer()
            && !egui::Popup::is_any_open(ui.ctx())
            && let Some(at) = ui.input(|i| i.pointer.hover_pos())
        {
            let factor = ui.input(|i| i.zoom_delta() * (i.smooth_scroll_delta.y * 0.0024).exp());
            if factor != 1.0 {
                camera.zoom_at(at, factor);
                desktop.camera = Some(camera);
            }
        }
        let paint = ui.painter().with_clip_rect(ui.clip_rect().intersect(field));
        wallpaper(&paint, field, camera, p);
        if layout.order.is_empty() {
            let hint = if clock.live() { "No agents in view" } else { "Waiting for the first process" };
            center(&paint, field, hint, 14.0, p.foreground);
        }
        let desk = Desk { g, layout, camera, clock, paint, p, selected };
        for zone in layout.visible_zones(camera, field) {
            workspace(&desk.paint, zone, camera, p);
        }
        let visible: Vec<_> = layout.visible(camera, field).collect();
        let packets = desk.bus(&visible);
        for &i in &visible {
            let b = &g.bodies[i];
            let r = desk.rect(i).intersect(field);
            if !r.is_positive() {
                continue;
            }
            let resp = ui.interact(r, ui.scope_id().with(("platinum_window", &b.id)), Sense::click());
            resp.widget_info(|| {
                WidgetInfo::selected(
                    egui::Role::Button,
                    true,
                    selected == Some(i),
                    format!("{} · {} · {}", b.title, desk.status(i).2, layout.process(i).lineage),
                )
            });
            if resp.clicked() {
                desktop.camera = Some(camera);
                choose = Some(i);
                open |= resp.double_clicked() || !resp.clicked_by(PointerButton::Primary);
            }
            let hot = resp.hovered() || resp.has_focus();
            if !canvas.dragged() {
                resp.on_hover_cursor(egui::CursorIcon::PointingHand);
            }
            animate |= desk.window(i, hot);
        }
        for i in visible {
            animate |= desk.launch(i);
        }
        for point in packets {
            envelope(&desk.paint, point, p);
        }
        if canvas.clicked() {
            graph.view.selected = None;
            graph.view.follows = false;
        }
        desk.inspector(ui, bottom, &mut jump, &mut open);
    }
    if let Some(i) = jump {
        camera.reveal(field, layout.process(i).frame);
        desktop.camera = Some(camera);
    }
    if let Some(i) = choose.or(jump) {
        graph.view.selected = Some(g.bodies[i].id.clone());
        graph.view.follows = false;
        ui.ctx().request_repaint();
    }
    graph.view.platinum = desktop;
    if graph.view.playing || clock.live() && clock.moves && (animate || !g.flights.is_empty()) {
        motion::next_frame(ui.ctx());
    }
    choose.or(jump).or(selected).filter(|&i| open && !g.bodies[i].archived).map(|i| g.bodies[i].id.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_graph::{HistoryRead, Speaker, Talk};
    use crate::config::AppConfig;
    use crate::protocol::AgentSnapshot;
    use crate::state::{ActiveView, AgentEntry};
    use crate::ui::shader::offscreen;
    use egui::Event;

    const START: i64 = 1_767_225_600;
    const SIZE: Vec2 = vec2(1120.0, 740.0);

    struct Fixture {
        ctx: egui::Context,
        state: AppState,
        tick: f64,
    }

    fn text_at(out: &egui::FullOutput, title: &str) -> Option<Pos2> {
        out.shapes.iter().find_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.text() == title => Some(t.pos + t.galley.size() * 0.5),
            _ => None,
        })
    }

    fn button(pos: Pos2, pressed: bool) -> Event {
        Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE }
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
            let config = AppConfig { agent_graph_mode: GraphMode::Platinum, ..Default::default() };
            let mut state = AppState::new(String::new(), None, theme, rendering, None, config);
            let at = |n| jiff::Timestamp::from_second(START + n).unwrap().to_string();
            for (id, label, born, parent, workspace) in [
                ("a", "Build coordinator", 0, None, "Engine"),
                ("b", "Compiler", 10, Some("a"), "Engine"),
                ("c", "Test runner", 20, Some("a"), "Engine"),
                ("d", "Release notes", 30, None, "Manual"),
                ("e", "Copy editor", 40, Some("d"), "Manual"),
                ("f", "Old build", 50, Some("a"), "Engine"),
            ] {
                let snapshot = AgentSnapshot {
                    id: id.into(),
                    title: Some(label.into()),
                    provider: "Local".into(),
                    cwd: "/work/Studio".into(),
                    workspace_id: Some(workspace.into()),
                    created_at: Some(at(born)),
                    updated_at: Some(at(69)),
                    status: if matches!(id, "a" | "b" | "e") { "running" } else { "idle" }.into(),
                    pending_permissions: (id == "c").then(|| vec![Default::default()]),
                    archived_at: (id == "f").then(|| at(80)),
                    labels: parent.map(|p: &str| [("paseo.parent-agent-id".to_owned(), p.to_owned())].into()),
                    ..Default::default()
                };
                let entry = AgentEntry::from_snapshot(snapshot, None);
                if id == "f" {
                    state.graph.add_archived([entry]);
                } else {
                    state.agents.insert(id.into(), entry);
                }
                let talks = match id {
                    "b" => vec![Talk { from: Speaker::Agent("a".into()), at: START + 60, text: "Build ready".into() }],
                    "d" => vec![Talk { from: Speaker::You, at: START + 61, text: "Check links".into() }],
                    _ => vec![],
                };
                state.graph.learn(
                    id.into(),
                    Some(HistoryRead {
                        entries: 162,
                        growth: vec![(START + born, 1), (START + 60, 55), (START + 69, 162)],
                        talks,
                        ..Default::default()
                    }),
                );
            }
            state.rebuild_sorted_agents();
            state.open_view(ActiveView::AgentGraph);
            state.graph.sync_when_due(&state.agents, |e| e.identity().0);
            state.graph.galaxy.measure_activity(START + 120);
            Self { ctx, state, tick: 0.0 }
        }

        fn frame(&mut self, events: Vec<Event>) -> egui::FullOutput {
            let mut out = self.draw(events);
            out.textures_delta.clear();
            out
        }

        fn draw(&mut self, events: Vec<Event>) -> egui::FullOutput {
            self.tick += 1.0 / 60.0;
            motion::tick(self.tick, true);
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, SIZE)),
                time: Some(self.tick),
                events,
                ..Default::default()
            };
            self.ctx.run_ui(input, |ui| show_agent_graph(ui, &mut self.state))
        }

        fn click(&mut self, at: Pos2) -> egui::FullOutput {
            self.frame(vec![Event::PointerMoved(at)]);
            self.frame(vec![button(at, true)]);
            self.frame(vec![button(at, false)])
        }

        fn seek(&mut self, seconds: f64) -> egui::FullOutput {
            self.state.graph.view.time = Some(START as f64 + seconds);
            self.frame(vec![])
        }
    }

    #[test]
    fn historical_windows_shade_rewind_and_reuse_the_layout_between_events() {
        let mut app = Fixture::new(ThemeKind::HexuDark);
        assert!(text_at(&app.seek(9.9), "Compiler").is_none());
        assert!(text_at(&app.seek(10.0), "Compiler").is_some());
        assert!(text_at(&app.seek(59.9), "> Build ready").is_none());
        let out = app.seek(60.0);
        assert!(text_at(&out, "> Build ready").is_some());
        assert!(text_at(&out, "Waiting for you").is_none());
        let layout = || &app.state.graph.view.platinum.layout;
        assert_eq!(layout().zones.len(), 2);
        let builds = layout().builds;
        let old = app.state.graph.galaxy.find("f").unwrap();
        assert_eq!(layout().process(old).frame.height(), HEIGHT);
        app.seek(81.0);
        let desk = &app.state.graph.view.platinum.layout;
        assert_eq!(desk.builds, builds);
        let clock = Clock { time: START + 81, now: START as f64 + 81.0, unit: 4.0, moves: true };
        assert!((0.1..0.9).contains(&shade(desk.process(old), clock)));
        app.seek(82.0);
        assert_eq!(app.state.graph.view.platinum.layout.process(old).frame.height(), TITLE);
        assert_eq!(app.state.graph.view.platinum.layout.builds, builds + 1);
        let rewind = app.seek(15.0);
        assert!(text_at(&rewind, "> Build ready").is_none());
        assert_eq!(app.state.graph.view.platinum.layout.order.len(), 2);
        assert!(app.state.graph.view.platinum.layout.processes[old].is_none());
    }

    #[test]
    fn ipc_respects_direction_and_message_time_on_a_paused_or_reversed_clock() {
        let mut app = Fixture::new(ThemeKind::HexuDark);
        app.seek(63.0);
        let g = &app.state.graph.galaxy;
        let to = g.find("b").unwrap();
        let link = g.links.iter().find(|l| l.kind == LinkKind::Wrote && l.to == to).unwrap();
        let clock = Clock { time: START + 63, now: START as f64 + 63.0, unit: 4.0, moves: true };
        let mut desk = Desk {
            g,
            layout: &app.state.graph.view.platinum.layout,
            clock,
            camera: Camera2d { origin: Pos2::ZERO, zoom: 1.0 },
            paint: app.ctx.debug_painter(),
            p: app.state.palette,
            selected: None,
        };
        let source = desk.source(link.from, to);
        assert_eq!(source, desk.rect(g.find("a").unwrap()));
        assert_ne!(source, desk.source(None, to));
        let pipe = Pipe::between(source, desk.rect(to));
        assert_eq!(pipe.point(0.0), source.right_center());
        assert_eq!(pipe.point(1.0), desk.rect(to).left_center());
        let packets = |desk: &Desk<'_>| desk.packets(link, link.count_at(desk.clock.time));
        assert_eq!(packets(&desk), [Some(0.5), None, None]);
        let mut burst = link.clone();
        burst.times.extend([START + 61, START + 62, START + 70]);
        assert_eq!(
            desk.packets(&burst, burst.count_at(desk.clock.time)),
            [Some(1.0 / 6.0), Some(1.0 / 3.0), Some(0.5)]
        );
        desk.clock.moves = false;
        assert_eq!(packets(&desk), [None; 3]);
        desk.clock = Clock { time: START + 59, now: START as f64 + 59.0, ..clock };
        assert_eq!(packets(&desk), [None; 3]);
        desk.clock = Clock { time: START + 66, now: START as f64 + 66.0, ..clock };
        assert_eq!(packets(&desk), [None; 3]);
    }

    #[test]
    fn shared_transport_plays_pauses_scrubs_and_returns_to_live() {
        let mut app = Fixture::new(ThemeKind::Light);
        let out = app.frame(vec![]);
        assert!(text_at(&out, "Live").is_some());
        let view = app.state.graph.view.rect;
        let center = pos2(view.center().x, view.bottom() - MARGIN - BAR_HEIGHT * 0.5);
        let play = center - vec2(336.0, 0.0);
        app.click(play);
        assert!(app.state.graph.view.playing);
        let before = app.state.graph.view.time.unwrap();
        app.frame(vec![]);
        let step = app.state.graph.view.time.unwrap() - before;
        assert!(step > 0.0);
        app.state.graph.view.platinum.speed = 1;
        app.frame(vec![]);
        assert!((app.state.graph.view.time.unwrap() - before - step * 3.0).abs() < 1e-5);
        app.click(play);
        assert!(!app.state.graph.view.playing);
        app.click(center);
        let paused = app.state.graph.view.time.unwrap();
        assert!((65.0..67.0).contains(&(paused - START as f64)));
        app.frame(vec![]);
        assert_eq!(app.state.graph.view.time, Some(paused));
        app.click(center + vec2(312.0, 0.0));
        assert_eq!(app.state.graph.view.time, None);
    }

    #[test]
    fn drag_and_pointer_zoom_move_the_hit_target_and_double_click_opens_it() {
        let mut app = Fixture::new(ThemeKind::HexuDark);
        let at = text_at(&app.frame(vec![]), "Compiler").unwrap();
        let origin = pos2(25.0, 72.0);
        let delta = vec2(50.0, 36.0);
        app.frame(vec![Event::PointerMoved(origin)]);
        app.frame(vec![button(origin, true)]);
        app.frame(vec![Event::PointerMoved(origin + delta)]);
        let out = app.frame(vec![button(origin + delta, false)]);
        let moved = text_at(&out, "Compiler").unwrap();
        assert!((moved - at - delta).length() < 1.5);
        let before = app.state.graph.view.platinum.camera.unwrap();
        app.frame(vec![Event::PointerMoved(moved), Event::Zoom(1.4)]);
        let after = app.state.graph.view.platinum.camera.unwrap();
        assert!(after.zoom > before.zoom);
        assert!(after.world(moved).distance(before.world(moved)) < 0.01);
        app.click(moved);
        assert_eq!(app.state.graph.view.selected.as_deref(), Some("b"));
        app.click(moved);
        assert_eq!(app.state.active_view, ActiveView::Conversation);
        assert_eq!(app.state.selected_agent_id.as_deref(), Some("b"));
    }

    #[test]
    fn large_desktops_only_visit_the_rows_under_the_camera() {
        let mut app = Fixture::new(ThemeKind::Light);
        for i in 0..320 {
            let id = format!("job-{i}");
            let snapshot = AgentSnapshot {
                id: id.clone(),
                cwd: "/work/Studio".into(),
                workspace_id: Some(format!("Workspace {i}")),
                ..Default::default()
            };
            app.state.agents.insert(id, AgentEntry::from_snapshot(snapshot, None));
        }
        app.state.graph.invalidate_projects();
        app.frame(vec![]);
        let layout = &app.state.graph.view.platinum.layout;
        let field = Rect::from_min_size(Pos2::ZERO, SIZE);
        assert_eq!(layout.zones.len(), 322);
        let mut camera = Camera2d { origin: Pos2::ZERO, zoom: 1.0 };
        for y in [0.0, 540.0, layout.extent.y * 0.5, layout.extent.y - 250.0] {
            camera.origin.y = -y;
            let visible = layout.visible(camera, field).collect::<Vec<_>>();
            assert!(!visible.is_empty() && visible.len() < 32);
            let zones = layout.visible_zones(camera, field);
            assert!(zones.len() < 48);
            for &i in &layout.order {
                let process = layout.process(i);
                let shown = camera.screen(process.frame).intersects(field);
                assert_eq!(visible.contains(&i), shown);
                if shown {
                    assert!(zones.iter().any(|z| z.members.contains(&i)));
                }
            }
        }
    }

    #[test]
    fn speed_picker_and_live_packets_do_not_move_galaxy_bodies() {
        let mut app = Fixture::new(ThemeKind::Light);
        let out = app.frame(vec![]);
        app.click(text_at(&out, "1×").unwrap());
        let menu = app.frame(vec![]);
        app.click(text_at(&menu, "0.5×").unwrap());
        assert_eq!(SPEEDS[app.state.graph.view.platinum.speed].0, 0.5);
        let galaxy = &mut app.state.graph.galaxy;
        let before = galaxy.bodies.iter().map(|b| b.at).collect::<Vec<_>>();
        galaxy.replay(START + 59, START + 60);
        assert_eq!(galaxy.flights.len(), 1);
        app.frame(vec![]);
        assert!(app.state.graph.galaxy.flights[0].way > 0.0);
        assert_eq!(before, app.state.graph.galaxy.bodies.iter().map(|b| b.at).collect::<Vec<_>>());
        app.seek(20.0);
        assert!(app.state.graph.galaxy.flights.is_empty());
    }

    #[test]
    fn archived_titles_are_inspectable_but_do_not_open_a_conversation() {
        let mut app = Fixture::new(ThemeKind::Light);
        let at = text_at(&app.frame(vec![]), "Old build").unwrap();
        app.click(at);
        app.click(at);
        assert_eq!(app.state.graph.view.selected.as_deref(), Some("f"));
        assert_eq!(app.state.active_view, ActiveView::AgentGraph);
        let out = app.seek(30.0);
        assert!(text_at(&out, "Open agent").is_none());
        assert!(text_at(&out, "Old build").is_none());
    }

    #[test]
    fn live_and_replay_render_across_classic_glass_light_and_dark_themes() {
        let Some(render) = offscreen::render_state() else { return };
        for kind in
            [ThemeKind::HexuDark, ThemeKind::Light, ThemeKind::MacOs9, ThemeKind::VistaAero, ThemeKind::LiquidGlass]
        {
            let mut app = Fixture::new(kind);
            app.state.graph.view.selected = Some("b".into());
            let live = app.draw(vec![]);
            let waiting = text_at(&live, "Waiting for you").is_some();
            let live = offscreen::pixels(&app.ctx, &render, live, SIZE, eframe::wgpu::Color::default());
            assert!(waiting, "{kind:?}");
            let p = app.state.palette;
            let desktop = &live[(100 * SIZE.x as usize + 8) * 4..][..3];
            let brightness = desktop.iter().copied().map(u16::from).sum::<u16>();
            assert_eq!(brightness < 3 * 128, p.dark, "{kind:?} desktop {desktop:?}");
            app.state.graph.view.time = Some(START as f64 + 63.0);
            let frame = app.draw(vec![]);
            let replay = offscreen::pixels(&app.ctx, &render, frame, SIZE, eframe::wgpu::Color::default());
            let (_, changes) = offscreen::compare(&format!("platinum-{kind:?}"), &live, &replay, SIZE);
            assert!(changes > 10_000, "{kind:?}");
        }
    }
}
