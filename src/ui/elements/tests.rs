use super::math::*;
use super::model::*;
use super::*;
use crate::theme::{Palette, ThemeKind};
use egui::{Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Vec2};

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

fn sample_line_plot() -> LinePlotSpec {
    LinePlotSpec {
        id: "loss".into(),
        title: "Validation Loss".into(),
        subtitle: "12 iterations".into(),
        x_label: "Iteration".into(),
        y_label: "Loss".into(),
        y_unit: "nll".into(),
        series: vec![LineSeries {
            id: "val".into(),
            label: "Val Loss".into(),
            points: vec![
                DataPoint { x: 0.0, y: 2.45, label: "#0".into(), annotation: "Baseline".into(), status: PointStatus::Kept, delta_pct: None, action_id: "pt_0".into() },
                DataPoint { x: 1.0, y: 2.18, label: "#1".into(), annotation: "AdamW lr=3e-4".into(), status: PointStatus::Kept, delta_pct: Some(-11.02), action_id: "pt_1".into() },
                DataPoint { x: 2.0, y: 2.31, label: "#2".into(), annotation: "Warmup too long".into(), status: PointStatus::Reverted, delta_pct: Some(5.96), action_id: "pt_2".into() },
                DataPoint { x: 3.0, y: 1.94, label: "#3".into(), annotation: "Cosine decay".into(), status: PointStatus::Kept, delta_pct: Some(-11.01), action_id: "pt_3".into() },
                DataPoint { x: 4.0, y: 1.82, label: "#4".into(), annotation: "Gradient clip 1.0".into(), status: PointStatus::Kept, delta_pct: Some(-6.19), action_id: "pt_4".into() },
            ],
            band: vec![
                BandPoint { x: 0.0, low: 2.35, high: 2.55 },
                BandPoint { x: 1.0, low: 2.10, high: 2.26 },
                BandPoint { x: 3.0, low: 1.88, high: 2.00 },
                BandPoint { x: 4.0, low: 1.76, high: 1.88 },
            ],
            ..Default::default()
        }],
        scale_y: ScaleMode::Linear,
        show_log_toggle: true,
        ema_alpha: 0.35,
        show_ema_control: true,
        show_best_frontier: true,
        direction: Direction::Minimize,
        baseline: Some(2.45),
        baseline_label: "Baseline".into(),
        height: 240.0,
        allow_zoom: true,
    }
}

#[test]
fn linear_and_log10_axis_bounds_handle_edge_cases() {
    let empty = nice_linear_bounds(f64::NAN, f64::INFINITY, 5);
    assert!(empty.min.is_finite() && empty.max.is_finite() && empty.max > empty.min);

    let single = nice_linear_bounds(42.0, 42.0, 5);
    assert!(single.min < 42.0 && single.max > 42.0);
    assert!(!single.ticks.is_empty());

    // Log scale safely ignores <= 0 and non-finite values
    assert!(nice_log10_bounds(&[0.0, -5.0, f64::NAN, f64::NEG_INFINITY]).is_none());
    let log = nice_log10_bounds(&[-10.0, 0.0, 0.015, 4.2, 85.0]).expect("has positive values");
    assert!(log.log10);
    assert!(log.min <= 0.015 && log.max >= 85.0);
    assert!(log.to_norm(0.0).is_none());
    assert!(log.to_norm(-1.0).is_none());
    let norm = log.to_norm(1.0).expect("1.0 maps cleanly");
    assert!((0.0..=1.0).contains(&norm));
    let round_trip = log.from_norm(norm);
    assert!((round_trip - 1.0).abs() < 1e-4);
}

#[test]
fn ema_frontier_pareto_and_quantiles_are_exact() {
    let pts = vec![(0.0, 10.0), (1.0, 8.0), (2.0, 9.0), (3.0, 6.0)];
    let smoothed = ema_smooth(&pts, 0.5);
    assert_eq!(smoothed.len(), 4);
    assert!((smoothed[0].1 - 10.0).abs() < 1e-9);
    assert!((smoothed[1].1 - 9.0).abs() < 1e-9);
    assert!((smoothed[2].1 - 9.0).abs() < 1e-9);
    assert!((smoothed[3].1 - 7.5).abs() < 1e-9);

    let frontier = best_so_far_frontier(&pts, Direction::Minimize);
    assert_eq!(frontier.first(), Some(&(0.0, 10.0)));
    assert_eq!(frontier.last(), Some(&(3.0, 6.0)));
    assert!(frontier.windows(2).all(|w| w[1].1 <= w[0].1));

    // Pareto frontier: minimize X (latency), maximize Y (accuracy)
    let trade = vec![
        (10.0, 0.80), // non-dominated
        (20.0, 0.90), // non-dominated
        (25.0, 0.85), // dominated by (20, 0.90)
        (40.0, 0.95), // non-dominated
        (40.0, 0.88), // dominated by (40, 0.95)
    ];
    let p = pareto_frontier(&trade, Direction::Minimize, Direction::Maximize);
    assert_eq!(p, vec![0, 1, 3]);

    let hist = compute_histogram(&[10.0, 20.0, 30.0, 40.0, 50.0, 60.0, 70.0, 80.0, 90.0, 100.0], Some(5));
    let stats = hist.stats.expect("stats present");
    assert_eq!(stats.count, 10);
    assert!((stats.p50 - 55.0).abs() < 1e-6);
    assert!((stats.p95 - 95.5).abs() < 1e-6);
    assert!((stats.p99 - 99.1).abs() < 1e-6);
    assert_eq!(hist.bins.iter().map(|b| b.count).sum::<usize>(), 10);
}

#[test]
fn lttb_and_minmax_downsample_12k_points_preserving_extrema() {
    let mut pts = Vec::with_capacity(12_000);
    for i in 0..12_000 {
        let x = i as f64;
        let mut y = (x * 0.01).sin() * 10.0 + 50.0;
        if i == 3_456 {
            y = 1.25; // global min spike
        }
        if i == 9_123 {
            y = 142.5; // global max spike
        }
        pts.push((x, y));
    }
    let idx = downsample_indices(&pts, 512);
    assert!(idx.len() <= 514);
    assert_eq!(idx[0], 0);
    assert_eq!(*idx.last().unwrap(), 11_999);
    assert!(idx.contains(&3_456), "global min must be preserved");
    assert!(idx.contains(&9_123), "global max must be preserved");

    let env = minmax_envelope_downsample(&pts, 256);
    assert!(env.len() <= 258);
    assert!(env.contains(&3_456));
    assert!(env.contains(&9_123));
}

#[test]
fn fail_closed_validation_strips_non_finite_and_caps_dos_inputs() {
    let mut plot = LinePlotSpec::default();
    for s in 0..(limits::MAX_SERIES + 10) {
        plot.series.push(LineSeries {
            id: format!("s{s}"),
            label: "x".repeat(500),
            points: vec![
                DataPoint { x: f64::NAN, y: 1.0, ..Default::default() },
                DataPoint { x: 1.0, y: f64::INFINITY, ..Default::default() },
                DataPoint { x: 2.0, y: 3.0, ..Default::default() },
            ],
            ..Default::default()
        });
    }
    let (clean, report) = plot.sanitized();
    assert_eq!(clean.series.len(), limits::MAX_SERIES);
    assert!(report.truncated);
    assert_eq!(report.dropped_points, limits::MAX_SERIES * 2);
    assert!(clean.series[0].label.len() <= limits::MAX_LABEL_LEN);
    assert_eq!(clean.series[0].points.len(), 1);

    // Oversized heatmap capped cleanly
    let hm = HeatmapSpec {
        values: vec![vec![Some(1.0); 200]; 200],
        ..Default::default()
    };
    let (clean_hm, hm_report) = hm.sanitized();
    assert!(hm_report.truncated);
    assert!(clean_hm.values.len() <= limits::MAX_HEATMAP_DIM);
    assert!(clean_hm.values.len() * clean_hm.values[0].len() <= limits::MAX_HEATMAP_CELLS);
}

