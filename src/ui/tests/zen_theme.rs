//! Zen Mode shows the E-ink theme and leaves the saved one alone.

use super::{key_press, quiet, raw_input, run_pass, test_ctx_and_state};
use crate::eink::PAPER;
use crate::motion;
use crate::state::{AppState, CommandScope};
use crate::theme::{Palette, ThemeKind};
use crate::ui::render_app;
use crate::ui::shader::offscreen;
use egui::{Color32, Key, Pos2, Rect, Vec2};

const PLUGIN: &str = "sea";
const PLUGIN_SURFACE: Color32 = Color32::from_rgb(0x12, 0x34, 0x56);

struct TestGuard {
    clear_gpu: bool,
}

impl TestGuard {
    fn curtain_only() -> Self {
        Self { clear_gpu: false }
    }

    fn with_gpu() -> Self {
        Self { clear_gpu: true }
    }
}

impl Drop for TestGuard {
    fn drop(&mut self) {
        crate::ui::curtain::forget();
        motion::set_calm(false);
        motion::set_desaturation(0.0);
        motion::set_zen_motion(false);
        if self.clear_gpu {
            crate::pane::use_gpu(None);
        }
    }
}

fn with_plugin(state: &mut AppState) {
    state.config.experimental_aot_plugins = true;
    let theme = serde_json::json!({
        "id": PLUGIN, "name": "Sea", "appearance": "dark", "colors": { "background": "#123456" },
    });
    state.aot_plugins.show_output("sea-theme", serde_json::json!({ "themes": [theme] }));
    assert!(state.lists_compiled("sea-theme"));
}

/// The fills of large areas in one frame that are among `known`.
fn grounds(ctx: &egui::Context, state: &mut AppState, known: &[Color32]) -> Vec<Color32> {
    let mut out = ctx.run_ui(raw_input(Vec::new()), |ui| render_app(ui, state));
    out.textures_delta.clear();
    let mut seen: Vec<Color32> = out.shapes.iter().filter_map(|shape| match &shape.shape {
        egui::Shape::Rect(r) if r.rect.area() > 1e5 && known.contains(&r.fill) => Some(r.fill),
        _ => None,
    }).collect();
    seen.sort_unstable_by_key(Color32::to_array);
    seen.dedup();
    seen
}

#[test]
fn zen_mode_shows_e_ink_and_gives_back_the_theme_without_a_mixed_frame() {
    let _guard = TestGuard::curtain_only();
    for (kind, plugin) in [
        (ThemeKind::Midnight, None),
        (ThemeKind::Light, None),
        (ThemeKind::Auto, None),
        (ThemeKind::EInk, None),
        (ThemeKind::PaseoDark, Some(PLUGIN)),
    ] {
        for animate in [true, false] {
            let (ctx, mut state) = quiet();
            state.config.animate_interface = animate;
            with_plugin(&mut state);
            state.set_theme(&ctx, kind);
            if let Some(id) = plugin {
                state.set_plugin_theme(&ctx, id.into());
            }
            for _ in 0..40 {
                run_pass(&ctx, &mut state, Vec::new());
            }
            let own = state.palette;
            assert_eq!(own.surface0 == PLUGIN_SURFACE, plugin.is_some());
            for zen in [true, false] {
                let (from, to) = if zen { (own.surface0, PAPER) } else { (PAPER, own.surface0) };
                state.toggle_zen_mode(&ctx);
                let passes = ctx.cumulative_pass_nr();
                let frames: Vec<_> = (0..5).map(|_| grounds(&ctx, &mut state, &[from, to])).collect();
                assert_eq!(ctx.cumulative_pass_nr(), passes + 5, "each frame is painted once");
                for frame in &frames {
                    assert_eq!(frame.len(), 1, "{kind:?} {plugin:?}, zen {zen}, animate {animate}: {frames:?}");
                }
                // The old theme has one whole frame to go, since a frame reads what theme it draws before
                // Zen Mode takes hold. It never comes back.
                assert_eq!(frames[0], [from], "{kind:?} {plugin:?}, zen {zen}, animate {animate}");
                assert_eq!(frames[1..], vec![vec![to]; 4], "{kind:?} {plugin:?}, zen {zen}, animate {animate}");
                assert_eq!(state.config.theme, kind);
                assert_eq!(state.theme, kind);
                assert_eq!(state.config.active_plugin_theme.as_deref(), plugin);
                for _ in 0..90 {
                    run_pass(&ctx, &mut state, Vec::new());
                }
                assert!(!motion::is_moving() && !state.zen_panels.moving(zen));
            }
            assert_eq!(state.palette, own, "{kind:?} {plugin:?}");
        }
    }
}

