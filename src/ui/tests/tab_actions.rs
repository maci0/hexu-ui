use super::{
    click_at, click_button, key_press, press_with, run_pass, shapes_and_page, state_with_tabs,
    state_with_workspaces, test_ctx_and_state, tops_until_rest,
};
use crate::state::{ActiveView, AppState};
use crate::ui::sidebar::BAR_HEIGHT;
use crate::ui::stroll;
use egui::{Key, Modifiers, Pos2, Vec2};

#[test]
fn rename_workspace_from_the_sidebar() {
    use crate::ask::RenameTarget;

    let (ctx, mut state) = state_with_workspaces();
    let top = tops_until_rest(&ctx, &mut state, "Project 1")[0];
    click_button(&ctx, &mut state, Pos2::new(80.0, top + 6.0), egui::PointerButton::Secondary);
    run_pass(&ctx, &mut state, vec![]);
    run_pass(&ctx, &mut state, vec![egui::Event::Text("Planning".into())]);
    run_pass(&ctx, &mut state, key_press(Key::Enter));
    assert_eq!(state.rename_drafts[&RenameTarget::Workspace("w1".into())], "Planning");
    assert_eq!(state.workspaces["w1"].display_name(), "Main");
}

#[test]
fn rename_agent_from_an_inactive_tab_menu() {
    use crate::ask::{Ask, RenameTarget};
    use crate::client::{DaemonClientHandle, UiCommand};

    for vertical in [false, true] {
        let (ctx, mut state) = state_with_tabs(2);
        state.config.animate_interface = false;
        state.config.tabs_on_left = vertical;
        state.show_left_sidebar = false;
        let active = state.selected_agent_id.clone();
        let id = state.workspace_tabs()[1].clone();
        state.agents.get_mut(&id).unwrap().snapshot.title = Some("Original".into());
        let (cmd_tx, mut sent) = tokio::sync::mpsc::unbounded_channel();
        let (_events, event_rx) = crossbeam_channel::unbounded();
        state.client = Some(DaemonClientHandle { cmd_tx, event_rx });
        let position = |state: &mut AppState, label: &str| {
            shapes_and_page(state, &ctx).0.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Text(t) if t.galley.text() == label => Some(t.visual_bounding_rect().center()),
                _ => None,
            }).unwrap_or_else(|| panic!("missing {label} (vertical={vertical})"))
        };
        let open = |state: &mut AppState| {
            let pos = position(state, "Original");
            click_button(&ctx, state, pos, egui::PointerButton::Secondary);
            run_pass(&ctx, state, vec![]);
        };
        open(&mut state);
        run_pass(&ctx, &mut state, vec![egui::Event::Text("Discard".into())]);
        run_pass(&ctx, &mut state, key_press(Key::Escape));
        assert!(state.rename_drafts.is_empty());
        open(&mut state);
        run_pass(&ctx, &mut state, vec![egui::Event::Text("  Review  ".into())]);
        if vertical {
            let pos = position(&mut state, "Rename");
            click_at(&ctx, &mut state, pos);
        } else {
            run_pass(&ctx, &mut state, key_press(Key::Enter));
        }
        assert_eq!(state.selected_agent_id, active);
        assert_eq!(state.agents[&id].snapshot.display_title(), "Original");
        let asks: Vec<_> = std::iter::from_fn(|| sent.try_recv().ok()).filter_map(|cmd| match cmd {
            UiCommand::Ask(ask @ Ask::Rename { .. }) => Some(ask),
            _ => None,
        }).collect();
        assert_eq!(asks, [Ask::Rename { target: RenameTarget::Agent(id), name: "Review".into() }]);
        state.take_answer(asks[0].clone(), Err("Denied".into()));
        assert!(state.toast_text().unwrap().contains("Denied"));
        open(&mut state);
        position(&mut state, "Review");
    }
}

