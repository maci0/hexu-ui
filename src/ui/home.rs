//! The new conversation page. Moving toward the logo spins its hexagon up.

use crate::motion;
use crate::theme::{Palette, ui_font, ui_row};
use crate::icons::Icon;
use crate::ui::widgets::{
    cached_no_wrap_galley, hover_fill, muted, paint_icon_at, paint_truncated_text, selected_fill,
    tooltip, wrapped_galley,
};
use egui::{Color32, CornerRadius, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Ui, Vec2};
use fastframe_fonts::Weight;
use std::f32::consts::TAU;

const MARK: f32 = 128.0;
/// Room the mark and its orbit take in the layout.
const HERO_H: f32 = 176.0;
const LENS_RADIUS: f32 = 240.0;
/// Maximum travel of the letter over the hexagon.
const MAX_BEND: f32 = 4.0;
const DUST: usize = 34;
const STARS: usize = 56;
/// Turns successive points away from each other, so they never line up.
const GOLDEN_ANGLE: f32 = 2.399_963;
/// The dust comes to rest this long after the pointer last moved, so an idle window draws nothing.
const REST_AFTER: f64 = 12.0;
const STARTER_GAP: f32 = 8.0;
const STARTER_MARGIN: f32 = 12.0;
const STARTER_HEIGHT: f32 = 42.0;

/// A prompt offered on the empty canvas.
pub const STARTERS: [(Icon, &str, &str); 3] = [
    (Icon::Eye, "Review my changes", "Review my uncommitted changes. List bugs and risks first, then smaller issues."),
    (Icon::Wrench, "Find and fix a bug", "Find a bug in this project, explain its cause, and fix it with a regression test."),
    (Icon::Sparkles, "Explain this project", "Explain how this project is structured, what its main parts do, and where to start reading."),
];

#[derive(Clone, Copy, Default)]
struct Motion {
    /// Time of the last step.
    at: f64,
    moved_at: f64,
    /// Where the pointer was last.
    seen: Pos2,
    /// Where the lens is, on its way to the pointer.
    pointer: Pos2,
    /// How strongly the lens bends, 0 to 1.
    lens: f32,
    /// How far the dust has travelled, in seconds.
    phase: f32,
    angle: f32,
    speed: f32,
}

impl Motion {
    fn step(&mut self, now: f64, pointer: Option<Pos2>, center: Pos2, animate: bool) {
        // After a pause the dust goes on from where it stopped.
        let dt = (now - self.at).clamp(0.0, 0.1) as f32;
        self.at = now;
        if !animate {
            self.speed = 0.0;
            self.lens = 0.0;
            return;
        }
        if self.moved_at == 0.0 {
            self.moved_at = now;
        }
        let near = pointer.map_or(0.0, |at| lens_strength(at.distance(center)));
        if let Some(at) = pointer {
            if at != self.seen {
                self.seen = at;
                self.moved_at = now;
            }
            // A lens that was gone appears under the pointer instead of flying there.
            let follow = if self.lens < 0.01 { 1.0 } else { ease(dt, 14.0) };
            self.pointer += (at - self.pointer) * follow;
        }
        let awake = now - self.moved_at < REST_AFTER;
        self.speed += (f32::from(u8::from(awake)) - self.speed) * ease(dt, 2.0);
        if !awake && self.speed < 0.01 {
            self.speed = 0.0;
        }
        self.phase += dt * self.speed;
        self.lens += (near - self.lens) * ease(dt, 10.0);
        if (near - self.lens).abs() < 0.002 {
            self.lens = near;
        }
        self.angle = (self.angle + dt * self.speed * (0.22 + self.lens * 1.8)) % TAU;
    }

    fn is_moving(&self, pointer: Option<Pos2>, center: Pos2, animate: bool) -> bool {
        let near = pointer.map_or(0.0, |at| lens_strength(at.distance(center)));
        let settled = self.lens == if animate { near } else { 0.0 };
        let follows = self.lens > 0.0 && pointer.is_some_and(|at| at.distance(self.pointer) > 0.5);
        self.speed > 0.0 || !settled || follows
    }
}

