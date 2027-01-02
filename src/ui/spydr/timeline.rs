use super::*;
use crate::spydr::Outcome;
use crate::ui::execution_timeline::duration;
use egui::{Align2, pos2, vec2};

#[derive(Clone, Copy)]
enum State {
    Running,
    Reviewing,
    Approval,
    Completed,
    Failed,
    Queued,
    Waiting,
    Paused,
    Stopped,
    Unknown,
}

impl State {
    fn style(self, p: &Palette) -> (&'static str, Icon, Color32) {
        match self {
            Self::Running => ("Running", Icon::Zap, p.work()),
            Self::Reviewing => ("In review", Icon::Eye, p.status_merged),
            Self::Approval => ("Awaiting approval", Icon::Star, p.status_warning),
            Self::Completed => ("Completed", Icon::CircleCheck, p.status_success),
            Self::Failed => ("Failed", Icon::CircleX, p.status_danger),
            Self::Queued => ("Queued", Icon::Clock, p.foreground_muted),
            Self::Waiting => ("Waiting for subtasks", Icon::Hourglass, p.foreground_muted),
            Self::Paused => ("Paused", Icon::Pause, p.status_warning),
            Self::Stopped => ("Stopped", Icon::CircleStop, p.foreground_muted),
            Self::Unknown => ("Unknown", Icon::CircleAlert, p.foreground_muted),
        }
    }
}

#[derive(Clone, Copy)]
struct Span {
    task: TaskId,
    depth: usize,
    role: Option<(Role, usize)>,
    identity: Role,
    chat: task_menu::ChatTarget,
    status: State,
    start: i64,
    end: i64,
    live: bool,
}

impl Span {
    fn end_at(&self, now: i64) -> i64 {
        if self.live { self.end.max(now) } else { self.end }
    }
}

#[derive(Default)]
pub(super) struct Projection {
    key: Option<(TaskId, u64)>,
    rows: Vec<Span>,
    axis: Option<Axis>,
    live: bool,
    replay_rows: Option<(i64, Vec<Span>)>,
}

impl Projection {
    pub(super) fn for_run(spydr: &Spydr, run: TaskId) -> Self {
        let mut projection = Self::default();
        projection.sync(spydr, run);
        projection
    }

    fn sync(&mut self, spydr: &Spydr, run: TaskId) {
        let key = (run, spydr.timeline_revision());
        if self.key == Some(key) {
            return;
        }
        self.key = Some(key);
        self.replay_rows = None;
        self.rows = spans(spydr, run);
        self.axis = self
            .rows
            .iter()
            .map(|row| row.start)
            .min()
            .zip(self.rows.iter().map(|row| row.end).max())
            .map(|(start, end)| Axis { start, end });
        self.live = self.rows.iter().any(|row| row.live);
    }
}

fn spans(spydr: &Spydr, root: TaskId) -> Vec<Span> {
    let mut events = BTreeMap::<TaskId, (Option<i64>, i64)>::new();
    for &index in spydr.activity(root).iter().rev() {
        let event = &spydr.log()[index];
        let timestamps = events.entry(event.task).or_insert((None, event.at));
        if event.what == What::Submitted {
            timestamps.0 = Some(event.at);
        }
        timestamps.1 = event.at;
    }

    layout(spydr.tasks(), spydr.all_calls(), &events, root)
}

