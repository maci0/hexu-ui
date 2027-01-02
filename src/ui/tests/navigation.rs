use super::{click_at, key_press, run_pass, shapes_and_page, test_ctx_and_state};
use crate::config::AppConfig;
use crate::protocol::AgentSnapshot;
use crate::state::{ActiveView, AgentEntry, AppState, ConnectionState};
use crate::theme::ThemeKind;
use crate::ui::sidebar::BAR_HEIGHT;
use crate::ui::{accept_slow_clicks, titlebar};
use egui::{Key, Modifiers, Vec2};

#[test]
fn the_foot_of_the_sidebar_shows_the_icons_of_compiled_plugins() {
    let (ctx, mut state) = test_ctx_and_state();
    state.config.experimental_aot_plugins = true;
    let icon = |id: &str, badge: &str| {
        serde_json::json!({ "id": id, "tree": {
            "kind": "pill", "icon": "Zap", "label": id, "actionId": "p_0", "active": true,
            "badge": badge, "tone": "warning",
        } })
    };
    let yolo = serde_json::json!({ "footerIcons": [icon("yolo", "29m")] });
    state.aot_plugins.show_output("paseo-yolo", yolo.clone());
    let badge = |state: &mut AppState, text: &str| {
        run_pass(&ctx, state, Vec::new());
        shapes_and_page(state, &ctx).0.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(t) if t.galley.text() == text => Some(t.pos),
            _ => None,
        })
    };
    assert_eq!(badge(&mut state, "29m"), None, "the built-in switch is there instead");
    // The built-in switch unloaded the plugin.
    state.config.builtin_plugin_uis.yolo = false;
    state.aot_plugins.show_output("paseo-yolo", yolo);
    let at = badge(&mut state, "29m").expect("the plugin's icon");
    let inset = if titlebar::is_active(&state) { titlebar::RESIZE_BORDER } else { 0.0 };
    assert!(
        at.x < inset + state.left_sidebar_width - 100.0 && at.y > 780.0 - inset,
        "{at:?}"
    );

    // Icons without room stay away from the app's own buttons.
    let many: Vec<_> = (0..30).map(|n| icon(&format!("i{n}"), &format!("n{n}"))).collect();
    state.aot_plugins.show_output("many", serde_json::json!({ "footerIcons": many }));
    assert!(badge(&mut state, "n0").is_some());
    assert_eq!(badge(&mut state, "n29"), None);
    state.config.disabled_plugin_uis.insert("paseo-yolo".into());
    assert_eq!(badge(&mut state, "29m"), None);
}

#[test]
fn the_sortie_pill_opens_the_workspace_tab_and_rejects_other_workspaces() {
    let (ctx, mut state) = test_ctx_and_state();
    state.show_right_explorer = false;
    state.config.experimental_aot_plugins = true;
    state.connection = ConnectionState::Connected(Default::default());
    state.selected_workspace_id = Some("selected".into());
    state.plugins.push(crate::plugins::PluginListItem {
        id: "sortie".into(),
        enabled: true,
        status: "running".into(),
        ..Default::default()
    });
    state.composer_text = "Keep this draft".into();
    let screen = |workspace, label| serde_json::json!({"screens": [{
        "id": "sessions", "workspaceScoped": true, "workspaceId": workspace,
        "tree": {"kind": "text", "text": label}
    }]});
    state.aot_plugins.show_output("sortie", screen("different", "Wrong sessions"));
    run_pass(&ctx, &mut state, Vec::new());
    let texts = |state: &mut AppState, name: &str| {
        shapes_and_page(state, &ctx).0.into_iter().find_map(|shape| match shape.shape {
            egui::Shape::Text(t) if t.galley.text() == name => {
                Some(t.pos + t.galley.size() * 0.5)
            }
            _ => None,
        })
    };
    assert!(state.sortie_available());
    assert!(
        texts(&mut state, "Sortie").is_none(),
        "idle Sortie must not render a composer pill"
    );
    state.handle_plugin_rpc_response(
        "sortie",
        "sessions.list",
        false,
        serde_json::json!({
            "workspace": { "id": "selected" },
            "pending": false,
            "snapshot": { "sessions": [{ "id": "s-1", "machine": "running" }] }
        }),
    );
    run_pass(&ctx, &mut state, Vec::new());
    let pill = texts(&mut state, "Sortie · 1 running").expect("the active Sortie composer pill");
    assert!(pill.x > state.left_sidebar_width && pill.y > 410.0, "{pill:?}");
    click_at(&ctx, &mut state, pill);
    assert!(state.show_right_explorer);
    assert_eq!(state.explorer.active_tab, crate::state::ExplorerTab::Sortie);
    assert_eq!(state.active_view, ActiveView::Conversation);
    assert_eq!(state.composer_text, "Keep this draft");
    assert_eq!(state.sortie_explorer_workspace(), Some("selected"));
    assert!(texts(&mut state, "Loading workspace sessions").is_some());
    assert!(texts(&mut state, "Wrong sessions").is_none());
    state.aot_plugins.show_output("sortie", screen("selected", "Workspace sessions"));
    state.changes.pane(crate::pane::Pane::Explorer);
    run_pass(&ctx, &mut state, Vec::new());
    assert!(texts(&mut state, "Workspace sessions").is_some());
}

