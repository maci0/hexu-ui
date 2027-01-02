//! A light on the border of the message box. It leaves from under the send button, circles the box
//! while the agent works, and closes into a ring in the color of how the turn ended.

use crate::protocol::AgentStatus;
use crate::theme::Palette;
use crate::{flow, motion, pane};
use egui::epaint::Vertex;
use egui::{Color32, Id, Mesh, Pos2, Rect, Shape, Ui, Vec2};
use std::cell::RefCell;
use std::f32::consts::{FRAC_PI_2, TAU};

/// Seconds for one lap.
const LAP: f64 = 4.5;
/// The longest tail, as a share of the border.
const TAIL: f32 = 0.26;
/// Max vertex-row spacing for smooth rounded corners.
const STEP: f32 = 4.0;
/// The distance over which the head comes up.
const HEAD: f32 = 10.0;
/// The distance over which the ends of a ring fade until they meet.
const ENDS: f32 = 48.0;
/// Ring close duration fraction (remainder fades out).
const CLOSING: f32 = 0.45;
/// How far outside the border each vertex of a row is, and how much of the light shows there.
const ACROSS: [(f32, f32); 6] =
    [(8.0, 0.0), (1.25, 0.3), (0.5, 1.0), (-0.5, 1.0), (-1.25, 0.3), (-8.0, 0.0)];
/// The least share of the light that still shows without a glow, which leaves the line on the border.
const CORE: f32 = 1.0;

/// How thick the flat line of a square box is.
const LINE: f32 = 2.0;
/// The most pieces a flat line has: one on each side, and a second where it meets its own end.
const PIECES: usize = 5;

/// Rounded border centerline, clockwise from the send button at bottom right. Without a radius the
/// light is a flat line, all in one color.
#[derive(Clone, Copy)]
struct Track {
    rect: Rect,
    radius: f32,
}

impl Track {
    fn new(p: &Palette, rect: Rect, radius: u8) -> Self {
        if p.win2k || p.nextstep {
            return Self { rect: rect.expand(LINE * 0.5), radius: 0.0 };
        }
        let shrunk = rect.shrink(0.5);
        let max_r = (shrunk.width().min(shrunk.height()) * 0.5).max(0.0);
        let r = (f32::from(radius) - 0.5).clamp(0.0, max_r);
        Self { rect: shrunk, radius: r }
    }

    fn is_flat(&self) -> bool {
        self.radius == 0.0
    }

    fn length(&self) -> f32 {
        let size = self.rect.size();
        if size.x <= 0.0 || size.y <= 0.0 {
            return 0.0;
        }
        (2.0 * (size.x + size.y) - (8.0 - TAU) * self.radius).max(0.0)
    }

    /// Position and outward normal at `along` perimeter distance.
    fn at(&self, along: f32) -> (Pos2, Vec2) {
        let length = self.length();
        if length <= 0.0 {
            return (self.rect.center(), Vec2::DOWN);
        }
        let radius = self.radius;
        let inner = self.rect.shrink(radius);
        let quarter = radius * FRAC_PI_2;
        let mut left = along.rem_euclid(length);
        let sides = [
            (inner.width(), inner.right_bottom(), Vec2::LEFT, Vec2::DOWN),
            (inner.height(), inner.left_bottom(), Vec2::UP, Vec2::LEFT),
            (inner.width(), inner.left_top(), Vec2::RIGHT, Vec2::UP),
            (inner.height(), inner.right_top(), Vec2::DOWN, Vec2::RIGHT),
        ];
        for (side, from, toward, out) in sides {
            if left < side {
                return (from + toward * left + out * radius, out);
            }
            left -= side;
            if left < quarter {
                let (sin, cos) = (left / radius).sin_cos();
                let out = out * cos + toward * sin;
                return (from + toward * side + out * radius, out);
            }
            left -= quarter;
        }
        (inner.right_bottom() + Vec2::DOWN * radius, Vec2::DOWN)
    }

