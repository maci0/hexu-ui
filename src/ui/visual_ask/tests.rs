use super::model::*;
use super::*;
use crate::client::{DaemonClientHandle, PluginNews, UiCommand};
use crate::motion;
use crate::state::AppState;
use crate::theme::{Palette, ThemeKind};
use crossbeam_channel::unbounded;
use egui::{Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, Vec2};
use serde_json::json;
use tokio::sync::mpsc;

fn test_state(client: Option<DaemonClientHandle>) -> AppState {
    AppState::new(
        "ws://127.0.0.1:6767/ws".into(),
        None,
        ThemeKind::PaseoDark,
        fastframe_text::TextRendering::default(),
        client,
        crate::config::AppConfig::default(),
    )
}

fn test_state_with_client() -> (AppState, mpsc::UnboundedReceiver<UiCommand>) {
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (_ev_tx, event_rx) = unbounded();
    let state = test_state(Some(DaemonClientHandle { cmd_tx, event_rx }));
    (state, cmd_rx)
}

fn run_frame<R>(
    ctx: &egui::Context,
    input: RawInput,
    mut draw: impl FnMut(&mut egui::Ui) -> R,
) -> (egui::FullOutput, R) {
    let mut out = None;
    let mut full = ctx.run_ui(input, |ui| {
        egui::CentralPanel::default().show(ui, |ui| {
            out = Some(draw(ui));
        });
    });
    full.textures_delta.clear();
    (full, out.expect("central panel ran"))
}

fn base_input() -> RawInput {
    RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(960.0, 720.0))),
        time: Some(1.0),
        ..Default::default()
    }
}

#[test]
fn all_seven_widgets_render_without_panics_across_themes() {
    let themes = [ThemeKind::PaseoDark, ThemeKind::Light, ThemeKind::LiquidGlass];
    for theme in themes {
        let p = Palette::for_theme(theme);
        for kind in VisualAskKind::ALL {
            let ctx = egui::Context::default();
            let mut session = VisualAskSession::playground(kind);
            let (full, _) = run_frame(&ctx, base_input(), |ui| render_widget(ui, &p, &mut session));
            assert!(
                !full.shapes.is_empty(),
                "widget {:?} in {:?} should emit shapes",
                kind,
                theme
            );
        }
    }
}

#[test]
fn playground_switches_tabs_and_renders_all_widgets() {
    let ctx = egui::Context::default();
    let mut state = test_state(None);
    for kind in VisualAskKind::ALL {
        state.visual_ask.playground_kind = kind;
        let (full, _) = run_frame(&ctx, base_input(), |ui| {
            show_playground(ui, &mut state);
        });
        assert!(!full.shapes.is_empty(), "playground {:?} rendered empty", kind);
    }
}

#[test]
fn playground_uses_centered_page_margins() {
    let ctx = egui::Context::default();
    let mut state = test_state(None);
    let mut input = base_input();
    input.screen_rect = Some(egui::Rect::from_min_size(
        egui::Pos2::ZERO,
        Vec2::new(1280.0, 900.0),
    ));
    let (full, _) = run_frame(&ctx, input, |ui| {
        show_playground(ui, &mut state);
    });
    let mut min_x = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut min_y = f32::INFINITY;
    for clipped in &full.shapes {
        let r = clipped.shape.visual_bounding_rect();
        if r.is_positive() && r.width() < 1200.0 {
            min_x = min_x.min(r.min.x);
            max_x = max_x.max(r.max.x);
            min_y = min_y.min(r.min.y);
        }
    }
    let left_margin = min_x;
    let right_margin = 1280.0 - max_x;
    assert!(
        left_margin >= 180.0,
        "expected centered left margin >= 180px on 1280px viewport, got {left_margin:.1}px"
    );
    assert!(
        (left_margin - right_margin).abs() <= 24.0,
        "expected balanced margins, got left={left_margin:.1}px right={right_margin:.1}px"
    );
    assert!(
        min_y >= 20.0,
        "expected top margin >= 20px, got {min_y:.1}px"
    );
}

