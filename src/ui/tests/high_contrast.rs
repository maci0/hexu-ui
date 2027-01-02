//! Measures the text of whole windows in the High Contrast themes against what is painted under it.

use super::{key_press, raw_input, test_ctx_and_state};
use crate::protocol::TimelineItem;
use crate::state::{ActiveView, AppState};
use crate::theme::{ThemeKind, contrast};
use crate::ui::{render_app, settings};
use egui::epaint::ClippedShape;
use egui::{Color32, Key, Rect, Shape};
use std::collections::BTreeSet;

const KINDS: [ThemeKind; 2] = [ThemeKind::HighContrastDark, ThemeKind::HighContrastLight];
const SECTIONS: [&str; 22] = [
    "appearance", "typography", "animations", "sidebar", "keybindings", "chat", "notifications", "timeline_tasks", "voice",
    "agents", "manager", "skills", "plugins", "budgets", "git", "connection", "local_daemon", "updates", "bug_reports",
    "performance", "doctor", "experimental",
];

fn flat(shape: &Shape, clip: Rect, out: &mut Vec<(Rect, Shape)>) {
    match shape {
        Shape::Vec(shapes) => shapes.iter().for_each(|shape| flat(shape, clip, out)),
        shape => out.push((clip, shape.clone())),
    }
}

/// The text whose contrast is less than 7, with the ratio. Adds how many rows it measured to `rows`.
fn faint(shapes: &[ClippedShape], page: Color32, rows: &mut usize) -> BTreeSet<String> {
    let mut all = Vec::new();
    for clipped in shapes {
        flat(&clipped.shape, clipped.clip_rect, &mut all);
    }
    let mut found = BTreeSet::new();
    for (at, (clip, shape)) in all.iter().enumerate() {
        let Shape::Text(text) = shape else { continue };
        let mut chars = text.galley.text().char_indices();
        for row in &text.galley.rows {
            // Where the bytes of this row's letters are. A row that was cut off ends with one of its own.
            let starts: Vec<_> = row.glyphs.iter().map(|_| chars.next().map(|(byte, _)| byte)).collect();
            if row.ends_with_newline {
                chars.next();
            }
            let letters = row.glyphs.iter().zip(starts);
            let Some((first, Some(byte))) = letters.into_iter().find(|(glyph, _)| !glyph.chr.is_whitespace()) else { continue };
            let middle = text.pos + row.pos.to_vec2() + first.logical_rect().center().to_vec2();
            if !clip.contains(middle) {
                continue;
            }
            let mut under = page;
            for (clip, shape) in &all[..at] {
                match shape {
                    Shape::Rect(rect) if rect.blur_width == 0.0 && clip.contains(middle) && rect.rect.contains(middle) => {
                        under = under.blend(rect.fill);
                    }
                    Shape::Circle(disc) if clip.contains(middle) && disc.center.distance(middle) < disc.radius => {
                        under = under.blend(disc.fill);
                    }
                    _ => {}
                }
            }
            let sections = &text.galley.job.sections;
            let Some(section) = sections.iter().find(|s| (s.byte_range.start.0..s.byte_range.end.0).contains(&byte)) else { continue };
            let format = &section.format;
            under = under.blend(format.background);
            let ink = match text.override_text_color {
                Some(ink) => ink,
                None if format.color == Color32::PLACEHOLDER => text.fallback_color,
                None => format.color,
            };
            let shown = under.blend(ink.gamma_multiply(text.opacity_factor));
            let ratio = contrast(shown, under);
            *rows += 1;
            // Eight-bit colors round the ratio a little.
            if ratio < 6.95 {
                found.insert(format!("{ratio:.2} {:?}: {ink:?} on {under:?}", text.galley.text()));
            }
        }
    }
    found
}

fn shown(ctx: &egui::Context, state: &mut AppState, events: Vec<egui::Event>) -> Vec<ClippedShape> {
    let mut out = ctx.run_ui(raw_input(events), |ui| render_app(ui, state));
    out.textures_delta.clear();
    std::mem::take(&mut out.shapes)
}

fn say(state: &mut AppState, item: TimelineItem, at: i64) {
    let timeline = state.timelines.entry("agent-0".into()).or_insert_with(|| crate::state::AgentTimeline::new("agent-0"));
    timeline.loaded = true;
    timeline.push_item(item, "2026-12-27T10:00:00Z", Some(at.unsigned_abs()));
}