fn layout(tasks: &BTreeMap<TaskId, Task>, active_calls: &[Call], events: &BTreeMap<TaskId, (Option<i64>, i64)>, root: TaskId) -> Vec<Span> {
    let Some(run) = tasks.get(&root) else {
        return Vec::new();
    };
    let origin = run
        .created
        .or_else(|| events.get(&root).and_then(|times| times.0))
        .or(run.began)
        .or(run.ended)
        .or_else(|| events.values().map(|times| times.1).min());
    let mut calls = BTreeMap::<TaskId, Vec<&Call>>::new();
    for call in active_calls {
        calls.entry(call.task).or_default().push(call);
    }
    let mut pending = vec![(root, 0, false, origin)];
    let mut visited = HashSet::new();
    let mut rows = Vec::new();
    while let Some((id, depth, parent_paused, parent_start)) = pending.pop() {
        let Some(task) = tasks.get(&id).filter(|_| visited.insert(id)) else {
            continue;
        };
        let paused = parent_paused || task.paused;
        let calls = calls.get(&id).map(Vec::as_slice).unwrap_or_default();
        let began = task
            .began
            .or_else(|| calls.iter().filter_map(|call| call.began().or(call.since())).min());
        let latest = events
            .get(&id)
            .map(|times| times.1)
            .into_iter()
            .chain(task.attempts.iter().map(|attempt| attempt.ended))
            .max();
        let active = matches!(task.status, Status::Working | Status::Decomposing | Status::Reviewing)
            && (calls.is_empty() || calls.iter().any(|call| !call.is_queued()));
        let live = active && !paused && task.ended.is_none();
        let status = match task.status {
            Status::Closed => State::Completed,
            Status::Failed => State::Failed,
            Status::AwaitingApproval => State::Approval,
            _ if paused => State::Paused,
            Status::Blocked => State::Waiting,
            Status::Reviewing if active => State::Reviewing,
            _ if active => State::Running,
            _ => State::Queued,
        };
        let start = began.or(task.created).or(task.ended).or(latest).or(parent_start);
        let end = task.ended.or(latest).or(start);
        let start = start.or(end).unwrap_or(i64::MAX);
        let end = end.unwrap_or(start).max(start);
        rows.push(Span {
            task: id,
            depth,
            role: None,
            identity: role_style::task_role(task, calls.iter().min_by_key(|call| call.is_queued()).map(|call| call.role)),
            chat: task_menu::ChatTarget::Task,
            status,
            start,
            end,
            live: live && start != i64::MAX,
        });

        for (index, attempt) in task.attempts.iter().enumerate() {
            let status = match attempt.outcome {
                Outcome::Completed => State::Completed,
                Outcome::Failed => State::Failed,
                Outcome::Stopped => State::Stopped,
                Outcome::Unknown => State::Unknown,
            };
            rows.push(Span {
                task: id,
                depth: depth + 1,
                role: Some((attempt.role, attempt.seat)),
                identity: attempt.role,
                chat: task_menu::ChatTarget::Recorded(index),
                status,
                start: attempt.began,
                end: attempt.ended.max(attempt.began),
                live: false,
            });
        }
        for call in calls {
            let live = !call.is_queued();
            let status = match (live, call.role) {
                (false, _) => State::Queued,
                (true, Role::Reviewer) => State::Reviewing,
                (true, _) => State::Running,
            };
            let start = call.began().or_else(|| call.since()).unwrap_or(end);
            rows.push(Span {
                task: id,
                depth: depth + 1,
                role: Some(call.seat()),
                identity: call.role,
                chat: task_menu::ChatTarget::Active(call.role, call.seat().1),
                status,
                start,
                end: start,
                live,
            });
        }
        pending.extend(
            task.children
                .iter()
                .rev()
                .map(|&child| (child, depth + 1, paused, (start != i64::MAX).then_some(start))),
        );
    }
    if rows.iter().any(|row| row.start == i64::MAX) {
        let first = rows
            .iter()
            .map(|row| row.start)
            .filter(|&start| start != i64::MAX)
            .min()
            .unwrap_or(0);
        for row in rows.iter_mut().filter(|row| row.start == i64::MAX) {
            row.start = first;
            row.end = first;
        }
    }
    // Waiting and paused tasks include time spent by their subtasks and agent attempts.
    let mut parents: Vec<usize> = Vec::new();
    let mut parent_rows = Vec::with_capacity(rows.len());
    for (index, row) in rows.iter().enumerate() {
        parents.truncate(row.depth);
        parent_rows.push(parents.last().copied());
        if row.role.is_none() {
            parents.push(index);
        }
    }
    for (index, parent) in parent_rows.into_iter().enumerate().rev() {
        if let Some(parent) = parent.filter(|&parent| matches!(rows[parent].status, State::Waiting | State::Paused)) {
            rows[parent].end = rows[parent].end.max(rows[index].end);
            rows[parent].live |= rows[index].live;
        }
    }
    rows
}

