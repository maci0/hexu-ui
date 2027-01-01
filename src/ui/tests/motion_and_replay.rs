use super::{frames_until_rest, key_press, quiet, raw_input, run_pass, test_ctx_and_state};
use crate::motion;
use crate::pane;
use crate::state::{ActiveView, AppState, CommandScope};
use crate::theme::ThemeKind;
use crate::ui::sidebar::{BAR_HEIGHT, ICON_COLUMN_X};
use crate::ui::{CARD_MARGIN, render_app, titlebar};
use egui::{Color32, Key, Modifiers, Pos2, Rect};
use std::time::Duration;

#[test]
fn a_panel_that_slides_in_leaves_no_gap_in_the_ground() {
    let (ctx, mut state) = test_ctx_and_state();
    run_pass(&ctx, &mut state, Vec::new());
    frames_until_rest(&ctx, &mut state);
    state.show_right_explorer = !state.show_right_explorer;
    let mut out = ctx.run_ui(raw_input(Vec::new()), |ui| render_app(ui, &mut state));
    out.textures_delta.clear();
    assert!(motion::is_moving());
    let window = ctx.viewport_rect();
    let covers = |s: &egui::epaint::ClippedShape| {
        matches!(&s.shape, egui::Shape::Rect(r) if r.fill == state.palette.surface_sidebar && r.rect == window)
            && s.clip_rect.contains_rect(window)
    };
    assert!(out.shapes.iter().any(covers));
}

#[test]
fn a_running_agent_out_of_view_does_not_keep_the_window_busy() {
    let (ctx, mut state) = test_ctx_and_state();
    state.config.show_cpu_use = false;
    let delay = |state: &mut AppState| {
        let mut delay = Duration::ZERO;
        for _ in 0..40 {
            let mut out = ctx.run_ui(raw_input(Vec::new()), |ui| render_app(ui, state));
            out.textures_delta.clear();
            delay = out.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
        }
        delay
    };
    // The slowest pace of what moves, in a window that the user is not at.
    let pace = Duration::from_millis(45);
    assert!(delay(&mut state) <= pace, "its spinner is in view");
    state.open_view(ActiveView::Settings);
    state.show_left_sidebar = false;
    assert!(delay(&mut state) <= pace, "the one on its tab is");
    state.open_tabs.clear();
    pane::changed();
    // The second can be about to change.
    let longest = (0..5).map(|_| delay(&mut state)).max().expect("five");
    assert!(longest > pace && longest <= Duration::from_secs(1), "{longest:?}");
}

fn card_left(out: &egui::FullOutput, state: &AppState) -> f32 {
    let card = |s: &egui::epaint::ClippedShape| match &s.shape {
        egui::Shape::Rect(r) if r.fill == state.palette.surface0 && r.rect.area() > 1e5 => Some(r.rect.left()),
        _ => None,
    };
    out.shapes.iter().find_map(card).expect("the card is drawn")
}

#[test]
fn a_panel_that_is_reversed_on_its_way_never_jumps() {
    let (ctx, mut state) = quiet();
    let frame = |state: &mut AppState| {
        let mut out = ctx.run_ui(raw_input(Vec::new()), |ui| render_app(ui, state));
        out.textures_delta.clear();
        card_left(&out, state)
    };
    let open = frame(&mut state);
    state.show_left_sidebar = false;
    let mut at = frame(&mut state);
    assert!(at < open);
    let closed = CARD_MARGIN;
    let mut seen = vec![open, at];
    let mut step = at - open;
    for round in 0..12 {
        state.show_left_sidebar = round % 2 == 0;
        for _ in 0..1 + round % 3 {
            let next = frame(&mut state);
            seen.push(next);
            assert!((closed - 1.0..=open + 1.0).contains(&next), "past an end: {seen:?}");
            assert!((next - at - step).abs() < (open - closed) * 0.35, "a jerk: {seen:?}");
            (step, at) = (next - at, next);
        }
    }
    for theme in [ThemeKind::Light, ThemeKind::Midnight, ThemeKind::Light, ThemeKind::HexuDark] {
        state.set_theme(&ctx, theme);
        run_pass(&ctx, &mut state, Vec::new());
        frame(&mut state);
        assert_eq!(state.palette.surface0, crate::theme::Palette::for_theme(theme).surface0);
    }
    assert!(frames_until_rest(&ctx, &mut state) < 40);
}

