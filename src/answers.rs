//! Daemon queries and replies for the active agent.

use crate::alerts::{self, Alert, AlertTarget};
use crate::ask::{Ask, CommandTarget, RenameTarget};
use crate::client::{Presence, UiCommand};
use crate::config::{AlertMode, SendBehavior};
use crate::display::home_relative;
use crate::protocol::{
    AttentionReason, BackgroundWorkItem, PluginNotification, PluginNotificationTarget,
    ProjectDescriptor, WorkspaceDescriptor,
};
use crate::plugin_aot::{AotPluginCommand, PluginUiEvent};
use crate::queue::{MessageQueue, Sender};
use crate::state::{ActiveView, AppState, ConnectionState, StagedProviderSwitch, TimelineRowKind};
use crate::toast::Toast;
use serde::Deserialize;
use serde_json::Value;
use std::path::Path;
use std::sync::Arc;
use crate::time::{Duration, Instant};

/// Cache lifetime for agent slash commands.
const COMMANDS_KEPT: Duration = Duration::from_secs(300);
/// Client activity heartbeat interval.
const PRESENCE_INTERVAL: Duration = Duration::from_secs(15);

/// A slash command of an agent.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SlashCommand {
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// What the command takes after its name.
    #[serde(default)]
    pub argument_hint: String,
}

pub struct SlashCommands {
    asked: Instant,
    pub items: Arc<[SlashCommand]>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct FileHit {
    pub path: String,
    kind: String,
}

impl FileHit {
    pub fn is_folder(&self) -> bool {
        self.kind == "directory"
    }
}

/// `@`-mention file search results.
#[derive(Default)]
pub struct FileHits {
    /// `(cwd, query)` that produced `items`.
    found: Option<(String, String)>,
    /// The search that has no answer yet.
    asked: Option<(String, String)>,
    pub items: Arc<[FileHit]>,
}

/// Last focus and view state reported to the daemon.
#[derive(Default)]
pub struct PresenceReport {
    sent: Option<(Presence, Instant)>,
    /// Whether the daemon was told not to send alerts.
    no_alerts: bool,
}

/// What the desktop notification of an agent says.
pub struct AgentAlert {
    reason: AttentionReason,
    title: String,
    body: String,
    /// The permission requests that were pending.
    requests: Vec<String>,
}

impl PresenceReport {
    pub(crate) fn window_focused(&self) -> bool {
        self.sent.as_ref().is_none_or(|(sent, _)| sent.focused)
    }
}

/// A list in an answer. An entry that cannot be read is left out.
pub(crate) fn list<T: serde::de::DeserializeOwned>(answer: &Value, key: &str) -> Vec<T> {
    let items = answer.get(key).and_then(Value::as_array);
    items.into_iter().flatten().filter_map(|item| T::deserialize(item).ok()).collect()
}

impl AppState {
    pub fn ask(&self, ask: Ask) {
        self.send_cmd(UiCommand::Ask(ask));
    }

