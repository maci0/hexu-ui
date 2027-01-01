//! Interactive per-turn execution waterfall and bottleneck inspector.
//!
//! Collapsed turns show a row like that of a tool call, with step count, elapsed span and a
//! proportional category bar, without allocating. Expanding reveals a split-pane Gantt
//! waterfall with time ruler, vertical gridlines, synchronized hover crosshair, category
//! breakdown bar, filter pills, and chronological vs. slowest-first ranking.

use crate::display::{format_duration_secs, plural};
use crate::icons::Icon;
use crate::motion;
use crate::pane;
use crate::state::{TimelineRow, TimelineRowKind};
use crate::theme::{Palette, ui_font, ui_mono, ui_row};
use crate::ui::timeline::tool_row_icon;
use crate::ui::widgets::{
    cached_no_wrap_galley, hover_fill, paint_cached_text, paint_hover,
    paint_icon, paint_icon_at, paint_truncated_text, tooltip,
};
use egui::{
    Align2, Color32, CornerRadius, CursorIcon, Rect, Sense, Shape, Stroke, StrokeKind, Ui, pos2,
    vec2,
};
use fastframe_fonts::Weight;
use std::collections::HashSet;
use std::time::Duration;

const WIDE_BREAKPOINT: f32 = 440.0;
const RULER_HEIGHT: f32 = 20.0;
const ROW_HEIGHT: f32 = 28.0;
const COMPACT_ROW_HEIGHT: f32 = 32.0;
const BAR_HEIGHT: f32 = 10.0;
const MINI_BAR_W: f32 = 46.0;
/// Where the lines of the grid are, as shares of the track.
const GRID: [f32; 5] = [0.0, 0.25, 0.5, 0.75, 1.0];
const MINI_BAR_H: f32 = 5.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EventKind {
    Reasoning,
    Tool,
    Assistant,
    Error,
    Marker,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Filter {
    #[default]
    All,
    Tools,
    Failed,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Order {
    #[default]
    Timeline,
    Slowest,
}

#[derive(Clone, Copy, Debug, Default)]
struct ViewPrefs {
    open: bool,
    filter: Filter,
    order: Order,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct TurnSummary {
    total: usize,
    tools: usize,
    failed: usize,
    running: usize,
    reasoning: usize,
    assistant: usize,
    markers: usize,
    span_ms: i64,
}

struct Event<'a> {
    row_id: u64,
    kind: EventKind,
    label: &'a str,
    detail: Option<&'a crate::protocol::ToolCallDetail>,
    /// Whether a call has the icon of what it runs, as in the conversation.
    by_program: bool,
    summary: &'a str,
    state: &'static str,
    at_ms: Option<i64>,
    end_ms: Option<i64>,
    failed: bool,
    repeated: bool,
}

pub(super) enum Action {
    None,
    Open,
    Close,
    Jump(u64),
}

impl Event<'_> {
    fn duration_ms(&self) -> Option<i64> {
        self.end_ms?.checked_sub(self.at_ms?).filter(|ms| *ms >= 0)
    }

    fn is_running(&self) -> bool {
        self.state == "Running"
    }

    fn icon(&self) -> Icon {
        if self.failed {
            return Icon::CircleX;
        }
        match self.kind {
            EventKind::Reasoning => Icon::Brain,
            EventKind::Assistant => Icon::MessageSquare,
            EventKind::Error => Icon::CircleX,
            EventKind::Marker => Icon::Zap,
            EventKind::Tool => tool_row_icon(self.label, self.detail, self.by_program),
        }
    }

    fn color(&self, p: &Palette) -> Color32 {
        if self.failed {
            return p.status_danger;
        }
        match self.kind {
            EventKind::Reasoning => p.status_merged,
            EventKind::Tool => p.work(),
            EventKind::Assistant => p.foreground_muted,
            EventKind::Error => p.status_danger,
            EventKind::Marker => p.status_warning,
        }
    }
}

fn is_failed_tool(
    status: &str,
    error: &Option<String>,
    detail: Option<&crate::protocol::ToolCallDetail>,
) -> bool {
    status == "failed"
        || error.is_some()
        || detail.and_then(|d| d.exit_code)
            .is_some_and(|code| code != 0)
}

/// Single-pass zero-allocation summary used on the collapsed disclosure strip.
fn summarize_turn(prompt: &TimelineRow, rows: &[TimelineRow], active: bool) -> TurnSummary {
    let start_ms = prompt.ts_secs.map(|s| s.saturating_mul(1000));
    let mut max_ms = start_ms;
    let mut out = TurnSummary::default();
    for row in rows {
        let row_ms = row.ts_secs.map(|s| s.saturating_mul(1000));
        match &row.kind {
            TimelineRowKind::Reasoning { .. } => {
                out.total += 1;
                out.reasoning += 1;
                max_ms = max_opt(max_ms, row_ms);
            }
            TimelineRowKind::Assistant { .. } => {
                out.total += 1;
                out.assistant += 1;
                max_ms = max_opt(max_ms, row_ms);
            }
            TimelineRowKind::Error { .. } => {
                out.total += 1;
                out.failed += 1;
                max_ms = max_opt(max_ms, row_ms);
            }
            TimelineRowKind::Marker { .. } | TimelineRowKind::Compaction { .. } => {
                out.total += 1;
                out.markers += 1;
                max_ms = max_opt(max_ms, row_ms);
            }
            TimelineRowKind::ToolCall {
                status,
                error,
                detail,
                timing,
                ..
            } => {
                out.total += 1;
                out.tools += 1;
                if is_failed_tool(status, error, detail.as_deref()) {
                    out.failed += 1;
                } else if status == "running" && active {
                    out.running += 1;
                }
                max_ms = max_opt(max_ms, timing.finish_ms.or(timing.start_ms).or(row_ms));
            }
            _ => {}
        }
    }
    if out.running > 0 {
        let now_ms = jiff::Timestamp::now().as_millisecond();
        max_ms = max_opt(max_ms, Some(now_ms));
    }
    out.span_ms = start_ms
        .zip(max_ms)
        .map_or(0, |(s, e)| e.saturating_sub(s));
    out
}

#[inline]
fn max_opt(a: Option<i64>, b: Option<i64>) -> Option<i64> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.max(y)),
        (Some(x), None) | (None, Some(x)) => Some(x),
        (None, None) => None,
    }
}

fn events(rows: &[TimelineRow], now_ms: Option<i64>, by_program: bool) -> Vec<Event<'_>> {
    let mut failures = HashSet::new();
    rows.iter()
        .filter_map(|row| {
            let at_ms = row.ts_secs.map(|secs| secs.saturating_mul(1000));
            let mut event = Event {
                row_id: row.id,
                kind: EventKind::Marker,
                label: "",
                detail: None,
                by_program,
                summary: "",
                state: "",
                at_ms,
                end_ms: None,
                failed: false,
                repeated: false,
            };
            match &row.kind {
                TimelineRowKind::Reasoning { .. } => {
                    event.kind = EventKind::Reasoning;
                    event.label = "Reasoning";
                }
                TimelineRowKind::Assistant { .. } => {
                    event.kind = EventKind::Assistant;
                    event.label = "Assistant message";
                }
                TimelineRowKind::Error { message } => {
                    event.kind = EventKind::Error;
                    event.label = "Error";
                    event.summary = message;
                    event.failed = true;
                }
                TimelineRowKind::Compaction { status, .. } => {
                    event.kind = EventKind::Marker;
                    event.label = crate::ui::turn_navigation::compaction_label(status);
                }
                TimelineRowKind::Marker { text, .. } => {
                    event.kind = EventKind::Marker;
                    event.label = text;
                }
                TimelineRowKind::ToolCall {
                    name,
                    summary,
                    status,
                    error,
                    detail,
                    timing,
                    ..
                } => {
                    event.kind = EventKind::Tool;
                    event.label = name;
                    event.detail = detail.as_deref();
                    event.summary = summary;
                    event.failed = is_failed_tool(status, error, detail.as_deref());
                    event.state = if event.failed {
                        "Failed"
                    } else {
                        match status.as_str() {
                            "running" if now_ms.is_some() => "Running",
                            "running" => "No completion recorded",
                            "completed" => "Completed",
                            "canceled" => "Canceled",
                            _ => "",
                        }
                    };
                    event.at_ms = timing.start_ms.or(timing.finish_ms).or(at_ms);
                    event.end_ms = timing
                        .start_ms
                        .and(timing.finish_ms.or(now_ms.filter(|_| status == "running")));
                    if !summary.is_empty() {
                        let key = (name.as_str(), summary.as_str());
                        event.repeated = failures.contains(&key);
                        if event.failed {
                            failures.insert(key);
                        }
                    }
                }
                _ => return None,
            }
            Some(event)
        })
        .collect()
}

