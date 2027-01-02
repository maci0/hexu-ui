//! Perspective filesystem navigator. The map lives in XZ, with Y up.
//! Only the camera moves. The shared replay cursor samples the same lots
//! on every seek, even before the surrounding buildings have appeared.
use super::*;
use std::collections::HashMap;

const STEP: f32 = 2.85;
const DECK: f32 = 0.46;
const NEAR: f32 = 0.15;
const FLIGHT: f64 = 1.5;
const SPEEDS: [(f64, &str); 5] = art::SPEEDS_DECIMAL;

#[derive(Default)]
pub(in crate::ui::agent_graph) struct World {
    map: Map,
    camera: Option<Orbit>,
    goal: Option<Orbit>,
    plaza: Option<usize>,
    speed: usize,
    // Preserve the first click's target as the camera starts flying under the pointer.
    click: Option<(Pos2, String)>,
    horizon: Option<HorizonCache>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct HorizonKey {
    field: [u32; 4],
    target: [u32; 3],
    distance: u32,
    pitch: u32,
    yaw: u32,
    sky: Color32,
    tint: Color32,
    dark: bool,
}

struct HorizonCache {
    key: HorizonKey,
    mesh: Arc<Mesh>,
}

impl World {
    pub(in crate::ui::agent_graph) fn clear_plaza(&mut self) -> bool {
        self.plaza.take().is_some()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Orbit {
    target: Vec3,
    distance: f32,
    pitch: f32,
    yaw: f32,
}

impl Orbit {
    fn fit(field: Rect, extent: Vec2) -> Self {
        let mut orbit = Self { target: Vec3::new(0.0, 1.55, extent.y * 0.5), distance: 0.0, pitch: 0.41, yaw: -0.36 };
        // Solve the four frustum inequalities for the smallest dolly distance.
        let lens = Lens3d::new(orbit, field);
        let mut distance = 7.0_f32;
        for x in [-0.5, 0.5] {
            for z in [0.0, 1.0] {
                for y in [0.0, 4.7] {
                    let v = lens.eye(Vec3::new(x * extent.x, y, z * extent.y));
                    let w = v.x.abs() / (field.width() * 0.46).max(1.0);
                    let h = v.y.abs() / (field.height() * if v.y > 0.0 { 0.46 } else { 0.38 }).max(1.0);
                    distance = distance.max(w.max(h) * lens.f - v.z);
                }
            }
        }
        orbit.distance = distance;
        orbit
    }

    fn turn(&mut self, yaw: f32, pitch: f32) {
        self.yaw += yaw;
        self.pitch = (self.pitch + pitch).clamp(0.17, 1.30);
    }

    fn pan(&mut self, delta: Vec2, field: Rect) {
        let l = Lens3d::new(*self, field);
        self.target =
            self.target + (l.ahead * (delta.y / self.pitch.sin()) - l.right * delta.x) * (self.distance / l.f);
    }

    fn zoom(&mut self, at: Pos2, field: Rect, factor: f32, limit: f32) {
        let l = Lens3d::new(*self, field);
        // Intersect the cursor ray with the deck. Near the horizon, ease
        // towards a centred dolly instead of travelling to infinity.
        let ray = l.forward + (l.right * (at.x - l.center.x) + l.up * (l.center.y - at.y)) * (1.0 / l.f);
        let step = self.distance - (self.distance / factor).clamp(4.5, limit);
        let delta = (ray * (self.pitch.sin() / (-ray.y).max(0.18)) - l.forward) * step;
        self.target = self.target + Vec3::new(delta.x, 0.0, delta.z);
        self.distance -= step;
    }

    fn approach(&mut self, goal: Self, dt: f32, moves: bool) -> bool {
        let t = 1.0 - (-10.0 * dt).exp();
        let yaw = (goal.yaw - self.yaw + PI).rem_euclid(TAU) - PI;
        if !moves
            || (goal.target - self.target).length()
                + (goal.distance - self.distance).abs()
                + yaw.abs()
                + (goal.pitch - self.pitch).abs()
                < 0.001
        {
            *self = goal;
            return false;
        }
        self.target = self.target.lerp(goal.target, t);
        self.distance += (goal.distance - self.distance) * t;
        self.turn(yaw * t, (goal.pitch - self.pitch) * t);
        true
    }
}

struct Lens3d {
    origin: Vec3,
    right: Vec3,
    ahead: Vec3,
    forward: Vec3,
    up: Vec3,
    center: Pos2,
    f: f32,
}

impl Lens3d {
    fn new(cam: Orbit, field: Rect) -> Self {
        let (s, c) = cam.yaw.sin_cos();
        let (sin, cos) = cam.pitch.sin_cos();
        let right = Vec3::new(c, 0.0, s);
        let ahead = Vec3::new(-s, 0.0, c);
        let forward = ahead * cos - Vec3::new(0.0, sin, 0.0);
        let up = ahead * sin + Vec3::new(0.0, cos, 0.0);
        Self {
            origin: cam.target - forward * cam.distance,
            right,
            ahead,
            forward,
            up,
            center: field.center() + vec2(0.0, 0.045 * field.height()),
            f: (field.height() * 0.92).max(1.0),
        }
    }

    fn eye(&self, point: Vec3) -> Vec3 {
        let v = point - self.origin;
        Vec3::new(v.dot(self.right), v.dot(self.up), v.dot(self.forward))
    }

    fn screen(&self, v: Vec3) -> Pos2 {
        self.center + vec2(v.x, -v.y) * (self.f / v.z.max(NEAR))
    }

    fn project(&self, point: Vec3) -> Pos2 {
        self.screen(self.eye(point))
    }

    fn line(&self, a: Vec3, b: Vec3) -> Option<[Pos2; 2]> {
        let (mut a, mut b) = (self.eye(a), self.eye(b));
        if a.z < NEAR && b.z < NEAR {
            return None;
        }
        if a.z < NEAR {
            a = a.lerp(b, (NEAR - a.z) / (b.z - a.z));
        } else if b.z < NEAR {
            b = b.lerp(a, (NEAR - b.z) / (a.z - b.z));
        }
        Some([self.screen(a), self.screen(b)])
    }

    // Intersect the frustum with a row of buildings. At street level in
    // a large workspace we only visit the columns that can reach the field.
    fn row(&self, field: Rect, left: Vec3, n: usize) -> std::ops::Range<usize> {
        let mut lo = 0.0_f32;
        let mut hi = n as f32;
        let v = self.eye(left + Vec3::new(0.0, 2.0, 0.0));
        for normal in [
            self.right * self.f + self.forward * (self.center.x - field.left()),
            self.right * -self.f + self.forward * (field.right() - self.center.x),
            self.up * self.f + self.forward * (field.bottom() - self.center.y),
            self.up * -self.f + self.forward * (self.center.y - field.top()),
        ] {
            let margin = normal.x.abs() + normal.y.abs() * 3.0 + normal.z.abs();
            let d = (left + Vec3::new(0.0, 2.0, 0.0) - self.origin).dot(normal) + margin;
            let dx = normal.x * STEP;
            if dx.abs() < 1e-6 {
                if d < 0.0 {
                    return 0..0;
                }
            } else if dx > 0.0 {
                lo = lo.max(-d / dx);
            } else {
                hi = hi.min(1.0 - d / dx);
            }
        }
        if hi <= lo || v.z + self.forward.x.max(0.0) * STEP * hi < -4.0 {
            return 0..0;
        }
        lo.floor() as usize..(hi.ceil() as usize).min(n)
    }
}

#[derive(Default)]
struct Map {
    version: u64,
    filter: (Option<usize>, bool),
    lots: Vec<Option<Lot>>,
    plazas: Vec<Plaza>,
    extent: Vec2,
    births: Vec<i64>,
}

struct Lot {
    plaza: usize,
    at: Vec3,
    links: Vec<usize>,
    parent: Option<usize>,
    archived: Option<i64>,
}

struct Plaza {
    name: String,
    created: i64,
    members: Vec<usize>,
    columns: usize,
    center: Vec3,
    size: Vec2,
    previous: Option<usize>,
}

impl Map {
    fn sync(&mut self, scene: &Scene<'_>, roster: &Roster) -> bool {
        if self.version == roster.version {
            return false;
        }
        let g = &scene.graph.galaxy;
        *self = Self { version: roster.version, filter: (g.only(), scene.graph.view.archived), ..Default::default() };
        self.lots.resize_with(g.bodies.len(), || None);
        let mut groups = HashMap::new();
        for &i in &roster.order {
            let b = &g.bodies[i];
            self.births.push(b.created);
            let snapshot = art::body_snapshot(scene, b);
            let id = snapshot.and_then(|s| s.workspace_id.as_deref());
            let plaza = *groups.entry((b.system, id)).or_insert_with(|| {
                let name = art::project_workspace_label(scene, b.system, id);
                self.plazas.push(Plaza {
                    name,
                    created: b.created,
                    members: vec![],
                    columns: 1,
                    center: Vec3::default(),
                    size: Vec2::ZERO,
                    previous: None,
                });
                self.plazas.len() - 1
            });
            let zone = &mut self.plazas[plaza];
            zone.created = zone.created.min(b.created);
            zone.members.push(i);
            let archived = art::archived_at(b, snapshot);
            let parent = roster.nodes[i].parent.filter(|&p| roster.nodes[p].position.is_some());
            self.lots[i] = Some(Lot { plaza, at: Vec3::default(), links: vec![], parent, archived });
        }
        self.births.sort_unstable();
        for (k, link) in g.links.iter().enumerate() {
            if let Some(lot) = &mut self.lots[link.to] {
                lot.links.push(k);
            }
        }
        self.arrange();
        true
    }

    fn arrange(&mut self) {
        // Pack shelves along a central avenue, keeping families adjacent.
        let gap = 2.6;
        let mut area = 0.0;
        for zone in &mut self.plazas {
            let n = zone.members.len();
            zone.columns = ((n as f32 * 1.45).sqrt().round() as usize).clamp(1, n);
            zone.size = vec2(zone.columns as f32, n.div_ceil(zone.columns) as f32) * STEP + vec2(0.55, 0.9);
            area += (zone.size.x + gap) * (zone.size.y + gap);
        }
        let mut start = 0;
        while start < self.plazas.len() {
            let mut end = start;
            let (mut width, mut depth) = (0.0, 0.0_f32);
            for zone in &self.plazas[start..] {
                if end > start && width + gap + zone.size.x > (area * 1.55).sqrt() {
                    break;
                }
                width += zone.size.x + if end > start { gap } else { 0.0 };
                depth = depth.max(zone.size.y);
                end += 1;
            }
            let mut x = -width * 0.5;
            for (i, zone) in self.plazas[start..end].iter_mut().enumerate() {
                zone.previous = (start + i).checked_sub(1);
                zone.center = Vec3::new(x + zone.size.x * 0.5, 0.0, self.extent.y + depth * 0.5);
                let rows = zone.members.len().div_ceil(zone.columns);
                for (row, chunk) in zone.members.chunks(zone.columns).enumerate() {
                    for (col, &j) in chunk.iter().enumerate() {
                        let dx = col as f32 - (chunk.len() - 1) as f32 * 0.5;
                        let dz = row as f32 - (rows - 1) as f32 * 0.5;
                        self.lots[j].as_mut().unwrap().at = zone.center + Vec3::new(dx * STEP, 0.0, dz * STEP);
                    }
                }
                x += zone.size.x + gap;
            }
            self.extent.x = self.extent.x.max(width);
            self.extent.y += depth + if end == self.plazas.len() { 0.0 } else { gap };
            start = end;
        }
    }

    fn lot(&self, i: usize) -> &Lot {
        self.lots[i].as_ref().unwrap()
    }
}

type Clock = art::ReplayClock;

fn rise(clock: Clock, at: i64, duration: f64) -> f32 {
    if at > clock.time {
        return 0.0;
    }
    clock.phase(at, duration).map_or(1.0, |t| 0.025 + 0.975 * smooth(t))
}

fn cycle(clock: Clock, seed: u32) -> f32 {
    if clock.moves { (clock.now / (clock.unit * 2.1) + f64::from(chance(seed))).rem_euclid(1.0) as f32 } else { 0.0 }
}

fn working(clock: Clock, b: &Body) -> bool {
    if clock.live() { b.status == AgentStatus::Running && !b.archived } else { clock.entries_grew(b) }
}

fn tower_height(clock: Clock, b: &Body) -> f32 {
    let growth = (b.entries_at(clock.time) + 1.0).log2() * 0.18;
    let activity = if working(clock, b) { 0.88 } else { 0.0 };
    (1.0 + growth + activity + b.depth.min(6) as f32 * 0.12).min(4.15) * rise(clock, b.created, 0.85)
}

fn up(y: f32) -> Vec3 {
    Vec3::new(0.0, y, 0.0)
}

fn corners(at: Vec3, size: Vec2) -> [Vec3; 4] {
    let x = Vec3::new(size.x * 0.5, 0.0, 0.0);
    let z = Vec3::new(0.0, 0.0, size.y * 0.5);
    [at - x - z, at + x - z, at + x + z, at - x + z]
}

fn push_gradient(mesh: &mut Mesh, rect: Rect, a: Color32, b: Color32) {
    if !rect.is_positive() {
        return;
    }
    let base = mesh.vertices.len() as u32;
    mesh.colored_vertex(rect.left_top(), a);
    mesh.colored_vertex(rect.right_top(), a);
    mesh.colored_vertex(rect.right_bottom(), b);
    mesh.colored_vertex(rect.left_bottom(), b);
    mesh.add_triangle(base, base + 1, base + 2);
    mesh.add_triangle(base + 2, base + 3, base);
}

fn gradient(paint: &Painter, rect: Rect, a: Color32, b: Color32) {
    if !rect.is_positive() {
        return;
    }
    let mut mesh = Mesh::default();
    push_gradient(&mut mesh, rect, a, b);
    paint.add(mesh);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Target {
    Tower(usize),
    Plaza(usize),
}

struct Block {
    at: Vec3,
    size: Vec2,
    height: f32,
}

impl Block {
    // Slab intersection gives precise face picking even when a near tower
    // hides a distant tower or their projected bounding boxes overlap.
    fn hit(&self, origin: Vec3, ray: Vec3) -> Option<f32> {
        let v = self.at + up(self.height * 0.5) - origin;
        let (mut near, mut far) = (NEAR, f32::INFINITY);
        for (d, speed, half) in
            [(v.x, ray.x, self.size.x * 0.5), (v.y, ray.y, self.height * 0.5), (v.z, ray.z, self.size.y * 0.5)]
        {
            if speed.abs() < 1e-6 {
                if d.abs() > half {
                    return None;
                }
            } else {
                near = near.max(d / speed - half / speed.abs());
                far = far.min(d / speed + half / speed.abs());
            }
        }
        (near <= far).then_some(near)
    }
}

struct Signal {
    tint: Color32,
    label: &'static str,
    active: bool,
    alert: bool,
}

struct City<'a> {
    g: &'a Galaxy,
    map: &'a Map,
    lens: Lens3d,
    paint: Painter,
    p: Palette,
    clock: Clock,
    selected: Option<Target>,
    hot: Option<Target>,
}

impl City<'_> {
    fn teal(&self) -> Color32 {
        self.p.dot_success.lerp_to_gamma(self.p.dot_running, 0.48)
    }

    fn line(&self, a: Vec3, b: Vec3, width: f32, color: Color32) {
        if let Some(points) = self.lens.line(a, b) {
            self.paint.line_segment(points, Stroke::new(width, color));
        }
    }

    // Clip in eye space before perspective division. A clipped quad has at
    // most five vertices. Retain the lighting gradient across the cut.
    fn face(&self, points: [Vec3; 4], base: Color32, top: Color32) {
        let mut mesh = Mesh::default();
        let mut prev = self.lens.eye(points[3]);
        let mut color = top;
        for (point, next) in points.into_iter().zip([base, base, top, top]) {
            let v = self.lens.eye(point);
            if (v.z >= NEAR) != (prev.z >= NEAR) {
                let t = (NEAR - prev.z) / (v.z - prev.z);
                mesh.colored_vertex(self.lens.screen(prev.lerp(v, t)), color.lerp_to_gamma(next, t));
            }
            if v.z >= NEAR {
                mesh.colored_vertex(self.lens.screen(v), next);
            }
            prev = v;
            color = next;
        }
        for k in 2..mesh.vertices.len() as u32 {
            mesh.add_triangle(0, k - 1, k);
        }
        if !mesh.indices.is_empty() {
            self.paint.add(mesh);
        }
    }

    fn horizon(&self, cache: &mut Option<HorizonCache>, field: Rect, cam: Orbit) {
        let p = self.p;
        let l = &self.lens;
        let sky = p.surface0.to_opaque();
        let tint = if p.dark { self.teal() } else { p.foreground_muted };
        let mist = sky.lerp_to_gamma(tint, if p.dark { 0.44 } else { 0.22 });
        let y = l.center.y - l.f * cam.pitch.tan();
        let band = field.height() * 0.22;
        let key = HorizonKey {
            field: [field.min.x.to_bits(), field.min.y.to_bits(), field.max.x.to_bits(), field.max.y.to_bits()],
            target: [cam.target.x.to_bits(), cam.target.y.to_bits(), cam.target.z.to_bits()],
            distance: cam.distance.to_bits(),
            pitch: cam.pitch.to_bits(),
            yaw: cam.yaw.to_bits(),
            sky,
            tint,
            dark: p.dark,
        };
        let static_mesh = if let Some(cached) = cache.as_ref().filter(|entry| entry.key == key) {
            Arc::clone(&cached.mesh)
        } else {
            let floor = field.with_min_y(y);
            let mut mesh = Mesh::default();
            mesh.add_colored_rect(field, sky);
            push_gradient(&mut mesh, field.with_min_y(y - band).with_max_y(y), sky, mist);
            push_gradient(&mut mesh, floor, sky.lerp_to_gamma(tint, 0.13), sky);
            // Snap grid spacing to powers of two for a stable vanishing point.
            let step = (cam.distance / 14.0).log2().floor().exp2().max(0.5);
            let anchor = Vec3::new((cam.target.x / step).round(), 0.0, (cam.target.z / step).round()) * step;
            let range = 68;
            for k in -range..=range {
                let major = k % 4 == 0;
                let alpha = if major { 0.40 } else { 0.16 };
                let color = tint.gamma_multiply(alpha);
                let dx = k as f32 * step;
                let dz = range as f32 * step;
                let width = if major { 1.2 } else { 0.8 };
                if let Some([a, b]) = l.line(anchor + Vec3::new(dx, 0.0, -dz), anchor + Vec3::new(dx, 0.0, dz)) {
                    art::push_segment(&mut mesh, a, b, width, color);
                }
                if let Some([a, b]) = l.line(anchor + Vec3::new(-dz, 0.0, dx), anchor + Vec3::new(dz, 0.0, dx)) {
                    art::push_segment(&mut mesh, a, b, width, color);
                }
            }
            push_gradient(&mut mesh, floor.with_max_y(y + band * 1.5), mist, mist.gamma_multiply(0.0));
            mesh.add_colored_rect(
                Rect::from_min_max(pos2(field.left(), y - 0.5), pos2(field.right(), y + 0.5)),
                tint.gamma_multiply(0.75),
            );
            let mesh = Arc::new(mesh);
            *cache = Some(HorizonCache { key, mesh: Arc::clone(&mesh) });
            mesh
        };
        self.paint.add(Shape::Mesh(static_mesh));
        if p.dark {
            let mut stars = Mesh::default();
            for i in 0..92 {
                let x = (chance(i * 301) + cam.yaw / TAU).rem_euclid(1.0);
                let py = y - chance(i * 139 + 7) * band * 1.5;
                if py < y - 0.75 {
                    let point = pos2(field.left() + x * field.width(), py);
                    let glow = 0.31 + 0.16 * (TAU * cycle(self.clock, i)).sin();
                    stars.add_colored_rect(
                        Rect::from_center_size(point, Vec2::splat(1.5)),
                        p.foreground.gamma_multiply(glow),
                    );
                }
            }
            if !stars.is_empty() {
                self.paint.add(Shape::mesh(stars));
            }
        }
    }

    fn signal(&self, i: usize) -> Signal {
        let b = &self.g.bodies[i];
        let p = self.p;
        let archived = self.map.lot(i).archived.is_some_and(|at| at <= self.clock.time);
        if archived {
            return Signal { tint: p.foreground_muted, label: "Archived", active: false, alert: false };
        }
        let active = working(self.clock, b);
        let idle = p.foreground_muted.lerp_to_gamma(p.dot_running, 0.4);
        let (tint, label) = if self.clock.live() {
            let (_, color, label) = body_status(p, b, idle);
            (color, label)
        } else if active {
            (p.dot_running, "Working")
        } else {
            (idle, "Idle")
        };
        let alert = self.clock.live()
            && matches!(b.status, AgentStatus::Failed | AgentStatus::NeedsInput | AgentStatus::RateLimited);
        Signal { tint, label, active, alert }
    }

    fn deck(&self, index: usize) -> Block {
        let zone = &self.map.plazas[index];
        Block { at: zone.center, size: zone.size, height: DECK * rise(self.clock, zone.created, 0.45) }
    }

    fn tower(&self, i: usize) -> Block {
        let lot = self.map.lot(i);
        Block {
            at: lot.at + up(self.deck(lot.plaza).height),
            size: Vec2::splat(1.24),
            height: tower_height(self.clock, &self.g.bodies[i]),
        }
    }

    fn highlighted(&self, target: Target) -> bool {
        self.selected == Some(target) || self.hot == Some(target)
    }

    fn block(&self, block: &Block, tint: Color32, edge: Color32, detail: bool, scan: Option<f32>) {
        let p = self.p;
        let shadow = if p.dark { p.surface0.to_opaque() } else { p.foreground };
        let light = if p.dark { p.foreground } else { p.surface0.to_opaque() };
        let base = corners(block.at, block.size);
        let dy = up(block.height);
        let top = base.map(|v| v + dy);
        for k in 0..4 {
            let j = (k + 1) % 4;
            let (a, b) = (base[k], base[j]);
            let side = b - a;
            let eye = self.lens.origin - a;
            if eye.x * side.z - eye.z * side.x <= 0.0 {
                continue;
            }
            let strength = [0.88, 0.57, 0.73, 0.46][k];
            self.face(
                [a, b, b + dy, a + dy],
                shadow.lerp_to_gamma(tint, strength * 0.42),
                shadow.lerp_to_gamma(tint, strength),
            );
            if detail {
                self.line(a, a + dy, 1.1, edge);
                self.line(b, b + dy, 1.1, edge);
                self.line(a + dy * 0.91, b + dy * 0.91, 1.5, shadow.gamma_multiply(0.55));
                self.line(a + dy * 0.94, b + dy * 0.94, 1.0, edge);
                if let Some(t) = scan {
                    let y = dy * (0.08 + 0.8 * t);
                    self.face(
                        [a + y - dy * 0.14, b + y - dy * 0.14, b + y, a + y],
                        tint.gamma_multiply(0.0),
                        edge.gamma_multiply(0.5),
                    );
                    self.line(a + y, b + y, 1.6, edge);
                }
            }
        }
        if self.lens.origin.y >= top[0].y {
            self.face(top, tint.lerp_to_gamma(light, 0.34), tint);
            if detail {
                for k in 0..4 {
                    self.line(top[k], top[(k + 1) % 4], 1.4, edge);
                }
            }
        }
    }

    fn plaza(&self, i: usize) {
        let slab = self.deck(i);
        let p = self.p;
        let teal = self.teal();
        let edge = if self.highlighted(Target::Plaza(i)) { p.dot_warning } else { teal };
        let surface = p.surface2.to_opaque().lerp_to_gamma(teal, if p.dark { 0.27 } else { 0.19 });
        let crown = slab.at + up(slab.height);
        let shadow = if p.dark { p.surface0.to_opaque() } else { p.foreground };
        self.face(
            corners(slab.at, slab.size + Vec2::splat(0.42)),
            shadow.gamma_multiply(0.32),
            shadow.gamma_multiply(0.1),
        );
        self.block(&slab, surface, edge, true, None);
        let inset = corners(crown, slab.size - Vec2::splat(0.2));
        self.face(inset, surface, surface.lerp_to_gamma(p.surface0.to_opaque(), 0.74));
        for k in 0..4 {
            let (a, b) = (inset[k], inset[(k + 1) % 4]);
            self.line(a, b, 3.5, edge.gamma_multiply(0.23));
            self.line(a, b, 0.9, edge);
            self.line(a, a.lerp(b, 0.09), 2.5, edge.lerp_to_gamma(p.foreground, 0.46));
        }
    }

    fn building(&self, i: usize) {
        let tower = self.tower(i);
        let p = self.p;
        let signal = self.signal(i);
        let tint = signal.tint;
        let scale = self.lens.f / self.lens.eye(tower.at).z.max(NEAR);
        let hot = self.highlighted(Target::Tower(i));
        let edge = if hot { p.foreground } else { tint.lerp_to_gamma(p.foreground, 0.42) };
        let cycle = cycle(self.clock, self.g.bodies[i].seed);
        if scale > 10.0 {
            let foot = corners(tower.at, Vec2::splat(1.62));
            let shadow = if p.dark { p.surface0.to_opaque() } else { p.foreground };
            self.face(foot, shadow.gamma_multiply(0.58), shadow.gamma_multiply(0.34));
            for k in 0..4 {
                let (a, b) = (foot[k], foot[(k + 1) % 4]);
                self.line(a, b, if hot { 2.6 } else { 1.0 }, if hot { edge } else { tint });
                self.line(a, a.lerp(b, 0.17), 2.0, edge);
            }
        }
        self.block(&tower, tint, edge, scale > 8.0, (signal.active && self.clock.moves).then_some(cycle));
        let roof = tower.at + up(tower.height);
        if scale < 6.0 || self.lens.origin.y <= roof.y {
            return;
        }
        let cap = corners(roof, Vec2::splat(0.88));
        let glass = p.surface0.to_opaque().lerp_to_gamma(tint, 0.54);
        self.face(cap, glass, tint);
        if !signal.active && !signal.alert {
            return;
        }
        let pulse = 0.5 + 0.5 * (cycle * TAU).cos();
        let light = if signal.alert {
            p.dot_warning.lerp_to_gamma(p.dot_danger, pulse)
        } else {
            self.teal().lerp_to_gamma(edge, 0.65)
        };
        let point = self.lens.project(roof);
        let radius = (scale * 0.24).clamp(3.0, 16.0);
        for (r, alpha) in [(2.2, 0.09), (1.5, 0.17), (0.88, 0.4)] {
            self.paint.circle_filled(point, radius * r * (0.8 + 0.4 * pulse), light.gamma_multiply(alpha));
        }
        if signal.alert {
            let at = roof + up(0.18 + pulse * 0.22);
            for k in 0..4 {
                let pos = |n: usize| {
                    let a = n as f32 * FRAC_PI_2 + cycle * TAU;
                    at + Vec3::new(a.cos(), 0.0, a.sin()) * 0.51
                };
                self.line(pos(k), pos(k + 1), 2.4, light);
            }
        }
        self.paint.circle_filled(point, radius * 0.5, light);
        self.paint.circle_filled(point, radius * 0.23, p.foreground);
    }
}

enum Object {
    Building(usize),
    Cable(Vec3, Vec3, Color32),
    Packet(Vec3, Color32),
}

fn back_to_front<T>(items: &mut [(f32, T)]) {
    items.sort_by(|a, b| b.0.total_cmp(&a.0));
}

impl City<'_> {
    fn packets(&self, link: &Link, count: usize) -> [Option<f32>; 3] {
        self.clock.link_packets(self.g, link, count, FLIGHT)
    }