#[test]
fn a_wheel_over_the_tabs_scrolls_them() {
    let (ctx, mut state) = state_with_tabs(20);
    let offset = || crate::session::recall::<[f32; 2]>("scroll/tabs").map_or(0.0, |at| at[0]);
    assert_eq!(offset(), 0.0);
    let wheel = egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        delta: Vec2::new(0.0, -2.0),
        source: egui::MouseWheelSource::Wheel,
        phase: egui::TouchPhase::Move,
        modifiers: Modifiers::NONE,
    };
    let (_, page) = shapes_and_page(&mut state, &ctx);
    let top = page.top() - BAR_HEIGHT;
    let over = egui::Event::PointerMoved(Pos2::new(600.0, top + 20.0));
    run_pass(&ctx, &mut state, vec![over]);
    run_pass(&ctx, &mut state, vec![wheel]);
    for _ in 0..30 {
        run_pass(&ctx, &mut state, Vec::new());
    }
    assert!(offset() > 50.0, "{}", offset());
}

#[test]
fn a_wheel_over_the_tabs_works_on_the_whole_bar() {
    let (ctx, mut state) = state_with_tabs(20);
    let (_, page) = shapes_and_page(&mut state, &ctx);
    let top = page.top() - BAR_HEIGHT;
    let spots = [
        ("top edge", Pos2::new(600.0, top + 1.0)),
        ("under the tabs", Pos2::new(600.0, top + BAR_HEIGHT - 2.0)),
        ("arrow", Pos2::new(page.left() + 21.0, top + 20.0)),
        ("buttons after the tabs", Pos2::new(page.right() - 20.0, top + 20.0)),
    ];
    let offset = || crate::session::recall::<[f32; 2]>("scroll/tabs").map_or(0.0, |at| at[0]);
    let mut wheel_at = |pos, lines| {
        let before = offset();
        run_pass(&ctx, &mut state, vec![egui::Event::PointerMoved(pos)]);
        let wheel = egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: Vec2::new(0.0, lines),
            source: egui::MouseWheelSource::Wheel,
            phase: egui::TouchPhase::Move,
            modifiers: Modifiers::NONE,
        };
        run_pass(&ctx, &mut state, vec![wheel]);
        for _ in 0..30 {
            run_pass(&ctx, &mut state, Vec::new());
        }
        offset() - before
    };
    let over_tabs = wheel_at(Pos2::new(600.0, top + 20.0), -2.0);
    assert!(over_tabs > 50.0, "{over_tabs}");
    let moved = spots.map(|(spot, pos)| (spot, wheel_at(pos, -2.0), wheel_at(pos, 2.0)));
    for (spot, down, up) in moved {
        assert!((down - over_tabs).abs() < 1.0 && (up + over_tabs).abs() < 1.0, "{spot} of {moved:?}");
    }
    let below = wheel_at(Pos2::new(600.0, page.top() + 60.0), -2.0);
    assert_eq!(below, 0.0, "a wheel over the page leaves the tabs alone");
}

#[test]
fn keys_step_through_the_tabs_and_jump_to_one() {
    let (ctx, mut state) = state_with_tabs(4);
    let tabs = state.workspace_tabs();
    let mut press = |key, modifiers| {
        let key = egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        };
        run_pass(&ctx, &mut state, vec![key]);
        state.selected_agent_id.clone().unwrap()
    };
    assert_eq!(press(Key::PageDown, Modifiers::CTRL), tabs[1]);
    assert_eq!(press(Key::PageUp, Modifiers::CTRL), tabs[0]);
    assert_eq!(press(Key::Tab, Modifiers::CTRL | Modifiers::SHIFT), tabs[tabs.len() - 1]);
    assert_eq!(press(Key::Tab, Modifiers::CTRL), tabs[0]);
    assert_eq!(press(Key::Num3, Modifiers::ALT), tabs[2]);
    assert_eq!(press(Key::Num9, Modifiers::ALT), tabs[tabs.len() - 1]);
}

