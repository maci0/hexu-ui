#[cfg(target_os = "linux")]
use super::shapes_and_page;
use super::{click_at, raw_input, run_pass, test_ctx_and_state};
use crate::state::{ActiveView, AppState};
use crate::theme::{Palette, ThemeKind};
use crate::ui::dialogs::show_yolo_confirm_modal;
use crate::ui::settings_view::show_settings;
use crate::ui::{render_app, settings, setup};
use crate::{flow, motion};
use egui::{Modifiers, Pos2, Rect, Vec2};
use std::time::Duration;

#[test]
fn onboarding_self_install_dismissals_and_progress() {
    let (ctx, mut state) = test_ctx_and_state();
    state.config.animate_interface = false;
    setup::open(&mut state);
    let find = |label: &str, state: &mut AppState| {
        let out = ctx.run_ui(raw_input(vec![]), |ui| render_app(ui, state));
        let position = out.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(t) if t.galley.text() == label => Some(t.pos + t.galley.size() * 0.5),
            _ => None,
        });
        out.drop_without_applying_deltas();
        position
    };
    assert!(find("Install hexu", &mut state).is_none());
    state.hexu_updates.installer.test_offer();
    assert!(find("Install hexu", &mut state).is_some());
    let later = find("Not now", &mut state).unwrap();
    click_at(&ctx, &mut state, later);
    assert!(!state.config.dismiss_self_install);
    assert!(find("Install hexu", &mut state).is_none());

    state.hexu_updates.installer.test_offer();
    let never = find("Don’t ask again", &mut state).unwrap();
    click_at(&ctx, &mut state, never);
    let saved = serde_json::to_value(&state.config).unwrap();
    state.config = serde_json::from_value(saved).unwrap();
    assert!(state.config.dismiss_self_install);
    state.hexu_updates.installer.test_offer();
    assert!(find("Install hexu", &mut state).is_none());

    state.config.dismiss_self_install = false;
    let install = find("Install hexu", &mut state).unwrap();
    click_at(&ctx, &mut state, install);
    assert!(find("Installing hexu", &mut state).is_some());
    state.hexu_updates.installer.progress = None;
    state.hexu_updates.installer.installed = true;
    state.hexu_updates.installer.cli_error = Some("offline".into());
    assert!(find("Relaunch hexu", &mut state).is_some());
    let retry = find("Retry hexu CLI", &mut state).unwrap();
    click_at(&ctx, &mut state, retry);
    assert!(find("Installing the hexu CLI", &mut state).is_some());
}

#[test]
fn setup_wizard_click_through_and_discard() {
    let (ctx, mut state) = test_ctx_and_state();
    state.config.animate_interface = false;
    let original = state.config.clone();
    let click = |label: &str, state: &mut AppState| {
        let mut output = ctx.run_ui(raw_input(vec![]), |ui| render_app(ui, state));
        let pos = output.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(t) if t.galley.text() == label => Some(t.pos + t.galley.size() * 0.5),
            _ => None,
        }).unwrap_or_else(|| panic!("missing {label}"));
        output.textures_delta.clear();
        click_at(&ctx, state, pos);
    };
    state.config.setup_pending = true;
    state.setup = Some(Box::new(setup::Wizard::new(&state.config)));
    for name in ["Simple", "Continue", "Continue", "Skip for now", "Skip for now", "Leave without saving"] {
        click(name, &mut state);
    }
    assert!(state.setup.is_none());
    assert_eq!(state.config, original);
    state.setup = Some(Box::new(setup::Wizard::new(&state.config)));
    for name in ["Expert", "Continue", "Continue", "Skip for now", "Skip for now", "Multi-agent", "Continue", "Continue", "Review", "Edit", "Review", "Finish"] {
        click(name, &mut state);
    }
    assert!(state.setup.is_none());
    assert!(state.config.sidebar_show_agents && state.config.list_subagents);
    assert_eq!(state.config.settings_level, crate::config::SettingsLevel::Expert);
    assert_ne!(state.active_view, ActiveView::ImportSessions);

    let (mut state, mut sent) = crate::session_import::tests::connected(&["claude"]);
    state.active_view = ActiveView::Settings;
    state.config.builtin_plugin_uis.import_sessions = false;
    state.setup = Some(Box::new(setup::Wizard::new(&state.config)));
    for name in ["Continue", "Continue", "Continue", "Skip for now", "Continue", "Continue", "Choose sessions", "Review"] {
        click(name, &mut state);
    }
    assert!(crate::session_import::tests::asks(&mut sent).is_empty());
    assert!(!state.config.builtin_plugin_uis.import_sessions);
    click("Finish", &mut state);
    assert_eq!(state.active_view, ActiveView::ImportSessions);
    run_pass(&ctx, &mut state, vec![]);
    let asks = crate::session_import::tests::asks(&mut sent);
    assert!(matches!(asks.as_slice(), [crate::ask::Ask::ImportableSessions { .. }]));
}

