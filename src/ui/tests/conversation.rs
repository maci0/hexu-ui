use super::{
    frames_until_rest, key_press, raw_input, run_pass, shapes_and_page, test_ctx_and_state,
    tops_until_rest,
};
use crate::motion;
use crate::protocol::{AgentSnapshot, TimelineItem};
use crate::state::{AgentEntry, AgentTimeline, AppState};
use crate::ui::{composer, render_app};
use egui::{Key, Modifiers, Pos2, Vec2};

fn assert_glides(tops: &[f32]) {
    let way = tops[tops.len() - 1] - tops[0];
    assert!(way.abs() > 10.0 && tops.len() > 8, "{tops:?}");
    for step in tops.windows(2).map(|w| (w[1] - w[0]) / way) {
        assert!((-0.01..0.35).contains(&step), "a step of {step} of the way: {tops:?}");
    }
}

fn message(text: &str) -> TimelineItem {
    TimelineItem::UserMessage { text: text.into(), message_id: None, client_message_id: None, images: Vec::new() }
}

#[test]
fn what_streams_in_moves_the_conversation_without_a_jump() {
    let (ctx, mut state) = test_ctx_and_state();
    let tl = state.timelines.entry("agent-0".into()).or_insert_with(|| AgentTimeline::new("agent-0"));
    for i in 0..60 {
        tl.push_item(message(&format!("Message {i}")), "2026-12-27T10:00:00Z", Some(i));
    }
    for _ in 0..20 {
        run_pass(&ctx, &mut state, Vec::new());
    }
    tops_until_rest(&ctx, &mut state, "Message 59");
    for i in 60..63 {
        let before = format!("Message {}", i - 1);
        let tl = state.timelines.get_mut("agent-0").expect("the timeline");
        tl.push_item(message(&format!("Message {i}")), "2026-12-27T10:00:00Z", Some(i));
        assert_glides(&tops_until_rest(&ctx, &mut state, &before));
        assert!(state.timelines["agent-0"].stick_to_bottom);
    }
    let (shapes, page) = shapes_and_page(&mut state, &ctx);
    let last = shapes.iter().any(|shape| match &shape.shape {
        egui::Shape::Text(t) => t.galley.text() == "Message 62" && page.contains(t.pos),
        _ => false,
    });
    assert!(last, "the end is in view");
}

#[test]
fn a_tall_message_that_arrives_during_the_glide_keeps_the_end_in_view() {
    let (ctx, mut state) = test_ctx_and_state();
    let tl = state.timelines.entry("agent-0".into()).or_insert_with(|| AgentTimeline::new("agent-0"));
    for i in 0..60 {
        tl.push_item(message(&format!("Message {i}")), "2026-12-27T10:00:00Z", Some(i));
    }
    for _ in 0..20 {
        run_pass(&ctx, &mut state, Vec::new());
    }
    tops_until_rest(&ctx, &mut state, "Message 59");
    let tall = "A line\n".repeat(40);
    for (i, text) in [(60, "Message 60"), (61, &tall), (62, "Message 62")] {
        let tl = state.timelines.get_mut("agent-0").expect("the timeline");
        tl.push_item(message(text), "2026-12-27T10:00:00Z", Some(i));
        for _ in 0..3 {
            shapes_and_page(&mut state, &ctx);
            assert!(state.timelines["agent-0"].stick_to_bottom, "message {i} arrived");
        }
        assert!(motion::is_moving(), "the list still glides after message {i}");
    }
    assert!(!tops_until_rest(&ctx, &mut state, "Message 62").is_empty(), "the end is in view");
}

