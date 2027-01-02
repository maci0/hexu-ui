use super::*;
use crate::macos9;
use egui::emath::GuiRounding as _;
use std::cell::RefCell;

#[cfg(test)]
thread_local! {
    static ART_BUILDS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn note_art_build() {
    ART_BUILDS.with(|c| c.set(c.get() + 1));
}

pub(super) const NIGHT: Color32 = Color32::from_rgb(23, 24, 51);
pub(super) const GILT: Color32 = Color32::from_rgb(255, 212, 134);
pub(super) const SPEEDS_DECIMAL: [(f64, &str); 5] =
    [(1.0, "1×"), (2.0, "2×"), (4.0, "4×"), (0.25, "0.25×"), (0.5, "0.5×")];
pub(super) const SPEEDS_FRAC: [(f64, &str); 5] = [(1.0, "1×"), (2.0, "2×"), (4.0, "4×"), (0.25, "¼×"), (0.5, "½×")];

pub(super) fn replay_unit(span: (i64, i64)) -> f64 {
    ((span.1 - span.0) as f64 / REPLAY_SECS).max(1.0)
}

pub(super) fn keys_free(ui: &Ui) -> bool {
    !egui::Popup::is_any_open(ui.ctx()) && ui.memory(|m| m.focused().is_none())
}

#[derive(Clone, Copy)]
pub(super) struct FrameTick {
    pub(super) now: f64,
    pub(super) dt: f64,
    pub(super) free: bool,
    pub(super) moves: bool,
}

impl FrameTick {
    pub(super) fn key(self, ui: &Ui, key: Key) -> bool {
        self.free && ui.input_mut(|i| i.consume_key(Modifiers::NONE, key))
    }

    pub(super) fn step_replay(self, scene: &mut Scene<'_>, ui: &mut Ui, speed: f64, show_timeline: bool) {
        if scene.graph.galaxy.bodies.is_empty() {
            return;
        }
        if self.key(ui, Key::Space) {
            scene.start_replay();
        }
        scene.play(self.dt * speed);
        if show_timeline {
            scene.show_time_line(ui);
        }
    }
}

pub(super) fn begin_frame(scene: &mut Scene<'_>, ui: &Ui, advance_animation: bool, clear_card: bool) -> FrameTick {
    let area = scene.view;
    let now = ui.input(|i| i.time);
    let moves = motion::effect(motion::Effect::GraphAndArena);
    let view = &mut scene.graph.view;
    let dt = (now - view.drawn).clamp(0.0, 0.1);
    view.drawn = now;
    view.rect = area;
    if clear_card {
        view.card = Rect::NOTHING;
    }
    if advance_animation && moves {
        view.animation += dt;
    }
    FrameTick { now, dt, free: keys_free(ui), moves }
}

pub(super) fn sync_live_flights(g: &mut Galaxy, dt: f64, live: bool, moves: bool) {
    if !live || !moves {
        g.flights.clear();
    } else if !g.flights.is_empty() {
        g.advance(dt as f32, None);
    }
}

pub(super) fn retain_live_flights(g: &mut Galaxy, dt: f64, duration: f64, live: bool, moves: bool) {
    if !live || !moves {
        g.flights.clear();
    } else {
        g.flights.retain_mut(|flight| {
            flight.way += (dt / duration) as f32;
            flight.way < 1.0
        });
    }
}

#[derive(Clone, Copy)]
pub(super) struct ReplayClock {
    pub(super) time: i64,
    pub(super) now: f64,
    pub(super) unit: f64,
    pub(super) moves: bool,
}

impl ReplayClock {
    pub(super) fn new(scene: &Scene<'_>) -> Self {
        let time = scene.graph.view.time;
        Self {
            time: scene.time(),
            now: time.unwrap_or_else(|| jiff::Timestamp::now().as_microsecond() as f64 / 1e6),
            unit: if time.is_some() { replay_unit(scene.graph.galaxy.span) } else { 1.0 },
            moves: motion::effect(motion::Effect::GraphAndArena),
        }
    }

    pub(super) fn live(self) -> bool {
        self.time == i64::MAX
    }

    pub(super) fn duration(self, seconds: f64) -> f64 {
        // Live snapshot times have second precision. Leave a full second for
        // that rounding so even a launch at the end of a second is visible.
        if self.live() { seconds + 1.0 } else { seconds * self.unit }
    }

    pub(super) fn phase(self, at: i64, duration: f64) -> Option<f32> {
        let age = (self.now - at as f64) / self.duration(duration);
        (self.moves && (0.0..1.0).contains(&age)).then_some(age as f32)
    }

    pub(super) fn entries_grew(self, body: &Body) -> bool {
        let before = self.time.saturating_sub((self.unit * 1.5).ceil() as i64);
        body.entries_at(self.time) > body.entries_at(before)
    }

    pub(super) fn link_packets(self, g: &Galaxy, link: &Link, count: usize, duration: f64) -> [Option<f32>; 3] {
        let mut phases = [None; 3];
        if !self.moves {
            return phases;
        }
        if self.live() && link.kind == LinkKind::Wrote {
            let flights = g.flights.iter().rev().filter(|f| f.from == link.from && f.to == link.to);
            for (slot, flight) in phases.iter_mut().zip(flights) {
                *slot = Some(flight.way);
            }
        } else {
            for (slot, &at) in phases.iter_mut().zip(link.times[..count].iter().rev()) {
                *slot = self.phase(at, duration);
            }
        }
        phases
    }
}

pub(super) fn body_snapshot<'a>(scene: &'a Scene<'_>, b: &Body) -> Option<&'a crate::protocol::AgentSnapshot> {
    let owner = b.provider_parent.as_ref().unwrap_or(&b.id);
    scene.graph.entry(&scene.state.agents, owner).map(|a| &a.snapshot)
}

pub(super) fn archived_at(b: &Body, snap: Option<&crate::protocol::AgentSnapshot>) -> Option<i64> {
    b.archived.then(|| {
        snap.and_then(|s| s.archived_at.as_deref()?.parse::<jiff::Timestamp>().ok())
            .map_or(b.updated, jiff::Timestamp::as_second)
            .max(b.created)
    })
}

pub(super) fn workspace_title<'a>(scene: &'a Scene<'_>, id: &'a str) -> Option<&'a str> {
    scene.state.workspaces.get(id).map(|w| w.title.as_deref().unwrap_or(&w.name))
}

