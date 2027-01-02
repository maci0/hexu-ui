use super::{
    key_press, press_with, raw_input, run_pass, shapes_and_page, state_with_tabs,
    test_ctx_and_state,
};
use crate::keybindings::ShortcutAction;
use crate::state::{ActiveView, AgentTimeline, AppState, CommandScope, ConnectionState};
use crate::theme::{Palette, ThemeKind};
use crate::ui::shortcuts::handle_shortcuts;
use crate::ui::{composer, explorer, palette_keys, render_app, settings, widgets};
use egui::{Key, Modifiers, Pos2, Rect, Vec2};

#[test]
fn escape_clears_settings_search_and_keeps_it_ready_for_typing() {
    use crate::config::SettingsLevel;
    let (ctx, mut state) = test_ctx_and_state();
    state.active_view = ActiveView::Settings;
    state.config.settings_level = SettingsLevel::Simple;
    run_pass(&ctx, &mut state, Vec::new());
    run_pass(&ctx, &mut state, press_with(Key::F, Modifiers::COMMAND));
    run_pass(&ctx, &mut state, vec![egui::Event::Text("sidebar".into())]);
    run_pass(&ctx, &mut state, key_press(Key::Escape));
    assert_eq!(state.active_view, ActiveView::Settings);
    run_pass(&ctx, &mut state, vec![egui::Event::Text("bubble".into())]);
    run_pass(&ctx, &mut state, key_press(Key::Enter));
    assert_eq!(state.config.settings_level, SettingsLevel::Standard);
}

#[test]
fn escape_on_the_board_closes_the_details_first() {
    let (ctx, mut state) = test_ctx_and_state();
    state.active_view = ActiveView::Tasks;
    run_pass(&ctx, &mut state, Vec::new());
    run_pass(&ctx, &mut state, key_press(Key::ArrowDown));
    run_pass(&ctx, &mut state, key_press(Key::Escape));
    assert_eq!(state.active_view, ActiveView::Tasks);
    run_pass(&ctx, &mut state, key_press(Key::Escape));
    assert_eq!(state.active_view, ActiveView::Conversation);
}

#[test]
fn escape_leaves_the_schedule_form_before_the_page() {
    let (ctx, mut state) = test_ctx_and_state();
    state.active_view = ActiveView::Schedules;
    state.schedules.editor = Some(crate::state::ScheduleDraft { wants_focus: true, ..Default::default() });
    run_pass(&ctx, &mut state, Vec::new());
    run_pass(&ctx, &mut state, Vec::new());
    assert!(ctx.text_edit_focused(), "the cursor starts in the task");
    state.sidebar_filter = "sidebar query".into();

    run_pass(&ctx, &mut state, key_press(Key::Escape));
    assert!(state.schedules.editor.is_some(), "the first press only leaves the field");
    run_pass(&ctx, &mut state, key_press(Key::Escape));
    assert!(state.schedules.editor.is_none());
    assert_eq!(state.sidebar_filter, "sidebar query");
    assert_eq!(state.active_view, ActiveView::Schedules);
    run_pass(&ctx, &mut state, key_press(Key::Escape));
    assert!(state.sidebar_filter.is_empty());
    run_pass(&ctx, &mut state, key_press(Key::Escape));
    assert_eq!(state.active_view, ActiveView::Conversation);
}

#[test]
fn escape_answers_the_question_of_a_page_and_keeps_the_page() {
    let (ctx, mut state) = test_ctx_and_state();
    settings::open_local_daemon_section();
    state.active_view = ActiveView::Settings;
    run_pass(&ctx, &mut state, Vec::new());
    state.daemon_control.ask_confirm(settings::daemon_control::ConfirmAction::Stop);
    run_pass(&ctx, &mut state, Vec::new());

    run_pass(&ctx, &mut state, key_press(Key::Escape));
    assert!(!state.daemon_control.has_modal());
    assert_eq!(state.active_view, ActiveView::Settings);
    run_pass(&ctx, &mut state, Vec::new());
    run_pass(&ctx, &mut state, key_press(Key::Escape));
    assert_eq!(state.active_view, ActiveView::Conversation);
}