#[test]
fn switching_to_a_conversation_with_new_history_keeps_the_latest_message_in_place() {
    let (ctx, mut state) = test_ctx_and_state();
    let other = AgentSnapshot {
        id: "other-agent".into(),
        provider: "claude".into(),
        cwd: "/tmp/repo".into(),
        ..Default::default()
    };
    state.agents.insert(other.id.clone(), AgentEntry::from_snapshot(other, None));
    state.rebuild_sorted_agents();
    state.select_agent("other-agent".into());
    run_pass(&ctx, &mut state, Vec::new());
    state.select_agent("agent-0".into());
    for _ in 0..4 {
        run_pass(&ctx, &mut state, Vec::new());
    }

    let tl = state.timelines.get_mut("agent-0").unwrap();
    for i in 0..100 {
        tl.push_item(message(&format!("Message {i}")), "2026-12-27T10:00:00Z", Some(i));
    }

    let mut first_top = None;
    for _ in 0..8 {
        let (shapes, _) = shapes_and_page(&mut state, &ctx);
        let top = shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(t) if t.galley.text() == "Message 99" => {
                let pos = shape.transform_after_tessellation * t.pos;
                shape.clip_rect.contains(pos + Vec2::splat(1.0)).then_some(pos.y)
            }
            _ => None,
        }).expect("the latest message is visible");
        let expected = *first_top.get_or_insert(top);
        assert!((top - expected).abs() <= 2.0, "latest message moved from {expected} to {top}");
    }
}

#[test]
fn measuring_history_takes_one_pass_a_frame_and_keeps_the_text_in_place() {
    for pages_up in [0, 3] {
        let (ctx, mut state) = test_ctx_and_state();
        state.config.animate_interface = false;
        state.select_agent("agent-0".into());
        let tl = state.timelines.get_mut("agent-0").expect("the timeline");
        for i in 0..600 {
            let list = "- an entry\n".repeat(i as usize % 7);
            let text = format!("Entry {i}\n\n### Heading\n\n{list}\n```rust\nlet a = 1;\n```");
            tl.push_item(message(&text), "2026-12-27T10:00:00Z", Some(i));
        }
        run_pass(&ctx, &mut state, Vec::new());
        for _ in 0..pages_up {
            run_pass(&ctx, &mut state, key_press(Key::PageUp));
        }
        // Until the keys have scrolled the list.
        for _ in 0..20 {
            run_pass(&ctx, &mut state, Vec::new());
        }
        let unmeasured = |state: &AppState| {
            state.timelines["agent-0"].rows.iter().filter(|row| row.last_height == 0.0).count()
        };
        assert!(unmeasured(&state) > 200);
        let mut seen: Option<(String, f32)> = None;
        let mut frames = 0;
        while unmeasured(&state) > 0 {
            let pass = ctx.cumulative_pass_nr();
            let (shapes, page) = shapes_and_page(&mut state, &ctx);
            assert_eq!(ctx.cumulative_pass_nr(), pass + 1, "frame {frames}, {pages_up} pages up");
            let tops: Vec<_> = shapes.iter().filter_map(|shape| match &shape.shape {
                egui::Shape::Text(t) if t.galley.text().starts_with("Entry ") => {
                    let pos = shape.transform_after_tessellation * t.pos;
                    page.shrink(60.0).contains(pos).then(|| (t.galley.text().to_owned(), pos.y))
                }
                _ => None,
            }).collect();
            let (text, top) = seen.get_or_insert_with(|| tops.first().expect("a message in view").clone());
            assert_eq!(tops.iter().any(|(text, _)| text == "Entry 599"), pages_up == 0);
            let now = tops.iter().find(|(other, _)| other == text).expect("it stays in view").1;
            assert!((now - *top).abs() <= 1.0, "{text} went from {top} to {now}, {pages_up} pages up");
            frames += 1;
            assert!(frames < 200);
        }
    }
}

