use super::{press_with, run_pass, shapes_and_page, state_with_tabs, test_ctx_and_state};
use crate::protocol::{AgentSnapshot, TimelineItem};
use crate::state::{AgentEntry, AgentTimeline, AppState};
use crate::ui::composer;
use crate::ui::sidebar::BAR_HEIGHT;
use egui::{Key, Modifiers, Pos2, Vec2};

#[test]
fn tab_grouping_split_panes_and_broadcast_shortcuts_work_end_to_end() {
    let (ctx, mut state) = state_with_tabs(3);
    for i in 0..3 {
        let id = format!("tab-{i}");
        let tl = state
            .timelines
            .entry(id.clone())
            .or_insert_with(|| AgentTimeline::new(&id));
        tl.loaded = true;
        tl.push_item(
            TimelineItem::UserMessage {
                text: format!("Hello from {id}"),
                message_id: None,
                client_message_id: None,
                images: Vec::new(),
            },
            "2026-12-28T10:00:00Z",
            Some(1),
        );
    }
    state.select_agent("tab-0".into());
    run_pass(&ctx, &mut state, Vec::new());

    // Ctrl+Shift+G creates a tab group for the active tab.
    run_pass(&ctx, &mut state, press_with(Key::G, Modifiers::COMMAND | Modifiers::SHIFT));
    assert_eq!(state.tab_groups.groups.len(), 1);
    assert!(state.tab_groups.group_of("tab-0").is_some());

    // Ctrl+\ splits horizontally and shows both panes simultaneously.
    run_pass(&ctx, &mut state, press_with(Key::Backslash, Modifiers::COMMAND));
    assert!(state.is_split());
    assert_eq!(state.split_visible_agents().len(), 2);
    run_pass(&ctx, &mut state, Vec::new());

    // Ctrl+Shift+\ splits vertically into 3 panes.
    run_pass(
        &ctx,
        &mut state,
        press_with(Key::Pipe, Modifiers::COMMAND | Modifiers::SHIFT),
    );
    assert_eq!(state.split_visible_agents().len(), 3);
    run_pass(&ctx, &mut state, Vec::new());

    // Ctrl+] cycles active split pane.
    let before = state.split_layout.as_ref().unwrap().active_pane;
    run_pass(&ctx, &mut state, press_with(Key::CloseBracket, Modifiers::COMMAND));
    assert_ne!(state.split_layout.as_ref().unwrap().active_pane, before);

    // Ctrl+Shift+M toggles multi-send to all split panes.
    run_pass(&ctx, &mut state, press_with(Key::M, Modifiers::COMMAND | Modifiers::SHIFT));
    assert!(state.broadcast.active);
    assert_eq!(state.broadcast_valid_targets().len(), 3);
    run_pass(&ctx, &mut state, Vec::new());

    // Pressing Ctrl+Shift+M again clears multi-send.
    run_pass(&ctx, &mut state, press_with(Key::M, Modifiers::COMMAND | Modifiers::SHIFT));
    assert!(!state.broadcast.active);

    // Closing split panes with Ctrl+Shift+W / Ctrl+Alt+W collapses back to single-pane mode.
    run_pass(&ctx, &mut state, press_with(Key::W, Modifiers::COMMAND | Modifiers::SHIFT));
    assert!(state.is_split());
    run_pass(&ctx, &mut state, press_with(Key::W, Modifiers::COMMAND | Modifiers::ALT));
    assert!(!state.is_split());
    run_pass(&ctx, &mut state, Vec::new());

    // Ctrl+Alt+\ exits multi-pane split view immediately.
    run_pass(&ctx, &mut state, press_with(Key::Backslash, Modifiers::COMMAND));
    run_pass(
        &ctx,
        &mut state,
        press_with(Key::Backslash, Modifiers::COMMAND | Modifiers::SHIFT),
    );
    assert_eq!(state.split_visible_agents().len(), 3);
    run_pass(
        &ctx,
        &mut state,
        press_with(Key::Backslash, Modifiers::COMMAND | Modifiers::ALT),
    );
    assert!(!state.is_split());
    run_pass(&ctx, &mut state, Vec::new());
}