pub(super) fn project_workspace_label(scene: &Scene<'_>, system: usize, workspace: Option<&str>) -> String {
    let project = &scene.graph.galaxy.systems[system].name;
    workspace
        .map(|id| workspace_title(scene, id).unwrap_or(id))
        .filter(|s| !s.is_empty() && *s != project)
        .map_or_else(|| project.clone(), |name| format!("{project} / {name}"))
}

pub(super) fn rtl_bar<R>(ui: &mut Ui, rect: Rect, pad_x: f32, spacing: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    let controls = egui::UiBuilder::new()
        .max_rect(rect.shrink2(vec2(pad_x, 0.0)))
        .layout(egui::Layout::right_to_left(egui::Align::Center));
    ui.scope_builder(controls, |ui| {
        ui.spacing_mut().item_spacing.x = spacing;
        add(ui)
    })
    .inner
}

pub(super) fn archive_toggle(scene: &mut Scene<'_>, ui: &mut Ui, p: &Palette, clear_selected: bool) -> bool {
    let view = &mut scene.graph.view;
    let tip = if view.archived { "Hide archived agents" } else { "Show archived agents" };
    if !IconButton::new(Icon::Archive, tip).active(view.archived).show(ui, p).clicked() {
        return false;
    }
    view.archived = !view.archived;
    if clear_selected && !view.archived {
        let g = &scene.graph.galaxy;
        let archived = &scene.graph.archived;
        if view
            .selected
            .take_if(|id| archived.contains_key(id) || g.find(id).is_some_and(|i| g.bodies[i].archived))
            .is_some()
        {
            view.follows = false;
        }
    }
    true
}

pub(super) fn speed_menu(
    p: &Palette,
    button: egui::Response,
    speeds: &[(f64, &str); 5],
    speed: &mut usize,
    width: f32,
    gap: Option<f32>,
) {
    let trigger = widgets::tooltip(button, p, "Replay speed", None);
    let popup = egui::Popup::menu(&trigger).align(egui::RectAlign::BOTTOM_END).gap(gap.unwrap_or(4.0));
    popup.show(|ui| {
        ui.set_width(ui_row(width).min(ui.ctx().content_rect().width() - 24.0));
        ui.spacing_mut().item_spacing.y = 0.0;
        menu_caption(ui, p, "Replay speed");
        for i in [3, 4, 0, 1, 2] {
            let row = MenuRow { label: speeds[i].1, selected: *speed == i, ..Default::default() };
            if menu_row(ui, p, row).clicked() {
                *speed = i;
                ui.close();
            }
        }
    });
}

pub(super) fn playback_status(scene: &Scene<'_>) -> String {
    let state = if scene.graph.view.playing {
        "Playing"
    } else if scene.graph.view.time.is_some() {
        "Paused"
    } else {
        "Live"
    };
    let project = scene.graph.galaxy.only().map_or("All projects", |i| scene.graph.galaxy.systems[i].name.as_str());
    format!("{state} · {project}")
}

