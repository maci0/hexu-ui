use std::collections::VecDeque;
use std::path::Path;

use egui::{
    Align, Align2, CornerRadius, CursorIcon, Layout, Margin, Pos2, Rect, RichText, Role,
    ScrollArea, Sense, Stroke, Ui, UiBuilder, Vec2, WidgetInfo,
};
use fastframe_fonts::Weight;

use crate::client::LiveItem;
use crate::display::{capitalize, clock_time, home_relative, plural};
use crate::icons::Icon;
use crate::protocol::{BackgroundWorkItem, TimelineItem};
use crate::state::{AppState, ConnectionState};
use crate::theme::{Palette, ui_font, ui_mono, ui_row};
use crate::ui::widgets::{
    ButtonKind, CONTROL_HEIGHT, IconButton, TextButton, Tone, badge, confirm_removal, copy_button,
    empty_state, fold_row, hairline, loading_row, muted, paint_cached_text, paint_focus_ring,
    paint_hover, paint_icon, paint_selection, paint_spinner, paint_truncated_text,
    segmented_control, selected_fill, tooltip,
};

const SESSION_LIMIT: usize = 8;
const ENTRY_LIMIT: usize = 128;
const TEXT_LIMIT: usize = 8 * 1024;
const LABEL_LIMIT: usize = 128;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Feed {
    #[default]
    Logs,
    Results,
    Metrics,
}

impl Feed {
    fn label(self) -> &'static str {
        match self {
            Self::Logs => "Logs",
            Self::Results => "Tool results",
            Self::Metrics => "Metrics",
        }
    }
}

struct Entry {
    id: u64,
    time: String,
    label: String,
    text: String,
    truncated: bool,
}

#[derive(Default)]
struct Session {
    agent_id: String,
    logs: VecDeque<Entry>,
    results: VecDeque<Entry>,
    metrics: VecDeque<Entry>,
}

impl Session {
    fn entries(&mut self, feed: Feed) -> &mut VecDeque<Entry> {
        match feed {
            Feed::Logs => &mut self.logs,
            Feed::Results => &mut self.results,
            Feed::Metrics => &mut self.metrics,
        }
    }

    fn feed(&self, feed: Feed) -> &VecDeque<Entry> {
        match feed {
            Feed::Logs => &self.logs,
            Feed::Results => &self.results,
            Feed::Metrics => &self.metrics,
        }
    }
}

/// In-memory only. Both retention and the work per streamed item are bounded.
#[derive(Default)]
pub(crate) struct ActivityInspector {
    sessions: VecDeque<Session>,
    next_id: u64,
}

impl ActivityInspector {
    pub(crate) fn clear(&mut self) {
        self.sessions.clear();
    }

    pub(crate) fn forget(&mut self, agent_id: &str) {
        self.sessions.retain(|session| session.agent_id != agent_id);
    }

    fn record(&mut self, agent_id: &str, feed: Feed, time: &str, label: &str, text: &str) {
        if text.is_empty() {
            return;
        }
        let session = self
            .sessions
            .iter()
            .position(|session| session.agent_id == agent_id);
        if let Some(index) = session {
            let session = self.sessions.remove(index).expect("session index is valid");
            self.sessions.push_back(session);
        } else {
            if self.sessions.len() == SESSION_LIMIT {
                self.sessions.pop_front();
            }
            self.sessions.push_back(Session {
                agent_id: agent_id.to_owned(),
                ..Session::default()
            });
        }
        let entries = self
            .sessions
            .back_mut()
            .expect("session was inserted")
            .entries(feed);
        if entries.len() == ENTRY_LIMIT {
            entries.pop_front();
        }
        self.next_id = self.next_id.wrapping_add(1);
        let text_slice = if feed == Feed::Logs {
            &text[text.ceil_char_boundary(text.len().saturating_sub(TEXT_LIMIT))..]
        } else {
            prefix(text, TEXT_LIMIT)
        };
        entries.push_back(Entry {
            id: self.next_id,
            time: prefix(time, LABEL_LIMIT).to_owned(),
            label: prefix(label, LABEL_LIMIT).to_owned(),
            text: text_slice.to_owned(),
            truncated: text_slice.len() != text.len(),
        });
    }

