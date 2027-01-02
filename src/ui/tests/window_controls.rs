use super::{
    click_at, frames_until_rest, press_with, quiet, raw_input, run_pass, shapes_and_page, test_ctx_and_state,
};
use crate::motion;
use crate::state::{ActiveView, AppState};
use crate::theme;
use crate::ui::sidebar::BAR_HEIGHT;
use crate::ui::{render_app, titlebar};
use egui::{Color32, Key, Modifiers, Pos2, Rect, Vec2};
use std::time::Duration;

#[test]
fn zen_color_follows_the_shell_through_vibe_and_motion_changes() {
    let (ctx, mut state) = quiet();
    let palette = state.palette;
    state.config.zen_mode = true;
    for _ in 0..12 {
        run_pass(&ctx, &mut state, Vec::new());
    }
    let grey = motion::desaturation();
    assert!(grey > 0.0 && grey < 1.0);
    assert_eq!(state.palette, theme::Palette::for_theme(theme::ThemeKind::EInk));
    state.enter_vibe_mode(&ctx);
    for _ in 0..80 {
        run_pass(&ctx, &mut state, Vec::new());
    }
    assert!(state.vibe.active);
    assert_eq!(motion::desaturation(), 1.0);
    assert!(!state.zen_panels.moving(true));

    state.config.zen_mode = false;
    run_pass(&ctx, &mut state, Vec::new());
    assert!(state.zen_panels.moving(false));
    state.config.animate_interface = false;
    run_pass(&ctx, &mut state, Vec::new());
    assert_eq!(motion::desaturation(), 0.0);
    assert!(!state.zen_panels.moving(false));
    assert_eq!(state.palette, palette);
}

#[test]
fn panel_buttons_slide_aside_for_the_zen_controls_and_back() {
    for explorer in [false, true] {
        let (ctx, mut state) = quiet();
        state.show_right_explorer = explorer;
        frames_until_rest(&ctx, &mut state);
        ctx.enable_accesskit();
        let buttons = |state: &mut AppState| {
            state.changes.everything();
            let mut out = ctx.run_ui(raw_input(Vec::new()), |ui| render_app(ui, state));
            out.textures_delta.clear();
            let update = out.platform_output.accesskit_update.take().expect("accessible names");
            ["Focus mode", "Split down", "Split right"].map(|name| {
                let at = update.nodes.iter().find(|(_, node)| node.label() == Some(name));
                at.unwrap_or_else(|| panic!("no button {name}")).1.bounds().expect("its place").x0
            })
        };
        let home = buttons(&mut state);
        // The fastest step of the slide, that of the panel at the side, and a pixel for rounding.
        let panel = if explorer { f64::from(state.right_explorer_width) } else { 0.0 };
        let most = 1.5 * 90.0 / (0.4 * 72.0) + 1.5 * panel / (0.8 * 72.0) + 1.0;
        for zen in [true, false] {
            state.config.zen_mode = zen;
            let mut before = buttons(&mut state);
            for frame in 1..80 {
                let now = buttons(&mut state);
                for (now, before) in now.iter().zip(before) {
                    assert!((now - before).abs() <= most, "from {before} to {now} in frame {frame}, zen {zen}");
                }
                assert!(now[0] - now[1] >= 30.0 && now[1] - now[2] == 30.0, "{now:?} in frame {frame}");
                before = now;
            }
            assert!(!state.zen_panels.flying());
            if zen {
                let moved = [panel, panel - 90.0, panel - 90.0];
                assert!((0..3).all(|at| (before[at] - home[at] - moved[at]).abs() <= 1.0), "{home:?} to {before:?}");
            } else {
                assert_eq!(before, home);
            }
        }
    }
}

#[test]
fn zen_mode_holds_a_busy_window_still_and_leaves_the_settings_alone() {
    type Drawn = Vec<(Rect, Vec<(Pos2, Color32)>)>;
    let (ctx, mut state) = test_ctx_and_state();
    state.config.show_cpu_use = false;
    state.frame_stats.show_hud = false;
    assert!(state.has_any_running_agent());
    let mut time = 100.0;
    let mut frame = |state: &mut AppState| -> (Drawn, Duration) {
        time += 0.1;
        let input = egui::RawInput { time: Some(time), ..raw_input(Vec::new()) };
        let mut out = ctx.run_ui(input, |ui| render_app(ui, state));
        out.textures_delta.clear();
        let delay = out.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
        let drawn = ctx.tessellate(out.shapes, out.pixels_per_point).into_iter().filter_map(|p| match p.primitive {
            egui::epaint::Primitive::Mesh(m) => {
                Some((p.clip_rect, m.vertices.iter().map(|v| (v.pos, v.color)).collect()))
            }
            _ => None,
        });
        (drawn.collect(), delay)
    };
    // A second that passes on the wall clock changes how long the agent has been at it, which slow
    // frames meet often. What moves differs in every pair.
    let mut is_still = |state: &mut AppState| {
        for _ in 0..40 {
            frame(state);
        }
        (0..20).any(|_| {
            let ((before, _), (after, delay)) = (frame(state), frame(state));
            before == after && delay > Duration::from_millis(33)
        })
    };
    assert!(!is_still(&mut state), "a spinner turns");
    state.config.zen_mode = true;
    assert!(is_still(&mut state));
    assert!(!motion::is_on() && state.config.animate_interface);
    assert!(state.vibe.is_potato());
    assert!(!ctx.global_style().visuals.text_cursor.blink);
    // A theme sets the style anew.
    state.set_theme(&ctx, theme::ThemeKind::Midnight);
    // The message about it fades in and out.
    state.toast = None;
    assert!(is_still(&mut state));
    assert!(!ctx.global_style().visuals.text_cursor.blink);
    state.config.zen_mode = false;
    assert!(!is_still(&mut state));
    assert!(motion::is_on() && !state.vibe.is_potato());
    assert!(ctx.global_style().visuals.text_cursor.blink);
}

