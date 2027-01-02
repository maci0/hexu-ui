use super::{MARGIN, sub_bar, sub_bar_height, tab_scroll, view_id};
use crate::clipboard::write_clipboard_text;
use crate::diff_cache::{TasksFilter, with_explorer_state};
use crate::diff_highlight::active_diff_surface;
use crate::display::plural;
use crate::icons::Icon;
use crate::pane::Pane;
use crate::protocol::{AgentProgress, AgentStatus, TodoItem};
use crate::state::{ActiveView, AppState, TaskStatus};
use crate::theme::{Palette, ui_font, ui_row};
use crate::toast::Toast;
use crate::ui::widgets::{
    ButtonKind, IconButton, TextButton, cached_no_wrap_galley, empty_state, hairline, muted,
    paint_cached_text, paint_focus_ring, paint_hover, paint_icon, paint_meter,
    paint_status_indicator, paint_truncated_text, row_galley_top, segmented_control, tooltip,
};
use egui::emath::GuiRounding as _;
use egui::{
    Align, Align2, Color32, CornerRadius, Key, Layout, Pos2, Rect, ScrollArea, Sense, Stroke,
    StrokeKind, Ui, Vec2, WidgetInfo, text::LayoutJob,
};
use fastframe_fonts::Weight;

impl TaskStatus {
    pub(crate) const fn matches_filter(self, filter: TasksFilter) -> bool {
        match filter {
            TasksFilter::All => true,
            TasksFilter::Open => matches!(self, Self::Pending | Self::InProgress | Self::Failed),
            TasksFilter::Done => matches!(self, Self::Completed | Self::Skipped),
        }
    }

    pub(crate) const fn icon(self) -> Icon {
        match self {
            Self::InProgress => Icon::CircleDot,
            Self::Pending => Icon::Circle,
            Self::Completed => Icon::CircleCheck,
            Self::Failed => Icon::CircleX,
            Self::Skipped => Icon::CirclePause,
        }
    }

    pub(crate) const fn tint(self, p: &Palette) -> Color32 {
        match self {
            Self::InProgress => p.dot_running,
            Self::Pending => p.foreground_extra_muted,
            Self::Completed => p.status_success,
            Self::Failed => p.dot_danger,
            Self::Skipped => p.foreground_extra_muted,
        }
    }

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::InProgress => "In progress",
            Self::Pending => "Pending",
            Self::Completed => "Completed",
            Self::Failed => "Failed",
            Self::Skipped => "Skipped",
        }
    }
}

/// Counts of tasks by normalized status.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct TaskCounts {
    pub total: usize,
    pub in_progress: usize,
    pub pending: usize,
    pub completed: usize,
    pub failed: usize,
    pub skipped: usize,
}

impl TaskCounts {
    pub(crate) fn from_items(items: &[TodoItem]) -> Self {
        let mut counts = Self::default();
        for item in items {
            counts.record(TaskStatus::from_todo(item));
        }
        counts
    }

    pub(crate) fn record(&mut self, status: TaskStatus) {
        self.total += 1;
        match status {
            TaskStatus::InProgress => self.in_progress += 1,
            TaskStatus::Pending => self.pending += 1,
            TaskStatus::Completed => self.completed += 1,
            TaskStatus::Failed => self.failed += 1,
            TaskStatus::Skipped => self.skipped += 1,
        }
    }

    pub(crate) fn add(&mut self, other: Self) {
        self.total += other.total;
        self.in_progress += other.in_progress;
        self.pending += other.pending;
        self.completed += other.completed;
        self.failed += other.failed;
        self.skipped += other.skipped;
    }

    pub(crate) const fn open(self) -> usize {
        self.in_progress + self.pending
    }

    pub(crate) const fn done(self) -> usize {
        self.completed
    }
}

/// One agent's task checklist and progress summary for the Explorer Tasks tab.
#[derive(Clone, Debug)]
pub(crate) struct AgentTasksGroup {
    pub agent_id: String,
    pub provider_subagent: Option<(String, String)>,
    pub title: String,
    pub status: AgentStatus,
    pub items: Vec<TodoItem>,
    pub counts: TaskCounts,
    pub progress: Option<AgentProgress>,
    pub background_tasks: usize,
}

/// Snapshot of current agent tasks and sibling workspace agents' tasks.
#[derive(Clone, Debug, Default)]
pub(crate) struct WorkspaceTasksSnapshot {
    pub primary: Option<AgentTasksGroup>,
    pub workspace_groups: Vec<AgentTasksGroup>,
    pub totals: TaskCounts,
}

impl WorkspaceTasksSnapshot {
    pub(crate) fn is_empty(&self) -> bool {
        let primary_empty = self.primary.as_ref().is_none_or(|p| {
            p.items.is_empty() && p.progress.is_none() && p.background_tasks == 0
        });
        primary_empty && self.workspace_groups.is_empty()
    }
}

/// Aggregates the active agent's tasks and any other workspace agents with tasks or progress.
pub(crate) fn collect_workspace_tasks(state: &AppState) -> WorkspaceTasksSnapshot {
    let mut snapshot = WorkspaceTasksSnapshot::default();
    let mut excluded_agent_id: Option<&str> = None;

    if let Some(key @ (parent_id, sub_id)) = state.viewing_provider_subagent.as_ref() {
        let items = state
            .provider_subagent_timelines
            .get(key)
            .map_or(&[][..], crate::state::AgentTimeline::task_items);
        let counts = TaskCounts::from_items(items);
        let desc = state
            .provider_subagents_of(parent_id)
            .iter()
            .find(|d| d.id == *sub_id);
        let title = desc
            .map(|d| d.display_title().to_owned())
            .unwrap_or_else(|| sub_id.clone());
        let status = desc.map_or(AgentStatus::Idle, crate::protocol::ProviderSubagentDescriptor::agent_status);
        snapshot.totals.add(counts);
        snapshot.primary = Some(AgentTasksGroup {
            agent_id: parent_id.clone(),
            provider_subagent: Some((parent_id.clone(), sub_id.clone())),
            title,
            status,
            items: items.to_vec(),
            counts,
            progress: None,
            background_tasks: 0,
        });
    } else if let Some(agent_id) = state.selected_agent_id.as_deref()
        && let Some(entry) = state.agents.get(agent_id)
    {
        excluded_agent_id = Some(agent_id);
        let items = state
            .timelines
            .get(agent_id)
            .map_or(&[][..], crate::state::AgentTimeline::task_items);
        let counts = TaskCounts::from_items(items);
        let progress = entry.snapshot.progress();
        let background_tasks = entry.snapshot.background_tasks();
        snapshot.totals.add(counts);
        snapshot.primary = Some(AgentTasksGroup {
            agent_id: agent_id.to_owned(),
            provider_subagent: None,
            title: entry.snapshot.display_title().to_owned(),
            status: state.agent_status(agent_id),
            items: items.to_vec(),
            counts,
            progress,
            background_tasks,
        });
    }

    let workspace_id = state.explorer_workspace_id();
    if let Some(ws_id) = workspace_id {
        for (id, entry) in &state.agents {
            if excluded_agent_id == Some(id.as_str()) {
                continue;
            }
            if entry.snapshot.archived_at.is_some()
                || entry.snapshot.workspace_id.as_deref() != Some(ws_id)
            {
                continue;
            }
            let items = state
                .timelines
                .get(id)
                .map_or(&[][..], crate::state::AgentTimeline::task_items);
            let progress = entry.snapshot.progress();
            let background_tasks = entry.snapshot.background_tasks();
            if items.is_empty() && progress.is_none() && background_tasks == 0 {
                continue;
            }
            let counts = TaskCounts::from_items(items);
            snapshot.totals.add(counts);
            snapshot.workspace_groups.push(AgentTasksGroup {
                agent_id: id.clone(),
                provider_subagent: None,
                title: entry.snapshot.display_title().to_owned(),
                status: state.agent_status(id),
                items: items.to_vec(),
                counts,
                progress,
                background_tasks,
            });
        }
    }

    // Include loaded provider subagents of the selected agent when not currently inspecting one.
    if state.viewing_provider_subagent.is_none()
        && !state.provider_subagent_timelines.is_empty()
        && let Some(parent_id) = state.selected_agent_id.as_deref()
    {
        for desc in state.provider_subagents_of(parent_id) {
            let key = (parent_id.to_owned(), desc.id.clone());
            let items = state
                .provider_subagent_timelines
                .get(&key)
                .map_or(&[][..], crate::state::AgentTimeline::task_items);
            if items.is_empty() {
                continue;
            }
            let counts = TaskCounts::from_items(items);
            let status = desc.agent_status();
            snapshot.totals.add(counts);
            snapshot.workspace_groups.push(AgentTasksGroup {
                agent_id: parent_id.to_owned(),
                provider_subagent: Some(key),
                title: desc.display_title().to_owned(),
                status,
                items: items.to_vec(),
                counts,
                progress: None,
                background_tasks: 0,
            });
        }
    }

    snapshot.workspace_groups.sort_by(|a, b| {
        (b.counts.in_progress > 0)
            .cmp(&(a.counts.in_progress > 0))
            .then_with(|| (b.status == AgentStatus::Running).cmp(&(a.status == AgentStatus::Running)))
            .then_with(|| b.counts.open().cmp(&a.counts.open()))
            .then_with(|| a.title.cmp(&b.title))
            .then_with(|| a.agent_id.cmp(&b.agent_id))
    });

    snapshot
}