#[test]
fn disabling_builtin_plugin_uis_leaves_disabled_views_and_blocks_alias_completion() {
    let (ctx, mut state) = test_ctx_and_state();
    for name in ["fix", "fmt"] {
        state.aliases.aliases.insert(name.into(), "Do it".into());
    }

    // Disabling individual built-in plugin UIs exits those views immediately.
    state.active_view = ActiveView::Subscriptions;
    state.config.builtin_plugin_uis.subscriptions = false;
    run_pass(&ctx, &mut state, Vec::new());
    assert_eq!(state.active_view, ActiveView::Conversation);

    state.active_view = ActiveView::Cleanup;
    state.config.builtin_plugin_uis.cleanup = false;
    run_pass(&ctx, &mut state, Vec::new());
    assert_eq!(state.active_view, ActiveView::Conversation);

    state.active_view = ActiveView::Tasks;
    state.config.builtin_plugin_uis.enabled = false;
    run_pass(&ctx, &mut state, Vec::new());
    assert_eq!(state.active_view, ActiveView::Tasks);
    assert!(state.config.timeline_tasks.use_kanban_board());
    assert!(state.config.timeline_tasks.use_block_details());
    assert!(state.config.timeline_tasks.use_agent_steps().is_some());
    assert!(state.config.timeline_tasks.use_sidebar_tasks_card());
    state.config.builtin_plugin_uis.enabled = true;

    // Disabling built-in Aliases leaves the Aliases view and disables slash autocomplete.
    state.active_view = ActiveView::Aliases;
    state.config.builtin_plugin_uis.aliases = false;
    run_pass(&ctx, &mut state, Vec::new());
    assert_eq!(state.active_view, ActiveView::Conversation);

    state.active_view = ActiveView::NewWorkspace;
    state.new_workspace.cwd.clear();
    state.focus_composer = true;
    for _ in 0..4 {
        run_pass(&ctx, &mut state, Vec::new());
    }
    run_pass(&ctx, &mut state, vec![egui::Event::Text("/f".into())]);
    run_pass(&ctx, &mut state, key_press(Key::ArrowDown));
    run_pass(&ctx, &mut state, key_press(Key::Enter));
    assert_eq!(state.new_workspace.prompt, "/f");
}

#[test]
fn builtin_plugin_uis_master_switch_gates_all_plugins() {
    let mut cfg = crate::config::BuiltinPluginUisConfig::default();
    assert!(cfg.use_subscriptions());
    assert!(cfg.use_aliases());
    assert!(cfg.use_cleanup());
    assert!(cfg.use_daybreak());
    assert!(cfg.use_nested_workspaces());

    cfg.enabled = false;
    assert!(!cfg.use_subscriptions());
    assert!(!cfg.use_aliases());
    assert!(!cfg.use_cleanup());
    assert!(!cfg.use_daybreak());
    assert!(!cfg.use_nested_workspaces());
}

#[test]
fn tool_categories_fold_independently_without_closing_the_page() {
    let (ctx, mut state) = test_ctx_and_state();
    state.tools_open = true;
    state.active_view = ActiveView::Skills;
    let position = |state: &mut AppState, label: &str| {
        let (shapes, _) = shapes_and_page(state, &ctx);
        shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(t) if t.galley.text() == label && t.pos.x < state.left_sidebar_width => {
                Some(t.pos + t.galley.size() * 0.5)
            }
            _ => None,
        })
    };
    run_pass(&ctx, &mut state, Vec::new());
    let title = position(&mut state, "Skills & shortcuts").unwrap();
    click_at(&ctx, &mut state, title);
    assert!(position(&mut state, "Skills").is_none());
    assert!(position(&mut state, "Schedules").is_some());
    assert_eq!(state.active_view, ActiveView::Skills);
    let work = position(&mut state, "Work & automation").unwrap();
    click_at(&ctx, &mut state, work);
    assert!(position(&mut state, "Schedules").is_none());
    let title = position(&mut state, "Skills & shortcuts").unwrap();
    click_at(&ctx, &mut state, title);
    assert!(position(&mut state, "Skills").is_some());
    assert!(position(&mut state, "Schedules").is_none());
    click_at(&ctx, &mut state, work);
    assert!(position(&mut state, "Schedules").is_some());
}

