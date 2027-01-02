mod space_dictation;

use super::{key_press, press_with, raw_input, run_pass, test_ctx_and_state, tops_until_rest};
use crate::client::UiCommand;
use crate::protocol::AgentSnapshot;
use crate::state::{ActiveView, AgentEntry, AppState, ConnectionState};
use crate::ui::input::{can_paste_image_to_chat, handle_clipboard_events_with};
use crate::ui::{SpaceHold, timeline_tasks, composer, new_workspace, render_app};
use egui::{Key, Modifiers, Pos2, Rect, Vec2};

#[test]
fn drafts_and_chats_share_editor_dimensions_but_keep_separate_text() {
    let (ctx, mut state) = test_ctx_and_state();
    let chat = state.active_view;
    let settle = |state: &mut AppState, id| {
        state.focus_composer = true;
        state.render_cache.invalidate();
        for _ in 0..4 {
            run_pass(&ctx, state, vec![]);
        }
        ctx.read_response(id).expect("visible composer").rect.size()
    };
    let size = settle(&mut state, composer::composer_id());
    run_pass(&ctx, &mut state, vec![egui::Event::Text("chat".into())]);
    assert_eq!(state.composer_text, "chat");
    state.active_view = ActiveView::NewWorkspace;
    for workspace in [None, Some("workspace".to_owned())] {
        state.new_workspace.workspace_id = workspace;
        state.new_workspace.prompt.clear();
        let draft_size = settle(&mut state, new_workspace::prompt_id());
        assert!((draft_size - size).length() < 1.0, "{draft_size:?} vs {size:?}");
        run_pass(&ctx, &mut state, vec![egui::Event::Text("draft".into())]);
        assert_eq!(state.new_workspace.prompt, "draft");
        assert_eq!(state.composer_text, "chat");
    }
    state.active_view = chat;
    settle(&mut state, composer::composer_id());
    run_pass(&ctx, &mut state, vec![egui::Event::Text("!".into())]);
    assert_eq!(state.composer_text, "chat!");
    assert_eq!(state.new_workspace.prompt, "draft");
}

#[test]
fn composer_hold_to_dictate_hint_requires_an_empty_draft_and_connection() {
    let (ctx, mut state) = test_ctx_and_state();
    let paints = |state: &mut AppState, label: &str| {
        state.render_cache.invalidate();
        let mut out = ctx.run_ui(raw_input(vec![]), |ui| render_app(ui, state));
        out.textures_delta.clear();
        out.shapes.iter().any(|shape| {
            matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == label)
        })
    };
    let hint = "Message the agent (hold Space to dictate)";
    assert!(paints(&mut state, "Message the agent"));
    assert!(!paints(&mut state, hint));

    state.connection = ConnectionState::Connected(Default::default());
    assert!(paints(&mut state, hint));

    state.composer_text = "A draft".into();
    assert!(paints(&mut state, "A draft"));
    assert!(!paints(&mut state, hint));

    state.active_view = ActiveView::NewWorkspace;
    assert!(paints(&mut state, hint));
    state.new_workspace.prompt = "First message".into();
    assert!(!paints(&mut state, hint));
    state.new_workspace.prompt.clear();
    state.connection = ConnectionState::Disconnected(String::new());
    assert!(paints(&mut state, "Message the agent"));
}

