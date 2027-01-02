use super::{press_with, raw_input, run_pass, shapes_and_page, state_with_workspaces, test_ctx_and_state};
use crate::protocol::AgentSnapshot;
use crate::state::{ActiveView, AgentEntry, AppState};
use crate::ui::render_app;
use egui::{Key, Modifiers, Pos2, Rect, Vec2};

#[test]
fn attention_preview_shows_only_the_first_error_line() {
    let (ctx, mut state) = test_ctx_and_state();
    let snap = AgentSnapshot {
        id: "failure".into(),
        cwd: "/tmp/repo".into(),
        title: Some("Lint".into()),
        status: "error".into(),
        last_error: Some("\n  Missing config\nstack trace".into()),
        ..Default::default()
    };
    state.agents.insert(snap.id.clone(), AgentEntry::from_snapshot(snap, None));
    state.rebuild_sorted_agents();
    state.inbox_open = true;
    run_pass(&ctx, &mut state, Vec::new());
    let (shapes, _) = shapes_and_page(&mut state, &ctx);
    let labels: Vec<_> = shapes.iter().filter_map(|shape| match &shape.shape {
        egui::Shape::Text(t) => Some(t.galley.text()),
        _ => None,
    }).collect();
    assert!(labels.contains(&"Missing config"));
    assert!(!labels.iter().any(|label| label.contains("stack trace")));
}

#[test]
fn attention_shortcut_keeps_the_previous_draft() {
    let (ctx, mut state) = test_ctx_and_state();
    state.composer_text = "unsent".into();
    for (id, status) in [("done", "idle"), ("failure", "error")] {
        let snap = AgentSnapshot {
            id: id.into(),
            cwd: "/tmp/repo".into(),
            status: status.into(),
            requires_attention: Some(true),
            ..Default::default()
        };
        state.agents.insert(id.into(), AgentEntry::from_snapshot(snap, None));
    }
    state.rebuild_sorted_agents();
    state.inbox_open = true;
    state.working_open = true;
    run_pass(&ctx, &mut state, press_with(Key::I, Modifiers::COMMAND | Modifiers::SHIFT));
    assert_eq!(state.selected_agent_id.as_deref(), Some("failure"));
    state.select_agent("agent-0".into());
    assert_eq!(state.composer_text, "unsent");
}

#[test]
fn workspace_restores_the_panel_and_preview() {
    let (_, mut state) = test_ctx_and_state();
    state.sync_explorer_for_selected();
    state.explorer.active_tab = crate::state::ExplorerTab::Files;
    state.explorer.preview_path = Some("notes.txt".into());
    state.agents.get_mut("agent-0").unwrap().snapshot.cwd = "/tmp/other".into();
    state.sync_explorer_for_selected();
    assert!(state.explorer.preview_path.is_none());
    state.explorer.active_tab = crate::state::ExplorerTab::Changes;
    state.agents.get_mut("agent-0").unwrap().snapshot.cwd = "/tmp/repo".into();
    state.sync_explorer_for_selected();
    assert_eq!(state.explorer.active_tab, crate::state::ExplorerTab::Files);
    assert_eq!(state.explorer.preview_path.as_deref(), Some("notes.txt"));
}

#[test]
fn browser_automation_tabs_preserve_workspace_view_and_browser_selection() {
    use crate::browser::{BrowserEvent, BrowserTabSummary};

    let (ctx, mut state) = test_ctx_and_state();
    let (events, receiver) = crossbeam_channel::unbounded();
    state.attach_browser(None, Some(receiver));
    let tab = |id: &str| BrowserTabSummary {
        browser_id: id.into(),
        ..BrowserTabSummary::default()
    };

    events.send(BrowserEvent::TabsChanged(vec![tab("first")])).unwrap();
    state.poll_browser_events(&ctx);
    assert_eq!(state.active_view, ActiveView::Conversation);

    state.open_browser_view();
    events.send(BrowserEvent::TabsChanged(vec![tab("first"), tab("background")])).unwrap();
    state.poll_browser_events(&ctx);
    assert_eq!(state.browser.selected_tab_id.as_deref(), Some("first"));
    assert_eq!(state.browser.tabs.len(), 2);

    events.send(BrowserEvent::TabActivated("background".into())).unwrap();
    state.poll_browser_events(&ctx);
    assert_eq!(state.browser.selected_tab_id.as_deref(), Some("background"));
}

