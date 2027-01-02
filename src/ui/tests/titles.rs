use super::test_ctx_and_state;
use crate::protocol::AgentSnapshot;
use crate::state::{ActiveView, AgentEntry, AppState};
use crate::ui::{APP_TITLE, render_app, window_title};
use egui::{Pos2, Rect, Vec2};

#[test]
fn window_title_formats_workspaces_worktrees_agents_and_views() {
    let (_, mut state) = test_ctx_and_state();
    state.agents.clear();
    state.workspaces.clear();
    state.selected_agent_id = None;
    state.selected_workspace_id = None;

    // Empty fallback.
    assert_eq!(window_title(&state), "hexu");

    // Regular main workspace + agent.
    let main_ws: crate::protocol::WorkspaceDescriptor = serde_json::from_value(serde_json::json!({
        "id": "ws-main",
        "projectDisplayName": "hexu",
        "workspaceDirectory": "/tmp/hexu",
        "workspaceKind": "main",
        "name": "main",
        "branch": "main"
    }))
    .expect("main workspace");
    state.workspaces.insert("ws-main".into(), main_ws);
    state.selected_workspace_id = Some("ws-main".into());
    assert_eq!(window_title(&state), "hexu - hexu");

    let agent = AgentEntry::from_snapshot(
        AgentSnapshot {
            id: "a-main".into(),
            workspace_id: Some("ws-main".into()),
            cwd: "/tmp/hexu".into(),
            title: Some("Investigate bug".into()),
            ..Default::default()
        },
        None,
    );
    state.agents.insert("a-main".into(), agent);
    state.selected_agent_id = Some("a-main".into());
    assert_eq!(window_title(&state), "Investigate bug · hexu - hexu");

    // Git worktree + distinct agent.
    let wt_ws: crate::protocol::WorkspaceDescriptor = serde_json::from_value(serde_json::json!({
        "id": "ws-wt",
        "projectDisplayName": "hexu",
        "workspaceDirectory": "/tmp/worktrees/fix-inbox",
        "workspaceKind": "worktree",
        "name": "fix-inbox",
        "branch": "fix-inbox"
    }))
    .expect("worktree workspace");
    state.workspaces.insert("ws-wt".into(), wt_ws);
    let wt_agent = AgentEntry::from_snapshot(
        AgentSnapshot {
            id: "a-wt".into(),
            workspace_id: Some("ws-wt".into()),
            cwd: "/tmp/worktrees/fix-inbox".into(),
            title: Some("Check red inbox item".into()),
            ..Default::default()
        },
        None,
    );
    state.agents.insert("a-wt".into(), wt_agent);
    state.selected_workspace_id = Some("ws-wt".into());
    state.selected_agent_id = Some("a-wt".into());
    assert_eq!(
        window_title(&state),
        "Check red inbox item · hexu/fix-inbox - hexu"
    );

    // Agent title matching workspace name avoids duplicating it.
    state.agents.get_mut("a-wt").unwrap().snapshot.title = Some("fix-inbox".into());
    assert_eq!(window_title(&state), "hexu/fix-inbox - hexu");

    // Long agent title is truncated cleanly while keeping workspace and app name intact,
    // without leaving trailing whitespace before the ellipsis.
    state.agents.get_mut("a-wt").unwrap().snapshot.title =
        Some("1234567890123456789012345678901234567890123456 more text here".into());
    let spaced_long = window_title(&state);
    assert!(spaced_long.starts_with("1234567890123456789012345678901234567890123456…"));
    assert!(!spaced_long.contains(" …"));

    state.agents.get_mut("a-wt").unwrap().snapshot.title =
        Some("This is an extraordinarily verbose agent session title that exceeds the limit".into());
    let long_title = window_title(&state);
    assert!(long_title.contains('…'));
    assert!(long_title.ends_with(" · hexu/fix-inbox - hexu"));

    // Workspace-scoped Terminal, Browser & Desktop views include active worktree (or remote host).
    state.active_view = ActiveView::Terminal;
    assert_eq!(window_title(&state), "Terminal · hexu/fix-inbox - hexu");
    state.active_view = ActiveView::Browser;
    assert_eq!(window_title(&state), "Browser · hexu/fix-inbox - hexu");
    state.active_view = ActiveView::Cua;
    assert_eq!(window_title(&state), "Desktop · hexu/fix-inbox - hexu");

    // Remote Desktop tab includes the remote host name, never any query token.
    let prev_url = state.daemon_url.clone();
    let prev_conn = std::mem::replace(
        &mut state.connection,
        crate::state::ConnectionState::Connected(crate::protocol::ServerInfo {
            hostname: "gpu-remote".into(),
            ..Default::default()
        }),
    );
    state.daemon_url = "wss://gpu-remote.example.com:6767/ws?token=secret123".into();
    assert_eq!(window_title(&state), "Desktop · gpu-remote - hexu");
    assert!(!window_title(&state).contains("secret123"));
    state.daemon_url = prev_url;
    state.connection = prev_conn;

    // Non-workspace views show view name.
    state.active_view = ActiveView::Settings;
    assert_eq!(window_title(&state), "Settings - hexu");
    state.active_view = ActiveView::Processes;
    assert_eq!(window_title(&state), "Resources - hexu");
    state.active_view = ActiveView::Sweep;
    assert_eq!(window_title(&state), "Sweep - hexu");
    state.active_view = ActiveView::NewWorkspace;
    state.new_workspace.workspace_id = None;
    assert_eq!(window_title(&state), "New workspace - hexu");

    // Vibe Mode takes precedence.
    state.vibe.active = true;
    assert_eq!(window_title(&state), "Vibe Mode - hexu");
}

