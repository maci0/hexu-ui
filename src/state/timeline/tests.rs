use super::tool_error_text;
use crate::client::{LiveItem, TimelinePage};
use crate::protocol::{AgentMetric, TimelineItem, ToolCallDetail};
use crate::state::test_support::{at, item, page, said, texts};
use crate::state::{AgentTimeline, TimelineRow, TimelineRowKind, open_key, tool_label};
use serde_json::json;
use std::collections::HashSet;
use crate::time::Instant;

#[test]
fn tool_errors_read_as_text() {
    let text = |error: serde_json::Value| tool_error_text(&error);
    assert_eq!(text(serde_json::json!("Denied")), "Denied");
    assert_eq!(text(serde_json::json!({"content": "Denied"})), "Denied");
    assert_eq!(text(serde_json::json!({"exit_code": 1, "output": "2 failed"})), "2 failed");
    assert_eq!(text(serde_json::json!({"exit_code": -1, "output": ""})), "Exit code -1");
    assert_eq!(text(serde_json::json!({"code": 7})), "{\n  \"code\": 7\n}");
}

fn timeline(items: &[serde_json::Value]) -> AgentTimeline {
    let mut tl = AgentTimeline::new("agent");
    for value in items {
        tl.push_item(item(value.clone()), "2026-12-01T10:00:00Z", None);
    }
    tl
}

#[test]
fn live_step_duration_requires_a_terminal_tool_status() {
    let call = |status: &str| item(json!({
        "type": "tool_call", "callId": "c", "name": "Bash", "status": status,
    }));
    let mut timeline = AgentTimeline::new("agent");
    timeline.push_item(call("running"), "2026-12-01T10:00:00Z", None);

    for (status, expected) in [
        ("completed", Some(1500)),
        ("failed", Some(1500)),
        ("canceled", Some(1500)),
        ("pending", None),
        ("running", None),
        ("in_progress", None),
        ("cancelled", None),
        ("COMPLETED", None),
        ("", None),
    ] {
        let live = LiveItem::new(call(status), "2026-12-01T10:00:01.500Z".into(), None);
        assert_eq!(timeline.live_step_duration(&live), expected, "status={status:?}");
    }
}

#[test]
fn prepared_rows_share_their_timestamp_with_tool_updates() {
    let start = "1969-12-31T23:59:58.123456Z";
    let finish = "1970-01-01T00:00:01.456789Z";
    let mut history = page(1, 10, false);
    for entry in &mut history.entries {
        start.clone_into(&mut entry.timestamp);
    }
    let prepared = AgentTimeline::build_prepared("a", history);
    assert_eq!(prepared.timestamp_parses, 1);
    let mut tl = AgentTimeline::new("a");
    assert!(tl.apply_cached("a", prepared));
    let call = |status: &str| item(json!({
        "type": "tool_call", "callId": "c", "name": "Bash", "status": status,
    }));
    tl.push_item(call("running"), start, None);
    assert_eq!(tl.timestamp_parses, 0);
    tl.push_item(call("completed"), finish, None);
    assert_eq!(tl.timestamp_parses, 1);
    let row = tl.rows.last().unwrap();
    let TimelineRowKind::ToolCall { timing, .. } = &row.kind else { panic!("expected tool") };
    assert_eq!(row.time, crate::display::clock_time(start));
    assert_eq!(row.ts_secs, Some(-1));
    assert_eq!(timing.start_ms, Some(-1876));
    assert_eq!(timing.finish_ms, Some(1456));
    assert_eq!(tl.last_activity_secs, Some(1));
}

#[test]
fn assistant_chunks_reuse_the_clock_and_keep_the_last_valid_time() {
    let mut tl = AgentTimeline::new("a");
    let chunk = || TimelineItem::AssistantMessage { text: "x".into(), message_id: None };
    let stamp = "1970-01-01T00:00:02Z";
    tl.push_item(chunk(), stamp, None);
    let clock = tl.rows[0].time.as_ptr();
    for _ in 0..20 {
        tl.push_item(chunk(), stamp, None);
        assert_eq!(tl.rows[0].time.as_ptr(), clock);
    }
    assert_eq!(tl.timestamp_parses, 1);
    for stamp in ["invalid", "invalid", ""] {
        tl.push_item(chunk(), stamp, None);
    }
    assert_eq!(tl.rows.len(), 1);
    assert_eq!(tl.rows[0].time, crate::display::clock_time(stamp));
    assert_eq!(tl.rows[0].ts_secs, Some(2));
    tl.push_row("", TimelineRowKind::Error { message: "error".into() }, None);
    assert!(tl.rows[1].time.is_empty());
    assert_eq!(tl.rows[1].ts_secs, None);
    assert_eq!(tl.last_activity_secs, Some(2));
}