#[test]
fn the_wheel_moves_the_text_as_far_while_history_is_measured() {
    let mut runs = Vec::new();
    for measured in [true, false] {
        let (ctx, mut state) = test_ctx_and_state();
        state.config.animate_interface = false;
        state.select_agent("agent-0".into());
        let tl = state.timelines.get_mut("agent-0").expect("the timeline");
        for i in 0..600 {
            let list = "- an entry\n".repeat(i as usize % 7);
            let text = format!("Entry {i}\n\n### Heading\n\n{list}\n```rust\nlet a = 1;\n```");
            tl.push_item(message(&text), "2026-12-27T10:00:00Z", Some(i));
        }
        run_pass(&ctx, &mut state, vec![egui::Event::PointerMoved(Pos2::new(700.0, 400.0))]);
        while measured && state.timelines["agent-0"].rows.iter().any(|row| row.last_height == 0.0) {
            run_pass(&ctx, &mut state, Vec::new());
        }
        let mut before: Vec<(String, f32)> = Vec::new();
        let mut moves = Vec::new();
        for frame in 0..60 {
            let pass = ctx.cumulative_pass_nr();
            let wheel = egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: Vec2::new(0.0, 160.0),
                source: egui::MouseWheelSource::Wheel,
                phase: egui::TouchPhase::Move,
                modifiers: Modifiers::NONE,
            };
            let events = if frame < 30 { vec![wheel] } else { Vec::new() };
            state.render_cache.invalidate();
            let mut out = ctx.run_ui(raw_input(events), |ui| render_app(ui, &mut state));
            out.textures_delta.clear();
            assert_eq!(ctx.cumulative_pass_nr(), pass + 1, "frame {frame}, measured: {measured}");
            let tops: Vec<_> = out.shapes.iter().filter_map(|shape| match &shape.shape {
                egui::Shape::Text(t) if t.galley.text().starts_with("Entry ") => {
                    Some((t.galley.text().to_owned(), (shape.transform_after_tessellation * t.pos).y))
                }
                _ => None,
            }).collect();
            let by = tops.iter().rev().find_map(|(text, top)| {
                before.iter().find(|(other, _)| other == text).map(|(_, old)| top - old)
            });
            moves.push(by);
            before = tops;
        }
        runs.push(moves);
    }
    // The end settles in the first frame.
    for (frame, (measured, not)) in runs[0].iter().zip(&runs[1]).enumerate().skip(2) {
        let alike = measured.unwrap_or(0.0) - not.unwrap_or(0.0);
        assert!(measured.is_some() == not.is_some() && alike.abs() <= 1.0, "frame {frame}: {measured:?}, {not:?}");
    }
}

#[test]
fn a_toast_stands_above_the_message_box_that_made_room_for_the_overview() {
    let (ctx, mut state) = test_ctx_and_state();
    state.config.animate_interface = false;
    state.config.show_overview = true;
    state.select_agent("agent-0".into());
    state.show_toast("Copied link");
    for _ in 0..3 {
        run_pass(&ctx, &mut state, Vec::new());
    }
    let (_, page) = shapes_and_page(&mut state, &ctx);
    let message_box = ctx.read_response(composer::composer_id()).expect("the message box").rect;
    let toast = ctx.memory(|m| m.area_rect(egui::Id::unique("paseo_toast"))).expect("the toast");
    assert!((message_box.center().x - page.center().x).abs() > 20.0);
    assert!((toast.center().x - message_box.center().x).abs() <= 1.0, "{toast:?} above {message_box:?}");
}

#[test]
fn jump_to_latest_button_aligns_with_conversation_column_beside_overview() {
    let (ctx, mut state) = test_ctx_and_state();
    state.config.animate_interface = false;
    state.config.show_overview = true;
    let tl = state
        .timelines
        .entry("agent-0".into())
        .or_insert_with(|| AgentTimeline::new("agent-0"));
    for i in 0..60 {
        tl.push_item(message(&format!("Message {i}")), "2026-12-27T10:00:00Z", Some(i));
    }
    for _ in 0..10 {
        run_pass(&ctx, &mut state, Vec::new());
    }
    run_pass(&ctx, &mut state, key_press(Key::Home));
    for _ in 0..10 {
        run_pass(&ctx, &mut state, Vec::new());
    }
    let (_, page) = shapes_and_page(&mut state, &ctx);
    let message_box = ctx.read_response(composer::composer_id()).expect("the message box").rect;
    let jump_rect = ctx
        .data(|data| data.get_temp::<(u64, egui::Rect)>(egui::Id::unique("timeline_jump_button")))
        .expect("jump button rect")
        .1;
    assert!((message_box.center().x - page.center().x).abs() > 20.0);
    assert!(
        (jump_rect.center().x - message_box.center().x).abs() <= 2.0,
        "jump button {jump_rect:?} should align with composer {message_box:?}"
    );
}