#[test]
fn feature_tour_click_through_live_themes_and_relaunch() {
    let (ctx, mut state) = test_ctx_and_state();
    state.config.animate_interface = false;
    state.config.theme = crate::theme::ThemeKind::PaseoDark;
    state.active_view = ActiveView::Settings;
    let click = |label: &str, state: &mut AppState| {
        let mut output = ctx.run_ui(raw_input(vec![]), |ui| render_app(ui, state));
        let pos = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(t) if t.galley.text() == label => Some(t.pos + t.galley.size() * 0.5),
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing {label}"));
        output.textures_delta.clear();
        click_at(&ctx, state, pos);
    };

    // Re-open Feature tour from Settings header button, try Vista Aero, then discard.
    click("Feature tour", &mut state);
    assert!(state.setup.is_some());
    click("Windows Vista Aero", &mut state);
    click("Discard theme", &mut state);
    assert!(state.setup.is_none());
    assert_eq!(state.config.theme, crate::theme::ThemeKind::PaseoDark);

    // Re-open, switch to Liquid Glass, click another feature card, and save via Done.
    click("Feature tour", &mut state);
    click("macOS Liquid Glass", &mut state);
    click("Several agents", &mut state);
    click("Done", &mut state);
    assert!(state.setup.is_none());
    assert_eq!(state.config.theme, crate::theme::ThemeKind::LiquidGlass);

    // Re-open and transition into the full setup wizard, then skip cleanly.
    click("Feature tour", &mut state);
    click("Full setup wizard", &mut state);
    click("Skip setup", &mut state);
    assert!(state.setup.is_none());
}

#[cfg(target_os = "linux")]
#[test]
fn notification_settings_select_each_mode() {
    use crate::config::AlertMode;

    let (ctx, mut state) = test_ctx_and_state();
    state.config.animate_interface = false;
    state.active_view = ActiveView::Settings;
    state.show_right_explorer = false;
    let choose = |label: &str, state: &mut AppState| {
        let (shapes, _) = shapes_and_page(state, &ctx);
        // The last one: "Standard" is also a level of the settings, further up.
        let pos = shapes.iter().rev().find_map(|shape| match &shape.shape {
            egui::Shape::Text(t) if t.galley.text() == label => Some(t.pos + t.galley.size() * 0.5),
            _ => None,
        }).unwrap_or_else(|| panic!("missing {label}"));
        click_at(&ctx, state, pos);
    };
    choose("Notifications", &mut state);
    for mode in [AlertMode::Quiet, AlertMode::NeedsInput, AlertMode::Standard] {
        choose(mode.label(), &mut state);
        assert_eq!(state.config.alert_mode(), mode);
    }
}

fn footer_button_center(ctx: &egui::Context, state: &mut AppState, prefix: &str) -> Pos2 {
    ctx.enable_accesskit();
    let mut out = ctx.run_ui(raw_input(Vec::new()), |ui| render_app(ui, state));
    out.textures_delta.clear();
    let update = out.platform_output.accesskit_update.take().expect("accessible names");
    update.nodes.iter().find_map(|(_, node)| {
        let rect = node.bounds()?;
        (rect.y0 > 700.0 && node.label()?.starts_with(prefix)).then(|| {
            Pos2::new((rect.x0 + rect.x1) as f32 * 0.5, (rect.y0 + rect.y1) as f32 * 0.5)
        })
    }).unwrap_or_else(|| panic!("no footer button {prefix:?}"))
}

#[cfg(target_os = "linux")]
#[test]
fn sidebar_bell_cycles_notification_modes() {
    use crate::config::AlertMode;

    let (ctx, mut state) = test_ctx_and_state();
    let bell = footer_button_center(&ctx, &mut state, "Notifications");
    for mode in [AlertMode::NeedsInput, AlertMode::Quiet, AlertMode::Standard] {
        click_at(&ctx, &mut state, bell);
        assert_eq!(state.config.alert_mode(), mode);
    }
}