#[test]
fn playground_model_picker_defaults_to_most_used_and_allows_override() {
    use crate::bug_reports::needs::AgentChoice;
    use crate::protocol::{AgentModelDefinition, ProviderSnapshotEntry};

    let providers = vec![
        ProviderSnapshotEntry {
            provider: "claude".into(),
            enabled: Some(true),
            error: None,
            models: Some(vec![
                AgentModelDefinition {
                    id: "claude-sonnet-4-6".into(),
                    label: "Claude Sonnet 4.6".into(),
                    is_default: Some(true),
                    ..Default::default()
                },
                AgentModelDefinition {
                    id: "claude-opus-4-6".into(),
                    label: "Claude Opus 4.6".into(),
                    ..Default::default()
                },
            ]),
            ..Default::default()
        },
        ProviderSnapshotEntry {
            provider: "codex".into(),
            enabled: Some(true),
            error: None,
            models: Some(vec![AgentModelDefinition {
                id: "gpt-5.4".into(),
                label: "GPT-5.4".into(),
                is_default: Some(true),
                ..Default::default()
            }]),
            ..Default::default()
        },
    ];

    let mut va = VisualAskState::default();
    va.set_most_used(vec![
        AgentChoice {
            provider: "codex".into(),
            model: Some("gpt-5.4".into()),
            thinking: None,
        },
        AgentChoice {
            provider: "claude".into(),
            model: Some("claude-opus-4-6".into()),
            thinking: None,
        },
    ]);

    let (choice, is_most_used) = va.resolved_model(&providers).expect("should resolve most used");
    assert!(is_most_used);
    assert_eq!(choice.provider, "codex");
    assert_eq!(choice.model.as_deref(), Some("gpt-5.4"));

    va.selected_agent = AgentChoice {
        provider: "claude".into(),
        model: Some("claude-opus-4-6".into()),
        thinking: None,
    };
    let (override_choice, is_most_used) = va.resolved_model(&providers).expect("should resolve override");
    assert!(!is_most_used);
    assert_eq!(override_choice.provider, "claude");
    assert_eq!(override_choice.model.as_deref(), Some("claude-opus-4-6"));
}

#[test]
fn dictation_context_and_manager_snapshot_include_live_visual_ask_ui() {
    use crate::bug_reports::needs::AgentChoice;
    use crate::manager::{Attachment, DictationContext, build_ui_state_snapshot};
    use crate::protocol::{AgentModelDefinition, ProviderSnapshotEntry};
    use crate::state::ActiveView;

    let mut state = test_state(None);
    state.active_view = ActiveView::VisualAsk;
    state.visual_ask.playground_kind = VisualAskKind::Nudger;
    state.providers = vec![ProviderSnapshotEntry {
        provider: "claude".into(),
        enabled: Some(true),
        error: None,
        models: Some(vec![AgentModelDefinition {
            id: "claude-sonnet-4-6".into(),
            label: "Claude Sonnet 4.6".into(),
            is_default: Some(true),
            ..Default::default()
        }]),
        ..Default::default()
    }];
    state.visual_ask.set_most_used(vec![AgentChoice {
        provider: "claude".into(),
        model: Some("claude-sonnet-4-6".into()),
        thinking: None,
    }]);

    let dictation_ctx = DictationContext::capture(&state, None);
    let active = dictation_ctx
        .items()
        .find(|(kind, _, _)| *kind == Attachment::Active)
        .expect("Active attachment present");
    assert!(
        active.1.contains("Visual Ask"),
        "expected Visual Ask in active chip label, got: {}",
        active.1
    );
    let va_ctx = &active.2["visualAsk"];
    assert_eq!(va_ctx["mode"], "playground");
    assert_eq!(va_ctx["widget"], "nudger");
    assert!(va_ctx["uiState"].is_object());
    assert_eq!(va_ctx["selectedModel"]["provider"], "claude");
    assert_eq!(va_ctx["selectedModel"]["isMostUsedDefault"], true);

    let ui_snap = build_ui_state_snapshot(&state);
    let snap_va = ui_snap.visual_ask.expect("manager snapshot includes visual_ask");
    assert_eq!(snap_va["widget"], "nudger");
    assert_eq!(snap_va["selectedModel"]["model"], "claude-sonnet-4-6");
}

#[test]
fn playground_renders_dictation_instructions_and_context_preview() {
    let ctx = egui::Context::default();
    let mut state = test_state(None);
    state.visual_ask.show_context_preview = true;
    let (full, _) = run_frame(&ctx, base_input(), |ui| {
        show_playground(ui, &mut state);
    });
    assert!(!full.shapes.is_empty());
}

#[test]
fn serde_forward_compat_unknown_variants_and_defaults() {
    let req: VisualAskRequest = serde_json::from_value(json!({
        "requestId": "req-future",
        "kind": "future_3d_sculptor",
        "prompt": "Sculpt something"
    }))
    .expect("unknown kind must deserialize cleanly");
    assert_eq!(req.kind, VisualAskKind::Unknown);
    assert_eq!(req.request_id, "req-future");
    assert_eq!(req.title, "");

    let ev: VisualAskWatchEvent = serde_json::from_value(json!({
        "type": "future_event_type",
        "extra": 42
    }))
    .expect("unknown watch event must deserialize cleanly");
    assert!(matches!(ev, VisualAskWatchEvent::Unknown));

    let mode: AbPickerMode = serde_json::from_value(json!("hologram")).expect("unknown mode");
    assert_eq!(mode, AbPickerMode::Unknown);

    let tool: AnnotatorTool = serde_json::from_value(json!("magic_wand")).expect("unknown tool");
    assert_eq!(tool, AnnotatorTool::Unknown);
}