#[test]
fn a_group_that_folds_moves_the_rows_below_it() {
    let (ctx, mut state) = test_ctx_and_state();
    for (id, cwd) in [("a1", "/tmp/aaa"), ("a2", "/tmp/aaa"), ("b1", "/tmp/bbb"), ("b2", "/tmp/bbb")] {
        let snap = AgentSnapshot {
            id: id.into(),
            provider: "claude".into(),
            cwd: cwd.into(),
            title: Some(format!("Task {id}")),
            ..Default::default()
        };
        state.agents.insert(snap.id.clone(), AgentEntry::from_snapshot(snap, None));
    }
    state.rebuild_sorted_agents();
    state.sidebar_tree.mark_dirty();
    frames_until_rest(&ctx, &mut state);
    let mut top = |text: &str| tops_until_rest(&ctx, &mut state, text)[0];
    let (first, second) = (top("aaa"), top("bbb"));
    let row = if first < second { "Task b1" } else { "Task a1" };
    let at_rest = top(row);
    let pos = Pos2::new(80.0, first.min(second) + 6.0);
    let click = |state: &mut AppState| {
        run_pass(&ctx, state, vec![egui::Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            let button = egui::PointerButton::Primary;
            let click = egui::Event::PointerButton { pos, button, pressed, modifiers: Modifiers::NONE };
            run_pass(&ctx, state, vec![click]);
        }
        tops_until_rest(&ctx, state, row)
    };
    let closing = click(&mut state);
    assert_glides(&closing);
    assert!(closing[closing.len() - 1] < at_rest - 40.0);
    let opening = click(&mut state);
    assert_glides(&opening);
    assert_eq!(opening[opening.len() - 1], at_rest, "it ends where it began");
    state.config.animate_interface = false;
    assert!(click(&mut state).len() <= 2, "without motion it is there at once");
}

#[test]
fn the_button_and_a_sent_message_lead_to_the_end_of_the_conversation() {
    let (ctx, mut state) = test_ctx_and_state();
    let tl = state.timelines.entry("agent-0".into()).or_insert_with(|| AgentTimeline::new("agent-0"));
    for i in 0..60 {
        let text = format!("Message {i}");
        let item = TimelineItem::UserMessage { text, message_id: None, client_message_id: None, images: Vec::new() };
        tl.push_item(item, "2026-12-27T10:00:00Z", Some(i));
    }
    let shows = |state: &mut AppState, message: &str| {
        for _ in 0..20 {
            run_pass(&ctx, state, Vec::new());
        }
        let (shapes, page) = shapes_and_page(state, &ctx);
        shapes.iter().any(|shape| match &shape.shape {
            egui::Shape::Text(text) => text.galley.text() == message && page.contains(text.pos),
            _ => false,
        })
    };
    assert!(shows(&mut state, "Message 59"));

    let to_start = |state: &mut AppState| {
        run_pass(&ctx, state, key_press(Key::Home));
        assert!(shows(state, "Message 0"), "Home leads to the start");
    };
    to_start(&mut state);
    let (shapes, _) = shapes_and_page(&mut state, &ctx);
    let button = shapes.iter().find_map(|shape| match &shape.shape {
        egui::Shape::Text(text) if text.galley.text() == "Jump to latest" => {
            Some(text.pos + text.galley.size() * 0.5)
        }
        _ => None,
    });
    let pos = button.expect("a button leads to the end");
    run_pass(&ctx, &mut state, vec![egui::Event::PointerMoved(pos)]);
    for pressed in [true, false] {
        let button = egui::PointerButton::Primary;
        let click = egui::Event::PointerButton { pos, button, pressed, modifiers: Modifiers::NONE };
        run_pass(&ctx, &mut state, vec![click]);
    }
    assert!(shows(&mut state, "Message 59"), "the button leads to the end");

    to_start(&mut state);
    state.composer_text = "One more".into();
    state.send_composer_message();
    assert!(shows(&mut state, "One more"), "a message that was sent is in view");
}

#[test]
fn wheel_over_conversation_scrolls_up_and_down_including_during_restore_and_start_phase() {
    let (ctx, mut state) = test_ctx_and_state();
    let tl = state
        .timelines
        .entry("agent-0".into())
        .or_insert_with(|| AgentTimeline::new("agent-0"));
    tl.loaded = true;
    for i in 0..60 {
        tl.push_item(
            TimelineItem::UserMessage {
                text: format!("Message {i}"),
                message_id: None,
                client_message_id: None,
                images: Vec::new(),
            },
            "2026-12-27T10:00:00Z",
            Some(i),
        );
    }
    let target_row_id = tl.rows[30].id;
    for _ in 0..10 {
        run_pass(&ctx, &mut state, Vec::new());
    }

    let text_y = |state: &mut AppState, label: &str| -> Option<f32> {
        let (shapes, _) = shapes_and_page(state, &ctx);
        shapes.iter().find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == label => Some(t.pos.y),
            _ => None,
        })
    };

    let over_conv = Pos2::new(700.0, 300.0);
    run_pass(&ctx, &mut state, vec![egui::Event::PointerMoved(over_conv)]);

    // 1. Very first wheel notch uses platform WHEEL_STEP (120pt on Linux), not egui's 40pt default.
    let y0 = text_y(&mut state, "Message 55").expect("Message 55 visible near middle");
    run_pass(
        &ctx,
        &mut state,
        vec![egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: Vec2::new(0.0, 1.0),
            source: egui::MouseWheelSource::Unknown,
            phase: egui::TouchPhase::Move,
            modifiers: Modifiers::NONE,
        }],
    );
    for _ in 0..20 {
        run_pass(&ctx, &mut state, Vec::new());
    }
    let y1 = text_y(&mut state, "Message 55").expect("Message 55 still laid out");
    assert!(
        (y1 - y0 - fastframe_scroll::WHEEL_STEP).abs() < 2.0,
        "first wheel notch moved {} instead of {}",
        y1 - y0,
        fastframe_scroll::WHEEL_STEP
    );

    // 2. TouchPhase::Start carrying a non-zero Point delta (Wayland) scrolls up and down.
    run_pass(
        &ctx,
        &mut state,
        vec![egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: Vec2::new(0.0, 100.0),
            source: egui::MouseWheelSource::Unknown,
            phase: egui::TouchPhase::Start,
            modifiers: Modifiers::NONE,
        }],
    );
    let y2 = text_y(&mut state, "Message 55").expect("Message 55 laid out after Start up");
    assert!(y2 > y1 + 50.0, "TouchPhase::Start up should scroll: y1={y1} y2={y2}");

    run_pass(
        &ctx,
        &mut state,
        vec![egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: Vec2::new(0.0, -100.0),
            source: egui::MouseWheelSource::Unknown,
            phase: egui::TouchPhase::Start,
            modifiers: Modifiers::NONE,
        }],
    );
    let y3 = text_y(&mut state, "Message 55").expect("Message 55 laid out after Start down");
    assert!(y3 < y2 - 50.0, "TouchPhase::Start down should scroll: y2={y2} y3={y3}");

    // 3. Wheel scrolling during active reading restoration cancels restore instead of snapping back.
    crate::session::remember(
        &crate::state::reading_key("agent-0"),
        crate::state::Reading {
            row: target_row_id,
            top: 100.0,
            rows: 60,
        },
    );
    state.timelines.get_mut("agent-0").unwrap().restoring = Some(crate::state::Restoring::for_test(
        crate::state::Reading {
            row: target_row_id,
            top: 100.0,
            rows: 60,
        },
    ));
    for _ in 0..4 {
        run_pass(&ctx, &mut state, Vec::new());
    }
    assert!(
        state.timelines["agent-0"].restoring.is_some(),
        "restoring should still be active during FOLLOW window"
    );
    let restored_y = text_y(&mut state, "Message 30").expect("Message 30 visible after restore");
    run_pass(
        &ctx,
        &mut state,
        vec![egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: Vec2::new(0.0, -2.0),
            source: egui::MouseWheelSource::Unknown,
            phase: egui::TouchPhase::Move,
            modifiers: Modifiers::NONE,
        }],
    );
    for _ in 0..20 {
        run_pass(&ctx, &mut state, Vec::new());
    }
    assert!(
        state.timelines["agent-0"].restoring.is_none(),
        "wheel over conversation must cancel restoring"
    );
    let scrolled_y = text_y(&mut state, "Message 30").unwrap_or(f32::NEG_INFINITY);
    assert!(
        scrolled_y < restored_y - 2.0 * fastframe_scroll::WHEEL_STEP + 2.0,
        "wheel down during restore should stick: restored_y={restored_y} scrolled_y={scrolled_y}"
    );
}

