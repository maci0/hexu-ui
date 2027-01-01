use super::{key_press, press_with, run_pass, test_ctx_and_state};
use crate::state::CommandScope;
use crate::ui::{composer, render_app};
use egui::{Key, Modifiers, Pos2, Rect, Vec2};

#[test]
fn a_palette_closed_by_a_click_opens_above_its_backdrop() {
    let (ctx, mut state) = test_ctx_and_state();
    let beside = Pos2::new(40.0, 500.0);
    state.command_center.open = true;
    run_pass(&ctx, &mut state, vec![egui::Event::PointerMoved(beside)]);
    for pressed in [true, false] {
        let button = egui::PointerButton::Primary;
        let modifiers = Modifiers::NONE;
        let click = egui::Event::PointerButton { pos: beside, button, pressed, modifiers };
        run_pass(&ctx, &mut state, vec![click]);
    }
    assert!(!state.command_center.open);
    run_pass(&ctx, &mut state, Vec::new());
    state.command_center.open = true;
    for _ in 0..3 {
        run_pass(&ctx, &mut state, Vec::new());
    }
    let panel = egui::Id::unique("hexu_cmd_panel");
    let at = ctx.memory(|m| m.area_rect(panel)).expect("the palette").center();
    let top = ctx.memory(|m| m.layer_id_at(at));
    assert_eq!(top, Some(egui::LayerId::new(egui::Order::Foreground, panel)));
}

#[test]
fn archiving_from_the_palette_takes_a_second_enter() {
    let (ctx, mut state) = test_ctx_and_state();
    state.command_center.open = true;
    state.command_center.query = "archive current agent".into();
    run_pass(&ctx, &mut state, Vec::new());
    run_pass(&ctx, &mut state, key_press(Key::Enter));
    assert!(state.command_center.open && state.command_center.confirming);
    run_pass(&ctx, &mut state, key_press(Key::Enter));
    assert!(!state.command_center.open);
}

#[test]
fn palette_live_previews_theme_and_reverts_on_escape() {
    let (ctx, mut state) = test_ctx_and_state();
    let original = state.theme;
    let original_surface = state.palette.surface0;
    let midnight_surface = crate::theme::Palette::for_theme(crate::theme::ThemeKind::Midnight).surface0;
    state.command_center.open_with_scope(CommandScope::Themes);
    state.command_center.query = "Midnight".into();
    run_pass(&ctx, &mut state, Vec::new());
    assert_eq!(state.palette.surface0, midnight_surface);
    assert_eq!(state.theme, original, "preview must not alter saved theme");
    assert_eq!(state.config.theme, original, "preview must not alter config");
    assert!(state.shows_theme(original));
    run_pass(&ctx, &mut state, key_press(Key::Escape));
    assert!(!state.command_center.open);
    assert_eq!(state.palette.surface0, original_surface);
    assert_eq!(state.theme, original);
    run_pass(&ctx, &mut state, Vec::new());
    let focused = ctx.memory(|m| m.focused());
    assert_eq!(focused, Some(composer::composer_id()), "closing returns focus to the message box");
}

#[test]
fn palette_fits_a_300px_window() {
    let (ctx, mut state) = test_ctx_and_state();
    state.command_center.open_with_scope(CommandScope::All);
    let short = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1024.0, 300.0))),
        ..Default::default()
    };
    for _ in 0..3 {
        let mut out = ctx.run_ui(short.clone(), |ui| render_app(ui, &mut state));
        out.textures_delta.clear();
    }
    let panel = egui::Id::unique("hexu_cmd_panel");
    let rect = ctx.memory(|m| m.area_rect(panel)).expect("the palette");
    assert!(rect.top() >= 0.0 && rect.bottom() <= 300.0, "palette rect {rect:?} overflows 300px");
}

#[test]
fn palette_scope_shortcuts_open_directly_to_commands_and_files() {
    let (ctx, mut state) = test_ctx_and_state();
    run_pass(&ctx, &mut state, press_with(Key::K, Modifiers::COMMAND | Modifiers::SHIFT));
    assert!(state.command_center.open);
    assert_eq!(state.command_center.scope, CommandScope::Commands);
    run_pass(&ctx, &mut state, press_with(Key::P, Modifiers::COMMAND));
    assert!(state.command_center.open);
    assert_eq!(state.command_center.scope, CommandScope::Files);
    run_pass(&ctx, &mut state, press_with(Key::P, Modifiers::COMMAND));
    assert!(!state.command_center.open);
}
