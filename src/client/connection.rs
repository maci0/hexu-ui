#[cfg(test)]
mod tests;

use super::backend::{Exit, Link};
use super::bootstrap::{AUX_DAEMON_CONFIG, AUX_PROVIDERS};
use super::commands::{command_error, encode_command, refuse};
use super::events::emit;
use super::inbound::handle_inbound_text;
use super::relay::spawn_add_relay_to_remote;
use super::requests::{
    PluginRpcRequest, Requests, ScheduleRequest, TerminalObservation, TerminalsWatch,
    UnansweredMessage, is_subscriptions_usage_refresh,
};
use super::snapshot::{CachedDirectory, CachedWorkspaceRow, load_sqlite_snapshot, save_sqlite_snapshot_async};
use super::streams::handle_inbound_frame;
use super::tp::handle_inbound_tp_ref;
use super::uploads::{
    PendingFileUpload, PreparedUploadOutcome, prepare_upload_on_worker,
    spawn_inspect_dropped_sidebar_folders, spawn_read_dropped_local_images, stream_prepared_upload,
};
use super::{
    CONNECTION_DROPPED, DaemonEvent, UiCommand, deliver, next_req_id, now_millis, shown_address,
};
use crate::alerts;
use crate::ask::Ask;
use crate::connection::MISSING_RELAY_KEY;
use crate::daemon_socket::DaemonSocket;
use crate::display::error_text;
use crate::protocol::{
    AgentSnapshot, ProjectPlacement, WorkspaceDescriptor, build_apply_agent_options_for_provider,
    build_branch_suggestions, build_checkout_status, build_clipboard_sync_publish,
    build_directory_suggestions, build_fetch_agent, build_file_explorer_read_image,
    build_github_search_repositories, build_hello_with_device, build_lan_discovery_list,
    build_lan_pairing_cancel, build_lan_pairing_start, build_lan_pairing_submit_pin,
    build_permission_response, build_plugin_rpc_invoke, build_plugin_rpc_subscribe,
    build_provider_controls_list, build_schedule_delete, build_schedule_logs, build_schedule_pause,
    build_schedule_resume, build_schedule_run_once, build_schedule_save, build_send_message,
    build_session_ping, build_set_agent_feature_for_provider, build_set_daemon_config,
    build_set_event_subscriptions_with_clipboard, build_set_mode_for_provider,
    build_set_model_for_provider, build_set_thinking_for_provider, hello_close_message,
};
use crate::turbopaseo::{TpC2sOp, TurbopaseoClientSession, agent_action, simple_req};
use base64::Engine as _;
use crossbeam_channel::Sender;
use serde_json::json;
use std::hash::{BuildHasher, Hasher, RandomState};
use crate::time::{Duration, Instant};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

/// History entries per agent-graph fetch.
const HISTORY_PAGE: u32 = 400;
/// Pages of 200 archived agents that the agent graph shows.
const ARCHIVE_PAGES: usize = 2;
/// Further pages, as long as they have agents that were active after the last look.
const NEW_ARCHIVE_PAGES: usize = 8;

/// Maximum time without any inbound frame from a previously responsive daemon before
/// treating the connection as blackholed (e.g. Wi-Fi <-> hotspot IP change) and reconnecting.
const STALE_PEER_TIMEOUT: Duration = Duration::from_secs(6);
/// After detecting a system sleep/wake clock jump, wait at most this long for the probe pong
/// before tearing down the half-open socket and reconnecting immediately.
const WAKE_PROBE_TIMEOUT: Duration = Duration::from_secs(3);
/// Wall-clock vs monotonic-clock divergence or tick pause threshold indicating system suspend.
const SLEEP_WAKE_JUMP_MS: u64 = 4_000;
const SLEEP_WAKE_TICK_GAP: Duration = Duration::from_secs(5);
/// Delay after sign-in before sending the first keepalive/RTT probe so latency appears promptly.
const INITIAL_KEEPALIVE_DELAY: Duration = Duration::from_secs(1);
/// Coalesced heartbeat + RTT ping cadence while the window is focused.
const FOCUSED_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(15);
/// Coalesced heartbeat + RTT ping cadence while the window is unfocused/idle (within NAT budgets).
const IDLE_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(30);

/// Wait before the first retry. Each further failure doubles it.
const FIRST_RETRY: Duration = Duration::from_millis(250);
/// Longest wait for a daemon on this machine, which is usually just restarting.
const MAX_LOCAL_RETRY: Duration = Duration::from_secs(5);
/// Longest wait for another host, which can be off for hours.
const MAX_REMOTE_RETRY: Duration = Duration::from_secs(30);

fn next_retry(wait: Duration, url: &str) -> Duration {
    let max = if crate::cua::shm::is_local_daemon_url(url) { MAX_LOCAL_RETRY } else { MAX_REMOTE_RETRY };
    (wait * 2).min(max)
}

/// Shortens the wait by up to a quarter, so that windows do not all return to a restarted host at once.
fn jittered(wait: Duration, random: u64) -> Duration {
    wait * (75 + (random % 26) as u32) / 100
}

/// Why the wait for the next attempt to connect ended.
enum Wake {
    /// The time is up, or the user came back to the window.
    Retry,
    /// The machine was suspended, so earlier failures say nothing about the network now.
    Resumed,
    Reconnect { url: String, password: Option<String> },
    WindowClosed,
}

/// Answers commands while offline. Only those named in [`Wake`] end the wait early.
///
/// When `wait` is `None` (unrecoverable address error such as a missing relay key), no timer is
/// armed at all so the task stays at 0 Hz wakeups until a reconnect command or window close.
/// When `wait` is `Some(duration)`, only that single retry deadline is armed (no 1 Hz poll).
async fn wait_offline(
    wait: Option<Duration>,
    cmd_rx: &mut mpsc::UnboundedReceiver<UiCommand>,
    requests: &mut Requests,
    event_tx: &Sender<DaemonEvent>,
    egui_ctx: &egui::Context,
) -> Wake {
    let Some(wait) = wait else {
        loop {
            match cmd_rx.recv().await {
                None => return Wake::WindowClosed,
                Some(UiCommand::Reconnect { url, password }) => {
                    return Wake::Reconnect { url, password };
                }
                Some(cmd) => handle_offline_command(cmd, requests, event_tx, egui_ctx),
            }
        }
    };
    let (started_mono, started_wall_ms) = (Instant::now(), now_millis());
    let sleep = tokio::time::sleep(wait);
    tokio::pin!(sleep);
    loop {
        tokio::select! {
            () = &mut sleep => {
                let (now_mono, now_wall_ms) = (Instant::now(), now_millis());
                if detect_sleep_wake_jump_after(started_mono, now_mono, started_wall_ms, now_wall_ms, wait) {
                    return Wake::Resumed;
                }
                return Wake::Retry;
            }
            cmd = cmd_rx.recv() => match cmd {
                None => return Wake::WindowClosed,
                Some(UiCommand::Reconnect { url, password }) => return Wake::Reconnect { url, password },
                Some(cmd) => {
                    let was_focused = requests.presence.focused;
                    handle_offline_command(cmd, requests, event_tx, egui_ctx);
                    if requests.presence.focused && !was_focused {
                        let (now_mono, now_wall_ms) = (Instant::now(), now_millis());
                        if detect_wall_clock_jump(started_mono, now_mono, started_wall_ms, now_wall_ms) {
                            return Wake::Resumed;
                        }
                        return Wake::Retry;
                    }
                }
            }
        }
    }
}

/// Answers commands while it waits. Only those named in [`Wake`] end the wait early.
async fn wait_to_retry(
    wait: Duration,
    cmd_rx: &mut mpsc::UnboundedReceiver<UiCommand>,
    requests: &mut Requests,
    event_tx: &Sender<DaemonEvent>,
    egui_ctx: &egui::Context,
) -> Wake {
    wait_offline(Some(wait), cmd_rx, requests, event_tx, egui_ctx).await
}

fn closed_reason(handshake_accepted: bool) -> &'static str {
    if handshake_accepted {
        "The daemon closed the connection"
    } else {
        "The daemon closed the connection during sign-in. Check the host's daemon logs and try again."
    }
}

/// Detects wall-clock advance relative to monotonic time (e.g. Linux `CLOCK_MONOTONIC` pausing
/// during system suspend).
fn detect_wall_clock_jump(
    last_mono: Instant,
    now_mono: Instant,
    last_wall_ms: u64,
    now_wall_ms: u64,
) -> bool {
    let mono_elapsed = now_mono.saturating_duration_since(last_mono);
    let wall_elapsed_ms = now_wall_ms.saturating_sub(last_wall_ms);
    let mono_ms = mono_elapsed.as_millis().min(u128::from(u64::MAX)) as u64;
    wall_elapsed_ms > mono_ms.saturating_add(SLEEP_WAKE_JUMP_MS)
}

/// Detects a system sleep/wake transition across an arbitrary expected sleep duration, checking
/// both wall-vs-monotonic divergence and excessive monotonic overshoot beyond `expected_span`.
fn detect_sleep_wake_jump_after(
    last_mono: Instant,
    now_mono: Instant,
    last_wall_ms: u64,
    now_wall_ms: u64,
    expected_span: Duration,
) -> bool {
    let mono_elapsed = now_mono.saturating_duration_since(last_mono);
    if mono_elapsed >= expected_span.saturating_add(SLEEP_WAKE_TICK_GAP) {
        return true;
    }
    detect_wall_clock_jump(last_mono, now_mono, last_wall_ms, now_wall_ms)
}

/// Detects a system sleep/wake transition from either wall-clock advance relative to monotonic
/// time (Linux `CLOCK_MONOTONIC` pauses during suspend) or a large monotonic gap between 1s ticks.
fn detect_sleep_wake_jump(
    last_mono: Instant,
    now_mono: Instant,
    last_wall_ms: u64,
    now_wall_ms: u64,
) -> bool {
    detect_sleep_wake_jump_after(last_mono, now_mono, last_wall_ms, now_wall_ms, Duration::ZERO)
}

/// Adaptive keepalive interval based on window focus state.
const fn adaptive_keepalive_interval(focused: bool) -> Duration {
    if focused {
        FOCUSED_KEEPALIVE_INTERVAL
    } else {
        IDLE_KEEPALIVE_INTERVAL
    }
}

// Under heavy load the local daemon can take over a minute to service a ping.
// EOF and I/O errors still reconnect immediately, including after a daemon restart.
const LOCAL_RESPONSE_GRACE: Duration = Duration::from_secs(120);

fn local_stall(last_inbound: Instant, now: Instant) -> Option<&'static str> {
    (now.saturating_duration_since(last_inbound) >= LOCAL_RESPONSE_GRACE)
        .then_some("Local daemon stopped responding for two minutes")
}

/// Checks whether a previously responsive daemon socket has stalled (IP roam or sleep/wake).
fn detect_connection_stall(
    seen_pong: bool,
    last_inbound_at: Instant,
    wake_probe: Option<(Instant, Instant)>,
    now: Instant,
) -> Option<&'static str> {
    if !seen_pong {
        return None;
    }
    if let Some((wake_at, deadline)) = wake_probe
        && now >= deadline
        && last_inbound_at < wake_at
    {
        return Some("Connection lost after wake from sleep");
    }
    if now.saturating_duration_since(last_inbound_at) >= STALE_PEER_TIMEOUT {
        return Some("Connection stalled (network changed or peer unreachable)");
    }
    None
}

/// Checks stall conditions only when an active keepalive or wake probe awaits a daemon reply,
/// so quiet idle intervals between adaptive keepalives do not trigger false disconnects.
fn detect_probe_stall(
    seen_pong: bool,
    last_inbound_at: Instant,
    probe_sent_at: Option<Instant>,
    wake_probe: Option<(Instant, Instant)>,
    now: Instant,
) -> Option<&'static str> {
    if !seen_pong {
        return None;
    }
    if let Some((wake_at, deadline)) = wake_probe
        && now >= deadline
        && last_inbound_at < wake_at
    {
        return detect_connection_stall(seen_pong, last_inbound_at, wake_probe, now);
    }
    if let Some(sent_at) = probe_sent_at
        && last_inbound_at < sent_at
    {
        return detect_connection_stall(seen_pong, sent_at, None, now);
    }
    None
}