#[test]
fn annotator_normalized_coords_undo_clear_and_png_render() {
    let mut ann = AnnotatorState::from_params(&json!({
        "renderAnnotatedPng": true,
        "caption": "Check spacing"
    }));
    assert_eq!(ann.entries.len(), 0);

    ann.entries.push(AnnotationEntry::Stroke(StrokeAnnotation {
        color: INK_SWATCHES[0].hex.to_owned(),
        points: vec![NormPoint::clamped(-0.5, 0.2), NormPoint::clamped(1.5, 0.8)],
    }));
    ann.entries.push(AnnotationEntry::Arrow(ArrowAnnotation {
        color: INK_SWATCHES[1].hex.to_owned(),
        start: NormPoint::clamped(0.1, 0.1),
        end: NormPoint::clamped(0.6, 0.4),
    }));
    ann.entries.push(AnnotationEntry::Box(BoxAnnotation {
        color: INK_SWATCHES[2].hex.to_owned(),
        min: NormPoint::clamped(0.2, 0.2),
        max: NormPoint::clamped(0.5, 0.5),
    }));
    ann.entries.push(AnnotationEntry::Pin(PinAnnotation {
        number: ann.next_pin_number(),
        color: INK_SWATCHES[3].hex.to_owned(),
        position: NormPoint::clamped(0.35, 0.45),
        note: "Fix alignment".into(),
    }));

    let payload = ann.to_response_json();
    assert_eq!(payload["coordinateSpace"], "normalized_0_1");
    assert_eq!(payload["totalAnnotations"], 4);
    assert_eq!(payload["strokes"][0]["points"][0]["x"], 0.0);
    assert_eq!(payload["strokes"][0]["points"][1]["x"], 1.0);
    assert_eq!(payload["pins"][0]["number"], 1);
    assert_eq!(payload["pins"][0]["note"], "Fix alignment");
    assert!(
        payload["annotatedPngBase64"].as_str().is_some_and(|s| s.len() > 64),
        "annotated PNG should be rendered when requested"
    );

    ann.undo();
    assert_eq!(ann.entries.len(), 3);
    ann.clear();
    assert_eq!(ann.entries.len(), 0);
}

#[test]
fn nudger_updates_tokens_resets_and_serializes_exact_map() {
    let mut nudger = NudgerState::sample();
    let orig_width = nudger.token_value("width", 0.0);
    assert!(nudger.set_token_value("width", 312.0));
    assert_eq!(nudger.token_value("width", 0.0), 312.0);
    nudger.accent_hex = "#22C55E".into();

    let json = nudger.to_response_json();
    assert_eq!(json["width"], 312.0);
    assert_eq!(json["accentTint"], "#22C55E");

    nudger.reset();
    assert_eq!(nudger.token_value("width", 0.0), orig_width);
    assert_eq!(nudger.accent_hex, nudger.default_accent_hex);
}

#[test]
fn tradeoff_pad_click_interaction_and_nearest_anchor() {
    let ctx = egui::Context::default();
    let p = Palette::for_theme(ThemeKind::PaseoDark);
    let mut session = VisualAskSession::playground(VisualAskKind::Tradeoff);

    // First frame to lay out widgets
    run_frame(&ctx, base_input(), |ui| render_widget(ui, &p, &mut session));

    // Click near top-left of pad area (approx x=100, y=60)
    let mut click_input = base_input();
    click_input.events.push(Event::PointerMoved(Pos2::new(110.0, 70.0)));
    click_input.events.push(Event::PointerButton {
        pos: Pos2::new(110.0, 70.0),
        button: PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    });
    run_frame(&ctx, click_input, |ui| render_widget(ui, &p, &mut session));

    let mut release_input = base_input();
    release_input.events.push(Event::PointerButton {
        pos: Pos2::new(110.0, 70.0),
        button: PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    });
    run_frame(&ctx, release_input, |ui| render_widget(ui, &p, &mut session));

    let out = session.widget.to_response_json();
    let x = out["x"].as_f64().unwrap();
    let y = out["y"].as_f64().unwrap();
    assert!((0.0..=1.0).contains(&x));
    assert!((0.0..=1.0).contains(&y));
    assert!(out["quadrant"].as_str().is_some_and(|s| !s.is_empty()));
    assert!(out["nearestAnchor"]["id"].as_str().is_some());
}