#[test]
fn space_hold_requires_an_empty_draft_and_continuous_press() {
    let (ctx, mut state) = test_ctx_and_state();
    state.focus_composer = true;
    run_pass(&ctx, &mut state, vec![]);
    let space = |pressed| egui::Event::Key {
        key: Key::Space,
        physical_key: Some(Key::Space),
        pressed,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    let frame = |now, events, state: &mut AppState| {
        let mut input = raw_input(events);
        input.time = Some(now);
        ctx.run_ui(input, |ui| render_app(ui, state)).textures_delta.clear();
    };
    frame(1.0, vec![space(true), egui::Event::Text(" ".into())], &mut state);
    frame(1.04, vec![space(false)], &mut state);
    assert_eq!(state.composer_text, " ");
    frame(2.0, vec![space(true), egui::Event::Text(" ".into())], &mut state);
    frame(4.1, vec![], &mut state);
    assert_eq!(state.composer_text, "  ");
    frame(4.2, vec![space(false)], &mut state);
    state.composer_text.clear();
    frame(5.0, vec![space(true), egui::Event::Text(" ".into())], &mut state);
    frame(5.04, vec![space(true), egui::Event::Text(" ".into())], &mut state);
    assert!(state.composer_text.is_empty());
    state.connection = ConnectionState::Connected(Default::default());
    frame(5.05, vec![], &mut state);
    assert!(state.composer_text.is_empty());
    assert!(matches!(state.space_hold, Some(SpaceHold::Held { .. })));
    frame(5.3, vec![space(true), egui::Event::Text(" ".into())], &mut state);
    assert!(state.composer_text.is_empty());
    assert!(state.dictation.is_recording());
    frame(5.4, vec![space(false)], &mut state);
    assert!(!state.dictation.is_recording());
    assert!(state.space_hold.is_none());
}

#[test]
fn space_hold_uses_the_configured_delay() {
    let (ctx, mut state) = test_ctx_and_state();
    state.connection = ConnectionState::Connected(Default::default());
    state.focus_composer = true;
    run_pass(&ctx, &mut state, vec![]);
    let space = |pressed| egui::Event::Key {
        key: Key::Space,
        physical_key: Some(Key::Space),
        pressed,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    let frame = |now, events, state: &mut AppState| {
        let mut input = raw_input(events);
        input.time = Some(now);
        ctx.run_ui(input, |ui| render_app(ui, state)).textures_delta.clear();
    };

    // Configured delay of 0.5 s.
    state.config.space_hold_dictation_delay_ms = 500;
    frame(1.0, vec![space(true), egui::Event::Text(" ".into())], &mut state);
    frame(1.49, vec![], &mut state);
    assert!(matches!(state.space_hold, Some(SpaceHold::Waiting { .. })));
    assert!(!state.dictation.is_recording());
    frame(1.5, vec![], &mut state);
    assert!(state.composer_text.is_empty());
    assert!(matches!(state.space_hold, Some(SpaceHold::Held { .. })));
    assert!(state.dictation.is_recording());
    frame(1.6, vec![space(false)], &mut state);
    assert!(!state.dictation.is_recording());
    assert!(state.space_hold.is_none());

    // Longer configured delay (3.5 s).
    state.composer_text.clear();
    state.config.space_hold_dictation_delay_ms = 3500;
    frame(5.0, vec![space(true), egui::Event::Text(" ".into())], &mut state);
    frame(7.5, vec![], &mut state);
    assert!(matches!(state.space_hold, Some(SpaceHold::Waiting { .. })));
    assert!(!state.dictation.is_recording());
    frame(8.49, vec![], &mut state);
    assert!(matches!(state.space_hold, Some(SpaceHold::Waiting { .. })));
    frame(8.5, vec![], &mut state);
    assert!(state.composer_text.is_empty());
    assert!(matches!(state.space_hold, Some(SpaceHold::Held { .. })));
    assert!(state.dictation.is_recording());
    frame(8.6, vec![space(false)], &mut state);
    assert!(!state.dictation.is_recording());
    assert!(state.space_hold.is_none());

    // 0 ms configured delay starts dictation immediately on the key-down frame.
    state.composer_text.clear();
    state.config.space_hold_dictation_delay_ms = 0;
    frame(12.0, vec![space(true), egui::Event::Text(" ".into())], &mut state);
    assert!(state.composer_text.is_empty());
    assert!(matches!(state.space_hold, Some(SpaceHold::Held { .. })));
    assert!(state.dictation.is_recording());
    frame(12.1, vec![space(false)], &mut state);
    assert!(!state.dictation.is_recording());
    assert!(state.space_hold.is_none());
}

fn unfocused_space_hold_fixture() -> (egui::Context, AppState) {
    let (ctx, mut state) = test_ctx_and_state();
    state.connection = ConnectionState::Connected(Default::default());
    state.config.space_hold_dictation_delay_ms = 500;
    state.focus_composer = false;
    run_pass(&ctx, &mut state, vec![]);
    ctx.memory_mut(|memory| memory.surrender_focus(composer::composer_id()));
    assert!(!ctx.memory(|memory| memory.has_focus(composer::composer_id())));
    (ctx, state)
}

fn space_hold_input(now: f64, pressed: Option<bool>) -> egui::RawInput {
    let mut events = vec![];
    if let Some(pressed) = pressed {
        events.push(egui::Event::Key {
            key: Key::Space,
            physical_key: Some(Key::Space),
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        });
        if pressed {
            events.push(egui::Event::Text(" ".into()));
        }
    }
    let mut input = raw_input(events);
    input.time = Some(now);
    input
}

#[test]
fn space_hold_unfocused_starts_dictation_and_focuses_composer_at_deadline() {
    let (ctx, mut state) = unfocused_space_hold_fixture();
    for (now, pressed) in [(1.0, Some(true)), (1.49, None)] {
        ctx.run_ui(space_hold_input(now, pressed), |ui| render_app(ui, &mut state)).textures_delta.clear();
        assert!(matches!(state.space_hold, Some(SpaceHold::Waiting { .. })));
        assert!(!state.dictation.is_recording());
        assert!(!ctx.memory(|memory| memory.has_focus(composer::composer_id())));
    }
    ctx.run_ui(space_hold_input(1.5, None), |ui| render_app(ui, &mut state)).textures_delta.clear();
    assert!(state.dictation.is_recording());
    assert!(ctx.memory(|memory| memory.has_focus(composer::composer_id())));
    assert!(state.composer_text.is_empty());
}

#[test]
fn space_hold_unfocused_quick_tap_does_not_type_or_dictate() {
    let (ctx, mut state) = unfocused_space_hold_fixture();
    ctx.run_ui(space_hold_input(1.0, Some(true)), |ui| render_app(ui, &mut state)).textures_delta.clear();
    assert!(matches!(state.space_hold, Some(SpaceHold::Waiting { .. })));
    ctx.run_ui(space_hold_input(1.2, Some(false)), |ui| render_app(ui, &mut state)).textures_delta.clear();
    assert!(state.space_hold.is_none());
    assert!(!state.dictation.is_active());
    assert!(state.composer_text.is_empty());
    assert!(!ctx.memory(|memory| memory.has_focus(composer::composer_id())));
}

#[test]
fn space_hold_leaves_space_in_another_focused_text_input() {
    let (ctx, mut state) = unfocused_space_hold_fixture();
    let id = egui::Id::unique("test_filter");
    let mut filter = String::new();
    let mut frame = |now, pressed| {
        ctx.run_ui(space_hold_input(now, pressed), |ui| {
            render_app(ui, &mut state);
            ui.add(egui::TextEdit::singleline(&mut filter).id(id));
        }).textures_delta.clear();
    };
    ctx.memory_mut(|memory| memory.request_focus(id));
    frame(1.0, None);
    assert!(ctx.text_edit_focused());
    frame(1.1, Some(true));
    frame(1.7, None);
    assert_eq!(filter, " ");
    assert!(state.space_hold.is_none());
    assert!(!state.dictation.is_active());
    assert!(ctx.memory(|memory| memory.has_focus(id)));
}

#[test]
fn composer_keeps_focus_across_idle_passes_while_agent_runs() {
    let (ctx, mut state) = test_ctx_and_state();
    state.focus_composer = true;
    run_pass(&ctx, &mut state, Vec::new());
    let focused = ctx.memory(|m| m.focused());
    assert!(focused.is_some(), "composer should gain focus");

    // Three idle passes with no input events while an agent is running.
    for _ in 0..3 {
        run_pass(&ctx, &mut state, Vec::new());
    }
    assert_eq!(
        ctx.memory(|m| m.focused()),
        focused,
        "composer must retain focus across idle passes"
    );
}

#[test]
fn dragging_a_sidebar_session_appends_its_reference_to_the_composer() {
    let (ctx, mut state) = test_ctx_and_state();
    state.config.sidebar_show_agents = true;
    state.sidebar_grouping = crate::state::SidebarGrouping::Flat;
    let source = AgentSnapshot {
        id: "sidebar-source".into(),
        provider: "claude".into(),
        cwd: "/tmp/repo".into(),
        status: "idle".into(),
        title: Some("Source session".into()),
        ..Default::default()
    };
    state.agents.insert(source.id.clone(), AgentEntry::from_snapshot(source, None));
    state.rebuild_sorted_agents();
    state.sidebar_tree.mark_dirty();
    let row_top = tops_until_rest(&ctx, &mut state, "Source session")[0];
    let from = Pos2::new(80.0, row_top + 6.0);
    let to = ctx.read_response(composer::composer_id()).unwrap().rect.center();
    state.composer_text = "Compare with this".into();
    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    for event in [
        egui::Event::PointerMoved(from),
        button(from, true),
        egui::Event::PointerMoved(to),
    ] {
        run_pass(&ctx, &mut state, vec![event]);
    }
    assert!(egui::DragAndDrop::has_payload_of_type::<composer::DraggedSession>(&ctx));
    assert_eq!(state.composer_text, "Compare with this");
    run_pass(&ctx, &mut state, vec![button(to, false)]);
    run_pass(&ctx, &mut state, Vec::new());
    assert_eq!(state.selected_agent_id.as_deref(), Some("agent-0"));
    assert_eq!(
        state.composer_text,
        "Compare with this hexu session \"Source session\" (agent ID: sidebar-source) "
    );
    assert!(ctx.memory(|m| m.has_focus(composer::composer_id())));

    for event in [
        egui::Event::PointerMoved(from),
        button(from, true),
        button(from, false),
    ] {
        run_pass(&ctx, &mut state, vec![event]);
    }
    assert_eq!(state.selected_agent_id.as_deref(), Some("sidebar-source"));
}

#[test]
fn a_click_that_opens_the_new_agent_page_leaves_the_focus_in_its_message() {
    let (ctx, mut state) = test_ctx_and_state();
    for _ in 0..4 {
        run_pass(&ctx, &mut state, Vec::new());
    }
    let button = |pressed| {
        vec![egui::Event::PointerButton {
            pos: Pos2::new(700.0, 300.0),
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        }]
    };
    run_pass(&ctx, &mut state, button(true));
    state.active_view = ActiveView::NewWorkspace;
    run_pass(&ctx, &mut state, button(false));
    run_pass(&ctx, &mut state, vec![egui::Event::Text("Fix it".into())]);
    assert_eq!(state.new_workspace.prompt, "Fix it");
}

#[test]
fn the_keys_pick_an_alias_from_the_list() {
    let (ctx, mut state) = test_ctx_and_state();
    for name in ["fix", "fmt", "ship"] {
        state.aliases.aliases.insert(name.into(), "Do it".into());
    }
    state.active_view = ActiveView::NewWorkspace;
    state.focus_composer = true;
    for _ in 0..4 {
        run_pass(&ctx, &mut state, Vec::new());
    }
    run_pass(&ctx, &mut state, vec![egui::Event::Text("/f".into())]);
    run_pass(&ctx, &mut state, key_press(Key::ArrowDown));
    run_pass(&ctx, &mut state, key_press(Key::Enter));
    run_pass(&ctx, &mut state, vec![egui::Event::Text("it".into())]);
    assert_eq!(state.new_workspace.prompt, "/fmt it");
    assert_eq!(state.active_view, ActiveView::NewWorkspace);
}

#[test]
fn typing_after_a_starter_goes_on_behind_its_text() {
    let (ctx, mut state) = test_ctx_and_state();
    state.active_view = ActiveView::NewWorkspace;
    state.focus_composer = true;
    for _ in 0..4 {
        run_pass(&ctx, &mut state, Vec::new());
    }
    let mut out = ctx.run_ui(raw_input(Vec::new()), |ui| render_app(ui, &mut state));
    out.textures_delta.clear();
    let starter = out.shapes.iter().find_map(|clipped| match &clipped.shape {
        egui::Shape::Text(text) if text.galley.text() == "Review my changes" => {
            Some(text.visual_bounding_rect().center())
        }
        _ => None,
    });
    let pos = starter.expect("the page offers starters");
    for pressed in [true, false] {
        let click = egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        run_pass(&ctx, &mut state, vec![egui::Event::PointerMoved(pos), click]);
    }
    run_pass(&ctx, &mut state, Vec::new());
    run_pass(&ctx, &mut state, vec![egui::Event::Text(" Thanks".into())]);
    let prompt = &state.new_workspace.prompt;
    assert!(prompt.starts_with("Review my") && prompt.ends_with(" Thanks"), "{prompt}");
}

#[test]
fn typing_after_a_quote_goes_on_behind_it() {
    let (ctx, mut state) = test_ctx_and_state();
    state.focus_composer = true;
    for _ in 0..3 {
        run_pass(&ctx, &mut state, Vec::new());
    }
    timeline_tasks::insert_quote_into_composer(&mut state, "One line");
    run_pass(&ctx, &mut state, Vec::new());
    run_pass(&ctx, &mut state, vec![egui::Event::Text("Why?".into())]);
    assert_eq!(state.composer_text, "> One line\n\nWhy?");
}

#[test]
fn ctrl_v_and_paste_image_attach_to_chat_and_focus_composer() {
    let (ctx, mut state) = test_ctx_and_state();
    run_pass(&ctx, &mut state, Vec::new());
    assert!(state.pasted_images.is_empty());

    // 1. Event::PasteImage attaches even when the composer is not focused and focuses it.
    let color_img = std::sync::Arc::new(egui::ColorImage::new(
        [2, 2],
        vec![egui::Color32::from_rgb(10, 20, 30); 4],
    ));
    run_pass(&ctx, &mut state, vec![egui::Event::PasteImage(color_img)]);
    assert_eq!(state.pasted_images.len(), 1);
    assert_eq!((state.pasted_images[0].width, state.pasted_images[0].height), (2, 2));
    assert!(ctx.memory(|m| m.has_focus(composer::composer_id())));

    // 2. Ctrl+V key press attaches clipboard image via handle_clipboard_events_with.
    let ctrl_v = egui::Event::Key {
        key: Key::V,
        physical_key: Some(Key::V),
        pressed: true,
        repeat: false,
        modifiers: Modifiers::COMMAND,
    };
    let raw = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 820.0))),
        events: vec![ctrl_v],
        ..Default::default()
    };
    let mut out = ctx.run_ui(raw, |ui| {
        handle_clipboard_events_with(
            ui.ctx(),
            &mut state,
            |id| {
                let img = egui::ColorImage::new([3, 2], vec![egui::Color32::RED; 6]);
                let pasted = crate::clipboard::pasted_image_from_color_image(id, &img)?;
                Some(crate::clipboard::ClipboardPaste::Images(vec![pasted]))
            },
            || None,
        );
        // Event::Key(V) was consumed and did not leak into events.
        assert!(ui.input(|i| i.events.is_empty()));
    });
    out.textures_delta.clear();
    assert_eq!(state.pasted_images.len(), 2);
    assert_eq!((state.pasted_images[1].width, state.pasted_images[1].height), (3, 2));

    // 3. When Command Center is open, Ctrl+V routes to text paste rather than chat image attach.
    state.command_center.open = true;
    let ctrl_v = egui::Event::Key {
        key: Key::V,
        physical_key: Some(Key::V),
        pressed: true,
        repeat: false,
        modifiers: Modifiers::COMMAND,
    };
    let raw = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 820.0))),
        events: vec![ctrl_v],
        ..Default::default()
    };
    let mut out = ctx.run_ui(raw, |ui| {
        handle_clipboard_events_with(
            ui.ctx(),
            &mut state,
            |_| panic!("should not call chat image reader while command center is open"),
            || Some("query".to_owned()),
        );
        assert!(ui.input(|i| {
            i.events
                .iter()
                .any(|ev| matches!(ev, egui::Event::Paste(s) if s == "query"))
        }));
    });
    out.textures_delta.clear();
    assert_eq!(state.pasted_images.len(), 2);
}

