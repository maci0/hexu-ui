use super::{
    card, group_heading, ping_row, row_rule, setting_row, toggle_switch,
};
use crate::config::AppConfig;
use crate::icons::Icon;
use crate::motion::{self, Effect};
use crate::theme::Palette;
use egui::{Painter, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};

const ROWS: [(Effect, &str, &str); 7] = [
    (
        Effect::ThemeTransition,
        "Theme transition",
        "Reveal the new theme with a circular wipe.",
    ),
    (
        Effect::ZenTransition,
        "Zen transition",
        "Slide the side panels away and fade to grayscale.",
    ),
    (
        Effect::UiTransitions,
        "Interface transitions",
        "Glide selections and soften hover changes.",
    ),
    (
        Effect::GlassLighting,
        "Glass lighting",
        "Move the glass sheen with the pointer.",
    ),
    (
        Effect::AmbientMotion,
        "Ambient motion",
        "Animate the New workspace page and the Vibe orb.",
    ),
    (
        Effect::StatusMotion,
        "Status motion",
        "Animate activity indicators and fade in enlarged pictures.",
    ),
    (
        Effect::GraphAndArena,
        "Agent graph and arena",
        "Animate both pages.",
    ),
];

pub(super) fn show(ui: &mut Ui, config: &mut AppConfig, p: &Palette) -> bool {
    let mut changed = false;
    group_heading(ui, p, Icon::Play, "Animations & effects", "Choose which effects move.");
    card(ui, p, |ui| {
        ping_row(ui, "settings.motion", |ui| {
            setting_row(
                ui,
                p,
                "Motion",
                "Allow decorative motion throughout hexu.",
                |ui| {
                    changed |= toggle_switch(ui, p, &mut config.animate_interface, "Motion");
                },
            );
        });
        row_rule(ui, p);
        let title = "Arena visualizations";
        setting_row(ui, p, title, "Show the duel and play its sounds in Agent Arena.", |ui| {
            changed |= toggle_switch(ui, p, &mut config.arena_visualizations, title);
        });
        let previews_on = config.animates_interface();
        ui.add_enabled_ui(config.animate_interface, |ui| {
            for (effect, title, description) in ROWS {
                row_rule(ui, p);
                let enabled = effect.preference(&mut config.animation_effects);
                setting_row(ui, p, title, description, |ui| {
                    changed |= toggle_switch(ui, p, enabled, title);
                    ui.add_space(8.0);
                    preview(ui, *p, effect, previews_on && *enabled);
                });
            }
            row_rule(ui, p);
            ui.add_enabled_ui(config.animation_effects.ambient_motion, |ui| {
                let title = "Home animation";
                let description = "Animate the logo on the New workspace page. Needs ambient motion.";
                setting_row(ui, p, title, description, |ui| {
                    changed |= toggle_switch(ui, p, &mut config.animate_home, title);
                });
            });
        });
    });
    changed
}

fn preview(ui: &mut Ui, p: Palette, effect: Effect, animate: bool) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(56.0, 28.0), Sense::hover());
    if !ui.is_rect_visible(rect) || ui.input(|input| input.viewport().minimized == Some(true)) {
        return;
    }
    let painter = ui.painter().with_clip_rect(rect);
    painter.rect(
        rect,
        5,
        p.surface0,
        Stroke::new(1.0, p.border),
        StrokeKind::Inside,
    );
    let inside = rect.shrink(3.0);
    if animate {
        crate::render_cache::mark_unbaked();
        crate::pane::moving(&painter, inside, ui.input(|i| i.time), move |painter, _| {
            paint(painter, inside, &p, effect, Some(motion::now()));
        });
    } else {
        paint(&painter, inside, &p, effect, None);
    }
}