#[test]
fn glass_and_classic_themes_come_back_whole() {
    let _guard = TestGuard::curtain_only();
    for kind in [ThemeKind::VistaAero, ThemeKind::LiquidGlass, ThemeKind::Windows2000, ThemeKind::WinXp, ThemeKind::MacOs9] {
        let (ctx, mut state) = quiet();
        state.set_theme(&ctx, kind);
        for zen in [false, true, false] {
            state.config.zen_mode = zen;
            for _ in 0..90 {
                run_pass(&ctx, &mut state, Vec::new());
            }
            let shown = if zen { ThemeKind::EInk } else { kind };
            assert_eq!(state.palette, Palette::for_theme(shown), "{kind:?}, zen {zen}");
        }
    }
}

#[test]
fn a_window_that_starts_in_zen_mode_begins_on_paper_and_remembers_its_theme() {
    let _guard = TestGuard::curtain_only();
    let (ctx, mut state) = test_ctx_and_state();
    state.config.zen_mode = true;
    state.sync_theme(&ctx);
    let own = Palette::for_theme(ThemeKind::PaseoDark).surface0;
    for _ in 0..3 {
        assert_eq!(grounds(&ctx, &mut state, &[own, PAPER]), [PAPER]);
    }
    // What a crash would leave on disk names the theme, and not E-ink.
    let saved = serde_json::to_value(&state.config).unwrap();
    assert_eq!((&saved["theme"], &saved["zenMode"]), (&"paseoDark".into(), &true.into()));
    state.config.zen_mode = false;
    for _ in 0..3 {
        run_pass(&ctx, &mut state, Vec::new());
    }
    assert_eq!(state.palette.surface0, own);
}

#[test]
fn a_theme_picked_in_zen_mode_is_saved_and_shows_afterwards() {
    let _guard = TestGuard::curtain_only();
    let (ctx, mut state) = quiet();
    with_plugin(&mut state);
    state.toggle_zen_mode(&ctx);
    for _ in 0..90 {
        run_pass(&ctx, &mut state, Vec::new());
    }
    state.set_theme(&ctx, ThemeKind::Midnight);
    assert_eq!(state.toast.as_ref().unwrap().title, "Midnight is saved. It shows when you leave Zen Mode.");
    assert!(state.shows_theme(ThemeKind::Midnight), "the menu marks what was picked");
    for _ in 0..3 {
        run_pass(&ctx, &mut state, Vec::new());
        assert_eq!(state.palette.surface0, PAPER);
    }
    state.set_plugin_theme(&ctx, PLUGIN.into());
    assert_eq!(state.toast.as_ref().unwrap().title, "Sea (plugin) is saved. It shows when you leave Zen Mode.");
    run_pass(&ctx, &mut state, Vec::new());
    assert_eq!(state.palette.surface0, PAPER);
    state.toast = None;
    state.toggle_zen_mode(&ctx);
    for _ in 0..90 {
        run_pass(&ctx, &mut state, Vec::new());
    }
    assert_eq!(state.palette.surface0, PLUGIN_SURFACE);
    state.set_theme(&ctx, ThemeKind::Light);
    assert!(state.toast.is_none(), "outside Zen Mode the theme shows at once");
}

#[test]
fn the_command_center_says_when_a_theme_picked_in_zen_mode_shows() {
    let _guard = TestGuard::curtain_only();
    for zen in [true, false] {
        let (ctx, mut state) = quiet();
        with_plugin(&mut state);
        if zen {
            state.toggle_zen_mode(&ctx);
        }
        for (query, name, id) in [("Midnight", "Midnight", None), ("Sea", "Sea (plugin)", Some(PLUGIN))] {
            state.command_center.open_with_scope(CommandScope::Themes);
            state.command_center.query = query.into();
            for _ in 0..4 {
                run_pass(&ctx, &mut state, Vec::new());
            }
            run_pass(&ctx, &mut state, key_press(Key::Enter));
            let said = state.toast.as_ref().unwrap().title.clone();
            let expected = if zen {
                format!("{name} is saved. It shows when you leave Zen Mode.")
            } else {
                format!("Theme: {name}")
            };
            assert_eq!(said, expected);
            assert_eq!(state.config.active_plugin_theme.as_deref(), id);
        }
        assert_eq!(state.config.theme, ThemeKind::Midnight);
    }
}