#[test]
fn a_key_and_a_button_turn_zen_mode_on_and_off() {
    let (ctx, mut state) = quiet();
    ctx.enable_accesskit();
    let button = |state: &mut AppState, name: &str| {
        state.changes.everything();
        let mut out = ctx.run_ui(raw_input(Vec::new()), |ui| render_app(ui, state));
        out.textures_delta.clear();
        let update = out.platform_output.accesskit_update.take().expect("accessible names");
        let at = update.nodes.iter().find(|(_, node)| node.label().is_some_and(|label| label.starts_with(name)));
        let rect = at.unwrap_or_else(|| panic!("no button {name}")).1.bounds().expect("its place");
        Pos2::new((rect.x0 + rect.x1) as f32 * 0.5, (rect.y0 + rect.y1) as f32 * 0.5)
    };
    let on = button(&mut state, "Zen Mode");
    click_at(&ctx, &mut state, on);
    assert!(state.config.zen_mode);
    frames_until_rest(&ctx, &mut state);
    let off = button(&mut state, "Leave Zen Mode");
    assert!(off.x > on.x && off.y < on.y, "the button moves from the footer to the top-right bar");
    click_at(&ctx, &mut state, off);
    assert!(!state.config.zen_mode);
    frames_until_rest(&ctx, &mut state);
    assert_eq!(button(&mut state, "Zen Mode"), on, "the button returns to the footer");

    let keys = || press_with(Key::H, Modifiers::COMMAND | Modifiers::SHIFT);
    run_pass(&ctx, &mut state, keys());
    assert!(state.config.zen_mode);
    state.enter_vibe_mode(&ctx);
    run_pass(&ctx, &mut state, keys());
    assert!(!state.config.zen_mode && state.vibe.active, "it works in Vibe Mode too");
}

#[test]
fn zen_and_vibe_buttons_render_in_sidebar_footer_and_morph_vibe_in_place() {
    let (ctx, mut state) = quiet();
    state.config.animate_interface = false;
    ctx.enable_accesskit();

    let buttons_matching = |state: &mut AppState, prefix: &str| -> Vec<(String, Rect)> {
        state.changes.everything();
        let mut out = ctx.run_ui(raw_input(Vec::new()), |ui| render_app(ui, state));
        out.textures_delta.clear();
        let update = out.platform_output.accesskit_update.take().expect("accessible names");
        update
            .nodes
            .iter()
            .filter_map(|(_, node)| {
                let label = node.label()?;
                let rect = node.bounds()?;
                label.starts_with(prefix).then(|| {
                    (
                        label.to_owned(),
                        Rect::from_min_max(
                            Pos2::new(rect.x0 as f32, rect.y0 as f32),
                            Pos2::new(rect.x1 as f32, rect.y1 as f32),
                        ),
                    )
                })
            })
            .collect()
    };

    let bar_top = titlebar::top_offset(&state);
    let inset = if titlebar::is_active(&state) { titlebar::RESIZE_BORDER } else { 0.0 };
    let sidebar_right = inset + state.left_sidebar_width;

    // With sidebar visible, both Zen and Vibe sit in the bottom-left sidebar footer, not the top bar.
    let zen_btns = buttons_matching(&mut state, "Zen Mode");
    assert_eq!(zen_btns.len(), 1, "expected exactly one Zen button: {zen_btns:?}");
    let zen_rect = zen_btns[0].1;
    assert!(
        zen_rect.right() <= sidebar_right && zen_rect.top() > 750.0,
        "Zen button should be in bottom-left sidebar footer: {zen_rect:?}"
    );
    assert!(zen_rect.top() > bar_top + BAR_HEIGHT, "Zen button must not be in top bar");

    let vibe_btns = buttons_matching(&mut state, "Vibe Mode");
    assert_eq!(vibe_btns.len(), 1, "expected exactly one Vibe button: {vibe_btns:?}");
    let vibe_rect = vibe_btns[0].1;
    assert!(
        vibe_rect.right() <= sidebar_right && vibe_rect.top() > 750.0,
        "Vibe button should be in bottom-left sidebar footer: {vibe_rect:?}"
    );
    assert!(vibe_rect.top() > bar_top + BAR_HEIGHT, "Vibe button must not be in top bar");

    // Clicking the footer Vibe button enters Vibe Mode; minimizing morphs it in-place without duplication.
    click_at(&ctx, &mut state, vibe_rect.center());
    assert!(state.vibe.active);
    state.minimize_vibe_mode(&ctx);
    assert!(state.vibe.minimized);

    let min_vibe_btns = buttons_matching(&mut state, "Vibe Mode");
    assert_eq!(
        min_vibe_btns.len(),
        1,
        "minimized Vibe orb must replace the static footer Vibe button without duplication: {min_vibe_btns:?}"
    );
    assert!(
        min_vibe_btns[0].0.starts_with("Vibe Mode minimized"),
        "expected minimized dock orb label, got {:?}",
        min_vibe_btns[0].0
    );
    assert_eq!(
        min_vibe_btns[0].1.center(),
        vibe_rect.center(),
        "minimized Vibe orb should occupy the exact same footer slot"
    );

    // Exiting Vibe Mode restores the static footer Vibe button in the same slot.
    state.exit_vibe_mode(&ctx);
    let restored_vibe_btns = buttons_matching(&mut state, "Vibe Mode");
    assert_eq!(restored_vibe_btns.len(), 1);
    assert_eq!(restored_vibe_btns[0].1.center(), vibe_rect.center());

    // At minimum sidebar width (220 pt) with YOLO on, all 8 footer controls stay non-overlapping.
    state.left_sidebar_width = 220.0;
    let prefixes = [
        "Zen Mode",
        "Vibe Mode",
        "YOLO mode",
        "Restart",
        "Refresh",
        "Theme",
        "Settings",
        "Help and diagnostics",
    ];
    let rects: Vec<(&str, Rect)> = prefixes
        .iter()
        .map(|prefix| {
            let found = buttons_matching(&mut state, prefix);
            assert_eq!(found.len(), 1, "expected one footer button for {prefix}: {found:?}");
            (*prefix, found[0].1)
        })
        .collect();
    for pair in rects.windows(2) {
        assert!(
            pair[0].1.right() <= pair[1].1.left() + 0.5,
            "footer button {} ({:?}) overlaps {} ({:?}) at 220 pt sidebar width",
            pair[0].0,
            pair[0].1,
            pair[1].0,
            pair[1].1,
        );
    }
}