#[test]
fn new_agent_paste_keeps_images_out_of_the_previous_chat() {
    let (ctx, mut state) = test_ctx_and_state();
    state.open_new_agent_in_workspace(None);
    state.focus_composer = true;
    run_pass(&ctx, &mut state, Vec::new());
    assert!(ctx.memory(|m| m.has_focus(new_workspace::prompt_id())));
    let image = egui::ColorImage::new([2, 1], vec![egui::Color32::RED; 2]);
    let input = raw_input(press_with(Key::V, Modifiers::COMMAND));
    let _ = ctx.run_ui(input, |ui| {
        handle_clipboard_events_with(
            ui.ctx(),
            &mut state,
            |id| {
                let img = crate::clipboard::pasted_image_from_color_image(id, &image)?;
                Some(crate::clipboard::ClipboardPaste::Images(vec![img]))
            },
            || panic!("expected a message paste"),
        );
    });
    assert_eq!(state.new_workspace_images.len(), 1);
    state.selected_agent_id = None;
    run_pass(&ctx, &mut state, vec![egui::Event::PasteImage(image.into())]);
    assert_eq!(state.new_workspace_images.len(), 2);
    assert_ne!(state.new_workspace_images[0].id, state.new_workspace_images[1].id);
    assert!(state.pasted_images.is_empty());
    assert!(ctx.memory(|m| m.has_focus(new_workspace::prompt_id())));
    state.creating = true;
    assert!(!can_paste_image_to_chat(&ctx, &state));
}