#[test]
fn ab_picker_handoff_to_annotator_attaches_annotations() {
    let mut picker = AbPickerState::sample();
    assert!(picker.annotating.is_none());
    picker.start_annotating();
    assert!(picker.annotating.is_some());

    // Simulate user adding a pin inside the handoff annotator and submitting
    if let Some(ann) = picker.annotating.as_mut() {
        ann.entries.push(AnnotationEntry::Pin(PinAnnotation {
            number: 1,
            color: INK_SWATCHES[0].hex.to_owned(),
            position: NormPoint::clamped(0.5, 0.5),
            note: "Keep this shadow".into(),
        }));
        picker.annotations = Some(ann.to_response_json());
    }
    picker.annotating = None;
    picker.note = "Looks crisp".into();

    let out = picker.to_response_json();
    assert_eq!(out["selectedVariantId"], "variant_b");
    assert_eq!(out["note"], "Looks crisp");
    assert_eq!(out["annotations"]["pins"][0]["note"], "Keep this shadow");
}

#[test]
fn sketchpad_add_connect_cross_out_and_undo() {
    let mut pad = SketchpadState::sample();
    let initial_nodes = pad.nodes.len();
    let initial_edges = pad.edges.len();

    pad.add_node();
    assert_eq!(pad.nodes.len(), initial_nodes + 1);
    let added_id = pad.nodes.last().unwrap().id.clone();

    assert!(pad.connect_nodes("agent", &added_id));
    assert_eq!(pad.edges.len(), initial_edges + 1);
    // Duplicate edge rejected
    assert!(!pad.connect_nodes("agent", &added_id));

    pad.toggle_cross_out(&added_id);
    assert!(pad.nodes.last().unwrap().crossed_out);

    // Undo cross-out, then undo edge, then undo add node
    assert!(pad.undo());
    assert!(!pad.nodes.last().unwrap().crossed_out);
    assert!(pad.undo());
    assert_eq!(pad.edges.len(), initial_edges);
    assert!(pad.undo());
    assert_eq!(pad.nodes.len(), initial_nodes);
}

#[test]
fn priority_board_keyboard_and_column_reordering() {
    let mut board = PriorityBoardState::sample();
    assert_eq!(
        board.items_in_column("do_now").iter().map(|i| i.id.as_str()).collect::<Vec<_>>(),
        vec!["fix_race", "wire_tests"]
    );

    // Reorder within column (down)
    assert!(board.move_within_column("fix_race", 1));
    assert_eq!(
        board.items_in_column("do_now").iter().map(|i| i.id.as_str()).collect::<Vec<_>>(),
        vec!["wire_tests", "fix_race"]
    );

    // Move across column (right -> next)
    assert!(board.move_across_columns("fix_race", 1));
    assert_eq!(
        board.items_in_column("do_now").iter().map(|i| i.id.as_str()).collect::<Vec<_>>(),
        vec!["wire_tests"]
    );
    assert!(board.items_in_column("next").iter().any(|i| i.id == "fix_race"));

    // Move directly before another item in "skip"
    assert!(board.move_item_to_column("wire_tests", "skip", Some("legacy_shim")));
    let json = board.to_response_json();
    assert_eq!(json["columns"]["skip"][0], "wire_tests");
    assert_eq!(json["columns"]["skip"][1], "legacy_shim");
}

#[test]
fn motion_curve_respects_motion_is_on_and_evaluates_presets() {
    let mut curve = MotionCurveState::sample();
    curve.scrub_t = 0.4;
    curve.playing = true;

    // When Motion is OFF, progress MUST NOT auto-advance; it returns manual scrub_t.
    let t_off_1 = curve.progress(10.0, false);
    let t_off_2 = curve.progress(10.5, false);
    assert_eq!(t_off_1, 0.4);
    assert_eq!(t_off_2, 0.4);

    // When Motion is ON and playing, progress advances with clamped dt.
    let _ = curve.progress(10.0, true);
    let t_on = curve.progress(10.04, true);
    assert!(t_on > 0.0);

    // Render widget with motion OFF vs ON via global motion toggle
    motion::tick_effects(1.0, false, crate::config::AnimationEffects::default());
    assert!(!motion::is_on());
    let ctx = egui::Context::default();
    let p = Palette::for_theme(ThemeKind::PaseoDark);
    let mut session = VisualAskSession::playground(VisualAskKind::MotionCurve);
    let (full, _) = run_frame(&ctx, base_input(), |ui| render_widget(ui, &p, &mut session));
    assert!(!full.shapes.is_empty());

    // Spring preset should overshoot above 1.0 mid-curve
    curve.apply_preset(EASING_PRESETS[1]); // Spring
    assert!(curve.evaluate(0.5) > 1.0);
    let out = curve.to_response_json();
    assert_eq!(out["preset"], "Spring");
    assert_eq!(out["durationMs"], 420);
    assert_eq!(out["bezier"].as_array().unwrap().len(), 4);
}

#[test]
fn accessibility_widget_info_emitted_for_interactive_controls() {
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let p = Palette::for_theme(ThemeKind::PaseoDark);

    for kind in VisualAskKind::ALL {
        let mut session = VisualAskSession::playground(kind);
        let (full, _) = run_frame(&ctx, base_input(), |ui| render_widget(ui, &p, &mut session));
        let update = full
            .platform_output
            .accesskit_update
            .expect("accesskit update emitted");
        let labeled_count = update
            .nodes
            .iter()
            .filter(|(_, node)| node.label().is_some_and(|l| !l.is_empty()))
            .count();
        assert!(
            labeled_count >= 2,
            "widget {:?} should expose accessible labels via widget_info (found {})",
            kind,
            labeled_count
        );
    }
}