struct ConnectionDeadlines {
    handshake_accepted: bool,
    handshake_deadline: Instant,
    keepalive_at: Instant,
    seen_pong: bool,
    probe_sent_at: Option<Instant>,
    wake_probe_deadline: Option<Instant>,
    artifact_deadline: Option<Instant>,
    request_timeout_deadline: Option<Instant>,
}

/// Computes the single earliest event-driven deadline for the connected session loop.
fn next_connection_deadline(d: &ConnectionDeadlines) -> Instant {
    if !d.handshake_accepted {
        return match d.artifact_deadline {
            Some(artifact) => d.handshake_deadline.min(artifact),
            None => d.handshake_deadline,
        };
    }
    let mut earliest = d.keepalive_at;
    if d.seen_pong {
        if let Some(sent_at) = d.probe_sent_at {
            earliest = earliest.min(sent_at + STALE_PEER_TIMEOUT);
        }
        if let Some(wake_deadline) = d.wake_probe_deadline {
            earliest = earliest.min(wake_deadline);
        }
    }
    if let Some(artifact) = d.artifact_deadline {
        earliest = earliest.min(artifact);
    }
    if let Some(req_timeout) = d.request_timeout_deadline {
        earliest = earliest.min(req_timeout);
    }
    earliest
}

fn earliest_request_deadline(requests: &Requests) -> Option<Instant> {
    requests
        .detaches
        .values()
        .map(|(_, deadline)| deadline.into_std())
        .chain(requests.archives.values().map(|(_, deadline)| deadline.into_std()))
        .min()
}

