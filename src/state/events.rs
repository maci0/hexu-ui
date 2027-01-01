#[cfg(test)]
mod tests;

use super::agents::{
    CachedProviderControls, note_quota_stop, note_status, timeline_ended_with_quota_stop,
    timeline_item_clears_quota_stop, timeline_item_quota_stop_at,
};
use super::index::waiting_background_work;
use super::plugins::SUBSCRIPTIONS_INTERVAL;
use super::tabs::MAX_CLOSED_TABS;
use super::{
    ActiveView, AgentEntry, AgentTimeline, AppState, ConnectionState, ExplorerTab, OnAgents,
    PendingPermissionResponse, RTT_HISTORY, RemoteImageState, RemoteResourcesState,
    TimelineRowKind,
};
use crate::client::{ArchiveTarget, DaemonEvent, TerminalSlot, UiCommand, shown_address};
use crate::compaction;
use crate::diff_cache::with_explorer_state;
use crate::display::plural;
use crate::protocol::{HostStatus, ParsedDiffFile, TimelineItem, reconcile_provider_options};
use crate::tabs_layout::PaneContent;
use crate::toast::Toast;
use crate::ui::explorer;
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use crate::time::{Duration, Instant};

fn observed_skill_read(item: &TimelineItem) -> Option<(&std::path::Path, &str, Option<usize>)> {
    let TimelineItem::ToolCall {
        status,
        error: None,
        detail: Some(detail),
        call_id,
        ..
    } = item
    else {
        return None;
    };
    if status != "completed" {
        return None;
    }
    let path = match detail.kind.as_str() {
        "read" => detail.file_path.as_deref().or(detail.path.as_deref())?,
        "shell" if detail.exit_code == Some(0) => {
            let mut words = detail.command.as_deref()?.split_whitespace();
            let path = match (words.next()?, words.next()?) {
                ("cat" | "head", path) if path != "--" => path,
                ("cat" | "head", "--") => words.next()?,
                ("sed", "-n") => {
                    let range = words.next()?.trim_matches(['\'', '"']).strip_suffix('p')?;
                    if range.is_empty()
                        || !range.bytes().all(|ch| ch.is_ascii_digit() || ch == b',')
                    {
                        return None;
                    }
                    words.next()?
                }
                _ => return None,
            };
            if words.next().is_some() {
                return None;
            }
            path.trim_matches(['\'', '"'])
        }
        _ => return None,
    };
    let output_bytes = [&detail.output, &detail.content, &detail.result, &detail.text]
        .into_iter()
        .find_map(|output| output.as_ref().map(String::len));
    Some((std::path::Path::new(path), call_id, output_bytes))
}

impl AppState {
    fn receive_daemon_config(&mut self, config: crate::protocol::DaemonConfig) {
        self.confirmed_daemon_config = Some(config.clone());
        if self.pending_daemon_config_saves == 0 {
            self.daemon_config = Some(config);
        } else if let Some(visible) = &mut self.daemon_config {
            // Keep the list current while unrelated settings have optimistic edits.
            visible.agent_profiles = config.agent_profiles;
        }
        self.profile_revision += 1;
        if self.voice_models.loaded && !self.voice_models.loading {
            self.voice_models.loading = true;
            self.voice_models.last_poll = Some(Instant::now());
            self.send_cmd(UiCommand::ListLocalSpeechModels);
        }
    }

    /// Drains daemon events within a time budget, so that bursts of streaming tokens never delay
    /// typing, clicks or scrolling.
    pub fn drain_daemon_events(&mut self, ctx: &egui::Context) -> bool {
        // A test on a busy machine must not depend on the time that passes.
        const BUDGET: Duration = if cfg!(test) { Duration::MAX } else { Duration::from_micros(1500) };
        self.drain_daemon_events_budgeted(ctx, BUDGET, 64)
    }

