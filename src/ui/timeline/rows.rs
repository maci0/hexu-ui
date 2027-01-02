use super::activity::{show_marker, show_todo, show_working, tool_counts};
use super::messages::{
    metric_summary, show_assistant_goal_card, show_message_footer, show_metrics_button,
    show_user_message, time_text, user_bubble_width,
};
use super::quotes::AssistantQuote;
use super::tools::{show_reasoning, show_tool_call, show_tool_group};
use super::work_card::{is_work_card_tool, show_work_card};
use super::{
    FOOTER_HEIGHT, ICON_X, LABEL_X, RowContext, RowHeader, TOOL_ROW_HEIGHT, TimelineAction,
    TimelineOpts, row_header,
};
use crate::config::{AgentStepsLevel, ChatDisplay};
use crate::display::plural;
use crate::icons::Icon;
use crate::motion;
use crate::pane::{self, Pane, Part};
use crate::session::{recall, recall_context_open, recall_turn_open, remember, remember_flag};
use crate::state::{TimelineRow, TimelineRowKind, is_tool_running_status, open_key};
use crate::theme::ui_row;
use crate::ui::widgets::{Tone, notice};
use crate::ui::{execution_timeline, find};
use egui::{Align, Pos2, Rect, Stroke, Ui, Vec2};
use std::collections::VecDeque;

/// What a row is to the space around it.
#[derive(Clone, Copy, PartialEq)]
enum Spacing {
    User,
    /// Agent activity row (tighter spacing than messages).
    Activity,
    Other,
}

impl Spacing {
    const fn of(kind: &TimelineRowKind) -> Self {
        match kind {
            TimelineRowKind::User { .. } => Self::User,
            TimelineRowKind::ToolCall { .. } | TimelineRowKind::Reasoning { .. } => Self::Activity,
            _ => Self::Other,
        }
    }

    fn gap_to(self, next: Self, opts: &TimelineOpts) -> f32 {
        match (self, next) {
            (Self::Activity, Self::Activity) => opts.tool_gap,
            // The hidden footer of the bubble is most of the gap already.
            (Self::User, _) => (opts.message_gap - 10.0).max(2.0),
            _ => opts.message_gap,
        }
    }
}

/// What the row that sums up a turn needs below it besides the gap below a user message. That gap
/// is right for tool calls and too small for text.
fn gap_below_steps(turn: &[TimelineRow], opts: &TimelineOpts) -> f32 {
    let next = turn.iter().find(|row| !hidden_by_steps(&row.kind, opts.agent_steps));
    match next.map(|row| Spacing::of(&row.kind)) {
        Some(Spacing::Other) => opts.message_gap - Spacing::User.gap_to(Spacing::Other, opts),
        _ => 0.0,
    }
}

/// Where the reply that ends the turn at `start` begins, if the agent did or said anything before
/// it. The last turn has no reply yet while it is `live`.
fn folded_until(rows: &[TimelineRow], start: usize, live: bool) -> Option<usize> {
    let is_user = |row: &TimelineRow| matches!(row.kind, TimelineRowKind::User { .. });
    if start == 0 || !is_user(&rows[start - 1]) {
        return None;
    }
    let end = rows[start..].iter().position(is_user);
    if end.is_none() && live {
        return None;
    }
    let turn = &rows[start..end.map_or(rows.len(), |n| start + n)];
    let is_reply = |row: &TimelineRow| matches!(row.kind, TimelineRowKind::Assistant { .. });
    let last = turn.iter().rposition(is_reply)?;
    let reply = turn[..last].iter().rposition(|row| !is_reply(row)).map_or(0, |n| n + 1);
    let has_work = turn[..reply]
        .iter()
        .any(|row| is_reply(row) || matches!(row.kind, TimelineRowKind::ToolCall { .. }));
    has_work.then_some(start + reply)
}

/// Opens the turn that `row` is folded into.
pub fn unfold_turn_of(rows: &[TimelineRow], row: u64) {
    let Some(at) = rows.iter().position(|r| r.id == row) else {
        return;
    };
    let is_user = |row: &TimelineRow| matches!(row.kind, TimelineRowKind::User { .. });
    if let Some(user) = rows[..at].iter().rposition(is_user)
        && folded_until(rows, user + 1, false).is_some_and(|reply| at < reply)
    {
        remember(&turn_key(rows[user].id), true);
    }
}

pub(super) fn turn_key(user_row: u64) -> String {
    format!("turn/{user_row:016x}")
}