#[test]
fn window_title_emits_viewport_command_only_when_title_changes() {
    let (ctx, mut state) = test_ctx_and_state();
    state.agents.clear();
    state.workspaces.clear();
    state.selected_agent_id = None;
    state.selected_workspace_id = None;
    state.last_window_title = APP_TITLE.to_owned();

    let mut time = 0.0;
    let mut run_titles = |state: &mut AppState| -> Vec<String> {
        time += 1.0 / 60.0;
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0))),
            time: Some(time),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| render_app(ui, state));
        out.textures_delta.clear();
        out.viewport_output
            .values()
            .flat_map(|vp| vp.commands.iter())
            .filter_map(|cmd| match cmd {
                egui::ViewportCommand::Title(t) => Some(t.clone()),
                _ => None,
            })
            .collect()
    };

    // Initial state matches APP_TITLE ("hexu"), so no redundant ViewportCommand::Title is sent.
    assert!(run_titles(&mut state).is_empty());

    // Switching to a worktree + agent emits exactly one Title command.
    let wt_ws: crate::protocol::WorkspaceDescriptor = serde_json::from_value(serde_json::json!({
        "id": "ws-wt",
        "projectDisplayName": "hexu",
        "workspaceDirectory": "/tmp/worktrees/fix-inbox",
        "workspaceKind": "worktree",
        "name": "fix-inbox",
        "branch": "fix-inbox"
    }))
    .expect("worktree");
    state.workspaces.insert("ws-wt".into(), wt_ws);
    let agent = AgentEntry::from_snapshot(
        AgentSnapshot {
            id: "a1".into(),
            workspace_id: Some("ws-wt".into()),
            cwd: "/tmp/worktrees/fix-inbox".into(),
            title: Some("Fix header".into()),
            ..Default::default()
        },
        None,
    );
    state.agents.insert("a1".into(), agent);
    state.select_agent("a1".into());
    assert_eq!(
        run_titles(&mut state),
        vec!["Fix header · hexu/fix-inbox - hexu".to_owned()]
    );

    // Subsequent unchanged frames emit zero Title commands.
    assert!(run_titles(&mut state).is_empty());
    assert!(run_titles(&mut state).is_empty());

    // Switching to Settings emits one Title command, then stays quiet.
    state.open_view(ActiveView::Settings);
    assert_eq!(run_titles(&mut state), vec!["Settings - hexu".to_owned()]);
    assert!(run_titles(&mut state).is_empty());
}

#[test]
fn window_title_normalizes_multiline_agent_titles_and_ignores_blank_titles() {
    let (_, mut state) = test_ctx_and_state();
    state.agents.clear();
    state.workspaces.clear();
    state.selected_agent_id = None;
    state.selected_workspace_id = None;

    let ws: crate::protocol::WorkspaceDescriptor = serde_json::from_value(serde_json::json!({
        "id": "ws-main",
        "projectDisplayName": "hexu",
        "workspaceDirectory": "/tmp/hexu",
        "workspaceKind": "main",
        "name": "main"
    }))
    .expect("workspace");
    state.workspaces.insert("ws-main".into(), ws);
    state.selected_workspace_id = Some("ws-main".into());

    let agent = AgentEntry::from_snapshot(
        AgentSnapshot {
            id: "a-multi".into(),
            workspace_id: Some("ws-main".into()),
            cwd: "/tmp/hexu".into(),
            title: Some("Fix\n\ttitle   whitespace".into()),
            ..Default::default()
        },
        None,
    );
    state.agents.insert("a-multi".into(), agent);
    state.selected_agent_id = Some("a-multi".into());
    assert_eq!(window_title(&state), "Fix title whitespace · hexu - hexu");

    // Control-only title collapses to empty without leaving a dangling separator.
    state.agents.get_mut("a-multi").unwrap().snapshot.title = Some("\x00\x07".into());
    assert_eq!(window_title(&state), "hexu - hexu");

    // Workspace and project names with newlines or control characters collapse to single line.
    let messy_ws: crate::protocol::WorkspaceDescriptor = serde_json::from_value(serde_json::json!({
        "id": "ws-messy",
        "projectDisplayName": "my\nproject\tname",
        "workspaceDirectory": "/tmp/messy",
        "workspaceKind": "worktree",
        "name": "feat/\r\nbranch\x07",
        "branch": "feat/branch"
    }))
    .expect("messy workspace");
    state.workspaces.insert("ws-messy".into(), messy_ws);
    state.selected_workspace_id = Some("ws-messy".into());
    state.selected_agent_id = None;
    let cleaned = window_title(&state);
    assert_eq!(cleaned, "my project name/feat/ branch - hexu");
    assert!(!cleaned.chars().any(char::is_control));
}