/// Computes `(open, done, total)` across all task checklists shown in the Explorer Tasks tab.
/// O(agents in selected workspace), zero heap allocation.
pub(crate) fn explorer_task_totals(state: &AppState) -> (usize, usize, usize) {
    let mut totals = TaskCounts::default();
    let mut excluded_agent_id: Option<&str> = None;

    if let Some(key) = state.viewing_provider_subagent.as_ref() {
        if let Some(tl) = state.provider_subagent_timelines.get(key) {
            totals.add(TaskCounts::from_items(tl.task_items()));
        }
    } else if let Some(agent_id) = state.selected_agent_id.as_deref()
        && state.agents.contains_key(agent_id)
    {
        excluded_agent_id = Some(agent_id);
        if let Some(tl) = state.timelines.get(agent_id) {
            totals.add(TaskCounts::from_items(tl.task_items()));
        }
        if !state.provider_subagent_timelines.is_empty() {
            let subs = state.provider_subagents_of(agent_id);
            if !subs.is_empty() {
                for ((parent_id, sub_id), tl) in &state.provider_subagent_timelines {
                    if parent_id == agent_id && subs.iter().any(|d| d.id == *sub_id) {
                        totals.add(TaskCounts::from_items(tl.task_items()));
                    }
                }
            }
        }
    }

    if let Some(ws_id) = state.explorer_workspace_id() {
        for (id, entry) in &state.agents {
            if excluded_agent_id == Some(id.as_str())
                || entry.snapshot.archived_at.is_some()
                || entry.snapshot.workspace_id.as_deref() != Some(ws_id)
            {
                continue;
            }
            if let Some(tl) = state.timelines.get(id) {
                totals.add(TaskCounts::from_items(tl.task_items()));
            }
        }
    }

    (totals.open(), totals.done(), totals.total)
}

struct BorrowedTasksGroup<'a> {
    agent_id: &'a str,
    provider_subagent: Option<(&'a str, &'a str)>,
    title: &'a str,
    status: AgentStatus,
    items: &'a [TodoItem],
    counts: TaskCounts,
    progress: Option<AgentProgress>,
    background_tasks: usize,
}

#[derive(Default)]
struct BorrowedTasksSnapshot<'a> {
    primary: Option<BorrowedTasksGroup<'a>>,
    workspace_groups: Vec<BorrowedTasksGroup<'a>>,
    totals: TaskCounts,
}

impl BorrowedTasksSnapshot<'_> {
    fn is_empty(&self) -> bool {
        let primary_empty = self.primary.as_ref().is_none_or(|p| {
            p.items.is_empty() && p.progress.is_none() && p.background_tasks == 0
        });
        primary_empty && self.workspace_groups.is_empty()
    }
}

fn collect_borrowed_tasks<'a>(state: &'a AppState) -> BorrowedTasksSnapshot<'a> {
    let mut snapshot = BorrowedTasksSnapshot::default();
    let mut excluded_agent_id: Option<&str> = None;

    if let Some(key @ (parent_id, sub_id)) = state.viewing_provider_subagent.as_ref() {
        let items = state
            .provider_subagent_timelines
            .get(key)
            .map_or(&[][..], crate::state::AgentTimeline::task_items);
        let counts = TaskCounts::from_items(items);
        let desc = state
            .provider_subagents_of(parent_id)
            .iter()
            .find(|d| d.id == *sub_id);
        let title = desc.map_or(sub_id.as_str(), |d| d.display_title());
        let status = desc.map_or(AgentStatus::Idle, crate::protocol::ProviderSubagentDescriptor::agent_status);
        snapshot.totals.add(counts);
        snapshot.primary = Some(BorrowedTasksGroup {
            agent_id: parent_id.as_str(),
            provider_subagent: Some((parent_id.as_str(), sub_id.as_str())),
            title,
            status,
            items,
            counts,
            progress: None,
            background_tasks: 0,
        });
    } else if let Some(agent_id) = state.selected_agent_id.as_deref()
        && let Some(entry) = state.agents.get(agent_id)
    {
        excluded_agent_id = Some(agent_id);
        let items = state
            .timelines
            .get(agent_id)
            .map_or(&[][..], crate::state::AgentTimeline::task_items);
        let counts = TaskCounts::from_items(items);
        let progress = entry.snapshot.progress();
        let background_tasks = entry.snapshot.background_tasks();
        snapshot.totals.add(counts);
        snapshot.primary = Some(BorrowedTasksGroup {
            agent_id,
            provider_subagent: None,
            title: entry.snapshot.display_title(),
            status: state.agent_status(agent_id),
            items,
            counts,
            progress,
            background_tasks,
        });
    }

    if let Some(ws_id) = state.explorer_workspace_id() {
        for (id, entry) in &state.agents {
            if excluded_agent_id == Some(id.as_str()) {
                continue;
            }
            if entry.snapshot.archived_at.is_some()
                || entry.snapshot.workspace_id.as_deref() != Some(ws_id)
            {
                continue;
            }
            let items = state
                .timelines
                .get(id)
                .map_or(&[][..], crate::state::AgentTimeline::task_items);
            let progress = entry.snapshot.progress();
            let background_tasks = entry.snapshot.background_tasks();
            if items.is_empty() && progress.is_none() && background_tasks == 0 {
                continue;
            }
            let counts = TaskCounts::from_items(items);
            snapshot.totals.add(counts);
            snapshot.workspace_groups.push(BorrowedTasksGroup {
                agent_id: id.as_str(),
                provider_subagent: None,
                title: entry.snapshot.display_title(),
                status: state.agent_status(id),
                items,
                counts,
                progress,
                background_tasks,
            });
        }
    }

    if state.viewing_provider_subagent.is_none()
        && !state.provider_subagent_timelines.is_empty()
        && let Some(parent_id) = state.selected_agent_id.as_deref()
    {
        for desc in state.provider_subagents_of(parent_id) {
            let items = state
                .provider_subagent_timelines
                .iter()
                .find_map(|((p_id, s_id), tl)| {
                    (p_id == parent_id && s_id == &desc.id).then_some(tl.task_items())
                })
                .unwrap_or(&[]);
            if items.is_empty() {
                continue;
            }
            let counts = TaskCounts::from_items(items);
            let status = desc.agent_status();
            snapshot.totals.add(counts);
            snapshot.workspace_groups.push(BorrowedTasksGroup {
                agent_id: parent_id,
                provider_subagent: Some((parent_id, desc.id.as_str())),
                title: desc.display_title(),
                status,
                items,
                counts,
                progress: None,
                background_tasks: 0,
            });
        }
    }

    snapshot.workspace_groups.sort_by(|a, b| {
        (b.counts.in_progress > 0)
            .cmp(&(a.counts.in_progress > 0))
            .then_with(|| (b.status == AgentStatus::Running).cmp(&(a.status == AgentStatus::Running)))
            .then_with(|| b.counts.open().cmp(&a.counts.open()))
            .then_with(|| a.title.cmp(b.title))
            .then_with(|| a.agent_id.cmp(b.agent_id))
    });

    snapshot
}