#[test]
fn escape_closes_a_linked_document_and_nothing_behind_it() {
    let (ctx, mut state) = test_ctx_and_state();
    state.active_view = ActiveView::Tasks;
    let missing = std::env::temp_dir().join("hexu-ui-no-such-document.md");
    crate::markdown::request_file_preview(&ctx, missing);
    run_pass(&ctx, &mut state, Vec::new());
    assert!(crate::markdown::is_file_preview_open(&ctx), "a missing file says so in the document");

    run_pass(&ctx, &mut state, key_press(Key::Escape));
    assert!(!crate::markdown::is_file_preview_open(&ctx));
    assert_eq!(state.active_view, ActiveView::Tasks);
}

#[test]
fn the_palette_closes_an_open_menu() {
    let (ctx, mut state) = test_ctx_and_state();
    egui::Popup::open_id(&ctx, egui::Id::unique("a menu"));
    let ctrl_k = egui::Event::Key {
        key: Key::K,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::COMMAND,
    };
    let raw = raw_input(vec![egui::Event::ModifiersChanged(Modifiers::COMMAND), ctrl_k]);
    let output = ctx.run_ui(raw, |ui| handle_shortcuts(ui.ctx(), &mut state));
    output.drop_without_applying_deltas();
    assert!(state.command_center.open);
    assert!(!egui::Popup::is_any_open(&ctx));
}

#[test]
fn slash_opens_the_palette_only_outside_text_fields() {
    let slash = || {
        let mut events = key_press(Key::Slash);
        events.push(egui::Event::Text("/".into()));
        events
    };
    let (ctx, mut state) = test_ctx_and_state();
    state.focus_composer = true;
    run_pass(&ctx, &mut state, Vec::new());
    run_pass(&ctx, &mut state, slash());
    assert!(!state.command_center.open);
    assert_eq!(state.composer_text, "/");

    ctx.memory_mut(|m| m.surrender_focus(composer::composer_id()));
    run_pass(&ctx, &mut state, slash());
    run_pass(&ctx, &mut state, Vec::new());
    assert!(state.command_center.open);
    assert_eq!(state.command_center.scope, CommandScope::All);
    assert_eq!(state.command_center.query, "", "the key itself is not searched for");
    state.close_command_center(&ctx);
    run_pass(&ctx, &mut state, Vec::new());
    ctx.memory_mut(|m| m.surrender_focus(composer::composer_id()));
    run_pass(&ctx, &mut state, [slash(), vec![egui::Event::Text("re".into())]].concat());
    assert_eq!(state.command_center.query, "re", "letters typed right after it are kept");
    state.command_center.query.clear();
    assert_eq!(state.composer_text, "/");

    run_pass(&ctx, &mut state, slash());
    assert!(state.command_center.open);
    assert_eq!(state.command_center.query, "/");

    let (ctx, mut state) = test_ctx_and_state();
    state.active_view = ActiveView::Tasks;
    state.focus_composer = false;
    run_pass(&ctx, &mut state, Vec::new());
    run_pass(&ctx, &mut state, slash());
    assert!(!state.command_center.open);
    assert!(ctx.text_edit_focused(), "the board's filter has the focus");
}

#[test]
fn the_board_shows_its_slash_key_only_while_the_filter_waits() {
    let (ctx, mut state) = test_ctx_and_state();
    assert_eq!(palette_keys(&state), "Ctrl+K or /");
    state.active_view = ActiveView::Tasks;
    state.focus_composer = false;
    assert_eq!(palette_keys(&state), "Ctrl+K", "`/` goes to the filter here");
    run_pass(&ctx, &mut state, Vec::new());
    // The list of shortcuts names it as well.
    let shows_key = |state: &mut AppState| {
        let (shapes, _) = shapes_and_page(state, &ctx);
        let is_key = |s: &&egui::epaint::ClippedShape| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == "/");
        shapes.iter().filter(is_key).count() == 2
    };
    assert!(shows_key(&mut state));
    run_pass(&ctx, &mut state, key_press(Key::Slash));
    assert!(ctx.text_edit_focused());
    assert!(!shows_key(&mut state));
}