#[test]
fn sidebar_yolo_button_opens_warning_and_disables_directly_when_on() {
    let (ctx, mut state) = test_ctx_and_state();
    let yolo_center = footer_button_center(&ctx, &mut state, "YOLO mode");

    click_at(&ctx, &mut state, yolo_center);
    assert!(state.yolo_confirm_open, "clicking the bottom-left YOLO button should show the warning");
    assert!(!state.yolo_mode);

    // Confirm enabling, then clicking the footer button again turns YOLO mode off directly.
    state.enable_yolo_mode();
    run_pass(&ctx, &mut state, Vec::new());
    assert!(state.yolo_mode);

    click_at(&ctx, &mut state, yolo_center);
    assert!(!state.yolo_mode);
    assert!(!state.yolo_confirm_open);
}

#[test]
fn the_yolo_warning_names_what_it_approves_at_once() {
    let (ctx, mut state) = test_ctx_and_state();
    let request = |id: &str, command: &str| {
        serde_json::from_value(serde_json::json!({
            "id": id, "name": "Bash", "kind": "tool", "title": "Run database migration",
            "detail": { "type": "shell", "command": command },
        }))
        .expect("request")
    };
    let entry = state.agents.get_mut("agent-0").expect("agent");
    entry.snapshot.pending_permissions = Some(vec![request("a", "psql -f 042.sql"), request("b", "rm -r old")]);
    state.yolo_confirm_open = true;
    let mut texts = Vec::new();
    for _ in 0..3 {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 700.0))),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| show_yolo_confirm_modal(ui.ctx(), &mut state));
        out.textures_delta.clear();
        texts = out
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
                _ => None,
            })
            .collect();
    }
    for text in ["Approves now: Run database migration and 1 more", "psql -f 042.sql"] {
        assert!(texts.iter().any(|shown| shown == text), "{text} is missing in {texts:?}");
    }
}