    pub(crate) fn take_answer(&mut self, ask: Ask, output: Result<Value, String>) {
        match ask {
            Ask::ForkTurn { agent_id, message_id } => {
                self.finish_turn_fork(agent_id, message_id, output);
            }
            Ask::PairingOffer(generation) => {
                if self.pairing.receive(generation, output) {
                    self.changes.pane(crate::pane::Pane::Conversation);
                }
            }
            Ask::SetRelay { generation, .. } | Ask::CheckRelay(generation) => {
                self.take_relay_status(generation, output);
            }
            Ask::ListRemoteDevices(generation) => {
                if self.remote_devices.receive(generation, None, output) {
                    self.changes.pane(crate::pane::Pane::Conversation);
                }
            }
            Ask::RevokeRemoteDevice { generation, credential_id } => {
                if self.remote_devices.receive(generation, Some(&credential_id), output) {
                    self.changes.pane(crate::pane::Pane::Conversation);
                }
            }
            Ask::CheckPluginUpdates => {
                if !std::mem::take(&mut self.gallery.checking) {
                    return;
                }
                self.gallery.previews.clear();
                match output.and_then(|mut reply| match reply.get_mut("plugins").map(Value::take) {
                    Some(Value::Array(items)) => Ok(items),
                    _ => Err("Invalid plugin update preview".to_owned()),
                }) {
                    Ok(items) => {
                        for item in items {
                            if let Some(id) = item["id"].as_str() {
                                self.gallery.previews.insert(id.to_owned(), item);
                            }
                        }
                    }
                    Err(error) => self.gallery.error = Some(error),
                }
                self.gallery.revision = Default::default();
                self.changes.pane(crate::pane::Pane::Conversation);
            }
            Ask::UpdatePlugin { id, proposal } => {
                if self.gallery.updates.front() != Some(&id)
                    || self.gallery.previews.get(&id).is_none_or(|item| item["proposal"] != proposal)
                {
                    return;
                }
                self.gallery.updates.pop_front();
                let result = output.and_then(|reply| {
                    let item = &reply["plugins"][0];
                    if item["id"] == id && item["outcome"] == "updated" {
                        Ok(item["warning"].as_str().map(str::to_owned))
                    } else {
                        Err(item["error"].as_str().unwrap_or("Invalid update response").to_owned())
                    }
                });
                match result {
                    Ok(warning) => {
                        self.gallery.previews.remove(&id);
                        let updated = format!("Updated {}", self.plugin_name(&id));
                        self.show_toast(match warning {
                            Some(warning) => Toast::warning(updated).detail(warning),
                            None => Toast::done(updated),
                        });
                        self.send_cmd(UiCommand::PluginList);
                    }
                    Err(error) => self.plugin_update_failed(&[id], &error),
                }
                self.gallery.revision = Default::default();
                self.next_plugin_update();
            }
            Ask::PluginRegistry => {
                if !std::mem::take(&mut self.gallery.loading) {
                    return;
                }
                match output.and_then(|mut reply| {
                    let items = reply.pointer_mut("/index/plugins").map(Value::take).unwrap_or_default();
                    serde_json::from_value(items)
                        .map_err(|error| format!("Invalid plugin directory. {error}"))
                }) {
                    Ok(listings) => {
                        self.gallery.listings = Some(listings);
                        self.gallery.revision = Default::default();
                        self.changes.pane(crate::pane::Pane::Conversation);
                    }
                    Err(error) => self.gallery.error = Some(error),
                }
            }
            Ask::EnablePluginsForManager(path) => self.manager_plugins_enabled(path, output),
            Ask::InstallManager(_) => self.manager_install_finished(output),
            Ask::EnablePluginsForRepo(path) => {
                if self.gallery.installing.as_ref() == Some(&path) {
                    match output {
                        Ok(_) => self.ask(Ask::InstallPlugin(path)),
                        Err(error) => self.take_answer(Ask::InstallPlugin(path), Err(error)),
                    }
                }
            }
            Ask::InstallPlugin(source) | Ask::InstallPinnedPlugin { id: source, .. } => {
                if self.gallery.installing.as_ref() != Some(&source) {
                    return;
                }
                self.gallery.installing = None;
                self.changes.pane(crate::pane::Pane::Conversation);
                match output.and_then(|reply| {
                    crate::plugins::PluginListItem::deserialize(&reply["plugin"])
                        .map_err(|error| format!("Invalid install response. {error}"))
                }) {
                    Ok(plugin) => {
                        self.plugins.retain(|item| item.id != plugin.id);
                        self.plugins.push(plugin);
                        self.gallery.revision = Default::default();
                        self.send_cmd(UiCommand::PluginList);
                        self.show_toast(Toast::done(format!("Installed {source}")));
                    }
                    Err(error) => {
                        self.gallery.error = Some(format!("Could not install {source}. {error}"));
                        self.show_toast(Toast::failed(format!("Could not install {source}")).detail(error));
                    }
                }
            }
            Ask::Daybreak { agent_id, command, seq, .. } => {
                if self.daybreak_in_flight.get(&agent_id) == Some(&seq) {
                    self.daybreak_in_flight.remove(&agent_id);
                } else if self.daybreak_in_flight.contains_key(&agent_id) {
                    // Superseded by a newer toggle request.
                    return;
                }
                match output {
                    Ok(_) => self.show_toast(Toast::done("Daybreak updated")),
                    Err(reason) => {
                        if let Some(text) = command {
                            self.restore_draft(&agent_id, crate::state::ComposerDraft { text, ..Default::default() });
                        }
                        self.show_toast(Toast::failed("Daybreak not changed").detail(reason));
                    }
                }
            }
            Ask::Queue { agent_id } => {
                if self.selected_agent_id.as_deref() != Some(&agent_id) {
                    return;
                }
                match output {
                    Ok(answer) => {
                        self.queue = MessageQueue::read(&agent_id, &answer).unwrap_or_default();
                    }
                    Err(reason) => log::warn!("the message queue could not be read: {reason}"),
                }
            }
            Ask::WithdrawQueued { agent_id, message_id, edit, fallback_text } => {
                self.queue.busy.retain(|id| *id != message_id);
                match output {
                    Ok(answer) if answer.get("withdrawn") == Some(&Value::Bool(true)) => {
                        self.queue.items.retain(|item| item.id != message_id);
                        if edit {
                            self.edit_withdrawn(&agent_id, &answer["item"]);
                        }
                    }
                    Ok(_) => self.show_toast(Toast::warning("The message is being sent already")),
                    Err(reason) => {
                        // On connection drop after daemon may have withdrawn, restore fallback text
                        // into the originating agent's draft so the user never loses it.
                        if edit && reason == crate::client::CONNECTION_DROPPED
                            && let Some(text) = fallback_text
                            && !text.trim().is_empty()
                        {
                            self.restore_draft(
                                &agent_id,
                                crate::state::ComposerDraft {
                                    text,
                                    ..Default::default()
                                },
                            );
                        }
                        self.show_toast(Toast::failed("The message stays in the queue").detail(reason));
                    }
                }
            }
            Ask::PromoteQueued { message_id, .. } => {
                self.queue.busy.retain(|id| *id != message_id);
                match output {
                    Ok(answer) if answer.get("promoted") == Some(&Value::Bool(false)) => {
                        let reason = answer
                            .get("reason")
                            .or_else(|| answer.get("error"))
                            .and_then(Value::as_str)
                            .unwrap_or("the message could not be promoted");
                        self.show_toast(Toast::failed("Message not sent").detail(reason));
                    }
                    Ok(_) => {}
                    Err(reason) => self.show_toast(Toast::failed("Message not sent").detail(reason)),
                }
            }
            Ask::Commands(target) => match output {
                Ok(answer) => {
                    if let Some(known) = self.slash_commands.get_mut(&target) {
                        known.items = list(&answer, "commands").into();
                    }
                }
                Err(reason) => log::warn!("the slash commands could not be read: {reason}"),
            },
            Ask::Files { cwd, query } => {
                let search = (cwd, query);
                if self.file_hits.asked.as_ref() == Some(&search) {
                    self.file_hits.asked = None;
                }
                let found = output.inspect_err(|reason| log::warn!("no files for {search:?}: {reason}"));
                self.file_hits.items = found.map(|answer| list(&answer, "entries")).unwrap_or_default().into();
                self.file_hits.found = Some(search);
            }
            Ask::FindInHistory { agent_id, query, .. } => match output {
                Ok(answer) => self.find.take_places(&agent_id, &query, &answer),
                Err(reason) => log::warn!("the history could not be searched: {reason}"),
            },
            Ask::SearchTranscripts { generation, .. } => {
                self.command_center.conversation_search.answer(generation, output);
            }
            Ask::InspectArchive { removal, workspace_ids } => self.take_inspection(&removal, &workspace_ids, output),
            Ask::ArchiveWorkspace { workspace_id, .. } => match output {
                Ok(answer) => {
                    self.sweep.finish_archive(&workspace_id, true);
                    self.pending_workspace_archives.remove(&workspace_id);
                    for command in self.arena.close_workspace(&workspace_id) {
                        self.send_cmd(command);
                    }
                    if let Some(left) = answer.get("directoryLeftBehind") {
                        let (path, reason) = match left {
                            Value::String(path) => (Some(path.as_str()), None),
                            Value::Object(map) => (
                                map.get("path").and_then(Value::as_str),
                                map.get("reason").and_then(Value::as_str),
                            ),
                            _ => (None, None),
                        };
                        if let Some(path) = path {
                            let path = home_relative(Path::new(path));
                            let reason = reason.filter(|r| !r.is_empty());
                            if self.sweep.bulk.contains(&workspace_id) {
                                let warning = format!("Folder left behind: {path}");
                                self.sweep.bulk.warning.get_or_insert_with(|| match reason {
                                    Some(reason) => format!("{warning}. {reason}"),
                                    None => warning,
                                });
                            } else {
                                match reason {
                                    Some(reason) => self.show_toast(
                                        Toast::warning(format!("Workspace archived, but its folder is still there: {path}"))
                                            .detail(reason),
                                    ),
                                    None => self.show_toast(Toast::warning(format!(
                                        "Workspace archived, but its folder is still there: {path}"
                                    ))),
                                }
                            }
                        }
                    }
                    self.take_bulk_archive_reply(&workspace_id, false, Ok(()));
                }
                Err(reason) => {
                    if self.sweep.bulk.contains(&workspace_id)
                        && self.take_bulk_archive_reply(&workspace_id, false, Err(reason.clone()))
                    {
                        return;
                    }
                    if self.toast_undo.as_deref() == Some(workspace_id.as_str()) {
                        self.toast_undo = None;
                    }
                    self.sweep.finish_archive(&workspace_id, false);
                    self.restore_failed_workspace_archive(&workspace_id);
                    if matches!(self.connection, ConnectionState::Connected(_)) {
                        self.send_cmd(UiCommand::RefreshAll);
                    }
                    if !reason.contains("archive was undone") {
                        self.show_toast(Toast::failed("Workspace not archived").detail(reason));
                    }
                }
            },
            Ask::UndoArchive { workspace_id } => {
                let accepted = output.as_ref().is_ok_and(|a| a.get("accepted") == Some(&Value::Bool(true)));
                let result = if accepted { Ok(()) } else {
                    Err(output.err().unwrap_or_else(|| "The host could not restore it".to_owned()))
                };
                if self.sweep.bulk.contains(&workspace_id)
                    && self.take_bulk_archive_reply(&workspace_id, true, result.clone())
                {
                    return;
                }
                if accepted {
                    self.open_when_back = Some(workspace_id);
                    self.show_toast(Toast::done("Workspace restored"));
                } else {
                    let reason = result.unwrap_err();
                    self.show_toast(Toast::failed("Workspace not restored").detail(reason));
                }
            }
            Ask::RemoveProject { project_id, .. } => {
                self.pending_project_removals.remove(&project_id);
                // It may have archived some workspaces before it stopped.
                if matches!(self.connection, ConnectionState::Connected(_)) {
                    self.send_cmd(UiCommand::RefreshAll);
                }
                match output {
                    Ok(_) => self.show_toast(Toast::done("Project removed")),
                    Err(reason) => self.show_toast(Toast::failed("Project not removed").detail(reason)),
                }
            }
            Ask::TerminalHandoff { .. } => {
                if let Err(reason) = output {
                    self.show_toast(Toast::failed("Terminal action failed").detail(reason));
                }
            }
            Ask::ListQuestions { generation, .. } => self.question_queue.listed(generation, output),
            Ask::AnswerQuestion { agent_id, question_id, answer } => {
                self.question_queue.answered(&agent_id, &question_id, answer, output);
            }
            Ask::BackgroundWork { agent_id } => match output {
                Ok(answer) => self.take_background_work(agent_id, list(&answer, "items")),
                Err(reason) => self.keep_unchecked_tab(&agent_id, &reason),
            },
            Ask::StopBackgroundWork { agent_id, item_id, .. } => {
                self.stopping_work.remove(&item_id);
                self.take_stop(&agent_id, &item_id, output.err());
            }
            Ask::Rename { target, name } => {
                if self.rename_drafts.get(&target) != Some(&name) {
                    return;
                }
                let (success, title) = if matches!(target, RenameTarget::Terminal(_)) {
                    ("success", "Terminal not renamed")
                } else {
                    ("accepted", "Not renamed")
                };
                match output {
                    Ok(reply) if reply[success] == true => {
                        self.rename_drafts.remove(&target);
                    }
                    Ok(_) => self.show_toast(Toast::failed(title).detail("The daemon refused the name")),
                    Err(reason) => self.show_toast(Toast::failed(title).detail(reason)),
                }
            }
            Ask::ReloadAgent { agent_id } => match output {
                Ok(answer) => {
                    // The provider may have written more than the daemon had.
                    if self.agents.contains_key(&agent_id) {
                        self.fetch_timeline(&agent_id);
                    }
                    self.show_toast(if answer["historyDiverged"] == true {
                        Toast::warning("Agent reloaded").detail("The history of the provider does not match this chat, so it was not synced")
                    } else {
                        Toast::done("Agent reloaded")
                    });
                }
                Err(reason) => self.show_toast(Toast::failed("Agent not reloaded").detail(reason)),
            },
            // The daemon sends the new status of the workspace by itself.
            Ask::MarkWorkspaceRead { .. } => {
                let failed = output.and_then(|answer| {
                    let refused = answer["results"].as_array().into_iter().flatten().find(|result| result["success"] == false);
                    refused.map_or(Ok(()), |result| {
                        Err(result["error"].as_str().unwrap_or("The daemon refused the change").to_owned())
                    })
                });
                if let Err(reason) = failed {
                    self.show_toast(Toast::failed("Not marked as read").detail(reason));
                }
            }
            Ask::MarkWorkspaceUnread { .. } => match output {
                Ok(answer) if answer["success"] == true => {}
                Ok(_) => self.show_toast(Toast::failed("Not marked as unread").detail("The daemon refused the change")),
                Err(reason) => self.show_toast(Toast::failed("Not marked as unread").detail(reason)),
            },
            Ask::ChangeFile { cwd, change } => self.take_file_change(&cwd, &change, output),
            Ask::ImportableSessions { provider, generation, .. } => self.take_importable(&provider, generation, output),
            Ask::DiscoverLiveSessions { generation } => self.take_live_sessions(generation, output),
            Ask::HandoffLiveSession { token, .. } => self.take_handoff(&token, output),
            Ask::ImportSession { key, .. } => self.take_import(&key, output),
            Ask::CompactDaemonDatabase { .. } => {
                if !self.daemon_db_compact.in_flight {
                    return;
                }
                self.daemon_db_compact.in_flight = false;
                self.daemon_db_compact.mode = None;
                self.daemon_db_compact.seq = self.daemon_db_compact.seq.wrapping_add(1);
                self.daemon_db_compact.last_result = Some(match output {
                    Ok(reply) => serde_json::from_value::<crate::state::DaemonDbCompactReply>(reply)
                        .map_err(|err| format!("Invalid compaction response: {err}")),
                    Err(err) => Err(err),
                });
            }
            Ask::BugTriageAddProject { .. } => {
                let parsed = output.and_then(|reply| {
                    let value = reply
                        .get("project")
                        .filter(|value| !value.is_null())
                        .ok_or_else(|| "The daemon returned no project".to_owned())?;
                    ProjectDescriptor::deserialize(value)
                        .map_err(|error| format!("Invalid project response: {error}"))
                });
                if let Ok(project) = &parsed {
                    let id = project.project_id.clone();
                    let root = project.project_root_path.trim_end_matches('/').to_owned();
                    if !root.is_empty() {
                        self.project_by_root.insert(root, id.clone());
                    }
                    self.projects.insert(id, project.clone());
                    self.sidebar_tree.mark_dirty();
                }
                let catalog = crate::bug_reports::WorkspaceCatalog::new(
                    &self.projects,
                    &self.empty_projects,
                    &self.workspaces,
                );
                self.bug_reports.on_project_added(parsed, &catalog);
            }
            Ask::BugTriageRenameProject { project_id, name } => {
                let result = match output {
                    Ok(reply) if reply.get("accepted") == Some(&Value::Bool(true)) => {
                        if let Some(project) = self.projects.get_mut(&project_id) {
                            project.project_custom_name = Some(name.clone());
                        }
                        if let Some(project) = self
                            .empty_projects
                            .iter_mut()
                            .find(|project| project.project_id == project_id)
                        {
                            project.project_custom_name = Some(name.clone());
                        }
                        for workspace in self
                            .workspaces
                            .values_mut()
                            .filter(|ws| ws.project_id.as_deref() == Some(project_id.as_str()))
                        {
                            workspace.project_custom_name = Some(name.clone());
                        }
                        self.sidebar_tree.mark_dirty();
                        Ok(())
                    }
                    Ok(reply) => Err(reply
                        .get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("The daemon declined the rename")
                        .to_owned()),
                    Err(reason) => Err(reason),
                };
                let catalog = crate::bug_reports::WorkspaceCatalog::new(
                    &self.projects,
                    &self.empty_projects,
                    &self.workspaces,
                );
                self.bug_reports.on_project_renamed(&project_id, result, &catalog);
            }
            Ask::SpydrWorktree { branch, cwd, project_id } => {
                let result = output.and_then(|reply| {
                    WorkspaceDescriptor::deserialize(&reply["workspace"])
                        .map_err(|error| format!("Invalid workspace response: {error}"))
                });
                crate::ui::spydr::worktree_created(self, &branch, &cwd, project_id.as_deref(), result);
            }
            Ask::BugTriageCreateWorkspace { case_id, project_id, .. } => {
                let parsed = output.and_then(|reply| {
                    let value = reply
                        .get("workspace")
                        .filter(|value| !value.is_null())
                        .ok_or_else(|| "The daemon returned no workspace".to_owned())?;
                    WorkspaceDescriptor::deserialize(value)
                        .map_err(|error| format!("Invalid workspace response: {error}"))
                });
                let result = match parsed {
                    Ok(workspace) => {
                        let ws_id = workspace.id.clone();
                        self.empty_projects.retain(|project| project.project_id != project_id);
                        self.workspaces.insert(ws_id.clone(), workspace);
                        self.rebuild_sorted_workspaces();
                        self.sidebar_tree.mark_dirty();
                        Ok(ws_id)
                    }
                    Err(error) => Err(error),
                };
                self.bug_reports.on_workspace_created(&case_id, result);
            }
            Ask::BugTriageRenameWorkspace { workspace_id, title } => match output {
                Ok(reply) if reply.get("accepted") == Some(&Value::Bool(true)) => {
                    if let Some(workspace) = self.workspaces.get_mut(&workspace_id) {
                        workspace.title = Some(title);
                        self.sidebar_tree.mark_dirty();
                    }
                }
                Ok(_) => log::warn!("bug triage workspace rename declined for {workspace_id}"),
                Err(reason) => log::warn!("bug triage workspace rename failed for {workspace_id}: {reason}"),
            },
            Ask::NetworkTunnelTicket => {
                self.port_forwards.ticket_in_flight = false;
                let ticket = output.and_then(|reply| {
                    reply
                        .get("ticket")
                        .and_then(Value::as_str)
                        .filter(|t| !t.is_empty())
                        .map(str::to_owned)
                        .ok_or_else(|| "Daemon did not return a tunnel ticket".to_owned())
                });
                if let Some(handle) = &self.port_forwards.handle {
                    handle.send(crate::port_forward::PortForwardCommand::TicketResponse(ticket));
                }
            }
        }
    }