pub(super) fn zoom_input(ui: &Ui, scroll_rate: f32) -> f32 {
    ui.input(|i| i.zoom_delta() * (i.smooth_scroll_delta.y * scroll_rate).exp())
}

pub(super) fn step_selection(
    ui: &Ui,
    order: &[usize],
    visible: impl Fn(usize) -> bool,
    selected: Option<usize>,
    page: usize,
    free: bool,
) -> Option<usize> {
    if egui::Popup::is_any_open(ui.ctx()) {
        return None;
    }
    enum Step {
        Delta(isize),
        End(i32),
    }
    let step = if let Some(key) = ScrollKey::pending(ui.ctx()) {
        ScrollKey::clear(ui.ctx());
        match key {
            ScrollKey::Line(by) => Step::Delta(by as isize),
            ScrollKey::Page(by) => Step::Delta(page as isize * by as isize),
            ScrollKey::End(by) => Step::End(by as i32),
        }
    } else if free {
        if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowRight)) {
            Step::Delta(1)
        } else if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowLeft)) {
            Step::Delta(-1)
        } else {
            return None;
        }
    } else {
        return None;
    };
    let total = order.iter().filter(|&&i| visible(i)).count();
    if total == 0 {
        return None;
    }
    let delta = match step {
        Step::Delta(0) => return None,
        Step::Delta(d) => d,
        Step::End(by) => total as isize * by as isize,
    };
    let mut shown = order.iter().copied().filter(|&i| visible(i));
    let at = selected.and_then(|s| shown.clone().position(|i| i == s)).unwrap_or(0);
    shown.nth(at.saturating_add_signed(delta).min(total - 1))
}

pub(super) fn add_radial_glow(mesh: &mut Mesh, at: Pos2, radius: Vec2, tint: Color32, steps: u32) {
    let base = mesh.vertices.len() as u32;
    mesh.colored_vertex(at, tint);
    for i in 0..steps {
        mesh.colored_vertex(at + Vec2::angled(TAU * i as f32 / steps as f32) * radius, tint.gamma_multiply(0.0));
        mesh.add_triangle(base, base + 1 + i, base + 1 + (i + 1) % steps);
    }
}

pub(super) fn push_segment(mesh: &mut Mesh, a: Pos2, b: Pos2, width: f32, color: Color32) {
    let d = b - a;
    let len = atlas::length(d);
    if len <= 1e-4 {
        return;
    }
    let normal = vec2(-d.y, d.x) * (width * 0.5 / len);
    let base = mesh.vertices.len() as u32;
    mesh.colored_vertex(a - normal, color);
    mesh.colored_vertex(b - normal, color);
    mesh.colored_vertex(b + normal, color);
    mesh.colored_vertex(a + normal, color);
    mesh.add_triangle(base, base + 1, base + 2);
    mesh.add_triangle(base + 2, base + 3, base);
}

pub(super) fn empty_state(paint: &Painter, field: Rect, p: Palette, title: &str, subtitle: Option<&str>) {
    let max_w = (field.width() - 48.0).clamp(0.0, ui_row(360.0));
    if max_w < 24.0 || field.height() < ui_row(40.0) {
        center(paint, field, title, 14.0, p.foreground);
        return;
    }
    let head = truncated_galley(paint, title, ui_font(Weight::SemiBold, 14.0), p.foreground, max_w);
    let note = subtitle.map(|s| truncated_galley(paint, s, ui_font(Weight::Regular, 12.0), p.foreground_muted, max_w));
    let text_w = head.size().x.max(note.as_ref().map_or(0.0, |g| g.size().x));
    let text_h = head.size().y + note.as_ref().map_or(0.0, |g| g.size().y + 4.0);
    let card = Rect::from_center_size(field.center(), vec2(text_w + 32.0, text_h + 20.0));
    let bg = p.surface1.to_opaque();
    paint.rect_filled(card, 8, Color32::from_rgba_unmultiplied(bg.r(), bg.g(), bg.b(), 236));
    outline(paint, card, 8, 1.0, p.border_accent);
    let top = card.center().y - text_h * 0.5;
    paint.galley(pos2(card.center().x - head.size().x * 0.5, top).round(), head, p.foreground);
    if let Some(note) = note {
        let y = top + text_h - note.size().y;
        paint.galley(pos2(card.center().x - note.size().x * 0.5, y).round(), note, p.foreground_muted);
    }
}

