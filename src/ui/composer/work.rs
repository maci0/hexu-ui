use super::status::PillAction;
use crate::display::{
    SUMMARY_LENGTH, format_duration_secs, plural, relative_time, single_line_summary,
};
use crate::icons::Icon;
use crate::motion;
use crate::protocol::BackgroundWorkItem;
use crate::state::{AppState, ForegroundWaitInfo, ForegroundWaitTarget};
use crate::theme::{Palette, ui_font, ui_mono, ui_row};
use crate::ui::subagents::{Mark, pill};
use crate::ui::widgets::{
    CONTROL_HEIGHT, IconButton, Tone, cached_no_wrap_galley, confirm_removal, hover_fill,
    menu_message, paint_hover, paint_icon, paint_spinner, paint_truncated_text, row_galley_top,
    text_tooltip, tooltip,
};
use egui::{Align, Color32, CornerRadius, Layout, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};
use fastframe_fonts::Weight;

/// Compact label for the live foreground-waiting composer pill.
pub(crate) fn foreground_wait_pill_label(wait: &ForegroundWaitInfo) -> String {
    let elapsed = (wait.elapsed_secs > 0).then(|| format_duration_secs(wait.elapsed_secs));
    if wait.is_command {
        match (wait.short_summary.is_empty(), elapsed) {
            (false, Some(dur)) => format!("Waiting on command · {} · {dur}", wait.short_summary),
            (false, None) => format!("Waiting on command · {}", wait.short_summary),
            (true, Some(dur)) => format!("Waiting on command · {dur}"),
            (true, None) => "Waiting on command".to_owned(),
        }
    } else {
        match elapsed {
            Some(dur) => format!("Running {} · {dur}", wait.tool_name),
            None => format!("Running {}", wait.tool_name),
        }
    }
}

/// Descriptive tooltip and accessible button name for the live foreground-waiting pill.
pub(crate) fn foreground_wait_tooltip(wait: &ForegroundWaitInfo) -> String {
    let dur = (wait.elapsed_secs > 0).then(|| format_duration_secs(wait.elapsed_secs));
    let inspect_hint = match wait.target {
        ForegroundWaitTarget::TimelineRow(_) => "Click to inspect or use Stop to cancel.",
        ForegroundWaitTarget::Process { .. } => {
            "Click to inspect processes or use Stop to cancel."
        }
    };
    if wait.is_command {
        let verb = if wait.warning { "Waiting on" } else { "Running" };
        match (dur, wait.full_summary.is_empty()) {
            (Some(d), false) => {
                format!("{verb} foreground command ({d}): {}. {inspect_hint}", wait.full_summary)
            }
            (None, false) => {
                format!("{verb} foreground command: {}. {inspect_hint}", wait.full_summary)
            }
            (Some(d), true) => format!("{verb} foreground command ({d}). {inspect_hint}"),
            (None, true) => format!("{verb} foreground command. {inspect_hint}"),
        }
    } else {
        let verb = if wait.warning { "Waiting on" } else { "Running" };
        match (dur, wait.full_summary.is_empty()) {
            (Some(d), false) => {
                format!("{verb} {} ({d}): {}. {inspect_hint}", wait.tool_name, wait.full_summary)
            }
            (None, false) => {
                format!("{verb} {}: {}. {inspect_hint}", wait.tool_name, wait.full_summary)
            }
            (Some(d), true) => format!("{verb} {} ({d}). {inspect_hint}", wait.tool_name),
            (None, true) => format!("{verb} {}. {inspect_hint}", wait.tool_name),
        }
    }
}