#[test]
fn a_plan_is_named_after_its_heading_and_what_became_of_it() {
    let mut timeline = AgentTimeline::new("agent");
    let mut push = |status: &str, metadata: serde_json::Value| {
        let item = json!({
            "type": "tool_call", "callId": "p", "name": "ExitPlanMode", "status": status,
            "detail": { "type": "plan", "text": "# Move the `orders`\n\nIn batches." }, "metadata": metadata,
        });
        timeline.push_item(serde_json::from_value(item).unwrap(), "", None);
        let [TimelineRow { kind: TimelineRowKind::ToolCall { name, summary, .. }, .. }] = &timeline.rows[..] else {
            panic!("one row for one call");
        };
        (name.clone(), summary.clone())
    };
    let named = |name: &str| (name.to_owned(), "Move the orders".to_owned());
    assert_eq!(push("running", json!({})), named("Plan"));
    assert_eq!(push("completed", json!({ "approved": false })), named("Rejected plan"));
    assert_eq!(push("completed", json!({ "approved": true })), named("Approved plan"));
    assert_eq!(push("canceled", json!(null)), named("Canceled plan"));
}

#[test]
fn tool_labels_name_the_action() {
    let detail = |kind: &str| ToolCallDetail {
        kind: kind.to_owned(),
        ..Default::default()
    };
    assert_eq!(tool_label("Bash", Some(&detail("shell"))), "Shell");
    assert_eq!(tool_label("Task", Some(&detail("sub_agent"))), "Task");
    assert_eq!(tool_label("list_open_files", None), "List open files");
    assert_eq!(tool_label("ToolSearch", None), "Tool search");
    assert_eq!(tool_label("ExitPlanMode", None), "Exit plan mode");
    assert_eq!(tool_label("ReadPDF", None), "Read PDF");
    assert_eq!(tool_label("mcp__paseo__list_agents", None), "List agents");
    assert_eq!(tool_label("paseo.get_agent_status", None), "Check agent");
    assert_eq!(tool_label("paseo.create_agent", None), "Create agent");
    assert_eq!(tool_label("Agent", None), "Sub-agent");
    assert_eq!(tool_label("spawn_agent", None), "Sub-agent");
    assert_eq!(tool_label("invoke_subagent", None), "Sub-agent");
    assert_eq!(tool_label("subagent", None), "Sub-agent");
    assert_eq!(tool_label("send_input", None), "Message sub-agent");
    assert_eq!(tool_label("wait_agent", None), "Wait for sub-agent");
    assert_eq!(tool_label("close_agent", None), "Close sub-agent");
    assert_eq!(tool_label("run_workflow", None), "Workflow");
    assert_eq!(tool_label("mcp__plugin_docs_docs__find", None), "docs.find");
    assert_eq!(tool_label("mcp__plugin_a_docs__find", None), "a_docs.find");
    assert_eq!(tool_label("mail.inbox.read", None), "mail.inbox.read");
    assert_eq!(tool_label("", None), "");
}

#[test]
fn a_tool_call_update_changes_its_row() {
    let tl = timeline(&[
        json!({"type": "tool_call", "callId": "c", "name": "Edit", "status": "running"}),
        json!({"type": "tool_call", "callId": "c", "name": "Edit", "status": "completed",
            "detail": {"type": "edit", "filePath": "a.rs", "unifiedDiff": "--- a\n+++ b\n@@ -1 +1,2 @@\n-x\n+y\n+z"}}),
    ]);
    let [TimelineRow { kind, .. }] = tl.rows.as_slice() else {
        panic!("expected one row");
    };
    assert!(matches!(
        kind,
        TimelineRowKind::ToolCall { status, summary, diff_stats: (2, 1), .. }
            if status == "completed" && summary == "a.rs"
    ));
}

#[test]
fn tool_details_live_outside_the_row_and_reuse_their_allocation() {
    assert!(size_of::<TimelineRow>() <= 320);
    let mut tl = AgentTimeline::new("a");
    let mut update = |output: &str| {
        tl.push_item(item(json!({
            "type": "tool_call", "callId": "shell", "name": "Bash", "status": "running",
            "detail": { "type": "shell", "output": output }
        })), "", None);
        let TimelineRowKind::ToolCall { detail: Some(detail), .. } = &tl.rows[0].kind else {
            panic!("missing shell details");
        };
        assert_eq!(detail.output.as_deref(), Some(output));
        std::ptr::from_ref(detail.as_ref())
    };
    assert_eq!(update("first"), update("second"));
}