/// The share of a distance covered in `dt` when approaching at `rate` per second.
fn ease(dt: f32, rate: f32) -> f32 {
    1.0 - (-dt * rate).exp()
}

/// Full at the centre of the mark and nothing from `LENS_RADIUS` on.
fn lens_strength(distance: f32) -> f32 {
    const CORE: f32 = 72.0 * 72.0;
    if distance >= LENS_RADIUS {
        return 0.0;
    }
    let edge = CORE / (CORE + LENS_RADIUS * LENS_RADIUS);
    ((CORE / (CORE + distance * distance) - edge) / (1.0 - edge)).clamp(0.0, 1.0)
}

/// Pushes `at` away from the pointer, by at most `MAX_BEND`.
fn bend(at: Pos2, pointer: Pos2, strength: f32) -> Pos2 {
    let away = at - pointer;
    let r2 = away.length_sq();
    let falloff = (1.0 - r2 / (120.0 * 120.0)).max(0.0);
    let push = away * (520.0 / (r2 + 260.0)) * falloff * falloff * strength;
    let length = push.length();
    if length > MAX_BEND {
        at + push * (MAX_BEND / length)
    } else {
        at + push
    }
}

/// Fills the space left with the hero, centred. Returns the starter prompt that was clicked.
pub fn show_home(
    ui: &mut Ui,
    p: &Palette,
    greeting: &str,
    detail: &str,
    starters: bool,
    animate: bool,
    zen: bool,
) -> Option<&'static str> {
    let area = ui.available_rect_before_wrap();
    let starter_width = (area.width() - 2.0 * STARTER_MARGIN).max(0.0);
    let columns = (((starter_width + STARTER_GAP) / (card_width() + STARTER_GAP)) as usize)
        .clamp(1, STARTERS.len());
    let font = |size| ui_font(Weight::Medium, size);
    let line = cached_no_wrap_galley(ui.painter(), greeting, font(25.0), p.foreground).size().x;
    let greeting_size = (25.0 * starter_width / line.max(1.0)).clamp(16.0, 25.0);
    let greeting_h = if starter_width > 0.0 {
        wrapped_galley(ui, greeting, font(greeting_size), p.foreground, starter_width)
            .size()
            .y
            .max(ui_row(34.0))
    } else {
        ui_row(34.0)
    };
    let detail_width = starter_width.min(520.0);
    let detail_h = if detail.is_empty() {
        0.0
    } else if detail_width > 0.0 {
        wrapped_galley(ui, detail, ui_font(Weight::Regular, 13.0), p.foreground_muted, detail_width)
            .size()
            .y
            .max(ui_row(20.0))
            + 8.0
    } else {
        ui_row(20.0) + 8.0
    };
    let text_h = greeting_h + detail_h;
    let starter_row = ui_row(STARTER_HEIGHT) + STARTER_GAP;
    let room = area.height() - text_h - 2.0 * STARTER_MARGIN - 24.0 + STARTER_GAP;
    let rows = if starters && starter_width >= ui_row(100.0) {
        (room / starter_row).max(0.0) as usize
    } else {
        0
    };
    let rows = rows.min(STARTERS.len().div_ceil(columns));
    let starters_h = if rows > 0 { 24.0 + rows as f32 * starter_row - STARTER_GAP } else { 0.0 };
    let has_hero = !zen && area.height() > HERO_H + text_h + starters_h + 32.0;
    let hero_h = if has_hero { HERO_H } else { 0.0 };
    let block = hero_h + text_h + starters_h;
    let top = area.top() + ((area.height() - block) * 0.44).max(12.0);
    if hero_h > 0.0 {
        let center = Pos2::new(area.center().x, top + HERO_H * 0.5).round();
        show_hero(ui, p, area, center, animate);
    }
    let mut picked = None;
    let body = Rect::from_min_max(Pos2::new(area.left(), (top + hero_h).min(area.max.y)), area.max);
    ui.scope_builder(egui::UiBuilder::new().max_rect(body), |ui| {
        ui.vertical_centered(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.scope(|ui| {
                ui.set_max_width(starter_width);
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(greeting)
                            .font(font(greeting_size))
                            .color(p.foreground),
                    )
                    .wrap(),
                );
            });
            if !detail.is_empty() {
                ui.add_space(8.0);
                ui.scope(|ui| {
                    ui.set_max_width(detail_width);
                    ui.add(egui::Label::new(muted(p, detail)).selectable(true).wrap());
                });
            }
            if rows > 0 {
                ui.add_space(24.0);
                picked = show_starters(ui, p, rows, columns, starter_width);
            }
        });
    });
    picked
}