/// Serves Paseo daemons until the window closes or moves to an address of another backend.
pub(super) async fn run_connection(link: &mut Link) -> Exit {
    let mut url = std::mem::take(&mut link.url);
    let mut password = link.password.take();
    let event_tx = link.event_tx.clone();
    let egui_ctx = link.egui_ctx.clone();
    let client_id = format!("hexu-ui-{}", now_millis());
    let mut backoff = FIRST_RETRY;
    let mut park_offline = false;
    let (browser_reply_tx, mut browser_reply_rx) = mpsc::unbounded_channel::<String>();
    let (cua_wire_tx, mut cua_wire_rx) = mpsc::unbounded_channel::<Vec<u8>>();
    let (upload_ready_tx, mut upload_ready_rx) = mpsc::unbounded_channel::<PreparedUploadOutcome>();
    let mut requests = Requests {
        browser_host: link.browser_host.clone(),
        browser_reply_tx: Some(browser_reply_tx),
        ..Requests::default()
    };
    // Show cached rows while connecting. The disk directory contains full snapshots
    // only, so it cannot serve as the baseline for a newer replay cursor.
    if !link.is_handover
        && let Some((_, _, agents, workspaces)) = load_sqlite_snapshot(&url)
    {
        if !agents.is_empty() || !workspaces.is_empty() {
            let directory = CachedDirectory { agents: agents.into(), workspaces: workspaces.into() };
            let hydrated_ws: Vec<WorkspaceDescriptor> =
                directory.workspaces.iter().cloned().map(CachedWorkspaceRow::into_descriptor).collect();
            let hydrated_ag: Vec<(AgentSnapshot, Option<ProjectPlacement>)> = directory.agents
                .iter()
                .cloned()
                .map(|a| (a.into_snapshot(), None))
                .collect();
            requests.cached_directory = directory;
            emit(
                &event_tx,
                &egui_ctx,
                DaemonEvent::Batch(vec![
                    DaemonEvent::WorkspacesSnapshot {
                        workspaces: hydrated_ws,
                        empty_projects: Vec::new(),
                    },
                    DaemonEvent::AgentsSnapshot(hydrated_ag),
                ]),
            );
        }
    }

    let mut offline = std::mem::take(&mut link.waiting);
    let mut reconnect_errors = std::mem::take(&mut link.owed);
    'retry: loop {
        for cmd in &offline {
            if let UiCommand::Reconnect {
                url: new_url,
                password: new_pw,
            } = cmd
            {
                requests.reset_for_host_switch(*new_url != url);
                url.clone_from(new_url);
                password.clone_from(new_pw);
            }
        }
        if !link.is_own(&url) {
            offline.retain(|cmd| !matches!(cmd, UiCommand::Reconnect { .. }));
            offline.splice(0..0, requests.window_state());
            link.url = url;
            link.password = password;
            link.waiting = offline;
            link.owed = reconnect_errors;
            return Exit::HostSwitched;
        }
        emit(
            &event_tx,
            &egui_ctx,
            DaemonEvent::Connecting {
                url: shown_address(&url),
            },
        );

        for event in reconnect_errors.drain(..) {
            emit(&event_tx, &egui_ctx, event);
        }
        for cmd in offline.drain(..) {
            handle_offline_command(cmd, &mut requests, &event_tx, &egui_ctx);
        }
        match DaemonSocket::connect(&url, password.as_deref()).await {
            Ok((mut socket, daemon_password)) => 'attempt: {
                // 1. Send hello handshake immediately (with persistent Ed25519 device key).
                let pinned_key = crate::connection::Connection::parse(&url)
                    .ok()
                    .and_then(|conn| conn.relay)
                    .map(|r| base64::engine::general_purpose::STANDARD.encode(r.key));

                // 1. Send hello handshake immediately.
                let host_id = requests
                    .browser_host
                    .as_ref()
                    .map(|h| (h.identity.label.as_str(), h.identity.instance_id.as_str()));
                let resume = requests
                    .has_directory_bootstrap()
                    .then(|| {
                        requests
                            .resume_epoch
                            .as_deref()
                            .map(|ep| (ep, requests.resume_seq))
                    })
                    .flatten();
                let want_shm = socket.is_unix_tp3()
                    && std::env::var("HEXU_UI_DISABLE_SHM").as_deref() != Ok("1");
                let dev = crate::device_auth::DeviceIdentity::global();
                let hello = build_hello_with_device(
                    &client_id,
                    daemon_password.as_deref(),
                    host_id,
                    resume,
                    want_shm,
                    Some((dev.public_key_b64(), dev.label())),
                );
                if socket.send(Message::Text(hello.into())).await.is_err() {
                    emit(
                        &event_tx,
                        &egui_ctx,
                        DaemonEvent::Disconnected {
                            reason: "The connection closed while sending the daemon handshake. Check that the host is online and retry.".into(),
                        },
                    );
                    break 'attempt;
                }

                let mut reconnect_requested = false;
                let mut attention_changed = false;
                let mut disconnected_emitted = false;
                requests.forget_requests();
                requests.pinned_daemon_public_key_b64 = pinned_key;
                // Unanswered deduplicated messages are NOT sent here: they wait until
                // `hello.challenge` pinned-key verification and `server_info` confirm the
                // authenticated daemon matches their originating `server_id`.

                let mut rx_scratch: Vec<u8> = Vec::with_capacity(16384);
                let mut cmd_burst: Vec<UiCommand> = Vec::with_capacity(16);
                let mut pending_ops: Vec<TpC2sOp> = Vec::with_capacity(16);
                let mut last_inbound_at = Instant::now();
                let local_peer = crate::cua::shm::is_local_daemon_url(&url);
                let handshake_deadline = last_inbound_at + if local_peer { LOCAL_RESPONSE_GRACE } else { Duration::from_secs(12) };
                let mut handshake_armed = false;
                let mut last_keepalive_at = last_inbound_at;
                let mut next_keepalive_at = handshake_deadline;
                let mut probe_sent_at: Option<Instant> = None;
                let mut last_tick_mono = last_inbound_at;
                let mut last_tick_wall_ms = now_millis();
                let mut wake_probe: Option<(Instant, Instant)> = None;
                let mut armed_deadline = handshake_deadline;
                let mut timer_fired = false;
                let deadline_timer = tokio::time::sleep_until(tokio::time::Instant::from_std(armed_deadline));
                tokio::pin!(deadline_timer);

                loop {
                    if requests.handshake_accepted && !handshake_armed {
                        handshake_armed = true;
                        let now_mono = Instant::now();
                        last_keepalive_at = now_mono;
                        next_keepalive_at = now_mono + INITIAL_KEEPALIVE_DELAY;
                        last_tick_mono = now_mono;
                        last_tick_wall_ms = now_millis();
                    }
                    let desired_deadline = next_connection_deadline(&ConnectionDeadlines {
                        handshake_accepted: requests.handshake_accepted,
                        handshake_deadline,
                        keepalive_at: next_keepalive_at,
                        // Local silence is checked on keepalive ticks. Do not re-arm an expired remote probe.
                        seen_pong: requests.seen_pong && !local_peer,
                        probe_sent_at,
                        wake_probe_deadline: wake_probe.map(|(_, deadline)| deadline),
                        artifact_deadline: requests.artifact_download.as_ref().map(|d| d.deadline),
                        request_timeout_deadline: earliest_request_deadline(&requests),
                    });
                    if timer_fired || desired_deadline != armed_deadline {
                        armed_deadline = desired_deadline;
                        deadline_timer
                            .as_mut()
                            .reset(tokio::time::Instant::from_std(desired_deadline));
                        timer_fired = false;
                    }
                    tokio::select! {
                        biased;
                        maybe_cmd = link.cmd_rx.recv() => {
                            let Some(cmd) = maybe_cmd else {
                                return Exit::WindowClosed;
                            };
                            // Drain all immediately queued commands and coalesce bursts into one batch frame.
                            cmd_burst.clear();
                            cmd_burst.push(cmd);
                            while let Ok(mut next) = link.cmd_rx.try_recv() {
                                if let (
                                    Some(UiCommand::SendTerminalInput { terminal_id: prev_tid, data: prev_data }),
                                    UiCommand::SendTerminalInput { terminal_id: next_tid, data: next_data },
                                ) = (cmd_burst.last_mut(), &next)
                                    && prev_tid == next_tid
                                {
                                    prev_data.push_str(next_data);
                                    continue;
                                }
                                if matches!(cmd_burst.last(), Some(UiCommand::Presence(_)))
                                    && matches!(next, UiCommand::Presence(_))
                                {
                                    *cmd_burst.last_mut().unwrap() = next;
                                    continue;
                                }
                                if matches!(cmd_burst.last(), Some(UiCommand::SetActiveWorkspace(_)))
                                    && matches!(next, UiCommand::SetActiveWorkspace(_))
                                {
                                    *cmd_burst.last_mut().unwrap() = next;
                                    continue;
                                }
                                if matches!(cmd_burst.last(), Some(UiCommand::SubscribeTimelines { .. }))
                                    && matches!(next, UiCommand::SubscribeTimelines { .. })
                                {
                                    *cmd_burst.last_mut().unwrap() = next;
                                    continue;
                                }
                                if let (
                                    Some(UiCommand::ResizeTerminal { terminal_id: prev_tid, claim: claimed, .. }),
                                    UiCommand::ResizeTerminal { terminal_id: next_tid, claim, .. },
                                ) = (cmd_burst.last(), &mut next)
                                    && prev_tid == next_tid
                                {
                                    *claim |= claimed;
                                    *cmd_burst.last_mut().unwrap() = next;
                                    continue;
                                }
                                cmd_burst.push(next);
                                if cmd_burst.len() >= 128 {
                                    break;
                                }
                            }
                            let mut send_failed = false;
                            pending_ops.clear();
                            let mut burst = cmd_burst.drain(..);
                            while let Some(mut cmd) = burst.next() {
                            // A WebSocket can be open while the daemon is still admitting the
                            // hello. Treat startup commands like offline commands until server_info.
                            if !requests.handshake_accepted && !matches!(cmd, UiCommand::Reconnect { .. }) {
                                handle_offline_command(cmd, &mut requests, &event_tx, &egui_ctx);
                                continue;
                            }
                            let images = match &mut cmd {
                                UiCommand::SendMessage { images, .. } => Some(images),
                                UiCommand::SwitchProvider(params) => Some(&mut params.images),
                                UiCommand::CreateAgent(params) | UiCommand::CreateFork { params, .. } => Some(&mut params.images),
                                UiCommand::CreateWorkspace(params) => {
                                    params.agent.as_mut().map(|agent| &mut agent.images)
                                }
                                _ => None,
                            };
                            if let Some(images) = images
                                && let Err(error) = crate::prompt_image::prepare(images)
                            {
                                if let Some(answer) = command_error(cmd, error) {
                                    emit(&event_tx, &egui_ctx, answer);
                                }
                                continue;
                            }
                            match cmd {
                                UiCommand::Reconnect { url: new_url, password: new_pw } => {
                                    if !pending_ops.is_empty() {
                                        let _ = socket.send_ops_batch(&pending_ops).await;
                                    }
                                    offline.push(UiCommand::Reconnect { url: new_url, password: new_pw });
                                    offline.extend(&mut burst);
                                    reconnect_requested = true;
                                    let _ = socket.close().await;
                                    send_failed = true;
                                    break;
                                }
                                UiCommand::LanDiscoveryRefresh => {
                                    let req_id = next_req_id("landisc");
                                    pending_ops.push(TpC2sOp::RawJson(build_lan_discovery_list(
                                        &req_id, true, true,
                                    )));
                                }
                                UiCommand::LanPairingStart { discovery_id, include_relay } => {
                                    let req_id = next_req_id("lanpair_start");
                                    requests.lan_pairing_starts.insert(req_id.clone(), ());
                                    pending_ops.push(TpC2sOp::RawJson(build_lan_pairing_start(
                                        &req_id,
                                        &discovery_id,
                                        include_relay,
                                    )));
                                }
                                UiCommand::LanPairingSubmitPin { pairing_id, pin, include_relay } => {
                                    let req_id = next_req_id("lanpair_pin");
                                    requests.lan_pairing_submits.insert(req_id.clone(), pairing_id.clone());
                                    let dev = crate::device_auth::DeviceIdentity::global();
                                    pending_ops.push(TpC2sOp::RawJson(build_lan_pairing_submit_pin(
                                        &req_id,
                                        &pairing_id,
                                        &pin,
                                        include_relay,
                                        Some(dev.public_key_b64()),
                                        Some(dev.label()),
                                    )));
                                }
                                UiCommand::LanPairingCancel { pairing_id } => {
                                    let req_id = next_req_id("lanpair_cancel");
                                    pending_ops.push(TpC2sOp::RawJson(build_lan_pairing_cancel(
                                        &req_id,
                                        &pairing_id,
                                    )));
                                }
                                UiCommand::AddRelayToRemote {
                                    host_id,
                                    target_url,
                                    password: remote_pw,
                                    expected_server_id,
                                } => {
                                    spawn_add_relay_to_remote(
                                        host_id,
                                        target_url,
                                        remote_pw,
                                        expected_server_id,
                                        event_tx.clone(),
                                        egui_ctx.clone(),
                                    );
                                }
                                UiCommand::RefreshAll => {
                                    let sched_req = next_req_id("sched_list");
                                    requests.schedules.insert(sched_req.clone(), ScheduleRequest::List);
                                    pending_ops.extend([
                                        TpC2sOp::FetchWorkspaces { request_id: next_req_id("workspaces") },
                                        TpC2sOp::FetchAgents { request_id: next_req_id("agents") },
                                        TpC2sOp::SimpleReq { kind: simple_req::PROJECT_LIST, request_id: next_req_id("projlist") },
                                        TpC2sOp::SimpleReq { kind: simple_req::GET_PROVIDERS_SNAPSHOT, request_id: next_req_id("prov") },
                                        TpC2sOp::SimpleReq { kind: simple_req::DAEMON_GET_STATUS, request_id: next_req_id("status") },
                                        TpC2sOp::SimpleReq { kind: simple_req::PLUGIN_LIST, request_id: next_req_id("plist") },
                                        TpC2sOp::SimpleReq { kind: simple_req::SCHEDULE_LIST, request_id: sched_req },
                                    ]);
                                }
                                UiCommand::DetachAgent(agent_id) => {
                                    let request_id = next_req_id("detach");
                                    let message = crate::protocol::wrap_session(json!({
                                        "type": "agent.detach.request",
                                        "agentId": agent_id,
                                        "requestId": request_id,
                                    }));
                                    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
                                    requests.detaches.insert(request_id, (agent_id, deadline));
                                    pending_ops.push(TpC2sOp::RawJson(message));
                                }
                                UiCommand::UpdateAgentMetadata { agent_id, patch } => {
                                    let request_id = next_req_id("meta");
                                    requests.mutations.insert(request_id.clone(), UiCommand::UpdateAgentMetadata {
                                        agent_id: agent_id.clone(), patch: patch.clone(),
                                    });
                                    let message = crate::protocol::wrap_session(json!({
                                        "type": "agent.metadata.update.request",
                                        "agentId": agent_id,
                                        "patch": patch,
                                        "requestId": request_id,
                                    }));
                                    pending_ops.push(TpC2sOp::RawJson(message));
                                }
                                UiCommand::Archive(target) => {
                                    pending_ops.push(TpC2sOp::RawJson(requests.archive(target)));
                                }
                                UiCommand::Ask(ask) => {
                                    if matches!(ask, Ask::ListQuestions { .. }) {
                                        requests.asks.retain(|_, ask| !matches!(ask, Ask::ListQuestions { .. }));
                                    }
                                    let req_id = next_req_id("ask");
                                    let payload = ask.message(&req_id);
                                    requests.asks.insert(req_id, ask);
                                    pending_ops.push(TpC2sOp::RawJson(payload));
                                }
                                UiCommand::SetAlerts(on) => {
                                    requests.no_alerts = !on;
                                    pending_ops.push(TpC2sOp::RawJson(
                                        build_set_event_subscriptions_with_clipboard(
                                            &next_req_id("subev"),
                                            on,
                                            requests.clipboard_sync_wanted
                                                && requests.clipboard_sync_supported,
                                        ),
                                    ));
                                }
                                UiCommand::SetClipboardSync(wanted) => {
                                    requests.clipboard_sync_wanted = wanted;
                                    if requests.clipboard_sync_supported {
                                        pending_ops.push(TpC2sOp::RawJson(
                                            build_set_event_subscriptions_with_clipboard(
                                                &next_req_id("subev"),
                                                !requests.no_alerts,
                                                wanted,
                                            ),
                                        ));
                                    }
                                }
                                UiCommand::ClipboardSyncPublish {
                                    origin_id,
                                    origin_label,
                                    content_hash,
                                    text,
                                    sent_at_ms,
                                } => {
                                    if requests.clipboard_sync_supported {
                                        pending_ops.push(TpC2sOp::RawJson(
                                            build_clipboard_sync_publish(
                                                &origin_id,
                                                origin_label.as_deref(),
                                                &content_hash,
                                                &text,
                                                sent_at_ms,
                                            ),
                                        ));
                                    }
                                }
                                UiCommand::UploadFile { upload_id, target, source } => {
                                    let ready_tx = upload_ready_tx.clone();
                                    tokio::task::spawn_blocking(move || {
                                        let result = prepare_upload_on_worker(
                                            upload_id,
                                            target.clone(),
                                            source,
                                        );
                                        let _ = ready_tx.send(PreparedUploadOutcome {
                                            upload_id,
                                            target,
                                            result,
                                        });
                                    });
                                }
                                UiCommand::ReadDroppedLocalImages {
                                    paths,
                                    in_new_workspace,
                                    in_report,
                                } => {
                                    spawn_read_dropped_local_images(
                                        paths,
                                        in_new_workspace,
                                        in_report,
                                        event_tx.clone(),
                                        egui_ctx.clone(),
                                    );
                                }
                                UiCommand::InspectDroppedSidebarFolders { paths } => {
                                    spawn_inspect_dropped_sidebar_folders(
                                        paths,
                                        event_tx.clone(),
                                        egui_ctx.clone(),
                                    );
                                }
                                UiCommand::PlayFor(band) => requests.band = band,
                                UiCommand::ShowAlert(alert) => alerts::show(alert, &event_tx, &egui_ctx),
                                UiCommand::PickFiles => crate::file_dialog::open(&event_tx, &egui_ctx),
                                UiCommand::PickBoardAvatar => crate::file_dialog::open_avatar(&event_tx, &egui_ctx),
                                UiCommand::DismissAlert { agent_id } => alerts::dismiss(&agent_id),
                                UiCommand::Presence(presence) => {
                                    let was_focused = requests.presence.focused;
                                    requests.presence = presence;
                                    requests.active_at = now_millis();
                                    if requests.handshake_accepted {
                                        let now_mono = Instant::now();
                                        let now_wall = requests.active_at;
                                        if detect_wall_clock_jump(
                                            last_tick_mono,
                                            now_mono,
                                            last_tick_wall_ms,
                                            now_wall,
                                        ) {
                                            log::info!(target: super::LOG_TARGET, "detected system sleep/wake jump on focus; probing daemon connection");
                                            wake_probe = Some((now_mono, now_mono + WAKE_PROBE_TIMEOUT));
                                            next_keepalive_at = now_mono;
                                        } else if requests.presence.focused && !was_focused {
                                            if now_mono.saturating_duration_since(last_inbound_at)
                                                >= STALE_PEER_TIMEOUT
                                            {
                                                next_keepalive_at = now_mono;
                                            } else {
                                                next_keepalive_at = next_keepalive_at.min(
                                                    last_keepalive_at + adaptive_keepalive_interval(true),
                                                );
                                            }
                                        } else if !requests.presence.focused
                                            && was_focused
                                            && probe_sent_at.is_none()
                                            && requests.seen_pong
                                        {
                                            next_keepalive_at = next_keepalive_at.max(
                                                last_keepalive_at + adaptive_keepalive_interval(false),
                                            );
                                        }
                                        last_tick_mono = now_mono;
                                        last_tick_wall_ms = now_wall;
                                    }
                                    // Short form omits terminal field.
                                    if requests.presence.terminal_id.is_some() {
                                        pending_ops.push(TpC2sOp::RawJson(requests.heartbeat()));
                                        continue;
                                    }
                                    let (agent_id, focused, active_at) = requests.heartbeat_fields();
                                    pending_ops.push(TpC2sOp::Heartbeat {
                                        focused_agent_id: agent_id.map(str::to_owned),
                                        app_visible: focused,
                                        last_activity_at: crate::turbopaseo::format_iso_ms(active_at as i64),
                                    });
                                }
                                UiCommand::SetActiveWorkspace(ws_id) => {
                                    requests.active_workspace_id = ws_id;
                                }
                                UiCommand::ListSchedules => {
                                    let req_id = next_req_id("sched_list");
                                    requests.schedules.insert(req_id.clone(), ScheduleRequest::List);
                                    pending_ops.push(TpC2sOp::SimpleReq {
                                        kind: simple_req::SCHEDULE_LIST,
                                        request_id: req_id,
                                    });
                                }
                                UiCommand::FetchScheduleLogs { schedule_id } => {
                                    let req_id = next_req_id("sched_logs");
                                    let payload = build_schedule_logs(&req_id, &schedule_id);
                                    requests.schedules.insert(req_id, ScheduleRequest::Logs(schedule_id));
                                    pending_ops.push(TpC2sOp::RawJson(payload));
                                }
                                UiCommand::PauseSchedule { schedule_id } => {
                                    let req_id = next_req_id("sched_pause");
                                    let payload = build_schedule_pause(&req_id, &schedule_id);
                                    requests.schedules.insert(req_id, ScheduleRequest::Action(schedule_id));
                                    pending_ops.push(TpC2sOp::RawJson(payload));
                                }
                                UiCommand::ResumeSchedule { schedule_id } => {
                                    let req_id = next_req_id("sched_resume");
                                    let payload = build_schedule_resume(&req_id, &schedule_id);
                                    requests.schedules.insert(req_id, ScheduleRequest::Action(schedule_id));
                                    pending_ops.push(TpC2sOp::RawJson(payload));
                                }
                                UiCommand::RunScheduleOnce { schedule_id } => {
                                    let req_id = next_req_id("sched_run");
                                    let payload = build_schedule_run_once(&req_id, &schedule_id);
                                    requests.schedules.insert(req_id, ScheduleRequest::Action(schedule_id));
                                    pending_ops.push(TpC2sOp::RawJson(payload));
                                }
                                UiCommand::DeleteSchedule { schedule_id } => {
                                    let req_id = next_req_id("sched_del");
                                    let payload = build_schedule_delete(&req_id, &schedule_id);
                                    requests.schedules.insert(req_id, ScheduleRequest::Action(schedule_id));
                                    pending_ops.push(TpC2sOp::RawJson(payload));
                                }
                                UiCommand::SaveSchedule(fields) => {
                                    let req_id = next_req_id("sched_save");
                                    pending_ops.push(TpC2sOp::RawJson(build_schedule_save(&req_id, fields)));
                                    requests.schedules.insert(req_id, ScheduleRequest::Save);
                                }
                                UiCommand::PrefetchBoard(workspace) => {
                                    pending_ops.extend(requests.prefetch_board(workspace).map(TpC2sOp::RawJson));
                                }
                                UiCommand::WatchBoard(next) => {
                                    pending_ops.extend(requests.watch_board(next).into_iter().map(TpC2sOp::RawJson));
                                }
                                UiCommand::WatchCua(next) => {
                                    pending_ops.extend(requests.watch_cua(next).into_iter().map(TpC2sOp::RawJson));
                                }
                                UiCommand::StreamCuaDesktop(next) => {
                                    pending_ops.extend(
                                        requests
                                            .stream_cua_desktop(next, &cua_wire_tx, &event_tx, &egui_ctx)
                                            .into_iter()
                                            .map(TpC2sOp::RawJson),
                                    );
                                }
                                UiCommand::CuaDesktopWire { call, payload } => {
                                    if !pending_ops.is_empty() {
                                        if socket.send_ops_batch(&pending_ops).await.is_err() {
                                            send_failed = true;
                                            break;
                                        }
                                        pending_ops.clear();
                                    }
                                    let req_id = next_req_id("cuaw");
                                    if let Some(frame) = crate::cua::vnc::encode_plugin_input_frame(
                                        &req_id,
                                        crate::cua::PLUGIN,
                                        "desktop_wire",
                                        &payload,
                                    ) {
                                        requests.cua_wire_calls.insert(req_id, call);
                                        if socket.send(Message::Binary(frame.into())).await.is_err() {
                                            send_failed = true;
                                            break;
                                        }
                                    } else {
                                        emit(
                                            &event_tx,
                                            &egui_ctx,
                                            DaemonEvent::CuaWireAnswered {
                                                error: Some("Desktop wire packet was too large.".into()),
                                            },
                                        );
                                    }
                                }
                                UiCommand::WatchManager(next) => {
                                    pending_ops.extend(requests.watch_manager(next).into_iter().map(TpC2sOp::RawJson));
                                }
                                UiCommand::PluginRpc { plugin_id, method, input } => {
                                    let req_id = next_req_id("prpc");
                                    let refresh_usage =
                                        is_subscriptions_usage_refresh(&plugin_id, &method, &input);
                                    requests.plugin_rpcs.insert(
                                        req_id.clone(),
                                        PluginRpcRequest {
                                            plugin_id: plugin_id.clone(),
                                            method: method.clone(),
                                            refresh_usage,
                                        },
                                    );
                                    pending_ops.push(TpC2sOp::RawJson(build_plugin_rpc_invoke(&req_id, &plugin_id, &method, input)));
                                }
                                UiCommand::PluginReloadAgent { plugin_id, agent_id, call } => {
                                    let req_id = next_req_id("preload");
                                    requests.plugin_calls.insert(req_id.clone(), (plugin_id, "agents.reload".to_owned(), call));
                                    pending_ops.push(TpC2sOp::AgentAction {
                                        action: agent_action::RELOAD,
                                        request_id: req_id,
                                        agent_id,
                                    });
                                }
                                UiCommand::PluginCall { plugin_id, method, input, call } => {
                                    let req_id = next_req_id("pcall");
                                    let payload = build_plugin_rpc_invoke(&req_id, &plugin_id, &method, input);
                                    requests.plugin_calls.insert(req_id, (plugin_id, method, call));
                                    pending_ops.push(TpC2sOp::RawJson(payload));
                                }
                                UiCommand::PluginRpcSubscribe { plugin_id, method, input, sub } => {
                                    let req_id = next_req_id("psub");
                                    let payload = build_plugin_rpc_subscribe(&req_id, &plugin_id, &method, input);
                                    requests.plugin_subs.insert(req_id, Some((plugin_id, sub)));
                                    pending_ops.push(TpC2sOp::RawJson(payload));
                                }
                                UiCommand::PluginRpcRelease { plugin_id, sub } => {
                                    pending_ops.extend(requests.release_plugin_sub(&plugin_id, sub).map(TpC2sOp::RawJson));
                                }
                                UiCommand::FetchCheckoutStatus { cwd } => {
                                    let req_id = next_req_id("chkst");
                                    let payload = build_checkout_status(&req_id, &cwd);
                                    requests.checkout_status_requests.insert(req_id, cwd);
                                    pending_ops.push(TpC2sOp::RawJson(payload));
                                }
                                UiCommand::FetchDiff {
                                    cwd,
                                    compare,
                                    ignore_whitespace,
                                    force,
                                    epoch,
                                } => {
                                    pending_ops.extend(
                                        requests
                                            .read_diff(cwd, compare, ignore_whitespace, force, epoch)
                                            .into_iter()
                                            .map(TpC2sOp::RawJson),
                                    );
                                }
                                UiCommand::ReleaseDiff => {
                                    if let Some(stop) = requests.release_diff() {
                                        pending_ops.push(TpC2sOp::RawJson(stop));
                                    }
                                }
                                UiCommand::FetchTimeline { agent_id, before, limit, hover } => {
                                    let req_id = next_req_id(if hover { "tlhover" } else { "tl" });
                                    requests.timelines.insert(req_id.clone(), agent_id.clone());
                                    let direction = if before.is_some() { 1 } else { 0 };
                                    pending_ops.push(TpC2sOp::FetchTimeline {
                                        request_id: req_id,
                                        agent_id,
                                        direction,
                                        cursor: before,
                                        limit: limit as usize,
                                        canonical: true,
                                    });
                                }
                                UiCommand::ArenaRead { request_id, agent_id, limit } => {
                                    pending_ops.push(TpC2sOp::FetchTimeline {
                                        request_id,
                                        agent_id,
                                        direction: 0,
                                        cursor: None,
                                        limit: limit as usize,
                                        canonical: true,
                                    });
                                }
                                UiCommand::ReadHistory { agent_id, after } => {
                                    let req_id = next_req_id("hist");
                                    requests.history_reads.insert(req_id.clone(), agent_id.clone());
                                    let direction = if after.is_some() { 2 } else { 0 };
                                    pending_ops.push(TpC2sOp::FetchTimeline {
                                        request_id: req_id,
                                        agent_id,
                                        direction,
                                        cursor: after,
                                        limit: HISTORY_PAGE as usize,
                                        canonical: false,
                                    });
                                }
                                UiCommand::ListArchivedAgents { since } => {
                                    requests.archive_pages = ARCHIVE_PAGES - 1;
                                    requests.new_archive_pages = NEW_ARCHIVE_PAGES;
                                    requests.archive_since = since;
                                    pending_ops.push(TpC2sOp::FetchArchivedAgents {
                                        request_id: next_req_id("arch"),
                                        cursor: None,
                                    });
                                }
                                UiCommand::SendTerminalInput { terminal_id, data } => {
                                    pending_ops.push(TpC2sOp::TerminalInput { terminal_id, data });
                                }
                                UiCommand::ResizeTerminal { terminal_id, rows, cols, claim } => {
                                    pending_ops.push(TpC2sOp::TerminalResize { terminal_id, rows, cols, claim });
                                }
                                UiCommand::SubscribeTimelines { agent_ids } => {
                                    pending_ops.push(TpC2sOp::SubscribeTimeline {
                                        request_id: next_req_id("subtl"),
                                        agent_ids,
                                    });
                                }
                                UiCommand::SetModel {
                                    request_id,
                                    agent_id,
                                    model_id,
                                    expected_provider,
                                } => {
                                    requests.control_requests.insert(request_id.clone());
                                    if expected_provider.is_some() {
                                        pending_ops.push(TpC2sOp::RawJson(build_set_model_for_provider(
                                            &request_id,
                                            &agent_id,
                                            model_id.as_deref(),
                                            expected_provider.as_deref(),
                                        )));
                                    } else {
                                        pending_ops.push(TpC2sOp::SetAgentOpt {
                                            kind: 0,
                                            request_id,
                                            agent_id,
                                            value: model_id,
                                        });
                                    }
                                }
                                UiCommand::SetMode {
                                    request_id,
                                    agent_id,
                                    mode_id,
                                    expected_provider,
                                } => {
                                    requests.control_requests.insert(request_id.clone());
                                    if expected_provider.is_some() {
                                        pending_ops.push(TpC2sOp::RawJson(build_set_mode_for_provider(
                                            &request_id,
                                            &agent_id,
                                            &mode_id,
                                            expected_provider.as_deref(),
                                        )));
                                    } else {
                                        pending_ops.push(TpC2sOp::SetAgentOpt {
                                            kind: 1,
                                            request_id,
                                            agent_id,
                                            value: Some(mode_id),
                                        });
                                    }
                                }
                                UiCommand::SetThinking {
                                    request_id,
                                    agent_id,
                                    thinking_option_id,
                                    expected_provider,
                                } => {
                                    requests.control_requests.insert(request_id.clone());
                                    if expected_provider.is_some() {
                                        pending_ops.push(TpC2sOp::RawJson(build_set_thinking_for_provider(
                                            &request_id,
                                            &agent_id,
                                            thinking_option_id.as_deref(),
                                            expected_provider.as_deref(),
                                        )));
                                    } else {
                                        pending_ops.push(TpC2sOp::SetAgentOpt {
                                            kind: 2,
                                            request_id,
                                            agent_id,
                                            value: thinking_option_id,
                                        });
                                    }
                                }
                                UiCommand::ApplyProfile { request_id, agent_id, provider, config } => {
                                    requests.control_requests.insert(request_id.clone());
                                    let msg = crate::protocol::build_apply_agent_config(&request_id, &agent_id, &config, Some(&provider));
                                    pending_ops.push(TpC2sOp::RawJson(msg));
                                }
                                UiCommand::SetOption {
                                    request_id,
                                    agent_id,
                                    key,
                                    value,
                                    expected_provider,
                                    use_config_apply,
                                } => {
                                    requests.control_requests.insert(request_id.clone());
                                    let msg = if use_config_apply {
                                        build_apply_agent_options_for_provider(
                                            &request_id,
                                            &agent_id,
                                            &key,
                                            &value,
                                            expected_provider.as_deref(),
                                        )
                                    } else {
                                        build_set_agent_feature_for_provider(
                                            &request_id,
                                            &agent_id,
                                            &key,
                                            &value,
                                            expected_provider.as_deref(),
                                        )
                                    };
                                    pending_ops.push(TpC2sOp::RawJson(msg));
                                }
                                UiCommand::FetchAgent { agent_id } => {
                                    let request_id = next_req_id("agent");
                                    pending_ops.push(TpC2sOp::RawJson(build_fetch_agent(
                                        &request_id,
                                        &agent_id,
                                    )));
                                }
                                UiCommand::ListProviderControls {
                                    key,
                                    provider_options,
                                    legacy,
                                } => {
                                    let request_id = next_req_id("ctrls");
                                    let msg = build_provider_controls_list(
                                        &request_id,
                                        &key,
                                        &provider_options,
                                        legacy,
                                    );
                                    requests.provider_controls_requests.insert(request_id, key);
                                    pending_ops.push(TpC2sOp::RawJson(msg));
                                }
                                UiCommand::SetWorkspacePin { workspace_id, pinned } => {
                                    let request_id = next_req_id("pin_ws");
                                    requests.workspace_pins.insert(
                                        request_id.clone(),
                                        (workspace_id.clone(), pinned),
                                    );
                                    pending_ops.push(TpC2sOp::WorkspaceAction {
                                        kind: if pinned { 1 } else { 2 },
                                        request_id,
                                        workspace_id,
                                    });
                                }
                                UiCommand::CancelAgent { agent_id } => {
                                    let request_id = next_req_id("cancel");
                                    requests.cancels.insert(request_id.clone(), agent_id.clone());
                                    pending_ops.push(TpC2sOp::AgentAction {
                                        action: agent_action::CANCEL,
                                        request_id,
                                        agent_id,
                                    });
                                }
                                UiCommand::RespondPermission {
                                    agent_id,
                                    request_id,
                                    answer,
                                } => {
                                    requests
                                        .permission_responses
                                        .insert(request_id.clone(), agent_id.clone());
                                    pending_ops.push(TpC2sOp::RawJson(build_permission_response(
                                        &agent_id,
                                        &request_id,
                                        &answer,
                                    )));
                                }
                                UiCommand::SetDaemonConfig(patch) => {
                                    let request_id = next_req_id("dcfgset");
                                    requests.daemon_config_sets.insert(request_id.clone(), patch.get("agentProfiles").is_some());
                                    pending_ops.push(TpC2sOp::RawJson(build_set_daemon_config(
                                        &request_id,
                                        &patch,
                                    )));
                                }
                                UiCommand::DeleteAgent { agent_id } => {
                                    let request_id = next_req_id("del");
                                    requests.mutations.insert(request_id.clone(), UiCommand::DeleteAgent {
                                        agent_id: agent_id.clone(),
                                    });
                                    pending_ops.push(TpC2sOp::AgentAction {
                                        action: agent_action::DELETE,
                                        request_id,
                                        agent_id,
                                    });
                                }
                                UiCommand::ClearAttention { agent_id } => {
                                    attention_changed = true;
                                    pending_ops.push(TpC2sOp::AgentAction {
                                        action: agent_action::CLEAR_ATTENTION,
                                        request_id: String::new(),
                                        agent_id,
                                    });
                                }
                                UiCommand::PrefetchFilesRoot(cwd) => {
                                    let request_id = next_req_id("fswarm");
                                    requests.files_root_prefetch = Some((request_id.clone(), cwd.clone()));
                                    pending_ops.push(TpC2sOp::FileExplorer { request_id, cwd, path: None, is_file: false });
                                }
                                UiCommand::ListFiles { cwd, path } => {
                                    pending_ops.push(TpC2sOp::FileExplorer {
                                        request_id: next_req_id("fs"),
                                        cwd,
                                        path,
                                        is_file: false,
                                    });
                                }
                                UiCommand::DownloadArtifact { cwd, path } => {
                                    let result = if !requests.binary_file_transfer {
                                        Err("Update the connected daemon to download artifacts".into())
                                    } else if requests.artifact_download.is_some() {
                                        Err("An artifact download is already in progress".into())
                                    } else {
                                        super::file_delivery::Download::new(cwd, path)
                                    };
                                    match result {
                                        Ok(download) => {
                                            pending_ops.push(TpC2sOp::RawJson(download.request()));
                                            requests.artifact_download = Some(download);
                                        }
                                        Err(error) => emit(&event_tx, &egui_ctx, DaemonEvent::ArtifactDownloaded(Err(error))),
                                    }
                                }
                                UiCommand::ReadFile { request_id, cwd, path } => {
                                    pending_ops.push(TpC2sOp::FileExplorer {
                                        request_id,
                                        cwd,
                                        path: Some(path),
                                        is_file: true,
                                    });
                                }
                                UiCommand::PrefetchExplorer { id, cwd, path, directory } => {
                                    pending_ops.push(TpC2sOp::RawJson(
                                        super::commands::encode_explorer_prefetch(id, &cwd, &path, directory),
                                    ));
                                }
                                UiCommand::FetchUploadedImage { path } => {
                                    let p = std::path::Path::new(&path);
                                    let (cwd, rel) = match (
                                        p.parent().and_then(|d| d.to_str()).filter(|d| !d.is_empty()),
                                        p.file_name().and_then(|n| n.to_str()).filter(|n| !n.is_empty()),
                                    ) {
                                        (Some(parent), Some(name)) => (parent.to_owned(), name.to_owned()),
                                        _ => ("/".to_owned(), path.clone()),
                                    };
                                    let req_id = next_req_id("img");
                                    requests.image_reads.insert(req_id.clone(), path);
                                    pending_ops.push(TpC2sOp::RawJson(
                                        build_file_explorer_read_image(&req_id, &cwd, &rel),
                                    ));
                                }
                                UiCommand::SendMessage {
                                    agent_id,
                                    text,
                                    client_message_id,
                                    active_turn_behavior,
                                    images,
                                } => {
                                    let request_id = next_req_id("send");
                                    let payload = build_send_message(
                                        &request_id,
                                        &agent_id,
                                        &text,
                                        &client_message_id,
                                        &active_turn_behavior,
                                        &images,
                                    );
                                    requests.messages.push(UnansweredMessage {
                                        request_id: request_id.clone(),
                                        client_message_id: client_message_id.clone(),
                                        payload,
                                        is_switch: false,
                                        server_id: requests.connected_server_id.clone(),
                                    });
                                    let img_pairs = images
                                        .into_iter()
                                        .map(|(data, mime)| (mime, data))
                                        .collect();
                                    pending_ops.push(TpC2sOp::SendMessage {
                                        request_id,
                                        agent_id,
                                        text,
                                        message_id: client_message_id,
                                        active_turn_behavior,
                                        images: img_pairs,
                                    });
                                }
                                UiCommand::SearchGithubRepos { query } => {
                                    let req_id = next_req_id("ghrepo");
                                    let payload = build_github_search_repositories(&req_id, &query, 30);
                                    requests.github_queries.insert(req_id, query);
                                    pending_ops.push(TpC2sOp::RawJson(payload));
                                }
                                UiCommand::DirectorySuggestions { query } => {
                                    let req_id = next_req_id("dirsug");
                                    let payload = build_directory_suggestions(&req_id, &query);
                                    requests.dir_queries.insert(req_id, query);
                                    pending_ops.push(TpC2sOp::RawJson(payload));
                                }
                                UiCommand::BranchSuggestions { cwd, query } => {
                                    let req_id = next_req_id("brsug");
                                    let payload = build_branch_suggestions(&req_id, &cwd, &query);
                                    requests.branch_queries.insert(req_id, (cwd, query));
                                    pending_ops.push(TpC2sOp::RawJson(payload));
                                }
                                UiCommand::ObserveTerminal { slot, terminal_id, generation, rows, cols, resume } => {
                                    let old = requests.observed.iter().position(|old| old.slot == slot);
                                    if let Some(release) = old.and_then(|at| requests.observed.swap_remove(at).release()) {
                                        pending_ops.push(TpC2sOp::RawJson(release));
                                    }
                                    if let Some(terminal_id) = terminal_id {
                                        let request_id = next_req_id("terminal");
                                        let message = crate::protocol::build_subscribe_terminal_with_resume(
                                            &request_id,
                                            &terminal_id,
                                            rows,
                                            cols,
                                            resume.as_ref().map(|(e, o)| (e.as_str(), *o)),
                                        );
                                        requests.observed.push(TerminalObservation {
                                            slot, terminal_id, request_id, generation, subscription: None,
                                        });
                                        pending_ops.push(TpC2sOp::RawJson(message));
                                    }
                                }
                                UiCommand::WatchTerminals(folder) => {
                                    let end = requests.terminals.take().and_then(|old| old.release());
                                    pending_ops.extend(end.map(TpC2sOp::RawJson));
                                    if let Some((cwd, workspace)) = folder {
                                        let request_id = next_req_id("terms");
                                        pending_ops.push(TpC2sOp::RawJson(crate::protocol::build_watch_terminals(
                                            &request_id, &cwd, workspace.as_deref(),
                                        )));
                                        requests.terminals = Some(TerminalsWatch {
                                            request_id, cwd, workspace, answered: false, subscription_id: None,
                                        });
                                    }
                                }
                                UiCommand::CreateTerminal { cwd, workspace, rows, cols, colors, quick, install } => {
                                    let request_id = next_req_id("terminal_new");
                                    let command = install.as_ref().map(|run| (run.program, run.args.as_slice()));
                                    let message = crate::protocol::build_create_terminal(
                                        &request_id, &cwd, workspace.as_deref(), (rows, cols), colors, quick.as_ref(), command,
                                    );
                                    requests.terminal_create.insert(request_id, (cwd, quick, install.map(|run| run.token)));
                                    pending_ops.push(TpC2sOp::RawJson(message));
                                }
                                other => {
                                    let sent = match &other {
                                        UiCommand::SendMessage { client_message_id, .. } => {
                                            Some((client_message_id.clone(), false, true))
                                        }
                                        UiCommand::SwitchProvider(params) => {
                                            Some((params.client_message_id.clone(), true, params.text.is_some()))
                                        }
                                        _ => None,
                                    };
                                    let request_id = next_req_id("send");
                                    if matches!(&other,
                                        UiCommand::CloseTerminal { .. }
                                        | UiCommand::CreateFork { .. }
                                        | UiCommand::PluginEnable { .. }
                                        | UiCommand::PluginDisable { .. }
                                        | UiCommand::PluginReload { .. }
                                        | UiCommand::PluginRemove { .. }
                                        | UiCommand::DownloadLocalSpeechModel { .. }
                                        | UiCommand::DeleteLocalSpeechModel { .. }
                                        | UiCommand::ReconcileAgentSkills)
                                    {
                                        requests.mutations.insert(request_id.clone(), other.clone());
                                    }
                                    let payload = encode_command(other, &request_id);
                                    if let (Some((client_message_id, is_switch, deduplicated)), Some(payload)) =
                                        (sent, &payload)
                                    {
                                        if deduplicated {
                                            requests.messages.push(UnansweredMessage {
                                                request_id,
                                                client_message_id,
                                                payload: payload.clone(),
                                                is_switch,
                                                server_id: requests.connected_server_id.clone(),
                                            });
                                        } else {
                                            requests.immediate_switches.insert(request_id, client_message_id);
                                        }
                                    }
                                    if let Some(payload) = payload {
                                        pending_ops.push(TpC2sOp::RawJson(payload));
                                    }
                                }
                            }
                            }
                            if send_failed {
                                break;
                            }
                            if !pending_ops.is_empty()
                                && socket.send_ops_batch(&pending_ops).await.is_err()
                            {
                                break;
                            }
                        }
                        Some(reply_json) = browser_reply_rx.recv() => {
                            if requests.handshake_accepted && socket.send_json(reply_json).await.is_err() {
                                break;
                            }
                        }
                        Some(wire_frame) = cua_wire_rx.recv() => {
                            if requests.handshake_accepted && socket.send(Message::Binary(wire_frame.into())).await.is_err() {
                                break;
                            }
                        }
                        Some(prepared) = upload_ready_rx.recv() => {
                            match prepared.result {
                                Err(err) => {
                                    emit(&event_tx, &egui_ctx, DaemonEvent::FileUploadFinished {
                                        upload_id: prepared.upload_id,
                                        target: prepared.target,
                                        result: Err(err),
                                    });
                                }
                                Ok(prep) if !requests.handshake_accepted => {
                                    emit(&event_tx, &egui_ctx, DaemonEvent::FileUploadFinished {
                                        upload_id: prep.upload_id,
                                        target: prep.target,
                                        result: Err(CONNECTION_DROPPED.into()),
                                    });
                                }
                                Ok(prep) => {
                                    let request_id = next_req_id("upload");
                                    requests.file_uploads.insert(
                                        request_id.clone(),
                                        PendingFileUpload {
                                            upload_id: prep.upload_id,
                                            target: prep.target.clone(),
                                            file_name: prep.file_name.clone(),
                                        },
                                    );
                                    if let Err(err) = stream_prepared_upload(
                                        &mut socket,
                                        &request_id,
                                        &prep,
                                        &event_tx,
                                        &egui_ctx,
                                    )
                                    .await
                                    {
                                        log::warn!(target: super::LOG_TARGET, "file upload stream failed: {err}");
                                        if let Some(pending) = requests.file_uploads.remove(&request_id) {
                                            emit(&event_tx, &egui_ctx, DaemonEvent::FileUploadFinished {
                                                upload_id: pending.upload_id,
                                                target: pending.target,
                                                result: Err(err),
                                            });
                                        }
                                        break;
                                    }
                                }
                            }
                        }
                        maybe_msg = socket.next_into(&mut rx_scratch) => {
                            use crate::daemon_socket::InboundMsg;
                            if matches!(
                                maybe_msg,
                                Some(Ok(
                                    InboundMsg::ScratchText
                                        | InboundMsg::ScratchBinary
                                        | InboundMsg::Ws(Message::Text(_) | Message::Binary(_) | Message::Ping(_) | Message::Pong(_))
                                ))
                            ) {
                                last_inbound_at = Instant::now();
                                wake_probe = None;
                                probe_sent_at = None;
                            }
                            match maybe_msg {
                                Some(Ok(InboundMsg::ScratchText)) => {
                                    let Ok(text) = std::str::from_utf8(&rx_scratch) else {
                                        log::warn!(target: super::LOG_TARGET, "invalid UTF-8 in TP3 text frame");
                                        break;
                                    };
                                    let follow_ups = handle_inbound_text(text, &event_tx, &egui_ctx, &mut requests);
                                    if requests.turbopaseo_version > 0 && !socket.is_turbopaseo() {
                                        socket.enable_turbopaseo(requests.turbopaseo_version);
                                    }
                                    if requests.pending_shm_fd_pass {
                                        requests.pending_shm_fd_pass = false;
                                        let _ = socket.upgrade_to_shm_fd().await;
                                    } else if let Some(shm_path) = requests.pending_shm_path.take() {
                                        let _ = socket.upgrade_to_shm(&shm_path).await;
                                    }
                                    if let Some(follow_ups) = follow_ups
                                        && socket.send_json_batch(&follow_ups).await.is_err()
                                    {
                                        break;
                                    }
                                }
                                Some(Ok(InboundMsg::Ws(Message::Text(text)))) => {
                                    let follow_ups = handle_inbound_text(&text, &event_tx, &egui_ctx, &mut requests);
                                    if requests.turbopaseo_version > 0 && !socket.is_turbopaseo() {
                                        socket.enable_turbopaseo(requests.turbopaseo_version);
                                    }
                                    if requests.pending_shm_fd_pass {
                                        requests.pending_shm_fd_pass = false;
                                        let _ = socket.upgrade_to_shm_fd().await;
                                    } else if let Some(shm_path) = requests.pending_shm_path.take() {
                                        let _ = socket.upgrade_to_shm(&shm_path).await;
                                    }
                                    if let Some(follow_ups) = follow_ups
                                        && socket.send_json_batch(&follow_ups).await.is_err()
                                    {
                                        break;
                                    }
                                }
                                Some(Ok(InboundMsg::ScratchBinary)) => {
                                    let mut follow_ups = Vec::new();
                                    let mut batch: Vec<DaemonEvent> = Vec::new();
                                    let mut proto_err: Option<&'static str> = None;
                                    let mut drained = 0usize;
                                    loop {
                                        let frame: &[u8] = &rx_scratch;
                                        if socket.is_turbopaseo() && TurbopaseoClientSession::is_tp_frame(frame) {
                                            if let Err(err) = socket.decode_tp_frame_ref(frame, |msg| {
                                                if let Some(mut more) = handle_inbound_tp_ref(
                                                    msg,
                                                    &mut batch,
                                                    &event_tx,
                                                    &egui_ctx,
                                                    &mut requests,
                                                ) {
                                                    follow_ups.append(&mut more);
                                                }
                                            }) {
                                                proto_err = Some(err);
                                                break;
                                            }
                                        } else if let Some(release) = handle_inbound_frame(frame, &event_tx, &egui_ctx, &mut requests) {
                                            follow_ups.push(release);
                                        }
                                        drained += 1;
                                        if drained >= 64 {
                                            break;
                                        }
                                        match socket.try_next_binary_into(&mut rx_scratch) {
                                            Some(Ok(())) => continue,
                                            Some(Err(_)) | None => break,
                                        }
                                    }
                                    deliver(&event_tx, &egui_ctx, batch);
                                    if let Some(err) = proto_err {
                                        log::warn!(target: super::LOG_TARGET, "turbopaseo decode failed: {err}");
                                        disconnected_emitted = true;
                                        emit(&event_tx, &egui_ctx, DaemonEvent::Disconnected {
                                            reason: format!("hexu protocol error: {err}"),
                                        });
                                        break;
                                    }
                                    if !follow_ups.is_empty()
                                        && socket.send_json_batch(&follow_ups).await.is_err()
                                    {
                                        break;
                                    }
                                }
                                Some(Ok(InboundMsg::Ws(Message::Binary(frame)))) => {
                                    if socket.is_turbopaseo() && TurbopaseoClientSession::is_tp_frame(&frame) {
                                        let mut follow_ups = Vec::new();
                                        let mut batch: Vec<DaemonEvent> = Vec::new();
                                        match socket.decode_tp_frame_ref(&frame, |msg| {
                                            if let Some(mut more) = handle_inbound_tp_ref(
                                                msg,
                                                &mut batch,
                                                &event_tx,
                                                &egui_ctx,
                                                &mut requests,
                                            ) {
                                                follow_ups.append(&mut more);
                                            }
                                        }) {
                                            Ok(()) => {
                                                deliver(&event_tx, &egui_ctx, batch);
                                                if !follow_ups.is_empty()
                                                    && socket.send_json_batch(&follow_ups).await.is_err()
                                                {
                                                    break;
                                                }
                                            }
                                            Err(err) => {
                                                log::warn!(target: super::LOG_TARGET, "turbopaseo decode failed: {err}");
                                                disconnected_emitted = true;
                                                emit(&event_tx, &egui_ctx, DaemonEvent::Disconnected {
                                                    reason: format!("hexu protocol error: {err}"),
                                                });
                                                break;
                                            }
                                        }
                                    } else if let Some(release) = handle_inbound_frame(&frame, &event_tx, &egui_ctx, &mut requests) {
                                        let _ = socket.send_json(release).await;
                                    }
                                }
                                Some(Ok(InboundMsg::Ws(Message::Ping(data)))) => {
                                    let _ = socket.send(Message::Pong(data)).await;
                                }
                                Some(Ok(InboundMsg::Ws(Message::Close(frame)))) => {
                                    save_sqlite_snapshot_async(
                                        url.clone(),
                                        requests.resume_epoch.clone(),
                                        requests.resume_seq,
                                        requests.cached_directory.clone(),
                                    );
                                    let reason = frame.as_ref()
                                        .and_then(|f| hello_close_message(f.code.into(), &f.reason))
                                        .or_else(|| crate::relay::close_reason(frame.as_ref()))
                                        .unwrap_or_else(|| closed_reason(requests.handshake_accepted))
                                        .to_owned();
                                    log::warn!(target: super::LOG_TARGET, "daemon ws closed: {reason}");
                                    disconnected_emitted = true;
                                    emit(&event_tx, &egui_ctx, DaemonEvent::Disconnected { reason });
                                    break;
                                }
                                Some(Ok(_)) => {}
                                Some(Err(err)) => {
                                    let reason = error_text(&err);
                                    log::warn!(target: super::LOG_TARGET, "daemon ws error: {reason}");
                                    disconnected_emitted = true;
                                    emit(&event_tx, &egui_ctx, DaemonEvent::Disconnected { reason });
                                    break;
                                }
                                None => {
                                    log::warn!(target: super::LOG_TARGET, "daemon ws stream ended");
                                    disconnected_emitted = true;
                                    emit(&event_tx, &egui_ctx, DaemonEvent::Disconnected {
                                        reason: closed_reason(requests.handshake_accepted).into(),
                                    });
                                    break;
                                }
                            }
                            if requests.handshake_failure.is_some() {
                                break;
                            }
                        }
                        () = &mut deadline_timer => {
                            timer_fired = true;
                            let now_mono = Instant::now().max(armed_deadline);
                            let now_wall = now_millis();
                            if requests.artifact_download.take_if(|download| now_mono >= download.deadline).is_some() {
                                emit(&event_tx, &egui_ctx, DaemonEvent::ArtifactDownloaded(Err("Artifact download timed out".into())));
                            }
                            if !requests.handshake_accepted {
                                if now_mono >= handshake_deadline {
                                    requests.handshake_failure = Some("The daemon did not finish signing in. Check that the host is online and that the app and daemon are up to date.".into());
                                    break;
                                }
                                last_tick_mono = now_mono;
                                last_tick_wall_ms = now_wall;
                                continue;
                            }
                            let now_tokio = tokio::time::Instant::now()
                                .max(tokio::time::Instant::from_std(armed_deadline));
                            requests.detaches.retain(|_, (agent_id, deadline)| {
                                if now_tokio < *deadline {
                                    return true;
                                }
                                emit(&event_tx, &egui_ctx, DaemonEvent::DetachAnswered {
                                    agent_id: agent_id.clone(), result: Err("Daemon reply timed out".into()),
                                });
                                false
                            });
                            requests.archives.retain(|_, (target, deadline)| {
                                if now_tokio < *deadline {
                                    return true;
                                }
                                emit(&event_tx, &egui_ctx, DaemonEvent::ArchiveAnswered {
                                    target: target.clone(), result: Err("Daemon reply timed out".into()),
                                });
                                false
                            });
                            let expected_span = armed_deadline.saturating_duration_since(last_tick_mono);
                            let mut force_probe = false;
                            if detect_sleep_wake_jump_after(
                                last_tick_mono,
                                now_mono,
                                last_tick_wall_ms,
                                now_wall,
                                expected_span,
                            ) {
                                log::info!(target: super::LOG_TARGET, "detected system sleep/wake jump; probing daemon connection");
                                wake_probe = Some((now_mono, now_mono + WAKE_PROBE_TIMEOUT));
                                force_probe = true;
                            }
                            last_tick_mono = now_mono;
                            last_tick_wall_ms = now_wall;
                            let stalled = if local_peer {
                                local_stall(last_inbound_at, now_mono)
                            } else {
                                detect_probe_stall(
                                    requests.seen_pong,
                                    last_inbound_at,
                                    probe_sent_at,
                                    wake_probe,
                                    now_mono,
                                )
                            };
                            if let Some(reason) = stalled {
                                log::warn!(target: super::LOG_TARGET, "daemon connection stalled: {reason}");
                                disconnected_emitted = true;
                                emit(&event_tx, &egui_ctx, DaemonEvent::Disconnected { reason: reason.into() });
                                break;
                            }
                            if force_probe || now_mono >= next_keepalive_at {
                                // Coalesced keepalive: TP3/TP1 combines heartbeat + ping into 1 frame.
                                let ping_req = next_req_id("ping");
                                let sent_at = now_wall;
                                requests.ping = Some((sent_at, now_mono));
                                probe_sent_at = Some(now_mono);
                                last_keepalive_at = now_mono;
                                next_keepalive_at =
                                    now_mono + adaptive_keepalive_interval(requests.presence.focused);
                                let ping_res = if requests.presence.terminal_id.is_none()
                                    && let Some(tp) = socket.tp_mut()
                                {
                                    let (agent_id, focused, active_at) = requests.heartbeat_fields();
                                    let active_iso = (active_at != sent_at).then(|| {
                                        jiff::Timestamp::from_millisecond(active_at as i64)
                                            .unwrap_or_default()
                                            .to_string()
                                    });
                                    let bytes = tp.encode_ping_heartbeat(
                                        &ping_req,
                                        sent_at,
                                        agent_id,
                                        focused,
                                        active_iso.as_deref(),
                                    );
                                    socket.send(Message::Binary(bytes.into())).await
                                } else {
                                    let _ = socket.send_json(requests.heartbeat()).await;
                                    socket.send_json(build_session_ping(&ping_req, sent_at)).await
                                };
                                if let Err(err) = ping_res {
                                    let reason = error_text(&err);
                                    log::warn!(target: super::LOG_TARGET, "daemon ws ping failed: {reason}");
                                    disconnected_emitted = true;
                                    emit(&event_tx, &egui_ctx, DaemonEvent::Disconnected { reason });
                                    break;
                                }
                            }
                        }
                    }
                }

                // An open socket proves little: a relay or a daemon that refuses the sign-in opens one too.
                if requests.handshake_accepted || reconnect_requested {
                    backoff = FIRST_RETRY;
                }
                if !disconnected_emitted && !reconnect_requested {
                    emit(
                        &event_tx,
                        &egui_ctx,
                        DaemonEvent::Disconnected {
                            reason: requests.handshake_failure.take().unwrap_or_else(|| CONNECTION_DROPPED.into()),
                        },
                    );
                }

                let (deferred_tx, deferred_rx) = crossbeam_channel::unbounded();
                let event_tx = if reconnect_requested {
                    &deferred_tx
                } else {
                    &event_tx
                };
                requests.binary_file_transfer = false;
                if requests.artifact_download.take().is_some() {
                    emit(event_tx, &egui_ctx, DaemonEvent::ArtifactDownloaded(Err(CONNECTION_DROPPED.into())));
                }
                if attention_changed || !requests.mutations.is_empty() {
                    requests.needs_full_refresh_on_reconnect = true;
                }
                for (_, cmd) in requests.mutations.drain() {
                    if let Some(event) = command_error(cmd, CONNECTION_DROPPED) {
                        emit(event_tx, &egui_ctx, event);
                    }
                }
                for (_, ask) in requests.asks.drain() {
                    if matches!(
                        ask,
                        Ask::ArchiveWorkspace { .. }
                            | Ask::UndoArchive { .. }
                            | Ask::RemoveProject { .. }
                    ) {
                        requests.needs_full_refresh_on_reconnect = true;
                    }
                    if matches!(
                        ask,
                        Ask::PairingOffer(_)
                            | Ask::ListRemoteDevices(_)
                            | Ask::RevokeRemoteDevice { .. }
                            | Ask::PluginRegistry
                            | Ask::CheckPluginUpdates
                            | Ask::UpdatePlugin { .. }
                            | Ask::InstallPlugin(_)
                            | Ask::InstallPinnedPlugin { .. }
                            | Ask::EnablePluginsForRepo(_)
                            | Ask::EnablePluginsForManager(_)
                            | Ask::InstallManager(_)
                            | Ask::Rename { .. }
                            | Ask::ReloadAgent { .. }
                            | Ask::MarkWorkspaceRead { .. }
                            | Ask::MarkWorkspaceUnread { .. }
                            | Ask::ChangeFile { .. }
                            | Ask::TerminalHandoff { .. }
                            | Ask::Daybreak { .. }
                            | Ask::CompactDaemonDatabase { .. }
                            | Ask::ArchiveWorkspace { .. }
                            | Ask::UndoArchive { .. }
                            | Ask::InspectArchive { .. }
                            | Ask::RemoveProject { .. }
                            | Ask::WithdrawQueued { .. }
                            | Ask::PromoteQueued { .. }
                            | Ask::StopBackgroundWork { .. }
                            | Ask::DiscoverLiveSessions { .. }
                            | Ask::HandoffLiveSession { .. }
                            | Ask::ImportSession { .. }
                            | Ask::SpydrWorktree { .. }
                            | Ask::BugTriageAddProject { .. }
                            | Ask::BugTriageRenameProject { .. }
                            | Ask::BugTriageCreateWorkspace { .. }
                            | Ask::BugTriageRenameWorkspace { .. }
                    ) {
                        emit(&event_tx, &egui_ctx, DaemonEvent::Answered {
                            ask, output: Err(CONNECTION_DROPPED.into()),
                        });
                    }
                }
                for (request_id, agent_id) in requests.permission_responses.drain() {
                    requests.needs_full_refresh_on_reconnect = true;
                    emit(
                        &event_tx,
                        &egui_ctx,
                        DaemonEvent::PermissionRespondFailed {
                            agent_id,
                            request_id,
                            error: CONNECTION_DROPPED.into(),
                        },
                    );
                }
                for (_, (workspace_id, pinned)) in requests.workspace_pins.drain() {
                    requests.needs_full_refresh_on_reconnect = true;
                    emit(
                        &event_tx,
                        &egui_ctx,
                        DaemonEvent::WorkspacePinFailed {
                            workspace_id,
                            pinned,
                            error: CONNECTION_DROPPED.into(),
                        },
                    );
                }
                for (_, agent_id) in requests.cancels.drain() {
                    requests.needs_full_refresh_on_reconnect = true;
                    emit(
                        &event_tx,
                        &egui_ctx,
                        DaemonEvent::CancelAgentFailed {
                            agent_id,
                            error: CONNECTION_DROPPED.into(),
                        },
                    );
                }
                if !requests.daemon_config_sets.is_empty() {
                    requests.needs_full_refresh_on_reconnect = true;
                    requests.aux_bootstrap_done &= !(AUX_DAEMON_CONFIG | AUX_PROVIDERS);
                    for (_, profiles) in requests.daemon_config_sets.drain() {
                        emit(
                            &event_tx,
                            &egui_ctx,
                            DaemonEvent::DaemonConfigSaveFailed {
                                profiles,
                                error: CONNECTION_DROPPED.into(),
                            },
                        );
                    }
                }
                for (_, req) in requests.plugin_rpcs.drain() {
                    emit(
                        &event_tx,
                        &egui_ctx,
                        DaemonEvent::PluginRpcFailed {
                            plugin_id: req.plugin_id,
                            method: req.method,
                            refresh_usage: req.refresh_usage,
                            reason: CONNECTION_DROPPED.into(),
                        },
                    );
                }
                requests.cua_stream = None;
                for (_, _) in requests.cua_wire_calls.drain() {
                    emit(
                        &event_tx,
                        &egui_ctx,
                        DaemonEvent::CuaWireAnswered {
                            error: Some(CONNECTION_DROPPED.into()),
                        },
                    );
                }
                for (_, (plugin_id, method, call)) in requests.plugin_calls.drain() {
                    emit(
                        &event_tx,
                        &egui_ctx,
                        DaemonEvent::PluginCallAnswered {
                            plugin_id,
                            method,
                            call,
                            output: Err(CONNECTION_DROPPED.into()),
                        },
                    );
                }
                for (_, pending) in requests.file_uploads.drain() {
                    emit(&event_tx, &egui_ctx, DaemonEvent::FileUploadFinished {
                        upload_id: pending.upload_id,
                        target: pending.target,
                        result: Err(CONNECTION_DROPPED.into()),
                    });
                }
                while let Ok(prepared) = upload_ready_rx.try_recv() {
                    emit(&event_tx, &egui_ctx, DaemonEvent::FileUploadFinished {
                        upload_id: prepared.upload_id,
                        target: prepared.target,
                        result: Err(CONNECTION_DROPPED.into()),
                    });
                }
                for (_, (agent_id, _)) in requests.detaches.drain() {
                    emit(&event_tx, &egui_ctx, DaemonEvent::DetachAnswered {
                        agent_id, result: Err(CONNECTION_DROPPED.into()),
                    });
                }
                for (_, (target, _)) in requests.archives.drain() {
                    emit(&event_tx, &egui_ctx, DaemonEvent::ArchiveAnswered {
                        target, result: Err(CONNECTION_DROPPED.into()),
                    });
                }
                for (_, client_message_id) in requests.immediate_switches.drain() {
                    emit(&event_tx, &egui_ctx, DaemonEvent::ProviderSwitchAnswered {
                        client_message_id,
                        queued: false,
                        committed: false,
                        error: Some(CONNECTION_DROPPED.into()),
                    });
                }
                for request_id in requests.control_requests.drain() {
                    emit(&event_tx, &egui_ctx, DaemonEvent::AgentControlAnswered {
                        request_id,
                        error: Some(CONNECTION_DROPPED.into()),
                        notice: None,
                    });
                }
                for (_, key) in requests.provider_controls_requests.drain() {
                    emit(&event_tx, &egui_ctx, DaemonEvent::ProviderControlsLoaded {
                        key,
                        controls: Vec::new(),
                        options: serde_json::Map::new(),
                        error: Some(CONNECTION_DROPPED.into()),
                    });
                }
                for (_, request) in requests.schedules.drain() {
                    if let Some(answer) = request.failed(CONNECTION_DROPPED) {
                        emit(&event_tx, &egui_ctx, answer);
                    }
                }
                for (_, (cwd, quick, installer)) in requests.terminal_create.drain() {
                    emit(event_tx, &egui_ctx, DaemonEvent::TerminalCreated {
                        cwd, quick, installer, result: Err(CONNECTION_DROPPED.into()),
                    });
                }
                for _ in requests.lan_pairing_starts.drain() {
                    emit(
                        &event_tx,
                        &egui_ctx,
                        DaemonEvent::LanPairingStartFailed {
                            error: "Connection dropped before pairing started".into(),
                        },
                    );
                }
                for (_, pairing_id) in requests.lan_pairing_submits.drain() {
                    emit(
                        &event_tx,
                        &egui_ctx,
                        DaemonEvent::LanPairingSubmitFailed {
                            pairing_id,
                            error: "Connection dropped while verifying PIN".into(),
                        },
                    );
                }
                if reconnect_requested {
                    reconnect_errors.extend(deferred_rx.try_iter());
                    continue 'retry;
                }
            }
            Err(error) => {
                if error == MISSING_RELAY_KEY {
                    // Only another address helps; park with zero timers armed.
                    park_offline = true;
                }
                emit(&event_tx, &egui_ctx, DaemonEvent::Disconnected { reason: error_text(&error) });
            }
        }

        let random = RandomState::new().build_hasher().finish();
        let retry_wait = (!park_offline).then(|| jittered(backoff, random));
        match wait_offline(retry_wait, &mut link.cmd_rx, &mut requests, &event_tx, &egui_ctx).await {
            Wake::Retry => backoff = next_retry(backoff, &url),
            Wake::Resumed => backoff = FIRST_RETRY,
            Wake::Reconnect { url: new_url, password: new_pw } => {
                requests.reset_for_host_switch(new_url != url);
                url = new_url;
                password = new_pw;
                backoff = FIRST_RETRY;
                park_offline = false;
            }
            Wake::WindowClosed => return Exit::WindowClosed,
        }
    }
}