pub(super) fn show_rows(
    ui: &mut Ui,
    rows: &mut [TimelineRow],
    last_user: Option<usize>,
    ctx: &RowContext<'_>,
    running: bool,
    measure_tail: bool,
) -> bool {
    let mut i = 0;
    let mut previous: Option<Spacing> = None;
    // Rows before these indices belong to a turn whose header is closed or open.
    let (mut hidden_until, mut nested_until) = (0, 0);
    let mut rail_top = 0.0;
    let mut rail_open = false;
    let mut turn_start_secs: Option<i64> = None;
    let mut last = None;
    let sent = last_user.filter(|_| motion::has_sent(ctx.agent_id));
    let latest_footer = if ctx.opts.rich_turn_footer {
        let start = last_user.unwrap_or(0);
        rows[start..]
            .iter()
            .rposition(|row| matches!(row.kind, TimelineRowKind::Assistant { .. }) || !row.turn_metrics.is_empty())
            .map(|index| start + index)
    } else {
        None
    };
    let clip = ui.clip_rect();
    let origin_x = ui.cursor().left();
    let avail_w = ui.available_width();
    let mut cur_y = ui.cursor().top();
    let mut skipped_space = 0.0_f32;
    let turn_header_h = ui_row(TOOL_ROW_HEIGHT);
    let estimates = Estimates::new(avail_w, turn_header_h, &ctx.opts);
    const COLD_ROWS_PER_FRAME: usize = if cfg!(test) { 16 } else { 8 };
    const COLD_ROW_BUDGET: std::time::Duration = std::time::Duration::from_micros(500);
    let cold_start = crate::time::Instant::now();
    // A corrective layout pass reuses offscreen estimates to keep its scroll offset valid.
    let measure_offscreen = ui.ctx().current_pass_index() == 0 && !ctx.anchor.glides;
    let aside = measure_offscreen && ctx.anchor.aside.get();
    // The rows to measure aside that are next to the view, and the estimates of those above it.
    let mut cold = VecDeque::new();
    // Measure the rows the first jump to the bottom will bring into view.
    let tail_start = if measure_offscreen && measure_tail {
        let count = ((clip.height() + 320.0) / turn_header_h).ceil() as usize;
        rows.len().saturating_sub(count)
    } else {
        rows.len()
    };
    // The first row that events changed, and the message that its turn starts with.
    let changed = pane::first_changed_row(ctx.agent_id);
    let turn_start = (changed != usize::MAX).then(|| {
        let is_user = |row: &TimelineRow| matches!(row.kind, TimelineRowKind::User { .. });
        rows[..rows.len().min(changed.saturating_add(1))].iter().rposition(is_user)
    }).flatten();
    let mut cold_measured = 0usize;
    let mut cold_skipped = false;

    while i < rows.len() {
        if rail_open && i >= nested_until {
            let x = (ui.max_rect().left() + ICON_X).floor() + 0.5;
            let rail = Stroke::new(1.0, ctx.p.tree_guide);
            ui.painter().vline(x, rail_top..=cur_y, rail);
            rail_open = false;
        }
        if matches!(rows[i].kind, TimelineRowKind::User { .. }) {
            turn_start_secs = rows[i].ts_secs;
        } else if turn_start_secs.is_none() {
            turn_start_secs = rows[i].ts_secs;
        }
        let spacing = Spacing::of(&rows[i].kind);
        let is_marker = matches!(rows[i].kind, TimelineRowKind::Marker { .. } | TimelineRowKind::Compaction { .. });
        if i < hidden_until && !is_marker {
            i += 1;
            continue;
        }
        if ctx.opts.display == ChatDisplay::CollapseTurns
            && i >= hidden_until
            && let Some(reply) = folded_until(rows, i, ctx.live)
        {
            let gap = Spacing::User.gap_to(Spacing::Activity, &ctx.opts);
            let header_top = cur_y + gap;
            let offscreen = header_top + turn_header_h < clip.top() - 160.0
                || header_top > clip.bottom() + 160.0;
            let open = if offscreen {
                let open_now = match recall_turn_open(rows[i - 1].id) {
                    Some(v) => v,
                    None => rows[i..reply].iter().any(|row| {
                        matches!(row.kind, TimelineRowKind::ToolCall { expanded: true, .. })
                    }),
                };
                if !open_now {
                    skipped_space += gap + turn_header_h;
                    cur_y = header_top + turn_header_h;
                    hidden_until = reply;
                    if ctx.wanted.is_some_and(|id| rows[i..reply].iter().any(|row| row.id == id)) {
                        ctx.wanted_top.set(Some(header_top));
                    }
                    previous = Some(Spacing::Activity);
                    continue;
                }
                if skipped_space + gap > 0.0 {
                    ui.add_space(skipped_space + gap);
                    skipped_space = 0.0;
                }
                show_turn_header(ui, rows[i - 1].id, &rows[i..reply], ctx)
            } else {
                if skipped_space + gap > 0.0 {
                    ui.add_space(skipped_space + gap);
                    skipped_space = 0.0;
                }
                show_turn_header(ui, rows[i - 1].id, &rows[i..reply], ctx)
            };
            cur_y = ui.cursor().top();
            if open {
                nested_until = reply;
                rail_top = cur_y;
                rail_open = true;
            } else {
                hidden_until = reply;
                if ctx.wanted.is_some_and(|id| rows[i..reply].iter().any(|row| row.id == id)) {
                    ctx.wanted_top.set(Some(header_top));
                }
            }
            previous = Some(Spacing::Activity);
            if i < hidden_until {
                continue;
            }
        }
        let jumping = ctx.execution_jump.get() == Some(rows[i].id);
        let selected = ctx.execution_selection.get() == Some(rows[i].id);
        let measured = ctx.opts.rich_turn_footer && !rows[i].turn_metrics.is_empty();
        if !selected && !measured && hidden_by_steps(&rows[i].kind, ctx.opts.agent_steps) {
            i += 1;
            continue;
        }
        let gap = previous.map_or(0.0, |prev| prev.gap_to(spacing, &ctx.opts));
        previous = Some(spacing);

        let nested = i < nested_until;
        let last_h = rows[i].last_height;
        let row_top = cur_y + gap;
        let can_cull_cold = !nested && !jumping && sent != Some(i) && !ctx.find_active;
        let cold_offscreen = last_h == 0.0
            && can_cull_cold
            && (row_top > clip.bottom() + 160.0 || row_top < clip.top() - 160.0);
        let estimate = cold_offscreen && i < tail_start
            && !(measure_offscreen
                && !aside
                && cold_measured < COLD_ROWS_PER_FRAME
                && (is_untimed() || cold_start.elapsed() < COLD_ROW_BUDGET));
        let (cull_h, precomputed_shown, is_cold_skip) = if last_h > 4.0 {
            (last_h, None, false)
        } else if estimate {
            let shown = grouped_row_count(rows, i, ctx);
            let height = estimates.height(&rows[i..i + shown]);
            let is_above = row_top + height < clip.top() - 160.0;
            if aside && (is_above || row_top > clip.bottom() + 160.0) {
                if is_above && cold.len() == COLD_ROWS_PER_FRAME {
                    cold.pop_front();
                }
                if cold.len() < COLD_ROWS_PER_FRAME {
                    let turn = Turn { start_secs: turn_start_secs, is_latest: latest_footer == Some(i) };
                    cold.push_back((i, turn, is_above.then_some(height)));
                }
            }
            (height, Some(shown), true)
        } else {
            if cold_offscreen {
                cold_measured += 1;
            }
            (0.0, None, false)
        };
        if !nested && !jumping
            && sent != Some(i)
            && cull_h > 4.0
            && (row_top + cull_h < clip.top() - 160.0 || row_top > clip.bottom() + 160.0)
        {
            if is_cold_skip {
                cold_skipped = true;
            }
            let shown = precomputed_shown.unwrap_or_else(|| grouped_row_count(rows, i, ctx));
            if ctx.find_active && shown == 1 {
                let area = Rect::from_min_size(Pos2::new(origin_x, row_top), Vec2::new(avail_w, cull_h));
                find::skip_row(rows[i].id, area);
            }
            if row_top + cull_h >= clip.top() - 900.0
                && row_top <= clip.bottom() + 900.0
                && let TimelineRowKind::Assistant { md, .. } = &rows[i].kind
                && md.has_image_blocks()
            {
                crate::media::prefetch_markdown_images(
                    ui.ctx(),
                    md,
                    ctx.cwd,
                    ctx.images(),
                    ui.pixels_per_point(),
                );
            }
            last = Some((rows[i].id, row_top));
            if ctx.first.get().is_none() && row_top + cull_h > clip.top() {
                ctx.first.set(last);
            }
            if ctx.wanted.is_some_and(|id| rows[i..i + shown].iter().any(|row| row.id == id)) {
                ctx.wanted_top.set(Some(row_top));
            }
            ctx.anchor.note(rows[i].id, row_top);
            skipped_space += gap + cull_h;
            cur_y = row_top + cull_h;
            i += shown;
            continue;
        }

        if skipped_space + gap > 0.0 {
            ui.add_space(skipped_space + gap);
            skipped_space = 0.0;
        }
        let top = ui.cursor().top();
        if jumping {
            let row = &mut rows[i];
            if let TimelineRowKind::ToolCall { expanded, .. } | TimelineRowKind::Reasoning { expanded, .. } = &mut row.kind {
                *expanded = true;
                remember_flag(&open_key(row.id), true);
            }
            ui.scroll_to_rect(Rect::from_min_size(Pos2::new(origin_x, top), Vec2::splat(1.0)), Some(Align::Center));
        }
        let flying = (sent == Some(i)).then(|| motion::mark(ui));
        let turn = Turn {
            start_secs: turn_start_secs,
            is_latest: latest_footer == Some(i),
        };
        // What flies or is only measured is not kept.
        let live = jumping || flying.is_some() || cold_offscreen;
        let has_images = match &rows[i].kind {
            TimelineRowKind::Assistant { md, .. } => md.has_image_blocks(),
            TimelineRowKind::User { text, images, .. } => !images.is_empty() || text.contains("!["),
            TimelineRowKind::Reasoning { md, .. } => md.has_image_blocks(),
            TimelineRowKind::ToolCall { expanded: true, .. } => true,
            _ => false,
        };
        let img_gen = if has_images { crate::media::inline_preview_generation() } else { 0 };
        let is_user = matches!(rows[i].kind, TimelineRowKind::User { .. });
        let ctx_open = is_user && recall_context_open(rows[i].id);
        let bubble_pct = if is_user {
            u64::from(ctx.opts.user_bubble_percent)
        } else {
            0
        };
        let mut row_key = u64::from(turn.is_latest)
            | (u64::from(nested) << 1)
            | (u64::from(ctx.live) << 2)
            | ((img_gen & ((1u64 << 45) - 1)) << 3)
            | (bubble_pct << 48)
            | (u64::from(ctx_open) << 57)
            | (u64::from(selected) << 58);
        if ctx.find_key != 0 {
            row_key ^= ctx.find_key.rotate_left(17);
        }
        if is_user && ctx.turn_navigation {
            row_key |= 1 << 55;
        } else if ctx.fork_turn && matches!(rows[i].kind, TimelineRowKind::Assistant { .. }) {
            row_key |= 1 << 56;
        }
        let part = Part {
            live: live || ctx.find_key != 0 || matches!(rows[i].kind, TimelineRowKind::Compaction { .. }),
            key: row_key,
            // The first row of a turn also shows a summary of those below it.
            fresh_below: if turn_start == Some(i) { f32::NEG_INFINITY } else { changed.saturating_sub(i) as f32 },
            ..Part::new(Pane::Conversation, ui.scope_id().with(("row", rows[i].id)))
        };
        let next_row = |ui: &mut Ui| {
            pane::row(ui, part, |ui| {
                show_next_row(ui, rows, i, ctx, running, nested, turn) as f32
            }) as usize
        };
        let shown = if nested {
            let area = ui.available_rect_before_wrap();
            let area = area.with_min_x(area.left() + LABEL_X);
            let nested = egui::UiBuilder::new().max_rect(area);
            ui.scope_builder(nested, next_row).inner
        } else {
            next_row(ui)
        };
        if let Some(from) = flying
            && let Some(transform) = motion::sent_transform(ctx.agent_id, Pos2::new(ui.max_rect().right(), top))
        {
            motion::shift(ui, from, transform, ui.clip_rect());
        }
        cur_y = ui.cursor().top();
        last = Some((rows[i].id, top));
        if ctx.first.get().is_none() && cur_y > clip.top() {
            ctx.first.set(last);
        }
        if ctx.wanted.is_some_and(|id| rows[i..i + shown].iter().any(|row| row.id == id)) {
            ctx.wanted_top.set(Some(top));
        }
        ctx.anchor.note(rows[i].id, top);
        i += shown;
        if rail_open && i >= nested_until {
            let x = (ui.max_rect().left() + ICON_X).floor() + 0.5;
            let rail = Stroke::new(1.0, ctx.p.tree_guide);
            ui.painter().vline(x, rail_top..=cur_y, rail);
            rail_open = false;
        }
    }
    if rail_open {
        let x = (ui.max_rect().left() + ICON_X).floor() + 0.5;
        let rail = Stroke::new(1.0, ctx.p.tree_guide);
        ui.painter().vline(x, rail_top..=cur_y, rail);
    }
    if skipped_space > 0.0 {
        ui.add_space(skipped_space);
    }
    // From the view outwards, so that scrolling meets known heights.
    let above = cold.iter().rev().filter(|(.., estimate)| estimate.is_some());
    let below = cold.iter().filter(|(.., estimate)| estimate.is_none());
    let start = crate::time::Instant::now();
    for &(i, turn, estimate) in above.chain(below) {
        let is_late = !is_untimed() && start.elapsed() >= COLD_ROW_BUDGET;
        if is_late || ctx.execution_jump.get().is_some() {
            break;
        }
        // Below the view, so that nothing of it shows.
        let at = Pos2::new(origin_x, clip.bottom() + 320.0);
        let room = Rect::from_min_size(at, Vec2::new(avail_w, f32::INFINITY));
        let builder = egui::UiBuilder::new().id_salt(("aside", rows[i].id)).max_rect(room);
        let mut hidden = ui.new_child(builder);
        show_next_row(&mut hidden, rows, i, ctx, running, false, turn);
        if let Some(estimate) = estimate {
            let grown = hidden.cursor().top() - at.y - estimate;
            ctx.anchor.later.set(ctx.anchor.later.get() + grown);
        }
    }
    if cold_skipped {
        crate::render_cache::mark_dynamic_animation();
        ui.ctx().request_repaint();
    }
    // With all rows above the view, someone reads the request below them.
    if ctx.first.get().is_none() {
        ctx.first.set(last);
    }

    if running {
        if !rows.is_empty() {
            ui.add_space(ctx.opts.message_gap);
        }
        let now_secs = if ctx.now_secs > 0 {
            ctx.now_secs
        } else {
            jiff::Timestamp::now().as_second()
        };
        let elapsed_secs = turn_start_secs.map(|start| now_secs.saturating_sub(start).max(0));
        let quiet_secs = ctx.quiet_secs.or_else(|| {
            let last_ts = rows.last().and_then(|r| r.ts_secs).or(turn_start_secs)?;
            Some(now_secs.saturating_sub(last_ts).max(0))
        });
        show_working(ui, ctx, elapsed_secs, quiet_secs);
    }
    cold_skipped
}