pub(crate) fn prompt_turn(
    rows: &[TimelineRow],
    prompt: Option<u64>,
) -> Result<(&TimelineRow, &[TimelineRow], bool), &'static str> {
    let start = rows.iter().rposition(|row| {
        matches!(row.kind, TimelineRowKind::User { .. }) && prompt.is_none_or(|id| row.id == id)
    }).ok_or("Prompt unavailable in loaded history.")?;
    let prompt = &rows[start];
    let tail = &rows[start + 1..];
    let next = tail.iter().position(|row| matches!(row.kind, TimelineRowKind::User { .. }));
    Ok((prompt, &tail[..next.unwrap_or(tail.len())], next.is_none()))
}

pub(crate) fn manager_turn(
    history: &[TimelineRow],
    prompt: Option<u64>,
    span: Option<u64>,
    offset: usize,
    running: bool,
) -> Result<serde_json::Value, &'static str> {
    use serde_json::json;
    let (prompt, rows, latest) = prompt_turn(history, prompt)?;
    let active = running && latest;
    let summary = summarize_turn(prompt, rows, active);
    let events = events(rows, active.then(|| jiff::Timestamp::now().as_millisecond()), false);
    if span.is_some_and(|id| !events.iter().any(|event| event.row_id == id)) {
        return Err("Span is outside the selected prompt.");
    }
    let spans: Vec<_> = events.iter().skip(offset).take(20).map(|event| json!({
        "rowId": event.row_id.to_string(),
        "kind": format!("{:?}", event.kind),
        "label": crate::display::single_line_summary(event.label, 80),
        "durationMs": event.duration_ms(),
        "state": event.state,
        "failed": event.failed
    })).collect();
    Ok(json!({
        "promptRowId": prompt.id.to_string(),
        "durationMs": summary.span_ms,
        "spanCount": events.len(),
        "recentPrompts": history.iter().rev().filter_map(|row| {
            let TimelineRowKind::User { text, .. } = &row.kind else { return None };
            Some(json!({"rowId":row.id.to_string(),"preview":crate::display::single_line_summary(text, 75)}))
        }).take(6).collect::<Vec<_>>(),
        "offset": offset,
        "spans": spans
    }))
}