/// Three of them are at most as wide as the message box below.
fn card_width() -> f32 {
    ui_row(192.0).min(268.0)
}

fn show_starters(
    ui: &mut Ui,
    p: &Palette,
    rows: usize,
    columns: usize,
    available_width: f32,
) -> Option<&'static str> {
    let width = card_width().min(available_width);
    let height = ui_row(STARTER_HEIGHT);
    let total_height = rows as f32 * (height + STARTER_GAP) - STARTER_GAP;
    let (area, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), total_height), Sense::hover());
    let mut picked = None;
    for (index, (icon, label, prompt)) in STARTERS.into_iter().take(rows * columns).enumerate() {
        let row = index / columns;
        let count = columns.min(STARTERS.len() - row * columns);
        let row_width = count as f32 * (width + STARTER_GAP) - STARTER_GAP;
        let left = area.center().x - row_width * 0.5 + (index % columns) as f32 * (width + STARTER_GAP);
        let top = area.top() + row as f32 * (height + STARTER_GAP);
        let rect = Rect::from_min_size(Pos2::new(left, top), Vec2::new(width, height));
        let response = ui.interact(rect, ui.scope_id().with(label), Sense::click());
        crate::render_cache::record_widget(&response);
        let hot = response.hovered() || response.has_focus();
        let pressed = response.is_pointer_button_down_on() && response.hovered();
        let glow = motion::hover(response.id, hot);
        let fill = if pressed {
            p.surface1.blend(selected_fill(p))
        } else {
            p.surface1.blend(hover_fill(p).gamma_multiply(glow))
        };
        let border = if response.has_focus() {
            p.border_focus
        } else if hot || pressed {
            p.hover_border()
        } else {
            p.border_accent
        };
        let card_radius = if p.macos9 || p.win2k || p.nextstep {
            CornerRadius::ZERO
        } else if p.winxp {
            CornerRadius::same(4)
        } else {
            CornerRadius::same(10)
        };
        let badge_radius = if p.macos9 || p.win2k || p.nextstep {
            CornerRadius::ZERO
        } else if p.winxp {
            CornerRadius::same(3)
        } else {
            CornerRadius::same(7)
        };
        let stroke_w = if response.has_focus() { 1.5 } else { 1.0 };
        if let Some(g) = p.glass {
            super::glass::paint_glass_control(
                ui.painter(),
                rect,
                f32::from(card_radius.nw),
                p,
                g,
                super::glass::GlassStyle::SecondaryButton,
                fill,
                if pressed { 1.0 } else { glow },
            );
            if response.has_focus() {
                let r = super::glass::effective_radius(
                    rect,
                    f32::from(card_radius.nw),
                    g,
                    super::glass::GlassStyle::SecondaryButton,
                );
                ui.painter().rect_stroke(
                    rect,
                    CornerRadius::same(r.round() as u8),
                    Stroke::new(stroke_w, border),
                    StrokeKind::Inside,
                );
            }
        } else {
            ui.painter().rect(rect, card_radius, fill, Stroke::new(stroke_w, border), StrokeKind::Inside);
            if p.win2k && response.has_focus() {
                crate::win2k::paint_focus(ui.painter(), rect.shrink(3.0), p.foreground);
            }
        }
        let icon_center = Pos2::new(rect.left() + 22.0, rect.center().y);
        let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
        let badge_fill = p.accent_tint(0.13 + 0.10 * glow);
        painter.rect_filled(
            Rect::from_center_size(icon_center, Vec2::splat(26.0)),
            badge_radius,
            badge_fill,
        );
        let icon_color = p.status_text(p.accent_bright, fill.blend(badge_fill));
        paint_icon_at(ui.ctx(), &painter, icon, icon_center, 14.0, icon_color);
        let label_left = rect.left() + 43.0;
        let label_room = (rect.right() - 10.0 - label_left).max(0.0);
        paint_truncated_text(
            &painter,
            label_left,
            rect.center().y,
            label_room,
            label,
            ui_font(Weight::Medium, 13.0),
            p.foreground,
        );
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label));
        if tooltip(response, p, prompt, None).clicked() {
            picked = Some(prompt);
        }
    }
    picked
}