enum InspectedKey<'a> {
    Primary { agent_id: &'a str, idx: usize },
    Workspace { agent_id: &'a str, sub_id: &'a str, idx: usize },
}

fn parse_inspected_key(raw: &str) -> Option<InspectedKey<'_>> {
    if let Some(rest) = raw.strip_prefix("primary:") {
        let (agent_id, idx_str) = rest.rsplit_once(':')?;
        return Some(InspectedKey::Primary {
            agent_id,
            idx: idx_str.parse().ok()?,
        });
    }
    if let Some(rest) = raw.strip_prefix("ws:") {
        let (head, idx_str) = rest.rsplit_once(':')?;
        let (agent_id, sub_id) = head.rsplit_once(':')?;
        return Some(InspectedKey::Workspace {
            agent_id,
            sub_id,
            idx: idx_str.parse().ok()?,
        });
    }
    None
}

enum TasksAction {
    SelectAgent(String),
    OpenProviderSubagent(String, String),
    OpenTasksBoard,
    ToggleInspect(String),
    CopyText(String),
    ClearFilter,
}

enum FlatTaskRow<'a> {
    SectionHeader {
        title: &'static str,
        count: usize,
    },
    AgentHeader {
        group: &'a BorrowedTasksGroup<'a>,
    },
    ProgressNote {
        text: String,
    },
    Task {
        is_primary: bool,
        agent_id: &'a str,
        sub_id: &'a str,
        idx: usize,
        text: &'a str,
        status: TaskStatus,
        expanded: bool,
    },
}