#[test]
fn two_split_panes_showing_same_agent_scroll_independently_with_distinct_ids_and_composer_focus() {
    let (ctx, mut state) = test_ctx_and_state();
    let tl = state
        .timelines
        .entry("agent-0".into())
        .or_insert_with(|| AgentTimeline::new("agent-0"));
    tl.loaded = true;
    for i in 0..60 {
        tl.push_item(
            TimelineItem::UserMessage {
                text: format!("Duplicate-pane msg {i}"),
                message_id: None,
                client_message_id: None,
                images: Vec::new(),
            },
            "2026-12-28T10:00:00Z",
            Some(i),
        );
    }

    // Open two horizontal panes both showing "agent-0".
    state.split_active(crate::tabs_layout::SplitAxis::Horizontal, Some("agent-0".into()));
    assert!(state.is_split());
    let panes = state.split_layout.as_ref().unwrap().pane_ids();
    assert_eq!(panes.len(), 2);
    assert_eq!(state.split_layout.as_ref().unwrap().agent_of_pane(panes[0]), Some("agent-0"));
    assert_eq!(state.split_layout.as_ref().unwrap().agent_of_pane(panes[1]), Some("agent-0"));

    // Focus composer and settle layout.
    state.focus_composer = true;
    for _ in 0..30 {
        run_pass(&ctx, &mut state, Vec::new());
    }
    let focused = ctx.memory(|m| m.focused());
    assert_eq!(focused, Some(composer::composer_id()), "composer should be focused");

    // Locate each pane's horizontal center from the rendered page bounds.
    let (_, page) = shapes_and_page(&mut state, &ctx);
    let mid_x = page.center().x;
    let left_pane_pt = Pos2::new((page.left() + mid_x) * 0.5, page.top() + 200.0);
    let right_pane_pt = Pos2::new((mid_x + page.right()) * 0.5, page.top() + 200.0);

    let visible_y_in = |state: &mut AppState, label: &str, x_min: f32, x_max: f32| -> Option<f32> {
        let (shapes, _) = shapes_and_page(state, &ctx);
        shapes.iter().find_map(|s| match &s.shape {
            egui::Shape::Text(t)
                if t.galley.text() == label && t.pos.x >= x_min && t.pos.x <= x_max =>
            {
                Some(t.pos.y)
            }
            _ => None,
        })
    };

    let left_y0 = visible_y_in(&mut state, "Duplicate-pane msg 55", page.left(), mid_x)
        .expect("msg 55 visible in left pane");
    let right_y0 = visible_y_in(&mut state, "Duplicate-pane msg 55", mid_x, page.right())
        .expect("msg 55 visible in right pane");

    // Wheel up over ONLY the left pane: left pane scrolls up while right pane stays pinned at bottom.
    run_pass(&ctx, &mut state, vec![egui::Event::PointerMoved(left_pane_pt)]);
    run_pass(
        &ctx,
        &mut state,
        vec![egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: Vec2::new(0.0, 2.0),
            source: egui::MouseWheelSource::Unknown,
            phase: egui::TouchPhase::Move,
            modifiers: Modifiers::NONE,
        }],
    );
    for _ in 0..20 {
        run_pass(&ctx, &mut state, Vec::new());
    }

    let left_y1 = visible_y_in(&mut state, "Duplicate-pane msg 55", page.left(), mid_x)
        .unwrap_or(f32::INFINITY);
    let right_y1 = visible_y_in(&mut state, "Duplicate-pane msg 55", mid_x, page.right())
        .expect("msg 55 still visible in right pane");
    assert!(
        left_y1 > left_y0 + 2.0 * fastframe_scroll::WHEEL_STEP - 2.0,
        "left pane should scroll independently: left_y0={left_y0} left_y1={left_y1}"
    );
    assert!(
        (right_y1 - right_y0).abs() < 2.0,
        "right pane must stay unaffected: right_y0={right_y0} right_y1={right_y1}"
    );

    // Appending a new live message keeps left pane scrolled up (independent stick_to_bottom)
    // while right pane stays at the bottom.
    state
        .timelines
        .get_mut("agent-0")
        .unwrap()
        .push_item(
            TimelineItem::UserMessage {
                text: "Duplicate-pane msg 60".into(),
                message_id: None,
                client_message_id: None,
                images: Vec::new(),
            },
            "2026-12-28T10:01:00Z",
            Some(60),
        );
    for _ in 0..6 {
        run_pass(&ctx, &mut state, Vec::new());
    }
    assert!(
        visible_y_in(&mut state, "Duplicate-pane msg 60", mid_x, page.right()).is_some(),
        "right pane should stick to bottom on new message"
    );
    assert!(
        visible_y_in(&mut state, "Duplicate-pane msg 60", page.left(), mid_x).is_none(),
        "left pane scrolled up must not snap to bottom when right pane is at bottom"
    );

    // Composer keeps focus and accepts typed text while two panes show the same agent.
    assert_eq!(ctx.memory(|m| m.focused()), Some(composer::composer_id()));
    run_pass(&ctx, &mut state, vec![egui::Event::Text("Same agent test".into())]);
    assert_eq!(state.composer_text, "Same agent test");

    // Clicking left pane activates pane 0; clicking right pane activates pane 1;
    // re-selecting agent-0 via tab bar preserves active_pane instead of jumping back to pane 0.
    run_pass(
        &ctx,
        &mut state,
        vec![egui::Event::PointerButton {
            pos: left_pane_pt,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        }],
    );
    assert_eq!(state.split_layout.as_ref().unwrap().active_pane, panes[0]);
    run_pass(
        &ctx,
        &mut state,
        vec![egui::Event::PointerButton {
            pos: right_pane_pt,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        }],
    );
    assert_eq!(state.split_layout.as_ref().unwrap().active_pane, panes[1]);
    state.select_agent("agent-0".into());
    assert_eq!(state.split_layout.as_ref().unwrap().active_pane, panes[1]);
}