pub(super) fn show(
    ui: &mut Ui,
    p: &Palette,
    prompt: &TimelineRow,
    rows: &[TimelineRow],
    active: bool,
    by_program: bool,
    open_requested: bool,
) -> Action {
    let summary = summarize_turn(prompt, rows, active);
    let id = ui.make_persistent_id(("execution_timeline", prompt.id));
    let mut prefs = ui.data(|data| data.get_temp::<ViewPrefs>(id).unwrap_or_default());
    if open_requested && !prefs.open {
        prefs.open = true;
        ui.data_mut(|data| data.insert_temp(id, prefs));
    }
    // One step is its own timeline.
    if summary.total == 0 || (summary.tools < 2 && !prefs.open) {
        return Action::None;
    }
    let toggled = show_header(ui, p, summary, prefs.open);

    if toggled {
        prefs.open = !prefs.open;
        ui.data_mut(|data| data.insert_temp(id, prefs));
    }
    if !prefs.open {
        if summary.running > 0 {
            ui.ctx().request_repaint_after(Duration::from_secs(1));
        }
        return if toggled { Action::Close } else { Action::None };
    }

    let now = active.then(|| jiff::Timestamp::now().as_millisecond());
    let all_events = events(rows, now, by_program);
    let any_running = all_events.iter().any(Event::is_running);
    if any_running {
        crate::render_cache::mark_unbaked();
    }

    let start = prompt.ts_secs.map(|secs| secs.saturating_mul(1000));
    let end = all_events
        .iter()
        .filter_map(|event| event.end_ms.or(event.at_ms))
        .max();
    let span = start
        .zip(end)
        .map_or(0, |(start, end)| end.saturating_sub(start));

    let failed_count = all_events.iter().filter(|e| e.failed).count();
    let tool_count = all_events
        .iter()
        .filter(|e| e.kind == EventKind::Tool)
        .count();
    // Reset a stale failure/tool filter if the filtered bucket becomes empty.
    if (prefs.filter == Filter::Failed && failed_count == 0)
        || (prefs.filter == Filter::Tools && tool_count == 0)
    {
        prefs.filter = Filter::All;
    }

    let mut visible: Vec<usize> = all_events
        .iter()
        .enumerate()
        .filter_map(|(idx, e)| match prefs.filter {
            Filter::All => Some(idx),
            Filter::Tools => (e.kind == EventKind::Tool).then_some(idx),
            Filter::Failed => e.failed.then_some(idx),
        })
        .collect();
    if prefs.order == Order::Slowest {
        visible.sort_by(|&a, &b| {
            let da = all_events[a].duration_ms().unwrap_or(-1);
            let db = all_events[b].duration_ms().unwrap_or(-1);
            db.cmp(&da).then_with(|| a.cmp(&b))
        });
    }
    let max_duration = visible
        .iter()
        .filter_map(|&idx| all_events[idx].duration_ms())
        .max()
        .unwrap_or(0);
    if any_running {
        let shown = if prefs.order == Order::Slowest { max_duration } else { span };
        let half_pixel = 0.5 / (ui.available_width() * ui.ctx().pixels_per_point());
        ui.ctx().request_repaint_after(until_bars_move(shown, half_pixel));
    }

    let mut picked = None;
    let time_now = if motion::is_calm() { 0.0 } else { ui.input(|i| i.time) };
    let prefs_before = prefs;

    ui.add_space(4.0);
    egui::Frame::new()
        .fill(p.surface1)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(egui::Margin::same(10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);

            show_header_bar(
                ui,
                p,
                rows,
                &all_events,
                tool_count,
                failed_count,
                &mut prefs,
            );
            paint_breakdown_bar(ui, p, &all_events, span);

            let wide = ui.available_width() >= WIDE_BREAKPOINT;
            let label_w = if wide {
                (ui.available_width() * 0.42).clamp(160.0, 290.0)
            } else {
                ui.available_width()
            };
            let track_left_offset = label_w + 10.0;

            let ruler_rect = if wide && (span > 0 || prefs.order == Order::Slowest) {
                Some(paint_ruler_header(
                    ui,
                    p,
                    label_w,
                    track_left_offset,
                    span,
                    max_duration,
                    prefs.order,
                ))
            } else {
                None
            };

            let rows_top = ui.cursor().top();
            let track_x_range = if wide {
                let left = ui.max_rect().left() + track_left_offset;
                let right = ui.max_rect().right() - 4.0;
                (left, right)
            } else {
                (ui.max_rect().left() + 4.0, ui.max_rect().right() - 4.0)
            };

            // Pre-paint subtle vertical gridlines behind the waterfall rows.
            let grid_layer_idx = ui.painter().add(Shape::Noop);
            let mut row_rects_end = rows_top;

            for &idx in &visible {
                let event = &all_events[idx];
                let clicked = if wide {
                    show_waterfall_row(
                        ui,
                        p,
                        event,
                        start,
                        span,
                        max_duration,
                        prefs.order,
                        label_w,
                        track_left_offset,
                        time_now,
                    )
                } else {
                    show_compact_row(ui, p, event, start, span, max_duration, prefs.order, time_now)
                };
                row_rects_end = ui.cursor().top();
                if clicked {
                    picked = Some(event.row_id);
                }
            }
            let rows_bottom = row_rects_end;

            if wide
                && rows_bottom > rows_top
                && track_x_range.1 > track_x_range.0 + 16.0
                && (span > 0 || prefs.order == Order::Slowest)
            {
                let mut shapes = Vec::with_capacity(6);
                let grid_color = p.border.gamma_multiply(if p.dark { 0.45 } else { 0.6 });
                // Column separator between label and waterfall track.
                let sep_x = track_x_range.0 - 6.0;
                shapes.push(Shape::line_segment(
                    [pos2(sep_x, rows_top), pos2(sep_x, rows_bottom)],
                    Stroke::new(1.0, grid_color),
                ));
                let tw = track_x_range.1 - track_x_range.0;
                for frac in GRID {
                    let gx = (track_x_range.0 + tw * frac).round() + 0.5;
                    shapes.push(Shape::line_segment(
                        [pos2(gx, rows_top), pos2(gx, rows_bottom)],
                        Stroke::new(1.0, grid_color.gamma_multiply(0.55)),
                    ));
                }
                ui.painter().set(grid_layer_idx, Shape::Vec(shapes));

                // Synchronized vertical hover crosshair + floating ruler timestamp pill.
                if prefs.order == Order::Timeline
                    && span > 0
                    && let Some(ruler) = ruler_rect
                    && let Some(ptr) = ui.ctx().pointer_hover_pos()
                {
                    let track_zone = Rect::from_min_max(
                        pos2(track_x_range.0, ruler.top()),
                        pos2(track_x_range.1, rows_bottom),
                    );
                    pane::scrub(track_zone);
                    if track_zone.contains(ptr) {
                        let frac = ((ptr.x - track_x_range.0) / tw).clamp(0.0, 1.0);
                        let at_ms = (frac as f64 * span as f64).round() as i64;
                        let cx = ptr.x.clamp(track_x_range.0, track_x_range.1);
                        let painter = ui.painter();
                        painter.line_segment(
                            [pos2(cx, ruler.bottom()), pos2(cx, rows_bottom)],
                            Stroke::new(1.0, p.accent_text().gamma_multiply(0.65)),
                        );
                        let label = format!("+{}", duration(at_ms));
                        let font = ui_mono(10.0);
                        let galley = cached_no_wrap_galley(painter, &label, font, p.on_accent(p.accent));
                        let pill_w = galley.size().x + 10.0;
                        let pill_h = 15.0;
                        let pill_x = (cx - pill_w * 0.5)
                            .clamp(track_x_range.0, (track_x_range.1 - pill_w).max(track_x_range.0));
                        let pill = Rect::from_min_size(
                            pos2(pill_x, ruler.center().y - pill_h * 0.5),
                            vec2(pill_w, pill_h),
                        );
                        painter.rect_filled(pill, CornerRadius::same(4), p.accent);
                        painter.galley(
                            pos2(pill.left() + 5.0, pill.center().y - galley.size().y * 0.5),
                            galley,
                            p.on_accent(p.accent),
                        );
                    }
                }
            }
        });

    if prefs.filter != prefs_before.filter || prefs.order != prefs_before.order {
        ui.data_mut(|data| data.insert_temp(id, prefs));
    }

    match picked {
        Some(row) => Action::Jump(row),
        None if toggled => Action::Open,
        None => Action::None,
    }
}

/// The row that opens the timeline. It lines up with the rows of tool calls. True when clicked.
fn show_header(ui: &mut Ui, p: &Palette, summary: TurnSummary, open: bool) -> bool {
    let size = vec2(ui.available_width(), ui_row(ROW_HEIGHT));
    let (rect, slot) = ui.allocate_exact_size(size, Sense::hover());
    let row = rect.expand2(vec2(8.0, 0.0));
    let response = ui
        .interact(row, slot.id.with("header"), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    let hot = response.hovered() || response.has_focus();
    paint_hover(ui, p, response.id, row, CornerRadius::same(8), hot);
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::Role::DisclosureTriangle,
            true,
            open,
            "Execution timeline",
        )
    });
    crate::flow::opens(&response);
    if !ui.clip_rect().intersects(row.expand(160.0)) {
        return response.clicked();
    }

    let cy = rect.center().y;
    let color = if hot || open { p.foreground } else { p.foreground_muted };
    let icon = match (open, hot) {
        (true, _) => Icon::ChevronDown,
        (false, true) => Icon::ChevronRight,
        (false, false) => Icon::Clock,
    };
    paint_icon(ui, icon, pos2(rect.left() + 8.0, cy), 16.0, color);

    let strip = Rect::from_min_size(
        pos2(rect.right() - MINI_BAR_W, whole_pixel(cy - MINI_BAR_H * 0.5, ui.ctx().pixels_per_point())),
        vec2(MINI_BAR_W, MINI_BAR_H),
    );
    let left = rect.left() + 24.0;
    let room = strip.left() - 12.0 - left;
    let font = ui_font(Weight::Medium, 13.0);
    let label_w = paint_truncated_text(ui.painter(), left, cy, room, "Execution timeline", font, color);
    let steps = plural(summary.total, "step");
    let text = if summary.span_ms > 0 {
        format!("{steps} · {}", duration(summary.span_ms))
    } else {
        steps
    };
    let after = label_w + 10.0;
    let font = ui_font(Weight::Regular, 13.0);
    paint_truncated_text(ui.painter(), left + after, cy, room - after, &text, font, p.foreground_extra_muted);
    paint_mini_bar(ui.painter(), p, strip, summary);
    response.clicked()
}

/// Rounds halves down the screen. `round` rounds them up above the window, where a row may be painted
/// before it scrolls into view.
fn whole_pixel(y: f32, scale: f32) -> f32 {
    y.mul_add(scale, 0.5).floor() / scale
}

/// What a turn consists of: reasoning, tool calls, failed ones and messages.
fn paint_mini_bar(painter: &egui::Painter, p: &Palette, strip: Rect, summary: TurnSummary) {
    let parts = [
        (summary.reasoning, p.status_merged),
        (summary.tools.saturating_sub(summary.failed), p.work()),
        (summary.failed, p.status_danger),
        (summary.assistant + summary.markers, p.dot_idle),
    ];
    let shown = parts.iter().filter(|(count, _)| *count > 0).count();
    let room = strip.width() - (shown.max(1) - 1) as f32;
    let least = 3.0;
    let spare = room - least * shown as f32;
    let total = summary.total.max(1) as f32;
    let mut x = strip.left();
    for (count, color) in parts.into_iter().filter(|(count, _)| *count > 0) {
        let right = x + least + spare * count as f32 / total;
        let part = Rect::from_min_max(pos2(x, strip.top()), pos2(right, strip.bottom()));
        painter.rect_filled(part, CornerRadius::same(2), color);
        x = right + 1.0;
    }
}

