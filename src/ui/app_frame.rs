use crate::motion;
use crate::pane::{self, Pane};
use crate::state::{ActiveView, AppState};
use crate::theme;
use crate::toast::Toast;
use crate::ui::dialogs::{
    show_detach_confirm_modal, show_drop_workspace_confirm_modal, show_goal_clear_confirm_modal,
    show_lan_pairing_incoming, show_loss_question, show_remove_host_confirm_modal,
    show_yolo_confirm_modal,
};
use crate::ui::input::{
    handle_clipboard_events, handle_file_drag_drop, handle_space_hold, hold_preview_wheel,
    is_preview_modal_open, restore_preview_wheel,
};
use crate::ui::notifications::{show_chord_indicator, show_toast};
use crate::ui::page::{paint_card_edge, paint_card_fill, show_active_view, show_sheet};
#[cfg(any(test, target_os = "ios", target_os = "android"))]
use crate::ui::phone;
use crate::ui::shortcuts::{handle_shortcuts, navigate_frame};
use crate::ui::sidebar::BAR_HEIGHT;
use crate::ui::tab_rail::{chrome_rail_key, show_tab_rail};
use crate::ui::{
    CARD_MARGIN, CARD_RADIUS, accounts, across, add_project, arena, browser, bug_reports,
    command_center, curtain, explorer, frame_stats, glass, link_card, manager_dictation, ping,
    quick_terminal, settings, sidebar, stroll, switcher, sync_window_title, tab_drag, tabs,
    timeline, titlebar, vibe, visual_ask, widgets, win2k_window, winxp_window,
};
use crate::win2k;
use crate::{flow, high_contrast, media, mermaid, winxp};
use egui::{Align2, Color32, Rect, Ui, Vec2};
#[cfg(any(test, target_os = "ios", target_os = "android"))]
use hexu_navigation_api::PhonePane;
use crate::time::{Duration, Instant};

pub fn render_app(ui: &mut Ui, state: &mut AppState) {
    render_app_for_layout::<{ cfg!(any(target_os = "ios", target_os = "android")) }>(ui, state);
}

#[cfg(test)]
pub(super) fn render_phone_test(ui: &mut Ui, state: &mut AppState) {
    render_app_for_layout::<true>(ui, state);
}