    /// Processes queued daemon events up to `max_budget` or `max_events`, checking the elapsed time
    /// after each one.
    pub fn drain_daemon_events_budgeted(
        &mut self,
        ctx: &egui::Context,
        max_budget: Duration,
        max_events: usize,
    ) -> bool {
        let mut had_local = self.poll_local_diff_events(ctx);
        if self.gallery.poll(ctx) {
            self.changes.pane(crate::pane::Pane::Conversation);
        }
        if had_local {
            self.changes.everything();
        }
        if self.poll_git_ignore_events(ctx) {
            self.changes.pane(crate::pane::Pane::Explorer);
            had_local = true;
        }
        had_local |= self.poll_microvm_install(ctx);
        had_local |= self.poll_port_forward_events(ctx);
        had_local |= self.poll_timeline_cache(ctx, max_budget);
        self.compacting.learn();
        #[cfg(any(target_os = "ios", target_os = "android"))]
        let first = crate::mobile::accept_candidate(self, ctx);
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        let first: Option<DaemonEvent> = None;
        let Some(rx) = self.client.as_ref().map(|c| c.event_rx.clone()) else {
            return had_local;
        };
        let Some(first) = first.or_else(|| rx.try_recv().ok()) else {
            return self.poll_manager_bundle() || had_local;
        };
        let pending_manager = self.manager.bundle.is_some();
        had_local = true;
        let _ = had_local;
        self.expire_yolo_mode(jiff::Timestamp::now().as_second());
        let budget_start = Instant::now();
        let mut plugins_dirty = false;
        let (mut agents_dirty, mut workspaces_dirty, mut listed, mut warm) =
            (false, false, false, false);
        let budgets_enabled = self.config.budgets.enabled();
        let mut budget_updates = HashSet::new();
        let mut budget_snapshot = false;
        let mut restored = false;
        let mut workspaces_listed = false;
        let mut processed = 0usize;
        let mut batch_iter: std::vec::IntoIter<DaemonEvent> = Vec::new().into_iter();
        let mut next = Some(first);
        while let Some(ev) = next.take() {
            if let DaemonEvent::Batch(items) = ev {
                batch_iter = items.into_iter();
                next = batch_iter.next().or_else(|| rx.try_recv().ok());
                continue;
            }
            if let Some(url) = &self.moving_to {
                if !matches!(&ev, DaemonEvent::Connecting { url: now } if *now == shown_address(url)) {
                    next = batch_iter.next().or_else(|| rx.try_recv().ok());
                    continue;
                }
                self.moving_to = None;
            }
            processed += 1;
            let updated = match &ev {
                DaemonEvent::HostPresenceUpdated(_) => {
                    self.changes.pane(crate::pane::Pane::Sidebar);
                    None
                }
                DaemonEvent::AgentDelta(delta) => Some(delta.id.clone()),
                DaemonEvent::AgentFastDelta(delta) => Some(delta.id.to_string()),
                DaemonEvent::AgentUpsert(snap, _) => Some(snap.id.clone()),
                DaemonEvent::WorkspaceFastDelta(delta) if self.only_lists(&delta.id) => {
                    self.changes.listed(&delta.id, None);
                    None
                }
                // These handlers invalidate the consumers after checking the reply.
                DaemonEvent::FileContentLoaded { .. }
                | DaemonEvent::ExplorerPrefetched { .. }
                | DaemonEvent::UploadedImageLoaded { .. }
                | DaemonEvent::SchedulesListed(_) => None,
                // No panel shows the graph or a terminal.
                DaemonEvent::TimelineStreamItem { .. }
                | DaemonEvent::TurnEnded { .. }
                | DaemonEvent::PrefetchedFilesRoot { .. }
                | DaemonEvent::BoardPrefetched { .. }
                | DaemonEvent::Rtt(_)
                | DaemonEvent::HistoryRead { .. }
                | DaemonEvent::ArchivedAgentsListed { .. }
                | DaemonEvent::TerminalFrame { .. }
                | DaemonEvent::TerminalResumed { .. } => None,
                DaemonEvent::TimelineLoaded { agent_id, .. } | DaemonEvent::TimelineFailed { agent_id, .. } => {
                    if self.sidebar_prefetch.history_answered(agent_id) {
                        self.changes.pane(crate::pane::Pane::Sidebar);
                    }
                    self.note_history(agent_id);
                    None
                }
                _ => {
                    self.changes.everything();
                    None
                }
            }
            .map(|id| (self.agents.get(&id).cloned(), id));
            match ev {
                DaemonEvent::Batch(_) => {}
                DaemonEvent::DiffChunk { path, hunks, done } => {
                    let (parsed_hunks, is_binary) = match std::str::from_utf8(&hunks) {
                        Ok(text) if !text.is_empty() => crate::local_diff::parse_unified_patch(text),
                        _ => (Vec::new(), false),
                    };
                    let mut additions = 0u32;
                    let mut deletions = 0u32;
                    for hunk in &parsed_hunks {
                        for line in &hunk.lines {
                            match line.kind.as_ref() {
                                "add" => additions = additions.saturating_add(1),
                                "remove" => deletions = deletions.saturating_add(1),
                                _ => {}
                            }
                        }
                    }
                    self.explorer.daemon_diff_answered = true;
                    if let Some(&idx) = self.explorer.diff_index.get(&path)
                        && let Some(file) = self.explorer.diff_files.get_mut(idx)
                    {
                        if !parsed_hunks.is_empty() {
                            file.hunks.extend(parsed_hunks);
                            file.additions = file.additions.saturating_add(additions);
                            file.deletions = file.deletions.saturating_add(deletions);
                        }
                        if is_binary {
                            file.is_binary = true;
                        }
                        if done && file.is_loading() {
                            file.status = None;
                        }
                    } else {
                        let idx = self.explorer.diff_files.len();
                        self.explorer.diff_index.insert(path.clone(), idx);
                        self.explorer.diff_files.push(ParsedDiffFile {
                            path,
                            old_path: None,
                            status: (!done).then(|| ParsedDiffFile::LOADING.to_owned()),
                            is_new: false,
                            is_deleted: false,
                            additions,
                            deletions,
                            is_binary,
                            hunks: parsed_hunks,
                        });
                    }
                    if done {
                        self.explorer.diff_loaded = true;
                    }
                    self.explorer.diff_version = self.explorer.diff_version.wrapping_add(1);
                }
                DaemonEvent::Connecting { url } => {
                    self.mcp_settings = Default::default();
                    // A retry keeps the reason of the last failure on screen.
                    self.reconnecting = matches!(self.connection, ConnectionState::Disconnected(_));
                    if !self.reconnecting {
                        self.connection = ConnectionState::Connecting(url);
                    }
                    #[cfg(any(target_os = "ios", target_os = "android"))]
                    crate::mobile::connection_signal(self, hexu_endpoint_api::ConnectionSignal::Connecting);
                }
                DaemonEvent::HostPresenceUpdated(hosts) => {
                    let before = std::mem::take(&mut self.host_presence);
                    if self.features().connected_hosts {
                        for host in hosts {
                            if let Some(id) = host.server_id
                                && host.status != HostStatus::Unknown
                            {
                                // Prefer any online registration, then any connection in progress.
                                let status = self.host_presence.entry(id).or_insert(host.status);
                                *status = (*status).max(host.status);
                            }
                        }
                        // The daemon keeps retrying a host that is offline. It stays offline here
                        // until a retry gets through.
                        for (id, status) in &mut self.host_presence {
                            if *status == HostStatus::Connecting && before.get(id) == Some(&HostStatus::Offline) {
                                *status = HostStatus::Offline;
                            }
                        }
                    }
                }
                DaemonEvent::SteerQueue(reply) => self.steer_queue.accept(reply),
                DaemonEvent::Connected(info) => {
                    self.steer_queue = Default::default();
                    self.mcp_settings = Default::default();
                    self.reconnecting = false;
                    self.host_presence.clear();
                    self.pairing.disconnected();
                    self.remote_devices.reset();
                    self.abort_dictation_on_connection_change(Some(ctx), None);
                    if self.last_connected_hostname.is_some() {
                        self.processes.recover_qos(ctx);
                    }
                    self.command_center.conversation_search.reset_connection();
                    let host_changed = self.last_connected_hostname.as_deref() != Some(info.hostname.as_str());
                    if host_changed {
                        self.new_workspace.fork_context = None;
                        self.pending_turn_fork = None;
                        self.pending_previous_turn = None;
                        self.cua.tab_dismissed = false;
                        self.cua.tailremote_hint_dismissed = false;
                        self.close_cua_tailremote_tab();
                    }
                    if host_changed || self.remote_resources.server_id != info.server_id {
                        self.remote_resources = RemoteResourcesState {
                            hostname: Some(info.hostname.clone()),
                            server_id: info.server_id.clone(),
                            ..Default::default()
                        };
                        self.clear_resource_samples();
                    } else {
                        self.remote_resources.in_flight = false;
                    }
                    self.plugins_listed = false;
                    self.manager.reset_bundle();
                    // Remote process snapshots have no dedicated capability flag.
                    self.remote_resources.unsupported = (!info.is_hexu_daemon())
                        .then(|| super::resources::STANDARD_RESOURCES.into());
                    self.pending_relay_fallback = None;
                    self.last_connected_hostname = Some(info.hostname.clone());
                    let connected_server_id = (!info.server_id.is_empty()).then(|| info.server_id.clone());
                    self.question_queue.reset();
                    if crate::ui::settings::connect::adopt_identity(&mut self.config, &self.daemon_url, &info) {
                        self.config.save();
                    }
                    self.connection = ConnectionState::Connected(info);
                    self.sync_port_forward_connection();
                    if self.config.clipboard_sync.enabled && !self.clipboard_sync.paused {
                        self.sync_clipboard_subscription();
                    }
                    self.changes.pane(crate::pane::Pane::Sidebar);
                    // The daemon ended them with the connection before.
                    self.aot_subs.clear();
                    self.aot_subs_lost.clear();
                    self.sync_timeline_cache_daemon(connected_server_id);
                    self.add_project.folders.reconnected();
                    self.add_project.repos.reconnected();
                    self.new_workspace.branches.reconnected();
                    // Those on screen are asked for again.
                    self.remote_images.retain(|_, image| matches!(image, RemoteImageState::Loaded(..)));
                    // Nothing says what the open conversations missed.
                    for tl in self.timelines.values_mut() {
                        tl.disconnected();
                    }
                    for tl in self.provider_subagent_timelines.values_mut() {
                        tl.disconnected();
                    }
                    self.provider_subagent_listed.clear();
                    self.provider_subagent_rate_limit_checked.clear();
                    self.provider_controls_in_flight.clear();
                    self.fetched_agent_controls.clear();
                    self.subscribe_timelines();
                    let mut fetched = Vec::new();
                    if let Some(id) = self.selected_agent_id.clone() {
                        self.fetch_timeline(&id);
                        self.ensure_provider_subagents_listed(&id);
                        self.ensure_agent_controls_loaded(&id);
                        fetched.push(id);
                    }
                    for id in self.split_visible_agents() {
                        if !fetched.iter().any(|seen| seen == &id) {
                            self.fetch_timeline(&id);
                            fetched.push(id);
                        }
                    }
                    if let Some((parent_id, sub_id)) = self.viewing_provider_subagent.clone() {
                        self.fetch_provider_subagent_timeline(&parent_id, &sub_id);
                    }
                    self.queue.agent_id.clear();
                    self.follow_queue();
                    // In-flight requests are lost on disconnect.
                    self.checkout_status_requested.clear();
                    // What was on its way when the connection dropped is lost.
                    if self.show_right_explorer {
                        self.refresh_explorer_for_selected();
                    }
                    #[cfg(any(target_os = "ios", target_os = "android"))]
                    crate::mobile::connection_signal(self, hexu_endpoint_api::ConnectionSignal::Authenticated);
                }
                DaemonEvent::Answered { ask, output } => self.take_answer(ask, output),
                DaemonEvent::QueueUpdate(update) => self.update_queue(&update),
                DaemonEvent::BackgroundWork { agent_id, items } => {
                    self.take_background_work(agent_id, items);
                }
                DaemonEvent::AttentionRequired { agent_id, reason, body } => {
                    if self.pinned_manager_agent() != Some(agent_id.as_str()) {
                        self.alert(agent_id, reason, body);
                    }
                }
                DaemonEvent::FilesPicked(Ok(paths)) => self.handle_dropped_paths(&paths),
                DaemonEvent::FilesPicked(Err(reason)) => {
                    log::warn!("no file dialog: {reason}");
                    self.show_toast(Toast::warning("This desktop has no file dialog").detail("Drop files here instead"));
                }
                DaemonEvent::BoardAvatarPicked(Ok(Some(png_base64))) => {
                    self.config.owner_avatar = crate::config::OwnerAvatarConfig::Image { png_base64 };
                    self.config.save();
                    self.board.owner_avatar_rev = self.board.owner_avatar_rev.wrapping_add(1);
                    self.board.avatar_error = None;
                    self.changes.pane(crate::pane::Pane::Explorer);
                }
                DaemonEvent::BoardAvatarPicked(Ok(None)) => {}
                DaemonEvent::BoardAvatarPicked(Err(reason)) => {
                    self.board.avatar_error = Some(reason);
                    self.changes.pane(crate::pane::Pane::Explorer);
                }
                DaemonEvent::AlertOpened { target, token } => self.open_alert(target, token, ctx),
                DaemonEvent::Disconnected { reason } => {
                    self.pending_previous_turn = None;
                    self.steer_queue = Default::default();
                    self.mcp_settings = Default::default();
                    self.pairing.disconnected();
                    self.remote_devices.reset();
                    self.daemon_status = None;
                    let was_connecting = matches!(self.connection, ConnectionState::Connecting(_));
                    if was_connecting
                        && let Some((relay_url, relay_pw)) = self.pending_relay_fallback.take()
                    {
                        self.show_toast(Toast::working("No direct connection, trying the relay"));
                        self.connect_to_inner(relay_url, relay_pw);
                        continue;
                    }
                    self.arena.disconnected();
                    self.spydr.disconnected();
                    self.bug_reports.disconnected();
                    self.reconnecting = false;
                    self.host_presence.clear();
                    self.question_queue.reset();
                    self.connection = ConnectionState::Disconnected(reason);
                    self.sync_port_forward_connection();
                    self.sortie_running = None;
                    self.alias_not_saved("the connection dropped. Check the list once it is back.");
                    self.terminal_dock.observing = None;
                    self.terminal_dock.ready = false;
                    self.terminal_dock.reconnecting = self.terminal_dock.shown.is_some();
                    for dock in self.split_terminal_docks.values_mut() {
                        dock.observing = None;
                        dock.ready = false;
                        dock.reconnecting = dock.shown.is_some();
                    }
                    self.pending_terminal_pane = None;
                    if std::mem::take(&mut self.terminal_tabs.creating) {
                        self.terminal_tabs.error =
                            Some("The connection dropped before the terminal started".into());
                    }
                    self.microvm_install_disconnected(ctx);
                    self.terminal_tabs.listed = false;
                    self.quick_terminal.disconnect();
                    self.yolo_approved.clear();
                    self.in_flight_switches.clear();
                    self.provider_controls_in_flight.clear();
                    self.fetched_agent_controls.clear();

                    self.cleanup.provider_failed += self.cleanup.provider_pending.len();
                    self.cleanup.provider_pending.clear();
                    self.cleanup.claude_scan_failed |= std::mem::take(&mut self.cleanup.scanning);
                    self.restore_purged("the connection dropped. Rescan to see whether they ended.");
                    self.remote_resources.in_flight = false;
                    self.voice_models.loading = false;
                    self.explorer.diff_subscribed = None;
                    self.explorer.file_tree.clear_loading();
                    self.explorer.drop_file_prefetch();
                    self.explorer.committed_diff_files.clear();
                    self.explorer.diff_resync_pending = false;
                    self.checkout_status_requested.clear();
                    self.reset_sidebar_prefetch();
                    if self.board.disconnect() {
                        self.show_toast(Toast::warning("Board update unconfirmed")
                            .detail("The connection dropped. Check the board before retrying."));
                    }
                    self.cua.disconnect();
                    self.schedule_compression_disconnected();
                    self.alias_compression_disconnected();
                    self.manager.disconnect();
                    self.abort_dictation_on_connection_change(Some(ctx), Some("The connection dropped"));
                    self.stop_resource_qos(ctx, "Daemon disconnected");
                    self.forget_requests();
                    self.graph.disconnected();
                    // The answer to these is lost.
                    if std::mem::take(&mut self.creating) {
                        self.new_workspace_sent_prompt = None;
                        self.finish_creating();
                        self.show_toast(Toast::failed("No agent started").detail("The connection dropped before the daemon answered"));
                    }
                    if std::mem::take(&mut self.subscriptions_refreshing) {
                        self.subscriptions_revision = self.subscriptions_revision.wrapping_add(1);
                        self.show_toast(Toast::failed("Could not refresh usage").detail("The connection dropped"));
                    }
                    self.accounts_disconnected();
                    if self.add_project.busy.take().is_some() {
                        let error = "The connection dropped before the daemon answered";
                        self.add_project.error = Some(error.to_owned());
                    }
                    if let Some((call, _)) = self.sortie_confirmation.take() {
                        self.answer_plugin("sortie".into(), call, Err("The daemon disconnected".into()));
                    }
                    for (plugin_id, call) in std::mem::take(&mut self.aot_calls) {
                        let error = "The connection dropped before the daemon answered";
                        self.answer_plugin(plugin_id, call, Err(error.to_owned()));
                    }
                    #[cfg(any(target_os = "ios", target_os = "android"))]
                    crate::mobile::connection_signal(self, hexu_endpoint_api::ConnectionSignal::Disconnected);
                }
                DaemonEvent::BoardPrefetched { workspace, feed } => {
                    if self.board.receive_prefetch(workspace, feed) {
                        self.changes.pane(crate::pane::Pane::Explorer);
                    }
                }
                DaemonEvent::BoardFeed { watch, result } => {
                    self.board.receive(watch, result);
                    if watch == self.board.watch() {
                        self.answer_manager_board();
                    }
                    self.changes.pane(crate::pane::Pane::Explorer);
                }
                DaemonEvent::CuaStatus { watch, result } => {
                    self.cua.receive(watch, result);
                    self.invalidate_cua_panes(true);
                }
                DaemonEvent::CuaPicture { call, result } => self.receive_cua_picture(call, result),
                DaemonEvent::CuaStreamFrame { generation } => {
                    self.receive_cua_stream_frame(ctx, generation);
                }
                DaemonEvent::CuaStreamStatus { generation, ready, shm, error, fallback } => {
                    self.receive_cua_stream_status(ctx, generation, ready, shm, error, fallback);
                }
                DaemonEvent::CuaWireAnswered { error } => {
                    let prev_error = self.cua.control.error.clone();
                    if let Some(command) = self.cua.wire_answered(error) {
                        self.send_cmd(command);
                    }
                    if self.cua.control.error != prev_error {
                        self.invalidate_cua_panes(false);
                    }
                }
                DaemonEvent::ManagerEvent { watch, result } => {
                    self.handle_manager_event(watch, result);
                }
                DaemonEvent::PluginCallAnswered {
                    plugin_id,
                    method,
                    call,
                    output,
                } => {
                    // First, because a plugin with a page of the app can have a compiled one as well.
                    if self.aot_calls.remove(&(plugin_id.clone(), call)) {
                        if let Ok(output) = &output {
                            self.handle_plugin_rpc_response(&plugin_id, &method, false, output.clone());
                        }
                        self.answer_plugin(plugin_id, call, output);
                    } else if self.manager_server_action(&plugin_id, call) {
                        self.answer_plugin_action(ctx, &plugin_id, call, output);
                    } else if crate::plugins::same_plugin_id(&plugin_id, crate::accounts::PLUGIN) && method == "subscriptions.accounts.import" {
                        let added = output.is_ok_and(|v| v["accountId"].as_str().is_some_and(|id| !id.is_empty()));
                        if let Some(wizard) = self.setup.as_mut() {
                            wizard.import_answered(call, added);
                        }
                        if matches!(self.connection, ConnectionState::Connected(_)) {
                            self.ask_accounts("subscriptions.state", json!({ "refreshUsage": false }));
                        }
                    } else if self.manager_surface_call(&plugin_id, call) {
                        self.answer_manager_surface(ctx, &method, call, output);
                    } else if plugin_id == crate::ui::composer::freeze::PLUGIN && self.freeze.pending(call) {
                        crate::ui::composer::freeze::answered(self, output);
                    } else if plugin_id == crate::board::PLUGIN && matches!(method.as_str(), "post" | "pin") {
                        self.answer_board_write(call, method == "pin", output);
                    } else if plugin_id == crate::cua::PLUGIN && method == "capture_preview" {
                        // Only failures come this way.
                        self.receive_cua_picture(call, output.and_then(crate::cua::read_picture));
                    } else if plugin_id == crate::cua::PLUGIN && method == "send_input" {
                        let error = self.cua.control.error.clone();
                        if let Some(command) = self.cua.input_answered(call, output) {
                            self.send_cmd(command);
                        }
                        if self.cua.control.error != error {
                            self.invalidate_cua_panes(false);
                        }
                    } else if plugin_id == crate::cua::PLUGIN {
                        self.cua.answered(&method, call, output);
                        self.invalidate_cua_panes(true);
                    } else if crate::plugins::same_plugin_id(&plugin_id, crate::manager::PLUGIN) {
                        self.handle_manager_call_answered(ctx, &method, call, output);
                    } else if crate::plugins::same_plugin_id(&plugin_id, crate::ui::visual_ask::model::PLUGIN_ID) {
                        crate::ui::visual_ask::handle_call_answered(self, &method, call, output);
                    } else if crate::plugins::canonical_plugin_id(&plugin_id) == "cleanup" && call == Self::CLEANUP_RELOAD {
                        if let Err(reason) = output {
                            self.cleanup.error =
                                Some(format!("The subagents ended, but their agent did not reload: {reason}"));
                        }
                    }
                }
                DaemonEvent::PluginSubscription { plugin_id, sub, news } => {
                    if plugin_id == crate::ui::composer::freeze::PLUGIN && self.freeze.watching(sub) {
                        crate::ui::composer::freeze::news(self, news);
                    } else if crate::plugins::same_plugin_id(&plugin_id, crate::manager::PLUGIN) && sub >= super::schedules::COMPRESSION_SUB_START {
                        self.schedule_compression_news(sub, news);
                    } else if crate::plugins::same_plugin_id(&plugin_id, crate::manager::PLUGIN)
                        && sub >= super::plugins::ALIAS_COMPRESSION_SUB_START
                    {
                        self.alias_compression_news(sub, news);
                    } else if crate::plugins::same_plugin_id(&plugin_id, crate::ui::visual_ask::model::PLUGIN_ID)
                        && self.visual_ask.is_watch_sub(sub)
                    {
                        crate::ui::visual_ask::handle_subscription_news(self, sub, news);
                    } else {
                        self.hear_for_plugin(plugin_id, sub, news);
                    }
                }
                DaemonEvent::Rtt(rtt) => {
                    self.rtt = Some(rtt);
                    self.changes.pane(crate::pane::Pane::Sidebar);
                    if self.rtt_history.len() >= RTT_HISTORY {
                        self.rtt_history.pop_front();
                    }
                    self.rtt_history.push_back(rtt);
                    // The plugin announces no account changes, so ask now and then.
                    if self.subscriptions_asked.is_none_or(|at| at.elapsed() >= SUBSCRIPTIONS_INTERVAL) {
                        self.refresh_subscriptions();
                    }
                }
                DaemonEvent::DaemonStatus(st) => {
                    if st.relay.as_ref().is_some_and(|relay| !relay.enabled) {
                        self.pairing.hide();
                    }
                    self.daemon_status = Some(st);
                    self.changes.pane(crate::pane::Pane::Conversation);
                }
                DaemonEvent::LanDiscoveryUpdated {
                    peers,
                    enabled,
                    self_fingerprint,
                } => {
                    self.lan.discovery_enabled = enabled;
                    if let Some(fp) = self_fingerprint {
                        self.lan.self_fingerprint = Some(fp);
                    }
                    self.lan.peers = peers;
                }
                DaemonEvent::LanPairingPendingUpdated(requests) => {
                    self.lan.incoming = requests;
                }
                DaemonEvent::LanPairingIncoming(request) => {
                    self.lan
                        .incoming
                        .retain(|item| item.pairing_id != request.pairing_id);
                    self.lan.incoming.push(request);
                }
                DaemonEvent::LanPairingResolved {
                    pairing_id,
                    outcome,
                    peer_label,
                } => {
                    self.lan
                        .incoming
                        .retain(|item| item.pairing_id != pairing_id);
                    if outcome == "paired" {
                        let who = peer_label.as_deref().unwrap_or("remote daemon");
                        self.show_toast(Toast::done(format!("Paired with {who}")));
                    }
                }
                DaemonEvent::LanPairingStarted(started) => {
                    self.lan.starting_discovery_id = None;
                    self.lan.active_outbound = Some(started);
                    self.lan.pin_draft.clear();
                    self.lan.submitting_pin = false;
                    self.lan.error = None;
                }
                DaemonEvent::LanPairingStartFailed { error } => {
                    self.lan.starting_discovery_id = None;
                    self.lan.error = Some(error);
                }
                DaemonEvent::LanPairingCompleted(paired) => {
                    self.lan.active_outbound = None;
                    self.lan.pin_draft.clear();
                    self.lan.submitting_pin = false;
                    self.lan.error = None;
                    let relay_added = paired.relay_url.is_some();
                    let label = paired.label.clone();
                    let relay_err = paired.relay_error.clone();
                    self.config.upsert_saved_host(crate::config::SavedHost {
                        id: paired.server_id.clone(),
                        label: paired.label,
                        ws_url: paired.direct_url,
                        relay_url: paired.relay_url,
                        server_id: Some(paired.server_id),
                        key_fingerprint: Some(paired.key_fingerprint),
                        password: None,
                        is_relay: false,
                        status: "paired".into(),
                    });
                    self.config.save();
                    if relay_added {
                        self.show_toast(Toast::done(format!("Paired with {label}")).detail("It can be reached through the relay too"));
                    } else if let Some(err) = relay_err {
                        self.show_toast(Toast::warning(format!("Paired with {label}, but not through the relay")).detail(err));
                    } else {
                        self.show_toast(Toast::done(format!("Paired with {label}")));
                    }
                    self.send_cmd(UiCommand::LanDiscoveryRefresh);
                }
                DaemonEvent::LanPairingSubmitFailed { pairing_id, error } => {
                    self.lan.submitting_pin = false;
                    if self
                        .lan
                        .active_outbound
                        .as_ref()
                        .is_some_and(|s| s.pairing_id == pairing_id)
                    {
                        self.lan.error = Some(error);
                    }
                }
                DaemonEvent::RemoteRelayConfigured {
                    host_id,
                    relay_url,
                    server_id,
                    key_fingerprint,
                } => {
                    self.lan.adding_relay_hosts.remove(&host_id);
                    self.lan.relay_errors.remove(&host_id);
                    if self
                        .config
                        .set_host_relay_url(&host_id, relay_url, server_id, key_fingerprint)
                    {
                        self.config.save();
                    }
                    let label = self
                        .config
                        .hosts
                        .iter()
                        .find(|h| h.id == host_id)
                        .map_or("remote", |h| h.label.as_str())
                        .to_owned();
                    self.show_toast(Toast::done(format!("Relay added for {label}")));
                }
                DaemonEvent::RemoteRelayFailed { host_id, error } => {
                    self.lan.adding_relay_hosts.remove(&host_id);
                    self.lan.relay_errors.insert(host_id, error);
                }
                DaemonEvent::HostResourcesUnsupported(reason) => {
                    self.remote_resources.in_flight = false;
                    self.remote_resources.unsupported = Some(reason);
                }
                DaemonEvent::HostResourcesSnapshot(payload) => self.apply_remote_resources(&payload),
                DaemonEvent::AgentSkillsReconciled { installed: 0 } => {
                    self.show_toast(Toast::warning("No built-in skills are selected on this daemon"));
                }
                DaemonEvent::AgentSkillsReconciled { installed } => {
                    self.show_toast(Toast::done(format!("Installed {}", plural(installed, "built-in skill"))));
                    if !self.skills.busy() {
                        self.skills.refresh(ctx, false);
                    }
                    crate::ui::settings::skills::refresh(ctx);
                }
                DaemonEvent::DaemonConfigLoaded(config) => self.receive_daemon_config(config),
                DaemonEvent::DaemonConfigSaved { config, profiles } => {
                    self.pending_daemon_config_saves = self.pending_daemon_config_saves.saturating_sub(1);
                    if profiles {
                        self.daemon_drafts.profiles.finish(None);
                    }
                    self.receive_daemon_config(config);
                    self.finish_manager_settings_save(None);
                }
                DaemonEvent::DaemonConfigSaveFailed { profiles, error } => {
                    if profiles {
                        self.daemon_drafts.profiles.finish(Some(error.clone()));
                    }
                    self.pending_daemon_config_saves =
                        self.pending_daemon_config_saves.saturating_sub(1);
                    if self.pending_daemon_config_saves == 0
                        && let Some(confirmed) = self.confirmed_daemon_config.clone()
                    {
                        self.daemon_config = Some(confirmed);
                        self.profile_revision += 1;
                    }
                    self.finish_manager_settings_save(Some(&error));
                    self.show_toast(Toast::failed("Settings not saved").detail(error));
                }
                DaemonEvent::PermissionRespondFailed {
                    agent_id,
                    request_id,
                    error,
                } => {
                    self.yolo_approved.remove(&(agent_id.clone(), request_id.clone()));
                    if let Some(saved) =
                        self.pending_permission_responses.remove(&(agent_id.clone(), request_id))
                    {
                        let before_agent = self.agent_status(&agent_id);
                        let ws_id = self
                            .agents
                            .get(&agent_id)
                            .and_then(|e| e.snapshot.workspace_id.clone());
                        let before_ws = ws_id.as_deref().map(|id| self.workspace_status(id));
                        if let Some(entry) = self.agents.get_mut(&agent_id) {
                            let perms = entry
                                .snapshot
                                .pending_permissions
                                .get_or_insert_with(Vec::new);
                            if !perms.iter().any(|p| p.id == saved.request.id) {
                                perms.push(saved.request);
                            }
                        }
                        self.sidebar_tree.mark_dirty();
                        self.note_agent_status_mutation(
                            &agent_id,
                            ws_id.as_deref(),
                            before_agent,
                            before_ws,
                        );
                    }
                    self.show_toast(Toast::failed("Answer not sent").detail(error));
                }
                DaemonEvent::WorkspacePinned {
                    workspace_id,
                    pinned,
                    pinned_at,
                } => {
                    self.finish_workspace_pin(&workspace_id, Some((pinned, pinned_at)));
                }
                DaemonEvent::WorkspacePinFailed { workspace_id, pinned, error } => {
                    self.finish_workspace_pin(&workspace_id, None);
                    let action = if pinned { "pin" } else { "unpin" };
                    self.show_toast(Toast::failed(format!("Could not {action} the workspace")).detail(error));
                }
                DaemonEvent::CancelAgentFailed { agent_id, error } => {
                    if self.cancelling_closed_tabs.remove(&agent_id) {
                        self.closed_tabs.remove(&agent_id);
                        if self.agents.contains_key(&agent_id)
                            && !self.open_tabs.contains(&agent_id)
                        {
                            self.open_tabs.push(agent_id);
                        }
                        self.changes.pane(crate::pane::Pane::Tabs);
                        self.changes.pane(crate::pane::Pane::Sidebar);
                    }
                    self.show_toast(Toast::failed("Could not stop the agent").detail(error));
                }
                DaemonEvent::SessionResumed => {
                    self.spydr.on_listed();
                    self.bug_reports.on_listed();
                }
                DaemonEvent::LocalSpeechModelsLoaded(result) => {
                    self.voice_models.loading = false;
                    self.voice_models.loaded = true;
                    match result {
                        Ok(models) => {
                            self.voice_models.models = models;
                            self.voice_models.error = None;
                        }
                        Err(err) => {
                            self.voice_models.error = Some(err);
                        }
                    }
                }
                DaemonEvent::LocalSpeechModelActionFailed(err) => {
                    self.show_toast(Toast::failed("Speech model not changed").detail(err));
                }
                DaemonEvent::ProvidersSnapshot(list) => {
                    if let Some(first_enabled) = list
                        .iter()
                        .find(|p| p.enabled.unwrap_or(true) && p.error.is_none())
                        && !list.iter().any(|p| {
                            p.provider == self.new_workspace.provider && p.enabled != Some(false)
                        })
                    {
                        self.new_workspace.clear_profile();
                        self.new_workspace.mode_id = None;
                        self.new_workspace.provider = first_enabled.provider.clone();
                        self.new_workspace.model = None;
                        self.new_workspace.thinking_option_id = None;
                        self.new_workspace.provider_options.clear();
                        self.new_workspace.subscription_account_id = None;
                    }
                    self.providers = list;
                    self.profile_revision += 1;
                    self.provider_controls_cache.clear();
                    self.provider_controls_order.clear();
                    self.provider_controls_in_flight.clear();
                    self.sidebar_tree.mark_dirty();
                }
                DaemonEvent::ProviderControlsLoaded {
                    key,
                    controls,
                    options,
                    error,
                } => {
                    self.provider_controls_in_flight.remove(&key);
                    let previous = self
                        .provider_controls_cache
                        .get(&key)
                        .map(|c| c.controls.clone())
                        .unwrap_or_default();
                    let entry = CachedProviderControls {
                        controls: controls.clone(),
                        default_options: options,
                        error: error.clone(),
                    };
                    self.insert_provider_controls_cache(key.clone(), entry);
                    if error.is_none() {
                        if self.new_workspace_controls_key() == key {
                            reconcile_provider_options(
                                &previous,
                                &controls,
                                &mut self.new_workspace.provider_options,
                            );
                        }
                        let matching_switches: Vec<String> = self
                            .staged_switches
                            .keys()
                            .filter(|aid| self.staged_switch_controls_key(aid).as_ref() == Some(&key))
                            .cloned()
                            .collect();
                        for aid in matching_switches {
                            if let Some(sw) = self.staged_switches.get_mut(&aid) {
                                reconcile_provider_options(&previous, &controls, &mut sw.provider_options);
                            }
                        }
                    }
                    self.changes.pane(crate::pane::Pane::Composer);
                }
                DaemonEvent::WorkspacesSnapshot {
                    workspaces,
                    empty_projects,
                } => {
                    self.workspaces.clear();
                    for ws in workspaces {
                        if ws.archiving_at.is_some() {
                            continue;
                        }
                        self.workspaces.insert(ws.id.clone(), ws);
                    }
                    self.empty_projects = empty_projects;
                    workspaces_dirty = true;
                    workspaces_listed = true;
                }
                DaemonEvent::EmptyProjects(empty_projects) => {
                    self.empty_projects = empty_projects;
                    workspaces_dirty = true;
                }
                DaemonEvent::WorkspaceUpsert(ws) => {
                    if !workspaces_dirty && !agents_dirty {
                        if let Err(ws) = self.try_upsert_workspace_fast(ws) {
                            if ws.archiving_at.is_some() {
                                self.workspaces.remove(&ws.id);
                            } else {
                                if let Some(ref pid) = ws.project_id {
                                    self.empty_projects.retain(|p| &p.project_id != pid);
                                }
                                restored |= self.open_when_back.as_ref() == Some(&ws.id);
                                self.workspaces.insert(ws.id.clone(), ws);
                            }
                            workspaces_dirty = true;
                        }
                    } else {
                        if ws.archiving_at.is_some() {
                            self.workspaces.remove(&ws.id);
                        } else {
                            if let Some(ref pid) = ws.project_id {
                                self.empty_projects.retain(|p| &p.project_id != pid);
                            }
                            restored |= self.open_when_back.as_ref() == Some(&ws.id);
                            self.workspaces.insert(ws.id.clone(), ws);
                        }
                        workspaces_dirty = true;
                    }
                }
                DaemonEvent::WorkspaceFastDelta(delta) => {
                    if let Some(ws) = self.workspaces.get_mut(delta.id.as_ref()) {
                        delta.apply_to(ws);
                    } else {
                        let ws = delta.into_descriptor();
                        restored |= self.open_when_back.as_ref() == Some(&ws.id);
                        self.workspaces.insert(ws.id.clone(), ws);
                    }
                    workspaces_dirty = true;
                }
                DaemonEvent::WorkspaceDelta(delta) => {
                    if delta.archiving_at.is_some() {
                        self.workspaces.remove(&delta.id);
                    } else if let Some(ws) = self.workspaces.get_mut(&delta.id) {
                        if let Some(ref pid) = delta.project_id {
                            self.empty_projects.retain(|p| &p.project_id != pid);
                        }
                        delta.apply_to(ws);
                    } else {
                        let ws = delta.into_descriptor();
                        if let Some(ref pid) = ws.project_id {
                            self.empty_projects.retain(|p| &p.project_id != pid);
                        }
                        restored |= self.open_when_back.as_ref() == Some(&ws.id);
                        self.workspaces.insert(ws.id.clone(), ws);
                    }
                    workspaces_dirty = true;
                }
                DaemonEvent::WorkspaceRemove {
                    id,
                    empty_project,
                    removed_project_id,
                } => {
                    self.workspaces.remove(&id);
                    self.tab_order.remove(&id);
                    self.active_agent_by_workspace.remove(&id);
                    if let Some(prj) = empty_project {
                        self.empty_projects.retain(|p| p.project_id != prj.project_id);
                        self.empty_projects.push(prj);
                    }
                    if let Some(pid) = removed_project_id {
                        self.empty_projects.retain(|p| p.project_id != pid);
                        self.projects.remove(&pid);
                    }
                    if self.selected_workspace_id.as_deref() == Some(id.as_str()) {
                        self.selected_workspace_id = None;
                    }
                    workspaces_dirty = true;
                }
                DaemonEvent::AgentsSnapshot(list) => {
                    budget_snapshot = budgets_enabled;
                    self.spydr.on_listed();
                    self.bug_reports.on_listed();
                    let previous_agents = std::mem::take(&mut self.agents);
                    // What the contexts did while disconnected is unknown.
                    self.compacting = compaction::Compacting::default();
                    if let ConnectionState::Connected(info) = &self.connection {
                        self.compacting.read(&info.server_id, ctx);
                    }
                    for (mut snap, proj) in list {
                        if snap.archived_at.is_some() {
                            continue;
                        }
                        if let Some(prev) = previous_agents.get(&snap.id) {
                            snap.preserve_option_controls_from(&prev.snapshot);
                        } else {
                            snap.normalize_option_controls();
                        }
                        self.compacting.observe(&snap);
                        let entry = self.agent_entry(snap, proj);
                        self.agents.insert(entry.snapshot.id.clone(), entry);
                    }
                    if let Some(selected_id) = self.selected_agent_id.clone() {
                        self.ensure_agent_controls_loaded(&selected_id);
                    }
                    if self.yolo_mode {
                        let live: HashSet<(String, String)> = self
                            .agents
                            .iter()
                            .flat_map(|(aid, entry)| {
                                entry
                                    .snapshot
                                    .pending_permissions
                                    .iter()
                                    .flatten()
                                    .map(move |req| (aid.clone(), req.id.clone()))
                            })
                            .collect();
                        self.yolo_approved.retain(|key| live.contains(key));
                        self.auto_approve_all_pending_permissions();
                    }
                    (agents_dirty, listed) = (true, true);
                    warm = true;
                    self.graph.agents_listed();
                    self.graph.sync_archived(&self.agents);
                }
                DaemonEvent::HistoryRead { agent_id, read } => {
                    self.graph.learn(agent_id.clone(), read);
                    self.graph.keep(&self.agents, &agent_id);
                }
                DaemonEvent::ArchivedAgentsListed { list, is_last } => {
                    let list: Vec<_> = list.into_iter().map(|(snap, proj)| self.agent_entry(snap, proj)).collect();
                    self.graph.add_archived(list);
                    self.graph.sync_archived(&self.agents);
                    self.changes.pane(crate::pane::Pane::Sidebar);
                    if is_last {
                        self.graph.archive_listed();
                    }
                }
                DaemonEvent::AgentFastDelta(delta) => {
                    if budgets_enabled {
                        budget_updates.insert(delta.id.to_string());
                    }
                    let mut schedule_signal = None;
                    if let Some(entry) = self.agents.get_mut(delta.id.as_ref()) {
                        let was_running = entry.snapshot.is_running();
                        let was_waiting = waiting_background_work(&entry.snapshot);
                        let before = entry.snapshot.agent_status();
                        delta.apply_to(&mut entry.snapshot);
                        let now_running = entry.snapshot.is_running();
                        let now_waiting = waiting_background_work(&entry.snapshot);
                        if !was_running && now_running {
                            entry.snapshot.rate_limit_notice_at = None;
                        }
                        note_status(&entry.snapshot, before);
                        self.compacting.observe(&entry.snapshot);
                        if was_waiting != now_waiting || was_running != now_running {
                            schedule_signal = Some((
                                entry.snapshot.id.clone(),
                                was_waiting != now_waiting,
                                was_running != now_running,
                            ));
                        }
                    } else {
                        let snap = delta.into_snapshot();
                        let id = snap.id.clone();
                        let entry = self.agent_entry(snap, None);
                        self.agents.insert(id, entry);
                    }
                    if let Some((id, waiting_changed, running_changed)) = schedule_signal {
                        self.agent_activity_changed(&id, waiting_changed, running_changed);
                    }
                    agents_dirty = true;
                }
                DaemonEvent::AgentDelta(mut delta) => {
                    if budgets_enabled {
                        budget_updates.insert(delta.id.clone());
                    }
                    let mut schedule_signal = None;
                    if delta.archived_at.is_some() {
                        if self.agents.contains_key(&delta.id)
                            && self.pending_archives.contains(&ArchiveTarget::Agent(delta.id.clone()))
                        {
                            self.remove_archived_agent(&delta.id);
                        } else {
                            let id = delta.id.clone();
                            if let Some(mut entry) = self.agents.remove(&id) {
                                delta.apply_to(&mut entry.snapshot);
                                self.graph.add_archived([entry]);
                            }
                            self.staged_switches.remove(&id);
                            self.cancelling_closed_tabs.remove(&id);
                            self.yolo_approved.retain(|(aid, _)| aid != &id);
                        }
                    } else if let Some(entry) = self.agents.get_mut(&delta.id) {
                        let was_running = entry.snapshot.is_running();
                        let was_waiting = waiting_background_work(&entry.snapshot);
                        let before = entry.snapshot.agent_status();
                        let prev_provider = delta.provider.is_some().then(|| entry.snapshot.provider.clone());
                        let prev_model = delta.model.is_some().then(|| entry.snapshot.model.clone());
                        if let Some(proj) = delta.project.take() {
                            entry.project = Some(proj);
                        }
                        if let Some(ref prov) = delta.provider
                            && self.staged_switches.get(&delta.id).is_some_and(|sw| &sw.provider == prov)
                        {
                            self.staged_switches.remove(&delta.id);
                        }
                        let renamed = delta.title.is_some();
                        let had_title = entry.snapshot.title.is_some();
                        delta.apply_to(&mut entry.snapshot);
                        let now_running = entry.snapshot.is_running();
                        let now_waiting = waiting_background_work(&entry.snapshot);
                        let provider_changed = prev_provider.is_some_and(|p| p != entry.snapshot.provider);
                        let model_changed = prev_model.is_some_and(|m| m != entry.snapshot.model);
                        if provider_changed || model_changed {
                            entry.snapshot.controls = None;
                            entry.snapshot.options = None;
                            entry.snapshot.features = None;
                        }
                        if provider_changed || (!was_running && now_running) {
                            entry.snapshot.rate_limit_notice_at = None;
                        }
                        note_status(&entry.snapshot, before);
                        if renamed || had_title != entry.snapshot.title.is_some() {
                            entry.title_lower = AgentEntry::search_text(&entry.snapshot, &entry.project_label);
                        }
                        self.compacting.observe(&entry.snapshot);
                        if was_waiting != now_waiting || was_running != now_running {
                            schedule_signal = Some((
                                entry.snapshot.id.clone(),
                                was_waiting != now_waiting,
                                was_running != now_running,
                            ));
                        }
                        if provider_changed || model_changed {
                            let id = entry.snapshot.id.clone();
                            self.fetched_agent_controls.remove(&id);
                            if self.selected_agent_id.as_deref() == Some(id.as_str()) {
                                self.ensure_agent_controls_loaded(&id);
                            }
                        }
                    } else {
                        let proj = delta.project.take();
                        let snap = delta.into_snapshot();
                        let id = snap.id.clone();
                        let entry = self.agent_entry(snap, proj);
                        self.agents.insert(id, entry);
                    }
                    if let Some((id, waiting_changed, running_changed)) = schedule_signal {
                        self.agent_activity_changed(&id, waiting_changed, running_changed);
                    }
                    agents_dirty = true;
                }
                DaemonEvent::AgentUpsert(snap, proj) => {
                    if budgets_enabled {
                        budget_updates.insert(snap.id.clone());
                    }
                    self.compacting.observe(&snap);
                    let fallback = if !agents_dirty && !workspaces_dirty && !self.yolo_mode {
                        self.try_upsert_agent_fast(snap, proj)
                    } else {
                        Err((snap, proj))
                    };
                    if let Err((mut snap, proj)) = fallback {
                        if snap.archived_at.is_some() {
                            if self.agents.contains_key(&snap.id)
                                && self.pending_archives.contains(&ArchiveTarget::Agent(snap.id.clone()))
                            {
                                self.remove_archived_agent(&snap.id);
                            } else {
                                let id = snap.id.clone();
                                let existing_proj =
                                    proj.or_else(|| self.agents.get(&id).and_then(|a| a.project.clone()));
                                self.agents.remove(&id);
                                let entry = self.agent_entry(snap, existing_proj);
                                self.graph.add_archived([entry]);
                                self.staged_switches.remove(&id);
                                self.cancelling_closed_tabs.remove(&id);
                                self.yolo_approved.retain(|(aid, _)| aid != &id);
                            }
                        } else {
                            if self
                                .staged_switches
                                .get(&snap.id)
                                .is_some_and(|sw| sw.provider == snap.provider)
                            {
                                self.staged_switches.remove(&snap.id);
                            }
                            let existing_proj =
                                proj.or_else(|| self.agents.get(&snap.id).and_then(|a| a.project.clone()));
                            let mut schedule_signal = None;
                            let mut runtime_changed = false;
                            if let Some(before) = self.agents.get(&snap.id) {
                                let previous = &before.snapshot;
                                runtime_changed = snap.provider != previous.provider || snap.model != previous.model;
                                snap.preserve_option_controls_from(previous);
                                let was_running = previous.is_running();
                                let was_waiting = waiting_background_work(previous);
                                let now_running = snap.is_running();
                                let now_waiting = waiting_background_work(&snap);
                                if snap.provider == previous.provider
                                    && (!now_running || was_running)
                                {
                                    snap.rate_limit_notice_at = previous.rate_limit_notice_at;
                                }
                                note_status(&snap, previous.agent_status());
                                if was_waiting != now_waiting || was_running != now_running {
                                    schedule_signal = Some((
                                        snap.id.clone(),
                                        was_waiting != now_waiting,
                                        was_running != now_running,
                                    ));
                                }
                            } else {
                                snap.normalize_option_controls();
                            }
                            let needs_controls = snap.controls.is_none();
                            let snap_id = snap.id.clone();
                            let mut entry = self.agent_entry(snap, existing_proj);
                            let id = entry.snapshot.id.clone();
                            // Do not re-show permission cards whose response is currently in flight.
                            if let Some(perms) = &mut entry.snapshot.pending_permissions {
                                perms.retain(|p| {
                                    !self
                                        .pending_permission_responses
                                        .contains_key(&(id.clone(), p.id.clone()))
                                });
                            }
                            self.agents.insert(id.clone(), entry);
                            if runtime_changed {
                                self.fetched_agent_controls.remove(&snap_id);
                            }
                            if needs_controls && self.selected_agent_id.as_deref() == Some(snap_id.as_str()) {
                                self.ensure_agent_controls_loaded(&snap_id);
                            }
                            if let Some((aid, waiting_changed, running_changed)) = schedule_signal {
                                self.agent_activity_changed(
                                    &aid,
                                    waiting_changed,
                                    running_changed,
                                );
                            }
                            if self.yolo_mode {
                                let live: HashSet<String> = self
                                    .agents
                                    .get(&id)
                                    .into_iter()
                                    .flat_map(|a| a.snapshot.pending_permissions.iter().flatten())
                                    .map(|req| req.id.clone())
                                    .collect();
                                self.yolo_approved
                                    .retain(|(aid, rid)| aid != &id || live.contains(rid));
                                self.auto_approve_agent_permissions(&id);
                            }
                        }
                        agents_dirty = true;
                    }
                }
                DaemonEvent::DetachAnswered { agent_id, result } => {
                    if self.pending_detaches.remove(&agent_id) {
                        match result {
                            Ok(()) if self.agents.contains_key(&agent_id) => self.select_agent(agent_id),
                            Ok(()) => {}
                            Err(error) => self.show_toast(Toast::failed("Could not detach the subagent").detail(error)),
                        }
                    }
                }
                DaemonEvent::ArchiveAnswered { target, result } => {
                    if let ArchiveTarget::Agent(id) = &target
                        && self.spydr.on_archived(id)
                        && result.is_ok()
                    {
                        if self.agents.contains_key(id) {
                            self.remove_archived_agent(id);
                        }
                        self.closed_tabs.remove(id);
                    }
                    self.finish_archive(target, result);
                }
                DaemonEvent::AgentRemove(id) => {
                    self.activity_inspector.forget(&id);
                    self.budget_notices.remove(&id);
                    if self.agents.contains_key(&id)
                        && self.pending_archives.contains(&ArchiveTarget::Agent(id.clone()))
                    {
                        self.remove_archived_agent(&id);
                    } else {
                        self.agents.remove(&id);
                        self.staged_switches.remove(&id);
                        self.cancelling_closed_tabs.remove(&id);
                        self.yolo_approved.retain(|(aid, _)| aid != &id);
                        self.forget_tab(&id);
                        self.timelines.remove(&id);
                        self.evict_cached_timeline(&id);
                        agents_dirty = true;
                    }
                }
                DaemonEvent::ArenaCreated { request_id, agent, error } => {
                    let agent = agent.filter(|snapshot| !snapshot.id.is_empty());
                    let agent_id = agent.as_ref().map(|snapshot| snapshot.id.as_str());
                    self.spydr.on_created(&request_id, agent_id, error.clone());
                    self.bug_reports.on_created(&request_id, agent_id, error.clone());
                    if let Some(command) = self.arena.on_created(
                        &request_id, agent.as_ref().map(|snapshot| snapshot.id.as_str()), error,
                    ) {
                        self.send_cmd(command);
                    }
                    self.subscribe_timelines();
                    if let Some(snapshot) = agent {
                        let id = snapshot.id.clone();
                        if budgets_enabled {
                            budget_updates.insert(id.clone());
                        }
                        let previous = self.agents.get(&id);
                        if previous.is_none_or(|entry| {
                            crate::arena::prefer_create_snapshot(&entry.snapshot, &snapshot)
                        }) {
                            let project = previous.and_then(|entry| entry.project.clone());
                            let entry = self.agent_entry(snapshot, project);
                            self.agents.insert(id, entry);
                            agents_dirty = true;
                        }
                    }
                }
                DaemonEvent::ArenaRead { request_id, result } => {
                    if request_id.starts_with(crate::spydr::READ) {
                        self.spydr.on_history(&request_id, result);
                    } else {
                        self.arena.on_history(&request_id, result);
                    }
                }
                DaemonEvent::AgentCreated { agent, error } => {
                    if self.creating {
                        self.new_workspace.fork_context = None;
                    }
                    let id = self.accept_new_agent(agent, error);
                    if budgets_enabled {
                        budget_updates.insert(id.clone());
                    }
                    agents_dirty = true;
                    if self.finish_creating() {
                        self.select_agent(id);
                    }
                }
                DaemonEvent::WorkspaceCreated { workspace, agent, error } => {
                    let ws_id = workspace.id.clone();
                    let ws_label = workspace.display_name().to_owned();
                    self.workspaces.insert(ws_id.clone(), workspace);
                    self.rebuild_sorted_workspaces();
                    self.sidebar_tree.mark_dirty();
                    if self.pending_drop_workspace_creates > 0 && agent.is_none() {
                        self.pending_drop_workspace_creates -= 1;
                        self.select_workspace(ws_id);
                        if let Some(error) = error {
                            self.show_toast(
                                Toast::warning("Workspace created with a warning").detail(error),
                            );
                        } else if ws_label.is_empty() {
                            self.show_toast(Toast::done("Created workspace"));
                        } else {
                            self.show_toast(Toast::done(format!("Created workspace {ws_label}")));
                        }
                        continue;
                    }
                    let on_page = self.finish_creating();
                    if let (Some(error), None) = (&error, &agent) {
                        // Keep message on page and target the created workspace even if the user
                        // briefly navigated away, so retrying never creates a duplicate workspace.
                        self.new_workspace_sent_prompt = None;
                        self.new_workspace.pending_idempotency_key = None;
                        self.new_workspace.workspace_id = Some(ws_id.clone());
                        self.show_toast(Toast::failed("The workspace is there, but without an agent").detail(error));
                        if on_page {
                            self.open_new_agent_in_workspace(Some(ws_id));
                        }
                        continue;
                    }
                    self.new_workspace.pending_idempotency_key = None;
                    let agent_id = agent.map(|snap| {
                        let id = self.accept_new_agent(snap, error);
                        self.active_agent_by_workspace.insert(ws_id.clone(), id.clone());
                        agents_dirty = true;
                        id
                    });
                    if on_page {
                        self.select_workspace(ws_id);
                        if let Some(id) = agent_id {
                            self.select_agent(id);
                        }
                    }
                }
                DaemonEvent::CreateFailed(error) => {
                    if self.pending_drop_workspace_creates > 0 && !self.creating {
                        self.pending_drop_workspace_creates -= 1;
                        self.show_toast(Toast::failed("Workspace not created").detail(error));
                        continue;
                    }
                    self.new_workspace_sent_prompt = None;
                    self.finish_creating();
                    self.show_toast(Toast::failed("No agent started").detail(error));
                }
                DaemonEvent::ProjectAdded(project) => self.project_added(project),
                DaemonEvent::ProjectAddFailed(error) => {
                    self.add_project.busy = None;
                    if !self.add_project.open {
                        self.show_toast(Toast::failed("Project not added").detail(&error));
                    }
                    self.add_project.error = Some(error);
                    self.add_project.focus = true;
                }
                DaemonEvent::GithubReposLoaded { query, found } => {
                    if self.add_project.repos.answer(&query, found) {
                        self.add_project.picked = None;
                    }
                }
                DaemonEvent::DirectorySuggestionsLoaded { query, found } => {
                    if self.add_project.folders.answer(&query, found) {
                        self.add_project.picked = None;
                    }
                }
                DaemonEvent::BranchSuggestionsLoaded { cwd, query, found } => {
                    if self.new_workspace.branches_cwd == cwd {
                        self.new_workspace.branches.answer(&query, found);
                    }
                }
                DaemonEvent::TimelineLoaded { agent_id, page, prepared } => {
                    let needs_restore = prepared.is_some() && page.has_older
                        && Self::hover_timeline_needs_restore(&agent_id);
                    if self.sees_processes() {
                        let mut changed = false;
                        for row in &page.entries {
                            changed |= self.record_skill_read(&agent_id, &row.item, &row.timestamp, &row.provider);
                        }
                        if changed {
                            self.skills.save_usage();
                            self.changes.everything();
                        }
                    }
                    let is_open = self.open_tabs.contains(&agent_id);
                    if !page.is_older
                        && let Some(entry) = self.agents.get_mut(&agent_id)
                    {
                        for row in &page.entries {
                            if note_quota_stop(&mut entry.snapshot, &row.item, &row.timestamp) {
                                agents_dirty = true;
                                self.changes.everything();
                            }
                            compaction::note_past(&entry.snapshot, &row.provider, &row.item, &row.timestamp);
                        }
                    }
                    let unchanged = !page.is_older
                        && self
                            .timelines
                            .get(&agent_id)
                            .is_some_and(|tl| tl.matches_loaded(&page));
                    if !page.is_older && !page.entries.is_empty() && !unchanged {
                        self.persist_cached_timeline(&agent_id, &page);
                    }
                    if let Some(tl) = self.timelines.get_mut(&agent_id) {
                        if unchanged {
                            tl.mark_loaded_unchanged();
                        } else {
                            tl.load_page(&agent_id, page, prepared);
                        }
                        tl.current = is_open;
                        tl.hover_restore_limited = needs_restore;
                    }
                    if needs_restore && self.shows_conversation(&agent_id) {
                        self.fetch_timeline(&agent_id);
                    }
                    self.resolve_manager_notice_jump();
                    self.load_next_timeline();
                }
                DaemonEvent::TimelineFailed { agent_id, reason } => {
                    if self.pending_previous_turn.as_ref().is_some_and(|(id, _)| id == &agent_id) {
                        self.pending_previous_turn = None;
                        self.show_toast(Toast::warning("Earlier turns could not be loaded").detail(reason.clone()));
                    }
                    if let Some(tl) = self.timelines.get_mut(&agent_id) {
                        tl.failed(reason);
                    }
                    self.load_next_timeline();
                }
                DaemonEvent::TurnEnded { agent_id, outcome } => {
                    if self.manager.agent_id.as_ref() == Some(&agent_id) {
                        self.manager.log.turn_ended(&outcome);
                    }
                    self.manager_turn_ended(ctx, &agent_id, outcome);
                }
                DaemonEvent::TimelineStreamItem { agent_id, live } => {
                    let step_ms = self.timelines.get(&agent_id).and_then(|timeline| timeline.live_step_duration(&live));
                    if self.activity_inspector.observe(&agent_id, &live, step_ms)
                        && !self.timelines.contains_key(&agent_id)
                    {
                        self.changes.rows(&agent_id, 0);
                    }
                    if self.manager.agent_id.as_ref() == Some(&agent_id) {
                        self.manager.log.item(&live.item);
                    }
                    self.observe_manager_timeline(&agent_id, &live);
                    if self.sees_processes()
                        && self.record_skill_read(&agent_id, &live.item, &live.timestamp, "")
                    {
                        self.skills.save_usage();
                        self.changes.everything();
                    }
                    if let Some(entry) = self.agents.get_mut(&agent_id) {
                        if note_quota_stop(&mut entry.snapshot, &live.item, &live.timestamp) {
                            agents_dirty = true;
                            self.changes.everything();
                        }
                        let asked = self.timelines.get(&agent_id).is_some_and(AgentTimeline::asked_to_compact);
                        self.compacting.note(&entry.snapshot, &live.item, &live.timestamp, asked);
                    }
                    if matches!(&live.item, TimelineItem::Plugin { plugin_id, .. } if crate::plugins::canonical_plugin_id(plugin_id) == "subscriptions")
                    {
                        self.refresh_subscriptions();
                    }
                    self.arena.on_live(&agent_id, &live.item);
                    let in_selected_ws = self.explorer_workspace_id().is_some_and(|ws| {
                        self.agents
                            .get(&agent_id)
                            .and_then(|a| a.snapshot.workspace_id.as_deref())
                            == Some(ws)
                    });
                    if let Some(tl) = self.timelines.get_mut(&agent_id) {
                        match tl.first_changed_by(&live) {
                            Some(first) => self.changes.rows(&agent_id, first),
                            None => self.changes.everything(),
                        }
                        // The changes panel lists what the turn edited, and the tasks panel tracks
                        // live todo snapshots and task-mutating tool calls in the workspace.
                        let affects_explorer_tasks = match &live.item {
                            TimelineItem::Todo { .. } => true,
                            TimelineItem::ToolCall { name, .. } => {
                                super::timeline::is_task_tool_name(name)
                            }
                            _ => false,
                        };
                        let is_selected = self.selected_agent_id.as_deref() == Some(agent_id.as_str());
                        if is_selected
                            && matches!(
                                live.item,
                                TimelineItem::ToolCall { .. } | TimelineItem::UserMessage { .. }
                            )
                        {
                            self.changes.pane(crate::pane::Pane::Composer);
                        }
                        if (matches!(live.item, TimelineItem::ToolCall { .. }) && is_selected)
                            || (affects_explorer_tasks && (is_selected || in_selected_ws))
                        {
                            self.changes.pane(crate::pane::Pane::Explorer);
                        }
                        tl.push_live(live);
                        self.note_hover_history(&agent_id);
                    }
                }
                DaemonEvent::TimelineReplacement { agent_id } => {
                    self.fetch_timeline(&agent_id);
                }
                DaemonEvent::ProviderSubagentsListed {
                    parent_agent_id,
                    subagents,
                    error,
                } => {
                    if self.cleanup.provider_pending.remove(&parent_agent_id) {
                        if error.is_some() {
                            self.cleanup.provider_failed += 1;
                        } else {
                            self.cleanup.provider_checked.insert(parent_agent_id.clone());
                        }
                    }
                    if let Some(error) = error {
                        self.provider_subagent_listed.remove(&parent_agent_id);
                        eprintln!("provider subagents list failed: {error}");
                        continue;
                    }
                    self.provider_subagent_listed.insert(parent_agent_id.clone());
                    let mut active: Vec<_> =
                        subagents.into_iter().filter(|s| !s.is_archived()).collect();
                    for desc in &mut active {
                        let key = (parent_agent_id.clone(), desc.id.clone());
                        if desc.status == "failed" {
                            desc.rate_limited = self.provider_subagent_rate_limited.contains(&key);
                        } else {
                            desc.rate_limited = false;
                            self.provider_subagent_rate_limited.remove(&key);
                            self.provider_subagent_rate_limit_checked.remove(&key);
                        }
                    }
                    active.sort_by(|a, b| a.created_at.cmp(&b.created_at).then_with(|| a.id.cmp(&b.id)));
                    self.provider_subagents.insert(parent_agent_id.clone(), active);
                    self.provider_subagents_version = self.provider_subagents_version.wrapping_add(1);
                    self.sidebar_tree.mark_dirty();
                    if self.sync_closed_tab_activity(&parent_agent_id) {
                        self.subscribe_timelines();
                    }
                    let ws = self.agents.get(&parent_agent_id).and_then(|a| a.snapshot.workspace_id.clone());
                    self.changes.listed(&parent_agent_id, ws.as_deref());
                    if self.is_agent_visible_or_open(&parent_agent_id) {
                        self.changes.pane(crate::pane::Pane::Conversation);
                        self.changes.pane(crate::pane::Pane::Explorer);
                        self.probe_failed_provider_subagents(&parent_agent_id);
                    }
                }
                DaemonEvent::ProviderSubagentUpsert(mut desc) => {
                    let parent_id = desc.parent_agent_id.clone();
                    let key = (parent_id.clone(), desc.id.clone());
                    let list = self.provider_subagents.entry(parent_id.clone()).or_default();
                    if desc.is_archived() {
                        list.retain(|s| s.id != desc.id);
                        self.provider_subagent_rate_limited.remove(&key);
                        self.provider_subagent_rate_limit_checked.remove(&key);
                    } else {
                        if desc.status == "failed" {
                            desc.rate_limited = self.provider_subagent_rate_limited.contains(&key);
                        } else {
                            desc.rate_limited = false;
                            self.provider_subagent_rate_limited.remove(&key);
                            self.provider_subagent_rate_limit_checked.remove(&key);
                        }
                        let is_failed = desc.status == "failed";
                        if let Some(existing) = list.iter_mut().find(|s| s.id == desc.id) {
                            *existing = desc;
                        } else {
                            list.push(desc);
                            list.sort_by(|a, b| {
                                a.created_at.cmp(&b.created_at).then_with(|| a.id.cmp(&b.id))
                            });
                        }
                        if is_failed && self.is_agent_visible_or_open(&parent_id) {
                            self.probe_failed_provider_subagents(&parent_id);
                        }
                    }
                    self.provider_subagents_version = self.provider_subagents_version.wrapping_add(1);
                    self.sidebar_tree.mark_dirty();
                    if self.sync_closed_tab_activity(&parent_id) {
                        self.subscribe_timelines();
                    }
                    let ws = self.agents.get(&parent_id).and_then(|a| a.snapshot.workspace_id.clone());
                    self.changes.listed(&parent_id, ws.as_deref());
                    if self.is_agent_visible_or_open(&parent_id) {
                        self.changes.pane(crate::pane::Pane::Conversation);
                        self.changes.pane(crate::pane::Pane::Explorer);
                    }
                }
                DaemonEvent::ProviderSubagentRemove {
                    parent_agent_id,
                    subagent_id,
                } => {
                    let key = (parent_agent_id.clone(), subagent_id.clone());
                    if let Some(list) = self.provider_subagents.get_mut(&parent_agent_id) {
                        list.retain(|s| s.id != subagent_id);
                    }
                    self.provider_subagent_rate_limited.remove(&key);
                    self.provider_subagent_rate_limit_checked.remove(&key);
                    self.provider_subagent_timelines.remove(&key);
                    self.provider_subagents_version = self.provider_subagents_version.wrapping_add(1);
                    self.sidebar_tree.mark_dirty();
                    let ws = self.agents.get(&parent_agent_id).and_then(|a| a.snapshot.workspace_id.clone());
                    self.changes.listed(&parent_agent_id, ws.as_deref());
                    if self.is_agent_visible_or_open(&parent_agent_id) {
                        self.changes.pane(crate::pane::Pane::Conversation);
                        self.changes.pane(crate::pane::Pane::Explorer);
                    }
                    if self.viewing_provider_subagent.as_ref()
                        == Some(&(parent_agent_id, subagent_id))
                    {
                        self.viewing_provider_subagent = None;
                    }
                }
                DaemonEvent::ProviderSubagentTimelineLoaded {
                    parent_agent_id,
                    subagent_id,
                    page,
                } => {
                    let key = (parent_agent_id, subagent_id);
                    if !page.is_older {
                        let rate_limited = timeline_ended_with_quota_stop(&page.entries);
                        self.set_provider_subagent_rate_limited(&key, rate_limited, true);
                    }
                    let tl_id = format!("{}:{}", key.0, key.1);
                    let mut has_tasks = false;
                    if let Some(tl) = self.provider_subagent_timelines.get_mut(&key) {
                        tl.load(&tl_id, page);
                        tl.current = true;
                        has_tasks = !tl.task_items().is_empty();
                    }
                    if self.viewing_provider_subagent.as_ref() == Some(&key) {
                        self.changes.pane(crate::pane::Pane::Conversation);
                        self.changes.pane(crate::pane::Pane::Explorer);
                    } else if has_tasks && self.selected_agent_id.as_deref() == Some(key.0.as_str()) {
                        self.changes.pane(crate::pane::Pane::Explorer);
                    }
                }
                DaemonEvent::ProviderSubagentTimelineFailed {
                    parent_agent_id,
                    subagent_id,
                    reason,
                } => {
                    let key = (parent_agent_id, subagent_id);
                    if let Some(tl) = self.provider_subagent_timelines.get_mut(&key) {
                        tl.failed(reason);
                    }
                    if self.viewing_provider_subagent.as_ref() == Some(&key) {
                        self.changes.pane(crate::pane::Pane::Conversation);
                    }
                }
                DaemonEvent::ProviderSubagentTimelineItem {
                    parent_agent_id,
                    subagent_id,
                    live,
                } => {
                    let key = (parent_agent_id, subagent_id);
                    if timeline_item_quota_stop_at(&live.item, &live.timestamp).is_some() {
                        self.set_provider_subagent_rate_limited(&key, true, false);
                    } else if timeline_item_clears_quota_stop(&live.item) {
                        self.set_provider_subagent_rate_limited(&key, false, false);
                    }
                    let affects_tasks = match &live.item {
                        TimelineItem::Todo { .. } => true,
                        TimelineItem::ToolCall { name, .. } => {
                            super::timeline::is_task_tool_name(name)
                        }
                        _ => false,
                    };
                    if let Some(tl) = self.provider_subagent_timelines.get_mut(&key) {
                        tl.push_live(live);
                    }
                    if self.viewing_provider_subagent.as_ref() == Some(&key) {
                        self.changes.pane(crate::pane::Pane::Conversation);
                        if affects_tasks {
                            self.changes.pane(crate::pane::Pane::Explorer);
                        }
                    } else if affects_tasks
                        && self.selected_agent_id.as_deref() == Some(key.0.as_str())
                    {
                        self.changes.pane(crate::pane::Pane::Explorer);
                    }
                }
                DaemonEvent::PermissionRequested { agent_id, request } => {
                    if self
                        .pending_permission_responses
                        .contains_key(&(agent_id.clone(), request.id.clone()))
                    {
                        // Already responding to this permission request.
                    } else if self.yolo_mode
                        && !matches!(self.connection, ConnectionState::Disconnected(_))
                        && !self.bug_reports.is_kept_in(&agent_id)
                        && let Some(answer) = request.auto_approve_answer()
                    {
                        if self.yolo_approved.insert((agent_id.clone(), request.id.clone())) {
                            self.record_yolo_approval(&agent_id, &request, &answer);
                            self.pending_permission_responses.insert(
                                (agent_id.clone(), request.id.clone()),
                                PendingPermissionResponse {
                                    request: request.clone(),
                                },
                            );
                            self.send_cmd(UiCommand::RespondPermission {
                                agent_id,
                                request_id: request.id,
                                answer,
                            });
                        }
                    } else if self.agents.contains_key(&agent_id) {
                        self.manager_needs_input(ctx, &agent_id, &request);
                        let before_agent = self.agent_status(&agent_id);
                        let ws_id = self.agents[&agent_id].snapshot.workspace_id.clone();
                        let before_ws = ws_id.as_deref().map(|id| self.workspace_status(id));
                        if let Some(entry) = self.agents.get_mut(&agent_id) {
                            let before = entry.snapshot.agent_status();
                            let perms = entry
                                .snapshot
                                .pending_permissions
                                .get_or_insert_with(Vec::new);
                            if !perms.iter().any(|p| p.id == request.id) {
                                perms.push(request);
                            }
                            note_status(&entry.snapshot, before);
                        }
                        self.note_agent_status_mutation(&agent_id, ws_id.as_deref(), before_agent, before_ws);
                    }
                }
                DaemonEvent::PermissionResolved {
                    agent_id,
                    request_id,
                } => {
                    self.expect_new_alert(&agent_id);
                    self.yolo_approved.remove(&(agent_id.clone(), request_id.clone()));
                    self.pending_permission_responses
                        .remove(&(agent_id.clone(), request_id.clone()));
                    let before_agent = self.agent_status(&agent_id);
                    let ws_id = self
                        .agents
                        .get(&agent_id)
                        .and_then(|e| e.snapshot.workspace_id.clone());
                    let before_ws = ws_id.as_deref().map(|id| self.workspace_status(id));
                    let mut changed = false;
                    if let Some(entry) = self.agents.get_mut(&agent_id)
                        && let Some(perms) = &mut entry.snapshot.pending_permissions
                    {
                        let len = perms.len();
                        perms.retain(|p| p.id != request_id);
                        changed = perms.len() != len;
                    }
                    if changed {
                        self.note_agent_status_mutation(&agent_id, ws_id.as_deref(), before_agent, before_ws);
                    }
                }
                DaemonEvent::FileListLoaded { cwd, path, entries, error } => {
                    self.receive_file_list(cwd, &path, entries, error);
                }
                DaemonEvent::PrefetchedFilesRoot { cwd, entries, error } => {
                    self.receive_prefetched_files(cwd, entries, error);
                }
                DaemonEvent::FileContentLoaded {
                    request_id,
                    cwd,
                    path,
                    content,
                    error,
                } => {
                    if !self.explorer.takes_answer_for(&cwd)
                        || request_id.is_none()
                        || request_id != self.explorer.preview_request
                    {
                        continue;
                    }
                    self.explorer.preview_request = None;
                    self.explorer.preview_path = Some(path);
                    self.explorer.preview_error = error;
                    self.explorer.preview_content = content;
                    self.changes.pane(crate::pane::Pane::Explorer);
                }
                DaemonEvent::ExplorerPrefetched { id, result } => {
                    self.explorer_prefetched(id, result);
                }
                DaemonEvent::UploadedImageLoaded { path, bytes, error } => {
                    let state = match (bytes, error) {
                        (Some(bytes), None) => {
                            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
                            let revision = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            RemoteImageState::Loaded(Arc::from(bytes), revision)
                        }
                        (_, Some(err)) => RemoteImageState::Failed(err),
                        (None, None) => RemoteImageState::Failed("Could not load image".into()),
                    };
                    self.remote_images.insert(path, state);
                    // The worker wakeup also runs here on the UI thread, outside its observer.
                    self.changes.pane(crate::pane::Pane::Conversation);
                    self.changes.pane(crate::pane::Pane::Explorer);
                    if self.tab_prefetch.awaiting_images() {
                        self.changes.pane(crate::pane::Pane::Tabs);
                        self.changes.pane(crate::pane::Pane::Chrome);
                    }
                    if self.sidebar_prefetch.awaiting_images(&self.tab_prefetch) {
                        self.changes.pane(crate::pane::Pane::Sidebar);
                    }
                    crate::media::wake_preview_panes(ctx);
                }
                DaemonEvent::FileUploadProgress {
                    upload_id,
                    file_name,
                    bytes_sent,
                    total_bytes,
                } => {
                    if !self.active_uploads.contains_key(&upload_id) {
                        continue;
                    }
                    let share = (total_bytes > 0).then(|| (bytes_sent as f64 / total_bytes as f64).min(1.0) as f32);
                    self.show_toast(self.upload_toast(&file_name, share));
                }
                DaemonEvent::ArtifactDownloaded(result) => match result {
                    Ok(path) => self.show_toast(Toast::done("Artifact saved").detail(path.display().to_string())),
                    Err(error) => self.show_toast(Toast::failed("Artifact download failed").detail(error)),
                },
                DaemonEvent::FileUploadFinished {
                    upload_id,
                    target,
                    result,
                } => {
                    let fallback_name = self.active_uploads.remove(&upload_id);
                    match result {
                        Ok(file) => match target {
                            crate::client::UploadTarget::Terminal { terminal_id } => {
                                let escaped = crate::clipboard::shell_escape_path(&file.path);
                                self.paste_text_into_terminal(&terminal_id, &escaped);
                                self.show_uploaded(&file.file_name);
                            }
                            crate::client::UploadTarget::Composer { in_new_workspace } => {
                                let remote_path = std::path::PathBuf::from(&file.path);
                                if self.insert_composer_path(&remote_path, in_new_workspace) {
                                    if !in_new_workspace {
                                        self.active_view = ActiveView::Conversation;
                                    }
                                    self.focus_composer = true;
                                    self.cursor_to_end = true;
                                }
                                self.show_uploaded(&file.file_name);
                            }
                        },
                        Err(err) => {
                            let label = fallback_name.as_deref().unwrap_or("file");
                            self.show_toast(Toast::failed(format!("Could not upload {label}")).detail(err));
                        }
                    }
                }
                DaemonEvent::DroppedLocalImagesRead {
                    images,
                    non_image_paths,
                    in_new_workspace,
                    in_report,
                } => {
                    let mut attached_imgs = 0usize;
                    for (raw, is_png) in images {
                        if self.attach_image_bytes(raw, is_png) {
                            attached_imgs += 1;
                        }
                    }
                    let mut attached_paths = 0usize;
                    if !in_report && !self.is_remote_host() {
                        for path in &non_image_paths {
                            if self.insert_composer_path(path, in_new_workspace) {
                                attached_paths += 1;
                            }
                        }
                    }
                    if attached_imgs > 0 || attached_paths > 0 {
                        if !in_new_workspace && !in_report {
                            self.active_view = ActiveView::Conversation;
                        }
                        if !in_report {
                            self.focus_composer = true;
                            self.cursor_to_end |= attached_paths > 0;
                        }
                        let img_label = plural(attached_imgs, "image");
                        let file_label = plural(attached_paths, "file");
                        self.show_toast(Toast::done(match (attached_imgs, attached_paths) {
                            (_, 0) => format!("Attached {img_label}"),
                            (0, _) => format!("Attached {file_label}"),
                            _ => format!("Attached {img_label} and {file_label}"),
                        }));
                    }
                }
                DaemonEvent::DroppedSidebarFoldersInspected { directories } => {
                    if self.is_remote_host() {
                        self.show_toast(Toast::warning(
                            "Local folders can only create workspaces on the local host",
                        ));
                    } else if !matches!(self.connection, ConnectionState::Connected(_)) {
                        self.show_toast(Toast::warning("Not connected to the daemon"));
                    } else {
                        self.handle_sidebar_dropped_directories(directories);
                    }
                }
                DaemonEvent::ClipboardSyncReceived {
                    origin_id,
                    origin_label,
                    content_hash,
                    text,
                    byte_length,
                    sent_at_ms,
                } => {
                    let decision = self.clipboard_sync.evaluate_inbound(
                        crate::clipboard_sync::InboundClipboardUpdate {
                            origin_id,
                            origin_label,
                            content_hash,
                            text,
                            byte_length,
                            sent_at_ms,
                        },
                        &self.config.clipboard_sync,
                    );
                    match decision {
                        crate::clipboard_sync::InboundDecision::Apply {
                            text,
                            origin_label,
                            ..
                        } => {
                            ctx.copy_text(text.clone());
                            self.clipboard_sync_worker.write_remote_text(text);
                            self.changes.pane(crate::pane::Pane::Sidebar);
                            self.show_toast(Toast::done(format!("Clipboard synced from {origin_label}")));
                        }
                        crate::clipboard_sync::InboundDecision::SkipOversized { .. }
                        | crate::clipboard_sync::InboundDecision::SkipSensitive { .. } => {
                            self.changes.pane(crate::pane::Pane::Sidebar);
                        }
                        _ => {}
                    }
                }
                DaemonEvent::CheckoutStatus(status) => {
                    let cwd = status.cwd.clone();
                    self.checkout_status_requested.remove(&cwd);
                    self.checkout_statuses.insert(cwd.clone(), status);
                    if self.explorer.active_tab == ExplorerTab::Changes
                        && self.selected_directory() == Some(cwd.as_str())
                    {
                        self.sync_explorer_for_selected();
                    }
                }
                DaemonEvent::DiffLoaded { cwd, compare, epoch, files, error, complete } => {
                    if !self.explorer.takes_diff_answer(&cwd, &compare, epoch) {
                        continue;
                    }
                    // What was read before has the lines that these files still lack.
                    if !complete && !self.explorer.diff_files.is_empty() {
                        continue;
                    }
                    self.explorer.diff_resync_pending = false;
                    self.explorer.daemon_diff_answered = true;
                    if error.is_some() {
                        self.explorer.diff_subscribed = None;
                        self.explorer.committed_diff_files.clear();
                    } else if complete {
                        self.explorer.committed_diff_files = files
                            .iter()
                            .map(|f| (f.path.clone(), f.clone()))
                            .collect();
                    }
                    self.explorer.diff_loaded = complete;
                    self.explorer.current_cwd = cwd;
                    with_explorer_state(explorer::view_id(), |view| {
                        view.replace_files(&self.explorer.diff_files, &files);
                    });
                    self.explorer.diff_files = files;
                    self.explorer.diff_error = error;
                    self.explorer.rebuild_diff_index();
                }
                DaemonEvent::DiffListed { cwd, compare, epoch, mut files, incremental } => {
                    if !self.explorer.takes_diff_answer(&cwd, &compare, epoch) {
                        continue;
                    }
                    if incremental && self.explorer.diff_resync_pending {
                        continue;
                    }
                    if !incremental {
                        self.explorer.diff_resync_pending = false;
                    }
                    self.explorer.daemon_diff_answered = true;
                    self.explorer.current_cwd = cwd.clone();
                    self.explorer.diff_error = None;
                    with_explorer_state(explorer::view_id(), |view| {
                        view.replace_files(&self.explorer.diff_files, &files);
                    });
                    let mut prev_by_path: HashMap<String, ParsedDiffFile> =
                        std::mem::take(&mut self.explorer.diff_files)
                            .into_iter()
                            .map(|f| (f.path.clone(), f))
                            .collect();
                    let carry_hydrated = !self.explorer.diff_loaded;
                    let mut needs_full_resync = false;
                    for file in &mut files {
                        if file.is_binary {
                            continue;
                        }
                        if incremental && !file.is_loading() {
                            let source = self
                                .explorer
                                .committed_diff_files
                                .get(&file.path)
                                .or_else(|| prev_by_path.get(&file.path));
                            let expects_hunks = file.additions > 0 || file.deletions > 0;
                            if let Some(prev) = source
                                && !prev.is_loading()
                                && prev.additions == file.additions
                                && prev.deletions == file.deletions
                                && (prev.status.as_deref() == Some("too_large")
                                    || !prev.hunks.is_empty()
                                    || !expects_hunks)
                            {
                                file.hunks = prev.hunks.clone();
                                if prev.status.as_deref() == Some("too_large") {
                                    file.status = prev.status.clone();
                                }
                            } else if expects_hunks {
                                file.status = Some(ParsedDiffFile::LOADING.to_owned());
                                needs_full_resync = true;
                            }
                        } else if carry_hydrated
                            && file.is_loading()
                            && let Some(prev) = prev_by_path.remove(&file.path)
                            && !prev.is_loading()
                            && prev.additions == file.additions
                            && prev.deletions == file.deletions
                            && (!prev.hunks.is_empty() || prev.status.as_deref() == Some("too_large"))
                        {
                            // Preserve speculative local file hunks until daemon bodies overwrite them.
                            file.hunks = prev.hunks;
                            file.status = prev.status;
                        }
                    }
                    self.explorer.diff_files = files;
                    self.explorer.diff_loaded = false;
                    self.explorer.rebuild_diff_index();
                    if needs_full_resync && !self.explorer.diff_resync_pending {
                        let next_epoch = self.explorer.next_diff_epoch();
                        self.explorer.diff_resync_pending = true;
                        self.explorer.committed_diff_files.clear();
                        self.local_diff_pending_file = None;
                        self.send_cmd(UiCommand::FetchDiff {
                            cwd,
                            compare,
                            ignore_whitespace: self.config.hide_whitespace,
                            force: true,
                            epoch: next_epoch,
                        });
                    }
                }
                DaemonEvent::DiffBodies { cwd, compare, epoch, updates } => {
                    if !self.explorer.takes_diff_answer(&cwd, &compare, epoch) {
                        continue;
                    }
                    self.explorer.daemon_diff_answered = true;
                    for (path, hunks) in updates {
                        if let Some(&idx) = self.explorer.diff_index.get(&path)
                            && let Some(file) = self.explorer.diff_files.get_mut(idx)
                        {
                            file.hunks = hunks;
                            if file.is_loading() || file.status.as_deref() == Some("too_large") {
                                file.status = None;
                            }
                        }
                    }
                    self.explorer.diff_version = self.explorer.diff_version.wrapping_add(1);
                }
                DaemonEvent::DiffFinished { cwd, compare, epoch, omitted, error } => {
                    if let Some(error) = error.as_deref().filter(|error| *error != crate::diff_stream::MALFORMED_DIFF) {
                        self.observe_git_failure("Diff stream", true, &format!("Working directory: {cwd}\nComparison: {compare:?}"), error);
                    }
                    if !self.explorer.takes_diff_answer(&cwd, &compare, epoch) {
                        continue;
                    }
                    if error.is_none() && self.explorer.diff_resync_pending {
                        continue;
                    }
                    self.explorer.diff_resync_pending = false;
                    self.explorer.daemon_diff_answered = true;
                    self.explorer.current_cwd = cwd;
                    if error.is_some() {
                        self.explorer.diff_subscribed = None;
                        self.explorer.diff_files.clear();
                        self.explorer.diff_index.clear();
                        self.explorer.committed_diff_files.clear();
                    } else {
                        for file in &mut self.explorer.diff_files {
                            if file.is_loading() {
                                file.status = None;
                            }
                        }
                        for path in omitted {
                            if let Some(&idx) = self.explorer.diff_index.get(&path)
                                && let Some(file) = self.explorer.diff_files.get_mut(idx)
                            {
                                file.status = Some("too_large".to_owned());
                                file.hunks.clear();
                            }
                        }
                        self.explorer.committed_diff_files = self
                            .explorer
                            .diff_files
                            .iter()
                            .map(|f| (f.path.clone(), f.clone()))
                            .collect();
                    }
                    self.explorer.diff_loaded = true;
                    self.explorer.diff_error = error;
                    self.explorer.diff_version = self.explorer.diff_version.wrapping_add(1);
                }
                DaemonEvent::TerminalsListed { cwd, mut terminals } => {
                    if cwd.is_some() && cwd == self.terminal_tabs.cwd {
                        if let Some(workspace) = self.terminal_tabs.workspace.as_deref() {
                            let quick = crate::protocol::QuickTerminalTarget::new(workspace);
                            terminals.retain(|terminal| quick.allows_tab(&terminal.id));
                        }
                        self.terminal_tabs.entries = terminals;
                        let selected = self.terminal_tabs.selected.as_ref();
                        if selected.is_none_or(|id| !self.tab_terminals().any(|terminal| &terminal.id == id)) {
                            let first = self.tab_terminals().next().map(|t| t.id.clone());
                            self.terminal_tabs.selected = first;
                        }
                    }
                }
                DaemonEvent::TerminalsRefused { cwd, error } => {
                    if self.terminal_tabs.cwd.as_ref() == Some(&cwd) {
                        self.terminal_tabs.error = Some(error);
                    }
                }
                DaemonEvent::TerminalCreated { installer: Some(token), result, .. } => {
                    let workspace = self.microvm_install_created(ctx, &token, &result);
                    if workspace.is_some() && workspace == self.terminal_tabs.workspace {
                        match result {
                            Ok(terminal) => {
                                if self.active_view == ActiveView::Terminal {
                                    self.terminal_tabs.selected = Some(terminal.id.clone());
                                }
                                if !self.terminal_tabs.entries.iter().any(|t| t.id == terminal.id) {
                                    self.terminal_tabs.entries.push(terminal);
                                }
                            }
                            Err(error) => self.terminal_tabs.error = Some(error),
                        }
                    }
                    self.poll_microvm_install(ctx);
                }
                DaemonEvent::TerminalCreated { cwd, quick, installer: None, result } => {
                    if let Some(quick) = &quick {
                        self.quick_terminal.created(quick, &result);
                    }
                    if self.terminal_tabs.cwd.as_deref() == Some(cwd.as_str())
                        && quick.as_ref().is_none_or(|target| {
                            self.terminal_tabs
                                .workspace
                                .as_deref()
                                .unwrap_or(cwd.as_str())
                                == target.workspace
                        })
                    {
                        if quick.is_none() {
                            self.terminal_tabs.creating = false;
                        }
                        match result {
                            Ok(terminal) => {
                                if quick.is_none() {
                                    self.terminal_tabs.selected = Some(terminal.id.clone());
                                    if let Some(pane_id) = self.pending_terminal_pane.take()
                                        && let Some(layout) = &mut self.split_layout
                                        && layout.pane_ids().contains(&pane_id)
                                    {
                                        layout.set_pane_content(
                                            pane_id,
                                            Some(PaneContent::terminal(
                                                Some(terminal.id.clone()),
                                                self.terminal_tabs.workspace.clone(),
                                            )),
                                        );
                                        layout.active_pane = pane_id;
                                        self.active_view = ActiveView::Conversation;
                                    }
                                }
                                if !self.terminal_tabs.entries.iter().any(|t| t.id == terminal.id) {
                                    self.terminal_tabs.entries.push(terminal);
                                }
                            }
                            Err(error) if quick.is_none() => {
                                self.pending_terminal_pane = None;
                                self.terminal_tabs.error = Some(error.clone());
                                self.show_toast(Toast::failed("Terminal not created").detail(error));
                            }
                            Err(error) if error == "terminal_id_in_use" => {
                                self.send_cmd(UiCommand::ListTerminals { cwd: Some(cwd) });
                            }
                            Err(_) => {}
                        }
                    }
                }
                DaemonEvent::TerminalClosed { terminal_id, success } => {
                    if success {
                        self.microvm_install_terminal_closed(ctx, &terminal_id);
                        self.remove_terminal_tab(&terminal_id);
                    } else if self.terminal_tabs.entries.iter().any(|t| t.id == terminal_id) {
                        self.show_toast(Toast::failed("Could not close the terminal"));
                    }
                }
                DaemonEvent::TerminalFrame { generation, frame } => self.apply_terminal_frame(generation, frame),
                DaemonEvent::TerminalResumed {
                    generation,
                    stream_epoch,
                    stream_offset,
                } => self.apply_terminal_resumed(generation, stream_epoch, stream_offset),
                DaemonEvent::TerminalEnded { generation, error } => {
                    let slot = self.slot_for_terminal_generation(generation);
                    if let Some(slot) = slot {
                        let quick = slot == TerminalSlot::Quick;
                        let is_split = matches!(slot, TerminalSlot::SplitPane(_));
                        let dock = self.dock_for_slot_mut(slot);
                        #[cfg(hexu_ui_ghostty)]
                        if !dock.ready {
                            // Nothing arrived, so the error takes the place of the empty screen.
                            dock.grid = None;
                        }
                        dock.ready = false;
                        dock.reconnecting = false;
                        dock.stream_cursor = None;
                        dock.pending_input.clear();
                        let id = dock.observing.clone();
                        match error {
                            Some(error) if !quick || error != "Terminal not found" => {
                                dock.error = Some(error);
                            }
                            _ => {
                                if let Some(id) = id {
                                    self.microvm_install_terminal_closed(ctx, &id);
                                    self.remove_terminal_tab(&id);
                                }
                            }
                        }
                        if is_split {
                            self.changes.pane(crate::pane::Pane::Conversation);
                        }
                    }
                }

                DaemonEvent::McpClientReply { request_id, reply } => {
                    if self.mcp_settings.receive(&request_id, reply) {
                        ctx.request_repaint();
                    }
                }
                DaemonEvent::PluginsListed(list) => {
                    self.gallery.files.scan(ctx, &list, crate::local_diff::is_local_daemon(&self.daemon_url));
                    self.gallery.revision = Default::default();
                    self.changes.pane(crate::pane::Pane::Conversation);
                    plugins_dirty = true;
                    let had_accounts = self.has_plugin(crate::accounts::PLUGIN);
                    let had_aliases = self.has_plugin("alias");
                    self.aot_plugins.invalidate_changed(&self.plugins, &list);
                    self.plugins = list;
                    self.plugins_revision = self.plugins_revision.wrapping_add(1);
                    if had_accounts && !self.has_plugin(crate::accounts::PLUGIN) {
                        self.subscriptions = Default::default();
                        self.subscriptions_revision = self.subscriptions_revision.wrapping_add(1);
                        self.subscriptions_refreshing = false;
                        self.account_dialog = None;
                    }
                    if had_aliases && !self.has_plugin("alias") {
                        self.aliases.aliases.clear();
                        self.aliases.revision.clear();
                    }
                    self.check_manager_bundle(ctx);
                    self.plugins_listed = true;
                    self.plugin_view_ready();
                    if !self.has_plugin("cleanup") {
                        self.cleanup_initial_scanned = false;
                    }
                    // Standard Paseo lists the board as a plugin without a dedicated capability.
                    let board = self.has_plugin(crate::board::PLUGIN);
                    if let ConnectionState::Connected(info) = &mut self.connection
                        && !info.is_hexu_daemon()
                        && info.features.plugin_subscriptions
                    {
                        info.features.workspace_board = board;
                    }
                    self.changes.pane(crate::pane::Pane::Explorer);
                    self.changes.pane(crate::pane::Pane::Sidebar);
                    for sub in std::mem::take(&mut self.aot_subs_lost) {
                        self.aot_subs.remove(&sub);
                    }
                }
                DaemonEvent::PluginCatalogLoaded(list) => {
                    self.plugin_catalog = list;
                    self.gallery.revision = Default::default();
                    self.changes.pane(crate::pane::Pane::Conversation);
                }
                DaemonEvent::PluginLogsLoaded { plugin_id, entries } => {
                    self.plugin_logs.insert(plugin_id, entries);
                }
                DaemonEvent::ProjectsListed(list) => {
                    self.projects.clear();
                    self.project_by_root.clear();
                    for prj in list {
                        let root = prj.project_root_path.trim_end_matches('/').to_owned();
                        if !root.is_empty() {
                            self.project_by_root.insert(root, prj.project_id.clone());
                        }
                        self.projects.insert(prj.project_id.clone(), prj);
                    }
                    // Apply custom project names to already-loaded agents.
                    for entry in self.agents.values_mut().chain(self.graph.archived.values_mut()) {
                        let cwd = entry.snapshot.cwd.trim_end_matches('/');
                        if let Some(pid) = self.project_by_root.get(cwd)
                            && let Some(prj) = self.projects.get(pid)
                        {
                            entry.project_label = prj.effective_name().to_owned();
                        }
                    }
                    self.graph.invalidate_projects();
                    self.projects_changed();
                }
                DaemonEvent::ProjectUpsert(prj) => {
                    let pid = prj.project_id.clone();
                    self.project_by_root.retain(|_, existing| existing != &pid);
                    let root = prj.project_root_path.trim_end_matches('/').to_owned();
                    if !root.is_empty() {
                        self.project_by_root.insert(root.clone(), pid.clone());
                    }
                    let label = prj.effective_name().to_owned();
                    self.projects.insert(pid.clone(), prj);
                    if !root.is_empty() {
                        for entry in self.agents.values_mut().chain(self.graph.archived.values_mut()) {
                            if entry.snapshot.cwd.trim_end_matches('/') == root {
                                entry.project_label.clone_from(&label);
                            }
                        }
                    }
                    self.graph.invalidate_projects();
                    self.projects_changed();
                }
                DaemonEvent::ProjectRemoved(project_id) => {
                    self.projects.remove(&project_id);
                    self.project_by_root.retain(|_, existing| existing != &project_id);
                    if let Some((old_uri, _)) = self.project_icons.remove(&project_id) {
                        ctx.forget_image(&old_uri);
                        self.project_icons_version = self.project_icons_version.wrapping_add(1);
                    }
                    self.project_icon_colors.remove(&project_id);
                    self.graph.invalidate_projects();
                    self.projects_changed();
                }
                DaemonEvent::ProjectIconLoaded {
                    project_id,
                    mime_type,
                    bytes,
                    color,
                } => {
                    let ext = if mime_type.contains("svg") {
                        "svg"
                    } else if mime_type.contains("jpeg") || mime_type.contains("jpg") {
                        "jpg"
                    } else if mime_type.contains("webp") {
                        "webp"
                    } else {
                        "png"
                    };
                    self.project_icons_version = self.project_icons_version.wrapping_add(1);
                    let uri = format!(
                        "bytes://paseo-prj-icon-{project_id}-{}.{ext}",
                        self.project_icons_version
                    );
                    if let Some(color) = color {
                        self.project_icon_colors.insert(project_id.clone(), color);
                    } else {
                        self.project_icon_colors.remove(&project_id);
                    }
                    if let Some((old_uri, _)) = self.project_icons.insert(project_id, (uri, bytes)) {
                        ctx.forget_image(&old_uri);
                    }
                    self.graph.invalidate_projects();
                    self.sidebar_tree.mark_dirty();
                }
                DaemonEvent::ProjectIconCleared(project_id) => {
                    if let Some((old_uri, _)) = self.project_icons.remove(&project_id) {
                        ctx.forget_image(&old_uri);
                        self.project_icons_version = self.project_icons_version.wrapping_add(1);
                    }
                    self.project_icon_colors.remove(&project_id);
                    self.graph.invalidate_projects();
                    self.sidebar_tree.mark_dirty();
                }
                DaemonEvent::PluginRpcResponse {
                    plugin_id,
                    method,
                    refresh_usage,
                    output,
                } => {
                    if plugin_id == "sortie" && method == "sessions.list"
                        && let Some(warm) = &mut self.sidebar_prefetch.sortie
                        && std::mem::take(&mut warm.awaiting)
                    {
                        if let Some(call) = warm.waiting_call.take() {
                            self.answer_sortie_prefetch(call, Ok(output));
                        } else {
                            warm.reply = Some(output);
                        }
                    } else {
                        self.handle_plugin_rpc_response(&plugin_id, &method, refresh_usage, output);
                    }
                }
                DaemonEvent::PluginRpcFailed {
                    plugin_id,
                    method,
                    refresh_usage,
                    reason,
                } => {
                    let reads_accounts =
                        crate::plugins::canonical_plugin_id(&plugin_id) == "subscriptions" && method == "subscriptions.state";
                    if plugin_id == "sortie" && method == "sessions.list"
                        && let Some(warm) = &mut self.sidebar_prefetch.sortie
                        && std::mem::take(&mut warm.awaiting)
                    {
                        if let Some(call) = warm.waiting_call.take() {
                            self.answer_sortie_prefetch(call, Err(reason));
                        }
                    } else if reads_accounts && refresh_usage {
                        if std::mem::take(&mut self.subscriptions_refreshing) {
                            self.subscriptions_revision =
                                self.subscriptions_revision.wrapping_add(1);
                        }
                        self.show_toast(Toast::failed("Could not refresh usage").detail(reason));
                    } else if reads_accounts {
                        // The accounts last read stay, and the next ping asks again.
                        log::warn!("could not read the subscription accounts");
                        // Without any, the open page would only say that there are none.
                        if self.active_view == ActiveView::Subscriptions
                            && self.subscriptions.accounts.is_empty()
                        {
                            self.show_toast(Toast::failed("Could not load the accounts").detail(match reason.as_str() {
                                "timed out" => "The daemon took too long",
                                _ => "Refresh the page to try again",
                            }));
                        }
                    } else if method == "stuck.purge" {
                        self.restore_purged(&reason);
                    } else if method == "stuck.list" {
                        self.cleanup.claude_scan_failed |= std::mem::take(&mut self.cleanup.scanning);
                        if self.active_view == ActiveView::Cleanup {
                            self.show_toast(Toast::failed("Could not scan the transcripts").detail(reason));
                        } else {
                            log::warn!("could not scan for stuck subagents: {reason}");
                        }
                    } else if method == "cleanup.missing_paths" {
                        // Older plugins lack it. The lists only leave out that a folder is missing.
                        log::info!("could not look for missing folders: {reason}");
                    } else if method == "settings.aliases.write" {
                        if self.aliases.is_saving() {
                            self.alias_not_saved(&reason);
                        } else {
                            self.show_toast(Toast::failed("Aliases not saved").detail(reason));
                        }
                    } else if method == "yolo.status" {
                        log::warn!("could not ask yolo plugin for its state: {reason}");
                    } else if method == "yolo.disable" {
                        self.show_toast(Toast::failed("The yolo plugin is still on").detail(reason));
                    } else if crate::plugins::same_plugin_id(&plugin_id, crate::accounts::PLUGIN) && method == "subscriptions.agents.account" {
                        self.finish_account_switch(true);
                        self.show_toast(Toast::failed("Account not switched").detail(reason));
                        if matches!(self.connection, ConnectionState::Connected(_)) {
                            self.send_cmd(UiCommand::PluginRpc {
                                plugin_id: self.resolve_plugin_id(crate::accounts::PLUGIN),
                                method: "subscriptions.state".into(),
                                input: json!({ "refreshUsage": false }),
                            });
                        }
                    } else if crate::plugins::same_plugin_id(&plugin_id, crate::accounts::PLUGIN) {
                        self.account_answered(&method, Err(&reason));
                    } else if method == "settings.aliases.read" {
                        log::info!("could not read the aliases: {reason}");
                        if self.active_view == ActiveView::Aliases {
                            self.show_toast(Toast::failed("Could not load the aliases").detail(&reason));
                        }
                        self.aliases.load_error = Some(reason);
                    } else {
                        let name = self.plugin_name(&plugin_id);
                        self.show_toast(Toast::failed(format!("{name} could not do this")).detail(reason));
                    }
                }
                DaemonEvent::PluginSettingsChanged {
                    plugin_id,
                    settings_id,
                } => {
                    if crate::plugins::canonical_plugin_id(&plugin_id) == "alias" && settings_id == "aliases" {
                        self.read_aliases();
                    }
                }
                DaemonEvent::PluginNotification(notification) => self.plugin_notification(notification),
                DaemonEvent::SchedulesListed(list) => {
                    self.schedules.items = list;
                    self.changes.pane(crate::pane::Pane::Sidebar);
                    self.schedules.loaded = true;
                    self.schedules.loading = false;
                    self.schedules.error = None;
                    self.changes.pane(crate::pane::Pane::Composer);
                }
                DaemonEvent::SchedulesFailed(err) => {
                    self.schedules.loading = false;
                    self.schedules.error = Some(err);
                }
                DaemonEvent::ScheduleSaved(Ok(schedule)) => {
                    let saving = self.schedules.saving_seq.take();
                    let matches_open = self.schedules.editor.as_ref()
                        .is_some_and(|editor| Some(editor.save_seq) == saving);
                    if matches_open {
                        self.schedules.editor = None;
                    }
                    let existing = self.schedules.items.iter_mut().find(|s| s.id == schedule.id);
                    match existing {
                        Some(existing) => *existing = schedule,
                        None => self.schedules.items.push(schedule),
                    }
                    self.changes.pane(crate::pane::Pane::Composer);
                    self.show_toast(Toast::done("Schedule saved"));
                }
                DaemonEvent::ScheduleSaved(Err(reason)) => self.schedule_save_failed(reason),
                DaemonEvent::ScheduleUpdated { schedule, runs } => {
                    let id = schedule.id.clone();
                    self.schedules.pending_actions.remove(&id);
                    if let Some(existing) = self.schedules.items.iter_mut().find(|s| s.id == id) {
                        *existing = schedule;
                    } else {
                        self.schedules.items.push(schedule);
                    }
                    if let Some(runs) = runs {
                        let entry = self.schedules.logs.entry(id).or_default();
                        entry.runs = runs;
                        entry.loaded = true;
                        entry.loading = false;
                        entry.error = None;
                    }
                    self.schedules.loaded = true;
                    self.schedules.error = None;
                    self.changes.pane(crate::pane::Pane::Composer);
                }
                DaemonEvent::ScheduleDeleted(id) => {
                    self.schedules.pending_actions.remove(&id);
                    self.schedules.items.retain(|s| s.id != id);
                    self.schedules.logs.remove(&id);
                    self.changes.pane(crate::pane::Pane::Composer);
                    self.show_toast(Toast::done("Schedule deleted"));
                }
                DaemonEvent::ScheduleLogsLoaded { schedule_id, runs } => {
                    let entry = self.schedules.logs.entry(schedule_id).or_default();
                    entry.runs = runs;
                    entry.loaded = true;
                    entry.loading = false;
                    entry.error = None;
                }
                DaemonEvent::ScheduleLogsFailed {
                    schedule_id,
                    reason,
                } => {
                    let entry = self.schedules.logs.entry(schedule_id).or_default();
                    entry.loading = false;
                    entry.error = Some(reason);
                }
                DaemonEvent::ScheduleActionFailed {
                    schedule_id,
                    reason,
                } => {
                    self.schedule_action_failed(&schedule_id, reason);
                }
                DaemonEvent::DictationAck {
                    dictation_id,
                    ack_seq,
                } => {
                    let acts = self.dictation.on_ack(&dictation_id, ack_seq);
                    self.apply_dictation_actions(ctx, acts);
                }
                DaemonEvent::DictationFinishAccepted {
                    dictation_id,
                    timeout_ms,
                } => {
                    self.dictation
                        .on_finish_accepted(&dictation_id, timeout_ms);
                }
                DaemonEvent::DictationPartial { dictation_id, text } => {
                    self.dictation.on_partial(&dictation_id, text);
                    if self.manager.dictation.open {
                        self.manager.log.heard(&self.dictation.partial_text);
                    }
                }
                DaemonEvent::DictationFinal { dictation_id, text } => {
                    if self.dictation.stream_id() == Some(&dictation_id) {
                        let action = self.dictation.on_final(&dictation_id, text);
                        if action.is_none() {
                            self.manager.dictation.auto_send_on_final = false;
                        }
                        self.apply_dictation_actions(ctx, action.into_iter().collect());
                    }
                }
                DaemonEvent::DictationError {
                    dictation_id,
                    error,
                    retryable,
                } => {
                    if self.dictation.stream_id() == Some(&dictation_id) {
                        self.manager.dictation.auto_send_on_final = false;
                        let action = self.dictation.on_error(&dictation_id, error.clone(), retryable);
                        if !self.vibe.active
                            && matches!(
                                self.dictation.phase,
                                crate::dictation::DictationPhase::Error(_)
                            )
                        {
                            self.dictation.phase = crate::dictation::DictationPhase::Muted;
                        }
                        self.apply_dictation_actions(ctx, action.into_iter().collect());
                        if !self.vibe.active {
                            self.show_toast(Toast::failed("Dictation stopped").detail(error));
                        }
                        self.changes.everything();
                        ctx.request_repaint();
                    }
                }
                DaemonEvent::BrowserHostRegistered { label } => {
                    self.browser.registered_host_label = Some(label);
                }
                DaemonEvent::DaemonGitFailure { operation, git_operation, context, error } => {
                    self.observe_git_failure(&operation, git_operation, &context, &error);
                }
                DaemonEvent::ErrorBanner(err) => {
                    self.show_toast(Toast::failed("The daemon could not do this").detail(err));
                }
                DaemonEvent::MessageAnswered { client_message_id, queued, error } => {
                    if error.is_some() {
                        self.forget_manager_prompt(&client_message_id);
                    }
                    self.finish_manager_message(ctx, &client_message_id, error.as_deref());
                    self.finish_goal_request(&client_message_id, error.as_deref());
                    let sent = self.unanswered.remove(&client_message_id);
                    match (sent, error) {
                        (Some(entry), Some(error)) => {
                            self.restore_failed_send(&client_message_id, entry, false, &error);
                        }
                        (Some(entry), None) if queued => {
                            self.unsend_row(&entry.agent_id, &client_message_id);
                        }
                        _ => {}
                    }
                }
                DaemonEvent::AgentControlAnswered { request_id, error, notice } => {
                    self.finish_control_request(&request_id, error, notice);
                }
                DaemonEvent::ProviderSwitchAnswered {
                    client_message_id,
                    queued,
                    committed,
                    error,
                } => {
                    if error.is_some() {
                        self.forget_manager_prompt(&client_message_id);
                    }
                    let sent = self.unanswered.remove(&client_message_id);
                    if let Some(entry) = sent {
                        self.in_flight_switches.remove(&entry.agent_id);
                        if let Some(error) = error {
                            self.restore_failed_send(&client_message_id, entry, committed, &error);
                        } else if queued {
                            self.unsend_row(&entry.agent_id, &client_message_id);
                        }
                    }
                }
            }
            if let Some((before, id)) = updated {
                if let Some(entry) = &before {
                    self.observe_manager_status(ctx, &id, &entry.snapshot);
                }
                self.note_agent_update(&id, before);
            }
            if batch_iter.len() == 0
                && (processed >= max_events || budget_start.elapsed() >= max_budget)
            {
                if !rx.is_empty() {
                    ctx.request_repaint();
                }
                break;
            }
            next = batch_iter.next().or_else(|| rx.try_recv().ok());
        }

        if budget_snapshot {
            self.check_agent_budgets(self.agents.keys().cloned().collect::<Vec<_>>());
        } else if !budget_updates.is_empty() {
            self.check_agent_budgets(budget_updates);
        }
        if agents_dirty {
            self.rebuild_sorted_agents();
            self.reopen_working_tabs();
            workspaces_dirty = true;
        }
        if (agents_dirty || plugins_dirty)
            && self.use_builtin_cleanup()
            && !self.cleanup_initial_scanned
            && !self.agents.is_empty()
            && self.plugins_listed
            && self.has_plugin("cleanup")
        {
            self.cleanup_initial_scanned = true;
            if self.active_view == ActiveView::Cleanup {
                self.trigger_cleanup_scan();
            } else {
                self.trigger_claude_cleanup_scan();
            }
        }
        if workspaces_dirty {
            self.rebuild_sorted_workspaces();
            if restored && let Some(workspace_id) = self.open_when_back.take() {
                self.select_workspace(workspace_id);
            }
            // Sync selected_workspace_id from selected_agent_id if needed.
            if self.selected_workspace_id.is_none()
                && let Some(ref aid) = self.selected_agent_id
                && self.pinned_manager_agent() != Some(aid.as_str())
                && let Some(ws_id) = self
                    .agents
                    .get(aid)
                    .and_then(|a| a.snapshot.workspace_id.clone())
            {
                self.selected_workspace_id = Some(ws_id);
            }
        }
        if listed {
            match std::mem::replace(&mut self.on_agents, OnAgents::Nothing) {
                OnAgents::OpenFirst => self.open_first_later = !self.open_first(),
                OnAgents::RestoreView => self.load_restored_view(),
                OnAgents::Nothing => {}
            }
        } else if workspaces_listed && std::mem::take(&mut self.open_first_later) {
            self.open_first();
        }
        if listed || workspaces_listed || agents_dirty || workspaces_dirty {
            self.resolve_pending_deep_link(listed, workspaces_listed);
        }
        if warm {
            self.queue_timelines();
        }
        // Apply disconnects and newer inventories before a completed install.
        if pending_manager && rx.is_empty() {
            self.poll_manager_bundle();
        }
        self.drain_pending_isolated_browser_open(ctx);
        true
    }