/// Composer pill showing the active foreground command or tool call that a running agent is
/// waiting on, with a 1-second timer and warning tint when waiting without new output.
pub(super) fn show_foreground_wait_pill(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    agent_id: &str,
) -> Option<PillAction> {
    let wait = state.foreground_wait_for(agent_id, state.frame_now_secs)?;
    crate::pane::changes_in(1);

    const PAD: f32 = 10.0;
    const ICON_W: f32 = 14.0;
    const ICON_GAP: f32 = 6.0;
    const MAX_PILL_W: f32 = 420.0;

    let label = foreground_wait_pill_label(&wait);
    let tip = foreground_wait_tooltip(&wait);
    let font = ui_font(Weight::Medium, 12.0);
    let max_pill_w = ui.available_width().min(MAX_PILL_W).max(40.0);
    let max_text_w = (max_pill_w - 2.0 * PAD - ICON_W - ICON_GAP).max(0.0);

    // Measure and, if narrow, shrink only the middle command summary so the elapsed suffix stays
    // visible.
    let mut display_label = label;
    let measure = |text: &str| {
        cached_no_wrap_galley(ui.painter(), text, font.clone(), Color32::PLACEHOLDER)
    };
    let mut measured = measure(&display_label);
    if measured.size().x > max_text_w && wait.is_command && !wait.short_summary.is_empty() {
        let elapsed = (wait.elapsed_secs > 0).then(|| format_duration_secs(wait.elapsed_secs));
        let format_trimmed = |len: usize| {
            let byte_end = wait
                .short_summary
                .char_indices()
                .nth(len)
                .map_or(wait.short_summary.len(), |(idx, _)| idx);
            let trimmed = wait.short_summary[..byte_end].trim_end();
            match (trimmed.is_empty(), &elapsed) {
                (false, Some(dur)) => format!("Waiting on command · {trimmed}… · {dur}"),
                (false, None) => format!("Waiting on command · {trimmed}…"),
                (true, Some(dur)) => format!("Waiting on command · {dur}"),
                (true, None) => "Waiting on command".to_owned(),
            }
        };
        let char_count = wait.short_summary.chars().count();
        let mut lo = 0usize;
        let mut hi = char_count.saturating_sub(1);
        let mut best = 0usize;
        while lo <= hi {
            let mid = lo + (hi - lo) / 2;
            let candidate = format_trimmed(mid);
            if measure(&candidate).size().x <= max_text_w {
                best = mid;
                lo = mid + 1;
            } else if mid == 0 {
                break;
            } else {
                hi = mid - 1;
            }
        }
        display_label = format_trimmed(best);
        measured = measure(&display_label);
    }

    let width = (2.0 * PAD + ICON_W + ICON_GAP + measured.size().x.min(max_text_w)).ceil();
    let size = Vec2::new(width, ui_row(CONTROL_HEIGHT));
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let hot = resp.hovered() || resp.has_focus();
    let hover_alpha = motion::hover(resp.id, hot);

    let base_fill = if wait.warning {
        p.surface1.blend(Tone::Warning.badge_fill(p))
    } else {
        p.surface1
    };
    let fill = base_fill.blend(hover_fill(p).gamma_multiply(hover_alpha));
    let radius = if p.win2k || p.macos9 || p.nextstep {
        CornerRadius::ZERO
    } else if p.winxp {
        CornerRadius::same(4)
    } else {
        CornerRadius::same((rect.height() * 0.5) as u8)
    };
    let border = if resp.has_focus() {
        Stroke::new(1.5, p.border_focus)
    } else if wait.warning {
        Stroke::new(
            1.0,
            Tone::Warning
                .fill(p)
                .gamma_multiply(if hot { 0.85 } else { 0.65 }),
        )
    } else if !p.classic_controls() {
        Stroke::new(
            1.0,
            p.dot_running.gamma_multiply(if hot { 0.85 } else { 0.55 }),
        )
    } else {
        Stroke::new(1.0, p.border_accent)
    };
    ui.painter()
        .rect(rect, radius, fill, border, StrokeKind::Inside);

    let cy = rect.center().y;
    let icon_at = Pos2::new(rect.left() + PAD + ICON_W * 0.5, cy);
    if wait.is_command {
        let tint = if wait.warning {
            Tone::Warning.color(p)
        } else {
            p.dot_running
        };
        paint_icon(ui, Icon::SquareTerminal, icon_at, 14.0, tint);
    } else if wait.warning {
        paint_icon(ui, Icon::TriangleAlert, icon_at, 14.0, Tone::Warning.color(p));
    } else if motion::effect(motion::Effect::StatusMotion) {
        paint_spinner(ui.painter(), icon_at, 5.0, p.dot_running, state.anim_time());
    } else {
        paint_icon(ui, Icon::Clock, icon_at, 14.0, p.dot_running);
    }

    let text_color = if wait.warning {
        Tone::Warning.color(p)
    } else if hot {
        p.foreground
    } else {
        p.foreground_muted
    };
    let text_x = rect.left() + PAD + ICON_W + ICON_GAP;
    if measured.size().x <= max_text_w {
        let galley = cached_no_wrap_galley(ui.painter(), &display_label, font, text_color);
        let text_pos = Pos2::new(text_x, row_galley_top(ui.painter(), cy, &galley));
        ui.painter().galley(text_pos, galley, text_color);
    } else if max_text_w > 0.0 {
        paint_truncated_text(ui.painter(), text_x, cy, max_text_w, &display_label, font, text_color);
    }

    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &tip));
    if tooltip(resp, p, &tip, None).clicked() {
        return Some(match wait.target {
            ForegroundWaitTarget::TimelineRow(row_id) => PillAction::JumpToForegroundTool(row_id),
            ForegroundWaitTarget::Process { .. } => PillAction::OpenForegroundProcesses,
        });
    }
    None
}