#[test]
fn the_last_frame_of_motion_is_the_one_at_rest() {
    let steps: [fn(&egui::Context, &mut AppState); 4] = [
        |_, s| s.show_left_sidebar = false,
        |c, s| s.set_theme(c, ThemeKind::Light),
        |_, s| s.open_view(ActiveView::Schedules),
        |_, s| s.show_left_sidebar = true,
    ];
    let shapes = |ctx: &egui::Context, state: &mut AppState| {
        let mut out = ctx.run_ui(raw_input(Vec::new()), |ui| render_app(ui, state));
        out.textures_delta.clear();
        let delay = out.viewport_output.values().map(|v| v.repaint_delay).min().unwrap();
        (out.shapes, delay)
    };
    let (ctx, mut state) = quiet();
    for (at, step) in steps.iter().enumerate() {
        step(&ctx, &mut state);
        let mut frames = 0;
        let last = loop {
            let (drawn, delay) = shapes(&ctx, &mut state);
            frames += 1;
            if !motion::is_moving() {
                break drawn;
            }
            assert_eq!(delay, Duration::ZERO, "step {at}: a moving frame asks for the next");
        };
        assert!((3..60).contains(&frames), "step {at}: {frames} frames");
        state.config.animate_interface = false;
        shapes(&ctx, &mut state);
        let (still, delay) = shapes(&ctx, &mut state);
        assert!(delay > Duration::ZERO, "step {at}: rest asks for no frame");
        state.config.animate_interface = true;
        shapes(&ctx, &mut state);
        assert_eq!(last.len(), still.len(), "step {at}");
        for (a, b) in last.iter().zip(&still) {
            assert!(a == b, "step {at}: the last frame differs from rest");
        }
    }
}

#[test]
fn replay_never_serves_a_moving_frame() {
    use crate::render_cache::render_frame;
    if std::env::var_os("HEXU_UI_REPLAY").is_none() {
        return;
    }
    type Drawn = Vec<(Rect, Vec<(Pos2, Color32)>)>;
    let run = |animate: bool| -> Drawn {
        let (ctx, mut state) = quiet();
        state.config.animate_interface = animate;
        let mut time = 100.0;
        let mut frame = |state: &mut AppState| -> (bool, Drawn) {
            time += 1.0 / 120.0;
            let input = egui::RawInput { time: Some(time), ..raw_input(Vec::new()) };
            let out = render_frame(&ctx, input, state);
            let drawn = out.primitives.iter().filter_map(|p| match &p.primitive {
                egui::epaint::Primitive::Mesh(m) => {
                    Some((p.clip_rect, m.vertices.iter().map(|v| (v.pos, v.color)).collect()))
                }
                _ => None,
            });
            (out.retained_hit, drawn.collect())
        };
        assert!((0..60).any(|_| frame(&mut state).0), "replay starts");
        state.show_left_sidebar = false;
        let mut moved = 0;
        let mut settled = None;
        for _ in 0..200 {
            let (hit, drawn) = frame(&mut state);
            assert!(!(hit && motion::is_moving()), "a moving frame was replayed");
            moved += usize::from(motion::is_moving());
            if hit {
                settled = Some(drawn);
                break;
            }
        }
        let drawn = settled.expect("replay comes back");
        assert_eq!(moved > 0, animate);
        drawn
    };
    assert!(run(true) == run(false), "the replayed frame is the one at rest");
}