    /// Opens the first workspace or agent, unless something is open. False if there is none yet.
    fn open_first(&mut self) -> bool {
        if self.selected_agent_id.is_some()
            || self.selected_workspace_id.is_some()
            || self.active_view != ActiveView::Conversation
        {
            return true;
        }
        if let Some(first) = self.sorted_workspace_ids.first().cloned() {
            self.select_workspace(first);
        } else if let Some(first) = self.listed_agent_ids.first().cloned() {
            self.select_agent(first);
        } else {
            return false;
        }
        true
    }

    /// Fetches data for the restored view once agents are known.
    pub(super) fn load_restored_view(&mut self) {
        let view = self.active_view;
        for id in self.open_tabs.clone() {
            if !self.agents.contains_key(&id) {
                self.forget_tab(&id);
            }
        }
        // The list ends after the 200 latest agents. An older one can return to it, still closed.
        if self.closed_tabs.len() > MAX_CLOSED_TABS {
            self.closed_tabs.retain(|id| self.agents.contains_key(id));
        }
        self.reopen_working_tabs();
        // The agent snapshot can arrive before the workspace snapshot.
        self.tab_order.retain(|_, ids| {
            ids.retain(|id| self.agents.contains_key(id));
            !ids.is_empty()
        });
        self.tab_groups.prune(|id| self.agents.contains_key(id));
        self.broadcast.prune(|id| self.agents.contains_key(id));
        if let Some(mut layout) = self.split_layout.take() {
            if layout.prune(|id| self.agents.contains_key(id)) {
                let visible = layout.visible_agents();
                self.split_layout = Some(layout);
                for id in visible {
                    if !self
                        .timelines
                        .get(&id)
                        .is_some_and(|tl| tl.fetching || (tl.loaded && tl.current))
                    {
                        self.fetch_timeline(&id);
                    }
                }
            }
        }
        self.sync_explorer_after_agent_selection();
        self.open_view(view);
        self.subscribe_timelines();
    }