/// Whether frames must not depend on how fast the computer is.
fn is_untimed() -> bool {
    #[cfg(feature = "bench")]
    if crate::bench::is_digest() {
        return true;
    }
    cfg!(test)
}

/// Dimensions shared by all unmeasured rows in one layout pass.
struct Estimates {
    row_h: f32,
    line_h: f32,
    bubble_w: f32,
    bubble_chars: f32,
    chars: f32,
    expand_reasoning: bool,
}

impl Estimates {
    fn new(avail_w: f32, row_h: f32, opts: &TimelineOpts) -> Self {
        let bubble_w = user_bubble_width(avail_w, opts.user_bubble_percent);
        let chars = (avail_w / (opts.content_font_size * 0.56).max(6.0)).max(20.0);
        Self {
            row_h,
            line_h: (opts.content_font_size * 1.45).max(16.0),
            bubble_w,
            bubble_chars: (chars * (bubble_w / avail_w.max(1.0))).max(16.0),
            chars,
            expand_reasoning: opts.auto_expand_reasoning,
        }
    }

    fn text(&self, text: &str, chars: f32) -> f32 {
        let mut lines = 0;
        let mut start = 0;
        for end in memchr::memchr_iter(b'\n', text.as_bytes()).chain([text.len()]) {
            let bytes = (end - start) as f32;
            lines += if bytes <= chars { 1 } else { (bytes / chars).ceil() as usize };
            if lines >= 120 {
                break;
            }
            start = end + 1;
        }
        lines as f32 * self.line_h
    }