#[test]
fn escape_leaves_a_text_field_before_it_leaves_the_page() {
    let (ctx, mut state) = test_ctx_and_state();
    state.connection = ConnectionState::Connected(serde_json::from_str("{}").unwrap());
    state.active_view = ActiveView::Schedules;
    state.focus_composer = false;
    run_pass(&ctx, &mut state, Vec::new());
    let (shapes, _) = shapes_and_page(&mut state, &ctx);
    let hint = shapes.iter().find_map(|s| match &s.shape {
        egui::Shape::Text(t) if t.galley.text().starts_with("Filter") => Some(t.visual_bounding_rect().center()),
        _ => None,
    });
    let pos = hint.expect("a filter");
    for pressed in [true, false] {
        let button = egui::PointerButton::Primary;
        let modifiers = Modifiers::NONE;
        let click = egui::Event::PointerButton { pos, button, pressed, modifiers };
        run_pass(&ctx, &mut state, vec![egui::Event::PointerMoved(pos), click]);
    }
    run_pass(&ctx, &mut state, Vec::new());
    assert!(ctx.text_edit_focused());
    run_pass(&ctx, &mut state, key_press(Key::Escape));
    assert!(!ctx.text_edit_focused());
    assert_eq!(state.active_view, ActiveView::Schedules);
    run_pass(&ctx, &mut state, key_press(Key::Escape));
    assert_eq!(state.active_view, ActiveView::Conversation);
}

#[test]
fn escape_in_the_explorer_does_not_stop_the_agent() {
    let (ctx, mut state) = test_ctx_and_state();
    let (cmd_tx, mut commands) = tokio::sync::mpsc::unbounded_channel();
    let (_events, event_rx) = crossbeam_channel::unbounded();
    state.client = Some(crate::client::DaemonClientHandle { cmd_tx, event_rx });
    state.connection = ConnectionState::Connected(serde_json::from_str("{}").unwrap());
    state.agents.get_mut("agent-0").unwrap().snapshot.status = "running".into();
    state.select_agent("agent-0".into());
    state.focus_composer = false;
    state.show_right_explorer = true;
    state.explorer.active_tab = crate::state::ExplorerTab::Files;
    let mut stops = || {
        std::iter::from_fn(|| commands.try_recv().ok())
            .filter(|command| matches!(command, crate::client::UiCommand::CancelAgent { .. }))
            .count()
    };
    let hint = |state: &mut AppState| {
        shapes_and_page(state, &ctx).0.iter().find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == "Filter files" => Some(t.visual_bounding_rect().center()),
            _ => None,
        })
    };
    run_pass(&ctx, &mut state, Vec::new());
    let pos = hint(&mut state).expect("the filter of the files");
    for pressed in [true, false] {
        let click = egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        run_pass(&ctx, &mut state, vec![egui::Event::PointerMoved(pos), click]);
    }
    run_pass(&ctx, &mut state, vec![egui::Event::Text("src".into())]);
    assert!(ctx.text_edit_focused());
    assert_eq!(hint(&mut state), None, "the filter has text");

    run_pass(&ctx, &mut state, key_press(Key::Escape));
    run_pass(&ctx, &mut state, Vec::new());
    assert!(hint(&mut state).is_some(), "the first press clears the filter");
    assert!(ctx.text_edit_focused());
    run_pass(&ctx, &mut state, key_press(Key::Escape));
    run_pass(&ctx, &mut state, Vec::new());
    assert!(!ctx.text_edit_focused(), "the second one leaves it");

    // Nor does one that closes what is open in the Explorer.
    state.explorer.active_tab = crate::state::ExplorerTab::Board;
    state.board.workspace = Some("w".into());
    state.board.detail = Some(7);
    run_pass(&ctx, &mut state, key_press(Key::Escape));
    assert_eq!(stops(), 0);
    assert_eq!(state.board.detail, None);
    run_pass(&ctx, &mut state, key_press(Key::Escape));
    assert_eq!(stops(), 1);
}

#[test]
fn slash_works_on_the_empty_page_that_names_it() {
    let (ctx, mut state) = test_ctx_and_state();
    state.connection = ConnectionState::Connected(serde_json::from_str("{}").unwrap());
    state.selected_agent_id = None;
    state.focus_composer = false;
    run_pass(&ctx, &mut state, Vec::new());
    let (shapes, _) = shapes_and_page(&mut state, &ctx);
    let rows = shapes.iter().find_map(|s| match &s.shape {
        egui::Shape::Text(t) if t.galley.text().contains("press / to search") => Some(t.galley.rows.len()),
        _ => None,
    });
    assert_eq!(rows, Some(1), "the hint fits on one line");
    run_pass(&ctx, &mut state, key_press(Key::Slash));
    assert!(state.command_center.open);
}