    fn record_skill_read(&mut self, agent: &str, item: &TimelineItem, timestamp: &str, provider: &str) -> bool {
        let Some((path, call, output_bytes)) = observed_skill_read(item) else {
            return false;
        };
        let entry = self.agents.get(agent);
        let context = crate::skills::ReadContext {
            project: entry.map(|entry| entry.project_label.as_str()),
            provider: if provider.is_empty() {
                entry.map(|entry| entry.snapshot.provider.as_str())
            } else {
                Some(provider)
            },
            output_bytes,
        };
        self.skills.observe_read(path, agent, call, timestamp, context)
    }

    /// Whether the panels show a workspace only in the list of the sidebar.
    fn only_lists(&self, workspace: &str) -> bool {
        let is_in_it = |id: &String| {
            self.agents.get(id).is_some_and(|entry| entry.snapshot.workspace_id.as_deref() == Some(workspace))
        };
        self.workspaces.contains_key(workspace)
            && self.selected_workspace_id.as_deref() != Some(workspace)
            && !self.selected_agent_id.iter().chain(&self.split_visible_agents()).any(is_in_it)
    }

    /// Notes that another history of an agent changes what shows it.
    pub(super) fn note_history(&mut self, agent: &str) {
        use crate::pane::Pane;
        self.changes.rows(agent, 0);
        self.note_hover_history(agent);
        if self.shows_conversation(agent) {
            [Pane::Composer, Pane::Explorer, Pane::Tabs].into_iter().for_each(|pane| self.changes.pane(pane));
        } else if self.explorer_workspace_id().is_some_and(|ws| {
            self.agents
                .get(agent)
                .and_then(|a| a.snapshot.workspace_id.as_deref())
                == Some(ws)
        }) && self
            .timelines
            .get(agent)
            .is_some_and(|tl| !tl.task_items().is_empty())
        {
            self.changes.pane(Pane::Explorer);
        }
    }