#[test]
fn tool_groups_keep_one_gap_when_the_middle_group_is_hidden() {
    let (ctx, mut state) = test_ctx_and_state();
    state.tools_open = true;
    let positions = |state: &mut AppState| {
        run_pass(&ctx, state, Vec::new());
        let (shapes, _) = shapes_and_page(state, &ctx);
        ["Tasks", "Schedules", "Agent Arena", "Skills", "Agent graph"].map(|label| {
            shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Text(t) if t.galley.text() == label => Some(t.pos.y.round()),
                _ => None,
            })
        })
    };
    let [tasks, schedules, arena, skills, _] = positions(&mut state);
    let pitch = schedules.unwrap() - tasks.unwrap();
    let boundary = skills.unwrap() - arena.unwrap();
    assert!(boundary > pitch && pitch > 0.0);
    for id in ["hexu-ui-skills", "paseo-alias"] {
        state.config.builtin_plugin_uis.set_builtin_for(id, false);
    }
    state.changes.everything();
    let [_, _, arena, skills, graph] = positions(&mut state);
    assert!(skills.is_none());
    assert_eq!(graph.unwrap() - arena.unwrap(), boundary);
}

#[test]
fn skills_appears_once_under_skills_and_shortcuts_without_moving_tools() {
    let (ctx, mut state) = test_ctx_and_state();
    state.tools_open = false;
    let position = |state: &mut AppState, label: &str| {
        let (shapes, _) = shapes_and_page(state, &ctx);
        let mut matches = shapes.iter().filter_map(|shape| match &shape.shape {
            egui::Shape::Text(t) if t.galley.text() == label && t.pos.x < state.left_sidebar_width => {
                Some(t.pos + t.galley.size() * 0.5)
            }
            _ => None,
        });
        let first = matches.next();
        assert!(matches.next().is_none(), "duplicate sidebar row {label}");
        first
    };
    run_pass(&ctx, &mut state, Vec::new());
    let tools = position(&mut state, "Tools").expect("Tools");
    assert!(position(&mut state, "Skills").is_none());
    click_at(&ctx, &mut state, tools);
    assert_eq!(position(&mut state, "Tools"), Some(tools));
    let group = position(&mut state, "Skills & shortcuts").unwrap();
    let skills = position(&mut state, "Skills").unwrap();
    assert!(tools.y < group.y && group.y < skills.y);
    click_at(&ctx, &mut state, skills);
    assert_eq!(state.active_view, ActiveView::Skills);
    click_at(&ctx, &mut state, tools);
    assert_eq!(position(&mut state, "Tools"), Some(tools));
    assert!(position(&mut state, "Skills").is_none());
}

#[test]
fn a_built_in_page_has_a_sidebar_row_until_it_is_turned_off() {
    let (ctx, mut state) = test_ctx_and_state();
    state.tools_open = true;
    let has_row = |state: &mut AppState, label: &str| {
        run_pass(&ctx, state, Vec::new());
        let (shapes, _) = shapes_and_page(state, &ctx);
        shapes.iter().any(|shape| {
            matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == label)
        })
    };
    for (id, label, view) in [
        ("hexu-ui-skills", "Skills", ActiveView::Skills),
        ("hexu-ui-schedules", "Schedules", ActiveView::Schedules),
        ("hexu-ui-agent-graph", "Agent graph", ActiveView::AgentGraph),
        ("hexu-ui-agent-arena", "Agent Arena", ActiveView::Arena),
        ("hexu-ui-resources", "Resources", ActiveView::Processes),
        ("hexu-ui-map", "Map", ActiveView::Map),
        ("hexu-ui-sweep", "Sweep", ActiveView::Sweep),
        ("hexu-ui-import-sessions", "Import sessions", ActiveView::ImportSessions),
    ] {
        assert!(has_row(&mut state, label), "{label}");
        state.active_view = view;
        state.config.builtin_plugin_uis.set_builtin_for(id, false);
        state.changes.everything();
        assert!(!has_row(&mut state, label), "{label}");
        assert_eq!(state.active_view, ActiveView::Conversation, "{label}");
    }
}