    fn height(&self, rows: &[TimelineRow]) -> f32 {
        let row_h = self.row_h;
        if rows.len() > 1 {
            let expanded = rows
                .iter()
                .filter(|r| matches!(r.kind, TimelineRowKind::ToolCall { expanded: true, .. }))
                .count();
            return row_h + expanded as f32 * 96.0;
        }
        match &rows[0].kind {
            TimelineRowKind::User { text, images, .. } => {
                let (user_text, context) = super::messages::split_hexu_ui_context(text);
                let body = if user_text.is_empty() {
                    0.0
                } else {
                    self.text(user_text, self.bubble_chars)
                };
                let ctx_h = if context.is_some() {
                    if user_text.is_empty() { 28.0 } else { 36.0 }
                } else {
                    0.0
                };
                let img_h = if images.is_empty() {
                    0.0
                } else if images.len() == 1 {
                    160.0 + if user_text.is_empty() { 0.0 } else { 8.0 }
                } else {
                    let per_row = (self.bubble_w / 140.0).floor().max(1.0) as usize;
                    let img_rows = images.len().div_ceil(per_row);
                    img_rows as f32 * 96.0 + if user_text.is_empty() { 0.0 } else { 8.0 }
                };
                body + ctx_h + img_h + 26.0 + ui_row(FOOTER_HEIGHT)
            }
            TimelineRowKind::Assistant { md, .. } => {
                if let Some(card) = crate::state::parse_goal_timeline_card(&md.source) {
                    let mut h = 44.0;
                    if let Some(body) = card.body {
                        h += 6.0 + self.text(body, (self.chars - 6.0).max(16.0));
                    }
                    if let Some(detail) = card.detail {
                        h += 4.0 + self.text(detail, (self.chars - 6.0).max(16.0));
                    }
                    if let Some(rem) = card.remainder {
                        h += 10.0 + self.text(rem, self.chars);
                    }
                    let img_h = md.image_block_count().min(4) as f32 * 360.0;
                    (h + img_h + ui_row(FOOTER_HEIGHT) + 8.0).max(52.0)
                } else {
                    let img_h = md.image_block_count().min(4) as f32 * 360.0;
                    (self.text(&md.source, self.chars) + img_h + ui_row(FOOTER_HEIGHT) + 8.0).max(44.0)
                }
            }
            TimelineRowKind::Reasoning { md, expanded } => {
                if *expanded || self.expand_reasoning {
                    row_h + self.text(&md.source, self.chars * 0.95) + 12.0
                } else {
                    row_h
                }
            }
            TimelineRowKind::ToolCall { expanded, .. } => {
                if *expanded { row_h + 120.0 } else { row_h }
            }
            TimelineRowKind::Todo { items } => (36.0 + items.len() as f32 * 24.0).max(48.0),
            TimelineRowKind::Error { message } | TimelineRowKind::Notification { message, .. } => {
                (self.text(message, self.chars * 0.9) + 24.0).max(40.0)
            }
            TimelineRowKind::Marker { .. } | TimelineRowKind::Compaction { .. } => 28.0,
        }
    }
}