#[test]
fn a_click_on_an_agent_out_for_a_stroll_opens_it() {
    let (ctx, mut state) = state_with_tabs(3);
    stroll::open(&ctx);
    run_pass(&ctx, &mut state, Vec::new());
    assert!(stroll::is_open(&ctx));
    run_pass(&ctx, &mut state, key_press(Key::Escape));
    assert!(!stroll::is_open(&ctx));
    assert_eq!(state.active_view, ActiveView::Conversation);

    stroll::open(&ctx);
    run_pass(&ctx, &mut state, Vec::new());
    state.command_center.open = true;
    state.command_center.just_opened = true;
    run_pass(&ctx, &mut state, Vec::new());
    assert!(!stroll::is_open(&ctx));
    run_pass(&ctx, &mut state, vec![egui::Event::Text("paseo".into())]);
    assert_eq!(state.command_center.query, "paseo");
    state.command_center.open = false;

    stroll::open(&ctx);
    run_pass(&ctx, &mut state, Vec::new());
    let before = state.selected_agent_id.clone();
    let seats = ["tab-0", "tab-1", "tab-2"].map(|id| stroll::where_is(&ctx, id).unwrap());
    for (seat, id) in seats.into_iter().zip(["tab-0", "tab-1", "tab-2"]) {
        if before.as_deref() == Some(id) {
            continue;
        }
        let pos = seat - Vec2::new(0.0, 24.0);
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        run_pass(&ctx, &mut state, vec![egui::Event::PointerMoved(pos)]);
        run_pass(&ctx, &mut state, vec![button(true)]);
        run_pass(&ctx, &mut state, vec![button(false)]);
        assert_eq!(state.selected_agent_id.as_deref(), Some(id));
        assert!(!stroll::is_open(&ctx));
        break;
    }
}

#[test]
fn a_closed_browser_tab_is_gone_before_the_engine_answers() {
    use crate::browser::{BrowserEvent, BrowserFrame, BrowserTabSummary};

    let (ctx, mut state) = test_ctx_and_state();
    let (events, receiver) = crossbeam_channel::unbounded();
    state.attach_browser(None, Some(receiver));
    let tab = |id: &str| BrowserTabSummary {
        browser_id: id.into(),
        url: format!("https://{id}.test/"),
        title: format!("Page {id}"),
        ..BrowserTabSummary::default()
    };
    let all = || BrowserEvent::TabsChanged(["one", "two", "three"].map(tab).into());
    let frame = |id: &str| {
        BrowserEvent::Frame(BrowserFrame { browser_id: id.into(), width: 1, height: 1, rgba: vec![0; 4] })
    };
    let open = |state: &AppState| -> Vec<String> {
        state.browser.tabs.iter().map(|tab| tab.browser_id.clone()).collect()
    };
    events.send(all()).unwrap();
    events.send(BrowserEvent::TabActivated("two".into())).unwrap();
    events.send(frame("two")).unwrap();
    state.open_browser_view();
    run_pass(&ctx, &mut state, Vec::new());
    assert_eq!(open(&state), ["one", "two", "three"]);

    run_pass(&ctx, &mut state, press_with(Key::W, Modifiers::COMMAND));
    assert_eq!(open(&state), ["one", "three"]);
    assert_eq!(state.browser.selected_tab_id.as_deref(), Some("three"));
    assert!(state.browser.textures.is_empty());

    // The engine was busy and still reports the tab.
    events.send(all()).unwrap();
    events.send(BrowserEvent::TabActivated("two".into())).unwrap();
    events.send(frame("two")).unwrap();
    run_pass(&ctx, &mut state, Vec::new());
    assert_eq!(open(&state), ["one", "three"]);
    assert_eq!(state.browser.selected_tab_id.as_deref(), Some("three"));
    assert!(state.browser.textures.is_empty());

    // A click in the strip closes as well, and another tab than the shown one leaves that open.
    let (shapes, _) = shapes_and_page(&mut state, &ctx);
    let title = shapes.iter().find_map(|s| match &s.shape {
        egui::Shape::Text(t) if t.galley.text() == "Page one" => Some(t.visual_bounding_rect().center()),
        _ => None,
    });
    let pos = title.expect("the tab in the strip");
    run_pass(&ctx, &mut state, vec![egui::Event::PointerMoved(pos)]);
    for pressed in [true, false] {
        let (button, modifiers) = (egui::PointerButton::Middle, Modifiers::NONE);
        run_pass(&ctx, &mut state, vec![egui::Event::PointerButton { pos, button, pressed, modifiers }]);
    }
    assert_eq!(open(&state), ["three"]);
    assert_eq!(state.browser.selected_tab_id.as_deref(), Some("three"));

    // Once the engine has closed them nothing is remembered.
    events.send(BrowserEvent::TabsChanged(vec![tab("three")])).unwrap();
    run_pass(&ctx, &mut state, Vec::new());
    assert_eq!(open(&state), ["three"]);
    assert!(state.browser.closing.is_empty());
}