#[derive(Clone, Copy)]
struct Axis {
    start: i64,
    end: i64,
}

impl Axis {
    fn x(self, track: Rect, time: i64) -> f32 {
        self.x_elapsed(track, time.saturating_sub(self.start) as f64)
    }

    fn x_elapsed(self, track: Rect, elapsed: f64) -> f32 {
        let span = self.end.saturating_sub(self.start).max(1) as f64;
        let fraction = (elapsed / span).clamp(0.0, 1.0);
        (track.left() + track.width() * fraction as f32)
            .round()
            .clamp(track.left(), track.right())
    }

    fn bar(self, track: Rect, start: i64, end: i64) -> Rect {
        let minimum = track.width().min(4.0);
        let left = self.x(track, start).min(track.right() - minimum);
        let right = self.x(track, end).max(left + minimum);
        Rect::from_min_max(pos2(left, track.top()), pos2(right, track.bottom()))
    }

    fn replay_bar(self, track: Rect, start: i64, end: i64, cursor: f64) -> Option<Rect> {
        let bar = self.bar(track, start, end);
        let head = self.x_elapsed(track, cursor);
        (head > bar.left()).then(|| bar.with_max_x(bar.right().min(head)))
    }
}

fn split(rect: Rect) -> (f32, f32) {
    let label = (rect.width() * 0.39).min(360.0).round();
    let right_pad = ui_row(64.0);
    (rect.left() + label, (rect.right() - right_pad).max(rect.left() + label + 1.0))
}

fn show_header(ui: &mut Ui, p: &Palette) -> bool {
    let mut closed = false;
    ui.horizontal(|ui| {
        ui.set_min_height(ui_row(24.0));
        ui.label(heading_text(p, "Execution timeline"));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if IconButton::new(Icon::X, "Close timeline").small().show(ui, p).clicked() {
                closed = true;
            }
        });
    });
    ui.add_space(8.0);
    closed
}

pub(super) fn show(ui: &mut Ui, state: &AppState, look: &Look, run: TaskId, projection: &mut Projection) -> (Option<TaskId>, Option<Action>, bool) {
    let p = &state.palette;
    let spydr = &state.spydr;
    let now = state.frame_now_secs;
    projection.sync(spydr, run);
    let Some(mut axis) = projection.axis else {
        let closed = show_header(ui, p);
        ui.label(muted(p, "No tasks in this run."));
        return (None, None, closed);
    };
    if projection.live {
        axis.end = axis.end.max(now);
        let wait = crate::ui::widgets::until_next_second();
        ui.ctx().request_repaint_after(wait);
        crate::pane::changes_in_duration(wait);
    }

    show_rows(ui, state, look, run, axis, &projection.rows, None)
}

pub(super) fn show_replay(
    ui: &mut Ui, state: &AppState, look: &Look, run: TaskId,
    play: &mut replay::Playback, at: i64, frame: &ReplayFrame,
) -> (Option<TaskId>, Option<Action>, bool) {
    let (start, end) = play.bounds();
    let cursor = play.position();
    let rows = play.timeline.sync_replay(at, start, end, frame);
    show_rows(ui, state, look, run, Axis { start, end }, rows, Some((cursor, frame)))
}