#[test]
fn text_has_a_contrast_of_seven_on_every_page() {
    let (mut found, mut rows) = (BTreeSet::new(), 0);
    for kind in KINDS {
        let (ctx, mut state) = test_ctx_and_state();
        state.config.animate_interface = false;
        state.set_theme(&ctx, kind);
        let text = "A **bold** [link](https://example.com) with `code`.\n\n```rust\n// Why\nfn main() { let n = 1; }\n```\n\n| A | B |\n| --- | --- |\n| 1 | 2 |\n\n> Quoted\n\n- [x] Done\n- [ ] Open";
        say(&mut state, TimelineItem::UserMessage { text: "Ship `it`".into(), message_id: None, client_message_id: None, images: Vec::new() }, 1);
        say(&mut state, TimelineItem::AssistantMessage { text: text.into(), message_id: None }, 2);
        for view in ActiveView::ALL {
            // These are pictures, with colors of their own.
            if matches!(view, ActiveView::Arena | ActiveView::AgentGraph) {
                continue;
            }
            state.active_view = view;
            for _ in 0..3 {
                shown(&ctx, &mut state, Vec::new());
            }
            let page = state.palette.surface0;
            assert!(state.palette.high_contrast);
            found.extend(faint(&shown(&ctx, &mut state, Vec::new()), page, &mut rows).into_iter().map(|line| format!("{kind:?} {view:?} {line}")));
        }
    }
    println!("measured {rows} rows of text");
    assert!(rows > 1000, "only {rows}");
    assert!(found.is_empty(), "{found:#?}");
}

#[test]
fn text_has_a_contrast_of_seven_in_settings_and_the_command_center() {
    let (mut found, mut rows) = (BTreeSet::new(), 0);
    for kind in KINDS {
        let (ctx, mut state) = test_ctx_and_state();
        state.config.animate_interface = false;
        state.config.settings_level = crate::config::SettingsLevel::Expert;
        state.set_theme(&ctx, kind);
        state.active_view = ActiveView::Settings;
        for section in SECTIONS {
            assert!(settings::open_section_by_name(section, &mut state.config.settings_level), "{section}");
            for _ in 0..3 {
                shown(&ctx, &mut state, Vec::new());
            }
            let page = state.palette.surface0;
            found.extend(faint(&shown(&ctx, &mut state, Vec::new()), page, &mut rows).into_iter().map(|line| format!("{kind:?} {section} {line}")));
        }
        state.command_center.open = true;
        for key in [Key::ArrowDown, Key::ArrowDown] {
            shown(&ctx, &mut state, key_press(key));
        }
        let page = state.palette.surface0;
        found.extend(faint(&shown(&ctx, &mut state, Vec::new()), page, &mut rows).into_iter().map(|line| format!("{kind:?} commands {line}")));
        state.command_center.open_with_scope(crate::state::CommandScope::Themes);
        for key in [Key::ArrowDown, Key::ArrowDown] {
            shown(&ctx, &mut state, key_press(key));
        }
        let page = state.palette.surface0;
        found.extend(faint(&shown(&ctx, &mut state, Vec::new()), page, &mut rows).into_iter().map(|line| format!("{kind:?} theme-palette {line}")));
    }
    println!("measured {rows} rows of text");
    assert!(rows > 1000, "only {rows}");
    assert!(found.is_empty(), "{found:#?}");
}

#[test]
fn text_has_a_contrast_of_seven_in_the_theme_picker_menu() {
    let (mut found, mut rows) = (BTreeSet::new(), 0);
    for kind in KINDS {
        let (ctx, mut state) = test_ctx_and_state();
        state.config.animate_interface = false;
        state.config.experimental_aot_plugins = true;
        state.aot_plugins.show_output("extra-themes", serde_json::json!({
            "themes": [{ "id": "hc-plugin", "name": "HC Plugin", "appearance": if kind.is_dark() { "dark" } else { "light" } }],
        }));
        state.set_theme(&ctx, kind);
        state.active_view = ActiveView::Settings;
        for _ in 0..3 {
            shown(&ctx, &mut state, Vec::new());
        }
        let p = state.palette;
        let run = |events: Vec<egui::Event>| {
            let mut out = ctx.run_ui(raw_input(events), |ui| {
                egui::Frame::menu(ui.style()).show(ui, |ui| {
                    ui.set_width(244.0);
                    ui.set_max_height(360.0);
                    let find = |query: &str| crate::ui::command_center::matching_themes(state.plugin_themes(), query, |_| true);
                    crate::ui::theme_rows::theme_menu(
                        ui,
                        &p,
                        find,
                        |theme| state.uses_theme(theme),
                        || state.auto_palettes(),
                    );
                });
                crate::high_contrast::dress(ui.ctx());
            });
            out.textures_delta.clear();
            std::mem::take(&mut out.shapes)
        };
        for _ in 0..2 {
            run(Vec::new());
        }
        run(key_press(Key::ArrowDown));
        let shapes = run(key_press(Key::ArrowDown));
        found.extend(faint(&shapes, p.surface1, &mut rows).into_iter().map(|line| format!("{kind:?} theme-menu {line}")));
    }
    assert!(rows > 20, "only {rows}");
    assert!(found.is_empty(), "{found:#?}");
}
