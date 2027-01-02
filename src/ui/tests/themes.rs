//! Auto in the running app: the pair it switches between, and how Settings offers it.
use super::*;
use crate::state::ActiveView;
use crate::theme::Palette;
use crate::theme_list::ThemeChoice;

const LIGHT: egui::Theme = egui::Theme::Light;
const DARK: egui::Theme = egui::Theme::Dark;

/// Draws until a theme that waits for a whole frame is in effect.
fn run_on(ctx: &egui::Context, state: &mut AppState, system: egui::Theme, events: Vec<egui::Event>) -> Vec<(String, Rect)> {
    let mut texts = Vec::new();
    for pass in 0..4 {
        let mut input = raw_input(if pass == 0 { events.clone() } else { Vec::new() });
        input.system_theme = Some(system);
        input.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 900.0)));
        let mut out = ctx.run_ui(input, |ui| render_app(ui, state));
        out.textures_delta.clear();
        texts = out
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some((text.galley.text().to_owned(), text.visual_bounding_rect())),
                _ => None,
            })
            .collect();
    }
    texts
}

fn click(ctx: &egui::Context, state: &mut AppState, system: egui::Theme, pos: Pos2) -> Vec<(String, Rect)> {
    let button = egui::PointerButton::Primary;
    let event = |pressed| egui::Event::PointerButton { pos, button, pressed, modifiers: Modifiers::NONE };
    run_on(ctx, state, system, vec![egui::Event::PointerMoved(pos)]);
    run_on(ctx, state, system, vec![event(true)]);
    run_on(ctx, state, system, vec![event(false)])
}

#[test]
fn a_live_system_change_switches_auto_to_the_chosen_theme_of_that_side() {
    let (ctx, mut state) = test_ctx_and_state();
    let look = |kind| Palette::for_theme(kind);
    state.set_theme(&ctx, ThemeKind::Auto);
    for (system, kind) in [(LIGHT, ThemeKind::Light), (DARK, ThemeKind::PaseoDark), (LIGHT, ThemeKind::Light)] {
        run_on(&ctx, &mut state, system, Vec::new());
        assert_eq!(state.palette, look(kind), "the default pair");
    }
    state.config.auto_light_theme = ThemeChoice::Builtin(ThemeKind::MacOs9);
    state.config.auto_dark_theme = ThemeChoice::Builtin(ThemeKind::Nikus);
    for (system, kind) in [(LIGHT, ThemeKind::MacOs9), (DARK, ThemeKind::Nikus), (LIGHT, ThemeKind::MacOs9)] {
        run_on(&ctx, &mut state, system, Vec::new());
        assert_eq!(state.palette, look(kind), "a pair of its own");
        assert_eq!(state.auto_palettes(), [look(ThemeKind::MacOs9), look(ThemeKind::Nikus)]);
        assert_eq!(state.theme, ThemeKind::Auto);
    }
    // Any other theme ignores both the system and the pair.
    state.set_theme(&ctx, ThemeKind::Zinc);
    for system in [LIGHT, DARK] {
        run_on(&ctx, &mut state, system, Vec::new());
        assert_eq!(state.palette, look(ThemeKind::Zinc));
    }
}

#[test]
fn auto_shows_a_plugin_theme_once_its_plugin_is_loaded() {
    let (ctx, mut state) = test_ctx_and_state();
    state.config.experimental_aot_plugins = true;
    state.config.auto_dark_theme = ThemeChoice::Plugin("night".into());
    state.set_theme(&ctx, ThemeKind::Auto);
    run_on(&ctx, &mut state, DARK, Vec::new());
    assert_eq!(state.palette, Palette::for_theme(ThemeKind::PaseoDark));
    state.aot_plugins.show_output("extra-themes", serde_json::json!({
        "themes": [{ "id": "night", "name": "Night", "appearance": "dark", "colors": { "background": "#010203" } }],
    }));
    run_on(&ctx, &mut state, DARK, Vec::new());
    assert_eq!(state.palette.surface0, egui::Color32::from_rgb(1, 2, 3));
    run_on(&ctx, &mut state, LIGHT, Vec::new());
    assert_eq!(state.palette, Palette::for_theme(ThemeKind::Light));
}