    pub(crate) fn observe(
        &mut self,
        agent_id: &str,
        live: &LiveItem,
        step_ms: Option<i64>,
    ) -> bool {
        let first_id = self.next_id;
        let time = &live.timestamp;
        match &live.item {
            TimelineItem::Error { message } => {
                self.record(agent_id, Feed::Logs, time, "Error", message)
            }
            TimelineItem::Notification { level, message } => {
                self.record(agent_id, Feed::Logs, time, level, message)
            }
            TimelineItem::ToolCall {
                name,
                status,
                detail,
                error,
                ..
            } => {
                let name = prefix(name, LABEL_LIMIT);
                if let Some(detail) = detail {
                    if let Some(output) = detail.output.as_deref() {
                        self.record(agent_id, Feed::Logs, time, name, output);
                    }
                    if let Some(result) = detail
                        .result
                        .as_deref()
                        .or(detail.output.as_deref())
                        .or(detail.content.as_deref())
                    {
                        self.record(agent_id, Feed::Results, time, name, result);
                    }
                }
                if let Some(error) = error.as_ref().and_then(serde_json::Value::as_str) {
                    self.record(agent_id, Feed::Results, time, name, error);
                }
                if crate::core_services::activity_presentation()
                    .classify_tool_phase(status)
                    .is_terminal()
                {
                    let mut text = format!("Status: {status}");
                    if let Some(ms) = step_ms {
                        text.push_str(&format!("\nDuration: {ms} ms"));
                    }
                    if let Some(code) = detail.as_ref().and_then(|detail| detail.exit_code) {
                        text.push_str(&format!("\nExit code: {code}"));
                    }
                    self.record(agent_id, Feed::Metrics, time, name, &text);
                }
            }
            _ => {}
        }
        if !live.turn_metrics.is_empty() {
            let mut text = String::new();
            for metric in live.turn_metrics.iter().take(24) {
                use std::fmt::Write;
                let _ = writeln!(
                    text,
                    "{}: {}",
                    prefix(&metric.label, LABEL_LIMIT),
                    prefix(&metric.value, LABEL_LIMIT)
                );
            }
            self.record(
                agent_id,
                Feed::Metrics,
                time,
                live.turn_id.as_deref().unwrap_or("Turn"),
                &text,
            );
        }
        self.next_id != first_id
    }
}

fn prefix(text: &str, limit: usize) -> &str {
    &text[..text.floor_char_boundary(limit.min(text.len()))]
}

enum Action {
    LoadJobs,
    StopAgent(String),
    StopJob(BackgroundWorkItem),
}