#[test]
fn keys_and_mouse_buttons_go_through_the_visited_workspaces() {
    let (ctx, mut state) = state_with_workspaces();
    for key in [Key::Num1, Key::Num2, Key::Num3] {
        run_pass(&ctx, &mut state, press_with(key, Modifiers::COMMAND));
    }
    assert_eq!(state.selected_workspace_id.as_deref(), Some("w2"), "Ctrl+3 opens the third row");
    run_pass(&ctx, &mut state, press_with(Key::ArrowLeft, Modifiers::ALT));
    assert_eq!(state.selected_workspace_id.as_deref(), Some("w1"));
    let press = |button| {
        let pos = Pos2::new(600.0, 300.0);
        vec![egui::Event::PointerButton { pos, button, pressed: true, modifiers: Modifiers::NONE }]
    };
    run_pass(&ctx, &mut state, press(egui::PointerButton::Extra1));
    assert_eq!(state.selected_workspace_id.as_deref(), Some("w0"));
    run_pass(&ctx, &mut state, press(egui::PointerButton::Extra2));
    run_pass(&ctx, &mut state, press_with(Key::ArrowRight, Modifiers::ALT));
    assert_eq!(state.selected_workspace_id.as_deref(), Some("w2"));
}

#[test]
fn letting_go_of_alt_opens_the_chosen_card() {
    let (ctx, mut state) = state_with_workspaces();
    for id in ["w0", "w1", "w2"] {
        state.select_workspace(id.into());
        run_pass(&ctx, &mut state, Vec::new());
    }
    let hold = |state: &mut AppState, mut events: Vec<egui::Event>, modifiers: Modifiers| {
        events.insert(0, egui::Event::ModifiersChanged(modifiers));
        let input = egui::RawInput { focused: true, ..raw_input(events) };
        ctx.run_ui(input, |ui| render_app(ui, state)).textures_delta.clear();
    };
    let text = state.composer_text.clone();
    let mut press = press_with(Key::Q, Modifiers::ALT);
    press.push(egui::Event::Text("q".into()));
    hold(&mut state, press.clone(), Modifiers::ALT);
    assert_eq!(state.switcher.as_ref().map(|s| (s.ids.join(" "), s.at)), Some(("w2 w1 w0".into(), 1)));
    hold(&mut state, press, Modifiers::ALT);
    assert_eq!(state.selected_workspace_id.as_deref(), Some("w2"), "it waits for Alt");
    hold(&mut state, Vec::new(), Modifiers::NONE);
    assert_eq!(state.selected_workspace_id.as_deref(), Some("w0"));
    assert!(state.switcher.is_none());
    assert_eq!(state.composer_text, text);

    hold(&mut state, press_with(Key::Q, Modifiers::ALT), Modifiers::ALT);
    hold(&mut state, press_with(Key::Escape, Modifiers::ALT), Modifiers::ALT);
    hold(&mut state, Vec::new(), Modifiers::NONE);
    assert_eq!(state.selected_workspace_id.as_deref(), Some("w0"), "Escape cancels");
}

#[test]
fn the_sweep_puts_off_what_is_kept() {
    let (ctx, mut state) = state_with_workspaces();
    state.open_view(ActiveView::Sweep);
    run_pass(&ctx, &mut state, Vec::new());
    ctx.memory_mut(|m| m.stop_text_input());
    assert_eq!(state.quiet_workspaces().len(), 3);
    run_pass(&ctx, &mut state, press_with(Key::K, Modifiers::NONE));
    assert_eq!(state.quiet_workspaces().len(), 2);
    run_pass(&ctx, &mut state, Vec::new());
    run_pass(&ctx, &mut state, press_with(Key::S, Modifiers::NONE));
    assert_eq!((state.quiet_workspaces().len(), state.workspaces.len()), (1, 3));
}

#[test]
fn enter_on_the_map_opens_the_first_match() {
    let (ctx, mut state) = state_with_workspaces();
    state.open_view(ActiveView::Map);
    run_pass(&ctx, &mut state, Vec::new());
    run_pass(&ctx, &mut state, vec![egui::Event::Text("project 1".into())]);
    run_pass(&ctx, &mut state, press_with(Key::Enter, Modifiers::NONE));
    assert_eq!(state.selected_workspace_id.as_deref(), Some("w1"));
    assert_eq!(state.active_view, ActiveView::Conversation);
}

