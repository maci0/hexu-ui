#[cfg(test)]
mod tests;

use super::bootstrap::{
    AUX_DAEMON_CONFIG, AUX_DAEMON_STATUS, AUX_PLUGINS, AUX_PROVIDERS, AUX_SCHEDULES,
    append_missing_aux_bootstrap, plan_project_icon_fetches, plugin_bootstrap,
    project_icon_color,
};
use super::events::{emit, emit_timeline_result, emit_turn_end, emit_uploaded_image_result};
use super::inbound::readable;
use super::requests::{Requests, ScheduleRequest, replace_subscription};
use super::streams::diff_opened;
use super::{ArchiveTarget, DaemonEvent, LiveItem, PluginNews, TimelinePage, next_req_id};
use crate::agent_graph::HistoryRead;
use super::ask;
use crate::ask::Ask;
use crate::display::parse_iso_secs;
use crate::plugins::{PluginCatalogEntry, PluginListItem, PluginLogEntry};
use crate::protocol::{
    AgentFeature, AgentOptionControl, AgentPermissionRequest, AgentSnapshot, AttentionReason,
    BranchItem, CheckoutStatus, DaemonConfig, DaemonStatus, FileEntry, HostPresence, LanDiscoveredPeer,
    LanPairingIncoming, LanPairingResult, LanPairingStarted, LocalSpeechModel, PluginNotification,
    ProjectDescriptor, ProjectPlacement, ProviderSnapshotEntry, ProviderSubagentDescriptor,
    ScheduleRun, ScheduleSummary, ServerInfo, TerminalInfo, TimelineCursor, TimelineEntryPayload,
    TimelineItem, UploadedFileAttachment, WorkspaceDescriptor, build_browser_automation_response,
    build_browser_host_register, build_fetch_agents, build_fetch_archived_agents,
    build_fetch_workspaces, build_get_daemon_config, build_get_providers_snapshot,
    build_lan_discovery_list, build_lan_pairing_pending_list, build_plugin_list,
    build_project_icon_get, build_project_list, build_release_subscription,
    build_set_event_subscriptions_with_clipboard, build_speech_local_models_list,
    controls_from_features, options_from_features, wrap_session,
};
use base64::Engine as _;
use crossbeam_channel::Sender;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::sync::Arc;

/// Parses readable agents from a directory page.
fn directory_entries(payload: &Value) -> Option<Vec<(AgentSnapshot, Option<ProjectPlacement>)>> {
    let read = |entry: &Value| {
        let agent = AgentSnapshot::deserialize(entry.get("agent")?).ok()?;
        let project = entry.get("project").and_then(|p| ProjectPlacement::deserialize(p).ok());
        Some((agent, project))
    };
    Some(payload.get("entries")?.as_array()?.iter().filter_map(read).collect())
}

fn response_error(payload: &Value) -> String {
    let error = payload.get("error").and_then(Value::as_str);
    error.unwrap_or("The daemon gave no reason").to_owned()
}

/// Extracts `key` list from search response, or its error.
fn search_result<T: DeserializeOwned>(payload: &Value, key: &str) -> Result<Vec<T>, String> {
    if payload.get("error").is_some_and(|error| !error.is_null())
        || payload.get("available") == Some(&Value::Bool(false))
    {
        return Err(response_error(payload));
    }
    Ok(payload.get(key).and_then(readable).unwrap_or_default())
}

fn emit_daemon_config(
    payload: &Value, save: Option<bool>, tx: &Sender<DaemonEvent>, ctx: &egui::Context, requests: &mut Requests,
) {
    let config = payload.get("config").map(DaemonConfig::deserialize);
    if let Some(Ok(config)) = &config {
        requests.use_ugit = config.git.and_then(|git| git.use_ugit) == Some(true);
    }
    if let Some(profiles) = save {
        let event = match config {
            Some(Ok(config)) => DaemonEvent::DaemonConfigSaved { config: config.normalize(), profiles },
            _ => DaemonEvent::DaemonConfigSaveFailed { profiles, error: "Invalid settings response".into() },
        };
        return emit(tx, ctx, event);
    }
    match config {
        Some(Ok(config)) => emit(tx, ctx, DaemonEvent::DaemonConfigLoaded(config.normalize())),
        Some(Err(err)) => log::warn!(target: super::LOG_TARGET, "cannot read the settings of the daemon: {err}"),
        None => {}
    }
}

/// Another client, such as the `paseo-yolo` plugin, answered this permission request first.
/// Providers word the refusal differently, and binary errors omit the request type.
fn permission_already_answered(request_id: &str, reason: &str) -> bool {
    reason.contains("No pending ") && reason.ends_with(&format!("permission request with id '{request_id}'"))
}

fn observe_daemon_error(
    msg_type: &str,
    payload: &Value,
    request_id: Option<&str>,
    requests: &Requests,
    tx: &Sender<DaemonEvent>,
    ctx: &egui::Context,
) {
    let error = payload.get("error").and_then(Value::as_str)
        .or_else(|| payload.pointer("/error/message").and_then(Value::as_str));
    let Some(error) = error.filter(|error| !error.is_empty()) else { return };
    let checkout = request_id.and_then(|id| requests.checkout_status_requests.get(id));
    let branch = request_id.and_then(|id| requests.branch_queries.get(id));
    let diff = requests.diff.as_ref().filter(|_| requests.is_diff(request_id));
    let fallback_operation = match (msg_type, checkout, diff, branch) {
        ("rpc_error", Some(_), _, _) => "checkout_status_request",
        ("rpc_error", _, Some(_), _) => "diff.subscribe.request",
        ("rpc_error", _, _, Some(_)) => "branch_suggestions_request",
        _ => msg_type,
    };
    let operation = payload.get("requestType").and_then(Value::as_str).unwrap_or(fallback_operation);
    let git_operation = checkout.is_some() || branch.is_some() || diff.is_some()
        || ["checkout.", "checkout_", "diff.", "paseo_worktree_", "create_paseo_worktree_", "branch_suggestions_"]
            .iter().any(|prefix| operation.starts_with(prefix))
        || (operation.starts_with("workspace.") && error.to_ascii_lowercase().contains("worktree"))
        || (msg_type == "rpc_error" && request_id.is_some_and(|id| id.starts_with("wscreate-"))
            && error.to_ascii_lowercase().contains("worktree"));
    let command = payload.pointer("/error/command").and_then(Value::as_str)
        .or_else(|| payload.get("command").and_then(Value::as_str));
    let stderr = payload.pointer("/error/stderr").and_then(Value::as_str)
        .or_else(|| payload.get("stderr").and_then(Value::as_str));

    let git_operation = requests.use_ugit && git_operation
        && !matches!(payload.pointer("/error/code").and_then(Value::as_str), Some("NOT_GIT_REPO" | "NOT_ALLOWED"));
    // Forward Git failures when ugit is active, and explicit ugit errors before config is known.
    if !git_operation && !error.to_ascii_lowercase().contains("ugit")
        && !command.is_some_and(|command| command.contains("ugit"))
        && !stderr.is_some_and(|stderr| stderr.contains("ugit"))
    {
        return;
    }
    let cwd = payload.get("cwd").and_then(Value::as_str)
        .or_else(|| checkout.map(String::as_str))
        .or_else(|| branch.map(|(cwd, _)| cwd.as_str()))
        .or_else(|| diff.map(|read| read.cwd.as_str()));
    let mut context = String::new();
    for (label, value) in [
        ("Working directory", cwd),
        ("Workspace", payload.get("workspaceId").and_then(Value::as_str)),
        ("Project", payload.get("projectId").and_then(Value::as_str)),
        ("Error code", payload.pointer("/error/code").and_then(Value::as_str)),
    ] {
        if let Some(value) = value {
            context.push_str(&format!("{label}: {value}\n"));
        }
    }
    if let Some(read) = diff {
        context.push_str(&format!("Comparison: {:?}\n", read.compare));
    }
    let mut full_error = error.to_owned();
    let output = payload.pointer("/error/output").and_then(Value::as_str);
    for (label, value) in [("Git command failed", command), ("Stderr", stderr), ("Git output", output)] {
        if let Some(value) = value.filter(|value| !value.is_empty() && !error.contains(value)) {
            full_error.push_str(&format!("\n{label}: {value}"));
        }
    }
    emit(tx, ctx, DaemonEvent::DaemonGitFailure {
        operation: operation.to_owned(), git_operation, context, error: full_error,
    });
}