pub(super) fn point_along(path: &[Pos2], way: f32) -> Pos2 {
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

fn cached_mesh<K: PartialEq>(slot: &mut Option<(K, Arc<Mesh>)>, key: K, build: impl FnOnce() -> Mesh) -> Arc<Mesh> {
    if let Some((k, m)) = slot.as_ref()
        && *k == key
    {
        return Arc::clone(m);
    }
    let baked = Arc::new(build());
    *slot = Some((key, Arc::clone(&baked)));
    baked
}

fn build_meter_mesh(ctx: &egui::Context, r: Rect, lit: usize, pal: Palette) -> Mesh {
    let step = r.width() / 24.0;
    let mut shapes = Vec::with_capacity(24);
    for i in 0..24 {
        let left = (r.left() + step * i as f32).round();
        let part = r.with_min_x(left).with_max_x(left + step.floor() - 1.0);
        shapes.push(Shape::rect_filled(part, 1, if lit > i { pal.accent_bright } else { pal.surface0 }));
    }
    tessellated(ctx, Shape::Vec(shapes))
}

fn rect_bits(r: Rect) -> [u32; 4] {
    [r.min.x.to_bits(), r.min.y.to_bits(), r.max.x.to_bits(), r.max.y.to_bits()]
}

fn tess_key(p: &Painter) -> (u32, bool) {
    let ctx = p.ctx();
    (ctx.pixels_per_point().to_bits(), ctx.tessellation_options(|o| o.feathering))
}

fn translated_mesh(base: &Mesh, offset: Vec2) -> Mesh {
    let mut mesh = base.clone();
    mesh.translate(offset);
    mesh
}

pub(super) fn trim(p: &Painter, r: Rect, color: Color32) {
    outline(p, r, 3, 1.0, color);
    outline(p, r.shrink(4.0), 2, 1.0, color.gamma_multiply(0.4));
    let mut mesh = Mesh::default();
    for corner in [r.left_top(), r.left_bottom(), r.right_top(), r.right_bottom()] {
        let d = r.center() - corner;
        let at = corner + vec2(d.x.signum(), d.y.signum()) * 5.0;
        mesh.add_colored_rect(Rect::from_center_size(at, Vec2::splat(5.0)), color);
    }
    p.add(Shape::mesh(mesh));
}

pub(super) fn valley(p: &Painter, r: Rect) {
    type Key = ([u32; 4], (u32, bool));
    thread_local! {
        static CACHE: RefCell<Option<(Key, Arc<Mesh>)>> = const { RefCell::new(None) };
    }
    let key = (rect_bits(r), tess_key(p));
    let mesh = CACHE.with_borrow_mut(|slot| {
        cached_mesh(slot, key, || {
            let sky = Color32::from_rgb(34, 33, 79);
            let sunset = Color32::from_rgb(216, 120, 119);
            let horizon = r.top() + r.height() * 0.68;
            let mut shapes = Vec::with_capacity(160);
            for i in 0..32 {
                let t = i as f32 / 32.0;
                let y = |k: f32| (r.top() + k * (horizon - r.top())).round();
                shapes.push(Shape::rect_filled(
                    r.with_min_y(y(t)).with_max_y(y(t + 1.0 / 32.0)),
                    0,
                    sky.lerp_to_gamma(sunset, t * t),
                ));
            }
            shapes.push(Shape::rect_filled(r.with_min_y(horizon), 0, NIGHT));
            let moon = r.min + vec2(r.width() * 0.14, r.height() * 0.15);
            let size = (r.height() * 0.052).min(42.0);
            for i in [1.65, 1.32, 1.0] {
                shapes.push(Shape::circle_filled(
                    moon,
                    size * i,
                    GILT.gamma_multiply(if i > 1.0 { 0.09 } else { 1.0 }),
                ));
            }
            for i in 0..100 {
                let pos = (r.min + vec2(r.width() * chance(i * 2), (horizon - r.top()) * chance(i * 2 + 1))).round();
                let star = GILT.gamma_multiply(0.3 + chance(i + 54) * 0.6);
                shapes.push(Shape::rect_filled(Rect::from_center_size(pos, Vec2::splat(2.0)), 0, star));
                if i % 9 == 0 {
                    shapes
                        .push(Shape::line_segment([pos - Vec2::Y * 4.0, pos + Vec2::Y * 4.0], Stroke::new(1.0, star)));
                    shapes
                        .push(Shape::line_segment([pos - Vec2::X * 3.0, pos + Vec2::X * 3.0], Stroke::new(1.0, star)));
                }
            }
            // Stair-stepped ridges behind the party.
            let mut ridges = Mesh::default();
            for (layer, shade) in
                [Color32::from_rgb(102, 69, 116), Color32::from_rgb(63, 49, 92), NIGHT].into_iter().enumerate()
            {
                let step = (r.width() / 200.0).ceil().max(4.0);
                for i in 0..(r.width() / step).ceil() as u32 {
                    let x = i as f32 * step;
                    let phase = i as f32 * 0.12 + 5.0 * layer as f32;
                    let ridge = phase.sin() * 0.08 + (phase * 2.6).cos() * 0.03 + chance(i) * 0.018;
                    let y = horizon + (ridge - 0.10 + layer as f32 * 0.11) * r.height();
                    let rect = Rect::from_min_max(pos2(r.left() + x, y.round()), pos2(r.left() + x + step, r.bottom()));
                    ridges.add_colored_rect(rect, shade);
                }
            }
            shapes.push(Shape::mesh(ridges));
            #[cfg(test)]
            note_art_build();
            tessellated(p.ctx(), Shape::Vec(shapes))
        })
    });
    p.add(Shape::Mesh(mesh));
}

pub(super) fn finder(p: &Painter, l: &Layout, pal: Palette) {
    let desk = Color32::from_rgb(69, 119, 132);
    let frame = l.grid.expand(6.0).with_min_y(l.grid.top() - ui_row(36.0));
    let bar = frame.shrink(6.0).with_max_y(l.grid.top() - 4.0);
    let title_galley = cached_no_wrap_galley(p, "Agent disks", ui_font(Weight::Bold, 14.0), pal.foreground);
    let title_w = title_galley.size().x;
    type Key = ([u32; 4], [u32; 4], u32, Color32, u32);
    thread_local! {
        static CACHE: RefCell<Option<(Key, Arc<Mesh>)>> = const { RefCell::new(None) };
    }
    let ppp = p.ctx().pixels_per_point();
    let key = (rect_bits(l.field), rect_bits(l.grid), title_w.to_bits(), pal.foreground, ppp.to_bits());
    let mesh = CACHE.with_borrow_mut(|slot| {
        cached_mesh(slot, key, || {
            let w = 1.0 / ppp;
            let align = |r: Rect| r.round_to_pixels(ppp);
            let mut m = Mesh::default();
            m.add_colored_rect(l.field, desk);
            m.add_colored_rect(frame.translate(vec2(3.0, 4.0)), pal.foreground);
            macos9::bevel(&mut m, align(frame), macos9::FACE, false, w);
            let gap = title_w * 0.5 + 12.0;
            let center = bar.center().x;
            for side in [bar.with_max_x(center - gap), bar.with_min_x(center + gap)] {
                let side = align(side);
                if !side.is_positive() {
                    continue;
                }
                for i in 0..6 {
                    let y = side.center().y + (i as f32 - 2.5) * 3.0 - w;
                    let line = align(Rect::from_min_size(Pos2::new(side.left(), y), Vec2::new(side.width(), w)));
                    m.add_colored_rect(line, macos9::RIDGE);
                    m.add_colored_rect(line.translate(Vec2::new(0.0, w)), macos9::PAPER);
                }
            }
            macos9::bevel(&mut m, align(l.grid.expand(2.0)), macos9::PAPER, true, w);
            m
        })
    });
    p.add(Shape::Mesh(mesh));
    let pos = Align2::CENTER_CENTER.anchor_size(bar.center(), title_galley.size()).min;
    p.galley(pos, title_galley, pal.foreground);
}

pub(super) fn mac(p: &Painter, at: Pos2, b: &Body, color: Color32, pal: Palette) {
    let rect = |x, y, w, h| Rect::from_min_size(at + vec2(x, y), vec2(w, h));
    let ink = pal.foreground;
    let ppp = p.ctx().pixels_per_point();
    let w = 1.0 / ppp;
    let align = |r: Rect| r.round_to_pixels(ppp);
    let mut base = Mesh::default();
    base.add_colored_rect(rect(-21.0, 26.0, 50.0, 4.0), ink.gamma_multiply(0.2));
    macos9::bevel(&mut base, align(rect(-21.0, 18.0, 42.0, 10.0)), macos9::TRACK, false, w);
    macos9::bevel(&mut base, align(rect(-24.0, -28.0, 48.0, 52.0)), macos9::FACE, false, w);
    p.add(Shape::mesh(base));
    outline(p, rect(-24.0, -28.0, 48.0, 52.0), 2, 1.0, ink);
    macos9::frame(p, rect(-19.0, -22.0, 38.0, 31.0), ink, true);
    p.rect_filled(rect(-16.0, -19.0, 32.0, 25.0), 2, color.lerp_to_gamma(macos9::PAPER, 0.64));
    let mut face = Mesh::default();
    for x in [-7.0, 5.0] {
        face.add_colored_rect(
            rect(x, -14.0, 2.0, if b.archived || b.status == AgentStatus::Idle { 2.0 } else { 5.0 }),
            ink,
        );
    }
    face.add_colored_rect(rect(-5.0, -2.0, 10.0, 2.0), ink);
    for x in [-7.0, 5.0] {
        let y = if b.status == AgentStatus::Failed { 0.0 } else { -4.0 };
        face.add_colored_rect(rect(x, y, 2.0, 2.0), ink);
    }
    face.add_colored_rect(rect(2.0, 14.0, 16.0, 2.0), ink);
    face.add_colored_rect(rect(-17.0, 13.0, 5.0, 5.0), color);
    p.add(Shape::mesh(face));
}

pub(super) fn rack(p: &Painter, l: &Layout, pal: Palette) {
    type Key = ([u32; 4], [u32; 4], usize, [Color32; 5], (u32, bool));
    thread_local! {
        static CACHE: RefCell<Option<(Key, Arc<Mesh>)>> = const { RefCell::new(None) };
    }
    let key = (
        rect_bits(l.field),
        rect_bits(l.grid),
        l.rows,
        [pal.surface0, pal.surface3, pal.border_accent, pal.foreground_extra_muted, pal.border],
        tess_key(p),
    );
    let mesh = CACHE.with_borrow_mut(|slot| {
        cached_mesh(slot, key, || {
            let mut shapes = Vec::with_capacity(8 + l.rows * 14);
            shapes.push(Shape::rect_filled(l.field, 0, pal.surface0));
            for x in [l.grid.left() - 12.0, l.grid.right() + 12.0] {
                let rail = Rect::from_center_size(pos2(x, l.grid.center().y), vec2(17.0, l.grid.height()));
                shapes.push(Shape::rect_filled(rail, 3, pal.surface3));
                shapes.push(Shape::rect_stroke(rail, 3, Stroke::new(1.0, pal.border_accent), StrokeKind::Inside));
                for row in 0..l.rows {
                    let r = l.slot(row).shrink(14.0);
                    for y in [r.top(), r.bottom()] {
                        let at = pos2(x, y);
                        shapes.push(Shape::circle_filled(at, 5.0, pal.surface0));
                        shapes.push(Shape::circle_filled(at, 3.5, pal.foreground_extra_muted));
                        let d = vec2(2.0, -2.0);
                        shapes.push(Shape::line_segment([at - d, at + d], Stroke::new(1.0, pal.surface0)));
                    }
                }
            }
            for i in 0..l.rows {
                let r = l.slot(i).shrink(2.0);
                shapes.push(Shape::rect_stroke(r, 2, Stroke::new(1.0, pal.border), StrokeKind::Inside));
            }
            #[cfg(test)]
            note_art_build();
            tessellated(p.ctx(), Shape::Vec(shapes))
        })
    });
    p.add(Shape::Mesh(mesh));
}

pub(super) fn vents(p: &Painter, at: Pos2, pal: Palette) {
    type Key = (Color32, (u32, bool));
    thread_local! {
        static CACHE: RefCell<Option<(Key, Arc<Mesh>)>> = const { RefCell::new(None) };
    }
    let key = (pal.surface0, tess_key(p));
    let base = CACHE.with_borrow_mut(|slot| {
        cached_mesh(slot, key, || {
            let shapes: Vec<Shape> = (0..11)
                .map(|i| {
                    let c = Pos2::new(i as f32 * 6.0, 0.0);
                    Shape::rect_filled(Rect::from_center_size(c, vec2(3.0, 30.0)), 2, pal.surface0)
                })
                .collect();
            tessellated(p.ctx(), Shape::Vec(shapes))
        })
    });
    p.add(Shape::mesh(translated_mesh(&base, at.to_vec2())));
}

pub(super) fn meter(p: &Painter, r: Rect, value: Option<f32>, pal: Palette) {
    let lit = value.map_or(0usize, |v| (v * 24.0).round().clamp(0.0, 24.0) as usize);
    if r.left().fract() != 0.0 || r.top().fract() != 0.0 {
        p.add(Shape::mesh(build_meter_mesh(p.ctx(), r, lit, pal)));
        return;
    }
    type Key = ([u32; 2], usize, Color32, Color32, (u32, bool));
    thread_local! {
        static CACHE: RefCell<Vec<(Key, Arc<Mesh>)>> = const { RefCell::new(Vec::new()) };
    }
    let size = r.size();
    let key: Key = ([size.x.to_bits(), size.y.to_bits()], lit, pal.accent_bright, pal.surface0, tess_key(p));
    let base = CACHE.with_borrow_mut(|slots| {
        if let Some((_, m)) = slots.iter().find(|(k, _)| *k == key) {
            return Arc::clone(m);
        }
        let baked = Arc::new(build_meter_mesh(p.ctx(), Rect::from_min_size(Pos2::ZERO, size), lit, pal));
        if slots.len() >= 32 {
            slots.remove(0);
        }
        slots.push((key, Arc::clone(&baked)));
        baked
    });
    p.add(Shape::mesh(translated_mesh(&base, r.min.to_vec2())));
}

pub(super) fn honeycomb(p: &Painter, l: &Layout, pal: Palette) {
    type Key = ([u32; 4], Color32, Color32, Color32, (u32, bool));
    thread_local! {
        static CACHE: RefCell<Option<(Key, Arc<Mesh>)>> = const { RefCell::new(None) };
    }
    let key = (rect_bits(l.field), pal.surface0, pal.accent_bright, pal.dot_warning, tess_key(p));
    let mesh = CACHE.with_borrow_mut(|slot| {
        cached_mesh(slot, key, || {
            let mut shapes = Vec::with_capacity(220);
            shapes.push(Shape::rect_filled(l.field, 0, pal.surface0));
            let mut dots = Mesh::default();
            let tint = pal.accent_bright.lerp_to_gamma(pal.dot_warning, 0.52);
            let r = 34.0_f32;
            let dx = r * 3.0_f32.sqrt();
            let dy = r * 1.5;
            let cols = (l.field.width() / dx).ceil() as i32 + 2;
            let rows = (l.field.height() / dy).ceil() as i32 + 2;
            let stroke = Stroke::new(1.0, tint.gamma_multiply(0.11));
            let dot_color = tint.gamma_multiply(0.22);
            let center = l.field.center();
            let max_dist = (l.field.width().hypot(l.field.height()) * 0.5).max(1.0);
            for row in -1..=rows {
                let y = l.field.top() + row as f32 * dy;
                let row_shift = if row.rem_euclid(2) == 1 { dx * 0.5 } else { 0.0 };
                for col in -1..=cols {
                    let c = pos2(l.field.left() + col as f32 * dx + row_shift, y);
                    if !l.field.expand(r).contains(c) {
                        continue;
                    }
                    let verts = [
                        c + vec2(0.0, -r),
                        c + vec2(dx * 0.5, -r * 0.5),
                        c + vec2(dx * 0.5, r * 0.5),
                        c + vec2(0.0, r),
                    ];
                    let edge_fade = (1.0 - (c.distance(center) / max_dist) * 0.45).clamp(0.35, 1.0);
                    let edge_stroke = Stroke::new(stroke.width, tint.gamma_multiply(0.12 * edge_fade));
                    shapes.push(Shape::line(verts.to_vec(), edge_stroke));
                    dots.add_colored_rect(
                        Rect::from_center_size(verts[0], Vec2::splat(2.5)),
                        dot_color.gamma_multiply(edge_fade),
                    );
                }
            }
            shapes.push(Shape::mesh(dots));
            #[cfg(test)]
            note_art_build();
            tessellated(p.ctx(), Shape::Vec(shapes))
        })
    });
    p.add(Shape::Mesh(mesh));
}

pub(super) fn cable(p: &Painter, a: Pos2, b: Pos2, gap: f32, tint: Color32, running: bool) {
    let toward = if a.x < p.clip_rect().center().x { 1.0 } else { -1.0 };
    let d = Vec2::X * gap * 0.54 * toward;
    let points = [a, a + d, if a.x == b.x { b + d } else { b - d }, b];
    for (w, alpha) in [(8.0, 0.08), (2.0, 0.84)] {
        let line = egui::epaint::CubicBezierShape::from_points_stroke(
            points,
            false,
            Color32::TRANSPARENT,
            Stroke::new(w, tint.gamma_multiply(alpha)),
        );
        p.add(line);
    }
    let back = if b.x < p.clip_rect().center().x { 1.0 } else { -1.0 };
    for dy in [-5.0, 5.0] {
        p.line_segment([b, b + vec2(back * 9.0, dy)], Stroke::new(2.0, tint));
    }
    if running {
        let at = b + vec2(back * 20.0, 0.0);
        let ahead = vec2(-back, 0.0);
        let honey = Color32::from_rgb(245, 190, 44);
        let ink = Color32::from_rgb(32, 24, 16);
        let wing = Color32::from_rgba_unmultiplied(238, 247, 255, 185);
        p.circle_filled(at, 8.0, tint.gamma_multiply(0.18));
        p.circle_filled(at + vec2(0.0, -3.5), 2.4, wing);
        p.circle_filled(at + vec2(0.0, 3.5), 2.4, wing);
        p.circle_filled(at - ahead * 2.0, 3.0, honey);
        p.line_segment([at - ahead * 2.0 + vec2(0.0, -2.5), at - ahead * 2.0 + vec2(0.0, 2.5)], Stroke::new(1.3, ink));
        p.circle_filled(at + ahead * 2.2, 2.0, ink);
    }
}

#[cfg(test)]
pub(super) struct ViewHarness {
    pub(super) ctx: egui::Context,
    pub(super) state: AppState,
    pub(super) time: f64,
    pub(super) size: Vec2,
    pub(super) dt: f64,
}

#[cfg(test)]
impl ViewHarness {
    pub(super) fn new(theme: ThemeKind, mode: GraphMode, url: &str, size: Vec2, dt: f64) -> Self {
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
        let config = crate::config::AppConfig { agent_graph_mode: mode, ..Default::default() };
        let state = AppState::new(url.to_owned(), None, theme, rendering, None, config);
        Self { ctx, state, time: 0.0, size, dt }
    }

    pub(super) fn frame(&mut self, events: Vec<egui::Event>) -> egui::FullOutput {
        let mut out = self.render(events);
        out.textures_delta.clear();
        out
    }

    pub(super) fn render(&mut self, events: Vec<egui::Event>) -> egui::FullOutput {
        self.time += self.dt;
        motion::tick(self.time, true);
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
            time: Some(self.time),
            events,
            ..Default::default()
        };
        self.ctx.run_ui(input, |ui| show_agent_graph(ui, &mut self.state))
    }

    pub(super) fn click(&mut self, at: Pos2) -> egui::FullOutput {
        self.frame(vec![egui::Event::PointerMoved(at)]);
        self.frame(vec![primary_button(at, true)]);
        self.frame(vec![primary_button(at, false)])
    }

    pub(super) fn seek(&mut self, start: i64, seconds: f64) -> egui::FullOutput {
        self.state.graph.view.time = Some(start as f64 + seconds);
        self.frame(vec![])
    }
}