#[test]
fn map_search_shows_no_matches_and_clears_on_escape() {
    let (ctx, mut state) = state_with_workspaces();
    state.open_view(ActiveView::Map);
    run_pass(&ctx, &mut state, Vec::new());
    run_pass(&ctx, &mut state, vec![egui::Event::Text("no-such-workspace".into())]);
    let (shapes, _) = shapes_and_page(&mut state, &ctx);
    let labels: Vec<_> = shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Text(t) => Some(t.galley.text()),
            _ => None,
        })
        .collect();
    assert!(labels.contains(&"No matching workspaces"), "labels={labels:?}");
    assert!(
        !labels.contains(&"First match, opens with Enter"),
        "Enter hint should not appear when nothing matches: {labels:?}"
    );
    run_pass(&ctx, &mut state, press_with(Key::Escape, Modifiers::NONE));
    let (shapes_after, _) = shapes_and_page(&mut state, &ctx);
    let labels_after: Vec<_> = shapes_after
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Text(t) => Some(t.galley.text()),
            _ => None,
        })
        .collect();
    assert!(
        !labels_after.contains(&"No matching workspaces"),
        "Escape should clear search: {labels_after:?}"
    );
}

#[test]
fn floating_overview_card_dismisses_on_escape() {
    let (ctx, mut state) = test_ctx_and_state();
    state.config.content_width = crate::config::ContentWidthPreset::Wide;
    state.overview_over = true;
    let view = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0));
    let input = egui::RawInput {
        screen_rect: Some(view),
        events: press_with(Key::Escape, Modifiers::NONE),
        ..Default::default()
    };
    let mut out = ctx.run_ui(input, |ui| {
        crate::ui::overview::show_overview(ui, &mut state, view);
    });
    out.textures_delta.clear();
    assert!(!state.overview_over, "Escape should dismiss the floating Overview card");
}

#[test]
fn modifier_hold_shows_workspace_badges_after_150ms_and_clears_on_blur() {
    let (ctx, mut state) = test_ctx_and_state();
    for (i, id) in ["ws-1", "ws-2"].into_iter().enumerate() {
        let ws: crate::protocol::WorkspaceDescriptor = serde_json::from_value(serde_json::json!({
            "id": id,
            "projectDisplayName": "repo",
            "workspaceDirectory": format!("/tmp/repo-{i}"),
            "name": format!("Workspace {}", i + 1),
            "branch": format!("branch-{}", i + 1)
        }))
        .unwrap();
        state.workspaces.insert(id.into(), ws);
    }
    state.rebuild_sorted_workspaces();
    state.sidebar_tree.mark_dirty();

    let step = |time: f64, focused: bool, modifiers: Modifiers, mut events: Vec<egui::Event>, st: &mut AppState| {
        events.insert(0, egui::Event::ModifiersChanged(modifiers));
        let input = egui::RawInput {
            time: Some(time),
            focused,
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| render_app(ui, st));
        out.textures_delta.clear();
    };

    // Hold Command/Ctrl at t=1.0 -> not shown yet at t=1.10 (100 ms).
    step(1.0, true, Modifiers::COMMAND, Vec::new(), &mut state);
    assert!(!state.jump_hints.shown);
    step(1.10, true, Modifiers::COMMAND, Vec::new(), &mut state);
    assert!(!state.jump_hints.shown);

    // At t=1.16 (160 ms >= 150 ms) -> badges are shown.
    step(1.16, true, Modifiers::COMMAND, Vec::new(), &mut state);
    assert!(state.jump_hints.shown);

    // Window blur immediately clears badges.
    step(
        1.20,
        false,
        Modifiers::COMMAND,
        vec![egui::Event::WindowFocused(false)],
        &mut state,
    );
    assert!(!state.jump_hints.shown);
}

#[test]
fn workspace_map_empty_state_shows_helpful_subtitle() {
    let (ctx, mut state) = test_ctx_and_state();
    state.connection = crate::state::ConnectionState::Connected(Default::default());
    state.workspaces.clear();
    state.sorted_workspace_ids.clear();
    state.open_view(ActiveView::Map);
    run_pass(&ctx, &mut state, Vec::new());
    let (shapes, _) = shapes_and_page(&mut state, &ctx);
    let labels: Vec<_> = shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Text(t) => Some(t.galley.text()),
            _ => None,
        })
        .collect();
    assert!(labels.contains(&"No workspaces yet"), "labels={labels:?}");
    assert!(
        labels.contains(&"Create a workspace to see it here."),
        "empty map should include guidance subtitle: {labels:?}"
    );
}