#[allow(clippy::too_many_arguments)]
fn show_header_bar(
    ui: &mut Ui,
    p: &Palette,
    rows: &[TimelineRow],
    all_events: &[Event<'_>],
    tool_count: usize,
    failed_count: usize,
    prefs: &mut ViewPrefs,
) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(6.0, 4.0);

        let metrics = rows.iter().rev().find(|row| !row.turn_metrics.is_empty());
        let mut drew_metric = false;
        if let Some(row) = metrics {
            for metric in &row.turn_metrics {
                if matches!(
                    metric.label.as_str(),
                    "Elapsed" | "Model time" | "Tool time" | "TTFT" | "Average TTFT" | "Steps"
                ) {
                    paint_metric_chip(ui, p, &metric.label, &metric.value);
                    drew_metric = true;
                }
            }
        }
        if !drew_metric {
            let tool_ms: i64 = all_events
                .iter()
                .filter(|e| e.kind == EventKind::Tool)
                .filter_map(Event::duration_ms)
                .sum();
            if tool_ms > 0 {
                paint_metric_chip(ui, p, "Tools", &duration(tool_ms));
            }
        }

        // Right-aligned filter & ordering pills when there is room.
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;

            let has_durations = all_events.iter().any(|e| e.duration_ms().is_some());
            if has_durations && all_events.len() > 1 {
                let order_label = match prefs.order {
                    Order::Timeline => "Slowest",
                    Order::Slowest => "Timeline",
                };
                if toggle_chip(
                    ui,
                    p,
                    order_label,
                    prefs.order == Order::Slowest,
                    p.accent,
                    "Toggle chronological waterfall vs. slowest-first ranking",
                ) {
                    prefs.order = match prefs.order {
                        Order::Timeline => Order::Slowest,
                        Order::Slowest => Order::Timeline,
                    };
                }
            }

            let show_filters = failed_count > 0 || (tool_count > 0 && tool_count < all_events.len());
            if show_filters {
                if failed_count > 0 {
                    let lbl = format!("Failed {failed_count}");
                    if toggle_chip(
                        ui,
                        p,
                        &lbl,
                        prefs.filter == Filter::Failed,
                        p.status_danger,
                        "Show only failed steps",
                    ) {
                        prefs.filter = if prefs.filter == Filter::Failed {
                            Filter::All
                        } else {
                            Filter::Failed
                        };
                    }
                }
                if tool_count > 0 && tool_count < all_events.len() {
                    let lbl = format!("Tools {tool_count}");
                    if toggle_chip(
                        ui,
                        p,
                        &lbl,
                        prefs.filter == Filter::Tools,
                        p.accent,
                        "Show only tool calls",
                    ) {
                        prefs.filter = if prefs.filter == Filter::Tools {
                            Filter::All
                        } else {
                            Filter::Tools
                        };
                    }
                }
                if prefs.filter != Filter::All {
                    let lbl = format!("All {}", all_events.len());
                    if toggle_chip(ui, p, &lbl, false, p.foreground_muted, "Show all steps") {
                        prefs.filter = Filter::All;
                    }
                }
            }
        });
    });
}

fn paint_metric_chip(ui: &mut Ui, p: &Palette, label: &str, value: &str) {
    let label_font = ui_font(Weight::Regular, 11.0);
    let value_font = ui_mono(11.0);
    let painter = ui.painter();
    let lg = cached_no_wrap_galley(painter, label, label_font.clone(), p.foreground_extra_muted);
    let vg = cached_no_wrap_galley(painter, value, value_font.clone(), p.foreground);
    let pad_x = 8.0;
    let gap = 5.0;
    let width = pad_x * 2.0 + lg.size().x + gap + vg.size().x;
    let (rect, _) = ui.allocate_exact_size(vec2(width, 21.0), Sense::hover());
    ui.painter().rect(
        rect,
        CornerRadius::same(6),
        p.surface2,
        Stroke::new(1.0, p.border),
        StrokeKind::Inside,
    );
    let lx = rect.left() + pad_x;
    paint_cached_text(
        ui.painter(),
        pos2(lx, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        label_font,
        p.foreground_extra_muted,
    );
    paint_cached_text(
        ui.painter(),
        pos2(lx + lg.size().x + gap, rect.center().y),
        Align2::LEFT_CENTER,
        value,
        value_font,
        p.foreground,
    );
}

fn toggle_chip(
    ui: &mut Ui,
    p: &Palette,
    label: &str,
    active: bool,
    tint: Color32,
    tip: &str,
) -> bool {
    let font = ui_font(Weight::Medium, 11.0);
    let galley = cached_no_wrap_galley(ui.painter(), label, font.clone(), p.foreground);
    let size = vec2(galley.size().x + 14.0, 21.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    crate::render_cache::record_widget(&resp);
    let hot = resp.hovered() || resp.has_focus();
    let glow = motion::hover(resp.id, hot);

    let (fill, stroke, text_color) = if active {
        let fill = tint.gamma_multiply(if p.dark { 0.22 } else { 0.15 });
        (fill, tint.gamma_multiply(0.55), p.status_text(tint, p.surface1.blend(fill)))
    } else {
        (
            p.surface2.blend(hover_fill(p).gamma_multiply(glow)),
            if hot { p.border_accent } else { p.border },
            if hot { p.foreground } else { p.foreground_muted },
        )
    };
    ui.painter().rect(
        rect,
        CornerRadius::same(6),
        fill,
        Stroke::new(1.0, stroke),
        StrokeKind::Inside,
    );
    paint_cached_text(
        ui.painter(),
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        font,
        text_color,
    );
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, active, label));
    tooltip(resp, p, tip, None).clicked()
}