fn render_app_for_layout<const PHONE: bool>(ui: &mut Ui, state: &mut AppState) {
    crate::prefetch::begin_pass(ui.ctx());
    let frame_start = Instant::now();
    link_card::set_local(crate::local_diff::is_local_daemon(&state.daemon_url));
    let ctx = ui.ctx().clone();
    crate::browser::set_link_open_target(&ctx, state.config.link_open_target);
    crate::browser::set_remote_host(&ctx, state.is_remote_host());
    let phone = PHONE;
    if super::spelling::configure(&ctx, state.config.spellcheck) {
        state.show_toast(Toast::failed("Could not save the personal dictionary"));
    }
    theme::set_ui_font_size(state.config.ui_font_size);
    let win2k = state.palette.win2k;
    let winxp = state.palette.winxp;
    let macos9 = state.palette.macos9;
    if !macos9 && crate::macos9::is_active() {
        win2k::undress(&ctx);
    }
    crate::macos9::set_active(macos9);
    let nextstep = state.palette.nextstep;
    if !nextstep && crate::nextstep::is_active() {
        win2k::undress(&ctx);
    }
    crate::nextstep::set_active(nextstep);
    if !win2k && win2k::is_active() {
        win2k::undress(&ctx);
        win2k_window::hide();
    }
    if !winxp && winxp::is_active() {
        win2k::undress(&ctx);
        winxp_window::hide();
    }
    win2k::set_active(win2k);
    winxp::set_active(winxp);
    let high_contrast = state.palette.high_contrast;
    high_contrast::set_active(&state.palette);
    glass::set_active(state.palette.glass.is_some());
    crate::eink::set_active(state.palette.eink);
    if !phone && titlebar::sync(&ctx, state) {
        state.changes.everything();
    }
    let is_classic = state.palette.has_classic_font();
    if state.mono_font.follow(&ctx, &state.config.mono_font, &state.text_rendering, is_classic) {
        if let Some(rendering) = state.mono_font.rendering.take() {
            state.text_rendering = rendering;
            theme::apply_text_rendering(&ctx, &rendering, is_classic);
        }
        state.changes.everything();
        ctx.request_repaint();
    }

    let zen_motion_was_on = motion::zen_motion();
    motion::set_zen_motion(state.config.animate_interface && state.config.animation_effects.zen_transition);
    if motion::is_calm() != state.config.zen_mode {
        // Before the switch, so that this frame keeps the theme whose window it draws.
        state.sync_theme(&ctx);
        motion::set_calm(state.config.zen_mode);
        theme::apply_calm(&ctx);
        state.changes.everything();
    }

    if zen_motion_was_on != motion::zen_motion() {
        state.changes.everything();
    }

    // 1. Read input snapshot in one lock and apply smooth scroll physics on init, active motion, or wheel input.
    let input_snap = crate::render_cache::snapshot_input(&ctx);
    // Advance before replay, setup and Vibe so all surfaces see the same color on this frame.
    let zen = motion::is_calm();
    state.zen_panels.update(input_snap.now_time, zen, !phone && motion::zen_transition_on());
    let chrome_moving = state.zen_panels.moving(zen);
    // A theme that is tried out shows its colors in Zen Mode too.
    let previews = state.command_center.preview_theme.is_some();
    motion::set_desaturation(if previews { 0.0 } else { state.zen_panels.desaturation() });
    state.zen_panels.request_frame(&ctx, zen);

    if !state.scrolling.initialized() || state.scrolling.is_active() || input_snap.has_wheel {
        state.scrolling.apply(&ctx);
    }
    let preview_modal_was_open = is_preview_modal_open(&ctx);
    let held_preview_wheel = preview_modal_was_open.then(|| hold_preview_wheel(&ctx));
    state.frame_now_secs = jiff::Timestamp::now().as_second();
    state.expire_yolo_mode(state.frame_now_secs);
    if let Some(until) = state.yolo_until {
        let left = u64::try_from(until - state.frame_now_secs).unwrap_or_default();
        ui.ctx().request_repaint_after(std::time::Duration::from_secs(left));
    }
    if let Some(wait) = state.expire_timed_out_control_requests(crate::time::Instant::now()) {
        ui.ctx().request_repaint_after(wait);
    }
    state.tick_animations(input_snap.now_time);
    if motion::tick_effects(input_snap.now_time, state.config.animates_interface() && !win2k, state.config.animation_effects) {
        state.changes.everything();
    }
    ping::begin_frame(&ctx, input_snap.now_time);

    // Give Escape priority over dictation replies queued for this frame.
    let cancel_dictation = (state.manager.dictation.open || state.space_dictation.is_some())
        && ctx.input_mut(|input| {
            let before = input.events.len();
            input.events.retain(|event| !matches!(
                event,
                egui::Event::Key { key: egui::Key::Escape, pressed: true, .. }
            ));
            input.events.len() != before
        });
    if cancel_dictation {
        if state.manager.dictation.open {
            state.cancel_manager_dictation(&ctx);
        } else {
            state.cancel_dictation(&ctx);
        }
    }

    // Before the events, which can start a command that this frame shows.
    state.manager.log.frame(ctx.cumulative_frame_nr());

    // 2. Drain pre-parsed daemon events (tighter budget on input frames so typing/scroll/clicks win)
    let mut had_events = if input_snap.has_user_input {
        state.drain_daemon_events_budgeted(&ctx, Duration::from_micros(250), 4)
    } else {
        state.drain_daemon_events(&ctx)
    };
    if std::mem::take(&mut state.changed_while_hidden) || !state.positioned_file_drops.is_empty() {
        had_events = true;
        state.changes.everything();
    }
    state.sync_manager(&ctx);
    visual_ask::sync(state);
    crate::ui::composer::freeze::sync(state);
    state.sync_resource_qos(&ctx);
    crate::arena::tick(state, &ctx);
    crate::spydr::tick(state, &ctx);
    crate::bug_reports::tick(state, &ctx);
    state.watch_import(&ctx);
    state.poll_browser_events(&ctx);
    state.report_presence(ctx.input(|i| i.focused), input_snap.has_user_input);
    let pending_procs = state.processes.has_pending() || state.fs_stats.has_pending()
        || state.manager.resources.sampling() || state.manager.resources.confirming();
    if !cancel_dictation || matches!(state.space_hold, Some(super::SpaceHold::Held { .. })) {
        handle_space_hold(&ctx, state, input_snap.now_time);
    }

    if state.vibe.tick_audio(input_snap.now_time) {
        state.changes.pane(Pane::Sidebar);
    }
    if state.vibe.is_fading_audio() {
        ctx.request_repaint_after(Duration::from_millis(16));
    }

    // 2a. Vibe Mode has the window to itself, and moves in every frame.
    if state.vibe.active {
        state.sidebar_drop_rect = None;
        state.deliver_space_transcript(&ctx);
        arena::release(&ctx);
        let _frame_guard = widgets::begin_frame_guard(&ctx);
        state.apply_next_look(&ctx);
        let p = state.palette;
        if phone {
            vibe::render_vibe_mode(ui, state);
        } else if win2k {
            vibe::render_vibe_mode(&mut win2k_window::show(ui, state), state);
        } else if winxp {
            vibe::render_vibe_mode(&mut winxp_window::show(ui, state), state);
        } else if titlebar::is_active(state) {
            vibe::render_vibe_mode(&mut titlebar::show(ui, state), state);
        } else {
            vibe::render_vibe_mode(ui, state);
        }
        show_yolo_confirm_modal(&ctx, state);
        show_detach_confirm_modal(&ctx, state);
        show_goal_clear_confirm_modal(&ctx, state);
        state.confirm_manager_resource_action(&ctx);
        state.show_plugin_link(&ctx);
        if let Some(wheel) = held_preview_wheel {
            restore_preview_wheel(&ctx, wheel);
        }
        media::show_lightbox_if_open(&ctx, &p);
        mermaid::show_fullscreen_if_open(&ctx, &p);
        if is_preview_modal_open(&ctx) != preview_modal_was_open {
            state.scrolling.stop();
        }
        // Below the controls and the YOLO badge.
        let toast_anchor = ctx.content_rect().center_top() + Vec2::new(0.0, vibe::HUD_HEIGHT + 6.0);
        // Regular Vibe dictation polls inside `render_vibe_mode`; Manager dictation polls here.
        if state.manager.dictation.open && state.dictation.is_active() {
            state.poll_dictation(&ctx);
        }
        manager_dictation::show(&ctx, state);
        manager_dictation::show_rename_dialog(&ctx, state);
        show_toast(&ctx, state, toast_anchor, Align2::CENTER_TOP);
        ping::paint_overlay(&ctx, &state.palette);
        if win2k || winxp || macos9 || nextstep {
            win2k::dress(&ctx);
        }
        high_contrast::dress(&ctx);
        vibe::paint_overlay(&ctx, state, input_snap.now_time);
        let first_pass = ctx.current_pass_index() == 0;
        if !ctx.will_discard() {
            sync_window_title(&ctx, state);
        }
        state.frame_stats.record_pass(frame_start.elapsed(), first_pass);
        return;
    }

    if state.vibe.minimized {
        vibe::tick_minimized(&ctx, state, input_snap.now_time);
    }

    // 2b. Poll regular voice dictation when active (no-op when idle).
    if state.dictation.is_active() {
        state.poll_dictation(&ctx);
    }

    if let Some(mut wizard) = state.setup.take() {
        state.sidebar_drop_rect = None;
        state.deliver_space_transcript(&ctx);
        let _frame_guard = widgets::begin_frame_guard(&ctx);
        state.apply_next_look(&ctx);
        let mut client;
        let ui = if phone {
            ui
        } else if win2k {
            client = win2k_window::show(ui, state);
            &mut client
        } else if winxp {
            client = winxp_window::show(ui, state);
            &mut client
        } else if titlebar::is_active(state) {
            if let Some(g) = state.palette.glass {
                let window = ui.ctx().viewport_rect();
                let shape = glass::shell_backdrop_shape(&ctx, window, g, input_snap.pointer_pos, motion::effect(motion::Effect::GlassLighting));
                ui.painter().add(shape);
            }
            client = titlebar::show(ui, state);
            &mut client
        } else {
            ui
        };
        if !wizard.show(ui, state) {
            state.setup = Some(wizard);
            accounts::show_account_dialog(&ctx, state);
        }
        show_toast(&ctx, state, ctx.content_rect().center_bottom() - Vec2::new(0.0, 24.0), Align2::CENTER_BOTTOM);
        if win2k || winxp || macos9 || nextstep {
            win2k::dress(&ctx);
        }
        high_contrast::dress(&ctx);
        if !ctx.will_discard() {
            sync_window_title(&ctx, state);
        }
        return;
    }

    if state.show_left_sidebar
        && (phone || (!state.focus_mode && !motion::is_calm()))
        && matches!(state.connection, crate::state::ConnectionState::Connected(_))
    {
        ctx.request_repaint_after(Duration::from_secs(1));
    }


    // Poll zero-copy local SHM before `try_replay`: in-place VRAM dirty rects touch the 1x1
    // sentinel texture so `egui-wgpu` presents without invalidating `try_replay`; resizes or
    // cursor/fallback updates set `had_events` so the pane lays out with the new texture.
    if state.poll_cua_shm(&ctx) {
        had_events = true;
    }

    // 2c. Fast retained pre-tessellated replay when state, layout, and hover target are unchanged.
    let poll_plugins = state.config.experimental_aot_plugins || state.aot_plugins.compiling() > 0;
    if !phone
        && !chrome_moving
        && !pending_procs
        && !poll_plugins
        && !state.has_space_transcript()
        && state.theme != theme::ThemeKind::Auto
        && let Some(has_any_running) =
            crate::render_cache::try_replay(ui, state, input_snap, had_events)
    {
        super::cua::handle_live_hover_and_cursor(&ctx, state);
        state.frame_stats.record_pass(frame_start.elapsed(), true);
        if has_any_running {
            motion::next_frame(&ctx);
        }
        return;
    }

    #[cfg(target_os = "linux")]
    if let Some(update) = state.processes.io_throttler.poll() {
        if let Some(message) = update {
            state.show_toast(message);
        }
        state.processes.revision += 1;
        had_events = true;
        state.changes.everything();
    }
    if let Some(message) = state.processes.poll_cpu_limit() {
        state.show_toast(message);
        had_events = true;
        state.changes.everything();
    }

    // Frames with new input defer process and plugin polling, so that it does not delay typing,
    // navigation or scrolling.
    let defer_bg = input_snap.has_user_input || state.scrolling.is_active();
    let explorer_shows_processes = state.explorer_shows_processes();
    #[cfg(any(test, target_os = "ios", target_os = "android"))]
    let explorer_shows_processes =
        explorer_shows_processes && (!phone || phone_pane(state) == PhonePane::Explorer);
    if matches!(state.active_view, ActiveView::Processes | ActiveView::Cleanup)
        || explorer_shows_processes
        || state.fs_stats.is_active()
        || state.manager.resources.sampling()
        || state.processes.controls_io()
        || (!defer_bg
            && (state.config.show_cpu_use || state.processes.is_active() || state.shows_disk_tab())
            && ctx.cumulative_pass_nr() > 0)
    {
        if state.poll_processes(&ctx) {
            had_events = true;
            state.changes.everything();
        }
    } else if pending_procs && state.processes.poll() {
        had_events = true;
        state.changes.pane(Pane::Sidebar);
    }
    state.poll_worktrees(&ctx);
    if !defer_bg {
        state.poll_benchmarks(&ctx);
        state.poll_statistics(&ctx, true);
    }
    if poll_plugins && (!defer_bg || state.active_view == ActiveView::AotPlugin) {
        state.poll_aot_plugins(&ctx, had_events);
    }
    if !defer_bg && state.theme == theme::ThemeKind::Auto {
        state.sync_theme(&ctx);
    }
    if state.show_left_sidebar && state.config.timeline_tasks.use_sidebar_tasks_card() {
        state.ensure_archived_agents_listed(&ctx);
    }

    flow::begin_pass(ctx.input(|i| i.smooth_scroll_delta().y != 0.0));
    motion::begin_pass();
    if chrome_moving {
        motion::keep_moving();
    }
    widgets::take_animated();
    let _frame_guard = widgets::begin_frame_guard(&ctx);
    let (ppp_bits, atlas_bits) = widgets::frame_render_metrics(&ctx);
    let ctx_uid = widgets::frame_ctx_uid();
    let mut panes = std::mem::take(&mut state.panes);
    let changes = std::mem::take(&mut state.changes);
    panes.begin(&ctx, state, changes);
    state.panes = panes;
    let replay_active =
        crate::render_cache::is_replay_enabled() || crate::render_cache::is_recording();
    let (eligible, frame_key) = if replay_active {
        let eligible = !phone
            && crate::render_cache::check_cache_eligibility(&ctx, state, input_snap, had_events);
        let frame_key = crate::render_cache::compute_frame_key(
            ctx_uid,
            input_snap.screen_rect,
            ppp_bits,
            atlas_bits,
            state,
        );
        crate::render_cache::prepare_full_frame(&ctx, state, input_snap);
        if eligible && crate::render_cache::should_record_next(state, frame_key) {
            crate::render_cache::begin_recording();
        }
        (eligible, frame_key)
    } else {
        (false, 0)
    };

    // 3. Clipboard shortcuts (image + text paste), active tab drag, and global keyboard shortcuts
    tab_drag::begin_frame(&ctx, state);
    state.sync_terminal_tabs();
    quick_terminal::handle_shortcut(&ctx, state);
    handle_clipboard_events(&ctx, state);
    handle_shortcuts(&ctx, state);
    navigate_frame(&ctx, state);

    let shown = (
        state.active_view,
        state.selected_workspace_id.clone(),
        state.selected_agent_id.clone(),
    );
    let shown_docks = (
        state.show_left_sidebar,
        state.show_right_explorer,
        state.focus_mode,
    );

    // 4. Desktop docks and the shared phone frame.
    let trace_frame0 = crate::startup_perf::is_enabled() && ctx.cumulative_pass_nr() == 0;
    if trace_frame0 {
        crate::startup_perf::mark("ui_before_sidebar");
    }
    let ground = ui.painter().add(egui::Shape::Noop);
    if !win2k
        && !winxp
        && let Some(g) = state.palette.glass
    {
        let window = ui.ctx().viewport_rect();
        let shape = glass::shell_backdrop_shape(&ctx, window, g, input_snap.pointer_pos, motion::effect(motion::Effect::GlassLighting));
        ui.painter().set(ground, shape);
    }
    let mut client;
    let ui = if phone {
        ui
    } else if win2k {
        winxp_window::hide();
        client = win2k_window::show(ui, state);
        &mut client
    } else if winxp {
        win2k_window::hide();
        client = winxp_window::show(ui, state);
        &mut client
    } else if titlebar::is_active(state) {
        win2k_window::hide();
        winxp_window::hide();
        client = titlebar::show(ui, state);
        &mut client
    } else {
        win2k_window::hide();
        winxp_window::hide();
        ui
    };
    let shell_right = ui.available_rect_before_wrap().right();
    let chrome = state.zen_panels.visibility();
    state.sidebar_drop_rect = None;
    let sidebar_available = !phone && state.show_left_sidebar && !state.focus_mode;
    let sidebar_open = sidebar_available && chrome > 0.0;
    if !sidebar_open && !(phone && state.show_left_sidebar) {
        state.clear_sidebar_hover();
    }
    if !state.command_center.open && (!state.show_left_sidebar || (!phone && (state.focus_mode || chrome == 0.0))) {
        state.restore_theme_preview(&ctx);
    }
    let left_tabs_available = !phone && !sidebar_available && !state.focus_mode && state.config.tabs_on_left;
    let tabs_on_left = left_tabs_available && chrome > 0.0;
    let explorer_available = !phone && state.show_right_explorer && !state.focus_mode;
    let explorer_open = explorer_available && chrome > 0.0;
    let sidebar_from = motion::mark(ui);
    let mut paint_sides = |ui: &mut Ui| {
        if sidebar_open {
            let mut tree = std::mem::take(&mut state.sidebar_tree);
            sidebar::show_left_sidebar(ui, state, &mut tree);
            state.sidebar_tree = tree;
        } else if tabs_on_left {
            tabs::show_left_tabs(ui, state);
        }
        if trace_frame0 {
            crate::startup_perf::mark("ui_after_sidebar");
        }
        let explorer_from = motion::mark(ui);
        if explorer_open {
            explorer::show_right_explorer(ui, state);
        } else if !phone {
            state.sync_board(false);
            state.sync_cua(false);
        }
        explorer_from
    };
    let explorer_from = paint_sides(ui);
    let explorer_to = motion::mark(ui);

    let p = state.palette;
    let center = egui::CentralPanel::default()
        .frame(egui::Frame::new().fill(if p.glass.is_some() { Color32::TRANSPARENT } else { p.surface_sidebar }))
        .show(ui, |ui| {
            #[cfg(any(test, target_os = "ios", target_os = "android"))]
            if phone {
                return show_phone(ui, state, &p);
            }
            if win2k || winxp || macos9 || nextstep {
                return show_sheet(ui, state, &p, tabs_on_left, shell_right);
            }
            let spacing = ui.spacing().item_spacing;
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            let panels = u64::from(sidebar_available || left_tabs_available) | u64::from(explorer_available) << 1;
            let rail_from = motion::mark(ui);
            let tabs_from = {
                let bar_id = ui.scope_id();
                let sidebar_hidden = !state.show_left_sidebar || state.focus_mode || state.zen_panels.in_zen();
                let retain_rail = !state.zen_panels.flying()
                    && !motion::is_settling(egui::Id::unique("paseo_card"), panels)
                    && !(state.yolo_mode && sidebar_hidden)
                    && !(state.vibe.shows_dock_orb() && sidebar_hidden)
                    && !egui::Popup::is_id_open(ui.ctx(), bar_id.with("new_tab_menu"));
                if retain_rail {
                    let bar = Rect::from_min_size(
                        ui.cursor().min,
                        Vec2::new(ui.available_width(), BAR_HEIGHT),
                    );
                    let key = chrome_rail_key(state, tabs_on_left, bar.width(), chrome, shell_right);
                    pane::show_with_key(ui, Pane::Chrome, key, bar, |ui| {
                        show_tab_rail(ui, state, &p, tabs_on_left, shell_right, bar_id);
                        0.0
                    });
                    rail_from
                } else {
                    show_tab_rail(ui, state, &p, tabs_on_left, shell_right, bar_id)
                }
            };
            let rail_to = motion::mark(ui);
            ui.spacing_mut().item_spacing = spacing;
            if trace_frame0 {
                crate::startup_perf::mark("ui_after_tab_rail");
            }
            let mut card = ui.available_rect_before_wrap();
            card.max -= Vec2::splat(CARD_MARGIN);
            let left_visibility = if sidebar_available || left_tabs_available { chrome } else { 0.0 };
            card.min.x += (CARD_MARGIN * (1.0 - left_visibility)).round();
            // Where the card is on its way after a panel at its side opened or closed.
            let shown = motion::settle(egui::Id::unique("paseo_card"), panels, card);
            let window = ui.ctx().viewport_rect();
            let mut painter = ui.painter().clone();
            if shown != card {
                painter.set_clip_rect(window);
            }
            if let Some(g) = p.glass {
                glass::paint_frosted_card_bg(&painter, shown, CARD_RADIUS, &p, g);
            } else {
                paint_card_fill(&painter, shown, p.surface0);
            }
            let page_from = motion::mark(ui);
            let page = page_bounds(state, card);
            let mut content = ui.new_child(
                egui::UiBuilder::new().max_rect(page).ui_stack_info(widgets::painted_fill(p.surface0)),
            );
            // The border is see-through, so what scrolls stays inside it.
            content.set_clip_rect(page.intersect(card.shrink(1.0)).intersect(ui.clip_rect()));
            let toast_anchor = show_active_view(&mut content, state, &p, card);
            if trace_frame0 {
                crate::startup_perf::mark("ui_after_active_view");
            }
            if shown != card {
                // Anchor panels/tabs to card edge, page to center.
                if p.glass.is_none() {
                // The panels and tabs stay with the edge of the card that they are next to, and the
                // page with its middle.
                    painter.set(ground, egui::Shape::rect_filled(window, 0.0, p.surface_sidebar));
                }
                let left = across(shown.left() - card.left());
                let right = across(shown.right() - card.right());
                let middle = across(shown.center().x - card.center().x);
                motion::shift(ui, page_from, middle, shown.shrink(1.0));
                motion::shift_range(ui, sidebar_from, explorer_from, left, window);
                motion::shift_range(ui, explorer_from, explorer_to, right, window);
                motion::shift_range(ui, rail_from, tabs_from, right, window);
                motion::shift_range(ui, tabs_from, rail_to, left, window);
            }
            if let Some(g) = p.glass {
                glass::paint_card_edge(
                    &painter,
                    window,
                    shown,
                    CARD_RADIUS,
                    g,
                    input_snap.pointer_pos,
                    motion::effect(motion::Effect::GlassLighting),
                );
            } else {
                paint_card_edge(&painter, shown, p.surface_sidebar, p.border);
            }
            quick_terminal::show(ui.ctx(), state, card, shown);
            toast_anchor
        });
    let toast_anchor = center.inner;
    let (content, above_composer) = (center.response.rect, toast_anchor);

    // 5. Overlays: Command Center (Ctrl+K), Add Project, YOLO Warning, Image/Mermaid Lightbox, Drag-and-Drop Zone, Toast, Bottom-Right FPS HUD
    stroll::show(&ctx, state);
    explorer::show_diff_popup(&ctx, state);
    command_center::show_command_center(&ctx, state);
    switcher::show(&ctx, state);
    add_project::show_add_project(&ctx, state);
    show_yolo_confirm_modal(&ctx, state);
    show_detach_confirm_modal(&ctx, state);
    show_goal_clear_confirm_modal(&ctx, state);
    show_drop_workspace_confirm_modal(&ctx, state);
    state.confirm_manager_resource_action(&ctx);
    let sortie_modal = state.confirm_sortie(&ctx);
    let plugin_link_modal = state.show_plugin_link(&ctx);
    let visual_ask_modal = visual_ask::show_modal(&ctx, state);
    show_loss_question(&ctx, state);
    super::file_menu::show_name_dialog(&ctx, state);
    accounts::show_account_dialog(&ctx, state);
    let is_covered = sortie_modal
        || plugin_link_modal
        || visual_ask_modal
        || state.is_asking()
        || state.manager.resources.confirming()
        || state.account_dialog.is_some()
        || state.yolo_confirm_open
        || state.detach_confirm_agent.is_some()
        || state.goal_clear_confirm.is_some()
        || !state.drop_workspace_confirm.is_empty()
        || state.command_center.open
        || state.daemon_control.has_modal()
        || browser::is_dialog_open(state);
    bug_reports::show_question(&ctx, state, is_covered);
    bug_reports::show_stop_question(&ctx, state, is_covered);
    show_remove_host_confirm_modal(&ctx, state);
    show_lan_pairing_incoming(&ctx, state);
    crate::markdown::show_file_preview(
        &ctx,
        &p,
        crate::markdown::MdStyle {
            font_size: state.config.ui_font_size,
            code_font_size: state.config.code_font_size,
            muted: false,
        },
    );
    if let Some(wheel) = held_preview_wheel {
        restore_preview_wheel(&ctx, wheel);
    }
    media::show_lightbox_if_open(&ctx, &p);
    mermaid::show_fullscreen_if_open(&ctx, &p);
    if is_preview_modal_open(&ctx) != preview_modal_was_open {
        state.scrolling.stop();
    }
    handle_file_drag_drop(&ctx, state);
    state.deliver_space_transcript(&ctx);
    if let Some(reference) = crate::board::take_pending_reference(&ctx)
        && let Err(error) = state.open_board_reference(reference)
    {
        state.show_toast(Toast::warning(error));
    }
    tab_drag::finish_frame(&ctx, state);
    if let Some(notice) = media::take_notice(&ctx) {
        state.show_toast(Toast::done(notice));
    }
    crate::transcript_export::advance(state, &ctx);
    if let Some(notice) = crate::browser::take_pending_toast(&ctx) {
        state.show_toast(notice);
    }
    if settings::take_open_links_settings(&ctx) {
        state.open_view(ActiveView::Settings);
    }
    let toast_anchor = if media::is_lightbox_open(&ctx) || mermaid::is_fullscreen_open(&ctx) {
        ctx.content_rect().center_bottom() - Vec2::new(0.0, 24.0)
    } else {
        timeline::above_jump_button(&ctx, toast_anchor)
    };
    manager_dictation::show(&ctx, state);
    manager_dictation::show_rename_dialog(&ctx, state);
    show_toast(&ctx, state, toast_anchor, Align2::CENTER_BOTTOM);
    if !phone && !is_covered && !media::is_lightbox_open(&ctx) && !mermaid::is_fullscreen_open(&ctx) {
        let sidebar = state.update_toast.sidebar.filter(|_| sidebar_open);
        super::update_toast::show(&ctx, state, sidebar, content, above_composer.y);
    }
    show_chord_indicator(&ctx, state, toast_anchor);
    ping::paint_overlay(&ctx, &state.palette);
    if chrome_moving {
        crate::render_cache::mark_transition();
    }
    if motion::is_moving() {
        crate::render_cache::mark_dynamic_animation();
    }

    // A click that changed the view or active workspace came after parts of this frame were drawn for the old one.
    if shown.0 != state.active_view
        || shown.1 != state.selected_workspace_id
        || shown.2 != state.selected_agent_id
        || (phone
            && shown_docks != (state.show_left_sidebar, state.show_right_explorer, state.focus_mode))
    {
        state.changes.pane(Pane::Sidebar);
        ctx.request_discard("the view changed");
    }
    state.panes.end(&ctx);
    super::cua::handle_live_hover_and_cursor(&ctx, state);

    if win2k || winxp || macos9 || nextstep {
        win2k::dress(&ctx);
    }
    high_contrast::dress(&ctx);
    if state.palette.win2k != win2k || state.palette.winxp != winxp || state.palette.macos9 != macos9
        || state.palette.high_contrast != high_contrast
        || state.palette.nextstep != nextstep
    {
        ctx.request_discard("the theme draws its controls differently");
    }
    if !ctx.will_discard() {
        sync_window_title(&ctx, state);
        let mut intercepted_file_urls: Vec<String> = Vec::new();
        ctx.output_mut(|o| {
            o.commands.retain(|cmd| match cmd {
                egui::OutputCommand::OpenUrl(open_url)
                    if crate::browser::is_file_url(&open_url.url) =>
                {
                    intercepted_file_urls.push(open_url.url.clone());
                    false
                }
                _ => true,
            });
        });
        if !intercepted_file_urls.is_empty() {
            let external = ctx.input(|i| i.modifiers.command || i.modifiers.ctrl);
            let cwd = state.selected_directory().map(str::to_owned);
            for url in intercepted_file_urls {
                if let Err(err) = crate::browser::open_link(&ctx, &url, cwd.as_deref(), external) {
                    log::warn!("failed to open intercepted file link {url}: {err}");
                    state.show_toast(Toast::failed("Could not open the file").detail(err));
                }
            }
        }
        let copied_from_widgets: Vec<String> = ctx.output(|o| {
            o.commands
                .iter()
                .filter_map(|cmd| match cmd {
                    egui::OutputCommand::CopyText(text) if !text.is_empty() => Some(text.clone()),
                    _ => None,
                })
                .collect()
        });
        for text in copied_from_widgets {
            state.on_local_clipboard_copy(&text);
        }
        let focused = ctx.input(|i| i.focused);
        state.poll_clipboard_sync_frame(&ctx, focused);
    }

    #[cfg(all(target_os = "android", hexu_ui_ghostty))]
    {
        let terminal_can_own_focus = phone_pane(state) == PhonePane::Active
            && !phone::tools_open(&ctx)
            && ctx.input(|input| input.focused);
        state.reset_unfocused_terminal_keys(&ctx, terminal_can_own_focus);
    }

    if replay_active {
        crate::render_cache::finish_full_frame(
            &ctx,
            state,
            frame_key,
            ctx_uid,
            input_snap.screen_rect,
            f32::from_bits(ppp_bits),
            atlas_bits,
            input_snap.pointer_pos,
            eligible,
        );
    }
    frame_stats::show_frame_counter(&ctx, state);
    let own_motion = [
        crate::render_cache::hud_layer_id(),
        quick_terminal::layer_id(),
        super::cua::cursor_layer_id(),
    ];
    motion::pop_in(&ctx, &own_motion);
    flow::end_pass(&ctx, &own_motion);
    if state.next_look.is_some() {
        motion::keep_moving();
    }
    // The next frame is the first in the new colours. To draw both in this one takes too long.
    if pane::paints_whole() && state.apply_next_look(&ctx) {
        // Without motion it would come down before it was seen.
        let fades = chrome_moving && !zen;
        if motion::is_on() && (fades || motion::effect(motion::Effect::ThemeTransition)) {
            curtain::hang(&ctx, fades);
        }
    } else {
        curtain::show(&ctx, &state.palette);
    }
    vibe::paint_overlay(&ctx, state, input_snap.now_time);
    if motion::is_moving() {
        ctx.request_repaint();
    }

    // 6. Record CPU frame time (VSync caps presentation to desktop refresh rate)
    let first_pass = ctx.current_pass_index() == 0;
    state.frame_stats.record_pass(frame_start.elapsed(), first_pass);

    if widgets::take_animated() || state.dictation.is_active() {
        motion::next_frame(&ctx);
    } else if state.has_any_running_agent() {
        // Only how long it has been at it changes.
        ctx.request_repaint_after(widgets::until_next_second());
    }
}