/// Number of consecutive rows consumed by a non-nested row at `i` (matches `show_next_row`).
fn grouped_row_count(rows: &[TimelineRow], i: usize, ctx: &RowContext<'_>) -> usize {
    if !matches!(rows[i].kind, TimelineRowKind::ToolCall { .. }) {
        return 1;
    }
    let selected = ctx.execution_selection.get();
    let groupable = |row: &&TimelineRow| {
        selected != Some(row.id) && (!ctx.opts.rich_turn_footer || row.turn_metrics.is_empty())
    };
    let count = match ctx.opts.agent_steps {
        Some(AgentStepsLevel::Simple) => return 1,
        Some(AgentStepsLevel::Standard) => {
            rows[i..].iter().take_while(groupable).take_while(|r| is_work_card_tool(r)).count()
        }
        Some(AgentStepsLevel::Detailed) | None => {
            if ctx.opts.display != ChatDisplay::Full {
                rows[i..]
                    .iter()
                    .take_while(groupable)
                    .take_while(|row| matches!(row.kind, TimelineRowKind::ToolCall { .. }))
                    .count()
            } else {
                1
            }
        }
    };
    count.max(1)
}

/// Whether the agent steps level leaves a row out of the conversation.
fn hidden_by_steps(kind: &TimelineRowKind, level: Option<AgentStepsLevel>) -> bool {
    match level {
        Some(AgentStepsLevel::Simple) => matches!(
            kind,
            TimelineRowKind::ToolCall { .. }
                | TimelineRowKind::Reasoning { .. }
                | TimelineRowKind::Todo { .. }
        ),
        Some(AgentStepsLevel::Standard) => matches!(kind, TimelineRowKind::Reasoning { .. }),
        Some(AgentStepsLevel::Detailed) | None => false,
    }
}

/// The turn a row is part of.
#[derive(Clone, Copy)]
struct Turn {
    start_secs: Option<i64>,
    /// This row hosts the latest reply details.
    is_latest: bool,
}