#[test]
fn zen_and_vibe_fall_back_to_top_bar_when_sidebar_is_hidden() {
    let (ctx, mut state) = quiet();
    state.config.animate_interface = false;
    state.show_left_sidebar = false;
    ctx.enable_accesskit();

    let buttons_matching = |state: &mut AppState, prefix: &str| -> Vec<(String, Rect)> {
        state.changes.everything();
        let mut out = ctx.run_ui(raw_input(Vec::new()), |ui| render_app(ui, state));
        out.textures_delta.clear();
        let update = out.platform_output.accesskit_update.take().expect("accessible names");
        update
            .nodes
            .iter()
            .filter_map(|(_, node)| {
                let label = node.label()?;
                let rect = node.bounds()?;
                label.starts_with(prefix).then(|| {
                    (
                        label.to_owned(),
                        Rect::from_min_max(
                            Pos2::new(rect.x0 as f32, rect.y0 as f32),
                            Pos2::new(rect.x1 as f32, rect.y1 as f32),
                        ),
                    )
                })
            })
            .collect()
    };

    let bar_top = titlebar::top_offset(&state);

    let zen_btns = buttons_matching(&mut state, "Zen Mode");
    assert_eq!(zen_btns.len(), 1, "expected fallback Zen button in top bar: {zen_btns:?}");
    assert!(
        zen_btns[0].1.top() >= bar_top && zen_btns[0].1.bottom() <= bar_top + BAR_HEIGHT + 4.0,
        "fallback Zen button should be in top bar: {:?}",
        zen_btns[0].1
    );
    click_at(&ctx, &mut state, zen_btns[0].1.center());
    assert!(state.config.zen_mode);
    click_at(&ctx, &mut state, zen_btns[0].1.center());
    assert!(!state.config.zen_mode);

    let vibe_btns = buttons_matching(&mut state, "Vibe Mode");
    assert_eq!(vibe_btns.len(), 1, "expected fallback Vibe button in top bar: {vibe_btns:?}");
    let vibe_rect = vibe_btns[0].1;
    assert!(
        vibe_rect.top() >= bar_top && vibe_rect.bottom() <= bar_top + BAR_HEIGHT + 4.0,
        "fallback Vibe button should be in top bar: {vibe_rect:?}"
    );

    // Minimizing Vibe while sidebar is hidden replaces the top-bar Vibe button with the dock orb in-place.
    state.enter_vibe_mode(&ctx);
    state.minimize_vibe_mode(&ctx);
    let min_vibe_btns = buttons_matching(&mut state, "Vibe Mode");
    assert_eq!(
        min_vibe_btns.len(),
        1,
        "minimized Vibe orb must replace fallback top-bar Vibe button without duplication: {min_vibe_btns:?}"
    );
    assert!(min_vibe_btns[0].0.starts_with("Vibe Mode minimized"));
    assert_eq!(min_vibe_btns[0].1.center(), vibe_rect.center());
}