#[test]
fn a_theme_change_is_live_in_the_next_frame_and_its_curtain_ends() {
    let (ctx, mut state) = test_ctx_and_state();
    state.sync_theme(&ctx);
    run_pass(&ctx, &mut state, Vec::new());
    frames_until_rest(&ctx, &mut state);
    let paints = |out: &egui::FullOutput, fill: Color32| {
        let filled = |s: &egui::epaint::ClippedShape| {
            matches!(&s.shape, egui::Shape::Rect(r) if r.fill == fill && r.rect.area() > 1e5)
        };
        out.shapes.iter().any(filled)
    };
    // From dark to light the glyph atlas starts over.
    for theme in [ThemeKind::Midnight, ThemeKind::Light] {
        let old = state.palette.surface0;
        let card = crate::theme::Palette::for_theme(theme).surface0;
        state.set_theme(&ctx, theme);
        for (shown, other) in [(old, card), (card, old)] {
            let passes = ctx.cumulative_pass_nr();
            let mut out = ctx.run_ui(raw_input(Vec::new()), |ui| render_app(ui, &mut state));
            out.textures_delta.clear();
            assert_eq!(ctx.cumulative_pass_nr(), passes + 1, "the window is painted once per frame");
            assert!(paints(&out, shown) && !paints(&out, other), "a frame of {theme:?} mixes two themes");
            assert_eq!(out.viewport_output[&egui::ViewportId::ROOT].repaint_delay, Duration::ZERO);
        }
        assert_eq!(state.palette.surface0, card);
        assert!(motion::is_moving(), "the curtain of {theme:?} hangs");
        let frames = frames_until_rest(&ctx, &mut state);
        assert!((5..30).contains(&frames), "{frames} frames");
    }
}

#[test]
fn a_theme_that_comes_without_input_waits_for_a_whole_frame() {
    let (ctx, mut state) = quiet();
    let old = state.palette.surface0;
    state.command_center.open_with_scope(CommandScope::Themes);
    state.command_center.query = "midnight".into();
    state.command_center.typed_at = Some(ctx.input(|i| i.time) + 1.0);
    let mut frame_until = |frames: usize, is: &dyn Fn(&AppState) -> bool| {
        let reached = (0..frames).any(|_| {
            run_pass(&ctx, &mut state, Vec::new());
            is(&state)
        });
        assert!(reached, "not within {frames} frames");
        state.command_center.typed_at = None;
    };
    frame_until(200, &|_| !pane::paints_whole() && !motion::is_moving());
    frame_until(3, &|state| state.palette.surface0 != old);
    assert!(pane::paints_whole(), "the curtain has holes where a panel was kept");
}

#[test]
fn without_motion_every_change_is_done_in_one_frame() {
    let (ctx, mut state) = test_ctx_and_state();
    state.config.animate_interface = false;
    run_pass(&ctx, &mut state, Vec::new());
    state.show_left_sidebar = false;
    state.set_theme(&ctx, ThemeKind::Midnight);
    state.open_view(ActiveView::Schedules);
    run_pass(&ctx, &mut state, Vec::new());
    assert!(!motion::is_moving());
}

#[test]
fn a_click_lands_where_a_page_belongs_while_it_slides_in() {
    let (ctx, mut state) = test_ctx_and_state();
    for _ in 0..3 {
        run_pass(&ctx, &mut state, Vec::new());
    }
    frames_until_rest(&ctx, &mut state);
    state.show_left_sidebar = false;
    run_pass(&ctx, &mut state, Vec::new());
    assert!(motion::is_moving());
    // The button that brings the sidebar back is at its place, whatever still moves.
    let left_inset = if titlebar::is_active(&state) { titlebar::RESIZE_BORDER } else { 0.0 };
    let at = Pos2::new(
        left_inset + ICON_COLUMN_X,
        titlebar::top_offset(&state) + (BAR_HEIGHT - 1.0) * 0.5,
    );
    run_pass(&ctx, &mut state, vec![egui::Event::PointerMoved(at)]);
    for pressed in [true, false] {
        let button = egui::PointerButton::Primary;
        let click = egui::Event::PointerButton { pos: at, button, pressed, modifiers: Modifiers::NONE };
        run_pass(&ctx, &mut state, vec![click]);
    }
    assert!(state.show_left_sidebar);
}

#[test]
fn a_dialog_that_closed_fades_but_takes_no_clicks() {
    let (ctx, mut state) = test_ctx_and_state();
    state.yolo_confirm_open = true;
    frames_until_rest(&ctx, &mut state);
    let layer = |ctx: &egui::Context| ctx.layer_id_at(Pos2::new(640.0, 410.0)).map(|layer| layer.order);
    assert_eq!(layer(&ctx), Some(egui::Order::Foreground));
    run_pass(&ctx, &mut state, key_press(Key::Escape));
    run_pass(&ctx, &mut state, Vec::new());
    assert!(motion::is_moving());
    assert_eq!(layer(&ctx), Some(egui::Order::Background));
    assert!(frames_until_rest(&ctx, &mut state) < 20);
}