impl Projection {
    fn sync_replay(&mut self, at: i64, start: i64, end: i64, frame: &ReplayFrame) -> &[Span] {
        if self.replay_rows.as_ref().is_none_or(|(key, _)| *key != at) {
            let rows = self.rows.iter().filter_map(|source| {
                let task = frame.tasks.get(&source.task)?;
                let mut row = *source;
                if let Some((role, _)) = row.role {
                    if row.start > at || matches!(row.status, State::Queued) {
                        return None;
                    }
                    if row.live || row.end > at {
                        row.status = if role == Role::Reviewer { State::Reviewing } else { State::Running };
                    }
                } else {
                    let role = frame.agents.get(&row.task).and_then(|agents| agents.first()).map(|agent| agent.role);
                    row.identity = role_style::task_role(task, role);
                    row.status = match (task.status, role) {
                        (Status::Closed, _) => State::Completed,
                        (Status::Failed, _) => State::Failed,
                        (Status::AwaitingApproval, _) => State::Approval,
                        (Status::Blocked, _) => State::Waiting,
                        (Status::Reviewing, _) => State::Reviewing,
                        (_, Some(Role::Reviewer)) => State::Reviewing,
                        (_, Some(_)) => State::Running,
                        _ => State::Queued,
                    };
                    row.start = task.created.unwrap_or(start);
                    row.end = task.ended.unwrap_or(end);
                    row.live = false;
                }
                Some(row)
            }).collect();
            self.replay_rows = Some((at, rows));
        }
        &self.replay_rows.as_ref().unwrap().1
    }
}

fn show_rows(
    ui: &mut Ui, state: &AppState, look: &Look, run: TaskId, axis: Axis, rows: &[Span], replay: Option<(f64, &ReplayFrame)>,
) -> (Option<TaskId>, Option<Action>, bool) {
    let p = &state.palette;
    let tasks = replay.map_or_else(|| state.spydr.tasks(), |(_, frame)| &frame.tasks);
    let cursor = replay.map(|(cursor, _)| cursor);
    let now = state.frame_now_secs;
    let closed = show_header(ui, p);
    if rows.is_empty() {
        ui.label(muted(p, "No tasks in this run."));
        return (None, None, closed);
    }
    let Axis { start, end } = axis;
    let (ruler, _) = ui.allocate_exact_size(vec2(ui.available_width(), ui_row(24.0)), Sense::hover());
    let mut picked = None;
    let mut action = None;
    let height = ui_row(42.0);
    ui.spacing_mut().item_spacing.y = 0.0;
    let area = egui::ScrollArea::vertical()
        .id_salt(("spydr_timeline", run))
        .auto_shrink([false, false])
        .show_rows(ui, height, rows.len(), |ui, shown| {
            for row in &rows[shown] {
                let response = show_row(ui, look, axis, row, &tasks[&row.task].title, now, height, cursor);
                if cursor.is_none() {
                    action = task_menu::show(ui, &response, state, row.task, row.chat, None).or(action.take());
                }
                if response.clicked() {
                    picked = Some(row.task);
                }
            }
        });
    let ruler = ruler.with_max_x((area.inner_rect.right() - 12.0).max(ruler.left() + 1.0));
    let (left, right) = split(ruler);
    let painter = ui.painter();
    crate::ui::widgets::paint_cached_text(
        painter,
        ruler.left_center(),
        Align2::LEFT_CENTER,
        "Task",
        ui_font(Weight::Medium, 11.0),
        p.foreground_muted,
    );
    let steps = if end == start || right - left < 56.0 {
        0
    } else if right - left >= 320.0 {
        4
    } else if right - left >= 128.0 {
        2
    } else {
        1
    };
    for tick in 0..=steps {
        let fraction = f64::from(tick) / f64::from(steps.max(1));
        let ms = ((end.saturating_sub(start) as f64 * fraction) * 1000.0).round() as i64;
        let anchor = if tick == 0 {
            Align2::LEFT_CENTER
        } else if tick == steps {
            Align2::RIGHT_CENTER
        } else {
            Align2::CENTER_CENTER
        };
        let x = left + (right - left) * fraction as f32;
        let label = if tick == 0 { "0".to_owned() } else { duration(ms) };
        crate::ui::widgets::paint_cached_text(
            painter,
            pos2(x, ruler.center().y),
            anchor,
            label,
            ui_mono(10.0),
            p.foreground_muted,
        );
    }
    painter.line_segment([ruler.left_bottom(), ruler.right_bottom()], Stroke::new(1.0, p.border));
    if let Some(cursor) = cursor {
        let track = Rect::from_x_y_ranges(left..=right, ruler.y_range());
        let x = axis.x_elapsed(track, cursor);
        let bottom = area.inner_rect.bottom().min(ui.clip_rect().bottom());
        painter.vline(x, ruler.bottom()..=bottom, Stroke::new(1.0, look.playhead()));
        painter.circle_filled(pos2(x, ruler.bottom()), 3.0, look.playhead());
    }

    (picked, action, closed)
}