/// Returns true when Inspector takes the conversation pane.
pub(super) fn show(
    ui: &mut Ui,
    state: &mut AppState,
    agent_id: &str,
    pane_id: Option<u64>,
) -> bool {
    let Some(agent) = state.agents.get(agent_id).map(|entry| &entry.snapshot) else {
        return false;
    };
    let p = state.palette;
    let connected = matches!(state.connection, ConnectionState::Connected(_));
    let reads_jobs = connected && state.features().agent_background_work;
    let workspace = agent
        .workspace_id
        .as_ref()
        .and_then(|id| state.workspaces.get(id));
    let pull = workspace.and_then(|workspace| workspace.pull_request());
    let children = state.subagents.of(agent_id);
    let provider_children = state
        .provider_subagents
        .get(agent_id)
        .map_or(&[][..], Vec::as_slice);
    let jobs = agent.background_tasks();
    let scope = ui.make_persistent_id(("session-activity", pane_id, agent_id));
    let expanded_id = scope.with("expanded");
    let inspector_id = scope.with("inspector");
    let mut expanded = ui
        .data(|data| data.get_temp::<bool>(expanded_id))
        .unwrap_or_default();
    let mut inspector = ui
        .data(|data| data.get_temp::<bool>(inspector_id))
        .unwrap_or_default();
    let was_expanded = expanded;
    let mut action = None;

    ui.push_id(scope, |ui| {
        let subagent_count = children.len() + provider_children.len();
        let status_label = capitalize(&agent.status);
        let label = format!(
            "Activity · {} · {} · {}{}",
            status_label,
            plural(subagent_count, "subagent"),
            plural(jobs, "job"),
            if pull.is_some() { " · PR" } else { "" },
        );
        egui::Frame::new()
            .inner_margin(Margin::symmetric(12, 4))
            .show(ui, |ui| {
                fold_row(ui, &p, &label, &mut expanded, |ui| {
                    let tab = if inspector {
                        "Conversation"
                    } else {
                        "Inspector"
                    };
                    if TextButton::new(ButtonKind::Secondary, tab)
                        .show(ui, &p)
                        .clicked()
                    {
                        inspector = !inspector;
                    }
                });
            });
        hairline(ui, &p);
        if expanded {
            egui::Frame::new()
                .inner_margin(Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = 4.0;
                    if connected && agent.is_running() {
                        let row_h = ui_row(CONTROL_HEIGHT);
                        let (_, area) =
                            ui.allocate_space(Vec2::new(ui.available_width(), row_h));
                        let mut slot = ui.new_child(
                            UiBuilder::new()
                                .id_salt("current-session")
                                .max_rect(area)
                                .layout(Layout::left_to_right(Align::Center)),
                        );
                        action_row(
                            &mut slot,
                            &p,
                            agent_id,
                            "Current session",
                            true,
                            false,
                            state.anim_time(),
                            || {
                                action = Some(Action::StopAgent(agent_id.to_owned()));
                            },
                        );
                    }
                    let env_path = home_relative(Path::new(&agent.cwd));
                    let env_resp = activity_label(
                        ui,
                        &p,
                        &format!("Environment · {}", prefix(&env_path, 512)),
                    );
                    if !agent.cwd.is_empty() {
                        tooltip(env_resp, &p, &agent.cwd, None);
                    }
                    if let Some(workspace) = workspace {
                        let kind = capitalize(prefix(&workspace.workspace_kind, LABEL_LIMIT));
                        let branch = prefix(
                            workspace.branch.as_deref().unwrap_or(&workspace.name),
                            LABEL_LIMIT,
                        );
                        let ws_label = format!("Workspace · {kind} · {branch}");
                        let ws_resp = activity_label(ui, &p, &ws_label);
                        tooltip(ws_resp, &p, &ws_label, None);
                    }
                    if let Some(pull) = pull {
                        let label = format!(
                            "{} · {} · {}",
                            pull.name(),
                            pull.state().label(),
                            prefix(&pull.title, LABEL_LIMIT)
                        );
                        if super::pull_request::is_web_link(&pull.url) {
                            if pull_request_link_row(ui, &p, &label, &pull.url) {
                                ui.ctx().open_url(egui::OpenUrl::new_tab(&pull.url));
                            }
                        } else {
                            activity_label(ui, &p, &label);
                        }
                    }
                    if !children.is_empty() || !provider_children.is_empty() {
                        ui.add_space(4.0);
                        section_header(ui, &p, "Subagents", Some(subagent_count));
                        rows(
                            ui,
                            &p,
                            "activity-subagents",
                            children.len() + provider_children.len(),
                            |ui, index| {
                                if let Some(id) = children.get(index) {
                                    if let Some(child) =
                                        state.agents.get(id).map(|entry| &entry.snapshot)
                                    {
                                        let label = format!(
                                            "{} · {}",
                                            prefix(child.display_title(), LABEL_LIMIT),
                                            capitalize(&child.status),
                                        );
                                        action_row(
                                            ui,
                                            &p,
                                            id,
                                            &label,
                                            connected && child.is_running(),
                                            false,
                                            state.anim_time(),
                                            || {
                                                action = Some(Action::StopAgent(id.clone()));
                                            },
                                        );
                                    }
                                } else {
                                    let child_idx = index - children.len();
                                    let child = &provider_children[child_idx];
                                    let label = format!(
                                        "{} · {}",
                                        prefix(child.display_title(), LABEL_LIMIT),
                                        capitalize(&child.status),
                                    );
                                    let child_key = format!("provider-subagent-{child_idx}");
                                    action_row(
                                        ui,
                                        &p,
                                        &child_key,
                                        &label,
                                        false,
                                        false,
                                        state.anim_time(),
                                        || {},
                                    );
                                }
                            },
                        );
                    }
                    if jobs > 0 || reads_jobs {
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            ui.set_min_height(ui_row(24.0));
                            ui.spacing_mut().item_spacing.x = 6.0;
                            ui.label(
                                RichText::new("Background jobs")
                                    .font(ui_font(Weight::Medium, 12.0))
                                    .color(p.foreground),
                            );
                            if jobs > 0 {
                                ui.label(muted(&p, format!("{jobs} running")));
                            }
                            if reads_jobs {
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if IconButton::new(Icon::RefreshCw, "Refresh jobs")
                                        .small()
                                        .show(ui, &p)
                                        .clicked()
                                    {
                                        action = Some(Action::LoadJobs);
                                    }
                                });
                            }
                        });
                    }
                    if reads_jobs {
                        if let Some(items) = state.background_work.get(agent_id) {
                            if items.is_empty() {
                                activity_label(ui, &p, "No background jobs.");
                            } else {
                                let can_stop = state.features().agent_background_work_stop;
                                rows(ui, &p, "activity-jobs", items.len(), |ui, index| {
                                    let item = &items[index];
                                    let title = item
                                        .description
                                        .as_deref()
                                        .or(item.command.as_deref())
                                        .unwrap_or(&item.kind);
                                    action_row(
                                        ui,
                                        &p,
                                        &item.id,
                                        prefix(title, LABEL_LIMIT),
                                        can_stop && item.is_stoppable(),
                                        state.stopping_work.contains(&item.id),
                                        state.anim_time(),
                                        || {
                                            action = Some(Action::StopJob(item.clone()));
                                        },
                                    );
                                });
                            }
                        } else {
                            loading_row(ui, &p, "Loading jobs…");
                        }
                    } else if jobs > 0 {
                        let note = if !connected {
                            "Connect to inspect background jobs."
                        } else {
                            "Background job details are unavailable on this host."
                        };
                        activity_label(ui, &p, note);
                    }
                });
            hairline(ui, &p);
        }
        if inspector {
            // A transcript jump must still be able to reach its normal destination.
            if state
                .pending_timeline_jump
                .as_ref()
                .is_some_and(|(target, _)| target == agent_id)
            {
                inspector = false;
            } else {
                show_inspector(
                    ui,
                    &p,
                    state
                        .activity_inspector
                        .sessions
                        .iter()
                        .find(|s| s.agent_id == agent_id),
                );
            }
        }
    });
    ui.data_mut(|data| {
        data.insert_temp(expanded_id, expanded);
        data.insert_temp(inspector_id, inspector);
    });
    if action.is_none() && reads_jobs && expanded && !was_expanded {
        action = Some(Action::LoadJobs);
    }
    match action {
        Some(Action::LoadJobs) => state.list_background_work(agent_id),
        Some(Action::StopAgent(id)) => state.stop_agent(id),
        Some(Action::StopJob(item)) => state.stop_background_work(agent_id, &item),
        None => {}
    }
    inspector
}