#[test]
fn sidebar_schedules_entrance_opens_standing_schedules_view() {
    let (ctx, mut state) = test_ctx_and_state();
    state.tools_open = true;
    state.schedules.loaded = true;
    state.schedules.items = vec![
        crate::protocol::ScheduleSummary {
            id: "sched-1".into(),
            name: Some("Watch CI".into()),
            prompt: "Check the PR status".into(),
            cadence: crate::protocol::ScheduleCadence::Every { every_ms: 300_000 },
            target: crate::protocol::ScheduleTarget::Agent {
                agent_id: "agent-0".into(),
            },
            status: "active".into(),
            created_at: "2026-12-28T00:00:00Z".into(),
            updated_at: "2026-12-28T00:00:00Z".into(),
            next_run_at: Some("2026-12-28T10:05:00Z".into()),
            last_run_at: None,
            paused_at: None,
            expires_at: None,
            max_runs: None,
            workspace_id: None,
        },
        crate::protocol::ScheduleSummary {
            id: "sched-2".into(),
            name: Some("Daily review".into()),
            prompt: "Summarize open issues".into(),
            cadence: crate::protocol::ScheduleCadence::Cron {
                expression: "0 9 * * 1-5".into(),
                timezone: Some("UTC".into()),
            },
            target: crate::protocol::ScheduleTarget::NewAgent {
                config: crate::protocol::ScheduleNewAgentConfig {
                    provider: "claude".into(),
                    cwd: "/tmp/repo".into(),
                    ..Default::default()
                },
            },
            status: "paused".into(),
            created_at: "2026-12-27T00:00:00Z".into(),
            updated_at: "2026-12-28T00:00:00Z".into(),
            next_run_at: None,
            last_run_at: Some("2026-12-27T09:00:00Z".into()),
            paused_at: Some("2026-12-28T00:00:00Z".into()),
            expires_at: None,
            max_runs: None,
            workspace_id: None,
        },
    ];

    run_pass(&ctx, &mut state, Vec::new());
    let (shapes, _) = shapes_and_page(&mut state, &ctx);
    let schedules_pos = shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.text() == "Schedules" => {
                Some(text.pos + Vec2::new(20.0, 6.0))
            }
            _ => None,
        })
        .expect("left sidebar should show a Schedules entrance");

    run_pass(
        &ctx,
        &mut state,
        vec![egui::Event::PointerButton {
            pos: schedules_pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        }],
    );
    run_pass(
        &ctx,
        &mut state,
        vec![egui::Event::PointerButton {
            pos: schedules_pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }],
    );
    assert_eq!(state.active_view, ActiveView::Schedules);

    let (shapes, _) = shapes_and_page(&mut state, &ctx);
    let texts: Vec<&str> = shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) => Some(text.galley.text()),
            _ => None,
        })
        .collect();
    assert!(texts.iter().any(|t| *t == "Watch CI"), "should render heartbeat title");
    assert!(texts.iter().any(|t| *t == "Daily review"), "should render schedule title");
}