#[test]
fn image_preview_scrollwheel_zooms_without_scrolling_conversation() {
    let (ctx, mut state) = test_ctx_and_state();
    crate::media::install_fast_image_loaders(&ctx);
    state.config.animate_interface = false;
    let tl = state.timelines.get_mut("agent-0").expect("timeline");
    for i in 0..60 {
        tl.push_item(message(&format!("Message {i}")), "2026-12-27T10:00:00Z", Some(i));
    }
    for _ in 0..24 {
        run_pass(&ctx, &mut state, Vec::new());
    }

    let text_y = |state: &mut AppState, label: &str| -> Option<f32> {
        let (shapes, _) = shapes_and_page(state, &ctx);
        shapes.iter().find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == label => Some(t.pos.y),
            _ => None,
        })
    };

    let (_, page) = shapes_and_page(&mut state, &ctx);
    let over_timeline = page.center();
    let y0 = text_y(&mut state, "Message 55").expect("Message 55 visible at bottom");
    assert!(state.timelines["agent-0"].stick_to_bottom);

    // Open image preview over the active conversation.
    let pixel = egui::ColorImage::new([240, 180], vec![egui::Color32::from_rgb(80, 140, 220); 240 * 180]);
    let img = crate::clipboard::pasted_image_from_color_image(1, &pixel).unwrap();
    let uri = img.uri.clone();
    crate::media::preview_attachments(&ctx, &[img], 0, crate::ui::composer::composer_id());
    for _ in 0..80 {
        run_pass(&ctx, &mut state, vec![egui::Event::PointerMoved(over_timeline)]);
        let ready = matches!(
            ctx.try_load_texture(&uri, Default::default(), egui::load::SizeHint::default()),
            Ok(egui::load::TexturePoll::Ready { .. })
        );
        if ready {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    run_pass(&ctx, &mut state, vec![egui::Event::PointerMoved(over_timeline)]);
    assert!(crate::media::is_lightbox_open(&ctx));
    assert!((crate::media::lightbox_zoom(&ctx).unwrap() - 1.0).abs() < 1e-4);

    // 1. Plain scrollwheel UP over the preview zooms in without scrolling the conversation.
    run_pass(
        &ctx,
        &mut state,
        vec![
            egui::Event::PointerMoved(over_timeline),
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Line,
                delta: Vec2::new(0.0, 2.0),
                source: egui::MouseWheelSource::Wheel,
                phase: egui::TouchPhase::Move,
                modifiers: Modifiers::NONE,
            },
        ],
    );
    for _ in 0..24 {
        run_pass(&ctx, &mut state, Vec::new());
    }
    let zoom_after_up = crate::media::lightbox_zoom(&ctx).expect("lightbox still open");
    assert!(
        zoom_after_up > 1.2,
        "plain scrollwheel up must zoom preview in, got {zoom_after_up}"
    );
    assert!(
        state.timelines["agent-0"].stick_to_bottom,
        "background conversation must not unstick when zooming preview"
    );
    let y_after_up = text_y(&mut state, "Message 55").expect("Message 55 still laid out");
    assert!(
        (y_after_up - y0).abs() < 1.0,
        "background conversation must not scroll on preview wheel up: y0={y0} y_after_up={y_after_up}"
    );

    // 2. Plain scrollwheel DOWN zooms preview out without scrolling the conversation.
    run_pass(
        &ctx,
        &mut state,
        vec![
            egui::Event::PointerMoved(over_timeline),
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Line,
                delta: Vec2::new(0.0, -3.0),
                source: egui::MouseWheelSource::Wheel,
                phase: egui::TouchPhase::Move,
                modifiers: Modifiers::NONE,
            },
        ],
    );
    for _ in 0..24 {
        run_pass(&ctx, &mut state, Vec::new());
    }
    let zoom_after_down = crate::media::lightbox_zoom(&ctx).expect("lightbox still open");
    assert!(
        zoom_after_down < zoom_after_up - 0.2,
        "plain scrollwheel down must zoom preview out: {zoom_after_up} -> {zoom_after_down}"
    );
    let y_after_down = text_y(&mut state, "Message 55").expect("Message 55 still laid out");
    assert!(
        (y_after_down - y0).abs() < 1.0,
        "background conversation must not scroll on preview wheel down: y0={y0} y_after_down={y_after_down}"
    );

    // 3. Ctrl/Cmd + scrollwheel UP zooms preview in without scrolling the conversation.
    run_pass(
        &ctx,
        &mut state,
        vec![
            egui::Event::PointerMoved(over_timeline),
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Line,
                delta: Vec2::new(0.0, 2.0),
                source: egui::MouseWheelSource::Wheel,
                phase: egui::TouchPhase::Move,
                modifiers: Modifiers::COMMAND,
            },
        ],
    );
    for _ in 0..16 {
        run_pass(&ctx, &mut state, Vec::new());
    }
    let zoom_after_cmd = crate::media::lightbox_zoom(&ctx).expect("lightbox still open");
    assert!(
        zoom_after_cmd > zoom_after_down + 0.05,
        "command+wheel up must zoom preview in: {zoom_after_down} -> {zoom_after_cmd}"
    );
    let y_after_cmd = text_y(&mut state, "Message 55").expect("Message 55 still laid out");
    assert!(
        (y_after_cmd - y0).abs() < 1.0,
        "background conversation must not scroll on command+wheel: y0={y0} y_after_cmd={y_after_cmd}"
    );

    // 4. Closing the preview mid-wheel-spring stops residual momentum from scrolling conversation.
    run_pass(
        &ctx,
        &mut state,
        vec![
            egui::Event::PointerMoved(over_timeline),
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Line,
                delta: Vec2::new(0.0, 2.0),
                source: egui::MouseWheelSource::Wheel,
                phase: egui::TouchPhase::Move,
                modifiers: Modifiers::NONE,
            },
        ],
    );
    run_pass(&ctx, &mut state, key_press(Key::Escape));
    assert!(!crate::media::is_lightbox_open(&ctx));
    for _ in 0..24 {
        run_pass(&ctx, &mut state, Vec::new());
    }
    let y_after_close = text_y(&mut state, "Message 55").expect("Message 55 still at bottom");
    assert!(
        (y_after_close - y0).abs() < 1.0,
        "closing preview mid-wheel must not leak momentum to conversation: y0={y0} y_after_close={y_after_close}"
    );

    // 5. Once the preview is closed, scrollwheel scrolls the conversation normally again.
    run_pass(
        &ctx,
        &mut state,
        vec![
            egui::Event::PointerMoved(over_timeline),
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Line,
                delta: Vec2::new(0.0, 2.0),
                source: egui::MouseWheelSource::Wheel,
                phase: egui::TouchPhase::Move,
                modifiers: Modifiers::NONE,
            },
        ],
    );
    for _ in 0..24 {
        run_pass(&ctx, &mut state, Vec::new());
    }
    let y_scrolled = text_y(&mut state, "Message 55").unwrap_or(f32::INFINITY);
    assert!(
        y_scrolled > y0 + 2.0 * fastframe_scroll::WHEEL_STEP - 2.0,
        "conversation should scroll normally after closing preview: y0={y0} y_scrolled={y_scrolled}"
    );
}