#[test]
fn top_bar_overview_toggle_works_with_wide_content_width() {
    let (ctx, mut state) = quiet();
    state.config.content_width = crate::config::ContentWidthPreset::Wide;
    state.config.show_overview = true;
    ctx.enable_accesskit();

    let find_top_bar_button = |state: &mut AppState, width: f32, name: &str| {
        state.changes.everything();
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 820.0))),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| render_app(ui, state));
        out.textures_delta.clear();
        let bar_top = titlebar::top_offset(state);
        let update = out.platform_output.accesskit_update.take().expect("accessible names");
        update.nodes.iter().find_map(|(_, node)| {
            let matches = node.label().is_some_and(|label| label == name);
            let rect = node.bounds()?;
            (matches && rect.y0 as f32 >= bar_top && rect.y1 as f32 <= bar_top + BAR_HEIGHT + 4.0)
                .then(|| Pos2::new((rect.x0 + rect.x1) as f32 * 0.5, (rect.y0 + rect.y1) as f32 * 0.5))
        })
    };

    let hide_pos = find_top_bar_button(&mut state, 1280.0, "Hide overview")
        .expect("top-bar Hide overview button should render with Wide content width");
    click_at(&ctx, &mut state, hide_pos);
    assert!(!state.config.show_overview, "clicking Hide overview should disable show_overview");

    let show_pos = find_top_bar_button(&mut state, 1280.0, "Show overview")
        .expect("top-bar Show overview button should render when overview is hidden");
    assert_eq!(hide_pos, show_pos, "overview toggle button should stay in place");
    click_at(&ctx, &mut state, show_pos);
    assert!(state.config.show_overview, "clicking Show overview should re-enable show_overview");

    // Beside the explorer there is no room, so it opens over the conversation when asked.
    state.show_right_explorer = true;
    for _ in 0..40 {
        run_pass(&ctx, &mut state, Vec::new());
    }
    let over_pos = find_top_bar_button(&mut state, 1280.0, "Show overview")
        .expect("the card waits in a narrow view");
    click_at(&ctx, &mut state, over_pos);
    assert!(state.overview_over && state.config.show_overview);
    let close_pos = find_top_bar_button(&mut state, 1280.0, "Hide overview").expect("it closes again");
    click_at(&ctx, &mut state, close_pos);
    assert!(!state.overview_over && state.config.show_overview, "the setting stays");

    // On tiny viewports below the minimum width, the top-bar button hides cleanly.
    state.show_left_sidebar = false;
    state.show_right_explorer = false;
    assert!(
        find_top_bar_button(&mut state, 340.0, "Hide overview").is_none(),
        "overview toggle button should hide below minimum viewport width"
    );
}

fn tasks_position(ctx: &egui::Context, state: &mut AppState) -> Pos2 {
    let (shapes, _) = shapes_and_page(state, ctx);
    shapes.iter().find_map(|shape| match &shape.shape {
        egui::Shape::Text(t) if t.galley.text() == "Tasks" => Some(t.pos + Vec2::new(8.0, 6.0)),
        _ => None,
    }).expect("Tasks in expanded Tools")
}

#[test]
fn click_without_prior_move_lands_after_idle_passes() {
    let (ctx, mut state) = test_ctx_and_state();
    state.tools_open = true;
    // Run several idle passes while an agent is running.
    for _ in 0..4 {
        run_pass(&ctx, &mut state, Vec::new());
    }
    assert_eq!(state.active_view, ActiveView::Conversation);

    // Press and release directly on the sidebar "Tasks" nav row (no PointerMoved first).
    let tasks_pos = tasks_position(&ctx, &mut state);
    run_pass(
        &ctx,
        &mut state,
        vec![egui::Event::PointerButton {
            pos: tasks_pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        }],
    );
    run_pass(
        &ctx,
        &mut state,
        vec![egui::Event::PointerButton {
            pos: tasks_pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }],
    );
    assert_eq!(
        state.active_view,
        ActiveView::Tasks,
        "click without prior move must land after idle passes"
    );
}

#[test]
fn a_slow_frame_between_press_and_release_keeps_the_click() {
    let (ctx, mut state) = test_ctx_and_state();
    state.tools_open = true;
    run_pass(&ctx, &mut state, Vec::new());
    let tasks_pos = tasks_position(&ctx, &mut state);
    for (time, pressed) in [(1.0, true), (4.0, false)] {
        let mut input = raw_input(vec![egui::Event::PointerButton {
            pos: tasks_pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        }]);
        input.time = Some(time);
        let mut out = ctx.run_ui(input, |ui| render_app(ui, &mut state));
        out.textures_delta.clear();
    }
    assert_eq!(state.active_view, ActiveView::Tasks);
}

fn run_titlebar_frame(
    ctx: &egui::Context,
    state: &mut AppState,
    time: f64,
    focused: bool,
    events: Vec<egui::Event>,
    reconcile_os_drag: bool,
) -> Vec<egui::ViewportCommand> {
    let mut input = raw_input(events);
    input.time = Some(time);
    input.focused = focused;
    input
        .viewports
        .entry(egui::ViewportId::ROOT)
        .or_default()
        .focused = Some(focused);
    if reconcile_os_drag {
        titlebar::reconcile_os_drag_input(ctx, &mut input);
    }
    let mut out = ctx.run_ui(input, |ui| render_app(ui, state));
    out.textures_delta.clear();
    out.viewport_output[&egui::ViewportId::ROOT].commands.clone()
}