pub(super) fn handle_inbound_session_value(
    msg_type: &str,
    payload: &Value,
    tx: &Sender<DaemonEvent>,
    ctx: &egui::Context,
    requests: &mut Requests,
) -> Option<Vec<String>> {
    let answered = payload.get("requestId").and_then(Value::as_str);
    observe_daemon_error(msg_type, payload, answered, requests, tx, ctx);
    if let Some(mutation) = answered.and_then(|id| requests.mutations.remove(id)) {
        let rejected = payload.get("accepted") == Some(&Value::Bool(false));
        if msg_type == "rpc_error" || msg_type == "agent.metadata.update.response" && rejected {
            let reason = ask::reply_error(payload).unwrap_or("The daemon refused the change");
            if let Some(event) = super::commands::command_error(mutation, reason) {
                emit(tx, ctx, event);
            }
            return None;
        }
    }
    if let Some(ask) = answered.and_then(|id| requests.asks.remove(id)) {
        let release = matches!(ask, Ask::Queue { .. })
            .then(|| replace_subscription(&mut requests.queue_subscription, payload))
            .flatten();
        let output = if msg_type == "rpc_error" {
            Err(ask::reply_error(payload).unwrap_or("The daemon refused the request").to_owned())
        } else {
            ask::outcome(payload)
        };
        emit(tx, ctx, DaemonEvent::Answered { ask, output });
        return release;
    }

    match msg_type {
        "rpc_error" if answered.is_some_and(|id| id.starts_with("steer_queue-")) => {
            if let Ok(reply) = super::steer_queue::QueueReply::deserialize(payload) {
                emit(tx, ctx, DaemonEvent::SteerQueue(reply));
            }
        }
        "queue.list.response" | "queue.edit.response" | "queue.delete.response" => {
            if let Some(reply) = readable(payload) {
                emit(tx, ctx, DaemonEvent::SteerQueue(reply));
            }
        }
        "session.events.set_subscription.response" => {
            return replace_subscription(&mut requests.event_subscription, payload);
        }
        "browser.host.register.response" => {
            if let Some(ref host) = requests.browser_host {
                emit(
                    tx,
                    ctx,
                    DaemonEvent::BrowserHostRegistered {
                        label: host.identity.label.clone(),
                    },
                );
            }
            return replace_subscription(&mut requests.browser_host_subscription, payload);
        }
        "browser.automation.execute.request" => {
            if let (Some(host), Some(reply_tx)) =
                (requests.browser_host.clone(), requests.browser_reply_tx.clone())
            {
                let req = json!({ "type": msg_type, "payload": payload });
                let fallback_ws = requests.active_workspace_id.clone();
                tokio::spawn(async move {
                    let rx = host.execute_automation(req, fallback_ws);
                    if let Ok(payload) = rx.await {
                        let _ = reply_tx.send(build_browser_automation_response(payload));
                    }
                });
            }
            return None;
        }
        "agent.detach.response" => {
            let request_id = payload.get("requestId").and_then(Value::as_str);
            if let Some((agent_id, _)) = request_id.and_then(|id| requests.detaches.remove(id)) {
                let result = if payload.get("accepted").and_then(Value::as_bool) == Some(true) {
                    Ok(())
                } else {
                    Err(payload.get("error").and_then(Value::as_str).unwrap_or("Request failed").to_owned())
                };
                emit(tx, ctx, DaemonEvent::DetachAnswered { agent_id, result });
            }
        }
        "agent.queue.update" => emit(tx, ctx, DaemonEvent::QueueUpdate(payload.clone())),
        "agent.background_work.update" => {
            if let Some(agent_id) = payload.get("agentId").and_then(Value::as_str) {
                let items = payload.get("items").and_then(readable).unwrap_or_default();
                emit(tx, ctx, DaemonEvent::BackgroundWork { agent_id: agent_id.to_owned(), items });
            }
        }
        "agent_attention_required" => {
            // The daemon notifies one window unless the user is viewing the agent.
            if payload.get("shouldNotify") == Some(&Value::Bool(true))
                && let Some(agent_id) = payload.get("agentId").and_then(Value::as_str)
                && let Some(Ok(reason)) = payload.get("reason").map(AttentionReason::deserialize)
            {
                let body = payload.pointer("/notification/body").and_then(Value::as_str);
                let (agent_id, body) = (agent_id.to_owned(), body.unwrap_or_default().to_owned());
                emit(tx, ctx, DaemonEvent::AttentionRequired { agent_id, reason, body });
            }
        }
        "status" => {
            let status_kind = payload.get("status").and_then(Value::as_str).unwrap_or("");
            if status_kind == "server_info"
                && let Ok(info) = serde_json::from_value::<ServerInfo>(payload.clone())
            {
                requests.turbopaseo_version = info.wire_protocol_version();
                requests.pending_shm_fd_pass = info.tp3_shm.as_ref().is_some_and(|s| s.fd_pass);
                requests.pending_shm_path = info
                    .tp3_shm
                    .as_ref()
                    .and_then(|s| s.path.clone())
                    .filter(|s| !s.is_empty());
                let mut delta_resumed = false;
                if let Some(resume) = payload
                    .get("resume")
                    .or_else(|| payload.pointer("/features/resume"))
                {
                    if let Some(ep) = resume.get("epoch").and_then(Value::as_str) {
                        requests.resume_epoch = Some(ep.to_owned());
                    }
                    if let Some(seq) = resume.get("seq").and_then(Value::as_u64) {
                        requests.resume_seq = seq;
                    }
                    if resume.get("resumed").and_then(Value::as_bool) == Some(true)
                        && requests.has_directory_bootstrap()
                    {
                        delta_resumed = true;
                    }
                }
                let lan_pairing = info.features.lan_pairing;
                requests.hosts_subscription = None;
                let observe_hosts = info.features.connected_hosts.then(|| {
                    wrap_session(json!({
                        "type": "hosts.list.request",
                        "requestId": next_req_id("hosts"),
                        "observe": true,
                    }))
                });
                let server_id = info.server_id.clone();
                requests.handshake_accepted = true;
                requests.connected_server_id = Some(server_id.clone());
                let force_full = std::mem::take(&mut requests.needs_full_refresh_on_reconnect);
                if force_full {
                    delta_resumed = false;
                }
                // Resend daemon-deduplicated messages ONLY after `server_info` verifies
                // authentication and matching `server_id`. Messages belonging to a different
                // server are drained and failed rather than sent to the wrong host.
                let mut resend_payloads = Vec::new();
                let mut kept_messages = Vec::new();
                for msg in std::mem::take(&mut requests.messages) {
                    let matches_server = msg
                        .server_id
                        .as_deref()
                        .is_none_or(|orig| orig.is_empty() || orig == server_id);
                    if matches_server {
                        resend_payloads.push(msg.payload.clone());
                        kept_messages.push(msg);
                    } else {
                        let err = Some("Connected to a different daemon; message was not resent".to_owned());
                        let event = if msg.is_switch {
                            DaemonEvent::ProviderSwitchAnswered {
                                client_message_id: msg.client_message_id,
                                queued: false,
                                committed: false,
                                error: err,
                            }
                        } else {
                            DaemonEvent::MessageAnswered {
                                client_message_id: msg.client_message_id,
                                queued: false,
                                error: err,
                            }
                        };
                        emit(tx, ctx, event);
                    }
                }
                requests.messages = kept_messages;

                requests.clipboard_sync_supported = info.features.clipboard_sync;
                let sub_clipboard =
                    requests.clipboard_sync_wanted && requests.clipboard_sync_supported;
                emit(tx, ctx, DaemonEvent::Connected(info));
                if delta_resumed {
                    emit(tx, ctx, DaemonEvent::SessionResumed);
                    // The TP3 resume journal replays agent and workspace updates, not project
                    // metadata, custom project icons, or non-journaled initial snapshots.
                    let mut resume_reqs = vec![
                        build_set_event_subscriptions_with_clipboard(
                            &next_req_id("subev"),
                            !requests.no_alerts,
                            sub_clipboard,
                        ),
                        build_project_list(&next_req_id("projlist")),
                    ];
                    append_missing_aux_bootstrap(requests, &mut resume_reqs, false);
                    if lan_pairing {
                        resume_reqs.push(build_lan_discovery_list(&next_req_id("landisc"), true, false));
                        resume_reqs.push(build_lan_pairing_pending_list(&next_req_id("lanpend"), true));
                    }
                    if let Some(ref host) = requests.browser_host {
                        resume_reqs.push(build_browser_host_register(
                            &next_req_id("bhost"),
                            &host.identity.label,
                            &host.identity.instance_id,
                        ));
                    }
                    resume_reqs.extend(observe_hosts);
                    resume_reqs.extend(resend_payloads);
                    return Some(resume_reqs);
                }
                let mut initial = vec![
                    build_set_event_subscriptions_with_clipboard(
                        &next_req_id("subev"),
                        !requests.no_alerts,
                        sub_clipboard,
                    ),
                    build_fetch_workspaces(&next_req_id("workspaces")),
                    build_fetch_agents(&next_req_id("agents")),
                    build_project_list(&next_req_id("projlist")),
                ];
                append_missing_aux_bootstrap(requests, &mut initial, true);
                if lan_pairing {
                    initial.push(build_lan_discovery_list(&next_req_id("landisc"), true, true));
                    initial.push(build_lan_pairing_pending_list(&next_req_id("lanpend"), true));
                }
                if let Some(ref host) = requests.browser_host {
                    initial.push(build_browser_host_register(
                        &next_req_id("bhost"),
                        &host.identity.label,
                        &host.identity.instance_id,
                    ));
                }
                initial.extend(observe_hosts);
                initial.extend(resend_payloads);
                return Some(initial);
            } else if status_kind == "plugin_settings_changed" {
                let plugin_id = payload
                    .get("pluginId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let settings_id = payload
                    .get("settingsId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                emit(
                    tx,
                    ctx,
                    DaemonEvent::PluginSettingsChanged {
                        plugin_id,
                        settings_id,
                    },
                );
            } else if status_kind == "agent_refreshed" {
                let req_id = payload.get("requestId").and_then(Value::as_str).unwrap_or("");
                if let Some((plugin_id, method, call)) = requests.plugin_calls.remove(req_id) {
                    let output = Ok(Value::Null);
                    emit(tx, ctx, DaemonEvent::PluginCallAnswered { plugin_id, method, call, output });
                }
            } else if status_kind == "plugin_catalog_changed" {
                return Some(vec![build_plugin_list(&next_req_id("plist"))]);
            } else if status_kind == "daemon_config_changed" {
                emit_daemon_config(payload, None, tx, ctx, requests);
            }
        }
        "file.upload.response" => {
            let req_id = payload
                .get("requestId")
                .and_then(Value::as_str)
                .unwrap_or("");
            if let Some(pending) = requests.file_uploads.remove(req_id) {
                let err = payload
                    .get("error")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty());
                let result = if let Some(err) = err {
                    Err(err.to_owned())
                } else if let Some(file_val) = payload.get("file")
                    && !file_val.is_null()
                    && let Ok(file) = UploadedFileAttachment::deserialize(file_val)
                {
                    Ok(file)
                } else {
                    Err(format!("Upload of {} returned an invalid response", pending.file_name))
                };
                emit(
                    tx,
                    ctx,
                    DaemonEvent::FileUploadFinished {
                        upload_id: pending.upload_id,
                        target: pending.target,
                        result,
                    },
                );
            }
        }
        "clipboard.sync.update" => {
            let origin_id = payload
                .get("originId")
                .and_then(Value::as_str)
                .unwrap_or("");
            let content_hash = payload
                .get("contentHash")
                .and_then(Value::as_str)
                .unwrap_or("");
            let text = payload.get("text").and_then(Value::as_str).unwrap_or("");
            if !origin_id.is_empty() && !content_hash.is_empty() && !text.is_empty() {
                let origin_label = payload
                    .get("originLabel")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let byte_length = payload
                    .get("byteLength")
                    .and_then(Value::as_u64)
                    .map_or(text.len(), |n| n as usize);
                let sent_at_ms = payload
                    .get("sentAtMs")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                emit(
                    tx,
                    ctx,
                    DaemonEvent::ClipboardSyncReceived {
                        origin_id: origin_id.to_owned(),
                        origin_label,
                        content_hash: content_hash.to_owned(),
                        text: text.to_owned(),
                        byte_length,
                        sent_at_ms,
                    },
                );
            }
        }
        "agent.skills.reconcile.response" => {
            if let Some(installed) = payload.get("installed").and_then(Value::as_array) {
                emit(tx, ctx, DaemonEvent::AgentSkillsReconciled { installed: installed.len() });
            } else {
                emit(tx, ctx, DaemonEvent::ErrorBanner("Invalid built-in skills response".into()));
            }
        }
        "get_daemon_config_response" | "set_daemon_config_response" => {
            let save = payload.get("requestId").and_then(Value::as_str)
                .and_then(|id| requests.daemon_config_sets.remove(id));
            requests.aux_bootstrap_done |= AUX_DAEMON_CONFIG;
            emit_daemon_config(payload, save, tx, ctx, requests);
        }
        "cancel_agent_response" => {
            let req_id = payload.get("requestId").and_then(Value::as_str);
            let tracked = req_id.and_then(|id| requests.cancels.remove(id));
            let err = payload
                .get("error")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty());
            let rejected = payload.get("accepted") == Some(&Value::Bool(false));
            if err.is_some() || rejected {
                let agent_id = tracked
                    .or_else(|| payload.get("agentId").and_then(Value::as_str).map(str::to_owned))
                    .unwrap_or_default();
                if !agent_id.is_empty() {
                    emit(
                        tx,
                        ctx,
                        DaemonEvent::CancelAgentFailed {
                            agent_id,
                            error: err.unwrap_or("The daemon refused to stop the agent").to_owned(),
                        },
                    );
                }
            }
        }
        "workspace.pin.set.response" | "set_workspace_pin_response" => {
            let req_id = payload.get("requestId").and_then(Value::as_str);
            let tracked = req_id.and_then(|id| requests.workspace_pins.remove(id));
            let err = payload
                .get("error")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty());
            let rejected = payload.get("accepted") == Some(&Value::Bool(false));
            if let Some((workspace_id, pinned)) = tracked {
                let event = if err.is_some() || rejected {
                    DaemonEvent::WorkspacePinFailed {
                        workspace_id,
                        pinned,
                        error: err
                            .unwrap_or("The daemon refused to change the pin")
                            .to_owned(),
                    }
                } else {
                    DaemonEvent::WorkspacePinned {
                        workspace_id,
                        pinned,
                        pinned_at: payload
                            .get("pinnedAt")
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                    }
                };
                emit(tx, ctx, event);
            }
        }
        "speech.local_models.list.response" => {
            if let Some(err) = payload
                .get("error")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
            {
                emit(tx, ctx, DaemonEvent::LocalSpeechModelsLoaded(Err(err.to_owned())));
            } else if let Some(models_val) = payload.get("models")
                && let Some(models) = readable::<LocalSpeechModel>(models_val)
            {
                emit(tx, ctx, DaemonEvent::LocalSpeechModelsLoaded(Ok(models)));
            } else {
                emit(
                    tx,
                    ctx,
                    DaemonEvent::LocalSpeechModelsLoaded(Err(
                        "Invalid local speech models response".to_owned(),
                    )),
                );
            }
        }
        "speech.local_models.download.response" | "speech.local_models.delete.response" => {
            if let Some(err) = payload
                .get("error")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
            {
                emit(tx, ctx, DaemonEvent::LocalSpeechModelActionFailed(err.to_owned()));
            }
            return Some(vec![build_speech_local_models_list(&next_req_id("slmlist"))]);
        }
        "project.list.response" => {
            if let Some(proj_val) = payload.get("projects")
                && let Some(projects) = readable::<ProjectDescriptor>(proj_val)
            {
                let (follow_ups, cleared) = plan_project_icon_fetches(&projects, requests);
                emit(tx, ctx, DaemonEvent::ProjectsListed(projects));
                for project_id in cleared {
                    emit(tx, ctx, DaemonEvent::ProjectIconCleared(project_id));
                }
                if !follow_ups.is_empty() {
                    return Some(follow_ups);
                }
            }
        }
        "project.update" => {
            let kind = payload.get("kind").and_then(Value::as_str).unwrap_or("");
            if kind == "upsert" {
                if let Some(prj_val) = payload.get("project")
                    && let Ok(project) = ProjectDescriptor::deserialize(prj_val)
                {
                    let project_id = project.project_id.clone();
                    let next_rev = project.icon_revision_key();
                    emit(tx, ctx, DaemonEvent::ProjectUpsert(project));
                    if !project_id.is_empty() {
                        if let Some(rev) = next_rev {
                            if requests.project_icon_revisions.get(&project_id) != Some(&rev) {
                                requests
                                    .pending_project_icon_revisions
                                    .insert(project_id.clone(), rev);
                                return Some(vec![build_project_icon_get(
                                    &next_req_id("picon"),
                                    &project_id,
                                )]);
                            }
                        } else {
                            requests.pending_project_icon_revisions.remove(&project_id);
                            if requests.project_icon_revisions.remove(&project_id).is_some() {
                                emit(tx, ctx, DaemonEvent::ProjectIconCleared(project_id));
                            }
                        }
                    }
                }
            } else if kind == "remove"
                && let Some(project_id) = payload.get("projectId").and_then(Value::as_str)
            {
                requests.pending_project_icon_revisions.remove(project_id);
                requests.project_icon_revisions.remove(project_id);
                emit(tx, ctx, DaemonEvent::ProjectRemoved(project_id.to_owned()));
            }
        }
        "project.icon.get.response" => {
            if let Some(project_id) = payload.get("projectId").and_then(Value::as_str) {
                let pending_rev = requests.pending_project_icon_revisions.remove(project_id);
                if let Some(icon_obj) = payload.get("icon")
                    && !icon_obj.is_null()
                    && let Some(b64) = icon_obj.get("data").and_then(Value::as_str)
                    && let Ok(raw) = base64::engine::general_purpose::STANDARD.decode(b64)
                {
                    let mime_type = icon_obj
                        .get("mimeType")
                        .and_then(Value::as_str)
                        .unwrap_or("image/png")
                        .to_owned();
                    let color = project_icon_color(&raw, mime_type.contains("svg"));
                    if let Some(rev) = pending_rev {
                        requests.project_icon_revisions.insert(project_id.to_owned(), rev);
                    }
                    emit(
                        tx,
                        ctx,
                        DaemonEvent::ProjectIconLoaded {
                            project_id: project_id.to_owned(),
                            mime_type,
                            bytes: Arc::from(raw),
                            color,
                        },
                    );
                } else if payload
                    .get("error")
                    .and_then(Value::as_str)
                    .is_none_or(|e| e.trim().is_empty())
                    && requests.project_icon_revisions.remove(project_id).is_some()
                {
                    emit(tx, ctx, DaemonEvent::ProjectIconCleared(project_id.to_owned()));
                }
            }
        }
        "plugin.list.response" => {
            if let Some(list_val) = payload.get("plugins")
                && let Some(list) = readable::<PluginListItem>(list_val)
            {
                requests.aux_bootstrap_done |= AUX_PLUGINS;
                let follow_ups = plugin_bootstrap(requests, &list);
                emit(tx, ctx, DaemonEvent::PluginsListed(list));
                return (!follow_ups.is_empty()).then_some(follow_ups);
            }
        }
        "plugin.catalog.get.response" => {
            if let Some(list_val) = payload.get("plugins")
                && let Some(list) = readable::<PluginCatalogEntry>(list_val)
            {
                emit(tx, ctx, DaemonEvent::PluginCatalogLoaded(list));
            }
        }
        "plugin.logs.get.response" => {
            if let Some(plugin_id) = payload.get("pluginId").and_then(Value::as_str)
                && let Some(entries_val) = payload.get("entries")
                && let Some(entries) = readable::<PluginLogEntry>(entries_val)
            {
                emit(
                    tx,
                    ctx,
                    DaemonEvent::PluginLogsLoaded {
                        plugin_id: plugin_id.to_owned(),
                        entries,
                    },
                );
            }
        }
        "plugin.enable.response"
        | "plugin.disable.response"
        | "plugin.reload.response"
        | "plugin.remove.response" => {
            if let Some(err) = payload.get("error").and_then(Value::as_str)
                && !err.is_empty()
            {
                emit(tx, ctx, DaemonEvent::ErrorBanner(format!("Plugin error: {err}")));
            }
            return Some(vec![build_plugin_list(&next_req_id("plist"))]);
        }
        "plugin.rpc.invoke.response" => {
            let req_id = payload.get("requestId").and_then(Value::as_str).unwrap_or("");
            if requests.cua_wire_calls.remove(req_id).is_some() {
                let output = payload.get("output");
                let ok = output.and_then(|v| v.get("ok")).and_then(Value::as_bool).unwrap_or(true);
                let error = if ok {
                    None
                } else {
                    Some(
                        output
                            .and_then(|v| v.get("error"))
                            .and_then(Value::as_str)
                            .unwrap_or("The desktop took no input.")
                            .to_owned(),
                    )
                };
                emit(tx, ctx, DaemonEvent::CuaWireAnswered { error });
            } else if let Some((plugin_id, method, call)) = requests.plugin_calls.remove(req_id) {
                if let Some(reason) = ask::reply_error(payload) {
                    emit(tx, ctx, DaemonEvent::PluginCallAnswered {
                        plugin_id, method, call, output: Err(reason.to_owned()),
                    });
                    return None;
                }
                let output = payload.get("output").cloned().unwrap_or(Value::Null);
                if plugin_id == crate::cua::PLUGIN && call & crate::cua::PICTURE != 0 {
                    let (tx, ctx) = (tx.clone(), ctx.clone());
                    std::thread::spawn(move || {
                        let result = crate::cua::read_picture(output);
                        emit(&tx, &ctx, DaemonEvent::CuaPicture { call, result });
                    });
                    return None;
                }
                let output = Ok(output);
                emit(
                    tx,
                    ctx,
                    DaemonEvent::PluginCallAnswered {
                        plugin_id,
                        method,
                        call,
                        output,
                    },
                );
            } else if let Some(req) = requests.plugin_rpcs.remove(req_id) {
                let output = payload.get("output").cloned().unwrap_or(Value::Null);
                emit(
                    tx,
                    ctx,
                    DaemonEvent::PluginRpcResponse {
                        plugin_id: req.plugin_id,
                        method: req.method,
                        refresh_usage: req.refresh_usage,
                        output,
                    },
                );
            }
        }
        "plugin.rpc.subscribe.response" => {
            let text = |key: &str| payload.get(key).and_then(Value::as_str).unwrap_or("");
            let (request, stream) = (text("requestId"), text("subscriptionId"));
            if let Some(board) = requests.board.as_mut().filter(|board| board.request_id == request) {
                board.subscription_id = Some(stream.to_owned());
                return None;
            }
            if let Some(board) = requests.prefetched_board.as_mut().filter(|board| board.request_id == request) {
                board.subscription_id = Some(stream.to_owned());
                return None;
            }
            if request.starts_with("board-") {
                return Some(vec![build_release_subscription(&next_req_id("unsub"), stream)]);
            }
            if let Some(cua) = requests.cua.as_mut().filter(|cua| cua.request_id == request) {
                cua.subscription_id = Some(stream.to_owned());
                return None;
            }
            if request.starts_with("cua-") {
                return Some(vec![build_release_subscription(&next_req_id("unsub"), stream)]);
            }
            if let Some(cua_s) =
                requests.cua_stream.as_mut().filter(|s| s.request_id == request)
            {
                cua_s.subscription_id = Some(stream.to_owned());
                return None;
            }
            if request.starts_with("cuas-") {
                return Some(vec![build_release_subscription(&next_req_id("unsub"), stream)]);
            }
            if let Some(manager) = requests.manager.as_mut().filter(|m| m.request_id == request) {
                manager.subscription_id = Some(stream.to_owned());
                return None;
            }
            if request.starts_with("manager-") {
                return Some(vec![build_release_subscription(&next_req_id("unsub"), stream)]);
            }
            match requests.plugin_subs.remove(request) {
                Some(Some((plugin_id, sub))) => {
                    requests.plugin_streams.insert(stream.to_owned(), (plugin_id.clone(), sub));
                    emit(tx, ctx, DaemonEvent::PluginSubscription { plugin_id, sub, news: PluginNews::Live });
                }
                Some(None) => return Some(vec![build_release_subscription(&next_req_id("release"), stream)]),
                None => {}
            }
        }
        "plugin.rpc.event" | "plugin.rpc.closed"
            if requests.prefetched_board.as_ref().is_some_and(|board| {
                board.subscription_id.is_some()
                    && board.subscription_id.as_deref() == payload.get("subscriptionId").and_then(Value::as_str)
            }) =>
        {
            let board = requests.prefetched_board.take()?;
            let feed = payload.get("event").and_then(|event| crate::board::Feed::deserialize(event).ok())
                .map(crate::board::prepare_prefetched_feed);
            emit(tx, ctx, DaemonEvent::BoardPrefetched { workspace: board.workspace, feed });
            if msg_type == "plugin.rpc.event" {
                let stream = board.subscription_id?;
                return Some(vec![build_release_subscription(&next_req_id("unsub"), &stream)]);
            }
        }
        "plugin.rpc.event" | "plugin.rpc.closed"
            if requests.board.as_ref().is_some_and(|board| {
                board.subscription_id.is_some()
                    && board.subscription_id.as_deref() == payload.get("subscriptionId").and_then(Value::as_str)
            }) =>
        {
            let watch = requests.board.as_ref()?.watch;
            let result = if let Some(event) = payload.get("event") {
                crate::board::Feed::deserialize(event).map_err(|e| format!("Invalid board update: {e}"))
            } else {
                requests.board = None;
                Err(payload.get("error").and_then(Value::as_str).unwrap_or("Board closed").to_owned())
            };
            emit(tx, ctx, DaemonEvent::BoardFeed { watch, result });
        }
        "plugin.rpc.event" | "plugin.rpc.closed"
            if requests.cua.as_ref().is_some_and(|cua| {
                cua.subscription_id.is_some()
                    && cua.subscription_id.as_deref() == payload.get("subscriptionId").and_then(Value::as_str)
            }) =>
        {
            let watch = requests.cua.as_ref()?.watch;
            let result = if let Some(event) = payload.get("event") {
                crate::cua::CuaStatus::deserialize(event).map_err(|e| format!("Invalid update: {e}"))
            } else {
                requests.cua = None;
                Err(payload.get("error").and_then(Value::as_str).unwrap_or("The daemon stopped sending updates.").to_owned())
            };
            emit(tx, ctx, DaemonEvent::CuaStatus { watch, result });
        }
        "plugin.rpc.event" | "plugin.rpc.closed"
            if requests.cua_stream.as_ref().is_some_and(|s| {
                s.subscription_id.is_some()
                    && s.subscription_id.as_deref()
                        == payload.get("subscriptionId").and_then(Value::as_str)
            }) =>
        {
            let generation = requests.cua_stream.as_ref()?.generation;
            if let Some(event) = payload.get("event") {
                match event.get("type").and_then(Value::as_str) {
                    Some("ready") => {
                        let shm = event.get("shm").and_then(|s| {
                            Some(crate::cua::shm::ShmEndpoint {
                                shm_path: s.get("shmPath")?.as_str()?.to_owned(),
                                in_sock_path: s.get("inSockPath")?.as_str()?.to_owned(),
                                wake_sock_path: s.get("wakeSockPath")?.as_str()?.to_owned(),
                                dmabuf_sock_path: s
                                    .get("dmabufSockPath")
                                    .and_then(Value::as_str)
                                    .map(str::to_owned),
                            })
                        });
                        emit(
                            tx,
                            ctx,
                            DaemonEvent::CuaStreamStatus {
                                generation,
                                ready: true,
                                shm,
                                error: None,
                                fallback: false,
                            },
                        );
                    }
                    Some("error") => {
                        let msg = event
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("Desktop stream error.")
                            .to_owned();
                        requests.cua_stream = None;
                        emit(
                            tx,
                            ctx,
                            DaemonEvent::CuaStreamStatus {
                                generation,
                                ready: false,
                                shm: None,
                                error: Some(msg),
                                fallback: true,
                            },
                        );
                    }
                    _ => {}
                }
            } else {
                let err = payload.get("error").and_then(Value::as_str).map(str::to_owned);
                requests.cua_stream = None;
                emit(
                    tx,
                    ctx,
                    DaemonEvent::CuaStreamStatus {
                        generation,
                        ready: false,
                        shm: None,
                        error: err,
                        fallback: true,
                    },
                );
            }
        }
        "plugin.rpc.event" | "plugin.rpc.closed"
            if requests.manager.as_ref().is_some_and(|manager| {
                manager.subscription_id.is_some()
                    && manager.subscription_id.as_deref() == payload.get("subscriptionId").and_then(Value::as_str)
            }) =>
        {
            let watch = requests.manager.as_ref()?.watch;
            let result = if let Some(event) = payload.get("event") {
                Ok(event.clone())
            } else {
                requests.manager = None;
                Err(payload.get("error").and_then(Value::as_str).unwrap_or("Manager watch closed").to_owned())
            };
            emit(tx, ctx, DaemonEvent::ManagerEvent { watch, result });
        }
        "plugin.rpc.event" => {
            let stream = payload.get("subscriptionId").and_then(Value::as_str).unwrap_or("");
            if let Some((plugin_id, sub)) = requests.plugin_streams.get(stream).cloned() {
                let news = PluginNews::Event(payload.get("event").cloned().unwrap_or(Value::Null));
                emit(tx, ctx, DaemonEvent::PluginSubscription { plugin_id, sub, news });
            }
        }
        "plugin.rpc.closed" => {
            let stream = payload.get("subscriptionId").and_then(Value::as_str).unwrap_or("");
            if let Some((plugin_id, sub)) = requests.plugin_streams.remove(stream) {
                let news = if payload.get("error").is_some() { PluginNews::Lost } else { PluginNews::Ended };
                emit(tx, ctx, DaemonEvent::PluginSubscription { plugin_id, sub, news });
            }
        }
        "plugin.notification" => {
            if let Ok(notification) = PluginNotification::deserialize(payload) {
                emit(tx, ctx, DaemonEvent::PluginNotification(notification));
            }
        }
        "pong" => {
            requests.seen_pong = true;
            if let Some(sent) = payload.get("clientSentAt").and_then(Value::as_u64) {
                emit(tx, ctx, DaemonEvent::Rtt(requests.round_trip(sent)));
            }
        }
        "daemon.get_status.response" => {
            if let Ok(status) = serde_json::from_value::<DaemonStatus>(payload.clone()) {
                requests.aux_bootstrap_done |= AUX_DAEMON_STATUS;
                emit(tx, ctx, DaemonEvent::DaemonStatus(status));
            }
        }
        "hosts.list.response" | "hosts.changed" => {
            let initial = msg_type == "hosts.list.response";
            let subscription = payload.get("subscriptionId").and_then(Value::as_str);
            if (initial || subscription.is_some() && subscription == requests.hosts_subscription.as_deref())
                && let Some(hosts) = payload.pointer("/directory/hosts").and_then(readable::<HostPresence>)
            {
                emit(tx, ctx, DaemonEvent::HostPresenceUpdated(hosts));
            }
            if initial {
                return replace_subscription(&mut requests.hosts_subscription, payload);
            }
        }
        "lan.discovery.list.response" => {
            let peers = payload
                .get("peers")
                .and_then(readable::<LanDiscoveredPeer>)
                .unwrap_or_default();
            let enabled = payload.get("enabled").and_then(Value::as_bool).unwrap_or(true);
            let self_fingerprint = payload
                .get("selfFingerprint")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            emit(
                tx,
                ctx,
                DaemonEvent::LanDiscoveryUpdated {
                    peers,
                    enabled,
                    self_fingerprint,
                },
            );
            return replace_subscription(&mut requests.lan_discovery_subscription, payload);
        }
        "lan.discovery.changed" => {
            if let Some(peers) = payload.get("peers").and_then(readable::<LanDiscoveredPeer>) {
                emit(
                    tx,
                    ctx,
                    DaemonEvent::LanDiscoveryUpdated {
                        peers,
                        enabled: true,
                        self_fingerprint: None,
                    },
                );
            }
        }
        "lan.pairing.pending.list.response" => {
            let pending = payload
                .get("requests")
                .and_then(readable::<LanPairingIncoming>)
                .unwrap_or_default();
            emit(tx, ctx, DaemonEvent::LanPairingPendingUpdated(pending));
            return replace_subscription(&mut requests.lan_pairing_subscription, payload);
        }
        "lan.pairing.incoming" => {
            if let Some(req_val) = payload.get("request")
                && let Ok(incoming) = serde_json::from_value::<LanPairingIncoming>(req_val.clone())
            {
                emit(tx, ctx, DaemonEvent::LanPairingIncoming(incoming));
            }
        }
        "lan.pairing.resolved" => {
            if let Some(pairing_id) = payload.get("pairingId").and_then(Value::as_str) {
                let outcome = payload
                    .get("outcome")
                    .and_then(Value::as_str)
                    .unwrap_or("cancelled")
                    .to_owned();
                let peer_label = payload
                    .get("peerLabel")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
                emit(
                    tx,
                    ctx,
                    DaemonEvent::LanPairingResolved {
                        pairing_id: pairing_id.to_owned(),
                        outcome,
                        peer_label,
                    },
                );
            }
        }
        "lan.pairing.start.response" => {
            if let Some(req_id) = payload.get("requestId").and_then(Value::as_str) {
                requests.lan_pairing_starts.remove(req_id);
            }
            if let Ok(started) = serde_json::from_value::<LanPairingStarted>(payload.clone()) {
                emit(tx, ctx, DaemonEvent::LanPairingStarted(started));
            }
        }
        "lan.pairing.submit_pin.response" => {
            if let Some(req_id) = payload.get("requestId").and_then(Value::as_str) {
                requests.lan_pairing_submits.remove(req_id);
            }
            if let Some(paired_val) = payload.get("paired")
                && let Ok(result) = serde_json::from_value::<LanPairingResult>(paired_val.clone())
            {
                emit(tx, ctx, DaemonEvent::LanPairingCompleted(result));
            }
        }
        "resources.snapshot.response" => {
            emit(tx, ctx, DaemonEvent::HostResourcesSnapshot(payload.clone()));
        }
        "get_providers_snapshot_response" | "providers_snapshot_update" => {
            if let Some(entries_val) = payload.get("entries")
                && let Some(entries) = readable::<ProviderSnapshotEntry>(entries_val)
            {
                requests.aux_bootstrap_done |= AUX_PROVIDERS;
                emit(tx, ctx, DaemonEvent::ProvidersSnapshot(entries));
            }
        }
        "fetch_workspaces_response" => {
            requests.had_workspaces_snapshot = true;
            let workspaces = payload
                .get("entries")
                .and_then(readable::<WorkspaceDescriptor>)
                .unwrap_or_default();
            let empty_projects = payload
                .get("emptyProjects")
                .and_then(readable::<ProjectDescriptor>)
                .unwrap_or_default();
            emit(
                tx,
                ctx,
                DaemonEvent::WorkspacesSnapshot {
                    workspaces,
                    empty_projects,
                },
            );
            return replace_subscription(&mut requests.workspace_subscription, payload);
        }
        "workspace_update" => {
            let kind = payload.get("kind").and_then(Value::as_str).unwrap_or("");
            if kind == "upsert" {
                if let Some(ws_val) = payload.get("workspace")
                    && let Ok(ws) = serde_json::from_value::<WorkspaceDescriptor>(ws_val.clone())
                {
                    emit(tx, ctx, DaemonEvent::WorkspaceUpsert(ws));
                }
            } else if kind == "remove"
                && let Some(id) = payload.get("id").and_then(Value::as_str)
            {
                let empty_project = payload
                    .get("emptyProject")
                    .and_then(|v| serde_json::from_value::<ProjectDescriptor>(v.clone()).ok());
                let removed_project_id = payload
                    .get("removedProjectId")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
                emit(
                    tx,
                    ctx,
                    DaemonEvent::WorkspaceRemove {
                        id: id.to_owned(),
                        empty_project,
                        removed_project_id,
                    },
                );
            }
        }
        "fetch_agents_response" => {
            if let Some(mut list) = directory_entries(payload) {
                for (agent, _) in &mut list {
                    agent.normalize_option_controls();
                }
                requests.had_agents_snapshot = true;
                if let Some(band) = &requests.band {
                    for (agent, _) in &list {
                        band.set_status(&agent.id, agent.agent_status());
                    }
                }
                emit(tx, ctx, DaemonEvent::AgentsSnapshot(list));
            }
            return replace_subscription(&mut requests.agent_subscription, payload);
        }
        "fetch_agent_response" => {
            if let Some(agent_val) = payload.get("agent").filter(|v| !v.is_null())
                && let Ok(mut agent) = serde_json::from_value::<AgentSnapshot>(agent_val.clone())
            {
                agent.normalize_option_controls();
                if agent.controls.is_none() {
                    // Full JSON response from the daemon with no controls/features means 0 controls.
                    agent.controls = Some(Vec::new());
                }
                let project = payload
                    .get("project")
                    .and_then(|p| serde_json::from_value::<ProjectPlacement>(p.clone()).ok());
                emit(tx, ctx, DaemonEvent::AgentUpsert(agent, project));
            }
        }
        "provider.controls.list.response" => {
            let request_id = payload.get("requestId").and_then(Value::as_str);
            if let Some(key) = request_id.and_then(|id| requests.provider_controls_requests.remove(id))
            {
                let controls = payload
                    .get("controls")
                    .and_then(readable::<AgentOptionControl>)
                    .unwrap_or_default();
                let options = payload
                    .get("options")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                let error = payload
                    .get("error")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
                emit(
                    tx,
                    ctx,
                    DaemonEvent::ProviderControlsLoaded {
                        key,
                        controls,
                        options,
                        error,
                    },
                );
            }
        }
        "list_provider_features_response" => {
            let request_id = payload.get("requestId").and_then(Value::as_str);
            if let Some(key) = request_id.and_then(|id| requests.provider_controls_requests.remove(id))
            {
                let features = payload
                    .get("features")
                    .and_then(readable::<AgentFeature>)
                    .unwrap_or_default();
                let controls = controls_from_features(&features);
                let options = options_from_features(&features);
                let error = payload
                    .get("error")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
                emit(
                    tx,
                    ctx,
                    DaemonEvent::ProviderControlsLoaded {
                        key,
                        controls,
                        options,
                        error,
                    },
                );
            }
        }
        "fetch_agent_history_response" => {
            let mut list = directory_entries(payload)?;
            let oldest = list.last().and_then(|(agent, _)| parse_iso_secs(agent.updated_at.as_deref()?));
            let is_new = oldest.zip(requests.archive_since).is_some_and(|(at, since)| at >= since);
            let left = if requests.archive_pages > 0 || !is_new {
                &mut requests.archive_pages
            } else {
                &mut requests.new_archive_pages
            };
            let next = payload.pointer("/pageInfo/nextCursor").and_then(Value::as_str);
            let next = next.filter(|_| *left > 0);
            *left = left.saturating_sub(1);
            // Older daemons send active agents too.
            list.retain(|(agent, _)| agent.archived_at.is_some());
            emit(tx, ctx, DaemonEvent::ArchivedAgentsListed { list, is_last: next.is_none() });
            return Some(vec![build_fetch_archived_agents(&next_req_id("arch"), Some(next?))]);
        }
        "agent_update" => {
            let kind = payload.get("kind").and_then(Value::as_str).unwrap_or("");
            if kind == "upsert" {
                if let Some(agent_val) = payload.get("agent")
                    && let Ok(mut agent) = serde_json::from_value::<AgentSnapshot>(agent_val.clone())
                {
                    agent.normalize_option_controls();
                    let project = payload
                        .get("project")
                        .and_then(|p| serde_json::from_value::<ProjectPlacement>(p.clone()).ok());
                    if let Some(band) = &requests.band {
                        if agent.archived_at.is_some() {
                            band.leave(&agent.id);
                        } else {
                            band.set_status(&agent.id, agent.agent_status());
                        }
                    }
                    emit(tx, ctx, DaemonEvent::AgentUpsert(agent, project));
                }
            } else if kind == "remove"
                && let Some(id) = payload.get("agentId").and_then(Value::as_str)
            {
                if let Some(band) = &requests.band {
                    band.leave(id);
                }
                emit(tx, ctx, DaemonEvent::AgentRemove(id.to_owned()));
            }
        }
        "agent_status" => {
            if let Some(info_val) = payload.get("info")
                && let Ok(mut agent) = serde_json::from_value::<AgentSnapshot>(info_val.clone())
            {
                agent.normalize_option_controls();
                emit(tx, ctx, DaemonEvent::AgentUpsert(agent, None));
            }
        }
        "agent.create.response" => {
            let agent = payload.get("agent")
                .and_then(|agent| AgentSnapshot::deserialize(agent).ok())
                .map(|mut agent| {
                    agent.normalize_option_controls();
                    agent
                });
            let error = payload.get("error").and_then(Value::as_str).map(ToOwned::to_owned);
            let req_id = payload.get("requestId").and_then(Value::as_str);
            if let Some(request_id) = req_id.filter(|id| id.starts_with("arena-")) {
                let error = error.or_else(|| agent.is_none().then(|| response_error(payload)));
                emit(tx, ctx, DaemonEvent::ArenaCreated { request_id: request_id.to_owned(), agent, error });
            } else if let Some(agent) = agent {
                emit(tx, ctx, DaemonEvent::AgentCreated { agent, error });
            } else {
                emit(tx, ctx, DaemonEvent::CreateFailed(response_error(payload)));
            }
        }
        "workspace.create.response" => {
            if let Some(ws_val) = payload.get("workspace")
                && !ws_val.is_null()
                && let Ok(workspace) = serde_json::from_value::<WorkspaceDescriptor>(ws_val.clone())
            {
                let agent = payload
                    .get("agent")
                    .filter(|v| !v.is_null())
                    .and_then(|v| serde_json::from_value::<AgentSnapshot>(v.clone()).ok());
                let error = payload.get("error").and_then(Value::as_str).map(ToOwned::to_owned);
                emit(tx, ctx, DaemonEvent::WorkspaceCreated { workspace, agent, error });
            } else {
                emit(tx, ctx, DaemonEvent::CreateFailed(response_error(payload)));
            }
        }
        "project.add.response"
        | "project.create_directory.response"
        | "project.github.clone.response" => {
            if let Some(prj_val) = payload.get("project")
                && !prj_val.is_null()
                && let Ok(project) = serde_json::from_value::<ProjectDescriptor>(prj_val.clone())
            {
                emit(tx, ctx, DaemonEvent::ProjectAdded(project));
                return Some(vec![build_project_list(&next_req_id("projlist"))]);
            }
            emit(tx, ctx, DaemonEvent::ProjectAddFailed(response_error(payload)));
        }
        "workspace.github.search_repositories.response" => {
            let req_id = payload.get("requestId").and_then(Value::as_str).unwrap_or("");
            let query = requests.github_queries.remove(req_id).unwrap_or_default();
            let found = search_result(payload, "repositories");
            emit(tx, ctx, DaemonEvent::GithubReposLoaded { query, found });
        }
        "directory_suggestions_response" => {
            let req_id = payload.get("requestId").and_then(Value::as_str).unwrap_or("");
            let query = requests.dir_queries.remove(req_id).unwrap_or_default();
            let found = search_result(payload, "directories");
            emit(tx, ctx, DaemonEvent::DirectorySuggestionsLoaded { query, found });
        }
        "branch_suggestions_response" => {
            let req_id = payload.get("requestId").and_then(Value::as_str).unwrap_or("");
            let (cwd, query) = requests.branch_queries.remove(req_id).unwrap_or_default();
            let found = if payload.get("branchDetails").is_some() {
                search_result(payload, "branchDetails")
            } else {
                let named = |name| BranchItem { name, ..Default::default() };
                search_result(payload, "branches")
                    .map(|names| names.into_iter().map(named).collect())
            };
            emit(tx, ctx, DaemonEvent::BranchSuggestionsLoaded { cwd, query, found });
        }
        "agent_archived" | "agent_deleted" => {
            let request_id = payload.get("requestId").and_then(Value::as_str);
            if msg_type == "agent_archived" && requests.answer_archive(request_id, Ok(()), tx, ctx) {
                return None;
            }
            if let Some(id) = payload.get("agentId").and_then(Value::as_str) {
                emit(tx, ctx, DaemonEvent::AgentRemove(id.to_owned()));
            }
        }
        "agent.timeline.set_subscription.response" => {
            return replace_subscription(&mut requests.timeline_subscription, payload);
        }
        "fetch_agent_timeline_response" => {
            if let Some(req_id) = payload.get("requestId").and_then(Value::as_str) {
                if let Some(agent_id) = requests.history_reads.remove(req_id) {
                    let read = HistoryRead::from_page(payload);
                    emit(tx, ctx, DaemonEvent::HistoryRead { agent_id, read });
                    return None;
                }
                requests.timelines.remove(req_id);
            }
            let agent_id = payload
                .get("agentId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let req_id = payload.get("requestId").and_then(Value::as_str);
            if let Some(reason) = payload.get("error").and_then(Value::as_str) {
                emit_timeline_result(tx, ctx, req_id, agent_id, Err(reason.to_owned()));
                return None;
            }
            let flag = |key: &str| payload.get(key).and_then(Value::as_bool);
            let cursor = |key: &str| TimelineCursor::deserialize(payload.get(key)?).ok();
            let page = TimelinePage {
                entries: payload.get("entries").and_then(readable).unwrap_or_default(),
                is_older: payload.get("direction").and_then(Value::as_str) == Some("before")
                    && !flag("reset").unwrap_or(false),
                start: cursor("startCursor"),
                end: cursor("endCursor"),
                has_older: flag("hasOlder").unwrap_or(false),
            };
            emit_timeline_result(tx, ctx, req_id, agent_id, Ok(page));
        }
        "agent_stream" => {
            let agent_id = payload
                .get("agentId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let timestamp = payload
                .get("timestamp")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let at = TimelineCursor::deserialize(payload).ok();
            if let Some(event) = payload.get("event") {
                let ev_type = event.get("type").and_then(Value::as_str).unwrap_or("");
                match ev_type {
                    "timeline" => {
                        if let Some(item_val) = event.get("item")
                            && let Ok(item) = TimelineItem::deserialize(item_val)
                        {
                            if let Some(band) = &requests.band {
                                band.hear(&agent_id, &item);
                            }
                            let live = LiveItem::new(item, timestamp, at).with_event_metrics(event, "turnMetrics");
                            emit(tx, ctx, DaemonEvent::TimelineStreamItem { agent_id, live });
                        }
                    }
                    "turn_completed" | "turn_failed" | "turn_canceled" => emit_turn_end(tx, ctx, agent_id, timestamp, event),
                    "permission_requested" => {
                        if let Some(req_val) = event.get("request")
                            && let Ok(req) =
                                serde_json::from_value::<AgentPermissionRequest>(req_val.clone())
                        {
                            if let Some(band) = &requests.band {
                                band.set_status(&agent_id, crate::protocol::AgentStatus::NeedsInput);
                            }
                            emit(
                                tx,
                                ctx,
                                DaemonEvent::PermissionRequested {
                                    agent_id,
                                    request: req,
                                },
                            );
                        }
                    }
                    "permission_resolved" => {
                        if let Some(req_id) = event.get("requestId").and_then(Value::as_str) {
                            requests.permission_responses.remove(req_id);
                            emit(
                                tx,
                                ctx,
                                DaemonEvent::PermissionResolved {
                                    agent_id,
                                    request_id: req_id.to_owned(),
                                },
                            );
                        }
                    }
                    _ => {}
                }
            }
        }
        "agent.timeline.replacement" | "agent.timeline.rewind" => {
            if let Some(agent_id) = payload.get("agentId").and_then(Value::as_str) {
                emit(
                    tx,
                    ctx,
                    DaemonEvent::TimelineReplacement {
                        agent_id: agent_id.to_owned(),
                    },
                );
            }
        }
        "agent.provider_subagents.list.response" => {
            let error = payload.get("error").and_then(Value::as_str).map(str::to_owned);
            let parent_agent_id = payload
                .get("parentAgentId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            if parent_agent_id.is_empty() {
                return None;
            }
            let subagents = payload
                .get("subagents")
                .and_then(readable::<ProviderSubagentDescriptor>)
                .unwrap_or_default();
            emit(
                tx,
                ctx,
                DaemonEvent::ProviderSubagentsListed {
                    parent_agent_id,
                    subagents,
                    error,
                },
            );
        }
        "agent.provider_subagents.timeline.get.response" => {
            let parent_agent_id = payload
                .get("parentAgentId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let subagent_id = payload
                .get("subagentId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            if parent_agent_id.is_empty() || subagent_id.is_empty() {
                return None;
            }
            if let Some(reason) = payload.get("error").and_then(Value::as_str) {
                emit(
                    tx,
                    ctx,
                    DaemonEvent::ProviderSubagentTimelineFailed {
                        parent_agent_id,
                        subagent_id,
                        reason: reason.to_owned(),
                    },
                );
                return None;
            }
            if let Some(desc_val) = payload.get("descriptor")
                && !desc_val.is_null()
                && let Ok(desc) =
                    serde_json::from_value::<ProviderSubagentDescriptor>(desc_val.clone())
            {
                emit(tx, ctx, DaemonEvent::ProviderSubagentUpsert(desc));
            }
            let epoch = payload
                .get("epoch")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let provider = payload
                .get("provider")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let rows = payload
                .get("rows")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|row| {
                            let item = TimelineItem::deserialize(row.get("item")?).ok()?;
                            let timestamp = row
                                .get("timestamp")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_owned();
                            let seq = row.get("seq").and_then(Value::as_u64).unwrap_or(0);
                            let seq_start = row
                                .get("seqStart")
                                .and_then(Value::as_u64)
                                .unwrap_or(seq);
                            let seq_end = row
                                .get("seqEnd")
                                .and_then(Value::as_u64)
                                .unwrap_or(seq);
                            Some(TimelineEntryPayload {
                                provider: provider.clone(),
                                item,
                                turn_id: None,
                                timestamp,
                                seq_start,
                                seq_end,
                                turn_metrics: Vec::new(),
                            })
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let end = payload
                .get("endCursor")
                .and_then(|v| TimelineCursor::deserialize(v).ok())
                .or_else(|| {
                    rows.last().map(|r| TimelineCursor {
                        epoch: epoch.clone(),
                        seq: r.seq_end,
                    })
                });
            let start = payload
                .get("startCursor")
                .and_then(|v| TimelineCursor::deserialize(v).ok());
            let flag = |key: &str| payload.get(key).and_then(Value::as_bool).unwrap_or(false);
            let page = TimelinePage {
                entries: rows,
                is_older: false,
                start,
                end,
                has_older: flag("hasOlder"),
            };
            page.prepare_code();
            emit(
                tx,
                ctx,
                DaemonEvent::ProviderSubagentTimelineLoaded {
                    parent_agent_id,
                    subagent_id,
                    page,
                },
            );
        }
        "agent.provider_subagents.update" => {
            let kind = payload.get("kind").and_then(Value::as_str).unwrap_or("");
            match kind {
                "upsert" => {
                    if let Some(sub_val) = payload.get("subagent")
                        && let Ok(desc) =
                            serde_json::from_value::<ProviderSubagentDescriptor>(sub_val.clone())
                    {
                        emit(tx, ctx, DaemonEvent::ProviderSubagentUpsert(desc));
                    }
                }
                "timeline" => {
                    let parent_agent_id = payload
                        .get("parentAgentId")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let subagent_id = payload
                        .get("subagentId")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let timestamp = payload
                        .get("timestamp")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let epoch = payload
                        .get("epoch")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let seq = payload.get("seq").and_then(Value::as_u64);
                    if !parent_agent_id.is_empty()
                        && !subagent_id.is_empty()
                        && let Some(item_val) = payload.get("item")
                        && let Ok(item) = TimelineItem::deserialize(item_val)
                    {
                        if let Some(band) = &requests.band {
                            band.hear_subagent(&parent_agent_id, &subagent_id, &item);
                        }
                        let at = seq.map(|seq| TimelineCursor { epoch, seq });
                        emit(
                            tx,
                            ctx,
                            DaemonEvent::ProviderSubagentTimelineItem {
                                parent_agent_id,
                                subagent_id,
                                live: LiveItem::new(item, timestamp, at),
                            },
                        );
                    }
                }
                "remove" => {
                    if let (Some(parent_agent_id), Some(subagent_id)) = (
                        payload.get("parentAgentId").and_then(Value::as_str),
                        payload.get("subagentId").and_then(Value::as_str),
                    ) {
                        emit(
                            tx,
                            ctx,
                            DaemonEvent::ProviderSubagentRemove {
                                parent_agent_id: parent_agent_id.to_owned(),
                                subagent_id: subagent_id.to_owned(),
                            },
                        );
                    }
                }
                _ => {}
            }
        }
        "agent.provider_subagents.archive.response" => {
            if let Some(parent_agent_id) = payload.get("parentAgentId").and_then(Value::as_str)
                && let Some(archived) = payload.get("archived").and_then(Value::as_array)
            {
                for entry in archived {
                    if let Some(subagent_id) = entry.get("subagentId").and_then(Value::as_str) {
                        emit(
                            tx,
                            ctx,
                            DaemonEvent::ProviderSubagentRemove {
                                parent_agent_id: parent_agent_id.to_owned(),
                                subagent_id: subagent_id.to_owned(),
                            },
                        );
                    }
                }
            }
            let request_id = payload.get("requestId").and_then(Value::as_str);
            if let Some((ArchiveTarget::ProviderSubagent { subagent_id, .. }, _)) =
                request_id.and_then(|id| requests.archives.get(id))
            {
                let archived = payload.get("archived").and_then(Value::as_array);
                let result = if let Some(error) = payload.get("error").and_then(Value::as_str) {
                    Err(error.to_owned())
                } else if archived.into_iter().flatten().any(|entry| {
                    entry.get("subagentId").and_then(Value::as_str) == Some(subagent_id.as_str())
                }) {
                    Ok(())
                } else {
                    Err(format!("Daemon skipped subagent {subagent_id}"))
                };
                requests.answer_archive(request_id, result, tx, ctx);
            }
        }
        "agent_permission_request" => {
            let agent_id = payload
                .get("agentId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            if let Some(req_val) = payload.get("request")
                && let Ok(req) = serde_json::from_value::<AgentPermissionRequest>(req_val.clone())
            {
                emit(
                    tx,
                    ctx,
                    DaemonEvent::PermissionRequested {
                        agent_id,
                        request: req,
                    },
                );
            }
        }
        "agent_permission_resolved" => {
            if let (Some(agent_id), Some(req_id)) = (
                payload.get("agentId").and_then(Value::as_str),
                payload.get("requestId").and_then(Value::as_str),
            ) {
                requests.permission_responses.remove(req_id);
                emit(
                    tx,
                    ctx,
                    DaemonEvent::PermissionResolved {
                        agent_id: agent_id.to_owned(),
                        request_id: req_id.to_owned(),
                    },
                );
            }
        }
        "file_explorer_response" => {
            let request_id = payload.get("requestId").and_then(Value::as_str);
            let cwd = payload
                .get("cwd")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let path = payload
                .get("path")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let mode = payload.get("mode").and_then(Value::as_str).unwrap_or("");
            let error = payload
                .get("error")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            if let Some(full_path) =
                request_id.and_then(|id| requests.image_reads.remove(id))
            {
                let content = payload
                    .get("file")
                    .and_then(|f| f.get("content"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                emit_uploaded_image_result(tx, ctx, full_path, content, error);
                return None;
            }
            if let Some(id) = request_id.and_then(super::commands::explorer_prefetch_id) {
                use super::events::ExplorerPrefetchResult;
                let directory = payload.get("directory");
                let file = payload.get("file");
                let result = if error.is_some() {
                    None
                } else if mode == "list" {
                    directory
                        .and_then(|d| d.get("entries"))
                        .and_then(readable::<FileEntry>)
                        .map(ExplorerPrefetchResult::Directory)
                } else {
                    file.filter(|f| {
                        matches!(
                            f.get("encoding").and_then(Value::as_str),
                            None | Some("utf-8")
                        )
                    })
                    .and_then(|f| f.get("content"))
                    .and_then(Value::as_str)
                    .map(|content| ExplorerPrefetchResult::Text(content.to_owned()))
                };
                emit(tx, ctx, DaemonEvent::ExplorerPrefetched { id, result });
                return None;
            }
            if mode == "list" {
                let entries = payload
                    .get("directory")
                    .and_then(|d| d.get("entries"))
                    .and_then(readable::<FileEntry>)
                    .unwrap_or_default();
                let event = if let Some((_, cwd)) = requests.files_root_prefetch
                    .take_if(|(id, _)| Some(id.as_str()) == request_id)
                {
                    DaemonEvent::PrefetchedFilesRoot { cwd, entries, error }
                } else {
                    DaemonEvent::FileListLoaded { cwd, path, entries, error }
                };
                emit(tx, ctx, event);
            } else if mode == "file" {
                let content = payload
                    .get("file")
                    .and_then(|f| f.get("content"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                emit(
                    tx,
                    ctx,
                    DaemonEvent::FileContentLoaded {
                        request_id: request_id.map(str::to_owned),
                        cwd,
                        path,
                        content,
                        error,
                    },
                );
            }
        }
        "checkout_status_response" | "checkout_status_update" => {
            if let Some(req_id) = payload.get("requestId").and_then(Value::as_str) {
                requests.checkout_status_requests.remove(req_id);
            }
            if let Some(status) = CheckoutStatus::from_payload(payload) {
                emit(tx, ctx, DaemonEvent::CheckoutStatus(status));
            }
        }
        "diff.subscribe.response" => return diff_opened(payload, tx, ctx, requests),
        "list_terminals_response" | "terminals_changed" => {
            if msg_type == "terminals_changed"
                && let Err(end) = requests.watched(payload)
            {
                return end.map(|message| vec![message]);
            }
            if let Some(terms) = payload
                .get("terminals")
                .and_then(readable::<TerminalInfo>)
            {
                let cwd = payload.get("cwd").and_then(Value::as_str).map(str::to_owned);
                emit(tx, ctx, DaemonEvent::TerminalsListed { cwd, terminals: terms });
            }
        }
        "subscribe_terminal_response" => {
            let id = payload.get("subscriptionId").and_then(Value::as_str);
            let request = payload.get("requestId").and_then(Value::as_str);
            let slot = payload.get("slot").and_then(Value::as_u64).and_then(|n| u8::try_from(n).ok());
            let resumed = payload.get("resumed").and_then(Value::as_bool).unwrap_or(false);
            let stream_epoch = payload
                .get("streamEpoch")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let stream_offset = payload.get("streamOffset").and_then(Value::as_u64);
            if let Some(at) = requests.observed.iter().position(|seen| request == Some(seen.request_id.as_str())) {
                if let Some(slot) = slot {
                    let generation = requests.observed[at].generation;
                    requests.observed[at].subscription = Some((slot, id.map(str::to_owned)));
                    if resumed {
                        emit(
                            tx,
                            ctx,
                            DaemonEvent::TerminalResumed {
                                generation,
                                stream_epoch,
                                stream_offset,
                            },
                        );
                    }
                } else {
                    let generation = requests.observed.swap_remove(at).generation;
                    let error = payload.get("error").and_then(Value::as_str)
                        .unwrap_or("Could not open terminal stream");
                    emit(tx, ctx, DaemonEvent::TerminalEnded { generation, error: Some(error.into()) });
                }
            } else if let Some(id) = id {
                return Some(vec![build_release_subscription(&next_req_id("unsub"), id)]);
            }
        }
        "terminal_stream_exit" => {
            if let Some(at) = requests.observed.iter().position(|active| {
                let id = active.subscription.as_ref().and_then(|(_, id)| id.as_deref());
                payload.get("terminalId").and_then(Value::as_str) == Some(active.terminal_id.as_str())
                    && active.subscription.is_some()
                    && payload.get("subscriptionId").and_then(Value::as_str) == id
            }) {
                let active = requests.observed.swap_remove(at);
                let error = payload.get("error").and_then(Value::as_str).map(str::to_owned);
                emit(tx, ctx, DaemonEvent::TerminalEnded { generation: active.generation, error });
                return active.release().map(|message| vec![message]);
            }
        }
        "kill_terminal_response" => {
            if let (Some(id), Some(success)) = (payload.get("terminalId").and_then(Value::as_str),
                payload.get("success").and_then(Value::as_bool))
            {
                emit(tx, ctx, DaemonEvent::TerminalClosed { terminal_id: id.into(), success });
            }
        }
        "create_terminal_response" => {
            if let Some(request) = payload.get("requestId").and_then(Value::as_str)
                && let Some((cwd, quick, installer)) = requests.terminal_create.remove(request)
            {
                let result = payload.get("terminal")
                    .and_then(|terminal| serde_json::from_value(terminal.clone()).ok())
                    .ok_or_else(|| payload.get("error").and_then(Value::as_str)
                        .unwrap_or("Could not create terminal").to_owned());
                emit(tx, ctx, DaemonEvent::TerminalCreated { cwd, quick, installer, result });
            }
        }
        "schedule/list/response" => {
            if let Some(req_id) = payload.get("requestId").and_then(Value::as_str) {
                requests.schedules.remove(req_id);
            }
            requests.aux_bootstrap_done |= AUX_SCHEDULES;
            if let Some(err) = ask::reply_error(payload) {
                emit(tx, ctx, DaemonEvent::SchedulesFailed(err.to_owned()));
                return None;
            }
            let schedules = payload
                .get("schedules")
                .and_then(readable::<ScheduleSummary>)
                .unwrap_or_default();
            emit(tx, ctx, DaemonEvent::SchedulesListed(schedules));
        }
        "schedule/logs/response" => {
            let tracked = payload
                .get("requestId")
                .and_then(Value::as_str)
                .and_then(|id| requests.schedules.remove(id));
            let Some(ScheduleRequest::Logs(schedule_id)) = tracked else {
                return None;
            };
            if let Some(err) = ask::reply_error(payload) {
                emit(
                    tx,
                    ctx,
                    DaemonEvent::ScheduleLogsFailed {
                        schedule_id,
                        reason: err.to_owned(),
                    },
                );
                return None;
            }
            let runs = payload
                .get("runs")
                .and_then(readable::<ScheduleRun>)
                .unwrap_or_default();
            emit(tx, ctx, DaemonEvent::ScheduleLogsLoaded { schedule_id, runs });
        }
        "schedule/create/response" | "schedule/update/response" => {
            let tracked = payload
                .get("requestId")
                .and_then(Value::as_str)
                .and_then(|id| requests.schedules.remove(id));
            if matches!(tracked, Some(ScheduleRequest::Save)) {
                let error = ask::reply_error(payload);
                let saved = match error {
                    Some(error) => Err(error.to_owned()),
                    None => payload
                        .get("schedule")
                        .and_then(|v| serde_json::from_value(v.clone()).ok())
                        .ok_or_else(|| "The daemon returned no schedule".to_owned()),
                };
                emit(tx, ctx, DaemonEvent::ScheduleSaved(saved));
            }
        }
        "schedule/pause/response"
        | "schedule/resume/response"
        | "schedule/run-once/response"
        | "schedule/inspect/response" => {
            let tracked = payload
                .get("requestId")
                .and_then(Value::as_str)
                .and_then(|id| requests.schedules.remove(id));
            if let Some(err) = ask::reply_error(payload) {
                match tracked {
                    Some(ScheduleRequest::Action(schedule_id)) => emit(
                        tx,
                        ctx,
                        DaemonEvent::ScheduleActionFailed {
                            schedule_id,
                            reason: err.to_owned(),
                        },
                    ),
                    _ => emit(tx, ctx, DaemonEvent::ErrorBanner(err.to_owned())),
                }
                return None;
            }
            if let Some(sched_val) = payload.get("schedule")
                && !sched_val.is_null()
                && let Ok(schedule) = serde_json::from_value::<ScheduleSummary>(sched_val.clone())
            {
                let runs = sched_val.get("runs").and_then(readable::<ScheduleRun>);
                emit(tx, ctx, DaemonEvent::ScheduleUpdated { schedule, runs });
            } else if let Some(ScheduleRequest::Action(schedule_id)) = tracked {
                emit(tx, ctx, DaemonEvent::ScheduleActionFailed {
                    schedule_id,
                    reason: "The daemon returned an unreadable schedule. Refresh the list before retrying.".into(),
                });
            }
        }
        "schedule/delete/response" => {
            let tracked = payload
                .get("requestId")
                .and_then(Value::as_str)
                .and_then(|id| requests.schedules.remove(id));
            let schedule_id = payload
                .get("scheduleId")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
                .or_else(|| match tracked {
                    Some(ScheduleRequest::Action(id)) => Some(id),
                    _ => None,
                });
            if let Some(err) = ask::reply_error(payload) {
                match schedule_id {
                    Some(schedule_id) => emit(
                        tx,
                        ctx,
                        DaemonEvent::ScheduleActionFailed {
                            schedule_id,
                            reason: err.to_owned(),
                        },
                    ),
                    None => emit(tx, ctx, DaemonEvent::ErrorBanner(err.to_owned())),
                }
                return None;
            }
            if let Some(schedule_id) = schedule_id {
                emit(tx, ctx, DaemonEvent::ScheduleDeleted(schedule_id));
            }
        }
        "set_agent_model_response"
        | "set_agent_mode_response"
        | "set_agent_thinking_response"
        | "set_agent_feature_response"
        | "agent.config.apply.response" => {
            let request_id = payload.get("requestId").and_then(Value::as_str);
            if let Some(request_id) = request_id
                && requests.control_requests.remove(request_id)
            {
                let refused = payload.get("accepted").and_then(Value::as_bool) == Some(false);
                let reason = payload
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("Request rejected");
                let error = refused.then(|| reason.to_owned());
                let notice = payload
                    .get("notice")
                    .and_then(|n| n.get("message"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                emit(
                    tx,
                    ctx,
                    DaemonEvent::AgentControlAnswered {
                        request_id: request_id.to_owned(),
                        error,
                        notice,
                    },
                );
            }
        }
        "send_agent_message_response" => {
            let request_id = payload.get("requestId").and_then(Value::as_str);
            if let Some((client_message_id, _)) = requests.answered(request_id) {
                let refused = payload.get("accepted").and_then(Value::as_bool) == Some(false);
                let reason = payload.get("error").and_then(Value::as_str).unwrap_or("no reason given");
                let error = refused.then(|| reason.to_owned());
                let queued = payload.get("deliveryStatus").and_then(Value::as_str) == Some("queued");
                emit(tx, ctx, DaemonEvent::MessageAnswered { client_message_id, queued, error });
            }
        }
        "agent.provider.switch.response" => {
            let has_agent = payload
                .get("agent")
                .filter(|v| !v.is_null())
                .and_then(|v| serde_json::from_value::<AgentSnapshot>(v.clone()).ok())
                .map(|mut snap| {
                    snap.normalize_option_controls();
                    emit(tx, ctx, DaemonEvent::AgentUpsert(snap, None));
                })
                .is_some();
            let request_id = payload.get("requestId").and_then(Value::as_str);
            if let Some((client_message_id, _)) = requests.answered(request_id) {
                let refused = payload.get("accepted").and_then(Value::as_bool) == Some(false);
                let queued = payload.get("deliveryStatus").and_then(Value::as_str) == Some("queued");
                let committed = !queued && (!refused || has_agent);
                let reason = payload
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("no reason given");
                let error = refused.then(|| reason.to_owned());
                emit(
                    tx,
                    ctx,
                    DaemonEvent::ProviderSwitchAnswered {
                        client_message_id,
                        queued,
                        committed,
                        error,
                    },
                );
            }
        }
        "rpc_error" => {
            let reason = ask::reply_error(payload).unwrap_or("Request failed").to_owned();
            let req_id = payload.get("requestId").and_then(Value::as_str);
            if let Some(request_id) = req_id.filter(|id| id.starts_with("arena-")) {
                emit(tx, ctx, DaemonEvent::ArenaCreated {
                    request_id: request_id.to_owned(), agent: None, error: Some(reason),
                });
            } else if let Some(request_id) = req_id.filter(|id| id.starts_with("arenaread-")) {
                emit(tx, ctx, DaemonEvent::ArenaRead { request_id: request_id.to_owned(), result: Err(reason) });
            } else if let Some(watch) =
                requests.terminals.take_if(|watch| Some(watch.request_id.as_str()) == req_id)
            {
                emit(tx, ctx, DaemonEvent::TerminalsRefused { cwd: watch.cwd, error: reason });
            } else if let Some((cwd, quick, installer)) = req_id.and_then(|id| requests.terminal_create.remove(id)) {
                emit(tx, ctx, DaemonEvent::TerminalCreated { cwd, quick, installer, result: Err(reason) });
            } else if let Some((agent_id, _)) = req_id.and_then(|id| requests.detaches.remove(id)) {
                emit(tx, ctx, DaemonEvent::DetachAnswered { agent_id, result: Err(reason) });
            } else if requests.archives.contains_key(req_id.unwrap_or_default()) {
                requests.answer_archive(req_id, Err(reason), tx, ctx);
            } else if let Some(request_id) =
                req_id.filter(|id| requests.control_requests.remove(*id))
            {
                emit(
                    tx,
                    ctx,
                    DaemonEvent::AgentControlAnswered {
                        request_id: request_id.to_owned(),
                        error: Some(reason),
                        notice: None,
                    },
                );
            } else if let Some(key) = req_id.and_then(|id| requests.provider_controls_requests.remove(id)) {
                emit(
                    tx,
                    ctx,
                    DaemonEvent::ProviderControlsLoaded {
                        key,
                        controls: Vec::new(),
                        options: serde_json::Map::new(),
                        error: Some(reason),
                    },
                );
            } else if let Some((client_message_id, is_switch)) = requests.answered(req_id) {
                if is_switch {
                    emit(
                        tx,
                        ctx,
                        DaemonEvent::ProviderSwitchAnswered {
                            client_message_id,
                            queued: false,
                            committed: false,
                            error: Some(reason),
                        },
                    );
                } else {
                    emit(
                        tx,
                        ctx,
                        DaemonEvent::MessageAnswered {
                            client_message_id,
                            queued: false,
                            error: Some(reason),
                        },
                    );
                }
            } else if let Some((_, cwd)) = requests.files_root_prefetch.take_if(|(id, _)| Some(id.as_str()) == req_id) {
                emit(tx, ctx, DaemonEvent::PrefetchedFilesRoot { cwd, entries: Vec::new(), error: Some(reason) });
            } else if let Some(board) = requests.prefetched_board.take_if(|b| Some(b.request_id.as_str()) == req_id) {
                emit(tx, ctx, DaemonEvent::BoardPrefetched { workspace: board.workspace, feed: None });
            } else if let Some(board) = requests.board.take_if(|b| Some(b.request_id.as_str()) == req_id) {
                emit(tx, ctx, DaemonEvent::BoardFeed { watch: board.watch, result: Err(reason) });
            } else if let Some(cua) = requests.cua.take_if(|c| Some(c.request_id.as_str()) == req_id) {
                emit(tx, ctx, DaemonEvent::CuaStatus { watch: cua.watch, result: Err(reason) });
            } else if let Some(cua_s) =
                requests.cua_stream.take_if(|s| Some(s.request_id.as_str()) == req_id)
            {
                emit(
                    tx,
                    ctx,
                    DaemonEvent::CuaStreamStatus {
                        generation: cua_s.generation,
                        ready: false,
                        shm: None,
                        error: Some(reason),
                        fallback: true,
                    },
                );
            } else if req_id.and_then(|id| requests.cua_wire_calls.remove(id)).is_some() {
                emit(tx, ctx, DaemonEvent::CuaWireAnswered { error: Some(reason) });
            } else if let Some(manager) = requests.manager.take_if(|m| Some(m.request_id.as_str()) == req_id) {
                emit(tx, ctx, DaemonEvent::ManagerEvent { watch: manager.watch, result: Err(reason) });
            } else if let Some((plugin_id, method, call)) =
                req_id.and_then(|id| requests.plugin_calls.remove(id))
            {
                emit(
                    tx,
                    ctx,
                    DaemonEvent::PluginCallAnswered {
                        plugin_id,
                        method,
                        call,
                        output: Err(reason),
                    },
                );
            } else if let Some(asked) = req_id.and_then(|id| requests.plugin_subs.remove(id)) {
                if let Some((plugin_id, sub)) = asked {
                    let news = PluginNews::Refused(reason);
                    emit(tx, ctx, DaemonEvent::PluginSubscription { plugin_id, sub, news });
                }
            } else if let Some(()) = req_id.and_then(|id| requests.lan_pairing_starts.remove(id)) {
                emit(tx, ctx, DaemonEvent::LanPairingStartFailed { error: reason });
            } else if let Some(pairing_id) =
                req_id.and_then(|id| requests.lan_pairing_submits.remove(id))
            {
                emit(
                    tx,
                    ctx,
                    DaemonEvent::LanPairingSubmitFailed {
                        pairing_id,
                        error: reason,
                    },
                );
            } else if let Some(req) = req_id.and_then(|id| requests.plugin_rpcs.remove(id)) {
                emit(
                    tx,
                    ctx,
                    DaemonEvent::PluginRpcFailed {
                        plugin_id: req.plugin_id,
                        method: req.method,
                        refresh_usage: req.refresh_usage,
                        reason,
                    },
                );
            } else if let Some(cwd) = req_id.and_then(|id| requests.checkout_status_requests.remove(id)) {
                emit(tx, ctx, DaemonEvent::CheckoutStatus(CheckoutStatus { cwd, ..Default::default() }));
            } else if requests.is_diff(req_id) {
                requests.fail_diff(tx, ctx, reason);
            } else if let Some(agent_id) = req_id.and_then(|id| requests.timelines.remove(id)) {
                emit(tx, ctx, DaemonEvent::TimelineFailed { agent_id, reason });
            } else if let Some(agent_id) = req_id.and_then(|id| requests.history_reads.remove(id)) {
                emit(tx, ctx, DaemonEvent::HistoryRead { agent_id, read: None });
            } else if let Some(query) = req_id.and_then(|id| requests.dir_queries.remove(id)) {
                let found = Err(reason);
                emit(tx, ctx, DaemonEvent::DirectorySuggestionsLoaded { query, found });
            } else if let Some(query) = req_id.and_then(|id| requests.github_queries.remove(id)) {
                let found = Err(reason);
                emit(tx, ctx, DaemonEvent::GithubReposLoaded { query, found });
            } else if let Some((cwd, query)) =
                req_id.and_then(|id| requests.branch_queries.remove(id))
            {
                let found = Err(reason);
                emit(tx, ctx, DaemonEvent::BranchSuggestionsLoaded { cwd, query, found });
            } else if let Some(sched) = req_id.and_then(|id| requests.schedules.remove(id)) {
                emit(
                    tx,
                    ctx,
                    match sched {
                        ScheduleRequest::List => DaemonEvent::SchedulesFailed(reason),
                        ScheduleRequest::Logs(schedule_id) => {
                            DaemonEvent::ScheduleLogsFailed { schedule_id, reason }
                        }
                        ScheduleRequest::Action(schedule_id) => {
                            DaemonEvent::ScheduleActionFailed { schedule_id, reason }
                        }
                        ScheduleRequest::Save => DaemonEvent::ScheduleSaved(Err(reason)),
                    },
                );
            } else if let Some(agent_id) =
                req_id.and_then(|id| requests.permission_responses.remove(id))
            {
                let req_id_str = req_id.unwrap_or_default().to_owned();
                if permission_already_answered(&req_id_str, &reason) {
                    emit(
                        tx,
                        ctx,
                        DaemonEvent::PermissionResolved {
                            agent_id,
                            request_id: req_id_str,
                        },
                    );
                } else {
                    emit(
                        tx,
                        ctx,
                        DaemonEvent::PermissionRespondFailed {
                            agent_id,
                            request_id: req_id_str,
                            error: reason,
                        },
                    );
                }
            } else if let Some((workspace_id, pinned)) =
                req_id.and_then(|id| requests.workspace_pins.remove(id))
            {
                emit(
                    tx,
                    ctx,
                    DaemonEvent::WorkspacePinFailed {
                        workspace_id,
                        pinned,
                        error: reason,
                    },
                );
            } else if let Some(agent_id) = req_id.and_then(|id| requests.cancels.remove(id)) {
                emit(
                    tx,
                    ctx,
                    DaemonEvent::CancelAgentFailed {
                        agent_id,
                        error: reason,
                    },
                );
            } else if let Some(profiles) = req_id.and_then(|id| requests.daemon_config_sets.remove(id)) {
                emit(tx, ctx, DaemonEvent::DaemonConfigSaveFailed { profiles, error: reason });
                return Some(vec![
                    build_get_daemon_config(&next_req_id("dcfg")),
                    build_get_providers_snapshot(&next_req_id("prov")),
                ]);
            } else {
                // The request ID prefix identifies the request type.
                let asked = req_id.and_then(|id| id.split_once('-')).map(|(prefix, _)| prefix);
                let req_type = payload.get("requestType").and_then(Value::as_str);
                let event = match (asked, req_type) {
                    (Some("res"), _) | (_, Some("resources.snapshot.request")) => {
                        DaemonEvent::HostResourcesUnsupported(reason)
                    }
                    (Some("create" | "wscreate"), _) => DaemonEvent::CreateFailed(reason),
                    (Some("prjadd" | "prjmkdir" | "prjclone"), _) => {
                        DaemonEvent::ProjectAddFailed(reason)
                    }
                    (Some("diff"), _) => return None,
                    _ if req_id.is_some_and(|id| permission_already_answered(id, &reason)) => return None,
                    _ => DaemonEvent::ErrorBanner(reason),
                };
                emit(tx, ctx, event);
                if asked == Some("dcfgset") {
                    // The switch shows the refused value. Those of providers are in their own list.
                    return Some(vec![
                        build_get_daemon_config(&next_req_id("dcfg")),
                        build_get_providers_snapshot(&next_req_id("prov")),
                    ]);
                }
            }
        }
        "dictation_stream_ack" => {
            if let Some(dictation_id) = payload.get("dictationId").and_then(Value::as_str) {
                let ack_seq = payload.get("ackSeq").and_then(Value::as_i64).unwrap_or(-1);
                emit(
                    tx,
                    ctx,
                    DaemonEvent::DictationAck {
                        dictation_id: dictation_id.to_owned(),
                        ack_seq,
                    },
                );
            }
        }
        "dictation_stream_finish_accepted" => {
            if let Some(dictation_id) = payload.get("dictationId").and_then(Value::as_str) {
                let timeout_ms = payload
                    .get("timeoutMs")
                    .and_then(Value::as_u64)
                    .unwrap_or(10_000);
                emit(
                    tx,
                    ctx,
                    DaemonEvent::DictationFinishAccepted {
                        dictation_id: dictation_id.to_owned(),
                        timeout_ms,
                    },
                );
            }
        }
        "dictation_stream_partial" => {
            if let Some(dictation_id) = payload.get("dictationId").and_then(Value::as_str) {
                let text = payload
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                emit(
                    tx,
                    ctx,
                    DaemonEvent::DictationPartial {
                        dictation_id: dictation_id.to_owned(),
                        text,
                    },
                );
            }
        }
        "dictation_stream_final" => {
            if let Some(dictation_id) = payload.get("dictationId").and_then(Value::as_str) {
                let text = payload
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                emit(
                    tx,
                    ctx,
                    DaemonEvent::DictationFinal {
                        dictation_id: dictation_id.to_owned(),
                        text,
                    },
                );
            }
        }
        "dictation_stream_error" => {
            if let Some(dictation_id) = payload.get("dictationId").and_then(Value::as_str) {
                let error = payload
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("Dictation error")
                    .to_owned();
                let retryable = payload
                    .get("retryable")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                emit(
                    tx,
                    ctx,
                    DaemonEvent::DictationError {
                        dictation_id: dictation_id.to_owned(),
                        error,
                        retryable,
                    },
                );
            }
        }
        _ => {}
    }

    None
}
