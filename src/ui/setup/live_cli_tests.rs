use super::*;
use crate::ask::Ask;
use crate::client::UiCommand;
use crate::session_import::tests::connected;
use crate::state::ActiveView;
use serde_json::json;
use tokio::sync::mpsc::UnboundedReceiver;

fn next(sent: &mut UnboundedReceiver<UiCommand>) -> Option<Ask> {
    std::iter::from_fn(|| sent.try_recv().ok()).find_map(|cmd| match cmd {
        UiCommand::Ask(ask @ (Ask::DiscoverLiveSessions { .. } | Ask::HandoffLiveSession { .. })) => Some(ask),
        _ => None,
    })
}

fn frame(ctx: &egui::Context, state: &mut AppState, wizard: &mut Wizard) -> Vec<String> {
    let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1440.0, 1400.0)));
    let input = egui::RawInput { screen_rect, ..Default::default() };
    let mut output = ctx.run_ui(input, |ui| _ = wizard.show(ui, state));
    output.textures_delta.clear();
    output.shapes.iter().filter_map(|s| match &s.shape {
        egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
        _ => None,
    }).collect()
}

fn page() -> (egui::Context, AppState, Wizard, UnboundedReceiver<UiCommand>) {
    let (mut state, mut sent) = connected(&["claude", "codex"]);
    let ctx = egui::Context::default();
    state.config.animate_interface = false;
    let mut wizard = Wizard::new(&state.config);
    wizard.step = Step::Sessions;
    assert!(!frame(&ctx, &mut state, &mut wizard).iter().any(|s| s == "Running CLI sessions"));
    assert!(next(&mut sent).is_none(), "older host");
    state.connection = ConnectionState::Connected(serde_json::from_value(json!({"features":{"liveCliSessions":true}})).unwrap());
    let texts = frame(&ctx, &mut state, &mut wizard);
    assert!(texts.iter().any(|s| s.contains("Looking for open terminals")), "{texts:?}");
    let ask = next(&mut sent).unwrap();
    assert!(matches!(ask, Ask::DiscoverLiveSessions { .. }));
    let managed = serde_json::from_value(json!({
        "id":"owned","provider":"codex","persistence":{"sessionId":"owned-handle"}
    })).unwrap();
    let entry = state.agent_entry(managed, None);
    state.agents.insert("owned".into(), entry);
    state.take_answer(ask, Ok(json!({"sessions":[
        {"token":"internal","provider":"codex","pid":45,"sessionId":"owned-handle","cwd":"/work","importable":true,"canClose":true},
        {"token":"a","pid":42,"provider":"claude","cwd":"/work/app","title":"Move tests","importable":true,"canClose":true},
        {"token":"b","pid":43,"provider":"codex","cwd":"/work/b","importable":true,"canClose":true},
        {"token":"c","pid":44,"provider":"pi","cwd":"/work/c","importable":false,"reason":"No saved session"}
    ]})));
    let texts = frame(&ctx, &mut state, &mut wizard);
    for label in ["Running CLI sessions", "Claude Code", "PID 42", "/work/app", "Move tests", "Running", "No saved session"] {
        assert!(texts.iter().any(|s| s == label), "{label} missing in {texts:?}");
    }
    assert!(!texts.iter().any(|s| s == "PID 45"));
    assert!(next(&mut sent).is_none());
    (ctx, state, wizard, sent)
}

#[test]
fn live_cli_selection_snapshot_and_focus() {
    let (ctx, mut state, mut wizard, mut sent) = page();
    let click = |state: &mut AppState, wizard: &mut Wizard, label| tests::click(&ctx, wizard, state, label);
    assert!(state.live_cli.rows[0].selected && state.live_cli.rows[1].selected);
    click(&mut state, &mut wizard, "PID 43");
    assert!(!state.live_cli.rows[1].selected);
    assert!(!state.live_cli.rows[2].selected);
    click(&mut state, &mut wizard, "Import snapshot only (keep terminal open)");
    click(&mut state, &mut wizard, "Import and resume selected");
    let ask = next(&mut sent).unwrap();
    assert_eq!(ask, Ask::HandoffLiveSession { token: "a".into(), stop_external: false });
    assert!(frame(&ctx, &mut state, &mut wizard).iter().any(|s| s == "Importing snapshot…"));
    state.setup = Some(Box::new(wizard));
    state.take_answer(ask, Ok(json!({"agent":{"id":"resumed","cwd":"/work/app"}})));
    let mut wizard = state.setup.take().unwrap();
    frame(&ctx, &mut state, &mut wizard);
    assert_eq!(state.active_view, ActiveView::Conversation);
    assert_eq!(state.selected_agent_id.as_deref(), Some("resumed"));
    assert!(next(&mut sent).is_none());
}

#[test]
fn live_cli_confirm_close_serializes_and_shows_failure() {
    let (ctx, mut state, mut wizard, mut sent) = page();
    tests::click(&ctx, &mut wizard, &mut state, "Import and resume selected");
    assert!(next(&mut sent).is_none());
    tests::click(&ctx, &mut wizard, &mut state, "Import and close");
    let first = next(&mut sent).unwrap();
    assert_eq!(first, Ask::HandoffLiveSession { token: "a".into(), stop_external: true });
    assert!(next(&mut sent).is_none());
    state.take_answer(first, Err("PID 42 is still running. Re-scan.".into()));
    let second = next(&mut sent).unwrap();
    assert_eq!(second, Ask::HandoffLiveSession { token: "b".into(), stop_external: true });
    state.take_answer(second, Ok(json!({"agent":{"id":"second","cwd":"/work/b"}})));
    let texts = frame(&ctx, &mut state, &mut wizard);
    assert!(texts.iter().any(|s| s.contains("PID 42 is still running")), "{texts:?}");
    assert!(texts.iter().any(|s| s.contains("Already in Hexu")));
    tests::click(&ctx, &mut wizard, &mut state, "Re-scan");
    state.take_answer(next(&mut sent).unwrap(), Ok(json!({"sessions":[]})));
    assert!(!state.live_cli.visible(true));
}

#[test]
fn live_cli_skip_and_disconnect_are_safe() {
    let (ctx, mut state, mut wizard, mut sent) = page();
    tests::click(&ctx, &mut wizard, &mut state, "Skip for now");
    assert!(!state.live_cli.visible(true));
    assert!(state.live_cli.visible(false));
    assert!(next(&mut sent).is_none());
    state.scan_live(true);
    let stale = next(&mut sent).unwrap();
    state.forget_requests();
    state.take_answer(stale, Err("Old host".into()));
    assert!(!state.live_cli.visible(false));
}