fn setup_custom_titlebar(kind: theme::ThemeKind) -> (egui::Context, AppState, Pos2) {
    let (ctx, mut state) = quiet();
    state.config.animate_interface = false;
    state.config.titlebar_style = crate::config::TitlebarStyle::Custom;
    state.set_theme(&ctx, kind);
    // Run two frames so deferred theme transitions (`state.next_look`) apply and the active
    // theme's titlebar widgets are registered in `prev_pass.widgets` before testing input.
    run_titlebar_frame(&ctx, &mut state, 1.0, true, Vec::new(), true);
    run_titlebar_frame(&ctx, &mut state, 1.02, true, Vec::new(), true);
    assert!(state.next_look.is_none(), "{kind:?}: theme transition should have settled");
    let drag_pos = match kind {
        theme::ThemeKind::Windows2000 => Pos2::new(400.0, 14.0),
        theme::ThemeKind::WinXp => Pos2::new(400.0, 16.0),
        _ => {
            let window = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 820.0));
            let visual = titlebar::TitlebarVisual::from_palette(&state.palette);
            let layout = titlebar::titlebar_layout(
                window,
                visual,
                theme::ui_row(titlebar::BAR_HEIGHT),
                true,
            );
            layout.drag_rect.center()
        }
    };
    (ctx, state, drag_pos)
}