/// Full-width segmented proportional bar showing time (or count fallback) by event category.
fn paint_breakdown_bar(ui: &mut Ui, p: &Palette, all_events: &[Event<'_>], span: i64) {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 8.0), Sense::hover());
    let bar = Rect::from_min_max(
        pos2(rect.left(), rect.center().y - 3.0),
        pos2(rect.right(), rect.center().y + 3.0),
    );
    let painter = ui.painter();
    painter.rect_filled(bar, CornerRadius::same(3), p.surface2);

    let mut tools_ok_ms = 0_i64;
    let mut failed_ms = 0_i64;
    let mut reasoning_ms = 0_i64;
    let mut other_ms = 0_i64;
    let mut tools_ok_n = 0_usize;
    let mut failed_n = 0_usize;
    let mut reasoning_n = 0_usize;
    let mut other_n = 0_usize;

    for e in all_events {
        let d = e.duration_ms().unwrap_or(0);
        if e.failed {
            failed_ms += d;
            failed_n += 1;
        } else {
            match e.kind {
                EventKind::Tool => {
                    tools_ok_ms += d;
                    tools_ok_n += 1;
                }
                EventKind::Reasoning => {
                    reasoning_ms += d;
                    reasoning_n += 1;
                }
                EventKind::Assistant | EventKind::Marker | EventKind::Error => {
                    other_ms += d;
                    other_n += 1;
                }
            }
        }
    }

    let measured_ms = tools_ok_ms + failed_ms + reasoning_ms + other_ms;
    let use_time = measured_ms > 0;
    let denom = if use_time {
        measured_ms.max(span) as f32
    } else {
        all_events.len().max(1) as f32
    };

    let slices = [
        (
            "Reasoning",
            if use_time { reasoning_ms as f32 } else { reasoning_n as f32 },
            reasoning_ms,
            reasoning_n,
            p.status_merged,
        ),
        (
            "Tools",
            if use_time { tools_ok_ms as f32 } else { tools_ok_n as f32 },
            tools_ok_ms,
            tools_ok_n,
            p.work(),
        ),
        (
            "Failed",
            if use_time { failed_ms as f32 } else { failed_n as f32 },
            failed_ms,
            failed_n,
            p.status_danger,
        ),
        (
            "Output",
            if use_time { other_ms as f32 } else { other_n as f32 },
            other_ms,
            other_n,
            p.dot_idle,
        ),
    ];

    let mut x = bar.left();
    for &(_, weight, _, _, color) in &slices {
        if weight <= 0.0 {
            continue;
        }
        let w = (bar.width() * (weight / denom)).max(4.0);
        let right = (x + w).min(bar.right());
        if right > x {
            painter.rect_filled(
                Rect::from_min_max(pos2(x, bar.top()), pos2(right, bar.bottom())),
                CornerRadius::same(3),
                color,
            );
            x = right + 1.5;
        }
    }

    let mut tip_parts = Vec::new();
    for &(name, _, ms, count, _) in &slices {
        if count == 0 {
            continue;
        }
        if use_time && ms > 0 {
            let pct = (ms as f64 / denom as f64 * 100.0).round() as i64;
            tip_parts.push(format!("{name}: {} ({pct}%, {count})", duration(ms)));
        } else {
            tip_parts.push(format!("{name}: {count}"));
        }
    }
    if use_time && span > measured_ms {
        let model_gap = span - measured_ms;
        let pct = (model_gap as f64 / span as f64 * 100.0).round() as i64;
        tip_parts.push(format!("Model / overhead: {} ({pct}%)", duration(model_gap)));
    }
    if !tip_parts.is_empty() {
        tooltip(resp, p, &tip_parts.join(" · "), None);
    }
}

fn paint_ruler_header(
    ui: &mut Ui,
    p: &Palette,
    label_w: f32,
    track_left_offset: f32,
    span: i64,
    max_duration: i64,
    order: Order,
) -> Rect {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), RULER_HEIGHT), Sense::hover());
    let painter = ui.painter();
    let header_font = ui_font(Weight::Medium, 10.0);
    let mono = ui_mono(10.0);
    let cy = rect.center().y;

    paint_cached_text(
        painter,
        pos2(rect.left() + 6.0, cy),
        Align2::LEFT_CENTER,
        "Step",
        header_font,
        p.foreground_extra_muted,
    );

    let track_left = rect.left() + track_left_offset;
    let track_right = rect.right() - 4.0;
    let tw = (track_right - track_left).max(1.0);
    let total_ms = match order {
        Order::Timeline => span,
        Order::Slowest => max_duration,
    };

    if total_ms > 0 {
        for (i, frac) in [0.0_f32, 0.25, 0.5, 0.75, 1.0].into_iter().enumerate() {
            let ms = (frac as f64 * total_ms as f64).round() as i64;
            let txt = if i == 0 { "0".to_owned() } else { duration(ms) };
            let anchor = if i == 0 {
                Align2::LEFT_CENTER
            } else if i == 4 {
                Align2::RIGHT_CENTER
            } else {
                Align2::CENTER_CENTER
            };
            paint_cached_text(
                painter,
                pos2(track_left + tw * frac, cy),
                anchor,
                &txt,
                mono.clone(),
                p.foreground_extra_muted,
            );
        }
    } else if label_w > 0.0 {
        paint_cached_text(
            painter,
            pos2(track_left, cy),
            Align2::LEFT_CENTER,
            "Duration",
            ui_font(Weight::Medium, 10.0),
            p.foreground_extra_muted,
        );
    }

    painter.line_segment(
        [pos2(rect.left(), rect.bottom()), pos2(rect.right(), rect.bottom())],
        Stroke::new(1.0, p.border),
    );
    rect
}

#[allow(clippy::too_many_arguments)]
fn show_waterfall_row(
    ui: &mut Ui,
    p: &Palette,
    event: &Event<'_>,
    start: Option<i64>,
    span: i64,
    max_duration: i64,
    order: Order,
    label_w: f32,
    track_left_offset: f32,
    time_now: f64,
) -> bool {
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), ui_row(ROW_HEIGHT)), Sense::click());
    let response = response.on_hover_cursor(CursorIcon::PointingHand);
    crate::render_cache::record_widget(&response);
    let hot = response.hovered() || response.has_focus();
    let glow = motion::hover(response.id, hot);

    let painter = ui.painter();
    if glow > 0.01 {
        painter.rect_filled(
            rect,
            CornerRadius::same(6),
            hover_fill(p).gamma_multiply(glow),
        );
    }

    let offset = event
        .at_ms
        .zip(start)
        .and_then(|(at, s)| at.checked_sub(s))
        .filter(|ms| *ms >= 0);
    let dur = event.duration_ms();
    let timing = match (dur, offset) {
        (Some(ms), _) => duration(ms),
        (None, Some(ms)) => format!("+{}", duration(ms)),
        _ => String::new(),
    };
    let row_name = row_accessible_name(event, &timing);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &row_name));

    let accent = event.color(p);
    let cy = rect.center().y;

    // 1. Semantic icon inside a subtle tinted badge.
    let icon_center = pos2(rect.left() + 14.0, cy);
    if !p.win2k {
        painter.rect_filled(
            Rect::from_center_size(icon_center, vec2(18.0, 18.0)),
            CornerRadius::same(5),
            accent.gamma_multiply(if p.dark { 0.16 } else { 0.12 } + 0.08 * glow),
        );
    }
    paint_icon_at(ui.ctx(), painter, event.icon(), icon_center, 11.5, accent);

    // 2. Right-hand micro badge inside the label column (Retry / Failed / Running).
    let mut label_right = rect.left() + label_w - 4.0;
    let badge_spec = if event.failed {
        Some(("Failed", p.status_danger))
    } else if event.is_running() {
        Some(("Running", p.accent))
    } else if event.repeated {
        Some(("Retry", p.status_warning))
    } else {
        None
    };
    if let Some((btext, bcolor)) = badge_spec {
        let fill = bcolor.gamma_multiply(if p.dark { 0.18 } else { 0.13 });
        let background = p.surface1.blend(hover_fill(p).gamma_multiply(glow));
        let bcolor = p.status_text(bcolor, background.blend(fill));
        let bfont = ui_font(Weight::Medium, 9.5);
        let bgalley = cached_no_wrap_galley(painter, btext, bfont.clone(), bcolor);
        let bw = bgalley.size().x + 10.0;
        let bh = 15.0;
        if label_right - bw > rect.left() + 68.0 {
            let brect = Rect::from_min_size(pos2(label_right - bw, cy - bh * 0.5), vec2(bw, bh));
            painter.rect_filled(
                brect,
                CornerRadius::same(4),
                fill,
            );
            paint_cached_text(painter, brect.center(), Align2::CENTER_CENTER, btext, bfont, bcolor);
            label_right = brect.left() - 6.0;
        }
    }

    // 3. Two-tone title + muted summary.
    let title_x = rect.left() + 28.0;
    let avail = (label_right - title_x).max(0.0);
    let title_font = ui_font(Weight::Medium, 12.0);
    let title_color = if event.failed {
        p.status_text(p.status_danger, p.surface1.blend(hover_fill(p).gamma_multiply(glow)))
    } else {
        p.foreground
    };
    if event.summary.is_empty() {
        paint_truncated_text(painter, title_x, cy, avail, event.label, title_font, title_color);
    } else {
        let title_galley = cached_no_wrap_galley(painter, event.label, title_font.clone(), title_color);
        let title_w = title_galley.size().x.min(avail * 0.65);
        paint_truncated_text(painter, title_x, cy, title_w, event.label, title_font, title_color);
        let sum_x = title_x + title_w + 6.0;
        let sum_avail = (label_right - sum_x).max(0.0);
        if sum_avail > 14.0 {
            paint_truncated_text(
                painter,
                sum_x,
                cy,
                sum_avail,
                event.summary,
                ui_font(Weight::Regular, 11.5),
                p.foreground_muted,
            );
        }
    }

    // 4. Waterfall Gantt track on the right.
    let track_left = rect.left() + track_left_offset;
    let track_right = rect.right() - 4.0;
    let tw = (track_right - track_left).max(1.0);
    paint_waterfall_bar(
        painter,
        p,
        event,
        accent,
        offset,
        dur,
        span,
        max_duration,
        order,
        track_left,
        track_right,
        tw,
        cy,
        hot,
        time_now,
        &timing,
    );

    let tip = rich_tooltip(event, offset, dur, span);
    tooltip(response, p, &tip, None).clicked()
}

