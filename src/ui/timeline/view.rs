use super::empty::show_no_selection;
use super::messages::open_attached_file;
use super::permissions::{rows_before_requests, show_permission};
use super::quotes::AssistantQuoteSelection;
use super::rows::{show_rows, turn_key};
use super::scroll::{Anchor, given_offset, paint_bottom_fade, scroll_to_bottom_button};
use super::{ROW_OUTSET, RowContext, TimelineAction, TimelineOpts};
use crate::display::{SUMMARY_LENGTH, model_name, single_line_summary};
use crate::icons::Icon;
use crate::protocol::{AgentStatus, ProviderSubagentDescriptor};
use crate::session::{forget, remember};
use crate::state::{AppState, ApprovalKey, ConnectionState, Reading, reading_key};
use crate::theme::{Palette, ui_font, ui_row};
use crate::toast::Toast;
use crate::ui::timeline_tasks::{insert_quote_into_composer, thinking_name};
use crate::ui::composer::conversation_column;
use crate::ui::find;
use crate::ui::transcript_search::{Jump, resolve_jump};
use crate::ui::widgets::{
    ButtonKind, IconButton, ScrollKey, TextButton, cached_no_wrap_galley, empty_state, hairline,
    paint_spinner, paint_status_indicator, paint_truncated_text, scroll_with_key, tooltip,
};
use crate::{flow, motion};
use egui::{Align, Layout, Pos2, Rangef, Rect, Sense, Ui, Vec2};
use fastframe_fonts::Weight;
use std::cell::{Cell, RefCell};

/// Width of the hovered scroll bar and its margin.
const SCROLL_BAR_SPACE: f32 = 13.0;

pub fn show_timeline(ui: &mut Ui, state: &mut AppState, opts: TimelineOpts) {
    if let Some((parent_id, subagent_id)) = state.viewing_provider_subagent.clone() {
        show_provider_subagent_timeline(ui, state, opts, &parent_id, &subagent_id);
        return;
    }
    let p = state.palette;
    let Some(agent_id) = state.selected_agent_id.clone() else {
        show_no_selection(ui, state, &p);
        return;
    };
    show_timeline_for(ui, state, opts, agent_id, None, true);
}