#[test]
fn titlebar_first_click_drag_works_on_focused_and_newly_focused_windows() {
    for kind in [
        theme::ThemeKind::PaseoDark,
        theme::ThemeKind::LiquidGlass,
        theme::ThemeKind::Windows2000,
        theme::ThemeKind::WinXp,
        theme::ThemeKind::MacOs9,
        theme::ThemeKind::NextStep,
    ] {
        // 1. Focused window: two-frame press + drag emits StartDrag on first attempt.
        let (ctx, mut state, drag_pos) = setup_custom_titlebar(kind);
        let cmds1 = run_titlebar_frame(
            &ctx,
            &mut state,
            2.0,
            true,
            vec![egui::Event::PointerButton {
                pos: drag_pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            }],
            true,
        );
        assert!(
            !cmds1.contains(&egui::ViewportCommand::StartDrag),
            "{kind:?}: stationary press must wait before starting drag so double-click works"
        );
        let cmds2 = run_titlebar_frame(
            &ctx,
            &mut state,
            2.016,
            true,
            vec![egui::Event::PointerMoved(drag_pos + Vec2::new(12.0, 0.0))],
            true,
        );
        assert!(
            cmds2.contains(&egui::ViewportCommand::StartDrag),
            "{kind:?}: first click-and-drag on focused titlebar must emit StartDrag"
        );

        // 2. Focused window: same-frame press + move past max_click_dist emits StartDrag immediately.
        let (ctx, mut state, drag_pos) = setup_custom_titlebar(kind);
        let cmds = run_titlebar_frame(
            &ctx,
            &mut state,
            2.0,
            true,
            vec![
                egui::Event::PointerButton {
                    pos: drag_pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
                egui::Event::PointerMoved(drag_pos + Vec2::new(14.0, 0.0)),
            ],
            true,
        );
        assert!(
            cmds.contains(&egui::ViewportCommand::StartDrag),
            "{kind:?}: same-frame press + drag must emit StartDrag without waiting another frame"
        );

        // 3. Newly-focused window: unfocused idle frame -> click to focus + drag emits StartDrag.
        let (ctx, mut state, drag_pos) = setup_custom_titlebar(kind);
        run_titlebar_frame(
            &ctx,
            &mut state,
            2.0,
            false,
            vec![egui::Event::WindowFocused(false), egui::Event::PointerGone],
            true,
        );
        let cmds_press = run_titlebar_frame(
            &ctx,
            &mut state,
            2.1,
            true,
            vec![
                egui::Event::WindowFocused(true),
                egui::Event::PointerMoved(drag_pos),
                egui::Event::PointerButton {
                    pos: drag_pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ],
            true,
        );
        assert!(!cmds_press.contains(&egui::ViewportCommand::StartDrag));
        let cmds_drag = run_titlebar_frame(
            &ctx,
            &mut state,
            2.116,
            true,
            vec![egui::Event::PointerMoved(drag_pos + Vec2::new(14.0, 0.0))],
            true,
        );
        assert!(
            cmds_drag.contains(&egui::ViewportCommand::StartDrag),
            "{kind:?}: drag on newly-focused window must emit StartDrag on first click"
        );

        // 4. Drag starts while unfocused (`egui-winit` drops StartDrag when `!window.has_focus()`),
        //    then focus arrives while primary is still held -> StartDrag emits once focus arrives.
        let (ctx, mut state, drag_pos) = setup_custom_titlebar(kind);
        run_titlebar_frame(
            &ctx,
            &mut state,
            2.0,
            false,
            vec![egui::Event::WindowFocused(false)],
            true,
        );
        run_titlebar_frame(
            &ctx,
            &mut state,
            2.1,
            false,
            vec![egui::Event::PointerButton {
                pos: drag_pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            }],
            true,
        );
        let cmds_unfocused = run_titlebar_frame(
            &ctx,
            &mut state,
            2.116,
            false,
            vec![egui::Event::PointerMoved(drag_pos + Vec2::new(14.0, 0.0))],
            true,
        );
        assert!(
            !cmds_unfocused.contains(&egui::ViewportCommand::StartDrag),
            "{kind:?}: must defer StartDrag while window lacks focus"
        );
        let cmds_focused = run_titlebar_frame(
            &ctx,
            &mut state,
            2.132,
            true,
            vec![egui::Event::WindowFocused(true)],
            true,
        );
        assert!(
            cmds_focused.contains(&egui::ViewportCommand::StartDrag),
            "{kind:?}: deferred drag must emit StartDrag as soon as focus arrives"
        );
    }
}

#[test]
fn consecutive_titlebar_drags_without_release_start_on_first_click() {
    for kind in [
        theme::ThemeKind::PaseoDark,
        theme::ThemeKind::Windows2000,
        theme::ThemeKind::WinXp,
        theme::ThemeKind::MacOs9,
        theme::ThemeKind::NextStep,
    ] {
        // Test both with `reconcile_os_drag_input` (matching `HexuApp::raw_input_hook`) and
        // without it (direct `ctx.run_ui`, where `ctx.stop_dragging()` still clears drag state).
        for reconcile in [true, false] {
            let (ctx, mut state, drag_pos) = setup_custom_titlebar(kind);

            // Drag 1: press + drag -> StartDrag emitted.
            run_titlebar_frame(
                &ctx,
                &mut state,
                2.0,
                true,
                vec![egui::Event::PointerButton {
                    pos: drag_pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                }],
                reconcile,
            );
            let cmds1 = run_titlebar_frame(
                &ctx,
                &mut state,
                2.016,
                true,
                vec![egui::Event::PointerMoved(drag_pos + Vec2::new(16.0, 0.0))],
                reconcile,
            );
            assert!(
                cmds1.contains(&egui::ViewportCommand::StartDrag),
                "{kind:?} (reconcile={reconcile}): drag 1 must emit StartDrag"
            );

            // Compositor grabs pointer and sends PointerGone without any PointerButton release.
            let cmds_gone = run_titlebar_frame(
                &ctx,
                &mut state,
                2.2,
                true,
                vec![egui::Event::PointerGone],
                reconcile,
            );
            assert!(!cmds_gone.contains(&egui::ViewportCommand::StartDrag));
            assert!(!cmds_gone.contains(&egui::ViewportCommand::Maximized(true)));
            if reconcile {
                assert!(
                    !ctx.input(|i| i.pointer.primary_down()),
                    "{kind:?}: reconcile_os_drag_input must clear stuck primary_down state"
                );
            }

            // Drag 2: user returns to titlebar and clicks + drags ONCE (first click must work!).
            run_titlebar_frame(
                &ctx,
                &mut state,
                2.5,
                true,
                vec![egui::Event::PointerMoved(drag_pos)],
                reconcile,
            );
            run_titlebar_frame(
                &ctx,
                &mut state,
                2.52,
                true,
                vec![egui::Event::PointerButton {
                    pos: drag_pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                }],
                reconcile,
            );
            let cmds2 = run_titlebar_frame(
                &ctx,
                &mut state,
                2.54,
                true,
                vec![egui::Event::PointerMoved(drag_pos + Vec2::new(16.0, 0.0))],
                reconcile,
            );
            assert!(
                cmds2.contains(&egui::ViewportCommand::StartDrag),
                "{kind:?} (reconcile={reconcile}): drag 2 after compositor-swallowed release must emit StartDrag on first click"
            );

            // A single stationary click right after Drag 2 (still without a release for Drag 2)
            // must not be misclassified as a double-click (synthetic release must not record a click).
            let mut single_click_cmds = Vec::new();
            for (t, pressed) in [(2.60, true), (2.64, false)] {
                single_click_cmds.extend(run_titlebar_frame(
                    &ctx,
                    &mut state,
                    t,
                    true,
                    vec![egui::Event::PointerButton {
                        pos: drag_pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    }],
                    reconcile,
                ));
            }
            assert!(
                !single_click_cmds.contains(&egui::ViewportCommand::Maximized(true)),
                "{kind:?} (reconcile={reconcile}): single click after drag must not falsely double-click"
            );
        }

        // Edge resize without release followed immediately by titlebar drag must also work on first click.
        let (ctx, mut state, drag_pos) = setup_custom_titlebar(kind);
        let top_edge = Pos2::new(640.0, 1.0);
        run_titlebar_frame(
            &ctx,
            &mut state,
            2.0,
            true,
            vec![egui::Event::PointerMoved(top_edge)],
            true,
        );
        let resize_cmds = run_titlebar_frame(
            &ctx,
            &mut state,
            2.02,
            true,
            vec![egui::Event::PointerButton {
                pos: top_edge,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            }],
            true,
        );
        assert!(
            resize_cmds.contains(&egui::ViewportCommand::BeginResize(
                egui::ResizeDirection::North
            )),
            "{kind:?}: top edge drag must emit BeginResize(North)"
        );
        // No release arrives after BeginResize; user clicks titlebar directly.
        run_titlebar_frame(
            &ctx,
            &mut state,
            2.3,
            true,
            vec![egui::Event::PointerButton {
                pos: drag_pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            }],
            true,
        );
        let drag_cmds = run_titlebar_frame(
            &ctx,
            &mut state,
            2.32,
            true,
            vec![egui::Event::PointerMoved(drag_pos + Vec2::new(16.0, 0.0))],
            true,
        );
        assert!(
            drag_cmds.contains(&egui::ViewportCommand::StartDrag),
            "{kind:?}: titlebar drag after BeginResize without release must emit StartDrag on first click"
        );
    }
}

#[test]
fn titlebar_double_click_toggles_maximize_without_breaking_subsequent_drags() {
    for kind in [
        theme::ThemeKind::PaseoDark,
        theme::ThemeKind::Windows2000,
        theme::ThemeKind::WinXp,
        theme::ThemeKind::MacOs9,
        theme::ThemeKind::NextStep,
    ] {
        let (ctx, mut state, drag_pos) = setup_custom_titlebar(kind);
        let mut maximized_cmds = Vec::new();
        let mut drag_cmds = Vec::new();

        // Double-click at drag_pos.
        for (time, pressed) in [(2.0, true), (2.04, false), (2.12, true), (2.16, false)] {
            let cmds = run_titlebar_frame(
                &ctx,
                &mut state,
                time,
                true,
                vec![egui::Event::PointerButton {
                    pos: drag_pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                }],
                true,
            );
            for cmd in cmds {
                if matches!(cmd, egui::ViewportCommand::Maximized(_)) {
                    maximized_cmds.push(cmd);
                } else if matches!(cmd, egui::ViewportCommand::StartDrag) {
                    drag_cmds.push(cmd);
                }
            }
        }
        assert_eq!(
            maximized_cmds,
            vec![egui::ViewportCommand::Maximized(true)],
            "{kind:?}: double-click must toggle maximize"
        );
        assert!(
            drag_cmds.is_empty(),
            "{kind:?}: stationary double-click must not emit StartDrag"
        );

        // Subsequent drag still emits StartDrag on the first click.
        run_titlebar_frame(
            &ctx,
            &mut state,
            3.0,
            true,
            vec![egui::Event::PointerButton {
                pos: drag_pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            }],
            true,
        );
        let post_drag = run_titlebar_frame(
            &ctx,
            &mut state,
            3.02,
            true,
            vec![egui::Event::PointerMoved(drag_pos + Vec2::new(16.0, 0.0))],
            true,
        );
        assert!(
            post_drag.contains(&egui::ViewportCommand::StartDrag),
            "{kind:?}: drag after double-click must emit StartDrag on first click"
        );

        // Secondary double-click on the titlebar drag strip must not maximize/restore.
        let mut right_double_cmds = Vec::new();
        for (time, pressed) in [(4.0, true), (4.04, false), (4.12, true), (4.16, false)] {
            right_double_cmds.extend(run_titlebar_frame(
                &ctx,
                &mut state,
                time,
                true,
                vec![egui::Event::PointerButton {
                    pos: drag_pos,
                    button: egui::PointerButton::Secondary,
                    pressed,
                    modifiers: Modifiers::NONE,
                }],
                true,
            ));
        }
        assert!(
            !right_double_cmds.iter().any(|c| matches!(c, egui::ViewportCommand::Maximized(_))),
            "{kind:?}: secondary double-click must not toggle maximize"
        );
    }
}

#[test]
fn clicking_or_dragging_titlebar_caption_buttons_never_starts_window_drag() {
    for kind in [
        theme::ThemeKind::PaseoDark,
        theme::ThemeKind::LiquidGlass,
        theme::ThemeKind::Windows2000,
        theme::ThemeKind::WinXp,
        theme::ThemeKind::MacOs9,
        theme::ThemeKind::NextStep,
    ] {
        let (ctx, mut state, _) = setup_custom_titlebar(kind);
        ctx.enable_accesskit();

        let mut time = 2.0;
        let find_button = |state: &mut AppState, time: &mut f64, name: &str| -> Pos2 {
            state.changes.everything();
            *time += 0.5;
            let mut input = raw_input(Vec::new());
            input.time = Some(*time);
            let mut out = ctx.run_ui(input, |ui| render_app(ui, state));
            out.textures_delta.clear();
            let update = out.platform_output.accesskit_update.take().expect("accesskit update");
            let (_, node) = update
                .nodes
                .iter()
                .find(|(_, node)| node.label() == Some(name))
                .unwrap_or_else(|| panic!("{kind:?}: missing caption button {name}"));
            let b = node.bounds().expect("button bounds");
            Pos2::new((b.x0 + b.x1) as f32 * 0.5, (b.y0 + b.y1) as f32 * 0.5)
        };

        for (label, expected_cmd) in [
            ("Minimize", egui::ViewportCommand::Minimized(true)),
            ("Maximize", egui::ViewportCommand::Maximized(true)),
            ("Close", egui::ViewportCommand::Close),
        ] {
            let pos = find_button(&mut state, &mut time, label);

            // 1. Normal click on caption button triggers its command and never StartDrag.
            time += 0.5;
            run_titlebar_frame(
                &ctx,
                &mut state,
                time,
                true,
                vec![egui::Event::PointerMoved(pos)],
                true,
            );
            time += 0.02;
            let press_cmds = run_titlebar_frame(
                &ctx,
                &mut state,
                time,
                true,
                vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                }],
                true,
            );
            time += 0.02;
            let release_cmds = run_titlebar_frame(
                &ctx,
                &mut state,
                time,
                true,
                vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: Modifiers::NONE,
                }],
                true,
            );
            assert!(
                !press_cmds.contains(&egui::ViewportCommand::StartDrag)
                    && !release_cmds.contains(&egui::ViewportCommand::StartDrag),
                "{kind:?}: clicking {label} must not emit StartDrag"
            );
            assert!(
                release_cmds.contains(&expected_cmd),
                "{kind:?}: clicking {label} must emit {expected_cmd:?}, got {release_cmds:?}"
            );

            // 2. Pressing a caption button and dragging off it (to cancel) must not emit StartDrag.
            time += 0.5;
            run_titlebar_frame(
                &ctx,
                &mut state,
                time,
                true,
                vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                }],
                true,
            );
            time += 0.02;
            let drag_off_cmds = run_titlebar_frame(
                &ctx,
                &mut state,
                time,
                true,
                vec![egui::Event::PointerMoved(pos + Vec2::new(0.0, 24.0))],
                true,
            );
            time += 0.02;
            run_titlebar_frame(
                &ctx,
                &mut state,
                time,
                true,
                vec![egui::Event::PointerButton {
                    pos: pos + Vec2::new(0.0, 24.0),
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: Modifiers::NONE,
                }],
                true,
            );
            assert!(
                !drag_off_cmds.contains(&egui::ViewportCommand::StartDrag),
                "{kind:?}: dragging off {label} caption button must not emit StartDrag"
            );
        }
    }
}