#[test]
fn rpc_subscription_and_optimistic_rollback_on_reply_failure() {
    let (mut state, mut cmd_rx) = test_state_with_client();
    // Simulate active subscription
    state.visual_ask.watch_sub = Some(WATCH_SUB_BASE);

    // Deliver incoming Prompt event
    handle_subscription_news(
        &mut state,
        WATCH_SUB_BASE,
        PluginNews::Event(json!({
            "type": "prompt",
            "request": {
                "requestId": "req-42",
                "kind": "tradeoff",
                "title": "Balance Speed vs Safety",
                "prompt": "Where should this PR land?"
            }
        })),
    );
    assert_eq!(state.visual_ask.pending_queue.len(), 1);
    assert!(state.visual_ask.has_modal());

    // Submit reply optimistically -> queue clears and PluginCall is sent
    submit_live_reply(&mut state, "submitted", Some(json!({ "x": 0.7, "y": 0.8 })), None);
    assert_eq!(state.visual_ask.pending_queue.len(), 0);
    let cmd = cmd_rx.try_recv().expect("PluginCall emitted");
    let call_id = match cmd {
        UiCommand::PluginCall { plugin_id, method, input, call } => {
            assert_eq!(plugin_id, PLUGIN_ID);
            assert_eq!(method, "visual_ask.reply");
            assert_eq!(input["requestId"], "req-42");
            assert_eq!(input["status"], "submitted");
            call
        }
        other => panic!("unexpected command: {other:?}"),
    };

    // Simulate transport failure -> optimistic UI MUST revert & show error toast
    handle_call_answered(
        &mut state,
        "visual_ask.reply",
        call_id,
        Err("daemon disconnected".into()),
    );
    assert_eq!(state.visual_ask.pending_queue.len(), 1);
    assert_eq!(state.visual_ask.pending_queue[0].request_id, "req-42");
    assert!(!state.visual_ask.pending_queue[0].submitting);
    assert!(state.toast.is_some(), "error toast must be shown on failure");
}

#[test]
fn live_modal_escape_cancels_and_dispatches_cancel_rpc() {
    let ctx = egui::Context::default();
    let (mut state, mut cmd_rx) = test_state_with_client();
    state.visual_ask.watch_sub = Some(WATCH_SUB_BASE);
    handle_subscription_news(
        &mut state,
        WATCH_SUB_BASE,
        PluginNews::Event(json!({
            "type": "prompt",
            "request": {
                "requestId": "req-esc",
                "kind": "nudger",
                "prompt": "Adjust card padding"
            }
        })),
    );

    let mut esc = base_input();
    esc.events.push(Event::Key {
        key: Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    });
    let mut full = ctx.run_ui(esc, |ui| {
        assert!(show_modal(ui.ctx(), &mut state));
    });
    full.textures_delta.clear();

    assert!(state.visual_ask.pending_queue.is_empty());
    let cmd = cmd_rx.try_recv().expect("cancel PluginCall sent");
    match cmd {
        UiCommand::PluginCall { method, input, .. } => {
            assert_eq!(method, "visual_ask.reply");
            assert_eq!(input["requestId"], "req-esc");
            assert_eq!(input["status"], "cancelled");
        }
        other => panic!("unexpected command: {other:?}"),
    }
}

#[test]
fn playground_digit_keys_switch_widget_tabs() {
    let ctx = egui::Context::default();
    let mut state = test_state(None);
    assert_eq!(state.visual_ask.playground_kind, VisualAskKind::Annotator);

    let mut press_3 = base_input();
    press_3.events.push(Event::Key {
        key: Key::Num3,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    });
    run_frame(&ctx, press_3, |ui| {
        show_playground(ui, &mut state);
    });
    assert_eq!(state.visual_ask.playground_kind, VisualAskKind::Tradeoff);
}