#[test]
fn toggling_experimental_setting_in_settings_view_invalidates_panes() {
    let (ctx, mut state) = test_ctx_and_state();
    ctx.enable_accesskit();
    state.config.settings_level = crate::config::SettingsLevel::Experimental;
    state.active_view = ActiveView::Settings;
    settings::open_experimental_section();
    let p = Palette::for_theme(ThemeKind::Light);
    let mut time = 0.0;

    let run_settings = |ctx: &egui::Context,
                        state: &mut AppState,
                        time: &mut f64,
                        events: Vec<egui::Event>|
     -> Vec<(String, Pos2)> {
        *time += 0.1;
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 900.0))),
            time: Some(*time),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                show_settings(ui, state, &p);
            });
        });
        let update = out
            .platform_output
            .accesskit_update
            .take()
            .expect("accesskit nodes");
        out.textures_delta.clear();
        update
            .nodes
            .iter()
            .filter_map(|(_, node)| {
                let bounds = node.bounds()?;
                let center = Pos2::new(
                    (bounds.x0 + bounds.x1) as f32 * 0.5,
                    (bounds.y0 + bounds.y1) as f32 * 0.5,
                );
                Some((node.label()?.to_owned(), center))
            })
            .collect()
    };

    let controls = run_settings(&ctx, &mut state, &mut time, Vec::new());
    let toggle_pos = controls
        .iter()
        .find(|(name, _)| name == "Compiled plugins")
        .unwrap_or_else(|| panic!("missing Experimental toggle in {controls:?}"))
        .1;
    state.changes = crate::pane::Changes::default();
    assert!(!state.config.experimental_aot_plugins);

    time += 1.0;
    run_settings(
        &ctx,
        &mut state,
        &mut time,
        vec![egui::Event::PointerMoved(toggle_pos)],
    );
    run_settings(
        &ctx,
        &mut state,
        &mut time,
        vec![egui::Event::PointerButton {
            pos: toggle_pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    run_settings(
        &ctx,
        &mut state,
        &mut time,
        vec![egui::Event::PointerButton {
            pos: toggle_pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );

    assert!(state.config.experimental_aot_plugins);
    assert!(
        state.changes != crate::pane::Changes::default(),
        "toggling an experimental flag must invalidate panes"
    );
}

#[test]
fn settings_max_fps_change_updates_frame_pacer_and_reschedules_same_frame() {
    let (ctx, mut state) = test_ctx_and_state();
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Duration>::new()));
    {
        let seen = std::sync::Arc::clone(&seen);
        ctx.set_request_repaint_callback(move |info| {
            seen.lock().unwrap().push(info.delay);
        });
    }
    {
        let pacer = state.frame_pacer.clone();
        ctx.map_request_repaint_callback(move |mut info| {
            info.delay = pacer.pace_delay(info.delay);
            info
        });
    }

    // Start at 15 FPS on Settings -> Performance.
    settings::open_section_by_name("performance", &mut state.config.settings_level);
    state.config.max_fps = Some(15);
    state.sync_max_fps(&ctx);
    assert_eq!(state.frame_pacer.max_fps(), Some(15));
    state.active_view = ActiveView::Settings;
    state.focus_composer = false;

    let run_settings = |state: &mut AppState, events: Vec<egui::Event>| {
        let _ = state.frame_pacer.try_begin_frame(crate::time::Instant::now());
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 3600.0))),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| render_app(ui, state));
        out.textures_delta.clear();
        out.shapes
    };

    let find_text = |shapes: &[egui::epaint::ClippedShape], needle: &str| -> Option<Pos2> {
        fn walk(shape: &egui::Shape, needle: &str) -> Option<Pos2> {
            match shape {
                egui::Shape::Text(text) if text.galley.text() == needle => {
                    Some(text.visual_bounding_rect().center())
                }
                egui::Shape::Vec(items) => items.iter().find_map(|s| walk(s, needle)),
                _ => None,
            }
        }
        shapes.iter().find_map(|c| walk(&c.shape, needle))
    };

    // Find the "Uncapped" preset button.
    let shapes = run_settings(&mut state, Vec::new());
    let uncapped = find_text(&shapes, "Uncapped").expect("Uncapped preset in Performance");

    // Simulate an active animation requesting an immediate repaint at 15 FPS (~66.7ms),
    // then clicking "Uncapped" during the next frame: render_app must update SharedFramePacer
    // and re-dispatch a 0ms repaint on that same frame without waiting for main.rs.
    seen.lock().unwrap().clear();
    let press = egui::Event::PointerButton {
        pos: uncapped,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    };
    let release = egui::Event::PointerButton {
        pos: uncapped,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    };
    let _ = run_settings(&mut state, vec![egui::Event::PointerMoved(uncapped), press]);
    ctx.request_repaint();
    seen.lock().unwrap().clear();
    let _ = run_settings(&mut state, vec![egui::Event::PointerMoved(uncapped), release]);

    assert_eq!(state.config.max_fps, None);
    assert_eq!(state.frame_pacer.max_fps(), None);
    let delays = seen.lock().unwrap().clone();
    assert!(
        delays.contains(&Duration::ZERO),
        "expected immediate 0ms reschedule on same frame when raising cap to Uncapped, got {delays:?}"
    );
}

#[test]
fn settings_paints_only_visible_previews_and_reuses_them() {
    let (ctx, mut state) = test_ctx_and_state();
    state.open_view(ActiveView::Settings);
    let mut show = |height| {
        crate::pane::take_counts();
        let mut input = raw_input(Vec::new());
        input.screen_rect = Some(input.screen_rect.unwrap().with_max_y(height));
        let mut out = ctx.run_ui(input, |ui| render_app(ui, &mut state));
        out.textures_delta.clear();
        crate::pane::take_counts().get("Appearance painted").copied().unwrap_or(0)
    };
    for height in [460.0, 600.0, 460.0] {
        let count = show(height);
        assert!(count > 0 && count < ThemeKind::ALL.len() as u32, "{count} previews at height {height}");
        for _ in 0..6 {
            show(height);
        }
        assert_eq!(show(height), 0);
    }
}