fn handle_offline_command(
    cmd: UiCommand,
    requests: &mut Requests,
    event_tx: &Sender<DaemonEvent>,
    egui_ctx: &egui::Context,
) {
    match cmd {
        UiCommand::AddRelayToRemote {
            host_id,
            target_url,
            password: remote_pw,
            expected_server_id,
        } => {
            spawn_add_relay_to_remote(
                host_id,
                target_url,
                remote_pw,
                expected_server_id,
                event_tx.clone(),
                egui_ctx.clone(),
            );
        }
        // The next connection starts with these.
        UiCommand::SetAlerts(on) => requests.no_alerts = !on,
        UiCommand::SetClipboardSync(wanted) => {
            requests.clipboard_sync_wanted = wanted;
        }
        UiCommand::ReadDroppedLocalImages {
            paths,
            in_new_workspace,
            in_report,
        } => {
            spawn_read_dropped_local_images(
                paths,
                in_new_workspace,
                in_report,
                event_tx.clone(),
                egui_ctx.clone(),
            );
        }
        UiCommand::InspectDroppedSidebarFolders { paths } => {
            spawn_inspect_dropped_sidebar_folders(paths, event_tx.clone(), egui_ctx.clone());
        }
        UiCommand::PlayFor(band) => requests.band = band,
        UiCommand::Presence(presence) => requests.presence = presence,
        UiCommand::SetActiveWorkspace(ws_id) => requests.active_workspace_id = ws_id,
        UiCommand::ShowAlert(alert) => alerts::show(alert, event_tx, egui_ctx),
        UiCommand::DismissAlert { agent_id } => alerts::dismiss(&agent_id),
        UiCommand::PickFiles => crate::file_dialog::open(event_tx, egui_ctx),
        UiCommand::PickBoardAvatar => crate::file_dialog::open_avatar(event_tx, egui_ctx),
        other => {
            if let Some(answer) = refuse(other) {
                emit(event_tx, egui_ctx, answer);
            }
        }
    }
}

