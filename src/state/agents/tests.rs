use super::{CONTROL_REQUEST_TIMEOUT, note_quota_stop};
use crate::client::{ArchiveTarget, DaemonClientHandle, DaemonEvent, TimelinePage, UiCommand};
use crate::config::AppConfig;
use crate::display::parse_iso_secs;
use crate::protocol::{
    AgentSnapshot, AgentStatus, ProviderSubagentDescriptor, ServerInfo, TimelineEntryPayload,
    TimelineItem, WorkspaceDescriptor,
};
use crate::state::test_support::item;
use crate::state::{ActiveView, AgentEntry, AgentTimeline, AppState, ConnectionState};
use crate::theme::ThemeKind;
use serde_json::json;
use crate::time::Instant;

#[test]
fn quota_errors_set_status_across_providers() {
    for (provider, error) in [
        ("claude", json!({"type": "assistant_message", "text": "You've hit your 5-hour limit · resets 1am (Asia/Singapore)"})),
        ("codex", json!({"type": "assistant_message", "text": "[System Error] You've hit your 5-hour limit · resets 1am (Asia/Singapore)\n\ncode: rate_limit"})),
        ("opencode", json!({"type": "error", "message": "HTTP 429: RESOURCE_EXHAUSTED"})),
        ("grok", json!({"type": "assistant_message", "text": "[System Error] ACP prompt failed: status code: 429"})),
        ("antigravity", json!({"type": "assistant_message", "text": "[System Error] You have exhausted your capacity on this model."})),
        ("microagent", json!({"type": "assistant_message", "text": "[System Error] rate_limit: slow down"})),
        ("custom-provider", json!({"type": "notification", "level": "error", "message": "Request failed (HTTP/2 429)"})),
    ] {
        let mut agent: AgentSnapshot = serde_json::from_value(json!({
            "provider": provider, "status": "idle", "requiresAttention": true,
        })).unwrap();
        let timestamp = "2026-12-28T00:01:00Z";
        let discussion = item(json!({
            "type": "assistant_message", "text": "We should handle rate_limit errors here.",
        }));
        assert!(!note_quota_stop(&mut agent, &discussion, timestamp));
        assert!(note_quota_stop(&mut agent, &item(error), timestamp));
        assert_eq!(agent.agent_status(), AgentStatus::RateLimited);
    }
}