    pub fn request_daemon_db_compact(&mut self, mode: crate::ask::DatabaseCompactMode) {
        if self.daemon_db_compact.in_flight {
            return;
        }
        if !matches!(self.connection, ConnectionState::Connected(_)) {
            self.daemon_db_compact.seq = self.daemon_db_compact.seq.wrapping_add(1);
            self.daemon_db_compact.last_result =
                Some(Err(crate::client::NOT_CONNECTED.to_owned()));
            return;
        }
        if !self.features().database_compaction {
            self.daemon_db_compact.seq = self.daemon_db_compact.seq.wrapping_add(1);
            self.daemon_db_compact.last_result =
                Some(Err("The connected daemon does not support database compaction.".to_owned()));
            return;
        }
        self.daemon_db_compact.in_flight = true;
        self.daemon_db_compact.mode = Some(mode);
        self.daemon_db_compact.last_result = None;
        self.ask(Ask::CompactDaemonDatabase { mode });
    }

    pub fn rename(&mut self, target: RenameTarget, name: String) {
        self.rename_drafts.insert(target.clone(), name.clone());
        let cmd = UiCommand::Ask(Ask::Rename { target, name });
        if !self.try_send_cmd(cmd) {
            self.show_toast(Toast::warning("Not renamed").detail(crate::client::NOT_CONNECTED));
        }
    }

    /// The connection dropped, and with it every answer that was due.
    pub(crate) fn forget_requests(&mut self) {
        self.queue = MessageQueue::default();
        self.file_hits = FileHits::default();
        self.slash_commands.clear();
        self.stopping_work.clear();
        self.closing_tabs.clear();
        self.cancelling_closed_tabs.clear();
        self.daybreak_in_flight.clear();
        self.pending_project_removals.clear();
        self.toast_undo = None;
        self.sweep.bulk.offer.clear();
        if self.loss_question.take().is_some_and(|q| q.checking.is_some()) {
            self.show_toast(Toast::failed("Not archived").detail("The connection dropped before the check was done"));
        }
        if self.session_import.is_importing() {
            self.show_toast(Toast::failed("The import stopped").detail("The connection dropped"));
        }
        self.session_import.disconnected();
        self.live_cli.reset();
        if self.daemon_db_compact.in_flight {
            self.daemon_db_compact.in_flight = false;
            self.daemon_db_compact.mode = None;
            self.daemon_db_compact.seq = self.daemon_db_compact.seq.wrapping_add(1);
            self.daemon_db_compact.last_result =
                Some(Err("The connection dropped before compaction finished.".to_owned()));
        }
    }

    /// Follows the messages that wait for the agent on screen.
    pub(crate) fn follow_queue(&mut self) {
        let agent_id = self.selected_agent_id.clone().unwrap_or_default();
        if self.queue.agent_id == agent_id {
            return;
        }
        self.queue = MessageQueue::default();
        self.queue.agent_id.clone_from(&agent_id);
        if !agent_id.is_empty() && self.supports_agent_message_queue() {
            self.ask(Ask::Queue { agent_id });
        }
    }

    pub(crate) fn update_queue(&mut self, update: &Value) {
        if self.queue.is_for(update) && !self.queue.apply(update) {
            self.queue.agent_id.clear();
            self.follow_queue();
        }
    }

    /// Sends a waiting message now.
    pub fn send_queued(&mut self, message_id: &str) {
        if self.queue.busy.iter().any(|id| id == message_id) {
            return;
        }
        self.queue.busy.push(message_id.to_owned());
        self.ask(Ask::PromoteQueued {
            agent_id: self.queue.agent_id.clone(),
            message_id: message_id.to_owned(),
            interrupt: self.config.send_behavior == SendBehavior::Interrupt,
        });
    }

    /// Takes a waiting message back, to edit it in the message box or to drop it.
    pub fn withdraw_queued(&mut self, message_id: &str, edit: bool) {
        if self.queue.busy.iter().any(|id| id == message_id) {
            return;
        }
        let fallback_text = edit
            .then(|| {
                self.queue
                    .items
                    .iter()
                    .find(|item| item.id == message_id)
                    .map(|item| item.text.clone())
            })
            .flatten();
        self.queue.busy.push(message_id.to_owned());
        self.ask(Ask::WithdrawQueued {
            agent_id: self.queue.agent_id.clone(),
            message_id: message_id.to_owned(),
            edit,
            fallback_text,
        });
    }

    fn edit_withdrawn(&mut self, agent_id: &str, item: &Value) {
        let text = item.get("text").and_then(Value::as_str).unwrap_or_default().to_owned();
        if !text.is_empty() {
            self.restore_draft(
                agent_id,
                crate::state::ComposerDraft {
                    text,
                    images: Vec::new(),
                },
            );
        }
        if self.selected_agent_id.as_deref() == Some(agent_id) {
            self.focus_composer = true;
            self.cursor_to_end = true;
        }
        let setting = |key: &str| {
            let value = item.pointer("/providerSwitch")?.get(key)?.as_str()?;
            Some(value.to_owned())
        };
        if let Some(provider) = setting("provider") {
            let provider_options = item
                .pointer("/providerSwitch/providerOptions")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            self.staged_switches.insert(
                agent_id.to_owned(),
                StagedProviderSwitch {
                    provider,
                    model: setting("model"),
                    mode_id: setting("modeId"),
                    thinking_option_id: setting("thinkingOptionId"),
                    provider_options,
                },
            );
        }
    }