#[test]
fn dragging_tabs_reorders_in_bar_and_drops_into_split_view() {
    let (ctx, mut state) = state_with_tabs(3);
    for (id, title) in [("tab-0", "Alpha"), ("tab-1", "Beta"), ("tab-2", "Gamma")] {
        if let Some(entry) = state.agents.get_mut(id) {
            entry.snapshot.title = Some(title.into());
        }
    }
    for _ in 0..6 {
        run_pass(&ctx, &mut state, Vec::new());
    }
    let tab_pos = |state: &mut AppState, ctx: &egui::Context, needle: &str| -> Pos2 {
        let sidebar_right = state.left_sidebar_width;
        let (shapes, page) = shapes_and_page(state, ctx);
        let top = page.top() - BAR_HEIGHT;
        shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(t)
                    if t.galley.text().contains(needle)
                        && t.pos.y >= top
                        && t.pos.y < page.top() =>
                {
                    let p = shape.transform_after_tessellation * t.pos;
                    (p.x >= sidebar_right).then(|| Pos2::new(p.x + 12.0, top + BAR_HEIGHT * 0.5))
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("tab containing {needle:?} not painted"))
    };
    let drag = |ctx: &egui::Context, state: &mut AppState, from: Pos2, steps: &[Pos2]| {
        run_pass(ctx, state, vec![egui::Event::PointerMoved(from)]);
        run_pass(
            ctx,
            state,
            vec![egui::Event::PointerButton {
                pos: from,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            }],
        );
        for &pt in steps {
            run_pass(ctx, state, vec![egui::Event::PointerMoved(pt)]);
        }
        let end = *steps.last().unwrap_or(&from);
        run_pass(
            ctx,
            state,
            vec![egui::Event::PointerButton {
                pos: end,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            }],
        );
        for _ in 0..4 {
            run_pass(ctx, state, Vec::new());
        }
    };

    assert_eq!(
        state.visual_workspace_tabs(),
        vec!["agent-0", "tab-0", "tab-1", "tab-2"]
    );

    // 1. Drag tab-0 ("Alpha") past tab-1 ("Beta") and tab-2 ("Gamma") in the tab bar.
    let p0 = tab_pos(&mut state, &ctx, "Alpha");
    let p1 = tab_pos(&mut state, &ctx, "Beta");
    let p2 = tab_pos(&mut state, &ctx, "Gamma");
    drag(
        &ctx,
        &mut state,
        p0,
        &[
            Pos2::new(p0.x + 12.0, p0.y),
            Pos2::new(p1.x + 40.0, p0.y),
            Pos2::new(p2.x + 60.0, p0.y),
        ],
    );
    assert_eq!(
        state.visual_workspace_tabs(),
        vec!["agent-0", "tab-1", "tab-2", "tab-0"]
    );

    // 2. Pressing Escape mid-drag cancels and restores the pre-drag tab order.
    let p_tab1_esc = tab_pos(&mut state, &ctx, "Beta");
    let p_tab2_esc = tab_pos(&mut state, &ctx, "Gamma");
    run_pass(&ctx, &mut state, vec![egui::Event::PointerMoved(p_tab1_esc)]);
    run_pass(
        &ctx,
        &mut state,
        vec![egui::Event::PointerButton {
            pos: p_tab1_esc,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        }],
    );
    run_pass(
        &ctx,
        &mut state,
        vec![egui::Event::PointerMoved(Pos2::new(
            p_tab2_esc.x + 40.0,
            p_tab1_esc.y,
        ))],
    );
    run_pass(&ctx, &mut state, press_with(Key::Escape, Modifiers::NONE));
    run_pass(
        &ctx,
        &mut state,
        vec![egui::Event::PointerButton {
            pos: Pos2::new(p_tab2_esc.x + 40.0, p_tab1_esc.y),
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }],
    );
    assert_eq!(
        state.visual_workspace_tabs(),
        vec!["agent-0", "tab-1", "tab-2", "tab-0"]
    );

    // 3. Drag tab-1 ("Beta") down to the right edge of the conversation area to split horizontally.
    state.select_agent("tab-0".into());
    for _ in 0..4 {
        run_pass(&ctx, &mut state, Vec::new());
    }
    let (_, page) = shapes_and_page(&mut state, &ctx);
    let p_tab1 = tab_pos(&mut state, &ctx, "Beta");
    let split_right = Pos2::new(page.right() - 40.0, page.top() + 140.0);
    drag(
        &ctx,
        &mut state,
        p_tab1,
        &[
            Pos2::new(p_tab1.x, p_tab1.y + 12.0),
            Pos2::new(split_right.x, split_right.y),
        ],
    );
    assert!(state.is_split(), "dropping a tab on the right side must open split view");
    assert_eq!(state.split_visible_agents(), vec!["tab-0", "tab-1"]);
    // Tearing off into split view must preserve the tab bar order.
    assert_eq!(
        state.visual_workspace_tabs(),
        vec!["agent-0", "tab-1", "tab-2", "tab-0"]
    );

    // 4. Drag tab-2 ("Gamma") down to the bottom of the right pane to create a 3rd pane.
    let p_tab2 = tab_pos(&mut state, &ctx, "Gamma");
    let right_pane_bottom = Pos2::new(page.left() + page.width() * 0.75, page.top() + 520.0);
    drag(
        &ctx,
        &mut state,
        p_tab2,
        &[
            Pos2::new(p_tab2.x, p_tab2.y + 12.0),
            right_pane_bottom,
        ],
    );
    assert_eq!(state.split_visible_agents(), vec!["tab-0", "tab-1", "tab-2"]);

    // 5. Dragging a split pane header onto the center of another pane swaps them.
    let left_pane_center = Pos2::new(page.left() + page.width() * 0.25, page.top() + 300.0);
    let right_top_header = Pos2::new(page.left() + page.width() * 0.65, page.top() + 15.0);
    drag(
        &ctx,
        &mut state,
        right_top_header,
        &[
            Pos2::new(right_top_header.x - 20.0, right_top_header.y + 20.0),
            left_pane_center,
        ],
    );
    let agents_after_swap = state.split_visible_agents();
    assert_eq!(agents_after_swap.len(), 3);
    assert_eq!(agents_after_swap[0], "tab-1");
    assert_eq!(agents_after_swap[1], "tab-0");

    // 6. Dragging a tab into an expanded tab group adds it to that group, and dragging it
    // back left past the group chip removes it from the group.
    state.unsplit_all(Some("tab-0".into()));
    let gid = state.create_tab_group(Some("tab-2".into()), Some("Work".into()));
    for _ in 0..4 {
        run_pass(&ctx, &mut state, Vec::new());
    }
    let p_beta = tab_pos(&mut state, &ctx, "Beta");
    let p_chip = tab_pos(&mut state, &ctx, "Work");
    drag(
        &ctx,
        &mut state,
        p_beta,
        &[
            Pos2::new(p_beta.x + 12.0, p_beta.y),
            Pos2::new(p_chip.x + 50.0, p_beta.y),
        ],
    );
    assert_eq!(
        state.tab_groups.group_of("tab-1").map(|g| g.id.as_str()),
        Some(gid.as_str())
    );

    let p_beta_in = tab_pos(&mut state, &ctx, "Beta");
    let p_chip_after = tab_pos(&mut state, &ctx, "Work");
    drag(
        &ctx,
        &mut state,
        p_beta_in,
        &[
            Pos2::new(p_beta_in.x - 12.0, p_beta_in.y),
            Pos2::new(p_chip_after.x - 50.0, p_beta_in.y),
        ],
    );
    assert!(state.tab_groups.group_of("tab-1").is_none());
}