#[test]
fn a_tooltip_gives_each_of_its_keys_a_cap() {
    let ctx = egui::Context::default();
    let p = Palette::for_theme(ThemeKind::PaseoDark);
    for (keys, caps) in [("Ctrl+K or /", &["Ctrl+K", "/"][..]), ("", &[])] {
        let mut out = ctx.run_ui(raw_input(Vec::new()), |ui| {
            widgets::tooltip_text(ui, &p, "Command palette", Some(keys));
        });
        out.textures_delta.clear();
        let texts: Vec<_> = out.shapes.iter().filter_map(|s| match &s.shape {
            egui::Shape::Text(t) => Some(t.galley.text()),
            _ => None,
        }).collect();
        assert_eq!(texts, [&["Command palette"], caps].concat());
    }
}

#[test]
fn the_keyboard_answers_a_request_once_it_was_on_screen_for_a_moment() {
    let (ctx, mut state) = state_with_tabs(1);
    let id = state.selected_agent_id.clone().unwrap();
    let requests = serde_json::from_value(serde_json::json!([
        { "id": "r1", "name": "Bash", "kind": "tool", "title": "One" },
        { "id": "r2", "name": "Bash", "kind": "tool", "title": "Two" },
        { "id": "r3", "name": "Bash", "kind": "tool", "title": "Three" }
    ]));
    state.agents.get_mut(&id).unwrap().snapshot.pending_permissions = requests.unwrap();
    state.timelines.entry(id.clone()).or_insert_with(|| AgentTimeline::new(&id)).loaded = true;
    let mut time = 1.0;
    let mut pass = |state: &mut AppState, wait: f64, events: Vec<egui::Event>| {
        time += wait;
        let input = egui::RawInput { time: Some(time), ..raw_input(events) };
        let mut out = ctx.run_ui(input, |ui| render_app(ui, state));
        out.textures_delta.clear();
        state.pending_permissions_for_selected().iter().map(|r| r.id.clone()).collect::<Vec<_>>()
    };
    let allow = || press_with(Key::Enter, Modifiers::ALT);
    let release = || {
        vec![egui::Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed: false,
            repeat: false,
            modifiers: Modifiers::ALT,
        }]
    };
    pass(&mut state, 0.1, Vec::new());
    assert_eq!(["r1", "r2", "r3"], pass(&mut state, 0.1, allow()).as_slice(), "it only just appeared");
    pass(&mut state, 1.0, release());
    assert_eq!(["r2", "r3"], pass(&mut state, 0.1, allow()).as_slice());
    assert_eq!(["r2", "r3"], pass(&mut state, 1.0, allow()).as_slice(), "the key was held down");
    pass(&mut state, 0.1, release());
    let deny = press_with(Key::Backspace, Modifiers::ALT | Modifiers::SHIFT);
    assert_eq!(["r3"], pass(&mut state, 1.0, deny).as_slice());
    state.open_view(ActiveView::Settings);
    pass(&mut state, 1.0, allow());
    state.active_view = ActiveView::Conversation;
    assert_eq!(["r3"], pass(&mut state, 1.0, Vec::new()).as_slice(), "the card was not on screen");
}

#[test]
fn a_dialog_keeps_the_keys_of_the_window_behind_it() {
    let (ctx, mut state) = state_with_tabs(3);
    let before = state.selected_agent_id.clone();
    state.open_add_project();
    run_pass(&ctx, &mut state, press_with(Key::Num2, Modifiers::COMMAND));
    assert_eq!(state.add_project.tab, crate::state::AddProjectTab::Clone);
    run_pass(&ctx, &mut state, press_with(Key::Num2, Modifiers::ALT));
    run_pass(&ctx, &mut state, press_with(Key::N, Modifiers::COMMAND));
    assert_eq!((&state.selected_agent_id, state.active_view), (&before, ActiveView::Conversation));
    state.add_project.open = false;

    state.command_center.open = true;
    run_pass(&ctx, &mut state, press_with(Key::N, Modifiers::COMMAND));
    assert!(!state.command_center.open, "the palette closes on a key it lists");
    assert_eq!(state.active_view, ActiveView::NewWorkspace);
}