#[test]
fn tab_goes_past_the_window_edges_and_rings_every_control() {
    let (ctx, mut state, _) = setup_custom_titlebar(theme::ThemeKind::HighContrastDark);
    let ink = state.palette.border_focus;
    let bar = titlebar::top_offset(&state);
    let mut seen = std::collections::HashSet::new();
    for _ in 0..80 {
        run_pass(&ctx, &mut state, super::key_press(Key::Tab));
        let mut out = ctx.run_ui(raw_input(Vec::new()), |ui| render_app(ui, &mut state));
        out.textures_delta.clear();
        let shapes = std::mem::take(&mut out.shapes);
        let Some(control) = ctx.memory(|m| m.focused()).and_then(|id| ctx.read_response(id)) else {
            continue;
        };
        let place = control.rect;
        assert!(place.size().min_elem() > titlebar::RESIZE_BORDER, "an edge of the window: {place:?}");
        assert!(place.bottom() > bar || !control.sense.senses_drag(), "the title bar: {place:?}");
        if ctx.text_edit_focused() || !control.interact_rect.is_positive() {
            continue;
        }
        seen.insert(control.id);
        let is_ring = |shape: &egui::Shape| match shape {
            egui::Shape::Rect(rect) => {
                rect.stroke.color == ink && rect.stroke.width >= 3.0 && rect.rect.expand(0.5).contains_rect(place)
            }
            _ => false,
        };
        assert!(shapes.iter().any(|clipped| is_ring(&clipped.shape)), "no ring around {place:?}");
    }
    assert!(seen.len() >= 10, "only {} controls", seen.len());
}