/// Renders `agent_id`'s timeline, optionally in split `pane_id`.
pub fn show_timeline_for(
    ui: &mut Ui,
    state: &mut AppState,
    opts: TimelineOpts,
    agent_id: String,
    pane_id: Option<u64>,
    is_active_pane: bool,
) {
    ui.ctx().plugin_or_default::<AssistantQuoteSelection>();
    if is_active_pane
        && let Some((parent_id, subagent_id)) = state.viewing_provider_subagent.clone()
        && parent_id == agent_id
    {
        show_provider_subagent_timeline(ui, state, opts, &parent_id, &subagent_id);
        return;
    }
    if is_active_pane {
        quote_selection_shortcut(ui, state, &agent_id);
    }
    let p = state.palette;
    let anim_time = state.anim_time();
    let now_secs = state.frame_now_secs;
    if is_active_pane {
        state.find.clear_scrolled();
    }
    if crate::ui::activity_inspector::show(ui, state, &agent_id, pane_id) {
        return;
    }
    find::prepare(state, &agent_id);
    let agent = state.agents.get(&agent_id).map(|a| &a.snapshot);
    let permissions = agent
        .and_then(|a| a.pending_permissions.as_deref())
        .unwrap_or_default();
    // An agent that waits for an answer is not working.
    let running = agent.is_some_and(|a| a.is_running()) && permissions.is_empty();
    let quiet_secs = running
        .then(|| state.agent_quiet_secs(&agent_id, state.frame_now_secs))
        .flatten();
    let overview_shown =
        pane_id.is_none() && crate::ui::overview::is_shown(state, ui.available_width());
    let fork_turn = crate::ui::turn_navigation::can_fork(state, &agent_id);
    let message_slot = crate::plugin_slots::items(&state.config, &state.aot_plugins, crate::plugin_slots::Slot::Message);
    let timeline = state.timelines.get_mut(&agent_id);
    if let Some(tl) = &timeline
        && tl.rows.is_empty()
        && let Some(reason) = &tl.error
    {
        let retry = TextButton::new(ButtonKind::Secondary, "Try again");
        if empty_state(ui, &p, Icon::CircleAlert, "Conversation not loaded", reason, Some(retry)) {
            state.fetch_timeline(&agent_id);
        }
        return;
    }
    let Some(tl) = timeline.filter(|tl| tl.loaded || !tl.rows.is_empty()) else {
        if matches!(state.connection, ConnectionState::Connected(_)) {
            let center = ui.available_rect_before_wrap().center();
            paint_spinner(ui.painter(), center, 8.0, p.foreground_muted, anim_time);
            if motion::is_on() {
                ui.ctx().request_repaint();
            }
        } else {
            show_no_selection(ui, state, &p);
        }
        return;
    };

    let previous = crate::ui::turn_navigation::resolve_previous_turn(
        &mut state.pending_previous_turn, &agent_id, tl, is_active_pane,
    );
    let mut pending_jump = previous.row;

    let mut seek_older = previous.fetch;
    if is_active_pane
        && let Some((target, row_id)) = &state.pending_timeline_jump
        && target == &agent_id
    {
        if tl.rows.iter().any(|row| row.id == *row_id) {
            pending_jump = Some(*row_id);
            state.pending_timeline_jump = None;
        } else if tl.loaded && !tl.is_fetching() && !tl.is_fetching_older() {
            seek_older = tl.older_than().is_some() && tl.error.is_none();
            if !seek_older {
                state.pending_timeline_jump = None;
                crate::browser::request_toast(ui.ctx(), Toast::warning("This message is no longer there"));
            }
        }
    }

    if is_active_pane {
        match resolve_jump(&mut state.command_center.conversation_search, tl, &agent_id, None) {
            Some(Jump::Row(row)) => {
                tl.to_end = false;
                tl.stick_to_bottom = false;
                tl.restoring = None;
                pending_jump = Some(row);
            }
            Some(Jump::Backfill) => seek_older = true,
            Some(Jump::Unavailable) => crate::browser::request_toast(
                ui.ctx(), Toast::warning("This search result is no longer available"),
            ),
            None => {}
        }
    }

    if tl.rows.is_empty() && permissions.is_empty() && !running {
        if seek_older {
            state.fetch_older(&agent_id);
            return;
        }
        let hint = "Write the first one below.";
        empty_state(ui, &p, Icon::MessageSquare, "No messages yet", hint, None);
        return;
    }

    let avail_w = ui.available_width();
    let (side_pad, content_w) = conversation_column(opts.content_width, avail_w, overview_shown);
    let (toggled, wanted_top, first) = (Cell::new(false), Cell::new(None), Cell::new(None));
    let list = egui::Id::unique(("timeline_flow", pane_id, &agent_id));
    let anchor = Anchor::of(ui, list);
    let profile_id = ui.make_persistent_id(("execution_selection", pane_id, &agent_id));
    let selected_execution_row = ui.data(|data| data.get_temp(profile_id));
    let execution_selection = Cell::new(selected_execution_row);
    let execution_jump = Cell::new(None);
    if let Some(row_id) = pending_jump {
        tl.restoring = None;
        tl.stick_to_bottom = false;
        execution_selection.set(Some(row_id));
        execution_jump.set(Some(row_id));
        toggled.set(true);
        if let Some(idx) = tl.rows.iter().position(|r| r.id == row_id)
            && let Some(user_idx) = tl.last_user_index(idx)
        {
            remember(&turn_key(tl.rows[user_idx].id), true);
        }
    }
    let timeline_action = RefCell::new(None);
    let remote_image_requests = RefCell::new(Vec::new());
    let provider_subagents = state
        .provider_subagents
        .get(&agent_id)
        .map_or(&[][..], Vec::as_slice);
    let ctx = RowContext {
        turn_navigation: is_active_pane,
        fork_turn: is_active_pane && fork_turn,
        p: &p,
        message_slot: &message_slot,
        agent_id: &agent_id,
        agents: &state.agents,
        provider_subagents,
        cwd: agent.map(|a| a.cwd.as_str()),
        providers: &state.providers,
        provider: agent.map(|a| a.provider.as_str()),
        model: agent.and_then(|a| {
            Some(model_name(&state.providers, &a.provider, a.model.as_deref()?).into_owned())
        }),
        thinking: agent.and_then(|a| thinking_name(&state.providers, a)),
        usage: agent.and_then(|a| a.last_usage.as_ref()),
        session_metrics: agent.map_or(&[], |a| &a.session_metrics),
        anim_time,
        now_secs,
        opts,
        live: running || !permissions.is_empty(),
        can_stop: true,
        quiet_secs,
        toggled: &toggled,
        wanted: tl.restoring.as_ref().map(|r| r.reading.row),
        wanted_top: &wanted_top,
        first: &first,
        anchor: &anchor,
        action: &timeline_action,
        remote_images: &state.remote_images,
        remote_image_requests: &remote_image_requests,
        find_active: is_active_pane && state.find.open && !state.find.query.trim().is_empty(),
        find_key: if is_active_pane && state.find.open { state.find.render_key() } else { 0 },
        execution_selection: &execution_selection,
        execution_jump: &execution_jump,
    };
    let mut decision = None;
    let now = ui.input(|i| i.time);
    let for_this = |key: &mut ApprovalKey| key.agent_id == agent_id;
    let approval_key = is_active_pane
        .then(|| {
            state
                .approval_key
                .take_if(for_this)
                .filter(|key| now - key.pressed < 1.0)
                .map(|key| key.allow)
        })
        .flatten();
    if is_active_pane {
        find::begin(&state.find, &p);
    }

    // In split mode, each pane keeps its own stick_to_bottom and scroll-to-end state so two panes
    // showing the same agent scroll independently.
    let pane_state_id = pane_id.map(|pid| ui.scope_id().with(("pane_scroll_state", pid, &agent_id)));
    let (mut pane_stick, seen_end_seq, mut jump_to_end) = if let Some(id) = pane_state_id {
        let (mut stick, mut seen_seq, mut jump) = ui
            .data(|d| d.get_temp::<(bool, u64, bool)>(id))
            .unwrap_or((tl.stick_to_bottom, tl.to_end_seq, false));
        if seen_seq != tl.to_end_seq {
            seen_seq = tl.to_end_seq;
            stick = true;
            jump = true;
        }
        if is_active_pane && std::mem::take(&mut tl.to_end) {
            stick = true;
            jump = true;
        }
        (stick, seen_seq, jump)
    } else {
        (tl.stick_to_bottom, tl.to_end_seq, std::mem::take(&mut tl.to_end))
    };
    if pending_jump.is_some() {
        pane_stick = false;
        jump_to_end = false;
    }

    let was_visible = flow::stays(list.with("visible"));
    let estimated_rows_id = list.with("estimated_rows");
    let had_estimated_rows = ui.data(|d| d.get_temp::<bool>(estimated_rows_id)).unwrap_or(false);
    if jump_to_end && was_visible && !had_estimated_rows && flow::go_to_end(list) {
        jump_to_end = false;
    }
    if jump_to_end && is_active_pane {
        ScrollKey::End(1.0).set(ui.ctx());
    }
    let can_restore = pane_id.is_none() || is_active_pane;
    let restored = can_restore.then(|| tl.restoring.as_mut().and_then(|r| r.offset.take())).flatten();
    let (given, is_moved) = given_offset(ui, list);
    // Output may have grown while the pane was hidden, even if egui stopped sticking mid-scroll.
    let resume_at_end = !was_visible
        && pane_stick
        && !(can_restore && tl.restoring.is_some())
        && (given.is_none() || is_moved);
    let given = given.filter(|_| !resume_at_end);
    let finds = is_active_pane && find::moves(&state.find);
    anchor.aside.set(tl.restoring.is_none() && !resume_at_end && !jump_to_end && !finds);
    let offset = restored.or(given).or_else(|| {
        if pane_stick && !resume_at_end && !had_estimated_rows {
            flow::trail(ui, list)
        } else {
            None
        }
    });
    let mut area = match pane_id {
        Some(pid) => egui::ScrollArea::vertical().id_salt(("timeline_scroll", pid, &agent_id)),
        None => egui::ScrollArea::vertical().id_salt(("timeline_scroll", &agent_id)),
    }
    .stick_to_bottom(pane_stick && (offset.is_none() || is_moved && restored.is_none()))
    .animated(!resume_at_end && !jump_to_end && !ScrollKey::jumps(ui.ctx()))
    .auto_shrink([false, false]);
    if let Some(offset) = offset {
        area = area.vertical_scroll_offset(offset);
    }
    let from = motion::mark(ui);
    let wheel_before = can_restore
        && tl.restoring.is_some()
        && ui.input(|i| i.smooth_scroll_delta.y != 0.0);
    let has_estimated_rows = Cell::new(false);
    let scroll = area.show(ui, |ui| {
            if resume_at_end || (jump_to_end && !is_active_pane) {
                ui.scroll_with_delta(Vec2::new(0.0, -1e6));
            }
            let room = if is_active_pane { find::make_room(ui, &mut state.find) } else { 0.0 };
            let top = ui.max_rect().min + Vec2::new(side_pad, 20.0 + room);
            anchor.rows_top.set(top.y);
            anchor.content_top.set(ui.max_rect().top());
            let column = Rect::from_min_size(top, Vec2::new(content_w, f32::INFINITY));
            ui.scope_builder(
                egui::UiBuilder::new()
                    .max_rect(column)
                    .layout(Layout::top_down(Align::Min)),
                |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    ui.set_width(content_w);
                    let shown = rows_before_requests(&tl.rows, permissions);
                    let last_user = tl.last_user_index(shown);
                    let rows = &mut tl.rows[..shown];
                    let cold_tail = rows.len() >= 8 && rows.iter().rev().take(8).all(|row| row.last_height == 0.0);
                    let measure_tail = pane_stick && offset.is_none() && (resume_at_end || cold_tail);
                    has_estimated_rows.set(show_rows(ui, rows, last_user, &ctx, running, measure_tail));
                    if is_active_pane {
                        find::follow(ui, &mut state.find, find::end());
                    }
                    // Keyboard answers first yes/no request.
                    let mut key = is_active_pane.then_some(approval_key);
                    for request in permissions {
                        ui.add_space(opts.message_gap);
                        if let Some(answer) = show_permission(ui, request, &ctx, &mut key) {
                            decision = Some(answer);
                        }
                    }
                },
            );
            ui.add_space(20.0);
            if is_active_pane {
                let height = ui.clip_rect().height();
                scroll_with_key(ui, height, ui.min_rect().height() > height);
            }
        });
    let has_estimated_rows = has_estimated_rows.get();
    ui.data_mut(|d| d.insert_temp(estimated_rows_id, has_estimated_rows));

    let steady = tl.restoring.is_none() && !toggled.get();
    anchor.hold(ui, list, &scroll, first.get(), steady, pane_stick);
    if toggled.get() && pane_stick {
        anchor.stay(ui, list, &scroll);
    }
    if execution_jump.get().is_some() {
        Anchor::glide(ui, list);
    }
    anchor.follow(ui, list, &scroll);
    let view = scroll.inner_rect;
    let column_center = view.left() + side_pad + content_w * 0.5;
    let below = scroll.content_size.y - scroll.state.clamped_offset().y - view.height();
    let offset = scroll.state.clamped_offset().y;
    let settling_at_end = resume_at_end || jump_to_end || had_estimated_rows || has_estimated_rows;
    let painted_offset = view.top() - anchor.content_top.get();
    let end = scroll.content_size.y - view.height();
    // Rows that became shorter leave the view past the end of the list.
    let is_past_end = !toggled.get() && painted_offset - end.max(0.0) > 0.5;
    let is_unsettled = settling_at_end && below <= 0.5 && (painted_offset - offset).abs() > 0.5;
    if pane_stick && (is_past_end || is_unsettled) {
        ui.ctx().request_discard("pinning the timeline end");
    }
    if is_past_end {
        ui.ctx().request_repaint();
    }
    flow::list(ui, list, from, &scroll);
    // Estimated row heights can change every pass until the history is measured.
    let animate_follow = pane_stick && !toggled.get() && !settling_at_end;
    // Exclude the remaining animation distance from the bottom gap.
    let below = below - flow::trailed(ui, list, &scroll, animate_follow);
    let wanted_top = wanted_top.get().map(|top| top - view.top());
    let wheeled = wheel_before && ui.rect_contains_pointer(view);
    let mut wants_older = false;
    if execution_jump.get().is_some() {
        tl.restoring = None;
    }
    let restoring = can_restore && tl.restore_reading(ui, wanted_top, offset, end, wheeled);
    if !restoring {
        // Prefetch so scrolling up seldom waits.
        wants_older = offset < 2.0 * view.height();
        // Following the bottom would shift a newly opened row away from the pointer.
        pane_stick = below <= 40.0 && !toggled.get();
        if can_restore {
            tl.stick_to_bottom = pane_stick;
            let key = reading_key(&agent_id);
            match first.get() {
                Some((row, top)) if !tl.stick_to_bottom => {
                    let rows = tl.rows.len();
                    let top = top - view.top();
                    remember(&key, Reading { row, top, rows });
                }
                _ => forget(&key),
            }
        }
    }
    jump_to_end = false;
    let fade_left = (view.left() + side_pad - ROW_OUTSET).max(view.left());
    let fade_right = (view.left() + side_pad + content_w + ROW_OUTSET)
        .min(view.right() - SCROLL_BAR_SPACE);
    if fade_right > fade_left {
        let fade_x = fade_left..=fade_right;
        paint_bottom_fade(ui, &p, Rect::from_x_y_ranges(fade_x, view.y_range()));
    }
    let column_view = Rect::from_x_y_ranges(
        (view.left() + side_pad)..=(view.left() + side_pad + content_w),
        view.y_range(),
    );
    let range = scroll.content_size.y - view.height();
    let activity = if !permissions.is_empty() {
        Some(("Approval needed", p.dot_warning))
    } else {
        running.then_some(("Working", p.dot_running))
    };
    if scroll_to_bottom_button(ui, &p, list, column_view, below, range, &tl.rows, activity) {
        if pane_state_id.is_some() {
            pane_stick = true;
            jump_to_end = true;
        } else {
            tl.go_to_end();
        }
        ui.ctx().request_repaint();
    }
    let rail_side = if overview_shown {
        crate::ui::turn_rail::RailSide::Left
    } else {
        crate::ui::turn_rail::RailSide::Right
    };
    // Omit turn rail when margin is too narrow.
    if side_pad >= crate::ui::turn_rail::MARGIN
        && let Some(new_offset) = crate::ui::turn_rail::show_turn_rail(
            ui,
            &p,
            scroll.id,
            &tl.rows,
            view,
            scroll.content_size.y,
            offset,
            running,
            rail_side,
            anim_time,
        )
    {
        tl.restoring = None;
        ui.data_mut(|d| d.insert_temp(list.with("offset"), new_offset + anchor.later.get()));
        ui.ctx().request_repaint();
        pane_stick = (scroll.content_size.y - view.height() - new_offset) <= 40.0;
        if can_restore {
            tl.stick_to_bottom = pane_stick;
        }
    }
    if let Some(id) = pane_state_id {
        ui.data_mut(|d| d.insert_temp(id, (pane_stick, seen_end_seq, jump_to_end)));
    }
    if execution_selection.get() != selected_execution_row {
        save_execution_selection(ui, profile_id, execution_selection.get());
    }

    if tl.is_fetching_older() && offset < 24.0 {
        let at = Pos2::new(column_center.round(), view.top() + 12.0);
        paint_spinner(ui.painter(), at, 5.0, p.foreground_muted, anim_time);
        if motion::is_on() {
            ui.ctx().request_repaint();
        }
    }
    if is_active_pane {
        state.find.first_row = first.get().map(|(row, _)| row);
        if pane_id.is_some() {
            find::show_bar(ui, state, &p, view, overview_shown);
        }
    }
    if wants_older || seek_older {
        state.fetch_older(&agent_id);
    }

    if let Some((request_id, answer)) = decision {
        state.respond_permission(&agent_id, &request_id, answer);
    }
    for path in remote_image_requests.into_inner() {
        state.request_remote_image(&path);
    }
    match timeline_action.into_inner() {
        Some(TimelineAction::PluginSlot((plugin, event))) => {
            state.dispatch_aot_event(&plugin, &event, ui.ctx());
        }
        Some(TimelineAction::OpenDetails(target)) => {
            state.block_details = Some(target);
        }
        Some(TimelineAction::OpenProviderSubagent(subagent_id)) => {
            state.open_provider_subagent(agent_id, subagent_id);
        }
        Some(TimelineAction::OpenAttachedFile(path)) => {
            open_attached_file(ui.ctx(), state, path);
        }
        Some(TimelineAction::DownloadArtifact { cwd, path }) => {
            state.send_cmd(crate::client::UiCommand::DownloadArtifact { cwd, path });
        }
        Some(TimelineAction::Quote(text)) => {
            insert_quote_into_composer(state, &text);
        }
        Some(TimelineAction::Toast(msg)) => {
            state.show_toast(Toast::done(msg));
        }
        Some(TimelineAction::SetUserBubblePercent { percent, commit }) => {
            apply_user_bubble_percent(ui.ctx(), state, percent, commit);
        }
        Some(TimelineAction::PreviousTurn(row)) => {
            state.jump_to_previous_turn(&agent_id, row);
            ui.ctx().request_repaint();
        }
        Some(TimelineAction::ForkTurn(message_id)) => state.fork_turn(&agent_id, message_id),
        Some(TimelineAction::StopAgent) => {
            state.stop_agent(agent_id);
        }
        None => {}
    }
}