    fn cable(&self, link: &Link, items: &mut Vec<(f32, Object)>) {
        let n = link.count_at(self.clock.time);
        if n == 0 {
            return;
        }
        let parent = link.kind == LinkKind::Started;
        let mut phases = self.packets(link, n);
        let to = self.tower(link.to);
        let b = &self.g.bodies[link.to];
        let from = match link.from {
            Some(i) if self.map.lots[i].is_some() && self.g.bodies[i].created <= self.clock.time => self.tower(i),
            Some(_) => return,
            None => {
                let zone = self.deck(self.map.lot(link.to).plaza);
                Block { at: zone.at - Vec3::new(0.0, 0.0, zone.size.y * 0.5), size: Vec2::ZERO, height: zone.height }
            }
        };
        let running = working(self.clock, b) || link.from.is_some_and(|i| working(self.clock, &self.g.bodies[i]));
        if parent && running && self.clock.moves && phases[0].is_none() {
            phases[0] = Some(cycle(self.clock, b.seed));
        }
        if !parent && phases[0].is_none() {
            return;
        }
        let color = if parent { self.teal() } else { self.p.dot_warning };
        let a = from.at + up(from.height);
        let z = to.at + up(to.height);
        let point = |t: f32| a.lerp(z, t) + up(4.0 * t * (1.0 - t) * 0.86);
        let depth = |at: Vec3| at.dot(self.lens.ahead);
        let base_a = from.at + up(0.04);
        let base_z = to.at + up(0.04);
        if parent {
            self.line(base_a, base_z, 5.0, self.p.surface0.to_opaque());
            self.line(base_a, base_z, 2.0, color);
        }
        // Split the arch so a nearer tower can occlude only part of it.
        let steps = if self.map.births.len() > 180 { 4 } else { 12 };
        for k in 0..steps {
            let v = point(k as f32 / steps as f32);
            let w = point((k + 1) as f32 / steps as f32);
            items.push((depth(v.lerp(w, 0.5)), Object::Cable(v, w, color)));
        }
        for t in phases.into_iter().flatten() {
            let at = point(t);
            items.push((depth(at) - 0.01, Object::Packet(at, self.p.dot_warning)));
            if parent {
                let at = base_a.lerp(base_z, t);
                items.push((depth(at), Object::Packet(at, color)));
            }
        }
    }