#[test]
fn live_text_waits_for_history_without_a_copy_and_replays_once() {
    let mut tl = AgentTimeline::new("a");
    tl.fetching = true;
    let live = said(3, "reply");
    let text_ptr = |live: &LiveItem| match &live.item {
        TimelineItem::AssistantMessage { text, .. } => text.as_ptr(),
        _ => panic!("expected reply"),
    };
    let ptr = text_ptr(&live);
    tl.push_live(live);
    assert_eq!(text_ptr(&tl.meanwhile[0]), ptr);
    assert!(tl.apply_cached("a", AgentTimeline::build_prepared("a", page(1, 2, false))));
    assert_eq!(texts(&tl), ["1", "2", "reply"]);
    assert_eq!(text_ptr(&tl.meanwhile[0]), ptr);
    tl.load("a", page(1, 2, false));
    assert_eq!(texts(&tl), ["1", "2", "reply"]);
    assert!(tl.meanwhile.is_empty());
}

#[test]
fn status_updates_keep_output_and_running_order() {
    let mut tl = AgentTimeline::new("agent");
    for id in ["a", "b", "c"] {
        tl.push_item(item(json!({
            "type": "tool_call", "name": "Bash", "callId": id, "status": "running",
            "detail": {"type": "shell", "output": id}
        })), "", None);
    }
    for status in ["in_progress", "completed", "completed", "pending", "running"] {
        tl.push_item(item(json!({"type": "tool_call", "callId": "b", "status": status})), "", None);
        let expected: &[usize] = if status == "completed" { &[0, 2] } else { &[0, 1, 2] };
        assert_eq!(tl.running_tool_rows, expected);
        assert!(matches!(&tl.rows[1].kind, TimelineRowKind::ToolCall { detail: Some(d), .. }
            if d.output.as_deref() == Some("b")));
    }
}

#[test]
fn a_sub_agent_update_refreshes_its_label_and_keeps_its_description() {
    let tl = timeline(&[
        json!({
            "type": "tool_call", "callId": "sub-1", "name": "Sub-agent", "status": "running",
            "detail": { "type": "sub_agent", "subAgentType": "Sub-agent", "description": "Audit tax binaries" }
        }),
        json!({
            "type": "tool_call", "callId": "sub-1", "name": "Sub-agent", "status": "completed",
            "detail": { "type": "sub_agent", "subAgentType": "Explorer" }
        }),
    ]);
    let [TimelineRow { kind: TimelineRowKind::ToolCall { name, status, summary, detail, .. }, .. }] =
        tl.rows.as_slice()
    else {
        panic!("expected one row");
    };
    assert_eq!(name, "Explorer");
    assert_eq!(status, "completed");
    assert_eq!(summary, "Audit tax binaries");
    assert_eq!(
        detail.as_ref().and_then(|d| d.description.as_deref()),
        Some("Audit tax binaries")
    );
}

#[test]
fn rows_get_the_same_ids_when_the_history_loads_again() {
    let history = [
        json!({"type": "user_message", "text": "go on"}),
        json!({"type": "assistant_message", "text": "ok"}),
        json!({"type": "user_message", "text": "go on"}),
        json!({"type": "reasoning", "text": "hm"}),
        json!({"type": "tool_call", "callId": "c", "name": "Bash", "status": "completed"}),
        json!({"type": "assistant_message", "text": "done"}),
    ];
    let ids = |items| {
        let tl = timeline(items);
        tl.rows.iter().map(|row| row.id).collect::<Vec<_>>()
    };
    let all = ids(&history);
    assert_eq!(all, ids(&history));
    assert_eq!(all.iter().collect::<HashSet<_>>().len(), history.len());
    // A shorter history agrees from the first tool call on.
    assert_eq!(ids(&history[3..])[1..], all[4..]);
}

#[test]
fn an_open_tool_call_is_open_after_a_reload() {
    let call = [json!({"type": "tool_call", "callId": "c", "name": "Bash", "status": "completed"})];
    let is_open = |tl: &AgentTimeline| {
        matches!(tl.rows[0].kind, TimelineRowKind::ToolCall { expanded, .. } if expanded)
    };
    let tl = timeline(&call);
    assert!(!is_open(&tl));
    crate::session::remember_flag(&open_key(tl.rows[0].id), true);
    assert!(is_open(&timeline(&call)));
}