#[test]
fn workspace_picker_escape_restores_focus_to_trigger() {
    let (ctx, state) = state_with_workspaces();
    let mut selected = Some("w0".to_owned());
    let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(640.0, 520.0));
    let mut trigger_id = None;
    let mut run = |open: bool, events: Vec<egui::Event>| {
        let input = egui::RawInput {
            screen_rect: Some(screen),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            let popup_id = ui.make_persistent_id("escape_focus_picker");
            if open {
                egui::Popup::open_id(&ctx, popup_id);
            }
            crate::ui::workspace_picker::show(
                ui,
                &state,
                &state.palette,
                "escape_focus_picker",
                260.0,
                &mut selected,
                None,
            );
            trigger_id = Some(popup_id);
        });
        out.textures_delta.clear();
    };
    run(true, Vec::new());
    assert!(egui::Popup::is_any_open(&ctx));
    run(false, press_with(Key::Escape, Modifiers::NONE));
    assert!(!egui::Popup::is_any_open(&ctx));
    assert_eq!(selected.as_deref(), Some("w0"));
    let focused = ctx.memory(|m| m.focused());
    assert!(focused.is_some(), "Escape should restore focus to the picker trigger");
}

#[test]
fn floating_overview_does_not_steal_escape_from_modal_dialog() {
    let (ctx, mut state) = test_ctx_and_state();
    state.config.content_width = crate::config::ContentWidthPreset::Wide;
    state.overview_over = true;
    state.goal_clear_confirm = Some("agent-0".into());
    let view = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0));
    // Prime modal layer on frame 1, then send Escape on frame 2.
    for events in [Vec::new(), press_with(Key::Escape, Modifiers::NONE)] {
        let input = egui::RawInput {
            screen_rect: Some(view),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            crate::ui::dialogs::show_goal_clear_confirm_modal(ui.ctx(), &mut state);
            crate::ui::overview::show_overview(ui, &mut state, view);
        });
        out.textures_delta.clear();
    }
    assert!(
        state.overview_over,
        "Escape while a modal is open must not dismiss the floating Overview card"
    );
}

#[test]
fn map_search_keeps_focus_on_enter_with_no_matches_and_respects_command_center_escape() {
    let (ctx, mut state) = state_with_workspaces();
    state.open_view(ActiveView::Map);
    run_pass(&ctx, &mut state, Vec::new());
    run_pass(&ctx, &mut state, vec![egui::Event::Text("missing".into())]);
    run_pass(&ctx, &mut state, press_with(Key::Enter, Modifiers::NONE));
    assert_eq!(state.active_view, ActiveView::Map);
    assert!(
        ctx.memory(|m| m.focused()).is_some(),
        "Enter with no matches should keep focus in the map search field"
    );

    // Command Center open: Escape should not clear the map query behind it.
    state.command_center.open = true;
    run_pass(&ctx, &mut state, press_with(Key::Escape, Modifiers::NONE));
    state.command_center.open = false;
    let (shapes, _) = shapes_and_page(&mut state, &ctx);
    let labels: Vec<_> = shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Text(t) => Some(t.galley.text()),
            _ => None,
        })
        .collect();
    assert!(
        labels.contains(&"No matching workspaces"),
        "Escape while Command Center is open should not clear map query: {labels:?}"
    );
}

#[test]
fn floating_overview_does_not_steal_escape_from_find_or_command_center() {
    let (ctx, mut state) = test_ctx_and_state();
    state.config.content_width = crate::config::ContentWidthPreset::Wide;
    state.overview_over = true;
    let view = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0));

    state.find.open = true;
    let input = egui::RawInput {
        screen_rect: Some(view),
        events: press_with(Key::Escape, Modifiers::NONE),
        ..Default::default()
    };
    let mut out = ctx.run_ui(input, |ui| {
        crate::ui::overview::show_overview(ui, &mut state, view);
    });
    out.textures_delta.clear();
    assert!(state.overview_over, "Escape while Find is open must not dismiss Overview");

    state.find.open = false;
    state.command_center.open = true;
    let input = egui::RawInput {
        screen_rect: Some(view),
        events: press_with(Key::Escape, Modifiers::NONE),
        ..Default::default()
    };
    let mut out = ctx.run_ui(input, |ui| {
        crate::ui::overview::show_overview(ui, &mut state, view);
    });
    out.textures_delta.clear();
    assert!(
        state.overview_over,
        "Escape while Command Center is open must not dismiss Overview"
    );
}

#[test]
fn overview_progress_clear_button_is_always_accessible_without_hover() {
    let (ctx, mut state) = test_ctx_and_state();
    ctx.enable_accesskit();
    state.config.show_overview = true;
    let agent = state.agents.get_mut("agent-0").unwrap();
    agent.snapshot.metadata.insert(
        crate::protocol::AGENT_PROGRESS_METADATA_KEY.to_owned(),
        serde_json::json!({ "percent": 42, "status": "Building artifacts" }),
    );
    let view = Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0));
    let mut out = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(view),
            ..Default::default()
        },
        |ui| {
            crate::ui::overview::show_overview(ui, &mut state, view);
        },
    );
    out.textures_delta.clear();
    let a11y: Vec<(egui::accesskit::Role, String)> = out
        .platform_output
        .accesskit_update
        .map(|u| {
            u.nodes
                .into_iter()
                .filter_map(|(_, n)| Some((n.role(), n.label()?.to_owned())))
                .collect()
        })
        .unwrap_or_default();
    assert!(
        a11y.iter()
            .any(|(role, label)| *role == egui::accesskit::Role::Button && label == "Clear progress"),
        "Clear progress button must be present in a11y/focus tree without hovering: {a11y:?}"
    );
}

