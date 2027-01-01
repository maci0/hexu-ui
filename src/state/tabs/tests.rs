use super::MAX_CLOSED_TABS;
use crate::client::{DaemonClientHandle, DaemonEvent, UiCommand};
use crate::config::AppConfig;
use crate::protocol::{AgentSnapshot, ServerInfo, WorkspaceDescriptor};
use crate::state::{AgentEntry, AppState, ConnectionState, OnAgents};
use crate::tabs_layout::{SplitAxis, SplitDropZone};
use crate::theme::ThemeKind;
use std::collections::HashSet;

#[test]
fn a_closed_tab_stays_closed_when_its_agent_is_missing_from_the_first_list() {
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
    let agent = |id: &str| AgentSnapshot {
        id: id.into(),
        workspace_id: Some("ws".into()),
        ..Default::default()
    };
    state.on_agents = OnAgents::RestoreView;
    state.selected_workspace_id = Some("ws".into());
    state.open_tabs = vec!["listed".into(), "open".into()];
    state.closed_tabs.insert("closed".into());
    events.send(DaemonEvent::AgentsSnapshot(vec![(agent("listed"), None)])).unwrap();
    state.drain_daemon_events(&ctx);
    assert_eq!(state.workspace_tabs(), ["listed"]);

    for id in ["closed", "open"] {
        events.send(DaemonEvent::AgentUpsert(agent(id), None)).unwrap();
    }
    state.drain_daemon_events(&ctx);
    assert!(state.agents.contains_key("closed"));
    assert_eq!(state.workspace_tabs(), ["listed", "open"], "only the user closes a tab for good");

    for id in ["closed", "open"] {
        events.send(DaemonEvent::AgentRemove(id.into())).unwrap();
        events.send(DaemonEvent::AgentUpsert(agent(id), None)).unwrap();
    }
    state.drain_daemon_events(&ctx);
    assert_eq!(state.workspace_tabs(), ["listed", "open"]);

    state.closed_tabs.extend((0..MAX_CLOSED_TABS).map(|n| format!("gone-{n}")));
    state.load_restored_view();
    assert_eq!(state.closed_tabs, HashSet::from(["closed".to_owned()]), "the marks have a limit");
}

#[test]
fn restored_tab_group_order_survives_agents_arriving_before_workspaces() {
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
    state.on_agents = OnAgents::RestoreView;
    state.selected_workspace_id = Some("ws".into());
    let group = state.tab_groups.create_group(Some("a".into()), None);
    state.tab_groups.add_tab("b", &group);
    state.set_workspace_tab_order(vec!["c".into(), "a".into(), "b".into()]);
    let agents = ["a", "b", "c"]
        .into_iter()
        .map(|id| {
            (
                AgentSnapshot {
                    id: id.into(),
                    workspace_id: Some("ws".into()),
                    ..Default::default()
                },
                None,
            )
        })
        .collect();

    events.send(DaemonEvent::AgentsSnapshot(agents)).unwrap();
    state.drain_daemon_events(&ctx);
    assert!(state.workspaces.is_empty());

    events
        .send(DaemonEvent::WorkspacesSnapshot {
            workspaces: vec![WorkspaceDescriptor {
                id: "ws".into(),
                ..Default::default()
            }],
            empty_projects: Vec::new(),
        })
        .unwrap();
    state.drain_daemon_events(&ctx);

    assert_eq!(state.visual_workspace_tabs(), ["c", "a", "b"]);
}