#[allow(clippy::too_many_arguments)]
fn paint_waterfall_bar(
    painter: &egui::Painter,
    p: &Palette,
    event: &Event<'_>,
    accent: Color32,
    offset: Option<i64>,
    dur: Option<i64>,
    span: i64,
    max_duration: i64,
    order: Order,
    track_left: f32,
    track_right: f32,
    tw: f32,
    cy: f32,
    hot: bool,
    time_now: f64,
    timing: &str,
) {
    let mono = ui_mono(10.5);
    match order {
        Order::Slowest => {
            if let Some(ms) = dur.filter(|_| max_duration > 0) {
                let share = (ms as f32 / max_duration as f32).clamp(0.0, 1.0);
                let label_reserve = 78.0;
                let bar_space = (tw - label_reserve).max(20.0);
                let bar_w = (bar_space * share).max(4.0);
                let bar = Rect::from_min_size(pos2(track_left, cy - BAR_HEIGHT * 0.5), vec2(bar_w, BAR_HEIGHT));
                paint_span_pill(painter, p, bar, accent, hot, event.is_running(), time_now);
                let pct = if span > 0 {
                    format!("{} ({:.0}%)", duration(ms), (ms as f64 / span as f64 * 100.0).min(100.0))
                } else {
                    duration(ms)
                };
                paint_cached_text(
                    painter,
                    pos2(track_right, cy),
                    Align2::RIGHT_CENTER,
                    &pct,
                    mono,
                    if hot { p.foreground } else { p.foreground_muted },
                );
            } else if !timing.is_empty() {
                paint_cached_text(
                    painter,
                    pos2(track_right, cy),
                    Align2::RIGHT_CENTER,
                    timing,
                    mono,
                    p.foreground_extra_muted,
                );
            }
        }
        Order::Timeline => {
            if let Some(off) = offset.filter(|_| span > 0) {
                let x = |ms: i64| track_left + tw * (ms as f32 / span as f32).clamp(0.0, 1.0);
                if let Some(ms) = dur {
                    let left = x(off).min(track_right - 4.0);
                    let right = x(off.saturating_add(ms)).max(left + 4.0).min(track_right);
                    let bar = Rect::from_min_max(
                        pos2(left, cy - BAR_HEIGHT * 0.5),
                        pos2(right, cy + BAR_HEIGHT * 0.5),
                    );
                    paint_span_pill(painter, p, bar, accent, hot, event.is_running(), time_now);
                    paint_bar_timing(
                        painter,
                        p,
                        timing,
                        mono,
                        left,
                        right,
                        track_left,
                        track_right,
                        cy,
                        hot,
                    );
                } else {
                    // Point-in-time milestone: crisp diamond marker.
                    let cx = x(off).clamp(track_left + 4.5, track_right - 4.5);
                    let r = if hot { 5.0 } else { 4.2 };
                    let diamond = vec![
                        pos2(cx, cy - r),
                        pos2(cx + r, cy),
                        pos2(cx, cy + r),
                        pos2(cx - r, cy),
                    ];
                    painter.add(Shape::convex_polygon(
                        diamond,
                        accent.gamma_multiply(if hot { 1.0 } else { 0.85 }),
                        Stroke::new(1.0, p.surface1),
                    ));
                    paint_bar_timing(
                        painter,
                        p,
                        timing,
                        mono,
                        cx - r,
                        cx + r,
                        track_left,
                        track_right,
                        cy,
                        hot,
                    );
                }
            } else if !timing.is_empty() {
                paint_cached_text(
                    painter,
                    pos2(track_right, cy),
                    Align2::RIGHT_CENTER,
                    timing,
                    mono,
                    p.foreground_muted,
                );
            }
        }
    }
}

/// A bar with a highlight along its top edge.
pub(super) fn paint_pill_body(painter: &egui::Painter, bar: Rect, fill: Color32, sheen: Color32) {
    painter.rect_filled(bar, CornerRadius::same(4), fill);
    if bar.width() >= 8.0 {
        let edge = Rect::from_min_max(
            pos2(bar.left() + 1.0, bar.top() + 0.5),
            pos2(bar.right() - 1.0, bar.top() + 2.0),
        );
        painter.rect_filled(edge, CornerRadius::same(2), sheen);
    }
}

/// The light that travels across the bar of something that runs. `phase` goes from 0 to 1.
fn paint_pill_light(painter: &egui::Painter, bar: Rect, phase: f32) {
    if bar.width() < 12.0 {
        return;
    }
    let width = (bar.width() * 0.28).clamp(8.0, 32.0);
    let left = bar.left() + (bar.width() + width) * phase - width;
    let light = Rect::from_min_max(
        pos2(left.max(bar.left()), bar.top()),
        pos2((left + width).min(bar.right()), bar.bottom()),
    );
    if light.width() > 1.0 {
        painter.rect_filled(light, CornerRadius::same(3), Color32::WHITE.gamma_multiply(0.26));
    }
}

/// How long the bars can stay when they show `span` milliseconds and `least` is the smallest share of
/// their track that shows. The times beside them count in tenths of a second.
fn until_bars_move(span: i64, least: f32) -> Duration {
    Duration::from_secs_f64((span.max(0) as f64 * 1e-3 * f64::from(least)).clamp(1.0 / 240.0, 0.1))
}

fn paint_span_pill(
    painter: &egui::Painter,
    p: &Palette,
    bar: Rect,
    accent: Color32,
    hot: bool,
    running: bool,
    time_now: f64,
) {
    let sheen = Color32::WHITE.gamma_multiply(if p.eink { 0.0 } else if p.dark { 0.18 } else { 0.28 });
    if running {
        // Its light moves in every frame, and the row around it stays.
        crate::pane::moving(painter, bar, time_now, move |painter, time| {
            let pulse = 0.72 + 0.28 * (time * 4.5).sin().abs() as f32;
            paint_pill_body(painter, bar, accent.gamma_multiply(pulse), sheen);
            paint_pill_light(painter, bar, (time * 0.85).fract() as f32);
        });
    } else {
        let strength = if hot { 0.95 } else { 0.80 };
        paint_pill_body(painter, bar, accent.gamma_multiply(strength), sheen);
    }

    if hot {
        painter.rect_stroke(
            bar,
            CornerRadius::same(4),
            Stroke::new(1.0, p.foreground.gamma_multiply(0.45)),
            StrokeKind::Outside,
        );
    }
}