pub(super) fn show(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    let can_open_board =
        state.config.timeline_tasks.use_kanban_board();

    if state.selected_agent_id.is_none() && state.explorer_workspace_id().is_none() {
        let board_btn = can_open_board
            .then(|| TextButton::new(ButtonKind::Secondary, "Open Tasks board"));
        if empty_state(
            ui,
            p,
            Icon::ListChecks,
            "Tasks",
            "Select an agent or workspace to view live tasks and progress.",
            board_btn,
        ) {
            state.open_view(ActiveView::Tasks);
        }
        return;
    }

    let (mut filter, mut inspected) = with_explorer_state(view_id(), |view| {
        (view.tasks_filter, view.tasks_inspected.clone())
    });

    if inspected.is_some()
        && ui.memory(|m| m.focused().is_none())
        && !egui::Popup::is_any_open(ui.ctx())
        && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape))
    {
        inspected = None;
        with_explorer_state(view_id(), |view| view.tasks_inspected = None);
        state.changes.pane(Pane::Explorer);
        ui.ctx().request_repaint();
    }

    let snapshot = collect_borrowed_tasks(state);
    let parsed_inspected = inspected.as_deref().and_then(parse_inspected_key);
    let mut action: Option<TasksAction> = None;
    let mut filter_changed = false;

    sub_bar(ui, p, sub_bar_height(), |ui| {
        if let Some(next) = segmented_control(
            ui,
            p,
            &[
                (TasksFilter::All, "All"),
                (TasksFilter::Open, "Open"),
                (TasksFilter::Done, "Done"),
            ],
            filter,
        ) {
            filter = next;
            with_explorer_state(view_id(), |view| {
                view.tasks_filter = next;
                view.tasks_inspected = None;
            });
            filter_changed = true;
            ui.ctx().request_repaint();
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if can_open_board
                && IconButton::new(Icon::SquareKanban, "Open Tasks board")
                    .show(ui, p)
                    .clicked()
            {
                action = Some(TasksAction::OpenTasksBoard);
            }
            if snapshot.totals.total > 0 {
                let summary = format!("{}/{} done", snapshot.totals.done(), snapshot.totals.total);
                ui.add(egui::Label::new(muted(p, summary)).truncate());
            }
        });
    });

    if snapshot.is_empty() {
        let board_btn = can_open_board
            .then(|| TextButton::new(ButtonKind::Secondary, "Open Tasks board"));
        if empty_state(
            ui,
            p,
            Icon::ListChecks,
            "No tasks yet",
            "Tasks and plan steps reported by agents in this workspace appear here.",
            board_btn,
        ) {
            action = Some(TasksAction::OpenTasksBoard);
        }
        drop(snapshot);
        if filter_changed {
            state.changes.pane(Pane::Explorer);
        }
        apply_action(state, action, ui.ctx());
        return;
    }

    if let Some(primary) = snapshot.primary.as_ref()
        && (!primary.items.is_empty() || primary.progress.is_some() || primary.background_tasks > 0)
    {
        show_primary_summary(ui, p, primary);
        hairline(ui, p);
    }

    let mut rows: Vec<FlatTaskRow<'_>> = Vec::new();

    if let Some(primary) = snapshot.primary.as_ref() {
        let primary_count = primary
            .items
            .iter()
            .filter(|item| TaskStatus::from_todo(item).matches_filter(filter))
            .count();
        if primary_count > 0 {
            if !snapshot.workspace_groups.is_empty() {
                rows.push(FlatTaskRow::SectionHeader {
                    title: "Current agent",
                    count: primary_count,
                });
            }
            for (idx, item) in primary.items.iter().enumerate() {
                let status = TaskStatus::from_todo(item);
                if !status.matches_filter(filter) {
                    continue;
                }
                let expanded = matches!(
                    parsed_inspected,
                    Some(InspectedKey::Primary { agent_id, idx: i })
                        if agent_id == primary.agent_id && i == idx
                );
                rows.push(FlatTaskRow::Task {
                    is_primary: true,
                    agent_id: primary.agent_id,
                    sub_id: "",
                    idx,
                    text: &item.text,
                    status,
                    expanded,
                });
            }
        }
    }

    if !snapshot.workspace_groups.is_empty() {
        let mut ws_rows: Vec<FlatTaskRow<'_>> = Vec::new();
        let mut ws_task_count = 0usize;
        for group in &snapshot.workspace_groups {
            let group_count = group
                .items
                .iter()
                .filter(|item| TaskStatus::from_todo(item).matches_filter(filter))
                .count();
            let show_progress_only = group.items.is_empty()
                && filter != TasksFilter::Done
                && (group.progress.is_some() || group.background_tasks > 0);
            if group_count == 0 && !show_progress_only {
                continue;
            }
            ws_rows.push(FlatTaskRow::AgentHeader { group });
            if show_progress_only {
                if let Some(progress) = &group.progress {
                    let note = match progress.status.as_deref() {
                        Some(st) => format!("{}% · {st}", progress.percent),
                        None => format!("{}% complete", progress.percent),
                    };
                    ws_rows.push(FlatTaskRow::ProgressNote { text: note });
                } else if group.background_tasks > 0 {
                    ws_rows.push(FlatTaskRow::ProgressNote {
                        text: format!("{} running", plural(group.background_tasks, "background task")),
                    });
                }
            }
            let sub_tag = group.provider_subagent.map_or("", |(_, s)| s);
            for (idx, item) in group.items.iter().enumerate() {
                let status = TaskStatus::from_todo(item);
                if !status.matches_filter(filter) {
                    continue;
                }
                let expanded = matches!(
                    parsed_inspected,
                    Some(InspectedKey::Workspace { agent_id, sub_id, idx: i })
                        if agent_id == group.agent_id && sub_id == sub_tag && i == idx
                );
                ws_rows.push(FlatTaskRow::Task {
                    is_primary: false,
                    agent_id: group.agent_id,
                    sub_id: sub_tag,
                    idx,
                    text: &item.text,
                    status,
                    expanded,
                });
                ws_task_count += 1;
            }
        }
        if !ws_rows.is_empty() {
            rows.push(FlatTaskRow::SectionHeader {
                title: "Workspace tasks",
                count: ws_task_count,
            });
            rows.extend(ws_rows);
        }
    }

    if rows.is_empty() {
        let (title, detail) = match filter {
            TasksFilter::Open => (
                "No open tasks",
                "All recorded tasks are completed or skipped.",
            ),
            TasksFilter::Done => (
                "No completed tasks",
                "Completed and skipped tasks will appear here.",
            ),
            TasksFilter::All => (
                "No checklist items yet",
                "Reported progress is shown above. Checklist steps will appear here.",
            ),
        };
        let reset = (filter != TasksFilter::All)
            .then(|| TextButton::new(ButtonKind::Secondary, "Show all"));
        if empty_state(ui, p, Icon::ListChecks, title, detail, reset) {
            action = Some(TasksAction::ClearFilter);
        }
        drop(snapshot);
        if filter_changed {
            state.changes.pane(Pane::Explorer);
        }
        apply_action(state, action, ui.ctx());
        return;
    }

    let scroll_key = match state.selected_agent_id.as_deref() {
        Some(id) => format!("explorer_tasks/{id}"),
        None => "explorer_tasks/workspace".to_owned(),
    };
    let width = (ui.available_width() - 2.0 * MARGIN).max(120.0);

    // Precompute exact cumulative vertical positions so viewport culling is O(log N) and layout
    // only touches visible rows (at most one expanded row measures wrapped detail text).
    let row_gap = 2.0;
    let top_pad = 6.0;
    let section_h = ui_row(24.0).ceil();
    let agent_h = ui_row(28.0).ceil();
    let progress_h = ui_row(24.0).ceil();
    let task_h = ui_row(30.0).ceil();

    let mut tops = Vec::with_capacity(rows.len() + 1);
    let mut y = top_pad;
    let mut expanded_detail_galley: Option<std::sync::Arc<egui::Galley>> = None;
    for row in &rows {
        tops.push(y);
        let h = match row {
            FlatTaskRow::SectionHeader { .. } => section_h,
            FlatTaskRow::AgentHeader { .. } => agent_h,
            FlatTaskRow::ProgressNote { .. } => progress_h,
            FlatTaskRow::Task {
                text,
                expanded: true,
                ..
            } => {
                let detail_w = (width - 28.0).max(80.0);
                let mut job =
                    LayoutJob::simple((*text).to_owned(), ui_font(Weight::Regular, 12.5), p.foreground, detail_w);
                job.wrap.break_anywhere = true;
                let galley = ui.painter().layout_job(job);
                let detail_h = (galley.size().y + ui_row(38.0)).ceil();
                expanded_detail_galley = Some(galley);
                task_h + detail_h
            }
            FlatTaskRow::Task { expanded: false, .. } => task_h,
        };
        y += h + row_gap;
    }
    let total_height = (y + top_pad).ceil();
    tops.push(total_height);

    let anim_time = state.anim_time();
    let area = ScrollArea::vertical().auto_shrink([false, false]);
    tab_scroll(ui, &scroll_key, area, |ui, area| {
        area.show_viewport(ui, |ui, viewport| {
            let (outer, _) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), total_height), Sense::hover());
            let first = tops
                .partition_point(|&top| top < viewport.min.y)
                .saturating_sub(1)
                .min(rows.len());
            let last = tops
                .partition_point(|&top| top <= viewport.max.y)
                .min(rows.len());
            for idx in first..last {
                let row_top = outer.top() + tops[idx];
                let row_h = (tops[idx + 1] - tops[idx] - row_gap).max(1.0);
                let rect = Rect::from_min_size(
                    Pos2::new(outer.left() + MARGIN, row_top),
                    Vec2::new(width, row_h),
                );
                let mut child = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(rect)
                        .layout(Layout::top_down(Align::Min)),
                );
                match &rows[idx] {
                    FlatTaskRow::SectionHeader { title, count } => {
                        paint_section_header(&mut child, p, rect, title, *count);
                    }
                    FlatTaskRow::AgentHeader { group } => {
                        if let Some(a) = paint_agent_header(&mut child, p, rect, group, anim_time) {
                            action = Some(a);
                        }
                    }
                    FlatTaskRow::ProgressNote { text } => {
                        paint_progress_note(&mut child, p, rect, text);
                    }
                    FlatTaskRow::Task {
                        is_primary,
                        agent_id,
                        sub_id,
                        idx: item_idx,
                        text,
                        status,
                        expanded,
                    } => {
                        let detail = if *expanded {
                            expanded_detail_galley.as_ref()
                        } else {
                            None
                        };
                        if let Some(a) = paint_task_row(
                            &mut child,
                            p,
                            rect,
                            task_h,
                            *is_primary,
                            agent_id,
                            sub_id,
                            *item_idx,
                            text,
                            *status,
                            detail,
                        ) {
                            action = Some(a);
                        }
                    }
                }
            }
        })
    });

    drop(snapshot);
    if filter_changed {
        state.changes.pane(Pane::Explorer);
    }
    apply_action(state, action, ui.ctx());
}