fn card_radius(p: &Palette, radius: u8) -> CornerRadius {
    if p.macos9 || p.win2k || p.nextstep {
        CornerRadius::ZERO
    } else if p.winxp {
        CornerRadius::same(radius.min(4))
    } else {
        CornerRadius::same(radius)
    }
}

fn activity_label(ui: &mut Ui, p: &Palette, label: &str) -> egui::Response {
    ui.add(egui::Label::new(muted(p, label)).truncate())
}

fn section_header(ui: &mut Ui, p: &Palette, title: &str, count: Option<usize>) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.label(
            RichText::new(title)
                .font(ui_font(Weight::Medium, 12.0))
                .color(p.foreground),
        );
        if let Some(count) = count {
            ui.label(muted(p, count.to_string()));
        }
    });
}

fn pull_request_link_row(ui: &mut Ui, p: &Palette, label: &str, url: &str) -> bool {
    let row_h = ui_row(24.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), row_h), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    crate::render_cache::record_widget(&resp);
    let hot = resp.hovered() || resp.has_focus();
    paint_hover(ui, p, resp.id, rect, card_radius(p, 5), hot);
    paint_focus_ring(ui, p, rect, &resp);
    let cy = rect.center().y;
    let color = p.accent_text();
    paint_icon(ui, Icon::GitPullRequest, Pos2::new(rect.left() + 8.0, cy), 14.0, color);
    let text_left = rect.left() + 22.0;
    let room = (rect.right() - 22.0 - text_left).max(0.0);
    let drawn = paint_truncated_text(
        ui.painter(),
        text_left,
        cy,
        room,
        label,
        ui_font(Weight::Medium, 12.5),
        color,
    );
    if (p.underlines_links() || hot) && drawn > 0.0 {
        let underline_y = (cy + 7.0).round() + 0.5;
        ui.painter().line_segment(
            [Pos2::new(text_left, underline_y), Pos2::new(text_left + drawn, underline_y)],
            Stroke::new(1.0, color.gamma_multiply(if p.underlines_links() { 0.85 } else { 0.55 })),
        );
    }
    paint_icon(
        ui,
        Icon::ExternalLink,
        Pos2::new(rect.right() - 10.0, cy),
        12.0,
        if hot { color } else { p.foreground_muted },
    );
    resp.widget_info(|| WidgetInfo::labeled(Role::Link, true, label));
    crate::render_cache::record_tooltip_rect(resp.interact_rect);
    let resp = if resp.contains_pointer() {
        let tip = format!("{label}\n{url}");
        tooltip(resp, p, &tip, None)
    } else {
        resp
    };
    resp.clicked()
}