    /// Drops the row of a message that waits in the queue. It comes back once the agent gets it.
    pub(crate) fn unsend_row(&mut self, agent_id: &str, client_message_id: &str) {
        if let Some(tl) = self.timelines.get_mut(agent_id) {
            let before = tl.rows.len();
            tl.rows.retain(|row| {
                !matches!(&row.kind, TimelineRowKind::User { sent: Some(id), .. } if id == client_message_id)
            });
            if tl.rows.len() != before {
                tl.rebuild_indices();
            }
        }
    }

    /// Queued message sender (`None` = user).
    pub fn queued_sender(&self, sender: &Sender) -> Option<String> {
        let name = |id: &str, title: &Option<String>| {
            let known = self.agents.get(id).map(|a| a.snapshot.display_title().to_owned());
            known.or_else(|| title.clone()).unwrap_or_else(|| "another agent".to_owned())
        };
        match sender {
            Sender::User | Sender::Other => None,
            Sender::AgentMessage { agent_id, title } => Some(format!("From {}", name(agent_id, title))),
            Sender::AgentNotification { agent_id, title, event } => {
                let what = match event.as_str() {
                    "finished" => "finished",
                    "errored" => "failed",
                    "permission-required" => "needs approval",
                    "closed" => "closed",
                    _ => "changed",
                };
                Some(format!("{}: {what}", name(agent_id, title)))
            }
            Sender::ChangeRequestUpdate { .. } => Some("Pull request update".to_owned()),
        }
    }

    /// A draft has no agent yet. The daemon looks up commands by folder and provider settings.
    pub fn slash_commands_for(&mut self, agent_id: Option<&str>) -> Arc<[SlashCommand]> {
        if !matches!(self.connection, ConnectionState::Connected(_)) {
            return Arc::default();
        }
        let target = if let Some(id) = agent_id {
            CommandTarget::Agent(id.to_owned())
        } else {
            let draft = &self.new_workspace;
            let cwd = self.new_agent_folder();
            if draft.provider.is_empty() {
                return Arc::default();
            }
            // Look up user commands in the daemon's home until the draft has a folder.
            let cwd = if cwd.is_empty() { "~" } else { cwd };
            let provider = self.providers.iter().find(|p| p.provider == draft.provider);
            let model = draft.model.clone().or_else(|| {
                let models = provider?.models.as_ref()?;
                let default = models.iter().find(|m| m.is_default == Some(true));
                default.or_else(|| models.first()).map(|m| m.id.clone())
            });
            CommandTarget::Draft {
                provider: draft.provider.clone(),
                cwd: cwd.to_owned(),
                model,
                mode_id: draft.mode_id.clone().or_else(|| provider?.default_mode_id.clone()),
                thinking_option_id: draft.thinking_option_id.clone(),
            }
        };
        let known = self.slash_commands.get(&target);
        if known.is_none_or(|known| known.asked.elapsed() > COMMANDS_KEPT) {
            let items = known.map(|known| known.items.clone()).unwrap_or_default();
            self.slash_commands.insert(target.clone(), SlashCommands { asked: Instant::now(), items });
            self.ask(Ask::Commands(target.clone()));
        }
        self.slash_commands[&target].items.clone()
    }

    /// The slash commands of the compiled plugins.
    pub fn plugin_slash_commands(&self) -> Vec<SlashCommand> {
        self.compiled_slash_commands()
            .map(|(_, command)| SlashCommand {
                name: command.id[1..].to_owned(),
                description: command.title.clone(),
                argument_hint: command.hint.clone(),
            })
            .collect()
    }

    fn compiled_slash_commands(&self) -> impl Iterator<Item = (&str, &AotPluginCommand)> {
        let on = self.config.experimental_aot_plugins;
        let plugins = self.aot_plugins.loaded_outputs().filter(move |(id, _)| on && self.lists_compiled(id));
        let draft = self.active_view == ActiveView::NewWorkspace;
        let workspace = self.new_workspace.workspace_id.is_some();
        plugins.flat_map(move |(id, out)| {
            out.commands.iter()
                .filter(move |c| {
                    c.is_slash() && match c.context.as_str() {
                        "agent" => !draft,
                        "workspace" => !draft || workspace,
                        _ => true,
                    }
                })
                .map(move |c| (id, c))
        })
    }

    /// Compiled plugin matching `/name args` and its command.
    pub(crate) fn plugin_command_in(&self, text: &str) -> Option<(String, PluginUiEvent)> {
        let (word, args) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
        let (plugin_id, command) = self.compiled_slash_commands().find(|(_, c)| c.id == word)?;
        Some((plugin_id.to_owned(), PluginUiEvent::Command { id: command.id.clone(), args: args.trim().to_owned() }))
    }

    /// The files that match `query`, or those of the search before it until the answer is there.
    pub fn files_for(&mut self, cwd: &str, query: &str) -> Arc<[FileHit]> {
        let hits = &self.file_hits;
        let current = hits.found.as_ref().is_some_and(|(at, text)| at == cwd && text == query);
        // One search at a time, so that fast typing does not pile them up.
        if !current && hits.asked.is_none() {
            let search = (cwd.to_owned(), query.to_owned());
            self.ask(Ask::Files { cwd: search.0.clone(), query: search.1.clone() });
            self.file_hits.asked = Some(search);
        }
        let same_place = self.file_hits.found.as_ref().is_some_and(|(at, _)| at == cwd);
        if same_place { self.file_hits.items.clone() } else { Arc::default() }
    }

    /// Brings an archived workspace back.
    pub fn undo_archive(&mut self, workspace_id: String) {
        self.toast = None;
        self.ask(Ask::UndoArchive { workspace_id });
    }

    /// Fetches background tasks on opening the list. Updates arrive automatically.
    pub fn list_background_work(&mut self, agent_id: &str) {
        self.background_work.remove(agent_id);
        self.ask(Ask::BackgroundWork { agent_id: agent_id.to_owned() });
    }

    /// Stops a shell or watch that an agent left running.
    pub fn stop_background_work(&mut self, agent_id: &str, item: &BackgroundWorkItem) {
        let Some(stop_token) = item.stop_token.clone() else {
            return;
        };
        self.stopping_work.insert(item.id.clone());
        self.ask(Ask::StopBackgroundWork {
            agent_id: agent_id.to_owned(),
            item_id: item.id.clone(),
            stop_token,
        });
    }

    /// Whether the user has the window in front of them.
    fn looks_here(&self) -> bool {
        !self.manager.window_hidden && self.presence.sent.as_ref().is_some_and(|(sent, _)| sent.focused)
    }

    pub(crate) fn desktop_alert(&self, mut alert: Alert) {
        if self.looks_here() && alert.id != alerts::TEST_ID {
            alert.sound = false;
        }
        if self.config.alerts.hide_previews {
            alert.title = "hexu".into();
            alert.body = "Open the app to see details.".into();
        }
        self.send_cmd(UiCommand::ShowAlert(alert));
    }

    pub(crate) fn wants_agent_alert(&self, reason: AttentionReason) -> bool {
        match self.config.alert_mode() {
            AlertMode::Quiet => false,
            AlertMode::NeedsInput => reason == AttentionReason::Permission,
            AlertMode::Standard => match reason {
                AttentionReason::Finished => self.config.alerts.finished,
                AttentionReason::Error => self.config.alerts.error,
                AttentionReason::Permission => self.config.alerts.permission,
            },
        }
    }

    /// Tells the user on the desktop that an agent wants them.
    pub(crate) fn alert(&mut self, agent_id: String, reason: AttentionReason, body: String) {
        // Its agents finish by the dozen, and it says itself when a run needs the user.
        if reason != AttentionReason::Permission && self.spydr.owns(&agent_id) {
            return;
        }
        let wanted = self.wants_agent_alert(reason)
            && !(reason == AttentionReason::Finished && self.looks_here());

        let Some(entry) = self.agents.get(&agent_id).filter(|_| wanted && alerts::SUPPORTED) else {
            return;
        };
        // YOLO mode has approved it.
        if self.yolo_mode && reason == AttentionReason::Permission && !entry.snapshot.has_pending_permissions() {
            return;
        }
        let name = entry.snapshot.display_title();
        let (title, fallback) = match reason {
            AttentionReason::Finished => (name.to_owned(), "Finished"),
            AttentionReason::Error => (format!("{name} failed"), "It stopped with an error."),
            AttentionReason::Permission => (format!("{name} needs you"), "It waits for your answer."),
        };
        let body = if body.trim().is_empty() { fallback.to_owned() } else { body };
        let requests: Vec<String> =
            entry.snapshot.pending_permissions.iter().flatten().map(|request| request.id.clone()).collect();
        // The daemon may ask again for what the desktop already shows.
        if let Some(Some(last)) = self.alerted.get_mut(&agent_id)
            && last.reason == reason
            && last.title == title
            && last.body == body
            && (last.requests.is_empty() || requests.iter().all(|id| last.requests.contains(id)))
        {
            // It may also ask before it reports the request.
            if last.requests.is_empty() {
                last.requests = requests;
            }
            return;
        }
        let shown = AgentAlert { reason, title: title.clone(), body: body.clone(), requests };
        self.alerted.insert(agent_id.clone(), Some(shown));
        self.desktop_alert(Alert {
            id: agent_id.clone(),
            target: AlertTarget::Agent(agent_id),
            title,
            body,
            sound: self.config.alerts.sound,
            escalated: reason == AttentionReason::Permission,
        });
    }