#[cfg(test)]
pub(super) fn primary_button(pos: Pos2, pressed: bool) -> egui::Event {
    egui::Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE }
}

#[cfg(test)]
pub(super) fn text_at(out: &egui::FullOutput, title: &str) -> Option<Pos2> {
    out.shapes.iter().find_map(|s| match &s.shape {
        Shape::Text(t) if t.galley.text() == title => Some(t.pos + t.galley.size() * 0.5),
        _ => None,
    })
}

#[cfg(test)]
pub(super) fn text_contains(out: &egui::FullOutput, needle: &str) -> Option<Pos2> {
    out.shapes.iter().find_map(|s| match &s.shape {
        Shape::Text(t) if t.galley.text().contains(needle) => Some(t.pos + t.galley.size() * 0.5),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cached_art_reuses_meshes_and_invalidates_each_key_input() {
        let ctx = egui::Context::default();
        let pal_dark = Palette::for_theme(ThemeKind::PaseoDark);
        let pal_light = Palette::for_theme(ThemeKind::Light);
        let rect_a = Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 260.0));
        let rect_b = Rect::from_min_size(pos2(0.0, 0.0), vec2(420.0, 260.0));

        let run = |draw: &dyn Fn(&Painter)| {
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                draw(ui.painter());
            });
            out.textures_delta.clear();
            out.shapes
        };

        ART_BUILDS.with(|c| c.set(0));
        let s1 = run(&|p| valley(p, rect_a));
        assert_eq!(ART_BUILDS.with(std::cell::Cell::get), 1);
        let s2 = run(&|p| valley(p, rect_a));
        assert_eq!(ART_BUILDS.with(std::cell::Cell::get), 1, "valley cache must hit on identical key");
        assert_eq!(s1.len(), 1);
        assert_eq!(s2.len(), 1);
        let _ = run(&|p| valley(p, rect_b));
        assert_eq!(ART_BUILDS.with(std::cell::Cell::get), 2, "valley cache must rebuild on rect change");

        let layout = Layout::new(rect_a, GraphMode::Spydr);
        let before = ART_BUILDS.with(std::cell::Cell::get);
        let _ = run(&|p| honeycomb(p, &layout, pal_dark));
        assert_eq!(ART_BUILDS.with(std::cell::Cell::get), before + 1);
        let _ = run(&|p| honeycomb(p, &layout, pal_dark));
        assert_eq!(ART_BUILDS.with(std::cell::Cell::get), before + 1, "honeycomb cache must hit");
        let _ = run(&|p| honeycomb(p, &layout, pal_light));
        assert_eq!(ART_BUILDS.with(std::cell::Cell::get), before + 2, "honeycomb cache must rebuild on palette change");

        let meter_r = Rect::from_min_size(pos2(20.0, 40.0), vec2(120.0, 11.0));
        let m1 = run(&|p| meter(p, meter_r, Some(0.5), pal_dark));
        let m2 = run(&|p| meter(p, meter_r, Some(0.75), pal_dark));
        assert_eq!(m1.len(), 1);
        assert_eq!(m2.len(), 1);
        assert_ne!(
            format!("{:?}", m1[0].shape),
            format!("{:?}", m2[0].shape),
            "meter cache must distinguish different fill fractions"
        );
    }
}