#[test]
fn a_changed_file_opens_over_the_window_and_keeps_its_keys() {
    use crate::diff_cache::with_explorer_state;
    let (ctx, mut state) = state_with_tabs(2);
    state.config.animate_interface = false;
    state.show_right_explorer = true;
    state.explorer.active_tab = crate::state::ExplorerTab::Changes;
    state.explorer.diff_loaded = true;
    let lines: Vec<_> = (0..200)
        .map(|n| serde_json::json!({ "type": "add", "content": format!("line {n}") }))
        .collect();
    let file = serde_json::json!({
        "path": "src/alpha.rs", "additions": 200, "deletions": 0,
        "hunks": [{ "oldStart": 1, "newStart": 1, "header": "@@ -1,0 +1,200 @@", "lines": lines }]
    });
    state.explorer.diff_files = vec![serde_json::from_value(file).unwrap()];
    state.explorer.rebuild_diff_index();
    let open = |state: &mut AppState| {
        with_explorer_state(explorer::view_id(), |view| view.selected_diff_file = Some("src/alpha.rs".into()));
        assert!(explorer::is_diff_open(state));
        for _ in 0..3 {
            run_pass(&ctx, state, Vec::new());
        }
    };
    let left_of = |state: &mut AppState, text: &str| {
        let (shapes, _) = shapes_and_page(state, &ctx);
        shapes.iter().find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == text => Some(t.pos.x),
            _ => None,
        })
    };
    state.focus_composer = true;
    run_pass(&ctx, &mut state, Vec::new());
    assert!(ctx.text_edit_focused());

    open(&mut state);
    let panel = 1280.0 - state.right_explorer_width;
    assert!(left_of(&mut state, "line 0").is_some_and(|x| x < panel), "the diff is wider than the panel");
    assert!(left_of(&mut state, "alpha.rs").is_some(), "the tree stays");
    let before = (state.selected_agent_id.clone(), state.composer_text.clone());
    let mut typed = key_press(Key::V);
    typed.push(egui::Event::Text("v".into()));
    run_pass(&ctx, &mut state, typed);
    run_pass(&ctx, &mut state, press_with(Key::N, Modifiers::COMMAND));
    assert_eq!((state.selected_agent_id.clone(), state.composer_text.clone()), before);
    assert_eq!(state.active_view, ActiveView::Conversation);
    assert!(with_explorer_state(explorer::view_id(), |view| view.reviewed_files.contains("src/alpha.rs")));

    run_pass(&ctx, &mut state, key_press(Key::End));
    run_pass(&ctx, &mut state, Vec::new());
    assert!(left_of(&mut state, "line 199").is_some(), "End scrolls the diff");

    run_pass(&ctx, &mut state, key_press(Key::Escape));
    assert!(!explorer::is_diff_open(&state));

    open(&mut state);
    let outside = Pos2::new(4.0, 4.0);
    run_pass(&ctx, &mut state, vec![egui::Event::PointerMoved(outside)]);
    for pressed in [true, false] {
        let button = egui::PointerButton::Primary;
        let click = egui::Event::PointerButton { pos: outside, button, pressed, modifiers: Modifiers::NONE };
        run_pass(&ctx, &mut state, vec![click]);
    }
    assert!(!explorer::is_diff_open(&state), "a click outside closes it");
}

#[test]
fn yolo_confirm_modal_blocks_shortcuts_and_closes_on_escape() {
    let (ctx, mut state) = state_with_tabs(2);
    let before = state.selected_agent_id.clone();
    state.request_toggle_yolo_mode();
    assert!(state.yolo_confirm_open);
    assert!(!state.yolo_mode);

    // Shortcuts behind the modal must not fire.
    run_pass(&ctx, &mut state, press_with(Key::N, Modifiers::COMMAND));
    assert_eq!((&state.selected_agent_id, state.active_view), (&before, ActiveView::Conversation));
    assert!(state.yolo_confirm_open);
    assert!(!state.yolo_mode);

    // Escape dismisses the warning without enabling YOLO mode.
    run_pass(&ctx, &mut state, key_press(Key::Escape));
    assert!(!state.yolo_confirm_open);
    assert!(!state.yolo_mode);
}