#[test]
fn a_preview_matches_fresh_paint_after_scrolling_or_changing_the_grid() {
    use crate::pane::{Changes, Panes, take_counts};
    let (ctx, state) = test_ctx_and_state();
    let mut panes = Panes::for_renderer();
    let mut paint = |x, y, width, bottom, theme, fresh: bool| {
        let mut changes = Changes::default();
        if fresh {
            changes.everything();
        }
        take_counts();
        let mut out = ctx.run_ui(raw_input(Vec::new()), |ui| {
            flow::begin_pass(false);
            motion::begin_pass();
            panes.begin(&ctx, &state, std::mem::take(&mut changes));
            let rect = egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(width, 160.0));
            let mut grid = ui.new_child(egui::UiBuilder::new().max_rect(rect));
            grid.set_clip_rect(ui.clip_rect().with_max_y(bottom));
            settings::theme_grid(&mut grid, &state.palette, &[theme], None);
            panes.end(&ctx);
        });
        out.textures_delta.clear();
        let paints = take_counts().get("Appearance painted").copied().unwrap_or(0);
        let triangles = ctx.tessellate(out.shapes, out.pixels_per_point).into_iter().map(|job| {
            let egui::epaint::Primitive::Mesh(mesh) = job.primitive else { panic!("expected a mesh") };
            (job.clip_rect, mesh)
        }).collect::<Vec<_>>();
        (paints, triangles)
    };
    let dark = ThemeKind::PaseoDark;
    for (x, y, width, bottom, theme) in [
        (10.0, 20.0, 420.0, 300.0, dark),
        (11.0, 20.0, 420.0, 300.0, dark),
        (11.0, 28.0, 420.0, 300.0, dark),
        (11.0, 28.0, 404.0, 300.0, dark),
        (11.0, 28.0, 404.0, 300.0, ThemeKind::Light),
        (11.0, 28.0, 404.0, 56.0, ThemeKind::Light),
    ] {
        let mut draw = |fresh| paint(x, y, width, bottom, theme, fresh);
        let (painted, first) = draw(false);
        assert_eq!(painted, u32::from(bottom == 300.0));
        let (_, fresh) = draw(true);
        assert!(first == fresh);
        for _ in 0..8 {
            draw(false);
        }
        let (painted, replay) = draw(false);
        assert_eq!(painted, 0);
        assert!(replay == fresh);
    }
}

#[test]
fn a_preview_follows_colors_that_change_under_the_same_name() {
    use crate::pane::{Changes, Panes, take_counts};
    let (ctx, state) = test_ctx_and_state();
    let mut panes = Panes::for_renderer();
    let mut paint = |colors: &[Palette], fresh: bool| {
        let mut changes = Changes::default();
        if fresh {
            changes.everything();
        }
        take_counts();
        let mut out = ctx.run_ui(raw_input(Vec::new()), |ui| {
            flow::begin_pass(false);
            motion::begin_pass();
            panes.begin(&ctx, &state, std::mem::take(&mut changes));
            let rect = egui::Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(200.0, 160.0));
            let mut card = ui.new_child(egui::UiBuilder::new().max_rect(rect));
            settings::theme_card(&mut card, "Auto", colors, false, 200.0, &state.palette);
            panes.end(&ctx);
        });
        out.textures_delta.clear();
        let paints = take_counts().get("Appearance painted").copied().unwrap_or(0);
        let meshes = ctx.tessellate(out.shapes, out.pixels_per_point).into_iter().map(|job| {
            let egui::epaint::Primitive::Mesh(mesh) = job.primitive else { panic!("expected a mesh") };
            (job.clip_rect, mesh)
        });
        (paints, meshes.collect::<Vec<_>>())
    };
    let [light, dark, zinc] = [ThemeKind::Light, ThemeKind::PaseoDark, ThemeKind::Zinc].map(Palette::for_theme);
    for colors in [&[light, dark][..], &[light, zinc], &[zinc, light], &[zinc]] {
        let (painted, first) = paint(colors, false);
        assert_eq!(painted, 1);
        let (_, fresh) = paint(colors, true);
        assert!(first == fresh);
        for _ in 0..8 {
            paint(colors, false);
        }
        let (painted, replay) = paint(colors, false);
        assert_eq!(painted, 0);
        assert!(replay == fresh);
    }
}

#[test]
fn settings_left_nav_cache_hits_when_steady_and_invalidates_on_category_fold() {
    let (ctx, mut state) = test_ctx_and_state();
    state.config.animate_interface = false;
    state.open_view(ActiveView::Settings);
    let mut step = || {
        crate::pane::take_counts();
        let mut out = ctx.run_ui(raw_input(Vec::new()), |ui| render_app(ui, &mut state));
        out.textures_delta.clear();
        crate::pane::take_counts().get("Page painted").copied().unwrap_or(0)
    };
    // Warm up until steady state caches the Page parts (header + left nav).
    for _ in 0..6 {
        step();
    }
    assert_eq!(step(), 0, "steady Settings frame should reuse cached Page parts");

    // Folding a category must invalidate the left nav cache immediately.
    crate::session::remember_flag("settings/hosts/closed", true);
    assert!(step() > 0, "folding a nav category must repaint the left nav");
    for _ in 0..6 {
        step();
    }
    assert_eq!(step(), 0, "folded left nav must settle back into cache hits");
    crate::session::remember_flag("settings/hosts/closed", false);
}