    /// The agent went on, so its next alert is news even if it says the same.
    pub(crate) fn expect_new_alert(&mut self, agent_id: &str) {
        if let Some(last) = self.alerted.get_mut(agent_id) {
            *last = None;
        }
    }

    /// Passes on what a plugin tells the user: on the desktop while they look at another window.
    pub(crate) fn plugin_notification(&mut self, notification: PluginNotification) {
        let PluginNotification { plugin_id, notification_id, title, body, open, should_notify } = notification;
        let target = match open {
            Some(PluginNotificationTarget::Agent { agent_id }) => AlertTarget::Agent(agent_id),
            Some(PluginNotificationTarget::Workspace { workspace_id }) => AlertTarget::Workspace(workspace_id),
            Some(PluginNotificationTarget::Other) | None => AlertTarget::Window,
        };
        self.plugin_alert(format!("plugin:{plugin_id}/{notification_id}"), target, title, body, should_notify);
    }

    /// Tells the user something on the desktop, or in the window if they look at it.
    pub(crate) fn plugin_alert(&mut self, id: String, target: AlertTarget, title: String, body: String, should_notify: bool) {
        if self.looks_here() || !should_notify || !self.config.alerts.plugins
            || !alerts::SUPPORTED || self.config.alert_mode() != AlertMode::Standard
        {
            let mut toast = Toast::note(title).detail(body);
            if matches!(target, AlertTarget::BugReport(_)) {
                toast.open_alert = Some(target);
            }
            self.show_toast(toast);
            return;
        }
        self.desktop_alert(Alert { id, target, title, body, sound: self.config.alerts.sound, escalated: false });
    }

    /// Shows a notification as the settings are now.
    pub fn test_alert(&self) {
        self.desktop_alert(Alert {
            id: alerts::TEST_ID.to_owned(),
            target: AlertTarget::Window,
            title: "Notifications work".to_owned(),
            body: "Agents that need you show up like this.".to_owned(),
            sound: self.config.alerts.sound,
            escalated: false,
        });
    }

    /// Takes the notification of an agent away once the user has seen what it was about.
    pub(crate) fn dismiss_alert(&mut self, agent_id: &str) {
        if self.alerted.remove(agent_id).is_some() {
            self.send_cmd(UiCommand::DismissAlert { agent_id: agent_id.to_owned() });
        }
    }

    /// Opens the target of a clicked notification.
    pub(crate) fn open_alert(&mut self, target: AlertTarget, token: Option<String>, ctx: &egui::Context) {
        match token {
            Some(token) => crate::wayland_dnd::activate_window(token),
            None => ctx.send_viewport_cmd(egui::ViewportCommand::Focus),
        }
        match target {
            AlertTarget::Agent(id) => {
                self.alerted.remove(&id);
                if self.agents.contains_key(&id) {
                    self.command_center.open = false;
                    self.select_agent(id);
                }
            }
            AlertTarget::ManagerNotice(id) => {
                if let Some(target) = self.take_manager_desktop_notice(&id) {
                    self.open_manager_notice(target);
                } else if self.agents.contains_key(&id) {
                    self.select_agent(id);
                }
            }
            AlertTarget::Workspace(id) if self.workspaces.contains_key(&id) => {
                self.command_center.open = false;
                self.select_workspace(id);
            }
            AlertTarget::BugReport(id) => {
                self.command_center.open = false;
                let agent = self.bug_reports.case(&id)
                    .filter(|case| case.stage == crate::bug_reports::Stage::Answer)
                    .and_then(|case| case.run.as_ref())
                    .map(|run| &run.agent)
                    .filter(|agent| self.agents.contains_key(*agent))
                    .cloned();
                if let Some(agent) = agent {
                    self.select_agent(agent);
                } else {
                    self.open_view(ActiveView::BugReports);
                    self.bug_reports.open_case = Some(id);
                }
            }
            AlertTarget::Terminal(id) => {
                self.command_center.open = false;
                self.alerted.remove(&format!("terminal:{id}"));
                if let Some(pane_id) = self
                    .split_layout
                    .as_ref()
                    .and_then(|layout| layout.pane_for_terminal(&id))
                {
                    self.active_view = ActiveView::Conversation;
                    self.focus_split_pane(pane_id);
                } else {
                    self.quick_terminal.hide();
                    self.terminal_tabs.selected = Some(id.clone());
                    self.active_view = ActiveView::Terminal;
                }
                self.focus_terminal_tab(&id);
            }
            AlertTarget::Workspace(_) | AlertTarget::Window => {}
        }
    }

    /// Notifies the user when a long-running command (>10s) completes in an unfocused terminal tab.
    pub(crate) fn notify_terminal_command_finished(
        &mut self,
        terminal_id: &str,
        exit_code: Option<i32>,
        duration: Duration,
    ) {
        if duration < crate::terminal_osc::LONG_COMMAND_THRESHOLD
            || self.is_terminal_focused(terminal_id)
        {
            return;
        }
        let failed = exit_code.is_some_and(|c| c != 0);
        let wanted = match self.config.alert_mode() {
            AlertMode::Quiet | AlertMode::NeedsInput => false,
            AlertMode::Standard => {
                if failed {
                    self.config.alerts.error
                } else {
                    self.config.alerts.finished
                }
            }
        };
        if !wanted {
            return;
        }
        let term_name = self
            .terminal_tabs
            .entries
            .iter()
            .find(|t| t.id == terminal_id)
            .map(|t| {
                t.title
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&t.name)
                    .to_owned()
            })
            .unwrap_or_else(|| "Terminal".to_owned());
        let secs = duration.as_secs();
        let dur_text = if secs >= 60 {
            format!("{}m {}s", secs / 60, secs % 60)
        } else {
            format!("{secs}s")
        };
        let (title, body) = match exit_code {
            Some(0) | None => (
                format!("{term_name} finished"),
                format!("Command completed in {dur_text} (exit 0)."),
            ),
            Some(code) => (
                format!("{term_name} failed"),
                format!("Command failed with exit {code} after {dur_text}."),
            ),
        };
        let alert_id = format!("terminal:{terminal_id}");
        if alerts::SUPPORTED {
            self.alerted.insert(alert_id.clone(), None);
            self.desktop_alert(Alert {
                id: alert_id,
                target: AlertTarget::Terminal(terminal_id.to_owned()),
                title,
                body,
                sound: self.config.alerts.sound && !cfg!(test),
                escalated: false,
            });
        } else {
            self.show_toast(Toast::note(title).detail(body));
        }
    }

    /// Processes daemon events and tracks usage while hidden.
    pub fn work_while_hidden(&mut self, ctx: &egui::Context) {
        self.manager.window_hidden = true;
        self.changed_while_hidden |= self.drain_daemon_events(ctx);
        self.manager.window_hidden = false;
        self.deliver_space_transcript(ctx);
        self.vibe.tick_hidden();
        crate::spydr::tick(self, ctx);
        crate::bug_reports::tick(self, ctx);
        self.watch_import(ctx);
        self.poll_benchmarks(ctx);
        self.poll_statistics(ctx, false);
        self.report_presence(false, false);
    }