#[test]
fn builtin_schedule_view_runs_with_plugin_ui_disabled_and_failed_pause_restores_state() {
    use crate::client::{DaemonClientHandle, DaemonEvent, UiCommand};
    use crate::config::PluginUiMode;
    use crate::plugins::PluginListItem;
    use crate::state::ScheduleDerivedState;

    let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, event_rx) = crossbeam_channel::unbounded();
    let ctx = egui::Context::default();
    accept_slow_clicks(&ctx);
    let mut state = AppState::new(
        "ws://127.0.0.1:6767/ws".into(),
        None,
        ThemeKind::PaseoDark,
        fastframe_text::detect(),
        Some(DaemonClientHandle { cmd_tx, event_rx }),
        AppConfig {
            experimental_aot_plugins: true,
            ..AppConfig::default()
        },
    );
    state.plugins.push(PluginListItem {
        id: "paseo-subscriptions".into(),
        enabled: true,
        status: "running".into(),
        ..Default::default()
    });
    state.plugins.push(PluginListItem {
        id: "custom-timer-plugin".into(),
        enabled: true,
        status: "running".into(),
        ..Default::default()
    });
    // Disable plugin UI components only while keeping both daemon plugin backends running.
    state
        .config
        .set_plugin_ui_mode("paseo-subscriptions", PluginUiMode::BuiltIn);
    state
        .config
        .set_plugin_ui_mode("custom-timer-plugin", PluginUiMode::Off);
    assert!(state.has_plugin("paseo-subscriptions"));
    assert!(state.has_plugin("custom-timer-plugin"));
    assert!(!state.lists_compiled("paseo-subscriptions"));
    assert!(!state.lists_compiled("custom-timer-plugin"));

    state.schedules.loaded = true;
    state.schedules.items = vec![crate::protocol::ScheduleSummary {
        id: "sched-1".into(),
        name: Some("Watch CI".into()),
        prompt: "Check the PR status".into(),
        cadence: crate::protocol::ScheduleCadence::Every { every_ms: 300_000 },
        target: crate::protocol::ScheduleTarget::NewAgent {
            config: crate::protocol::ScheduleNewAgentConfig {
                provider: "claude".into(),
                cwd: "/tmp/repo".into(),
                ..Default::default()
            },
        },
        status: "active".into(),
        created_at: "2026-12-28T00:00:00Z".into(),
        updated_at: "2026-12-28T00:00:00Z".into(),
        next_run_at: Some("2026-12-28T10:05:00Z".into()),
        last_run_at: None,
        paused_at: None,
        expires_at: None,
        max_runs: None,
        workspace_id: None,
    }];
    state.open_view(ActiveView::Schedules);
    run_pass(&ctx, &mut state, Vec::new());
    assert_eq!(state.active_view, ActiveView::Schedules);

    // Initiate pause -> enters pending state and sends PauseSchedule RPC.
    state.pause_schedule("sched-1".into());
    assert!(state.schedules.pending_actions.contains("sched-1"));
    let sent_pause = std::iter::from_fn(|| cmd_rx.try_recv().ok())
        .any(|cmd| matches!(cmd, UiCommand::PauseSchedule { schedule_id } if schedule_id == "sched-1"));
    assert!(sent_pause, "pause_schedule should send PauseSchedule RPC");
    run_pass(&ctx, &mut state, Vec::new());

    // Daemon rejects the pause -> pending clears and displayed Active state is restored.
    event_tx
        .send(DaemonEvent::ScheduleActionFailed {
            schedule_id: "sched-1".into(),
            reason: "Pause rejected by daemon".into(),
        })
        .unwrap();
    run_pass(&ctx, &mut state, Vec::new());
    assert!(
        !state.schedules.pending_actions.contains("sched-1"),
        "failed pause must clear pending state"
    );
    assert_eq!(
        state.schedule_derived_state(&state.schedules.items[0]),
        ScheduleDerivedState::Active
    );
    assert_eq!(
        state.toast_text().as_deref(),
        Some("Schedule not changed: Pause rejected by daemon")
    );

    let (shapes, _) = shapes_and_page(&mut state, &ctx);
    let texts: Vec<&str> = shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) => Some(text.galley.text()),
            _ => None,
        })
        .collect();
    assert!(texts.iter().any(|t| *t == "Watch CI"));
    assert!(
        !texts.iter().any(|t| *t == "Paused"),
        "failed pause must not leave Paused displayed"
    );
    assert!(
        texts.iter().any(|t| t.contains("Next run")),
        "failed pause must restore active Next run display"
    );
}