/// Shows the row at `i`, or the run of tool calls that starts there. Returns how many rows that was.
fn show_next_row(
    ui: &mut Ui,
    rows: &mut [TimelineRow],
    i: usize,
    ctx: &RowContext<'_>,
    running: bool,
    nested: bool,
    turn: Turn,
) -> usize {
    match ctx.opts.agent_steps {
        // Its tool calls are hidden.
        Some(AgentStepsLevel::Simple) => {}
        Some(AgentStepsLevel::Standard) => {
            if !nested && is_work_card_tool(&rows[i]) {
                let count = grouped_row_count(rows, i, ctx);
                if count > 1 {
                    let top = ui.cursor().top();
                    let clip = ui.clip_rect();
                    let last_h = rows[i].last_height;
                    if last_h > 4.0
                        && (top + last_h < clip.top() - 160.0 || top > clip.bottom() + 160.0)
                    {
                        ui.add_space(last_h);
                    } else {
                        show_work_card(ui, &mut rows[i..i + count], ctx);
                        rows[i].last_height = (ui.cursor().top() - top).max(0.5);
                    }
                    return count;
                }
            }
        }
        Some(AgentStepsLevel::Detailed) | None => {
            if ctx.opts.display != ChatDisplay::Full && !nested {
                let count = grouped_row_count(rows, i, ctx);
                if count > 1 {
                    let top = ui.cursor().top();
                    let clip = ui.clip_rect();
                    let last_h = rows[i].last_height;
                    if last_h > 4.0
                        && (top + last_h < clip.top() - 160.0 || top > clip.bottom() + 160.0)
                    {
                        ui.add_space(last_h);
                    } else {
                        show_tool_group(ui, &mut rows[i..i + count], ctx);
                        rows[i].last_height = (ui.cursor().top() - top).max(0.5);
                    }
                    return count;
                }
            }
        }
    }
    let measured = ctx.opts.rich_turn_footer && !rows[i].turn_metrics.is_empty();
    let ends_turn = measured || !rows.get(i + 1).is_some_and(|next| {
        matches!(
            next.kind,
            TimelineRowKind::Assistant { .. }
                | TimelineRowKind::Todo { .. }
                | TimelineRowKind::ToolCall { .. }
                | TimelineRowKind::Reasoning { .. }
        )
    });
    let last = i + 1 == rows.len();
    let row = &mut rows[i];
    let top = ui.cursor().top();
    let clip = ui.clip_rect();
    let jumping = ctx.execution_jump.get() == Some(row.id);
    if !jumping
        && row.last_height > 4.0
        && (top + row.last_height < clip.top() - 160.0 || top > clip.bottom() + 160.0)
    {
        if ctx.find_active {
            let area = Rect::from_min_size(ui.cursor().min, Vec2::new(ui.available_width(), row.last_height));
            find::skip_row(row.id, area);
        }
        ui.add_space(row.last_height);
    } else {
        let worked_secs = match (turn.start_secs, row.ts_secs) {
            (Some(start), Some(end)) if end > start => Some(end - start),
            _ => None,
        };
        show_row(ui, row, ctx, measured || (ends_turn && !(last && running)), worked_secs, turn.is_latest);
        if matches!(row.kind, TimelineRowKind::User { .. }) {
            let downstream = &rows[i + 1..];
            let end = downstream.iter().position(|row| matches!(row.kind, TimelineRowKind::User { .. }));
            let turn_rows = &downstream[..end.unwrap_or(downstream.len())];
            crate::ui::turn_changes::show(ui, ctx.p, rows[i].id, ctx.cwd.unwrap_or_default(), turn_rows);
            let active = end.is_none() && ctx.live;
            let folds = ctx.opts.display == ChatDisplay::CollapseTurns && folded_until(rows, i + 1, ctx.live).is_some();
            let above = ui.cursor().top();
            match execution_timeline::show(
                ui, ctx.p, &rows[i], turn_rows, active, ctx.opts.tool_icons,
                jumping,
            ) {
                execution_timeline::Action::Jump(row) => {
                    remember(&turn_key(rows[i].id), true);
                    ctx.execution_selection.set(Some(row));
                    ctx.execution_jump.set(Some(row));
                    ctx.toggled.set(true);
                }
                execution_timeline::Action::Close => {
                    if ctx.execution_selection.get().is_some_and(|id| turn_rows.iter().any(|row| row.id == id)) {
                        ctx.execution_selection.set(None);
                    }
                    ctx.toggled.set(true);
                }
                execution_timeline::Action::Open => ctx.toggled.set(true),
                execution_timeline::Action::None => {}
            }
            if ui.cursor().top() > above && !folds {
                ui.add_space(gap_below_steps(turn_rows, &ctx.opts));
            }
        }
        rows[i].last_height = (ui.cursor().top() - top).max(0.5);
    }
    1
}

/// The row a finished turn folds into. Returns whether the turn is open.
fn show_turn_header(
    ui: &mut Ui,
    user_row: u64,
    folded: &[TimelineRow],
    ctx: &RowContext<'_>,
) -> bool {
    let key = turn_key(user_row);
    let (mut calls, mut failed, mut unfinished, mut messages) = (0, 0, 0, 0);
    let mut reading = false;
    for row in folded {
        match &row.kind {
            TimelineRowKind::ToolCall {
                status,
                error,
                expanded,
                ..
            } => {
                calls += 1;
                let is_failed =
                    status == "failed" || error.as_deref().is_some_and(|s| !s.trim().is_empty());
                failed += usize::from(is_failed);
                if !is_failed && is_tool_running_status(status) {
                    unfinished += 1;
                }
                reading |= expanded;
            }
            TimelineRowKind::Assistant { .. } => messages += 1,
            _ => {}
        }
    }
    // A turn that ends while one of its calls is open stays open.
    let mut open = recall(&key).unwrap_or(reading);
    let label = match (calls, messages) {
        (0, _) => plural(messages, "message"),
        (_, 0) => plural(calls, "tool call"),
        _ => format!("{}, {}", plural(calls, "tool call"), plural(messages, "message")),
    };
    let header = RowHeader {
        icon: Icon::Summary,
        label: &label,
        note: &tool_counts(0, failed, unfinished),
        summary: "",
        is_path: false,
        diff_stats: (0, 0),
        running: false,
        running_badge: None,
        failed: false,
        interrupted: false,
    };
    if row_header(ui, ctx, &header, open, false, false).clicked() {
        open = !open;
        remember(&key, open);
        ctx.toggled.set(true);
    }
    open
}