    fn render(&mut self, field: Rect, pointer: Option<Pos2>) -> Vec<Target> {
        let mut nearest = f32::INFINITY;
        let mut hit = None;
        let l = &self.lens;
        let ray =
            pointer.map(|pos| l.forward + (l.right * (pos.x - l.center.x) + l.up * (l.center.y - pos.y)) * (1.0 / l.f));
        let mut check = |block: &Block, target| {
            if let Some(t) = ray.and_then(|r| block.hit(l.origin, r))
                && t < nearest
            {
                nearest = t;
                hit = Some(target);
            }
        };
        let mut decks = vec![];
        let mut items = vec![];
        for (i, zone) in self.map.plazas.iter().enumerate() {
            if zone.created > self.clock.time {
                continue;
            }
            let slab = self.deck(i);
            if let Some(j) = zone.previous.filter(|&j| self.map.plazas[j].created <= self.clock.time) {
                let prev = self.deck(j);
                let a = prev.at + up(prev.height * 0.7);
                let b = slab.at + up(slab.height * 0.7);
                let end = a.lerp(b, rise(self.clock, zone.created.max(self.map.plazas[j].created), 0.65));
                let teal = self.teal();
                self.line(a, end, 13.0, teal.gamma_multiply(0.18));
                self.line(a, end, 7.0, teal);
                self.line(a, end, 4.0, self.p.surface1.to_opaque());
                self.line(a, end, 1.0, teal);
            }
            let corners = corners(zone.center, zone.size);
            let bounds = Rect::from_points(&corners.map(|v| l.project(v)))
                .union(Rect::from_points(&corners.map(|v| l.project(v + up(DECK)))));
            if field.intersects(bounds) && corners.iter().any(|&v| l.eye(v).z > NEAR) {
                decks.push((zone.center.dot(l.ahead), i));
                check(&slab, Target::Plaza(i));
            }
            for row in zone.members.chunks(zone.columns) {
                let range = l.row(field, self.map.lot(row[0]).at, row.len());
                for &j in &row[range] {
                    if self.g.bodies[j].created > self.clock.time {
                        continue;
                    }
                    let tower = self.tower(j);
                    check(&tower, Target::Tower(j));
                    items.push((tower.at.dot(l.ahead), Object::Building(j)));
                }
            }
        }
        self.hot = hit;
        back_to_front(&mut decks);
        for &(_, i) in &decks {
            self.plaza(i);
        }
        let mut labels = Vec::new();
        let mut cables = Vec::new();
        let mut remaining = MOST_LINES;
        for (_, object) in &items {
            let Object::Building(i) = *object else {
                continue;
            };
            for &k in &self.map.lot(i).links {
                if remaining == 0 {
                    break;
                }
                self.cable(&self.g.links[k], &mut cables);
                remaining -= 1;
            }
        }
        items.append(&mut cables);
        back_to_front(&mut items);
        for (_, object) in items {
            match object {
                Object::Building(i) => {
                    self.building(i);
                    labels.push(Target::Tower(i));
                }
                Object::Cable(a, b, color) => {
                    self.line(a, b, 5.0, color.gamma_multiply(0.18));
                    self.line(a, b, 1.55, color.lerp_to_gamma(self.p.foreground, 0.3));
                }
                Object::Packet(point, tint) => {
                    let v = l.eye(point);
                    if v.z < NEAR {
                        continue;
                    }
                    let at = l.screen(v);
                    self.paint.circle_filled(at, 8.0, tint.gamma_multiply(0.22));
                    self.paint.circle_filled(at, 3.7, tint);
                    self.paint.circle_filled(at, 1.8, self.p.foreground);
                }
            }
        }
        labels.extend(decks.into_iter().map(|(_, i)| Target::Plaza(i)));
        labels.reverse();
        labels.sort_by_key(|&t| (!self.highlighted(t), matches!(t, Target::Plaza(_))));
        labels
    }