    /// Puts the pieces of a flat line on the last `tail` points of the way to `head`. Each piece ends
    /// in the corner it runs into, so none covers another. Those left over have no area.
    fn place_line(&self, pieces: &mut [Vertex], head: f32, tail: f32) {
        let length = self.length();
        if length <= 0.0 {
            let center = self.rect.center();
            for vertex in pieces.iter_mut() {
                vertex.pos = center;
            }
            return;
        }
        let size = self.rect.size();
        let sides = [
            (size.x, self.rect.right_bottom(), Vec2::LEFT, Vec2::DOWN),
            (size.y, self.rect.left_bottom(), Vec2::UP, Vec2::LEFT),
            (size.x, self.rect.left_top(), Vec2::RIGHT, Vec2::UP),
            (size.y, self.rect.right_top(), Vec2::DOWN, Vec2::RIGHT),
        ];
        let from = (head - tail).rem_euclid(length);
        let mut corner = 0.0;
        let mut found = sides.iter().cycle().take(2 * sides.len()).filter_map(|&(side, at, toward, out)| {
            let start = (from - corner).max(0.0);
            let end = (from + tail - corner).min(side);
            corner += side;
            let on = |along: f32| at + toward * (along + LINE * 0.5);
            (start < end).then(|| (on(start), on(end), out * (LINE * 0.5)))
        });
        let mut last = self.at(head).0;
        for piece in pieces.as_chunks_mut::<4>().0 {
            let (start, end, half) = found.next().unwrap_or((last, last, Vec2::ZERO));
            last = end;
            for (vertex, pos) in piece.iter_mut().zip([start + half, end + half, end - half, start - half]) {
                vertex.pos = pos;
            }
        }
    }

    fn line(&self, head: f32, tail: f32, color: Color32) -> Mesh {
        let mut mesh = Mesh::default();
        for piece in 0..PIECES as u32 {
            for _ in 0..4 {
                mesh.colored_vertex(Pos2::ZERO, color);
            }
            mesh.add_triangle(piece * 4, piece * 4 + 1, piece * 4 + 2);
            mesh.add_triangle(piece * 4, piece * 4 + 2, piece * 4 + 3);
        }
        self.place_line(&mut mesh.vertices, head, tail);
        mesh
    }

    /// Puts rows of vertices on the last `tail` points of the way to `head`.
    fn place(&self, rows: &mut [Vertex], head: f32, tail: f32) {
        if self.is_flat() {
            return self.place_line(rows, head, tail);
        }
        let last = (rows.len() / ACROSS.len()).saturating_sub(1).max(1) as f32;
        for (i, row) in rows.as_chunks_mut::<{ ACROSS.len() }>().0.iter_mut().enumerate() {
            let (at, out) = self.at(head - tail * i as f32 / last);
            for (vertex, (offset, _)) in row.iter_mut().zip(ACROSS) {
                vertex.pos = at + out * offset;
            }
        }
    }

    /// A light with its head at `head`. `shade` gives its color from the head, 0, to the end, 1.
    fn light(&self, head: f32, tail: f32, steps: u32, glows: bool, shade: impl Fn(f32) -> Color32) -> Mesh {
        let across = ACROSS.len() as u32;
        let mut mesh = Mesh::default();
        mesh.reserve_vertices(((steps + 1) * across) as usize);
        mesh.reserve_triangles((steps * (across - 1) * 2) as usize);
        for i in 0..=steps {
            let color = shade(i as f32 / steps as f32);
            for (_, share) in ACROSS {
                let share = if glows || share >= CORE { share } else { 0.0 };
                mesh.colored_vertex(Pos2::ZERO, color.gamma_multiply(share));
            }
        }
        for a in (0..steps * across).filter(|a| a % across != across - 1) {
            mesh.add_triangle(a, a + 1, a + across);
            mesh.add_triangle(a + 1, a + across, a + across + 1);
        }
        self.place(&mut mesh.vertices, head, tail);
        mesh
    }
}

fn steps(length: f32) -> u32 {
    (length / STEP).ceil().max(1.0) as u32
}

/// Orbiting halo (only vertex positions update per frame).
#[derive(Clone, Copy)]
pub struct Circling {
    track: Track,
    color: Color32,
    /// When it left the send button.
    since: f64,
    glows: bool,
}

impl Circling {
    /// Head perimeter position and tail length (pt).
    fn run(&self, now: f64) -> (f32, f32) {
        let laps = (now - self.since).max(0.0) / LAP;
        let length = self.track.length();
        (laps.fract() as f32 * length, (laps as f32).min(TAIL) * length)
    }

    pub fn mesh(&self, now: f64) -> Mesh {
        let (head, tail) = self.run(now);
        if self.track.is_flat() {
            return self.track.line(head, tail, self.color);
        }
        let longest = TAIL * self.track.length();
        self.track.light(head, tail, steps(longest), self.glows, |part| {
            let rise = (part * longest / HEAD).min(1.0);
            self.color.gamma_multiply(rise * (1.0 - part).powi(2))
        })
    }

