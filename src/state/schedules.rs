use super::{ActiveView, AppState, ConnectionState, OnAgents};
use crate::client::{NOT_CONNECTED, PluginNews, UiCommand};
use crate::manager::PLUGIN;
use crate::pane::Pane;
use crate::protocol::{ScheduleRun, ScheduleSummary, ScheduleTarget};
use crate::toast::Toast;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use crate::time::{Duration, Instant};

// These subscription IDs are separate from the compiled plugin's IDs.
pub(super) const COMPRESSION_SUB_START: u64 = 1 << 63;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScheduleDerivedState {
    Active,
    Paused,
    Expired,
    Finished,
    TargetGone,
}

impl ScheduleDerivedState {
    pub const fn is_runnable(self) -> bool {
        matches!(self, Self::Active | Self::Paused)
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Active => "Active",
            Self::Paused => "Paused",
            Self::Expired => "Expired",
            Self::Finished => "Finished",
            Self::TargetGone => "Agent gone",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct ScheduleLogsState {
    pub runs: Vec<ScheduleRun>,
    pub loaded: bool,
    pub loading: bool,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct SchedulesState {
    pub items: Vec<ScheduleSummary>,
    pub loaded: bool,
    pub loading: bool,
    pub error: Option<String>,
    pub last_fetched: Option<Instant>,
    pub logs: HashMap<String, ScheduleLogsState>,
    pub pending_actions: HashSet<String>,
    pub editor: Option<ScheduleDraft>,
    pub next_save_seq: u64,
    pub saving_seq: Option<u64>,
    next_compression_sub: u64,
}

/// The schedule open in the editor.
#[derive(Clone, Debug, Default)]
pub struct ScheduleDraft {
    /// `None` for a new one.
    pub id: Option<String>,
    pub name: String,
    pub prompt: String,
    /// Cron expression or English (empty preserves interval cadence).
    pub when: String,
    /// Preset button choice (`when` unused unless custom).
    pub picked: crate::cron::Picked,
    /// Shows the cron expression and the time zone.
    pub details: bool,
    pub timezone: String,
    pub cwd: String,
    pub provider: String,
    pub saving: bool,
    pub save_seq: u64,
    pub error: Option<String>,
    /// Puts the cursor into the task once.
    pub wants_focus: bool,
    pub(crate) compression: Option<PromptCompression>,
}

#[derive(Clone, Debug)]
pub(crate) struct PromptCompression {
    sub: u64,
    pub(crate) edited: bool,
}

impl ScheduleDraft {
    pub(crate) fn can_compress(&self) -> bool {
        !self.saving && self.compression.is_none() && !self.prompt.trim().is_empty()
    }
}

impl AppState {
    pub(crate) fn schedule_compression_available(&self) -> bool {
        self.manager_available() && self.features().plugin_subscriptions
    }

    pub(crate) fn compress_schedule_prompt(&mut self) {
        if !self.schedule_compression_available() {
            return;
        }
        let plugin_id = self.resolve_plugin_id(PLUGIN);
        let Some(editor) = self.schedules.editor.as_mut().filter(|editor| editor.can_compress()) else {
            return;
        };
        let sub = COMPRESSION_SUB_START + self.schedules.next_compression_sub;
        self.schedules.next_compression_sub += 1;
        let command = UiCommand::PluginRpcSubscribe {
            plugin_id,
            method: "manager.schedule.compress".into(),
            input: json!({ "prompt": editor.prompt }),
            sub,
        };
        if !self.client.as_ref().is_some_and(|client| client.cmd_tx.send(command).is_ok()) {
            self.show_toast(Toast::failed("Could not compress the task").detail(crate::client::NOT_CONNECTED));
            return;
        }
        editor.compression = Some(PromptCompression { sub, edited: false });
        self.changes.pane(Pane::Page);
    }

    pub(crate) fn schedule_compression_news(&mut self, sub: u64, news: PluginNews) {
        let output = match news {
            PluginNews::Live => return,
            PluginNews::Event(event) => {
                self.send_cmd(UiCommand::PluginRpcRelease { plugin_id: self.resolve_plugin_id(PLUGIN), sub });
                event.get("prompt").and_then(Value::as_str).map(str::to_owned).ok_or_else(|| {
                    event.get("error").and_then(Value::as_str).unwrap_or("The Manager returned an invalid reply").to_owned()
                })
            }
            PluginNews::Refused(reason) => Err(reason),
            PluginNews::Ended | PluginNews::Lost => Err("The connection to the Manager ended".into()),
        };

        let Some(editor) = &mut self.schedules.editor else { return };
        let Some(request) = editor.compression.take_if(|request| request.sub == sub) else { return };
        self.changes.pane(Pane::Page);
        if request.edited || editor.saving || self.active_view != ActiveView::Schedules {
            return;
        }

        let toast = match output {
            Ok(prompt) if prompt.trim().is_empty() => Toast::failed("Could not compress the task")
                .detail("The Manager returned an empty task"),
            Ok(prompt) if prompt.trim().chars().count() < editor.prompt.trim().chars().count() => {
                let before = editor.prompt.split_whitespace().count();
                let after = prompt.split_whitespace().count();
                editor.prompt = prompt;
                Toast::done("Task compressed").detail(format!("Words {before} → {after}"))
            }
            Ok(_) => Toast::done("Task unchanged").detail("The Manager found no shorter wording"),
            Err(reason) => Toast::failed("Could not compress the task").detail(reason),
        };
        self.show_toast(toast);
    }

    pub(super) fn schedule_compression_disconnected(&mut self) {
        if let Some(request) = self.schedules.editor.as_ref().and_then(|editor| editor.compression.as_ref()) {
            self.schedule_compression_news(request.sub, PluginNews::Lost);
        }
    }

    pub(crate) fn refresh_schedules_if_due(&mut self) {
        const REFRESH_INTERVAL: std::time::Duration = std::time::Duration::from_secs(15);
        if !self.schedules.loading
            && self.schedules.last_fetched.is_none_or(|t| t.elapsed() >= REFRESH_INTERVAL)
        {
            self.refresh_schedules();
        }
    }

    pub fn refresh_schedules(&mut self) {
        self.schedules.loading = true;
        // Timestamp before request so failures aren't retried immediately.
        self.schedules.last_fetched = Some(Instant::now());
        if !self.try_send_cmd(UiCommand::ListSchedules) {
            self.schedules.loading = false;
            self.schedules.error = Some(NOT_CONNECTED.into());
        }
    }

    pub fn fetch_schedule_logs(&mut self, schedule_id: String) {
        let entry = self.schedules.logs.entry(schedule_id.clone()).or_default();
        entry.loading = true;
        entry.error = None;
        if !self.try_send_cmd(UiCommand::FetchScheduleLogs { schedule_id: schedule_id.clone() }) {
            let entry = self.schedules.logs.entry(schedule_id).or_default();
            entry.loading = false;
            entry.error = Some(NOT_CONNECTED.into());
        }
    }

    pub(crate) fn save_schedule(&mut self, fields: Value) {
        if self.schedules.saving_seq.is_some() {
            return;
        }
        let Some(draft) = &mut self.schedules.editor else { return };
        self.schedules.next_save_seq = self.schedules.next_save_seq.wrapping_add(1).max(1);
        draft.save_seq = self.schedules.next_save_seq;
        self.schedules.saving_seq = Some(draft.save_seq);
        draft.saving = true;
        draft.error = None;
        if !self.try_send_cmd(UiCommand::SaveSchedule(fields)) {
            self.schedule_save_failed(NOT_CONNECTED.into());
        }
    }

    pub(super) fn schedule_save_failed(&mut self, reason: String) {
        let saving = self.schedules.saving_seq.take();
        if let Some(editor) = &mut self.schedules.editor
            && Some(editor.save_seq) == saving
        {
            editor.saving = false;
            editor.error = Some(reason.clone());
        }
        self.changes.pane(Pane::Composer);
        self.show_toast(Toast::failed("Schedule not saved").detail(reason));
    }

    fn request_schedule_action(&mut self, schedule_id: String, command: UiCommand) {
        if !self.schedules.pending_actions.insert(schedule_id.clone()) {
            return;
        }
        self.changes.pane(Pane::Composer);
        if !self.try_send_cmd(command) {
            self.schedule_action_failed(&schedule_id, NOT_CONNECTED.into());
        }
    }

    pub(super) fn schedule_action_failed(&mut self, schedule_id: &str, reason: String) {
        self.schedules.pending_actions.remove(schedule_id);
        self.changes.pane(Pane::Composer);
        self.show_toast(Toast::failed("Schedule not changed").detail(reason));
    }

    pub fn pause_schedule(&mut self, schedule_id: String) {
        self.request_schedule_action(schedule_id.clone(), UiCommand::PauseSchedule { schedule_id });
    }

    pub fn resume_schedule(&mut self, schedule_id: String) {
        self.request_schedule_action(schedule_id.clone(), UiCommand::ResumeSchedule { schedule_id });
    }

    pub fn run_schedule_once(&mut self, schedule_id: String) {
        self.request_schedule_action(schedule_id.clone(), UiCommand::RunScheduleOnce { schedule_id });
    }

    pub fn delete_schedule(&mut self, schedule_id: String) {
        self.request_schedule_action(schedule_id.clone(), UiCommand::DeleteSchedule { schedule_id });
    }

    fn has_runnable_heartbeat(&self, agent_id: &str) -> bool {
        self.schedules.items.iter().any(|s| {
            matches!(&s.target, ScheduleTarget::Agent { agent_id: id } if id == agent_id)
                && self.schedule_derived_state(s).is_runnable()
        })
    }

    pub(super) fn maybe_refresh_schedules_for_agent(
        &mut self,
        agent_id: &str,
        waiting_changed: bool,
        running_changed: bool,
    ) {
        if !matches!(self.connection, ConnectionState::Connected(_))
            || self.client.is_none()
            || self.schedules.loading
        {
            return;
        }
        let should_refresh =
            waiting_changed || (running_changed && self.has_runnable_heartbeat(agent_id));
        if should_refresh
            && self
                .schedules
                .last_fetched
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(1))
        {
            self.refresh_schedules();
        }
    }

    /// Derives the displayed state of a schedule, matching the server's own precedence:
    /// expiry and missing agent target take precedence over stored status.
    pub fn schedule_derived_state(&self, schedule: &ScheduleSummary) -> ScheduleDerivedState {
        if let Some(expires_at) = schedule.expires_at.as_deref()
            && let Ok(ts) = expires_at.parse::<jiff::Timestamp>()
            && ts.as_second() <= self.frame_now_secs
        {
            return ScheduleDerivedState::Expired;
        }
        if let ScheduleTarget::Agent { agent_id } = &schedule.target
            && self.on_agents == OnAgents::Nothing
            && !self.agents.contains_key(agent_id)
        {
            return ScheduleDerivedState::TargetGone;
        }
        match schedule.status.as_str() {
            "completed" => ScheduleDerivedState::Finished,
            "paused" => ScheduleDerivedState::Paused,
            _ => ScheduleDerivedState::Active,
        }
    }

    /// Schedules and heartbeats that have not ended.
    pub fn active_schedule_count(&self) -> usize {
        self.schedules
            .items
            .iter()
            .filter(|s| self.schedule_derived_state(s).is_runnable())
            .count()
    }
}