#[test]
fn workspace_map_virtualizes_tiles_within_large_project_block() {
    let (ctx, mut state) = test_ctx_and_state();
    state.config.animate_interface = false;
    state.connection = crate::state::ConnectionState::Connected(Default::default());
    for i in 0..360 {
        let id = format!("ws-{i:03}");
        let ws = crate::protocol::WorkspaceDescriptor {
            id: id.clone(),
            project_id: Some("mega".into()),
            project_display_name: Some("Mega Project".into()),
            name: format!("Task {i}"),
            created_at: Some(format!("2026-01-01T00:{:02}:{:02}Z", i / 60, i % 60)),
            ..Default::default()
        };
        state.workspaces.insert(id, ws);
    }
    state.rebuild_sorted_workspaces();
    state.open_view(ActiveView::Map);
    // Warm up one frame so layout settles, then measure visible tile visits in a 520px-tall viewport.
    run_pass(&ctx, &mut state, Vec::new());
    crate::ui::workspace_map::reset_tile_visits();
    let input = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 520.0))),
        ..Default::default()
    };
    let mut out = ctx.run_ui(input, |ui| render_app(ui, &mut state));
    out.textures_delta.clear();
    let visits = crate::ui::workspace_map::tile_visits();
    assert!(
        visits > 0 && visits < 150,
        "expected visible-row tile virtualization for 360-tile project, visited {visits} tiles"
    );
}

#[test]
fn bulk_archive_summary_omits_zero_agents_and_ignores_reentrant_send() {
    let (_, mut state) = test_ctx_and_state();
    state.connection = crate::state::ConnectionState::Connected(Default::default());
    let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (_ev_tx, event_rx) = crossbeam_channel::unbounded();
    state.client = Some(crate::client::DaemonClientHandle { cmd_tx, event_rx });
    for id in ["empty-1", "empty-2"] {
        let ws = crate::protocol::WorkspaceDescriptor {
            id: id.into(),
            project_display_name: Some("Repo".into()),
            name: id.into(),
            ..Default::default()
        };
        state.workspaces.insert(id.into(), ws);
    }
    let preview = crate::ui::bulk_archive::Preview::new(
        &state,
        vec!["empty-1".into(), "empty-2".into()],
    );
    assert_eq!(preview.summary(), "2 workspaces");

    state.send_bulk_archive(vec!["empty-1".into()], false);
    assert!(state.sweep.bulk.busy());
    // Drain the initial ArchiveWorkspace command.
    assert!(cmd_rx.try_recv().is_ok());
    // Re-entrant send while busy must be ignored instead of clobbering the active batch.
    state.send_bulk_archive(vec!["empty-2".into()], false);
    assert!(cmd_rx.try_recv().is_err(), "re-entrant bulk archive send must be ignored while busy");
    assert!(state.sweep.bulk.contains("empty-1"));
    assert!(!state.sweep.bulk.contains("empty-2"));
}

#[test]
fn home_hides_sliver_starters_on_ultra_narrow_viewport_and_wraps_long_greeting() {
    let ctx = egui::Context::default();
    let p = crate::theme::Palette::for_theme(crate::theme::ThemeKind::EInk);
    let narrow = Rect::from_min_size(Pos2::ZERO, Vec2::new(110.0, 480.0));
    let mut out = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(narrow),
            ..Default::default()
        },
        |ui| {
            let picked = crate::ui::home::show_home(
                ui,
                &p,
                "What should we build in this-very-long-workspace-name?",
                "Choose a project below, then write the first message.",
                true,
                false,
                false,
            );
            assert!(picked.is_none());
        },
    );
    out.textures_delta.clear();
    let labels: Vec<_> = out
        .shapes
        .iter()
        .filter_map(|s| match &s.shape {
            egui::Shape::Text(t) => Some(t.galley.text()),
            _ => None,
        })
        .collect();
    assert!(
        !labels.contains(&"Review my changes"),
        "starters should hide when width is too narrow for readable cards: {labels:?}"
    );
}