fn show_row(ui: &mut Ui, look: &Look, axis: Axis, row: &Span, task_title: &str, now: i64, height: f32, cursor: Option<f64>) -> egui::Response {
    let p = &look.p;
    let width = (ui.available_width() - 12.0).max(1.0);
    let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    let attempt = row.role.map(|_| (row.start, row.end));
    let id = ui.scope_id().with(("timeline_task", row.task, row.chat, attempt));
    let response = ui.interact(rect, id, Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
    crate::render_cache::record_widget(&response);
    crate::render_cache::record_tooltip_rect(rect);
    let (track_left, track_right) = split(rect);
    let end = row.end_at(if cursor.is_some() { axis.end } else { now });
    let elapsed = cursor.map_or_else(|| end.saturating_sub(row.start) as f64, |cursor| {
        (cursor.min(end.saturating_sub(axis.start) as f64) - row.start.saturating_sub(axis.start) as f64).max(0.0)
    });
    let timing = duration((elapsed * 1000.0) as i64);
    let (status, status_icon, accent) = row.status.style(p);
    let identity = look.task_role(row.identity);
    let role = row.role.map(|(role, seat)| match role {
        Role::Worker => format!("{} {}", role.label(), seat + 1),
        _ => role.label().to_owned(),
    });
    let title = role.as_deref().unwrap_or(task_title);
    let painter = ui.painter();
    let is_hot = response.hovered() || response.has_focus() || crate::ui::widgets::has_open_menu(ui, &response);
    let row_radius = CornerRadius::same(if p.classic_controls() { 0 } else if p.winxp { 3 } else { 4 });
    crate::ui::widgets::paint_hover(ui, p, response.id, rect, row_radius, is_hot);
    crate::ui::widgets::paint_focus_ring(ui, p, rect, &response);
    let indent = (row.depth as f32 * 12.0).min(rect.width() * 0.15);
    let x = rect.left() + 10.0 + indent;
    let cy = rect.center().y;
    let mark = Rect::from_center_size(pos2(x + 1.0, cy - ui_row(8.0)), vec2(16.0, 16.0));
    let ink = identity.ink;
    painter.rect(mark, identity.radius(mark), p.surface1, Stroke::new(1.0, ink), StrokeKind::Inside);
    paint_icon(ui, identity.icon, mark.center(), 12.0, ink);
    paint_icon(ui, status_icon, pos2(x + 1.0, cy + ui_row(8.0)), 12.0, p.status_text(accent, p.surface1));
    let label_x = x + 20.0;
    let label_width = track_left - label_x - 8.0;
    paint_truncated_text(
        painter,
        label_x,
        cy - ui_row(8.0),
        label_width,
        title,
        ui_font(Weight::Medium, 12.0),
        p.foreground,
    );
    paint_truncated_text(
        painter,
        label_x,
        cy + ui_row(8.0),
        label_width,
        status,
        ui_font(Weight::Regular, 10.5),
        p.foreground_muted,
    );
    let track = Rect::from_min_max(pos2(track_left, cy - 6.0), pos2(track_right, cy + 6.0));
    painter.rect_filled(track, 4.0, crate::ui::widgets::neutral_fill(p));
    let bar = if let Some(cursor) = cursor {
        axis.replay_bar(track, row.start, end, cursor)
    } else {
        Some(axis.bar(track, row.start, end))
    };
    if let Some(bar) = bar {
        painter.rect_filled(bar, identity.radius(bar), ink);
    }
    crate::ui::widgets::paint_cached_text(
        painter,
        pos2(rect.right() - 6.0, cy),
        Align2::RIGHT_CENTER,
        &timing,
        ui_mono(10.0),
        p.foreground_muted,
    );
    response.widget_info(|| {
        let name = if let Some(role) = &role {
            format!("{}, {role}", task_title)
        } else {
            format!("{}, {}", task_title, row.identity.label())
        };
        WidgetInfo::labeled(egui::Role::Button, true, format!("{name}, {status}, {timing}"))
    });
    if response.hovered() {
        let details = role.map_or_else(|| format!("{}, {status}, {timing}", row.identity.label()), |role| format!("{role}, {status}, {timing}"));
        lines_tooltip(response, p, &[(task_title.to_owned(), false), (details, false)])
    } else {
        response
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spydr::Attempt;

    fn run() -> (Spydr, TaskId) {
        let mut spydr = Spydr::default();
        let root = spydr.submit(
            &Draft {
                title: "Run".into(),
                ..Default::default()
            },
            Place {
                workspace: "test".into(),
                cwd: "/repo".into(),
            },
        );
        (spydr, root)
    }

    #[test]
    fn spydr_timeline_lays_out_nested_tasks_and_attempts() {
        let (mut spydr, root) = run();
        let children = spydr.grow(root, &["Working", "Completed", "Failed", "Queued"]);
        let nested = spydr.grow(children[1], &["Nested", "Other"])[0];
        let mut tasks = spydr.tasks().clone();
        for task in tasks.values_mut() {
            task.created = Some(100);
        }
        let [working, completed, failed, queued] = children[..] else {
            panic!("four children")
        };
        for (id, status, began, ended) in [
            (working, Status::Working, Some(110), None),
            (completed, Status::Closed, Some(115), Some(145)),
            (nested, Status::Closed, Some(120), Some(140)),
            (failed, Status::Failed, Some(125), Some(150)),
            (queued, Status::Ready, None, None),
        ] {
            let task = tasks.get_mut(&id).unwrap();
            task.status = status;
            task.began = began;
            task.ended = ended;
        }
        tasks.get_mut(&completed).unwrap().attempts.extend([
            Attempt {
                role: Role::Worker,
                seat: 0,
                agent_id: None,
                began: 115,
                ended: 130,
                outcome: Outcome::Completed,
            },
            Attempt {
                role: Role::Reviewer,
                seat: 0,
                agent_id: None,
                began: 130,
                ended: 145,
                outcome: Outcome::Completed,
            },
        ]);
        let rows = layout(&tasks, &[], &BTreeMap::new(), root);
        assert_eq!(
            rows.iter().map(|row| (row.task, row.depth, row.role)).collect::<Vec<_>>(),
            [
                (root, 0, None),
                (working, 1, None),
                (completed, 1, None),
                (completed, 2, Some((Role::Worker, 0))),
                (completed, 2, Some((Role::Reviewer, 0))),
                (nested, 2, None),
                (tasks[&completed].children[1], 2, None),
                (failed, 1, None),
                (queued, 1, None),
            ]
        );
        assert_eq!((rows[0].start, rows[0].end_at(160)), (100, 160));
        assert!(matches!(rows[1].status, State::Running));
        assert_eq!((rows[1].start, rows[1].end_at(160)), (110, 160));
        assert!(matches!(rows[2].status, State::Completed));
        assert_eq!((rows[2].start, rows[2].end_at(160)), (115, 145));
        assert!(matches!(rows[7].status, State::Failed));
        assert_eq!((rows[7].start, rows[7].end_at(160)), (125, 150));
        assert!(matches!(rows[8].status, State::Queued));
        assert_eq!((rows[8].start, rows[8].end_at(160)), (100, 100));

        let axis = Axis { start: 100, end: 160 };
        let track = Rect::from_min_max(pos2(200.0, 10.0), pos2(320.0, 22.0));
        let bar = axis.bar(track, rows[1].start, rows[1].end_at(160));
        assert_eq!((bar.left(), bar.right()), (220.0, 320.0));
        assert_eq!(axis.bar(track, 160, 160).width(), 4.0);
    }

    #[test]
    fn spydr_timeline_clips_at_a_fractional_playhead_and_keeps_finished_bars() {
        let start = 1_800_000_000;
        let axis = Axis { start, end: start + 100 };
        let track = Rect::from_min_max(pos2(100.0, 0.0), pos2(300.0, 12.0));
        assert!(axis.replay_bar(track, start + 10, start + 25, 8.0).is_none());
        let partial = axis.replay_bar(track, start + 10, start + 25, 12.5).unwrap();
        assert_eq!((partial.left(), partial.right()), (120.0, 125.0));
        let finished = axis.replay_bar(track, start + 10, start + 25, 55.0).unwrap();
        assert_eq!((finished.left(), finished.right()), (120.0, 150.0));
    }

    #[test]
    fn spydr_timeline_handles_empty_and_legacy_runs() {
        let (mut spydr, root) = run();
        let children = spydr.grow(root, &["Known", "Unknown"]);
        let mut tasks = spydr.tasks().clone();
        let events = BTreeMap::new();
        assert!(layout(&BTreeMap::new(), &[], &events, root).is_empty());
        for task in tasks.values_mut() {
            task.created = None;
            task.began = None;
            task.ended = None;
        }
        tasks.get_mut(&children[0]).unwrap().ended = Some(200);
        tasks.get_mut(&children[0]).unwrap().status = Status::Closed;
        let rows = layout(&tasks, &[], &events, root);
        assert!(rows.iter().all(|row| row.start == 200 && row.end == 200 && !row.live));

        tasks.get_mut(&children[0]).unwrap().ended = None;
        let rows = layout(&tasks, &[], &events, root);
        assert!(rows.iter().all(|row| row.start == row.end && !row.live));
    }

    #[test]
    fn spydr_timeline_reuses_projection_and_refreshes_on_task_or_run_change() {
        let (mut spydr, root) = run();
        let other = spydr.submit(
            &Draft {
                title: "Other".into(),
                ..Default::default()
            },
            Place {
                workspace: "test".into(),
                cwd: "/repo".into(),
            },
        );
        let mut projection = Projection::default();
        projection.sync(&spydr, root);
        let rows = projection.rows.as_ptr();
        projection.sync(&spydr, root);
        assert_eq!(projection.rows.as_ptr(), rows);
        spydr.set_paused(root, true);
        projection.sync(&spydr, root);
        assert!(matches!(projection.rows[0].status, State::Paused));
        projection.sync(&spydr, other);
        assert_eq!(projection.rows[0].task, other);
        assert!(matches!(projection.rows[0].status, State::Queued));
    }

    #[test]
    fn spydr_timeline_reuses_replay_rows_cache_and_refreshes_on_timestamp_change() {
        let (mut spydr, root) = run();
        spydr.grow(root, &["Child"]);
        spydr.retime_test_run(root);
        let bounds = spydr.replay_bounds(root).unwrap();
        let history = ReplayHistory::new(&spydr, root, bounds.1, bounds);
        let mut projection = Projection::for_run(&spydr, root);
        let first_at = history.change_at(bounds.0);
        let first_frame = history.frame(first_at);
        let ptr_a = projection.sync_replay(first_at, bounds.0, bounds.1, &first_frame).as_ptr();
        let ptr_b = projection.sync_replay(first_at, bounds.0, bounds.1, &first_frame).as_ptr();
        assert_eq!(ptr_a, ptr_b);

        let next_at = history.next_change(first_at);
        let next_frame = history.frame(next_at);
        let next_rows = projection.sync_replay(next_at, bounds.0, bounds.1, &next_frame);
        assert!(next_rows.len() > 1);
    }
}