#[test]
fn closing_workspace_tabs_updates_strip_and_selects_neighbour() {
    let mut state = AppState::new(
        String::new(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::detect(),
        None,
        AppConfig::default(),
    );
    state.workspaces.insert(
        "ws1".into(),
        WorkspaceDescriptor {
            id: "ws1".into(),
            name: "App".into(),
            ..Default::default()
        },
    );
    for (i, id) in ["a1", "a2", "a3"].into_iter().enumerate() {
        state.agents.insert(
            id.into(),
            AgentEntry::from_snapshot(
                AgentSnapshot {
                    id: id.into(),
                    workspace_id: Some("ws1".into()),
                    title: Some(format!("Agent {id}")),
                    created_at: Some(format!("2026-01-01T00:00:0{i}Z")),
                    ..Default::default()
                },
                None,
            ),
        );
    }
    state.rebuild_sorted_agents();
    state.rebuild_sorted_workspaces();
    state.select_agent("a2".into());
    assert_eq!(state.workspace_tabs(), ["a1", "a2", "a3"]);

    state.sidebar_filter = " A1 ".into();
    assert_eq!(state.workspace_tab_match_count(), (1, 3));
    assert_eq!(state.displayed_workspace_tabs(), ["a1", "a2", "a3"]);
    state.filter_open_tabs = true;
    assert_eq!(state.displayed_workspace_tabs(), ["a1"]);
    state.close_tabs_to_right("a1");
    assert_eq!(state.workspace_tabs(), ["a1", "a2", "a3"]);
    assert_eq!(state.selected_agent_id.as_deref(), Some("a2"));

    state.sidebar_filter.clear();
    assert_eq!(state.displayed_workspace_tabs(), ["a1", "a2", "a3"]);

    state.close_tab("a2");
    assert_eq!(state.workspace_tabs(), ["a1", "a3"]);
    assert_eq!(state.selected_agent_id.as_deref(), Some("a3"));

    // Re-selecting from sidebar re-opens the closed tab.
    state.select_agent("a2".into());
    assert_eq!(state.workspace_tabs(), ["a1", "a2", "a3"]);

    state.close_tabs_to_right("a1");
    assert_eq!(state.workspace_tabs(), ["a1"]);
    assert_eq!(state.selected_agent_id.as_deref(), Some("a1"));

    state.select_agent("a2".into());
    state.select_agent("a3".into());
    state.select_agent("a1".into());
    state.close_tabs_to_left("a3");
    assert_eq!(state.workspace_tabs(), ["a3"]);
    assert_eq!(state.selected_agent_id.as_deref(), Some("a3"));

    // A pinned tab stays.
    state.select_agent("a1".into());
    state.select_agent("a2".into());
    state.tab_groups.toggle_pin("a1");
    state.close_tabs_to_left("a3");
    assert_eq!(state.workspace_tabs(), ["a1", "a3"]);
    state.tab_groups.toggle_pin("a1");

    state.select_agent("a2".into());
    state.select_agent("a3".into());
    state.close_other_tabs("a2");
    assert_eq!(state.workspace_tabs(), ["a2"]);
    assert_eq!(state.selected_agent_id.as_deref(), Some("a2"));

    state.composer_text = "half a thought".into();
    state.close_tab("a2");
    assert!(state.workspace_tabs().is_empty() && state.selected_agent_id.is_none());
    assert_eq!(state.composer_text, "");
    state.reopen_tabs("ws1".into());
    assert_eq!(state.workspace_tabs(), ["a1", "a2", "a3"]);
    state.select_agent("a2".into());
    assert_eq!(state.composer_text, "half a thought");
}

#[test]
fn closing_many_tabs_preserves_pins_groups_broadcast_and_split_order() {
    let setup = || {
        let mut state = AppState::new(
            String::new(), None, ThemeKind::HexuDark, fastframe_text::detect(), None, AppConfig::default(),
        );
        state.open_tabs = (0..128).map(|i| format!("a{i}")).collect();
        let id = state.tab_groups.create_group(None, None);
        state.tab_groups.get_mut(&id).unwrap().members = state.open_tabs.clone();
        for tab in state.open_tabs.iter().step_by(5) {
            state.tab_groups.toggle_pin(tab);
        }
        state.broadcast.set_targets(state.open_tabs.iter().rev().cloned().collect());
        state.selected_agent_id = Some("a0".into());
        state.split_active(SplitAxis::Horizontal, Some("a4".into()));
        state.split_active(SplitAxis::Vertical, Some("a9".into()));
        state
    };
    let mut bulk = setup();
    let mut single = setup();
    let close: Vec<_> = bulk.open_tabs.iter().rev().step_by(2).cloned().collect();
    for id in &close {
        single.drop_tab(id);
    }
    let first = close[0].as_ptr();
    bulk.drop_tabs(close);
    assert_eq!(bulk.closed_tabs.get("a127").unwrap().as_ptr(), first);
    assert_eq!(bulk.tab_groups, single.tab_groups);
    assert_eq!(bulk.broadcast, single.broadcast);
    assert_eq!(bulk.closed_tabs, single.closed_tabs);
    assert_eq!(bulk.open_tabs, single.open_tabs);
    assert_eq!(bulk.split_visible_agents(), single.split_visible_agents());
    bulk.set_workspace_tab_order(vec!["a8".into(), "missing".into(), "a8".into(), "a0".into()]);
    assert_eq!(&bulk.open_tabs[..4], ["a8", "a0", "a2", "a4"]);
}

#[test]
fn bulk_close_only_forgets_newly_closed_tabs() {
    use crate::session::{forget, recall, remember};
    use super::reading_key;

    for prior in [false, true] {
        let mut state = AppState::new(
            String::new(), None, ThemeKind::HexuDark, fastframe_text::detect(), None, AppConfig::default(),
        );
        state.open_tabs = vec!["stay".into(), "long-name".into(), "x".into()];
        if prior {
            state.closed_tabs.insert("old".into());
            state.tab_groups.toggle_pin("old");
        }
        state.tab_groups.toggle_pin("x");
        for id in &state.open_tabs {
            remember(&reading_key(id), true);
        }
        state.drop_tabs(vec!["long-name".into(), "x".into()]);
        assert_eq!(state.open_tabs, ["stay"]);
        assert_eq!(state.closed_tabs.contains("old"), prior);
        assert_eq!(state.tab_groups.is_pinned("old"), prior);
        assert!(!state.tab_groups.is_pinned("x"));
        for id in ["long-name", "x"] {
            assert!(state.closed_tabs.contains(id));
            assert_eq!(recall::<bool>(&reading_key(id)), None);
        }
        assert_eq!(recall(&reading_key("stay")), Some(true));
        forget(&reading_key("stay"));
    }
}

#[test]
fn palette_tab_count_agrees_with_open_tabs_after_selection_filtering_and_grouping() {
    let mut state = AppState::new(
        String::new(), None, ThemeKind::HexuDark, fastframe_text::detect(), None, AppConfig::default(),
    );
    for id in ["a", "b", "c", "other"] {
        let snapshot = AgentSnapshot {
            id: id.into(),
            workspace_id: Some(if id == "other" { "away" } else { "ws" }.into()),
            ..Default::default()
        };
        state.agents.insert(id.into(), AgentEntry::from_snapshot(snapshot, None));
        state.open_tabs.push(id.into());
    }
    state.rebuild_sorted_agents();
    let group = state.tab_groups.create_group(Some("c".into()), None);
    state.tab_groups.add_tab("a", &group);
    state.tab_groups.toggle_collapsed(&group);
    state.tab_groups.toggle_pin("b");
    state.tab_order.insert("ws".into(), vec!["b".into(), "missing".into(), "a".into()]);
    for workspace in [Some("ws"), Some("away"), None] {
        state.selected_workspace_id = workspace.map(String::from);
        for selected in [Some("other"), Some("b"), None] {
            state.selected_agent_id = selected.map(String::from);
            for bits in 0..16 {
                state.closed_tabs = state.open_tabs.iter().enumerate()
                    .filter(|(index, _)| bits & (1 << index) != 0)
                    .map(|(_, id)| id.clone()).collect();
                let count = state.workspace_tab_count_up_to_two();
                assert_eq!(count, state.workspace_tabs().len().min(2));
                assert_eq!(count > 0, !state.visual_workspace_tabs().is_empty());
            }
        }
    }
}

#[test]
fn bulk_tab_close_keeps_running_tabs_open() {
    let mut state = AppState::new(
        String::new(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::detect(),
        None,
        AppConfig::default(),
    );
    state.workspaces.insert(
        "ws1".into(),
        WorkspaceDescriptor { id: "ws1".into(), name: "w".into(), ..Default::default() },
    );
    for (i, (id, status)) in [("a1", "idle"), ("a2", "running"), ("a3", "idle")].into_iter().enumerate() {
        state.agents.insert(
            id.into(),
            AgentEntry::from_snapshot(
                AgentSnapshot {
                    id: id.into(),
                    workspace_id: Some("ws1".into()),
                    status: status.into(),
                    created_at: Some(format!("2026-01-01T00:00:0{i}Z")),
                    ..Default::default()
                },
                None,
            ),
        );
    }
    state.rebuild_sorted_agents();
    state.rebuild_sorted_workspaces();
    state.select_agent("a1".into());

    state.close_tabs_to_right("a1");
    assert_eq!(state.workspace_tabs(), ["a1", "a2"]);
    assert_eq!(state.toast_text().as_deref(), Some("Kept 1 running tab open"));

    state.select_agent("a3".into());
    state.close_other_tabs("a1");
    assert_eq!(state.workspace_tabs(), ["a1", "a2"]);
    assert_eq!(state.toast_text().as_deref(), Some("Kept 1 running tab open"));

    let gid = state.create_tab_group(Some("a1".into()), None);
    state.add_tab_to_group("a2", &gid);
    state.close_tab_group(&gid);
    assert_eq!(state.workspace_tabs(), ["a2"]);
    assert_eq!(state.toast_text().as_deref(), Some("Kept 1 running tab open"));
}

#[test]
fn closed_tab_reopens_when_agent_is_running_or_starts_running() {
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
    state.workspaces.insert(
        "ws".into(),
        WorkspaceDescriptor { id: "ws".into(), name: "w".into(), ..Default::default() },
    );
    state.on_agents = OnAgents::RestoreView;
    state.selected_workspace_id = Some("ws".into());
    state.closed_tabs.insert("was-running".into());
    state.closed_tabs.insert("wakes-up".into());
    state.closed_tabs.insert("swarm".into());

    let snap = |id: &str, status: &str| AgentSnapshot {
        id: id.into(),
        workspace_id: Some("ws".into()),
        status: status.into(),
        ..Default::default()
    };
    events
        .send(DaemonEvent::AgentsSnapshot(vec![
            (snap("was-running", "running"), None),
            (snap("wakes-up", "idle"), None),
            (snap("swarm", "idle"), None),
        ]))
        .unwrap();
    state.drain_daemon_events(&ctx);
    assert_eq!(state.workspace_tabs(), ["was-running"]);
    assert!(state.closed_tabs.contains("wakes-up"));
    assert!(state.closed_tabs.contains("swarm"));

    // An idle closed tab that later starts running reopens even on the fast upsert path.
    events.send(DaemonEvent::AgentUpsert(snap("wakes-up", "running"), None)).unwrap();
    state.drain_daemon_events(&ctx);
    assert!(!state.closed_tabs.contains("wakes-up"));
    assert!(state.workspace_tabs().iter().any(|id| id == "wakes-up"));

    // An idle closed coordinator whose Antigravity swarm subagent starts running also reopens.
    let sub: crate::protocol::ProviderSubagentDescriptor = serde_json::from_value(serde_json::json!({
        "id": "worker-1",
        "parentAgentId": "swarm",
        "status": "running",
        "title": "worker"
    }))
    .unwrap();
    events.send(DaemonEvent::ProviderSubagentUpsert(sub)).unwrap();
    state.drain_daemon_events(&ctx);
    assert!(!state.closed_tabs.contains("swarm"));
    assert!(state.workspace_tabs().iter().any(|id| id == "swarm"));
}

#[test]
fn reopening_a_batch_moves_working_ids_in_order_and_keeps_cancellations() {
    let mut state = AppState::new(
        String::new(), None, ThemeKind::HexuDark, fastframe_text::detect(), None, AppConfig::default(),
    );
    for i in 0..128 {
        let id = format!("a{i}");
        let snapshot = AgentSnapshot {
            id: id.clone(),
            status: if i == 1 { "idle" } else { "running" }.into(),
            ..Default::default()
        };
        state.agents.insert(id.clone(), AgentEntry::from_snapshot(snapshot, None));
        state.closed_tabs.insert(id);
    }
    state.open_tabs = vec!["before".into(), "a0".into()];
    state.cancelling_closed_tabs.extend(["a1".into(), "a2".into()]);
    let mut expected = state.open_tabs.clone();
    expected.extend(state.closed_tabs.iter().filter(|id| !matches!(id.as_str(), "a0" | "a1" | "a2")).cloned());
    let moved = state.closed_tabs.get("a3").unwrap().as_ptr();
    state.reopen_working_tabs();
    assert_eq!(state.open_tabs, expected);
    assert_eq!(state.open_tabs.iter().find(|id| *id == "a3").unwrap().as_ptr(), moved);
    assert_eq!(state.closed_tabs, HashSet::from(["a1".into(), "a2".into()]));
    assert_eq!(state.cancelling_closed_tabs, HashSet::from(["a2".into()]));
}

#[test]
fn broadcast_filters_once_and_later_subscriptions_recheck_removed_agents() {
    let (cmd_tx, mut commands) = tokio::sync::mpsc::unbounded_channel();
    let (_events, event_rx) = crossbeam_channel::unbounded();
    let mut state = AppState::new(
        String::new(), None, ThemeKind::HexuDark, fastframe_text::detect(),
        Some(DaemonClientHandle { cmd_tx, event_rx }), AppConfig::default(),
    );
    let ids: Vec<_> = (0..128).map(|i| format!("a{i}")).collect();
    for id in &ids {
        let snapshot = AgentSnapshot { id: id.clone(), ..Default::default() };
        state.agents.insert(id.clone(), AgentEntry::from_snapshot(snapshot, None));
    }
    state.open_tabs = vec!["a3".into(), "a3".into(), "absent".into()];
    let mut picks: Vec<_> = ids.iter().rev().chain(&ids).cloned().collect();
    let first = picks[0].as_ptr();
    picks.insert(0, "missing".into());
    state.set_broadcast_targets(picks);
    assert!(state.broadcast.targets.iter().eq(ids.iter().rev()));
    assert_eq!(state.broadcast.targets[0].as_ptr(), first);
    let mut expected = state.open_tabs.clone();
    expected.extend(ids.iter().rev().filter(|id| *id != "a3").cloned());
    let mut subscription = || match commands.try_recv().unwrap() {
        UiCommand::SubscribeTimelines { agent_ids } => agent_ids,
        _ => panic!("expected a timeline subscription"),
    };
    assert_eq!(subscription(), expected);
    state.agents.remove("a90");
    expected.retain(|id| id != "a90");
    state.subscribe_timelines();
    assert_eq!(subscription(), expected);
}

#[test]
fn broadcast_sends_same_message_to_multiple_tabs_at_once() {
    let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (_event_tx, event_rx) = crossbeam_channel::unbounded();
    let mut state = AppState::new(
        "ws://127.0.0.1:6767/ws".into(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::detect(),
        None,
        AppConfig::default(),
    );
    state.client = Some(DaemonClientHandle {
        cmd_tx,
        event_rx,
    });
    state.connection = ConnectionState::Connected(ServerInfo::default());
    for id in ["a1", "a2", "a3"] {
        let snap = AgentSnapshot {
            id: id.into(),
            provider: "claude".into(),
            status: "idle".into(),
            title: Some(format!("Agent {id}")),
            ..Default::default()
        };
        state.agents.insert(id.into(), AgentEntry::from_snapshot(snap, None));
    }
    state.rebuild_sorted_agents();
    state.select_agent("a1".into());
    state.select_agent("a2".into());
    state.select_agent("a3".into());

    // Group a1 and a3, then broadcast to the group.
    let gid = state.create_tab_group(Some("a1".into()), Some("Review".into()));
    state.add_tab_to_group("a3", &gid);
    state.broadcast_to_group(&gid);
    assert!(state.broadcast.active);
    assert_eq!(state.broadcast_valid_targets(), vec!["a1", "a3"]);

    // One pick on its own does not take the message away from the tab on screen.
    state.set_broadcast_targets(vec!["a3".into()]);
    assert!(state.broadcast_valid_targets().is_empty());
    state.start_broadcast(vec!["a3".into()], "tab");
    assert!(!state.broadcast.active);
    state.broadcast_to_group(&gid);

    // Drain subscribe/fetch commands before sending.
    while cmd_rx.try_recv().is_ok() {}

    state.composer_text = "Run the tests".into();
    state.send_composer_message();
    assert!(state.composer_text.is_empty());

    let mut sent_messages: Vec<(String, String, String)> = Vec::new();
    while let Ok(cmd) = cmd_rx.try_recv() {
        if let UiCommand::SendMessage {
            agent_id,
            text,
            client_message_id,
            ..
        } = cmd
        {
            sent_messages.push((agent_id, text, client_message_id));
        }
    }
    assert_eq!(sent_messages.len(), 2);
    assert_eq!(sent_messages[0].0, "a1");
    assert_eq!(sent_messages[0].1, "Run the tests");
    assert_eq!(sent_messages[1].0, "a3");
    assert_eq!(sent_messages[1].1, "Run the tests");
    assert_ne!(sent_messages[0].2, sent_messages[1].2);
    assert_eq!(state.agents["a1"].snapshot.status, "running");
    assert_eq!(state.agents["a2"].snapshot.status, "idle");
    assert_eq!(state.agents["a3"].snapshot.status, "running");
}

#[test]
fn split_panes_and_tab_grouping_sync_selection_and_cleanup() {
    let mut state = AppState::new(
        "ws://127.0.0.1:6767/ws".into(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::detect(),
        None,
        AppConfig::default(),
    );
    for id in ["a1", "a2", "a3"] {
        let snap = AgentSnapshot {
            id: id.into(),
            provider: "claude".into(),
            workspace_id: Some("ws1".into()),
            title: Some(format!("Agent {id}")),
            ..Default::default()
        };
        state.agents.insert(id.into(), AgentEntry::from_snapshot(snap, None));
    }
    state.rebuild_sorted_agents();
    state.select_agent("a1".into());
    state.select_agent("a2".into());
    state.select_agent("a3".into());
    state.select_agent("a1".into());

    // Grouping a1 and a3 puts them adjacent in visual tab order.
    let gid = state.create_tab_group(Some("a1".into()), Some("Pair".into()));
    state.add_tab_to_group("a3", &gid);
    let visual = state.visual_workspace_tabs();
    let p1 = visual.iter().position(|id| id == "a1").unwrap();
    let p3 = visual.iter().position(|id| id == "a3").unwrap();
    assert_eq!(p1 + 1, p3);

    // Collapsing then selecting a grouped tab expands the group.
    state.toggle_tab_group_collapsed(&gid);
    assert!(state.tab_groups.get(&gid).unwrap().collapsed);
    state.select_agent("a3".into());
    assert!(!state.tab_groups.get(&gid).unwrap().collapsed);

    // Split horizontally, then vertically, then cycle focus and close panes.
    state.split_active(SplitAxis::Horizontal, None);
    assert!(state.is_split());
    assert_eq!(state.split_visible_agents().len(), 2);

    state.split_active(SplitAxis::Vertical, None);
    assert_eq!(state.split_visible_agents().len(), 3);

    let before_sel = state.selected_agent_id.clone();
    state.focus_next_split_pane(1);
    assert_ne!(state.selected_agent_id, before_sel);

    // Closing a tab shown in a split pane removes that pane cleanly.
    let closing = state.selected_agent_id.clone().unwrap();
    state.close_tab(&closing);
    assert!(state.is_split());
    assert_eq!(state.split_visible_agents().len(), 2);

    state.unsplit_all(None);
    assert!(!state.is_split());
    assert!(state.selected_agent_id.is_some());
}

#[test]
fn a_dropped_tab_is_on_screen_once() {
    let text = fastframe_text::detect();
    let mut state = AppState::new(String::new(), None, ThemeKind::HexuDark, text, None, AppConfig::default());
    for id in ["a1", "a2", "a3"] {
        let snap = AgentSnapshot { id: id.into(), workspace_id: Some("ws1".into()), ..Default::default() };
        state.agents.insert(id.into(), AgentEntry::from_snapshot(snap, None));
    }
    state.rebuild_sorted_agents();
    state.select_agent("a1".into());
    let shown = |state: &AppState| {
        let mut agents = state.split_visible_agents();
        agents.sort();
        agents
    };

    // The tab in view leaves room for the next one.
    state.drop_tab_into_split("a1".into(), None, SplitDropZone::Bottom);
    assert_eq!(shown(&state), ["a1", "a2"]);
    assert_eq!(state.selected_agent_id.as_deref(), Some("a1"));
    let layout = state.split_layout.as_ref().expect("a split");
    let (first, second) = (layout.pane_for_agent("a1").unwrap(), layout.pane_for_agent("a2").unwrap());

    // One from another pane moves here.
    state.drop_tab_into_split("a1".into(), Some(second), SplitDropZone::Left);
    assert_eq!(shown(&state), ["a1", "a2"]);

    // One from this pane splits it.
    let here = state.split_layout.as_ref().and_then(|layout| layout.pane_for_agent("a1")).unwrap_or(first);
    state.drop_tab_into_split("a1".into(), Some(here), SplitDropZone::Right);
    assert_eq!(shown(&state), ["a1", "a2", "a3"]);
}