#[test]
fn modal_escape_exits_ab_picker_annotator_handoff_before_cancelling() {
    let ctx = egui::Context::default();
    let (mut state, mut cmd_rx) = test_state_with_client();
    state.visual_ask.watch_sub = Some(WATCH_SUB_BASE);
    let mut session = VisualAskSession::from_request(VisualAskRequest {
        request_id: "req-handoff".into(),
        kind: VisualAskKind::AbPicker,
        title: "Pick a variant".into(),
        prompt: "Compare A and B".into(),
        ..Default::default()
    });
    if let WidgetState::AbPicker(picker) = &mut session.widget {
        picker.start_annotating();
    }
    state.visual_ask.pending_queue.push_back(session);

    let esc_input = || {
        let mut raw = base_input();
        raw.events.push(Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        });
        raw
    };

    // First Escape closes annotator handoff without cancelling the modal
    let mut full = ctx.run_ui(esc_input(), |ui| {
        assert!(show_modal(ui.ctx(), &mut state));
    });
    full.textures_delta.clear();
    assert_eq!(state.visual_ask.pending_queue.len(), 1);
    assert!(cmd_rx.try_recv().is_err());
    if let WidgetState::AbPicker(picker) = &state.visual_ask.pending_queue[0].widget {
        assert!(picker.annotating.is_none());
    } else {
        panic!("expected AbPicker widget");
    }

    // Second Escape cancels the modal
    let mut full = ctx.run_ui(esc_input(), |ui| {
        assert!(show_modal(ui.ctx(), &mut state));
    });
    full.textures_delta.clear();
    assert!(state.visual_ask.pending_queue.is_empty());
    assert!(cmd_rx.try_recv().is_ok());
}

#[test]
fn empty_and_narrow_viewport_states_render_cleanly() {
    let p = Palette::for_theme(ThemeKind::PaseoDark);
    let narrow = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(340.0, 480.0))),
        time: Some(1.0),
        ..Default::default()
    };

    for kind in VisualAskKind::ALL {
        let ctx = egui::Context::default();
        let mut session = VisualAskSession::playground(kind);
        let (full, _) = run_frame(&ctx, narrow.clone(), |ui| render_widget(ui, &p, &mut session));
        assert!(!full.shapes.is_empty(), "narrow {:?} rendered empty", kind);
    }

    // Empty AbPicker variants
    let ctx = egui::Context::default();
    let mut empty_ab = AbPickerState::sample();
    empty_ab.variants.clear();
    let (full, _) = run_frame(&ctx, narrow.clone(), |ui| ab_picker::show(ui, &p, &mut empty_ab, "empty_ab"));
    assert!(!full.shapes.is_empty());

    // Empty PriorityBoard columns
    let ctx = egui::Context::default();
    let mut empty_board = PriorityBoardState::sample();
    empty_board.columns.clear();
    let (full, _) = run_frame(&ctx, narrow.clone(), |ui| priority_board::show(ui, &p, &mut empty_board, "empty_pb"));
    assert!(!full.shapes.is_empty());

    // Empty Sketchpad nodes
    let ctx = egui::Context::default();
    let mut empty_sketch = SketchpadState::sample();
    empty_sketch.nodes.clear();
    empty_sketch.edges.clear();
    let (full, _) = run_frame(&ctx, narrow.clone(), |ui| sketchpad::show(ui, &p, &mut empty_sketch, "empty_sp"));
    assert!(!full.shapes.is_empty());

    // Failed Annotator image load state
    let ctx = egui::Context::default();
    let mut failed_ann = AnnotatorState::sample();
    failed_ann.image_slot = AsyncImageSlot::Failed("file not found".into());
    let (full, _) = run_frame(&ctx, narrow, |ui| annotator::show(ui, &p, &mut failed_ann, "failed_ann", "Send"));
    assert!(!full.shapes.is_empty());
}

#[test]
fn modal_escape_cancels_in_widget_actions_before_closing_modal() {
    let esc_input = || {
        let mut raw = base_input();
        raw.events.push(Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        });
        raw
    };

    // 1. Sketchpad active connection
    let ctx = egui::Context::default();
    let (mut state, mut cmd_rx) = test_state_with_client();
    state.visual_ask.watch_sub = Some(WATCH_SUB_BASE);
    let mut session = VisualAskSession::from_request(VisualAskRequest {
        request_id: "req-sketch-esc".into(),
        kind: VisualAskKind::Sketchpad,
        title: "Sketch flow".into(),
        ..Default::default()
    });
    if let WidgetState::Sketchpad(pad) = &mut session.widget {
        pad.tool = SketchTool::Connect;
        pad.connect_from = Some("agent".into());
    }
    state.visual_ask.pending_queue.push_back(session);

    let mut full = ctx.run_ui(esc_input(), |ui| {
        assert!(show_modal(ui.ctx(), &mut state));
    });
    full.textures_delta.clear();
    assert_eq!(state.visual_ask.pending_queue.len(), 1);
    assert!(cmd_rx.try_recv().is_err());
    if let WidgetState::Sketchpad(pad) = &state.visual_ask.pending_queue[0].widget {
        assert!(pad.connect_from.is_none());
    } else {
        panic!("expected Sketchpad widget");
    }

    // Second Escape closes the modal
    let mut full = ctx.run_ui(esc_input(), |ui| {
        assert!(show_modal(ui.ctx(), &mut state));
    });
    full.textures_delta.clear();
    assert!(state.visual_ask.pending_queue.is_empty());
    assert!(cmd_rx.try_recv().is_ok());

    // 2. PriorityBoard active card drag
    let ctx = egui::Context::default();
    let (mut state, mut cmd_rx) = test_state_with_client();
    state.visual_ask.watch_sub = Some(WATCH_SUB_BASE);
    let mut session = VisualAskSession::from_request(VisualAskRequest {
        request_id: "req-board-esc".into(),
        kind: VisualAskKind::PriorityBoard,
        title: "Sort tasks".into(),
        ..Default::default()
    });
    if let WidgetState::PriorityBoard(board) = &mut session.widget {
        board.dragging_item = Some("fix_race".into());
    }
    state.visual_ask.pending_queue.push_back(session);

    let mut full = ctx.run_ui(esc_input(), |ui| {
        assert!(show_modal(ui.ctx(), &mut state));
    });
    full.textures_delta.clear();
    assert_eq!(state.visual_ask.pending_queue.len(), 1);
    assert!(cmd_rx.try_recv().is_err());
    if let WidgetState::PriorityBoard(board) = &state.visual_ask.pending_queue[0].widget {
        assert!(board.dragging_item.is_none());
    } else {
        panic!("expected PriorityBoard widget");
    }
}