#[test]
fn settings_offer_a_pair_for_auto_with_only_the_themes_that_fit() {
    let (ctx, mut state) = test_ctx_and_state();
    state.active_view = ActiveView::Settings;
    let texts = run_on(&ctx, &mut state, DARK, Vec::new());
    assert!(!texts.iter().any(|(text, _)| text == "Dark theme"), "only Auto has a pair");
    state.set_theme(&ctx, ThemeKind::Auto);
    run_on(&ctx, &mut state, DARK, Vec::new());
    let texts = run_on(&ctx, &mut state, DARK, Vec::new());
    let title = texts.iter().find(|(text, _)| text == "Dark theme").expect("the dark side").1;
    let field = texts.iter()
        .filter(|(text, _)| text == "Dark")
        .min_by(|a, b| (a.1.top() - title.top()).abs().total_cmp(&(b.1.top() - title.top()).abs()))
        .expect("the theme in use").1;
    let before = texts.len();
    let texts = click(&ctx, &mut state, DARK, field.center());
    assert!(texts.len() > before && texts.iter().any(|(text, _)| text == "Filter themes"), "the menu is open");
    let texts = run_on(&ctx, &mut state, DARK, vec![egui::Event::Text("light".into())]);
    assert!(texts.iter().any(|(text, _)| text == "No theme matches"), "a light theme is offered: {texts:?}");
    let select_all = egui::Event::Key {
        key: Key::A, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::COMMAND,
    };
    run_on(&ctx, &mut state, DARK, vec![select_all]);
    run_on(&ctx, &mut state, DARK, vec![egui::Event::Text("nikus".into())]);
    run_on(&ctx, &mut state, DARK, key_press(Key::Enter));
    assert_eq!(state.config.auto_dark_theme, ThemeChoice::Builtin(ThemeKind::Nikus));
    assert_eq!((state.theme, state.palette), (ThemeKind::Auto, Palette::for_theme(ThemeKind::Nikus)));
}

#[test]
fn settings_tell_a_plugin_theme_from_a_built_in_one_of_the_same_name() {
    let (ctx, mut state) = test_ctx_and_state();
    state.active_view = ActiveView::Settings;
    state.config.experimental_aot_plugins = true;
    state.aot_plugins.show_output("extra-themes", serde_json::json!({
        "themes": [{ "id": "twin", "name": "Zinc", "appearance": "dark" }],
    }));
    state.set_plugin_theme(&ctx, "twin".into());
    let texts = run_on(&ctx, &mut state, DARK, Vec::new());
    assert!(texts.iter().any(|(text, _)| text.contains("Selected · Zinc (plugin)")), "{texts:?}");
    state.set_theme(&ctx, ThemeKind::Auto);
    for (choice, shown) in [
        (ThemeChoice::Builtin(ThemeKind::Zinc), "Zinc"),
        (ThemeChoice::Plugin("twin".into()), "Zinc (plugin)"),
    ] {
        state.config.auto_dark_theme = ThemeChoice::Builtin(ThemeKind::PaseoDark);
        let texts = run_on(&ctx, &mut state, DARK, Vec::new());
        let title = texts.iter().find(|(text, _)| text == "Dark theme").expect("the dark side").1;
        let field = texts.iter()
            .filter(|(text, _)| text == "Dark")
            .min_by(|a, b| (a.1.top() - title.top()).abs().total_cmp(&(b.1.top() - title.top()).abs()))
            .expect("the theme in use").1;
        click(&ctx, &mut state, DARK, field.center());
        run_on(&ctx, &mut state, DARK, vec![egui::Event::Text("zinc".into())]);
        run_on(&ctx, &mut state, DARK, key_press(Key::ArrowDown));
        if shown != "Zinc" {
            run_on(&ctx, &mut state, DARK, key_press(Key::ArrowDown));
        }
        run_on(&ctx, &mut state, DARK, key_press(Key::Enter));
        assert_eq!(state.config.auto_dark_theme, choice);
        let texts = run_on(&ctx, &mut state, DARK, Vec::new());
        let beside = |(text, at): &(String, Rect)| text == shown && (at.top() - title.top()).abs() < 20.0;
        assert!(texts.iter().any(beside), "{shown}: {texts:?}");
    }
}

#[test]
fn theme_menu_handles_empty_groups_and_scaled_typography_without_clipping() {
    let (ctx, state) = test_ctx_and_state();
    crate::theme::set_ui_font_size(16.0);
    let p = Palette::for_theme(ThemeKind::Light);
    let mut out = ctx.run_ui(raw_input(Vec::new()), |ui| {
        ui.set_width(244.0);
        ui.set_max_height(320.0);
        let find = |_query: &str| {
            vec![
                (Some(crate::theme_list::ThemeGroup::Light), Vec::new()),
                (
                    Some(crate::theme_list::ThemeGroup::Dark),
                    vec![(crate::theme_list::ThemeRef::Builtin(ThemeKind::PaseoDark), 0)],
                ),
            ]
        };
        crate::ui::theme_rows::theme_menu(
            ui,
            &p,
            find,
            |theme| theme == crate::theme_list::ThemeRef::Builtin(ThemeKind::PaseoDark),
            || state.auto_palettes(),
        );
    });
    crate::theme::set_ui_font_size(crate::config::DEFAULT_UI_FONT_SIZE);
    out.textures_delta.clear();
    let texts: Vec<_> = out
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
            _ => None,
        })
        .collect();
    assert!(texts.iter().any(|t| t == "Dark"), "should render non-empty group after empty leading group: {texts:?}");
    assert!(!texts.iter().any(|t| t == "Light"), "should skip empty group caption: {texts:?}");
    assert!(!texts.iter().any(|t| t == "No theme matches"), "should not show empty message: {texts:?}");
}