#[test]
fn ctrl_c_and_ctrl_x_translate_to_copy_and_cut_events() {
    let (ctx, mut state) = test_ctx_and_state();
    let raw = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 820.0))),
        events: vec![
            egui::Event::Key {
                key: Key::C,
                physical_key: Some(Key::C),
                pressed: true,
                repeat: false,
                modifiers: Modifiers::COMMAND,
            },
            egui::Event::Key {
                key: Key::X,
                physical_key: Some(Key::X),
                pressed: true,
                repeat: false,
                modifiers: Modifiers::COMMAND,
            },
        ],
        ..Default::default()
    };
    let mut out = ctx.run_ui(raw, |ui| {
        handle_clipboard_events_with(ui.ctx(), &mut state, |_| None, || None);
        ui.input(|i| {
            assert!(matches!(
                i.events.as_slice(),
                [egui::Event::Copy, egui::Event::Cut]
            ));
        });
    });
    out.textures_delta.clear();
}

#[test]
fn manager_dictation_shortcut_captures_context_and_reviews_before_sending() {
    let (ctx, mut state) = test_ctx_and_state();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let (ev_tx, ev_rx) = crossbeam_channel::unbounded();
    state.client = Some(crate::client::DaemonClientHandle {
        cmd_tx: tx,
        event_rx: ev_rx,
    });
    state.connection = ConnectionState::Connected(Default::default());
    state.plugins_listed = true;
    state.plugins.push(crate::plugins::PluginListItem {
        id: crate::manager::PLUGIN.into(),
        name: Some("hexu Manager".into()),
        enabled: true,
        status: "running".into(),
        ..Default::default()
    });
    state.manager.agent_id = Some("mgr-agent-1".into());
    state.config.review_manager_dictation_before_send = true;
    state.composer_text = "draft text".into();
    state.focus_composer = true;
    run_pass(&ctx, &mut state, vec![]);

    let shortcut_mod = Modifiers::CTRL;

    let run_frame = |now: f64, events: Vec<egui::Event>, state: &mut AppState| {
        let mut input = raw_input(events);
        input.time = Some(now);
        input.focused = true;
        ctx.run_ui(input, |ui| render_app(ui, state))
            .textures_delta
            .clear();
    };

    // 1. Bare Space does NOT trigger Manager dictation and keeps normal typing intact.
    run_frame(
        1.0,
        vec![
            egui::Event::Key {
                key: Key::Space,
                physical_key: Some(Key::Space),
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            },
            egui::Event::Text(" ".into()),
        ],
        &mut state,
    );
    run_frame(
        1.1,
        vec![egui::Event::Key {
            key: Key::Space,
            physical_key: Some(Key::Space),
            pressed: false,
            repeat: false,
            modifiers: Modifiers::NONE,
        }],
        &mut state,
    );
    assert!(!state.manager.dictation.open);
    assert_eq!(state.composer_text, "draft text ");

    // 2. Ctrl+Space opens the centered Manager dictation overlay even while focused in a
    //    non-empty composer, without inserting a space into the composer.
    run_frame(
        2.0,
        vec![
            egui::Event::Key {
                key: Key::Space,
                physical_key: Some(Key::Space),
                pressed: true,
                repeat: false,
                modifiers: shortcut_mod,
            },
            egui::Event::Text(" ".into()),
        ],
        &mut state,
    );
    assert!(state.manager.dictation.open);
    assert!(matches!(state.space_hold, Some(SpaceHold::ManagerHeld { .. })));
    assert_eq!(state.composer_text, "draft text ");

    let captured = state.manager.dictation.context.items()
        .find(|(kind, _, _)| *kind == crate::manager::Attachment::Active).unwrap().2;
    assert_eq!(captured["activeView"], "conversation");
    state.active_view = crate::state::ActiveView::Settings;

    let id = state.dictation.stream_id().unwrap().to_owned();
    let _ = state.dictation.on_ack(&id, -1);
    let frame = crate::dictation::analyze_pcm16_frame(&[0; 1280]);
    let actions = state.dictation.ingest_frame(frame, true);
    state.apply_dictation_actions(&ctx, actions);

    // Releasing the hold finishes transcription and leaves attachments available for review.
    run_frame(
        2.35,
        vec![egui::Event::Key {
            key: Key::Space,
            physical_key: Some(Key::Space),
            pressed: false,
            repeat: false,
            modifiers: shortcut_mod,
        }],
        &mut state,
    );
    assert!(state.dictation.is_transcribing());
    assert!(!state.manager.dictation.auto_send_on_final);
    assert!(!state.submit_manager_dictation(&ctx));
    let final_text = state.dictation.on_final(&id, "pin workspace api to top".into()).unwrap();
    state.apply_dictation_actions(&ctx, vec![final_text]);
    assert!(state.manager.dictation.open);
    assert!(std::iter::from_fn(|| rx.try_recv().ok())
        .all(|cmd| !matches!(cmd, UiCommand::SendMessage { .. })));
    assert!(state.submit_manager_dictation(&ctx));
    assert!(!state.manager.dictation.open);
    let mut cmds = Vec::new();
    while let Ok(cmd) = rx.try_recv() {
        cmds.push(cmd);
    }
    assert!(
        cmds.iter().any(|c| matches!(
            c,
            UiCommand::SendMessage { agent_id, text, .. }
                if agent_id == "mgr-agent-1" && text.starts_with("pin workspace api to top\n\n<hexu-ui-context>")
                    && text.contains("\"activeView\":\"conversation\"")
        )),
        "expected SendMessage directly to Manager agent, got {cmds:?}"
    );

    let message_id = cmds.into_iter().find_map(|cmd| match cmd {
        UiCommand::SendMessage { client_message_id, .. } => Some(client_message_id),
        _ => None,
    }).unwrap();
    ev_tx.send(crate::client::DaemonEvent::MessageAnswered {
        client_message_id: message_id,
        queued: false,
        error: None,
    }).unwrap();

    // Re-opening and pressing Escape cancels cleanly without sending.
    run_frame(
        3.0,
        vec![egui::Event::Key {
            key: Key::Space,
            physical_key: Some(Key::Space),
            pressed: true,
            repeat: false,
            modifiers: shortcut_mod,
        }],
        &mut state,
    );
    assert!(state.manager.dictation.open);
    run_frame(
        3.05,
        vec![
            egui::Event::Key {
                key: Key::Space,
                physical_key: Some(Key::Space),
                pressed: false,
                repeat: false,
                modifiers: Modifiers::NONE,
            },
            egui::Event::Key {
                key: Key::Escape,
                physical_key: Some(Key::Escape),
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            },
        ],
        &mut state,
    );
    assert!(!state.manager.dictation.open);
    while let Ok(cmd) = rx.try_recv() {
        assert!(
            !matches!(cmd, UiCommand::SendMessage { .. }),
            "Escape cancel must not send a message: {cmd:?}"
        );
    }

    run_frame(
        4.0,
        vec![egui::Event::Key {
            key: Key::Space,
            physical_key: Some(Key::Space),
            pressed: true,
            repeat: false,
            modifiers: shortcut_mod,
        }],
        &mut state,
    );
    run_frame(
        4.05,
        vec![egui::Event::Key {
            key: Key::Space,
            physical_key: Some(Key::Space),
            pressed: false,
            repeat: false,
            modifiers: shortcut_mod,
        }],
        &mut state,
    );
    assert!(state.manager.dictation.open);
    assert!(state.dictation.is_recording());
    assert!(!state.manager.dictation.auto_send_on_final);

    run_frame(9.05, vec![], &mut state);
    assert!(state.dictation.is_recording());

    run_frame(
        9.1,
        vec![egui::Event::Key {
            key: Key::Space,
            physical_key: Some(Key::Space),
            pressed: true,
            repeat: false,
            modifiers: shortcut_mod,
        }],
        &mut state,
    );
    assert!(state.manager.dictation.open);
    assert!(!state.dictation.is_recording());
    assert!(std::iter::from_fn(|| rx.try_recv().ok()).all(|cmd| !matches!(cmd, UiCommand::SendMessage { .. })));
}

