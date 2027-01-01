mod composer_input;
mod context_menus;
mod conversation;
mod instant_commands;
mod high_contrast;
mod keyboard;
mod layout;
mod motion_and_replay;
mod navigation;
mod palette;
mod phone_parity;
mod preferences;
mod sidebar_drop;
mod split_panes;
mod tab_actions;
mod themes;
mod titles;
mod update_toast;
mod window_controls;
mod workspaces;
mod zen_theme;

use crate::config::AppConfig;
use crate::motion;
use crate::protocol::AgentSnapshot;
use crate::state::{AgentEntry, AppState};
use crate::theme::ThemeKind;
use crate::ui::sidebar::BAR_HEIGHT;
use crate::ui::{CARD_RADIUS, accept_slow_clicks, render_app, titlebar};
use egui::{Key, Modifiers, Pos2, Rect, Vec2};

pub fn test_ctx_and_state() -> (egui::Context, AppState) {
    let ctx = egui::Context::default();
    accept_slow_clicks(&ctx);
    let tr = fastframe_text::detect();
    let mut state = AppState::new(
        "ws://127.0.0.1:6767/ws".into(),
        None,
        ThemeKind::PaseoDark,
        tr,
        None,
        AppConfig::default(),
    );
    let snap = AgentSnapshot {
        id: "agent-0".into(),
        provider: "claude".into(),
        cwd: "/tmp/repo".into(),
        status: "running".into(),
        title: Some("Running task".into()),
        ..Default::default()
    };
    state
        .agents
        .insert(snap.id.clone(), AgentEntry::from_snapshot(snap, None));
    state.rebuild_sorted_agents();
    state.select_agent("agent-0".into());
    (ctx, state)
}

fn raw_input(events: Vec<egui::Event>) -> egui::RawInput {
    egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 820.0))),
        events,
        ..Default::default()
    }
}

pub fn run_pass(ctx: &egui::Context, state: &mut AppState, events: Vec<egui::Event>) {
    let mut out = ctx.run_ui(raw_input(events), |ui| render_app(ui, state));
    out.textures_delta.clear();
}

pub fn key_press(key: Key) -> Vec<egui::Event> {
    vec![egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    }]
}

pub(super) fn press_with(key: Key, modifiers: Modifiers) -> Vec<egui::Event> {
    vec![egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }]
}

/// Three projects with a workspace each, "w0" to "w2", in the order of their names.
fn state_with_workspaces() -> (egui::Context, AppState) {
    let (ctx, mut state) = test_ctx_and_state();
    state.config.animate_interface = false;
    for n in 0..3 {
        let ws = crate::protocol::WorkspaceDescriptor {
            id: format!("w{n}"),
            project_id: Some(format!("p{n}")),
            project_display_name: Some(format!("Project {n}")),
            name: "Main".into(),
            // Sorted by age, the last project would come first.
            updated_at: Some(format!("2026-01-0{}T00:00:00Z", n + 1)),
            ..Default::default()
        };
        state.workspaces.insert(ws.id.clone(), ws);
    }
    state.rebuild_sorted_workspaces();
    run_pass(&ctx, &mut state, Vec::new());
    (ctx, state)
}

fn click_at(ctx: &egui::Context, state: &mut AppState, pos: Pos2) {
    click_button(ctx, state, pos, egui::PointerButton::Primary);
}

fn click_button(ctx: &egui::Context, state: &mut AppState, pos: Pos2, button: egui::PointerButton) {
    run_pass(ctx, state, vec![egui::Event::PointerMoved(pos)]);
    for pressed in [true, false] {
        run_pass(ctx, state, vec![egui::Event::PointerButton { pos, button, pressed, modifiers: Modifiers::NONE }]);
    }
}

/// A state in which nothing but motion asks for frames.
fn quiet() -> (egui::Context, AppState) {
    let (ctx, mut state) = test_ctx_and_state();
    for agent in state.agents.values_mut() {
        agent.snapshot.status = "idle".into();
    }
    state.frame_stats.show_hud = false;
    assert!(!state.has_any_running_agent());
    state.sync_theme(&ctx);
    run_pass(&ctx, &mut state, Vec::new());
    frames_until_rest(&ctx, &mut state);
    (ctx, state)
}

/// Frames until UI stops requesting repaints.
fn frames_until_rest(ctx: &egui::Context, state: &mut AppState) -> usize {
    (0..200).find(|_| {
        run_pass(ctx, state, Vec::new());
        !motion::is_moving()
    })
    .expect("motion ends")
}

fn state_with_tabs(count: usize) -> (egui::Context, AppState) {
    let (ctx, mut state) = test_ctx_and_state();
    for i in 0..count {
        let snap = AgentSnapshot {
            id: format!("tab-{i}"),
            provider: "claude".into(),
            title: Some(format!("A tab with a long title, number {i}")),
            ..Default::default()
        };
        state.agents.insert(snap.id.clone(), AgentEntry::from_snapshot(snap, None));
    }
    state.rebuild_sorted_agents();
    for i in 0..count {
        state.select_agent(format!("tab-{i}"));
    }
    let first = state.workspace_tabs()[0].clone();
    state.select_agent(first);
    for _ in 0..30 {
        run_pass(&ctx, &mut state, Vec::new());
    }
    (ctx, state)
}

/// Frame shapes and page outline rect.
fn shapes_and_page(state: &mut AppState, ctx: &egui::Context) -> (Vec<egui::epaint::ClippedShape>, Rect) {
    state.render_cache.invalidate();
    let mut out = ctx.run_ui(raw_input(Vec::new()), |ui| render_app(ui, state));
    out.textures_delta.clear();
    let expected_top = titlebar::top_offset(state) + BAR_HEIGHT;
    let page = out.shapes.iter().find_map(|shape| match &shape.shape {
        egui::Shape::Rect(r) if r.stroke.width > 0.0 && r.corner_radius == CARD_RADIUS.into() && r.rect.top() == expected_top => {
            Some(r.rect)
        }
        _ => None,
    });
    (out.shapes, page.expect("the page has an outline"))
}

/// Y positions of `text` each frame until settled.
fn tops_until_rest(ctx: &egui::Context, state: &mut AppState, text: &str) -> Vec<f32> {
    let mut tops = Vec::new();
    for _ in 0..200 {
        let (shapes, _) = shapes_and_page(state, ctx);
        tops.extend(shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(t) if t.galley.text() == text => {
                let at = shape.transform_after_tessellation * t.pos;
                shape.clip_rect.contains(at + Vec2::splat(1.0)).then_some(at.y)
            }
            _ => None,
        }));
        if !motion::is_moving() {
            return tops;
        }
    }
    panic!("motion ends");
}