#[test]
fn history_keeps_metrics_on_their_own_turn() {
    let entries = serde_json::from_value(json!([
        { "seqStart": 1, "turnId": "one", "item": { "type": "assistant_message", "text": "first" },
          "turnMetrics": [{ "label": "Model", "value": "A" }] },
        { "seqStart": 2, "turnId": "two", "item": { "type": "assistant_message", "text": "second" },
          "turnMetrics": [{ "label": "Model", "value": "B" }] }
    ])).unwrap();
    let mut timeline = AgentTimeline::new("agent");
    timeline.load("agent", TimelinePage { entries, ..Default::default() });
    assert_eq!(timeline.rows.len(), 2);
    assert_eq!(timeline.rows[0].turn_metrics[0].value, "A");
    assert_eq!(timeline.rows[1].turn_metrics[0].value, "B");
}

#[test]
fn live_completion_marks_the_last_reply_in_its_turn() {
    let mut timeline = AgentTimeline::new("agent");
    timeline.loaded = true;
    let mut reply = said(1, "done");
    reply.turn_id = Some("one".into());
    timeline.push_live(reply);
    let finish = |id: &str| LiveItem {
        item: TimelineItem::Other,
        timestamp: String::new(),
        at: None,
        turn_id: Some(id.into()),
        turn_metrics: vec![AgentMetric { label: "Elapsed".into(), value: "1s".into(), tone: None }],
    };
    timeline.push_row(
        "2026-12-01T10:00:01Z",
        TimelineRowKind::User { text: "next".into(), images: Vec::new(), sent: Some("m1".into()) },
        None,
    );
    timeline.push_live(finish("old"));
    assert!(timeline.rows[0].turn_metrics.is_empty());
    timeline.push_live(finish("one"));
    assert_eq!(timeline.rows[0].turn_metrics[0].value, "1s");

    timeline.push_live(said(2, "next reply"));
    timeline.push_live(LiveItem::new(
        item(json!({"type": "user_message", "text": "next"})),
        String::new(),
        Some(at(3)),
    ));
    assert_eq!(texts(&timeline), ["done", "next reply", "next"]);
}

#[test]
fn a_sent_message_is_shown_once_and_where_the_agent_got_it() {
    let live = |item: serde_json::Value, seq: u64| LiveItem::new(
        serde_json::from_value(item).expect("item"),
        "2026-12-01T10:00:00Z".into(),
        Some(at(seq)),
    );
    let says = |text: &str, seq| live(json!({"type": "assistant_message", "text": text}), seq);
    let echo = |text: &str, id: &str, seq| {
        live(json!({"type": "user_message", "text": text, "clientMessageId": id}), seq)
    };
    let send = |tl: &mut AgentTimeline, text: &str, id: &str| {
        let kind = TimelineRowKind::User { text: text.into(), images: Vec::new(), sent: Some(id.into()) };
        tl.push_row("2026-12-01T10:00:00Z", kind, None);
    };

    // Sent while the history was on its way, which does not have it.
    let mut tl = AgentTimeline::new("agent");
    tl.fetching = true;
    send(&mut tl, "2", "m1");
    tl.load("agent", page(3, 4, false));
    assert_eq!(texts(&tl), ["3", "4", "2"]);
    tl.push_live(echo("2", "m1", 5));
    assert_eq!(texts(&tl), ["3", "4", "2"]);

    // Sent while the agent wrote, which had more to say before it got the message.
    tl.push_live(says("zero-`node_", 6));
    send(&mut tl, "FIX THIS", "m2");
    let rest = says("modules` bundle", 7);
    assert_eq!(tl.first_changed_by(&rest), Some(3));
    tl.push_live(rest);
    assert_eq!(texts(&tl), ["3", "4", "2", "zero-`node_modules` bundle", "FIX THIS"]);
    tl.push_live(live(json!({"type": "user_message", "text": "FIX THIS", "messageId": "m2"}), 8));
    assert_eq!(tl.unconfirmed_sent, 0);
    assert_eq!(texts(&tl), ["3", "4", "2", "zero-`node_modules` bundle", "FIX THIS"]);
    tl.push_live(says("Stopped.", 9));
    assert_eq!(texts(&tl), ["3", "4", "2", "zero-`node_modules` bundle", "FIX THIS", "Stopped."]);

    // Another message starts on its own, wherever the one from here ends up.
    let part = |text: &str, id: &str, seq| {
        live(json!({"type": "assistant_message", "text": text, "messageId": id}), seq)
    };
    let mut two = AgentTimeline::new("agent");
    two.loaded = true;
    two.push_live(part("Do", "a1", 1));
    two.push_live(part("ne.", "a1", 2));
    send(&mut two, "next", "m4");
    two.push_live(part("Wait.", "a2", 3));
    two.push_live(echo("next", "m4", 4));
    two.push_live(part("Now.", "a3", 5));
    two.push_live(part("Really.", "a4", 6));
    assert_eq!(texts(&two), ["Done.", "Wait.", "next", "Now.", "Really."]);

    // One from another app is not taken for the one from here.
    send(&mut tl, "go on", "m3");
    tl.push_live(part("Hm.", "a5", 10));
    tl.push_live(echo("go on", "other", 11));
    assert_eq!(texts(&tl)[6..], ["go on", "Hm.", "go on"]);
}