    /// Marks UI regions changed by an agent update relative to `before`.
    fn note_agent_update(&mut self, id: &str, before: Option<AgentEntry>) {
        let (Some(mut before), Some(entry)) = (before, self.agents.get(id)) else {
            self.changes.everything();
            return;
        };
        let now = &entry.snapshot;
        let mut was = std::mem::take(&mut before.snapshot);
        was.updated_at.clone_from(&now.updated_at);
        was.last_usage.clone_from(&now.last_usage);
        was.session_metrics.clone_from(&now.session_metrics);
        let is_named_as_before = before.project_label == entry.project_label && before.project == entry.project;
        let is_shown = self.shows_conversation(id)
            || self.subagents.owner(id).is_some()
            || !self.subagents.of(id).is_empty();
        // Without an open conversation the agents are listed in its place.
        if !is_named_as_before || self.selected_agent_id.is_none() || is_shown && was != *now {
            self.changes.everything();
            return;
        }
        if is_shown {
            self.changes.pane(crate::pane::Pane::Composer);
            // Last turn footer shows what it used (`timeline.rs` dirties `turn_start` separately).
            if let Some(tl) = self.timelines.get(id) {
                let start = tl.last_user_index(tl.rows.len()).unwrap_or(0);
                let footer = tl.rows[start..]
                    .iter()
                    .rposition(|row| {
                        matches!(row.kind, TimelineRowKind::Assistant { .. })
                            || !row.turn_metrics.is_empty()
                    })
                    .map_or_else(|| tl.rows.len().saturating_sub(1), |offset| start + offset);
                self.changes.rows(id, footer);
            }
        } else if was != *now {
            was.status.clone_from(&now.status);
            was.last_error.clone_from(&now.last_error);
            was.last_user_message_at.clone_from(&now.last_user_message_at);
            was.requires_attention = now.requires_attention;
            was.attention_reason.clone_from(&now.attention_reason);
            was.background_work = now.background_work;
            was.waiting_on = now.waiting_on;
            if was != *now {
                self.changes.everything();
                return;
            }
            self.changes.pane(crate::pane::Pane::Tabs);
            if self.explorer.active_tab == ExplorerTab::Tasks
                && self.explorer_workspace_id().is_some()
                && entry.snapshot.workspace_id.as_deref() == self.explorer_workspace_id()
            {
                self.changes.pane(crate::pane::Pane::Explorer);
            }
        }
        let entry = &self.agents[id];
        self.changes.listed(id, entry.snapshot.workspace_id.as_deref());
    }
}
