use crate::client::{DaemonClientHandle, DaemonEvent, TimelinePage, UiCommand};
use crate::config::AppConfig;
use crate::protocol::{AgentSnapshot, ProjectDescriptor, ServerInfo, WorkspaceDescriptor};
use crate::state::{ActiveView, AppState, ComposerDraft};
use crate::theme::ThemeKind;

#[test]
fn schedule_failure_keeps_the_editor_and_board_failure_keeps_the_reply() {
    let (cmd_tx, mut commands) = tokio::sync::mpsc::unbounded_channel();
    let (events, event_rx) = crossbeam_channel::unbounded();
    let ctx = egui::Context::default();
    let mut state = AppState::new(
        String::new(), None, ThemeKind::HexuDark, fastframe_text::detect(),
        Some(DaemonClientHandle { cmd_tx, event_rx }), AppConfig::default(),
    );
    state.schedules.editor = Some(crate::state::ScheduleDraft {
        name: "Daily review".into(), prompt: "Review new issues".into(), ..Default::default()
    });
    state.save_schedule(serde_json::json!({}));
    assert!(matches!(commands.try_recv(), Ok(UiCommand::SaveSchedule(_))));
    events.send(DaemonEvent::ScheduleSaved(Err("Permission denied".into()))).unwrap();
    state.drain_daemon_events(&ctx);
    let editor = state.schedules.editor.as_ref().unwrap();
    assert!(!editor.saving && state.schedules.saving_seq.is_none());
    assert_eq!(editor.prompt, "Review new issues");
    assert_eq!(editor.name, "Daily review");
    assert_eq!(editor.error.as_deref(), Some("Permission denied"));
    assert_eq!(state.toast.as_ref().unwrap().kind, crate::toast::Kind::Failed);

    state.board.workspace = Some("workspace".into());
    state.board.feed = Some(crate::board::Feed::default());
    let thread = ("workspace".to_owned(), 42);
    state.board.thread_drafts.entry(thread.clone()).or_default().text = "A reply I can retry".into();
    let Some(UiCommand::PluginCall { plugin_id, method, call, .. }) = state.board.submit_reply(42, true) else {
        panic!("expected a reply command");
    };
    events.send(DaemonEvent::PluginCallAnswered {
        plugin_id, method, call, output: Ok(serde_json::Value::Null),
    }).unwrap();
    state.drain_daemon_events(&ctx);
    let reply = &state.board.thread_drafts[&thread];
    assert!(reply.pending.is_none());
    assert_eq!(reply.text, "A reply I can retry");
    assert!(reply.error.as_deref().unwrap().contains("Check the board"));
    assert_eq!(state.toast.as_ref().unwrap().kind, crate::toast::Kind::Failed);
}

#[test]
fn a_closed_client_restores_chat_and_terminal_rename_drafts() {
    let (cmd_tx, commands) = tokio::sync::mpsc::unbounded_channel();
    let (_, event_rx) = crossbeam_channel::unbounded();
    let mut state = AppState::new(
        String::new(), None, ThemeKind::HexuDark, fastframe_text::detect(),
        Some(DaemonClientHandle { cmd_tx, event_rx }), AppConfig::default(),
    );
    state.connection = crate::state::ConnectionState::Connected(ServerInfo::default());
    let agent = state.agent_entry(AgentSnapshot { id: "agent".into(), status: "idle".into(), ..Default::default() }, None);
    state.agents.insert("agent".into(), agent);
    state.selected_agent_id = Some("agent".into());
    state.composer_text = "Keep this text".into();
    drop(commands);

    state.send_composer_message();
    assert_eq!(state.composer_text, "Keep this text");
    assert_eq!(state.agents["agent"].snapshot.status, "idle");
    assert!(state.timelines.get("agent").is_none_or(|timeline| timeline.rows.is_empty()));
    assert!(state.unanswered.is_empty());
    assert_eq!(state.toast.as_ref().unwrap().kind, crate::toast::Kind::Failed);

    let target = crate::ask::RenameTarget::Terminal("terminal".into());
    let name = "Build logs".to_owned();
    state.rename(target.clone(), name.clone());
    assert_eq!(state.rename_drafts[&target], name);
    assert_eq!(state.toast.as_ref().unwrap().kind, crate::toast::Kind::Warning);
    state.take_answer(crate::ask::Ask::Rename { target: target.clone(), name }, Ok(serde_json::json!({"success": false})));
    assert_eq!(state.rename_drafts[&target], "Build logs");
    assert_eq!(state.toast.as_ref().unwrap().title, "Terminal not renamed");
    assert_eq!(state.toast.as_ref().unwrap().kind, crate::toast::Kind::Failed);
}