    fn labels(&self, ui: &mut Ui, field: Rect, targets: &[Target]) -> Option<Target> {
        let mut occupied: Vec<Rect> = vec![];
        let mut clicked = None;
        for &target in targets {
            if occupied.len() >= MOST_NAMES {
                break;
            }
            let p = self.p;
            let hot = self.highlighted(target);
            let (title, anchor, tint, offset) = match target {
                Target::Tower(i) => {
                    let tower = self.tower(i);
                    let top = tower.at + up(tower.height);
                    let point = self.lens.eye(top);
                    if point.z <= NEAR || !field.contains(self.lens.screen(point)) {
                        continue;
                    }
                    let anchor = corners(top, tower.size)
                        .map(|v| self.lens.project(v))
                        .into_iter()
                        .min_by(|a, b| a.y.total_cmp(&b.y))
                        .unwrap();
                    let at = pos2(self.lens.screen(point).x, anchor.y);
                    (self.g.bodies[i].title.as_str(), at, self.signal(i).tint, -1.0)
                }
                Target::Plaza(i) => {
                    let zone = &self.map.plazas[i];
                    let near = corners(zone.center, zone.size).map(|v| self.lens.project(v));
                    let anchor = (0..4)
                        .map(|j| near[j].lerp(near[(j + 1) % 4], 0.5))
                        .max_by(|a, b| a.y.total_cmp(&b.y))
                        .unwrap();
                    (zone.name.as_str(), anchor, self.teal(), 1.0)
                }
            };
            let is_tower = matches!(target, Target::Tower(_));
            let font = if is_tower { ui_font(Weight::SemiBold, 12.0) } else { ui_mono(11.5) };
            let galley = truncated_galley(&self.paint, title, font, p.foreground, ui_row(164.0));
            let size = galley.size() + vec2(27.0, 7.0);
            let point = anchor + vec2(0.0, offset * (size.y * 0.5 + 9.0));
            let Some(rect) = [0.0, offset * (size.y + 4.0), -offset * (size.y + 18.0)]
                .into_iter()
                .map(|dy| Rect::from_center_size(point + vec2(0.0, dy), size))
                .find(|&r| field.contains_rect(r) && !occupied.iter().any(|other| other.intersects(r.expand(3.0))))
            else {
                continue;
            };
            occupied.push(rect);
            let id = ui.scope_id().with((
                "unix-label",
                is_tower,
                match target {
                    Target::Tower(i) | Target::Plaza(i) => i,
                },
            ));
            let resp = ui.interact(rect, id, Sense::click());
            resp.widget_info(|| WidgetInfo::selected(egui::Role::Button, true, self.selected == Some(target), title));
            if resp.clicked() {
                clicked = Some(target);
            }
            let highlight = hot || resp.hovered() || resp.has_focus();
            let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
            let paint = &self.paint;
            paint.line_segment([anchor, rect.center()], Stroke::new(1.0, tint));
            paint.rect_filled(
                rect.translate(vec2(0.0, 2.0)),
                3,
                p.foreground.gamma_multiply(if p.dark { 0.05 } else { 0.12 }),
            );
            paint.rect_filled(rect, 3, p.surface0.to_opaque());
            outline(
                paint,
                rect,
                3,
                if highlight { 1.8 } else { 1.0 },
                if highlight { tint } else { tint.gamma_multiply(0.65) },
            );
            paint_focus_ring(ui, &p, rect, &resp);
            let mark = rect.left_center() + vec2(10.0, 0.0);
            if is_tower {
                paint.circle_filled(mark, 3.2, tint);
            } else {
                paint.rect_filled(Rect::from_center_size(mark, vec2(8.0, 6.0)), 1, tint);
            }
            paint.galley(
                pos2(rect.left() + 18.0, rect.center().y - galley.size().y * 0.5).round(),
                galley,
                p.foreground,
            );
        }
        clicked
    }
}

fn strip(ui: &mut Ui, rect: Rect, p: Palette, bottom_border: bool, contents: impl FnOnce(&mut Ui)) {
    ui.painter().rect_filled(rect, 0, p.surface1);
    let border_y = if bottom_border { rect.bottom() } else { rect.top() };
    ui.painter().hline(rect.x_range(), border_y, Stroke::new(1.0, p.border_accent));
    art::rtl_bar(ui, rect, 10.0, 4.0, contents);
}

impl World {
    fn toolbar(&mut self, ui: &mut Ui, scene: &mut Scene<'_>, rect: Rect, now: f64) -> (bool, Vec2) {
        let p = scene.p;
        let mut fit = false;
        let mut turn = Vec2::ZERO;
        strip(ui, rect, p, true, |ui| {
            scene.mode_menu(ui);
            art::archive_toggle(scene, ui, &p, true);
            scene.show_project_filter(ui, now);
            let fit_btn = TextButton::new(ButtonKind::Secondary, "Fit").show(ui, &p);
            fit = widgets::tooltip(fit_btn, &p, "Fit landscape", Some("F or R")).clicked();
            let speed = TextButton::new(ButtonKind::Secondary, SPEEDS[self.speed].1).show(ui, &p);
            art::speed_menu(&p, speed, &SPEEDS, &mut self.speed, 140.0, Some(4.0));
            if ui.available_width() > ui_row(140.0) {
                for (icon, tip, shortcut, delta) in [
                    (Icon::ChevronRight, "Turn right", Some("E"), vec2(0.26, 0.0)),
                    (Icon::ChevronLeft, "Turn left", Some("Q"), vec2(-0.26, 0.0)),
                    (Icon::ChevronDown, "Lower camera", None, vec2(0.0, -0.13)),
                    (Icon::ChevronUp, "Raise camera", None, vec2(0.0, 0.13)),
                ] {
                    let mut btn = IconButton::new(icon, tip);
                    if let Some(keys) = shortcut {
                        btn = btn.shortcut(keys);
                    }
                    if btn.show(ui, &p).clicked() {
                        turn = delta;
                    }
                }
            }
            let r = ui.available_rect_before_wrap();
            if r.width() < 60.0 {
                return;
            }
            let start = r.left_center() + vec2(16.0, 0.0);
            let paint = ui.painter();
            for (i, h) in [12.0, 23.0, 17.0].into_iter().enumerate() {
                let a = start + vec2(i as f32 * 8.0 - 12.0, 10.0);
                let color = [p.dot_running, p.accent_bright, p.dot_success][i];
                gradient(paint, Rect::from_min_max(a - vec2(0.0, h), a + vec2(6.0, 0.0)), color, p.surface3);
            }
            let show_status = r.width() > ui_row(220.0);
            let title_box = if show_status {
                r.with_min_x(r.left() + 36.0).with_max_x(r.left() + ui_row(116.0))
            } else {
                r.with_min_x(r.left() + 36.0)
            };
            text(paint, title_box, "Unix 3D", 16.0, p.foreground);
            if show_status {
                let status_box = r
                    .with_min_x(r.left() + ui_row(124.0))
                    .with_max_x((r.right() - 8.0).max(r.left() + ui_row(124.0)));
                detail(paint, status_box, &art::playback_status(scene), p.foreground_muted);
            }
        });
        (fit, turn)
    }
}

impl City<'_> {
    fn inspector(&self, ui: &mut Ui, rect: Rect) -> (bool, bool, Option<usize>) {
        let p = self.p;
        let mut open = false;
        let mut close = false;
        let mut parent_jump = None;
        strip(ui, rect, p, false, |ui| match self.selected {
            Some(Target::Tower(i)) => {
                let b = &self.g.bodies[i];
                if IconButton::new(Icon::X, "Close").shortcut("Esc").show(ui, &p).clicked() {
                    close = true;
                }
                if rect.width() > ui_row(280.0) {
                    let open_btn = TextButton::new(ButtonKind::Primary, "Open agent").enabled(!b.archived).show(ui, &p);
                    open = open_btn.clicked();
                    if b.archived {
                        open_btn.on_disabled_hover_ui(|ui| {
                            widgets::tooltip_text(ui, &p, "Archived agents cannot be opened", None);
                        });
                    }
                }
                let visible_parent = self
                    .map
                    .lot(i)
                    .parent
                    .filter(|&j| self.map.lots[j].is_some() && self.g.bodies[j].created <= self.clock.time);
                if let Some(parent) = visible_parent
                    && IconButton::new(Icon::ChevronUp, "Go to parent").show(ui, &p).clicked()
                {
                    parent_jump = Some(parent);
                }
                let signal = self.signal(i);
                let r = ui.available_rect_before_wrap();
                if r.width() > 24.0 {
                    ui.painter().circle_filled(r.left_center() + vec2(7.0, 0.0), 4.0, signal.tint);
                    let body = r.with_min_x(r.left() + 20.0);
                    let name = &self.map.plazas[self.map.lot(i).plaza].name;
                    let history = b.entries.map_or_else(
                        || "Reading history".to_owned(),
                        |_| format!("{} entries", format_compact_count(b.entries_at(self.clock.time) as usize)),
                    );
                    let mut summary = match visible_parent {
                        Some(j) => format!("{name} · From {} · {history}", self.g.bodies[j].title),
                        None => format!("{name} · {history}"),
                    };
                    if let Some(context) = b.context.filter(|_| self.clock.live() && !b.archived) {
                        summary.push_str(&format!(" · {:.0}% context", context * 100.0));
                    }
                    text(
                        ui.painter(),
                        half(body, false),
                        &format!("{} · {}", b.title, signal.label),
                        13.0,
                        p.foreground,
                    );
                    detail(ui.painter(), half(body, true), &summary, p.foreground_muted);
                }
            }
            Some(Target::Plaza(i)) => {
                if IconButton::new(Icon::X, "Close").shortcut("Esc").show(ui, &p).clicked() {
                    close = true;
                }
                let zone = &self.map.plazas[i];
                let n = zone.members.iter().filter(|&&j| self.g.bodies[j].created <= self.clock.time).count();
                let r = ui.available_rect_before_wrap();
                if r.width() > 24.0 {
                    ui.painter().rect_filled(
                        Rect::from_center_size(r.left_center() + vec2(7.0, 0.0), vec2(8.0, 6.0)),
                        1,
                        self.teal(),
                    );
                    text(
                        ui.painter(),
                        r.with_min_x(r.left() + 20.0),
                        &format!("{} · {}", zone.name, plural(n, "agent")),
                        14.0,
                        p.foreground,
                    );
                }
            }
            None => {
                let n = self.map.births.partition_point(|&t| t <= self.clock.time);
                let mut area = ui.available_rect_before_wrap();
                if area.width() > ui_row(560.0) {
                    let count = paint_cached_text(
                        ui.painter(),
                        area.right_center(),
                        Align2::RIGHT_CENTER,
                        plural(n, "agent"),
                        ui_mono(12.0),
                        p.foreground,
                    );
                    area = area.with_max_x(count.left() - 12.0);
                }
                let hint = if area.width() > ui_row(480.0) {
                    "Drag to pan · Scroll to zoom · Right-drag to orbit · Double-click to open · F to fit"
                } else {
                    "Drag to pan · Scroll to zoom · Right-drag to orbit"
                };
                detail(ui.painter(), area, hint, p.foreground_muted);
            }
        });
        (open, close, parent_jump)
    }
}

