#[cfg(test)]
mod tests;

use super::{
    ActiveView, AppState, ConnectionState, ExplorerTab, TimelineRowKind, is_shell_tool_call,
    open_key,
};
use crate::client::UiCommand;
use crate::display::single_line_summary;
use crate::protocol::{
    AgentOptionControl, AgentSnapshot, AgentStatus, ProviderControlsKey, TimelineEntryPayload,
    TimelineItem, ToolCallDetail, reconcile_provider_options,
};
use crate::toast::Toast;
use std::collections::HashSet;
use crate::time::{Duration, Instant};

/// How long a running agent can stay silent before the UI flags it as quiet/stalled.
pub const QUIET_WORKING_THRESHOLD_SECS: i64 = 180;
/// How long a foreground tool call can run without new output before showing a warning tint.
pub const FOREGROUND_WAIT_WARNING_SECS: i64 = hexu_activity_api::FOREGROUND_WAIT_WARNING_SECS;
/// Max characters kept in the composer pill's inline command summary.
const FOREGROUND_SHORT_CMD_CHARS: usize = 36;
/// Max characters kept in the tooltip's full command text.
const FOREGROUND_FULL_CMD_CHARS: usize = 240;

/// What clicking the foreground-waiting composer pill navigates to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ForegroundWaitTarget {
    /// Scroll to and expand this running tool call row in the conversation timeline.
    TimelineRow(u64),
    /// Focus Explorer -> Processes to inspect the live child process.
    Process { pid: u32 },
}

/// Active foreground tool call or child process that a running agent is waiting on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForegroundWaitInfo {
    /// True for shell/command executions and process-telemetry fallbacks.
    pub is_command: bool,
    /// Display name of the tool (for example `"Shell"` or `"Fetch"`).
    pub tool_name: String,
    /// Compact single-line summary for the pill (for example `"cargo test --locked"`).
    pub short_summary: String,
    /// Longer single-line command or description for tooltips.
    pub full_summary: String,
    /// Seconds elapsed since the tool call or process started.
    pub elapsed_secs: i64,
    /// Seconds since the last observed output or update while waiting.
    pub quiet_secs: i64,
    /// True once `quiet_secs >= FOREGROUND_WAIT_WARNING_SECS`.
    pub warning: bool,
    /// Live child process PID matched from workspace process telemetry, when available.
    pub process_pid: Option<u32>,
    /// Where clicking the pill navigates.
    pub target: ForegroundWaitTarget,
}

/// Strips a leading `cd <cwd> && ` or `cd <cwd>; ` step from a shell command when present.
fn strip_leading_cwd_cd<'a>(command: &'a str, cwd: Option<&str>) -> std::borrow::Cow<'a, str> {
    let trimmed = command.trim();
    let step = || {
        let cwd = cwd.filter(|c| !c.is_empty())?;
        let rest = trimmed
            .strip_prefix("cd ")?
            .strip_prefix(cwd.trim_end_matches('/'))?;
        let inside = rest.strip_prefix('/').unwrap_or(rest);
        let next = inside.trim_start();
        match next.strip_prefix("&&").or_else(|| next.strip_prefix(';')) {
            Some(next) => Some(std::borrow::Cow::Borrowed(next.trim_start()))
                .filter(|next| !next.is_empty()),
            None if inside.len() < rest.len() && !next.is_empty() => {
                Some(std::borrow::Cow::Owned(format!("cd {inside}")))
            }
            None => None,
        }
    };
    step().unwrap_or(std::borrow::Cow::Borrowed(trimmed))
}