#[test]
fn custom_multi_key_chord_triggers_within_timeout_and_expires_after() {
    let (ctx, mut state) = test_ctx_and_state();
    state.config.keybindings.set_binding(
        ShortcutAction::CommandCenter,
        crate::keybindings::KeyChord::parse("Ctrl+Shift+O").unwrap(),
    );
    state.config.keybindings.set_binding(
        ShortcutAction::OpenSettings,
        crate::keybindings::KeyChord::parse("Ctrl+K, Ctrl+S").unwrap(),
    );

    let press_at = |time: f64, key: Key, modifiers: Modifiers, st: &mut AppState| {
        let input = egui::RawInput {
            time: Some(time),
            focused: true,
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
            events: vec![
                egui::Event::ModifiersChanged(modifiers),
                egui::Event::Key {
                    key,
                    physical_key: Some(key),
                    pressed: true,
                    repeat: false,
                    modifiers,
                },
            ],
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| render_app(ui, st));
        out.textures_delta.clear();
    };

    // First key arms the chord without opening Settings yet.
    press_at(5.0, Key::K, Modifiers::COMMAND, &mut state);
    assert!(state.chord_state.is_pending());
    assert_ne!(state.active_view, ActiveView::Settings);

    // Second key within 1.2s triggers OpenSettings.
    press_at(5.6, Key::S, Modifiers::COMMAND, &mut state);
    assert!(!state.chord_state.is_pending());
    assert_eq!(state.active_view, ActiveView::Settings);

    // Toggle back, arm again, and let 1.2s expire -> Ctrl+S no longer triggers.
    state.active_view = ActiveView::Conversation;
    press_at(10.0, Key::K, Modifiers::COMMAND, &mut state);
    assert!(state.chord_state.is_pending());
    press_at(11.5, Key::S, Modifiers::COMMAND, &mut state);
    assert!(!state.chord_state.is_pending());
    assert_ne!(state.active_view, ActiveView::Settings);
}

#[test]
fn overlays_block_chat_input_field_targeting() {
    let (ctx, mut state) = state_with_tabs(2);
    run_pass(&ctx, &mut state, Vec::new());
    assert!(crate::ui::input::chat_input_field(&ctx, &state).is_some());

    state.goal_clear_confirm = Some("agent-0".into());
    assert!(crate::ui::input::chat_input_field(&ctx, &state).is_none());
    state.goal_clear_confirm = None;

    state.switcher = Some(crate::navigate::Switcher {
        ids: vec!["w0".into()],
        at: 0,
    });
    assert!(crate::ui::input::chat_input_field(&ctx, &state).is_none());
    state.switcher = None;

    state.manager.rename_open = true;
    assert!(crate::ui::input::chat_input_field(&ctx, &state).is_none());
    state.manager.rename_open = false;

    state.visual_ask.pending_queue.push_back(
        crate::ui::visual_ask::VisualAskSession::playground(crate::ui::visual_ask::VisualAskKind::Annotator),
    );
    assert!(crate::ui::input::chat_input_field(&ctx, &state).is_none());
    state.visual_ask.pending_queue.clear();

    assert!(crate::ui::input::chat_input_field(&ctx, &state).is_some());
}

#[test]
fn bare_space_in_bug_report_form_does_not_hijack_new_workspace_prompt() {
    let (ctx, mut state) = test_ctx_and_state();
    state.active_view = ActiveView::BugReports;
    state.bug_reports.form.open = true;
    state.new_workspace.prompt.clear();
    run_pass(&ctx, &mut state, Vec::new());

    ctx.memory_mut(|m| m.request_focus(crate::ui::bug_reports::report_field()));
    run_pass(&ctx, &mut state, Vec::new());

    let press = vec![
        egui::Event::Key {
            key: Key::Space,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        },
        egui::Event::Text(" ".into()),
    ];
    run_pass(&ctx, &mut state, press);
    assert!(state.space_hold.is_none(), "BugReports field must not enter bare-Space hold dictation");

    let release = vec![egui::Event::Key {
        key: Key::Space,
        physical_key: None,
        pressed: false,
        repeat: false,
        modifiers: Modifiers::NONE,
    }];
    run_pass(&ctx, &mut state, release);
    assert!(
        state.new_workspace.prompt.is_empty(),
        "releasing Space in BugReports must never mutate new_workspace.prompt"
    );
}
