use crate::client::{DaemonClientHandle, DaemonEvent, UiCommand};
use crate::config::AppConfig;
use crate::protocol::PermissionAnswer;
use crate::state::{AgentEntry, AppState, OnAgents};
use crate::theme::ThemeKind;
use serde_json::json;

#[test]
fn yolo_mode_warns_first_then_auto_approves_permissions_without_touching_questions() {
    let ctx = egui::Context::default();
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
    state.on_agents = OnAgents::Nothing;
    let req = |id: &str, kind: &str| -> crate::protocol::AgentPermissionRequest {
        serde_json::from_value(json!({
            "id": id,
            "kind": kind,
            "name": if kind == "question" { "AskUserQuestion" } else { "Bash" },
        }))
        .unwrap()
    };
    let snap = crate::protocol::AgentSnapshot {
        id: "a1".into(),
        pending_permissions: Some(vec![req("pending-tool", "tool"), req("pending-q", "question")]),
        ..Default::default()
    };
    state.agents.insert("a1".into(), AgentEntry::from_snapshot(snap, None));

    let take_responses = |sent: &mut tokio::sync::mpsc::UnboundedReceiver<UiCommand>| {
        std::iter::from_fn(|| sent.try_recv().ok())
            .filter_map(|cmd| match cmd {
                UiCommand::RespondPermission { agent_id, request_id, answer } => {
                    Some((agent_id, request_id, answer))
                }
                _ => None,
            })
            .collect::<Vec<_>>()
    };

    // Toggling on opens a warning without enabling immediately.
    state.request_toggle_yolo_mode();
    assert!(state.yolo_confirm_open);
    assert!(!state.yolo_mode);
    assert_eq!(state.pending_approvable_permission_count(), 1);
    assert!(take_responses(&mut sent).is_empty());

    // Confirming enables YOLO mode and approves pending approvals only.
    state.enable_yolo_mode();
    assert!(!state.yolo_confirm_open);
    assert!(state.yolo_mode);
    let responses = take_responses(&mut sent);
    assert_eq!(responses.len(), 1);
    assert!(matches!(
        &responses[0],
        (agent_id, request_id, PermissionAnswer::Allow { .. })
        if agent_id == "a1" && request_id == "pending-tool"
    ));
    let kept: Vec<&str> = state.agents["a1"]
        .snapshot
        .pending_permissions
        .as_deref()
        .unwrap()
        .iter()
        .map(|p| p.id.as_str())
        .collect();
    assert_eq!(kept, vec!["pending-q"]);

    // Re-sending a snapshot with the in-flight request neither re-sends nor re-shows it.
    events
        .send(DaemonEvent::AgentUpsert(
            crate::protocol::AgentSnapshot {
                id: "a1".into(),
                pending_permissions: Some(vec![req("pending-tool", "tool"), req("pending-q", "question")]),
                ..Default::default()
            },
            None,
        ))
        .unwrap();
    state.drain_daemon_events(&ctx);
    assert!(take_responses(&mut sent).is_empty());
    assert_eq!(state.agents["a1"].snapshot.pending_permissions.as_deref().unwrap().len(), 1);

    // Live permission requests are approved immediately; live questions still wait.
    events
        .send(DaemonEvent::PermissionRequested { agent_id: "a1".into(), request: req("live-tool", "tool") })
        .unwrap();
    events
        .send(DaemonEvent::PermissionRequested { agent_id: "a1".into(), request: req("live-q", "question") })
        .unwrap();
    state.drain_daemon_events(&ctx);
    let responses = take_responses(&mut sent);
    assert_eq!(responses.len(), 1);
    assert!(matches!(
        &responses[0],
        (agent_id, request_id, PermissionAnswer::Allow { .. })
        if agent_id == "a1" && request_id == "live-tool"
    ));
    let kept: Vec<&str> = state.agents["a1"]
        .snapshot
        .pending_permissions
        .as_deref()
        .unwrap()
        .iter()
        .map(|p| p.id.as_str())
        .collect();
    assert_eq!(kept, vec!["pending-q", "live-q"]);

    // An agent in a sandbox asks for what is outside of it, which is not for YOLO mode to answer.
    let mut case = crate::bug_reports::Case::default();
    let run = case.run.insert(crate::bug_reports::Run::of("kept-in"));
    run.confined = true;
    state.bug_reports = crate::bug_reports::BugReports::with(vec![case], Vec::new(), Vec::new());
    let snap = crate::protocol::AgentSnapshot {
        id: "kept-in".into(),
        pending_permissions: Some(vec![req("outside", "tool")]),
        ..Default::default()
    };
    events.send(DaemonEvent::AgentUpsert(snap, None)).unwrap();
    events
        .send(DaemonEvent::PermissionRequested { agent_id: "kept-in".into(), request: req("outside-2", "tool") })
        .unwrap();
    state.drain_daemon_events(&ctx);
    assert!(take_responses(&mut sent).is_empty());
    assert_eq!(state.agents["kept-in"].snapshot.pending_permissions.as_deref().unwrap().len(), 2);
    assert_eq!(state.pending_approvable_permission_count(), 0);

    // Toggling off disables immediately without a dialog and stops auto-approval.
    state.request_toggle_yolo_mode();
    assert!(!state.yolo_mode);
    assert!(!state.yolo_confirm_open);
    events
        .send(DaemonEvent::PermissionRequested { agent_id: "a1".into(), request: req("after-off", "tool") })
        .unwrap();
    state.drain_daemon_events(&ctx);
    assert!(take_responses(&mut sent).is_empty());
    assert!(
        state.agents["a1"]
            .snapshot
            .pending_permissions
            .as_deref()
            .unwrap()
            .iter()
            .any(|p| p.id == "after-off")
    );
}