#[test]
fn what_the_agent_writes_is_shown_once() {
    let mut tl = AgentTimeline::new("agent");
    tl.fetching = true;
    // Both arrive before the history, which has only the first of them.
    tl.push_live(said(3, "a"));
    tl.push_live(said(4, "b"));
    assert!(tl.rows.is_empty());
    tl.load("agent", page(1, 3, false));
    tl.push_live(said(4, "b"));
    tl.push_live(said(5, "c"));
    tl.push_live(said(5, "c"));
    assert_eq!(texts(&tl), ["1", "2", "3", "bc"]);
}

#[test]
fn older_entries_go_above_and_keep_the_ids_below() {
    let mut tl = AgentTimeline::new("agent");
    tl.load("agent", page(5, 6, false));
    let ids: Vec<_> = tl.rows.iter().map(|row| row.id).collect();
    tl.rows[0].last_height = 40.0;
    // A page nobody waits for belongs to rows that are gone.
    tl.load("agent", page(3, 4, true));
    assert_eq!(texts(&tl), ["5", "6"]);
    tl.fetching_older = true;
    tl.load("agent", page(3, 4, true));
    assert_eq!(texts(&tl), ["3", "4", "5", "6"]);
    assert_eq!(tl.older, Some(at(3)));
    assert_eq!(tl.rows[2..].iter().map(|row| row.id).collect::<Vec<_>>(), ids);
    // Loading it all again changes neither ids nor heights.
    tl.load("agent", page(1, 7, false));
    assert_eq!((tl.rows[4].id, tl.rows[4].last_height), (ids[0], 40.0));
    assert_eq!(tl.older, None);
}

#[test]
fn repeated_todo_and_compaction_updates_share_a_row() {
    let tl = timeline(&[
        json!({"type": "todo", "items": [{"text": "a"}]}),
        json!({"type": "todo", "items": [{"text": "a", "completed": true}, {"text": "b"}]}),
        json!({"type": "compaction", "status": "loading"}),
        json!({"type": "compaction", "status": "completed"}),
    ]);
    assert!(matches!(
        tl.rows.iter().map(|r| &r.kind).collect::<Vec<_>>().as_slice(),
        [
            TimelineRowKind::Todo { items },
            TimelineRowKind::Compaction { status, .. },
        ] if items.len() == 2 && status == "completed"
    ));
}

#[test]
fn prepared_cached_timeline_installs_cleanly_and_noop_reconciles() {
    let mut tl = AgentTimeline::new("agent-c");
    tl.fetching = true;
    tl.fetching_since = Some(Instant::now());
    // Simulate an unconfirmed optimistic user message sent before cache hit arrives.
    tl.push_row(
        "2026-12-28T10:00:05Z",
        TimelineRowKind::User {
            text: "pending".into(),
            images: Vec::new(),
            sent: Some("c1".into()),
        },
        None,
    );

    let initial = page(1, 3, false);
    let prepared = AgentTimeline::build_prepared("agent-c", initial.clone());
    assert!(tl.apply_cached("agent-c", prepared));
    assert!(tl.loaded);
    assert!(tl.fetching, "cache hit must keep in-flight daemon fetch active");
    assert_eq!(texts(&tl), ["1", "2", "3", "pending"]);

    // A second stale cache hit must not overwrite already-loaded data.
    let stale = AgentTimeline::build_prepared("agent-c", page(1, 1, false));
    assert!(!tl.apply_cached("agent-c", stale));
    assert_eq!(texts(&tl), ["1", "2", "3", "pending"]);

    // Reconciling with an identical daemon page after sent rows are cleared preserves heights
    // via the zero-churn no-op path.
    let mut tl2 = AgentTimeline::new("agent-d");
    let prepared2 = AgentTimeline::build_prepared("agent-d", initial.clone());
    assert!(tl2.apply_cached("agent-d", prepared2));
    tl2.rows[0].last_height = 123.5;
    tl2.fetching = true;
    tl2.load("agent-d", initial);
    assert!(!tl2.fetching);
    assert_eq!(tl2.rows[0].last_height, 123.5);
    assert_eq!(texts(&tl2), ["1", "2", "3"]);
}

