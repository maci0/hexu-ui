use crate::client::{DaemonClientHandle, DaemonEvent, UiCommand};
use crate::config::{AppConfig, SidebarSort};
use crate::protocol::{AgentSnapshot, AgentStatus, ProjectDescriptor, WorkspaceDescriptor};
use crate::state::{AgentEntry, AppState};
use crate::theme::ThemeKind;
use serde_json::json;

#[test]
fn a_workspace_opens_the_agent_that_did_something_last() {
    let mut state = AppState::new(
        "ws://127.0.0.1:6767/ws".into(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::detect(),
        None,
        AppConfig::default(),
    );
    for (id, hour) in [("a", 9), ("b", 11), ("c", 10)] {
        let snap = AgentSnapshot {
            id: id.into(),
            workspace_id: Some("ws".into()),
            updated_at: Some(format!("2026-12-01T{hour:02}:00:00Z")),
            ..Default::default()
        };
        state.agents.insert(id.into(), AgentEntry::from_snapshot(snap, None));
    }
    state.rebuild_sorted_agents();
    assert_eq!(state.latest_agent_in("ws").as_deref(), Some("b"));
    state.select_workspace("ws".into());
    assert_eq!(state.selected_agent_id.as_deref(), Some("b"));
    state.closed_tabs.insert("b".into());
    state.agents.get_mut("c").unwrap().updated_secs = state.agents["a"].updated_secs;
    assert_eq!(state.latest_agent_in("ws").as_deref(), Some("a"));
}

#[test]
fn refreshing_workspace_totals_reads_each_agent_once_and_stops_ranking_at_needs_input() {
    let mut slot = super::WorkspaceIndex::default();
    let mut agents = std::collections::HashMap::new();
    for i in 0..128 {
        let id = format!("agent-{i}");
        let snapshot = AgentSnapshot { id: id.clone(), waiting_on: Some(i), ..Default::default() };
        let mut entry = AgentEntry::from_snapshot(snapshot, None);
        entry.updated_secs = Some(i as i64);
        agents.insert(id.clone(), entry);
        slot.top_level_agents.push(id);
    }
    for urgent in [true, false] {
        let (mut reads, mut ranks) = (0, 0);
        slot.refresh_top_level(
            |id| {
                reads += 1;
                agents.get(id)
            },
            |id, own| {
                ranks += 1;
                if urgent && id == "agent-3" { AgentStatus::NeedsInput } else { own }
            },
        );
        assert_eq!(reads, 128);
        assert_eq!(ranks, if urgent { 4 } else { 128 });
        assert_eq!(slot.best_agent_status, Some(if urgent { AgentStatus::NeedsInput } else { AgentStatus::Idle }));
        assert_eq!(slot.waiting_on, 127 * 64);
        assert_eq!(slot.latest_agent_updated_secs, Some(127));
    }
}

#[test]
fn creation_changes_match_a_full_sort_with_logarithmic_key_lookups() {
    let mut slot = super::WorkspaceIndex::default();
    let mut created = std::collections::HashMap::new();
    for i in 0..512 {
        let id = format!("agent-{i:03}");
        created.insert(id.clone(), Some(i / 4));
        slot.top_level_agents.push(id);
    }
    let mut expected = slot.top_level_agents.clone();
    for (id, key) in [("agent-511", None), ("agent-000", Some(999)), ("agent-125", Some(30)), ("agent-125", Some(31))] {
        created.insert(id.into(), key);
        expected.sort_by(|a, b| (created[a], a).cmp(&(created[b], b)));
        let mut lookups = 0;
        slot.reposition_created(id, |other| {
            lookups += 1;
            (created[other], other) < (key, id)
        });
        assert_eq!(slot.top_level_agents, expected);
        assert!(lookups <= 20, "{lookups}");
    }
}

#[test]
fn rebuilding_a_large_workspace_reuses_ids_and_removes_stale_agents() {
    let mut state = AppState::new(
        String::new(), None, ThemeKind::HexuDark, fastframe_text::detect(), None, AppConfig::default(),
    );
    for i in 0..128 {
        let snapshot = AgentSnapshot {
            id: format!("ag-{i:03}"),
            workspace_id: Some("ws".into()),
            created_at: (i % 3 != 0).then(|| format!("2026-02-0{}", 1 + i % 7)),
            status: "running".into(),
            ..Default::default()
        };
        state.agents.insert(snapshot.id.clone(), AgentEntry::from_snapshot(snapshot, None));
    }
    state.rebuild_sorted_agents();
    let buffers = |state: &AppState| {
        state.agents_in("ws").iter().chain(&state.running_agent_ids)
            .chain(state.attention_rows.iter().map(|(id, _)| id))
            .map(|id| id.as_ptr()).collect::<Vec<_>>()
    };
    let before = buffers(&state);
    state.rebuild_sorted_agents();
    assert_eq!(buffers(&state), before);

    state.agents.retain(|id, _| id.as_str() < "ag-087");
    state.agents.get_mut("ag-021").unwrap().snapshot.status = "idle".into();
    state.rebuild_sorted_agents();
    let mut ids: Vec<_> = state.agents.keys().collect();
    ids.sort_by_key(|&id| (&state.agents[id].snapshot.created_at, id));
    assert!(state.agents_in("ws").iter().eq(ids));
    assert_eq!(state.running_agent_ids.len(), 86);
    assert_eq!(state.attention_rows.len(), 86);
    assert!(state.attention_rows.iter().all(|(id, _)| id != "ag-021"));
}

#[test]
fn distinct_timestamp_seconds_skip_string_comparisons() {
    #[cfg(target_pointer_width = "64")]
    assert_eq!(std::mem::size_of::<super::AgentRank<'_>>(), 24);
    let stamps = [
        None, Some("0000-00-00T00:00:00"), Some("2026-09-01T01:02:03.1Z"),
        Some("2026-09-01T01:02:03.2Z"), Some("2026-09-01T01:02:04-05:00"),
        Some("2026-09-01T01:03:03Z"), Some("2026-09-01T02:02:03Z"),
        Some("2026-09-02T01:02:03Z"), Some("2026-10-01T01:02:03Z"), Some("2027-01-01T01:02:03Z"),
        Some("2090-01-01T00:00:00Z"), Some("9999-12-31T23:59:59Z"),
    ];
    let keys = stamps.map(|stamp| super::timestamp_prefix(stamp).unwrap());
    let mut full = 0;
    for (i, a) in stamps.iter().enumerate() {
        for (j, b) in stamps.iter().enumerate() {
            let order = super::compare_timestamps(true, keys[i], keys[j], || {
                full += 1;
                a.cmp(b)
            });
            assert_eq!(order, a.cmp(b));
        }
    }
    assert_eq!(full, stamps.len() + 4);
    for stamp in ["", "2026-12-01 00:00:00", "2026-1X-01T00:00:00"] {
        assert_eq!(super::timestamp_prefix(Some(stamp)), None);
    }
}

#[test]
fn agent_orders_match_lexical_sort_with_ties_and_irregular_timestamps() {
    let mut state = AppState::new(
        String::new(), None, ThemeKind::HexuDark, fastframe_text::detect(), None, AppConfig::default(),
    );
    let stamp = |n: usize| (n % 7 != 0).then(|| format!("2026-12-01T00:00:{:02}.{}Z", n % 11, n % 3));
    for i in 0..128 {
        let snapshot = AgentSnapshot {
            id: format!("ag-{i}"),
            workspace_id: Some("ws".into()),
            created_at: stamp(i),
            updated_at: stamp(i * 5),
            status: if i % 4 == 0 { "running" } else { "idle" }.into(),
            ..Default::default()
        };
        if i % 9 == 0 {
            state.pinned_ids.insert(snapshot.id.clone());
        }
        state.agents.insert(snapshot.id.clone(), AgentEntry::from_snapshot(snapshot, None));
    }
    for irregular in [false, true] {
        if irregular {
            let agent = &mut state.agents.get_mut("ag-31").unwrap().snapshot;
            agent.updated_at = Some("2026-01-01".into());
            agent.created_at = Some("2027-01-01".into());
        }
        state.workspaces.clear();
        for id in ["ws", "other"] {
            state.workspaces.insert(id.into(), WorkspaceDescriptor { id: id.into(), ..Default::default() });
            for mode in SidebarSort::ALL {
                state.config.sidebar_sort = mode;
                state.rebuild_sorted_agents();
                let mut ids: Vec<_> = state.agents.keys().collect();
                ids.sort_by_key(|&id| (&state.agents[id].snapshot.created_at, id));
                assert!(state.agents_in("ws").iter().eq(ids.iter().copied()));
                ids.sort_by(|a, b| state.compare_agent_ids(a, b));
                assert!(state.sorted_agent_ids.iter().eq(ids), "{mode:?}, irregular={irregular}, added={id}");
            }
        }
    }
}

#[test]
fn lists_are_in_the_order_of_a_plain_comparison() {
    let mut state = AppState::new(
        String::new(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::detect(),
        None,
        AppConfig::default(),
    );
    // Few distinct values, so most comparisons reach a later key.
    let stamp = |n: usize| (n % 4 > 0).then(|| format!("2026-12-01T0{}:00:00Z", n % 4));
    for i in 0..96_usize {
        let mix = i * 37 % 101;
        let name = ["beta", "Alpha", "alpha", "Gamma"][mix % 4];
        let status = ["done", "failed", "running", "needs_input"][mix / 3 % 4];
        let ws: WorkspaceDescriptor = serde_json::from_value(json!({
            "id": format!("w{mix}"), "name": name, "status": status,
            "createdAt": stamp(mix / 2), "updatedAt": stamp(mix / 5),
            "pinnedAt": (mix % 7 == 0).then_some("2026-12-01T00:00:00Z"),
        }))
        .expect("a workspace");
        state.workspaces.insert(ws.id.clone(), ws);
        let snap = AgentSnapshot {
            id: format!("a{mix}"),
            workspace_id: Some(format!("w{}", mix / 2)),
            title: Some(["same", "Same", "other"][mix % 3].into()),
            status: ["idle", "running", "error"][mix / 3 % 3].into(),
            created_at: stamp(mix / 2),
            updated_at: stamp(mix / 5),
            ..Default::default()
        };
        if mix % 9 == 0 {
            state.pinned_ids.insert(snap.id.clone());
        }
        state.agents.insert(snap.id.clone(), AgentEntry::from_snapshot(snap, None));
    }
    for mode in SidebarSort::ALL {
        state.config.sidebar_sort = mode;
        state.rebuild_sorted_agents();
        state.rebuild_sorted_workspaces();
        let names = state.config.workspace_names;

        let mut agents: Vec<&String> = state.agents.keys().collect();
        agents.sort_by(|a, b| {
            let (x, y) = (&state.agents[*a], &state.agents[*b]);
            let by_mode = match mode {
                SidebarSort::StatusPriority => (state.agent_status(a), &y.snapshot.updated_at)
                    .cmp(&(state.agent_status(b), &x.snapshot.updated_at)),
                SidebarSort::UpdatedAt => y.snapshot.updated_at.cmp(&x.snapshot.updated_at),
                SidebarSort::CreatedAt => y.snapshot.created_at.cmp(&x.snapshot.created_at),
                SidebarSort::AlphabeticalAsc => x.title_lower.cmp(&y.title_lower),
                SidebarSort::AlphabeticalDesc => y.title_lower.cmp(&x.title_lower),
            };
            let pins = state.pinned_ids.contains(*b).cmp(&state.pinned_ids.contains(*a));
            pins.then(by_mode).then_with(|| a.cmp(b))
        });
        assert!(agents.into_iter().eq(&state.sorted_agent_ids), "agents, {mode:?}");

        let mut workspaces: Vec<&String> = state.workspaces.keys().collect();
        workspaces.sort_by(|a, b| {
            let (x, y) = (&state.workspaces[*a], &state.workspaces[*b]);
            let name = |ws: &WorkspaceDescriptor| ws.sidebar_name(names).to_ascii_lowercase();
            let updated = |id: &str| state.workspace_updated_secs(id);
            let by_mode = match mode {
                SidebarSort::StatusPriority => (state.workspace_status(a), updated(b))
                    .cmp(&(state.workspace_status(b), updated(a))),
                SidebarSort::UpdatedAt => updated(b).cmp(&updated(a)),
                SidebarSort::CreatedAt => y.created_at.cmp(&x.created_at),
                SidebarSort::AlphabeticalAsc => name(x).cmp(&name(y)),
                SidebarSort::AlphabeticalDesc => name(y).cmp(&name(x)),
            };
            let pins = state.workspace_is_pinned(b).cmp(&state.workspace_is_pinned(a));
            pins.then(by_mode).then_with(|| a.cmp(b))
        });
        assert!(workspaces.into_iter().eq(&state.sorted_workspace_ids), "workspaces, {mode:?}");
    }
}

#[test]
fn a_workspace_adds_up_what_its_agents_wait_for() {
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
    let agent = |id: &str, more: serde_json::Value| -> AgentSnapshot {
        let mut agent = serde_json::json!({ "id": id, "status": "idle", "workspaceId": "ws" });
        agent.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        serde_json::from_value(agent).expect("an agent")
    };
    let waits_after = |state: &mut AppState, event: DaemonEvent| {
        events.send(event).unwrap();
        state.drain_daemon_events(&ctx);
        let kept = state.workspace_waiting_on("ws");
        state.rebuild_sorted_agents();
        assert_eq!(kept, state.workspace_waiting_on("ws"), "an update and a rebuild agree");
        kept
    };
    let upsert = |agent: AgentSnapshot| DaemonEvent::AgentUpsert(agent, None);

    assert_eq!(state.workspace_waiting_on("ws"), 0);
    assert_eq!(waits_after(&mut state, upsert(agent("a", serde_json::json!({ "waitingOn": 3 })))), 3);
    // An older daemon reports no more than background tasks, of which only the running ones count.
    let tasks = serde_json::json!({ "backgroundWork": { "count": 5, "runningCount": 1 } });
    assert_eq!(waits_after(&mut state, upsert(agent("b", tasks))), 4);
    // Its agents can be known before the workspace is, and change until then.
    assert_eq!(waits_after(&mut state, upsert(agent("a", serde_json::json!({ "waitingOn": 6 })))), 7);
    assert_eq!(waits_after(&mut state, upsert(agent("a", serde_json::json!({ "waitingOn": 3 })))), 4);
    let ws = serde_json::json!({ "id": "ws", "name": "harbour", "workspaceDirectory": "/tmp/repo" });
    let ws = serde_json::from_value(ws).expect("a workspace");
    assert_eq!(waits_after(&mut state, DaemonEvent::WorkspaceUpsert(ws)), 4);
    // The daemon's own number includes the tasks.
    let both = serde_json::json!({ "waitingOn": 2, "backgroundWork": { "count": 2 } });
    assert_eq!(waits_after(&mut state, upsert(agent("b", both))), 5);
    let delta = crate::turbopaseo::AgentFastDelta { id: "a".into(), waiting_on: Some(1), ..Default::default() };
    assert_eq!(waits_after(&mut state, DaemonEvent::AgentFastDelta(delta)), 3);
    // A background agent reports to its creator, a subagent counts like any other agent.
    let hidden = serde_json::json!({ "waitingOn": 9, "background": true });
    assert_eq!(waits_after(&mut state, upsert(agent("c", hidden))), 3);
    let child = serde_json::json!({ "waitingOn": 4, "labels": { "paseo.parent-agent-id": "a" } });
    assert_eq!(waits_after(&mut state, upsert(agent("d", child))), 7);
    let other = serde_json::json!({ "waitingOn": 8, "workspaceId": "elsewhere" });
    assert_eq!(waits_after(&mut state, upsert(agent("e", other))), 7);
    for id in ["a", "b", "d"] {
        waits_after(&mut state, upsert(agent(id, serde_json::json!({ "waitingOn": 0 }))));
    }
    assert_eq!(state.workspace_waiting_on("ws"), 0);
}

#[test]
fn an_agent_has_the_name_of_its_project_however_it_arrives() {
    let ctx = egui::Context::default();
    let (cmd_tx, _sent) = tokio::sync::mpsc::unbounded_channel();
    let (tx, event_rx) = crossbeam_channel::unbounded();
    let mut state = AppState::new(
        String::new(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::detect(),
        Some(DaemonClientHandle { cmd_tx, event_rx }),
        AppConfig::default(),
    );
    let snap = |id: &str| crate::protocol::AgentSnapshot { id: id.into(), cwd: "/work/app".into(), ..Default::default() };
    let project = ProjectDescriptor {
        project_id: "p".into(),
        project_display_name: "me/app".into(),
        project_root_path: "/work/app".into(),
        ..Default::default()
    };
    tx.send(DaemonEvent::ArchivedAgentsListed { list: vec![(snap("old"), None)], is_last: true }).unwrap();
    tx.send(DaemonEvent::ProjectsListed(vec![project])).unwrap();
    tx.send(DaemonEvent::AgentUpsert(snap("told"), None)).unwrap();
    tx.send(DaemonEvent::AgentCreated { agent: snap("made"), error: None }).unwrap();
    state.drain_daemon_events(&ctx);
    for entry in [&state.agents["told"], &state.agents["made"], &state.graph.archived["old"]] {
        assert_eq!(entry.project_label, "me/app", "{}", entry.snapshot.id);
    }
}

fn pinned_workspace_state() -> AppState {
    let mut state = AppState::new(
        "ws://127.0.0.1:1/ws".into(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::detect(),
        None,
        AppConfig::default(),
    );
    state.config.sidebar_sort = SidebarSort::AlphabeticalAsc;
    for id in ["a", "b", "c", "d", "unpinned"] {
        let ws = WorkspaceDescriptor {
            id: id.into(),
            name: id.into(),
            title: Some(id.into()),
            workspace_directory: Some(format!("/tmp/{id}")),
            pinned_at: (id != "unpinned").then(|| "2026-12-01T00:00:00Z".into()),
            ..Default::default()
        };
        state.workspaces.insert(id.into(), ws);
    }
    state.rebuild_sorted_workspaces();
    state
}

#[test]
fn pinned_workspaces_move_before_and_after_an_anchor() {
    let mut state = pinned_workspace_state();
    for (id, anchor, after, expected) in [
        ("c", "b", false, ["a", "c", "b", "d", "unpinned"]),
        ("a", "c", true, ["c", "a", "b", "d", "unpinned"]),
        ("d", "c", false, ["d", "c", "a", "b", "unpinned"]),
        ("d", "b", true, ["c", "a", "b", "d", "unpinned"]),
    ] {
        assert!(state.reorder_pinned_workspace(id, anchor, after));
        assert_eq!(state.sorted_workspace_ids, expected);
    }
    let order = state.pinned_workspace_order.clone();
    for (id, anchor, after) in [
        ("a", "b", false),
        ("a", "c", true),
        ("a", "a", true),
        ("a", "unpinned", true),
        ("unpinned", "a", false),
        ("missing", "a", false),
    ] {
        assert!(!state.reorder_pinned_workspace(id, anchor, after));
        assert_eq!(state.pinned_workspace_order, order);
    }
}

#[test]
fn index_keeps_custom_pinned_order_under_each_sort_and_an_incremental_upsert() {
    let mut state = pinned_workspace_state();
    assert!(state.reorder_pinned_workspace("d", "a", false));
    for sort in SidebarSort::ALL {
        state.config.sidebar_sort = sort;
        state.rebuild_sorted_workspaces();
        let mut ws = state.workspaces["a"].clone();
        ws.title = Some("renamed".into());
        ws.updated_at = Some("2026-12-02T00:00:00Z".into());
        state.try_upsert_workspace_fast(ws).expect("incremental update");
        assert_eq!(state.sorted_workspace_ids, ["d", "a", "b", "c", "unpinned"]);
        assert!(state.sorted_workspace_ids.windows(2).all(|ids| {
            state.compare_workspace_ids(&ids[0], &ids[1]).is_lt()
        }));
    }
}

#[test]
fn repinned_workspaces_follow_the_custom_order_with_new_pins() {
    let mut state = pinned_workspace_state();
    assert!(state.reorder_pinned_workspace("d", "a", false));
    state.toggle_workspace_pin("d".into());
    assert_eq!(&state.sorted_workspace_ids[..3], ["a", "b", "c"]);
    state.toggle_workspace_pin("d".into());
    state.toggle_workspace_pin("unpinned".into());
    assert_eq!(state.sorted_workspace_ids, ["a", "b", "c", "d", "unpinned"]);

    state.workspaces.remove("b");
    state.rebuild_sorted_workspaces();
    assert!(state.reorder_pinned_workspace("d", "a", false));
    assert!(!state.pinned_workspace_order.contains_key("b"));
}


#[test]
fn pin_acknowledgement_and_failed_unpin_preserve_custom_order() {
    let mut state = pinned_workspace_state();
    state.toggle_workspace_pin("unpinned".into());
    assert!(state.reorder_pinned_workspace("unpinned", "a", false));
    let confirmed_at = Some("2026-12-02T00:00:00Z".to_owned());
    state.finish_workspace_pin("unpinned", Some((true, confirmed_at.clone())));
    assert_eq!(state.pinned_workspace_order["unpinned"].1, confirmed_at);
    assert_eq!(state.sorted_workspace_ids[0], "unpinned");

    state.toggle_workspace_pin("unpinned".into());
    state.finish_workspace_pin("unpinned", None);
    assert_eq!(state.workspaces["unpinned"].pinned_at, confirmed_at);
    assert_eq!(state.sorted_workspace_ids[0], "unpinned");
}

#[test]
fn selecting_last_unread_agent_clears_workspace_green_dot_immediately() {
    let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (_events, event_rx) = crossbeam_channel::unbounded();
    let mut state = AppState::new(
        "ws://127.0.0.1:6767/ws".into(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::detect(),
        Some(DaemonClientHandle { cmd_tx, event_rx }),
        AppConfig::default(),
    );
    state.config.sidebar_sort = SidebarSort::StatusPriority;
    for ws_id in ["ws-single", "ws-pair", "ws-split"] {
        state.workspaces.insert(
            ws_id.into(),
            WorkspaceDescriptor {
                id: ws_id.into(),
                name: ws_id.into(),
                status: "attention".into(),
                ..Default::default()
            },
        );
    }
    for (id, ws_id) in [
        ("a-single", "ws-single"),
        ("a-pair-1", "ws-pair"),
        ("a-pair-2", "ws-pair"),
        ("a-split", "ws-split"),
    ] {
        let snap = AgentSnapshot {
            id: id.into(),
            workspace_id: Some(ws_id.into()),
            status: "idle".into(),
            requires_attention: Some(true),
            attention_reason: Some("finished".into()),
            ..Default::default()
        };
        state.agents.insert(id.into(), AgentEntry::from_snapshot(snap, None));
    }
    state.rebuild_sorted_agents();
    state.rebuild_sorted_workspaces();
    assert_eq!(state.workspace_status("ws-single"), AgentStatus::Unread);
    assert_eq!(state.workspace_status("ws-pair"), AgentStatus::Unread);
    assert_eq!(state.workspace_status("ws-split"), AgentStatus::Unread);
    assert_eq!(state.non_idle_count(), 3);
    assert_eq!(state.attention_rows.len(), 4);

    // Selecting the sole unread agent clears its green dot immediately despite stale ws.status.
    state.select_agent("a-single".into());
    assert_eq!(state.agents["a-single"].snapshot.requires_attention, Some(false));
    assert_eq!(state.agents["a-single"].snapshot.attention_reason, None);
    assert_eq!(state.workspace_status("ws-single"), AgentStatus::Idle);
    assert_eq!(state.workspaces["ws-single"].status, "done");
    assert_eq!(state.non_idle_count(), 2);
    assert!(!state.attention_rows.iter().any(|(id, _)| id == "a-single"));
    assert_eq!(state.sorted_workspace_ids.last().map(String::as_str), Some("ws-single"));

    // Clearing one of two unread agents keeps the workspace Unread until the last one is viewed.
    state.select_agent("a-pair-1".into());
    assert_eq!(state.workspace_status("ws-pair"), AgentStatus::Unread);
    assert_eq!(state.workspaces["ws-pair"].status, "attention");
    assert_eq!(state.non_idle_count(), 2);
    state.select_agent("a-pair-2".into());
    assert_eq!(state.workspace_status("ws-pair"), AgentStatus::Idle);
    assert_eq!(state.workspaces["ws-pair"].status, "done");
    assert_eq!(state.non_idle_count(), 1);

    // Switching focus via split_layout clears attention and updates workspace status too.
    state.split_layout = crate::tabs_layout::SplitLayout::from_agents(
        &["a-split".into(), "a-single".into()],
        crate::tabs_layout::SplitAxis::Horizontal,
    );
    state.selected_agent_id = Some("a-single".into());
    state.sync_selection_to_active_pane();
    assert_eq!(state.agents["a-split"].snapshot.requires_attention, Some(false));
    assert_eq!(state.workspace_status("ws-split"), AgentStatus::Idle);
    assert_eq!(state.workspaces["ws-split"].status, "done");
    assert_eq!(state.non_idle_count(), 0);
    assert!(state.attention_rows.is_empty());

    let mut cleared = Vec::new();
    while let Ok(cmd) = cmd_rx.try_recv() {
        if let UiCommand::ClearAttention { agent_id } = cmd {
            cleared.push(agent_id);
        }
    }
    assert_eq!(cleared, ["a-single", "a-pair-1", "a-pair-2", "a-split"]);
}

#[test]
fn loaded_agents_override_stale_attention_workspace_status_and_unloaded_fall_back() {
    let mut state = AppState::new(
        String::new(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::detect(),
        None,
        AppConfig::default(),
    );
    for (ws_id, status) in [
        ("ws-idle", "attention"),
        ("ws-running", "attention"),
        ("ws-unread", "attention"),
        ("ws-needs-input", "needs_input"),
        ("ws-ws-running", "running"),
        ("ws-failed", "failed"),
        ("ws-unloaded-attention", "attention"),
        ("ws-unloaded-needs-input", "needs_input"),
        ("ws-unloaded-running", "running"),
        ("ws-unloaded-failed", "failed"),
    ] {
        state.workspaces.insert(
            ws_id.into(),
            WorkspaceDescriptor {
                id: ws_id.into(),
                name: ws_id.into(),
                status: status.into(),
                ..Default::default()
            },
        );
    }
    for (id, ws_id, status, attention) in [
        ("a-idle", "ws-idle", "idle", false),
        ("a-running", "ws-running", "running", false),
        ("a-unread-idle", "ws-unread", "idle", false),
        ("a-unread-yes", "ws-unread", "idle", true),
        ("a-ni-idle", "ws-needs-input", "idle", false),
        ("a-wr-idle", "ws-ws-running", "idle", false),
        ("a-fail-idle", "ws-failed", "idle", false),
    ] {
        let snap = AgentSnapshot {
            id: id.into(),
            workspace_id: Some(ws_id.into()),
            status: status.into(),
            requires_attention: Some(attention),
            ..Default::default()
        };
        state.agents.insert(id.into(), AgentEntry::from_snapshot(snap, None));
    }
    state.rebuild_sorted_agents();
    state.rebuild_sorted_workspaces();

    assert_eq!(state.workspace_status("ws-idle"), AgentStatus::Idle);
    assert_eq!(state.workspace_status("ws-running"), AgentStatus::Running);
    assert_eq!(state.workspace_status("ws-unread"), AgentStatus::Unread);

    // Non-"attention" workspace statuses stay intact even when loaded agents are idle.
    assert_eq!(state.workspace_status("ws-needs-input"), AgentStatus::NeedsInput);
    assert_eq!(state.workspace_status("ws-ws-running"), AgentStatus::Running);
    assert_eq!(state.workspace_status("ws-failed"), AgentStatus::Failed);

    // Workspaces whose agents have not been fetched yet fall back to WorkspaceDescriptor.status.
    assert_eq!(state.workspace_status("ws-unloaded-attention"), AgentStatus::Unread);
    assert_eq!(state.workspace_status("ws-unloaded-needs-input"), AgentStatus::NeedsInput);
    assert_eq!(state.workspace_status("ws-unloaded-running"), AgentStatus::Running);
    assert_eq!(state.workspace_status("ws-unloaded-failed"), AgentStatus::Failed);

    // Only ws-idle is Idle; the other 9 workspaces remain non-idle.
    assert_eq!(state.non_idle_count(), 9);
}