#[test]
fn split_pane_maximize_shortcut_toggles_non_destructively_and_preserves_ratios() {
    let (ctx, mut state) = test_ctx_and_state();
    for id in ["agent-1", "agent-2"] {
        let snap = AgentSnapshot {
            id: id.into(),
            provider: "claude".into(),
            cwd: "/tmp/repo".into(),
            status: "idle".into(),
            title: Some(format!("Task {id}")),
            ..Default::default()
        };
        state
            .agents
            .insert(id.into(), AgentEntry::from_snapshot(snap, None));
    }
    state.rebuild_sorted_agents();
    state.open_tabs = vec!["agent-0".into(), "agent-1".into(), "agent-2".into()];

    state.split_active(crate::tabs_layout::SplitAxis::Horizontal, Some("agent-1".into()));
    let active = state.split_layout.as_ref().unwrap().active_pane;
    state.split_pane(active, crate::tabs_layout::SplitAxis::Vertical, Some("agent-2".into()));
    state
        .split_layout
        .as_mut()
        .unwrap()
        .set_ratio_at_path(&[], 0.35);
    state
        .split_layout
        .as_mut()
        .unwrap()
        .set_ratio_at_path(&[true], 0.65);
    let original_root = state.split_layout.as_ref().unwrap().root.clone();

    // Ctrl+Shift+Enter maximizes the active split pane without mutating the split tree.
    run_pass(
        &ctx,
        &mut state,
        press_with(Key::Enter, Modifiers::COMMAND | Modifiers::SHIFT),
    );
    assert!(state.is_split_pane_maximized());
    assert_eq!(state.split_layout.as_ref().unwrap().root, original_root);

    // Pressing Ctrl+Shift+Enter again restores the exact previous split tree and ratios.
    run_pass(
        &ctx,
        &mut state,
        press_with(Key::Enter, Modifiers::COMMAND | Modifiers::SHIFT),
    );
    assert!(!state.is_split_pane_maximized());
    assert_eq!(state.split_layout.as_ref().unwrap().root, original_root);

    // Closing the maximized pane clears maximized state cleanly.
    run_pass(
        &ctx,
        &mut state,
        press_with(Key::Enter, Modifiers::COMMAND | Modifiers::SHIFT),
    );
    assert!(state.is_split_pane_maximized());
    let max_pane = state
        .split_layout
        .as_ref()
        .unwrap()
        .maximized_pane()
        .unwrap();
    state.close_split_pane(max_pane);
    assert!(!state.is_split_pane_maximized());
    assert!(state.is_split());
}

