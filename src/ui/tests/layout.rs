use super::{raw_input, run_pass, shapes_and_page, state_with_tabs, test_ctx_and_state};
use crate::state::{ActiveView, AppState, ConnectionState};
use crate::ui::sidebar::BAR_HEIGHT;
use crate::ui::{arena, plugins, processes, render_app, schedules, skills, statistics, titlebar};
use egui::Ui;

fn list_subscriptions_plugin(state: &mut AppState) {
    state.plugins_listed = true;
    state.plugins.push(crate::plugins::PluginListItem {
        id: "subscriptions".into(),
        enabled: true,
        status: "running".into(),
        ..Default::default()
    });
}

#[test]
fn pages_start_at_the_same_left_edge() {
    type Show = fn(&mut Ui, &mut AppState);
    let pages: [(&str, Show); 9] = [
        ("Resources", processes::show_processes_screen),
        ("Statistics", statistics::show),
        ("Skills", skills::show),
        ("Cleanup", plugins::show_cleanup_screen),
        ("Subscriptions", plugins::show_subscriptions_screen),
        ("Aliases", plugins::show_aliases_screen),
        ("Schedules", schedules::show_schedules_screen),
        ("YOLO mode", plugins::show_yolo_screen),
        ("Agent Arena", arena::show),
    ];
    let (ctx, mut state) = test_ctx_and_state();
    let lefts = pages.map(|(title, show)| {
        let mut out = ctx.run_ui(raw_input(Vec::new()), |ui| show(ui, &mut state));
        out.textures_delta.clear();
        let left = out.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.text() == title => Some(text.pos.x.round()),
            _ => None,
        });
        left.unwrap_or_else(|| panic!("no title on {title}"))
    });
    assert_eq!(lefts, [lefts[0]; 9]);
}

#[test]
fn left_tab_layout_replaces_the_top_strip_only_when_the_workspace_sidebar_is_hidden() {
    let (ctx, mut state) = state_with_tabs(2);
    state.config.animate_interface = false;
    state.config.tabs_on_left = true;
    let tabs = state.workspace_tabs();
    for (i, id) in tabs.iter().enumerate() {
        state.agents.get_mut(id).unwrap().snapshot.title = Some(format!("Test tab {i}"));
    }

    let mut tab_positions = |sidebar_open| {
        state.show_left_sidebar = sidebar_open;
        let (shapes, page) = shapes_and_page(&mut state, &ctx);
        let positions = ["Test tab 0", "Test tab 1"].map(|label| {
            shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) if text.galley.text() == label => Some(text.pos),
                    _ => None,
                })
                .expect("tab title is visible")
        });
        (positions, page)
    };

    let ([first, second], page) = tab_positions(false);
    assert!(first.x < page.left() && second.x < page.left());
    assert!(first.y >= page.top() && second.y > first.y);

    let ([first, second], page) = tab_positions(true);
    let top = page.top() - BAR_HEIGHT;
    assert!(first.y >= top && first.y < page.top() && second.y >= top && second.y < page.top());
    assert!(second.x > first.x);
}

#[test]
fn opening_the_only_tab_paints_no_fade_over_it() {
    let (ctx, mut state) = test_ctx_and_state();
    for _ in 0..12 {
        state.render_cache.invalidate();
        let mut out = ctx.run_ui(raw_input(Vec::new()), |ui| render_app(ui, &mut state));
        out.textures_delta.clear();
        let top = titlebar::top_offset(&state);
        let is_fade = |shape: &&egui::epaint::ClippedShape| match &shape.shape {
            egui::Shape::Mesh(mesh) => {
                // A spinner is lower.
                let bounds = mesh.calc_bounds();
                bounds.top() >= top
                    && bounds.bottom() < top + BAR_HEIGHT
                    && bounds.height() > 20.0
                    && mesh.vertices.iter().any(|v| v.color != mesh.vertices[0].color)
            }
            _ => false,
        };
        assert_eq!(out.shapes.iter().filter(is_fade).count(), 0);
    }
}