fn show_row(
    ui: &mut Ui,
    row: &mut TimelineRow,
    ctx: &RowContext<'_>,
    with_footer: bool,
    worked_secs: Option<i64>,
    latest: bool,
) {
    let p = ctx.p;
    match &mut row.kind {
        TimelineRowKind::User { text, images, .. } => {
            find::enter_row(Some(row.id));
            show_user_message(ui, row.id, text, images, &row.time, ctx);
            find::enter_row(None);
        }
        TimelineRowKind::Assistant { md, message_id } => {
            let top = ui.cursor().left_top();
            let width = ui.available_width();
            find::enter_row(Some(row.id));
            let selection = if let Some(card) = crate::state::parse_goal_timeline_card(&md.source) {
                show_assistant_goal_card(ui, row.id, &card, ctx)
            } else if let Some(card) = crate::ui::file_delivery_card::parse(&md.source) {
                let cwd = ctx.cwd.filter(|cwd| !cwd.trim().is_empty());
                if crate::ui::file_delivery_card::show(ui, p, &card, cwd.is_some() && !cfg!(target_arch = "wasm32"))
                    && let Some(cwd) = cwd
                {
                    *ctx.action.borrow_mut() = Some(TimelineAction::DownloadArtifact {
                        cwd: cwd.to_owned(), path: card.path.into_owned(),
                    });
                }
                None
            } else {
                md.render_with_images(ui, p, ctx.md_style(), ctx.cwd, None, Some(ctx.images()));
                md.active_selection_text(ui, ctx.agent_id)
            };
            find::enter_row(None);
            if ctx.opts.quote_actions {
                let body = Rect::from_min_max(top, Pos2::new(top.x + width, ui.cursor().top()));
                let row_quote = AssistantQuote::row_id(ui, ctx.agent_id, row.id);
                AssistantQuote::observe_row(ui, row_quote, body, ctx.agent_id);
                if let Some(selected) = selection {
                    AssistantQuote::set_markdown_selection(ui, row_quote, selected);
                }
            }
            if with_footer {
                ui.add_space(6.0);
                show_message_footer(
                    ui, ctx, row.id, &md.source, &row.time, worked_secs, latest,
                    &row.turn_metrics, message_id.as_deref(),
                );
            }
        }
        TimelineRowKind::Reasoning { md, expanded } => {
            show_reasoning(ui, row.id, md, expanded, ctx);
        }
        TimelineRowKind::ToolCall { .. } => {
            if ctx.execution_selection.get() == Some(row.id) || !hidden_by_steps(&row.kind, ctx.opts.agent_steps) {
                show_tool_call(ui, row, ctx);
            }
        }
        TimelineRowKind::Todo { items } => show_todo(ui, items, ctx),
        TimelineRowKind::Error { message } => {
            notice(ui, p, Icon::CircleAlert, Tone::Danger, message);
        }
        TimelineRowKind::Notification { level, message } => {
            let (icon, tone) = match level.as_str() {
                "error" => (Icon::CircleAlert, Tone::Danger),
                "warning" => (Icon::TriangleAlert, Tone::Warning),
                "success" => (Icon::CircleCheck, Tone::Success),
                _ => (Icon::Info, Tone::Info),
            };
            notice(ui, p, icon, tone, message);
        }
        TimelineRowKind::Marker { icon, text } => show_marker(ui, p, *icon, text),
        TimelineRowKind::Compaction { status, trigger, pre_tokens } => {
            if crate::ui::turn_navigation::show_compaction(
                ui, p, row.id, status, trigger.as_deref(), *pre_tokens, &row.time,
            ) {
                ctx.toggled.set(true);
            }
        }
    }
    if !ctx.message_slot.is_empty()
        && matches!(row.kind, TimelineRowKind::User { .. } | TimelineRowKind::Assistant { .. })
        && let Some(event) = ui.push_id(("message_slot", row.id), |ui| {
            crate::plugin_slots::show(ui, p, ctx.message_slot)
        }).inner
    {
        ctx.action.replace(Some(super::TimelineAction::PluginSlot(event)));
    }
    if ctx.opts.rich_turn_footer && !row.turn_metrics.is_empty()
        && !matches!(row.kind, TimelineRowKind::Assistant { .. })
    {
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            show_metrics_button(ui, ctx, row.id, &row.turn_metrics, latest && !ctx.live);
            ui.add(egui::Label::new(time_text(ctx.p, &metric_summary(ctx, &row.turn_metrics))).truncate());
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::tests::tool_row;
    use crate::config::ContentWidthPreset;
    use serde_json::json;

    #[test]
    fn text_estimates_keep_empty_lines_and_stop_after_120_wrapped_lines() {
        let estimates = Estimates {
            row_h: 24.0, line_h: 18.5, bubble_w: 100.0, bubble_chars: 16.0, chars: 20.0, expand_reasoning: false,
        };
        for chars in [16.0, 18.75, 32.0, 127.1] {
            for text in ["", "\n", "x\r\ny\n", &"a\n".repeat(150), &"α日🙂".repeat(500)] {
                let mut count = 0;
                for line in text.split('\n') {
                    count += (line.len() as f32 / chars).ceil().max(1.0) as usize;
                    if count >= 120 {
                        break;
                    }
                }
                assert_eq!(estimates.text(text, chars), count as f32 * estimates.line_h);
            }
        }
    }

    #[test]
    fn a_folded_turn_shows_all_messages_it_ended_with() {
        let rows = |items: &[serde_json::Value]| {
            let mut tl = crate::state::AgentTimeline::new("agent");
            for item in items {
                tl.push_item(serde_json::from_value(item.clone()).expect("item"), "", None);
            }
            tl.rows
        };
        let user = json!({"type": "user_message", "text": "Go"});
        let call = json!({"type": "tool_call", "callId": "c", "name": "Bash", "status": "completed"});
        let says = |id: &str| json!({"type": "assistant_message", "text": id, "messageId": id});
        let fold = |items: &[serde_json::Value]| folded_until(&rows(items), 1, false);
        assert_eq!(fold(&[user.clone(), says("a"), call.clone(), says("b"), says("c")]), Some(3));
        assert_eq!(fold(&[user.clone(), says("a"), call.clone(), says("b"), call]), Some(3));
        assert_eq!(fold(&[user, says("a"), says("b")]), None);
    }

    #[test]
    fn agent_steps_hide_what_their_level_leaves_out() {
        let call = tool_row("read").kind;
        let todo = TimelineRowKind::Todo { items: Vec::new() };
        let error = TimelineRowKind::Error { message: String::new() };
        let hidden = |level| [&call, &todo, &error].map(|kind| hidden_by_steps(kind, level));
        assert_eq!(hidden(Some(AgentStepsLevel::Simple)), [true, true, false]);
        assert_eq!(hidden(Some(AgentStepsLevel::Standard)), [false; 3]);
        assert_eq!(hidden(Some(AgentStepsLevel::Detailed)), [false; 3]);
        assert_eq!(hidden(None), [false; 3]);
    }

    #[test]
    fn text_below_the_steps_of_a_turn_gets_the_gap_of_a_message() {
        let mut opts = TimelineOpts {
            content_width: ContentWidthPreset::Default,
            user_bubble_percent: 60,
            content_font_size: 15.0,
            code_font_size: 12.0,
            auto_expand_reasoning: false,
            display: ChatDisplay::Full,
            message_gap: 12.0,
            tool_gap: 2.0,
            agent_steps: None,
            tool_icons: true,
            open_failed_calls: false,
            block_details_panel: false,
            rich_turn_footer: false,
            quote_actions: false,
        };
        let error = TimelineRow { kind: TimelineRowKind::Error { message: String::new() }, ..tool_row("read") };
        let rows = [tool_row("read"), error];
        assert_eq!(gap_below_steps(&rows, &opts), 0.0);
        assert_eq!(gap_below_steps(&rows[1..], &opts), 10.0);
        // The call is hidden, so the text is next.
        opts.agent_steps = Some(AgentStepsLevel::Simple);
        assert_eq!(gap_below_steps(&rows, &opts), 10.0);
        assert_eq!(gap_below_steps(&[], &opts), 0.0);
    }

    #[test]
    fn open_folded_turn_still_draws_tree_guide_rail_when_trailing_row_is_hidden() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        let mut tl = crate::state::AgentTimeline::new("agent-0");
        tl.loaded = true;
        tl.push_item(
            serde_json::from_value(json!({"type": "user_message", "text": "Inspect"})).unwrap(),
            "2026-12-31T01:00:00Z",
            Some(1),
        );
        let user_id = tl.rows[0].id;
        tl.push_item(
            serde_json::from_value(json!({"type": "tool_call", "callId": "c1", "name": "Read", "status": "completed"})).unwrap(),
            "2026-12-31T01:00:01Z",
            Some(2),
        );
        tl.push_item(
            serde_json::from_value(json!({"type": "reasoning", "text": "Thinking through details"})).unwrap(),
            "2026-12-31T01:00:02Z",
            Some(3),
        );
        tl.push_item(
            serde_json::from_value(json!({"type": "assistant_message", "text": "All done", "messageId": "m1"})).unwrap(),
            "2026-12-31T01:00:03Z",
            Some(4),
        );
        let key = turn_key(user_id);
        remember(&key, true);
        state.timelines.insert("agent-0".into(), tl);

        let opts = TimelineOpts {
            content_width: ContentWidthPreset::Default,
            user_bubble_percent: 75,
            content_font_size: 14.0,
            code_font_size: 12.0,
            auto_expand_reasoning: false,
            display: ChatDisplay::CollapseTurns,
            message_gap: 12.0,
            tool_gap: 4.0,
            agent_steps: Some(AgentStepsLevel::Standard),
            tool_icons: true,
            open_failed_calls: false,
            block_details_panel: false,
            rich_turn_footer: false,
            quote_actions: false,
        };
        let p = state.palette;
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 500.0))),
                ..Default::default()
            },
            |ui| {
                super::super::show_timeline_for(ui, &mut state, opts, "agent-0".into(), None, true);
            },
        );
        out.textures_delta.clear();
        crate::session::forget(&key);

        let has_rail = out.shapes.iter().any(|clipped| match &clipped.shape {
            egui::Shape::LineSegment { points, stroke } => {
                stroke.color == p.tree_guide
                    && (points[0].x - points[1].x).abs() < 0.5
                    && (points[1].y - points[0].y).abs() > 8.0
            }
            _ => false,
        });
        assert!(has_rail, "expected tree_guide rail to be painted when trailing reasoning row is hidden");
    }
}