    /// Tells the daemon what the user looks at, for it to know when and where to alert them.
    pub fn report_presence(&mut self, focused: bool, has_input: bool) {
        crate::perf::set_frame_threads_focused(focused);
        let watches = self.active_view == ActiveView::Conversation && self.viewing_provider_subagent.is_none();
        let agent_id = self.selected_agent_id.as_ref().filter(|_| watches);
        let dock = if self.quick_terminal.open_id().is_some() {
            Some(&self.quick_terminal.dock)
        } else if self.active_view == ActiveView::Terminal {
            Some(&self.terminal_dock)
        } else if self.active_view == ActiveView::Conversation {
            self.split_layout
                .as_ref()
                .filter(|layout| layout.active_content().is_some_and(|c| c.is_terminal()))
                .and_then(|layout| self.split_terminal_docks.get(&layout.active_pane))
        } else {
            None
        };
        let terminal_id = dock.and_then(|dock| dock.observing.as_ref());
        let known = self.presence.sent.as_ref().is_some_and(|(sent, at)| {
            sent.focused == focused
                && sent.agent_id.as_ref() == agent_id
                && sent.terminal_id.as_ref() == terminal_id
                && !(has_input && at.elapsed() >= PRESENCE_INTERVAL)
        });
        if !known {
            let presence =
                Presence { agent_id: agent_id.cloned(), terminal_id: terminal_id.cloned(), focused };
            self.presence.sent = Some((presence.clone(), Instant::now()));
            self.send_cmd(UiCommand::Presence(presence));
        }
        let alerts = alerts::SUPPORTED && self.config.desktop_alerts;
        if self.presence.no_alerts == alerts {
            self.presence.no_alerts = !alerts;
            self.send_cmd(UiCommand::SetAlerts(alerts));
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::client::{DaemonClientHandle, DaemonEvent};
    use crate::protocol::AgentSnapshot;
    use crate::state::AgentEntry;
    use tokio::sync::mpsc::UnboundedReceiver;

    fn state() -> (AppState, UnboundedReceiver<UiCommand>, crossbeam_channel::Sender<DaemonEvent>) {
        let (cmd_tx, sent) = tokio::sync::mpsc::unbounded_channel();
        let (events, event_rx) = crossbeam_channel::unbounded();
        let mut state = AppState::new(
            "ws://127.0.0.1:6767/ws".into(),
            None,
            crate::theme::ThemeKind::PaseoDark,
            fastframe_text::detect(),
            Some(DaemonClientHandle { cmd_tx, event_rx }),
            crate::config::AppConfig::default(),
        );
        let snap = AgentSnapshot { id: "a1".into(), ..Default::default() };
        state.agents.insert("a1".into(), AgentEntry::from_snapshot(snap, None));
        (state, sent, events)
    }

    fn alerts(sent: &mut UnboundedReceiver<UiCommand>) -> Vec<Alert> {
        std::iter::from_fn(|| sent.try_recv().ok())
            .filter_map(|cmd| if let UiCommand::ShowAlert(alert) = cmd { Some(alert) } else { None })
            .collect()
    }

    #[test]
    fn rename_keeps_the_latest_draft_and_follows_the_daemon_title() {
        let (mut state, _sent, events) = state();
        let target = RenameTarget::Agent("a1".into());
        let ask = |name: &str| Ask::Rename { target: target.clone(), name: name.into() };
        state.rename(target.clone(), "Old".into());
        state.rename(target.clone(), "Review".into());
        let accepted = || Ok(serde_json::json!({"accepted": true}));
        state.take_answer(ask("Old"), accepted());
        assert_eq!(state.rename_drafts[&target], "Review");
        state.take_answer(ask("Review"), accepted());
        assert!(state.rename_drafts.is_empty());
        let delta = crate::turbopaseo::AgentDelta {
            id: "a1".into(),
            title: Some("Review".into()),
            ..Default::default()
        };
        events.send(DaemonEvent::AgentDelta(Box::new(delta))).unwrap();
        state.drain_daemon_events(&egui::Context::default());
        assert!(state.agents["a1"].matches("review"));
    }

    #[test]
    fn plugin_updates_check_identity_and_recover_after_disconnect() {
        use serde_json::json;
        let (mut state, mut sent, _events) = state();
        let mut server = crate::protocol::ServerInfo::default();
        server.features.plugin_source_updates = true;
        state.connection = ConnectionState::Connected(server);
        let plugin = |id: &str| crate::plugins::PluginListItem { id: id.into(), ..Default::default() };
        state.plugins.push(plugin("demo"));
        let target = json!({"kind":"npm","version":"2.0.0"});
        let proposal = json!({"id":"demo","expected":{"revision":"1.0.0"},"target":target});
        let reply = json!({"plugins":[{"id":"demo","outcome":"update","target":target,"proposal":proposal}]});
        state.take_answer(Ask::CheckPluginUpdates, Ok(reply.clone()));
        assert!(state.gallery.previews.is_empty());
        state.gallery.checking = true;
        state.take_answer(Ask::CheckPluginUpdates, Ok(reply));
        assert_eq!(state.gallery.proposal(&plugin("demo")), Some(&proposal));
        assert!(state.gallery.proposal(&plugin("other")).is_none());
        let update = Ask::UpdatePlugin { id:"demo".into(), proposal };
        state.update_plugins(Some("demo"));
        assert!(matches!(sent.try_recv(), Ok(UiCommand::Ask(Ask::UpdatePlugin { .. }))));
        state.take_answer(update.clone(), Err("offline".into()));
        assert!(!state.gallery.busy());
        assert!(state.gallery.error.as_deref().unwrap().contains("offline"));
        assert!(state.gallery.proposal(&plugin("demo")).is_some());
        state.update_plugins(Some("demo"));
        assert!(matches!(sent.try_recv(), Ok(UiCommand::Ask(Ask::UpdatePlugin { .. }))));
        state.take_answer(update, Ok(json!({"plugins":[{"id":"demo","outcome":"updated"}]})));
        assert!(state.gallery.proposal(&plugin("demo")).is_none());
        assert!(matches!(sent.try_recv(), Ok(UiCommand::PluginList)));
    }

    #[test]
    fn plugin_update_all_serializes_exact_proposals_and_keeps_failures() {
        use serde_json::json;
        let (mut state, mut sent, _events) = state();
        let target = json!({"kind":"npm","version":"2.0.0"});
        for id in ["one", "two", "two", "changed", "three", "stale"] {
            let version = if id == "stale" { "3.0.0" } else { "1.0.0" };
            let name = format!("Plugin {id}");
            state.plugins.push(serde_json::from_value(json!({"id":id,"name":name,"version":version})).unwrap());
            state.gallery.previews.insert(id.into(), json!({
                "id":id,"outcome":"update","target":target,
                "proposal":{"id":id,"expected":{"revision":"1.0.0"},"target":target}
            }));
        }
        state.update_plugins(None);
        assert!(!state.gallery.busy());
        let mut server = crate::protocol::ServerInfo::default();
        server.features.plugin_source_updates = true;
        state.connection = ConnectionState::Connected(server);
        state.update_plugins(None);
        assert!(state.gallery.busy());
        assert_eq!(state.gallery.update_total, 4);
        state.update_plugins(None);
        state.update_plugins(Some("two"));
        let request = |sent: &mut UnboundedReceiver<_>, name: &str| {
            let UiCommand::Ask(Ask::UpdatePlugin { id, proposal }) = sent.try_recv().unwrap() else {
                panic!("expected update for {name}");
            };
            assert_eq!(id, name);
            assert_eq!(proposal["id"], name);
            assert_eq!(proposal["target"], target);
            assert!(sent.try_recv().is_err());
            Ask::UpdatePlugin { id, proposal }
        };
        let first = request(&mut sent, "one");
        state.take_answer(first.clone(), Err("denied".into()));
        let second = request(&mut sent, "two");
        state.take_answer(first, Err("late".into()));
        assert_eq!(state.gallery.updates.len(), 3);
        state.plugins.retain(|p| p.id != "changed");
        state.take_answer(second, Ok(json!({"plugins":[{"id":"two","outcome":"error","error":"conflict"}]})));
        let third = request(&mut sent, "three");
        state.take_answer(third, Ok(json!({"plugins":[{"id":"three","outcome":"updated"}]})));
        assert!(matches!(sent.try_recv(), Ok(UiCommand::PluginList)));
        assert!(!state.gallery.busy());
        assert_eq!(state.gallery.update_total, 0);
        let errors = state.gallery.error.as_deref().unwrap();
        assert!(errors.contains("update Plugin one. denied") && errors.contains("update Plugin two. conflict"));
        assert!(errors.contains("update changed. "), "a removed plugin has only its ID");
        assert_eq!(state.toast_text().unwrap(), "Updated Plugin three");
        assert!(!errors.contains("late"));
        assert!(!state.gallery.previews.contains_key("three"));

        state.update_plugins(None);
        assert_eq!(state.gallery.update_total, 2);
        assert!(state.gallery.error.is_none());
        let first = request(&mut sent, "one");
        state.connection = ConnectionState::Disconnected("offline".into());
        state.take_answer(first, Err("offline".into()));
        assert!(!state.gallery.busy());
        assert!(sent.try_recv().is_err());
        let errors = state.gallery.error.as_deref().unwrap();
        assert!(errors.contains("update Plugin one. offline") && errors.contains("update Plugin two. The daemon"));
    }

    #[test]
    fn repo_install_only_follows_successful_enable_for_the_pending_path() {
        let (mut state, mut sent, _events) = state();
        let enable = Ask::EnablePluginsForRepo("/plugins/gust".into());
        state.gallery.installing = Some("/plugins/other".into());
        state.take_answer(enable.clone(), Ok(Value::Null));
        assert!(sent.try_recv().is_err());
        state.gallery.installing = Some("/plugins/gust".into());
        state.take_answer(enable.clone(), Err("denied".into()));
        assert!(sent.try_recv().is_err() && !state.gallery.busy());
        assert!(state.gallery.error.as_deref().unwrap().contains("denied"));
        state.gallery.installing = Some("/plugins/gust".into());
        state.take_answer(enable, Ok(Value::Null));
        assert!(matches!(sent.try_recv(), Ok(UiCommand::Ask(Ask::InstallPlugin(path))) if path == "/plugins/gust"));
    }

    #[test]
    fn plugin_registry_search_refresh_and_install() {
        use serde_json::json;
        let (mut state, mut sent, _events) = state();
        let reply = json!({"index":{"plugins":[{
            "id":"studio/tool", "name":"Build Tool", "description":"Run checks",
            "author":{"github":"studio","name":"Pat"}, "categories":["automation"]
        }]}});
        state.gallery.loading = true;
        state.take_answer(Ask::PluginRegistry, Ok(reply));
        state.gallery.loading = true;
        state.take_answer(Ask::PluginRegistry, Err("offline".into()));
        assert_eq!(state.gallery.error.as_deref(), Some("offline"));
        let listing = &state.gallery.listings.as_ref().unwrap()[0];
        for query in ["build", "studio/", "checks", "pat", "automation"] {
            assert!(listing.matches(query));
        }
        assert!(!listing.matches("absent"));
        let install = Ask::InstallPlugin(listing.id.clone());
        state.gallery.installing = Some(listing.id.clone());
        state.take_answer(install.clone(), Err("denied".into()));
        assert!(state.plugins.is_empty());
        let plugin = json!({"plugin":{"id":"local-id", "installation":{
            "identity":{"kind":"git","registry":{"id":"studio/tool"}}
        }}});
        state.take_answer(install.clone(), Ok(plugin.clone()));
        assert!(state.plugins.is_empty());
        state.gallery.installing = Some("studio/tool".into());
        state.take_answer(install, Ok(plugin));
        let identity = &state.plugins[0].installation.as_ref().unwrap().identity;
        assert_eq!(identity.registry.as_ref().unwrap().id, "studio/tool");
        assert!(matches!(sent.try_recv(), Ok(UiCommand::PluginList)));
    }

    #[test]
    fn draft_commands_follow_the_workspace_and_model_even_with_late_answers() {
        use serde_json::json;
        let (mut state, mut sent, _events) = state();
        state.connection = ConnectionState::Connected(Default::default());
        state.new_workspace.cwd = "/other".into();
        state.new_workspace.provider = "codex".into();
        state.new_workspace.thinking_option_id = Some("high".into());
        state.providers = serde_json::from_value(json!([{
            "provider": "codex", "models": [{"id": "m1", "isDefault": true}]
        }])).unwrap();
        let workspace = json!({"id": "w", "workspaceDirectory": "/repo"});
        state.workspaces.insert("w".into(), serde_json::from_value(workspace).unwrap());
        state.open_new_agent_in_workspace(Some("w".into()));
        let mut request = |state: &mut AppState| {
            assert!(state.slash_commands_for(None).is_empty());
            std::iter::from_fn(|| sent.try_recv().ok()).find_map(|cmd| match cmd {
                UiCommand::Ask(ask @ Ask::Commands(_)) => Some(ask),
                _ => None,
            }).unwrap()
        };
        let first = request(&mut state);
        let msg: Value = serde_json::from_str(&first.message("r")).unwrap();
        assert_eq!(msg["message"], json!({
            "type": "list_commands_request", "requestId": "r", "agentId": "",
            "draftConfig": {"provider": "codex", "cwd": "/repo", "model": "m1", "thinkingOptionId": "high"}
        }));
        state.new_workspace.model = Some("m2".into());
        let second = request(&mut state);
        state.take_answer(second, Ok(json!({"commands": [{"name": "review"}]})));
        state.take_answer(first, Ok(json!({"commands": [{"name": "older"}]})));
        assert_eq!(state.slash_commands_for(None)[0].name, "review");

        state.new_workspace.workspace_id = None;
        state.new_workspace.placement = crate::state::WorkspacePlacement::NoProject;
        let home = request(&mut state);
        let msg: Value = serde_json::from_str(&home.message("r")).unwrap();
        assert_eq!(msg["message"]["draftConfig"]["cwd"], "~");
        assert_eq!(state.new_agent_folder(), "");
        assert!(sent.try_recv().is_err());
    }

    #[test]
    fn private_desktop_alerts_keep_targets_and_hide_titles_and_bodies() {
        let (mut state, mut sent, _events) = state();
        state.config.alerts.hide_previews = true;
        state.config.alerts.sound = false;
        state.alert("a1".into(), AttentionReason::Permission, "private prompt".into());
        state.plugin_alert("event".into(), AlertTarget::Window, "private project".into(), "private path".into(), true);
        state.test_alert();
        let [agent, plugin, preview] = alerts(&mut sent).try_into().expect("three desktop alerts");
        assert_eq!(agent.target, AlertTarget::Agent("a1".into()));
        assert_eq!(plugin.id, "event");
        for alert in [agent, plugin, preview] {
            assert_eq!(alert.title, "hexu");
            assert_eq!(alert.body, "Open the app to see details.");
            assert!(!alert.sound);
        }
    }

    #[test]
    fn an_agent_alerts_for_the_chosen_reasons_only() {
        let (mut state, mut sent, _events) = state();
        state.config.alerts.finished = false;
        state.config.alerts.sound = false;
        state.alert("a1".into(), AttentionReason::Finished, String::new());
        assert!(alerts(&mut sent).is_empty());
        state.alert("a1".into(), AttentionReason::Error, String::new());
        let [alert] = alerts(&mut sent).try_into().expect("one alert");
        assert_eq!((alert.id.as_str(), alert.target), ("a1", AlertTarget::Agent("a1".into())));
        assert!(!alert.sound);
        state.config.desktop_alerts = false;
        state.alert("a1".into(), AttentionReason::Error, String::new());
        assert!(alerts(&mut sent).is_empty());
    }

    #[test]
    fn needs_input_only_alerts_for_requests_and_preserves_standard_choices() {
        let (mut state, mut sent, _events) = state();
        state.config.alerts.permission = false;
        state.config.alerts.sound = false;
        let standard = state.config.alerts;
        state.config.set_alert_mode(AlertMode::NeedsInput);
        for reason in [AttentionReason::Finished, AttentionReason::Error, AttentionReason::Permission] {
            state.alert("a1".into(), reason, format!("{reason:?}"));
        }
        let [alert] = alerts(&mut sent).try_into().expect("only the request");
        assert_eq!(alert.body, "Permission");
        assert!(!alert.sound);

        state.config.set_alert_mode(AlertMode::Quiet);
        state.alert("a1".into(), AttentionReason::Permission, String::new());
        assert!(alerts(&mut sent).is_empty());
        state.config.set_alert_mode(AlertMode::Standard);
        assert_eq!(state.config.alerts, standard);
    }

    #[test]
    fn yolo_mode_alerts_for_questions_but_never_for_what_it_approves() {
        use serde_json::json;
        let (mut state, mut sent, events) = state();
        let ctx = egui::Context::default();
        state.enable_yolo_mode();
        let attention = || DaemonEvent::AttentionRequired {
            agent_id: "a1".into(),
            reason: AttentionReason::Permission,
            body: String::new(),
        };
        let request = |id: &str, kind: &str| DaemonEvent::PermissionRequested {
            agent_id: "a1".into(),
            request: serde_json::from_value(json!({"id": id, "kind": kind, "name": "Bash"})).unwrap(),
        };
        // The daemon may report the request before or after it asks for attention.
        for event in [attention(), request("r1", "tool"), attention()] {
            events.send(event).unwrap();
            state.drain_daemon_events(&ctx);
        }
        assert!(alerts(&mut sent).is_empty());
        for event in [request("q1", "question"), attention()] {
            events.send(event).unwrap();
        }
        state.drain_daemon_events(&ctx);
        assert_eq!(alerts(&mut sent).len(), 1);
    }

    #[test]
    fn a_focused_window_gets_no_finished_alert_and_no_sound() {
        let (mut state, mut sent, _events) = state();
        state.config.alerts.sound = true;
        state.report_presence(true, false);
        state.alert("a1".into(), AttentionReason::Finished, String::new());
        assert!(alerts(&mut sent).is_empty());
        state.alert("a1".into(), AttentionReason::Permission, String::new());
        let [alert] = alerts(&mut sent).try_into().expect("one alert");
        assert!(!alert.sound);
        state.test_alert();
        let [alert] = alerts(&mut sent).try_into().expect("the test alert");
        assert!(alert.sound);

        state.report_presence(false, false);
        state.alert("a1".into(), AttentionReason::Finished, String::new());
        let [alert] = alerts(&mut sent).try_into().expect("one alert");
        assert!(alert.sound && !alert.escalated);

        // The last report says focused, but the window is hidden by now.
        state.report_presence(true, false);
        state.manager.window_hidden = true;
        state.alert("a1".into(), AttentionReason::Finished, "Hidden".into());
        let [alert] = alerts(&mut sent).try_into().expect("one alert");
        assert!(alert.sound);
    }

    #[test]
    fn a_repeated_attention_event_alerts_once() {
        use serde_json::json;
        let (mut state, mut sent, events) = state();
        let ctx = egui::Context::default();
        let attention = |reason, body: &str| DaemonEvent::AttentionRequired {
            agent_id: "a1".into(),
            reason,
            body: body.into(),
        };
        let prompt = || attention(AttentionReason::Permission, "");
        let finished = || attention(AttentionReason::Finished, "Done");
        let request = |id: &str| DaemonEvent::PermissionRequested {
            agent_id: "a1".into(),
            request: serde_json::from_value(json!({"id": id, "kind": "tool", "name": "Bash"})).unwrap(),
        };
        let status = |status: &str| {
            let snap = AgentSnapshot { id: "a1".into(), status: status.into(), ..Default::default() };
            DaemonEvent::AgentUpsert(snap, None)
        };
        let mut count = |batch: Vec<DaemonEvent>| {
            for event in batch {
                events.send(event).unwrap();
            }
            state.drain_daemon_events(&ctx);
            alerts(&mut sent).len()
        };
        assert_eq!(count(vec![finished(), finished(), status("idle"), finished()]), 1);
        assert_eq!(count(vec![attention(AttentionReason::Finished, "Other")]), 1);
        // The next turn ends with the same words.
        assert_eq!(count(vec![status("running"), status("idle"), attention(AttentionReason::Finished, "Other")]), 1);

        assert_eq!(count(vec![prompt(), request("r1"), prompt(), prompt()]), 1);
        assert_eq!(count(vec![request("r2"), prompt(), prompt()]), 1);
        let resolved = DaemonEvent::PermissionResolved { agent_id: "a1".into(), request_id: "r2".into() };
        assert_eq!(count(vec![resolved, prompt(), prompt()]), 1);
    }

    #[test]
    fn a_plugin_reports_on_the_desktop_unless_the_user_looks_here() {
        let (mut state, mut sent, _events) = state();
        let notification: PluginNotification = serde_json::from_value(serde_json::json!({
            "pluginId": "ci", "notificationId": "n1", "title": "CI", "body": "Red", "shouldNotify": true,
            "open": { "type": "workspace", "workspaceId": "ws1" },
        }))
        .unwrap();
        state.report_presence(false, false);
        state.plugin_notification(notification.clone());
        let [alert] = alerts(&mut sent).try_into().expect("one alert");
        assert_eq!(alert.target, AlertTarget::Workspace("ws1".into()));
        assert!(state.toast.is_none());
        state.config.set_alert_mode(AlertMode::NeedsInput);
        state.plugin_notification(notification.clone());
        assert!(alerts(&mut sent).is_empty());
        state.config.set_alert_mode(AlertMode::Standard);
        state.toast = None;
        state.report_presence(true, false);
        state.plugin_notification(notification);
        assert!(alerts(&mut sent).is_empty());
        assert_eq!(state.toast_text().as_deref(), Some("CI: Red"));
    }

    #[test]
    fn a_target_from_a_newer_daemon_opens_the_window() {
        let notification: PluginNotification = serde_json::from_value(serde_json::json!({
            "pluginId": "p", "notificationId": "n", "open": { "type": "panel", "panelId": "x" },
        }))
        .unwrap();
        assert_eq!(notification.open, Some(PluginNotificationTarget::Other));
    }

    #[test]
    fn a_hidden_window_alerts_and_counts_as_not_looked_at() {
        let (mut state, mut sent, events) = state();
        state.report_presence(true, false);
        let error = AttentionReason::Error;
        events.send(DaemonEvent::AttentionRequired { agent_id: "a1".into(), reason: error, body: "x".into() }).unwrap();
        state.work_while_hidden(&egui::Context::default());
        assert!(state.changed_while_hidden, "the next frame must not repeat the last one");
        let sent: Vec<_> = std::iter::from_fn(|| sent.try_recv().ok()).collect();
        assert!(sent.iter().any(|cmd| matches!(cmd, UiCommand::ShowAlert(alert) if alert.body == "x")));
        assert!(matches!(sent.last(), Some(UiCommand::Presence(presence)) if !presence.focused));
    }

    #[test]
    fn daemon_db_compaction_is_feature_gated_and_handles_reply_and_disconnect() {
        use crate::ask::DatabaseCompactMode;
        use serde_json::json;

        let (mut state, mut sent, _events) = state();
        // Without database_compaction feature, request fails immediately without sending.
        state.connection = ConnectionState::Connected(
            serde_json::from_value(json!({
                "serverId": "srv-old",
                "hostname": "old",
                "version": "0.22.0",
                "features": {}
            }))
            .unwrap(),
        );
        state.request_daemon_db_compact(DatabaseCompactMode::Checkpoint);
        assert!(!state.daemon_db_compact.in_flight);
        assert_eq!(state.daemon_db_compact.seq, 1);
        assert!(matches!(state.daemon_db_compact.last_result, Some(Err(_))));
        assert!(sent.try_recv().is_err());

        // With databaseCompaction feature, sends Ask::CompactDaemonDatabase and handles reply.
        state.connection = ConnectionState::Connected(
            serde_json::from_value(json!({
                "serverId": "srv-new",
                "hostname": "new",
                "version": "0.23.0",
                "features": { "databaseCompaction": true }
            }))
            .unwrap(),
        );
        state.request_daemon_db_compact(DatabaseCompactMode::Checkpoint);
        assert!(state.daemon_db_compact.in_flight);
        let cmd = sent.try_recv().expect("should send compact ask");
        assert!(matches!(
            cmd,
            UiCommand::Ask(Ask::CompactDaemonDatabase { mode: DatabaseCompactMode::Checkpoint })
        ));

        state.take_answer(
            Ask::CompactDaemonDatabase { mode: DatabaseCompactMode::Checkpoint },
            Ok(json!({
                "mode": "checkpoint",
                "walTruncated": true,
                "walBusy": false,
                "beforeBytes": 1000,
                "afterBytes": 600,
                "walBeforeBytes": 400,
                "walAfterBytes": 0,
                "freeBeforeBytes": 0,
                "freeAfterBytes": 0,
                "durationMs": 14
            })),
        );
        assert!(!state.daemon_db_compact.in_flight);
        assert_eq!(state.daemon_db_compact.seq, 2);
        let reply = state
            .daemon_db_compact
            .last_result
            .as_ref()
            .expect("result")
            .as_ref()
            .expect("ok reply");
        assert!(reply.wal_truncated);
        assert_eq!(reply.wal_after_bytes, 0);

        // Disconnect while in-flight fails cleanly instead of staying stuck.
        state.request_daemon_db_compact(DatabaseCompactMode::Vacuum);
        assert!(state.daemon_db_compact.in_flight);
        let _ = sent.try_recv();
        state.forget_requests();
        assert!(!state.daemon_db_compact.in_flight);
        assert_eq!(state.daemon_db_compact.seq, 3);
        assert!(matches!(state.daemon_db_compact.last_result, Some(Err(_))));
    }

    #[test]
    fn bug_triage_project_and_workspace_answers_update_state_without_hijacking_ui() {
        use serde_json::json;
        let (mut state, _sent, _events) = state();
        state.active_view = ActiveView::BugReports;
        state.add_project.open = false;

        state.take_answer(
            Ask::BugTriageAddProject { cwd: "/home/user/hexu-bugs".into() },
            Ok(json!({
                "project": {
                    "projectId": "prj_bugs",
                    "projectDisplayName": "hexu-bugs",
                    "projectRootPath": "/home/user/hexu-bugs",
                    "projectKind": "non_git",
                },
                "error": null,
            })),
        );
        assert_eq!(state.active_view, ActiveView::BugReports, "must not switch view");
        assert!(state.toast.is_none(), "must not show interactive add-project toast");
        assert_eq!(
            state.projects.get("prj_bugs").map(|p| p.effective_name()),
            Some("hexu-bugs")
        );

        state.take_answer(
            Ask::BugTriageRenameProject {
                project_id: "prj_bugs".into(),
                name: crate::bug_reports::TRIAGE_PROJECT_NAME.into(),
            },
            Ok(json!({
                "projectId": "prj_bugs",
                "accepted": true,
                "customName": "hexu Bug Triage",
                "error": null,
            })),
        );
        assert_eq!(
            state.projects.get("prj_bugs").map(|p| p.effective_name()),
            Some("hexu Bug Triage")
        );

        state.take_answer(
            Ask::BugTriageCreateWorkspace {
                case_id: "hexu-ui-1".into(),
                project_id: "prj_bugs".into(),
                path: "/home/user/hexu-bugs/hexu-ui-1".into(),
                title: "Tab strip jumps".into(),
            },
            Ok(json!({
                "workspace": {
                    "id": "wks_bug1",
                    "projectId": "prj_bugs",
                    "projectDisplayName": "hexu-bugs",
                    "projectCustomName": "hexu Bug Triage",
                    "workspaceDirectory": "/home/user/hexu-bugs/hexu-ui-1",
                    "workspaceKind": "directory",
                    "name": "Tab strip jumps",
                    "title": "Tab strip jumps",
                },
                "error": null,
            })),
        );
        assert_eq!(state.active_view, ActiveView::BugReports, "must not hijack active view");
        assert_eq!(state.workspaces.get("wks_bug1").and_then(|w| w.title.as_deref()), Some("Tab strip jumps"));

        state.take_answer(
            Ask::BugTriageRenameWorkspace {
                workspace_id: "wks_bug1".into(),
                title: "#42 Tab strip jumps".into(),
            },
            Ok(json!({ "accepted": true })),
        );
        assert_eq!(
            state.workspaces.get("wks_bug1").and_then(|w| w.title.as_deref()),
            Some("#42 Tab strip jumps")
        );
    }

    #[test]
    fn long_running_unfocused_terminal_notifies_and_suppresses_sound_in_tests() {
        let (mut state, mut sent, _events) = state();
        state.terminal_tabs.entries.push(crate::protocol::TerminalInfo {
            id: "term-build".into(),
            name: "build".into(),
            cwd: "/tmp/proj".into(),
            title: Some("cargo test".into()),
            is_script: None,
            handoff: None,
        });
        state.active_view = ActiveView::Conversation;
        state.report_presence(true, false);

        // Short command (<10s) does not notify.
        state.notify_terminal_command_finished("term-build", Some(0), Duration::from_secs(5));
        assert!(alerts(&mut sent).is_empty());

        // Long-running command (>10s) in unfocused terminal tab notifies (sound suppressed in tests).
        state.notify_terminal_command_finished("term-build", Some(2), Duration::from_secs(14));
        if alerts::SUPPORTED {
            let [alert] = alerts(&mut sent).try_into().expect("one terminal alert");
            assert_eq!(alert.id, "terminal:term-build");
            assert_eq!(alert.target, AlertTarget::Terminal("term-build".into()));
            assert!(alert.title.contains("cargo test"));
            assert!(alert.body.contains("exit 2"));
            assert!(!alert.sound, "sound must be suppressed under cfg!(test)");
        }

        // Focused terminal tab does not notify.
        state.active_view = ActiveView::Terminal;
        state.terminal_tabs.selected = Some("term-build".into());
        state.notify_terminal_command_finished("term-build", Some(0), Duration::from_secs(20));
        assert!(alerts(&mut sent).is_empty());

        // Clicking a terminal alert switches to the terminal and clears Done status.
        state.active_view = ActiveView::Conversation;
        state.terminal_tabs.selected = None;
        state
            .terminal_commands
            .entry("term-build".into())
            .or_default()
            .status = crate::terminal_osc::TerminalCommandStatus::Done;
        state.open_alert(AlertTarget::Terminal("term-build".into()), None, &egui::Context::default());
        assert_eq!(state.active_view, ActiveView::Terminal);
        assert_eq!(state.terminal_tabs.selected.as_deref(), Some("term-build"));
        assert_eq!(
            state.terminal_command_status("term-build"),
            crate::terminal_osc::TerminalCommandStatus::Idle
        );
    }
}