#[test]
fn compact_sidebar_density_tightens_nav_rows_and_project_gaps() {
    let (ctx, mut state) = test_ctx_and_state();
    state.tools_open = true;
    // Leaves the list room for both projects.
    state.sidebar_navigation_height = Some(260.0);
    let snap2 = AgentSnapshot {
        id: "agent-1".into(),
        provider: "claude".into(),
        cwd: "/tmp/other".into(),
        status: "idle".into(),
        title: Some("Other task".into()),
        ..Default::default()
    };
    state
        .agents
        .insert(snap2.id.clone(), AgentEntry::from_snapshot(snap2, None));
    state.rebuild_sorted_agents();
    state.sidebar_tree.mark_dirty();

    let text_y = |shapes: &[egui::epaint::ClippedShape], min_y: f32, label: &str| -> f32 {
        shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.pos.y >= min_y && text.galley.text() == label => {
                    Some(text.pos.y)
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("sidebar text `{label}` not found"))
    };

    state.config.density = crate::config::DensityPreset::Compact;
    run_pass(&ctx, &mut state, Vec::new());
    let (compact_shapes, _) = shapes_and_page(&mut state, &ctx);
    let compact_nav_pitch =
        text_y(&compact_shapes, BAR_HEIGHT, "Schedules") - text_y(&compact_shapes, BAR_HEIGHT, "Tasks");
    let compact_list_top = text_y(&compact_shapes, BAR_HEIGHT, "Workspaces");
    let compact_row_pitch =
        text_y(&compact_shapes, compact_list_top, "Running task") - text_y(&compact_shapes, compact_list_top, "repo");
    let compact_group_step =
        text_y(&compact_shapes, compact_list_top, "repo") - text_y(&compact_shapes, compact_list_top, "Other task");

    state.config.density = crate::config::DensityPreset::Default;
    run_pass(&ctx, &mut state, Vec::new());
    let (default_shapes, _) = shapes_and_page(&mut state, &ctx);
    let default_nav_pitch =
        text_y(&default_shapes, BAR_HEIGHT, "Schedules") - text_y(&default_shapes, BAR_HEIGHT, "Tasks");
    let default_list_top = text_y(&default_shapes, BAR_HEIGHT, "Workspaces");
    let default_row_pitch =
        text_y(&default_shapes, default_list_top, "Running task") - text_y(&default_shapes, default_list_top, "repo");
    let default_group_step =
        text_y(&default_shapes, default_list_top, "repo") - text_y(&default_shapes, default_list_top, "Other task");

    assert!(
        compact_nav_pitch < default_nav_pitch,
        "compact nav pitch {compact_nav_pitch} should be smaller than default {default_nav_pitch}"
    );
    assert!(
        compact_list_top < default_list_top,
        "compact workspace list top {compact_list_top} should sit higher than default {default_list_top}"
    );
    assert!(
        compact_row_pitch < default_row_pitch,
        "compact row pitch {compact_row_pitch} should be smaller than default {default_row_pitch}"
    );
    assert!(
        compact_group_step < default_group_step,
        "compact group step {compact_group_step} should be smaller than default {default_group_step}"
    );
    assert!((compact_nav_pitch - 22.0).abs() <= 1.0, "compact_nav_pitch={compact_nav_pitch}");
    assert!((compact_row_pitch - 22.0).abs() <= 1.0, "compact_row_pitch={compact_row_pitch}");
    assert!((compact_group_step - 24.0).abs() <= 1.0, "compact_group_step={compact_group_step}");
}

#[test]
fn hiding_all_tools_shows_empty_tools_message_with_configure_action() {
    let (ctx, mut state) = test_ctx_and_state();
    state.tools_open = true;
    for category in crate::config::ToolCategory::ALL {
        state.config.sidebar.hidden_categories.insert(category);
    }
    state.changes.everything();
    run_pass(&ctx, &mut state, Vec::new());
    let (shapes, _) = shapes_and_page(&mut state, &ctx);
    let hidden_msg = shapes.iter().find_map(|shape| match &shape.shape {
        egui::Shape::Text(text) if text.galley.text() == "All tools are hidden" => {
            Some(text.visual_bounding_rect())
        }
        _ => None,
    });
    let configure_btn = shapes.iter().find_map(|shape| match &shape.shape {
        egui::Shape::Text(text) if text.galley.text() == "Configure sidebar…" => {
            Some(text.visual_bounding_rect())
        }
        _ => None,
    });
    let msg_rect = hidden_msg.expect("empty tools state message should appear");
    let btn_rect = configure_btn.expect("Configure sidebar action should appear");
    assert!(msg_rect.left() >= 8.0, "empty tools message should be inset: {msg_rect:?}");
    assert!(btn_rect.top() > msg_rect.bottom(), "configure button should sit below message");
}

#[test]
fn pinning_all_visible_tools_shows_pinned_message_in_tools_section() {
    let (ctx, mut state) = test_ctx_and_state();
    state.tools_open = true;
    for category in crate::config::ToolCategory::ALL {
        if category != crate::config::ToolCategory::Skills {
            state.config.sidebar.hidden_categories.insert(category);
        }
    }
    state.config.sidebar.toggle_pin("hexu-ui-skills");
    state.config.sidebar.toggle_pin("alias");
    state.changes.everything();
    run_pass(&ctx, &mut state, Vec::new());
    let (shapes, _) = shapes_and_page(&mut state, &ctx);
    let pinned_msg = shapes.iter().any(|shape| {
        matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == "All tools are pinned above")
    });
    assert!(pinned_msg, "empty tools section should note tools are pinned above");
}