#[test]
fn a_theme_is_tried_out_in_color_in_zen_mode() {
    let _guard = TestGuard::curtain_only();
    let (ctx, mut state) = quiet();
    state.toggle_zen_mode(&ctx);
    for _ in 0..90 {
        run_pass(&ctx, &mut state, Vec::new());
    }
    assert_eq!(motion::desaturation(), 1.0);
    state.command_center.open_with_scope(CommandScope::Themes);
    state.command_center.query = "Midnight".into();
    for _ in 0..4 {
        run_pass(&ctx, &mut state, Vec::new());
    }
    assert_eq!(state.palette, Palette::for_theme(ThemeKind::Midnight));
    assert_eq!(motion::desaturation(), 0.0);
    assert!(!motion::is_on() && state.config.zen_mode);
    assert_eq!(state.config.theme, ThemeKind::PaseoDark);
    run_pass(&ctx, &mut state, key_press(Key::Escape));
    for _ in 0..4 {
        run_pass(&ctx, &mut state, Vec::new());
    }
    assert_eq!(state.palette, Palette::for_theme(ThemeKind::EInk));
    assert_eq!(motion::desaturation(), 1.0);
}

#[test]
fn the_grey_of_zen_mode_keeps_paper_and_ink() {
    let Some(render) = offscreen::render_state() else { return };
    let p = Palette::for_theme(ThemeKind::EInk);
    let greys = [p.surface0, p.foreground, p.surface_sidebar, p.surface1, p.surface4, p.border, p.foreground_muted];
    let colored = [Color32::RED, Color32::GREEN, Color32::BLUE, Color32::from_rgb(0xD9, 0x77, 0x57)];
    let fills: Vec<_> = greys.into_iter().chain(colored).collect();
    let size = Vec2::new(32.0 * fills.len() as f32, 32.0);
    let ctx = egui::Context::default();
    for share in [0.0, 0.01, 0.5, 0.99, 1.0] {
        let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)), ..Default::default() };
        let out = ctx.run_ui(input, |ui| {
            for (i, fill) in fills.iter().enumerate() {
                let at = Rect::from_min_size(Pos2::new(32.0 * i as f32, 0.0), Vec2::splat(32.0));
                ui.painter().rect_filled(at, 0.0, *fill);
            }
        });
        let pixels = offscreen::pixels_in_zen(&ctx, &render, out, size, share);
        let shown = |i: usize| {
            let at = (16 * size.x as usize + 32 * i + 16) * 4;
            [pixels[at], pixels[at + 1], pixels[at + 2]]
        };
        for (i, fill) in greys.iter().enumerate() {
            let exact = [fill.r(), fill.g(), fill.b()];
            let most = shown(i).iter().zip(exact).map(|(a, b)| a.abs_diff(b)).max().unwrap();
            // The first two are paper and ink.
            assert!(most <= if i < 2 { 0 } else { 2 }, "{fill:?} becomes {:?} at {share}", shown(i));
        }
        if share == 1.0 {
            for i in greys.len()..fills.len() {
                let [r, g, b] = shown(i);
                assert!(r >= g && g >= b && r - b <= 16, "{:?} keeps color: {:?}", fills[i], [r, g, b]);
            }
        }
    }
}

#[test]
fn zen_mode_switches_cleanly_when_zen_transition_effect_is_disabled() {
    let _guard = TestGuard::curtain_only();
    let (ctx, mut state) = quiet();
    state.config.animate_interface = true;
    state.config.animation_effects.zen_transition = false;
    state.set_theme(&ctx, ThemeKind::Midnight);
    for _ in 0..40 {
        run_pass(&ctx, &mut state, Vec::new());
    }
    let own = state.palette;
    state.toggle_zen_mode(&ctx);
    for _ in 0..5 {
        run_pass(&ctx, &mut state, Vec::new());
    }
    assert_eq!(state.palette.surface0, PAPER);
    assert!(!motion::is_moving() && !state.zen_panels.moving(true));
    state.toggle_zen_mode(&ctx);
    for _ in 0..5 {
        run_pass(&ctx, &mut state, Vec::new());
    }
    assert_eq!(state.palette, own);
    assert!(!motion::is_moving() && !state.zen_panels.moving(false));
}