#[test]
fn clicking_open_popup_over_inactive_split_pane_does_not_steal_pane_focus() {
    let (ctx, mut state) = state_with_tabs(2);
    state.config.animate_interface = false;
    state.select_agent("tab-0".into());
    state.split_active(crate::tabs_layout::SplitAxis::Horizontal, Some("tab-1".into()));
    let panes = state.split_layout.as_ref().unwrap().pane_ids();
    state.focus_split_pane(panes[0]);
    for _ in 0..4 {
        run_pass(&ctx, &mut state, Vec::new());
    }
    let (_, page) = shapes_and_page(&mut state, &ctx);
    // Open a popup via the left pane's context menu, then press inside the right pane while a popup is open.
    let left_hdr = Pos2::new(page.left() + 80.0, page.top() + 15.0);
    run_pass(&ctx, &mut state, vec![egui::Event::PointerMoved(left_hdr)]);
    for pressed in [true, false] {
        run_pass(
            &ctx,
            &mut state,
            vec![egui::Event::PointerButton {
                pos: left_hdr,
                button: egui::PointerButton::Secondary,
                pressed,
                modifiers: Modifiers::NONE,
            }],
        );
    }
    run_pass(&ctx, &mut state, Vec::new());
    assert!(egui::Popup::is_any_open(&ctx), "context menu popup should be open");

    let right_pane_pt = Pos2::new(page.right() - 80.0, page.top() + 120.0);
    run_pass(
        &ctx,
        &mut state,
        vec![egui::Event::PointerButton {
            pos: right_pane_pt,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        }],
    );
    assert_eq!(
        state.split_layout.as_ref().unwrap().active_pane,
        panes[0],
        "clicking while a popup is open must not steal focus to an underlying inactive pane"
    );
}