pub(in crate::ui::agent_graph) fn show(ui: &mut Ui, scene: &mut Scene<'_>) -> Option<String> {
    let mut world = std::mem::take(&mut scene.graph.view.unix3d);
    let view = scene.view;
    let tick = art::begin_frame(scene, ui, false, true);
    let p = scene.state.palette;
    ui.painter().rect_filled(view, 0, p.surface0);
    let transport = scene.time_line_rect();
    let top = view.with_max_y(view.top() + ui_row(48.0));
    let show_timeline = !scene.graph.galaxy.bodies.is_empty()
        && transport.width() > 160.0
        && view.height() > top.height() + ui_row(110.0);
    let footer_bottom = if show_timeline { transport.top() - 5.0 } else { view.bottom() };
    let bottom = view.with_max_y(footer_bottom).with_min_y(footer_bottom - ui_row(48.0));
    let field = view.with_min_y(top.bottom()).with_max_y(bottom.top());
    tick.step_replay(scene, ui, SPEEDS[world.speed].0, show_timeline);
    let (fit, mut turn) = world.toolbar(ui, scene, top, tick.now);
    if tick.key(ui, Key::Q) {
        turn.x -= 0.26;
    }
    if tick.key(ui, Key::E) {
        turn.x += 0.26;
    }
    let clock = Clock::new(scene);
    let graph = &mut *scene.graph;
    graph.galaxy.hide_archived = !graph.view.archived;
    art::retain_live_flights(&mut graph.galaxy, tick.dt, FLIGHT, clock.live(), clock.moves);
    let mut roster = std::mem::take(&mut graph.view.roster);
    roster.sync(scene.state, graph);
    let filter = world.map.filter;
    if world.map.sync(scene, &roster) {
        world.plaza = None;
        if filter != world.map.filter {
            world.camera = None;
            world.goal = None;
        }
    }
    let graph = &mut *scene.graph;
    graph.view.roster = roster;
    let g = &graph.galaxy;
    let map = &world.map;
    let overview = Orbit::fit(field, map.extent);
    let mut cam = world.camera.unwrap_or(overview);
    let mut goal = world.goal.unwrap_or(overview);
    let mut open = None;
    let mut moving = false;
    if field.is_positive() {
        let canvas = ui.interact(field, ui.scope_id().with("unix3d"), Sense::click_and_drag());
        canvas.widget_info(|| WidgetInfo::labeled(egui::Role::Image, true, "Unix 3D workspace landscape"));
        let pointer = ui
            .input(|i| i.pointer.hover_pos())
            .filter(|_| canvas.container_contains_pointer() && !egui::Popup::is_any_open(ui.ctx()));
        if canvas.dragged() {
            let delta = canvas.drag_delta();
            let shift = ui.input(|i| i.modifiers.shift);
            if canvas.dragged_by(PointerButton::Primary) && !shift {
                cam.pan(delta, field);
            } else {
                cam.turn(delta.x * 0.006, delta.y * 0.006);
            }
            goal = cam;
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        }
        if let Some(at) = pointer {
            let factor = art::zoom_input(ui, 0.0024);
            if factor != 1.0 {
                goal.zoom(at, field, factor, overview.distance * 3.0);
            }
        }
        goal.turn(turn.x, turn.y);
        if fit || tick.key(ui, Key::F) || tick.key(ui, Key::R) {
            goal = overview;
            graph.view.selected = None;
            graph.view.follows = false;
            world.plaza = None;
        }
        moving = cam.approach(goal, tick.dt as f32, clock.moves);
        let paint = ui.painter().with_clip_rect(ui.clip_rect().intersect(field));
        let visible = |&i: &usize| map.lots[i].is_some() && g.bodies[i].created <= clock.time;
        let selected_tower = graph.view.selected.as_deref().and_then(|id| g.find(id)).filter(visible);
        let stepped = art::step_selection(ui, &graph.view.roster.order, |i| visible(&i), selected_tower, 6, tick.free);
        let selected = stepped
            .or(selected_tower)
            .map(Target::Tower)
            .or_else(|| world.plaza.filter(|&i| map.plazas[i].created <= clock.time).map(Target::Plaza));
        let mut city = City { g, map, lens: Lens3d::new(cam, field), paint, p, clock, selected, hot: None };
        if let Some(i) = stepped {
            graph.view.selected = Some(g.bodies[i].id.clone());
            graph.view.follows = false;
            world.plaza = None;
            let tower = city.tower(i);
            goal.target = tower.at + up(tower.height * 0.5);
            goal.distance = 7.6;
            ui.ctx().request_repaint();
        }
        city.horizon(&mut world.horizon, field, cam);
        let targets = city.render(field, pointer);
        if map.births.first().is_none_or(|&t| t > clock.time) {
            let title = if clock.live() { "No agents in view" } else { "Waiting for the first agent" };
            let note = (clock.live() && g.only().is_some()).then_some("Clear the project filter to show all agents");
            art::empty_state(&city.paint, field, p, title, note);
        }
        if city.hot.is_some() && !canvas.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        let label = city.labels(ui, field, &targets);
        if label.is_some() || canvas.clicked() {
            let mut picked = label.or(city.hot);
            if let Some((pos, id)) = world.click.take()
                && pointer.is_some_and(|at| at.distance(pos) < 6.0)
                && ui.input(|i| i.pointer.button_double_clicked(PointerButton::Primary))
                && let Some(i) = g.find(&id).filter(visible)
            {
                picked = Some(Target::Tower(i));
                if !g.bodies[i].archived {
                    open = Some(id);
                }
            }
            city.selected = picked;
            graph.view.follows = false;
            world.plaza = None;
            graph.view.selected = None;
            match picked {
                Some(Target::Tower(i)) => {
                    let id = &g.bodies[i].id;
                    graph.view.selected = Some(id.clone());
                    world.click = pointer.map(|pos| (pos, id.clone()));
                    let tower = city.tower(i);
                    goal.target = tower.at + up(tower.height * 0.5);
                    goal.distance = 7.6;
                }
                Some(Target::Plaza(i)) => {
                    world.plaza = Some(i);
                    let zone = &map.plazas[i];
                    goal = Orbit::fit(field, zone.size);
                    goal.target = zone.center + up(1.55);
                }
                None => {}
            }
            ui.ctx().request_repaint();
        }
        let (inspector_open, inspector_close, parent_jump) = city.inspector(ui, bottom);
        if let Some(parent) = parent_jump {
            graph.view.selected = Some(g.bodies[parent].id.clone());
            graph.view.follows = false;
            world.plaza = None;
            let tower = city.tower(parent);
            goal.target = tower.at + up(tower.height * 0.5);
            goal.distance = 7.6;
            ui.ctx().request_repaint();
        } else if inspector_close {
            graph.view.selected = None;
            graph.view.follows = false;
            world.plaza = None;
            ui.ctx().request_repaint();
        } else if (inspector_open || tick.key(ui, Key::Enter))
            && let Some(Target::Tower(i)) = city.selected
            && !g.bodies[i].archived
        {
            open = Some(g.bodies[i].id.clone());
        }
        if goal == overview {
            world.goal = None;
            world.camera = moving.then_some(cam);
        } else {
            world.goal = Some(goal);
            world.camera = Some(cam);
        }
    }
    graph.view.unix3d = world;
    if moving || graph.view.playing || clock.live() && clock.moves && !g.bodies.is_empty() {
        motion::next_frame(ui.ctx());
    }
    open
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_graph::{HistoryRead, Speaker, Talk};
    use crate::protocol::AgentSnapshot;
    use crate::state::{ActiveView, AgentEntry};
    use crate::ui::shader::offscreen;
    use art::{ViewHarness, text_at};
    use egui::Event;

    const START: i64 = 1_767_225_600;
    const SIZE: Vec2 = vec2(1120.0, 740.0);

    fn fixture(theme: ThemeKind) -> ViewHarness {
        let mut h = ViewHarness::new(theme, GraphMode::Unix3d, "", SIZE, 1.0 / 60.0);
        let state = &mut h.state;
        let at = |n| jiff::Timestamp::from_second(START + n).unwrap().to_string();
        for (id, label, born, parent, workspace) in [
            ("a", "Build coordinator", 0, None, "Engine"),
            ("b", "Compiler", 10, Some("a"), "Engine"),
            ("c", "Test runner", 20, Some("a"), "Engine"),
            ("d", "Release notes", 30, None, "Manual"),
            ("e", "Copy editor", 40, Some("d"), "Manual"),
            ("f", "Old build", 50, Some("a"), "Engine"),
            ("g", "Pathfinder", 15, None, "Simulation"),
            ("h", "Terrain", 25, Some("g"), "Simulation"),
            ("i", "Ray tracer", 31, Some("g"), "Simulation"),
            ("j", "Compositor", 34, Some("i"), "Simulation"),
            ("k", "Data pipeline", 36, None, "Research"),
            ("l", "Index", 41, Some("k"), "Research"),
        ] {
            let snapshot = AgentSnapshot {
                id: id.into(),
                title: Some(label.into()),
                provider: "Local".into(),
                cwd: "/work/Studio".into(),
                workspace_id: Some(workspace.into()),
                created_at: Some(at(born)),
                updated_at: Some(at(69)),
                status: if matches!(id, "a" | "b" | "e" | "g" | "j" | "l") { "running" } else { "idle" }.into(),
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
                    entries: 4 + (born as u64 % 13).pow(3),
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
        h
    }

    #[test]
    fn live_and_replay_pixels_in_both_themes() {
        let Some(render) = offscreen::render_state() else {
            return;
        };
        for kind in [ThemeKind::PaseoDark, ThemeKind::Light] {
            let mut app = fixture(kind);
            let frame = app.render(vec![]);
            let live = offscreen::pixels(&app.ctx, &render, frame, SIZE, eframe::wgpu::Color::default());
            let sky = &live[(54 * SIZE.x as usize + 5) * 4..][..3];
            assert_eq!(sky.iter().copied().map(u16::from).sum::<u16>() < 384, app.state.palette.dark);
            app.state.graph.view.time = Some(START as f64 + 21.0);
            let frame = app.render(vec![]);
            let replay = offscreen::pixels(&app.ctx, &render, frame, SIZE, eframe::wgpu::Color::default());
            let (_, changes) = offscreen::compare(&format!("unix3d-{kind:?}"), &live, &replay, SIZE);
            assert!(changes > 10_000);
        }
    }

    #[test]
    fn click_and_double_click_follow_the_original_tower_during_flight() {
        let mut app = fixture(ThemeKind::PaseoDark);
        let at = text_at(&app.frame(vec![]), "Compiler").unwrap();
        app.click(at);
        assert_eq!(app.state.graph.view.selected.as_deref(), Some("b"));
        assert_ne!(app.state.graph.view.unix3d.goal, app.state.graph.view.unix3d.camera);
        app.click(at);
        assert_eq!(app.state.active_view, ActiveView::Conversation);
        assert_eq!(app.state.selected_agent_id.as_deref(), Some("b"));
    }

    #[test]
    fn seek_grows_towers_and_rewinds_without_repacking() {
        let mut app = fixture(ThemeKind::Light);
        assert!(text_at(&app.seek(START, 9.9), "Compiler").is_none());
        let map = &app.state.graph.view.unix3d.map;
        let i = app.state.graph.galaxy.find("b").unwrap();
        let pos = map.lot(i).at;
        let version = map.version;
        let b = &app.state.graph.galaxy.bodies[i];
        let clock = |t: f64| Clock { time: START + t as i64, now: START as f64 + t, unit: 4.0, moves: true };
        assert_eq!(tower_height(clock(9.9), b), 0.0);
        assert!(tower_height(clock(10.0), b) < tower_height(clock(11.0), b));
        assert!(tower_height(clock(11.0), b) < tower_height(clock(13.0), b));
        assert!(text_at(&app.seek(START, 16.0), "Compiler").is_some());
        assert!(text_at(&app.seek(START, 9.9), "Compiler").is_none());
        let map = &app.state.graph.view.unix3d.map;
        assert_eq!(map.version, version);
        assert_eq!(map.lot(i).at, pos);
    }
    #[test]
    fn perspective_near_clipping_and_picking_share_one_camera() {
        let field = Rect::from_min_size(Pos2::ZERO, SIZE);
        let cam = Orbit::fit(field, vec2(16.0, 13.0));
        let l = Lens3d::new(cam, field);
        assert!(l.project(cam.target).distance(l.center) < 0.01);
        let span = |v| l.project(v + l.right).distance(l.project(v - l.right));
        assert!(span(cam.target) > span(cam.target + l.ahead * 5.0));
        assert!(l.line(l.origin - l.forward, l.origin).is_none());
        assert!(l.line(l.origin - l.forward, cam.target).unwrap().iter().all(|p| p.is_finite()));
        let tower = Block { at: cam.target - up(1.0), size: Vec2::splat(1.0), height: 2.0 };
        assert!(tower.hit(l.origin, l.forward).unwrap() < cam.distance);
        assert!(tower.hit(l.origin, l.right).is_none());
        let mut list = [(2.0, "middle"), (0.5, "near"), (8.0, "far")];
        back_to_front(&mut list);
        assert_eq!(list.map(|s| s.1), ["far", "middle", "near"]);
    }

    #[test]
    fn projection_culls_offscreen_columns_at_all_headings() {
        let field = Rect::from_min_size(Pos2::ZERO, SIZE);
        let mut cam = Orbit::fit(field, Vec2::splat(10.0));
        cam.pitch = 0.94;
        let left = Vec3::new(-500.0 * STEP, 0.0, 5.0);
        for i in 0..16 {
            cam.yaw = TAU * i as f32 / 16.0;
            let l = Lens3d::new(cam, field);
            let range = l.row(field, left, 1000);
            assert!(range.contains(&500) && range.len() < 64);
            for x in 0..1000 {
                let v = l.eye(left + Vec3::new(x as f32 * STEP, 1.0, 0.0));
                if v.z >= NEAR && field.contains(l.screen(v)) {
                    assert!(range.contains(&x));
                }
            }
        }
    }

    #[test]
    fn empty_and_dense_maps_render_and_reset() {
        let mut app = fixture(ThemeKind::Light);
        app.state.graph = AgentGraph::default();
        app.state.agents = Default::default();
        assert!(text_at(&app.frame(vec![]), "No agents in view").is_some());
        for i in 0..600 {
            let id = format!("job-{i}");
            let snapshot = AgentSnapshot {
                id: id.clone(),
                cwd: "/work/Studio".into(),
                workspace_id: Some(format!("Batch {}", i / 50)),
                ..Default::default()
            };
            app.state.agents.insert(id, AgentEntry::from_snapshot(snapshot, None));
        }
        app.state.graph.invalidate_projects();
        let out = app.frame(vec![]);
        let map = &app.state.graph.view.unix3d.map;
        assert_eq!(map.births.len(), 600);
        assert_eq!(map.plazas.len(), 12);
        assert!(out.shapes.iter().all(|s| s.clip_rect.is_finite()));
        app.state.graph.view.reset_view();
        assert!(app.state.graph.view.unix3d.map.lots.is_empty());
    }

    #[test]
    fn pan_orbit_zoom_and_fit_from_the_canvas() {
        let mut app = fixture(ThemeKind::PaseoDark);
        app.frame(vec![]);
        let mut at = pos2(110.0, 230.0);
        for kind in [PointerButton::Primary, PointerButton::Secondary] {
            let event = |pos, pressed| Event::PointerButton { pos, pressed, button: kind, modifiers: Modifiers::NONE };
            app.frame(vec![Event::PointerMoved(at)]);
            app.frame(vec![event(at, true)]);
            at += vec2(33.0, 18.0);
            app.frame(vec![Event::PointerMoved(at)]);
            app.frame(vec![event(at, false)]);
            let cam = app.state.graph.view.unix3d.camera.unwrap();
            assert_ne!(cam.target.x, 0.0);
            if kind == PointerButton::Secondary {
                assert!(cam.pitch > 0.41 && cam.yaw > -0.36);
            }
        }
        let before = app.state.graph.view.unix3d.camera.unwrap();
        let out = app.frame(vec![Event::Zoom(1.4)]);
        assert!(app.state.graph.view.unix3d.goal.unwrap().distance < before.distance);
        app.click(text_at(&out, "Fit").unwrap());
        assert!(app.state.graph.view.unix3d.goal.is_none());
    }

    #[test]
    fn replay_tracks_events_in_both_directions() {
        let mut app = fixture(ThemeKind::Light);
        app.frame(vec![]);
        let g = &app.state.graph.galaxy;
        let link = g.links.iter().find(|l| l.kind == LinkKind::Wrote && l.from.is_some()).unwrap();
        let sample = |time: f64| {
            let clock = Clock { time: START + time as i64, now: START as f64 + time, unit: 4.0, moves: true };
            let field = Rect::from_min_size(Pos2::ZERO, SIZE);
            let city = City {
                g,
                map: &app.state.graph.view.unix3d.map,
                lens: Lens3d::new(Orbit::fit(field, Vec2::splat(10.0)), field),
                paint: app.ctx.layer_painter(egui::LayerId::background()),
                p: app.state.palette,
                clock,
                selected: None,
                hot: None,
            };
            city.packets(link, link.count_at(clock.time))[0]
        };
        assert_eq!(sample(59.99), None);
        assert_eq!(sample(60.0), Some(0.0));
        assert_eq!(sample(63.0), Some(0.5));
        assert_eq!(sample(66.0), None);
        assert_eq!(sample(63.0), Some(0.5));
        assert_eq!(sample(58.0), None);
    }
    #[test]
    fn f_key_fits_landscape_and_step_back_clears_selected_plaza() {
        let mut app = fixture(ThemeKind::PaseoDark);
        app.frame(vec![]);
        app.state.graph.view.unix3d.plaza = Some(0);
        assert!(app.state.graph.view.step_back());
        assert_eq!(app.state.graph.view.unix3d.plaza, None);
        app.frame(vec![Event::PointerMoved(pos2(400.0, 400.0)), Event::Zoom(1.4)]);
        assert!(app.state.graph.view.unix3d.goal.is_some());
        app.frame(vec![Event::Key {
            key: Key::F,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }]);
        assert!(app.state.graph.view.unix3d.goal.is_none());
    }

    #[test]
    fn shared_transport_plays_pauses_scrubs_and_returns_to_live() {
        let mut app = fixture(ThemeKind::Light);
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
        app.state.graph.view.unix3d.speed = 1;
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
    fn horizon_cache_reuses_mesh_until_viewport_camera_or_theme_changes() {
        let mut app = fixture(ThemeKind::PaseoDark);
        app.frame(vec![]);
        let first = Arc::clone(&app.state.graph.view.unix3d.horizon.as_ref().unwrap().mesh);
        app.frame(vec![]);
        assert!(Arc::ptr_eq(&first, &app.state.graph.view.unix3d.horizon.as_ref().unwrap().mesh));
        app.frame(vec![Event::PointerMoved(pos2(400.0, 400.0)), Event::Zoom(1.3)]);
        let moved = Arc::clone(&app.state.graph.view.unix3d.horizon.as_ref().unwrap().mesh);
        assert!(!Arc::ptr_eq(&first, &moved));
        app.state.palette = Palette::for_theme(ThemeKind::Light);
        app.frame(vec![]);
        let themed = Arc::clone(&app.state.graph.view.unix3d.horizon.as_ref().unwrap().mesh);
        assert!(!Arc::ptr_eq(&moved, &themed));
        app.size.x += 40.0;
        app.frame(vec![]);
        let resized = Arc::clone(&app.state.graph.view.unix3d.horizon.as_ref().unwrap().mesh);
        assert!(!Arc::ptr_eq(&themed, &resized));
    }
}