#[cfg(test)]
mod power_tests {
    use super::{
        ConnectionDeadlines, FOCUSED_KEEPALIVE_INTERVAL, IDLE_KEEPALIVE_INTERVAL,
        STALE_PEER_TIMEOUT, WAKE_PROBE_TIMEOUT, Wake, adaptive_keepalive_interval,
        detect_probe_stall, detect_sleep_wake_jump_after, next_connection_deadline, wait_offline,
        wait_to_retry,
    };
    use crate::client::backend::run_client_loop;
    use crate::client::requests::Requests;
    use crate::client::{DaemonEvent, Presence, UiCommand};
    use crate::time::{Duration, Instant};
    use crossbeam_channel::unbounded;
    use serde_json::{Value, json};
    use std::future::Future;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::task::{Context, Poll, Wake as TaskWake, Waker};
    use tokio::sync::mpsc;
    use tokio_tungstenite::tungstenite::Message;

    struct CountingWaker(AtomicUsize);

    impl TaskWake for CountingWaker {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }

        fn wake_by_ref(self: &Arc<Self>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[tokio::test]
    async fn offline_parked_and_backoff_waits_produce_zero_spurious_timer_wakeups() {
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        let (event_tx, _events) = unbounded();
        let ctx = egui::Context::default();
        let mut requests = Requests::default();

        // 1. Parked offline (wait = None, e.g. MISSING_RELAY_KEY): 0 timers armed over >1s,
        // focus changes stay parked, only Reconnect wakes it.
        {
            let counter = Arc::new(CountingWaker(AtomicUsize::new(0)));
            let waker = Waker::from(Arc::clone(&counter));
            let mut cx = Context::from_waker(&waker);
            let mut fut = Box::pin(wait_offline(None, &mut cmd_rx, &mut requests, &event_tx, &ctx));
            assert!(matches!(fut.as_mut().poll(&mut cx), Poll::Pending));

            tokio::time::sleep(Duration::from_millis(1_150)).await;
            assert_eq!(
                counter.0.load(Ordering::SeqCst),
                0,
                "parked offline wait must not arm a 1 Hz polling timer"
            );

            // Focus change while unrecoverably parked must not trigger a retry.
            cmd_tx
                .send(UiCommand::Presence(Presence { focused: true, ..Presence::default() }))
                .unwrap();
            assert!(matches!(fut.as_mut().poll(&mut cx), Poll::Pending));

            cmd_tx
                .send(UiCommand::Reconnect { url: "ws://127.0.0.1:6767/ws".into(), password: None })
                .unwrap();
            assert!(matches!(
                fut.as_mut().poll(&mut cx),
                Poll::Ready(Wake::Reconnect { url, password: None }) if url == "ws://127.0.0.1:6767/ws"
            ));
            drop(fut);
            assert!(requests.presence.focused);
        }

        // 2. Timed backoff wait (30s): 0 intermediate wakeups over >1s before the deadline.
        {
            requests.presence.focused = false;
            let counter = Arc::new(CountingWaker(AtomicUsize::new(0)));
            let waker = Waker::from(Arc::clone(&counter));
            let mut cx = Context::from_waker(&waker);
            let mut fut = Box::pin(wait_to_retry(
                Duration::from_secs(30),
                &mut cmd_rx,
                &mut requests,
                &event_tx,
                &ctx,
            ));
            assert!(matches!(fut.as_mut().poll(&mut cx), Poll::Pending));

            tokio::time::sleep(Duration::from_millis(1_150)).await;
            assert_eq!(
                counter.0.load(Ordering::SeqCst),
                0,
                "timed backoff wait must only arm its single deadline, never a 1 Hz poller"
            );

            // Returning focus cuts the backoff wait short immediately.
            cmd_tx
                .send(UiCommand::Presence(Presence { focused: true, ..Presence::default() }))
                .unwrap();
            assert!(matches!(fut.as_mut().poll(&mut cx), Poll::Ready(Wake::Retry)));
        }
    }

    #[test]
    fn adaptive_keepalive_deadlines_and_probe_stall_detection() {
        assert_eq!(adaptive_keepalive_interval(true), FOCUSED_KEEPALIVE_INTERVAL);
        assert_eq!(adaptive_keepalive_interval(false), IDLE_KEEPALIVE_INTERVAL);
        assert!(IDLE_KEEPALIVE_INTERVAL > FOCUSED_KEEPALIVE_INTERVAL);

        let t0 = Instant::now();
        // Long normal wait (30s) must not falsely report a sleep/wake jump.
        assert!(!detect_sleep_wake_jump_after(
            t0,
            t0 + Duration::from_secs(30),
            10_000,
            40_000,
            Duration::from_secs(30),
        ));
        // Wall-clock advance ahead of monotonic clock (Linux suspend) is detected.
        assert!(detect_sleep_wake_jump_after(
            t0,
            t0 + Duration::from_secs(30),
            10_000,
            50_000,
            Duration::from_secs(30),
        ));
        // Large monotonic overshoot past expected wait (macOS/Windows suspend) is detected.
        assert!(detect_sleep_wake_jump_after(
            t0,
            t0 + Duration::from_secs(36),
            10_000,
            46_000,
            Duration::from_secs(30),
        ));

        // Before handshake completes, only handshake_deadline (or earlier artifact timeout) is armed.
        let handshake_deadline = t0 + Duration::from_secs(12);
        let keepalive_at = t0 + Duration::from_secs(30);
        let mut deadlines = ConnectionDeadlines {
            handshake_accepted: false,
            handshake_deadline,
            keepalive_at,
            seen_pong: false,
            probe_sent_at: Some(t0),
            wake_probe_deadline: Some(t0 + WAKE_PROBE_TIMEOUT),
            artifact_deadline: None,
            request_timeout_deadline: Some(t0 + Duration::from_secs(2)),
        };
        assert_eq!(next_connection_deadline(&deadlines), handshake_deadline);

        // Idle after handshake with no in-flight probe: next wakeup is solely keepalive_at (30s).
        deadlines.handshake_accepted = true;
        deadlines.seen_pong = true;
        deadlines.probe_sent_at = None;
        deadlines.wake_probe_deadline = None;
        deadlines.request_timeout_deadline = None;
        assert_eq!(next_connection_deadline(&deadlines), keepalive_at);

        // With an in-flight probe, deadline tightens to sent_at + STALE_PEER_TIMEOUT (6s).
        deadlines.probe_sent_at = Some(t0 + Duration::from_secs(1));
        assert_eq!(
            next_connection_deadline(&deadlines),
            t0 + Duration::from_secs(1) + STALE_PEER_TIMEOUT
        );

        // Wake probe tightens further to wake_probe_deadline (3s).
        deadlines.wake_probe_deadline = Some(t0 + Duration::from_secs(1) + WAKE_PROBE_TIMEOUT);
        assert_eq!(
            next_connection_deadline(&deadlines),
            t0 + Duration::from_secs(1) + WAKE_PROBE_TIMEOUT
        );

        // Quiet idle periods without an in-flight probe never falsely trigger a stall disconnect.
        assert_eq!(
            detect_probe_stall(true, t0, None, None, t0 + Duration::from_secs(60)),
            None
        );
        // Unanswered probe stalls at STALE_PEER_TIMEOUT (6s) after sent_at.
        let sent_at = t0 + Duration::from_secs(30);
        assert_eq!(
            detect_probe_stall(true, t0, Some(sent_at), None, sent_at + Duration::from_secs(5)),
            None
        );
        assert!(
            detect_probe_stall(true, t0, Some(sent_at), None, sent_at + STALE_PEER_TIMEOUT)
                .is_some()
        );
        // Answered probe clears stall.
        assert_eq!(
            detect_probe_stall(
                true,
                sent_at + Duration::from_millis(50),
                Some(sent_at),
                None,
                sent_at + STALE_PEER_TIMEOUT
            ),
            None
        );
    }

    #[tokio::test]
    async fn connected_idle_session_sends_initial_rtt_ping_without_one_hz_spam() {
        use futures_util::{SinkExt, StreamExt};
        use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};
        use tokio_tungstenite::tungstenite::http::HeaderValue;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}/ws", listener.local_addr().unwrap());
        let (_cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (event_tx, event_rx) = unbounded();
        let client = tokio::spawn(run_client_loop(
            url,
            None,
            cmd_rx,
            event_tx,
            egui::Context::default(),
            None,
        ));

        let test = async {
            let (stream, _) = listener.accept().await.unwrap();
            let mut daemon = tokio_tungstenite::accept_hdr_async(
                stream,
                |_: &Request, mut response: Response| {
                    let headers = response.headers_mut();
                    headers.insert("sec-websocket-protocol", HeaderValue::from_static("turbopaseo"));
                    headers.insert("x-turbopaseo-protocol", HeaderValue::from_static("1"));
                    Ok(response)
                },
            )
            .await
            .unwrap();
            assert!(daemon.next().await.unwrap().unwrap().is_text());
            let info = json!({
                "type": "session",
                "message": {
                    "type": "status",
                    "payload": { "status": "server_info", "serverId": "power-test", "features": {} }
                }
            });
            daemon.send(Message::Text(info.to_string().into())).await.unwrap();

            // Wait for the initial ~1s RTT ping (draining bootstrap requests first).
            let mut ping_sent_at = None;
            let deadline = Instant::now() + Duration::from_secs(5);
            while ping_sent_at.is_none() {
                let remaining = deadline.saturating_duration_since(Instant::now());
                let msg = tokio::time::timeout(remaining, daemon.next())
                    .await
                    .expect("initial ping within 5s")
                    .unwrap()
                    .unwrap();
                if let Message::Text(text) = msg
                    && let Ok(v) = serde_json::from_str::<Value>(&text)
                    && v["message"]["type"] == "ping"
                {
                    let req_id = v["message"]["requestId"].as_str().unwrap().to_owned();
                    let sent_at = v["message"]["clientSentAt"].as_u64().unwrap();
                    ping_sent_at = Some(sent_at);
                    let pong = json!({
                        "type": "session",
                        "message": {
                            "type": "pong",
                            "payload": { "requestId": req_id, "clientSentAt": sent_at }
                        }
                    });
                    daemon.send(Message::Text(pong.to_string().into())).await.unwrap();
                }
            }

            // Confirm RTT telemetry arrived.
            let mut saw_rtt = false;
            let rtt_deadline = Instant::now() + Duration::from_secs(2);
            while !saw_rtt && Instant::now() < rtt_deadline {
                while let Ok(ev) = event_rx.try_recv() {
                    if matches!(ev, DaemonEvent::Rtt(_)) {
                        saw_rtt = true;
                    }
                }
                if !saw_rtt {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }
            assert!(saw_rtt, "initial RTT sample should still be emitted promptly");

            // Over the next 2.2s while idle, zero additional 1 Hz pings must be sent.
            let quiet_until = Instant::now() + Duration::from_millis(2_200);
            let mut extra_pings = 0usize;
            while Instant::now() < quiet_until {
                let rem = quiet_until.saturating_duration_since(Instant::now());
                match tokio::time::timeout(rem, daemon.next()).await {
                    Ok(Some(Ok(Message::Text(text)))) => {
                        if let Ok(v) = serde_json::from_str::<Value>(&text)
                            && v["message"]["type"] == "ping"
                        {
                            extra_pings += 1;
                        }
                    }
                    Ok(Some(Ok(_))) => {}
                    Ok(Some(Err(e))) => panic!("unexpected ws error while idle: {e}"),
                    Ok(None) => panic!("client unexpectedly disconnected while idle"),
                    Err(_) => break,
                }
            }
            assert_eq!(extra_pings, 0, "idle connected client must not send 1 Hz pings");
        };

        tokio::time::timeout(Duration::from_secs(15), test)
            .await
            .expect("idle ping test finished");
        client.abort();
    }
}