    /// Moves a mesh made by [`Self::mesh`] to where it is at `now`.
    pub fn advance(&self, mesh: &mut Mesh, now: f64) {
        let (head, tail) = self.run(now);
        self.track.place(&mut mesh.vertices, head, tail);
    }

    /// The ring it closes into in `color`. `part` runs from 0 to 1.
    fn ring(&self, now: f64, color: Color32, part: f32) -> Mesh {
        let (head, tail) = self.run(now);
        let closed = 1.0 - (1.0 - (part / CLOSING).min(1.0)).powi(3);
        let left = 1.0 - ((part - CLOSING) / (1.0 - CLOSING)).clamp(0.0, 1.0);
        let length = self.track.length();
        let tail = egui::lerp(tail..=length, closed);
        let met = 1.0 - ((length - tail) / ENDS).min(1.0);
        let color = self.color.lerp_to_gamma(color, closed).gamma_multiply(left);
        if self.track.is_flat() {
            return self.track.line(head, tail, color);
        }
        self.track.light(head, tail, steps(tail), self.glows, |part| {
            let rise = (part * tail / HEAD).min(1.0);
            let ends = (part.min(1.0 - part) * tail / ENDS).min(1.0);
            let ring = egui::lerp(ends..=1.0, met);
            color.gamma_multiply(egui::lerp(rise * (1.0 - part).powi(2)..=ring, closed))
        })
    }

    /// The box around everything it can paint.
    pub fn bounds(&self) -> Rect {
        self.track.rect.expand(ACROSS[0].0)
    }
}

struct Shown {
    agent: String,
    works: bool,
    since: f64,
}

/// When the light of `agent` left the send button. One that already worked when it came into view
/// has been circling since the clock started.
fn left_at(agent: &str, works: bool, now: f64) -> f64 {
    thread_local! {
        static SHOWN: RefCell<Option<Shown>> = const { RefCell::new(None) };
    }
    SHOWN.with_borrow_mut(|slot| {
        if slot.as_ref().is_none_or(|shown| shown.agent != agent) {
            *slot = Some(Shown { agent: agent.to_owned(), works, since: 0.0 });
        }
        slot.as_mut().map_or(0.0, |shown| {
            if works && !shown.works {
                shown.since = now;
            }
            shown.works = works;
            shown.since
        })
    })
}

/// Paints the light of `agent` on the 1 point border of its message box `rect`, or in Windows 2000
/// and NeXTSTEP as a flat line around it. `now` is the clock that spinners share.
pub fn show(ui: &Ui, p: &Palette, agent: &str, status: AgentStatus, rect: Rect, radius: u8, now: f64) {
    let works = status == AgentStatus::Running;
    let since = left_at(agent, works, now);
    let shown = flow::presence(Id::unique("composer_light").with(agent), works);
    if !motion::effect(motion::Effect::StatusMotion) || !rect.is_positive() {
        return;
    }
    let track = Track::new(p, rect, radius);
    let light = Circling { track, color: p.dot_running.gamma_multiply(shown), since, glows: !p.eink };
    let painter = ui.painter();
    if let Some((color, part)) = motion::outcome(p, agent).filter(|_| !works) {
        let light = Circling { color: p.dot_running, ..light };
        painter.add(Shape::mesh(light.ring(now, color, part)));
    } else if shown > 0.0 {
        let mesh = RefCell::new(light.mesh(now));
        pane::moving(painter, light.bounds(), now, move |painter, now| {
            light.advance(&mut mesh.borrow_mut(), now);
            let at = painter.add(Shape::mesh(mesh.borrow().clone()));
            crate::render_cache::record_composer_light(painter, at, light);
        });
    }
}