#[test]
fn all_element_types_render_across_themes_without_panics() {
    let themes = [
        ThemeKind::Light,
        ThemeKind::HexuDark,
        ThemeKind::HighContrastDark,
        ThemeKind::VistaAero,
        ThemeKind::LiquidGlass,
    ];

    let elements = vec![
        ElementSpec::LinePlot(sample_line_plot()),
        // Log-scale with <= 0 values edge case
        ElementSpec::LinePlot(LinePlotSpec {
            id: "log_edge".into(),
            title: "Log Edge".into(),
            scale_y: ScaleMode::Log10,
            series: vec![LineSeries {
                label: "Mixed".into(),
                points: vec![
                    DataPoint { x: 0.0, y: -2.0, ..Default::default() },
                    DataPoint { x: 1.0, y: 0.0, ..Default::default() },
                    DataPoint { x: 2.0, y: 0.05, ..Default::default() },
                ],
                ..Default::default()
            }],
            ..Default::default()
        }),
        // Empty and single-point datasets
        ElementSpec::LinePlot(LinePlotSpec { id: "empty".into(), ..Default::default() }),
        ElementSpec::LinePlot(LinePlotSpec {
            id: "single".into(),
            series: vec![LineSeries {
                points: vec![DataPoint { x: 1.0, y: 5.0, ..Default::default() }],
                ..Default::default()
            }],
            ..Default::default()
        }),
        ElementSpec::ScatterPlot(ScatterPlotSpec {
            id: "pareto".into(),
            title: "Latency vs Loss".into(),
            show_pareto: true,
            groups: vec![ScatterGroup {
                id: "kept".into(),
                label: "Kept".into(),
                points: vec![
                    ScatterPoint { x: 120.0, y: 2.4, label: "#0".into(), status: PointStatus::Kept, ..Default::default() },
                    ScatterPoint { x: 95.0, y: 2.1, label: "#1".into(), status: PointStatus::Kept, ..Default::default() },
                    ScatterPoint { x: 140.0, y: 2.2, label: "#2".into(), status: PointStatus::Reverted, ..Default::default() },
                ],
                ..Default::default()
            }],
            ..Default::default()
        }),
        ElementSpec::BarChart(BarChartSpec {
            id: "waterfall".into(),
            title: "Delta Waterfall".into(),
            mode: BarChartMode::Waterfall,
            direction: Direction::Minimize,
            bars: vec![
                BarItem { id: "b1".into(), label: "#1".into(), value: -11.0, delta_label: "-11.0%".into(), ..Default::default() },
                BarItem { id: "b2".into(), label: "#2".into(), value: 5.9, delta_label: "+5.9%".into(), ..Default::default() },
                BarItem { id: "b3".into(), label: "#3".into(), value: -6.2, delta_label: "-6.2%".into(), ..Default::default() },
            ],
            ..Default::default()
        }),
        ElementSpec::BarChart(BarChartSpec {
            id: "horiz".into(),
            title: "Throughput".into(),
            mode: BarChartMode::Horizontal,
            bars: vec![
                BarItem { id: "a".into(), label: "Baseline".into(), value: 410.0, ..Default::default() },
                BarItem { id: "b".into(), label: "Optimized".into(), value: 980.0, ..Default::default() },
            ],
            ..Default::default()
        }),
        ElementSpec::Histogram(HistogramSpec {
            id: "dur".into(),
            title: "Eval Duration".into(),
            unit: "ms".into(),
            values: vec![110.0, 125.0, 130.0, 145.0, 160.0, 220.0, 310.0],
            ..Default::default()
        }),
        ElementSpec::Heatmap(HeatmapSpec {
            id: "sweep".into(),
            title: "LR x Batch Sweep".into(),
            x_labels: vec!["16".into(), "32".into(), "64".into()],
            y_labels: vec!["1e-4".into(), "3e-4".into()],
            values: vec![vec![Some(2.1), Some(1.9), Some(2.0)], vec![Some(1.85), None, Some(1.72)]],
            ..Default::default()
        }),
        ElementSpec::MetricGrid {
            id: "kpis".into(),
            columns: 3,
            cards: vec![
                MetricCardSpec {
                    id: "best".into(),
                    label: "Best Loss".into(),
                    value: "1.82".into(),
                    delta: "-25.7%".into(),
                    delta_tone: SemanticTone::Success,
                    caption: "Baseline 2.45".into(),
                    sparkline: Some(SparklineSpec { values: vec![2.45, 2.18, 2.31, 1.94, 1.82], ..Default::default() }),
                    ..Default::default()
                },
            ],
        },
        ElementSpec::DataTable(DataTableSpec {
            id: "tbl".into(),
            title: "Iterations".into(),
            columns: vec![
                TableColumn { key: "iter".into(), label: "#".into(), numeric: true, ..Default::default() },
                TableColumn { key: "status".into(), label: "Decision".into(), ..Default::default() },
            ],
            rows: vec![TableRow {
                id: "r0".into(),
                cells: vec![
                    TableCell { text: "0".into(), sort_value: Some(0.0), mono: true, ..Default::default() },
                    TableCell { text: "kept".into(), pill_tone: Some(SemanticTone::Success), ..Default::default() },
                ],
                ..Default::default()
            }],
            ..Default::default()
        }),
        ElementSpec::Callout(CalloutSpec { tone: SemanticTone::Info, title: "Note".into(), body: "Check variance".into() }),
        ElementSpec::KeyValueGrid(KeyValueGridSpec {
            title: "Config".into(),
            columns: 2,
            items: vec![KeyValueItem { key: "Commit".into(), value: "a1b2c3d".into(), mono: true, tone: None }],
        }),
        ElementSpec::Stepper(StepperSpec {
            id: "steps".into(),
            steps: vec![
                StepItem { label: "Baseline".into(), status: StepStatus::Done, ..Default::default() },
                StepItem { label: "Optimize".into(), status: StepStatus::Active, ..Default::default() },
            ],
        }),
        ElementSpec::DiffStrip(DiffStripSpec {
            label: "Val Loss".into(),
            before: "2.45".into(),
            after: "1.82".into(),
            delta: "-25.7%".into(),
            tone: SemanticTone::Success,
        }),
    ];

    for theme in themes {
        let p = Palette::for_theme(theme);
        let ctx = egui::Context::default();
        let (full, _) = run_frame(&ctx, base_input(), |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                for el in &elements {
                    let _ = render_element(ui, &p, el);
                }
            });
        });
        assert!(!full.shapes.is_empty(), "elements rendered empty in {:?}", theme);
    }
}

#[test]
fn line_plot_hover_and_click_selects_point() {
    let ctx = egui::Context::default();
    let p = Palette::for_theme(ThemeKind::HexuDark);
    let spec = sample_line_plot();

    // First layout pass
    run_frame(&ctx, base_input(), |ui| line_plot::show(ui, &p, &spec));

    // Hover and click near middle of plot
    let target = Pos2::new(480.0, 150.0);
    let mut click = base_input();
    click.events.push(Event::PointerMoved(target));
    click.events.push(Event::PointerButton {
        pos: target,
        button: PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    });
    run_frame(&ctx, click, |ui| line_plot::show(ui, &p, &spec));

    let mut release = base_input();
    release.events.push(Event::PointerMoved(target));
    release.events.push(Event::PointerButton {
        pos: target,
        button: PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    });
    let (full, _ev) = run_frame(&ctx, release, |ui| line_plot::show(ui, &p, &spec));
    assert!(!full.shapes.is_empty());
}

fn click_at<R>(
    ctx: &egui::Context,
    pos: Pos2,
    mut draw: impl FnMut(&mut egui::Ui) -> R,
) -> (egui::FullOutput, R) {
    let mut press = base_input();
    press.events.push(Event::PointerMoved(pos));
    press.events.push(Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    });
    let _ = run_frame(ctx, press, &mut draw);

    let mut release = base_input();
    release.events.push(Event::PointerMoved(pos));
    release.events.push(Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    });
    run_frame(ctx, release, &mut draw)
}

