use super::activity::tool_counts;
use super::details::detail_repeats;
use super::headers::{expandable, expandable_with_hover, expandable_with_menu, static_row_header};
use super::scroll::scrolling_body;
use super::{
    CARD_PAD, LinkedSubagent, RowContext, RowHeader, TimelineAction, format_running_tool_badge,
    has_known_detail, linked_subagent_description, linked_subagents, show_known_detail, show_linked_subagents,
    show_rule, tool_row_icon, tool_target,
};
use crate::display::{SUMMARY_LENGTH, plural, single_line_summary};
use crate::icons::Icon;
use crate::markdown::{CachedMarkdown, MdStyle};
use crate::pane;
use crate::protocol::ToolCallDetail;
use crate::session::{recall, remember, remember_flag};
use crate::state::{TimelineRow, TimelineRowKind, is_shell_tool_call, is_tool_running_status, open_key};
use crate::ui::timeline_tasks::tool_copy_text;
use egui::{Margin, Ui};
use std::borrow::Cow;

pub(super) fn show_tool_group(ui: &mut Ui, group: &mut [TimelineRow], ctx: &RowContext<'_>) {
    let key = format!("group/{:016x}", group[0].id);
    let open = recall(&key).unwrap_or(false);
    let (mut running, mut failed, mut unfinished) = (0, 0, 0);
    for row in &*group {
        if let TimelineRowKind::ToolCall { status, error, .. } = &row.kind {
            if is_tool_running_status(status) {
                if ctx.live {
                    running += 1;
                } else {
                    unfinished += 1;
                }
            }
            failed += usize::from(
                status == "failed" || error.as_deref().is_some_and(|s| !s.trim().is_empty()),
            );
        }
    }
    let label = plural(group.len(), "tool call");
    let header = RowHeader {
        icon: Icon::Wrench,
        label: &label,
        note: &tool_counts(running, failed, unfinished),
        summary: "",
        is_path: false,
        diff_stats: (0, 0),
        running: running > 0,
        running_badge: None,
        failed: false,
        interrupted: false,
    };
    let clicked = expandable(ui, ctx, &header, open, |ui| {
        egui::Frame::new()
            .inner_margin(Margin::symmetric(CARD_PAD as i8, 6))
            .show(ui, |ui| {
                for (i, row) in group.iter_mut().enumerate() {
                    if i > 0 {
                        ui.add_space(ctx.opts.tool_gap);
                    }
                    show_tool_call(ui, row, ctx);
                }
            });
    });
    if clicked {
        remember_flag(&key, !open);
    }
}

pub(super) fn show_reasoning(
    ui: &mut Ui,
    row_id: u64,
    md: &mut CachedMarkdown,
    expanded: &mut bool,
    ctx: &RowContext<'_>,
) {
    let header = RowHeader {
        icon: Icon::Brain,
        label: "Thinking",
        note: "",
        summary: "",
        is_path: false,
        diff_stats: (0, 0),
        running: false,
        running_badge: None,
        failed: false,
        interrupted: false,
    };
    let open = *expanded ^ ctx.opts.auto_expand_reasoning;
    let clicked = if open {
        let source_copy = md.source.clone();
        expandable_with_menu(ui, ctx, &header, true, row_id, &source_copy, |ui| {
            scrolling_body(ui, &format!("thinking/{row_id:016x}"), |ui| {
                let style = MdStyle {
                    font_size: (ctx.opts.content_font_size - 1.0).max(10.0),
                    code_font_size: ctx.opts.code_font_size,
                    muted: true,
                };
                egui::Frame::new()
                    .inner_margin(Margin::symmetric(12, 10))
                    .show(ui, |ui| {
                        md.render_with_images(ui, &ctx.p.on_card(), style, ctx.cwd, None, Some(ctx.images()))
                    });
            });
        })
    } else {
        expandable_with_menu(ui, ctx, &header, false, row_id, &md.source, |_| {})
    };
    if clicked {
        *expanded = !*expanded;
        remember_flag(&open_key(row_id), *expanded);
    }
}