fn extract_tool_raw_summary<'a>(
    summary: &'a str,
    detail: Option<&'a ToolCallDetail>,
    is_command: bool,
) -> Option<&'a str> {
    if is_command {
        detail
            .and_then(|d| d.command.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                detail
                    .and_then(|d| d.input.as_ref())
                    .map(|i| i.brief.trim())
                    .filter(|s| !s.is_empty())
            })
            .or_else(|| {
                let s = summary.trim();
                (!s.is_empty()).then_some(s)
            })
    } else {
        detail
            .and_then(ToolCallDetail::primary_summary)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                let s = summary.trim();
                (!s.is_empty()).then_some(s)
            })
    }
}
/// Client-side timeout for agent control mutations (`set_agent_model`/`mode`/`thinking`/`option`).
pub const CONTROL_REQUEST_TIMEOUT: Duration = Duration::from_secs(35);
/// Maximum cached `provider.controls.list` responses kept across draft/switch selections.
const MAX_PROVIDER_CONTROLS_CACHE: usize = 64;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CachedProviderControls {
    pub controls: Vec<AgentOptionControl>,
    pub default_options: serde_json::Map<String, serde_json::Value>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum PendingControlChange {
    Profile { staged: Option<Box<super::StagedProviderSwitch>> },
    Model {
        previous: Option<String>,
        requested: Option<String>,
    },
    Mode {
        previous: Option<String>,
        requested: String,
    },
    Thinking {
        previous: Option<String>,
        previous_effective: Option<String>,
        requested: Option<String>,
    },
    Option {
        key: String,
        label: String,
        previous: Option<serde_json::Value>,
        requested: serde_json::Value,
    },
}

impl PendingControlChange {
    fn label(&self) -> &str {
        match self {
            Self::Profile { .. } => "agent profile",
            Self::Model { .. } => "model",
            Self::Mode { .. } => "mode",
            Self::Thinking { .. } => "thinking level",
            Self::Option { label, .. } => label.as_str(),
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct PendingControlRequest {
    agent_id: String,
    change: PendingControlChange,
    sent_at: Instant,
}

#[derive(Clone, Debug)]
pub(super) struct OptimisticGoal {
    client_message_id: String,
    target: Option<crate::state::AgentGoal>,
    base_goal_rev: u64,
}

#[derive(Clone, Debug)]
pub(super) struct PendingGoalRequest {
    agent_id: String,
    command: crate::state::GoalCommand,
}

/// Animates status change on agent indicators.
pub(super) fn note_status(agent: &AgentSnapshot, before: AgentStatus) {
    let workspace = agent.workspace_id.as_deref();
    crate::motion::status_changed(&agent.id, workspace, before, agent.agent_status());
}


pub(super) fn timeline_item_quota_stop_at<'a>(item: &'a TimelineItem, timestamp: &'a str) -> Option<&'a str> {
    match item {
        TimelineItem::Plugin { plugin_id, kind, data, .. }
            if crate::plugins::canonical_plugin_id(plugin_id) == "subscriptions" && kind == "zerosub-switch" =>
        {
            let stopped = matches!(data["reason"].as_str(), Some("limit" | "exhausted"))
                && data["outcome"].as_str() == Some("stayed")
                && data["continued"].as_bool() != Some(true)
                && data["continuedIn"].is_null();
            stopped.then(|| data["at"].as_str().unwrap_or(timestamp))
        }
        TimelineItem::Error { message } => {
            crate::protocol::is_rate_limit_error(message).then_some(timestamp)
        }
        TimelineItem::Notification { level, message } if level.eq_ignore_ascii_case("error") => {
            crate::protocol::is_rate_limit_error(message).then_some(timestamp)
        }
        TimelineItem::AssistantMessage { text, .. } => {
            crate::protocol::is_rate_limit_notice(text).then_some(timestamp)
        }
        _ => None,
    }
}

pub(super) fn timeline_item_clears_quota_stop(item: &TimelineItem) -> bool {
    match item {
        TimelineItem::UserMessage { .. }
        | TimelineItem::ToolCall { .. }
        | TimelineItem::Error { .. } => true,
        TimelineItem::AssistantMessage { text, .. } => !text.trim().is_empty(),
        _ => false,
    }
}

pub(super) fn timeline_ended_with_quota_stop(entries: &[TimelineEntryPayload]) -> bool {
    for row in entries.iter().rev() {
        if timeline_item_quota_stop_at(&row.item, &row.timestamp).is_some() {
            return true;
        }
        if timeline_item_clears_quota_stop(&row.item) {
            return false;
        }
    }
    false
}

pub(super) fn note_quota_stop(agent: &mut AgentSnapshot, item: &TimelineItem, timestamp: &str) -> bool {
    let notice_at = timeline_item_quota_stop_at(item, timestamp);
    let Some(at) = notice_at.and_then(|at| at.parse::<jiff::Timestamp>().ok()) else {
        return false;
    };
    if agent.rate_limit_notice_at.is_some_and(|previous| previous >= at) {
        return false;
    }
    let before = agent.agent_status();
    agent.rate_limit_notice_at = Some(at);
    let changed = agent.agent_status() != before;
    if changed {
        note_status(agent, before);
    }
    changed
}

impl AppState {
    /// Whether lists show subagents on their own. Below a workspace that takes its agents as well.
    pub fn lists_subagents(&self) -> bool {
        self.config.list_subagents
            && (self.config.sidebar_show_agents || self.workspaces.is_empty())
    }

    /// The status of an agent, with that of the subagents it stands for in the lists.
    pub fn agent_status(&self, id: &str) -> AgentStatus {
        let own = self
            .agents
            .get(id)
            .map_or(AgentStatus::Idle, |a| a.snapshot.agent_status());
        self.status_with_subagents(id, own)
    }

    pub(super) fn status_with_subagents(&self, id: &str, own: AgentStatus) -> AgentStatus {
        let with_paseo = if self.lists_subagents() {
            own
        } else {
            self.subagents.status(id, own)
        };
        crate::subagents::provider_status(with_paseo, self.provider_subagents_of(id))
    }

    /// The agent under which lists show `id`: itself, or the one it is a subagent of.
    pub fn listed_agent<'a>(&'a self, id: &'a str) -> &'a str {
        if self.lists_subagents() || self.pinned_ids.contains(id) {
            return id;
        }
        self.subagents.owner(id).unwrap_or(id)
    }

    /// Whether the lists leave out a subagent that no agent stands for. A search finds it, and a
    /// question it asks brings it back.
    pub(super) fn is_left_out(&self, id: &str) -> bool {
        self.subagents.is_orphan(id)
            && !self.lists_subagents()
            && !self.pinned_ids.contains(id)
            && self.agent_status(id) != AgentStatus::NeedsInput
    }

    pub fn stop_agent(&mut self, agent_id: String) {
        self.arena.on_agent_stopped(&agent_id, "The agent was stopped.");
        self.spydr.on_agent_stopped(&agent_id, "The agent was stopped.");
        crate::motion::agent_stopped(&agent_id);
        let title = self.agents.get(&agent_id).map(|agent| agent.snapshot.display_title());
        let notice = title.map_or_else(|| "Stopping the agent".to_owned(), |title| format!("Stopping “{title}”"));
        self.send_cmd(UiCommand::CancelAgent { agent_id });
        self.show_toast(Toast::working(notice));
    }

    fn agent_last_activity_secs(&self, agent_id: &str) -> Option<i64> {
        let entry = self.agents.get(agent_id)?;
        if !entry.snapshot.is_running() || entry.snapshot.has_pending_permissions() {
            return None;
        }
        let tl = self.timelines.get(agent_id);
        let last_row_secs = tl.and_then(|t| t.rows.last().and_then(|r| r.ts_secs));
        let last_stream_secs = tl.and_then(|t| t.last_activity_secs);
        [entry.updated_secs, last_row_secs, last_stream_secs]
            .into_iter()
            .flatten()
            .max()
    }

    /// Seconds since the last observed activity for a running agent (snapshot update or timeline
    /// event), or `None` if the agent is not running or is waiting for user approval.
    pub fn agent_quiet_secs(&self, agent_id: &str, now_secs: i64) -> Option<i64> {
        let latest = self.agent_last_activity_secs(agent_id)?;
        crate::core_services::activity_presentation()
            .project_wait(hexu_activity_api::WaitTimingInput {
                now_secs,
                start_ms: None,
                row_ts_secs: Some(latest),
                last_update_ms: None,
                live: true,
            })
            .elapsed_secs
    }

    /// Detects whether `agent_id` is running and currently blocked on an active foreground tool
    /// call or child process, returning summary, elapsed/quiet timing, and click target.
    pub fn foreground_wait_for(
        &self,
        agent_id: &str,
        now_secs: i64,
    ) -> Option<ForegroundWaitInfo> {
        let entry = self.agents.get(agent_id)?;
        if !entry.snapshot.is_running() || entry.snapshot.has_pending_permissions() {
            return None;
        }
        let cwd = (!entry.snapshot.cwd.is_empty()).then_some(entry.snapshot.cwd.as_str());
        let tl = self.timelines.get(agent_id);
        let turn_start_secs = tl.and_then(super::AgentTimeline::current_turn_start_secs);
        let fg_proc = self
            .processes
            .snapshot
            .agent_foreground_process(agent_id, turn_start_secs);

        if let Some(row) = tl.and_then(super::AgentTimeline::active_running_tool_row)
            && let TimelineRowKind::ToolCall {
                name,
                summary,
                detail,
                timing,
                ..
            } = &row.kind
        {
            let is_command = is_shell_tool_call(name, detail.as_deref());
            let proc_cmd = fg_proc
                .as_ref()
                .map(|p| p.command_line())
                .filter(|s| !s.is_empty());
            let raw = extract_tool_raw_summary(summary, detail.as_deref(), is_command);
            let normalized = match raw {
                Some(text) if is_command => strip_leading_cwd_cd(text, cwd).into_owned(),
                Some(text) => text.to_owned(),
                None if is_command => proc_cmd
                    .as_deref()
                    .map(|cmd| strip_leading_cwd_cd(cmd, cwd).into_owned())
                    .unwrap_or_default(),
                None => String::new(),
            };
            let short_summary = if normalized.is_empty() {
                String::new()
            } else {
                single_line_summary(&normalized, FOREGROUND_SHORT_CMD_CHARS)
            };
            let full_summary = if normalized.is_empty() {
                String::new()
            } else {
                single_line_summary(&normalized, FOREGROUND_FULL_CMD_CHARS)
            };
            let fallback_start = row.ts_secs.or_else(|| {
                fg_proc
                    .as_ref()
                    .and_then(|p| (p.started_at > 0).then_some(p.started_at))
            });
            let wait = crate::core_services::activity_presentation().project_wait(
                hexu_activity_api::WaitTimingInput {
                    now_secs,
                    start_ms: timing.start_ms,
                    row_ts_secs: fallback_start,
                    last_update_ms: timing.last_update_ms,
                    live: true,
                },
            );
            let elapsed_secs = wait.elapsed_secs.unwrap_or(0);
            let quiet_secs = wait.quiet_secs.unwrap_or(elapsed_secs);
            return Some(ForegroundWaitInfo {
                is_command,
                tool_name: name.clone(),
                short_summary,
                full_summary,
                elapsed_secs,
                quiet_secs,
                warning: wait.warn_quiet,
                process_pid: fg_proc.map(|p| p.pid),
                target: ForegroundWaitTarget::TimelineRow(row.id),
            });
        }

        // Fall back to live workspace process telemetry when no running tool call is in the
        // timeline and the agent does not already report background tasks.
        if entry.snapshot.background_tasks() == 0
            && let Some(proc_info) = fg_proc
        {
            let cmd = strip_leading_cwd_cd(&proc_info.command_line(), cwd).into_owned();
            let short_summary = single_line_summary(&cmd, FOREGROUND_SHORT_CMD_CHARS);
            let full_summary = single_line_summary(&cmd, FOREGROUND_FULL_CMD_CHARS);
            let started_secs = (proc_info.started_at > 0).then_some(proc_info.started_at);
            let last_update_ms = self
                .agent_last_activity_secs(agent_id)
                .and_then(|secs| secs.checked_mul(1000));
            let wait = crate::core_services::activity_presentation().project_wait(
                hexu_activity_api::WaitTimingInput {
                    now_secs,
                    start_ms: None,
                    row_ts_secs: started_secs,
                    last_update_ms,
                    live: true,
                },
            );
            let elapsed_secs = wait.elapsed_secs.unwrap_or(0);
            let quiet_secs = wait.quiet_secs.unwrap_or(elapsed_secs);
            return Some(ForegroundWaitInfo {
                is_command: true,
                tool_name: "Command".to_owned(),
                short_summary,
                full_summary,
                elapsed_secs,
                quiet_secs,
                warning: wait.warn_quiet,
                process_pid: Some(proc_info.pid),
                target: ForegroundWaitTarget::Process { pid: proc_info.pid },
            });
        }

        None
    }

    /// Requests scrolling the conversation timeline for `agent_id` to `row_id` and expanding it.
    pub fn jump_to_timeline_row(&mut self, agent_id: &str, row_id: u64) {
        self.viewing_provider_subagent = None;
        self.pending_timeline_jump = Some((agent_id.to_owned(), row_id));
        if let Some(tl) = self.timelines.get_mut(agent_id) {
            tl.restoring = None;
            tl.stick_to_bottom = false;
            if let Some(row) = tl.rows.iter_mut().find(|r| r.id == row_id)
                && let TimelineRowKind::ToolCall { expanded, .. }
                    | TimelineRowKind::Reasoning { expanded, .. } = &mut row.kind
            {
                *expanded = true;
                crate::session::remember_flag(&open_key(row.id), true);
            }
        }
        self.changes.pane(crate::pane::Pane::Conversation);
    }

    /// Opens the right explorer on the Processes tab for the active workspace.
    pub fn open_processes_explorer(&mut self) {
        self.focus_mode = false;
        self.show_right_explorer = true;
        self.explorer.active_tab = ExplorerTab::Processes;
        self.changes.pane(crate::pane::Pane::Explorer);
    }

    fn next_control_request_id(&mut self, prefix: &str) -> String {
        self.next_control_seq = self.next_control_seq.wrapping_add(1);
        format!("{prefix}-ctrl-{}", self.next_control_seq)
    }

    fn mark_agent_controls_changed(&mut self, agent_id: &str, workspace: Option<&str>) {
        self.changes.listed(agent_id, workspace);
        self.changes.pane(crate::pane::Pane::Composer);
        self.changes.pane(crate::pane::Pane::Tabs);
    }

    pub fn request_set_model(&mut self, agent_id: &str, model_id: Option<String>) {
        let request_id = self.next_control_request_id("model");
        // Preserve the daemon-confirmed baseline from any earlier in-flight request so chained
        // double-failures never revert to an unconfirmed intermediate model.
        let inherited_previous = self
            .pending_control_requests
            .values()
            .filter(|p| p.agent_id == agent_id)
            .find_map(|p| match &p.change {
                PendingControlChange::Model { previous, .. } => Some(previous.clone()),
                _ => None,
            });
        let info = self.agents.get_mut(agent_id).map(|entry| {
            let prev = inherited_previous.unwrap_or_else(|| entry.snapshot.model.clone());
            let ws = entry.snapshot.workspace_id.clone();
            let provider = entry.snapshot.provider.clone();
            entry.snapshot.model = model_id.clone();
            (prev, ws, provider)
        });
        let expected_provider = info.as_ref().map(|(_, _, p)| p.clone());
        if let Some((previous, workspace, _)) = info {
            self.pending_control_requests.insert(
                request_id.clone(),
                PendingControlRequest {
                    agent_id: agent_id.to_owned(),
                    change: PendingControlChange::Model {
                        previous,
                        requested: model_id.clone(),
                    },
                    sent_at: Instant::now(),
                },
            );
            self.mark_agent_controls_changed(agent_id, workspace.as_deref());
        }
        self.send_cmd(UiCommand::SetModel {
            request_id,
            agent_id: agent_id.to_owned(),
            model_id,
            expected_provider,
        });
    }

    pub fn request_set_mode(&mut self, agent_id: &str, mode_id: String) {
        let request_id = self.next_control_request_id("mode");
        let inherited_previous = self
            .pending_control_requests
            .values()
            .filter(|p| p.agent_id == agent_id)
            .find_map(|p| match &p.change {
                PendingControlChange::Mode { previous, .. } => Some(previous.clone()),
                _ => None,
            });
        let info = self.agents.get_mut(agent_id).map(|entry| {
            let prev = inherited_previous.unwrap_or_else(|| entry.snapshot.current_mode_id.clone());
            let ws = entry.snapshot.workspace_id.clone();
            let provider = entry.snapshot.provider.clone();
            entry.snapshot.current_mode_id = Some(mode_id.clone());
            (prev, ws, provider)
        });
        let expected_provider = info.as_ref().map(|(_, _, p)| p.clone());
        if let Some((previous, workspace, _)) = info {
            self.pending_control_requests.insert(
                request_id.clone(),
                PendingControlRequest {
                    agent_id: agent_id.to_owned(),
                    change: PendingControlChange::Mode {
                        previous,
                        requested: mode_id.clone(),
                    },
                    sent_at: Instant::now(),
                },
            );
            self.mark_agent_controls_changed(agent_id, workspace.as_deref());
        }
        self.send_cmd(UiCommand::SetMode {
            request_id,
            agent_id: agent_id.to_owned(),
            mode_id,
            expected_provider,
        });
    }

    pub fn request_set_thinking(&mut self, agent_id: &str, thinking_option_id: Option<String>) {
        let request_id = self.next_control_request_id("think");
        let inherited_previous = self
            .pending_control_requests
            .values()
            .filter(|p| p.agent_id == agent_id)
            .find_map(|p| match &p.change {
                PendingControlChange::Thinking {
                    previous,
                    previous_effective,
                    ..
                } => Some((previous.clone(), previous_effective.clone())),
                _ => None,
            });
        let info = self.agents.get_mut(agent_id).map(|entry| {
            let (prev, prev_eff) = inherited_previous.unwrap_or_else(|| {
                (
                    entry.snapshot.thinking_option_id.clone(),
                    entry.snapshot.effective_thinking_option_id.clone(),
                )
            });
            let ws = entry.snapshot.workspace_id.clone();
            let provider = entry.snapshot.provider.clone();
            entry.snapshot.thinking_option_id = thinking_option_id.clone();
            entry.snapshot.effective_thinking_option_id = thinking_option_id.clone();
            (prev, prev_eff, ws, provider)
        });
        let expected_provider = info.as_ref().map(|(_, _, _, p)| p.clone());
        if let Some((previous, previous_effective, workspace, _)) = info {
            self.pending_control_requests.insert(
                request_id.clone(),
                PendingControlRequest {
                    agent_id: agent_id.to_owned(),
                    change: PendingControlChange::Thinking {
                        previous,
                        previous_effective,
                        requested: thinking_option_id.clone(),
                    },
                    sent_at: Instant::now(),
                },
            );
            self.mark_agent_controls_changed(agent_id, workspace.as_deref());
        }
        self.send_cmd(UiCommand::SetThinking {
            request_id,
            agent_id: agent_id.to_owned(),
            thinking_option_id,
            expected_provider,
        });
    }

    pub fn request_set_option(
        &mut self,
        agent_id: &str,
        key: String,
        label: String,
        value: serde_json::Value,
    ) {
        let request_id = self.next_control_request_id("opt");
        let inherited_previous = self
            .pending_control_requests
            .values()
            .filter(|p| p.agent_id == agent_id)
            .find_map(|p| match &p.change {
                PendingControlChange::Option { key: k, previous, .. } if k == &key => {
                    Some(previous.clone())
                }
                _ => None,
            });
        let info = self.agents.get_mut(agent_id).map(|entry| {
            entry.snapshot.normalize_option_controls();
            let prev = inherited_previous.unwrap_or_else(|| {
                entry
                    .snapshot
                    .options
                    .as_ref()
                    .and_then(|opts| opts.get(&key).cloned())
            });
            let ws = entry.snapshot.workspace_id.clone();
            let provider = entry.snapshot.provider.clone();
            let opts = entry.snapshot.options.get_or_insert_with(serde_json::Map::new);
            if value.is_null() {
                opts.remove(&key);
            } else {
                opts.insert(key.clone(), value.clone());
            }
            (prev, ws, provider)
        });
        let expected_provider = info.as_ref().map(|(_, _, p)| p.clone());
        if let Some((previous, workspace, _)) = info {
            self.pending_control_requests.insert(
                request_id.clone(),
                PendingControlRequest {
                    agent_id: agent_id.to_owned(),
                    change: PendingControlChange::Option {
                        key: key.clone(),
                        label,
                        previous,
                        requested: value.clone(),
                    },
                    sent_at: Instant::now(),
                },
            );
            self.mark_agent_controls_changed(agent_id, workspace.as_deref());
        }
        let features = self.features();
        let use_config_apply = features.provider_option_controls && features.agent_config_apply;
        self.send_cmd(UiCommand::SetOption {
            request_id,
            agent_id: agent_id.to_owned(),
            key,
            value,
            expected_provider,
            use_config_apply,
        });
    }

    pub fn apply_agent_profile(&mut self, agent_id: &str, id: &str) {
        let Some(agent) = self.agents.get(agent_id) else { return };
        let Some(settings) = self.available_profiles().find(|(p, _)| p.id == id)
            .map(|(profile, provider)| {
                let modes = if provider.provider == agent.snapshot.provider {
                    agent.snapshot.available_modes.as_deref()
                } else {
                    provider.modes.as_deref()
                };
                profile.settings(modes)
            }) else {
                return self.show_toast(Toast::warning("This profile or its provider is no longer available"));
            };
        if self.in_flight_switches.contains_key(agent_id) {
            return self.show_toast(Toast::warning("This chat is switching its provider").detail("Try again when that is done"));
        }
        if settings.provider != agent.snapshot.provider {
            if !self.supports_provider_switching() {
                return self.show_toast(Toast::warning("This daemon cannot switch providers"));
            }
            self.staged_switches.insert(agent_id.to_owned(), settings);
            self.changes.pane(crate::pane::Pane::Composer);
            return;
        }
        let mut config = serde_json::json!({});
        for (key, value) in [
            ("modelId", settings.model),
            ("modeId", settings.mode_id),
            ("thinkingOptionId", settings.thinking_option_id),
        ] {
            if let Some(value) = value {
                config[key] = value.into();
            }
        }
        if !settings.provider_options.is_empty() {
            config["options"] = settings.provider_options.into();
        }
        if config == serde_json::json!({}) {
            return self.show_toast(Toast::warning("This profile is only for new agents"));
        }
        let request_id = self.next_control_request_id("profile");
        self.pending_control_requests.insert(request_id.clone(), PendingControlRequest {
            agent_id: agent_id.to_owned(),
            change: PendingControlChange::Profile {
                staged: self.staged_switches.get(agent_id).cloned().map(Box::new),
            },
            sent_at: Instant::now(),
        });
        self.send_cmd(UiCommand::ApplyProfile {
            request_id,
            agent_id: agent_id.to_owned(),
            provider: settings.provider,
            config,
        });
    }

    pub fn new_workspace_controls_key(&self) -> ProviderControlsKey {
        ProviderControlsKey {
            provider: self.new_workspace.provider.clone(),
            cwd: self.new_workspace.cwd.trim().to_owned(),
            model: self.new_workspace.model.clone(),
            mode_id: self.new_workspace.mode_id.clone(),
            thinking_option_id: self.new_workspace.thinking_option_id.clone(),
        }
    }

    pub fn staged_switch_controls_key(&self, agent_id: &str) -> Option<ProviderControlsKey> {
        let sw = self.staged_switches.get(agent_id)?;
        let cwd = self
            .agents
            .get(agent_id)
            .map(|a| a.snapshot.cwd.trim().to_owned())
            .unwrap_or_default();
        Some(ProviderControlsKey {
            provider: sw.provider.clone(),
            cwd,
            model: sw.model.clone(),
            mode_id: sw.mode_id.clone(),
            thinking_option_id: sw.thinking_option_id.clone(),
        })
    }

    pub(super) fn insert_provider_controls_cache(
        &mut self,
        key: ProviderControlsKey,
        entry: CachedProviderControls,
    ) {
        if !self.provider_controls_cache.contains_key(&key) {
            if self.provider_controls_cache.len() >= MAX_PROVIDER_CONTROLS_CACHE
                && let Some(oldest) = self.provider_controls_order.pop_front()
            {
                self.provider_controls_cache.remove(&oldest);
            }
            self.provider_controls_order.push_back(key.clone());
        }
        self.provider_controls_cache.insert(key, entry);
    }

    pub fn ensure_provider_controls_loaded(
        &mut self,
        key: ProviderControlsKey,
        provider_options: &serde_json::Map<String, serde_json::Value>,
    ) -> Option<CachedProviderControls> {
        if let Some(cached) = self.provider_controls_cache.get(&key) {
            self.provider_controls_hits = self.provider_controls_hits.saturating_add(1);
            return Some(cached.clone());
        }
        if !matches!(self.connection, ConnectionState::Connected(_)) || key.provider.is_empty() {
            return None;
        }
        if self.provider_controls_in_flight.insert(key.clone()) {
            let legacy = !self.features().provider_option_controls;
            self.send_cmd(UiCommand::ListProviderControls {
                key,
                provider_options: provider_options.clone(),
                legacy,
            });
        }
        None
    }

    pub fn reconcile_draft_options_if_cached(&mut self, previous_controls: &[AgentOptionControl]) {
        let key = self.new_workspace_controls_key();
        if let Some(cached) = self.provider_controls_cache.get(&key)
            && cached.error.is_none()
        {
            reconcile_provider_options(
                previous_controls,
                &cached.controls,
                &mut self.new_workspace.provider_options,
            );
        }
    }

    pub fn reconcile_staged_switch_options_if_cached(
        &mut self,
        agent_id: &str,
        previous_controls: &[AgentOptionControl],
    ) {
        let Some(key) = self.staged_switch_controls_key(agent_id) else {
            return;
        };
        let Some(controls) = self
            .provider_controls_cache
            .get(&key)
            .filter(|c| c.error.is_none())
            .map(|c| c.controls.clone())
        else {
            return;
        };
        if let Some(sw) = self.staged_switches.get_mut(agent_id) {
            reconcile_provider_options(previous_controls, &controls, &mut sw.provider_options);
        }
    }

    pub fn ensure_agent_controls_loaded(&mut self, agent_id: &str) {
        if !matches!(self.connection, ConnectionState::Connected(_)) {
            return;
        }
        let Some(agent) = self.agents.get(agent_id) else {
            return;
        };
        let key = (agent.snapshot.provider.clone(), agent.snapshot.model.clone());
        if agent.snapshot.controls.is_some() {
            self.fetched_agent_controls.insert(agent_id.to_owned(), key);
            return;
        }
        if self.fetched_agent_controls.get(agent_id) == Some(&key) {
            return;
        }
        if self.fetched_agent_controls.len() >= 256 {
            let live: HashSet<String> = self.agents.keys().cloned().collect();
            self.fetched_agent_controls.retain(|id, _| live.contains(id));
        }
        self.fetched_agent_controls.insert(agent_id.to_owned(), key);
        self.send_cmd(UiCommand::FetchAgent {
            agent_id: agent_id.to_owned(),
        });
    }

    pub fn refresh_agent_controls(&mut self, agent_id: &str) {
        if !matches!(self.connection, ConnectionState::Connected(_)) {
            return;
        }
        let Some(agent) = self.agents.get(agent_id) else {
            return;
        };
        let key = (agent.snapshot.provider.clone(), agent.snapshot.model.clone());
        self.fetched_agent_controls.insert(agent_id.to_owned(), key);
        self.send_cmd(UiCommand::FetchAgent {
            agent_id: agent_id.to_owned(),
        });
    }

    /// Expires control requests that received no daemon reply within [`CONTROL_REQUEST_TIMEOUT`],
    /// reverting optimistic UI state and returning the wait until the next pending deadline.
    pub fn expire_timed_out_control_requests(&mut self, now: Instant) -> Option<Duration> {
        if self.pending_control_requests.is_empty() {
            return None;
        }
        let mut expired = Vec::new();
        let mut next_wait: Option<Duration> = None;
        for (request_id, pending) in &self.pending_control_requests {
            let elapsed = now.saturating_duration_since(pending.sent_at);
            if elapsed >= CONTROL_REQUEST_TIMEOUT {
                expired.push(request_id.clone());
            } else {
                let remaining = CONTROL_REQUEST_TIMEOUT - elapsed;
                next_wait = Some(next_wait.map_or(remaining, |cur| cur.min(remaining)));
            }
        }
        for request_id in expired {
            self.finish_control_request(
                &request_id,
                Some("daemon did not respond in time".to_owned()),
                None,
            );
        }
        next_wait
    }

    pub(super) fn finish_control_request(
        &mut self,
        request_id: &str,
        error: Option<String>,
        notice: Option<String>,
    ) {
        let Some(pending) = self.pending_control_requests.remove(request_id) else {
            return;
        };
        if let PendingControlChange::Profile { staged } = &pending.change {
            if error.is_none() && staged.is_some() && self.staged_switches.get(&pending.agent_id) == staged.as_deref() {
                self.clear_staged_provider_switch(&pending.agent_id);
            }
            if error.is_some() {
                // A provider may accept part of a bundle before rejecting another field.
                self.refresh_agent_controls(&pending.agent_id);
            }
        }
        if let Some(error) = error {
            let label = pending.change.label().to_owned();
            let workspace = self.agents.get_mut(&pending.agent_id).map(|entry| {
                // Only revert if the optimistic value is still what was requested, so a newer
                // user choice or newer daemon snapshot is never overwritten by a late failure.
                match pending.change {
                    PendingControlChange::Profile { .. } => {}
                    PendingControlChange::Model { previous, requested } => {
                        if entry.snapshot.model == requested {
                            entry.snapshot.model = previous;
                        }
                    }
                    PendingControlChange::Mode { previous, requested } => {
                        if entry.snapshot.current_mode_id.as_deref() == Some(requested.as_str()) {
                            entry.snapshot.current_mode_id = previous;
                        }
                    }
                    PendingControlChange::Thinking {
                        previous,
                        previous_effective,
                        requested,
                    } => {
                        if entry.snapshot.thinking_option_id == requested {
                            entry.snapshot.thinking_option_id = previous;
                            entry.snapshot.effective_thinking_option_id = previous_effective;
                        }
                    }
                    PendingControlChange::Option {
                        key,
                        previous,
                        requested,
                        ..
                    } => {
                        let current = entry
                            .snapshot
                            .options
                            .as_ref()
                            .and_then(|opts| opts.get(&key));
                        let matches_requested = if requested.is_null() {
                            current.is_none()
                        } else {
                            current == Some(&requested)
                        };
                        if matches_requested {
                            let opts = entry.snapshot.options.get_or_insert_with(serde_json::Map::new);
                            match previous {
                                Some(prev_val) => {
                                    opts.insert(key, prev_val);
                                }
                                None => {
                                    opts.remove(&key);
                                }
                            }
                        }
                    }
                }
                entry.snapshot.workspace_id.clone()
            });
            if let Some(workspace) = workspace {
                self.mark_agent_controls_changed(&pending.agent_id, workspace.as_deref());
            }
            self.show_toast(Toast::failed(format!("Could not change {label}")).detail(error));
        } else {
            self.refresh_agent_controls(&pending.agent_id);
            if let Some(notice) = notice
                && !notice.trim().is_empty()
            {
                self.show_toast(Toast::note(notice));
            }
        }
    }

    pub fn refresh_agent_budgets(&mut self) {
        self.budget_notices = Default::default();
        if self.config.budgets.enabled() {
            self.check_agent_budgets(self.agents.keys().cloned().collect::<Vec<_>>());
        }
    }

    pub(super) fn check_agent_budgets(&mut self, ids: impl IntoIterator<Item = String>) {
        if !matches!(self.connection, ConnectionState::Connected(_)) {
            return;
        }
        let mut notices = Vec::new();
        for id in ids {
            let Some(agent) = self.agents.get(&id).map(|entry| &entry.snapshot) else {
                self.budget_notices.remove(&id);
                continue;
            };
            let action = self.budget_notices.observe(self.config.budgets, agent);
            if let Some(label) = action.notify.or(action.cancel.then_some("Budget reached")) {
                let toast = Toast::warning(format!("{label} for “{}”", agent.display_title()));
                notices.push(if action.cancel { toast.detail("The agent was told to stop") } else { toast });
            }
            if action.cancel {
                self.arena.on_agent_stopped(&id, "The agent reached its budget.");
                self.spydr.on_agent_stopped(&id, "The agent reached its budget.");
                crate::motion::agent_stopped(&id);
                self.send_cmd(UiCommand::CancelAgent { agent_id: id });
            }
        }
        if notices.len() > 1 {
            self.show_toast(Toast::warning(format!("Usage budgets reached for {} agents", notices.len())));
        } else if let Some(notice) = notices.pop() {
            self.show_toast(notice);
        }
    }

    pub fn can_detach_subagent(&self, agent_id: &str) -> bool {
        matches!(&self.connection, ConnectionState::Connected(info) if info.features.agent_detach)
            && self.subagents.owner(agent_id).is_some()
            && !self.pending_detaches.contains(agent_id)
    }

    pub fn detach_subagent(&mut self, agent_id: String) {
        if !self.can_detach_subagent(&agent_id) {
            return;
        }
        if self.client.as_ref().is_some_and(|client| {
            client.cmd_tx.send(UiCommand::DetachAgent(agent_id.clone())).is_ok()
        }) {
            self.pending_detaches.insert(agent_id);
        } else {
            self.show_toast(Toast::warning("Subagent not detached").detail(crate::client::NOT_CONNECTED));
        }
    }

    /// Requests that the daemon clear the agent's self-reported progress.
    pub fn clear_agent_progress(&mut self, agent_id: &str) {
        let sent = self.client.as_ref().is_some_and(|client| {
            client.cmd_tx.send(UiCommand::UpdateAgentMetadata {
                agent_id: agent_id.to_owned(),
                patch: serde_json::json!({ crate::protocol::AGENT_PROGRESS_METADATA_KEY: null }),
            }).is_ok()
        });
        if !sent {
            self.show_toast(Toast::warning("Progress not cleared").detail(crate::client::NOT_CONNECTED));
        }
    }

    /// Current goal state for `agent_id`, reading incrementally cached timeline state in O(1)
    /// and honoring any in-flight optimistic override until a new goal event lands or fails.
    pub fn agent_goal(&self, agent_id: &str) -> Option<crate::state::AgentGoal> {
        let tl = self.timelines.get(agent_id);
        let base_rev = tl.map_or(0, crate::state::AgentTimeline::goal_revision);
        if let Some(opt) = self.optimistic_goals.get(agent_id)
            && opt.base_goal_rev == base_rev
        {
            return opt.target.clone();
        }
        if let Some(goal) = tl.and_then(crate::state::AgentTimeline::goal) {
            return Some(goal.clone());
        }
        self.agents
            .get(agent_id)
            .and_then(|entry| crate::state::goal_from_snapshot_metadata(&entry.snapshot))
            .flatten()
    }

    /// Initiates clearing `agent_id`'s goal. Unmet goals require explicit confirmation via
    /// [`crate::ui::dialogs::show_goal_clear_confirm_modal`]; met goals clear immediately.
    pub fn request_clear_goal(&mut self, agent_id: &str) {
        let Some(goal) = self.agent_goal(agent_id) else {
            return;
        };
        if goal.needs_clear_confirmation() {
            self.goal_clear_confirm = Some(agent_id.to_owned());
        } else {
            self.send_goal_command(agent_id, crate::state::GoalCommand::Clear);
        }
    }

    /// Sends a goal lifecycle slash command (`/goal pause|resume|clear`) for `agent_id`
    /// with optimistic UI update and automatic rollback on request failure.
    pub fn send_goal_command(&mut self, agent_id: &str, command: crate::state::GoalCommand) -> bool {
        let Some(current) = self.agent_goal(agent_id) else {
            return false;
        };
        let provider = self
            .agents
            .get(agent_id)
            .map_or("", |entry| entry.snapshot.provider.as_str());
        let slash = command.slash_command(provider);
        let client_message_id = format!("ui-goal-{}", self.client_msg_seq);
        self.client_msg_seq += 1;

        let cmd = UiCommand::SendMessage {
            agent_id: agent_id.to_owned(),
            text: slash.to_owned(),
            client_message_id: client_message_id.clone(),
            active_turn_behavior: "steer".to_owned(),
            images: Vec::new(),
        };
        if !self.try_send_cmd(cmd) {
            self.show_toast(Toast::failed(command.failure_title()).detail(crate::client::NOT_CONNECTED));
            return false;
        }

        let base_goal_rev = self
            .timelines
            .get(agent_id)
            .map_or(0, crate::state::AgentTimeline::goal_revision);
        self.optimistic_goals.insert(
            agent_id.to_owned(),
            OptimisticGoal {
                client_message_id: client_message_id.clone(),
                target: command.apply_optimistic(&current),
                base_goal_rev,
            },
        );
        self.pending_goal_requests.insert(
            client_message_id,
            PendingGoalRequest {
                agent_id: agent_id.to_owned(),
                command,
            },
        );
        self.changes.pane(crate::pane::Pane::Conversation);
        true
    }

    /// Reverts optimistic goal state and reports an error toast if a goal command request failed.
    pub(super) fn finish_goal_request(&mut self, client_message_id: &str, error: Option<&str>) {
        let Some(req) = self.pending_goal_requests.remove(client_message_id) else {
            return;
        };
        if let Some(error) = error {
            if self
                .optimistic_goals
                .get(&req.agent_id)
                .is_some_and(|opt| opt.client_message_id == client_message_id)
            {
                self.optimistic_goals.remove(&req.agent_id);
            }
            self.show_toast(Toast::failed(req.command.failure_title()).detail(error));
            self.changes.pane(crate::pane::Pane::Conversation);
        }
    }

    /// Selects an agent without waiting for the daemon. Each agent keeps its own draft.
    pub fn select_agent(&mut self, agent_id: String) {
        self.closed_tabs.remove(&agent_id);
        self.cancelling_closed_tabs.remove(&agent_id);
        self.tab_groups.expand_for_tab(&agent_id);
        if let Some(layout) = &mut self.split_layout {
            if layout.active_agent() != Some(agent_id.as_str()) {
                if let Some(pane) = layout.pane_for_agent(&agent_id) {
                    layout.active_pane = pane;
                } else {
                    layout.show_agent(&agent_id);
                }
            }
        }
        let prev = self.selected_agent_id.clone();
        self.swap_draft(prev.as_deref(), Some(&agent_id));
        self.history_cursor = None;
        self.history_saved_draft.clear();
        self.active_view = ActiveView::Conversation;
        self.viewing_provider_subagent = None;
        self.selected_agent_id = Some(agent_id.clone());
        self.changes.pane(crate::pane::Pane::Sidebar);
        self.ensure_provider_subagents_listed(&agent_id);
        self.ensure_agent_controls_loaded(&agent_id);
        self.follow_queue();
        self.dismiss_alert(&agent_id);
        if self.pinned_manager_agent() != Some(agent_id.as_str())
            && let Some(ws_id) = self
                .agents
                .get(&agent_id)
                .and_then(|a| a.snapshot.workspace_id.clone())
        {
            self.selected_workspace_id = Some(ws_id.clone());
            self.active_agent_by_workspace
                .insert(ws_id, agent_id.clone());
        }
        if !self.open_tabs.contains(&agent_id) {
            self.open_tabs.push(agent_id.clone());
            // Before the history is asked for, so that nothing falls between the two.
            self.subscribe_timelines();
        }
        // Populate immediately from local SQLite / persistent disk cache when not yet loaded.
        if !self.timelines.get(&agent_id).is_some_and(|tl| tl.loaded) {
            self.request_cached_timeline(&agent_id);
        }
        // Show cached or previous rows until the daemon sends history.
        if !self
            .timelines
            .get(&agent_id)
            .is_some_and(|tl| tl.has_tail_or_fetching())
        {
            self.fetch_timeline(&agent_id);
        }
        // Clear attention flag on the daemon when viewing the agent
        self.clear_agent_attention(&agent_id);
        self.sync_explorer_after_agent_selection();
    }

    /// Clears `requires_attention` locally, refreshes workspace/sidebar indexes immediately,
    /// and sends `ClearAttention` to the daemon. Returns `true` if the flag was set.
    pub(crate) fn clear_agent_attention(&mut self, agent_id: &str) -> bool {
        let Some(entry) = self.agents.get(agent_id) else {
            return false;
        };
        if !entry.snapshot.requires_attention.unwrap_or(false) {
            return false;
        }
        let before_agent = self.agent_status(agent_id);
        let ws_id = entry.snapshot.workspace_id.clone();
        let before_ws = ws_id.as_deref().map(|id| self.workspace_status(id));
        if let Some(entry) = self.agents.get_mut(agent_id) {
            let before = entry.snapshot.agent_status();
            entry.snapshot.requires_attention = Some(false);
            entry.snapshot.attention_reason = None;
            note_status(&entry.snapshot, before);
        }
        self.note_agent_status_mutation(agent_id, ws_id.as_deref(), before_agent, before_ws);
        if self.pinned_manager_agent() != Some(agent_id)
            && let Some(ws_id) = ws_id.as_deref()
        {
            let after_ws = self.workspace_status(ws_id);
            if after_ws != AgentStatus::Unread
                && let Some(ws) = self.workspaces.get_mut(ws_id)
                && ws.status == "attention"
            {
                ws.status = "done".to_owned();
            }
            if before_ws != Some(after_ws) {
                self.sidebar_tree.mark_dirty();
                if self.config.sidebar_sort == crate::config::SidebarSort::StatusPriority
                    && let Some(pos) = self.sorted_workspace_ids.iter().position(|id| id == ws_id)
                {
                    self.reposition_workspace_id(pos);
                }
            }
        }
        self.changes.listed(agent_id, ws_id.as_deref());
        self.changes.pane(crate::pane::Pane::Sidebar);
        self.changes.pane(crate::pane::Pane::Tabs);
        self.send_cmd(UiCommand::ClearAttention {
            agent_id: agent_id.to_owned(),
        });
        true
    }
}