#[test]
fn manager_dictation_shortcut_auto_sends_with_attachments() {
    use crate::client::DaemonEvent;
    use crate::manager::DictationContext;

    for (tap, review, cancel) in [(false, false, false), (true, false, false), (true, true, false), (true, false, true)] {
        let (ctx, mut state) = test_ctx_and_state();
        let (tx, mut commands) = tokio::sync::mpsc::unbounded_channel();
        let (events, event_rx) = crossbeam_channel::unbounded();
        state.client = Some(crate::client::DaemonClientHandle { cmd_tx: tx, event_rx });
        state.connection = ConnectionState::Connected(Default::default());
        state.plugins_listed = true;
        state.plugins.push(crate::plugins::PluginListItem {
            id: crate::manager::PLUGIN.into(),
            enabled: true,
            status: "running".into(),
            ..Default::default()
        });
        state.manager.agent_id = Some("manager".into());
        assert!(!state.config.review_manager_dictation_before_send);
        state.config.review_manager_dictation_before_send = review;
        ctx.enable_accesskit();

        let frame = |state: &mut AppState, time, events| {
            let mut input = raw_input(events);
            input.time = Some(time);
            input.focused = true;
            let mut out = ctx.run_ui(input, |ui| render_app(ui, state));
            let accesskit = out.platform_output.accesskit_update.take();
            out.drop_without_applying_deltas();
            accesskit
        };
        let shortcut = |pressed| egui::Event::Key {
            key: Key::Space,
            physical_key: Some(Key::Space),
            pressed,
            repeat: false,
            modifiers: Modifiers::CTRL,
        };

        frame(&mut state, 1.0, vec![shortcut(true)]);
        assert!(state.dictation.is_recording());
        state.manager.dictation.context = DictationContext::capture(&state, Some("highlighted chat"));
        let id = state.dictation.stream_id().unwrap().to_owned();
        let _ = state.dictation.on_ack(&id, -1);
        let samples = crate::dictation::analyze_pcm16_frame(&[0; 1280]);
        let actions = state.dictation.ingest_frame(samples, true);
        state.apply_dictation_actions(&ctx, actions);

        if tap {
            let update = frame(&mut state, 1.05, vec![shortcut(false)]).unwrap();
            assert!(state.dictation.is_recording());
            let (node, _) = update.nodes.iter()
                .find(|(_, node)| node.label() == Some("Remove Selected text · 16 characters"))
                .expect("recording overlay exposes a remove button for selected chat text");
            frame(&mut state, 1.10, vec![egui::Event::AccessKitActionRequest(
                egui::accesskit::ActionRequest {
                    action: egui::accesskit::Action::Click,
                    target_tree: egui::accesskit::TreeId::ROOT,
                    target_node: *node,
                    data: None,
                },
            )]);
            frame(&mut state, 1.20, vec![shortcut(true)]);
        } else {
            frame(&mut state, 1.35, vec![shortcut(false)]);
        }

        assert!(state.dictation.is_transcribing());
        assert_eq!(state.manager.dictation.auto_send_on_final, !review);
        assert!(std::iter::from_fn(|| commands.try_recv().ok())
            .all(|cmd| !matches!(cmd, UiCommand::SendMessage { .. })));

        events.send(DaemonEvent::DictationFinal {
            dictation_id: id,
            text: "Pin this workspace".into(),
        }).unwrap();
        let input = if cancel { press_with(Key::Escape, Modifiers::CTRL) } else { vec![] };
        frame(&mut state, 1.50, input);
        if cancel {
            assert!(!state.manager.dictation.open);
            assert!(state.manager.dictation.text.is_empty());
            assert!(!state.dictation.is_active());
            assert!(std::iter::from_fn(|| commands.try_recv().ok())
                .all(|cmd| !matches!(cmd, UiCommand::SendMessage { .. })));
            continue;
        }
        if review {
            assert!(state.manager.dictation.open);
            assert_eq!(state.manager.dictation.text, "Pin this workspace");
            assert!(std::iter::from_fn(|| commands.try_recv().ok())
                .all(|cmd| !matches!(cmd, UiCommand::SendMessage { .. })));
            continue;
        }

        assert!(!state.manager.dictation.open);
        let messages: Vec<_> = std::iter::from_fn(|| commands.try_recv().ok())
            .filter_map(|cmd| match cmd {
                UiCommand::SendMessage { agent_id, text, .. } => Some((agent_id, text)),
                _ => None,
            })
            .collect();
        let [(agent_id, text)] = messages.as_slice() else {
            panic!("expected one Manager message, got {messages:?}");
        };
        assert_eq!(agent_id, "manager");
        assert!(text.starts_with("Pin this workspace\n\n<hexu-ui-context>"));
        assert!(text.contains("\"active\""));
        assert_eq!(text.contains("highlighted chat"), !tap);
    }
}