#[test]
fn split_divider_keyboard_arrows_adjust_ratio_and_enter_resets_to_center() {
    let (ctx, mut state) = state_with_tabs(2);
    state.config.animate_interface = false;
    state.select_agent("tab-0".into());
    state.split_active(crate::tabs_layout::SplitAxis::Horizontal, Some("tab-1".into()));
    ctx.enable_accesskit();

    let mut divider_found = false;
    let out = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 820.0))),
            ..Default::default()
        },
        |ui| crate::ui::render_app(ui, &mut state),
    );
    if let Some(update) = out.platform_output.accesskit_update {
        for (_node_id, node) in update.nodes {
            if node.label() == Some("Resize side-by-side panes") {
                divider_found = true;
                break;
            }
        }
    }
    assert!(divider_found, "AccessKit tree should expose Resize side-by-side panes slider");

    // Click the divider center to focus it, then step right with ArrowRight and reset with Enter.
    let (_, page) = shapes_and_page(&mut state, &ctx);
    let div_pos = Pos2::new(page.center().x, page.center().y);
    run_pass(&ctx, &mut state, vec![egui::Event::PointerMoved(div_pos)]);
    for pressed in [true, false] {
        run_pass(
            &ctx,
            &mut state,
            vec![egui::Event::PointerButton {
                pos: div_pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            }],
        );
    }
    let ratio = |s: &AppState| match s.split_layout.as_ref().unwrap().root {
        crate::tabs_layout::SplitNode::Split { ratio, .. } => ratio,
        _ => panic!("expected split root"),
    };
    let start = ratio(&state);
    assert!((start - 0.5).abs() < 0.001);

    // Focus the divider widget via memory and adjust via ArrowRight + Shift+ArrowRight, then Enter.
    let focused_id = ctx.memory(|m| m.focused());
    if focused_id.is_none() {
        // Tab until the divider slider receives focus (or locate via AccessKit id).
        for _ in 0..40 {
            run_pass(&ctx, &mut state, press_with(Key::Tab, Modifiers::NONE));
            let is_slider = ctx
                .run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 820.0))),
                        ..Default::default()
                    },
                    |ui| crate::ui::render_app(ui, &mut state),
                )
                .platform_output
                .accesskit_update
                .is_some_and(|u| {
                    let focus = u.focus;
                    u.nodes.iter().any(|(id, n)| *id == focus && n.label() == Some("Resize side-by-side panes"))
                });
            if is_slider {
                break;
            }
        }
    }
    run_pass(&ctx, &mut state, press_with(Key::ArrowRight, Modifiers::NONE));
    assert!(ratio(&state) > start + 0.015, "ArrowRight should widen first pane: {}", ratio(&state));

    let after_small = ratio(&state);
    run_pass(&ctx, &mut state, press_with(Key::ArrowRight, Modifiers::SHIFT));
    assert!(ratio(&state) > after_small + 0.06, "Shift+ArrowRight should take a larger step");

    run_pass(&ctx, &mut state, press_with(Key::Enter, Modifiers::NONE));
    assert!((ratio(&state) - 0.5).abs() < 0.001, "Enter should reset split divider to 50%, got {}", ratio(&state));
}