fn page_bounds(state: &AppState, mut bounds: Rect) -> Rect {
    // The message boxes and the graph leave room for the frame counter themselves.
    if !matches!(
        state.active_view,
        ActiveView::Conversation | ActiveView::NewWorkspace | ActiveView::AgentGraph
    ) {
        bounds.max.y -= frame_stats::strip(state);
    }
    bounds
}

#[cfg(any(test, target_os = "ios", target_os = "android"))]
pub(super) fn phone_pane(state: &AppState) -> PhonePane {
    crate::connection::navigation_catalog()
        .expect("workspace navigation mounted before rendering")
        .phone_pane(
            state.show_left_sidebar,
            state.show_right_explorer && !state.focus_mode,
        )
}

#[cfg(any(test, target_os = "ios", target_os = "android"))]
fn show_phone(ui: &mut Ui, state: &mut AppState, p: &theme::Palette) -> egui::Pos2 {
    let spacing = ui.spacing().item_spacing;
    ui.spacing_mut().item_spacing = Vec2::ZERO;
    phone::show(ui, state, p);
    let pane = phone_pane(state);
    if pane == PhonePane::Active {
        super::tab_rail::show_phone_tabs(ui, state, p);
    }
    ui.spacing_mut().item_spacing = spacing;

    if pane != PhonePane::Explorer {
        state.sync_board(false);
        state.sync_cua(false);
    }
    if pane != PhonePane::Active {
        state.sync_browser_screencast(false);
        state.pairing.hide();
        arena::release(ui.ctx());
    }

    let bounds = ui.available_rect_before_wrap().intersect(ui.clip_rect());
    if !bounds.is_positive() {
        return ui.clip_rect().center();
    }
    match pane {
        PhonePane::Workspaces => {
            let mut tree = std::mem::take(&mut state.sidebar_tree);
            sidebar::show_sidebar(ui, state, &mut tree, true);
            state.sidebar_tree = tree;
            if !state.show_left_sidebar {
                state.show_right_explorer = false;
            }
            bounds.center_top()
        }
        PhonePane::Explorer => {
            super::explorer::show_phone_explorer(ui, state);
            bounds.center_bottom() - Vec2::new(0.0, 24.0)
        }
        PhonePane::Active => {
            let page = page_bounds(state, bounds);
            if !page.is_positive() {
                return bounds.center();
            }
            if p.glass.is_none() {
                ui.painter().rect_filled(bounds, 0.0, p.surface0);
            }
            let mut content = ui.new_child(
                egui::UiBuilder::new().max_rect(page).ui_stack_info(widgets::painted_fill(p.surface0)),
            );
            content.set_clip_rect(page.intersect(ui.clip_rect()));
            let toast_anchor = show_active_view(&mut content, state, p, bounds);
            quick_terminal::show(ui.ctx(), state, bounds, bounds);
            toast_anchor
        }
    }
}