#[test]
fn context_preview_cache_hits_and_invalidates_on_input_changes() {
    use crate::protocol::{AgentModelDefinition, ProviderSnapshotEntry};

    let mut va = VisualAskState::default();
    let providers_a = vec![ProviderSnapshotEntry {
        provider: "claude".into(),
        enabled: Some(true),
        error: None,
        models: Some(vec![AgentModelDefinition {
            id: "claude-sonnet-4-6".into(),
            label: "Claude Sonnet 4.6".into(),
            is_default: Some(true),
            ..Default::default()
        }]),
        ..Default::default()
    }];
    let providers_b = vec![ProviderSnapshotEntry {
        provider: "codex".into(),
        enabled: Some(true),
        error: None,
        models: Some(vec![AgentModelDefinition {
            id: "gpt-5.4".into(),
            label: "GPT-5.4".into(),
            is_default: Some(true),
            ..Default::default()
        }]),
        ..Default::default()
    }];

    assert_eq!(va.context_preview_cache_hits(), 0);
    let first = va.cached_context_preview(&providers_a).to_owned();
    assert_eq!(va.context_preview_cache_hits(), 0);
    assert!(first.contains("\"claude-sonnet-4-6\""));

    // Repeated read with identical inputs must hit the cache.
    let second = va.cached_context_preview(&providers_a).to_owned();
    assert_eq!(second, first);
    assert_eq!(va.context_preview_cache_hits(), 1);

    // Changing revision invalidates the cache.
    va.bump();
    let _ = va.cached_context_preview(&providers_a);
    assert_eq!(va.context_preview_cache_hits(), 1);
    let _ = va.cached_context_preview(&providers_a);
    assert_eq!(va.context_preview_cache_hits(), 2);

    // Changing active playground widget invalidates the cache.
    va.playground_kind = VisualAskKind::MotionCurve;
    let curve_json = va.cached_context_preview(&providers_a).to_owned();
    assert!(curve_json.contains("\"motion_curve\""));
    assert_eq!(va.context_preview_cache_hits(), 2);

    // Changing resolved provider/model invalidates the cache.
    let switched = va.cached_context_preview(&providers_b).to_owned();
    assert!(switched.contains("\"gpt-5.4\""));
    assert_eq!(va.context_preview_cache_hits(), 2);
}

#[test]
fn dirty_modal_escape_opens_discard_confirmation_and_submitting_ignores_escape() {
    let esc_input = || {
        let mut raw = base_input();
        raw.events.push(Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        });
        raw
    };

    // 1. Dirty modal asks for confirmation instead of silently discarding edits.
    let ctx = egui::Context::default();
    let (mut state, mut cmd_rx) = test_state_with_client();
    let mut session = VisualAskSession::from_request(VisualAskRequest {
        request_id: "req-dirty".into(),
        kind: VisualAskKind::Tradeoff,
        title: "Tradeoff".into(),
        ..Default::default()
    });
    session.dirty = true;
    state.visual_ask.pending_queue.push_back(session);

    let mut full = ctx.run_ui(esc_input(), |ui| {
        assert!(show_modal(ui.ctx(), &mut state));
    });
    full.textures_delta.clear();
    assert!(state.visual_ask.confirm_discard_modal);
    assert_eq!(state.visual_ask.pending_queue.len(), 1);
    assert!(cmd_rx.try_recv().is_err());

    // 2. Submitting modal ignores Escape so no duplicate cancel RPC is dispatched.
    let ctx = egui::Context::default();
    let (mut state, mut cmd_rx) = test_state_with_client();
    let mut session = VisualAskSession::from_request(VisualAskRequest {
        request_id: "req-submitting".into(),
        kind: VisualAskKind::Nudger,
        title: "Nudger".into(),
        ..Default::default()
    });
    session.submitting = true;
    state.visual_ask.pending_queue.push_back(session);

    let mut full = ctx.run_ui(esc_input(), |ui| {
        assert!(show_modal(ui.ctx(), &mut state));
    });
    full.textures_delta.clear();
    assert_eq!(state.visual_ask.pending_queue.len(), 1);
    assert!(cmd_rx.try_recv().is_err());
}