#[test]
fn operational_elements_roundtrip_and_camelcase_aliases() {
    let camel_cases = vec![
        serde_json::json!({
            "kind": "segmentedProgress",
            "id": "run_prog",
            "title": "Run Progress",
            "subtitle": "loop 1",
            "caption": "4 of 74 finished",
            "total": 74.0,
            "blocks": 12,
            "segments": [
                { "id": "pass", "label": "pass", "value": 3.0, "tone": "success", "actionId": "filter_pass" },
                { "id": "conflict", "label": "conflict", "value": 1.0, "tone": "warning" }
            ]
        }),
        serde_json::json!({
            "kind": "statusGrid",
            "id": "reviews",
            "title": "Reviews",
            "columns": 4,
            "activeFilter": "all",
            "filters": [
                { "id": "all", "label": "All" },
                { "id": "pass", "label": "pass", "status": "pass" },
                { "id": "conflict", "label": "conflict", "status": "conflict" }
            ],
            "items": [
                { "id": "arch", "name": "arch", "status": "running", "actionId": "open_arch" },
                { "id": "code", "name": "code", "status": "conflict", "count": 1, "detail": "merge conflict", "actionId": "open_code" },
                { "id": "sec", "name": "sec", "status": "pass", "badge": "x1", "actionId": "open_sec" }
            ]
        }),
        serde_json::json!({
            "kind": "streamFeed",
            "id": "feed",
            "title": "FEED",
            "banner": "1 unmerged",
            "bannerTone": "warning",
            "bannerActionId": "show_unmerged",
            "lines": [
                { "id": "l1", "tag": "test", "kind": "error", "text": "!--- FAIL: TestLoaderRetries", "repeatCount": 3 },
                { "id": "l2", "tag": "arch", "kind": "reasoning", "text": "the fake clock stops before the third wait" },
                { "id": "l3", "tag": "arch", "kind": "diffAdd", "text": "+ if item, ok := l.cache.Get(key); ok {" },
                { "id": "l4", "tag": "arch", "kind": "diffDel", "text": "- if item, ok := l.cache.items[key]; ok {" }
            ]
        }),
        serde_json::json!({
            "kind": "checklistTree",
            "id": "review_picker",
            "title": "REVIEWS",
            "groups": [
                {
                    "id": "quick",
                    "label": "quick",
                    "expanded": true,
                    "actionId": "toggle_quick",
                    "items": [
                        { "id": "sec", "label": "sec", "description": "injection and secrets", "checked": true, "badge": "core", "actionId": "toggle_sec" },
                        { "id": "test", "label": "test", "description": "coverage", "checked": false, "actionId": "toggle_test" }
                    ]
                }
            ]
        }),
        serde_json::json!({
            "kind": "actionBar",
            "id": "run_controls",
            "title": "Controls",
            "buttons": [
                { "id": "pause", "label": "Pause", "tone": "neutral", "actionId": "pause_run" },
                {
                    "id": "stop",
                    "label": "Stop now",
                    "tone": "danger",
                    "actionId": "stop_now",
                    "confirmTitle": "Stop all workers?",
                    "confirmBody": "Running reviews will be interrupted immediately."
                }
            ]
        }),
        serde_json::json!({
            "kind": "controlForm",
            "id": "run_opts",
            "title": "RUN",
            "columns": 2,
            "fields": [
                { "id": "concurrency", "kind": "slider", "label": "Concurrency", "value": 4, "min": 1, "max": 16, "step": 1, "unit": "cpu", "actionId": "set_jobs" },
                { "id": "once", "kind": "toggle", "label": "Once", "value": true, "actionId": "set_once" },
                { "id": "retries", "kind": "number", "label": "Retries", "value": 2, "min": 0, "max": 5, "step": 1, "actionId": "set_retries" },
                {
                    "id": "merge",
                    "kind": "select",
                    "label": "Merge into",
                    "value": "stay",
                    "options": [
                        { "value": "stay", "label": "stay on work" },
                        { "value": "main", "label": "main" }
                    ]
                },
                { "id": "branch", "kind": "text", "label": "Target branch", "value": "main", "placeholder": "Branch name" },
                { "id": "apiKey", "kind": "password", "label": "Vault passphrase", "value": "", "placeholder": "Enter passphrase" }
            ]
        }),
        serde_json::json!({
            "kind": "commandPreview",
            "id": "launch_bar",
            "command": "gauntlet -C /repo -r sec,code -j 4 --once",
            "summary": "2 of 7 reviews, 2 of 5 agents",
            "blockedReason": "",
            "actions": [
                { "id": "dry", "label": "Dry run", "tone": "neutral", "actionId": "dry_run" },
                { "id": "start", "label": "Start run", "tone": "accent", "actionId": "start_run" }
            ]
        }),
        serde_json::json!({
            "kind": "secretField",
            "id": "stripe_key",
            "label": "Stripe API Key",
            "maskedDisplay": "sk_live_••••••••••••",
            "secretRef": "pass://Agent-Vault/stripe/api_key",
            "copyActionId": "copy_stripe_key",
            "revealActionId": "reveal_stripe_key",
            "autoClearSecs": 30,
            "hint": "Host-gated reveal; cleared from clipboard after 30s"
        }),
        serde_json::json!({
            "kind": "countdownCode",
            "id": "github_totp",
            "label": "GitHub 2FA",
            "codeDisplay": "123 456",
            "periodSecs": 30,
            "expiresAtMs": 1_800_000_000_000u64,
            "copyActionId": "copy_totp",
            "refreshActionId": "refresh_totp"
        }),
        serde_json::json!({
            "kind": "badgeRow",
            "id": "vault_badges",
            "title": "Vault Policy",
            "items": [
                { "label": "Agent Vault", "tone": "accent", "detail": "Dedicated scoped vault" },
                { "label": "Auto-masking ON", "tone": "success" },
                { "label": "Read-only", "tone": "warning", "actionId": "inspect_policy" }
            ]
        }),
    ];

    let snake_kinds = [
        "segmented_progress",
        "status_grid",
        "stream_feed",
        "checklist_tree",
        "action_bar",
        "control_form",
        "command_preview",
        "secret_field",
        "countdown_code",
        "badge_row",
    ];

    for (raw_camel, snake_kind) in camel_cases.iter().zip(snake_kinds) {
        let parsed: ElementSpec = serde_json::from_value(raw_camel.clone())
            .expect("camelCase ElementSpec deserializes");
        let serialized = serde_json::to_value(&parsed).expect("ElementSpec serializes");
        assert_eq!(serialized["kind"].as_str(), Some(snake_kind));

        let roundtripped: ElementSpec =
            serde_json::from_value(serialized).expect("snake_case ElementSpec roundtrips");
        assert_eq!(parsed, roundtripped);

        // PluginUiNode accepts both camelCase and snake_case tags
        let _: crate::plugin_aot::PluginUiNode = serde_json::from_value(raw_camel.clone())
            .expect("camelCase PluginUiNode deserializes");
        let mut raw_snake = raw_camel.clone();
        raw_snake["kind"] = serde_json::Value::String(snake_kind.to_owned());
        let _: crate::plugin_aot::PluginUiNode = serde_json::from_value(raw_snake)
            .expect("snake_case PluginUiNode deserializes");
    }

    // Verify FieldValue wire formatting
    assert_eq!(FieldValue::Bool(true).to_wire_string(), "true");
    assert_eq!(FieldValue::Bool(false).to_wire_string(), "false");
    assert_eq!(FieldValue::Number(4.0).to_wire_string(), "4");
    assert_eq!(FieldValue::Number(1.25).to_wire_string(), "1.25");
    assert_eq!(FieldValue::Number(f64::NAN).to_wire_string(), "0");
    assert_eq!(FieldValue::Text("stay".into()).to_wire_string(), "stay");
}

