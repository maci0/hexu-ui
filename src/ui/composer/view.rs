use super::broadcast::{BroadcastAction, show_broadcast_bar, show_broadcast_picker};
use super::buttons::{send_action_disc, stop_disc};
use super::editor::show_text;
use super::plugins::partition_aot_composer_items;
use super::settings::{
    AccountPick, AgentSettings, StagedSwitchAction, show_agent_settings, show_staged_switch_pill,
};
use super::status::{PillAction, pill_rows, show_cpu_pill, show_status_pills};
use super::{
    DISC, DraggedSession, attach_button, box_radius, composer_column, composer_frame, composer_id,
    composer_text_well, dictation_disc, show_alias_preview, show_attachments, show_dictation_strip,
    space_below_composer, take_enter,
};
use crate::config::SendBehavior;
use crate::display::{is_cloud_provider, plural, provider_name};
use crate::icons::Icon;
use crate::plugins::{SubscriptionAccount, expand_draft_alias};
use crate::protocol::{AgentOptionControl, DiffScope};
use crate::state::{AppState, ExplorerTab, LastPick, starting_thinking};
use crate::tabs_layout::PaneContent;
use crate::toast::Toast;
use crate::ui::completions::{Completions, session_reference};
use crate::ui::subagents::{Link, show_agent_links};
use crate::ui::{composer_light, overview, queue, schedules};
use egui::{Align, CornerRadius, Pos2, Rect, Stroke, StrokeKind, Ui, Vec2};
use serde_json::json;

fn handle_session_drop(response: &egui::Response, ui: &Ui, state: &mut AppState, agent_id: &str) {
    let Some(source) = response.dnd_hover_payload::<DraggedSession>() else {
        return;
    };
    if source.0 == agent_id {
        return;
    }
    let Some(reference) = session_reference(state, &source.0) else {
        return;
    };
    ui.ctx().set_cursor_icon(egui::CursorIcon::Copy);
    ui.painter().rect_stroke(
        response.rect,
        CornerRadius::same(18),
        Stroke::new(1.0, state.palette.border_focus),
        StrokeKind::Inside,
    );
    if ui.input(|i| i.pointer.primary_released())
        && response.dnd_release_payload::<DraggedSession>().is_some()
    {
        if state.composer_text.ends_with(|c: char| !c.is_whitespace()) {
            state.composer_text.push(' ');
        }
        state.composer_text.push_str(&reference);
        state.composer_text.push(' ');
        state.history_cursor = None;
        state.cursor_to_end = true;
        state.focus_composer = true;
        ui.ctx().request_repaint();
    }
}