#[test]
fn annotator_escape_cancels_inline_clear_confirmation_before_closing_modal() {
    let ctx = egui::Context::default();
    let (mut state, mut cmd_rx) = test_state_with_client();
    let mut session = VisualAskSession::from_request(VisualAskRequest {
        request_id: "req-ann-confirm".into(),
        kind: VisualAskKind::Annotator,
        title: "Annotate".into(),
        ..Default::default()
    });
    if let WidgetState::Annotator(ann) = &mut session.widget {
        ann.entries.push(AnnotationEntry::Pin(PinAnnotation {
            number: 1,
            color: INK_SWATCHES[0].hex.to_owned(),
            position: NormPoint::clamped(0.5, 0.5),
            note: "Important note".into(),
        }));
        ann.confirm_clear = true;
    }
    state.visual_ask.pending_queue.push_back(session);

    let mut esc = base_input();
    esc.events.push(Event::Key {
        key: Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    });
    let mut full = ctx.run_ui(esc, |ui| {
        assert!(show_modal(ui.ctx(), &mut state));
    });
    full.textures_delta.clear();

    assert_eq!(state.visual_ask.pending_queue.len(), 1);
    assert!(cmd_rx.try_recv().is_err());
    if let WidgetState::Annotator(ann) = &state.visual_ask.pending_queue[0].widget {
        assert!(!ann.confirm_clear);
        assert_eq!(ann.entries.len(), 1);
    } else {
        panic!("expected Annotator widget");
    }
}

#[test]
fn priority_board_scales_with_visible_rows_for_large_lists() {
    let p = Palette::for_theme(ThemeKind::PaseoDark);

    let make_board = |per_col: usize| {
        let mut board = PriorityBoardState::sample();
        board.items.clear();
        for col in &board.columns {
            for i in 0..per_col {
                board.items.push(PriorityItem {
                    id: format!("{}_{i}", col.id),
                    title: format!("Task item #{i} in {}", col.title),
                    tag: "task".into(),
                    column: col.id.clone(),
                });
            }
        }
        board
    };

    let ctx_small = egui::Context::default();
    let mut small = make_board(8);
    let (small_out, _) = run_frame(&ctx_small, base_input(), |ui| {
        priority_board::show(ui, &p, &mut small, "pb_small")
    });

    let ctx_large = egui::Context::default();
    let mut large = make_board(200);
    let (large_out, _) = run_frame(&ctx_large, base_input(), |ui| {
        priority_board::show(ui, &p, &mut large, "pb_large")
    });

    // With 25x more items (600 vs 24), emitted shapes must remain bounded by visible rows.
    assert!(
        large_out.shapes.len() <= small_out.shapes.len() * 2 + 40,
        "expected visible-row scaling: small={} shapes, large={} shapes",
        small_out.shapes.len(),
        large_out.shapes.len()
    );
}

#[test]
fn all_seven_widgets_render_across_classic_and_high_contrast_themes() {
    let themes = [
        ThemeKind::Windows2000,
        ThemeKind::WinXp,
        ThemeKind::MacOs9,
        ThemeKind::NextStep,
        ThemeKind::HighContrastDark,
        ThemeKind::HighContrastLight,
        ThemeKind::EInk,
    ];
    for theme in themes {
        let p = Palette::for_theme(theme);
        for kind in VisualAskKind::ALL {
            let ctx = egui::Context::default();
            let mut session = VisualAskSession::playground(kind);
            let (full, _) = run_frame(&ctx, base_input(), |ui| render_widget(ui, &p, &mut session));
            assert!(
                !full.shapes.is_empty(),
                "widget {:?} in {:?} should emit shapes",
                kind,
                theme
            );
        }
    }
}

#[test]
fn sample_copy_and_param_sanitization_are_clean() {
    let board = PriorityBoardState::sample();
    for item in &board.items {
        assert!(!item.title.contains("TP3"), "legacy TP3 label in sample: {}", item.title);
        assert!(!item.title.contains('\u{2014}'), "em dash in sample: {}", item.title);
    }

    let sketch = SketchpadState::from_params(&json!({
        "nodes": [{ "id": "a", "label": "A", "x": 0.2, "y": 0.5 }],
        "edges": [
            { "from": "a", "to": "a", "label": "self" },
            { "from": "a", "to": "missing", "label": "dangling" }
        ]
    }));
    assert!(sketch.edges.is_empty(), "self-loops and dangling edges should be filtered");
}