#[test]
fn operational_elements_fail_closed_sanitization() {
    let long_utf8 = "🚀漢字test".repeat(300);

    // 1. SegmentedProgress: max 16 segments, NaN/Inf/negative clamped safely
    let mut seg_spec = SegmentedProgressSpec {
        title: long_utf8.clone(),
        total: Some(f64::NAN),
        bar_height: f32::INFINITY,
        ..Default::default()
    };
    for i in 0..(limits::MAX_PROGRESS_SEGMENTS + 5) {
        seg_spec.segments.push(ProgressSegment {
            id: format!("s{i}"),
            label: long_utf8.clone(),
            value: match i {
                0 => f64::NAN,
                1 => f64::INFINITY,
                2 => -42.0,
                _ => 5.0,
            },
            ..Default::default()
        });
    }
    let (clean_seg, seg_rep) = seg_spec.sanitized();
    assert_eq!(clean_seg.segments.len(), limits::MAX_PROGRESS_SEGMENTS);
    assert!(seg_rep.truncated);
    assert_eq!(seg_rep.dropped_points, 4); // 3 bad segments + 1 NaN total
    assert_eq!(clean_seg.segments[0].value, 0.0);
    assert_eq!(clean_seg.segments[1].value, 0.0);
    assert_eq!(clean_seg.segments[2].value, 0.0);
    assert_eq!(clean_seg.segments[3].value, 5.0);
    assert!(clean_seg.title.len() <= limits::MAX_LABEL_LEN);
    assert!(clean_seg.total.is_none());
    assert!(clean_seg.bar_height.is_finite());

    // 2. StatusGrid: max 512 items, max 24 filters
    let status_spec = StatusGridSpec {
        columns: 99,
        filters: (0..30)
            .map(|i| StatusFilterChip {
                id: format!("f{i}"),
                label: long_utf8.clone(),
                ..Default::default()
            })
            .collect(),
        items: (0..600)
            .map(|i| StatusGridItem {
                id: format!("it{i}"),
                name: long_utf8.clone(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    let (clean_sg, sg_rep) = status_spec.sanitized();
    assert!(sg_rep.truncated);
    assert_eq!(clean_sg.filters.len(), limits::MAX_STATUS_FILTERS);
    assert_eq!(clean_sg.items.len(), limits::MAX_STATUS_ITEMS);
    assert!(clean_sg.columns <= 12);

    // 3. StreamFeed: max 2,000 lines (preserves tail), clamped UTF-8 line text
    let feed_spec = StreamFeedSpec {
        lines: (0..2_200)
            .map(|i| StreamLine {
                id: format!("l{i}"),
                tag: long_utf8.clone(),
                text: format!("{i}:{long_utf8}"),
                ..Default::default()
            })
            .collect(),
        gutter_width: f32::NAN,
        max_height: -10.0,
        ..Default::default()
    };
    let (clean_feed, feed_rep) = feed_spec.sanitized();
    assert!(feed_rep.truncated);
    assert_eq!(clean_feed.lines.len(), limits::MAX_STREAM_LINES);
    assert_eq!(clean_feed.lines.first().unwrap().id, "l200");
    assert_eq!(clean_feed.lines.last().unwrap().id, "l2199");
    assert!(clean_feed.lines[0].text.len() <= limits::MAX_STREAM_LINE_LEN);
    assert!(clean_feed.lines[0].tag.len() <= limits::MAX_STREAM_TAG_LEN);

    // 4. ChecklistTree: max 64 groups, max 512 total items
    let tree_spec = ChecklistTreeSpec {
        groups: (0..80)
            .map(|g| ChecklistGroup {
                id: format!("g{g}"),
                label: format!("Group {g}"),
                items: (0..20)
                    .map(|i| ChecklistItem {
                        id: format!("g{g}_i{i}"),
                        label: format!("Item {i}"),
                        ..Default::default()
                    })
                    .collect(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    let (clean_tree, tree_rep) = tree_spec.sanitized();
    assert!(tree_rep.truncated);
    assert_eq!(clean_tree.groups.len(), limits::MAX_CHECKLIST_GROUPS);
    let total_items: usize = clean_tree.groups.iter().map(|g| g.items.len()).sum();
    assert_eq!(total_items, limits::MAX_CHECKLIST_ITEMS);

    // 5. ActionBar: max 16 buttons
    let bar_spec = ActionBarSpec {
        buttons: (0..25)
            .map(|i| ActionButtonSpec {
                id: format!("b{i}"),
                label: format!("Btn {i}"),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    let (clean_bar, bar_rep) = bar_spec.sanitized();
    assert!(bar_rep.truncated);
    assert_eq!(clean_bar.buttons.len(), limits::MAX_ACTION_BUTTONS);

    // 6. ControlForm: max 64 fields, max 64 options, non-finite / inverted bounds sanitized
    let form_spec = ControlFormSpec {
        columns: 10,
        fields: (0..80)
            .map(|i| FormFieldSpec {
                id: format!("f{i}"),
                kind: if i == 0 {
                    FormFieldKind::Select
                } else {
                    FormFieldKind::Slider
                },
                number: f64::NAN,
                min: Some(20.0),
                max: Some(10.0), // inverted on purpose
                step: Some(-1.0),
                options: (0..90)
                    .map(|o| SelectOptionSpec {
                        value: format!("o{o}"),
                        label: format!("Opt {o}"),
                        detail: String::new(),
                    })
                    .collect(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    let (clean_form, form_rep) = form_spec.sanitized();
    assert!(form_rep.truncated);
    assert_eq!(clean_form.fields.len(), limits::MAX_FORM_FIELDS);
    assert_eq!(clean_form.fields[0].options.len(), limits::MAX_SELECT_OPTIONS);
    assert_eq!(clean_form.fields[1].min, Some(10.0));
    assert_eq!(clean_form.fields[1].max, Some(20.0));
    assert!(clean_form.fields[1].number.is_finite());
    assert!(clean_form.fields[1].step.is_none());
    assert!(clean_form.columns <= 3);

    // 7. CommandPreview: UTF-8 safe command clamp + max 16 actions
    let cmd_spec = CommandPreviewSpec {
        command: "é".repeat(5_000),
        actions: (0..24)
            .map(|i| ActionButtonSpec {
                id: format!("a{i}"),
                label: format!("Act {i}"),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    let (clean_cmd, cmd_rep) = cmd_spec.sanitized();
    assert!(cmd_rep.truncated);
    assert!(clean_cmd.command.len() <= limits::MAX_COMMAND_LEN);
    assert_eq!(clean_cmd.actions.len(), limits::MAX_ACTION_BUTTONS);

    // 8. SecretField: clamps strings and auto_clear_secs fail-closed
    let sec_spec = SecretFieldSpec {
        id: long_utf8.clone(),
        revision: None,
        label: long_utf8.clone(),
        masked_display: long_utf8.clone(),
        secret_ref: long_utf8.clone(),
        copy_action_id: "copy".into(),
        reveal_action_id: Some(String::new()),
        auto_clear_secs: Some(99_999),
        hint: Some(long_utf8.clone()),
    };
    let (clean_sec, sec_rep) = sec_spec.sanitized();
    assert!(sec_rep.truncated);
    assert_eq!(clean_sec.auto_clear_secs, Some(3600));
    assert!(clean_sec.reveal_action_id.is_none());
    assert!(clean_sec.masked_display.len() <= limits::MAX_LABEL_LEN);
    assert!(clean_sec.secret_ref.len() <= limits::MAX_ANNOTATION_LEN);

    let zero_clear = SecretFieldSpec {
        auto_clear_secs: Some(0),
        ..Default::default()
    };
    let (clean_zero, zero_rep) = zero_clear.sanitized();
    assert_eq!(clean_zero.auto_clear_secs, None);
    assert_eq!(zero_rep.dropped_points, 1);

    // 9. CountdownCode: clamps period_secs & code_display, exact remaining math
    let cc_spec = CountdownCodeSpec {
        code_display: "9".repeat(200),
        period_secs: 0,
        expires_at_ms: 100_000,
        ..Default::default()
    };
    let (clean_cc, cc_rep) = cc_spec.sanitized();
    assert!(cc_rep.truncated);
    assert_eq!(clean_cc.period_secs, 30);
    assert!(clean_cc.code_display.len() <= 64);
    let (rem_ms, frac) = clean_cc.remaining_at(85_000);
    assert_eq!(rem_ms, 15_000);
    assert!((frac - 0.5).abs() < 1e-5);
    let (expired_ms, expired_frac) = clean_cc.remaining_at(120_000);
    assert_eq!(expired_ms, 0);
    assert_eq!(expired_frac, 0.0);

    // 10. BadgeRow: max 32 items
    let badges_spec = BadgeRowSpec {
        items: (0..50)
            .map(|i| BadgeItem {
                label: format!("Tag {i}"),
                tone: SemanticTone::Accent,
                detail: Some(long_utf8.clone()),
                action_id: String::new(),
            })
            .collect(),
        ..Default::default()
    };
    let (clean_badges, badges_rep) = badges_spec.sanitized();
    assert!(badges_rep.truncated);
    assert_eq!(clean_badges.items.len(), limits::MAX_BADGE_ITEMS);
}

#[test]
fn operational_elements_render_across_light_and_dark_themes_with_nonzero_rects() {
    let themes = [
        ThemeKind::Light,
        ThemeKind::HexuDark,
        ThemeKind::HighContrastDark,
        ThemeKind::VistaAero,
        ThemeKind::LiquidGlass,
    ];

    let elements = vec![
        ElementSpec::SegmentedProgress(SegmentedProgressSpec {
            id: "overall".into(),
            title: "Reviews".into(),
            subtitle: "loop 1".into(),
            caption: "4 of 7 finished".into(),
            total: Some(7.0),
            segments: vec![
                ProgressSegment { id: "pass".into(), label: "pass".into(), value: 3.0, tone: SemanticTone::Success, ..Default::default() },
                ProgressSegment { id: "conflict".into(), label: "conflict".into(), value: 1.0, tone: SemanticTone::Warning, ..Default::default() },
                ProgressSegment { id: "running".into(), label: "running".into(), value: 2.0, tone: SemanticTone::Accent, ..Default::default() },
            ],
            ..Default::default()
        }),
        ElementSpec::SegmentedProgress(SegmentedProgressSpec {
            id: "worker_blocks".into(),
            title: "claude (arch)".into(),
            caption: "4m42s / 30m00s".into(),
            total: Some(30.0),
            blocks: Some(12),
            show_legend: false,
            segments: vec![ProgressSegment {
                id: "elapsed".into(),
                label: "elapsed".into(),
                value: 4.7,
                tone: SemanticTone::Warning,
                ..Default::default()
            }],
            ..Default::default()
        }),
        ElementSpec::StatusGrid(StatusGridSpec {
            id: "reviews_grid".into(),
            title: "REVIEWS".into(),
            filters: vec![
                StatusFilterChip { id: "all".into(), label: "All".into(), ..Default::default() },
                StatusFilterChip { id: "pass".into(), label: "pass".into(), status: Some(ItemStatus::Pass), ..Default::default() },
            ],
            items: vec![
                StatusGridItem { id: "arch".into(), name: "arch".into(), status: ItemStatus::Running, action_id: "r_arch".into(), ..Default::default() },
                StatusGridItem { id: "code".into(), name: "code".into(), status: ItemStatus::Conflict, count: Some(1), detail: "Merge conflict".into(), action_id: "r_code".into(), ..Default::default() },
                StatusGridItem { id: "deps".into(), name: "deps".into(), status: ItemStatus::Pass, count: Some(1), ..Default::default() },
                StatusGridItem { id: "sec".into(), name: "sec".into(), status: ItemStatus::Fail, badge: "2!".into(), ..Default::default() },
                StatusGridItem { id: "perf".into(), name: "perf".into(), status: ItemStatus::Timeout, ..Default::default() },
                StatusGridItem { id: "ux".into(), name: "ux".into(), status: ItemStatus::Skip, ..Default::default() },
                StatusGridItem { id: "doc".into(), name: "doc".into(), status: ItemStatus::Pending, ..Default::default() },
            ],
            ..Default::default()
        }),
        ElementSpec::StreamFeed(StreamFeedSpec {
            id: "live_feed".into(),
            title: "FEED".into(),
            banner: "1 unmerged".into(),
            banner_tone: SemanticTone::Warning,
            banner_action_id: "open_unmerged".into(),
            lines: vec![
                StreamLine { id: "1".into(), tag: "test".into(), kind: StreamLineKind::Normal, text: "=== RUN TestLoaderRetries".into(), ..Default::default() },
                StreamLine { id: "2".into(), tag: "test".into(), kind: StreamLineKind::Error, text: "!--- FAIL: TestLoaderRetries (0.02s)".into(), repeat_count: 3, ..Default::default() },
                StreamLine { id: "3".into(), tag: "arch".into(), kind: StreamLineKind::Reasoning, text: "the fake clock stops before the third wait".into(), ..Default::default() },
                StreamLine { id: "4".into(), tag: "arch".into(), kind: StreamLineKind::Tool, text: "Edit(internal/store/loader.go)".into(), ..Default::default() },
                StreamLine { id: "5".into(), tag: "arch".into(), kind: StreamLineKind::DiffDel, text: "- if item, ok := l.cache.items[key]; ok {".into(), ..Default::default() },
                StreamLine { id: "6".into(), tag: "arch".into(), kind: StreamLineKind::DiffAdd, text: "+ if item, ok := l.cache.Get(key); ok {".into(), ..Default::default() },
                StreamLine { id: "7".into(), tag: "test".into(), kind: StreamLineKind::Status, text: "retrying test suite".into(), ..Default::default() },
            ],
            ..Default::default()
        }),
        ElementSpec::ChecklistTree(ChecklistTreeSpec {
            id: "picker".into(),
            title: "REVIEWS".into(),
            groups: vec![
                ChecklistGroup {
                    id: "quick".into(),
                    label: "quick".into(),
                    expanded: true,
                    items: vec![
                        ChecklistItem { id: "sec".into(), label: "sec".into(), description: "injection and secrets".into(), checked: true, badge: "high".into(), badge_tone: SemanticTone::Warning, ..Default::default() },
                        ChecklistItem { id: "code".into(), label: "code".into(), description: "correctness bugs".into(), checked: true, ..Default::default() },
                        ChecklistItem { id: "test".into(), label: "test".into(), description: "coverage".into(), checked: false, ..Default::default() },
                    ],
                    ..Default::default()
                },
                ChecklistGroup {
                    id: "standard".into(),
                    label: "standard".into(),
                    expanded: false,
                    items: vec![
                        ChecklistItem { id: "perf".into(), label: "perf".into(), checked: false, ..Default::default() },
                    ],
                    ..Default::default()
                },
            ],
            ..Default::default()
        }),
        ElementSpec::ActionBar(ActionBarSpec {
            id: "controls".into(),
            title: "Run controls".into(),
            buttons: vec![
                ActionButtonSpec { id: "pause".into(), label: "Pause".into(), tone: SemanticTone::Neutral, icon: Some("pause".into()), action_id: "pause".into(), ..Default::default() },
                ActionButtonSpec { id: "finish".into(), label: "Finish current".into(), tone: SemanticTone::Warning, action_id: "finish".into(), ..Default::default() },
                ActionButtonSpec { id: "again".into(), label: "Run again".into(), tone: SemanticTone::Success, disabled: true, disabled_reason: "Run is active".into(), action_id: "again".into(), ..Default::default() },
                ActionButtonSpec { id: "stop".into(), label: "Stop now".into(), tone: SemanticTone::Danger, action_id: "stop".into(), confirm_title: "Stop now?".into(), confirm_body: "Terminates active workers.".into(), ..Default::default() },
            ],
            ..Default::default()
        }),
        ElementSpec::ControlForm(ControlFormSpec {
            id: "opts".into(),
            title: "RUN".into(),
            columns: 2,
            fields: vec![
                FormFieldSpec { id: "jobs".into(), kind: FormFieldKind::Slider, label: "Concurrency".into(), number: 4.0, min: Some(1.0), max: Some(16.0), step: Some(1.0), unit: "cpu".into(), ..Default::default() },
                FormFieldSpec { id: "once".into(), kind: FormFieldKind::Toggle, label: "Once".into(), checked: true, ..Default::default() },
                FormFieldSpec { id: "passes".into(), kind: FormFieldKind::Number, label: "Passes".into(), number: 2.0, min: Some(1.0), max: Some(5.0), step: Some(1.0), ..Default::default() },
                FormFieldSpec { id: "merge".into(), kind: FormFieldKind::Select, label: "Merge into".into(), text: "stay".into(), options: vec![SelectOptionSpec { value: "stay".into(), label: "stay on work".into(), detail: String::new() }], ..Default::default() },
                FormFieldSpec { id: "branch".into(), kind: FormFieldKind::Text, label: "Branch".into(), text: "main".into(), error: "Dirty tree".into(), ..Default::default() },
                FormFieldSpec { id: "token".into(), kind: FormFieldKind::Password, label: "Passphrase".into(), text: "masked".into(), placeholder: "Enter passphrase".into(), ..Default::default() },
            ],
            ..Default::default()
        }),
        ElementSpec::CommandPreview(CommandPreviewSpec {
            id: "cmd".into(),
            command: "gauntlet -C /repo -r sec,code -j 4 --once".into(),
            summary: "2 of 7 reviews, 2 of 5 agents".into(),
            blocked_reason: "Working tree has uncommitted changes".into(),
            actions: vec![
                ActionButtonSpec { id: "dry".into(), label: "Dry run".into(), tone: SemanticTone::Neutral, action_id: "dry_run".into(), ..Default::default() },
                ActionButtonSpec { id: "start".into(), label: "Start run".into(), tone: SemanticTone::Accent, action_id: "start_run".into(), ..Default::default() },
            ],
            ..Default::default()
        }),
        ElementSpec::SecretField(SecretFieldSpec {
            id: "secret".into(),
            revision: Some(1),
            label: "Stripe API Key".into(),
            masked_display: "sk_live_••••••••••••".into(),
            secret_ref: "pass://Agent-Vault/stripe/api_key".into(),
            copy_action_id: "copy_secret".into(),
            reveal_action_id: Some("reveal_secret".into()),
            auto_clear_secs: Some(30),
            hint: Some("Scoped to Agent-Vault".into()),
        }),
        ElementSpec::CountdownCode(CountdownCodeSpec {
            id: "totp".into(),
            revision: Some(1),
            label: "Proton 2FA".into(),
            code_display: "482 917".into(),
            period_secs: 30,
            expires_at_ms: 0,
            copy_action_id: Some("copy_totp".into()),
            refresh_action_id: Some("refresh_totp".into()),
        }),
        ElementSpec::BadgeRow(BadgeRowSpec {
            id: "policy".into(),
            revision: Some(1),
            title: "Vault Status".into(),
            items: vec![
                BadgeItem { label: "Agent Vault".into(), tone: SemanticTone::Accent, detail: Some("Isolated agent vault".into()), action_id: String::new() },
                BadgeItem { label: "Auto-masking ON".into(), tone: SemanticTone::Success, detail: None, action_id: String::new() },
                BadgeItem { label: "Read-only".into(), tone: SemanticTone::Warning, detail: None, action_id: "open_policy".into() },
            ],
        }),
    ];

    for theme in themes {
        let p = Palette::for_theme(theme);
        let ctx = egui::Context::default();
        let (full, rects) = run_frame(&ctx, base_input(), |ui| {
            let mut out = Vec::new();
            egui::ScrollArea::vertical().show(ui, |ui| {
                for el in &elements {
                    let resp = ui.vertical(|ui| {
                        let _ = render_element(ui, &p, el);
                    });
                    out.push(resp.response.rect);
                    ui.add_space(8.0);
                }
            });
            out
        });
        assert!(!full.shapes.is_empty(), "shapes empty in {:?}", theme);
        assert_eq!(rects.len(), elements.len());
        for (idx, r) in rects.iter().enumerate() {
            assert!(
                r.width() > 0.0 && r.height() > 0.0,
                "element {idx} had zero bounding rect in {:?}: {:?}",
                theme,
                r
            );
        }
    }
}

#[test]
fn action_bar_two_step_confirm_state_machine() {
    let ctx = egui::Context::default();
    let p = Palette::for_theme(ThemeKind::HexuDark);
    let spec = ActionBarSpec {
        id: "confirm_test".into(),
        buttons: vec![ActionButtonSpec {
            id: "stop".into(),
            label: "Stop now".into(),
            tone: SemanticTone::Danger,
            action_id: "stop_now".into(),
            confirm_title: "Stop all workers?".into(),
            confirm_body: "Active work will halt.".into(),
            confirm_label: "Confirm Stop".into(),
            ..Default::default()
        }],
        ..Default::default()
    };

    // Layout pass: measure unarmed bar rect
    let (_, (bar_rect, ev0)) = run_frame(&ctx, base_input(), |ui| {
        let mut ev = ElementEvent::None;
        let resp = ui.vertical(|ui| {
            ev = action_bar::show(ui, &p, &spec);
        });
        (resp.response.rect, ev)
    });
    assert_eq!(ev0, ElementEvent::None);

    // Step 1: click "Stop now" -> arms inline confirm, MUST NOT emit Action yet
    let stop_btn_pos = Pos2::new(bar_rect.left() + 36.0, bar_rect.top() + 14.0);
    let (_, (armed_rect, ev1)) = click_at(&ctx, stop_btn_pos, |ui| {
        let mut ev = ElementEvent::None;
        let resp = ui.vertical(|ui| {
            ev = action_bar::show(ui, &p, &spec);
        });
        (resp.response.rect, ev)
    });
    assert_eq!(ev1, ElementEvent::None, "step 1 must arm confirm without firing");
    assert!(
        armed_rect.height() > bar_rect.height() + 20.0,
        "inline confirm panel should appear (before={}, after={})",
        bar_rect.height(),
        armed_rect.height()
    );

    // Step 2: click "Confirm Stop" on right edge of confirm strip -> emits Action("stop_now")
    let confirm_pos = Pos2::new(armed_rect.right() - 48.0, armed_rect.bottom() - 22.0);
    let (_, (_, ev2)) = click_at(&ctx, confirm_pos, |ui| {
        let mut ev = ElementEvent::None;
        let resp = ui.vertical(|ui| {
            ev = action_bar::show(ui, &p, &spec);
        });
        (resp.response.rect, ev)
    });
    assert_eq!(ev2.action_id(), Some("stop_now"));
    assert!(ev2.client_mutation_id().is_some());

    // Next layout frame reflects the dismissed confirm strip
    let (_, after_confirm_rect) = run_frame(&ctx, base_input(), |ui| {
        ui.vertical(|ui| {
            let _ = action_bar::show(ui, &p, &spec);
        })
        .response
        .rect
    });
    assert!(
        after_confirm_rect.height() < armed_rect.height(),
        "confirm panel should close after confirming (armed={}, after={})",
        armed_rect.height(),
        after_confirm_rect.height()
    );
}

#[test]
fn command_preview_blocked_reason_disables_primary_action() {
    let ctx = egui::Context::default();
    let p = Palette::for_theme(ThemeKind::Light);
    let mut spec = CommandPreviewSpec {
        id: "cmd_block".into(),
        command: "gauntlet -C /repo -r sec".into(),
        blocked_reason: "Dirty working tree".into(),
        actions: vec![ActionButtonSpec {
            id: "start".into(),
            label: "Start run".into(),
            tone: SemanticTone::Accent,
            action_id: "start_run".into(),
            ..Default::default()
        }],
        ..Default::default()
    };

    let (_, rect_blocked) = run_frame(&ctx, base_input(), |ui| {
        ui.vertical(|ui| {
            let _ = command_preview::show(ui, &p, &spec);
        })
        .response
        .rect
    });

    // Clicking disabled Start run while blocked emits nothing
    let start_pos = Pos2::new(rect_blocked.right() - 45.0, rect_blocked.bottom() - 22.0);
    let (_, ev_blocked) = click_at(&ctx, start_pos, |ui| {
        let mut ev = ElementEvent::None;
        ui.vertical(|ui| {
            ev = command_preview::show(ui, &p, &spec);
        });
        ev
    });
    assert_eq!(ev_blocked, ElementEvent::None);

    // Clearing blocked_reason re-enables Start run
    spec.blocked_reason.clear();
    let (_, rect_ready) = run_frame(&ctx, base_input(), |ui| {
        ui.vertical(|ui| {
            let _ = command_preview::show(ui, &p, &spec);
        })
        .response
        .rect
    });
    let ready_pos = Pos2::new(rect_ready.right() - 45.0, rect_ready.bottom() - 22.0);
    let (_, ev_ready) = click_at(&ctx, ready_pos, |ui| {
        let mut ev = ElementEvent::None;
        ui.vertical(|ui| {
            ev = command_preview::show(ui, &p, &spec);
        });
        ev
    });
    assert_eq!(ev_ready.action_id(), Some("start_run"));
    assert!(ev_ready.client_mutation_id().is_some());
}

#[test]
fn continuous_and_block_progress_dispatch_the_same_segment_action() {
    let p = Palette::for_theme(ThemeKind::HexuDark);
    for blocks in [None, Some(6)] {
        let ctx = egui::Context::default();
        let spec = SegmentedProgressSpec {
            id: "progress".into(),
            revision: Some(7),
            blocks,
            show_legend: false,
            bar_height: 16.0,
            segments: vec![
                ProgressSegment { value: 1.0, action_id: "first".into(), ..Default::default() },
                ProgressSegment { value: 0.0, action_id: "empty".into(), ..Default::default() },
                ProgressSegment { value: 1.0, action_id: "last".into(), ..Default::default() },
            ],
            ..Default::default()
        };
        let draw = |ui: &mut Ui| ui.vertical(|ui| segmented_progress::show(ui, &p, &spec));
        let (_, bar) = run_frame(&ctx, base_input(), draw);
        for (fraction, expected) in [(0.25, "first"), (0.75, "last")] {
            let pos = bar.response.rect.lerp_inside(egui::vec2(fraction, 0.5));
            let (_, result) = click_at(&ctx, pos, draw);
            assert_eq!(result.inner.action_id(), Some(expected), "{blocks:?}");
            assert!(matches!(result.inner, ElementEvent::Action {
                base_revision: Some(7), client_mutation_id: Some(_), ..
            }));
        }
    }
}

#[test]
fn status_grid_filter_and_click_emit_actions() {
    let ctx = egui::Context::default();
    let p = Palette::for_theme(ThemeKind::HexuDark);
    let spec = StatusGridSpec {
        id: "sg_interact".into(),
        columns: 2,
        active_filter: "all".into(),
        filters: vec![
            StatusFilterChip { id: "all".into(), label: "All".into(), ..Default::default() },
            StatusFilterChip {
                id: "conflict".into(),
                label: "Conflict".into(),
                status: Some(ItemStatus::Conflict),
                action_id: "filter_conflict".into(),
                ..Default::default()
            },
        ],
        items: vec![
            StatusGridItem { id: "a".into(), name: "arch".into(), status: ItemStatus::Pass, action_id: "open_arch".into(), ..Default::default() },
            StatusGridItem { id: "b".into(), name: "code".into(), status: ItemStatus::Conflict, action_id: "open_code".into(), ..Default::default() },
            StatusGridItem { id: "c".into(), name: "deps".into(), status: ItemStatus::Pass, action_id: "open_deps".into(), ..Default::default() },
            StatusGridItem { id: "d".into(), name: "doc".into(), status: ItemStatus::Pass, action_id: "open_doc".into(), ..Default::default() },
        ],
        ..Default::default()
    };

    let (_, rect_all) = run_frame(&ctx, base_input(), |ui| {
        ui.vertical(|ui| {
            let _ = status_grid::show(ui, &p, &spec);
        })
        .response
        .rect
    });

    // Click the second filter chip ("Conflict 1")
    let chip_pos = Pos2::new(rect_all.left() + 85.0, rect_all.top() + 12.0);
    let (_, (rect_filtered, filter_ev)) = click_at(&ctx, chip_pos, |ui| {
        let mut ev = ElementEvent::None;
        let r = ui
            .vertical(|ui| {
                ev = status_grid::show(ui, &p, &spec);
            })
            .response
            .rect;
        (r, ev)
    });
    assert_eq!(filter_ev.action_id(), Some("filter_conflict"));
    assert!(
        rect_filtered.height() < rect_all.height(),
        "filtering from 4 items (2 rows) to 1 item (1 row) should shrink grid height"
    );

    // Click the sole remaining conflict pill ("code") using consistent vertical container
    let pill_pos = Pos2::new(rect_filtered.left() + 60.0, rect_filtered.bottom() - 24.0);
    let (_, click_ev) = click_at(&ctx, pill_pos, |ui| {
        let mut ev = ElementEvent::None;
        ui.vertical(|ui| {
            ev = status_grid::show(ui, &p, &spec);
        });
        ev
    });
    assert_eq!(click_ev.action_id(), Some("open_code"));
}

#[test]
fn checklist_tree_collapse_and_item_toggle_emit_field_changed() {
    let ctx = egui::Context::default();
    let p = Palette::for_theme(ThemeKind::Light);
    let spec = ChecklistTreeSpec {
        id: "chk_interact".into(),
        searchable: false,
        groups: vec![ChecklistGroup {
            id: "quick".into(),
            label: "quick".into(),
            expanded: true,
            items: vec![
                ChecklistItem { id: "sec".into(), label: "sec".into(), checked: true, action_id: "toggle_sec".into(), ..Default::default() },
                ChecklistItem { id: "code".into(), label: "code".into(), checked: false, action_id: "toggle_code".into(), ..Default::default() },
                ChecklistItem { id: "test".into(), label: "test".into(), checked: false, action_id: "toggle_test".into(), ..Default::default() },
            ],
            ..Default::default()
        }],
        ..Default::default()
    };

    // Two frames so ScrollArea settles content size
    let _ = run_frame(&ctx, base_input(), |ui| {
        ui.vertical(|ui| {
            let _ = checklist_tree::show(ui, &p, &spec);
        });
    });
    let (_, rect_open) = run_frame(&ctx, base_input(), |ui| {
        ui.vertical(|ui| {
            let _ = checklist_tree::show(ui, &p, &spec);
        })
        .response
        .rect
    });

    // Click first item ("sec", currently checked=true) -> emits FieldChanged(false)
    let first_item_pos = Pos2::new(rect_open.left() + 80.0, rect_open.top() + 48.0);
    let (_, toggle_ev) = click_at(&ctx, first_item_pos, |ui| {
        let mut ev = ElementEvent::None;
        ui.vertical(|ui| {
            ev = checklist_tree::show(ui, &p, &spec);
        });
        ev
    });
    assert!(matches!(
        toggle_ev,
        ElementEvent::FieldChanged {
            ref element_id,
            ref field_id,
            value: FieldValue::Bool(false),
            ref action_id,
            client_mutation_id: Some(_),
            ..
        } if element_id == "chk_interact" && field_id == "sec" && action_id == "toggle_sec"
    ));

    // Click group label area to collapse -> next frame height shrinks
    let hdr_pos = Pos2::new(rect_open.left() + 100.0, rect_open.top() + 20.0);
    let _ = click_at(&ctx, hdr_pos, |ui| {
        ui.vertical(|ui| {
            let _ = checklist_tree::show(ui, &p, &spec);
        });
    });
    let (_, rect_collapsed) = run_frame(&ctx, base_input(), |ui| {
        ui.vertical(|ui| {
            let _ = checklist_tree::show(ui, &p, &spec);
        })
        .response
        .rect
    });
    assert!(
        rect_collapsed.height() < rect_open.height() - 40.0,
        "collapsing group should hide child rows (open={}, collapsed={})",
        rect_open.height(),
        rect_collapsed.height()
    );
}

#[test]
fn stream_feed_banner_and_pause_toggle_work() {
    let ctx = egui::Context::default();
    let p = Palette::for_theme(ThemeKind::HexuDark);
    let spec = StreamFeedSpec {
        id: "feed_interact".into(),
        title: "FEED".into(),
        banner: "1 unmerged".into(),
        banner_tone: SemanticTone::Warning,
        banner_action_id: "open_unmerged".into(),
        lines: vec![
            StreamLine { id: "l1".into(), tag: "test".into(), kind: StreamLineKind::Error, text: "FAIL".into(), repeat_count: 2, ..Default::default() },
            StreamLine { id: "l2".into(), tag: "arch".into(), kind: StreamLineKind::Normal, text: "ok".into(), ..Default::default() },
        ],
        ..Default::default()
    };

    let (full, rect) = run_frame(&ctx, base_input(), |ui| {
        ui.vertical(|ui| {
            let _ = stream_feed::show(ui, &p, &spec);
        })
        .response
        .rect
    });
    assert!(!full.shapes.is_empty());
    assert!(rect.width() > 0.0 && rect.height() > 100.0);

    // Click the banner badge ("1 unmerged") next to "FEED"
    let banner_pos = Pos2::new(rect.left() + 72.0, rect.top() + 12.0);
    let (_, banner_ev) = click_at(&ctx, banner_pos, |ui| {
        let mut ev = ElementEvent::None;
        ui.vertical(|ui| {
            ev = stream_feed::show(ui, &p, &spec);
        });
        ev
    });
    assert_eq!(banner_ev.action_id(), Some("open_unmerged"));
    assert!(banner_ev.client_mutation_id().is_some());
}

#[test]
fn plugin_aot_renders_control_form_and_dispatches_field_changed() {
    use crate::plugin_aot::{PluginUiEvent, PluginUiNode, render_plugin_ui_tree};

    let node: PluginUiNode = serde_json::from_value(serde_json::json!({
        "kind": "controlForm",
        "id": "launch_form",
        "fields": [
            {
                "id": "once",
                "kind": "toggle",
                "label": "Run once",
                "value": false,
                "actionId": "set_once"
            }
        ]
    }))
    .expect("PluginUiNode::ControlForm deserializes");

    let ctx = egui::Context::default();
    let p = Palette::for_theme(ThemeKind::HexuDark);
    let (_, rect) = run_frame(&ctx, base_input(), |ui| {
        ui.vertical(|ui| {
            let _ = render_plugin_ui_tree(ui, &p, &node);
        })
        .response
        .rect
    });

    // Click the right-aligned toggle switch inside the form using consistent layout
    let switch_pos = Pos2::new(rect.right() - 28.0, rect.center().y);
    let (_, ev) = click_at(&ctx, switch_pos, |ui| {
        let mut out = None;
        ui.vertical(|ui| {
            out = render_plugin_ui_tree(ui, &p, &node);
        });
        out
    });
    assert_eq!(
        ev,
        Some(PluginUiEvent::InputChanged {
            id: "set_once".into(),
            value: "true".into(),
        })
    );
}

#[test]
fn secret_field_copy_and_countdown_code_idle_offscreen() {
    let ctx = egui::Context::default();
    let p = Palette::for_theme(ThemeKind::HexuDark);

    let secret = SecretFieldSpec {
        id: "api_secret".into(),
        revision: Some(3),
        label: "API Key".into(),
        masked_display: "••••••••".into(),
        secret_ref: "pass://Agent-Vault/demo/key".into(),
        copy_action_id: "copy_api_secret".into(),
        reveal_action_id: Some("reveal_api_secret".into()),
        auto_clear_secs: Some(30),
        hint: None,
    };

    let (_, rect) = run_frame(&ctx, base_input(), |ui| {
        ui.vertical(|ui| {
            let _ = vault::show_secret_field(ui, &p, &secret);
        })
        .response
        .rect
    });

    // Click right-aligned Copy button -> emits host copy_action_id with base_revision (never leaks plaintext)
    let copy_pos = Pos2::new(rect.right() - 36.0, rect.top() + 24.0);
    let (_, ev) = click_at(&ctx, copy_pos, |ui| {
        let mut out = ElementEvent::None;
        ui.vertical(|ui| {
            out = vault::show_secret_field(ui, &p, &secret);
        });
        out
    });
    assert_eq!(ev.action_id(), Some("copy_api_secret"));
    assert_eq!(ev.base_revision(), Some(3));
    assert!(ev.client_mutation_id().is_some());

    // CountdownCode positioned offscreen must NOT schedule repaints after initial layout settle (0.00 Hz)
    let future_ms = crate::time::SystemTime::now()
        .duration_since(crate::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
        + 25_000;
    let totp = CountdownCodeSpec {
        id: "offscreen_totp".into(),
        revision: Some(1),
        label: "TOTP".into(),
        code_display: "654 321".into(),
        period_secs: 30,
        expires_at_ms: future_ms,
        copy_action_id: Some("copy_totp".into()),
        refresh_action_id: None,
    };
    let ctx_off = egui::Context::default();
    for _ in 0..2 {
        let _ = run_frame(&ctx_off, base_input(), |ui| {
            ui.add_space(2000.0);
            vault::show_countdown_code(ui, &p, &totp)
        });
    }
    let (off_out, _) = run_frame(&ctx_off, base_input(), |ui| {
        ui.add_space(2000.0); // push far below the 720px viewport
        vault::show_countdown_code(ui, &p, &totp)
    });
    let off_delay = off_out
        .viewport_output
        .values()
        .map(|v| v.repaint_delay)
        .min()
        .unwrap_or(std::time::Duration::MAX);
    assert!(
        off_delay > std::time::Duration::from_secs(60),
        "offscreen CountdownCode should not request frequent repaints (got {:?})",
        off_delay
    );

    // Visible CountdownCode actively schedules bounded repaints
    let ctx_on = egui::Context::default();
    for _ in 0..2 {
        let _ = run_frame(&ctx_on, base_input(), |ui| {
            vault::show_countdown_code(ui, &p, &totp)
        });
    }
    let (on_out, _) = run_frame(&ctx_on, base_input(), |ui| {
        vault::show_countdown_code(ui, &p, &totp)
    });
    let on_delay = on_out
        .viewport_output
        .values()
        .map(|v| v.repaint_delay)
        .min()
        .unwrap_or(std::time::Duration::MAX);
    assert!(
        on_delay <= std::time::Duration::from_millis(600),
        "visible CountdownCode should tick while counting down (got {:?})",
        on_delay
    );
}

#[test]
fn action_bar_confirm_disarms_on_revision_or_token_change() {
    let ctx = egui::Context::default();
    let p = Palette::for_theme(ThemeKind::HexuDark);
    let mut spec = ActionBarSpec {
        id: "rev_confirm".into(),
        revision: Some(7),
        buttons: vec![ActionButtonSpec {
            id: "stop".into(),
            label: "Stop now".into(),
            tone: SemanticTone::Danger,
            action_id: "stop_now".into(),
            confirm_title: "Stop run?".into(),
            confirm_body: "Workers will halt.".into(),
            confirm_label: "Confirm Stop".into(),
            confirm_token: Some("tok-v7".into()),
            ..Default::default()
        }],
        ..Default::default()
    };

    let (_, bar_rect) = run_frame(&ctx, base_input(), |ui| {
        ui.vertical(|ui| {
            let _ = action_bar::show(ui, &p, &spec);
        })
        .response
        .rect
    });

    // Step 1: arm at revision 7 / tok-v7
    let stop_pos = Pos2::new(bar_rect.left() + 36.0, bar_rect.top() + 14.0);
    let (_, (armed_rect, ev1)) = click_at(&ctx, stop_pos, |ui| {
        let mut ev = ElementEvent::None;
        let r = ui
            .vertical(|ui| {
                ev = action_bar::show(ui, &p, &spec);
            })
            .response
            .rect;
        (r, ev)
    });
    assert_eq!(ev1, ElementEvent::None);
    assert!(armed_rect.height() > bar_rect.height() + 20.0);

    // Revision advances to 8 with a new token -> stale confirmation MUST disarm automatically
    spec.revision = Some(8);
    spec.buttons[0].confirm_token = Some("tok-v8".into());
    let (_, disarmed_rect) = run_frame(&ctx, base_input(), |ui| {
        ui.vertical(|ui| {
            let _ = action_bar::show(ui, &p, &spec);
        })
        .response
        .rect
    });
    assert!(
        disarmed_rect.height() < armed_rect.height(),
        "stale 2-step confirmation must disarm when revision/token changes"
    );

    // Re-arm at revision 8 / tok-v8 and confirm -> carries exact revision, token, and mutation id
    let (_, (armed_v8, _)) = click_at(&ctx, stop_pos, |ui| {
        let mut ev = ElementEvent::None;
        let r = ui
            .vertical(|ui| {
                ev = action_bar::show(ui, &p, &spec);
            })
            .response
            .rect;
        (r, ev)
    });
    let confirm_pos = Pos2::new(armed_v8.right() - 48.0, armed_v8.bottom() - 22.0);
    let (_, ev2) = click_at(&ctx, confirm_pos, |ui| {
        let mut ev = ElementEvent::None;
        ui.vertical(|ui| {
            ev = action_bar::show(ui, &p, &spec);
        });
        ev
    });
    assert_eq!(ev2.action_id(), Some("stop_now"));
    assert_eq!(ev2.base_revision(), Some(8));
    assert_eq!(ev2.confirm_token(), Some("tok-v8"));
    assert!(ev2.client_mutation_id().is_some());
}

#[test]
fn control_form_dirty_draft_survives_same_revision_updates() {
    let ctx = egui::Context::default();
    let p = Palette::for_theme(ThemeKind::HexuDark);
    let mut spec = ControlFormSpec {
        id: "draft_form".into(),
        revision: Some(4),
        fields: vec![FormFieldSpec {
            id: "once".into(),
            kind: FormFieldKind::Toggle,
            label: "Run once".into(),
            checked: false,
            action_id: "set_once".into(),
            ..Default::default()
        }],
        ..Default::default()
    };

    let (_, rect) = run_frame(&ctx, base_input(), |ui| {
        ui.vertical(|ui| {
            let _ = control_form::show(ui, &p, &spec);
        })
        .response
        .rect
    });

    // User flips toggle false -> true against revision 4
    let switch_pos = Pos2::new(rect.right() - 28.0, rect.center().y);
    let (_, ev1) = click_at(&ctx, switch_pos, |ui| {
        let mut ev = ElementEvent::None;
        ui.vertical(|ui| {
            ev = control_form::show(ui, &p, &spec);
        });
        ev
    });
    let mut_id_1 = ev1.client_mutation_id().expect("mutation id 1").to_owned();
    assert_eq!(ev1.base_revision(), Some(4));
    assert!(matches!(
        ev1,
        ElementEvent::FieldChanged {
            value: FieldValue::Bool(true),
            ..
        }
    ));

    // Rapid SSE re-render at the SAME revision 4 still carrying stale checked=false must NOT clobber draft
    let _ = run_frame(&ctx, base_input(), |ui| {
        ui.vertical(|ui| {
            let _ = control_form::show(ui, &p, &spec);
        });
    });
    // Clicking again flips dirty draft true -> false (proving draft stayed true!)
    let (_, ev2) = click_at(&ctx, switch_pos, |ui| {
        let mut ev = ElementEvent::None;
        ui.vertical(|ui| {
            ev = control_form::show(ui, &p, &spec);
        });
        ev
    });
    let mut_id_2 = ev2.client_mutation_id().expect("mutation id 2").to_owned();
    assert_ne!(mut_id_1, mut_id_2, "clientMutationId must be monotonic");
    assert!(matches!(
        ev2,
        ElementEvent::FieldChanged {
            value: FieldValue::Bool(false),
            base_revision: Some(4),
            ..
        }
    ));

    // Server advances revision to 5 with checked=true -> form reconciles cleanly
    spec.revision = Some(5);
    spec.fields[0].checked = true;
    let _ = run_frame(&ctx, base_input(), |ui| {
        ui.vertical(|ui| {
            let _ = control_form::show(ui, &p, &spec);
        });
    });
    let (_, ev3) = click_at(&ctx, switch_pos, |ui| {
        let mut ev = ElementEvent::None;
        ui.vertical(|ui| {
            ev = control_form::show(ui, &p, &spec);
        });
        ev
    });
    assert!(matches!(
        ev3,
        ElementEvent::FieldChanged {
            value: FieldValue::Bool(false),
            base_revision: Some(5),
            ..
        }
    ));
}