fn paint(painter: &Painter, rect: Rect, p: &Palette, effect: Effect, time: Option<f64>) {
    let center = rect.center();
    let accent = p.accent_text();
    let ink = p.foreground_muted;
    let cycle = time.map_or(0.0, |time| (time / 2.4).fract());
    let turn = (cycle * std::f64::consts::TAU) as f32;
    let swing = (1.0 - turn.cos()) * 0.5;
    let line = |a, b, color| painter.line_segment([a, b], Stroke::new(1.5, color));
    match effect {
        Effect::ThemeTransition => {
            let wipe = time.map_or(1.0, |_| (cycle * 1.65).min(1.0)) as f32;
            painter.rect_filled(rect, 3, p.surface3);
            let clip = painter.with_clip_rect(rect);
            clip.circle_filled(center - egui::vec2(13.0, 0.0), 42.0 * wipe, p.surface2);
            clip.circle_stroke(
                center - egui::vec2(13.0, 0.0),
                42.0 * wipe,
                Stroke::new(1.5, accent),
            );
            line(
                center - egui::vec2(7.0, 3.0),
                center + egui::vec2(7.0, -3.0),
                p.foreground,
            );
            line(
                center - egui::vec2(7.0, -3.0),
                center + egui::vec2(3.0, 3.0),
                p.foreground,
            );
        }
        Effect::ZenTransition => {
            let depth = time.map_or(1.0, |_| swing);
            let clip = painter.with_clip_rect(rect);
            for side in [-1.0, 1.0] {
                let dock = Rect::from_center_size(
                    center + egui::vec2(side * (17.0 + 15.0 * depth), 0.0),
                    egui::vec2(8.0, 14.0),
                );
                clip.rect_filled(dock, 2, accent.lerp_to_gamma(ink, depth));
            }
            painter.rect_filled(
                Rect::from_center_size(center, egui::vec2(20.0, 14.0)),
                3,
                p.surface3,
            );
            line(
                center - egui::vec2(6.0, 0.0),
                center + egui::vec2(6.0, 0.0),
                accent.lerp_to_gamma(ink, depth),
            );
        }
        Effect::UiTransitions => {
            let rail = Rect::from_center_size(center, egui::vec2(44.0, 15.0));
            painter.rect_filled(rail, 7, p.surface3);
            let position = time.map_or(1.0, |_| swing);
            let pill = Rect::from_center_size(
                center + egui::vec2(26.0 * (position - 0.5), 0.0),
                egui::vec2(16.0, 11.0),
            );
            painter.rect_filled(pill, 5, accent);
        }
        Effect::GlassLighting => {
            painter.rect_filled(rect, 4, p.surface3);
            let clip = painter.with_clip_rect(rect.shrink(1.0));
            let shine = center + egui::vec2(54.0 * (swing - 0.5), 0.0);
            if time.is_some() {
                for (offset, strength) in [(-3.0, 0.25), (0.0, 0.75), (3.0, 0.25)] {
                    clip.line_segment(
                        [
                            shine + egui::vec2(offset - 5.0, 10.0),
                            shine + egui::vec2(offset + 5.0, -10.0),
                        ],
                        Stroke::new(3.0, p.surface3.lerp_to_gamma(p.foreground, strength)),
                    );
                }
            }
            line(
                rect.left_top() + egui::vec2(5.0, 2.0),
                rect.right_top() + egui::vec2(-5.0, 2.0),
                ink,
            );
        }
        Effect::AmbientMotion => {
            painter.circle_filled(center, 8.0 + 2.0 * swing, p.surface3);
            painter.circle_stroke(center, 8.0 + 2.0 * swing, Stroke::new(1.0, ink));
            painter.circle_filled(center + 2.0 * Vec2::angled(turn), 4.0 + swing, accent);
        }
        Effect::StatusMotion => {
            if time.is_none() {
                super::super::widgets::paint_waiting_ring(painter, center, 7.0, ink);
                return;
            }
            painter.circle_stroke(center, 7.0, Stroke::new(1.0, ink));
            let arc = (0..=12)
                .map(|i| center + 7.0 * Vec2::angled(turn * 2.0 + i as f32 * 0.18))
                .collect();
            painter.add(egui::Shape::line(arc, Stroke::new(2.0, accent)));
        }
        Effect::GraphAndArena => {
            painter.circle_stroke(center, 8.0, Stroke::new(1.0, ink));
            let node = center + 8.0 * Vec2::angled(turn);
            line(center, node, ink);
            painter.circle_filled(center, 2.5, ink);
            painter.circle_filled(node, 3.0, accent);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::ThemeKind;
    use crate::ui::widgets::take_animated;

    #[test]
    fn renders_all_rows_and_animated_tiles_in_every_theme() {
        for theme in ThemeKind::ALL {
            let ctx = egui::Context::default();
            let p = Palette::for_theme(theme);
            let mut config = AppConfig::default();
            let mut frame = |time| {
                ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(700.0, 900.0),
                        )),
                        time: Some(time),
                        ..Default::default()
                    },
                    |ui| {
                        motion::tick(time, true);
                        show(ui, &mut config, &p);
                    },
                )
            };
            let mut first = frame(1.0);
            assert!(take_animated(), "{theme:?}");
            let second = frame(1.02);
            assert!(take_animated(), "{theme:?}");
            for (_, title, _) in ROWS {
                assert!(
                    first.shapes.iter().any(|shape| matches!(&shape.shape,
                    egui::Shape::Text(text) if text.galley.text() == title)),
                    "{theme:?}: {title}"
                );
            }
            let tiles = first
                .shapes
                .iter()
                .filter(|shape| {
                    matches!(&shape.shape,
                egui::Shape::Rect(tile) if tile.rect.size() == egui::vec2(56.0, 28.0)
                    && tile.fill == p.surface0)
                })
                .count();
            assert_eq!(tiles, ROWS.len(), "{theme:?}");
            assert_ne!(first.shapes, second.shapes, "{theme:?}");
            first.textures_delta.clear();
            second.drop_without_applying_deltas();
        }
    }

    #[test]
    fn switches_without_an_effect_are_disabled() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let p = Palette::for_theme(ThemeKind::Light);
        let disabled = |motion: bool, ambient: bool| {
            let mut config = AppConfig { animate_interface: motion, ..AppConfig::default() };
            config.animation_effects.ambient_motion = ambient;
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                show(ui, &mut config, &p);
            });
            out.textures_delta.clear();
            let tree = out.platform_output.accesskit_update.unwrap();
            let switches = tree.nodes.iter().filter(|(_, node)| node.toggled().is_some());
            switches.filter(|(_, node)| node.is_disabled()).count()
        };
        assert_eq!(disabled(true, true), 0);
        assert_eq!(disabled(true, false), 1, "the home animation needs ambient motion");
        assert_eq!(disabled(false, true), ROWS.len() + 1);
    }

    #[test]
    fn disabled_or_hidden_previews_do_not_schedule_animation_frames() {
        let ctx = egui::Context::default();
        let p = Palette::for_theme(ThemeKind::HexuDark);
        for (master, individual, visible) in [
            (false, true, true),
            (true, false, true),
            (true, true, false),
        ] {
            let mut config = AppConfig {
                animate_interface: master,
                ..AppConfig::default()
            };
            for (effect, _, _) in ROWS {
                *effect.preference(&mut config.animation_effects) = individual;
            }
            take_animated();
            ctx.run_ui(egui::RawInput::default(), |ui| {
                if !visible {
                    ui.set_clip_rect(Rect::NOTHING);
                }
                show(ui, &mut config, &p);
            })
            .drop_without_applying_deltas();
            assert!(
                !take_animated(),
                "master={master}, individual={individual}, visible={visible}"
            );
        }
    }
}