/// The message box: pasted images, the text, and a toolbar of agent settings with Send or Stop.
pub fn show_composer(ui: &mut Ui, state: &mut AppState) {
    let Some(agent_id) = state.selected_agent_id.clone() else {
        return;
    };
    let workspace_id = state.agents.get(&agent_id).and_then(|agent| agent.snapshot.workspace_id.clone());
    super::microvm::update(ui, state, workspace_id.as_deref());
    let p = state.palette;
    let pad_v = state.config.density.composer_pad_v();

    let (is_running, live_provider, live_model, live_mode, live_thinking, live_modes) = state
        .agents
        .get(&agent_id)
        .map(|a| {
            (
                a.snapshot.is_running(),
                a.snapshot.provider.clone(),
                a.snapshot.model.clone(),
                a.snapshot.current_mode_id.clone(),
                a.snapshot
                    .effective_thinking_option_id
                    .clone()
                    .or_else(|| a.snapshot.thinking_option_id.clone()),
                a.snapshot.available_modes.clone().unwrap_or_default(),
            )
        })
        .unwrap_or_default();
    let can_switch = state.supports_provider_switching()
        && state.providers.iter().any(|entry| entry.enabled != Some(false));
    let staged_switch = state.staged_switches.get(&agent_id).cloned();
    let (provider, current_model, current_mode, current_thinking, modes) =
        if let Some(ref sw) = staged_switch {
            let target_modes = state
                .providers
                .iter()
                .find(|e| e.provider == sw.provider)
                .and_then(|e| e.modes.clone())
                .unwrap_or_default();
            (
                sw.provider.clone(),
                sw.model.clone(),
                sw.mode_id.clone(),
                sw.thinking_option_id.clone(),
                target_modes,
            )
        } else {
            (
                live_provider.clone(),
                live_model,
                live_mode,
                live_thinking,
                live_modes,
            )
        };
    let live_cwd = state.agents.get(&agent_id).map(|a| a.snapshot.cwd.clone()).unwrap_or_default();
    let is_staged = staged_switch.is_some();
    if !is_staged && state.agents.get(&agent_id).is_some_and(|a| a.snapshot.controls.is_none()) {
        state.ensure_agent_controls_loaded(&agent_id);
    }
    let (option_controls, option_values): (
        Vec<AgentOptionControl>,
        serde_json::Map<String, serde_json::Value>,
    ) = if let Some(ref sw) = staged_switch {
        let cached = state
            .staged_switch_controls_key(&agent_id)
            .and_then(|key| state.ensure_provider_controls_loaded(key, &sw.provider_options));
        match cached {
            Some(c) if c.error.is_none() => {
                let mut merged = c.default_options;
                for (k, v) in &sw.provider_options {
                    if v.is_null() {
                        merged.remove(k);
                    } else {
                        merged.insert(k.clone(), v.clone());
                    }
                }
                (c.controls, merged)
            }
            _ => (Vec::new(), sw.provider_options.clone()),
        }
    } else if let Some(agent) = state.agents.get(&agent_id) {
        (
            agent.snapshot.effective_controls().into_owned(),
            agent.snapshot.effective_options().into_owned(),
        )
    } else {
        (Vec::new(), serde_json::Map::new())
    };
    let queue_switch = is_staged && is_running && state.supports_agent_message_queue();
    let target_provider_label = staged_switch
        .as_ref()
        .map(|sw| provider_name(&state.providers, &sw.provider));

    let composer_id = composer_id();
    let is_focused = ui.memory(|m| m.has_focus(composer_id));

    let mut link = None;
    let advance = is_focused && !state.broadcast.active
        && ui.input_mut(|i| take_enter(&mut i.events, |m| m.command && m.alt && !m.shift));
    let mut trigger_send = advance.then_some(state.config.send_behavior);
    let mut clicked_send = false;
    let mut trigger_cancel = false;
    let mut staged_action: Option<StagedSwitchAction> = None;
    let mut new_provider: Option<String> = None;
    let mut picked_profile = None;
    let mut new_model: Option<Option<String>> = None;
    let mut new_mode: Option<String> = None;
    let mut new_thinking: Option<Option<String>> = None;
    let mut new_option: Option<(String, String, serde_json::Value)> = None;
    let mut new_sub_account: Option<AccountPick> = None;
    let mut toggle_daybreak: Option<bool> = None;
    let mut refresh_usage = false;

    // Live alias expansion preview (from `paseo-alias`)
    let alias_preview = state
        .use_draft_aliases()
        .then(|| expand_draft_alias(&state.aliases.aliases, &state.composer_text))
        .flatten();

    // Current agent's subscription route (from `paseo-subscriptions`)
    let agent_route = (!is_staged && state.use_builtin_subscriptions())
        .then(|| {
            state
                .subscriptions
                .agents
                .iter()
                .find(|r| r.agent_id == agent_id)
                .cloned()
        })
        .flatten();
    let route_family = if state.use_builtin_subscriptions() && (is_staged || state.subscriptions.show_composer_pill) {
        if !is_staged {
            agent_route
                .as_ref()
                .map(|r| r.family.clone())
                .or_else(|| state.subscriptions.providers.get(&provider).cloned())
        } else {
            provider.strip_suffix("-cloud").map(ToOwned::to_owned)
        }
    } else {
        None
    };

    let mut pill_action = None;
    let mut broadcast_action: Option<BroadcastAction> = None;

    let in_overview = !state.is_split() && overview::is_shown(state, ui.available_width());
    let column = composer_column(ui, state);
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(column)
            .layout(egui::Layout::top_down(Align::Min)),
        |ui| {
            ui.set_width(column.width());
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            let area = ui.available_rect_before_wrap();
            let mut pills = pill_rows(ui, area);
            link = show_agent_links(&mut pills, state, &p, &agent_id);
            pill_action = show_status_pills(&mut pills, state, &p, &agent_id, in_overview);
            if let Some(ref sw) = staged_switch {
                let can_switch_now = state.supports_imperative_provider_switch() && !is_running;
                staged_action = show_staged_switch_pill(
                    &mut pills,
                    &p,
                    &sw.provider,
                    target_provider_label.as_deref().unwrap_or(&sw.provider),
                    queue_switch,
                    can_switch_now,
                );
            }
            let mut aot_event: Option<(String, crate::plugin_aot::PluginUiEvent)> = None;
            let (aot_selects, pill_items) = if state.config.experimental_aot_plugins {
                partition_aot_composer_items(
                    state
                        .aot_plugins
                        .loaded_outputs()
                        .filter(|(pid, _)| state.lists_compiled(pid)),
                )
            } else {
                (Vec::new(), Vec::new())
            };
            for (pid, item) in pill_items {
                if let Some(ev) = crate::plugin_aot::show_composer_item(&mut pills, &p, &item) {
                    aot_event = Some((pid, ev));
                }
            }
            if let Some(action) = show_cpu_pill(&mut pills, state, &p, &agent_id) {
                pill_action = Some(action);
            }
            let height = pills.min_rect().height();
            if height > 0.0 {
                ui.add_space(height + 6.0);
            }
            queue::show_queue(ui, state, &p);
            if let Some(preview) = &alias_preview {
                show_alias_preview(ui, &p, preview);
            }
            show_dictation_strip(ui, state, &p, None, true);
            let (broadcast_count, action) = show_broadcast_bar(ui, state, &p);
            broadcast_action = action;
            let base_frame = if broadcast_count > 1 {
                let mut f = composer_frame(&p, is_focused, pad_v);
                f.stroke = Stroke::new(1.0, p.accent_bright.gamma_multiply(if is_focused { 0.85 } else { 0.55 }));
                f
            } else {
                composer_frame(&p, is_focused, pad_v)
            };
            let mut text_field = Rect::NOTHING;
            let frame = base_frame
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let keys = composer_text_well(ui, &p, |ui| {
                        show_attachments(ui, &mut state.pasted_images, &p, composer_id);
                        show_text(ui, state, &p, composer_id, is_focused, &agent_id, &live_cwd, broadcast_count)
                    });
                    trigger_send = trigger_send.or(keys);
                    text_field = ui.min_rect();
                    crate::e2e::record_rect("composer_input", text_field);
                    let local_command = state.composer_text.trim_start().starts_with('!');
                    if local_command {
                        ui.colored_label(p.foreground_muted, egui::RichText::new(
                            "Local shell command · runs without sending to model",
                        ).small());
                    }
                    ui.add_space(8.0);

                    let bar = super::toolbar_row(ui);
                    let cy = bar.center().y;
                    attach_button(ui, state, &p, bar, composer_id);

                    let can_send =
                        !state.composer_text.trim().is_empty() || !state.pasted_images.is_empty();
                    let disc_at = Pos2::new(bar.right() - DISC * 0.5, cy);
                    crate::e2e::record_rect(
                        "composer_send",
                        egui::Rect::from_center_size(disc_at, Vec2::splat(DISC)),
                    );
                    if is_running && !can_send && broadcast_count <= 1 {
                        trigger_cancel = stop_disc(ui, &p, disc_at, composer_id);
                    } else {
                        let keys = state.config.send_shortcut.label();
                        let (icon, label) = if local_command {
                            (Icon::SquareTerminal, "Run local command".to_owned())
                        } else if state.broadcast.active && broadcast_count > 1 {
                            (Icon::ArrowUp, format!("Send to {}", plural(broadcast_count, "tab")))
                        } else {
                            match (&target_provider_label, is_running && can_send) {
                                (Some(target), _) if queue_switch => (Icon::Clock, format!("Queue switch to {target}")),
                                (Some(target), _) => (Icon::ArrowUp, format!("Send and switch to {target}")),
                                (None, true) => {
                                    let (icon, label) = match state.config.send_behavior {
                                        SendBehavior::Steer => (Icon::ArrowRight, "Send into the current turn"),
                                        SendBehavior::Queue => (Icon::Clock, "Send after the current turn"),
                                        SendBehavior::Interrupt => (Icon::Zap, "Interrupt and send now"),
                                    };
                                    (icon, label.to_owned())
                                }
                                (None, false) => (Icon::ArrowUp, "Send".to_owned()),
                            }
                        };
                        if send_action_disc(ui, &p, disc_at, composer_id, (icon, &label), keys, can_send) {
                            clicked_send = true;
                            trigger_send = Some(state.config.send_behavior);
                        }
                    }

                    let mic_at = Pos2::new(bar.right() - DISC - 4.0 - DISC * 0.5, cy);
                    if crate::dictation::CAPTURE_AVAILABLE && dictation_disc(ui, state, &p, mic_at, composer_id) {
                        let ctx = ui.ctx().clone();
                        state.toggle_dictation(&ctx);
                    }

                    let controls_start = bar.right() - if crate::dictation::CAPTURE_AVAILABLE { 2.0 * DISC } else { DISC };
                    let bc_width = show_broadcast_picker(
                        ui,
                        state,
                        &p,
                        controls_start - 10.0,
                        cy,
                        composer_id,
                        broadcast_count,
                        &mut broadcast_action,
                    );

                    let freeze_width = super::freeze::show(
                        ui, state, &agent_id, composer_id, Pos2::new(controls_start - bc_width - 14.0, cy),
                    );
                    let mut toolbar = super::settings_toolbar(
                        ui, bar, controls_start - bc_width - freeze_width,
                    );
                    let entry = state.providers.iter().find(|e| e.provider == provider);
                    let staged_cloud_account = staged_switch
                        .as_ref()
                        .filter(|sw| is_cloud_provider(&sw.provider))
                        .and_then(|sw| sw.provider_options.get("account"))
                        .and_then(serde_json::Value::as_str)
                        .filter(|id| *id != "auto");
                    let account_id = if is_staged {
                        staged_cloud_account
                    } else {
                        agent_route.as_ref().map(|r| r.account_id.as_str())
                    };
                    let accounts: Vec<&SubscriptionAccount> = route_family
                        .as_ref()
                        .map(|family| {
                            state
                                .subscriptions
                                .accounts
                                .iter()
                                .filter(|a| {
                                    a.family == *family
                                        && (!state.subscriptions.hide_cli_logins
                                            || a.kind != "main"
                                            || !a.paused()
                                            || account_id == Some(a.id.as_str()))
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    let daybreak = (!is_staged && provider == "codex")
                        .then(|| state.chat_daybreak(&agent_id))
                        .flatten();
                    let microvm = super::microvm::chip(state);
                    let model_slot = crate::plugin_slots::items(&state.config, &state.aot_plugins, crate::plugin_slots::Slot::ModelSelector);
                    let microvm_button = show_agent_settings(
                        &mut toolbar,
                        &p,
                        &AgentSettings {
                            provider: &provider,
                            live_provider: &live_provider,
                            providers: &state.providers,
                            can_switch,
                            staged: is_staged,
                            entry,
                            model: current_model.as_deref(),
                            thinking: current_thinking.as_deref(),
                            modes: &modes,
                            mode: current_mode.as_deref(),
                            option_controls: &option_controls,
                            option_values: &option_values,
                            accounts: &accounts,
                            account: account_id,
                            subscriptions: &state.subscriptions,
                            route: agent_route.as_ref(),
                            refreshing_usage: state.subscriptions_refreshing,
                            show_all_limits: state.config.show_all_usage_limits,
                            session_metrics: state.agents.get(&agent_id).map_or(&[], |agent| {
                                agent.snapshot.session_metrics.as_slice()
                            }),
                            follows_default: if is_staged {
                                staged_cloud_account.is_none()
                            } else {
                                agent_route.as_ref().is_none_or(|r| !r.pinned)
                            },
                            daybreak,
                            model_slot: &model_slot,
                            aot_selects: &aot_selects,
                            microvm,
                        },
                        state.supports_profiles().then_some((&*state, &mut picked_profile)),
                        &mut new_provider,
                        &mut new_model,
                        &mut new_thinking,
                        &mut new_mode,
                        &mut new_option,
                        &mut new_sub_account,
                        &mut toggle_daybreak,
                        &mut refresh_usage,
                        &mut aot_event,
                    );
                    super::microvm::menu(&mut toolbar, state, microvm_button);
                });
            let status = state.agent_status(&agent_id);
            let edge = frame.response.rect;
            if let Some(g) = p.glass {
                crate::ui::glass::paint_glass_overlay_chrome(
                    ui.painter(),
                    edge,
                    f32::from(box_radius(&p)),
                    g,
                    if is_focused { 1.0 } else { 0.72 },
                );
            }
            // Only the text field has an edge in NeXTSTEP.
            let lit = if p.nextstep { text_field } else { edge };
            composer_light::show(ui, &p, &agent_id, status, lit, box_radius(&p), state.anim_time());
            handle_session_drop(&frame.response, ui, state, &agent_id);
            if let Some((pid, ev)) = aot_event {
                let ctx = ui.ctx().clone();
                state.dispatch_aot_event(&pid, &ev, &ctx);
            }
            if is_focused {
                let completions = Completions { agent_id: Some(&agent_id), cwd: Some(&live_cwd) };
                let at = frame.response.rect;
                if completions.show(ui, &p, state, composer_id, at, |s| &mut s.composer_text) {
                    state.focus_composer = true;
                }
            }
        },
    );
    space_below_composer(ui, state);

    match pill_action {
        Some(PillAction::Steps(level)) => {
            state.config.timeline_tasks.agent_steps = level;
            state.config.save();
        }
        Some(PillAction::Resources) => state.open_view(crate::state::ActiveView::Processes),
        Some(PillAction::Budgets) => {
            crate::ui::settings::open_budgets_section();
            state.open_view(crate::state::ActiveView::Settings);
        }
        Some(PillAction::Changes) => {
            state.focus_mode = false;
            state.show_right_explorer = true;
            state.explorer.active_tab = ExplorerTab::Changes;
            state.set_diff_scope(DiffScope::All);
            state.sync_explorer_for_selected();
        }
        Some(PillAction::Sortie) => state.open_sortie_explorer(),
        Some(PillAction::Cua) => state.open_cua_explorer(),
        Some(PillAction::OpenCuaTab) => state.open_cua_tab(),
        Some(PillAction::SplitCua(axis)) => {
            let content = PaneContent::cua(state.selected_workspace_id.clone());
            state.split_content_tab(content, axis);
        }
        Some(PillAction::MoveCuaToPane(pane_id)) => {
            let content = PaneContent::cua(state.selected_workspace_id.clone());
            state.set_split_pane_content(pane_id, content);
        }
        Some(PillAction::ShowOnlyCua) => {
            let content = PaneContent::cua(state.selected_workspace_id.clone());
            state.unsplit_to_content(Some(content));
        }
        Some(PillAction::CloseCuaPane(pane_id)) => state.close_split_pane(pane_id),
        Some(PillAction::ListBackgroundWork) => state.list_background_work(&agent_id),
        Some(PillAction::StopBackgroundWork(item)) => state.stop_background_work(&agent_id, &item),
        Some(PillAction::JumpToForegroundTool(row_id)) => {
            state.jump_to_timeline_row(&agent_id, row_id);
        }
        Some(PillAction::OpenForegroundProcesses) => state.open_processes_explorer(),
        Some(PillAction::RefreshSchedules) => state.refresh_schedules(),
        Some(PillAction::PauseHeartbeat(id)) => state.pause_schedule(id),
        Some(PillAction::ResumeHeartbeat(id)) => state.resume_schedule(id),
        Some(PillAction::RunHeartbeatNow(id)) => state.run_schedule_once(id),
        Some(PillAction::DeleteHeartbeat(id)) => state.delete_schedule(id),
        Some(PillAction::OpenSchedules(id)) => {
            schedules::focus_agent_heartbeats(state, &id);
            state.open_view(crate::state::ActiveView::Schedules);
        }
        Some(PillAction::OpenIsolationInspector) => {
            crate::ui::activity_inspector::open_isolation(ui.ctx(), state, None, &agent_id);
        }
        None => {}
    }
    match broadcast_action {
        Some(BroadcastAction::Toggle(id)) => state.toggle_broadcast_target(&id),
        Some(BroadcastAction::FocusTab(id)) => state.select_agent(id),
        Some(BroadcastAction::Remove(id)) => state.broadcast.remove_target(&id),
        Some(BroadcastAction::AllOpenTabs) => state.broadcast_to_open_tabs(),
        Some(BroadcastAction::AllSplitPanes) => state.broadcast_to_split_panes(),
        Some(BroadcastAction::Group(gid)) => state.broadcast_to_group(&gid),
        Some(BroadcastAction::SplitTargets(preset)) => {
            let targets = state.broadcast_valid_targets();
            state.apply_split_preset(targets, preset);
        }
        Some(BroadcastAction::StopRunning) => {
            let running_ids: Vec<String> = state
                .broadcast_valid_targets()
                .into_iter()
                .filter(|id| state.agents.get(id).is_some_and(|a| a.snapshot.is_running()))
                .collect();
            let count = running_ids.len();
            for id in running_ids {
                state.stop_agent(id);
            }
            if count > 0 {
                state.show_toast(Toast::working(format!("Stopping {}", plural(count, "agent"))));
            }
        }
        Some(BroadcastAction::Clear) => state.clear_broadcast(),
        None => {}
    }
    let dictation_other = state.space_dictation_targets_other_composer();
    if trigger_send.is_some() && state.dictation.is_recording() {
        state.finish_dictation(ui.ctx());
    } else if let Some(behavior) = trigger_send
        && (!state.has_space_transcript() || dictation_other)
    {
        if state.dictation.is_transcribing() && !dictation_other {
            if clicked_send {
                state.cancel_dictation(ui.ctx());
                state.submit_chat_composer(ui.ctx(), behavior);
            } else if !state.composer_text.trim().is_empty() || !state.pasted_images.is_empty() {
                state.show_toast(
                    Toast::note("Waiting for transcription")
                        .detail("Press Esc to cancel, or click Send to send now"),
                );
            }
        } else {
            let has_text = !state.composer_text.trim().is_empty() && !state.composer_text.trim_start().starts_with(['/', '!']);
            state.submit_chat_composer(ui.ctx(), behavior);
            if advance && has_text && state.composer_text.is_empty() {
                crate::ui::sidebar::next_attention(state);
            }
        }
    }
    match link {
        Some(Link::Open(id)) => state.select_agent(id),
        Some(Link::Detach(id)) => state.detach_confirm_agent = Some(id),
        Some(Link::Archive(id)) => state.ask_to_archive_agent(id),
        Some(Link::ArchiveFinished(id)) => state.archive_finished_subagents(&id),
        Some(Link::OpenProvider { parent_id, id }) => {
            state.open_provider_subagent(parent_id, id);
        }
        Some(Link::ArchiveProvider { parent_id, id }) => {
            state.archive_provider_subagent(parent_id, id);
        }
        None => {}
    }
    if trigger_cancel {
        state.stop_agent(agent_id.clone());
    }
    match staged_action {
        Some(StagedSwitchAction::Cancel) => state.clear_staged_provider_switch(&agent_id),
        Some(StagedSwitchAction::SwitchNow) => state.switch_provider_now(&agent_id),
        None => {}
    }
    match picked_profile {
        Some(super::profiles::Pick::Profile(id)) => state.apply_agent_profile(&agent_id, &id),
        Some(super::profiles::Pick::Manage) => super::profiles::manage(state),
        _ => {}
    }
    if let Some(provider_id) = new_provider {
        state.stage_provider_switch(&agent_id, provider_id);
    }
    let mut staged_controls_input_changed = false;
    if let Some(model_id) = new_model {
        if let Some(sw) = state.staged_switches.get_mut(&agent_id) {
            sw.thinking_option_id = starting_thinking(&state.config, &state.providers, &sw.provider, model_id.as_deref());
            sw.model = model_id.clone();
            let provider = sw.provider.clone();
            state.remember_pick(&provider, LastPick::Model(model_id));
            staged_controls_input_changed = true;
        } else {
            state.request_set_model(&agent_id, model_id, true);
        }
    }
    if let Some(mode_id) = new_mode {
        if let Some(sw) = state.staged_switches.get_mut(&agent_id) {
            sw.mode_id = Some(mode_id.clone());
            let provider = sw.provider.clone();
            state.remember_pick(&provider, LastPick::Mode(mode_id));
            staged_controls_input_changed = true;
        } else {
            state.request_set_mode(&agent_id, mode_id, true);
        }
    }
    if let Some(thinking_option_id) = new_thinking {
        if let Some(sw) = state.staged_switches.get_mut(&agent_id) {
            sw.thinking_option_id = thinking_option_id.clone();
            let provider = sw.provider.clone();
            state.remember_pick(&provider, LastPick::Thinking(thinking_option_id));
            staged_controls_input_changed = true;
        } else {
            state.request_set_thinking(&agent_id, thinking_option_id, true);
        }
    }
    if staged_controls_input_changed {
        state.reconcile_staged_switch_options_if_cached(&agent_id, &option_controls);
        if let Some(key) = state.staged_switch_controls_key(&agent_id)
            && let Some(opts) = state.staged_switches.get(&agent_id).map(|s| s.provider_options.clone())
        {
            state.ensure_provider_controls_loaded(key, &opts);
        }
        state.changes.pane(crate::pane::Pane::Composer);
    }
    if let Some((key, label, value)) = new_option {
        if let Some(sw) = state.staged_switches.get_mut(&agent_id) {
            if value.is_null() {
                sw.provider_options.remove(&key);
            } else {
                sw.provider_options.insert(key.clone(), value.clone());
            }
            let provider = sw.provider.clone();
            state.remember_pick(&provider, LastPick::Option(key, value));
            state.changes.pane(crate::pane::Pane::Composer);
        } else {
            state.request_set_option(&agent_id, key, label, value, true);
        }
    }
    match &new_sub_account {
        Some(AccountPick::Manage) => state.open_view(crate::state::ActiveView::Subscriptions),
        Some(AccountPick::Redeem(id)) => {
            if let Some(a) = state.subscriptions.accounts.iter().find(|a| &a.id == id).cloned() {
                state.open_account_dialog(crate::accounts::AccountTask::Redeem, a.family.clone(), Some(&a));
                if let Some(dialog) = &mut state.account_dialog {
                    dialog.form.agent = Some(agent_id.clone());
                }
            }
        }
        Some(AccountPick::Fork(destination)) => state.open_account_form(
            crate::accounts::AccountTask::Edit(crate::accounts::Editor::Fork),
            provider.clone(),
            None,
            json!({"agentId":agent_id,"destination":destination}),
        ),
        _ => {}
    }
    if let Some(AccountPick::Switch(account_id, allow_limited)) = new_sub_account {
        if let Some(sw) = state
            .staged_switches
            .get_mut(&agent_id)
            .filter(|sw| is_cloud_provider(&sw.provider))
        {
            match account_id {
                Some(id) => {
                    sw.provider_options.insert("account".into(), json!(id));
                }
                None => {
                    sw.provider_options.remove("account");
                }
            }
        } else {
            state.switch_account(&agent_id, account_id, allow_limited, false);
        }
    }
    if refresh_usage {
        state.refresh_subscriptions_usage();
        ui.ctx().request_repaint();
    }
    if let Some(value) = toggle_daybreak {
        state.set_daybreak(&agent_id, Some(value), false);
    }
}
