use crate::client::{DaemonClientHandle, DaemonEvent, LiveItem, TimelinePage, UiCommand};
use crate::compaction;
use crate::config::AppConfig;
use crate::protocol::AgentSnapshot;
use crate::state::test_support::{item, page, texts};
use crate::state::{AgentEntry, AgentTimeline, AppState, OnAgents};
use crate::theme::ThemeKind;
use serde_json::json;

/// The conversations asked for since the last call, and the tabs last subscribed to.
fn requests(sent: &mut tokio::sync::mpsc::UnboundedReceiver<UiCommand>) -> (Vec<String>, Option<Vec<String>>) {
    let (mut fetched, mut subscribed) = (Vec::new(), None);
    while let Ok(command) = sent.try_recv() {
        match command {
            UiCommand::FetchTimeline { agent_id, .. } => fetched.push(agent_id),
            UiCommand::SubscribeTimelines { agent_ids } => subscribed = Some(agent_ids),
            _ => {}
        }
    }
    (fetched, subscribed)
}

#[test]
fn subscriptions_keep_open_duplicates_and_only_the_first_additional_occurrence() {
    let open = ["a", "b", "a"].map(String::from);
    let extras = ["c", "a", "c", "b", "f", "a", "g", "h", "c", "b", "h", "d", "d", "e"];
    for n in 0..=extras.len() {
        let mut expected = open.to_vec();
        for &id in &extras[..n] {
            if !expected.iter().any(|known| known == id) {
                expected.push(id.into());
            }
        }
        assert_eq!(super::subscription_ids(&open, extras[..n].iter().copied()), expected);
    }
}

#[test]
fn timeline_ranking_keeps_only_the_prefix_for_both_queues() {
    let next = super::first_candidates((0..10_000).rev());
    assert!(next.capacity() <= 128);
    assert!(next.into_iter().eq(0..128));
}