#[cfg(test)]
thread_local! {
    pub(super) static USER_BUBBLE_SAVE_COUNT: Cell<usize> = const { Cell::new(0) };
}

fn apply_user_bubble_percent(
    ctx: &egui::Context,
    state: &mut AppState,
    percent: u8,
    commit: bool,
) {
    let clamped = percent.clamp(
        *crate::config::USER_BUBBLE_RANGE.start(),
        *crate::config::USER_BUBBLE_RANGE.end(),
    );
    if state.config.user_bubble_percent != clamped {
        state.config.user_bubble_percent = clamped;
        state.changes.pane(crate::pane::Pane::Conversation);
        ctx.request_repaint();
    }
    if commit {
        state.config.save();
        #[cfg(test)]
        USER_BUBBLE_SAVE_COUNT.with(|count| count.set(count.get() + 1));
    }
}

/// The bar above the conversation of a subagent that its provider runs: what it is called and does,
/// over the text `column`. True when the user goes back to the main agent.
fn show_subagent_bar(
    ui: &mut Ui,
    p: &Palette,
    parent_title: &str,
    status: AgentStatus,
    [title, about]: [&str; 2],
    anim_time: f64,
    column: Rangef,
) -> bool {
    let size = Vec2::new(ui.available_width(), ui_row(28.0) + 12.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
    hairline(ui, p);
    let cy = rect.center().y;
    let tip = format!("Back to {parent_title}");
    // Its icon starts where the texts below do, clamped so it never clips on narrow viewports.
    let back_x = (column.min + 8.0).max(rect.left() + 16.0);
    let back = IconButton::new(Icon::ArrowLeft, &tip)
        .show_at(ui, p, Pos2::new(back_x, cy), resp.id.with("back"));
    paint_status_indicator(ui.painter(), Pos2::new(back_x + 27.0, cy), status, p, anim_time);
    let left = back_x + 42.0;
    let right = column.max.min(rect.right() - 12.0);
    let title_room = (right - left).max(0.0);
    let font = ui_font(Weight::Medium, 13.0);
    let title_full_w = cached_no_wrap_galley(ui.painter(), title, font.clone(), p.foreground)
        .size()
        .x;
    let width = paint_truncated_text(ui.painter(), left, cy, title_room, title, font, p.foreground);
    let mut truncated = title_full_w > title_room + 0.5;
    let about_left = left + width + 10.0;
    let about_room = (right - about_left).max(0.0);
    if !about.is_empty() {
        if about_room > 12.0 {
            let font = ui_font(Weight::Regular, 13.0);
            let about_full_w =
                cached_no_wrap_galley(ui.painter(), about, font.clone(), p.foreground_muted)
                    .size()
                    .x;
            paint_truncated_text(
                ui.painter(),
                about_left,
                cy,
                about_room,
                about,
                font,
                p.foreground_muted,
            );
            truncated |= about_full_w > about_room + 0.5;
        } else {
            truncated = true;
        }
    }
    if truncated && right > left {
        let full = if about.is_empty() {
            title.to_owned()
        } else {
            format!("{title} · {about}")
        };
        let label_rect =
            Rect::from_min_max(Pos2::new(left, rect.top()), Pos2::new(right, rect.bottom()));
        let label_resp = ui.interact(label_rect, resp.id.with("title_tip"), Sense::hover());
        tooltip(label_resp, p, &full, None);
    }
    back.clicked()
}

fn quote_selection_shortcut(ui: &Ui, state: &mut AppState, agent_id: &str) {
    let shortcut = egui::KeyboardShortcut::new(
        egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
        egui::Key::X,
    );
    if !ui.input(|input| input.key_pressed(shortcut.logical_key)) {
        return;
    }
    let matches_agent = |selected: &str| selected == agent_id;
    let selection = crate::markdown::active_chat_selection(ui.ctx(), matches_agent)
        .or_else(|| super::quotes::active_label_selection(ui.ctx(), matches_agent));
    if let Some(text) = selection
        && ui.input_mut(|input| input.consume_shortcut(&shortcut))
    {
        insert_quote_into_composer(state, &text);
    }
}

fn show_provider_subagent_timeline(
    ui: &mut Ui,
    state: &mut AppState,
    opts: TimelineOpts,
    parent_id: &str,
    subagent_id: &str,
) {
    ui.ctx().plugin_or_default::<AssistantQuoteSelection>();
    quote_selection_shortcut(ui, state, subagent_id);
    let p = state.palette;
    let anim_time = state.anim_time();
    let desc = state
        .provider_subagents_of(parent_id)
        .iter()
        .find(|d| d.id == subagent_id)
        .cloned();
    let parent_title = state
        .agents
        .get(parent_id)
        .map_or(parent_id, |a| a.snapshot.display_title())
        .to_owned();
    let running = desc.as_ref().is_some_and(|d| d.status == "running");
    let sub_title = desc
        .as_ref()
        .map_or(subagent_id, |d| d.display_title())
        .to_owned();
    let sub_status = desc
        .as_ref()
        .map_or(AgentStatus::Idle, |d| d.agent_status());
    let sub_cwd = desc
        .as_ref()
        .and_then(|d| d.cwd.as_deref())
        .or_else(|| state.agents.get(parent_id).map(|a| a.snapshot.cwd.as_str()))
        .map(str::to_owned);
    let sub_provider = desc
        .as_ref()
        .map(|d| d.provider.clone())
        .or_else(|| state.agents.get(parent_id).map(|a| a.snapshot.provider.clone()));

    let avail_w = ui.available_width();
    let overview_shown = crate::ui::overview::is_shown(state, avail_w);
    let (side_pad, content_w) = conversation_column(opts.content_width, avail_w, overview_shown);

    let provider_tag = if desc.as_ref().is_some_and(ProviderSubagentDescriptor::is_swarm) {
        let d = desc.as_ref().unwrap();
        let mut parts = Vec::new();
        if let Some(title) = d.swarm_title() {
            parts.push(format!("Swarm: {title}"));
        } else {
            parts.push("Swarm worker".to_owned());
        }
        parts.push(d.state_label().to_owned());
        if let Some(model) = d.swarm_model() {
            parts.push(model.to_owned());
        }
        parts.join(" · ")
    } else {
        sub_provider
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|id| format!("{} subagent", crate::display::provider_label_cow(id)))
            .unwrap_or_else(|| "Internal subagent".to_owned())
    };
    let about = if desc.as_ref().is_some_and(ProviderSubagentDescriptor::is_swarm) {
        desc.as_ref().and_then(|d| d.description.as_deref())
    } else {
        desc.as_ref().and_then(|d| d.subtitle.as_deref().or(d.description.as_deref()))
    };
    let about = about.map(|about| single_line_summary(about, SUMMARY_LENGTH)).unwrap_or_default();
    // Untitled subagents use description as title.
    let about = if about.starts_with(&sub_title) || about.is_empty() {
        provider_tag
    } else {
        format!("{provider_tag} · {about}")
    };
    let parent_bar_title = desc
        .as_ref()
        .and_then(|d| d.parent_subagent_id.as_deref())
        .and_then(|pid| {
            state
                .provider_subagents_of(parent_id)
                .iter()
                .find(|d| d.id == pid)
                .map(|d| d.display_title().to_owned())
        })
        .unwrap_or_else(|| parent_title.clone());
    ui.spacing_mut().item_spacing.y = 0.0;
    let column = Rangef::new(ui.cursor().left() + side_pad, ui.cursor().left() + side_pad + content_w);
    if show_subagent_bar(ui, &p, &parent_bar_title, sub_status, [&sub_title, &about], anim_time, column) {
        if let Some(pid) = desc.as_ref().and_then(|d| d.parent_subagent_id.clone()) {
            state.open_provider_subagent(parent_id.to_owned(), pid);
        } else {
            state.close_provider_subagent();
        }
        return;
    }

    let key = (parent_id.to_owned(), subagent_id.to_owned());
    let message_slot = crate::plugin_slots::items(&state.config, &state.aot_plugins, crate::plugin_slots::Slot::Message);
    let timeline = state.provider_subagent_timelines.get_mut(&key);
    if let Some(tl) = &timeline
        && tl.rows.is_empty()
        && let Some(reason) = &tl.error
    {
        let retry = TextButton::new(ButtonKind::Secondary, "Try again");
        if empty_state(ui, &p, Icon::CircleAlert, "Subagent not loaded", reason, Some(retry)) {
            state.fetch_provider_subagent_timeline(parent_id, subagent_id);
        }
        return;
    }
    let Some(tl) = timeline.filter(|tl| tl.loaded || !tl.rows.is_empty()) else {
        if matches!(state.connection, ConnectionState::Connected(_)) {
            let center = ui.available_rect_before_wrap().center();
            paint_spinner(ui.painter(), center, 8.0, p.foreground_muted, anim_time);
            if motion::is_on() {
                ui.ctx().request_repaint();
            }
        } else {
            super::empty::show_unconnected(ui, state, &p);
        }
        return;
    };
    let jump = resolve_jump(&mut state.command_center.conversation_search, tl, parent_id, Some(subagent_id));
    let seek_older = matches!(jump, Some(Jump::Backfill));
    if tl.rows.is_empty() && !running {
        if seek_older {
            state.fetch_older_provider_subagent(parent_id, subagent_id);
            return;
        }
        empty_state(ui, &p, Icon::Bot, "No messages", "This subagent has not written anything.", None);
        return;
    }

    let (toggled, wanted_top, first) = (Cell::new(false), Cell::new(None), Cell::new(None));
    let list = egui::Id::unique(("timeline_flow", parent_id, subagent_id));
    let anchor = Anchor::of(ui, list);
    let profile_id = ui.make_persistent_id(("execution_selection", parent_id, subagent_id));
    let selected_execution_row = ui.data(|data| data.get_temp(profile_id));
    let execution_selection = Cell::new(selected_execution_row);
    let execution_jump = Cell::new(None);
    match jump {
        Some(Jump::Row(row)) => {
            tl.to_end = false;
            tl.stick_to_bottom = false;
            execution_selection.set(Some(row));
            execution_jump.set(Some(row));
            toggled.set(true);
            super::unfold_turn_of(&tl.rows, row);
        }
        Some(Jump::Unavailable) => crate::browser::request_toast(
            ui.ctx(), Toast::warning("This search result is no longer available"),
        ),
        _ => {}
    }
    let timeline_action = RefCell::new(None);
    let remote_image_requests = RefCell::new(Vec::new());
    let provider_subagents = state
        .provider_subagents
        .get(parent_id)
        .map_or(&[][..], Vec::as_slice);
    let ctx = RowContext {
        turn_navigation: false,
        fork_turn: false,
        p: &p,
        message_slot: &message_slot,
        agent_id: subagent_id,
        agents: &state.agents,
        provider_subagents,
        cwd: sub_cwd.as_deref(),
        providers: &state.providers,
        provider: sub_provider.as_deref(),
        model: None,
        thinking: None,
        usage: None,
        session_metrics: &[],
        anim_time,
        now_secs: state.frame_now_secs,
        opts,
        live: running,
        can_stop: false,
        quiet_secs: None,
        toggled: &toggled,
        wanted: None,
        wanted_top: &wanted_top,
        first: &first,
        anchor: &anchor,
        action: &timeline_action,
        remote_images: &state.remote_images,
        remote_image_requests: &remote_image_requests,
        find_active: false,
        find_key: 0,
        execution_selection: &execution_selection,
        execution_jump: &execution_jump,
    };
    let to_end = std::mem::take(&mut tl.to_end) && !flow::go_to_end(list);
    if to_end {
        ScrollKey::End(1.0).set(ui.ctx());
    }
    anchor.aside.set(!to_end);
    let mut area = egui::ScrollArea::vertical()
        .id_salt(("provider_subagent_scroll", parent_id, subagent_id))
        .stick_to_bottom(tl.stick_to_bottom)
        .animated(!ScrollKey::jumps(ui.ctx()))
        .auto_shrink([false, false]);
    let trail = || flow::trail(ui, list).filter(|_| tl.stick_to_bottom);
    if let Some(offset) = given_offset(ui, list).0.or_else(trail) {
        area = area.vertical_scroll_offset(offset);
    }
    let from = motion::mark(ui);
    let scroll = area.show(ui, |ui| {
        let top = ui.max_rect().min + Vec2::new(side_pad, 20.0);
        anchor.rows_top.set(top.y);
        anchor.content_top.set(ui.max_rect().top());
        let column = Rect::from_min_size(top, Vec2::new(content_w, f32::INFINITY));
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(column)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.set_width(content_w);
                let last_user = tl.last_user_index(tl.rows.len());
                show_rows(ui, &mut tl.rows, last_user, &ctx, running, false);
            },
        );
        ui.add_space(20.0);
        let height = ui.clip_rect().height();
        scroll_with_key(ui, height, ui.min_rect().height() > height);
    });
    anchor.hold(ui, list, &scroll, first.get(), !toggled.get(), tl.stick_to_bottom);
    if toggled.get() && tl.stick_to_bottom {
        anchor.stay(ui, list, &scroll);
    }
    if execution_jump.get().is_some() {
        Anchor::glide(ui, list);
    }
    anchor.follow(ui, list, &scroll);
    let view = scroll.inner_rect;
    let offset = scroll.state.clamped_offset().y;
    let column_center = view.left() + side_pad + content_w * 0.5;
    let below = scroll.content_size.y - offset - view.height();
    flow::list(ui, list, from, &scroll);
    let below = below - flow::trailed(ui, list, &scroll, tl.stick_to_bottom && !toggled.get());
    tl.stick_to_bottom = below <= 40.0 && !toggled.get();
    let wants_older = offset < 2.0 * view.height();
    if execution_selection.get() != selected_execution_row {
        save_execution_selection(ui, profile_id, execution_selection.get());
    }
    let fade_left = (view.left() + side_pad - ROW_OUTSET).max(view.left());
    let fade_right = (view.left() + side_pad + content_w + ROW_OUTSET)
        .min(view.right() - SCROLL_BAR_SPACE);
    if fade_right > fade_left {
        let fade_x = fade_left..=fade_right;
        paint_bottom_fade(ui, &p, Rect::from_x_y_ranges(fade_x, view.y_range()));
    }
    let column_view = Rect::from_x_y_ranges(
        (view.left() + side_pad)..=(view.left() + side_pad + content_w),
        view.y_range(),
    );
    let range = scroll.content_size.y - view.height();
    let activity = running.then_some(("Working", p.dot_running));
    if scroll_to_bottom_button(ui, &p, list, column_view, below, range, &tl.rows, activity) {
        tl.go_to_end();
        ui.ctx().request_repaint();
    }
    if tl.is_fetching_older() && offset < 24.0 {
        let at = Pos2::new(column_center.round(), view.top() + 12.0);
        paint_spinner(ui.painter(), at, 5.0, p.foreground_muted, anim_time);
        if motion::is_on() {
            ui.ctx().request_repaint();
        }
    }

    if wants_older || seek_older {
        state.fetch_older_provider_subagent(parent_id, subagent_id);
    }

    for path in remote_image_requests.into_inner() {
        state.request_remote_image(&path);
    }
    match timeline_action.into_inner() {
        Some(TimelineAction::PluginSlot((plugin, event))) => {
            state.dispatch_aot_event(&plugin, &event, ui.ctx());
        }
        Some(TimelineAction::OpenDetails(target)) => {
            state.block_details = Some(target);
        }
        Some(TimelineAction::OpenProviderSubagent(nested_id)) => {
            state.open_provider_subagent(parent_id.to_owned(), nested_id);
        }
        Some(TimelineAction::OpenAttachedFile(path)) => {
            open_attached_file(ui.ctx(), state, path);
        }
        Some(TimelineAction::DownloadArtifact { cwd, path }) => {
            state.send_cmd(crate::client::UiCommand::DownloadArtifact { cwd, path });
        }
        Some(TimelineAction::Quote(text)) => {
            insert_quote_into_composer(state, &text);
        }
        Some(TimelineAction::Toast(msg)) => {
            state.show_toast(Toast::done(msg));
        }
        Some(TimelineAction::SetUserBubblePercent { percent, commit }) => {
            apply_user_bubble_percent(ui.ctx(), state, percent, commit);
        }
        Some(TimelineAction::StopAgent | TimelineAction::PreviousTurn(_) | TimelineAction::ForkTurn(_)) => {}
        None => {}
    }
}

fn save_execution_selection(ui: &Ui, id: egui::Id, row: Option<u64>) {
    ui.data_mut(|data| {
        if let Some(row) = row {
            data.insert_temp(id, row);
        } else {
            data.remove_temp::<u64>(id);
        }
    });
}