fn chat_with_transcript_selection() -> (egui::Context, AppState) {
    let (ctx, mut state) = test_ctx_and_state();
    state.config.animate_interface = false;
    state.focus_composer = true;
    state.composer_text = "Composer draft".into();
    let message = "Transcript selection";
    state
        .timelines
        .entry("agent-0".into())
        .or_insert_with(|| AgentTimeline::new("agent-0"))
        .push_item(
            TimelineItem::AssistantMessage {
                text: message.into(),
                message_id: None,
            },
            "2026-12-27T10:00:00Z",
            Some(1),
        );
    run_pass(&ctx, &mut state, vec![]);
    let (shapes, _) = shapes_and_page(&mut state, &ctx);
    let (start, end) = shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.text() == message => {
                let left = text.pos + Vec2::new(0.5, text.galley.size().y / 2.0);
                let right = left + Vec2::new(text.galley.size().x - 1.0, 0.0);
                Some((
                    shape.transform_after_tessellation * left,
                    shape.transform_after_tessellation * right,
                ))
            }
            _ => None,
        })
        .expect("the assistant message is visible");
    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    run_pass(
        &ctx,
        &mut state,
        vec![egui::Event::PointerMoved(start), button(start, true)],
    );
    run_pass(&ctx, &mut state, vec![egui::Event::PointerMoved(end)]);
    run_pass(&ctx, &mut state, vec![button(end, false)]);
    assert!(crate::markdown::has_active_selection(&ctx));
    (ctx, state)
}