pub(super) fn show_hero(ui: &Ui, p: &Palette, area: Rect, center: Pos2, animate: bool) {
    let id = egui::Id::unique("home_motion");
    let ctx = ui.ctx();
    let focused = ctx.input(|i| i.focused);
    let animate = animate && focused;
    let pointer = ctx.pointer_latest_pos().filter(|at| area.contains(*at));
    let mut motion = ctx.data(|d| d.get_temp::<Motion>(id)).unwrap_or_default();
    motion.step(ctx.input(|i| i.time), pointer, center, animate);
    ctx.data_mut(|d| d.insert_temp(id, motion));
    if motion.is_moving(pointer, center, animate) {
        crate::motion::next_frame(ctx);
    }

    let painter = ui.painter().with_clip_rect(area.intersect(ui.clip_rect()));
    let reach = (center.y - area.top()).min(area.bottom() - center.y).clamp(0.0, 190.0);
    paint_halo(&painter, p, center, reach);
    paint_stars(&painter, p, center);
    let grains: [_; DUST] = std::array::from_fn(|i| dust(i, &motion, center));
    let paint = |behind, tint| {
        let color = p.foreground_muted.lerp_to_gamma(tint, 0.85);
        for grain in grains.iter().filter(|g| g.behind == behind) {
            let distance = grain.at.distance(center);
            let fade = ((distance - MARK * 0.41) / 22.0).clamp(0.0, 1.0);
            if fade > 0.0 {
                painter.circle_filled(grain.at, grain.radius, color.gamma_multiply(grain.opacity * fade));
            }
        }
    };
    let back_dust = if p.eink { p.foreground_muted } else { Color32::from_rgb(81, 176, 255) };
    let front_dust = if p.eink { p.foreground } else { Color32::from_rgb(245, 158, 11) };
    paint(true, back_dust);
    paint_logo(&painter, center, MARK, motion.angle, bend(center, motion.pointer, motion.lens), p.dark);
    paint(false, front_dust);
}

/// A soft glow in the accent colour behind the mark, `reach` wide to each side.
fn paint_halo(painter: &egui::Painter, p: &Palette, center: Pos2, reach: f32) {
    if reach <= 0.0 {
        return;
    }
    const STEPS: u32 = 48;
    let opacity = if p.dark { 0.17 } else { 0.10 };
    let rings = [(0.0, opacity), (0.35, opacity * 0.55), (0.65, opacity * 0.16), (1.0, 0.0)];
    let mut mesh = egui::Mesh::default();
    for (radius, opacity) in rings {
        let color = p.accent_bright.gamma_multiply(opacity);
        for step in 0..STEPS {
            let angle = step as f32 / STEPS as f32 * TAU;
            mesh.colored_vertex(center + Vec2::angled(angle) * reach * radius, color);
        }
    }
    for ring in 0..rings.len() as u32 - 1 {
        for step in 0..STEPS {
            let next = (step + 1) % STEPS;
            let (inner, outer) = (ring * STEPS, (ring + 1) * STEPS);
            mesh.add_triangle(inner + step, outer + step, outer + next);
            mesh.add_triangle(inner + step, outer + next, inner + next);
        }
    }
    painter.add(Shape::mesh(mesh));
}