/// The light of an agent that works, on the message box of a picture of the window.
pub fn show_sample(painter: &egui::Painter, p: &Palette, rect: Rect, radius: u8) {
    if !rect.is_positive() {
        return;
    }
    let light = Circling { track: Track::new(p, rect, radius), color: p.dot_running, since: 0.0, glows: !p.eink };
    let now = painter.ctx().input(|i| i.time);
    let mesh = RefCell::new(light.mesh(now));
    pane::moving(painter, light.bounds(), now, move |painter, now| {
        light.advance(&mut mesh.borrow_mut(), now);
        painter.add(Shape::mesh(mesh.borrow().clone()));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const TRACK: Track =
        Track { rect: Rect { min: Pos2::new(100.0, 50.0), max: Pos2::new(900.0, 150.0) }, radius: 17.5 };

    fn circling(since: f64) -> Circling {
        Circling { track: TRACK, color: Color32::WHITE, since, glows: true }
    }

    #[test]
    fn the_track_follows_the_border_without_a_gap() {
        let length = TRACK.length();
        let count = 4000;
        let step = length / count as f32;
        let mut before = TRACK.at(0.0).0;
        assert_eq!(before, Pos2::new(900.0 - 17.5, 150.0), "it starts below the send button");
        for i in 1..=count {
            let (at, out) = TRACK.at(step * i as f32);
            assert!(at.distance(before) <= step * 1.02, "a gap at {i}: {before:?} to {at:?}");
            assert!(TRACK.rect.expand(0.01).contains(at), "{at:?}");
            assert!((out.length() - 1.0).abs() < 1e-3);
            let nearest = TRACK.rect.shrink(TRACK.radius).clamp(at);
            assert!((nearest + out * TRACK.radius).distance(at) < 0.01, "{out:?} does not lead out at {at:?}");
            before = at;
        }
        assert!(before.distance(TRACK.at(0.0).0) < 0.05, "it ends where it starts");
    }

    #[test]
    fn the_light_grows_out_of_the_send_button() {
        let light = circling(10.0);
        assert_eq!(light.run(10.0), (0.0, 0.0));
        let (head, tail) = light.run(10.0 + LAP * 0.1);
        assert!((head - tail).abs() < 0.01, "the end has not left yet");
        let (_, tail) = light.run(10.0 + LAP * 7.5);
        assert_eq!(tail, TAIL * TRACK.length());
    }

    #[test]
    fn a_moved_light_is_the_one_drawn_anew() {
        let light = circling(1.0);
        let mut moved = light.mesh(1.2);
        assert!(moved.is_valid());
        for now in [1.3, 2.9, 5.6, 300.0] {
            light.advance(&mut moved, now);
            assert!(moved == light.mesh(now), "at {now}");
            assert!(moved.vertices.iter().all(|v| light.bounds().expand(0.01).contains(v.pos)));
        }
    }

    #[test]
    fn without_a_glow_only_the_line_on_the_border_shows() {
        let light = Circling { glows: false, ..circling(0.0) };
        for mesh in [light.mesh(20.0), light.ring(20.0, Color32::GREEN, CLOSING)] {
            assert!(mesh.vertices.iter().any(|v| v.color.a() > 200));
            for row in mesh.vertices.chunks(ACROSS.len()) {
                assert!([0, 1, 4, 5].iter().all(|&i| row[i].color == Color32::TRANSPARENT), "{row:?}");
            }
        }
    }

    #[test]
    fn a_ring_closes_and_then_goes_out() {
        let light = circling(0.0);
        let shown = |mesh: &Mesh| mesh.vertices.iter().map(|v| v.color.a()).max();
        let closed = light.ring(20.0, Color32::GREEN, CLOSING);
        let mut line = closed.vertices.iter().skip(2).step_by(ACROSS.len());
        assert!(line.clone().all(|v| v.color == Color32::GREEN), "even all around");
        let (first, last) = (line.next().unwrap().pos, line.next_back().unwrap().pos);
        assert!(first.distance(last) < 0.05, "{first:?} {last:?}");
        assert_eq!(shown(&light.ring(20.0, Color32::GREEN, 1.0)), Some(0));
        let open = light.ring(20.0, Color32::GREEN, CLOSING * 0.5);
        let line = |row: usize| open.vertices[row * ACROSS.len() + 2].color.a();
        let rows = open.vertices.len() / ACROSS.len();
        assert_eq!((line(0), line(rows - 1)), (0, 0), "the ends are soft until they meet");
        assert!(line(rows / 2) > 200);
    }

    /// The pieces of a flat line that have an area.
    fn pieces(mesh: &Mesh) -> Vec<Rect> {
        let rects = mesh.vertices.as_chunks::<4>().0.iter().map(|piece| {
            let [a, _, c, _] = piece.map(|v| v.pos);
            assert!(piece.iter().all(|v| [a.x, c.x].contains(&v.pos.x) && [a.y, c.y].contains(&v.pos.y)), "{piece:?}");
            Rect::from_two_pos(a, c)
        });
        rects.filter(|piece| piece.is_positive()).collect()
    }

    #[test]
    fn the_flat_line_keeps_to_the_square_edge_in_one_color() {
        let edge = Rect::from_min_max(Pos2::new(100.0, 50.0), Pos2::new(900.0, 100.0));
        let track = Track::new(&Palette::for_theme(crate::theme::ThemeKind::NextStep), edge, 18);
        let light = Circling { track, color: Color32::BLUE, since: 0.0, glows: true };
        let check = |mesh: &Mesh, tail: f32, color: Color32, at: f64| {
            assert!(mesh.is_valid());
            assert!(mesh.vertices.iter().all(|v| v.color == color), "one color at {at}");
            let pieces = pieces(mesh);
            for (i, piece) in pieces.iter().enumerate() {
                assert!(edge.expand(LINE + 0.01).contains_rect(*piece), "{piece:?} at {at}");
                assert!(!edge.shrink(0.01).intersects(*piece), "{piece:?} covers the box at {at}");
                assert!(pieces[..i].iter().all(|other| !other.shrink(0.01).intersects(*piece)), "twice at {at}");
            }
            let area: f32 = pieces.iter().map(Rect::area).sum();
            assert!((area - tail * LINE).abs() < 0.5, "{area} for a tail of {tail} at {at}");
        };
        let mut moved = light.mesh(0.0);
        assert!(pieces(&moved).is_empty(), "it starts with nothing");
        for i in 0..400 {
            let now = f64::from(i) * 0.037;
            light.advance(&mut moved, now);
            assert!(moved == light.mesh(now), "at {now}");
            check(&moved, light.run(now).1, Color32::BLUE, now);
            // Closed, it is a full frame in the color of how the turn ended, and then goes out.
            let closed = light.ring(now, Color32::GREEN, CLOSING);
            check(&closed, track.length(), Color32::GREEN, now);
            check(&light.ring(now, Color32::GREEN, 1.0), track.length(), Color32::TRANSPARENT, now);
        }
    }

    #[test]
    fn next_step_shows_work_and_how_it_ended_on_the_edge_of_the_text_field() {
        use crate::theme::ThemeKind;
        let colors = Palette::for_theme(ThemeKind::NextStep);
        let ends = [
            (AgentStatus::Idle, "idle", colors.dot_success),
            (AgentStatus::NeedsInput, "idle", colors.dot_warning),
            (AgentStatus::Failed, "error", colors.dot_danger),
        ];
        for (status, name, ended) in ends {
            let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
            state.frame_stats.show_hud = false;
            state.config.show_cpu_use = false;
            state.theme = ThemeKind::NextStep;
            state.config.theme = state.theme;
            state.sync_theme(&ctx);
            let frame = |state: &mut crate::state::AppState| -> Vec<Color32> {
                let input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 820.0))),
                    ..Default::default()
                };
                state.render_cache.invalidate();
                let mut out = ctx.run_ui(input, |ui| crate::ui::render_app(ui, state));
                out.textures_delta.clear();
                let near = |rect: Rect| -> Vec<Rect> {
                    let all = out.shapes.iter().map(|s| s.shape.visual_bounding_rect());
                    all.filter(|r| r.expand(9.0).contains_rect(rect) && rect.expand(9.0).contains_rect(*r)).collect()
                };
                // The light itself reaches `LINE` farther.
                let is_drawn = |edge: Rect| near(edge).iter().any(|r| {
                    r.expand(1.0).contains_rect(edge) && edge.expand(1.0).contains_rect(*r)
                });
                let line = |mesh: &Mesh| {
                    if mesh.vertices.len() != PIECES * 4 || !mesh.indices.starts_with(&[0, 1, 2, 0, 2, 3]) {
                        return None;
                    }
                    let color = mesh.vertices[0].color;
                    let ring = mesh.calc_bounds().shrink(LINE);
                    // A line on all sides shows where it runs.
                    let whole = ring.is_positive()
                        && pieces(mesh).iter().map(Rect::area).sum::<f32>() > 2.0 * LINE * (ring.width() + ring.height());
                    assert!(!whole || is_drawn(ring), "{ring:?} is not the text field, among {:?}", near(ring));
                    Some(color)
                };
                out.shapes.iter().filter_map(|s| match &s.shape {
                    Shape::Mesh(mesh) => line(mesh),
                    _ => None,
                }).collect()
            };
            for _ in 0..3 {
                frame(&mut state);
            }
            state.config.animate_interface = false;
            assert_eq!(frame(&mut state), [], "motion is off");
            state.config.animate_interface = true;
            for _ in 0..60 {
                frame(&mut state);
            }
            assert_eq!(frame(&mut state), [state.palette.dot_running], "it circles");
            state.agents.get_mut("agent-0").unwrap().snapshot.status = name.into();
            motion::status_changed("agent-0", None, AgentStatus::Running, status);
            let near = |c: &Color32| c.to_array().iter().zip(ended.to_array()).all(|(a, b)| a.abs_diff(b) < 16);
            let mut closed = false;
            let ends = (0..200).any(|_| {
                closed |= frame(&mut state).iter().any(near);
                !motion::is_moving()
            });
            assert!(closed && ends, "{status:?}: closed {closed}, went out {ends}");
            assert_eq!(frame(&mut state), [], "{status:?} leaves nothing behind");
        }
    }

    #[test]
    fn only_work_that_begins_in_view_leaves_from_the_button() {
        assert_eq!(left_at("a", true, 5.0), 0.0, "it already worked");
        assert_eq!(left_at("a", false, 6.0), 0.0);
        assert_eq!(left_at("a", true, 7.0), 7.0);
        assert_eq!(left_at("a", true, 8.0), 7.0);
        assert_eq!(left_at("b", true, 9.0), 0.0);
    }

    #[test]
    fn narrow_or_zero_radius_tracks_stay_finite_and_valid() {
        let dark = Palette::for_theme(crate::theme::ThemeKind::PaseoDark);
        let win2k = Palette::for_theme(crate::theme::ThemeKind::Windows2000);
        for (p, rect, radius) in [
            (&dark, Rect::from_min_size(Pos2::new(10.0, 10.0), Vec2::new(12.0, 8.0)), 18),
            (&dark, Rect::from_min_size(Pos2::new(10.0, 10.0), Vec2::new(100.0, 40.0)), 0),
            (&dark, Rect::from_min_size(Pos2::new(10.0, 10.0), Vec2::new(0.5, 0.5)), 18),
            (&win2k, Rect::from_min_size(Pos2::new(10.0, 10.0), Vec2::new(100.0, 40.0)), 18),
        ] {
            let track = Track::new(p, rect, radius);
            assert!(track.radius >= 0.0);
            assert!(track.length() >= 0.0);
            let light = Circling { track, color: Color32::WHITE, since: 0.0, glows: true };
            for mesh in [light.mesh(1.5), light.ring(1.5, Color32::GREEN, 0.3)] {
                assert!(mesh.is_valid());
                assert!(mesh.vertices.iter().all(|v| v.pos.x.is_finite() && v.pos.y.is_finite()));
            }
        }
    }

    #[test]
    fn a_turn_that_ends_closes_the_light_and_leaves_nothing_behind() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        state.frame_stats.show_hud = false;
        state.config.show_cpu_use = false;
        let frame = |state: &mut crate::state::AppState| -> Vec<Color32> {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 820.0))),
                ..Default::default()
            };
            state.render_cache.invalidate();
            let mut out = ctx.run_ui(input, |ui| crate::ui::render_app(ui, state));
            out.textures_delta.clear();
            let rows = |mesh: &Mesh| mesh.vertices.len().is_multiple_of(ACROSS.len()) && mesh.vertices.len() > 300;
            let brightest = |mesh: &Mesh| mesh.vertices.iter().map(|v| v.color).max_by_key(|c| c.a());
            let lights = out.shapes.iter().filter_map(|s| match &s.shape {
                Shape::Mesh(mesh) if rows(mesh) => brightest(mesh),
                _ => None,
            });
            lights.collect()
        };
        for _ in 0..3 {
            frame(&mut state);
        }
        let idle = {
            state.config.animate_interface = false;
            let idle = frame(&mut state).len();
            state.config.animate_interface = true;
            idle
        };
        assert_eq!(frame(&mut state).len(), idle + 1, "it circles");
        state.agents.get_mut("agent-0").unwrap().snapshot.status = "idle".into();
        motion::status_changed("agent-0", None, AgentStatus::Running, AgentStatus::Idle);
        let done = state.palette.dot_success;
        // Fade starts immediately on close.
        let near = |c: &Color32| c.to_array().iter().zip(done.to_array()).all(|(a, b)| a.abs_diff(b) < 16);
        let mut closed = false;
        let frames = (0..200).position(|_| {
            closed |= frame(&mut state).iter().any(near);
            !motion::is_moving()
        });
        assert!(closed, "a ring in the color of success");
        assert!((10..90).contains(&frames.expect("the ring goes out")), "{frames:?} frames");
        assert_eq!(frame(&mut state).len(), idle);
    }
}