/// How many commands and watches the agent left running, with a list of them in daemons that have it.
pub(super) fn show_background_work(ui: &mut Ui, state: &AppState, p: &Palette, agent_id: &str, count: usize) -> Option<PillAction> {
    let mut action = None;
    let label = format!("{} running", plural(count, "background task"));
    let popup_id = ui.make_persistent_id("composer_background");
    let confirm_id = popup_id.with("confirm_stop");
    let open = egui::Popup::is_id_open(ui.ctx(), popup_id);
    if !open {
        ui.ctx().data_mut(|d| d.remove_temp::<String>(confirm_id));
    }
    let mark = Mark::Tinted(Icon::SquareTerminal, p.dot_running);
    let resp = pill(ui, state, p, &[(mark, label.clone())], open);
    if !p.win2k && !resp.has_focus() {
        let radius = if p.macos9 || p.nextstep {
            CornerRadius::ZERO
        } else if p.winxp {
            CornerRadius::same(4)
        } else {
            CornerRadius::same((resp.rect.height() * 0.5) as u8)
        };
        ui.painter().rect_stroke(
            resp.rect,
            radius,
            Stroke::new(1.0, p.dot_running.gamma_multiply(0.65)),
            StrokeKind::Inside,
        );
    }
    let features = state.features();
    if !features.agent_background_work {
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &label));
        tooltip(resp, p, "Still running in the background", None);
        return None;
    }
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, &label));
    if resp.clicked() && !open {
        action = Some(PillAction::ListBackgroundWork);
    }
    let mut confirming = ui.ctx().data(|d| d.get_temp::<String>(confirm_id));
    let confirming_before = confirming.clone();
    egui::Popup::menu(&resp)
        .id(popup_id)
        .gap(4.0)
        .align(egui::RectAlign::TOP_START)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            let max_w = (ui.ctx().viewport_rect().width() - 24.0).max(220.0);
            ui.set_width(ui_row(400.0).min(max_w));
            ui.spacing_mut().item_spacing.y = 0.0;
            let Some(items) = state.background_work.get(agent_id) else {
                menu_message(ui, p, "Loading…");
                return;
            };
            if items.is_empty() {
                menu_message(ui, p, "Nothing runs in the background");
                return;
            }
            // The popup keeps the height of its first message otherwise.
            let row_h = ui_row(WORK_ROW_HEIGHT);
            let max_h = (ui.ctx().viewport_rect().height() - 140.0).clamp(row_h, 320.0);
            let height = (items.len() as f32 * row_h).min(max_h);
            egui::ScrollArea::vertical()
                .id_salt("composer_background_items")
                .max_height(height)
                .min_scrolled_height(height)
                .show_rows(ui, row_h, items.len(), |ui, visible| {
                    for item in &items[visible] {
                        let can_stop = features.agent_background_work_stop && item.is_stoppable();
                        let stopping = state.stopping_work.contains(&item.id);
                        let confirmed = ui
                            .push_id(&item.id, |ui| {
                                show_background_item(
                                    ui,
                                    state,
                                    p,
                                    item,
                                    can_stop,
                                    stopping,
                                    &mut confirming,
                                )
                            })
                            .inner;
                        if confirmed {
                            action = Some(PillAction::StopBackgroundWork(item.clone()));
                        }
                    }
                });
        });
    if confirming != confirming_before {
        ui.ctx().data_mut(|d| match confirming {
            Some(id) => {
                let _ = d.insert_temp(confirm_id, id);
            }
            None => {
                let _ = d.remove_temp::<String>(confirm_id);
            }
        });
    }
    if !open {
        tooltip(resp, p, "Still running in the background", None);
    }
    action
}

