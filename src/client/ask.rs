//! How the Paseo daemon is sent an [`Ask`], and how it refuses one.

use crate::ask::{Ask, CommandTarget, RenameTarget};
use serde_json::{Value, json};

impl Ask {
    pub fn message(&self, request_id: &str) -> String {
        let mut message = match self {
            Self::PairingOffer(_) => return crate::protocol::build_daemon_get_pairing_offer(request_id),
            Self::ListRemoteDevices(_) => json!({"type": "access.accounts.list.request"}),
            Self::RevokeRemoteDevice { credential_id, .. } => json!({
                "type": "access.credential.revoke.request",
                "credentialId": credential_id,
            }),
            Self::CheckPluginUpdates => json!({"type":"plugin.source.update.preview.request"}),
            Self::UpdatePlugin { proposal, .. } => json!({"type":"plugin.source.update.apply.request", "proposals":[proposal]}),
            Self::PluginRegistry => json!({"type": "plugin.registry.list.request"}),
            Self::InstallPlugin(source) => json!({"type": "plugin.source.install.request", "source": source}),
            Self::EnablePluginsForRepo(_) | Self::EnablePluginsForManager(_) => {
                return crate::protocol::build_set_daemon_config(request_id, &json!({"pluginsEnabled": true}));
            }
            Self::InstallManager(path) => json!({"type": "plugin.directory.install.request", "path": path}),
            Self::Daybreak { plugin_id, agent_id, value, .. } => {
                return crate::protocol::build_plugin_rpc_invoke(
                    request_id, plugin_id, "daybreak.toggle", json!({ "agentId": agent_id, "value": value }),
                );
            }
            Self::Queue { agent_id } => json!({
                "type": "agent.queue.sync.request",
                "args": { "agentId": agent_id },
                "subscribe": {},
            }),
            Self::WithdrawQueued { agent_id, message_id, .. } => json!({
                "type": "agent.queue.withdraw.request",
                "agentId": agent_id,
                "messageId": message_id,
            }),
            Self::PromoteQueued { agent_id, message_id, interrupt } => json!({
                "type": "agent.queue.promote.request",
                "agentId": agent_id,
                "messageId": message_id,
                "activeTurnBehavior": if *interrupt { "interrupt" } else { "steer" },
            }),
            Self::Commands(CommandTarget::Agent(agent_id)) => json!({
                "type": "list_commands_request",
                "agentId": agent_id,
            }),
            Self::Commands(draft @ CommandTarget::Draft { .. }) => json!({
                "type": "list_commands_request",
                "agentId": "",
                "draftConfig": draft,
            }),
            Self::Files { cwd, query } => json!({
                "type": "directory_suggestions_request",
                "cwd": cwd,
                "query": query,
                "includeFiles": true,
                "includeDirectories": true,
                "limit": 30,
            }),
            Self::FindInHistory { agent_id, query, cursor } => json!({
                "type": "agent.timeline.search.request",
                "agentId": agent_id,
                "query": query,
                "cursor": cursor,
            }),
            Self::SearchConversation { agent_id, query, .. } => json!({
                "type": "agent.timeline.search.request",
                "agentId": agent_id,
                "query": query,
                "pageSize": 1,
            }),
            Self::InspectArchive { workspace_ids, .. } => json!({
                "type": "workspace.archive.inspect.request",
                "workspaceIds": workspace_ids,
            }),
            Self::ArchiveWorkspace { workspace_id, force } => json!({
                "type": "archive_workspace_request",
                "workspaceId": workspace_id,
                "force": force.then_some(true),
            }),
            Self::UndoArchive { workspace_id } => json!({
                "type": "workspace.archive.undo.request",
                "workspaceId": workspace_id,
            }),
            Self::RemoveProject { project_id, force } => json!({
                "type": "project.remove.request",
                "projectId": project_id,
                "force": force.then_some(true),
            }),
            Self::BackgroundWork { agent_id } => json!({
                "type": "agent.background_work.list.request",
                "agentId": agent_id,
            }),
            Self::StopBackgroundWork { agent_id, item_id, stop_token } => json!({
                "type": "agent.background_work.stop.request",
                "agentId": agent_id,
                "itemId": item_id,
                "stopToken": stop_token,
            }),
            Self::Rename { target: RenameTarget::Agent(id), name } => json!({
                "type": "update_agent_request",
                "agentId": id,
                "name": name,
            }),
            Self::Rename { target: RenameTarget::Workspace(id), name } => json!({
                "type": "workspace.title.set.request",
                "workspaceId": id,
                "title": name,
            }),
            Self::Rename { target: RenameTarget::Terminal(id), name } => json!({
                "type": "terminal.rename.request",
                "terminalId": id,
                "title": name,
            }),
            Self::ImportableSessions { provider, cwd, query, limit, .. } => json!({
                "type": "fetch_recent_provider_sessions_request",
                "providers": [provider],
                "cwd": cwd,
                "query": Some(query).filter(|query| !query.is_empty()),
                "limit": limit,
            }),
            Self::ImportSession { provider, handle, cwd, workspace_id, .. } => json!({
                "type": "import_agent_request",
                "providerId": provider,
                "providerHandleId": handle,
                "cwd": cwd,
                "workspaceId": workspace_id,
            }),
            Self::CompactDaemonDatabase { mode } => json!({
                "type": "daemon.database.compact.request",
                "mode": mode.as_str(),
            }),
            Self::SpydrWorktree { cwd, project_id, branch } => {
                use crate::protocol::{CreateWorkspaceParams, WorkspaceSource, WorktreeAction, build_workspace_create};
                return build_workspace_create(request_id, &CreateWorkspaceParams {
                    source: WorkspaceSource::Worktree {
                        cwd: cwd.clone(),
                        project_id: project_id.clone(),
                        action: WorktreeAction::BranchOff,
                        ref_name: None,
                        branch_name: Some(branch.clone()),
                    },
                    title: None,
                    agent: None,
                    idempotency_key: None,
                });
            }
            Self::BugTriageAddProject { cwd } => json!({
                "type": "project.add.request",
                "cwd": cwd,
            }),
            Self::BugTriageRenameProject { project_id, name } => json!({
                "type": "project.rename.request",
                "projectId": project_id,
                "customName": name,
            }),
            Self::BugTriageCreateWorkspace { project_id, path, title, .. } => json!({
                "type": "workspace.create.request",
                "source": {
                    "kind": "directory",
                    "path": path,
                    "projectId": project_id,
                },
                "title": Some(title.trim()).filter(|title| !title.is_empty()),
            }),
            Self::BugTriageRenameWorkspace { workspace_id, title } => json!({
                "type": "workspace.title.set.request",
                "workspaceId": workspace_id,
                "title": title,
            }),
            Self::NetworkTunnelTicket => json!({
                "type": "network.tunnel.create_ticket.request",
            }),
        };
        message["requestId"] = json!(request_id);
        // The daemon takes an absent field for "not given", and refuses null.
        if let Some(fields) = message.as_object_mut() {
            fields.retain(|_, value| !value.is_null());
        }
        crate::protocol::wrap_session(message)
    }
}