#[test]
fn close_shortcut_in_browser_preserves_the_agent_tab() {
    let (ctx, mut state) = state_with_tabs(1);
    state.select_agent("tab-0".into());
    state.open_browser_view();

    run_pass(&ctx, &mut state, press_with(Key::W, Modifiers::COMMAND));

    assert!(state.workspace_tabs().iter().any(|id| id == "tab-0"));
}

#[test]
fn close_shortcut_asks_about_background_work() {
    let (ctx, mut state) = state_with_tabs(1);
    state.select_agent("tab-0".into());
    let work = crate::protocol::BackgroundWorkSummary { count: 1, running_count: None };
    state.agents.get_mut("tab-0").expect("the agent").snapshot.background_work = Some(work);

    run_pass(&ctx, &mut state, press_with(Key::W, Modifiers::COMMAND));

    assert!(state.loss_question.is_some() && !state.closed_tabs.contains("tab-0"));
}

#[test]
fn a_press_of_the_mouse_shows_a_tab_before_the_release() {
    let (ctx, mut state) = state_with_tabs(2);
    for (id, title) in [("tab-0", "Alpha"), ("tab-1", "Beta")] {
        state.agents.get_mut(id).unwrap().snapshot.title = Some(title.into());
    }
    // Tabs that glide are painted beside the place that takes the press.
    state.config.animate_interface = false;
    state.select_agent("agent-0".into());
    for _ in 0..6 {
        run_pass(&ctx, &mut state, Vec::new());
    }
    let place = |state: &mut AppState, title: &str| -> Pos2 {
        let (shapes, page) = shapes_and_page(state, &ctx);
        let top = page.top() - BAR_HEIGHT;
        let at = shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(t)
                if t.galley.text().contains(title) && t.pos.y >= top && t.pos.y < page.top() =>
            {
                Some(shape.transform_after_tessellation * t.pos)
            }
            _ => None,
        });
        Pos2::new(at.expect("the tab is painted").x + 12.0, top + BAR_HEIGHT * 0.5)
    };
    let button = |pos, pressed, modifiers| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers,
    };

    let beta = place(&mut state, "Beta");
    run_pass(&ctx, &mut state, vec![egui::Event::PointerMoved(beta)]);
    run_pass(&ctx, &mut state, vec![button(beta, true, Modifiers::NONE)]);
    assert_eq!(state.selected_agent_id.as_deref(), Some("tab-1"));
    // Selecting again would clear this.
    state.history_cursor = Some(0);
    run_pass(&ctx, &mut state, vec![button(beta, false, Modifiers::NONE)]);
    assert_eq!(state.selected_agent_id.as_deref(), Some("tab-1"));
    assert_eq!(state.history_cursor, Some(0));

    // A finger selects when it lifts, as it may scroll the tabs instead.
    let alpha = place(&mut state, "Alpha");
    let touch = |phase| egui::Event::Touch {
        device_id: egui::TouchDeviceId(0),
        id: egui::TouchId(0),
        phase,
        pos: alpha,
        force: None,
    };
    let down = vec![
        touch(egui::TouchPhase::Start),
        egui::Event::PointerMoved(alpha),
        button(alpha, true, Modifiers::NONE),
    ];
    run_pass(&ctx, &mut state, down);
    assert_eq!(state.selected_agent_id.as_deref(), Some("tab-1"));
    run_pass(&ctx, &mut state, vec![touch(egui::TouchPhase::End), button(alpha, false, Modifiers::NONE)]);
    assert_eq!(state.selected_agent_id.as_deref(), Some("tab-0"));

    // Ctrl+Click takes the tab into multi-send and leaves the page alone.
    let beta = place(&mut state, "Beta");
    let ctrl = egui::Event::ModifiersChanged(Modifiers::COMMAND);
    run_pass(&ctx, &mut state, vec![ctrl, egui::Event::PointerMoved(beta)]);
    for pressed in [true, false] {
        run_pass(&ctx, &mut state, vec![button(beta, pressed, Modifiers::COMMAND)]);
        assert_eq!(state.selected_agent_id.as_deref(), Some("tab-0"));
    }
    assert!(state.broadcast.is_targeted("tab-1"));
}