fn paint_stars(painter: &egui::Painter, p: &Palette, center: Pos2) {
    for i in 0..STARS {
        let out = (i as f32 / (STARS - 1) as f32).sqrt();
        let at = center + Vec2::angled(i as f32 * GOLDEN_ANGLE) * (48.0 + out * 210.0);
        let radius = if i % 6 == 0 { 1.0 } else { 0.6 };
        let color = p.foreground_muted.gamma_multiply(0.42 * (1.0 - out * 0.7));
        painter.circle_filled(at, radius, color);
    }
}

struct Grain {
    at: Pos2,
    radius: f32,
    opacity: f32,
    behind: bool,
}

/// One grain on a tilted orbit. Closer ones are faster.
fn dust(i: usize, motion: &Motion, center: Pos2) -> Grain {
    const TILT: f32 = -0.244;
    let seed = ((i * 13) % DUST) as f32 / (DUST - 1) as f32;
    let orbit = 84.0 + seed * 68.0;
    let speed = 0.42 / (orbit / 80.0).powf(1.5);
    let angle = i as f32 * GOLDEN_ANGLE + motion.phase * speed;
    let flat = Vec2::new(angle.cos() * orbit, angle.sin() * orbit * 0.32);
    let (sin, cos) = TILT.sin_cos();
    let at = center + Vec2::new(cos * flat.x - sin * flat.y, sin * flat.x + cos * flat.y);
    let to = motion.pointer - at;
    let pull = motion.lens * (520.0 / (to.length_sq() + 300.0)).min(0.34);
    Grain {
        at: at + to * pull,
        radius: if i.is_multiple_of(5) { 1.5 } else { 0.9 },
        opacity: 0.35 + seed * 0.4,
        behind: angle.sin() < 0.0,
    }
}

/// The logo: its hexagon turned by `angle`, and the letter with its cursor upright at `at`. `dark` is
/// whether the surface behind it is.
pub(super) fn paint_logo(painter: &egui::Painter, center: Pos2, width: f32, angle: f32, at: Pos2, dark: bool) {
    const SHEET: Vec2 = Vec2::new(768.0, 288.0);
    const INK: Color32 = Color32::from_rgb(0x14, 0x15, 0x18);
    let ctx = painter.ctx();
    let id = egui::Id::unique("logo_parts");
    let texture = ctx.data(|d| d.get_temp::<egui::TextureHandle>(id)).unwrap_or_else(|| {
        let png = include_bytes!("../../assets/icons/logo-parts.png");
        let rgba = image::load_from_memory(png).expect("the parts of the logo").into_rgba8();
        let image = egui::ColorImage::from_rgba_unmultiplied([SHEET.x as usize, SHEET.y as usize], rgba.as_raw());
        let texture = ctx.load_texture("logo", image, egui::TextureOptions::LINEAR);
        ctx.data_mut(|d| d.insert_temp(id, texture.clone()));
        texture
    });

    // The second row has simpler shapes for small sizes.
    let (top, side) = if width > 32.0 { (0.0, 256.0) } else { (256.0, 32.0) };
    let part = |column: f32| {
        let corner = Vec2::new(column * side, top);
        Rect::from_min_max((corner / SHEET).to_pos2(), ((corner + Vec2::splat(side)) / SHEET).to_pos2())
    };
    let (hexagon, letter) = if dark { (Color32::WHITE, INK) } else { (INK, Color32::WHITE) };
    let size = Vec2::splat(width);
    let mut mesh = egui::Mesh::with_texture(texture.id());
    mesh.add_rect_with_uv(Rect::from_center_size(center, size), part(0.0), hexagon);
    mesh.rotate(egui::emath::Rot2::from_angle(angle), center);
    mesh.add_rect_with_uv(Rect::from_center_size(at, size), part(1.0), letter);
    mesh.add_rect_with_uv(Rect::from_center_size(at, size), part(2.0), Color32::WHITE);
    painter.add(Shape::mesh(mesh));
}