fn rows(
    ui: &mut Ui,
    p: &Palette,
    id: &'static str,
    len: usize,
    mut row: impl FnMut(&mut Ui, usize),
) {
    if len == 0 {
        return;
    }
    let row_height = ui_row(CONTROL_HEIGHT);
    let spacing_y = ui.spacing().item_spacing.y;
    ScrollArea::vertical()
        .id_salt(id)
        .max_height(row_height * 5.0 + spacing_y * 4.0)
        .show_rows(ui, row_height, len, |ui, range| {
            for index in range {
                let (_, area) = ui.allocate_space(Vec2::new(ui.available_width(), row_height));
                let mut slot = ui.new_child(
                    UiBuilder::new()
                        .id_salt(index)
                        .max_rect(area)
                        .layout(Layout::left_to_right(Align::Center)),
                );
                slot.visuals_mut().override_text_color = Some(p.foreground);
                row(&mut slot, index);
            }
        });
}

#[allow(clippy::too_many_arguments)]
fn action_row(
    ui: &mut Ui,
    p: &Palette,
    id: &str,
    label: &str,
    stoppable: bool,
    busy: bool,
    anim_time: f64,
    stop: impl FnOnce(),
) {
    let key = ui.make_persistent_id(("activity-stop", id));
    let mut confirm = stoppable
        && !busy
        && ui
            .data(|data| data.get_temp::<bool>(key))
            .unwrap_or_default();
    let area = ui.max_rect();
    let mut right = area.right();
    if busy || confirm || stoppable {
        let mut trailing = ui.new_child(
            UiBuilder::new()
                .id_salt(("trailing", id))
                .max_rect(area)
                .layout(Layout::right_to_left(Align::Center)),
        );
        if busy {
            trailing.spacing_mut().item_spacing.x = 6.0;
            trailing.label(muted(p, "Stopping"));
            let (spin_rect, _) =
                trailing.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
            paint_spinner(
                trailing.painter(),
                spin_rect.center(),
                5.0,
                p.foreground_muted,
                anim_time,
            );
        } else if confirm {
            if let Some(yes) = confirm_removal(&mut trailing, p, "Stop") {
                confirm = false;
                if yes {
                    stop();
                }
            }
        } else if stoppable
            && TextButton::new(ButtonKind::GhostDanger, "Stop")
                .show(&mut trailing, p)
                .clicked()
        {
            confirm = true;
        }
        right = trailing.min_rect().left() - 8.0;
    }
    ui.data_mut(|data| data.insert_temp(key, confirm));
    let room = (right - area.left()).max(0.0);
    let cy = area.center().y;
    let drawn = paint_truncated_text(
        ui.painter(),
        area.left(),
        cy,
        room,
        label,
        ui_font(Weight::Regular, 13.0),
        p.foreground,
    );
    if drawn >= room - 2.0 && room > 0.0 {
        let hit = Rect::from_x_y_ranges(area.left()..=area.left() + drawn, area.y_range());
        let resp = ui.interact(hit, key.with("tip"), Sense::hover());
        tooltip(resp, p, label, None);
    }
}

fn format_entry_time(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let formatted = clock_time(trimmed);
    if formatted.is_empty() {
        trimmed.to_owned()
    } else {
        formatted
    }
}

