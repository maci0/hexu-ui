mod goal;
mod tasks;

pub(crate) use goal::{
    AgentGoal, GoalCardKind, GoalCommand, GoalPhase, GoalTimelineCard,
    goal_from_snapshot_metadata, parse_goal_timeline_card,
};
pub(crate) use tasks::TaskStatus;
pub(super) use tasks::is_task_tool_name;

#[cfg(test)]
mod tests;

use super::UserImage;
use super::attachments::merge_user_images;
use crate::client::{LiveItem, TimelinePage};
use crate::diff_cache::{FNV_OFFSET, fnv_bytes};
use crate::display::{
    SUMMARY_LENGTH, capitalize, clock_time_from_timestamp, provider_label, single_line_summary,
};
use crate::icons::Icon;
use crate::markdown::{CachedMarkdown, first_text};
use crate::protocol::{AgentMetric, TimelineCursor, TimelineItem, TodoItem, ToolCallDetail};
use crate::session::recall;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use crate::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub enum TimelineRowKind {
    User {
        text: String,
        images: Vec<UserImage>,
        /// The id it was sent from here with, until the daemon has it in the history.
        sent: Option<String>,
    },
    Assistant {
        md: CachedMarkdown,
        /// Text with another id is another message.
        message_id: Option<String>,
    },
    Reasoning {
        md: CachedMarkdown,
        expanded: bool,
    },
    ToolCall {
        call_id: String,
        name: String,
        status: String,
        summary: String,
        // Keep the many optional detail fields out of the stride of every timeline row.
        detail: Option<Box<ToolCallDetail>>,
        error: Option<String>,
        timing: ToolTiming,
        /// Lines added and removed, for edits.
        diff_stats: (usize, usize),
        expanded: bool,
    },
    Todo {
        items: Vec<TodoItem>,
    },
    Error {
        message: String,
    },
    Notification {
        level: String,
        message: String,
    },
    Compaction {
        status: String,
        trigger: Option<String>,
        pre_tokens: Option<u64>,
    },
    /// A note between two rules, such as an account switch.
    Marker {
        icon: Icon,
        text: String,
    },
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ToolTiming {
    pub start_ms: Option<i64>,
    pub last_update_ms: Option<i64>,
    pub finish_ms: Option<i64>,
}

/// Whether a tool call status string represents an active in-progress execution.
pub(crate) fn is_tool_running_status(status: &str) -> bool {
    crate::core_services::activity_presentation().is_active(status)
}

/// Whether a tool call executes a shell or foreground command.
pub(crate) fn is_shell_tool_call(name: &str, detail: Option<&ToolCallDetail>) -> bool {
    if detail.is_some_and(|d| {
        matches!(d.kind.as_str(), "shell" | "worktree_setup")
            || d.command.as_deref().is_some_and(|c| !c.trim().is_empty())
    }) {
        return true;
    }
    matches!(
        name.trim().to_ascii_lowercase().as_str(),
        "shell"
            | "bash"
            | "sh"
            | "zsh"
            | "fish"
            | "run command"
            | "run_command"
            | "exec command"
            | "exec_command"
            | "execute command"
            | "execute_command"
            | "worktree setup"
            | "worktree_setup"
            | "terminal"
    )
}

impl ToolTiming {
    fn observe(&mut self, status: &str, at_ms: Option<i64>, changed: bool) {
        let phase = crate::core_services::activity_presentation().classify_tool_phase(status);
        if phase.is_active() {
            self.start_ms = self.start_ms.or(at_ms);
            if changed || self.last_update_ms.is_none() {
                self.last_update_ms = at_ms.or(self.last_update_ms);
            }
        } else if phase.is_terminal() {
            self.finish_ms = self.finish_ms.or(at_ms);
            if changed || self.last_update_ms.is_none() {
                self.last_update_ms = at_ms.or(self.last_update_ms);
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct TimelineRow {
    pub id: u64,
    /// Local wall-clock time, with the date when it is not today.
    pub time: String,
    /// Unix timestamp in seconds, for turn duration and live working timers.
    pub ts_secs: Option<i64>,
    pub last_height: f32,
    pub kind: TimelineRowKind,
    pub turn_id: Option<String>,
    pub turn_metrics: Vec<AgentMetric>,
}

/// True if `next` continues `shown` (not all providers supply message IDs).
fn continues(shown: Option<&str>, next: Option<&str>) -> bool {
    next.is_none() || next == shown
}

fn is_delivered_prompt_call_id(call_id: &str) -> bool {
    call_id.starts_with("paseo-agent-message:")
        || call_id.starts_with("paseo-change-request:")
        || call_id.starts_with("paseo-system:")
}

/// Out-of-band rows that can land mid-stream without starting a new assistant reply.
fn is_assistant_stream_interruption(kind: &TimelineRowKind) -> bool {
    match kind {
        TimelineRowKind::Notification { .. } => true,
        TimelineRowKind::ToolCall { call_id, .. } => is_delivered_prompt_call_id(call_id),
        TimelineRowKind::Marker { icon: Icon::Plug, .. } => true,
        TimelineRowKind::Marker { icon: Icon::ArrowRightLeft, text } => {
            !text.starts_with("Switched from ")
        }
        _ => false,
    }
}

/// Row index that an incoming `AssistantMessage` chunk continues, if any.
/// Unconfirmed local sends do not interrupt a reply. Crossing an out-of-band
/// interruption requires an explicit matching provider `message_id`.
fn find_continuing_assistant_index(
    rows: &[TimelineRow],
    message_id: Option<&str>,
    turn_id: Option<&str>,
) -> Option<usize> {
    let mut idx = rows.len().checked_sub(1)?;
    let mut interrupted = false;
    while rows[idx].is_sent() || is_assistant_stream_interruption(&rows[idx].kind) {
        interrupted |= !rows[idx].is_sent();
        idx = idx.checked_sub(1)?;
    }
    let candidate = &rows[idx];
    if !candidate.turn_metrics.is_empty()
        || candidate.turn_id.as_deref().zip(turn_id).is_some_and(|(a, b)| a != b)
    {
        return None;
    }
    let TimelineRowKind::Assistant { message_id: shown, .. } = &candidate.kind else {
        return None;
    };
    let matches_id = if interrupted {
        message_id.is_some() && shown.as_deref() == message_id
    } else {
        continues(shown.as_deref(), message_id)
    };
    matches_id.then_some(idx)
}

impl TimelineRow {
    /// True if sent locally and unconfirmed in history.
    const fn is_sent(&self) -> bool {
        matches!(self.kind, TimelineRowKind::User { sent: Some(_), .. })
    }

    /// Whether `item` is this message, sent from here. Older daemons do not tell its id.
    fn is_confirmed_by(&self, item: &TimelineItem) -> bool {
        let (
            TimelineRowKind::User { text, sent: Some(id), .. },
            TimelineItem::UserMessage { text: theirs, message_id, client_message_id, .. },
        ) = (&self.kind, item)
        else {
            return false;
        };
        match client_message_id {
            Some(theirs) => theirs == id,
            None => message_id.as_ref() == Some(id) || theirs == text,
        }
    }
}

/// Where someone stopped reading a conversation.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct Reading {
    pub row: u64,
    /// Row top offset from viewport top.
    pub top: f32,
    /// How many rows were loaded.
    pub rows: usize,
}

/// The key that [`crate::session`] keeps an agent's [`Reading`] under.
pub fn reading_key(agent_id: &str) -> String {
    format!("reading/{agent_id}")
}

/// The key that [`crate::session`] keeps an open row under.
pub fn open_key(row_id: u64) -> String {
    format!("open/{row_id:016x}")
}

/// Pending scroll restoration to a [`Reading`].
#[derive(Clone, Debug)]
pub struct Restoring {
    pub reading: Reading,
    since: Option<Instant>,
    /// Where the next pass scrolls to.
    pub offset: Option<f32>,
    moved: bool,
}

#[cfg(test)]
impl Restoring {
    pub const fn for_test(reading: Reading) -> Self {
        Self {
            reading,
            since: None,
            offset: None,
            moved: false,
        }
    }
}

#[derive(Clone, Debug)]
pub struct AgentTimeline {
    pub rows: Vec<TimelineRow>,
    pub(super) revision: u64,
    pub loaded: bool,
    /// Why the history could not be loaded.
    pub error: Option<String>,
    /// Whether the view is at the end and stays there when rows are added. It does not move there
    /// by this alone, see [`Self::go_to_end`].
    pub stick_to_bottom: bool,
    /// Set until the view has moved to the end.
    pub to_end: bool,
    /// Bumped by [`Self::go_to_end`] so split panes showing the same agent each jump independently.
    pub to_end_seq: u64,
    pub restoring: Option<Restoring>,
    seed: u64,
    /// Whether the daemon has sent every change since the history was loaded.
    pub(super) current: bool,
    pub(super) hover_restore_limited: bool,
    pub(super) fetching: bool,
    /// When the current `FetchTimeline` request was sent, so a stalled request cannot wedge preloading.
    pub(super) fetching_since: Option<Instant>,
    /// What arrived while the history was on its way, which it may not have.
    meanwhile: Vec<LiveItem>,
    /// The newest entry shown.
    end: Option<TimelineCursor>,
    /// The oldest entry shown, if there are older ones.
    pub(super) older: Option<TimelineCursor>,
    pub(super) fetching_older: bool,
    /// Metadata of the last tail page loaded, enabling zero-churn no-op reconciliation.
    loaded_start: Option<TimelineCursor>,
    loaded_has_older: bool,
    loaded_entry_count: usize,
    loaded_fingerprint: u64,
    /// Number of unconfirmed `sent: Some(_)` user rows, avoiding O(N) scans in `confirm`.
    unconfirmed_sent: usize,
    /// Maps non-empty `ToolCall.call_id` to its index in `rows` for O(1) updates.
    call_id_index: HashMap<String, usize>,
    /// Row indices of `ToolCall` rows currently in a running status, in ascending order.
    running_tool_rows: Vec<usize>,
    /// Index of the newest non-empty `Todo` row for O(1) `latest_todos`.
    latest_todo_row: Option<usize>,
    /// Incrementally extracted tasks from task-mutating tool calls (`TodoWrite`, `update_steps`, etc.).
    extracted_tasks: tasks::ExtractedTaskState,
    /// Incrementally tracked goal lifecycle state across assistant messages, notices, and goal tools.
    goal_tracker: goal::GoalTracker,
    /// Index of the newest `User` row for O(1) `last_user` lookup.
    pub(super) last_user_row: Option<usize>,
    /// Cached timestamp parse/format for repeated identical timestamps.
    last_ts_raw: String,
    last_timestamp: Option<jiff::Timestamp>,
    last_clock: String,
    #[cfg(test)]
    timestamp_parses: usize,
    /// Latest observed timeline activity timestamp (Unix seconds), for stalled/quiet detection.
    pub last_activity_secs: Option<i64>,
}

enum ItemSource {
    Prepared,
    History,
    Live,
}

impl AgentTimeline {
    pub(super) fn live_step_duration(&self, live: &LiveItem) -> Option<i64> {
        let TimelineItem::ToolCall { call_id, status, .. } = &live.item else {
            return None;
        };
        if !crate::core_services::activity_presentation()
            .classify_tool_phase(status)
            .is_terminal()
        {
            return None;
        }
        let &index = self.call_id_index.get(call_id)?;
        let TimelineRowKind::ToolCall { timing, .. } = &self.rows.get(index)?.kind else {
            return None;
        };
        let start = timing.start_ms?;
        let finish = timing.finish_ms.or_else(|| {
            Some(live.timestamp.parse::<jiff::Timestamp>().ok()?.as_millisecond())
        })?;
        (finish >= start).then_some(finish - start)
    }

    fn bump_revision(&mut self) {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        self.revision = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn new(agent_id: &str) -> Self {
        Self {
            rows: Vec::new(),
            revision: 0,
            loaded: false,
            error: None,
            stick_to_bottom: true,
            to_end: false,
            to_end_seq: 0,
            restoring: None,
            seed: fnv_bytes(FNV_OFFSET, agent_id.as_bytes()),
            current: false,
            hover_restore_limited: false,
            fetching: false,
            fetching_since: None,
            meanwhile: Vec::new(),
            end: None,
            older: None,
            fetching_older: false,
            loaded_start: None,
            loaded_has_older: false,
            loaded_entry_count: 0,
            loaded_fingerprint: 0,
            unconfirmed_sent: 0,
            call_id_index: HashMap::new(),
            running_tool_rows: Vec::new(),
            latest_todo_row: None,
            extracted_tasks: tasks::ExtractedTaskState::default(),
            goal_tracker: goal::GoalTracker::default(),
            last_user_row: None,
            last_ts_raw: String::new(),
            last_timestamp: None,
            last_clock: String::new(),
            #[cfg(test)]
            timestamp_parses: 0,
            last_activity_secs: None,
        }
    }

    /// Recomputes auxiliary row indices after bulk replacement, prepending, or removal.
    pub fn rebuild_indices(&mut self) {
        self.bump_revision();
        self.unconfirmed_sent = 0;
        self.call_id_index.clear();
        self.running_tool_rows.clear();
        self.latest_todo_row = None;
        self.extracted_tasks.clear();
        self.goal_tracker.clear();
        self.last_user_row = None;
        let mut latest_secs = self.last_activity_secs;
        for (idx, row) in self.rows.iter().enumerate() {
            if let Some(ts) = row.ts_secs {
                latest_secs = Some(latest_secs.map_or(ts, |prev| prev.max(ts)));
            }
            match &row.kind {
                TimelineRowKind::User { sent, .. } => {
                    if sent.is_some() {
                        self.unconfirmed_sent += 1;
                    }
                    self.last_user_row = Some(idx);
                }
                TimelineRowKind::ToolCall {
                    call_id,
                    name,
                    status,
                    detail,
                    ..
                } => {
                    if !call_id.is_empty() {
                        self.call_id_index.insert(call_id.clone(), idx);
                    }
                    if is_tool_running_status(status) {
                        self.running_tool_rows.push(idx);
                    }
                    self.extracted_tasks
                        .observe_tool_call(idx, call_id, name, detail.as_deref());
                }
                TimelineRowKind::Todo { items } if !items.is_empty() => {
                    self.latest_todo_row = Some(idx);
                }
                _ => {}
            }
            self.goal_tracker.observe_row(idx, &row.kind);
        }
        self.last_activity_secs = latest_secs;
    }

    /// Current observed goal state for this timeline, updated incrementally in O(1) reads.
    pub fn goal(&self) -> Option<&AgentGoal> {
        self.goal_tracker.current()
    }

    /// Monotonic revision that increments whenever the observed goal state changes.
    pub const fn goal_revision(&self) -> u64 {
        self.goal_tracker.revision()
    }

    /// Latest active in-progress tool call in the current turn (preferring shell/command calls
    /// when multiple tools run concurrently), in O(active running calls).
    pub fn active_running_tool_row(&self) -> Option<&TimelineRow> {
        let turn_start = self.last_user_row.unwrap_or(0);
        let mut fallback: Option<&TimelineRow> = None;
        for &idx in self.running_tool_rows.iter().rev() {
            if idx < turn_start {
                break;
            }
            let Some(row) = self.rows.get(idx) else {
                continue;
            };
            let TimelineRowKind::ToolCall {
                name,
                status,
                detail,
                ..
            } = &row.kind
            else {
                continue;
            };
            if !is_tool_running_status(status) {
                continue;
            }
            if is_shell_tool_call(name, detail.as_deref()) {
                return Some(row);
            }
            if fallback.is_none() {
                fallback = Some(row);
            }
        }
        fallback
    }

    /// Unix timestamp in seconds of the latest user message starting the current turn, if known.
    pub fn current_turn_start_secs(&self) -> Option<i64> {
        self.last_user_row
            .and_then(|idx| self.rows.get(idx)?.ts_secs)
    }

    /// Newest non-empty task list in O(1).
    pub fn latest_todos(&self) -> Option<&[TodoItem]> {
        let idx = self.latest_todo_row?;
        match &self.rows.get(idx)?.kind {
            TimelineRowKind::Todo { items } if !items.is_empty() => Some(items.as_slice()),
            _ => None,
        }
    }

    /// Newest non-empty task list from either canonical `Todo` rows or task-mutating tool calls,
    /// in O(1).
    pub fn task_items(&self) -> &[TodoItem] {
        let todo = self.latest_todo_row.and_then(|idx| match &self.rows.get(idx)?.kind {
            TimelineRowKind::Todo { items } if !items.is_empty() => Some((idx, items.as_slice())),
            _ => None,
        });
        let extracted = self.extracted_tasks.latest();
        match (todo, extracted) {
            (Some((t_idx, t_items)), Some((e_idx, e_items))) => {
                if e_idx > t_idx { e_items } else { t_items }
            }
            (Some((_, items)), None) | (None, Some((_, items))) => items,
            (None, None) => &[],
        }
    }

    /// Index of the newest `User` row strictly before `limit` (O(1) on the common full-slice path).
    pub fn last_user_index(&self, limit: usize) -> Option<usize> {
        if let Some(idx) = self.last_user_row
            && idx < limit
        {
            return Some(idx);
        }
        self.rows[..limit.min(self.rows.len())]
            .iter()
            .rposition(|row| matches!(row.kind, TimelineRowKind::User { .. }))
    }

    /// True if last user message is the compact command.
    pub(super) fn asked_to_compact(&self) -> bool {
        self.last_user_index(self.rows.len()).is_some_and(|index| {
            matches!(&self.rows[index].kind, TimelineRowKind::User { text, .. } if text.trim_start().starts_with("/compact"))
        })
    }

    fn resolve_timestamp(&mut self, timestamp: &str) {
        if timestamp == self.last_ts_raw {
            return;
        }
        #[cfg(test)]
        { self.timestamp_parses += 1; }
        timestamp.clone_into(&mut self.last_ts_raw);
        self.last_timestamp = timestamp.parse().ok();
        self.last_clock = self.last_timestamp.map_or_else(String::new, clock_time_from_timestamp);
    }

    /// The place in the history before which messages are not loaded, if there are any.
    pub fn older_than(&self) -> Option<u64> {
        self.older.as_ref().map(|cursor| cursor.seq)
    }

    /// Forgets what was asked for on a connection that is gone.
    pub(super) fn disconnected(&mut self) {
        self.current = false;
        self.fetching = false;
        self.fetching_since = None;
        self.fetching_older = false;
        self.meanwhile.clear();
    }

    pub(super) fn failed(&mut self, reason: String) {
        // Scrolling up can request the older page again.
        if !std::mem::take(&mut self.fetching_older) {
            self.fetching = false;
            self.fetching_since = None;
            self.meanwhile.clear();
            self.error = Some(reason);
        }
    }

    pub const fn is_fetching(&self) -> bool {
        self.fetching
    }

    /// Whether a fetch is actively in flight and has not stalled past the queue backoff window.
    pub(super) fn is_actively_fetching(&self) -> bool {
        const FETCH_STALL: Duration = Duration::from_secs(8);
        self.fetching && self.fetching_since.is_none_or(|since| since.elapsed() < FETCH_STALL)
    }

    pub(super) fn has_tail_or_fetching(&self) -> bool {
        self.is_actively_fetching() || (self.loaded && self.current && !self.hover_restore_limited)
    }

    /// Whether the page above the rows is on its way.
    pub const fn is_fetching_older(&self) -> bool {
        self.fetching_older
    }

    /// Builds a timeline from `page` off the UI thread (pre-parsing markdown, diff stats,
    /// timestamps, and indices without accessing UI thread-local session state).
    pub fn build_prepared(agent_id: &str, page: TimelinePage) -> Self {
        let mut tl = Self::new(agent_id);
        let fp = page_fingerprint(&page);
        let entry_count = page.entries.len();
        for entry in page.entries {
            tl.push_measured_item_inner(
                entry.item,
                &entry.timestamp,
                Some(entry.seq_start),
                entry.turn_id,
                entry.turn_metrics,
                ItemSource::Prepared,
            );
        }
        tl.loaded_start = page.start.clone();
        tl.loaded_has_older = page.has_older;
        tl.loaded_entry_count = entry_count;
        tl.loaded_fingerprint = fp;
        tl.older = page.start.filter(|_| page.has_older);
        tl.end = page.end;
        tl.loaded = true;
        tl
    }

    /// Installs a pre-built cached timeline onto `self` on the UI thread if fresher data is not
    /// already present. Restores per-row open flags and preserves in-flight fetch/send state.
    pub fn apply_cached(&mut self, agent_id: &str, mut prepared: Self) -> bool {
        if self.loaded && (!self.rows.is_empty() || self.current || prepared.rows.is_empty()) {
            return false;
        }
        for row in &mut prepared.rows {
            if let TimelineRowKind::ToolCall { expanded, .. }
            | TimelineRowKind::Reasoning { expanded, .. } = &mut row.kind
            {
                *expanded = crate::session::recall_open_flag(row.id);
            }
        }
        if self.unconfirmed_sent > 0 {
            let sent: Vec<TimelineRow> = self
                .rows
                .extract_if(.., |row| row.is_sent())
                .collect();
            for row in sent {
                if let TimelineRowKind::User { text, images, .. } = &row.kind
                    && let Some(existing) = prepared.rows.iter_mut().rev().find(|r| {
                        matches!(&r.kind, TimelineRowKind::User { text: t, .. } if t == text)
                    })
                {
                    if let TimelineRowKind::User { images: target, .. } = &mut existing.kind {
                        merge_user_images(target, images);
                    }
                } else {
                    prepared.rows.push(row);
                }
            }
            prepared.rebuild_indices();
        }
        self.bump_revision();
        self.rows = prepared.rows;
        self.unconfirmed_sent = prepared.unconfirmed_sent;
        self.call_id_index = prepared.call_id_index;
        self.running_tool_rows = prepared.running_tool_rows;
        self.latest_todo_row = prepared.latest_todo_row;
        self.extracted_tasks = prepared.extracted_tasks;
        self.last_user_row = prepared.last_user_row;
        self.last_ts_raw = prepared.last_ts_raw;
        self.last_timestamp = prepared.last_timestamp;
        self.last_clock = prepared.last_clock;
        self.older = prepared.older;
        self.end = prepared.end;
        self.loaded_start = prepared.loaded_start;
        self.loaded_has_older = prepared.loaded_has_older;
        self.loaded_entry_count = prepared.loaded_entry_count;
        self.loaded_fingerprint = prepared.loaded_fingerprint;
        self.loaded = true;
        self.error = None;
        if !self.meanwhile.is_empty() {
            let pending = std::mem::take(&mut self.meanwhile);
            let was_fetching = std::mem::replace(&mut self.fetching, false);
            for live in &pending {
                self.push_live(live.clone());
            }
            self.meanwhile = pending;
            self.fetching = was_fetching;
        }
        self.restore_view(agent_id);
        true
    }

    /// Returns whether `page` matches the tail currently loaded in this timeline.
    pub(super) fn matches_loaded(&self, page: &TimelinePage) -> bool {
        !page.is_older
            && self.loaded
            && self.unconfirmed_sent == 0
            && self.meanwhile.is_empty()
            && page.end.is_some()
            && self.end == page.end
            && self.loaded_start == page.start
            && self.loaded_has_older == page.has_older
            && self.loaded_entry_count == page.entries.len()
            && self.loaded_fingerprint == page_fingerprint(page)
    }

    pub(super) fn mark_loaded_unchanged(&mut self) {
        self.error = None;
        self.fetching = false;
        self.fetching_since = None;
        self.fetching_older = false;
    }

    /// Replaces the rows with `page`, or puts it above them. Rows that stay keep what was worked
    /// out for them.
    pub(super) fn load(&mut self, agent_id: &str, page: TimelinePage) {
        self.load_page(agent_id, page, None);
    }

    pub(super) fn load_page(&mut self, agent_id: &str, page: TimelinePage, prepared: Option<Box<Self>>) {
        if page.is_older && !std::mem::take(&mut self.fetching_older) {
            return; // The rows it belongs above are gone.
        }
        let fp = if page.is_older { 0 } else { page_fingerprint(&page) };
        let entry_count = page.entries.len();
        if !page.is_older
            && self.loaded
            && self.unconfirmed_sent == 0
            && self.meanwhile.is_empty()
            && page.end.is_some()
            && self.end == page.end
            && self.loaded_start == page.start
            && self.loaded_has_older == page.has_older
            && self.loaded_entry_count == entry_count
            && self.loaded_fingerprint == fp
        {
            self.mark_loaded_unchanged();
            return;
        }
        let mut old = std::mem::take(&mut self.rows);
        self.unconfirmed_sent = 0;
        self.call_id_index.clear();
        self.running_tool_rows.clear();
        self.latest_todo_row = None;
        self.extracted_tasks.clear();
        self.goal_tracker.clear();
        self.last_user_row = None;
        // What was sent since the page was asked for is not in it.
        let sent = if page.is_older {
            Vec::new()
        } else {
            let is_missing =
                |row: &mut TimelineRow| row.is_sent() && !page.entries.iter().any(|e| row.is_confirmed_by(&e.item));
            old.extract_if(.., is_missing).collect()
        };
        if let Some(prepared) = prepared {
            self.rows = prepared.rows;
            self.last_ts_raw = prepared.last_ts_raw;
            self.last_timestamp = prepared.last_timestamp;
            self.last_clock = prepared.last_clock;
            self.last_activity_secs = self.last_activity_secs.max(prepared.last_activity_secs);
            for row in &mut self.rows {
                if let TimelineRowKind::ToolCall { expanded, .. }
                | TimelineRowKind::Reasoning { expanded, .. } = &mut row.kind
                {
                    *expanded = crate::session::recall_open_flag(row.id);
                }
            }
        } else {
            for entry in page.entries {
                self.push_measured_item(
                    entry.item, &entry.timestamp, Some(entry.seq_start), entry.turn_id, entry.turn_metrics,
                );
            }
        }
        self.rows.extend(sent);
        let page_start = page.start.clone();
        self.older = page.start.filter(|_| page.has_older);
        if page.is_older {
            self.rows.extend(old);
            self.rebuild_indices();
            if !self.stick_to_bottom {
                self.restore_view(agent_id);
            }
            return;
        }
        // Keep the old payloads in their original allocation during reconciliation.
        let mut old_by_id = HashMap::with_capacity(old.len());
        let mut old_user_images = Vec::new();
        for (index, row) in old.iter().enumerate() {
            if let TimelineRowKind::User { images, .. } = &row.kind
                && !images.is_empty()
            {
                old_user_images.push(index);
            }
            old_by_id.insert(row.id, index);
        }
        for row in &mut self.rows {
            if let Some(index) = old_by_id.remove(&row.id) {
                let before = &mut old[index];
                row.last_height = before.last_height;
                match (&mut row.kind, &before.kind) {
                    (TimelineRowKind::Assistant { md, .. }, TimelineRowKind::Assistant { md: prior, .. })
                    | (TimelineRowKind::Reasoning { md, .. }, TimelineRowKind::Reasoning { md: prior, .. })
                        if prior.source == md.source =>
                    {
                        std::mem::swap(&mut row.kind, &mut before.kind);
                    }
                    (TimelineRowKind::User { images, .. }, TimelineRowKind::User { images: prev, .. }) => {
                        merge_user_images(images, prev);
                    }
                    (TimelineRowKind::ToolCall { timing, .. }, TimelineRowKind::ToolCall { timing: prior, .. }) => {
                        timing.start_ms = prior.start_ms.or(timing.start_ms);
                        timing.last_update_ms = timing.last_update_ms.or(prior.last_update_ms);
                        timing.finish_ms = prior.finish_ms.or(timing.finish_ms);
                    }
                    _ => {}
                }
            } else if let TimelineRowKind::User { text, images, .. } = &mut row.kind
                && let Some(pos) = old_user_images.iter().position(|&i| {
                    matches!(&old[i].kind, TimelineRowKind::User { text: prev, .. } if prev == text)
                })
                && let TimelineRowKind::User { images: prev, .. } = &old[old_user_images.remove(pos)].kind
            {
                merge_user_images(images, prev);
            }
        }
        drop(old);
        drop(old_by_id);
        self.rebuild_indices();
        self.end = page.end;
        self.loaded_start = page_start;
        self.loaded_has_older = page.has_older;
        self.loaded_entry_count = entry_count;
        self.loaded_fingerprint = fp;
        self.loaded = true;
        self.error = None;
        self.fetching = false;
        self.fetching_since = None;
        self.fetching_older = false;
        for live in std::mem::take(&mut self.meanwhile) {
            self.push_live(live);
        }
        self.restore_view(agent_id);
    }

    /// The first row that `live` will change, if it changes nothing but the rows from there on.
    pub(super) fn first_changed_by(&self, live: &LiveItem) -> Option<usize> {
        let last = self.rows.len().saturating_sub(1);
        if !live.turn_metrics.is_empty() {
            return None;
        }
        match &live.item {
            TimelineItem::AssistantMessage { message_id, .. } => Some(
                find_continuing_assistant_index(
                    &self.rows,
                    message_id.as_deref(),
                    live.turn_id.as_deref(),
                )
                .map_or(last, |index| index.min(last)),
            ),
            TimelineItem::Reasoning { .. } => Some(last),
            TimelineItem::ToolCall { call_id, .. } => {
                Some(self.call_id_index.get(call_id).map_or(last, |&index| index.min(last)))
            }
            _ => None,
        }
    }

    /// Adds an entry the agent just wrote, unless it is shown already.
    pub(super) fn push_live(&mut self, live: LiveItem) {
        if !self.loaded {
            if self.fetching {
                self.meanwhile.push(live);
            }
            return;
        }
        if self.fetching {
            self.meanwhile.push(live.clone());
        }
        let seq = live.at.as_ref().map(|at| at.seq);
        if let Some(at) = live.at {
            if self.end.as_ref().is_some_and(|end| end.epoch == at.epoch && at.seq <= end.seq) {
                return;
            }
            self.end = Some(at);
        }
        self.bump_revision();
        if matches!(live.item, TimelineItem::Other) && !live.turn_metrics.is_empty() {
            self.complete_turn_metrics(live.turn_id.as_deref(), &live.timestamp, live.turn_metrics);
        } else {
            self.push_measured_item_inner(
                live.item,
                &live.timestamp,
                seq,
                live.turn_id,
                live.turn_metrics,
                ItemSource::Live,
            );
        }
    }

    fn complete_turn_metrics(&mut self, turn_id: Option<&str>, timestamp: &str, metrics: Vec<AgentMetric>) {
        let finished = timestamp.parse::<jiff::Timestamp>().ok().map(jiff::Timestamp::as_second);
        let mut fallback = None;
        for (index, row) in self.rows.iter().enumerate().rev() {
            if row.is_sent() {
                continue;
            }
            if finished.zip(row.ts_secs).is_some_and(|(end, at)| at > end) {
                return;
            }
            let same_turn = turn_id.zip(row.turn_id.as_deref());
            if same_turn.is_some_and(|(event, row)| event != row) {
                break;
            }
            if matches!(row.kind, TimelineRowKind::User { .. }) && same_turn.is_none() {
                break;
            }
            if matches!(row.kind, TimelineRowKind::Assistant { .. }) {
                fallback = Some(index);
                break;
            }
            if matches!(row.kind, TimelineRowKind::ToolCall { .. }) {
                fallback = fallback.or(Some(index));
            }
        }
        if let Some(index) = fallback {
            let row = &mut self.rows[index];
            row.turn_metrics = metrics;
            if row.turn_id.is_none() {
                row.turn_id = turn_id.map(str::to_owned);
            }
        }
    }

    /// Marks a message sent from here as part of the history. The agent may have gone on before it
    /// got the message, which then belongs below that. Returns whether there was one.
    fn confirm(&mut self, item: &TimelineItem) -> bool {
        if self.unconfirmed_sent == 0 || !matches!(item, TimelineItem::UserMessage { .. }) {
            return false;
        }
        let Some(at) = self.rows.iter().position(|row| row.is_confirmed_by(item)) else {
            return false;
        };
        let mut row = self.rows.remove(at);
        if let (
            TimelineRowKind::User { images, sent, .. },
            TimelineItem::UserMessage { images: incoming, .. },
        ) = (&mut row.kind, item)
        {
            *sent = None;
            let mut next: Vec<UserImage> = incoming.iter().cloned().map(UserImage::from_uploaded).collect();
            merge_user_images(&mut next, images);
            *images = next;
        }
        // Reasoning updates can land on both sides of the provisional user row.
        if at > 0
            && let Some([before, after]) = self.rows.get_mut(at - 1..=at)
            && let (TimelineRowKind::Reasoning { md, .. }, TimelineRowKind::Reasoning { md: rest, .. }) =
                (&mut before.kind, &after.kind)
        {
            md.append(&rest.source);
            before.ts_secs = after.ts_secs;
            before.time = std::mem::take(&mut after.time);
            self.rows.remove(at);
        }
        self.rows.push(row);
        self.rebuild_indices();
        true
    }

    pub(crate) fn transcript_anchor_row(
        &self, epoch: &str, seq: u64, turn_id: Option<&str>, call_id: Option<&str>,
    ) -> Option<u64> {
        if self.end.as_ref().is_some_and(|end| end.epoch != epoch) {
            return None;
        }
        let sequenced = fnv_bytes(self.seed ^ FNV_OFFSET, &seq.to_le_bytes());
        let tool = call_id.map(|id| fnv_bytes(fnv_bytes(self.seed ^ FNV_OFFSET, b"call"), id.as_bytes()));
        self.rows.iter().find(|row| row.id == sequenced || Some(row.id) == tool)
            .or_else(|| {
                if self.older_than().is_some_and(|before| seq < before) {
                    return None;
                }
                let turn = turn_id?;
                self.rows.iter().find(|row| row.turn_id.as_deref() == Some(turn))
            })
            .map(|row| row.id)
    }

    pub(crate) fn transcript_anchor_before(&self, epoch: &str, seq: u64) -> Option<u64> {
        self.older.as_ref().filter(|older| older.epoch == epoch && seq < older.seq).map(|older| older.seq)
    }

    /// An id that is the same each time the history loads, so that what is kept for a row still
    /// finds it. A tool call has an id of its own, and other rows have the number of their first
    /// entry. A message the daemon has not numbered yet is told apart by the row before.
    fn row_id(&self, kind: &TimelineRowKind, seq: Option<u64>) -> u64 {
        let previous = self.rows.last().map_or(self.seed, |row| row.id);
        let (from, tag, text) = match kind {
            TimelineRowKind::ToolCall { call_id, .. } if !call_id.is_empty() => {
                (self.seed, "call", call_id.as_str())
            }
            _ if let Some(seq) = seq => {
                return fnv_bytes(self.seed ^ FNV_OFFSET, &seq.to_le_bytes());
            }
            TimelineRowKind::ToolCall { name, .. } => (previous, "tool", name.as_str()),
            TimelineRowKind::User { text, .. } => (previous, "user", text.as_str()),
            TimelineRowKind::Assistant { .. } => (previous, "assistant", ""),
            TimelineRowKind::Reasoning { .. } => (previous, "reasoning", ""),
            TimelineRowKind::Todo { .. } => (previous, "todo", ""),
            TimelineRowKind::Error { message } => (previous, "error", message.as_str()),
            TimelineRowKind::Notification { message, .. } => (previous, "note", message.as_str()),
            TimelineRowKind::Marker { .. } => (previous, "marker", ""),
            TimelineRowKind::Compaction { .. } => (previous, "compaction", ""),
        };
        let hash = fnv_bytes(from ^ FNV_OFFSET, tag.as_bytes());
        fnv_bytes(hash, text.as_bytes())
    }

    /// Moves the view to the end, from wherever it is.
    pub fn go_to_end(&mut self) {
        self.restoring = None;
        self.stick_to_bottom = true;
        self.to_end = true;
        self.to_end_seq = self.to_end_seq.wrapping_add(1);
    }

    /// Puts the view back to where it was kept, or at the end.
    fn restore_view(&mut self, agent_id: &str) {
        self.restoring = recall(&reading_key(agent_id)).map(|reading| Restoring {
            reading,
            since: None,
            offset: None,
            moved: false,
        });
        self.stick_to_bottom = self.restoring.is_none();
    }

    /// Scrolls until the kept row is where it was, then follows it for a moment while images above
    /// it load. `top` is where that row is now, `offset` the scroll position, `end` the largest
    /// one, and `wheeled` whether a wheel scroll landed in the view this frame (checked before the
    /// scroll area consumes `smooth_scroll_delta`). Returns whether the view is still being restored.
    pub fn restore_reading(
        &mut self,
        ui: &egui::Ui,
        top: Option<f32>,
        offset: f32,
        end: f32,
        wheeled: bool,
    ) -> bool {
        const FOLLOW: Duration = Duration::from_millis(1500);
        let Some(restoring) = &mut self.restoring else {
            return false;
        };
        // Someone who scrolls while rows are added above still has to stay where they are.
        let touched = restoring.moved
            && (wheeled
                || ui.input(|i| i.smooth_scroll_delta != egui::Vec2::ZERO || i.pointer.any_down()));
        let since = *restoring.since.get_or_insert_with(Instant::now);
        if touched || since.elapsed() > FOLLOW {
            self.restoring = None;
            return false;
        }
        let Some(top) = top else {
            // The row is gone from the history.
            self.go_to_end();
            ui.ctx().request_discard("scrolling to the end");
            return true;
        };
        let target = (offset + top - restoring.reading.top).clamp(0.0, end.max(0.0));
        restoring.moved = true;
        if (target - offset).abs() > 0.5 {
            restoring.offset = Some(target);
            ui.ctx().request_discard("restoring the reading position");
        }
        ui.ctx().request_repaint();
        true
    }

    pub(super) fn push_row(&mut self, timestamp: &str, kind: TimelineRowKind, seq: Option<u64>) {
        self.bump_revision();
        self.resolve_timestamp(timestamp);
        self.push_row_at_last_timestamp(kind, seq, true);
    }

    fn push_row_at_last_timestamp(
        &mut self,
        mut kind: TimelineRowKind,
        seq: Option<u64>,
        recall_open: bool,
    ) {
        let id = self.row_id(&kind, seq);
        if recall_open
            && let TimelineRowKind::ToolCall { expanded, .. }
                | TimelineRowKind::Reasoning { expanded, .. } = &mut kind
        {
            *expanded = crate::session::recall_open_flag(id);
        }
        let idx = self.rows.len();
        match &kind {
            TimelineRowKind::User { sent, .. } => {
                if sent.is_some() {
                    self.unconfirmed_sent += 1;
                }
                self.last_user_row = Some(idx);
            }
            TimelineRowKind::ToolCall {
                call_id,
                name,
                status,
                detail,
                ..
            } => {
                if !call_id.is_empty() {
                    self.call_id_index.insert(call_id.clone(), idx);
                }
                if is_tool_running_status(status) {
                    self.running_tool_rows.push(idx);
                }
                self.extracted_tasks
                    .observe_tool_call(idx, call_id, name, detail.as_deref());
            }
            TimelineRowKind::Todo { items } if !items.is_empty() => {
                self.latest_todo_row = Some(idx);
            }
            _ => {}
        }
        self.goal_tracker.observe_row(idx, &kind);
        self.rows.push(TimelineRow {
            id,
            time: self.last_clock.clone(),
            ts_secs: self.last_timestamp.map(jiff::Timestamp::as_second),
            last_height: 0.0,
            kind,
            turn_id: None,
            turn_metrics: Vec::new(),
        });
    }

    pub fn push_item(&mut self, item: TimelineItem, timestamp: &str, seq: Option<u64>) {
        self.bump_revision();
        self.push_measured_item(item, timestamp, seq, None, Vec::new());
    }

    fn push_measured_item(
        &mut self,
        item: TimelineItem,
        timestamp: &str,
        seq: Option<u64>,
        turn_id: Option<String>,
        turn_metrics: Vec<AgentMetric>,
    ) {
        self.push_measured_item_inner(item, timestamp, seq, turn_id, turn_metrics, ItemSource::History);
    }

    fn push_measured_item_inner(
        &mut self,
        item: TimelineItem,
        timestamp: &str,
        seq: Option<u64>,
        turn_id: Option<String>,
        turn_metrics: Vec<AgentMetric>,
        source: ItemSource,
    ) {
        let fade_incoming = matches!(source, ItemSource::Live) && crate::motion::zen_motion();
        let recall_open = !matches!(source, ItemSource::Prepared);
        let set_metrics = |row: &mut TimelineRow, turn_id: Option<String>, metrics: Vec<AgentMetric>| {
            if turn_id.is_some() {
                row.turn_id = turn_id;
            }
            if !metrics.is_empty() {
                row.turn_metrics = metrics;
            }
        };
        self.resolve_timestamp(timestamp);
        if let Some(ts) = self.last_timestamp.map(jiff::Timestamp::as_second) {
            self.last_activity_secs =
                Some(self.last_activity_secs.map_or(ts, |prev| prev.max(ts)));
        }
        // The daemon echoes the message the composer already added.
        if self.confirm(&item) {
            if let Some(row) = self.rows.last_mut() {
                set_metrics(row, turn_id, turn_metrics);
            }
            return;
        }
        let kind = match item {
            TimelineItem::UserMessage { text, images, .. } => {
                let mut incoming: Vec<UserImage> =
                    images.into_iter().map(UserImage::from_uploaded).collect();
                if let Some(last) = self.rows.last_mut()
                    && let TimelineRowKind::User { text: prev, images: prev_images, .. } = &mut last.kind
                    && prev == &text
                {
                    if !incoming.is_empty() {
                        merge_user_images(&mut incoming, prev_images);
                        *prev_images = incoming;
                    }
                    return;
                }
                TimelineRowKind::User {
                    text,
                    images: incoming,
                    sent: None,
                }
            }
            TimelineItem::AssistantMessage { text, message_id } => {
                if let Some(idx) = find_continuing_assistant_index(
                    &self.rows,
                    message_id.as_deref(),
                    turn_id.as_deref(),
                ) {
                    if let Some(target) = self.rows.get_mut(idx)
                        && let TimelineRowKind::Assistant { md, .. } = &mut target.kind
                    {
                        md.append_incoming(&text, fade_incoming);
                        self.goal_tracker.observe_assistant(idx, &md.source);
                        if let Some(ts) = self.last_timestamp {
                            target.ts_secs = Some(ts.as_second());
                            target.time.clone_from(&self.last_clock);
                        }
                        set_metrics(target, turn_id, turn_metrics);
                    }
                    return;
                }
                let mut md = CachedMarkdown::from_text(text);
                if fade_incoming {
                    md.fade_new_reply();
                }
                TimelineRowKind::Assistant { md, message_id }
            }
            TimelineItem::Reasoning { text } => {
                if let Some(last) = self.rows.last_mut()
                    && let TimelineRowKind::Reasoning { md, .. } = &mut last.kind
                {
                    md.append(&text);
                    return;
                }
                TimelineRowKind::Reasoning {
                    md: CachedMarkdown::from_text(text),
                    expanded: false,
                }
            }
            TimelineItem::ToolCall {
                call_id,
                name,
                mcp,
                status,
                error,
                detail,
                metadata,
            } => {
                let name = mcp.map_or(name, |m| format!("{}.{}", m.server, m.tool));
                let plan = detail.as_ref().and_then(ToolCallDetail::plan).map(first_text);
                let label = if plan.is_some() {
                    plan_label(&status, metadata.as_ref()).to_owned()
                } else {
                    tool_label(&name, detail.as_ref())
                };
                let summary = match &plan {
                    Some(plan) => plan.as_deref(),
                    None => detail.as_ref().and_then(ToolCallDetail::primary_summary),
                };
                let summary = summary.map(|s| single_line_summary(s, SUMMARY_LENGTH)).unwrap_or_default();
                let error = error.as_ref().map(tool_error_text);
                let diff_stats = detail.as_ref().map(ToolCallDetail::diff_stats);
                let at_ms = self.last_timestamp.map(jiff::Timestamp::as_millisecond);
                if !call_id.is_empty()
                    && let Some(&existing_idx) = self.call_id_index.get(&call_id)
                    && let Some(TimelineRow {
                        kind:
                            TimelineRowKind::ToolCall {
                                name: shown,
                                status: st,
                                summary: sum,
                                detail: det,
                                error: err,
                                diff_stats: stats,
                                timing,
                                ..
                            },
                        ..
                    }) = self.rows.get_mut(existing_idx)
                {
                    let mut changed = *st != status;
                    *st = status;
                    if plan.is_some()
                        || detail.as_ref().is_some_and(|d| {
                            d.kind == "sub_agent"
                                && (d.sub_agent_type.as_deref().is_some_and(|s| !s.is_empty())
                                    || det.as_ref().is_some_and(|prev| prev.kind != "sub_agent"))
                        })
                    {
                        changed |= *shown != label;
                        *shown = label;
                    }
                    if !summary.is_empty() {
                        changed |= *sum != summary;
                        *sum = summary;
                    }
                    if let (Some(new_stats), Some(mut curr)) = (diff_stats, detail) {
                        *stats = new_stats;
                        if let Some(prev) = det.as_deref()
                            && curr.kind == "sub_agent"
                        {
                            if curr.description.as_deref().is_none_or(str::is_empty) {
                                curr.description.clone_from(&prev.description);
                            }
                            if curr.sub_agent_type.as_deref().is_none_or(str::is_empty) {
                                curr.sub_agent_type.clone_from(&prev.sub_agent_type);
                            }
                            if curr.child_session_id.as_deref().is_none_or(str::is_empty) {
                                curr.child_session_id.clone_from(&prev.child_session_id);
                            }
                        }
                        if let Some(prev) = det.as_deref_mut() {
                            changed |= *prev != curr;
                            *prev = curr;
                        } else {
                            changed = true;
                            *det = Some(Box::new(curr));
                        }
                    }
                    if error.is_some() {
                        changed |= *err != error;
                        *err = error;
                    }
                    timing.observe(st, at_ms, changed);
                    let now_running = is_tool_running_status(st);
                    self.extracted_tasks.observe_tool_call(existing_idx, &call_id, shown, det.as_deref());
                    self.goal_tracker.observe_tool_call(existing_idx, &call_id, shown, st, det.as_deref());
                    set_metrics(&mut self.rows[existing_idx], turn_id, turn_metrics);
                    match self.running_tool_rows.binary_search(&existing_idx) {
                        Err(pos) if now_running => {
                            self.running_tool_rows.insert(pos, existing_idx);
                        }
                        Ok(pos) if !now_running => {
                            self.running_tool_rows.remove(pos);
                        }
                        _ => {}
                    }
                    return;
                }
                let mut timing = ToolTiming::default();
                timing.observe(&status, at_ms, true);
                TimelineRowKind::ToolCall {
                    call_id,
                    name: label,
                    status,
                    summary,
                    detail: detail.map(Box::new),
                    error,
                    timing,
                    diff_stats: diff_stats.unwrap_or_default(),
                    expanded: false,
                }
            }
            TimelineItem::Todo { items } => {
                // Each update carries the whole list, so an uninterrupted run keeps one card.
                if let Some(last) = self.rows.last_mut()
                    && let TimelineRowKind::Todo { items: shown } = &mut last.kind
                {
                    let non_empty = !items.is_empty();
                    *shown = items;
                    let last_idx = self.rows.len() - 1;
                    if non_empty {
                        self.latest_todo_row = Some(last_idx);
                    } else if self.latest_todo_row == Some(last_idx) {
                        self.latest_todo_row = self.rows[..last_idx].iter().rposition(|row| {
                            matches!(&row.kind, TimelineRowKind::Todo { items } if !items.is_empty())
                        });
                    }
                    return;
                }
                TimelineRowKind::Todo { items }
            }
            TimelineItem::Error { message } => TimelineRowKind::Error { message },
            TimelineItem::Notification { level, message } => {
                TimelineRowKind::Notification { level, message }
            }
            TimelineItem::Compaction { status, trigger, pre_tokens } => {
                if let Some(last) = self.rows.last_mut()
                    && let TimelineRowKind::Compaction {
                        status: shown_status,
                        trigger: shown_trigger,
                        pre_tokens: shown_tokens,
                    } = &mut last.kind
                    && shown_status == "loading"
                {
                    *shown_status = status;
                    *shown_trigger = trigger.or(shown_trigger.take());
                    *shown_tokens = pre_tokens.or(*shown_tokens);
                    return;
                }
                TimelineRowKind::Compaction { status, trigger, pre_tokens }
            }
            TimelineItem::ProviderSwitch {
                from_provider,
                to_provider,
            } => TimelineRowKind::Marker {
                icon: Icon::ArrowRightLeft,
                text: format!(
                    "Switched from {} to {}",
                    provider_label(&from_provider),
                    provider_label(&to_provider)
                ),
            },
            TimelineItem::Plugin {
                plugin_id,
                kind,
                data,
                ..
            } => plugin_marker(&plugin_id, &kind, &data),
            TimelineItem::Other => return,
        };
        self.push_row_at_last_timestamp(kind, seq, recall_open);
        if let Some(row) = self.rows.last_mut() {
            set_metrics(row, turn_id, turn_metrics);
        }
    }
}

/// Fast content fingerprint of a `TimelinePage` so identical reloads skip row & markdown rebuilds.
fn page_fingerprint(page: &TimelinePage) -> u64 {
    let mut h = fnv_bytes(FNV_OFFSET, &(page.entries.len() as u64).to_le_bytes());
    for entry in &page.entries {
        h = fnv_bytes(h, &entry.seq_start.to_le_bytes());
        h = fnv_bytes(h, &entry.seq_end.to_le_bytes());
        h = fnv_bytes(h, entry.timestamp.as_bytes());
        if let Some(tid) = entry.turn_id.as_deref() {
            h = fnv_bytes(h, tid.as_bytes());
        }
        h = fnv_bytes(h, &(entry.turn_metrics.len() as u64).to_le_bytes());
        for m in &entry.turn_metrics {
            h = fnv_bytes(h, m.label.as_bytes());
            h = fnv_bytes(h, m.value.as_bytes());
        }
        match &entry.item {
            TimelineItem::UserMessage { text, message_id, client_message_id, images } => {
                h = fnv_bytes(h, &[1]);
                h = fnv_bytes(h, text.as_bytes());
                if let Some(id) = message_id.as_deref() {
                    h = fnv_bytes(h, id.as_bytes());
                }
                if let Some(id) = client_message_id.as_deref() {
                    h = fnv_bytes(h, id.as_bytes());
                }
                h = fnv_bytes(h, &(images.len() as u64).to_le_bytes());
                for img in images {
                    h = fnv_bytes(h, img.id.as_bytes());
                    h = fnv_bytes(h, img.path.as_bytes());
                }
            }
            TimelineItem::AssistantMessage { text, message_id } => {
                h = fnv_bytes(h, &[2]);
                h = fnv_bytes(h, text.as_bytes());
                if let Some(id) = message_id.as_deref() {
                    h = fnv_bytes(h, id.as_bytes());
                }
            }
            TimelineItem::Reasoning { text } => {
                h = fnv_bytes(h, &[3]);
                h = fnv_bytes(h, text.as_bytes());
            }
            TimelineItem::ToolCall { call_id, name, status, error, detail, .. } => {
                h = fnv_bytes(h, &[4]);
                h = fnv_bytes(h, call_id.as_bytes());
                h = fnv_bytes(h, name.as_bytes());
                h = fnv_bytes(h, status.as_bytes());
                h = fnv_bytes(h, &[u8::from(error.is_some())]);
                if let Some(d) = detail {
                    h = fnv_bytes(h, d.kind.as_bytes());
                    if let Some(code) = d.exit_code {
                        h = fnv_bytes(h, &code.to_le_bytes());
                    }
                    if let Some(out) = d.output.as_deref() {
                        h = fnv_bytes(h, &(out.len() as u64).to_le_bytes());
                    }
                    if let Some(diff) = d.unified_diff.as_deref() {
                        h = fnv_bytes(h, &(diff.len() as u64).to_le_bytes());
                    }
                    if let Some(t) = d.text.as_deref() {
                        h = fnv_bytes(h, &(t.len() as u64).to_le_bytes());
                    }
                }
            }
            TimelineItem::Todo { items } => {
                h = fnv_bytes(h, &[5]);
                for item in items {
                    h = fnv_bytes(h, item.text.as_bytes());
                    h = fnv_bytes(h, &[u8::from(item.completed)]);
                    if let Some(st) = item.status.as_deref() {
                        h = fnv_bytes(h, st.as_bytes());
                    }
                }
            }
            TimelineItem::Error { message } => {
                h = fnv_bytes(h, &[6]);
                h = fnv_bytes(h, message.as_bytes());
            }
            TimelineItem::Notification { level, message } => {
                h = fnv_bytes(h, &[7]);
                h = fnv_bytes(h, level.as_bytes());
                h = fnv_bytes(h, message.as_bytes());
            }
            TimelineItem::Compaction { status, trigger, pre_tokens } => {
                h = fnv_bytes(h, &[8]);
                h = fnv_bytes(h, status.as_bytes());
                h = fnv_bytes(h, trigger.as_deref().unwrap_or_default().as_bytes());
                h = fnv_bytes(h, &[u8::from(pre_tokens.is_some())]);
                h = fnv_bytes(h, &pre_tokens.unwrap_or_default().to_le_bytes());
            }
            TimelineItem::ProviderSwitch { from_provider, to_provider } => {
                h = fnv_bytes(h, &[9]);
                h = fnv_bytes(h, from_provider.as_bytes());
                h = fnv_bytes(h, to_provider.as_bytes());
            }
            TimelineItem::Plugin { id, plugin_id, kind, .. } => {
                h = fnv_bytes(h, &[10]);
                h = fnv_bytes(h, id.as_bytes());
                h = fnv_bytes(h, plugin_id.as_bytes());
                h = fnv_bytes(h, kind.as_bytes());
            }
            TimelineItem::Other => {
                h = fnv_bytes(h, &[11]);
            }
        }
    }
    h
}

pub(super) fn plugin_marker(plugin_id: &str, kind: &str, data: &serde_json::Value) -> TimelineRowKind {
    let field = |name: &str| {
        data.get(name)
            .and_then(serde_json::Value::as_str)
            .filter(|s| !s.is_empty())
    };
    if crate::plugins::canonical_plugin_id(plugin_id) == "subscriptions"
        && let Some(to) = field("to")
    {
        let from = field("from");
        let reason = field("reason").unwrap_or_default();
        let mut text = match (field("outcome").unwrap_or("switched"), from) {
            _ if reason == "exhausted" => "Every account is at its limit".to_owned(),
            ("reset", _) => format!("Used a banked reset on {}", from.unwrap_or(to)),
            ("stayed", _) => format!("Stayed on account {}", from.unwrap_or(to)),
            ("continued", _) => format!("Continued in a new agent on account {to}"),
            ("pending", Some(from)) => format!("Switching account from {from} to {to}"),
            ("pending", None) => format!("Switching account to {to}"),
            (_, Some(from)) => format!("Switched account from {from} to {to}"),
            (_, None) => format!("Switched account to {to}"),
        };
        let cause = match reason {
            "limit" => "usage limit reached",
            "near_limit" => "close to the usage limit",
            "signed_out" => "signed out",
            "disabled" => "account disabled",
            "removed" => "account removed",
            "enabled" => "account enabled again",
            "default" => "default account changed",
            "room" => "subscription has room again",
            "pacing" => "ahead of its usage pace",
            _ => "",
        };
        if !cause.is_empty() {
            text.push_str(", ");
            text.push_str(cause);
        }
        return TimelineRowKind::Marker {
            icon: Icon::ArrowRightLeft,
            text,
        };
    }
    TimelineRowKind::Marker {
        icon: Icon::Plug,
        text: format!("{plugin_id}: {kind}"),
    }
}

/// Timeline label for a plan by outcome.
fn plan_label(status: &str, metadata: Option<&serde_json::Value>) -> &'static str {
    match metadata.and_then(|metadata| metadata.get("approved")?.as_bool()) {
        _ if status == "canceled" => "Canceled plan",
        Some(true) => "Approved plan",
        Some(false) => "Rejected plan",
        None => "Plan",
    }
}

/// What a tool call is called in the timeline: its action where the daemon knows it, otherwise the
/// tool's own name in words.
pub fn tool_label(name: &str, detail: Option<&ToolCallDetail>) -> String {
    let known = match detail.map(|d| d.kind.as_str()) {
        Some("shell") => "Shell",
        Some("read") => "Read",
        Some("edit") => "Edit",
        Some("write") => "Write",
        Some("search") => "Search",
        Some("fetch") => "Fetch",
        Some("worktree_setup") => "Worktree setup",
        Some("sub_agent") => detail
            .and_then(|d| d.sub_agent_type.as_deref())
            .filter(|s| !s.is_empty())
            .unwrap_or("Task"),
        _ => "",
    };
    if !known.is_empty() {
        return known.to_owned();
    }
    if let Some(call) = crate::subagents::classify_internal_subagent_call(name, detail) {
        return call.label;
    }
    let name = name.trim();
    let name = match mcp_tool(name) {
        Some(("paseo", tool)) => match tool {
            "get_agent_status" => return "Check agent".to_owned(),
            "get_agent_activity" => return "Read agent activity".to_owned(),
            "send_agent_prompt" => return "Send message".to_owned(),
            "set_agent_progress" => return "Update progress".to_owned(),
            "subscribe_agent" => return "Subscribe to agent".to_owned(),
            "unsubscribe_agent" => return "Unsubscribe from agent".to_owned(),
            _ => tool,
        },
        Some((server, tool)) => return format!("{}.{tool}", server_label(server)),
        None => name,
    };
    if name.contains("__") || name.contains([':', '.', '/']) {
        return name.to_owned();
    }
    let spaced = split_camel_case(name);
    let words: Vec<_> = spaced
        .split(['_', '-', ' '])
        .filter(|word| !word.is_empty())
        .collect();
    capitalize(&words.join(" "))
}

/// `name` with a space before each capital that starts a new word, as in "Tool search".
fn split_camel_case(name: &str) -> String {
    let mut words = String::with_capacity(name.len() + 4);
    let mut chars = name.chars().peekable();
    while let Some(c) = chars.next() {
        let starts_word = c.is_uppercase() && words.ends_with(char::is_lowercase);
        if starts_word {
            words.push(' ');
        }
        if starts_word && chars.peek().is_some_and(|next| next.is_lowercase()) {
            words.extend(c.to_lowercase());
        } else {
            words.push(c);
        }
    }
    words
}

/// The server and the tool in an MCP tool's name.
fn mcp_tool(name: &str) -> Option<(&str, &str)> {
    match name.strip_prefix("mcp__") {
        Some(rest) => rest.split_once("__"),
        None => name.split_once('.'),
    }
}

/// An MCP server's name without the prefix that marks a plugin's own server, which names both the
/// plugin and the server.
fn server_label(server: &str) -> &str {
    let Some(name) = server.strip_prefix("plugin_") else {
        return server;
    };
    match name.split_at_checked(name.len() / 2) {
        Some((plugin, own)) if own.strip_prefix('_') == Some(plugin) => plugin,
        _ => name,
    }
}

/// Extracts readable text from string or object tool-call errors.
fn tool_error_text(error: &serde_json::Value) -> String {
    if let serde_json::Value::String(text) = error {
        return text.clone();
    }
    let text = ["content", "message", "error", "output"]
        .into_iter()
        .filter_map(|key| error.get(key)?.as_str())
        .find(|text| !text.trim().is_empty());
    let code = error.get("exit_code").or_else(|| error.get("exitCode"));
    match (text, code.and_then(serde_json::Value::as_i64)) {
        (Some(text), _) => text.to_owned(),
        (None, Some(code)) => format!("Exit code {code}"),
        (None, None) => format!("{error:#}"),
    }
}