#[test]
fn timeline_queues_match_a_full_sort_with_overlapping_tabs_and_workspaces() {
    let mut state = AppState::new(
        String::new(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::detect(),
        None,
        AppConfig::default(),
    );
    assert_eq!(state.timeline_queues(), Default::default());
    for i in 0..480 {
        let id = format!("a{i:03}");
        let snapshot = AgentSnapshot {
            id: id.clone(),
            status: ["running", "idle", "error"][i % 3].into(),
            workspace_id: Some(if i < 75 { "small" } else { "large" }.into()),
            ..Default::default()
        };
        let mut entry = AgentEntry::from_snapshot(snapshot, None);
        entry.updated_secs = (i % 4 != 0).then_some((i % 5) as i64);
        state.agents.insert(id.clone(), entry);
        if i % 7 == 0 {
            let mut timeline = AgentTimeline::new(&id);
            timeline.loaded = true;
            state.timelines.insert(id, timeline);
        }
    }
    state.rebuild_sorted_agents();
    state.listed_agent_ids.reverse();
    for (tabs, workspace) in [(0, None), (12, Some("small")), (48, Some("large")), (128, None), (151, Some("large"))] {
        state.open_tabs = (0..tabs).rev().map(|i| format!("a{i:03}")).collect();
        if tabs == 12 {
            state.open_tabs.extend(["a004".into(), "missing".into()]);
        }
        state.selected_workspace_id = workspace.map(str::to_owned);
        let mut ranked: Vec<_> = state.agents.values()
            .filter(|entry| !state.open_tabs.contains(&entry.snapshot.id))
            .map(|entry| (entry.snapshot.agent_status(), std::cmp::Reverse(entry.updated_secs), &entry.snapshot.id))
            .collect();
        ranked.sort();
        let (fetch, warm) = state.timeline_queues();
        let rest = ranked.iter().map(|(.., id)| *id);
        assert!(fetch.iter().eq(state.open_tabs.iter().chain(rest.clone().take(48))));
        let mut expected = Vec::new();
        for id in &state.open_tabs {
            if !expected.contains(&id) {
                expected.push(id);
            }
        }
        let local = workspace.into_iter().flat_map(|ws| state.agents_in(ws));
        for id in local.chain(rest) {
            if expected.len() >= 128 {
                break;
            }
            if !expected.contains(&id) {
                expected.push(id);
            }
        }
        expected.retain(|id| !state.timelines.get(*id).is_some_and(|tl| tl.loaded));
        assert!(warm.iter().map(|(id, _)| id).eq(expected), "{tabs} tabs, {workspace:?}");
    }
}

#[test]
fn prefetch_checks_tabs_only_for_stale_rows_and_bounds_repeat_scans() {
    let mut agents = super::Agents::default();
    let mut timelines = std::collections::HashMap::new();
    let ids: Vec<_> = (0..256).map(|i| format!("agent-{i}")).collect();
    for id in &ids {
        let snapshot = AgentSnapshot { id: id.clone(), ..Default::default() };
        agents.insert(id.clone(), AgentEntry::from_snapshot(snapshot, None));
        let mut tl = AgentTimeline::new(id);
        tl.loaded = true;
        tl.current = true;
        timelines.insert(id.clone(), tl);
    }
    let visits = std::cell::Cell::new(0);
    let tabs = |_: &&String| visits.set(visits.get() + 1);
    let mut queue = ids.iter().cloned().collect();
    assert_eq!(super::next_prefetch(&mut queue, &agents, &timelines, ids.iter().inspect(tabs)), None);
    assert_eq!(visits.get(), 0);
    assert!(queue.is_empty());

    for tl in timelines.values_mut() {
        tl.current = false;
    }
    queue.extend(ids.iter().cloned());
    let open = &ids[128..];
    let next = super::next_prefetch(&mut queue, &agents, &timelines, open.iter().inspect(tabs));
    assert_eq!(next.as_ref(), Some(&ids[128]));
    assert!(visits.get() <= 9 * open.len());
    assert!(queue.iter().eq(&ids[129..]));

    // An in-flight request leaves the queue intact. Recheck tab membership on the next call.
    timelines.get_mut(&ids[128]).unwrap().fetching = true;
    assert_eq!(super::next_prefetch(&mut queue, &agents, &timelines, ids.iter()), None);
    assert!(queue.iter().eq(&ids[129..]));
    timelines.get_mut(&ids[128]).unwrap().fetching = false;
    timelines.remove(&ids[170]);
    let next = super::next_prefetch(&mut queue, &agents, &timelines, std::iter::empty());
    assert_eq!(next.as_ref(), Some(&ids[170]));
    assert!(queue.iter().eq(&ids[171..]));
}

#[test]
fn likely_conversations_load_ahead_one_at_a_time() {
    let (cmd_tx, mut sent) = tokio::sync::mpsc::unbounded_channel();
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
    state.on_agents = OnAgents::Nothing;
    let agent = |id: &str, status: &str, updated: &str| {
        let snapshot = AgentSnapshot {
            id: id.into(),
            status: status.into(),
            updated_at: Some(updated.into()),
            ..Default::default()
        };
        (snapshot, None)
    };
    let agents = vec![
        agent("old", "idle", "2026-12-01T10:00:00Z"),
        agent("new", "idle", "2026-12-02T10:00:00Z"),
        agent("busy", "running", "2026-11-01T10:00:00Z"),
    ];
    events.send(DaemonEvent::AgentsSnapshot(agents)).unwrap();
    let mut order = Vec::new();
    for _ in 0..4 {
        state.drain_daemon_events(&ctx);
        let (fetched, _) = requests(&mut sent);
        assert!(fetched.len() <= 1);
        for agent_id in fetched {
            order.push(agent_id.clone());
            events.send(DaemonEvent::TimelineLoaded { prepared: None, agent_id, page: page(1, 2, false) }).unwrap();
        }
    }
    assert_eq!(order, ["busy", "new", "old"]);

    // Opening one shows what is there and asks for what it missed. Returning to it does neither.
    state.select_agent("old".into());
    assert_eq!(texts(&state.timelines["old"]), ["1", "2"]);
    assert_eq!(requests(&mut sent), (vec!["old".into()], Some(vec!["old".into()])));
    events.send(DaemonEvent::TimelineLoaded { prepared: None, agent_id: "old".into(), page: page(1, 3, false) }).unwrap();
    state.drain_daemon_events(&ctx);
    state.select_agent("new".into());
    requests(&mut sent);
    state.select_agent("old".into());
    assert_eq!(requests(&mut sent), (vec![], None));
}

#[test]
fn compactions_mark_the_context_bar_from_live_entries_and_from_the_history() {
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
    let agent = |id: &str, provider: &str, used: u64| -> AgentSnapshot {
        serde_json::from_value(json!({
            "id": id, "provider": provider, "model": "m",
            "lastUsage": {"contextWindowUsedTokens": used, "contextWindowMaxTokens": 272_000}
        }))
        .unwrap()
    };
    let codex = agent("a", "codex", 240_000);
    let claude = agent("b", "claude", 1_000);
    let grok = |used| AgentSnapshot {
        status: "running".into(),
        updated_at: Some("2026-12-28T10:00:00Z".into()),
        ..agent("c", "grok", used)
    };
    let agents = vec![(codex.clone(), None), (claude.clone(), None), (grok(100_000), None)];
    events.send(DaemonEvent::AgentsSnapshot(agents)).unwrap();
    for (status, second) in [("loading", 1), ("completed", 2)] {
        let live = LiveItem::new(
            item(json!({"type": "compaction", "status": status})),
            format!("2026-12-28T10:00:0{second}Z"),
            None,
        );
        events.send(DaemonEvent::TimelineStreamItem { agent_id: "a".into(), live }).unwrap();
    }
    let entry = serde_json::from_value(json!({
        "provider": "claude",
        "item": {"type": "compaction", "status": "completed", "trigger": "auto", "preTokens": 167_000},
        "timestamp": "2026-12-28T10:00:00Z", "seqStart": 1, "seqEnd": 1
    }))
    .unwrap();
    let page = TimelinePage {
        entries: vec![entry],
        is_older: false,
        start: None,
        end: None,
        has_older: false,
    };
    events.send(DaemonEvent::TimelineLoaded { prepared: None, agent_id: "b".into(), page }).unwrap();
    state.drain_daemon_events(&ctx);

    // Unopened agent whose provider doesn't report compaction.
    for used in [200_000, 30_000] {
        events.send(DaemonEvent::AgentUpsert(grok(used), None)).unwrap();
    }
    state.drain_daemon_events(&ctx);

    assert_eq!(compaction::point(&codex), Some(compaction::Point::Seen(240_000)));
    assert_eq!(compaction::point(&claude), Some(compaction::Point::Seen(167_000)));
    assert_eq!(compaction::point(&agent("d", "grok", 1)), Some(compaction::Point::Seen(200_000)));
}