#[test]
fn mid_token_agent_message_does_not_split_streamed_assistant_table() {
    let mut tl = AgentTimeline::new("a");
    tl.loaded = true;
    let part1 = "| `/home/maci/Projects/ad5m-decomp` | `e19eca64` | resume `AppClient::getUserInfo` (`0x001";
    let part2 = "bbebc`) |\n| `/home/maci/Desktop/holiday-archive` | `fb0d55cb` | done |";

    let chunk1 = LiveItem {
        item: TimelineItem::AssistantMessage {
            text: part1.into(),
            message_id: Some("msg-1".into()),
        },
        timestamp: "2026-12-29T10:00:01Z".into(),
        at: None,
        turn_id: Some("turn-1".into()),
        turn_metrics: Vec::new(),
    };
    tl.push_live(chunk1);

    let agent_msg = LiveItem {
        item: TimelineItem::ToolCall {
            call_id: "paseo-agent-message:steer-1".into(),
            name: "agent_message".into(),
            mcp: None,
            status: "completed".into(),
            error: None,
            detail: None,
            metadata: None,
        },
        timestamp: "2026-12-29T10:00:02Z".into(),
        at: None,
        turn_id: Some("turn-1".into()),
        turn_metrics: Vec::new(),
    };
    tl.push_live(agent_msg);

    let chunk2 = LiveItem {
        item: TimelineItem::AssistantMessage {
            text: part2.into(),
            message_id: Some("msg-1".into()),
        },
        timestamp: "2026-12-29T10:00:03Z".into(),
        at: None,
        turn_id: Some("turn-1".into()),
        turn_metrics: Vec::new(),
    };
    // Retained row cache must be invalidated from the merged assistant row (index 0).
    assert_eq!(tl.first_changed_by(&chunk2), Some(0));
    tl.push_live(chunk2);

    assert_eq!(tl.rows.len(), 2);
    match &tl.rows[0].kind {
        TimelineRowKind::Assistant { md, message_id } => {
            assert_eq!(message_id.as_deref(), Some("msg-1"));
            assert_eq!(md.source, format!("{part1}{part2}"));
        }
        other => panic!("expected unbroken assistant row at 0, got {other:?}"),
    }
    assert!(matches!(
        &tl.rows[1].kind,
        TimelineRowKind::ToolCall { call_id, .. } if call_id == "paseo-agent-message:steer-1"
    ));

    // A distinct assistant reply after the agent message stays a separate row.
    let reply2 = LiveItem {
        item: TimelineItem::AssistantMessage {
            text: "Second reply".into(),
            message_id: Some("msg-2".into()),
        },
        timestamp: "2026-12-29T10:00:04Z".into(),
        at: None,
        turn_id: Some("turn-1".into()),
        turn_metrics: Vec::new(),
    };
    tl.push_live(reply2);
    assert_eq!(tl.rows.len(), 3);

    // A regular model tool call is never crossed even with the same message ID.
    let model_tool = LiveItem {
        item: TimelineItem::ToolCall {
            call_id: "call-1".into(),
            name: "bash".into(),
            mcp: None,
            status: "completed".into(),
            error: None,
            detail: None,
            metadata: None,
        },
        timestamp: "2026-12-29T10:00:05Z".into(),
        at: None,
        turn_id: Some("turn-1".into()),
        turn_metrics: Vec::new(),
    };
    tl.push_live(model_tool);
    let after_tool = LiveItem {
        item: TimelineItem::AssistantMessage {
            text: "After tool".into(),
            message_id: Some("msg-2".into()),
        },
        timestamp: "2026-12-29T10:00:06Z".into(),
        at: None,
        turn_id: Some("turn-1".into()),
        turn_metrics: Vec::new(),
    };
    tl.push_live(after_tool);
    assert_eq!(tl.rows.len(), 5);
}