#[test]
fn settings_appearance_cache_hits_when_steady_and_invalidates_on_auto_pair_change() {
    let (ctx, mut state) = test_ctx_and_state();
    state.config.animate_interface = false;
    state.config.theme = ThemeKind::PaseoDark;
    state.config.auto_dark_theme = "dark".into();
    state.open_view(ActiveView::Settings);
    let mut step = || {
        crate::pane::take_counts();
        let mut out = ctx.run_ui(raw_input(Vec::new()), |ui| render_app(ui, &mut state));
        out.textures_delta.clear();
        crate::pane::take_counts().get("Page painted").copied().unwrap_or(0)
    };
    for _ in 0..6 {
        step();
    }
    assert_eq!(step(), 0, "steady Appearance page should hit cached Page parts");

    state.config.auto_dark_theme = "zinc".into();
    assert!(
        step() > 0,
        "changing the Auto theme pair must invalidate the Appearance theme gallery cache"
    );
    for _ in 0..6 {
        step();
    }
    assert_eq!(step(), 0, "updated Appearance page should settle back into cache hits");
}

#[test]
fn settings_search_stays_live_while_paginating_and_caches_again_when_cleared() {
    let (ctx, mut state) = test_ctx_and_state();
    ctx.enable_accesskit();
    state.config.animate_interface = false;
    state.open_view(ActiveView::Settings);

    let mut run = |events: Vec<egui::Event>| {
        crate::pane::take_counts();
        let mut out = ctx.run_ui(raw_input(events), |ui| render_app(ui, &mut state));
        let mut texts = Vec::new();
        fn collect(shape: &egui::Shape, out: &mut Vec<String>) {
            match shape {
                egui::Shape::Text(text) => out.push(text.galley.text().to_owned()),
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| collect(s, out)),
                _ => {}
            }
        }
        out.shapes.iter().for_each(|s| collect(&s.shape, &mut texts));
        let next_pos = out
            .platform_output
            .accesskit_update
            .take()
            .and_then(|tree| {
                tree.nodes.into_iter().find_map(|(_, node)| {
                    (node.label() == Some("Next matches")).then(|| {
                        let b = node.bounds()?;
                        Some(Pos2::new(
                            ((b.x0 + b.x1) * 0.5) as f32,
                            ((b.y0 + b.y1) * 0.5) as f32,
                        ))
                    })?
                })
            });
        out.textures_delta.clear();
        let painted = crate::pane::take_counts().get("Page painted").copied().unwrap_or(0);
        (painted, texts, next_pos)
    };

    for _ in 0..6 {
        run(Vec::new());
    }
    assert_eq!(run(Vec::new()).0, 0, "idle settings header must hit Page cache");

    // Open search with Ctrl+F and type a broad query that yields > 5 matches.
    let key = |key, modifiers, pressed| egui::Event::Key {
        key,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers,
    };
    run(vec![
        key(egui::Key::F, Modifiers::COMMAND, true),
        key(egui::Key::F, Modifiers::COMMAND, false),
    ]);
    run(vec![egui::Event::Text("a".into())]);
    let (_, texts, next_pos) = run(Vec::new());
    assert!(
        texts.iter().any(|t| t.starts_with("1 to 5 of ")),
        "expected first page of search matches, got {texts:?}"
    );
    let next_pos = next_pos.expect("Next matches button present");

    // Click "Next matches", moving focus off the text field, then settle several frames and click again.
    let click = |pos| {
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            },
        ]
    };
    run(click(next_pos));
    for _ in 0..3 {
        run(Vec::new());
    }
    let (_, page2, next_pos) = run(Vec::new());
    assert!(
        page2.iter().any(|t| t.starts_with("6 to 10 of ")),
        "expected second page of search matches, got {page2:?}"
    );
    // Second click after focus has already left the search field must still advance the page.
    let next_pos = next_pos.expect("Next matches button still present");
    run(click(next_pos));
    let (_, page3, _) = run(Vec::new());
    assert!(
        page3.iter().any(|t| t.starts_with("11 to 15 of ")),
        "expected third page of search matches even when search field is unfocused, got {page3:?}"
    );
}