/// Paints a time beside its bar, on the side where no line of the grid runs through it.
#[allow(clippy::too_many_arguments)]
fn paint_bar_timing(
    painter: &egui::Painter,
    p: &Palette,
    timing: &str,
    font: egui::FontId,
    bar_left: f32,
    bar_right: f32,
    track_left: f32,
    track_right: f32,
    cy: f32,
    hot: bool,
) {
    if timing.is_empty() {
        return;
    }
    let color = if hot {
        p.foreground
    } else {
        p.foreground_extra_muted
    };
    let galley = cached_no_wrap_galley(painter, timing, font.clone(), color);
    let text_w = galley.size().x;
    let gap = 6.0;
    let (right, left) = (bar_right + gap, bar_left - gap - text_w);
    let fits_left = left >= track_left;
    let is_crossed = |from: f32| {
        let mut lines = GRID.iter().map(|share| track_left + (track_right - track_left) * share);
        lines.any(|line| line > from - 2.0 && line < from + text_w + 2.0)
    };
    if right + text_w <= track_right && !(fits_left && is_crossed(right) && !is_crossed(left)) {
        paint_cached_text(
            painter,
            pos2(right, cy),
            Align2::LEFT_CENTER,
            timing,
            font,
            color,
        );
    } else if fits_left {
        paint_cached_text(
            painter,
            pos2(bar_left - gap, cy),
            Align2::RIGHT_CENTER,
            timing,
            font,
            color,
        );
    }
}

/// Narrow-viewport stacked row fallback (preserves icons, colors, and full-width bottom bar).
#[allow(clippy::too_many_arguments)]
fn show_compact_row(
    ui: &mut Ui,
    p: &Palette,
    event: &Event<'_>,
    start: Option<i64>,
    span: i64,
    max_duration: i64,
    order: Order,
    time_now: f64,
) -> bool {
    let (rect, response) = ui.allocate_exact_size(
        vec2(ui.available_width(), ui_row(COMPACT_ROW_HEIGHT)),
        Sense::click(),
    );
    let response = response.on_hover_cursor(CursorIcon::PointingHand);
    crate::render_cache::record_widget(&response);
    let hot = response.hovered() || response.has_focus();
    paint_hover(ui, p, response.id, rect, CornerRadius::same(5), hot);
    let painter = ui.painter();

    let offset = event
        .at_ms
        .zip(start)
        .and_then(|(at, s)| at.checked_sub(s))
        .filter(|ms| *ms >= 0);
    let dur = event.duration_ms();
    let timing = match (dur, offset) {
        (Some(ms), _) => duration(ms),
        (None, Some(ms)) => format!("+{}", duration(ms)),
        _ => String::new(),
    };
    let row_name = row_accessible_name(event, &timing);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &row_name));

    let accent = event.color(p);
    let text_y = rect.top() + 12.0;
    paint_icon_at(ui.ctx(), painter, event.icon(), pos2(rect.left() + 10.0, text_y), 11.5, accent);

    let mono = ui_mono(11.0);
    let right = paint_cached_text(
        painter,
        pos2(rect.right() - 4.0, text_y),
        Align2::RIGHT_CENTER,
        &timing,
        mono,
        p.foreground_muted,
    )
    .left();
    let label = if event.summary.is_empty() {
        event.label.to_owned()
    } else {
        format!("{} · {}", event.label, event.summary)
    };
    paint_truncated_text(
        painter,
        rect.left() + 22.0,
        text_y,
        (right - rect.left() - 28.0).max(0.0),
        &label,
        ui_font(Weight::Regular, 12.0),
        if event.failed { p.status_text(p.status_danger, p.surface1) } else { p.foreground },
    );

    let bar_y = rect.bottom() - 5.0;
    let left_pad = rect.left() + 4.0;
    let right_pad = rect.right() - 4.0;
    let tw = (right_pad - left_pad).max(1.0);
    painter.rect_filled(
        Rect::from_min_max(pos2(left_pad, bar_y), pos2(right_pad, bar_y + 3.0)),
        CornerRadius::same(1),
        p.surface2,
    );
    match order {
        Order::Slowest => {
            if let Some(ms) = dur.filter(|_| max_duration > 0) {
                let w = (tw * (ms as f32 / max_duration as f32)).max(3.0);
                let bar = Rect::from_min_size(pos2(left_pad, bar_y), vec2(w, 3.0));
                paint_span_pill(painter, p, bar, accent, hot, event.is_running(), time_now);
            }
        }
        Order::Timeline => {
            if let Some(off) = offset.filter(|_| span > 0) {
                let x = |ms: i64| left_pad + tw * (ms as f32 / span as f32).clamp(0.0, 1.0);
                let bl = x(off).min(right_pad - 3.0);
                let br = x(off.saturating_add(dur.unwrap_or(0))).max(bl + 3.0).min(right_pad);
                let bar = Rect::from_min_max(pos2(bl, bar_y), pos2(br, bar_y + 3.0));
                paint_span_pill(painter, p, bar, accent, hot, event.is_running(), time_now);
            }
        }
    }

    let tip = rich_tooltip(event, offset, dur, span);
    tooltip(response, p, &tip, None).clicked()
}