#[test]
fn profile_picker_configures_the_first_agent_without_replacing_the_message() {
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let (mut state, mut sent) = crate::session_import::tests::connected(&["local"]);
    let mut info = crate::protocol::ServerInfo::default();
    info.features.agent_profiles = true;
    info.features.agent_config_apply = true;
    state.connection = ConnectionState::Connected(info);
    state.daemon_config = Some(serde_json::from_value(serde_json::json!({
        "agentProfiles":[{"id":"one","name":"Reviewer","provider":"local","systemPrompt":"Check the diff."}]
    })).unwrap());
    state.config.animate_interface = false;
    state.open_new_agent_in_workspace(None);
    state.new_workspace.cwd = "/repo".into();
    state.new_workspace.prompt = "Keep this".into();
    for name in ["Profile", "Reviewer"] {
        run_pass(&ctx, &mut state, vec![]);
        let mut out = ctx.run_ui(raw_input(vec![]), |ui| render_app(ui, &mut state));
        let nodes = out.platform_output.accesskit_update.take().unwrap().nodes;
        out.drop_without_applying_deltas();
        let bounds = nodes.iter().find_map(|(_, node)| {
            (node.label() == Some(name)).then(|| node.bounds()).flatten()
        }).unwrap_or_else(|| panic!("missing {name}"));
        let pos = Pos2::new((bounds.x0 + bounds.x1) as f32 * 0.5, (bounds.y0 + bounds.y1) as f32 * 0.5);
        super::click_at(&ctx, &mut state, pos);
    }
    state.create_new_agent(&ctx);
    let agent = std::iter::from_fn(|| sent.try_recv().ok()).find_map(|command| match command {
        UiCommand::CreateWorkspace(ws) => ws.agent,
        _ => None,
    }).expect("workspace launch");
    assert_eq!(agent.profile_name.as_ref().map(|profile| profile.name.as_str()), Some("Reviewer"));
    assert_eq!(agent.system_prompt.as_deref(), Some("Check the diff."));
    assert_eq!(agent.initial_prompt.as_deref(), Some("Keep this"));
}