#[test]
fn a_dark_theme_has_no_step_into_zen_mode_and_out_of_it() {
    has_no_step(ThemeKind::Midnight, true);
}

#[test]
fn a_light_theme_has_no_step_into_zen_mode_and_out_of_it() {
    has_no_step(ThemeKind::Light, true);
}

#[test]
fn opengl_has_no_step_into_zen_mode_and_out_of_it() {
    has_no_step(ThemeKind::Midnight, false);
}

#[test]
fn a_classic_font_theme_has_no_step_into_zen_mode_and_out_of_it() {
    has_no_step(ThemeKind::Windows2000, true);
}

/// With `wgpu` the picture of Zen Mode fades as one, and with OpenGL one shape after the other.
fn has_no_step(kind: ThemeKind, wgpu: bool) {
    let _guard = TestGuard::with_gpu();
    let Some(render) = offscreen::render_state() else { return };
    let size = Vec2::new(1280.0, 820.0);
    crate::pane::use_gpu(wgpu.then(|| render.clone()));
    let (ctx, mut state) = test_ctx_and_state();
    state.set_theme(&ctx, kind);
    // Points all over the window in one frame, as they are shown.
    let film = |state: &mut AppState, frames: usize| -> Vec<Vec<[u8; 3]>> {
        let mut frame = || {
            let out = ctx.run_ui(raw_input(Vec::new()), |ui| render_app(ui, state));
            let pixels = offscreen::pixels_in_zen(&ctx, &render, out, size, motion::desaturation());
            let points = (20..820).step_by(40).flat_map(|y| (20..1280).step_by(40).map(move |x| (y * 1280 + x) * 4));
            points.map(|at| [pixels[at], pixels[at + 1], pixels[at + 2]]).collect()
        };
        (0..frames).map(|_| frame()).collect()
    };
    film(&mut state, 60);
    let own = state.palette.surface0;
    let own = [own.r(), own.g(), own.b()];
    let paper = [PAPER.r(), PAPER.g(), PAPER.b()];

    state.config.zen_mode = true;
    let enters = film(&mut state, 90);
    let bare: Vec<usize> = (0..enters[0].len()).filter(|&i| enters[0][i] == own && enters[89][i] == paper).collect();
    assert!(bare.len() > 100, "{kind:?}: {} bare points", bare.len());
    // The side panels slide past some of the points.
    let still = bare.iter().filter(|&&i| enters[1..].iter().all(|frame| frame[i] == paper)).count();
    assert!(still * 10 > bare.len() * 6, "{kind:?}: only {still} of {} points stay paper", bare.len());

    state.config.zen_mode = false;
    let leaves = film(&mut state, 100);
    let bare: Vec<usize> = (0..leaves[0].len()).filter(|&i| leaves[0][i] == paper && leaves[99][i] == own).collect();
    assert!(bare.len() > 100, "{kind:?}: {} bare points", bare.len());
    let far = |a: [u8; 3], b: [u8; 3]| a.iter().zip(b).map(|(a, b)| a.abs_diff(b)).max().unwrap();
    assert!(bare.iter().all(|&i| far(leaves[1][i], paper) <= far(own, paper) / 10 + 2), "{kind:?}: it starts from paper");
    let limit = (u32::from(far(own, paper)) * 35 / 100 + 3) as u8;
    let smooth = bare.iter().filter(|&&i| leaves.windows(2).all(|pair| far(pair[0][i], pair[1][i]) <= limit)).count();
    assert!(smooth * 10 > bare.len() * 8, "{kind:?}: only {smooth} of {} points fade", bare.len());
    if wgpu {
        // The title bar and the page are as far on their way in every frame.
        let apart = |frame: &[[u8; 3]]| {
            let shown = bare.iter().map(|&i| frame[i][1]);
            shown.clone().max().unwrap() - shown.min().unwrap()
        };
        let even = leaves[1..12].iter().filter(|frame| apart(frame) <= 12).count();
        assert!(even >= 8, "{kind:?}: {:?}", leaves[1..12].iter().map(|frame| apart(frame)).collect::<Vec<_>>());
    }
}