fn row_accessible_name(event: &Event<'_>, timing: &str) -> String {
    let title = if event.summary.is_empty() {
        event.label.to_owned()
    } else {
        format!("{} · {}", event.label, event.summary)
    };
    let repeated = if event.repeated {
        "Repeated after failure"
    } else {
        ""
    };
    [title.as_str(), event.state, repeated, timing]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

fn rich_tooltip(
    event: &Event<'_>,
    offset: Option<i64>,
    dur: Option<i64>,
    span: i64,
) -> String {
    let mut lines = Vec::with_capacity(4);
    if event.summary.is_empty() {
        lines.push(event.label.to_owned());
    } else {
        lines.push(format!("{} · {}", event.label, event.summary));
    }
    let mut meta = Vec::new();
    if !event.state.is_empty() {
        meta.push(event.state.to_owned());
    }
    if event.repeated {
        meta.push("Repeated after failure".to_owned());
    }
    if let (Some(off), Some(ms)) = (offset, dur) {
        let share = if span > 0 {
            format!(" · {:.0}% of turn", (ms as f64 / span as f64 * 100.0).min(100.0))
        } else {
            String::new()
        };
        meta.push(format!(
            "+{} → +{} ({}{share})",
            duration(off),
            duration(off.saturating_add(ms)),
            duration(ms)
        ));
    } else if let Some(ms) = dur {
        meta.push(format!("Duration {}", duration(ms)));
    } else if let Some(off) = offset {
        meta.push(format!("Milestone at +{}", duration(off)));
    }
    if !meta.is_empty() {
        lines.push(meta.join(" · "));
    }
    lines.push("Click to jump to step".to_owned());
    lines.join("\n")
}

pub(super) fn duration(ms: i64) -> String {
    match ms {
        0..1000 => format!("{ms} ms"),
        1000..60_000 => format!("{:.1}s", ms as f64 / 1000.0),
        _ => format_duration_secs(ms / 1000),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::AgentTimeline;
    use serde_json::json;

    fn push_tool(timeline: &mut AgentTimeline, call_id: &str, status: &str, at: &str) {
        let item = serde_json::from_value(json!({
            "type": "tool_call",
            "callId": call_id,
            "name": "bash",
            "status": status,
            "detail": {"type": "shell", "command": "cargo test"},
        }))
        .unwrap();
        timeline.push_item(item, at, None);
    }

    #[test]
    fn a_bar_on_half_a_pixel_moves_with_its_row() {
        for scale in [1.0, 2.0] {
            let half = 0.5 / scale;
            assert_eq!(whole_pixel(40.0 + half, scale), (40.0 * scale + 0.5).round() / scale);
            assert_eq!(whole_pixel(half - 40.0, scale) + 80.0, whole_pixel(40.0 + half, scale));
        }
    }

    #[test]
    fn tool_lifecycle_retains_start_and_first_completion() {
        let mut timeline = AgentTimeline::new("execution-timeline");
        push_tool(&mut timeline, "one", "running", "2026-01-01T00:00:00.100Z");
        let at = "2026-01-01T00:00:00.900Z"
            .parse::<jiff::Timestamp>()
            .unwrap()
            .as_millisecond();
        assert_eq!(events(&timeline.rows, Some(at), true)[0].duration_ms(), Some(800));
        push_tool(&mut timeline, "one", "running", "2026-01-01T00:00:00.200Z");
        push_tool(&mut timeline, "one", "failed", "2026-01-01T00:00:01.225Z");
        push_tool(&mut timeline, "one", "failed", "2026-01-01T00:00:02.000Z");
        push_tool(
            &mut timeline,
            "two",
            "completed",
            "2026-01-01T00:00:03.000Z",
        );
        let events = events(&timeline.rows, None, true);
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].duration_ms(), Some(1125));
        assert!(events[0].failed);
        assert_eq!(events[1].duration_ms(), None);
        assert!(events[1].at_ms.is_some());
        assert!(events[1].repeated);
    }

    #[test]
    fn projected_tool_completion_without_start_is_a_milestone() {
        let mut timeline = AgentTimeline::new("execution-timeline");
        let item = serde_json::from_value(json!({
            "type": "tool_call",
            "callId": "historical",
            "name": "bash",
            "status": "completed",
            "detail": {"type": "shell", "command": "cargo test", "exitCode": 101},
        }))
        .unwrap();
        timeline.push_item(item, "2026-01-01T00:00:02.150Z", None);
        let events = events(&timeline.rows, None, true);
        let event = &events[0];
        assert_eq!(event.at_ms.unwrap() % 1_000, 150);
        assert_eq!(event.duration_ms(), None);
        assert_eq!(event.state, "Failed");
    }

    #[test]
    fn manager_timeline_reads_spans_and_rejects_a_jump_to_another_prompt() {
        let mut timeline = AgentTimeline::new("manager");
        let prompt = || serde_json::from_value(json!({"type":"user_message","text":"test the change"})).unwrap();
        timeline.push_item(prompt(), "2026-01-01T00:00:00Z", None);
        push_tool(&mut timeline, "first", "running", "2026-01-01T00:00:01Z");
        push_tool(&mut timeline, "first", "completed", "2026-01-01T00:00:03Z");
        timeline.push_item(prompt(), "2026-01-01T00:00:04Z", None);
        push_tool(&mut timeline, "next", "running", "2026-01-01T00:00:05Z");
        let rows = &timeline.rows;
        let prompt_id = rows[0].id;
        let reply = manager_turn(rows, Some(prompt_id), Some(rows[1].id), 0, true).unwrap();
        assert_eq!(reply["promptRowId"], prompt_id.to_string());
        assert_eq!(reply["spans"][0]["durationMs"], 2000);
        assert_eq!(reply["spanCount"], 1);
        assert!(manager_turn(rows, Some(prompt_id), Some(rows[3].id), 0, true).is_err());
    }

    #[test]
    fn summary_counts_categories_and_span_without_allocating_events() {
        let mut timeline = AgentTimeline::new("summary");
        timeline.push_item(
            serde_json::from_value(json!({"type": "user_message", "text": "fix tests"})).unwrap(),
            "2026-01-01T00:00:00.000Z",
            None,
        );
        timeline.push_item(
            serde_json::from_value(json!({"type": "reasoning", "text": "thinking"})).unwrap(),
            "2026-01-01T00:00:00.500Z",
            None,
        );
        push_tool(&mut timeline, "t1", "running", "2026-01-01T00:00:01.000Z");
        push_tool(&mut timeline, "t1", "failed", "2026-01-01T00:00:02.400Z");
        timeline.push_item(
            serde_json::from_value(json!({"type": "assistant_message", "text": "done"})).unwrap(),
            "2026-01-01T00:00:03.000Z",
            None,
        );
        let sum = summarize_turn(&timeline.rows[0], &timeline.rows[1..], false);
        assert_eq!(sum.total, 3);
        assert_eq!(sum.reasoning, 1);
        assert_eq!(sum.tools, 1);
        assert_eq!(sum.failed, 1);
        assert_eq!(sum.assistant, 1);
        assert_eq!(sum.span_ms, 3000);
    }

    #[test]
    fn waterfall_renders_collapsed_expanded_wide_and_narrow_in_dark_and_light() {
        let mut timeline = AgentTimeline::new("render-check");
        timeline.push_item(
            serde_json::from_value(json!({"type": "user_message", "text": "run checks"})).unwrap(),
            "2026-01-01T00:00:00.000Z",
            None,
        );
        timeline.push_item(
            serde_json::from_value(json!({"type": "reasoning", "text": "plan"})).unwrap(),
            "2026-01-01T00:00:00.300Z",
            None,
        );
        push_tool(&mut timeline, "t1", "running", "2026-01-01T00:00:00.400Z");
        push_tool(&mut timeline, "t1", "failed", "2026-01-01T00:00:01.800Z");
        push_tool(&mut timeline, "t2", "running", "2026-01-01T00:00:02.000Z");
        push_tool(&mut timeline, "t2", "completed", "2026-01-01T00:00:04.200Z");
        timeline.push_item(
            serde_json::from_value(json!({"type": "assistant_message", "text": "all green"}))
                .unwrap(),
            "2026-01-01T00:00:04.500Z",
            None,
        );

        let ctx = egui::Context::default();
        for (p, width) in [
            (Palette::for_theme(crate::theme::ThemeKind::HexuDark), 780.0_f32),
            (Palette::for_theme(crate::theme::ThemeKind::Light), 360.0_f32),
        ] {
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 600.0))),
                ..Default::default()
            };
            // Collapsed pass.
            let mut out = ctx.run_ui(raw.clone(), |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let action = show(ui, &p, &timeline.rows[0], &timeline.rows[1..], false, true, false);
                    assert!(matches!(action, Action::None));
                });
            });
            out.textures_delta.clear();
            assert!(!out.shapes.is_empty());

            // Expanded Timeline + Slowest + hover crosshair pass.
            let mut hover_raw = raw.clone();
            hover_raw
                .events
                .push(egui::Event::PointerMoved(pos2(width * 0.72, 110.0)));
            let mut out = ctx.run_ui(hover_raw, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let pid = ui.make_persistent_id(("execution_timeline", timeline.rows[0].id));
                    ui.data_mut(|d| {
                        d.insert_temp(
                            pid,
                            ViewPrefs {
                                open: true,
                                filter: Filter::All,
                                order: Order::Timeline,
                            },
                        );
                    });
                    let _ = show(ui, &p, &timeline.rows[0], &timeline.rows[1..], false, true, false);
                    ui.data_mut(|d| {
                        d.insert_temp(
                            pid,
                            ViewPrefs {
                                open: true,
                                filter: Filter::All,
                                order: Order::Slowest,
                            },
                        );
                    });
                    let _ = show(ui, &p, &timeline.rows[0], &timeline.rows[1..], false, true, false);
                });
            });
            out.textures_delta.clear();
            assert!(out.shapes.len() > 20);
        }
    }
}