#[test]
fn quote_shortcut_appends_the_transcript_selection_to_the_draft() {
    let (ctx, mut state) = chat_with_transcript_selection();
    run_pass(
        &ctx,
        &mut state,
        super::press_with(Key::X, Modifiers::CTRL | Modifiers::COMMAND | Modifiers::SHIFT),
    );
    assert_eq!(state.composer_text, "Composer draft\n\n> Transcript selection\n\n");
}

fn assert_chat_copy_with_composer_focus(select_draft: bool, expected: &str) {
    let (ctx, mut state) = chat_with_transcript_selection();
    let composer = crate::ui::composer::composer_id();
    ctx.memory_mut(|memory| memory.request_focus(composer));
    if select_draft {
        crate::ui::composer::select_all(&ctx, composer, &state.composer_text);
    }
    assert!(ctx.text_edit_focused());
    assert!(ctx.memory(|memory| memory.has_focus(composer)));

    for modifiers in [
        Modifiers::CTRL | Modifiers::COMMAND,
        Modifiers::MAC_CMD | Modifiers::COMMAND,
    ] {
        let out = ctx.run_ui(raw_input(super::press_with(Key::C, modifiers)), |ui| {
            render_app(ui, &mut state);
        });
        let copies: Vec<_> = out
            .platform_output
            .commands
            .iter()
            .filter_map(|command| match command {
                egui::OutputCommand::CopyText(text) => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(copies, [expected]);
    }
}

#[test]
fn chat_copy_uses_transcript_selection_with_a_focused_composer_caret() {
    assert_chat_copy_with_composer_focus(false, "Transcript selection");
}

#[test]
fn chat_copy_prefers_the_focused_composer_selection() {
    assert_chat_copy_with_composer_focus(true, "Composer draft");
}