#[test]
fn first_workspace_opens_when_it_arrives_after_an_empty_agent_list() {
    let (cmd_tx, _commands) = tokio::sync::mpsc::unbounded_channel();
    let (events, event_rx) = crossbeam_channel::unbounded();
    let ctx = egui::Context::default();
    let mut state = AppState::new(
        String::new(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::detect(),
        Some(DaemonClientHandle { cmd_tx, event_rx }),
        AppConfig::default(),
    );
    let workspaces = |ids: &[&str]| DaemonEvent::WorkspacesSnapshot {
        workspaces: ids
            .iter()
            .map(|id| WorkspaceDescriptor { id: (*id).into(), ..Default::default() })
            .collect(),
        empty_projects: Vec::new(),
    };

    events.send(DaemonEvent::AgentsSnapshot(Vec::new())).unwrap();
    state.drain_daemon_events(&ctx);
    assert_eq!(state.selected_workspace_id, None);
    events.send(workspaces(&["first"])).unwrap();
    state.drain_daemon_events(&ctx);
    assert_eq!(state.selected_workspace_id.as_deref(), Some("first"));

    // Only once: a view that was closed since stays closed.
    state.selected_workspace_id = None;
    events.send(workspaces(&["first", "second"])).unwrap();
    state.drain_daemon_events(&ctx);
    assert_eq!(state.selected_workspace_id, None);
}

#[test]
fn empty_projects_event_preserves_workspace_and_agent_baselines() {
    let (cmd_tx, _commands) = tokio::sync::mpsc::unbounded_channel();
    let (events, event_rx) = crossbeam_channel::unbounded();
    let ctx = egui::Context::default();
    let mut state = AppState::new(
        String::new(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::detect(),
        Some(DaemonClientHandle { cmd_tx, event_rx }),
        AppConfig::default(),
    );

    events
        .send(DaemonEvent::WorkspacesSnapshot {
            workspaces: vec![WorkspaceDescriptor {
                id: "ws-1".into(),
                name: "Alpha".into(),
                ..Default::default()
            }],
            empty_projects: vec![ProjectDescriptor {
                project_id: "stale-empty".into(),
                ..Default::default()
            }],
        })
        .unwrap();
    events
        .send(DaemonEvent::AgentsSnapshot(vec![(
            AgentSnapshot {
                id: "ag-1".into(),
                workspace_id: Some("ws-1".into()),
                ..Default::default()
            },
            None,
        )]))
        .unwrap();
    state.drain_daemon_events(&ctx);

    events
        .send(DaemonEvent::EmptyProjects(vec![ProjectDescriptor {
            project_id: "new-empty".into(),
            project_display_name: "New Empty".into(),
            ..Default::default()
        }]))
        .unwrap();
    events
        .send(DaemonEvent::WorkspaceUpsert(WorkspaceDescriptor {
            id: "ws-2".into(),
            name: "Beta".into(),
            ..Default::default()
        }))
        .unwrap();
    events
        .send(DaemonEvent::WorkspaceDelta(Box::new(
            crate::turbopaseo::WorkspaceDelta {
                id: "ws-1".into(),
                status: Some("idle".into()),
                ..Default::default()
            },
        )))
        .unwrap();
    state.drain_daemon_events(&ctx);

    assert_eq!(
        state
            .empty_projects
            .iter()
            .map(|p| p.project_id.as_str())
            .collect::<Vec<_>>(),
        vec!["new-empty"]
    );
    assert_eq!(
        state.workspaces.get("ws-1").map(|w| w.name.as_str()),
        Some("Alpha")
    );
    assert_eq!(
        state.workspaces.get("ws-2").map(|w| w.name.as_str()),
        Some("Beta")
    );
    assert_eq!(
        state.agents.get("ag-1").and_then(|a| a.snapshot.workspace_id.as_deref()),
        Some("ws-1")
    );

    events.send(DaemonEvent::EmptyProjects(Vec::new())).unwrap();
    state.drain_daemon_events(&ctx);
    assert!(state.empty_projects.is_empty());
    assert!(state.workspaces.contains_key("ws-1"));
    assert!(state.agents.contains_key("ag-1"));
}

#[test]
fn agent_created_after_leaving_page_still_opens_tab() {
    let (cmd_tx, _commands) = tokio::sync::mpsc::unbounded_channel();
    let (events, event_rx) = crossbeam_channel::unbounded();
    let ctx = egui::Context::default();
    let mut state = AppState::new(
        String::new(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::detect(),
        Some(DaemonClientHandle { cmd_tx, event_rx }),
        AppConfig::default(),
    );
    state.active_view = ActiveView::Conversation;
    state.creating = true;
    events
        .send(DaemonEvent::AgentCreated {
            agent: AgentSnapshot {
                id: "created-away".into(),
                workspace_id: Some("ws".into()),
                status: "running".into(),
                ..Default::default()
            },
            error: None,
        })
        .unwrap();
    state.drain_daemon_events(&ctx);
    assert!(state.open_tabs.iter().any(|id| id == "created-away"));
    assert!(!state.closed_tabs.contains("created-away"));
}

#[test]
fn a_new_status_of_another_agent_concerns_only_its_rows_and_the_tabs() {
    use crate::pane::Changes;
    use crate::turbopaseo::AgentFastDelta;
    let (cmd_tx, _sent) = tokio::sync::mpsc::unbounded_channel();
    let (events, event_rx) = crossbeam_channel::unbounded();
    let mut state = AppState::new(
        "ws://127.0.0.1:6767/ws".into(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::detect(),
        Some(DaemonClientHandle { cmd_tx, event_rx }),
        AppConfig::default(),
    );
    let ctx = egui::Context::default();
    let changes = |agent: &AgentSnapshot, state: &mut AppState| {
        state.changes = crate::pane::Changes::default();
        events.send(DaemonEvent::AgentUpsert(agent.clone(), None)).unwrap();
        state.drain_daemon_events(&ctx);
        std::mem::take(&mut state.changes)
    };
    let agent = |id: &str| AgentSnapshot {
        id: id.into(),
        status: "idle".into(),
        workspace_id: Some("ws".into()),
        ..Default::default()
    };
    let (shown, mut other) = (agent("shown"), agent("other"));
    changes(&shown, &mut state);
    changes(&other, &mut state);
    state.select_agent("shown".into());

    other.status = "running".into();
    let mut expected = Changes::default();
    expected.pane(crate::pane::Pane::Tabs);
    expected.listed("other", Some("ws"));
    assert_eq!(changes(&other, &mut state), expected);

    other.title = Some("Another title".into());
    let mut everything = Changes::default();
    everything.everything();
    assert_eq!(changes(&other, &mut state), everything);

    // An update that holds only what changed says the same.
    let mut changes = |delta: AgentFastDelta| {
        events.send(DaemonEvent::AgentFastDelta(delta)).unwrap();
        state.drain_daemon_events(&ctx);
        std::mem::take(&mut state.changes)
    };
    let ends = AgentFastDelta { id: "other".into(), status: Some("idle".into()), ..Default::default() };
    assert_eq!(changes(ends), expected);
    let shown = AgentFastDelta { id: "shown".into(), status: Some("running".into()), ..Default::default() };
    assert_eq!(changes(shown), everything);
}

#[test]
fn an_update_of_a_workspace_that_is_not_open_concerns_only_its_row() {
    use crate::pane::Changes;
    use crate::turbopaseo::WorkspaceFastDelta;
    let (cmd_tx, _sent) = tokio::sync::mpsc::unbounded_channel();
    let (events, event_rx) = crossbeam_channel::unbounded();
    let mut state = AppState::new(
        "ws://127.0.0.1:6767/ws".into(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::detect(),
        Some(DaemonClientHandle { cmd_tx, event_rx }),
        AppConfig::default(),
    );
    for id in ["open", "other"] {
        state.workspaces.insert(id.into(), WorkspaceDescriptor { id: id.into(), ..Default::default() });
    }
    state.selected_workspace_id = Some("open".into());
    let mut row = Changes::default();
    row.listed("other", None);
    let mut everything = Changes::default();
    everything.everything();
    for (id, expected) in [("open", &everything), ("other", &row), ("new", &everything)] {
        state.changes = Changes::default();
        let delta = WorkspaceFastDelta { id: id.into(), status: Some("running".into()), ..Default::default() };
        events.send(DaemonEvent::WorkspaceFastDelta(delta)).unwrap();
        state.drain_daemon_events(&egui::Context::default());
        assert_eq!(state.changes, *expected, "the workspace {id}");
    }
}

#[test]
fn preview_and_schedule_replies_invalidate_only_their_consumers() {
    use crate::pane::{Changes, Pane};
    let (cmd_tx, _sent) = tokio::sync::mpsc::unbounded_channel();
    let (events, event_rx) = crossbeam_channel::unbounded();
    let mut state = AppState::new(
        "ws://127.0.0.1:49328/ws".into(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::detect(),
        Some(DaemonClientHandle { cmd_tx, event_rx }),
        AppConfig::default(),
    );
    state.explorer.preview_request = Some("current".into());
    let ctx = egui::Context::default();
    let mut check = |event, panes: &[Pane]| {
        state.changes = Changes::default();
        events.send(event).unwrap();
        state.drain_daemon_events(&ctx);
        let mut expected = Changes::default();
        for pane in panes {
            expected.pane(*pane);
        }
        assert_eq!(state.changes, expected);
    };
    let file = |id: &str| DaemonEvent::FileContentLoaded {
        request_id: Some(id.into()), cwd: "/project".into(), path: "file".into(),
        content: id.into(), error: None,
    };
    check(file("obsolete"), &[]);
    check(file("current"), &[Pane::Explorer]);
    check(DaemonEvent::ExplorerPrefetched { id: 123, result: None }, &[Pane::Explorer]);
    check(DaemonEvent::SchedulesListed(Vec::new()), &[Pane::Sidebar, Pane::Composer]);
    check(DaemonEvent::UploadedImageLoaded {
        path: "img".into(), bytes: None, error: Some("missing".into()),
    }, &[Pane::Conversation, Pane::Explorer]);
    assert_eq!(state.explorer.preview_content, "current");
}

#[test]
fn what_no_panel_shows_changes_none() {
    let (cmd_tx, _sent) = tokio::sync::mpsc::unbounded_channel();
    let (events, event_rx) = crossbeam_channel::unbounded();
    let mut state = AppState::new(
        "ws://127.0.0.1:6767/ws".into(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::detect(),
        Some(DaemonClientHandle { cmd_tx, event_rx }),
        AppConfig::default(),
    );
    let frame = crate::protocol::TerminalFrame::Output(b"text".to_vec());
    for event in [
        DaemonEvent::HistoryRead { agent_id: "a".into(), read: None },
        DaemonEvent::TerminalFrame { generation: 0, frame },
    ] {
        events.send(event).unwrap();
        state.drain_daemon_events(&egui::Context::default());
        assert_eq!(state.changes, crate::pane::Changes::default());
    }
}

#[test]
fn a_loaded_history_concerns_only_what_shows_it() {
    use crate::pane::{Changes, Pane};
    let (cmd_tx, _sent) = tokio::sync::mpsc::unbounded_channel();
    let (events, event_rx) = crossbeam_channel::unbounded();
    let mut state = AppState::new(
        "ws://127.0.0.1:6767/ws".into(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::detect(),
        Some(DaemonClientHandle { cmd_tx, event_rx }),
        AppConfig::default(),
    );
    let ctx = egui::Context::default();
    for id in ["shown", "other"] {
        let agent = AgentSnapshot { id: id.into(), status: "idle".into(), ..Default::default() };
        events.send(DaemonEvent::AgentUpsert(agent, None)).unwrap();
    }
    state.drain_daemon_events(&ctx);
    state.select_agent("shown".into());
    for (id, panes) in [("shown", &[Pane::Composer, Pane::Explorer, Pane::Tabs][..]), ("other", &[])] {
        for event in [
            DaemonEvent::TimelineLoaded { prepared: None, agent_id: id.into(), page: TimelinePage::default() },
            DaemonEvent::TimelineFailed { agent_id: id.into(), reason: "a test".into() },
        ] {
            state.changes = Changes::default();
            events.send(event).unwrap();
            state.drain_daemon_events(&ctx);
            let mut expected = Changes::default();
            expected.rows(id, 0);
            panes.iter().for_each(|pane| expected.pane(*pane));
            assert_eq!(state.changes, expected, "the history of {id}");
        }
    }
}

#[test]
fn daemon_hot_reload_reconnect_preserves_drafts_tabs_and_refreshes_timelines() {
    let ctx = egui::Context::default();
    let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, event_rx) = crossbeam_channel::unbounded();
    let mut state = AppState::new(
        "ws://127.0.0.1:6767/ws".into(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::TextRendering::default(),
        Some(DaemonClientHandle { cmd_tx, event_rx }),
        AppConfig::default(),
    );
    state.open_tabs = vec!["a1".into(), "a2".into()];
    state.selected_agent_id = Some("a1".into());
    state.composer_text = "unsent active draft".into();
    state.drafts.insert(
        "a2".into(),
        ComposerDraft { text: "unsent background draft".into(), images: Vec::new() },
    );

    // Simulate disconnect during daemon worker hot-reload, then reconnect.
    event_tx
        .send(DaemonEvent::Disconnected { reason: "daemon restarting".into() })
        .unwrap();
    state.drain_daemon_events(&ctx);
    assert_eq!(state.composer_text, "unsent active draft");
    assert_eq!(state.drafts["a2"].text, "unsent background draft");
    assert_eq!(state.open_tabs, vec!["a1", "a2"]);

    let mut info = ServerInfo::default();
    info.server_id = "srv-handover".into();
    info.hostname = "localhost".into();
    info.features.agents_survive_restart = true;
    info.features.terminals_survive_restart = true;
    event_tx.send(DaemonEvent::Connected(info)).unwrap();
    state.drain_daemon_events(&ctx);

    assert_eq!(state.composer_text, "unsent active draft");
    assert_eq!(state.drafts["a2"].text, "unsent background draft");
    assert_eq!(state.open_tabs, vec!["a1", "a2"]);
    let mut fetched_a1 = false;
    let mut subscribed = false;
    while let Ok(cmd) = cmd_rx.try_recv() {
        match cmd {
            UiCommand::FetchTimeline { agent_id, .. } if agent_id == "a1" => fetched_a1 = true,
            UiCommand::SubscribeTimelines { agent_ids }
                if agent_ids.contains(&"a1".to_owned()) && agent_ids.contains(&"a2".to_owned()) =>
            {
                subscribed = true;
            }
            _ => {}
        }
    }
    assert!(subscribed, "reconnect must re-subscribe open tabs");
    assert!(fetched_a1, "reconnect must refresh the selected agent timeline");
}

#[test]
fn failed_host_settings_roll_back_and_report_the_error() {
    let (cmd_tx, mut commands) = tokio::sync::mpsc::unbounded_channel();
    let (events, event_rx) = crossbeam_channel::unbounded();
    let ctx = egui::Context::default();
    let mut state = AppState::new(
        String::new(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::detect(),
        Some(DaemonClientHandle { cmd_tx, event_rx }),
        AppConfig::default(),
    );
    let saved: crate::protocol::DaemonConfig = serde_json::from_value(serde_json::json!({
        "usage": {"enabled": false}, "enableTerminalAgentHooks": false
    })).unwrap();
    events.send(DaemonEvent::DaemonConfigLoaded(saved.clone())).unwrap();
    state.drain_daemon_events(&ctx);
    let patch = serde_json::json!({"usage": {"enabled": true}, "enableTerminalAgentHooks": true});
    state.daemon_config = Some(serde_json::from_value(patch.clone()).unwrap());
    state.submit_daemon_config_patch(patch.clone());
    assert!(matches!(commands.try_recv(), Ok(UiCommand::SetDaemonConfig(sent)) if sent == patch));
    events.send(DaemonEvent::DaemonConfigSaveFailed { profiles: false, error: "read only".into() }).unwrap();
    state.drain_daemon_events(&ctx);
    assert_eq!(state.daemon_config, Some(saved));
    assert_eq!(state.toast_text().unwrap(), "Settings not saved: Read only");
}

#[test]
fn an_offline_host_stays_offline_while_the_daemon_retries() {
    use crate::protocol::{HostPresence, HostStatus::{self, Connecting, Offline, Online}};
    let (cmd_tx, _commands) = tokio::sync::mpsc::unbounded_channel();
    let (events, event_rx) = crossbeam_channel::unbounded();
    let ctx = egui::Context::default();
    let mut state = AppState::new(
        String::new(), None, ThemeKind::HexuDark, fastframe_text::detect(),
        Some(DaemonClientHandle { cmd_tx, event_rx }), AppConfig::default(),
    );
    let mut info = ServerInfo::default();
    info.features.connected_hosts = true;
    state.connection = crate::state::ConnectionState::Connected(info);
    let mut report = |statuses: &[HostStatus]| {
        let host = |status: &HostStatus| HostPresence { server_id: Some("laptop".into()), status: *status };
        events.send(DaemonEvent::HostPresenceUpdated(statuses.iter().map(host).collect())).unwrap();
        state.drain_daemon_events(&ctx);
        state.host_presence.get("laptop").copied()
    };
    for (reported, shown) in [
        (Connecting, Connecting),
        (Offline, Offline),
        (Connecting, Offline),
        (Connecting, Offline),
        (Offline, Offline),
        (Connecting, Offline),
        (Online, Online),
        (Connecting, Connecting),
        (Offline, Offline),
    ] {
        assert_eq!(report(&[reported]), Some(shown), "{reported:?}");
    }
    assert_eq!(report(&[Offline, Connecting]), Some(Offline), "one of two registrations retries");
    assert_eq!(report(&[Offline, Online]), Some(Online));
    assert_eq!(report(&[]), None);
}