#[test]
fn what_scrolls_on_a_page_stays_inside_its_border() {
    let (ctx, mut state) = test_ctx_and_state();
    state.active_view = ActiveView::Settings;
    run_pass(&ctx, &mut state, Vec::new());
    let (shapes, page) = shapes_and_page(&mut state, &ctx);
    let mut count = 0;
    for shape in &shapes {
        if matches!(shape.shape, egui::Shape::Text(_)) && page.contains_rect(shape.clip_rect) {
            count += 1;
            assert!(page.shrink(1.0).contains_rect(shape.clip_rect), "{:?} in {page:?}", shape.clip_rect);
        }
    }
    assert!(count > 5, "{count}");
}

#[test]
fn the_rule_under_the_side_tabs_continues_the_edge_of_the_page() {
    let (ctx, mut state) = test_ctx_and_state();
    state.show_right_explorer = true;
    run_pass(&ctx, &mut state, Vec::new());
    let (shapes, page) = shapes_and_page(&mut state, &ctx);
    let rule = shapes.iter().find_map(|s| match &s.shape {
        egui::Shape::Rect(r) if r.rect.height() == 1.0 && r.rect.left() >= page.right() => Some(r.rect),
        _ => None,
    });
    assert_eq!(rule.map(|r| r.top()), Some(page.top()));
}

#[test]
fn a_page_without_a_connection_does_not_claim_to_be_empty() {
    let (ctx, mut state) = test_ctx_and_state();
    list_subscriptions_plugin(&mut state);
    state.agents.clear();
    state.rebuild_sorted_agents();
    let pages = [
        (ActiveView::BetterPaseoTasks, "No tasks yet"),
        (ActiveView::Map, "No workspaces yet"),
        (ActiveView::Sweep, "Nothing to sweep"),
        (ActiveView::Subscriptions, "No accounts"),
        (ActiveView::Processes, "Resources not available"),
    ];
    state.remote_resources.unsupported = Some("not on this daemon".into());
    for (view, empty) in pages {
        for connected in [false, true] {
            state.connection = match connected {
                true => ConnectionState::Connected(Default::default()),
                false => ConnectionState::Disconnected("Connection refused".into()),
            };
            state.active_view = view;
            run_pass(&ctx, &mut state, Vec::new());
            let (shapes, _) = shapes_and_page(&mut state, &ctx);
            let shows = |wanted: &str| {
                shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == wanted))
            };
            assert_eq!(shows(empty), connected, "{empty}");
            assert_eq!(shows("Connection settings"), !connected, "{empty}");
        }
    }
}

#[test]
fn the_empty_states_of_pages_are_at_the_same_height() {
    let (ctx, mut state) = test_ctx_and_state();
    list_subscriptions_plugin(&mut state);
    state.connection = ConnectionState::Connected(Default::default());
    state.agents.clear();
    state.rebuild_sorted_agents();
    let pages = [
        (ActiveView::BetterPaseoTasks, "No tasks yet"),
        (ActiveView::Subscriptions, "No accounts"),
    ];
    let tops = pages.map(|(view, title)| {
        state.active_view = view;
        run_pass(&ctx, &mut state, Vec::new());
        let (shapes, _) = shapes_and_page(&mut state, &ctx);
        let top = shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.text() == title => Some(text.pos.y),
            _ => None,
        });
        top.unwrap_or_else(|| panic!("{title}"))
    });
    assert_eq!(tops[0], tops[1]);
}


#[test]
fn subscriptions_explains_missing_plugins_and_offline_hosts() {
    let (ctx, mut state) = test_ctx_and_state();
    state.active_view = ActiveView::Subscriptions;
    for (connection, listed, expected) in [
        (ConnectionState::Connecting("ws://example.invalid/ws".into()), false, "Connecting"),
        (ConnectionState::Disconnected("Connection refused".into()), false, "Connection settings"),
        (ConnectionState::Connected(Default::default()), false, "Loading subscriptions"),
        (ConnectionState::Connected(Default::default()), true, "Subscriptions unavailable"),
    ] {
        state.connection = connection;
        state.plugins_listed = listed;
        run_pass(&ctx, &mut state, Vec::new());
        let (shapes, _) = shapes_and_page(&mut state, &ctx);
        let shows = |label| {
            shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == label))
        };
        assert!(shows(expected), "missing {expected}");
        assert!(!shows("No accounts"));
    }
}