/// The payload of an answer, or the reason it gives for having none.
pub fn outcome(payload: &Value) -> Result<Value, String> {
    match reply_error(payload) {
        Some(reason) => Err(reason.to_owned()),
        None => Ok(payload.clone()),
    }
}

pub(crate) fn reply_error(payload: &Value) -> Option<&str> {
    payload["error"]
        .as_str()
        .or_else(|| payload.pointer("/error/message").and_then(Value::as_str))
        .filter(|reason| !reason.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ask::DatabaseCompactMode;

    fn sent(ask: &Ask) -> Value {
        let text = ask.message("r1");
        serde_json::from_str::<Value>(&text).unwrap()["message"].clone()
    }

    #[test]
    fn paired_device_requests_use_access_rpc() {
        assert_eq!(sent(&Ask::ListRemoteDevices(11)), json!({
            "type": "access.accounts.list.request", "requestId": "r1",
        }));
        assert_eq!(sent(&Ask::RevokeRemoteDevice {
            generation: 12, credential_id: "device-a".into(),
        }), json!({
            "type": "access.credential.revoke.request",
            "credentialId": "device-a", "requestId": "r1",
        }));
    }

    #[test]
    fn plugin_updates_round_trip_the_reviewed_target() {
        let proposal = json!({"id":"tool","expected":{"revision":"1.0.0"},"target":{"version":"1.1.0"}});
        assert_eq!(sent(&Ask::CheckPluginUpdates),
            json!({"type":"plugin.source.update.preview.request","requestId":"r1"}));
        assert_eq!(sent(&Ask::UpdatePlugin {id:"tool".into(), proposal:proposal.clone()}),
            json!({"type":"plugin.source.update.apply.request","requestId":"r1","proposals":[proposal]}));
    }

    #[test]
    fn plugin_registry_requests() {
        assert_eq!(sent(&Ask::PluginRegistry), json!({"type":"plugin.registry.list.request","requestId":"r1"}));
        assert_eq!(sent(&Ask::InstallPlugin("org/tool".into())),
            json!({"type":"plugin.source.install.request","requestId":"r1","source":"org/tool"}));
    }

    #[test]
    fn a_request_leaves_out_what_it_does_not_have() {
        let find = |cursor| Ask::FindInHistory { agent_id: "a".into(), query: "fix".into(), cursor };
        assert_eq!(
            sent(&find(None)),
            json!({ "type": "agent.timeline.search.request", "requestId": "r1", "agentId": "a", "query": "fix" })
        );
        assert_eq!(sent(&find(Some(7)))["cursor"], 7);
    }

    #[test]
    fn rename_only_changes_the_target_title() {
        let rename = |target| sent(&Ask::Rename { target, name: "Plan".into() });
        assert_eq!(
            rename(RenameTarget::Agent("a".into())),
            json!({"type":"update_agent_request", "requestId":"r1", "agentId":"a", "name":"Plan"})
        );
        assert_eq!(
            rename(RenameTarget::Workspace("w".into())),
            json!({"type":"workspace.title.set.request", "requestId":"r1", "workspaceId":"w", "title":"Plan"})
        );
    }

    #[test]
    fn a_terminal_is_renamed_by_its_id() {
        let ask = Ask::Rename { target: RenameTarget::Terminal("t".into()), name: "Build".into() };
        assert_eq!(
            sent(&ask),
            json!({ "type": "terminal.rename.request", "requestId": "r1", "terminalId": "t", "title": "Build" })
        );
    }

    #[test]
    fn sessions_are_listed_and_imported_as_the_daemon_expects() {
        let list = |query: &str| Ask::ImportableSessions {
            provider: "codex".into(), cwd: None, query: query.into(), limit: 25, generation: 3,
        };
        assert_eq!(
            sent(&list("")),
            json!({ "type": "fetch_recent_provider_sessions_request", "requestId": "r1", "providers": ["codex"], "limit": 25 })
        );
        assert_eq!(sent(&list("fix"))["query"], "fix");
        let import = |workspace_id| Ask::ImportSession {
            key: "k".into(), provider: "codex".into(), handle: "h".into(), cwd: "/w".into(), workspace_id,
        };
        assert_eq!(
            sent(&import(None)),
            json!({ "type": "import_agent_request", "requestId": "r1", "providerId": "codex", "providerHandleId": "h", "cwd": "/w" })
        );
        assert_eq!(sent(&import(Some("ws".into())))["workspaceId"], "ws");
    }

    #[test]
    fn an_archive_is_forced_only_when_asked_to() {
        let archive = |force| sent(&Ask::ArchiveWorkspace { workspace_id: "w".into(), force });
        assert_eq!(archive(true)["force"], true);
        assert_eq!(archive(false).get("force"), None);
        let remove = |force| sent(&Ask::RemoveProject { project_id: "p".into(), force });
        assert_eq!(remove(true)["force"], true);
        assert_eq!(remove(false).get("force"), None);
    }

    #[test]
    fn a_waiting_message_goes_out_the_way_the_user_chose() {
        for (interrupt, expected) in [(true, "interrupt"), (false, "steer")] {
            let ask = Ask::PromoteQueued { agent_id: "a".into(), message_id: "m".into(), interrupt };
            assert_eq!(sent(&ask)["activeTurnBehavior"], expected);
        }
    }

    #[test]
    fn an_answer_with_a_reason_is_a_refusal() {
        assert_eq!(outcome(&json!({ "error": "gone" })), Err("gone".into()));
        assert_eq!(outcome(&json!({ "error": null, "commands": [] })), Ok(json!({ "error": null, "commands": [] })));
    }

    #[test]
    fn daemon_database_compact_request_serializes_mode() {
        assert_eq!(
            sent(&Ask::CompactDaemonDatabase { mode: DatabaseCompactMode::Checkpoint }),
            json!({ "type": "daemon.database.compact.request", "requestId": "r1", "mode": "checkpoint" })
        );
        assert_eq!(
            sent(&Ask::CompactDaemonDatabase { mode: DatabaseCompactMode::Vacuum }),
            json!({ "type": "daemon.database.compact.request", "requestId": "r1", "mode": "vacuum" })
        );
    }

    #[test]
    fn bug_triage_project_and_workspace_requests_serialize_wire_fields() {
        assert_eq!(
            sent(&Ask::BugTriageAddProject { cwd: "/home/user/hexu-bugs".into() }),
            json!({
                "type": "project.add.request",
                "requestId": "r1",
                "cwd": "/home/user/hexu-bugs",
            })
        );
        assert_eq!(
            sent(&Ask::BugTriageRenameProject {
                project_id: "prj_1".into(),
                name: "hexu Bug Triage".into(),
            }),
            json!({
                "type": "project.rename.request",
                "requestId": "r1",
                "projectId": "prj_1",
                "customName": "hexu Bug Triage",
            })
        );
        assert_eq!(
            sent(&Ask::BugTriageCreateWorkspace {
                case_id: "hexu-ui-1".into(),
                project_id: "prj_1".into(),
                path: "/home/user/hexu-bugs/hexu-ui-1".into(),
                title: "Tab strip jumps".into(),
            }),
            json!({
                "type": "workspace.create.request",
                "requestId": "r1",
                "source": {
                    "kind": "directory",
                    "path": "/home/user/hexu-bugs/hexu-ui-1",
                    "projectId": "prj_1",
                },
                "title": "Tab strip jumps",
            })
        );
        assert_eq!(
            sent(&Ask::BugTriageCreateWorkspace {
                case_id: "hexu-ui-1".into(),
                project_id: "prj_1".into(),
                path: "/home/user/hexu-bugs/hexu-ui-1".into(),
                title: "   ".into(),
            })
            .get("title"),
            None
        );
        assert_eq!(
            sent(&Ask::BugTriageRenameWorkspace {
                workspace_id: "wks_1".into(),
                title: "#42 Tab strip jumps".into(),
            }),
            json!({
                "type": "workspace.title.set.request",
                "requestId": "r1",
                "workspaceId": "wks_1",
                "title": "#42 Tab strip jumps",
            })
        );
    }

    #[test]
    fn network_tunnel_ticket_request_serializes_wire_type() {
        assert_eq!(
            sent(&Ask::NetworkTunnelTicket),
            json!({
                "type": "network.tunnel.create_ticket.request",
                "requestId": "r1",
            })
        );
    }
}