const WORK_ROW_HEIGHT: f32 = 46.0;

/// One running command or watch. Returns whether stopping it was confirmed.
fn show_background_item(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    item: &BackgroundWorkItem,
    can_stop: bool,
    stopping: bool,
    confirming_stop: &mut Option<String>,
) -> bool {
    let command = item.command.as_deref().map(|text| single_line_summary(text, SUMMARY_LENGTH));
    let description = item.description.as_deref().map(str::trim).filter(|text| !text.is_empty());
    let kind = if item.kind == "monitor" { "Watch" } else { "Command" };
    let title = description.or(command.as_deref()).unwrap_or(kind);
    let started = item.started_at.parse::<jiff::Timestamp>().ok();
    let age = started.map(|at| relative_time(at.as_second(), state.frame_now_secs)).unwrap_or_default();
    let is_confirming = can_stop && !stopping && confirming_stop.as_deref() == Some(item.id.as_str());

    let size = Vec2::new(ui.available_width(), ui_row(WORK_ROW_HEIGHT));
    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
    let row_radius = if p.win2k || p.macos9 || p.nextstep {
        CornerRadius::ZERO
    } else if p.winxp {
        CornerRadius::same(2)
    } else {
        CornerRadius::same(6)
    };
    paint_hover(ui, p, resp.id, rect, row_radius, resp.hovered());
    let left = rect.left() + 8.0;
    let icon = if item.kind == "monitor" { Icon::Eye } else { Icon::SquareTerminal };
    let (upper, lower) = (rect.center().y - ui_row(9.0), rect.center().y + ui_row(9.0));
    paint_icon(ui, icon, Pos2::new(left + 8.0, upper), 16.0, p.foreground_muted);
    let left = left + 24.0;
    let controls_w = if is_confirming {
        ui_row(132.0)
    } else if can_stop || stopping {
        28.0
    } else {
        0.0
    };
    let right = (rect.right() - 8.0 - controls_w).max(left);
    let (font, small) = (ui_font(Weight::Regular, 13.0), ui_font(Weight::Regular, 12.0));
    let room = (right - left).max(0.0);
    let mut cut = paint_truncated_text(ui.painter(), left, upper, room, title, font, p.foreground) > room - 12.0;
    let mut below = left;
    if !age.is_empty() {
        below += paint_truncated_text(ui.painter(), left, lower, room, &age, small, p.foreground_muted) + 8.0;
    }
    if description.is_some() && let Some(command) = &command {
        let cmd_room = (right - below).max(0.0);
        let shown = paint_truncated_text(ui.painter(), below, lower, cmd_room, command, ui_mono(12.0), p.foreground_muted);
        cut |= shown > cmd_room - 12.0;
    }
    if let Some(command) = item.command.as_ref().filter(|_| cut) {
        text_tooltip(resp, p, command, ui_mono(12.0));
    }
    let at = Pos2::new(rect.right() - 20.0, rect.center().y);
    if stopping {
        paint_spinner(ui.painter(), at, 6.0, p.foreground_muted, ui.input(|i| i.time));
        if crate::motion::is_on() {
            ui.ctx().request_repaint();
        }
        return false;
    }
    if is_confirming {
        let controls_rect = Rect::from_min_max(
            Pos2::new(right + 4.0, rect.top()),
            Pos2::new(rect.right() - 8.0, rect.bottom()),
        );
        let mut controls = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(controls_rect)
                .layout(Layout::right_to_left(Align::Center)),
        );
        if let Some(answer) = confirm_removal(&mut controls, p, "Stop") {
            *confirming_stop = None;
            return answer;
        }
        return false;
    }
    let id = ui.scope_id().with(("stop_background", &item.id));
    if can_stop && IconButton::new(Icon::CircleStop, "Stop").small().danger().show_at(ui, p, at, id).clicked() {
        *confirming_stop = Some(item.id.clone());
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::ConnectionState;
    use crate::ui::composer::show_composer;
    use crate::ui::composer::status::show_status_pills;
    use egui::{Modifiers, Rect};

    #[test]
    fn foreground_wait_pill_formats_labels_and_tooltips() {
        let cmd_early = ForegroundWaitInfo {
            is_command: true,
            tool_name: "Shell".into(),
            short_summary: "cargo test --locked".into(),
            full_summary: "cargo test --locked".into(),
            elapsed_secs: 18,
            quiet_secs: 18,
            warning: false,
            process_pid: None,
            target: ForegroundWaitTarget::TimelineRow(7),
        };
        assert_eq!(
            foreground_wait_pill_label(&cmd_early),
            "Waiting on command · cargo test --locked · 18s"
        );
        assert_eq!(
            foreground_wait_tooltip(&cmd_early),
            "Running foreground command (18s): cargo test --locked. Click to inspect or use Stop to cancel."
        );

        let cmd_warn = ForegroundWaitInfo {
            elapsed_secs: 42,
            quiet_secs: 42,
            warning: true,
            ..cmd_early.clone()
        };
        assert_eq!(
            foreground_wait_pill_label(&cmd_warn),
            "Waiting on command · cargo test --locked · 42s"
        );
        assert_eq!(
            foreground_wait_tooltip(&cmd_warn),
            "Waiting on foreground command (42s): cargo test --locked. Click to inspect or use Stop to cancel."
        );

        let non_shell = ForegroundWaitInfo {
            is_command: false,
            tool_name: "Fetch".into(),
            short_summary: "https://example.com".into(),
            full_summary: "https://example.com".into(),
            elapsed_secs: 18,
            quiet_secs: 18,
            warning: false,
            process_pid: None,
            target: ForegroundWaitTarget::TimelineRow(8),
        };
        assert_eq!(foreground_wait_pill_label(&non_shell), "Running Fetch · 18s");
        assert!(foreground_wait_tooltip(&non_shell).contains("Running Fetch (18s)"));
    }

    #[test]
    fn foreground_wait_pill_renders_tints_warning_clicks_to_jump_and_hides_when_done() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        state.connection = ConnectionState::Connected(Default::default());
        let t0 = "2026-12-30T10:00:00Z"
            .parse::<jiff::Timestamp>()
            .unwrap()
            .as_second();
        state.frame_now_secs = t0 + 18;
        state.agents.get_mut("agent-0").unwrap().snapshot.status = "running".into();
        state.agents.get_mut("agent-0").unwrap().snapshot.cwd = "/repo".into();

        let mut tl = crate::state::AgentTimeline::new("agent-0");
        tl.loaded = true;
        tl.push_item(
            crate::protocol::TimelineItem::ToolCall {
                call_id: "fg-1".into(),
                name: "Bash".into(),
                mcp: None,
                status: "running".into(),
                error: None,
                detail: Some(crate::protocol::ToolCallDetail {
                    kind: "shell".into(),
                    command: Some("cd /repo && cargo test --locked".into()),
                    ..Default::default()
                }),
                metadata: None,
            },
            "2026-12-30T10:00:00Z",
            Some(1),
        );
        let row_id = tl.rows[0].id;
        state.timelines.insert("agent-0".into(), tl);

        let render_shapes = |state: &AppState| -> Vec<egui::epaint::ClippedShape> {
            let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 200.0));
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| {
                    ui.horizontal(|ui| {
                        show_status_pills(ui, state, &state.palette, "agent-0", false);
                    });
                },
            );
            out.textures_delta.clear();
            out.shapes
        };

        // 18s running: shows command pill with normal tint (not warning color).
        let shapes_18s = render_shapes(&state);
        let pill_text_18s = shapes_18s.iter().find_map(|s| match &s.shape {
            egui::Shape::Text(text) if text.galley.text().contains("Waiting on command") => {
                Some((text.galley.text().to_owned(), text.override_text_color, text.galley.job.sections.first().map(|sec| sec.format.color)))
            }
            _ => None,
        });
        let (label_18s, _, color_18s) = pill_text_18s.expect("should render foreground wait pill at 18s");
        assert_eq!(label_18s, "Waiting on command · cargo test --locked · 18s");
        assert_ne!(color_18s, Some(Tone::Warning.color(&state.palette)));

        // 42s waiting without output: switches to Tone::Warning tint.
        state.frame_now_secs = t0 + 42;
        let shapes_42s = render_shapes(&state);
        let (label_42s, color_42s) = shapes_42s
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(text) if text.galley.text().contains("Waiting on command") => {
                    Some((
                        text.galley.text().to_owned(),
                        text.galley.job.sections.first().map(|sec| sec.format.color),
                    ))
                }
                _ => None,
            })
            .expect("should render foreground wait pill at 42s");
        assert_eq!(label_42s, "Waiting on command · cargo test --locked · 42s");
        assert_eq!(color_42s, Some(Tone::Warning.color(&state.palette)));

        // Clicking the pill in show_composer requests jumping to and expanding the tool call row.
        let run_composer = |state: &mut AppState, events: Vec<egui::Event>| -> Vec<egui::epaint::ClippedShape> {
            let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 700.0));
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ui| {
                    egui::Panel::bottom("test_fg_composer").show(ui, |ui| show_composer(ui, state));
                },
            );
            out.textures_delta.clear();
            out.shapes
        };
        let mut composer_shapes = Vec::new();
        for _ in 0..3 {
            composer_shapes = run_composer(&mut state, Vec::new());
        }
        let pill_center = composer_shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(text)
                    if text.galley.text() == "Waiting on command · cargo test --locked · 42s" =>
                {
                    Some(text.visual_bounding_rect().center())
                }
                _ => None,
            })
            .expect("composer should render foreground wait pill");
        run_composer(&mut state, vec![egui::Event::PointerMoved(pill_center)]);
        run_composer(
            &mut state,
            vec![egui::Event::PointerButton {
                pos: pill_center,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            }],
        );
        run_composer(
            &mut state,
            vec![egui::Event::PointerButton {
                pos: pill_center,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            }],
        );
        assert_eq!(
            state.pending_timeline_jump,
            Some(("agent-0".into(), row_id)),
            "clicking foreground wait pill must queue timeline jump to the running tool row"
        );
        assert!(matches!(
            state.timelines["agent-0"].rows[0].kind,
            crate::state::TimelineRowKind::ToolCall { expanded: true, .. }
        ));

        // Completing the tool call hides the pill.
        state.timelines.get_mut("agent-0").unwrap().push_item(
            crate::protocol::TimelineItem::ToolCall {
                call_id: "fg-1".into(),
                name: "Bash".into(),
                mcp: None,
                status: "completed".into(),
                error: None,
                detail: Some(crate::protocol::ToolCallDetail {
                    kind: "shell".into(),
                    command: Some("cd /repo && cargo test --locked".into()),
                    output: Some("ok".into()),
                    ..Default::default()
                }),
                metadata: None,
            },
            "2026-12-30T10:00:45Z",
            Some(2),
        );
        let shapes_done = render_shapes(&state);
        assert!(
            !shapes_done.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text().contains("Waiting on command"))),
            "pill must hide once tool call completes"
        );

        // Non-shell running tool call renders "Running <tool> · 18s", then hides when agent goes idle.
        state.timelines.get_mut("agent-0").unwrap().push_item(
            crate::protocol::TimelineItem::ToolCall {
                call_id: "fg-2".into(),
                name: "WebFetch".into(),
                mcp: None,
                status: "running".into(),
                error: None,
                detail: Some(crate::protocol::ToolCallDetail {
                    kind: "fetch".into(),
                    url: Some("https://example.com".into()),
                    ..Default::default()
                }),
                metadata: None,
            },
            "2026-12-30T10:00:50Z",
            Some(3),
        );
        state.frame_now_secs = t0 + 68;
        let shapes_tool = render_shapes(&state);
        assert!(
            shapes_tool.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == "Running Fetch · 18s")),
            "non-shell running tool should render Running <tool> pill"
        );

        state.agents.get_mut("agent-0").unwrap().snapshot.status = "idle".into();
        let shapes_idle = render_shapes(&state);
        assert!(
            !shapes_idle.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text().contains("Running Fetch"))),
            "pill must hide once agent goes idle"
        );
    }
}