#[test]
fn tab_context_menu_lists_split_panes_by_title_and_replaces_target_pane() {
    let (ctx, mut state) = state_with_tabs(3);
    state.config.animate_interface = false;
    state.show_left_sidebar = false;
    for (id, title) in [("tab-0", "Alpha"), ("tab-1", "Beta"), ("tab-2", "Gamma")] {
        state.agents.get_mut(id).unwrap().snapshot.title = Some(title.into());
    }
    state.select_agent("tab-0".into());
    state.split_active(crate::tabs_layout::SplitAxis::Horizontal, Some("tab-1".into()));
    for _ in 0..4 {
        run_pass(&ctx, &mut state, Vec::new());
    }
    let find_text = |state: &mut AppState, label: &str| {
        shapes_and_page(state, &ctx).0.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(t) if t.galley.text() == label => Some(t.visual_bounding_rect().center()),
            _ => None,
        })
    };
    let gamma = find_text(&mut state, "Gamma").expect("Gamma tab in strip");
    click_button(&ctx, &mut state, gamma, egui::PointerButton::Secondary);
    run_pass(&ctx, &mut state, Vec::new());

    assert!(find_text(&mut state, "Move to pane 1").is_none(), "pane rows should name panes by title");
    let replace_beta = find_text(&mut state, "Show in place of “Beta”")
        .expect("context menu should offer replacing Beta pane by title");
    click_at(&ctx, &mut state, replace_beta);
    assert_eq!(state.split_visible_agents(), vec!["tab-0", "tab-2"]);
}

#[test]
fn tab_close_button_stays_visible_when_focused_by_keyboard() {
    let (ctx, mut state) = state_with_tabs(2);
    state.config.animate_interface = false;
    state.show_left_sidebar = false;
    state.agents.get_mut("tab-0").unwrap().snapshot.title = Some("Alpha".into());
    state.agents.get_mut("tab-1").unwrap().snapshot.title = Some("Beta".into());
    state.select_agent("tab-0".into());
    ctx.enable_accesskit();

    let access_nodes = |state: &mut AppState, events: Vec<egui::Event>| {
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 820.0))),
                events,
                ..Default::default()
            },
            |ui| crate::ui::render_app(ui, state),
        );
        out.textures_delta.clear();
        out.platform_output.accesskit_update
    };

    // Move pointer away from the tab bar so hover does not keep the close button alive.
    let _ = access_nodes(&mut state, vec![egui::Event::PointerMoved(Pos2::new(640.0, 600.0))]);

    // Tab until the inactive "Beta" tab receives keyboard focus, then Tab once more onto its Close button.
    let mut focused_beta = false;
    for _ in 0..40 {
        if let Some(update) = access_nodes(&mut state, key_press(Key::Tab)) {
            let focus = update.focus;
            if update
                .nodes
                .iter()
                .any(|(id, node)| *id == focus && node.label() == Some("Beta"))
            {
                focused_beta = true;
                break;
            }
        }
    }
    assert!(focused_beta, "keyboard Tab should reach inactive Beta tab");

    let update = access_nodes(&mut state, key_press(Key::Tab)).expect("accesskit update");
    let close_focus = update.focus;
    assert!(
        update
            .nodes
            .iter()
            .any(|(id, node)| *id == close_focus && node.label() == Some("Close tab")),
        "stepping from focused inactive tab must focus its Close tab button"
    );

    // Run another idle pass: the Close tab button must remain rendered and keep focus.
    let next = access_nodes(&mut state, Vec::new()).expect("next accesskit update");
    assert_eq!(next.focus, close_focus, "Close tab button must retain keyboard focus across frames");
    assert!(
        next.nodes
            .iter()
            .any(|(id, node)| *id == close_focus && node.label() == Some("Close tab")),
        "Close tab button must remain visible while keyboard-focused"
    );
}