fn show_inspector(ui: &mut Ui, p: &Palette, session: Option<&Session>) {
    let feed_key = ui.make_persistent_id("inspector-feed");
    let mut feed = ui
        .data(|data| data.get_temp::<Feed>(feed_key))
        .unwrap_or_default();
    let count_label = |choice: Feed| {
        let n = session.map_or(0, |s| s.feed(choice).len());
        if n > 0 {
            format!("{} {n}", choice.label())
        } else {
            choice.label().to_owned()
        }
    };
    let logs_label = count_label(Feed::Logs);
    let results_label = count_label(Feed::Results);
    let metrics_label = count_label(Feed::Metrics);
    let choices = [
        (Feed::Logs, logs_label.as_str()),
        (Feed::Results, results_label.as_str()),
        (Feed::Metrics, metrics_label.as_str()),
    ];
    egui::Frame::new()
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            if let Some(picked) = segmented_control(ui, p, &choices, feed) {
                feed = picked;
            }
        });
    hairline(ui, p);
    ui.data_mut(|data| data.insert_temp(feed_key, feed));
    let Some(entries) = session
        .map(|session| session.feed(feed))
        .filter(|entries| !entries.is_empty())
    else {
        let (icon, title, detail) = match feed {
            Feed::Logs => (
                Icon::FileText,
                "No logs yet",
                "Tool output, errors, and notifications appear here as the agent runs.",
            ),
            Feed::Results => (
                Icon::Wrench,
                "No tool results yet",
                "Completed tool outputs and errors appear here as the agent runs.",
            ),
            Feed::Metrics => (
                Icon::Gauge,
                "No metrics yet",
                "Tool timings and turn metrics appear here as steps complete.",
            ),
        };
        empty_state(ui, p, icon, title, detail, None);
        return;
    };
    let key = feed_key.with(feed.label());
    let stored = ui.data(|data| data.get_temp::<u64>(key));
    let mut active_id = stored
        .filter(|id| entries.iter().any(|entry| entry.id == *id))
        .or_else(|| entries.back().map(|entry| entry.id));
    let mut picked_id = stored;
    egui::Frame::new()
        .inner_margin(Margin::symmetric(8, 4))
        .show(ui, |ui| {
            rows(ui, p, feed.label(), entries.len(), |ui, index| {
                let entry = &entries[entries.len() - 1 - index];
                let is_selected = active_id == Some(entry.id);
                let rect = ui.max_rect();
                let resp = ui
                    .interact(rect, ui.make_persistent_id(("inspector-row", entry.id)), Sense::click())
                    .on_hover_cursor(CursorIcon::PointingHand);
                crate::render_cache::record_widget(&resp);
                let hot = resp.hovered() || resp.has_focus();
                let radius = card_radius(p, 5);
                if is_selected {
                    paint_selection(ui.painter(), p, rect, radius.nw, selected_fill(p));
                    if p.high_contrast {
                        ui.painter().rect_stroke(
                            rect,
                            radius,
                            Stroke::new(1.0, p.border_accent),
                            egui::StrokeKind::Inside,
                        );
                    }
                } else {
                    paint_hover(ui, p, resp.id, rect, radius, hot);
                }
                paint_focus_ring(ui, p, rect, &resp);
                let row_p = p.in_row_on(is_selected, p.surface0.blend(selected_fill(p)));
                let cy = rect.center().y;
                let left = rect.left() + 8.0;
                let mut right = rect.right() - 8.0;
                let time = format_entry_time(&entry.time);
                if !time.is_empty() {
                    let time_rect = paint_cached_text(
                        ui.painter(),
                        Pos2::new(right, cy),
                        Align2::RIGHT_CENTER,
                        &time,
                        ui_mono(11.0),
                        row_p.foreground_extra_muted,
                    );
                    right = time_rect.left() - 10.0;
                }
                let title = if entry.label.is_empty() {
                    "Entry"
                } else {
                    entry.label.as_str()
                };
                let color = if is_selected || hot {
                    row_p.foreground
                } else {
                    row_p.foreground_muted
                };
                let weight = if is_selected {
                    Weight::Medium
                } else {
                    Weight::Regular
                };
                let room = (right - left).max(0.0);
                let drawn = paint_truncated_text(
                    ui.painter(),
                    left,
                    cy,
                    room,
                    title,
                    ui_font(weight, 12.5),
                    color,
                );
                resp.widget_info(|| WidgetInfo::selected(Role::Button, true, is_selected, title));
                let resp = if drawn >= room - 2.0 && room > 0.0 {
                    tooltip(resp, p, title, None)
                } else {
                    resp
                };
                if resp.clicked() {
                    active_id = Some(entry.id);
                    picked_id = Some(entry.id);
                }
            });
        });
    ui.data_mut(|data| {
        if let Some(id) = picked_id {
            data.insert_temp(key, id);
        }
    });
    let entry = active_id
        .and_then(|id| entries.iter().find(|entry| entry.id == id))
        .or_else(|| entries.back());
    if let Some(entry) = entry {
        hairline(ui, p);
        egui::Frame::new()
            .inner_margin(Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let header_h = ui_row(CONTROL_HEIGHT);
                let (_, header_rect) =
                    ui.allocate_space(Vec2::new(ui.available_width(), header_h));
                let mut trailing = ui.new_child(
                    UiBuilder::new()
                        .id_salt(("inspector-detail-header", entry.id))
                        .max_rect(header_rect)
                        .layout(Layout::right_to_left(Align::Center)),
                );
                trailing.spacing_mut().item_spacing.x = 8.0;
                copy_button(&mut trailing, p, "Copy entry", &entry.text);
                if entry.truncated {
                    let note = if feed == Feed::Logs {
                        "Showing the last 8 KB of log output"
                    } else {
                        "Showing the first 8 KB of output"
                    };
                    let resp = badge(&mut trailing, p, Tone::Warning, "Truncated");
                    tooltip(resp, p, note, None);
                }
                let time = format_entry_time(&entry.time);
                if !time.is_empty() {
                    trailing.label(
                        RichText::new(time)
                            .font(ui_mono(11.0))
                            .color(p.foreground_extra_muted),
                    );
                }
                let title = if entry.label.is_empty() {
                    "Entry"
                } else {
                    entry.label.as_str()
                };
                let title_room = (trailing.min_rect().left() - 8.0 - header_rect.left()).max(0.0);
                let drawn = paint_truncated_text(
                    ui.painter(),
                    header_rect.left(),
                    header_rect.center().y,
                    title_room,
                    title,
                    ui_font(Weight::Medium, 13.0),
                    p.foreground,
                );
                if drawn >= title_room - 2.0 && title_room > 0.0 {
                    let hit = Rect::from_x_y_ranges(
                        header_rect.left()..=header_rect.left() + drawn,
                        header_rect.y_range(),
                    );
                    let resp = ui.interact(
                        hit,
                        ui.make_persistent_id(("inspector-detail-title", entry.id)),
                        Sense::hover(),
                    );
                    tooltip(resp, p, title, None);
                }
                ui.add_space(6.0);
                egui::Frame::new()
                    .fill(p.block_fill())
                    .stroke(Stroke::new(1.0, p.border))
                    .corner_radius(card_radius(p, 6))
                    .inner_margin(Margin::symmetric(10, 8))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ScrollArea::both()
                            .id_salt(("inspector-detail", entry.id))
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&entry.text)
                                            .font(ui_mono(12.0))
                                            .color(p.foreground),
                                    )
                                    .wrap_mode(egui::TextWrapMode::Extend)
                                    .selectable(true),
                                );
                            });
                    });
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{AgentMetric, ToolCallDetail};
    use crate::theme::ThemeKind;

    #[test]
    fn evicts_old_entries_and_inactive_sessions_and_bounds_utf8() {
        let mut inspector = ActivityInspector::default();
        for i in 0..ENTRY_LIMIT + 1 {
            inspector.record("one", Feed::Logs, "", "Log", &i.to_string());
        }
        let logs = inspector.sessions[0].feed(Feed::Logs);
        assert_eq!(logs.len(), ENTRY_LIMIT);
        assert_eq!(logs[0].text, "1");

        let long = "界".repeat(TEXT_LIMIT);
        inspector.record("one", Feed::Logs, "", "", &long);
        inspector.record("one", Feed::Results, "", "", &long);
        for feed in [Feed::Logs, Feed::Results] {
            let entry = inspector.sessions[0].feed(feed).back().unwrap();
            assert!(entry.truncated);
            assert!(entry.text.len() <= TEXT_LIMIT);
            assert_eq!(entry.text.chars().count(), TEXT_LIMIT / '界'.len_utf8());
        }

        for i in 0..SESSION_LIMIT {
            inspector.record(&format!("other-{i}"), Feed::Logs, "", "Log", "line");
        }
        assert_eq!(inspector.sessions.len(), SESSION_LIMIT);
        assert!(
            inspector
                .sessions
                .iter()
                .all(|session| session.agent_id != "one")
        );
        inspector.forget("other-0");
        assert_eq!(inspector.sessions.len(), SESSION_LIMIT - 1);
        inspector.clear();
        assert!(inspector.sessions.is_empty());
    }

    #[test]
    fn separates_session_logs_tool_results_and_runtime_metrics() {
        let mut inspector = ActivityInspector::default();
        let mut item = LiveItem::new(
            TimelineItem::ToolCall {
                call_id: "call".into(),
                name: "Shell".into(),
                mcp: None,
                status: "completed".into(),
                error: None,
                detail: Some(ToolCallDetail {
                    output: Some("stdout\n".into()),
                    result: Some("result\n".into()),
                    exit_code: Some(0),
                    ..Default::default()
                }),
                metadata: None,
            },
            "2027-01-01T00:00:00Z".into(),
            None,
        );
        item.turn_metrics = vec![AgentMetric {
            label: "Output tokens".into(),
            value: "99".into(),
            tone: None,
        }];
        inspector.observe("one", &item, Some(123));
        let session = &inspector.sessions[0];
        assert_eq!(session.logs[0].text, "stdout\n");
        assert_eq!(session.results[0].text, "result\n");
        assert!(session.metrics[0].text.contains("Duration: 123 ms"));
        assert_eq!(session.metrics[1].text, "Output tokens: 99\n");
    }

    #[test]
    fn inspector_uses_palette_and_only_visits_visible_rows() {
        fn contains_text(shape: &egui::Shape, text: &str, color: egui::Color32) -> bool {
            match shape {
                egui::Shape::Text(shape) => {
                    shape.galley.job.text == text
                        && shape
                            .galley
                            .job
                            .sections
                            .iter()
                            .any(|section| section.format.color == color)
                }
                egui::Shape::Vec(shapes) => {
                    shapes.iter().any(|shape| contains_text(shape, text, color))
                }
                _ => false,
            }
        }

        let mut inspector = ActivityInspector::default();
        inspector.record("one", Feed::Logs, "", "Log", "sample log");
        for dark in [false, true] {
            let ctx = egui::Context::default();
            let p = Palette::for_theme_resolved(ThemeKind::Auto, dark);
            let mut visible = 0;
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(640.0, 480.0),
                    )),
                    ..Default::default()
                },
                |ui| {
                    rows(ui, &p, "large-list", 10_000, |ui, _| {
                        visible += 1;
                        activity_label(ui, &p, "A job");
                    });
                    show_inspector(ui, &p, inspector.sessions.front());
                },
            );
            out.textures_delta.clear();
            assert!((1..=20).contains(&visible), "painted {visible} rows");
            assert!(out.shapes.iter().any(|shape| contains_text(
                &shape.shape,
                "sample log",
                p.foreground
            )));
        }
    }

    #[test]
    fn empty_inspector_renders_empty_state_without_panicking() {
        let ctx = egui::Context::default();
        let p = Palette::for_theme_resolved(ThemeKind::Auto, true);
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(640.0, 480.0),
                )),
                ..Default::default()
            },
            |ui| {
                show_inspector(ui, &p, None);
            },
        );
        out.textures_delta.clear();
        let has_empty = out.shapes.iter().any(|shape| match &shape.shape {
            egui::Shape::Text(t) => t.galley.text() == "No logs yet",
            _ => false,
        });
        assert!(has_empty, "expected empty state title in empty inspector");
    }

    #[test]
    fn long_inspector_title_keeps_trailing_badge_and_timestamp_visible() {
        let mut inspector = ActivityInspector::default();
        let long_label = "very_long_mcp_tool_name_that_would_otherwise_push_trailing_controls_off_screen";
        let long_text = "x".repeat(TEXT_LIMIT + 64);
        inspector.record("one", Feed::Logs, "2027-01-01T12:34:56Z", long_label, &long_text);
        let ctx = egui::Context::default();
        let p = Palette::for_theme_resolved(ThemeKind::Auto, true);
        let width = 320.0;
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 480.0))),
                ..Default::default()
            },
            |ui| {
                show_inspector(ui, &p, inspector.sessions.front());
            },
        );
        out.textures_delta.clear();
        let badge_rect = out
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(t) if t.galley.text() == "Truncated" => {
                    Some(t.visual_bounding_rect())
                }
                _ => None,
            })
            .expect("Truncated badge should remain visible");
        assert!(
            badge_rect.right() <= width,
            "Truncated badge clipped at narrow width: {badge_rect:?}"
        );
    }

    #[test]
    fn inspector_renders_selected_row_across_high_contrast_and_classic_themes() {
        let mut inspector = ActivityInspector::default();
        inspector.record("one", Feed::Logs, "2027-01-01T12:34:56Z", "Shell", "ok\n");
        let ctx = egui::Context::default();
        for theme in [
            ThemeKind::HighContrastDark,
            ThemeKind::HighContrastLight,
            ThemeKind::Windows2000,
            ThemeKind::EInk,
        ] {
            let p = Palette::for_theme(theme);
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(480.0, 480.0))),
                    ..Default::default()
                },
                |ui| {
                    show_inspector(ui, &p, inspector.sessions.front());
                },
            );
            out.textures_delta.clear();
            assert!(
                out.shapes.iter().any(|shape| matches!(
                    &shape.shape,
                    egui::Shape::Text(t) if t.galley.text() == "Shell"
                )),
                "expected entry label in theme {theme:?}"
            );
        }
    }
}