#[cfg(test)]
mod tests {
    use super::*;

    const CENTER: Pos2 = Pos2::new(400.0, 300.0);

    #[test]
    fn the_lens_bends_nearby_points_away_and_leaves_far_ones() {
        let near = CENTER + Vec2::new(10.0, 0.0);
        assert!(bend(near, CENTER, 1.0).x > near.x);
        for x in 1..200 {
            let at = CENTER + Vec2::new(x as f32, 0.0);
            assert!(bend(at, CENTER, 1.0).distance(at) <= MAX_BEND + 0.01);
        }
        let far = CENTER + Vec2::new(150.0, 0.0);
        assert_eq!(bend(far, CENTER, 1.0), far);
        assert_eq!(bend(near, CENTER, 0.0), near);
        assert_eq!(bend(CENTER, CENTER, 1.0), CENTER);
    }

    #[test]
    fn motion_comes_to_rest_when_the_pointer_does() {
        let mut motion = Motion::default();
        let pointer = Some(CENTER + Vec2::new(30.0, 0.0));
        let mut now = 1.0;
        let mut run = |motion: &mut Motion, seconds: f64| {
            let end = now + seconds;
            while now < end {
                now += 0.033;
                motion.step(now, pointer, CENTER, true);
            }
        };
        run(&mut motion, 2.0);
        assert!(motion.is_moving(pointer, CENTER, true));
        assert!(motion.phase > 0.5);
        run(&mut motion, REST_AFTER + 6.0);
        assert!(!motion.is_moving(pointer, CENTER, true));
    }

    #[test]
    fn approaching_the_logo_spins_it_up_and_disabling_motion_stops_it_immediately() {
        let mut near = Motion::default();
        let mut far = Motion::default();
        for step in 1..30 {
            let now = f64::from(step) / 30.0;
            near.step(now, Some(CENTER), CENTER, true);
            far.step(now, None, CENTER, true);
        }
        assert!(near.angle > far.angle && far.angle > 0.0);
        let angle = near.angle;
        near.step(1.0, Some(CENTER), CENTER, false);
        assert_eq!(near.angle, angle);
        assert!(!near.is_moving(Some(CENTER), CENTER, false));
    }

    #[test]
    fn nothing_moves_when_animation_is_off() {
        let mut motion = Motion::default();
        for step in 1..60 {
            motion.step(f64::from(step) * 0.033, Some(CENTER), CENTER, false);
        }
        assert!(!motion.is_moving(Some(CENTER), CENTER, false));
        assert_eq!((motion.phase, motion.lens), (0.0, 0.0));
    }

    #[test]
    fn show_home_handles_tiny_and_narrow_viewports_cleanly() {
        let ctx = egui::Context::default();
        let p = Palette::for_theme(crate::theme::ThemeKind::PaseoDark);
        for size in [Vec2::new(160.0, 120.0), Vec2::new(20.0, 8.0), Vec2::new(320.0, 480.0)] {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                let picked = show_home(
                    ui,
                    &p,
                    "What should we build in a-very-long-workspace-name?",
                    "Choose a project below, then write the first message.",
                    true,
                    false,
                    false,
                );
                assert!(picked.is_none());
            });
            out.textures_delta.clear();
        }
    }
}