fn apply_action(state: &mut AppState, action: Option<TasksAction>, ctx: &egui::Context) {
    match action {
        Some(TasksAction::SelectAgent(id)) => {
            state.select_agent(id);
            state.changes.pane(Pane::Explorer);
        }
        Some(TasksAction::OpenProviderSubagent(parent_id, sub_id)) => {
            state.open_provider_subagent(parent_id, sub_id);
            state.changes.pane(Pane::Explorer);
        }
        Some(TasksAction::OpenTasksBoard) => {
            state.open_view(ActiveView::Tasks);
        }
        Some(TasksAction::ToggleInspect(key)) => {
            with_explorer_state(view_id(), |view| {
                if view.tasks_inspected.as_deref() == Some(key.as_str()) {
                    view.tasks_inspected = None;
                } else {
                    view.tasks_inspected = Some(key);
                }
            });
            state.changes.pane(Pane::Explorer);
            ctx.request_repaint();
        }
        Some(TasksAction::CopyText(text)) => {
            write_clipboard_text(ctx, &text);
            state.show_toast(Toast::done("Copied task"));
        }
        Some(TasksAction::ClearFilter) => {
            with_explorer_state(view_id(), |view| {
                view.tasks_filter = TasksFilter::All;
                view.tasks_inspected = None;
            });
            state.changes.pane(Pane::Explorer);
            ctx.request_repaint();
        }
        None => {}
    }
}

fn row_radius(p: &Palette) -> CornerRadius {
    if p.macos9 || p.win2k || p.nextstep {
        CornerRadius::ZERO
    } else if p.winxp {
        CornerRadius::same(4)
    } else {
        CornerRadius::same(6)
    }
}

fn show_primary_summary(ui: &mut Ui, p: &Palette, group: &BorrowedTasksGroup<'_>) {
    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(16, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 4.0;

            if group.counts.total > 0 {
                let done = group.counts.done();
                let total = group.counts.total;
                let pct = ((done as f32 / total as f32) * 100.0).round() as u32;
                ui.allocate_ui_with_layout(
                    Vec2::new(ui.available_width(), ui_row(20.0)),
                    Layout::right_to_left(Align::Center),
                    |ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        ui.label(muted(p, format!("{done}/{total} · {pct}%")));
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            let title = egui::RichText::new(group.title)
                                .font(ui_font(Weight::Medium, 12.5))
                                .color(p.foreground);
                            ui.add(egui::Label::new(title).truncate());
                        });
                    },
                );

                let share = done as f32 / total as f32;
                let bar_color = if done == total {
                    p.status_success
                } else if group.counts.failed > 0 && group.counts.in_progress == 0 {
                    p.dot_danger
                } else {
                    p.meter()
                };
                let (bar_rect, _) =
                    ui.allocate_exact_size(Vec2::new(ui.available_width(), 5.0), Sense::hover());
                paint_meter(ui, p, bar_rect, share, bar_color);

                let breakdown = format_status_breakdown(group.counts);
                if !breakdown.is_empty() {
                    ui.label(muted(p, breakdown));
                }
            } else if let Some(progress) = &group.progress {
                ui.allocate_ui_with_layout(
                    Vec2::new(ui.available_width(), ui_row(20.0)),
                    Layout::right_to_left(Align::Center),
                    |ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        ui.label(muted(p, format!("{}%", progress.percent)));
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            let title = egui::RichText::new(group.title)
                                .font(ui_font(Weight::Medium, 12.5))
                                .color(p.foreground);
                            ui.add(egui::Label::new(title).truncate());
                        });
                    },
                );
                let bar_color = if progress.percent >= 100 {
                    p.status_success
                } else {
                    p.meter()
                };
                let (bar_rect, _) =
                    ui.allocate_exact_size(Vec2::new(ui.available_width(), 5.0), Sense::hover());
                paint_meter(ui, p, bar_rect, f32::from(progress.percent) / 100.0, bar_color);
            }

            if let Some(progress) = &group.progress {
                let text = match progress.status.as_deref() {
                    Some(st) if group.counts.total > 0 => format!("Progress: {}% · {st}", progress.percent),
                    Some(st) => st.to_owned(),
                    None if group.counts.total > 0 => format!("Progress: {}%", progress.percent),
                    None => String::new(),
                };
                if !text.is_empty() {
                    ui.label(muted(p, text));
                }
            }

            if group.background_tasks > 0 {
                ui.label(muted(
                    p,
                    format!("{} running", plural(group.background_tasks, "background task")),
                ));
            }
        });
}

pub(crate) fn format_status_breakdown(counts: TaskCounts) -> String {
    let mut parts = Vec::new();
    if counts.in_progress > 0 {
        parts.push(format!("{} in progress", counts.in_progress));
    }
    if counts.pending > 0 {
        parts.push(format!("{} pending", counts.pending));
    }
    if counts.completed > 0 {
        parts.push(format!("{} completed", counts.completed));
    }
    if counts.failed > 0 {
        parts.push(format!("{} failed", counts.failed));
    }
    if counts.skipped > 0 {
        parts.push(format!("{} skipped", counts.skipped));
    }
    parts.join(" · ")
}

fn paint_section_header(ui: &mut Ui, p: &Palette, rect: Rect, title: &str, count: usize) {
    let cy = rect.center().y;
    paint_truncated_text(
        ui.painter(),
        rect.left() + 8.0,
        cy,
        (rect.width() - 44.0).max(0.0),
        title,
        ui_font(Weight::Medium, 11.5),
        p.foreground_muted,
    );
    if count > 0 {
        paint_cached_text(
            ui.painter(),
            Pos2::new(rect.right() - 8.0, cy),
            Align2::RIGHT_CENTER,
            &count.to_string(),
            ui_font(Weight::Regular, 11.5),
            p.foreground_extra_muted,
        );
    }
}