#[test]
fn switching_hosts_clears_yolo_authority_and_deduplication() {
    let ctx = egui::Context::default();
    let (cmd_tx, mut sent) = tokio::sync::mpsc::unbounded_channel();
    let (events, event_rx) = crossbeam_channel::unbounded();
    let mut state = AppState::new(
        "ws://host-a/ws".into(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::detect(),
        Some(DaemonClientHandle { cmd_tx, event_rx }),
        AppConfig::default(),
    );
    state.on_agents = OnAgents::Nothing;
    let req = |id: &str| -> crate::protocol::AgentPermissionRequest {
        serde_json::from_value(json!({ "id": id, "kind": "tool", "name": "Bash" })).unwrap()
    };
    let take_responses = |sent: &mut tokio::sync::mpsc::UnboundedReceiver<UiCommand>| {
        std::iter::from_fn(|| sent.try_recv().ok())
            .filter(|cmd| matches!(cmd, UiCommand::RespondPermission { .. }))
            .count()
    };

    state.agents.insert(
        "a1".into(),
        AgentEntry::from_snapshot(
            crate::protocol::AgentSnapshot {
                id: "a1".into(),
                pending_permissions: Some(vec![req("req-1")]),
                ..Default::default()
            },
            None,
        ),
    );
    state.enable_yolo_mode();
    assert!(state.yolo_mode);
    assert_eq!(take_responses(&mut sent), 1);

    // Switching hosts clears YOLO authority, pending confirm dialog, and deduplication keys.
    state.yolo_confirm_open = true;
    state.clear_host_state();
    assert!(!state.yolo_mode);
    assert!(!state.yolo_confirm_open);

    // A request with the same agent/request ID on the new host must wait for approval,
    // and must not be silently skipped by stale deduplication if YOLO is later re-enabled.
    events
        .send(DaemonEvent::AgentUpsert(
            crate::protocol::AgentSnapshot {
                id: "a1".into(),
                pending_permissions: Some(vec![req("req-1")]),
                ..Default::default()
            },
            None,
        ))
        .unwrap();
    state.drain_daemon_events(&ctx);
    assert_eq!(take_responses(&mut sent), 0);
    assert_eq!(state.agents["a1"].snapshot.pending_permissions.as_deref().unwrap().len(), 1);

    state.enable_yolo_mode();
    assert_eq!(take_responses(&mut sent), 1);
}