#[test]
fn closed_rate_limited_agents_keep_workspace_rate_limited_instead_of_unread_or_failed() {
    let mut state = AppState::new(
        String::new(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::detect(),
        None,
        AppConfig::default(),
    );
    for (ws_id, status) in [("ws-serpio", "done"), ("ws-failed", "failed"), ("ws-mixed", "failed")] {
        let ws: WorkspaceDescriptor = serde_json::from_value(json!({
            "workspaceId": ws_id,
            "name": ws_id,
            "status": status,
        }))
        .unwrap();
        state.workspaces.insert(ws_id.into(), ws);
    }
    for raw in [
        json!({
            "id": "serpio-parent",
            "workspaceId": "ws-serpio",
            "status": "closed",
            "requiresAttention": false,
            "lastError": "You've hit your 5-hour limit · resets 1am (Asia/Singapore)",
        }),
        json!({
            "id": "serpio-child",
            "workspaceId": "ws-serpio",
            "status": "closed",
            "requiresAttention": true,
            "attentionReason": "error",
            "labels": { "paseo.parent-agent-id": "serpio-parent" },
            "lastError": "You’ve hit your usage limit. Visit https://chatgpt.com/settings/usage",
        }),
        json!({
            "id": "quota-only",
            "workspaceId": "ws-failed",
            "status": "closed",
            "requiresAttention": true,
            "attentionReason": "error",
            "lastError": "You've hit your 5-hour limit · resets 1am (Asia/Singapore)",
        }),
        json!({
            "id": "mixed-quota",
            "workspaceId": "ws-mixed",
            "status": "closed",
            "requiresAttention": true,
            "attentionReason": "error",
            "lastError": "You've hit your 5-hour limit · resets 1am (Asia/Singapore)",
        }),
        json!({
            "id": "mixed-real-err",
            "workspaceId": "ws-mixed",
            "status": "closed",
            "requiresAttention": true,
            "attentionReason": "error",
            "lastError": "Internal error",
        }),
    ] {
        let snap: AgentSnapshot = serde_json::from_value(raw).unwrap();
        let id = snap.id.clone();
        state.agents.insert(id, AgentEntry::from_snapshot(snap, None));
    }
    state.rebuild_sorted_agents();
    state.rebuild_sorted_workspaces();

    assert_eq!(state.agent_status("serpio-parent"), AgentStatus::RateLimited);
    assert_eq!(state.agent_status("serpio-child"), AgentStatus::RateLimited);
    assert_eq!(state.workspace_status("ws-serpio"), AgentStatus::RateLimited);
    assert_eq!(state.workspace_status("ws-failed"), AgentStatus::RateLimited);
    assert_eq!(state.workspace_status("ws-mixed"), AgentStatus::Failed);
}

#[test]
fn failed_provider_subagents_probe_tail_and_mark_quota_stops_as_rate_limited() {
    let (cmd_tx, mut sent) = tokio::sync::mpsc::unbounded_channel();
    let (events, event_rx) = crossbeam_channel::unbounded();
    let mut state = AppState::new(
        String::new(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::detect(),
        Some(crate::client::DaemonClientHandle { cmd_tx, event_rx }),
        AppConfig::default(),
    );
    let parent: AgentSnapshot = serde_json::from_value(json!({
        "id": "parent",
        "provider": "claude",
        "status": "closed",
        "cwd": "/repo",
    }))
    .unwrap();
    state.agents.insert("parent".into(), AgentEntry::from_snapshot(parent, None));
    state.rebuild_sorted_agents();

    let mk_sub = |id: &str, status: &str| ProviderSubagentDescriptor {
        id: id.into(),
        parent_agent_id: "parent".into(),
        provider: "claude".into(),
        status: status.into(),
        updated_at: "2026-12-28T10:37:39Z".into(),
        ..ProviderSubagentDescriptor::default()
    };

    // Listing for an unopened agent (e.g. cleanup scan) must not send timeline probes yet.
    events
        .send(DaemonEvent::ProviderSubagentsListed {
            parent_agent_id: "parent".into(),
            subagents: vec![
                mk_sub("sub-done", "completed"),
                mk_sub("sub-quota", "failed"),
                mk_sub("sub-crash", "failed"),
            ],
            error: None,
        })
        .unwrap();
    state.drain_daemon_events(&egui::Context::default());
    assert!(sent.try_recv().is_err(), "unopened agent should not probe failed subagents");

    // Selecting the agent probes only failed provider subagents.
    state.select_agent("parent".into());
    let mut probed: Vec<(String, u32)> = std::iter::from_fn(|| sent.try_recv().ok())
        .filter_map(|cmd| match cmd {
            UiCommand::FetchProviderSubagentTimeline { subagent_id, limit, .. } => {
                Some((subagent_id, limit))
            }
            _ => None,
        })
        .collect();
    probed.sort();
    assert_eq!(
        probed,
        vec![("sub-crash".to_owned(), 8), ("sub-quota".to_owned(), 8)]
    );

    let page = |text: &str| TimelinePage {
        entries: vec![TimelineEntryPayload {
            provider: "claude".into(),
            item: item(json!({ "type": "assistant_message", "text": text })),
            turn_id: None,
            timestamp: "2026-12-28T10:37:39Z".into(),
            seq_start: 1,
            seq_end: 1,
            turn_metrics: Vec::new(),
        }],
        is_older: false,
        start: None,
        end: None,
        has_older: false,
    };
    // Daemon sends descriptor upsert alongside timeline response.
    events
        .send(DaemonEvent::ProviderSubagentUpsert(mk_sub("sub-quota", "failed")))
        .unwrap();
    events
        .send(DaemonEvent::ProviderSubagentTimelineLoaded {
            parent_agent_id: "parent".into(),
            subagent_id: "sub-quota".into(),
            page: page("You've hit your weekly limit · resets Jan 3, 2027, 7am (Asia/Singapore)"),
        })
        .unwrap();
    events
        .send(DaemonEvent::ProviderSubagentTimelineLoaded {
            parent_agent_id: "parent".into(),
            subagent_id: "sub-crash".into(),
            page: page("Process exited with code 1"),
        })
        .unwrap();
    state.drain_daemon_events(&egui::Context::default());

    let status_of = |state: &AppState, id: &str| {
        state
            .provider_subagents_of("parent")
            .iter()
            .find(|d| d.id == id)
            .unwrap()
            .agent_status()
    };
    assert_eq!(status_of(&state, "sub-done"), AgentStatus::Idle);
    assert_eq!(status_of(&state, "sub-quota"), AgentStatus::RateLimited);
    assert_eq!(status_of(&state, "sub-crash"), AgentStatus::Failed);

    // Subsequent descriptor upsert preserves rate_limited without re-probing.
    events
        .send(DaemonEvent::ProviderSubagentUpsert(mk_sub("sub-quota", "failed")))
        .unwrap();
    state.drain_daemon_events(&egui::Context::default());
    assert_eq!(status_of(&state, "sub-quota"), AgentStatus::RateLimited);
    assert!(sent.try_recv().is_err(), "already-checked updated_at should not re-probe");

    // Opening the probed subagent still fetches its full timeline (limit 100).
    state.open_provider_subagent("parent".into(), "sub-quota".into());
    let fetched = std::iter::from_fn(|| sent.try_recv().ok()).find_map(|cmd| match cmd {
        UiCommand::FetchProviderSubagentTimeline { subagent_id, limit, .. } => {
            Some((subagent_id, limit))
        }
        _ => None,
    });
    assert_eq!(fetched, Some(("sub-quota".to_owned(), 100)));
}

#[test]
fn archiving_from_another_page_stays_on_it() {
    use crate::plugin_aot::PluginEffect;
    let url = "ws://127.0.0.1:6767/ws".to_owned();
    let text = fastframe_text::detect();
    let mut state = AppState::new(url, None, ThemeKind::HexuDark, text, None, AppConfig::default());
    for id in ["w1", "w2", "w3"] {
        let ws = serde_json::from_value(json!({ "id": id, "name": id, "projectId": "p" })).expect("workspace");
        state.workspaces.insert(id.into(), ws);
    }
    state.rebuild_sorted_workspaces();
    let archive = |id: &str| PluginEffect::ArchiveWorkspace { workspace_id: id.into() };
    state.select_workspace("w1".into());
    state.active_view = ActiveView::AotPlugin;
    state.apply_aot_effects("p", vec![archive("w1"), archive("w2")], &egui::Context::default());
    assert_eq!(state.selected_workspace_id.as_deref(), Some("w3"));
    assert_eq!(state.active_view, ActiveView::AotPlugin);
    assert_eq!(state.toast_text().as_deref(), Some("2 workspaces archived"));
    assert_eq!(state.toast_undo, None);
}

#[test]
fn agent_status_reflects_running_provider_internal_subagents() {
    let mut state = AppState::new(
        "ws://127.0.0.1:1/ws".into(),
        None,
        crate::theme::ThemeKind::HexuDark,
        fastframe_text::detect(),
        None,
        crate::config::AppConfig::default(),
    );
    let snap = AgentSnapshot {
        id: "parent-1".into(),
        provider: "antigravity".into(),
        status: "idle".into(),
        ..Default::default()
    };
    state.agents.insert("parent-1".into(), AgentEntry::from_snapshot(snap, None));
    assert_eq!(state.agent_status("parent-1"), AgentStatus::Idle);

    state.provider_subagents.insert(
        "parent-1".into(),
        vec![ProviderSubagentDescriptor {
            id: "child-1".into(),
            parent_agent_id: "parent-1".into(),
            provider: "antigravity".into(),
            title: Some("research".into()),
            status: "running".into(),
            ..Default::default()
        }],
    );
    assert_eq!(state.agent_status("parent-1"), AgentStatus::Running);

    state.provider_subagents.get_mut("parent-1").unwrap()[0].status = "completed".into();
    assert_eq!(state.agent_status("parent-1"), AgentStatus::Idle);
}

#[test]
fn detaching_focuses_a_standalone_workspace_tab() {
    let (cmd_tx, mut sent) = tokio::sync::mpsc::unbounded_channel();
    let (events, event_rx) = crossbeam_channel::unbounded();
    let mut state = AppState::new(
        "ws://127.0.0.1:6767/ws".into(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::detect(),
        Some(DaemonClientHandle { cmd_tx, event_rx }),
        AppConfig::default(),
    );
    let info = serde_json::from_value(json!({"features": {"agentDetach": true}})).unwrap();
    state.connection = ConnectionState::Connected(info);
    let snapshot = |id, labels| {
        serde_json::from_value::<AgentSnapshot>(json!({
            "id": id, "cwd": "/w", "status": "running", "workspaceId": "w1", "labels": labels
        }))
        .unwrap()
    };
    for (id, labels) in [
        ("parent", json!({})),
        ("child", json!({"paseo.parent-agent-id": "parent"})),
    ] {
        state.agents.insert(id.into(), AgentEntry::from_snapshot(snapshot(id, labels), None));
    }
    state.rebuild_sorted_agents();
    state.select_agent("parent".into());
    while sent.try_recv().is_ok() {}

    assert!(!state.workspace_tabs().contains(&"child".into()));
    state.detach_subagent("child".into());
    state.detach_subagent("child".into());
    assert!(matches!(sent.try_recv(), Ok(UiCommand::DetachAgent(id)) if id == "child"));
    assert!(sent.try_recv().is_err());
    assert_eq!(state.selected_agent_id.as_deref(), Some("parent"));

    events
        .send(DaemonEvent::AgentUpsert(snapshot("child", json!({})), None))
        .unwrap();
    events
        .send(DaemonEvent::DetachAnswered {
            agent_id: "child".into(),
            result: Ok(()),
        })
        .unwrap();
    state.drain_daemon_events(&egui::Context::default());

    assert_eq!(state.selected_agent_id.as_deref(), Some("child"));
    assert!(state.subagents.of("parent").is_empty());
    state.select_agent("parent".into());
    assert!(state.workspace_tabs().contains(&"child".into()));
}

#[test]
fn a_subagent_keeps_its_tab_where_the_user_put_it() {
    let text = fastframe_text::detect();
    let mut state = AppState::new(String::new(), None, ThemeKind::HexuDark, text, None, AppConfig::default());
    for (id, labels) in [("parent", json!({})), ("child", json!({"paseo.parent-agent-id": "parent"}))] {
        let snapshot = json!({ "id": id, "cwd": "/w", "status": "idle", "workspaceId": "w1", "labels": labels });
        let snapshot = serde_json::from_value(snapshot).expect("snapshot");
        state.agents.insert(id.into(), AgentEntry::from_snapshot(snapshot, None));
    }
    state.rebuild_sorted_agents();
    state.select_agent("child".into());
    state.select_agent("parent".into());
    assert_eq!(state.workspace_tabs(), ["parent"]);

    state.tab_groups.toggle_pin("child");
    assert_eq!(state.workspace_tabs(), ["parent", "child"]);
    state.tab_groups.toggle_pin("child");
    state.tab_groups.create_group(Some("child".into()), None);
    assert_eq!(state.workspace_tabs(), ["parent", "child"]);
    state.close_tab("child");
    assert_eq!(state.workspace_tabs(), ["parent"]);
}

#[test]
fn archiving_a_subagent_leaves_the_closed_tab_of_its_parent_closed() {
    for closed in [false, true] {
        let text = fastframe_text::detect();
        let mut state = AppState::new(String::new(), None, ThemeKind::HexuDark, text, None, AppConfig::default());
        for (id, labels) in [("parent", json!({})), ("child", json!({"paseo.parent-agent-id": "parent"}))] {
            let snapshot = json!({ "id": id, "cwd": "/w", "status": "idle", "workspaceId": "w1", "labels": labels });
            let snapshot = serde_json::from_value(snapshot).expect("snapshot");
            state.agents.insert(id.into(), AgentEntry::from_snapshot(snapshot, None));
        }
        state.rebuild_sorted_agents();
        state.select_agent("parent".into());
        state.select_agent("child".into());
        if closed {
            state.close_tab("parent");
        }
        state.remove_archived_agent("child");
        let left: &[&str] = if closed { &[] } else { &["parent"] };
        assert_eq!(state.workspace_tabs(), left);
        assert_eq!(state.selected_agent_id.as_deref(), left.first().copied());
    }
}

#[test]
fn only_finished_subagents_are_archived_together() {
    let (cmd_tx, mut sent) = tokio::sync::mpsc::unbounded_channel();
    let (events, event_rx) = crossbeam_channel::unbounded();
    let mut state = AppState::new(
        "ws://127.0.0.1:6767/ws".into(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::detect(),
        Some(DaemonClientHandle { cmd_tx, event_rx }),
        AppConfig::default(),
    );
    state.connection = ConnectionState::Connected(ServerInfo::default());
    for (id, parent, status, more) in [
        ("main", "", "idle", json!({})),
        ("other", "", "idle", json!({})),
        ("others-own", "other", "idle", json!({})),
        ("idle", "main", "idle", json!({"requiresAttention": true})),
        ("failed", "main", "error", json!({})),
        (
            "closed",
            "main",
            "closed",
            json!({"backgroundWork": {"count": 0}, "waitingOn": 0}),
        ),
        ("running", "main", "running", json!({})),
        ("starting", "main", "initializing", json!({})),
        (
            "asking",
            "main",
            "idle",
            json!({"pendingPermissions": [{"id": "p"}]}),
        ),
        (
            "background",
            "main",
            "idle",
            json!({"backgroundWork": {"count": 1, "runningCount": 0}}),
        ),
        ("waiting", "main", "idle", json!({"waitingOn": 1})),
        ("leading", "main", "idle", json!({})),
        ("led", "leading", "running", json!({})),
        // Started each other.
        ("loop-a", "loop-b", "idle", json!({})),
        ("loop-b", "loop-a", "idle", json!({})),
    ] {
        let mut agent = json!({
            "id": id, "cwd": "/w", "status": status, "workspaceId": "w1",
            "labels": {"paseo.parent-agent-id": parent}
        });
        agent
            .as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        let snapshot = serde_json::from_value(agent).expect("agent");
        state
            .agents
            .insert(id.into(), AgentEntry::from_snapshot(snapshot, None));
    }
    state.rebuild_sorted_agents();
    let of_provider = ["completed", "failed", "canceled", "running"].map(|status| {
        serde_json::from_value(json!({"id": status, "parentAgentId": "main", "status": status}))
            .expect("subagent")
    });
    state
        .provider_subagents
        .insert("main".into(), of_provider.into());
    state.select_agent("main".into());
    while sent.try_recv().is_ok() {}

    assert!(state.has_finished_subagents("main"));
    assert!(state.has_finished_subagents("loop-a"));
    assert!(!state.has_finished_subagents("leading"));
    state.archive_finished_subagents("main");

    let mut archived: Vec<_> = std::iter::from_fn(|| sent.try_recv().ok())
        .filter_map(|command| match command {
            UiCommand::Archive(ArchiveTarget::Agent(agent_id)) => Some(agent_id),
            UiCommand::Archive(ArchiveTarget::ProviderSubagent {
                parent_agent_id,
                subagent_id,
            }) => Some(format!("{parent_agent_id}/{subagent_id}")),
            _ => None,
        })
        .collect();
    archived.sort();
    let expected = [
        "closed",
        "failed",
        "idle",
        "main/canceled",
        "main/completed",
        "main/failed",
    ];
    assert_eq!(archived, expected);
    assert_eq!(state.provider_subagents_of("main").len(), 4);
    assert!(state.agents.contains_key("idle"));
    assert_eq!(
        state.toast_text().as_deref(),
        Some("Archiving 6 subagents"),
    );
    assert!(!state.has_finished_subagents("main"));
    state.archive_finished_subagents("main");
    assert!(sent.try_recv().is_err());

    for id in ["closed", "failed", "idle"] {
        events
            .send(DaemonEvent::ArchiveAnswered {
                target: ArchiveTarget::Agent(id.into()),
                result: Ok(()),
            })
            .unwrap();
    }
    for id in ["canceled", "completed", "failed"] {
        let result = if id == "failed" {
            Err("Permission denied".into())
        } else {
            events
                .send(DaemonEvent::ProviderSubagentRemove {
                    parent_agent_id: "main".into(),
                    subagent_id: id.into(),
                })
                .unwrap();
            Ok(())
        };
        events
            .send(DaemonEvent::ArchiveAnswered {
                target: ArchiveTarget::ProviderSubagent {
                    parent_agent_id: "main".into(),
                    subagent_id: id.into(),
                },
                result,
            })
            .unwrap();
    }
    state.drain_daemon_events(&egui::Context::default());

    let mut left = state.subagents.of("main").to_vec();
    left.sort();
    assert_eq!(
        left,
        [
            "asking",
            "background",
            "leading",
            "running",
            "starting",
            "waiting"
        ]
    );
    let provider_left: Vec<_> = state
        .provider_subagents_of("main")
        .iter()
        .map(|subagent| subagent.id.as_str())
        .collect();
    assert_eq!(provider_left, ["failed", "running"]);
    assert!(state.agents.contains_key("others-own"));
    assert_eq!(state.selected_agent_id.as_deref(), Some("main"));
    assert_eq!(
        state.toast_text().as_deref(),
        Some("5 subagents archived, 1 failed: Permission denied"),
    );
    assert!(state.has_finished_subagents("main"));
    while sent.try_recv().is_ok() {}
    state.archive_finished_subagents("main");
    assert!(matches!(
        sent.try_recv(),
        Ok(UiCommand::Archive(ArchiveTarget::ProviderSubagent { subagent_id, .. }))
            if subagent_id == "failed"
    ));
    assert!(sent.try_recv().is_err());
}

#[test]
fn budget_updates_warn_and_cancel_only_with_opt_in() {
    let (cmd_tx, mut sent) = tokio::sync::mpsc::unbounded_channel();
    let (events, event_rx) = crossbeam_channel::unbounded();
    let config = AppConfig {
        budgets: crate::budgets::BudgetSettings { tokens: 1000, ..Default::default() },
        ..Default::default()
    };
    let mut state = AppState::new(
        "ws://127.0.0.1:6767/ws".into(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::detect(),
        Some(DaemonClientHandle { cmd_tx, event_rx }),
        config,
    );
    state.connection = ConnectionState::Connected(ServerInfo::default());
    let snapshot = AgentSnapshot {
        id: "a".into(),
        title: Some("Budget test".into()),
        status: "running".into(),
        session_metrics: vec![crate::protocol::AgentMetric {
            label: "Total tokens".into(),
            value: "1000".into(),
            tone: None,
        }],
        ..Default::default()
    };
    let ctx = egui::Context::default();
    let cancel_count = |sent: &mut tokio::sync::mpsc::UnboundedReceiver<UiCommand>| {
        std::iter::from_fn(|| sent.try_recv().ok())
            .filter(|cmd| matches!(cmd, UiCommand::CancelAgent { agent_id } if agent_id == "a"))
            .count()
    };
    events.send(DaemonEvent::AgentUpsert(snapshot.clone(), None)).unwrap();
    state.drain_daemon_events(&ctx);
    assert_eq!(
        state.toast_text().as_deref(),
        Some("Token budget reached for “Budget test”")
    );
    assert_eq!(cancel_count(&mut sent), 0);

    state.config.budgets.stop_running = true;
    state.refresh_agent_budgets();
    assert_eq!(cancel_count(&mut sent), 1);

    events.send(DaemonEvent::AgentUpsert(snapshot, None)).unwrap();
    state.drain_daemon_events(&ctx);
    assert_eq!(cancel_count(&mut sent), 0);
}

#[test]
fn agent_quiet_secs_reports_silence_only_for_running_agents() {
    let mut state = AppState::new(
        "http://127.0.0.1:6767".into(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::TextRendering::default(),
        None,
        AppConfig::default(),
    );
    let mut snap = AgentSnapshot {
        id: "a1".into(),
        provider: "antigravity".into(),
        status: "running".into(),
        updated_at: Some("2026-12-29T10:00:00Z".into()),
        ..Default::default()
    };
    let t0 = parse_iso_secs("2026-12-29T10:00:00Z").unwrap();
    state.agents.insert("a1".into(), AgentEntry::from_snapshot(snap.clone(), None));

    // 5 minutes silent with no newer timeline events -> 300s.
    assert_eq!(state.agent_quiet_secs("a1", t0 + 300), Some(300));

    // Newer timeline chunk resets silence to 60s.
    let mut tl = AgentTimeline::new("a1");
    tl.push_item(
        TimelineItem::AssistantMessage { text: "working".into(), message_id: None },
        "2026-12-29T10:04:00Z",
        Some(1),
    );
    state.timelines.insert("a1".into(), tl);
    assert_eq!(state.agent_quiet_secs("a1", t0 + 300), Some(60));

    // Idle agent -> None.
    snap.status = "idle".into();
    state.agents.insert("a1".into(), AgentEntry::from_snapshot(snap, None));
    assert_eq!(state.agent_quiet_secs("a1", t0 + 300), None);
}

#[test]
fn control_requests_revert_optimistic_state_on_error_and_timeout_without_clobbering_newer_pick() {
    let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (_event_tx, event_rx) = crossbeam_channel::unbounded();
    let mut state = AppState::new(
        "http://127.0.0.1:6767".into(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::TextRendering::default(),
        Some(DaemonClientHandle { cmd_tx, event_rx }),
        AppConfig::default(),
    );
    let snap = AgentSnapshot {
        id: "a1".into(),
        provider: "antigravity".into(),
        status: "idle".into(),
        model: Some("model-a".into()),
        current_mode_id: Some("default".into()),
        thinking_option_id: Some("medium".into()),
        effective_thinking_option_id: Some("medium".into()),
        ..Default::default()
    };
    state.agents.insert("a1".into(), AgentEntry::from_snapshot(snap, None));

    // 1. Rejection reverts optimistic model change and shows error toast.
    state.request_set_model("a1", Some("model-b".into()));
    assert_eq!(state.agents["a1"].snapshot.model.as_deref(), Some("model-b"));
    let req_id = match cmd_rx.try_recv().unwrap() {
        UiCommand::SetModel { request_id, .. } => request_id,
        other => panic!("expected SetModel, got {other:?}"),
    };
    state.finish_control_request(&req_id, Some("session/load timed out".into()), None);
    assert_eq!(state.agents["a1"].snapshot.model.as_deref(), Some("model-a"));
    assert!(
        state.toast_text().is_some_and(|msg| msg.contains("Could not change model")),
        "expected failure toast, got {:?}",
        state.toast
    );

    // 2. Client-side timeout reverts optimistic mode change.
    state.request_set_mode("a1", "plan".into());
    assert_eq!(state.agents["a1"].snapshot.current_mode_id.as_deref(), Some("plan"));
    let _ = cmd_rx.try_recv().unwrap();
    assert!(state.expire_timed_out_control_requests(Instant::now() + CONTROL_REQUEST_TIMEOUT).is_none());
    assert_eq!(state.agents["a1"].snapshot.current_mode_id.as_deref(), Some("default"));
    assert!(
        state.toast_text().is_some_and(|msg| msg.contains("aemon did not respond in time")),
        "expected timeout toast, got {:?}",
        state.toast
    );

    // 3. A late failure for an older selection must NOT overwrite a newer user selection.
    state.request_set_model("a1", Some("model-b".into()));
    let first_req = match cmd_rx.try_recv().unwrap() {
        UiCommand::SetModel { request_id, .. } => request_id,
        other => panic!("expected SetModel, got {other:?}"),
    };
    state.request_set_model("a1", Some("model-c".into()));
    let _second_req = cmd_rx.try_recv().unwrap();
    state.finish_control_request(&first_req, Some("stale timeout".into()), None);
    assert_eq!(state.agents["a1"].snapshot.model.as_deref(), Some("model-c"));
}

#[test]
fn foreground_wait_detects_running_shell_and_tool_calls_and_tracks_warning() {
    use crate::protocol::ToolCallDetail;
    use crate::state::{FOREGROUND_WAIT_WARNING_SECS, ForegroundWaitTarget};

    let mut state = AppState::new(
        "http://127.0.0.1:6767".into(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::TextRendering::default(),
        None,
        AppConfig::default(),
    );
    let mut snap = AgentSnapshot {
        id: "a1".into(),
        provider: "claude".into(),
        cwd: "/repo".into(),
        status: "running".into(),
        updated_at: Some("2026-12-30T10:00:00Z".into()),
        ..Default::default()
    };
    let t0 = parse_iso_secs("2026-12-30T10:00:00Z").unwrap();
    state
        .agents
        .insert("a1".into(), AgentEntry::from_snapshot(snap.clone(), None));

    // Stale running tool call from an earlier turn must be ignored once a new UserMessage starts.
    let mut tl = AgentTimeline::new("a1");
    tl.push_item(
        TimelineItem::ToolCall {
            call_id: "old-call".into(),
            name: "Bash".into(),
            mcp: None,
            status: "running".into(),
            error: None,
            detail: Some(ToolCallDetail {
                kind: "shell".into(),
                command: Some("sleep 999".into()),
                ..Default::default()
            }),
            metadata: None,
        },
        "2026-12-30T09:50:00Z",
        Some(1),
    );
    tl.push_item(
        TimelineItem::UserMessage {
            text: "run tests".into(),
            message_id: None,
            client_message_id: None,
            images: Vec::new(),
        },
        "2026-12-30T09:59:55Z",
        Some(2),
    );
    state.timelines.insert("a1".into(), tl);
    assert!(
        state.foreground_wait_for("a1", t0 + 10).is_none(),
        "abandoned running tool from prior turn must not trigger foreground wait"
    );

    // Active shell tool call in current turn strips `cd /repo && ` and tracks elapsed + warning.
    state.timelines.get_mut("a1").unwrap().push_item(
        TimelineItem::ToolCall {
            call_id: "call-1".into(),
            name: "Bash".into(),
            mcp: None,
            status: "running".into(),
            error: None,
            detail: Some(ToolCallDetail {
                kind: "shell".into(),
                command: Some("cd /repo && cargo test --locked".into()),
                ..Default::default()
            }),
            metadata: None,
        },
        "2026-12-30T10:00:00Z",
        Some(3),
    );
    let row_id = state.timelines["a1"].rows.last().unwrap().id;

    let early = state
        .foreground_wait_for("a1", t0 + FOREGROUND_WAIT_WARNING_SECS - 1)
        .expect("should detect running shell call");
    assert!(early.is_command);
    assert_eq!(early.short_summary, "cargo test --locked");
    assert_eq!(early.elapsed_secs, FOREGROUND_WAIT_WARNING_SECS - 1);
    assert_eq!(early.quiet_secs, FOREGROUND_WAIT_WARNING_SECS - 1);
    assert!(!early.warning);
    assert_eq!(early.target, ForegroundWaitTarget::TimelineRow(row_id));

    let warned = state
        .foreground_wait_for("a1", t0 + 42)
        .expect("should still detect running shell call");
    assert_eq!(warned.elapsed_secs, 42);
    assert_eq!(warned.quiet_secs, 42);
    assert!(warned.warning);

    // New streaming output resets quiet_secs (clearing warning) while preserving elapsed_secs.
    state.timelines.get_mut("a1").unwrap().push_item(
        TimelineItem::ToolCall {
            call_id: "call-1".into(),
            name: "Bash".into(),
            mcp: None,
            status: "running".into(),
            error: None,
            detail: Some(ToolCallDetail {
                kind: "shell".into(),
                command: Some("cd /repo && cargo test --locked".into()),
                output: Some("running 12 tests...".into()),
                ..Default::default()
            }),
            metadata: None,
        },
        "2026-12-30T10:00:35Z",
        Some(4),
    );
    let refreshed = state
        .foreground_wait_for("a1", t0 + 42)
        .expect("should detect running shell call after streaming update");
    assert_eq!(refreshed.elapsed_secs, 42);
    assert_eq!(refreshed.quiet_secs, 7);
    assert!(!refreshed.warning);

    // Completing the tool call hides foreground wait.
    state.timelines.get_mut("a1").unwrap().push_item(
        TimelineItem::ToolCall {
            call_id: "call-1".into(),
            name: "Bash".into(),
            mcp: None,
            status: "completed".into(),
            error: None,
            detail: Some(ToolCallDetail {
                kind: "shell".into(),
                command: Some("cd /repo && cargo test --locked".into()),
                output: Some("ok".into()),
                ..Default::default()
            }),
            metadata: None,
        },
        "2026-12-30T10:00:45Z",
        Some(5),
    );
    assert!(state.foreground_wait_for("a1", t0 + 46).is_none());

    // Non-shell running tool call falls back to the tool name.
    state.timelines.get_mut("a1").unwrap().push_item(
        TimelineItem::ToolCall {
            call_id: "call-2".into(),
            name: "WebFetch".into(),
            mcp: None,
            status: "running".into(),
            error: None,
            detail: Some(ToolCallDetail {
                kind: "fetch".into(),
                url: Some("https://example.com/docs".into()),
                ..Default::default()
            }),
            metadata: None,
        },
        "2026-12-30T10:01:00Z",
        Some(6),
    );
    let non_shell = state
        .foreground_wait_for("a1", t0 + 78)
        .expect("should detect non-shell running tool");
    assert!(!non_shell.is_command);
    assert_eq!(non_shell.tool_name, "Fetch");
    assert_eq!(non_shell.elapsed_secs, 18);
    assert!(!non_shell.warning);

    // Agent waiting on permission or idle returns None.
    snap.pending_permissions = Some(vec![
        serde_json::from_value(serde_json::json!({ "id": "p1", "kind": "tool", "name": "Bash" }))
            .unwrap(),
    ]);
    state
        .agents
        .insert("a1".into(), AgentEntry::from_snapshot(snap.clone(), None));
    assert!(state.foreground_wait_for("a1", t0 + 90).is_none());

    snap.pending_permissions = None;
    snap.status = "idle".into();
    state
        .agents
        .insert("a1".into(), AgentEntry::from_snapshot(snap, None));
    assert!(state.foreground_wait_for("a1", t0 + 90).is_none());
}

#[test]
fn foreground_wait_falls_back_to_process_telemetry_and_jump_expands_row() {
    use crate::processes::{Owner, ProcessInfo};
    use crate::state::ForegroundWaitTarget;

    let mut state = AppState::new(
        "http://127.0.0.1:6767".into(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::TextRendering::default(),
        None,
        AppConfig::default(),
    );
    let t0 = parse_iso_secs("2026-12-30T10:00:00Z").unwrap();
    let mut snap = AgentSnapshot {
        id: "a1".into(),
        provider: "claude".into(),
        cwd: "/repo".into(),
        status: "running".into(),
        updated_at: Some("2026-12-30T10:00:00Z".into()),
        ..Default::default()
    };
    state
        .agents
        .insert("a1".into(), AgentEntry::from_snapshot(snap.clone(), None));

    let make_proc = |pid: u32, parent: u32, started_at: i64, name: &str, args: &str, owner: Owner| {
        ProcessInfo {
            live_cwd: None,
            pid,
            parent,
            started: 0,
            started_at,
            name: name.into(),
            args: args.into(),
            owner,
            cpu: 0.0,
            memory: 0,
            disk: crate::processes::DiskUse::default(),
            net: crate::processes::NetUse::default(),
            gpu: 0.0,
            vram: 0,
            listening_ports: Vec::new(),
            active_connections: Vec::new(),
            open_scratch_paths: Vec::new(),
            threads: 0,
            open_fds: 0,
        }
    };
    state.processes.snapshot.processes = vec![
        make_proc(10, 1, t0 - 60, "paseo", "", Owner::Hexu),
        make_proc(
            20,
            10,
            t0 - 30,
            "claude",
            "",
            Owner::Agent { id: "a1".into(), cwd: None, workspace: None },
        ),
        make_proc(
            21,
            20,
            t0,
            "cargo",
            "build --release",
            Owner::Agent { id: "a1".into(), cwd: None, workspace: None },
        ),
    ];

    let wait = state
        .foreground_wait_for("a1", t0 + 35)
        .expect("should fall back to live child process telemetry");
    assert!(wait.is_command);
    assert_eq!(wait.short_summary, "cargo build --release");
    assert_eq!(wait.elapsed_secs, 35);
    assert!(wait.warning);
    assert_eq!(wait.target, ForegroundWaitTarget::Process { pid: 21 });

    // Background tasks suppress process-only fallback so background work is not mislabeled.
    snap.background_work = Some(crate::protocol::BackgroundWorkSummary {
        count: 1,
        running_count: Some(1),
    });
    state
        .agents
        .insert("a1".into(), AgentEntry::from_snapshot(snap, None));
    assert!(state.foreground_wait_for("a1", t0 + 35).is_none());

    // jump_to_timeline_row expands the target row, clears stick_to_bottom, and queues jump.
    let mut tl = AgentTimeline::new("a1");
    tl.stick_to_bottom = true;
    tl.push_item(
        TimelineItem::ToolCall {
            call_id: "call-jump".into(),
            name: "Bash".into(),
            mcp: None,
            status: "running".into(),
            error: None,
            detail: None,
            metadata: None,
        },
        "2026-12-30T10:00:00Z",
        Some(1),
    );
    let row_id = tl.rows[0].id;
    state.timelines.insert("a1".into(), tl);
    state.jump_to_timeline_row("a1", row_id);
    assert_eq!(state.pending_timeline_jump, Some(("a1".into(), row_id)));
    assert!(!state.timelines["a1"].stick_to_bottom);
    assert!(matches!(
        state.timelines["a1"].rows[0].kind,
        crate::state::TimelineRowKind::ToolCall { expanded: true, .. }
    ));
}

#[test]
fn timeline_stream_tool_call_invalidates_composer_pane() {
    let ctx = egui::Context::default();
    let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, event_rx) = crossbeam_channel::unbounded();
    let mut state = AppState::new(
        "http://127.0.0.1:6767".into(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::TextRendering::default(),
        Some(DaemonClientHandle { cmd_tx, event_rx }),
        AppConfig::default(),
    );
    state.selected_agent_id = Some("a1".into());
    let mut tl = AgentTimeline::new("a1");
    tl.loaded = true;
    state.timelines.insert("a1".into(), tl);
    let _ = std::mem::take(&mut state.changes);

    event_tx
        .send(DaemonEvent::TimelineStreamItem {
            agent_id: "a1".into(),
            live: crate::client::LiveItem {
                item: TimelineItem::ToolCall {
                    call_id: "c1".into(),
                    name: "Bash".into(),
                    mcp: None,
                    status: "running".into(),
                    error: None,
                    detail: None,
                    metadata: None,
                },
                timestamp: "2026-12-30T10:00:00Z".into(),
                at: None,
                turn_id: None,
                turn_metrics: Vec::new(),
            },
        })
        .unwrap();
    state.drain_daemon_events(&ctx);
    let mut expected = crate::pane::Changes::default();
    expected.rows("a1", 0);
    expected.pane(crate::pane::Pane::Composer);
    expected.pane(crate::pane::Pane::Explorer);
    assert_eq!(
        state.changes, expected,
        "live tool call stream item for selected agent must invalidate Pane::Composer and Pane::Explorer"
    );
}

#[test]
fn request_set_option_works_for_modern_and_legacy_daemons_across_harnesses() {
    let ctx = egui::Context::default();
    let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, event_rx) = crossbeam_channel::unbounded();
    let mut state = AppState::new(
        "http://127.0.0.1:6767".into(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::TextRendering::default(),
        Some(DaemonClientHandle { cmd_tx, event_rx }),
        AppConfig::default(),
    );
    let mut info = ServerInfo::default();
    info.features.provider_option_controls = true;
    info.features.agent_config_apply = true;
    state.connection = ConnectionState::Connected(info);

    // 1. Modern daemon: Codex service_tier select uses agent.config.apply, reverts on failure, refreshes on success.
    let mut codex_snap: AgentSnapshot = serde_json::from_value(json!({
        "id": "a-codex",
        "provider": "codex",
        "cwd": "/repo",
        "model": "gpt-6.2-sol",
        "status": "idle",
        "controls": [{
            "type": "select",
            "key": "service_tier",
            "label": "Speed",
            "defaultValue": "default",
            "choices": [
                { "value": "default", "label": "Standard" },
                { "value": "fast", "label": "Fast" },
                { "value": "ultrafast", "label": "Ultrafast" }
            ]
        }],
        "options": { "service_tier": "default" }
    }))
    .unwrap();
    codex_snap.normalize_option_controls();
    state
        .agents
        .insert("a-codex".into(), AgentEntry::from_snapshot(codex_snap, None));

    state.request_set_option("a-codex", "service_tier".into(), "Speed".into(), json!("fast"));
    assert_eq!(
        state.agents["a-codex"].snapshot.options.as_ref().and_then(|o| o.get("service_tier")),
        Some(&json!("fast"))
    );
    let req_id = match cmd_rx.try_recv().unwrap() {
        UiCommand::SetOption {
            request_id,
            agent_id,
            key,
            value,
            expected_provider,
            use_config_apply,
        } => {
            assert_eq!(agent_id, "a-codex");
            assert_eq!(key, "service_tier");
            assert_eq!(value, json!("fast"));
            assert_eq!(expected_provider.as_deref(), Some("codex"));
            assert!(use_config_apply);
            request_id
        }
        other => panic!("expected SetOption, got {other:?}"),
    };

    event_tx
        .send(DaemonEvent::AgentControlAnswered {
            request_id: req_id,
            error: Some("tier unavailable".into()),
            notice: None,
        })
        .unwrap();
    state.drain_daemon_events(&ctx);
    assert_eq!(
        state.agents["a-codex"].snapshot.options.as_ref().and_then(|o| o.get("service_tier")),
        Some(&json!("default"))
    );
    assert!(state.toast_text().is_some_and(|msg| msg.contains("Tier unavailable")));

    state.request_set_option("a-codex", "service_tier".into(), "Speed".into(), json!("ultrafast"));
    let req_id2 = match cmd_rx.try_recv().unwrap() {
        UiCommand::SetOption { request_id, value, .. } => {
            assert_eq!(value, json!("ultrafast"));
            request_id
        }
        other => panic!("expected SetOption, got {other:?}"),
    };
    event_tx
        .send(DaemonEvent::AgentControlAnswered {
            request_id: req_id2,
            error: None,
            notice: None,
        })
        .unwrap();
    state.drain_daemon_events(&ctx);
    assert!(matches!(
        cmd_rx.try_recv().unwrap(),
        UiCommand::FetchAgent { ref agent_id } if agent_id == "a-codex"
    ));

    // 2. Legacy daemon (without providerOptionControls): Claude fast_mode toggle uses set_agent_feature_request.
    state.connection = ConnectionState::Connected(ServerInfo::default());
    let mut claude_snap: AgentSnapshot = serde_json::from_value(json!({
        "id": "a-claude",
        "provider": "claude",
        "cwd": "/repo",
        "model": "claude-opus-5-5",
        "status": "idle",
        "features": [{
            "type": "toggle",
            "id": "fast_mode",
            "label": "Fast",
            "icon": "zap",
            "value": false
        }]
    }))
    .unwrap();
    claude_snap.normalize_option_controls();
    state
        .agents
        .insert("a-claude".into(), AgentEntry::from_snapshot(claude_snap, None));

    state.request_set_option("a-claude", "fast_mode".into(), "Fast".into(), json!(true));
    assert_eq!(
        state.agents["a-claude"].snapshot.options.as_ref().and_then(|o| o.get("fast_mode")),
        Some(&json!(true))
    );
    match cmd_rx.try_recv().unwrap() {
        UiCommand::SetOption {
            agent_id,
            key,
            value,
            expected_provider,
            use_config_apply,
            ..
        } => {
            assert_eq!(agent_id, "a-claude");
            assert_eq!(key, "fast_mode");
            assert_eq!(value, json!(true));
            assert_eq!(expected_provider.as_deref(), Some("claude"));
            assert!(!use_config_apply, "legacy daemon must use set_agent_feature_request");
        }
        other => panic!("expected SetOption, got {other:?}"),
    }
}