fn paint_agent_header(
    ui: &mut Ui,
    p: &Palette,
    rect: Rect,
    group: &BorrowedTasksGroup<'_>,
    anim_time: f64,
) -> Option<TasksAction> {
    let id = ui.scope_id().with(("tasks_agent", group.agent_id, group.provider_subagent));
    let resp = ui.interact(rect, id, Sense::click());
    let hovered = resp.hovered() || resp.has_focus();
    paint_hover(ui, p, resp.id, rect, row_radius(p), hovered);
    paint_focus_ring(ui, p, rect, &resp);
    let cy = rect.center().y;
    paint_status_indicator(ui.painter(), Pos2::new(rect.left() + 14.0, cy), group.status, p, anim_time);

    let right_label = if group.counts.total > 0 {
        format!("{}/{}", group.counts.done(), group.counts.total)
    } else if let Some(progress) = &group.progress {
        format!("{}%", progress.percent)
    } else {
        String::new()
    };
    let right_w = if right_label.is_empty() {
        0.0
    } else {
        let g = cached_no_wrap_galley(
            ui.painter(),
            &right_label,
            ui_font(Weight::Regular, 11.5),
            p.foreground_extra_muted,
        );
        let w = g.size().x;
        let at = Pos2::new(rect.right() - 8.0 - w, row_galley_top(ui.painter(), cy, &g));
        ui.painter().galley(at, g, p.foreground_extra_muted);
        w + 12.0
    };
    let title_x = rect.left() + 28.0;
    paint_truncated_text(
        ui.painter(),
        title_x,
        cy,
        (rect.right() - 8.0 - right_w - title_x).max(0.0),
        group.title,
        ui_font(Weight::Medium, 12.5),
        if hovered { p.foreground } else { p.foreground_muted },
    );

    resp.widget_info(|| {
        let spoken = if group.counts.total > 0 {
            format!(
                "Open agent {}, {} of {} tasks done",
                group.title,
                group.counts.done(),
                group.counts.total
            )
        } else {
            format!("Open agent {}", group.title)
        };
        WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), spoken)
    });
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let resp = if resp.hovered() || resp.contains_pointer() {
        tooltip(resp, p, &format!("Switch to {}", group.title), None)
    } else {
        resp
    };
    if resp.clicked() {
        return Some(match group.provider_subagent {
            Some((parent, sub)) => {
                TasksAction::OpenProviderSubagent(parent.to_owned(), sub.to_owned())
            }
            None => TasksAction::SelectAgent(group.agent_id.to_owned()),
        });
    }
    None
}

fn paint_progress_note(ui: &mut Ui, p: &Palette, rect: Rect, text: &str) {
    paint_truncated_text(
        ui.painter(),
        rect.left() + 28.0,
        rect.center().y,
        (rect.width() - 36.0).max(0.0),
        text,
        ui_font(Weight::Regular, 12.0),
        p.foreground_muted,
    );
}