#[test]
fn classic_win2k_and_winxp_tab_navigation_skips_resize_edges_and_caption_drag() {
    for kind in [theme::ThemeKind::Windows2000, theme::ThemeKind::WinXp] {
        let (ctx, mut state, _) = setup_custom_titlebar(kind);
        let caption_bottom = match kind {
            theme::ThemeKind::Windows2000 => 4.0 + theme::ui_row(20.0),
            theme::ThemeKind::WinXp => theme::ui_row(28.0),
            _ => unreachable!(),
        };
        for _ in 0..40 {
            run_pass(&ctx, &mut state, super::key_press(Key::Tab));
            let Some(control) = ctx.memory(|m| m.focused()).and_then(|id| ctx.read_response(id)) else {
                continue;
            };
            let place = control.rect;
            assert!(
                place.size().min_elem() > titlebar::RESIZE_BORDER,
                "{kind:?}: Tab focused a window resize edge: {place:?}"
            );
            assert!(
                place.bottom() > caption_bottom || !control.sense.senses_drag(),
                "{kind:?}: Tab focused the caption drag strip: {place:?}"
            );
        }
    }
}

#[test]
fn narrow_viewport_renders_chrome_tabs_and_split_panes_cleanly_across_themes() {
    for kind in [
        theme::ThemeKind::PaseoDark,
        theme::ThemeKind::LiquidGlass,
        theme::ThemeKind::MacOs9,
        theme::ThemeKind::NextStep,
        theme::ThemeKind::Windows2000,
        theme::ThemeKind::WinXp,
    ] {
        let (ctx, mut state, _) = setup_custom_titlebar(kind);
        state.show_left_sidebar = false;
        state.show_right_explorer = false;
        state.split_active(crate::tabs_layout::SplitAxis::Horizontal, None);
        for width in [320.0, 220.0] {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 420.0))),
                time: Some(ctx.input(|i| i.time) + 0.05),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| render_app(ui, &mut state));
            out.textures_delta.clear();
        }
    }
}

#[test]
fn win2k_and_winxp_focus_mode_does_not_register_status_bar_corner_resize_grip() {
    for kind in [theme::ThemeKind::Windows2000, theme::ThemeKind::WinXp] {
        let (ctx, mut state, _) = setup_custom_titlebar(kind);
        state.focus_mode = true;
        run_titlebar_frame(&ctx, &mut state, 2.0, true, Vec::new(), true);
        // Point inside the inner 16x16 bottom-right corner (outside the 4px outer resize border).
        let inner_corner = Pos2::new(1280.0 - 10.0, 820.0 - 10.0);
        run_titlebar_frame(
            &ctx,
            &mut state,
            2.1,
            true,
            vec![egui::Event::PointerMoved(inner_corner)],
            true,
        );
        let cmds = run_titlebar_frame(
            &ctx,
            &mut state,
            2.12,
            true,
            vec![egui::Event::PointerButton {
                pos: inner_corner,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            }],
            true,
        );
        assert!(
            !cmds.iter().any(|c| matches!(c, egui::ViewportCommand::BeginResize(_))),
            "{kind:?}: focus mode has no status bar and must not steal drags in the inner bottom-right corner"
        );
    }
}