#[test]
fn empty_split_pane_hides_internal_tailremote_browser_tab_and_keeps_actions_visible() {
    use crate::browser::BrowserTabSummary;

    let (ctx, mut state) = state_with_tabs(1);
    state.config.animate_interface = false;
    state.show_left_sidebar = false;
    state.agents.retain(|id, _| id == "tab-0");
    state.open_tabs = vec!["tab-0".into()];
    state.rebuild_sorted_agents();
    state.select_agent("tab-0".into());
    state.cua.tailremote_tab_id = Some("br-internal".into());
    state.browser.tabs = vec![BrowserTabSummary {
        browser_id: "br-internal".into(),
        workspace_id: "w1".into(),
        url: "http://127.0.0.1:9999/".into(),
        title: "Internal Tailremote".into(),
        ..BrowserTabSummary::default()
    }];
    state.split_active(crate::tabs_layout::SplitAxis::Horizontal, None);
    // Force the second pane to be empty so render_empty_pane draws.
    let panes = state.split_layout.as_ref().unwrap().pane_ids();
    assert_eq!(panes.len(), 2);
    state
        .split_layout
        .as_mut()
        .unwrap()
        .set_pane_content(panes[1], None);

    let (shapes, _) = shapes_and_page(&mut state, &ctx);
    let labels: Vec<&str> = shapes
        .iter()
        .filter_map(|s| match &s.shape {
            egui::Shape::Text(t) => Some(t.galley.text()),
            _ => None,
        })
        .collect();
    assert!(
        !labels.contains(&"Internal Tailremote"),
        "internal CUA tailremote browser tab must not appear in empty split pane picker: {labels:?}"
    );
    assert!(
        labels.contains(&"Start a new tab in this pane."),
        "empty split pane with no candidates should show concise start copy: {labels:?}"
    );
    assert!(
        labels.contains(&"Close pane"),
        "empty split pane should keep Close pane button visible: {labels:?}"
    );
}