#[allow(clippy::too_many_arguments)]
fn paint_task_row(
    ui: &mut Ui,
    p: &Palette,
    rect: Rect,
    header_h: f32,
    is_primary: bool,
    agent_id: &str,
    sub_id: &str,
    idx: usize,
    text: &str,
    status: TaskStatus,
    expanded_galley: Option<&std::sync::Arc<egui::Galley>>,
) -> Option<TasksAction> {
    let header_rect = Rect::from_min_size(rect.min, Vec2::new(rect.width(), header_h));
    let id = ui.scope_id().with(("task_row", is_primary, agent_id, sub_id, idx));
    let resp = ui.interact(header_rect, id, Sense::click());
    let hovered = resp.hovered() || resp.has_focus();
    let expanded = expanded_galley.is_some();

    let radius = row_radius(p);
    if expanded {
        ui.painter().rect(
            rect,
            radius,
            p.surface1,
            Stroke::new(1.0, p.border),
            StrokeKind::Inside,
        );
    }
    paint_hover(ui, p, resp.id, header_rect, radius, hovered);
    paint_focus_ring(ui, p, header_rect, &resp);

    let bg = if expanded { p.surface1 } else { active_diff_surface(ui, p) };
    let cy = header_rect.center().y;
    let icon_x = header_rect.left() + 14.0;
    paint_icon(ui, status.icon(), Pos2::new(icon_x, cy), 14.0, p.status_text(status.tint(p), bg));

    let badge = match status {
        TaskStatus::InProgress | TaskStatus::Failed | TaskStatus::Skipped => Some(status.label()),
        TaskStatus::Pending | TaskStatus::Completed => None,
    };
    let badge_w = if let Some(badge_text) = badge {
        let color = match status {
            TaskStatus::InProgress => p.status_text(p.dot_running, bg),
            TaskStatus::Failed => p.status_text(p.dot_danger, bg),
            _ => p.foreground_extra_muted,
        };
        let g = cached_no_wrap_galley(
            ui.painter(),
            badge_text,
            ui_font(Weight::Medium, 11.0),
            color,
        );
        let w = g.size().x;
        let at = Pos2::new(header_rect.right() - 8.0 - w, row_galley_top(ui.painter(), cy, &g));
        ui.painter().galley(at, g, color);
        w + 10.0
    } else {
        0.0
    };

    let text_x = header_rect.left() + 28.0;
    let max_text_w = (header_rect.right() - 8.0 - badge_w - text_x).max(0.0);
    let text_color = match status {
        TaskStatus::Completed | TaskStatus::Skipped => p.foreground_muted,
        TaskStatus::InProgress | TaskStatus::Pending | TaskStatus::Failed => p.foreground,
    };
    let font = ui_font(
        if status == TaskStatus::InProgress {
            Weight::Medium
        } else {
            Weight::Regular
        },
        13.0,
    );
    let text_w = paint_truncated_text(ui.painter(), text_x, cy, max_text_w, text, font, text_color);
    if status == TaskStatus::Completed && text_w > 0.0 {
        ui.painter().hline(
            text_x..=(text_x + text_w),
            cy.round_to_pixels(ui.pixels_per_point()),
            Stroke::new(1.0, p.foreground_extra_muted),
        );
    }

    resp.widget_info(|| {
        let spoken = format!("{text}, {}", status.label());
        WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), expanded, spoken)
    });
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let resp = if !expanded && (resp.hovered() || resp.contains_pointer()) {
        let tip = format!("{text} ({})", status.label());
        tooltip(resp, p, &tip, None)
    } else {
        resp
    };
    if resp.clicked() {
        let key = if is_primary {
            format!("primary:{agent_id}:{idx}")
        } else {
            format!("ws:{agent_id}:{sub_id}:{idx}")
        };
        return Some(TasksAction::ToggleInspect(key));
    }

    if let Some(detail_galley) = expanded_galley {
        ui.painter().hline(
            (rect.left() + 10.0)..=(rect.right() - 10.0),
            header_rect.bottom(),
            Stroke::new(1.0, p.border),
        );
        let detail_top = header_rect.bottom() + 6.0;
        ui.painter().galley(
            Pos2::new(rect.left() + 14.0, detail_top),
            detail_galley.clone(),
            p.foreground,
        );
        let footer_y = detail_top + detail_galley.size().y + ui_row(14.0);
        paint_cached_text(
            ui.painter(),
            Pos2::new(rect.left() + 14.0, footer_y),
            Align2::LEFT_CENTER,
            &format!("Status: {}", status.label()),
            ui_font(Weight::Regular, 11.5),
            p.foreground_muted,
        );
        let copy_pos = Pos2::new(rect.right() - 18.0, footer_y);
        if IconButton::new(Icon::Copy, "Copy task")
            .small()
            .show_at(ui, p, copy_pos, id.with("copy"))
            .clicked()
        {
            return Some(TasksAction::CopyText(text.to_owned()));
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::test_support::todo;
    use crate::protocol::{AgentSnapshot, TimelineItem};
    use crate::state::{AgentEntry, AgentTimeline, ConnectionState, ExplorerTab};
    use crate::ui::explorer::show_right_explorer;

    fn test_state() -> (egui::Context, AppState) {
        let ctx = egui::Context::default();
        let mut state = AppState::new(
            "ws://127.0.0.1:1/ws".into(),
            None,
            crate::theme::ThemeKind::Light,
            fastframe_text::detect(),
            None,
            crate::config::AppConfig::default(),
        );
        state.connection = ConnectionState::Connected(
            serde_json::from_value(serde_json::json!({ "hostname": "test-host" })).unwrap(),
        );
        state.show_right_explorer = true;
        state.right_explorer_width = 380.0;
        state.explorer.active_tab = ExplorerTab::Tasks;
        (ctx, state)
    }

    fn add_agent(state: &mut AppState, id: &str, ws_id: &str, title: &str) {
        let snap: AgentSnapshot = serde_json::from_value(serde_json::json!({
            "id": id,
            "workspaceId": ws_id,
            "cwd": "/repo",
            "title": title,
            "status": "running",
        }))
        .unwrap();
        state
            .agents
            .insert(id.to_owned(), AgentEntry::from_snapshot(snap, None));
    }

    fn render_texts(ctx: &egui::Context, state: &mut AppState, width: f32) -> Vec<String> {
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 520.0));
        let input = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| show_right_explorer(ui, state));
        out.textures_delta.clear();
        out.shapes
            .into_iter()
            .filter_map(|s| match s.shape {
                egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn task_status_maps_all_five_states_and_filters() {
        assert_eq!(TaskStatus::from_todo(&todo("a", Some("pending"), false)), TaskStatus::Pending);
        assert_eq!(TaskStatus::from_todo(&todo("b", Some("in_progress"), false)), TaskStatus::InProgress);
        assert_eq!(TaskStatus::from_todo(&todo("c", Some("completed"), false)), TaskStatus::Completed);
        assert_eq!(TaskStatus::from_todo(&todo("d", Some("done"), false)), TaskStatus::Completed);
        assert_eq!(TaskStatus::from_todo(&todo("e", None, true)), TaskStatus::Completed);
        assert_eq!(TaskStatus::from_todo(&todo("f", Some("failed"), false)), TaskStatus::Failed);
        assert_eq!(TaskStatus::from_todo(&todo("g", Some("skipped"), false)), TaskStatus::Skipped);
        assert_eq!(TaskStatus::from_todo(&todo("h", Some("cancelled"), false)), TaskStatus::Skipped);

        assert!(TaskStatus::InProgress.is_open());
        assert!(TaskStatus::Pending.is_open());
        assert!(!TaskStatus::Completed.is_open());
        assert!(!TaskStatus::Failed.is_open());
        assert!(!TaskStatus::Skipped.is_open());

        assert!(TaskStatus::Pending.matches_filter(TasksFilter::Open));
        assert!(TaskStatus::InProgress.matches_filter(TasksFilter::Open));
        assert!(TaskStatus::Failed.matches_filter(TasksFilter::Open));
        assert!(!TaskStatus::Completed.matches_filter(TasksFilter::Open));
        assert!(TaskStatus::Completed.matches_filter(TasksFilter::Done));
        assert!(TaskStatus::Skipped.matches_filter(TasksFilter::Done));
    }

    #[test]
    fn tasks_tab_renders_empty_populated_filtered_and_workspace_states() {
        let (ctx, mut state) = test_state();
        with_explorer_state(view_id(), |view| {
            view.tasks_filter = TasksFilter::All;
            view.tasks_inspected = None;
        });

        // 1. No agent or workspace selected -> clear empty state.
        let texts = render_texts(&ctx, &mut state, 460.0);
        assert!(texts.iter().any(|t| t == "Tasks"), "{texts:?}");
        assert!(
            texts
                .iter()
                .any(|t| t.contains("Select an agent or workspace")),
            "{texts:?}"
        );

        // 2. Workspace and agent selected, no tasks yet -> helpful empty state.
        let ws = serde_json::json!({ "id": "ws-1", "workspaceDirectory": "/repo" });
        state
            .workspaces
            .insert("ws-1".into(), serde_json::from_value(ws).unwrap());
        add_agent(&mut state, "a1", "ws-1", "Builder");
        state.selected_workspace_id = Some("ws-1".into());
        state.selected_agent_id = Some("a1".into());

        let texts = render_texts(&ctx, &mut state, 460.0);
        assert!(texts.iter().any(|t| t == "No tasks yet"), "{texts:?}");

        // 3. Populate tasks for active agent + sibling agent in same workspace.
        let mut tl1 = AgentTimeline::new("a1");
        tl1.push_item(
            TimelineItem::Todo {
                items: vec![
                    todo("Inspect explorer", Some("completed"), true),
                    todo("Implement Tasks tab", Some("in_progress"), false),
                    todo("Run cargo test", Some("pending"), false),
                ],
            },
            "2026-12-30T00:00:00Z",
            Some(1),
        );
        state.timelines.insert("a1".into(), tl1);

        add_agent(&mut state, "a2", "ws-1", "Reviewer");
        let mut tl2 = AgentTimeline::new("a2");
        tl2.push_item(
            TimelineItem::Todo {
                items: vec![todo("Review PR diff", Some("pending"), false)],
            },
            "2026-12-30T00:00:00Z",
            Some(1),
        );
        state.timelines.insert("a2".into(), tl2);

        // Count badge totals: 3 open (2 in a1 + 1 in a2), 1 done, 4 total.
        assert_eq!(explorer_task_totals(&state), (3, 1, 4));

        let texts = render_texts(&ctx, &mut state, 460.0);
        assert!(texts.iter().any(|t| t == "3"), "tab count badge should show 3 open: {texts:?}");
        assert!(texts.iter().any(|t| t == "Implement Tasks tab"), "{texts:?}");
        assert!(texts.iter().any(|t| t == "Run cargo test"), "{texts:?}");
        assert!(texts.iter().any(|t| t == "Workspace tasks"), "{texts:?}");
        assert!(texts.iter().any(|t| t == "Reviewer"), "{texts:?}");
        assert!(texts.iter().any(|t| t == "Review PR diff"), "{texts:?}");

        // 4. Filter to Done -> hides pending/in-progress items, keeps completed item.
        with_explorer_state(view_id(), |view| view.tasks_filter = TasksFilter::Done);
        let texts = render_texts(&ctx, &mut state, 460.0);
        assert!(texts.iter().any(|t| t == "Inspect explorer"), "{texts:?}");
        assert!(!texts.iter().any(|t| t == "Run cargo test"), "{texts:?}");
        assert!(!texts.iter().any(|t| t == "Review PR diff"), "{texts:?}");

        // 5. Reset filter to All for clean shared state.
        with_explorer_state(view_id(), |view| view.tasks_filter = TasksFilter::All);
    }

    #[test]
    fn tasks_tab_shows_agent_progress_background_work_and_inspected_detail() {
        let (ctx, mut state) = test_state();
        with_explorer_state(view_id(), |view| {
            view.tasks_filter = TasksFilter::All;
            view.tasks_inspected = None;
        });

        let ws = serde_json::json!({ "id": "ws-1", "workspaceDirectory": "/repo" });
        state
            .workspaces
            .insert("ws-1".into(), serde_json::from_value(ws).unwrap());
        let snap: AgentSnapshot = serde_json::from_value(serde_json::json!({
            "id": "a1",
            "workspaceId": "ws-1",
            "cwd": "/repo",
            "title": "Worker",
            "status": "running",
            "metadata": {
                "paseo.progress": {
                    "percent": 65,
                    "status": "Running integration checks"
                }
            },
            "backgroundWork": { "count": 2 }
        }))
        .unwrap();
        state
            .agents
            .insert("a1".into(), AgentEntry::from_snapshot(snap, None));
        state.selected_workspace_id = Some("ws-1".into());
        state.selected_agent_id = Some("a1".into());

        // Even before any todo items exist, progress and background work appear (not empty).
        let texts = render_texts(&ctx, &mut state, 460.0);
        assert!(texts.iter().any(|t| t == "65%"), "{texts:?}");
        assert!(
            texts.iter().any(|t| t == "Running integration checks"),
            "{texts:?}"
        );
        assert!(
            texts.iter().any(|t| t == "2 background tasks running"),
            "{texts:?}"
        );

        // Add a task and inspect it -> expanded detail shows explicit Status label.
        let mut tl = AgentTimeline::new("a1");
        tl.push_item(
            TimelineItem::Todo {
                items: vec![todo("Verify Explorer Tasks detail drawer", Some("failed"), false)],
            },
            "2026-12-30T00:00:00Z",
            Some(1),
        );
        state.timelines.insert("a1".into(), tl);
        with_explorer_state(view_id(), |view| {
            view.tasks_inspected = Some("primary:a1:0".into());
        });

        let texts = render_texts(&ctx, &mut state, 460.0);
        assert!(texts.iter().any(|t| t == "Status: Failed"), "{texts:?}");

        with_explorer_state(view_id(), |view| view.tasks_inspected = None);
    }

    #[test]
    fn tasks_tab_virtualizes_large_task_list_to_visible_rows() {
        let (ctx, mut state) = test_state();
        with_explorer_state(view_id(), |view| {
            view.tasks_filter = TasksFilter::All;
            view.tasks_inspected = None;
        });

        let ws = serde_json::json!({ "id": "ws-1", "workspaceDirectory": "/repo" });
        state
            .workspaces
            .insert("ws-1".into(), serde_json::from_value(ws).unwrap());
        add_agent(&mut state, "a1", "ws-1", "ScaleAgent");
        state.selected_workspace_id = Some("ws-1".into());
        state.selected_agent_id = Some("a1".into());

        let items: Vec<TodoItem> = (0..1000)
            .map(|i| todo(&format!("Task item #{i:04}"), Some("pending"), false))
            .collect();
        let mut tl = AgentTimeline::new("a1");
        tl.push_item(
            TimelineItem::Todo { items },
            "2026-12-30T00:00:00Z",
            Some(1),
        );
        state.timelines.insert("a1".into(), tl);

        let texts = render_texts(&ctx, &mut state, 460.0);
        let painted_tasks = texts
            .iter()
            .filter(|t| t.starts_with("Task item #"))
            .count();
        assert!(
            painted_tasks > 0 && painted_tasks < 40,
            "expected viewport culling to paint only visible rows, got {painted_tasks}"
        );
        assert_eq!(explorer_task_totals(&state), (1000, 0, 1000));
    }

    #[test]
    fn workspace_aggregation_excludes_archived_and_other_workspaces_and_sorts_active_first() {
        let (_ctx, mut state) = test_state();
        let ws1 = serde_json::json!({ "id": "ws-1", "workspaceDirectory": "/repo" });
        let ws2 = serde_json::json!({ "id": "ws-2", "workspaceDirectory": "/other" });
        state
            .workspaces
            .insert("ws-1".into(), serde_json::from_value(ws1).unwrap());
        state
            .workspaces
            .insert("ws-2".into(), serde_json::from_value(ws2).unwrap());

        add_agent(&mut state, "primary", "ws-1", "Coordinator");
        add_agent(&mut state, "idle-sib", "ws-1", "Alpha Idle");
        add_agent(&mut state, "active-sib", "ws-1", "Zeta Active");
        add_agent(&mut state, "other-ws", "ws-2", "Other Workspace");

        // Mark archived agent in ws-1.
        let archived_snap: AgentSnapshot = serde_json::from_value(serde_json::json!({
            "id": "archived-sib",
            "workspaceId": "ws-1",
            "cwd": "/repo",
            "title": "Archived Worker",
            "status": "idle",
            "archivedAt": "2026-12-29T00:00:00Z"
        }))
        .unwrap();
        state.agents.insert(
            "archived-sib".into(),
            AgentEntry::from_snapshot(archived_snap, None),
        );
        state.agents.get_mut("idle-sib").unwrap().snapshot.status = "idle".into();

        for (id, items) in [
            ("idle-sib", vec![todo("Idle task", Some("pending"), false)]),
            ("active-sib", vec![todo("Active task", Some("in_progress"), false)]),
            ("other-ws", vec![todo("Other ws task", Some("pending"), false)]),
            ("archived-sib", vec![todo("Archived task", Some("pending"), false)]),
        ] {
            let mut tl = AgentTimeline::new(id);
            tl.push_item(TimelineItem::Todo { items }, "2026-12-30T00:00:00Z", Some(1));
            state.timelines.insert(id.into(), tl);
        }

        state.selected_workspace_id = Some("ws-1".into());
        state.selected_agent_id = Some("primary".into());

        let snapshot = collect_workspace_tasks(&state);
        assert_eq!(snapshot.workspace_groups.len(), 2);
        assert_eq!(snapshot.workspace_groups[0].agent_id, "active-sib");
        assert_eq!(snapshot.workspace_groups[1].agent_id, "idle-sib");
        assert_eq!(explorer_task_totals(&state), (2, 0, 2));
    }

    #[test]
    fn tasks_tab_is_visible_and_refresh_dirties_explorer_pane() {
        let (ctx, mut state) = test_state();
        let ws = serde_json::json!({ "id": "ws-1", "workspaceDirectory": "/repo" });
        state
            .workspaces
            .insert("ws-1".into(), serde_json::from_value(ws).unwrap());
        add_agent(&mut state, "a1", "ws-1", "Builder");
        state.selected_workspace_id = Some("ws-1".into());
        state.selected_agent_id = Some("a1".into());
        state.explorer.active_tab = ExplorerTab::Files;

        // Tasks tab is visible even when another tab is active and there are 0 tasks.
        let texts = render_texts(&ctx, &mut state, 460.0);
        assert!(texts.iter().any(|t| t == "Tasks"), "{texts:?}");

        // Narrow width with extra tabs gracefully collapses to icon mode without panicking.
        state.connection = ConnectionState::Connected(
            serde_json::from_value(serde_json::json!({
                "hostname": "test-host",
                "features": { "workspaceBoard": true }
            }))
            .unwrap(),
        );
        state.right_explorer_width = 310.0;
        let narrow_texts = render_texts(&ctx, &mut state, 310.0);
        assert!(!narrow_texts.iter().any(|t| t == "Tasks"), "{narrow_texts:?}");

        // Switching to Tasks and refreshing marks Pane::Explorer dirty and fetches timeline.
        state.explorer.active_tab = ExplorerTab::Tasks;
        let _ = std::mem::take(&mut state.changes);
        state.refresh_explorer_for_selected();
        let mut expected = crate::pane::Changes::default();
        expected.pane(Pane::Explorer);
        expected.rows("a1", 0);
        assert_eq!(state.changes, expected);
    }
}