pub(super) fn show_tool_call(ui: &mut Ui, row: &mut TimelineRow, ctx: &RowContext<'_>) {
    let TimelineRowKind::ToolCall {
        call_id,
        name,
        status,
        summary,
        detail,
        error,
        timing,
        diff_stats,
        expanded,
    } = &mut row.kind
    else {
        return;
    };
    let detail = detail.as_deref();
    let kind = detail.map_or("", |d| d.kind.as_str());
    let is_path = matches!(kind, "read" | "edit" | "write");
    let failed = status == "failed" || error.as_deref().is_some_and(|s| !s.trim().is_empty());
    let linked = linked_subagents(ctx.provider_subagents, call_id, name, detail);
    let single_desc = match linked.as_slice() {
        [LinkedSubagent::Descriptor(desc)] => Some(*desc),
        _ => None,
    };
    let extra_description = linked_subagent_description(&linked, detail);
    let has_detail =
        has_known_detail(detail, error.as_deref()) || extra_description.is_some();
    let can_open = !linked.is_empty() || has_detail;
    let effective_open = if !can_open {
        false
    } else if failed && ctx.opts.open_failed_calls && recall::<bool>(&open_key(row.id)).is_none() {
        true
    } else {
        *expanded
    };
    let is_internal_subagent = kind == "sub_agent"
        || crate::subagents::classify_internal_subagent_call(name, detail).is_some();
    let effective_label = if is_internal_subagent
        && crate::subagents::is_generic_subagent_label(name)
        && let Some(title) = single_desc
            .and_then(|d| d.title.as_deref())
            .map(str::trim)
            .filter(|t| !t.is_empty() && !crate::subagents::is_generic_subagent_label(t))
    {
        title
    } else {
        name.as_str()
    };
    let repeats = |d: &ToolCallDetail| d.plan().is_some() || detail_repeats(d, summary);
    let repeated = effective_open
        && (detail.is_some_and(repeats)
            || (summary.is_empty() && extra_description.is_some()));
    let (summary_text, note) = match kind {
        _ if repeated => (Cow::Borrowed(""), Cow::Borrowed("")),
        "plain_text" | "unknown" | "sub_agent" | "plan" => {
            if !summary.is_empty() {
                let title = ctx.title_of(summary);
                (Cow::Borrowed(""), title.unwrap_or(Cow::Borrowed(summary.as_str())))
            } else if let Some(desc) = extra_description {
                (Cow::Borrowed(""), Cow::Owned(single_line_summary(desc, SUMMARY_LENGTH)))
            } else if linked.len() > 1 {
                (Cow::Borrowed(""), Cow::Owned(plural(linked.len(), "subagent")))
            } else {
                (Cow::Borrowed(""), Cow::Borrowed(""))
            }
        }
        _ => (tool_target(summary, detail, ctx.cwd).0, Cow::Borrowed("")),
    };
    let icon = tool_row_icon(effective_label, detail, ctx.opts.tool_icons);
    let is_running = ctx.live && !failed && is_tool_running_status(status);
    let interrupted = !ctx.live && !failed && is_tool_running_status(status);
    let running_badge = if is_running && is_shell_tool_call(name, detail) {
        pane::changes_in(1);
        let wait = crate::core_services::activity_presentation().project_wait(
            hexu_activity_api::WaitTimingInput {
                now_secs: ctx.now_secs,
                start_ms: timing.start_ms,
                row_ts_secs: row.ts_secs,
                last_update_ms: timing.last_update_ms,
                live: ctx.live,
            },
        );
        Some((format_running_tool_badge(wait.elapsed_secs), wait.warn_quiet))
    } else {
        None
    };
    let header = RowHeader {
        icon,
        label: effective_label,
        note: &note,
        summary: &summary_text,
        is_path,
        diff_stats: *diff_stats,
        running: is_running,
        running_badge,
        failed,
        interrupted,
    };
    if !can_open {
        static_row_header(ui, ctx, &header);
        return;
    }
    let row_id = row.id;
    let mut copy_payload = tool_copy_text(detail, error.as_deref());
    if copy_payload.is_empty()
        && let Some(desc) = extra_description
    {
        copy_payload = desc;
    }
    let clicked = expandable_with_hover(
        ui,
        ctx,
        &header,
        effective_open,
        row_id,
        copy_payload,
        |ui, resp| {
            if let Some(detail) = detail.filter(|detail| super::details::has_diff(detail))
                && let Some(revision) = crate::diff_highlight::detail_prefetch_key(
                    detail,
                    super::details::MAX_DETAIL_LINES,
                )
            {
                let key = resp.id.with((ctx.agent_id, row_id, revision));
                crate::prefetch::on_hover(ui, key, resp.rect, || {
                    crate::diff_highlight::prefetch_detail_diff(detail, revision)
                });
            }
        },
        |ui| {
            let style = ctx.detail_style();
            if !linked.is_empty() {
                if let Some(child_id) =
                    show_linked_subagents(ui, ctx.p, ctx.anim_time, &linked, header.label)
                {
                    *ctx.action.borrow_mut() = Some(TimelineAction::OpenProviderSubagent(child_id));
                }
                if has_detail {
                    show_rule(ui, style);
                }
            }
            if has_detail {
                scrolling_body(ui, &format!("tool/{:016x}", row_id), |ui| {
                    show_known_detail(
                        ui,
                        detail,
                        error.as_deref(),
                        extra_description,
                        style,
                    );
                });
            }
        },
    );
    if clicked {
        *expanded = !effective_open;
        if !effective_open && detail.is_some_and(super::details::has_diff) {
            ui.ctx().request_discard("opening the tool diff");
        }
        // Without a choice a failed call opens by itself.
        if failed {
            remember(&open_key(row_id), *expanded);
        } else {
            remember_flag(&open_key(row_id), *expanded);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{Anchor, TimelineOpts};
    use crate::config::{AgentStepsLevel, ChatDisplay, ContentWidthPreset};
    use crate::protocol::ProviderSubagentDescriptor;
    use crate::theme::Palette;
    use crate::ui::widgets::Tone;
    use egui::{Color32, Pos2, Rect, Shape, Vec2};
    use std::cell::{Cell, RefCell};
    use std::collections::HashMap;

    #[test]
    fn sub_agent_row_shows_linked_subagent_and_never_expands_no_details() {
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(500.0, 300.0));
        let p = Palette::for_theme(crate::theme::ThemeKind::Light);
        let agents = HashMap::new();
        let opts = TimelineOpts {
            content_width: ContentWidthPreset::Default,
            user_bubble_percent: 60,
            content_font_size: 14.0,
            code_font_size: 12.0,
            auto_expand_reasoning: false,
            display: ChatDisplay::default(),
            message_gap: 12.0,
            tool_gap: 4.0,
            agent_steps: None,
            tool_icons: true,
            open_failed_calls: true,
            block_details_panel: false,
            rich_turn_footer: false,
            quote_actions: false,
        };

        let run = |row: &mut TimelineRow, subagents: &[ProviderSubagentDescriptor]| -> Vec<String> {
            let toggled = Cell::new(false);
            let wanted_top = Cell::new(None);
            let first = Cell::new(None);
            let action = RefCell::new(None);
            let remote_images = HashMap::new();
            let remote_image_requests = RefCell::new(Vec::new());
            let exec_sel = Cell::new(None);
            let exec_jump = Cell::new(None);
            let input = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| {
                let anchor = Anchor::of(ui, egui::Id::unique("test_anchor"));
                let row_ctx = RowContext {
                    message_slot: &[],
                    turn_navigation: false,
                    fork_turn: false,
                    p: &p,
                    agent_id: "parent",
                    agents: &agents,
                    provider_subagents: subagents,
                    cwd: None,
                    providers: &[],
                    provider: Some("codex"),
                    model: None,
                    thinking: None,
                    usage: None,
                    session_metrics: &[],
                    anim_time: 0.0,
                    now_secs: 0,
                    opts,
                    live: false,
                    can_stop: true,
                    quiet_secs: None,
                    toggled: &toggled,
                    wanted: None,
                    find_key: 0,
                    wanted_top: &wanted_top,
                    first: &first,
                    anchor: &anchor,
                    action: &action,
                    remote_images: &remote_images,
                    remote_image_requests: &remote_image_requests,
                    find_active: false,
                    execution_selection: &exec_sel,
                    execution_jump: &exec_jump,
                };
                show_tool_call(ui, row, &row_ctx);
            });
            out.textures_delta.clear();
            out.shapes
                .into_iter()
                .filter_map(|shape| match shape.shape {
                    Shape::Text(text) => Some(text.galley.text().to_owned()),
                    _ => None,
                })
                .collect()
        };

        // An empty sub_agent row with no linked subagent must never show "No details", even if
        // `expanded` was previously set.
        let mut empty_row = TimelineRow {
            id: 1,
            time: String::new(),
            ts_secs: None,
            turn_id: None,
            turn_metrics: Vec::new(),
            last_height: 0.0,
            kind: TimelineRowKind::ToolCall {
                call_id: "orphan-call".into(),
                name: "Sub-agent".into(),
                status: "completed".into(),
                summary: String::new(),
                detail: Some(Box::new(ToolCallDetail {
                    kind: "sub_agent".into(),
                    sub_agent_type: Some("Sub-agent".into()),
                    ..Default::default()
                })),
                error: None,
                timing: Default::default(),
                diff_stats: (0, 0),
                expanded: true,
            },
        };
        let texts = run(&mut empty_row, &[]);
        assert!(!texts.iter().any(|t| t == "No details"), "texts={texts:?}");

        // A Codex sub_agent row linked via tool_call_id shows "Open subagent" and its description.
        let mut linked_row = TimelineRow {
            id: 2,
            time: String::new(),
            ts_secs: None,
            turn_id: None,
            turn_metrics: Vec::new(),
            last_height: 0.0,
            kind: TimelineRowKind::ToolCall {
                call_id: "codex-call-1".into(),
                name: "Sub-agent".into(),
                status: "completed".into(),
                summary: String::new(),
                detail: Some(Box::new(ToolCallDetail {
                    kind: "sub_agent".into(),
                    sub_agent_type: Some("Sub-agent".into()),
                    ..Default::default()
                })),
                error: None,
                timing: Default::default(),
                diff_stats: (0, 0),
                expanded: true,
            },
        };
        let subagents = [ProviderSubagentDescriptor {
            id: "codex-thread-1".into(),
            parent_agent_id: "parent".into(),
            provider: "codex".into(),
            title: Some("Sub-agent".into()),
            description: Some("Check atlas build metadata".into()),
            status: "completed".into(),
            tool_call_id: Some("codex-call-1".into()),
            ..Default::default()
        }];
        let texts = run(&mut linked_row, &subagents);
        assert!(texts.iter().any(|t| t == "Open subagent"), "texts={texts:?}");
        assert!(
            texts.iter().any(|t| t.contains("Check atlas build metadata")),
            "texts={texts:?}"
        );
        assert!(!texts.iter().any(|t| t == "No details"), "texts={texts:?}");
    }

    #[test]
    fn running_shell_tool_card_displays_live_elapsed_badge_and_hides_when_completed() {
        assert_eq!(format_running_tool_badge(None), "Running");
        assert_eq!(format_running_tool_badge(Some(0)), "Running");
        assert_eq!(format_running_tool_badge(Some(42)), "Running · 42s");
        assert_eq!(format_running_tool_badge(Some(125)), "Running · 2m 5s");

        let ctx = egui::Context::default();
        let p = crate::theme::Palette::for_theme(crate::theme::ThemeKind::PaseoDark);
        let opts = TimelineOpts {
            content_width: ContentWidthPreset::default(),
            user_bubble_percent: 82,
            content_font_size: 14.0,
            code_font_size: 13.0,
            auto_expand_reasoning: false,
            display: ChatDisplay::Full,
            message_gap: 16.0,
            tool_gap: 4.0,
            agent_steps: Some(AgentStepsLevel::Detailed),
            tool_icons: true,
            open_failed_calls: false,
            block_details_panel: false,
            rich_turn_footer: false,
            quote_actions: false,
        };
        let agents = HashMap::new();
        let remote_images = HashMap::new();

        let render_row = |row: &mut TimelineRow, live: bool, now_secs: i64| -> Vec<(String, Option<Color32>)> {
            let toggled = Cell::new(false);
            let wanted_top = Cell::new(None);
            let first = Cell::new(None);
            let action = RefCell::new(None);
            let remote_image_requests = RefCell::new(Vec::new());
            let exec_sel = Cell::new(None);
            let exec_jump = Cell::new(None);
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(640.0, 200.0))),
                    ..Default::default()
                },
                |ui| {
                    let anchor = Anchor::of(ui, egui::Id::unique(("shell_badge_test", live, now_secs)));
                    let row_ctx = RowContext {
                        message_slot: &[],
                        turn_navigation: false,
                        fork_turn: false,
                        p: &p,
                        agent_id: "agent-shell",
                        agents: &agents,
                        provider_subagents: &[],
                        cwd: Some("/repo"),
                        providers: &[],
                        provider: None,
                        model: None,
                        thinking: None,
                        usage: None,
                        session_metrics: &[],
                        anim_time: 0.0,
                        now_secs,
                        opts,
                        live,
                        can_stop: true,
                        quiet_secs: None,
                        toggled: &toggled,
                        wanted: None,
                        find_key: 0,
                        wanted_top: &wanted_top,
                        first: &first,
                        anchor: &anchor,
                        action: &action,
                        remote_images: &remote_images,
                        remote_image_requests: &remote_image_requests,
                        find_active: false,
                        execution_selection: &exec_sel,
                        execution_jump: &exec_jump,
                    };
                    show_tool_call(ui, row, &row_ctx);
                },
            );
            out.textures_delta.clear();
            out.shapes
                .into_iter()
                .filter_map(|shape| match shape.shape {
                    Shape::Text(text) => Some((
                        text.galley.text().to_owned(),
                        text.galley.job.sections.first().map(|s| s.format.color),
                    )),
                    _ => None,
                })
                .collect()
        };

        let mut row = TimelineRow {
            id: 42,
            time: "10:00".into(),
            ts_secs: Some(1_000),
            last_height: 0.0,
            kind: TimelineRowKind::ToolCall {
                call_id: "sh-1".into(),
                name: "Shell".into(),
                status: "running".into(),
                summary: "cargo test --locked".into(),
                detail: Some(Box::new(ToolCallDetail {
                    kind: "shell".into(),
                    command: Some("cargo test --locked".into()),
                    ..Default::default()
                })),
                error: None,
                timing: crate::state::ToolTiming {
                    start_ms: Some(1_000_000),
                    last_update_ms: Some(1_000_000),
                    finish_ms: None,
                },
                diff_stats: (0, 0),
                expanded: false,
            },
            turn_id: None,
            turn_metrics: Vec::new(),
        };

        // 18s live -> Running · 18s in Tone::Info color.
        let at_18s = render_row(&mut row, true, 1_018);
        assert!(
            at_18s.iter().any(|(t, c)| t == "Running · 18s" && *c == Some(Tone::Info.color(&p))),
            "expected info-tinted Running · 18s badge, got {at_18s:?}"
        );

        // 42s live -> Running · 42s in Tone::Warning color.
        let at_42s = render_row(&mut row, true, 1_042);
        assert!(
            at_42s.iter().any(|(t, c)| t == "Running · 42s" && *c == Some(Tone::Warning.color(&p))),
            "expected warning-tinted Running · 42s badge, got {at_42s:?}"
        );

        // Not live -> shows Unfinished, not Running badge.
        let idle = render_row(&mut row, false, 1_042);
        assert!(idle.iter().any(|(t, _)| t == "Unfinished"));
        assert!(!idle.iter().any(|(t, _)| t.starts_with("Running")));

        // Completed -> no Running badge.
        if let TimelineRowKind::ToolCall { status, .. } = &mut row.kind {
            *status = "completed".into();
        }
        let completed = render_row(&mut row, true, 1_045);
        assert!(!completed.iter().any(|(t, _)| t.starts_with("Running")));
    }
}
