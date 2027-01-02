mod active_ui;
pub(crate) use active_ui::{Attachment, DictationContext};
mod bundle;
#[cfg(test)]
mod coverage;
pub(crate) use bundle::digest as plugin_digest;
mod organization;
mod plugin_actions;
pub(crate) mod request_log;
mod resources;
mod settings;
mod surface;
mod microvm;
mod notices;
pub(crate) use notices::ManagerNoticeTarget;

use crate::arena::ModelChoice;
use crate::ask::RenameTarget;
use crate::client::{NOT_CONNECTED, UiCommand};
use crate::config::{
    ContentWidthPreset, DensityPreset, LinkOpenTarget, SendBehavior, SendShortcut, SettingsLevel,
    SidebarSort, SidebarTrailing, TerminalTheme, TitlebarStyle, WorkspaceNames, clamp_max_fps,
};
use crate::display::single_line_summary;
use crate::pane::Pane;
use crate::protocol::AgentStatus;
use crate::spydr::{
    Depth as SpydrDepth, Draft as SpydrDraft, Merge as SpydrMerge, Place as SpydrPlace,
    Role as SpydrRole, Settings as SpydrSettings, Status as SpydrStatus, TaskId as SpydrTaskId,
};
use crate::state::{ActiveView, AppState, CommandScope, ConnectionState, ExplorerTab};
use crate::tabs_layout::{PaneContent, SplitAxis};
use crate::theme::ThemeKind;
use crate::toast::Toast;
use crate::ui::command_center::spoken::Plan;
use crate::ui::processes::ProcessView;
use crate::ui::widgets::FxHasher;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::hash::{Hash, Hasher};
use crate::time::{Duration, Instant};

pub const PLUGIN: &str = "manager";
pub const DEFAULT_MANAGER_NAME: &str = "Manager";
pub const MAX_MANAGER_NAME_CHARS: usize = 40;
pub const MEMORY_CATEGORIES: [&str; 6] = [
    "preference",
    "workflow",
    "sortie",
    "project",
    "setting",
    "note",
];
const UI_STATE_DEBOUNCE: Duration = Duration::from_millis(250);
/// Why nothing happened, in the toast of an action that the Manager has to confirm.
const UNCONFIRMED: &str = "The Manager did not confirm it";
const NO_RUN: &str = "No Hive run started";
const MAX_PENDING_ACTIONS: usize = 32;
const MAX_REPORTED_TABS: usize = 32;
const MAX_REPORTED_SPYDR_RUNS: usize = 24;
const MAX_REPORTED_SPYDR_TASKS_PER_RUN: usize = 60;

/// Normalizes a custom Manager name: collapses whitespace, trims, caps at 40 chars,
/// and falls back to `"Manager"` when blank.
pub fn normalize_manager_name(raw: &str) -> String {
    let mut out = String::new();
    for word in raw.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    let truncated: String = out.chars().take(MAX_MANAGER_NAME_CHARS).collect();
    let trimmed = truncated.trim();
    if trimmed.is_empty() {
        DEFAULT_MANAGER_NAME.to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Normalizes a memory key to match the plugin store's key convention.
pub fn normalize_memory_key(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_space = false;
    for ch in raw.trim().chars() {
        if ch.is_whitespace() {
            if !prev_space && !out.is_empty() {
                out.push('_');
            }
            prev_space = true;
            continue;
        }
        prev_space = false;
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() || matches!(lower, '.' | '_' | ':' | '/' | '-') {
            out.push(lower);
        }
        if out.len() >= 160 {
            break;
        }
    }
    while out.ends_with('_') {
        out.pop();
    }
    out
}

pub fn parse_tags_csv(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    for part in raw.split(',') {
        let clean = part.trim().to_ascii_lowercase();
        if clean.is_empty() || out.iter().any(|existing| existing == &clean) {
            continue;
        }
        let capped: String = clean.chars().take(60).collect();
        out.push(capped);
        if out.len() >= 20 {
            break;
        }
    }
    out
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ManagerStatusReply {
    pub name: Option<String>,
    pub agent_id: Option<String>,
    pub workspace_id: Option<String>,
    pub pinned: Option<bool>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub memory_count: usize,
    pub memory_revision: u64,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ManagerEnsureReply {
    pub name: Option<String>,
    pub agent_id: String,
    pub workspace_id: Option<String>,
    pub created: bool,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub pinned: Option<bool>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ManagerMemoryEntry {
    pub key: String,
    pub value: String,
    pub category: String,
    pub tags: Vec<String>,
    pub source: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

impl ManagerMemoryEntry {
    /// Total byte length across key, value, category, and tags.
    pub fn content_bytes(&self) -> usize {
        self.key.len()
            + self.value.len()
            + self.category.len()
            + self.tags.iter().map(String::len).sum::<usize>()
    }

    /// Total word count across key, value, and tags.
    pub fn content_words(&self) -> usize {
        self.key.split_whitespace().count()
            + self.value.split_whitespace().count()
            + self.tags.iter().map(|t| t.split_whitespace().count()).sum::<usize>()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ManagerMemorySort {
    #[default]
    RecentlyUpdated,
    RecentlyCreated,
    OldestFirst,
    NameAsc,
    LargestFirst,
    Category,
}

impl ManagerMemorySort {
    pub const ALL: [Self; 6] = [
        Self::RecentlyUpdated,
        Self::RecentlyCreated,
        Self::OldestFirst,
        Self::NameAsc,
        Self::LargestFirst,
        Self::Category,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::RecentlyUpdated => "Recently updated",
            Self::RecentlyCreated => "Recently created",
            Self::OldestFirst => "Oldest first",
            Self::NameAsc => "Name (A-Z)",
            Self::LargestFirst => "Largest first",
            Self::Category => "Category",
        }
    }

    pub fn detail(self) -> &'static str {
        match self {
            Self::RecentlyUpdated => "Newest updated first",
            Self::RecentlyCreated => "Newest created first",
            Self::OldestFirst => "Oldest updated first",
            Self::NameAsc => "A to Z by name",
            Self::LargestFirst => "Most bytes first",
            Self::Category => "By category, newest first",
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct ManagerMemoryListReply {
    entries: Vec<ManagerMemoryEntry>,
    total_count: usize,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct ManagerMemoryRememberReply {
    entry: ManagerMemoryEntry,
    total_count: usize,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct ManagerMemoryForgetReply {
    removed: bool,
    key: String,
    total_count: usize,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct ManagerSetNameReply {
    name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManagerMemoryDraft {
    pub key: String,
    pub value: String,
    pub category: String,
    pub tags: String,
}

impl Default for ManagerMemoryDraft {
    fn default() -> Self {
        Self {
            key: String::new(),
            value: String::new(),
            category: "preference".into(),
            tags: String::new(),
        }
    }
}

impl ManagerMemoryDraft {
    pub fn from_entry(entry: &ManagerMemoryEntry) -> Self {
        Self {
            key: entry.key.clone(),
            value: entry.value.clone(),
            category: if MEMORY_CATEGORIES.contains(&entry.category.as_str()) {
                entry.category.clone()
            } else {
                "preference".into()
            },
            tags: entry.tags.join(", "),
        }
    }
}

#[derive(Clone, Debug)]
enum PendingMemoryOp {
    Save {
        original_key: Option<String>,
        prev_entries: Vec<ManagerMemoryEntry>,
        draft: ManagerMemoryDraft,
        was_adding: bool,
    },
    Delete {
        prev_entries: Vec<ManagerMemoryEntry>,
    },
}

#[derive(Default)]
pub struct ManagerMemoryState {
    pub entries: Vec<ManagerMemoryEntry>,
    pub loaded: bool,
    pub loading: bool,
    list_call: Option<u64>,
    pub error: Option<String>,
    pub filter: String,
    pub category_filter: Option<String>,
    pub sort: ManagerMemorySort,
    pub adding: bool,
    pub add_draft: ManagerMemoryDraft,
    pub editing_key: Option<String>,
    pub edit_draft: ManagerMemoryDraft,
    pub confirm_delete_key: Option<String>,
    pending_ops: HashMap<u64, PendingMemoryOp>,
    last_revision: u64,
    pub ui_rev: u64,
}

impl ManagerMemoryState {
    /// Returns `(entry_count, total_words, total_bytes)` across all saved facts.
    pub fn stats(&self) -> (usize, usize, usize) {
        let mut words = 0usize;
        let mut bytes = 0usize;
        for entry in &self.entries {
            words += entry.content_words();
            bytes += entry.content_bytes();
        }
        (self.entries.len(), words, bytes)
    }

    pub fn has_active_filters(&self) -> bool {
        !self.filter.trim().is_empty() || self.category_filter.is_some()
    }

    pub fn clear_filters(&mut self) {
        self.filter.clear();
        self.category_filter = None;
        self.ui_rev = self.ui_rev.wrapping_add(1);
    }

    pub fn has_pending_writes(&self) -> bool {
        !self.pending_ops.is_empty()
    }

    fn rollback_op(&mut self, op: PendingMemoryOp, error: String) {
        match op {
            PendingMemoryOp::Save {
                original_key,
                prev_entries,
                draft,
                was_adding,
            } => {
                self.entries = prev_entries;
                if was_adding {
                    self.adding = true;
                    self.add_draft = draft;
                } else {
                    self.editing_key = original_key.or_else(|| Some(draft.key.clone()));
                    self.edit_draft = draft;
                }
            }
            PendingMemoryOp::Delete { prev_entries } => {
                self.entries = prev_entries;
            }
        }
        self.error = Some(error);
        self.ui_rev = self.ui_rev.wrapping_add(1);
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ManagerUiAction {
    pub id: String,
    pub kind: String,
    pub payload: Value,
}

impl ManagerUiAction {
    /// The name in the request log.
    fn name(&self) -> String {
        match (self.payload["domain"].as_str(), self.payload["action"].as_str()) {
            (Some(domain), Some(action)) if self.kind == "surface" => format!("{domain}.{action}"),
            _ => self.kind.clone(),
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagerSpydrModelChoice {
    pub provider: String,
    pub model: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagerSpydrRoleModels {
    pub decomposer: Option<ManagerSpydrModelChoice>,
    pub worker: Option<ManagerSpydrModelChoice>,
    pub synthesizer: Option<ManagerSpydrModelChoice>,
    pub reviewer: Option<ManagerSpydrModelChoice>,
    pub aggregator: Option<ManagerSpydrModelChoice>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagerSpydrSettingsSnapshot {
    pub min_subtasks: usize,
    pub max_subtasks: usize,
    pub max_depth: Option<u32>,
    pub workers: usize,
    pub merge: &'static str,
    pub review_retries: u32,
    pub approve_root: bool,
    pub concurrency: usize,
    pub timeout_minutes: u32,
    pub agent_retries: u32,
    pub max_tasks: Option<usize>,
    pub keep_chats: bool,
    pub model: ManagerSpydrModelChoice,
    pub role_models: ManagerSpydrRoleModels,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagerSpydrCallSnapshot {
    pub task_id: SpydrTaskId,
    pub role: &'static str,
    pub seat: usize,
    pub agent_id: String,
    pub progress: &'static str,
    pub queued: bool,
    pub asks_user: bool,
    pub since: Option<i64>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagerSpydrTaskSnapshot {
    pub id: SpydrTaskId,
    pub parent_id: Option<SpydrTaskId>,
    pub title: String,
    pub status: &'static str,
    pub paused: bool,
    pub child_ids: Vec<SpydrTaskId>,
    pub error: Option<String>,
    pub failed_chat: Option<String>,
    pub has_result: bool,
    pub result_preview: Option<String>,
    pub rejects: u32,
    pub began: Option<i64>,
    pub ended: Option<i64>,
    pub active_calls: Vec<ManagerSpydrCallSnapshot>,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagerSpydrRunCounts {
    pub needs_you: usize,
    pub at_work: usize,
    pub failed: usize,
    pub waiting: usize,
    pub done: usize,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagerSpydrRunSnapshot {
    pub id: SpydrTaskId,
    pub title: String,
    pub description: String,
    pub workspace_id: Option<String>,
    pub cwd: Option<String>,
    pub status: &'static str,
    pub paused: bool,
    pub task_count: usize,
    pub counts: ManagerSpydrRunCounts,
    pub error: Option<String>,
    pub failed_chat: Option<String>,
    pub has_result: bool,
    pub result_preview: Option<String>,
    pub began: Option<i64>,
    pub ended: Option<i64>,
    pub active_call_count: usize,
    pub queued_call_count: usize,
    pub tasks: Vec<ManagerSpydrTaskSnapshot>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagerSpydrDraftSnapshot {
    pub title: String,
    pub description: String,
    pub workspace_id: Option<String>,
    pub depth: Value,
    pub force_split: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagerSpydrSnapshot {
    pub enabled: bool,
    pub elsewhere: bool,
    pub screen: &'static str,
    pub active_run_id: Option<SpydrTaskId>,
    pub selected_task_id: Option<SpydrTaskId>,
    pub awaiting_approval_count: usize,
    pub active_call_count: usize,
    pub queued_call_count: usize,
    pub total_run_count: usize,
    pub total_task_count: usize,
    pub draft: Option<ManagerSpydrDraftSnapshot>,
    pub settings: ManagerSpydrSettingsSnapshot,
    pub runs: Vec<ManagerSpydrRunSnapshot>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagerUiStateSnapshot {
    pub active_view: &'static str,
    pub selected_workspace_id: Option<String>,
    pub selected_agent_id: Option<String>,
    pub open_tabs: Vec<String>,
    pub split_pane_count: usize,
    pub theme: String,
    pub density: &'static str,
    pub terminal_font: String,
    pub explorer_open: bool,
    pub explorer_tab: &'static str,
    pub sidebar_open: bool,
    pub focus_mode: bool,
    pub yolo_mode: bool,
    pub vibe_mode: bool,
    pub settings_level: &'static str,
    pub manager_pinned: bool,
    pub manager_name: String,
    #[serde(skip_serializing_if = "Option::is_none", rename = "hive")]
    pub spydr: Option<ManagerSpydrSnapshot>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub visual_ask: Option<Value>,
}

#[derive(Clone, Debug, Default)]
pub struct ManagerDictationState {
    pub open: bool,
    pub text: String,
    pub auto_send_on_final: bool,
    pending_prompt: Option<ManagerPrompt>,
    pub waiting_for_manager: bool,
    sending: Option<(String, ManagerPrompt)>,
    pub focus_input: bool,
    pub context: DictationContext,
    pub preview: Option<Attachment>,
    /// The last text heard and the command it is, if this window can carry it out itself.
    heard: Option<(String, Option<Plan>)>,
    /// Commands carried out that way since the last message.
    pub(crate) done: Vec<String>,
}

#[derive(Clone, Debug)]
struct ManagerPrompt {
    text: String,
    context: DictationContext,
}

impl ManagerDictationState {
    fn restore(&mut self, prompt: ManagerPrompt) {
        self.text = prompt.text;
        self.context = prompt.context;
        self.preview = None;
        self.auto_send_on_final = false;
        self.open = true;
        self.focus_input = true;
    }
}

struct PendingChatSplit {
    agent_id: String,
    workspace_id: Option<String>,
    axis: SplitAxis,
    reply_id: Option<String>,
    origin: (ActiveView, Option<PaneContent>, Option<u64>),
    deadline: Instant,
}

#[derive(Default)]
pub struct ManagerState {
    pub(crate) bundle: Option<crossbeam_channel::Receiver<std::io::Result<bundle::Action>>>,
    bundle_install: bundle::InstallState,
    #[cfg(test)]
    bundle_home: Option<std::path::PathBuf>,
    pub agent_id: Option<String>,
    pub(crate) log: request_log::RequestLog,
    pub workspace_id: Option<String>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub memory_count: usize,
    pub ensuring: bool,
    pub open_on_ready: bool,
    pub open_beside_on_ready: bool,
    pub error: Option<String>,
    pub watched: bool,
    watch: u64,
    call: u64,
    ensure_call: Option<u64>,
    last_ui_digest: Option<u64>,
    last_ui_push: Option<Instant>,
    pub pending_actions: VecDeque<ManagerUiAction>,
    plugin_actions: plugin_actions::PluginActions,
    pending_surface: HashMap<u64, String>,
    pending_chat_split: Option<PendingChatSplit>,
    settings_requests: settings::SettingsRequests,
    pending_microvm: Option<microvm::Pending>,
    microvm_install_preview: Option<microvm::InstallPreview>,
    microvm_tasks: crate::microvm::task::Tasks,
    pub(crate) resources: resources::Resources,
    pending_board: Option<(String, String)>,
    pub dictation: ManagerDictationState,
    pub rename_open: bool,
    pub rename_draft: String,
    pub rename_focus: bool,
    pub memory: ManagerMemoryState,
    notices: notices::Notices,
    pub(crate) window_hidden: bool,
}

impl ManagerState {
    #[cfg(test)]
    pub const fn ensure_call(&self) -> Option<u64> {
        self.ensure_call
    }

    pub(crate) fn reset_bundle(&mut self) {
        self.bundle = None;
        self.bundle_install = Default::default();
    }

    pub fn disconnect(&mut self) {
        self.notices = Default::default();
        self.reset_bundle();
        self.watched = false;
        self.last_ui_digest = None;
        self.last_ui_push = None;
        self.pending_actions.clear();
        self.pending_surface.clear();
        self.settings_requests = Default::default();
        self.plugin_actions = Default::default();
        self.pending_chat_split = None;
        self.pending_microvm = None;
        self.microvm_install_preview = None;
        self.resources = Default::default();
        self.pending_board = None;
        self.memory.loading = false;
        self.memory.list_call = None;
        if !self.memory.pending_ops.is_empty() {
            let drained: Vec<PendingMemoryOp> = self.memory.pending_ops.drain().map(|(_, op)| op).collect();
            for op in drained {
                self.memory
                    .rollback_op(op, "Connection dropped before memory change could be saved".into());
            }
        }
        if self.ensuring {
            self.ensuring = false;
            self.open_on_ready = false;
            self.open_beside_on_ready = false;
            self.ensure_call = None;
            self.dictation.waiting_for_manager = false;
            if let Some(prompt) = self.dictation.pending_prompt.take() {
                self.dictation.restore(prompt);
            }
            self.error = Some("The connection dropped before the Manager chat could open".into());
        }
    }

    pub fn reset_watch(&mut self) {
        self.settings_requests = Default::default();
        self.pending_chat_split = None;
        self.pending_microvm = None;
        self.microvm_install_preview = None;
        self.watched = false;
        self.last_ui_digest = None;
        self.last_ui_push = None;
        self.resources = Default::default();
    }

    fn next_watch(&mut self) -> u64 {
        self.watch = self.watch.wrapping_add(1).max(1);
        self.watch
    }

    fn next_call(&mut self) -> u64 {
        self.call = self.call.wrapping_add(1).max(1);
        self.call
    }
}

pub const fn active_view_key(view: ActiveView) -> &'static str {
    match view {
        ActiveView::Conversation => "conversation",
        ActiveView::NewWorkspace => "new_workspace",
        ActiveView::Tasks => "tasks",
        ActiveView::Schedules => "schedules",
        ActiveView::Processes => "processes",
        ActiveView::Skills => "skills",
        ActiveView::Subscriptions => "subscriptions",
        ActiveView::Aliases => "aliases",
        ActiveView::Cleanup => "cleanup",
        ActiveView::Yolo => "yolo",
        ActiveView::AotPlugin => "plugin",
        ActiveView::Settings => "settings",
        ActiveView::AgentGraph => "agent_graph",
        ActiveView::Arena => "arena",
        ActiveView::Spydr => "hive",
        ActiveView::Terminal => "terminal",
        ActiveView::Browser => "browser",
        ActiveView::Cua => "cua",
        ActiveView::Statistics => "statistics",
        ActiveView::Map => "map",
        ActiveView::Sweep => "sweep",
        ActiveView::ImportSessions => "import_sessions",
        ActiveView::BugReports => "bug_reports",
        ActiveView::VisualAsk => "visual_ask",
    }
}

fn parse_active_view(name: &str) -> Option<ActiveView> {
    match name.trim().to_ascii_lowercase().as_str() {
        "conversation" | "chat" => Some(ActiveView::Conversation),
        "new_workspace" | "new-workspace" => Some(ActiveView::NewWorkspace),
        "tasks" => Some(ActiveView::Tasks),
        "schedules" | "schedule" | "cron" => Some(ActiveView::Schedules),
        "processes" | "resources" => Some(ActiveView::Processes),
        "skills" => Some(ActiveView::Skills),
        "subscriptions" => Some(ActiveView::Subscriptions),
        "aliases" => Some(ActiveView::Aliases),
        "cleanup" => Some(ActiveView::Cleanup),
        "yolo" => Some(ActiveView::Yolo),
        "settings" => Some(ActiveView::Settings),
        "agent_graph" | "agent-graph" | "graph" => Some(ActiveView::AgentGraph),
        "arena" | "agent_arena" | "agent-arena" => Some(ActiveView::Arena),
        "hive" => Some(ActiveView::Spydr),
        "terminal" => Some(ActiveView::Terminal),
        "browser" => Some(ActiveView::Browser),
        "cua" | "desktop" | "cua_desktop" | "cua-desktop" => Some(ActiveView::Cua),
        "statistics" | "stats" => Some(ActiveView::Statistics),
        "map" | "workspace_map" | "workspace-map" => Some(ActiveView::Map),
        "sweep" => Some(ActiveView::Sweep),
        "import_sessions" | "import-sessions" | "import" => Some(ActiveView::ImportSessions),
        "bug_reports" | "bug-reports" => Some(ActiveView::BugReports),
        "visual_ask" | "visual-ask" => Some(ActiveView::VisualAsk),
        _ => None,
    }
}

pub const fn explorer_tab_key(tab: ExplorerTab) -> &'static str {
    match tab {
        ExplorerTab::Files => "files",
        ExplorerTab::Changes => "changes",
        ExplorerTab::Disk => "disk",
        ExplorerTab::Processes => "processes",
        ExplorerTab::Subagents => "subagents",
        ExplorerTab::Tasks => "tasks",
        ExplorerTab::Board => "board",
        ExplorerTab::Sortie => "sortie",
        ExplorerTab::Cua => "cua",
        ExplorerTab::Memory => "memory",
    }
}

fn parse_explorer_tab(name: &str) -> Option<ExplorerTab> {
    match name.trim().to_ascii_lowercase().as_str() {
        "files" => Some(ExplorerTab::Files),
        "git" | "changes" | "diff" => Some(ExplorerTab::Changes),
        "disk" | "storage" => Some(ExplorerTab::Disk),
        "processes" | "resources" => Some(ExplorerTab::Processes),
        "subagents" => Some(ExplorerTab::Subagents),
        "tasks" => Some(ExplorerTab::Tasks),
        "board" | "workspace_board" | "workspace-board" => Some(ExplorerTab::Board),
        "sortie" => Some(ExplorerTab::Sortie),
        "cua" | "computer_use" | "computer-use" => Some(ExplorerTab::Cua),
        "memory" | "memories" => Some(ExplorerTab::Memory),
        _ => None,
    }
}

fn parse_terminal_theme(raw: &str) -> Option<TerminalTheme> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "dark" | "white_on_black" | "white-on-black" | "default" => Some(TerminalTheme::Dark),
        "classic" | "classic_console" | "classic-console" | "classicconsole" | "cmd" | "vga" => {
            Some(TerminalTheme::ClassicConsole)
        }
        "match_app" | "match-app" | "matchapp" | "app" => Some(TerminalTheme::MatchApp),
        "light" | "black_on_white" | "black-on-white" | "blackonwhite" => Some(TerminalTheme::Light),
        "tokyo_night" | "tokyo-night" | "tokyonight" => Some(TerminalTheme::TokyoNight),
        "gruvbox" | "gruvbox_dark" | "gruvbox-dark" | "gruvboxdark" => {
            Some(TerminalTheme::GruvboxDark)
        }
        "solarized" | "solarized_dark" | "solarized-dark" | "solarizeddark" => {
            Some(TerminalTheme::SolarizedDark)
        }
        "nord" => Some(TerminalTheme::Nord),
        "catppuccin_mocha" | "catppuccin-mocha" | "catppuccinmocha" | "catppuccin mocha" => {
            Some(TerminalTheme::CatppuccinMocha)
        }
        "catppuccin_latte" | "catppuccin-latte" | "catppuccinlatte" | "catppuccin latte" => {
            Some(TerminalTheme::CatppuccinLatte)
        }
        "gruvbox_light" | "gruvbox-light" | "gruvboxlight" => Some(TerminalTheme::GruvboxLight),
        _ => match crate::rose_pine::from_name(raw.trim())? {
            ThemeKind::RosePineDawn => Some(TerminalTheme::RosePineDawn),
            _ => Some(TerminalTheme::RosePine),
        },
    }
}

fn parse_density(raw: &str) -> Option<DensityPreset> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "compact" => Some(DensityPreset::Compact),
        "default" | "normal" | "standard" => Some(DensityPreset::Default),
        "comfortable" | "spacious" => Some(DensityPreset::Comfortable),
        _ => None,
    }
}

fn parse_content_width(raw: &str) -> Option<ContentWidthPreset> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "narrow" | "focus" => Some(ContentWidthPreset::Narrow),
        "default" | "standard" => Some(ContentWidthPreset::Default),
        "wide" => Some(ContentWidthPreset::Wide),
        "full" => Some(ContentWidthPreset::Full),
        _ => None,
    }
}

fn parse_sidebar_sort(raw: &str) -> Option<SidebarSort> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "status" | "status_priority" | "statuspriority" => Some(SidebarSort::StatusPriority),
        "recent" | "updated" | "updated_at" | "updatedat" => Some(SidebarSort::UpdatedAt),
        "created" | "created_at" | "createdat" => Some(SidebarSort::CreatedAt),
        "az" | "a-z" | "asc" | "alphabetical" | "alphabetical_asc" | "alphabeticalasc" => {
            Some(SidebarSort::AlphabeticalAsc)
        }
        "za" | "z-a" | "desc" | "alphabetical_desc" | "alphabeticaldesc" => {
            Some(SidebarSort::AlphabeticalDesc)
        }
        _ => None,
    }
}

fn parse_sidebar_trailing(raw: &str) -> Option<SidebarTrailing> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "timestamp" | "time" => Some(SidebarTrailing::Timestamp),
        "changes" | "diff" => Some(SidebarTrailing::Changes),
        "provider" => Some(SidebarTrailing::Provider),
        "none" | "off" => Some(SidebarTrailing::None),
        _ => None,
    }
}

fn parse_workspace_names(raw: &str) -> Option<WorkspaceNames> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "title" | "name" => Some(WorkspaceNames::Title),
        "branch" => Some(WorkspaceNames::Branch),
        _ => None,
    }
}

fn parse_settings_level(raw: &str) -> Option<SettingsLevel> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "simple" => Some(SettingsLevel::Simple),
        "standard" => Some(SettingsLevel::Standard),
        "expert" | "advanced" => Some(SettingsLevel::Expert),
        "experimental" | "labs" | "preview" => Some(SettingsLevel::Experimental),
        _ => None,
    }
}

fn parse_send_shortcut(raw: &str) -> Option<SendShortcut> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "enter" => Some(SendShortcut::Enter),
        "modenter" | "mod_enter" | "ctrlenter" | "ctrl_enter" | "ctrl+enter" | "cmd+enter" => {
            Some(SendShortcut::ModEnter)
        }
        _ => None,
    }
}

fn parse_send_behavior(raw: &str) -> Option<SendBehavior> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "steer" => Some(SendBehavior::Steer),
        "queue" => Some(SendBehavior::Queue),
        "interrupt" => Some(SendBehavior::Interrupt),
        _ => None,
    }
}

fn parse_link_open_target(raw: &str) -> Option<LinkOpenTarget> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "builtin" | "built_in" | "builtinbrowser" | "built_in_browser" | "paseo" => {
            Some(LinkOpenTarget::BuiltInBrowser)
        }
        "external" | "system" | "externalbrowser" | "external_browser" => {
            Some(LinkOpenTarget::ExternalBrowser)
        }
        _ => None,
    }
}

const fn spydr_status_key(status: SpydrStatus) -> &'static str {
    match status {
        SpydrStatus::Open => "open",
        SpydrStatus::Decomposing => "decomposing",
        SpydrStatus::Blocked => "blocked",
        SpydrStatus::Ready => "ready",
        SpydrStatus::Working => "working",
        SpydrStatus::Reviewing => "reviewing",
        SpydrStatus::AwaitingApproval => "awaiting_approval",
        SpydrStatus::Closed => "closed",
        SpydrStatus::Failed => "failed",
    }
}

const fn spydr_role_key(role: SpydrRole) -> &'static str {
    match role {
        SpydrRole::Decomposer => "decomposer",
        SpydrRole::Worker => "worker",
        SpydrRole::Synthesizer => "synthesizer",
        SpydrRole::Reviewer => "reviewer",
        SpydrRole::Aggregator => "aggregator",
    }
}

fn parse_spydr_role(raw: &str) -> Option<SpydrRole> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "decomposer" => Some(SpydrRole::Decomposer),
        "worker" => Some(SpydrRole::Worker),
        "synthesizer" => Some(SpydrRole::Synthesizer),
        "reviewer" => Some(SpydrRole::Reviewer),
        "aggregator" => Some(SpydrRole::Aggregator),
        _ => None,
    }
}

const fn spydr_merge_key(merge: SpydrMerge) -> &'static str {
    match merge {
        SpydrMerge::Best => "best",
        SpydrMerge::Reconcile => "reconcile",
    }
}

fn parse_spydr_merge(raw: &str) -> Option<SpydrMerge> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "best" => Some(SpydrMerge::Best),
        "reconcile" | "merge" => Some(SpydrMerge::Reconcile),
        _ => None,
    }
}

fn parse_spydr_depth(val: &Value) -> Option<SpydrDepth> {
    if let Some(s) = val.as_str() {
        if s.trim().eq_ignore_ascii_case("unlimited") {
            return Some(SpydrDepth::Unlimited);
        }
        return None;
    }
    val.as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .map(|n| SpydrDepth::Levels(n.min(20)))
}

fn spydr_model_choice_snapshot(choice: &ModelChoice) -> ManagerSpydrModelChoice {
    ManagerSpydrModelChoice {
        provider: choice.provider.clone(),
        model: choice.model.clone(),
    }
}

fn parse_spydr_model_choice(val: &Value) -> Option<ModelChoice> {
    let obj = val.as_object()?;
    let provider = obj.get("provider")?.as_str()?.trim();
    if provider.is_empty() {
        return None;
    }
    let model = obj
        .get("model")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let thinking_option_id = obj
        .get("thinkingOptionId")
        .or_else(|| obj.get("thinking_option_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    Some(ModelChoice {
        provider: provider.to_owned(),
        model,
        thinking_option_id,
    })
}

/// Fast zero-allocation digest of the UI fields published to `paseo-manager`.
pub fn ui_state_digest(state: &AppState) -> u64 {
    let mut h = FxHasher::default();
    (state.active_view as u8).hash(&mut h);
    state.selected_workspace_id.as_deref().hash(&mut h);
    state.selected_agent_id.as_deref().hash(&mut h);
    state.open_tabs.len().min(MAX_REPORTED_TABS).hash(&mut h);
    for tab in state.open_tabs.iter().take(MAX_REPORTED_TABS) {
        tab.as_str().hash(&mut h);
    }
    state
        .split_layout
        .as_ref()
        .map_or(0usize, |layout| layout.pane_ids().len())
        .hash(&mut h);
    (state.theme as u8).hash(&mut h);
    state.config.active_plugin_theme.as_deref().hash(&mut h);
    (state.config.density as u8).hash(&mut h);
    state.config.mono_font.as_str().hash(&mut h);
    state.show_right_explorer.hash(&mut h);
    (state.explorer.active_tab as u8).hash(&mut h);
    state.show_left_sidebar.hash(&mut h);
    state.focus_mode.hash(&mut h);
    state.yolo_mode.hash(&mut h);
    (state.vibe.active || state.vibe.minimized).hash(&mut h);
    (state.config.settings_level as u8).hash(&mut h);
    state.config.manager_pinned.hash(&mut h);
    state.config.manager_name.as_str().hash(&mut h);
    state.daemon_url.as_str().hash(&mut h);

    // Zero-allocation hash of live Spydr state.
    let spydr = &state.spydr;
    state.config.builtin_plugin_uis.use_spydr().hash(&mut h);
    spydr.is_elsewhere().hash(&mut h);
    spydr.view.screen_key().hash(&mut h);
    spydr.view.run_id().hash(&mut h);
    spydr.view.selected_id().hash(&mut h);
    if let Some(draft) = spydr.view.draft() {
        draft.title.as_str().hash(&mut h);
        draft.description.as_str().hash(&mut h);
        draft.workspace.as_deref().hash(&mut h);
        match draft.depth {
            None => 0u8.hash(&mut h),
            Some(SpydrDepth::Unlimited) => 1u8.hash(&mut h),
            Some(SpydrDepth::Levels(n)) => {
                2u8.hash(&mut h);
                n.hash(&mut h);
            }
        }
        draft.force_split.hash(&mut h);
    }
    let set = spydr.settings();
    set.min_subtasks.hash(&mut h);
    set.max_subtasks.hash(&mut h);
    set.max_depth.hash(&mut h);
    set.workers.hash(&mut h);
    (set.merge as u8).hash(&mut h);
    set.review_retries.hash(&mut h);
    set.approve_root.hash(&mut h);
    set.concurrency.hash(&mut h);
    set.timeout_minutes.hash(&mut h);
    set.agent_retries.hash(&mut h);
    set.max_tasks.hash(&mut h);
    set.keep_chats.hash(&mut h);
    set.model.provider.as_str().hash(&mut h);
    set.model.model.as_deref().hash(&mut h);
    for choice in &set.role_models {
        if let Some(c) = choice {
            1u8.hash(&mut h);
            c.provider.as_str().hash(&mut h);
            c.model.as_deref().hash(&mut h);
        } else {
            0u8.hash(&mut h);
        }
    }
    spydr.tasks().len().hash(&mut h);
    for (id, task) in spydr.tasks() {
        id.hash(&mut h);
        task.parent.hash(&mut h);
        task.children.len().hash(&mut h);
        (task.status as u8).hash(&mut h);
        task.paused.hash(&mut h);
        task.title.as_str().hash(&mut h);
        task.error.as_str().hash(&mut h);
        task.rejects.hash(&mut h);
        task.result.as_deref().map(str::len).hash(&mut h);
        task.failed_chat.as_deref().hash(&mut h);
        task.began.hash(&mut h);
        task.ended.hash(&mut h);
        if let Some(place) = task.place() {
            place.workspace.as_str().hash(&mut h);
            place.cwd.as_str().hash(&mut h);
        }
    }
    let calls = spydr.all_calls();
    calls.len().hash(&mut h);
    for call in calls {
        call.task.hash(&mut h);
        let (role, seat) = call.seat();
        (role as u8).hash(&mut h);
        seat.hash(&mut h);
        call.agent_id().hash(&mut h);
        call.progress().hash(&mut h);
        call.is_queued().hash(&mut h);
        let asks = state
            .agents
            .get(call.agent_id())
            .is_some_and(|a| a.snapshot.agent_status() == AgentStatus::NeedsInput);
        asks.hash(&mut h);
    }

    h.finish()
}

pub fn build_spydr_snapshot(state: &AppState) -> ManagerSpydrSnapshot {
    let spydr = &state.spydr;
    let tasks = spydr.tasks();
    let set = spydr.settings();
    let settings = ManagerSpydrSettingsSnapshot {
        min_subtasks: set.min_subtasks,
        max_subtasks: set.max_subtasks,
        max_depth: set.max_depth,
        workers: set.workers,
        merge: spydr_merge_key(set.merge),
        review_retries: set.review_retries,
        approve_root: set.approve_root,
        concurrency: set.concurrency,
        timeout_minutes: set.timeout_minutes,
        agent_retries: set.agent_retries,
        max_tasks: set.max_tasks,
        keep_chats: set.keep_chats,
        model: spydr_model_choice_snapshot(&set.model),
        role_models: ManagerSpydrRoleModels {
            decomposer: set.role_models[SpydrRole::Decomposer as usize]
                .as_ref()
                .map(spydr_model_choice_snapshot),
            worker: set.role_models[SpydrRole::Worker as usize]
                .as_ref()
                .map(spydr_model_choice_snapshot),
            synthesizer: set.role_models[SpydrRole::Synthesizer as usize]
                .as_ref()
                .map(spydr_model_choice_snapshot),
            reviewer: set.role_models[SpydrRole::Reviewer as usize]
                .as_ref()
                .map(spydr_model_choice_snapshot),
            aggregator: set.role_models[SpydrRole::Aggregator as usize]
                .as_ref()
                .map(spydr_model_choice_snapshot),
        },
    };

    let draft = spydr.view.draft().map(|d| ManagerSpydrDraftSnapshot {
        title: single_line_summary(&d.title, 200),
        description: single_line_summary(&d.description, 240),
        workspace_id: d.workspace.clone(),
        depth: match d.depth {
            None => Value::Null,
            Some(SpydrDepth::Levels(n)) => Value::Number(n.into()),
            Some(SpydrDepth::Unlimited) => Value::String("unlimited".into()),
        },
        force_split: d.force_split,
    });

    let total_run_count = spydr.roots().len();
    let active_run_id = spydr
        .view
        .run_id()
        .filter(|id| tasks.contains_key(id))
        .or_else(|| spydr.roots().next_back());
    let selected_task_id = spydr.view.selected_id().filter(|id| tasks.contains_key(id));

    let call_asks = |agent_id: &str| {
        state
            .agents
            .get(agent_id)
            .is_some_and(|a| a.snapshot.agent_status() == AgentStatus::NeedsInput)
    };

    let mut runs = Vec::with_capacity(total_run_count.min(MAX_REPORTED_SPYDR_RUNS));
    for root_id in spydr.roots().rev().take(MAX_REPORTED_SPYDR_RUNS) {
        let Some(root) = tasks.get(&root_id) else {
            continue;
        };
        let subtree_ids = spydr.subtree(root_id);
        let mut counts = ManagerSpydrRunCounts::default();
        let mut run_active_calls = 0usize;
        let mut run_queued_calls = 0usize;
        let mut task_snaps = Vec::with_capacity(subtree_ids.len().min(MAX_REPORTED_SPYDR_TASKS_PER_RUN));

        for &tid in &subtree_ids {
            let Some(task) = tasks.get(&tid) else {
                continue;
            };
            let report_task = task_snaps.len() < MAX_REPORTED_SPYDR_TASKS_PER_RUN;
            let mut active_calls = Vec::new();
            let mut any_asks = false;
            let mut any_at_work = false;
            for call in spydr.calls(tid) {
                let asks_user = call_asks(call.agent_id());
                any_asks |= asks_user;
                if call.is_queued() {
                    run_queued_calls += 1;
                } else {
                    run_active_calls += 1;
                    any_at_work = true;
                }
                if !report_task {
                    continue;
                }
                let (role, seat) = call.seat();
                active_calls.push(ManagerSpydrCallSnapshot {
                    task_id: call.task,
                    role: spydr_role_key(role),
                    seat,
                    agent_id: call.agent_id().to_owned(),
                    progress: call.progress(),
                    queued: call.is_queued(),
                    asks_user,
                    since: call.since(),
                });
            }
            if any_asks || task.status == SpydrStatus::AwaitingApproval {
                counts.needs_you += 1;
            } else if task.status == SpydrStatus::Closed {
                counts.done += 1;
            } else if task.status == SpydrStatus::Failed {
                counts.failed += 1;
            } else if any_at_work {
                counts.at_work += 1;
            } else {
                counts.waiting += 1;
            }

            if report_task {
                task_snaps.push(ManagerSpydrTaskSnapshot {
                    id: tid,
                    parent_id: task.parent,
                    title: task.title.clone(),
                    status: spydr_status_key(task.status),
                    paused: spydr.is_held(tid),
                    child_ids: task.children.clone(),
                    error: (!task.error.is_empty()).then(|| single_line_summary(&task.error, 240)),
                    failed_chat: task.failed_chat.clone(),
                    has_result: task.result.is_some(),
                    result_preview: task.result.as_deref().map(|r| single_line_summary(r, 320)),
                    rejects: task.rejects,
                    began: task.began,
                    ended: task.ended,
                    active_calls,
                });
            }
        }

        runs.push(ManagerSpydrRunSnapshot {
            id: root_id,
            title: root.title.clone(),
            description: single_line_summary(&root.description, 240),
            workspace_id: root.place().map(|p| p.workspace.clone()),
            cwd: root.place().map(|p| p.cwd.clone()),
            status: spydr_status_key(root.status),
            paused: root.paused,
            task_count: subtree_ids.len(),
            counts,
            error: (!root.error.is_empty()).then(|| single_line_summary(&root.error, 240)),
            failed_chat: root.failed_chat.clone(),
            has_result: root.result.is_some(),
            result_preview: root.result.as_deref().map(|r| single_line_summary(r, 400)),
            began: root.began,
            ended: root.ended,
            active_call_count: run_active_calls,
            queued_call_count: run_queued_calls,
            tasks: task_snaps,
        });
    }

    let active_call_count = spydr.all_calls().iter().filter(|c| !c.is_queued()).count();
    let queued_call_count = spydr.all_calls().len().saturating_sub(active_call_count);

    ManagerSpydrSnapshot {
        enabled: state.config.builtin_plugin_uis.use_spydr(),
        elsewhere: spydr.is_elsewhere(),
        screen: spydr.view.screen_key(),
        active_run_id,
        selected_task_id,
        awaiting_approval_count: spydr.awaiting(),
        active_call_count,
        queued_call_count,
        total_run_count,
        total_task_count: tasks.len(),
        draft,
        settings,
        runs,
    }
}

fn live_manager_context(state: &AppState, managed: Option<bool>, include_spydr: bool) -> Value {
    let mut ui = json!(build_ui_state(state, include_spydr));
    ui["zenMode"] = json!(state.config.zen_mode);
    ui["tabsOnLeft"] = json!(state.config.tabs_on_left);
    ui["vibeMinimized"] = json!(state.vibe.minimized);
    if include_spydr {
        ui["hive"]["workspaceTabOpen"] = json!(state.has_spydr_tab());
        ui["hive"]["timelineOpen"] = json!(state.spydr.view.timeline_open());
    }
    ui["resources"] = json!({
        "view": state.process_page.view(),
        "qosAvailable": state.resource_qos_available(),
        "autoOptimize": state.config.auto_optimize,
    });
    ui["installedPlugins"] = json!(state.plugins.iter().map(|plugin| json!({
        "id": plugin.id, "name": plugin.name, "enabled": plugin.enabled, "status": plugin.status,
    })).collect::<Vec<_>>());
    if let crate::state::ConnectionState::Connected(info) = &state.connection {
        ui["daemon"] = json!({
            "serverId": info.server_id, "hostname": info.hostname, "version": info.version,
            "local": state.is_local_host(), "hexu": info.is_hexu_daemon(),
            "hexuManaged": managed,
        });
    }
    ui
}

pub fn build_ui_state_snapshot(state: &AppState) -> ManagerUiStateSnapshot {
    build_ui_state(state, true)
}

fn build_ui_state(state: &AppState, include_spydr: bool) -> ManagerUiStateSnapshot {
    let theme = state
        .config
        .active_plugin_theme
        .clone()
        .unwrap_or_else(|| state.theme.name().to_owned());
    let density = match state.config.density {
        crate::config::DensityPreset::Compact => "compact",
        crate::config::DensityPreset::Default => "default",
        crate::config::DensityPreset::Comfortable => "comfortable",
    };
    let settings_level = match state.config.settings_level {
        crate::config::SettingsLevel::Simple => "simple",
        crate::config::SettingsLevel::Standard => "standard",
        crate::config::SettingsLevel::Expert => "expert",
        crate::config::SettingsLevel::Experimental => "experimental",
    };
    ManagerUiStateSnapshot {
        active_view: active_view_key(state.active_view),
        selected_workspace_id: state.selected_workspace_id.clone(),
        selected_agent_id: state.selected_agent_id.clone(),
        open_tabs: state.open_tabs.iter().take(MAX_REPORTED_TABS).cloned().collect(),
        split_pane_count: state
            .split_layout
            .as_ref()
            .map_or(0, |layout| layout.pane_ids().len()),
        theme,
        density,
        terminal_font: state.config.mono_font.clone(),
        explorer_open: state.show_right_explorer,
        explorer_tab: explorer_tab_key(state.explorer.active_tab),
        sidebar_open: state.show_left_sidebar,
        focus_mode: state.focus_mode,
        yolo_mode: state.yolo_mode,
        vibe_mode: state.vibe.active || state.vibe.minimized,
        settings_level,
        manager_pinned: state.config.manager_pinned,
        manager_name: state.manager_display_name().to_owned(),
        spydr: include_spydr.then(|| build_spydr_snapshot(state)),
        visual_ask: (state.active_view == ActiveView::VisualAsk || state.visual_ask.has_modal())
            .then(|| state.visual_ask.ui_context_snapshot(&state.providers)),
    }
}

impl AppState {
    pub(crate) fn manager_display_name(&self) -> &str {
        self.config.manager_display_name()
    }

    pub(crate) fn open_manager_rename(&mut self) {
        self.manager.rename_draft = self.manager_display_name().to_owned();
        self.manager.rename_open = true;
        self.manager.rename_focus = true;
    }

    /// Updates the Manager assistant's custom display name, persists config, syncs the live
    /// Manager agent title, and optionally notifies the `paseo-manager` plugin.
    pub(crate) fn set_manager_name(&mut self, raw: &str, notify_plugin: bool) {
        let normalized = normalize_manager_name(raw);
        let stored = if normalized == DEFAULT_MANAGER_NAME {
            String::new()
        } else {
            normalized.clone()
        };
        if self.config.manager_name != stored {
            self.config.manager_name = stored;
            self.config.save();
        }
        if let Some(agent_id) = self.manager.agent_id.clone() {
            let needs_rename = self
                .agents
                .get(&agent_id)
                .is_some_and(|entry| entry.snapshot.title.as_deref() != Some(normalized.as_str()));
            if let Some(entry) = self.agents.get_mut(&agent_id) {
                entry.snapshot.title = Some(normalized.clone());
            }
            if needs_rename {
                self.rename(RenameTarget::Agent(agent_id), normalized.clone());
            }
        }
        self.changes.pane(Pane::Sidebar);
        self.changes.pane(Pane::Tabs);
        self.changes.pane(Pane::Explorer);
        if notify_plugin && self.manager_available() {
            let call = self.manager.next_call();
            self.send_cmd(UiCommand::PluginCall {
                plugin_id: self.resolve_plugin_id(PLUGIN),
                method: "manager.set_name".into(),
                input: json!({ "name": normalized }),
                call,
            });
        }
    }

    /// Auto-focuses the right-side Memory viewer when selecting the Manager chat and switches
    /// back to normal workspace Explorer syncing when leaving it.
    pub(crate) fn sync_explorer_after_agent_selection(&mut self) {
        if self.is_manager_chat_selected() {
            if !self.focus_mode {
                self.show_right_explorer = true;
            }
            self.explorer.active_tab = ExplorerTab::Memory;
            self.ensure_manager_memories_loaded();
            self.changes.pane(Pane::Explorer);
        } else {
            if self.explorer.active_tab == ExplorerTab::Memory {
                self.explorer.active_tab = ExplorerTab::Files;
            }
            if self.show_right_explorer {
                self.sync_explorer_for_selected();
            }
        }
    }

    pub(crate) fn ensure_manager_memories_loaded(&mut self) {
        if !self.manager.memory.loaded && !self.manager.memory.loading {
            self.refresh_manager_memories();
        }
    }

    /// Requests the full persisted memory list from `paseo-manager`.
    pub(crate) fn refresh_manager_memories(&mut self) {
        if !self.manager_available() {
            return;
        }
        let call = self.manager.next_call();
        self.manager.memory.loading = true;
        self.manager.memory.list_call = Some(call);
        self.send_cmd(UiCommand::PluginCall {
            plugin_id: self.resolve_plugin_id(PLUGIN),
            method: "manager.memory.list".into(),
            input: json!({ "limit": 200 }),
            call,
        });
        self.changes.pane(Pane::Explorer);
    }

    /// Optimistically saves an edited or newly added memory fact and persists it via
    /// `manager.memory.remember`. Reverts and restores the draft on failure.
    pub(crate) fn save_manager_memory(
        &mut self,
        original_key: Option<String>,
        draft: ManagerMemoryDraft,
        was_adding: bool,
    ) {
        let key = normalize_memory_key(&draft.key);
        let value = draft.value.trim().to_owned();
        if key.is_empty() {
            self.manager.memory.error = Some("Key must include at least one letter or digit".into());
            self.changes.pane(Pane::Explorer);
            return;
        }
        if value.is_empty() {
            self.manager.memory.error = Some("Fact value cannot be empty".into());
            self.changes.pane(Pane::Explorer);
            return;
        }
        let is_taken = |e: &ManagerMemoryEntry| e.key == key && original_key.as_deref() != Some(e.key.as_str());
        if self.manager.memory.entries.iter().any(is_taken) {
            self.manager.memory.error = Some(format!("There already is a fact named {key}"));
            self.changes.pane(Pane::Explorer);
            return;
        }
        if !self.manager_available() {
            self.manager.memory.error = Some("The Manager plugin is not connected".into());
            self.changes.pane(Pane::Explorer);
            return;
        }
        let category = if MEMORY_CATEGORIES.contains(&draft.category.as_str()) {
            draft.category.clone()
        } else {
            "preference".to_owned()
        };
        let tags = parse_tags_csv(&draft.tags);
        let prev_entries = self.manager.memory.entries.clone();
        let now_iso = jiff::Timestamp::now().to_string();
        let created_at = prev_entries
            .iter()
            .find(|e| e.key == key || original_key.as_deref() == Some(e.key.as_str()))
            .map(|e| e.created_at.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| now_iso.clone());

        let next_entry = ManagerMemoryEntry {
            key: key.clone(),
            value: value.clone(),
            category: category.clone(),
            tags: tags.clone(),
            source: Some("user-edit".into()),
            created_at,
            updated_at: now_iso,
        };

        self.manager.memory.entries.retain(|e| {
            e.key != key && original_key.as_deref() != Some(e.key.as_str())
        });
        self.manager.memory.entries.insert(0, next_entry);
        self.manager.memory_count = self.manager.memory.entries.len();
        self.manager.memory.error = None;
        self.manager.memory.ui_rev = self.manager.memory.ui_rev.wrapping_add(1);
        if was_adding {
            self.manager.memory.adding = false;
            self.manager.memory.add_draft = ManagerMemoryDraft::default();
        } else {
            self.manager.memory.editing_key = None;
        }

        let call = self.manager.next_call();
        self.manager.memory.pending_ops.insert(
            call,
            PendingMemoryOp::Save {
                original_key: original_key.clone(),
                prev_entries,
                draft,
                was_adding,
            },
        );
        self.send_cmd(UiCommand::PluginCall {
            plugin_id: self.resolve_plugin_id(PLUGIN),
            method: "manager.memory.remember".into(),
            input: json!({
                "key": key,
                "value": value,
                "category": category,
                "tags": tags,
                "source": "user-edit",
            }),
            call,
        });
        if let Some(old_key) = original_key
            && old_key != key
        {
            let forget_call = self.manager.next_call();
            self.send_cmd(UiCommand::PluginCall {
                plugin_id: self.resolve_plugin_id(PLUGIN),
                method: "manager.memory.forget".into(),
                input: json!({ "key": old_key, "confirm": true }),
                call: forget_call,
            });
        }
        self.changes.pane(Pane::Explorer);
        self.changes.pane(Pane::Sidebar);
    }

    /// Optimistically deletes a memory fact via `manager.memory.forget`, rolling back on failure.
    pub(crate) fn delete_manager_memory(&mut self, key: String) {
        if !self.manager_available() {
            self.manager.memory.error = Some("The Manager plugin is not connected".into());
            self.changes.pane(Pane::Explorer);
            return;
        }
        let prev_entries = self.manager.memory.entries.clone();
        self.manager.memory.entries.retain(|e| e.key != key);
        self.manager.memory_count = self.manager.memory.entries.len();
        self.manager.memory.error = None;
        if self.manager.memory.editing_key.as_deref() == Some(key.as_str()) {
            self.manager.memory.editing_key = None;
        }
        if self.manager.memory.confirm_delete_key.as_deref() == Some(key.as_str()) {
            self.manager.memory.confirm_delete_key = None;
        }
        self.manager.memory.ui_rev = self.manager.memory.ui_rev.wrapping_add(1);

        let call = self.manager.next_call();
        self.manager
            .memory
            .pending_ops
            .insert(call, PendingMemoryOp::Delete { prev_entries });
        self.send_cmd(UiCommand::PluginCall {
            plugin_id: self.resolve_plugin_id(PLUGIN),
            method: "manager.memory.forget".into(),
            input: json!({ "key": key, "confirm": true }),
            call,
        });
        self.changes.pane(Pane::Explorer);
        self.changes.pane(Pane::Sidebar);
    }

    /// Sends a prompt straight to the Manager chat instructing it to compress all saved memories
    /// without losing semantic meaning and persist the compressed entries back.
    pub(crate) fn compress_manager_memories(&mut self, ctx: &egui::Context) {
        let prompt = "List all memories with manager_memory_list. Cut or shorten every word you can in each without losing meaning; keep all technical details, keys, categories, and tags. Save each with manager_memory_remember, remove redundant duplicate keys with manager_memory_forget, then reply with a short before/after word count.";
        self.send_prompt_to_manager(ctx, prompt.to_owned());
    }

    pub(crate) fn manager_available(&self) -> bool {
        matches!(self.connection, ConnectionState::Connected(_)) && self.has_plugin(PLUGIN)
    }

    pub(crate) fn manager_row_visible(&self) -> bool {
        self.manager_available() && self.config.manager_pinned
    }

    pub(crate) fn pinned_manager_agent(&self) -> Option<&str> {
        self.manager.agent_id.as_deref().filter(|_| self.config.manager_pinned)
    }

    fn refresh_manager_placement(&mut self) {
        self.rebuild_sorted_agents();
        self.rebuild_sorted_workspaces();
        self.changes.everything();
    }

    fn set_manager_agent_id(&mut self, agent_id: Option<String>) {
        if self.manager.agent_id != agent_id {
            self.manager.agent_id = agent_id;
            self.manager.notices = Default::default();
            self.subscribe_timelines();
            if self.config.manager_pinned {
                self.refresh_manager_placement();
            }
        }
    }

    pub(crate) fn is_manager_chat_selected(&self) -> bool {
        self.active_view == ActiveView::Conversation
            && self.manager.agent_id.is_some()
            && self.selected_agent_id == self.manager.agent_id
    }

    pub(crate) fn manager_agent_status(&self) -> Option<AgentStatus> {
        let id = self.manager.agent_id.as_deref()?;
        self.agents.contains_key(id).then(|| self.agent_status(id))
    }

    pub(crate) fn set_manager_pinned(&mut self, pinned: bool) {
        if self.config.manager_pinned == pinned {
            return;
        }
        self.config.manager_pinned = pinned;
        self.manager.notices = Default::default();
        self.config.save();
        self.refresh_manager_placement();
        if self.manager_available() {
            let call = self.manager.next_call();
            self.send_cmd(UiCommand::PluginCall {
                plugin_id: self.resolve_plugin_id(PLUGIN),
                method: "manager.set_pinned".into(),
                input: json!({ "pinned": pinned }),
                call,
            });
        }
        self.subscribe_timelines();
    }

    /// Opens the centered Manager Dictation overlay and starts voice dictation if connected.
    pub(crate) fn open_manager_dictation(&mut self, ctx: &egui::Context) {
        if !self.manager_available() {
            self.show_toast(Toast::warning("The Manager plugin does not run"));
            return;
        }
        if self.manager.dictation.sending.is_some() {
            self.show_toast(Toast::note("The previous message is on its way to the Manager"));
            return;
        }
        let selection = crate::ui::manager_dictation::selected_chat_text(ctx, |agent| {
            self.active_view == ActiveView::Conversation
                && self.split_layout.as_ref().map_or_else(
                    || self.selected_agent_id.as_deref() == Some(agent),
                    |layout| layout.pane_for_agent(agent)
                        .is_some_and(|id| layout.maximized_pane().is_none_or(|pane| pane == id)),
                )
        });
        self.manager.dictation.context = DictationContext::capture(self, selection.as_deref());
        self.manager.dictation.preview = None;
        self.manager.dictation.open = true;
        if self.config.log_manager_requests {
            self.manager.log.opened();
        }
        self.manager.dictation.text.clear();
        self.manager.dictation.auto_send_on_final = false;
        self.manager.dictation.focus_input = true;
        if !self.dictation.is_recording() && !self.dictation.is_transcribing() {
            self.toggle_dictation(ctx);
        }
        self.changes.everything();
    }

    /// Handles releasing the Manager dictation shortcut (`Ctrl+Space`).
    pub(crate) fn release_manager_dictation_hold(&mut self, ctx: &egui::Context, held_to_talk: bool) {
        if !self.manager.dictation.open {
            return;
        }
        if held_to_talk && self.dictation.is_recording() {
            self.finish_manager_dictation_shortcut(ctx);
            self.manager.log.was_held();
        } else {
            self.manager.dictation.focus_input = true;
        }
        self.changes.everything();
    }

    pub(crate) fn finish_manager_dictation_shortcut(&mut self, ctx: &egui::Context) {
        if self.config.review_manager_dictation_before_send {
            self.finish_dictation(ctx);
        } else {
            self.finish_and_send_manager_dictation(ctx);
        }
    }

    pub(crate) fn finish_and_send_manager_dictation(&mut self, ctx: &egui::Context) {
        self.finish_dictation(ctx);
        self.manager.dictation.auto_send_on_final = self.dictation.is_transcribing();
    }

    /// Receives finalized voice transcript while the Manager Dictation overlay is open.
    pub(crate) fn handle_manager_dictation_final(&mut self, ctx: &egui::Context, text: String) {
        self.manager.log.transcribed();
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            if !self.manager.dictation.text.is_empty()
                && !self.manager.dictation.text.ends_with(char::is_whitespace)
            {
                self.manager.dictation.text.push(' ');
            }
            self.manager.dictation.text.push_str(trimmed);
        }
        if std::mem::take(&mut self.manager.dictation.auto_send_on_final) && !trimmed.is_empty() {
            self.submit_manager_dictation(ctx);
        } else {
            self.manager.dictation.focus_input = true;
        }
    }

    /// Cancels and closes the centered Manager Dictation prompt overlay cleanly.
    pub(crate) fn cancel_manager_dictation(&mut self, ctx: &egui::Context) {
        if self.dictation.is_active() {
            self.cancel_dictation(ctx);
        }
        self.manager.log.dismissed();
        self.manager.dictation.open = false;
        self.manager.dictation.text.clear();
        self.manager.dictation.auto_send_on_final = false;
        self.manager.dictation.focus_input = false;
        self.manager.dictation.context = Default::default();
        self.manager.dictation.preview = None;
        self.manager.dictation.heard = None;
        self.manager.dictation.waiting_for_manager = false;
        if matches!(self.space_hold, Some(crate::ui::SpaceHold::ManagerHeld { .. })) {
            self.space_hold = None;
        }
        self.changes.everything();
    }

    /// What this window would do itself with the text so far. Works it out once per text.
    pub(crate) fn instant_manager_command(&mut self) -> Option<&Plan> {
        if !self.config.instant_manager_commands || !self.manager.dictation.open {
            return None;
        }
        let draft = &self.manager.dictation.text;
        let spoken = self.dictation.partial_text.trim();
        let text = if spoken.is_empty() { draft.trim().to_owned() } else { format!("{draft} {spoken}") };
        if self.manager.dictation.heard.as_ref().is_none_or(|(heard, _)| *heard != text) {
            let plan = crate::ui::command_center::spoken::plan(self, &text);
            self.manager.log.command(plan.as_ref().map(|plan| plan.label.as_str()));
            self.manager.dictation.heard = Some((text, plan));
        }
        self.manager.dictation.heard.as_ref()?.1.as_ref()
    }

    /// Carries out the text if it is a command for this window. Otherwise the Manager gets it.
    fn run_instant_manager_command(&mut self, ctx: &egui::Context) -> bool {
        const REMEMBERED: usize = 8;
        let Some(plan) = self.instant_manager_command().cloned() else {
            return false;
        };
        let label = plan.label.clone();
        // The prompt closes first, as it holds the microphone and the keyboard. Its text comes
        // back when the window refuses, for the Manager to answer.
        let (text, context) = (self.manager.dictation.text.clone(), self.manager.dictation.context.clone());
        self.manager.log.runs(&text, ctx.cumulative_frame_nr());
        self.cancel_manager_dictation(ctx);
        if let Err(refusal) = plan.run(ctx, self) {
            log::debug!("instant command refused: {refusal}");
            self.manager.log.refused();
            self.manager.dictation.text = text;
            self.manager.dictation.context = context;
            self.manager.dictation.open = true;
            return false;
        }
        let done = &mut self.manager.dictation.done;
        if done.len() == REMEMBERED {
            done.remove(0);
        }
        done.push(label.clone());
        self.show_toast(Toast::done(label));
        true
    }

    /// Ends a tapped recording as soon as a whole command was said and the user is quiet. A held
    /// shortcut ends it on release.
    pub(crate) fn finish_spoken_command(&mut self, ctx: &egui::Context) {
        const QUIET_SECS: f32 = 0.8;
        if self.manager.dictation.open
            && self.dictation.is_recording()
            && self.dictation.silence_secs() >= QUIET_SECS
            && !self.config.review_manager_dictation_before_send
            && !matches!(self.space_hold, Some(crate::ui::SpaceHold::ManagerHeld { .. }))
            && self.instant_manager_command().is_some()
        {
            self.finish_and_send_manager_dictation(ctx);
        }
    }

    /// Carries out the current Manager Dictation transcript, or submits it to the persistent Manager agent.
    pub(crate) fn submit_manager_dictation(&mut self, ctx: &egui::Context) -> bool {
        if self.dictation.is_recording()
            || self.dictation.is_transcribing()
            || self.manager.dictation.waiting_for_manager
            || self.manager.dictation.sending.is_some()
            || self.manager.dictation.text.trim().is_empty()
        {
            return false;
        }
        if self.run_instant_manager_command(ctx) {
            return true;
        }
        if !self.manager_available() {
            self.manager.dictation.focus_input = true;
            self.show_toast(Toast::warning("Message not sent").detail("The Manager plugin does not run"));
            return false;
        }
        let Some(agent_id) = self.manager.agent_id.clone() else {
            self.manager.dictation.waiting_for_manager = self.ensure_manager_for_prompt();
            return self.manager.dictation.waiting_for_manager;
        };
        let text = self.manager.dictation.text.trim();
        let message = self.manager.dictation.context.attach(text, &self.manager.dictation.done);
        let (id, command) = self.manager_message_command(agent_id, message);
        if !self.client.as_ref().is_some_and(|client| client.cmd_tx.send(command).is_ok()) {
            self.forget_manager_prompt(&id);
            self.manager.dictation.focus_input = true;
            self.show_toast(Toast::failed("Message not sent").detail(crate::client::NOT_CONNECTED));
            return false;
        }
        let prompt = ManagerPrompt {
            text: std::mem::take(&mut self.manager.dictation.text),
            context: std::mem::take(&mut self.manager.dictation.context),
        };
        self.log_sent_manager_message(&id, &prompt.text);
        self.cancel_manager_dictation(ctx);
        self.manager.dictation.done.clear();
        self.manager.dictation.sending = Some((id, prompt));
        true
    }

    fn log_sent_manager_message(&mut self, message: &str, text: &str) {
        let agent = self.manager.agent_id.as_ref().and_then(|id| self.agents.get(id)).map(|entry| &entry.snapshot);
        let sent = request_log::Sent {
            message: message.into(),
            text: text.into(),
            is_busy: agent.is_some_and(|agent| agent.is_running()),
            provider: agent.map(|agent| agent.provider.clone()).unwrap_or_default(),
            model: agent.and_then(|agent| agent.model.clone()).unwrap_or_default(),
            effort: agent
                .and_then(|agent| agent.effective_thinking_option_id.clone().or_else(|| agent.thinking_option_id.clone()))
                .unwrap_or_default(),
            context_tokens: agent.and_then(|agent| agent.last_usage.as_ref()?.context_window_used_tokens),
        };
        self.manager.log.sent(sent);
    }

    /// Sends `prompt` straight to the Manager agent, ensuring the agent exists first if needed.
    pub(crate) fn send_prompt_to_manager(&mut self, ctx: &egui::Context, prompt: String) {
        self.send_manager_prompt(ctx, ManagerPrompt { text: prompt, context: Default::default() });
    }

    fn send_manager_prompt(&mut self, ctx: &egui::Context, prompt: ManagerPrompt) {
        if !self.manager_available() {
            self.manager.dictation.restore(prompt);
            self.show_toast(Toast::warning("Message not sent").detail("The Manager plugin does not run"));
            return;
        }
        if let Some(agent_id) = self.manager.agent_id.clone() {
            self.dispatch_manager_message(ctx, agent_id, prompt.context.attach(&prompt.text, &[]));
            return;
        }
        self.manager.dictation.pending_prompt = Some(prompt);
        if !self.ensure_manager_for_prompt()
            && let Some(prompt) = self.manager.dictation.pending_prompt.take()
        {
            self.manager.dictation.restore(prompt);
        }
    }

    fn ensure_manager_for_prompt(&mut self) -> bool {
        if self.manager.ensuring {
            return true;
        }
        let call = self.manager.next_call();
        let command = UiCommand::PluginCall {
            plugin_id: self.resolve_plugin_id(PLUGIN),
            method: "manager.ensure_agent".into(),
            input: json!({}),
            call,
        };
        if !self.client.as_ref().is_some_and(|client| client.cmd_tx.send(command).is_ok()) {
            self.show_toast(Toast::failed("Could not open the Manager").detail(crate::client::NOT_CONNECTED));
            return false;
        }
        self.manager.ensuring = true;
        self.manager.ensure_call = Some(call);
        true
    }

    fn manager_message_command(&mut self, agent_id: String, text: String) -> (String, UiCommand) {
        let active_turn_behavior = match self.config.send_behavior {
            crate::config::SendBehavior::Steer => "steer",
            crate::config::SendBehavior::Queue => "queue",
            crate::config::SendBehavior::Interrupt => "interrupt",
        }
        .to_owned();
        let seq = self.manager.next_call();
        let client_message_id = format!(
            "hexu-ui-mgr-{}-{seq}",
            jiff::Timestamp::now().as_millisecond().unsigned_abs()
        );
        self.track_manager_prompt(&agent_id, &client_message_id);
        let command = UiCommand::SendMessage {
            agent_id,
            text,
            client_message_id: client_message_id.clone(),
            active_turn_behavior,
            images: Vec::new(),
        };
        (client_message_id, command)
    }

    fn dispatch_manager_message(&mut self, ctx: &egui::Context, agent_id: String, text: String) {
        let (_, command) = self.manager_message_command(agent_id, text);
        self.send_cmd(command);
        self.report_manager_message_sent(ctx);
    }

    pub(crate) fn finish_manager_message(
        &mut self,
        ctx: &egui::Context,
        client_message_id: &str,
        error: Option<&str>,
    ) {
        self.manager.log.accepted(client_message_id, error);
        if let Some((_, prompt)) = self.manager.dictation.sending.take_if(|(id, _)| id == client_message_id)
        {
            if let Some(error) = error {
                self.manager.dictation.restore(prompt);
                self.show_toast(Toast::failed("Message not sent").detail(error));
                self.changes.everything();
            } else {
                self.report_manager_message_sent(ctx);
            }
        }
    }

    fn report_manager_message_sent(&mut self, ctx: &egui::Context) {
        let display_name = self.manager_display_name().to_owned();
        if self.toast.as_ref().is_none_or(|toast| {
            toast.open_manager.is_none() || (!toast.held && toast.until <= Instant::now())
        }) {
            self.show_toast(Toast::done(format!("Sent to {display_name}")));
        }
        crate::ui::ping::trigger_subtle(ctx, "sidebar.manager", None);
        self.changes.pane(Pane::Sidebar);
    }

    pub(crate) fn open_manager_chat(&mut self) {
        self.open_manager_internal(false);
    }

    pub(crate) fn open_manager_beside(&mut self) {
        self.open_manager_internal(true);
    }

    fn open_manager_internal(&mut self, beside: bool) {
        self.manager.error = None;
        if let Some(agent_id) = self.manager.agent_id.clone()
            && self.agents.contains_key(&agent_id)
        {
            self.show_manager_chat(agent_id, beside);
            self.changes.pane(Pane::Sidebar);
            return;
        }
        if !self.manager_available() {
            let msg = "The Manager plugin does not run";
            self.manager.error = Some(msg.to_owned());
            self.show_toast(Toast::warning(msg));
            return;
        }
        if self.manager.ensuring {
            self.manager.open_on_ready = true;
            self.manager.open_beside_on_ready |= beside;
            return;
        }
        let call = self.manager.next_call();
        self.manager.ensuring = true;
        self.manager.open_on_ready = true;
        self.manager.open_beside_on_ready = beside;
        self.manager.ensure_call = Some(call);
        self.send_cmd(UiCommand::PluginCall {
            plugin_id: self.resolve_plugin_id(PLUGIN),
            method: "manager.ensure_agent".into(),
            input: json!({}),
            call,
        });
        self.changes.pane(Pane::Sidebar);
    }

    fn show_manager_chat(&mut self, agent_id: String, beside: bool) {
        self.active_view = ActiveView::Conversation;
        if beside && self.selected_agent_id.is_some() && !self.is_manager_chat_selected() {
            if let Err(error) = self.manager_request_chat_split(&agent_id, None, SplitAxis::Horizontal, None) {
                self.show_toast(Toast::failed(error));
            }
        } else {
            self.select_agent(agent_id);
        }
    }

    /// Keeps the `paseo-manager` subscription alive, publishes UI state diffs (debounced, zero
    /// hot-path allocations when unchanged), and dispatches queued UI actions.
    pub(crate) fn sync_manager(&mut self, ctx: &egui::Context) {
        if !self.manager_available() {
            if self.manager.watched {
                self.manager.reset_watch();
                self.send_cmd(UiCommand::WatchManager(None));
            }
            return;
        }

        if !self.manager.watched {
            let watch = self.manager.next_watch();
            self.manager.watched = true;
            self.manager.retry_ui_state();
            self.send_cmd(UiCommand::WatchManager(Some(watch)));
            let call = self.manager.next_call();
            self.send_cmd(UiCommand::PluginCall {
                plugin_id: self.resolve_plugin_id(PLUGIN),
                method: "manager.status".into(),
                input: json!({}),
                call,
            });
        }

        let digest = ui_state_digest(self);
        if self.manager.last_ui_digest != Some(digest) {
            let ready = self
                .manager
                .last_ui_push
                .is_none_or(|prev| prev.elapsed() >= UI_STATE_DEBOUNCE);
            if ready {
                self.manager.last_ui_digest = Some(digest);
                self.manager.last_ui_push = Some(Instant::now());
                if let Ok(input) = serde_json::to_value(build_ui_state_snapshot(self)) {
                    self.send_cmd(UiCommand::PluginRpc {
                        plugin_id: self.resolve_plugin_id(PLUGIN),
                        method: "manager.ui_state.update".into(),
                        input,
                    });
                }
            }
        }

        self.finish_manager_microvm(ctx);
        self.finish_manager_settings();
        self.finish_manager_plugin_actions(ctx);
        self.poll_manager_resources(ctx);
        while let Some(action) = self.manager.pending_actions.pop_front() {
            let applied = self.apply_manager_action(ctx, &action);
            self.manager.log.action(action.name(), applied);
            if applied {
                ctx.request_repaint();
            }
        }
        self.finish_manager_chat_split(ctx);
    }

    pub(crate) fn handle_manager_event(&mut self, watch: u64, result: Result<Value, String>) {
        if watch != self.manager.watch || !self.manager.watched {
            return;
        }
        match result {
            Err(reason) => {
                self.manager.watched = false;
                self.manager.error = Some(reason);
            }
            Ok(event) => {
                self.manager.error = None;
                let kind = event.get("type").and_then(Value::as_str).unwrap_or("");
                if kind == "status"
                    && let Some(status_val) = event.get("status")
                    && let Ok(status) = serde_json::from_value::<ManagerStatusReply>(status_val.clone())
                {
                    self.apply_manager_status(status);
                } else if kind == "action"
                    && let Some(action_val) = event.get("action")
                    && let Ok(action) = serde_json::from_value::<ManagerUiAction>(action_val.clone())
                {
                    if self.manager.pending_actions.len() >= MAX_PENDING_ACTIONS {
                        self.manager.pending_actions.pop_front();
                    }
                    self.manager.pending_actions.push_back(action);
                }
            }
        }
    }

    pub(crate) fn handle_manager_call_answered(
        &mut self,
        ctx: &egui::Context,
        method: &str,
        call: u64,
        output: Result<Value, String>,
    ) {
        match method {
            "manager.status" => {
                if let Ok(val) = output
                    && let Ok(status) = serde_json::from_value::<ManagerStatusReply>(val)
                {
                    self.apply_manager_status(status);
                }
            }
            "manager.ensure_agent" => {
                if self.manager.ensure_call != Some(call) {
                    return;
                }
                self.manager.ensure_call = None;
                self.manager.ensuring = false;
                let open = std::mem::take(&mut self.manager.open_on_ready);
                let beside = std::mem::take(&mut self.manager.open_beside_on_ready);
                let pending_prompt = self.manager.dictation.pending_prompt.take();
                let submit_dictation = std::mem::take(&mut self.manager.dictation.waiting_for_manager);
                match output {
                    Ok(val) => match serde_json::from_value::<ManagerEnsureReply>(val) {
                        Ok(reply) if !reply.agent_id.is_empty() => {
                            self.manager.error = None;
                            self.set_manager_agent_id(Some(reply.agent_id.clone()));
                            self.manager.workspace_id = reply.workspace_id;
                            self.manager.provider = reply.provider;
                            self.manager.model = reply.model;
                            if let Some(name) = reply.name {
                                self.set_manager_name(&name, false);
                            }
                            self.changes.pane(Pane::Sidebar);
                            if let Some(prompt) = pending_prompt {
                                self.dispatch_manager_message(ctx, reply.agent_id.clone(), prompt.context.attach(&prompt.text, &[]));
                            }
                            if submit_dictation {
                                self.submit_manager_dictation(ctx);
                            }
                            if open {
                                self.show_manager_chat(reply.agent_id, beside);
                            }
                        }
                        Ok(_) => {
                            let msg = "The Manager plugin named no agent";
                            self.manager.error = Some(msg.to_owned());
                            if let Some(prompt) = pending_prompt {
                                self.manager.dictation.restore(prompt);
                            }
                            if open || self.manager.dictation.open {
                                self.show_toast(Toast::failed(msg));
                            }
                        }
                        Err(err) => {
                            let msg = format!("Could not read the answer of the Manager: {err}");
                            self.manager.error = Some(msg.clone());
                            if let Some(prompt) = pending_prompt {
                                self.manager.dictation.restore(prompt);
                            }
                            if open || self.manager.dictation.open {
                                self.show_toast(Toast::failed(msg));
                            }
                        }
                    },
                    Err(reason) => {
                        let msg = format!("Could not open the chat of the Manager: {reason}");
                        self.manager.error = Some(msg.clone());
                        if let Some(prompt) = pending_prompt {
                            self.manager.dictation.restore(prompt);
                        }
                        if open || self.manager.dictation.open {
                            self.show_toast(Toast::failed(msg));
                        }
                    }
                }
                self.changes.pane(Pane::Sidebar);
            }
            "manager.set_pinned" => {
                if let Err(reason) = output {
                    self.manager.error = Some(reason);
                }
            }
            "manager.set_name" => match output {
                Ok(val) => {
                    if let Ok(reply) = serde_json::from_value::<ManagerSetNameReply>(val) {
                        self.set_manager_name(&reply.name, false);
                    }
                }
                Err(reason) => {
                    self.manager.error = Some(reason.clone());
                    self.show_toast(Toast::failed("Could not rename the Manager").detail(reason));
                }
            },
            "manager.memory.list" => {
                if self.manager.memory.list_call == Some(call) {
                    self.manager.memory.list_call = None;
                    self.manager.memory.loading = false;
                }
                match output {
                    Ok(val) => match serde_json::from_value::<ManagerMemoryListReply>(val) {
                        Ok(reply) => {
                            if !self.manager.memory.has_pending_writes() {
                                self.manager.memory.entries = reply.entries;
                                self.manager.memory_count = reply.total_count;
                                self.manager.memory.loaded = true;
                                self.manager.memory.error = None;
                                self.manager.memory.ui_rev =
                                    self.manager.memory.ui_rev.wrapping_add(1);
                            }
                        }
                        Err(err) => {
                            self.manager.memory.error =
                                Some(format!("Could not parse saved memories: {err}"));
                        }
                    },
                    Err(reason) => {
                        self.manager.memory.error =
                            Some(format!("Could not load saved memories: {reason}"));
                    }
                }
                self.changes.pane(Pane::Explorer);
                self.changes.pane(Pane::Sidebar);
            }
            "manager.memory.remember" => {
                let pending = self.manager.memory.pending_ops.remove(&call);
                match output {
                    Ok(val) => {
                        if let Ok(reply) = serde_json::from_value::<ManagerMemoryRememberReply>(val)
                        {
                            self.manager
                                .memory
                                .entries
                                .retain(|e| e.key != reply.entry.key);
                            self.manager.memory.entries.insert(0, reply.entry);
                            self.manager.memory_count = reply.total_count;
                            self.manager.memory.loaded = true;
                            self.manager.memory.error = None;
                            self.manager.memory.ui_rev =
                                self.manager.memory.ui_rev.wrapping_add(1);
                        }
                    }
                    Err(reason) => {
                        let msg = format!("Could not save memory: {reason}");
                        if let Some(op) = pending {
                            self.manager.memory.rollback_op(op, msg.clone());
                        } else {
                            self.manager.memory.error = Some(msg.clone());
                        }
                        self.show_toast(Toast::failed(msg));
                    }
                }
                self.changes.pane(Pane::Explorer);
                self.changes.pane(Pane::Sidebar);
            }
            "manager.memory.forget" => {
                let pending = self.manager.memory.pending_ops.remove(&call);
                match output {
                    Ok(val) => {
                        if let Ok(reply) = serde_json::from_value::<ManagerMemoryForgetReply>(val) {
                            if reply.removed {
                                self.manager.memory.entries.retain(|e| e.key != reply.key);
                            }
                            self.manager.memory_count = reply.total_count;
                            self.manager.memory.error = None;
                            self.manager.memory.ui_rev =
                                self.manager.memory.ui_rev.wrapping_add(1);
                        }
                    }
                    Err(reason) => {
                        let msg = format!("Could not delete memory: {reason}");
                        if let Some(op) = pending {
                            self.manager.memory.rollback_op(op, msg.clone());
                        } else {
                            self.manager.memory.error = Some(msg.clone());
                        }
                        self.show_toast(Toast::failed(msg));
                    }
                }
                self.changes.pane(Pane::Explorer);
                self.changes.pane(Pane::Sidebar);
            }
            _ => {}
        }
    }

    fn apply_manager_status(&mut self, status: ManagerStatusReply) {
        self.set_manager_agent_id(status.agent_id);
        self.manager.workspace_id = status.workspace_id;
        self.manager.provider = status.provider;
        self.manager.model = status.model;
        let count_changed = self.manager.memory_count != status.memory_count;
        let rev_changed = self.manager.memory.last_revision != status.memory_revision;
        self.manager.memory_count = status.memory_count;
        self.manager.memory.last_revision = status.memory_revision;
        if let Some(name) = status.name {
            self.set_manager_name(&name, false);
        }
        if (rev_changed || count_changed)
            && !self.manager.memory.has_pending_writes()
            && (self.manager.memory.loaded
                || self.explorer.active_tab == ExplorerTab::Memory
                || self.is_manager_chat_selected())
        {
            self.refresh_manager_memories();
        }
        self.changes.pane(Pane::Sidebar);
        self.changes.pane(Pane::Explorer);
    }

    fn ping_manager_action(&self, ctx: &egui::Context, domain: &str, p: &Value) {
        let target = if let Some(id) = p["agentId"].as_str() {
            format!("agent.{id}")
        } else if domain == "subscriptions" {
            "settings.plugin.subscriptions".into()
        } else if let Some(id) = p["workspaceId"]
            .as_str()
            .or(self.selected_workspace_id.as_deref())
        {
            format!("workspace.{id}")
        } else {
            "sidebar.manager".into()
        };
        crate::ui::ping::trigger_subtle(ctx, target, None);
    }

    fn manager_split_origin(&self) -> (ActiveView, Option<PaneContent>, Option<u64>) {
        (
            self.active_view,
            self.current_view_content(),
            self.split_layout.as_ref().map(|layout| layout.active_pane),
        )
    }

    fn manager_request_chat_split(
        &mut self,
        agent_id: &str,
        workspace_id: Option<&str>,
        axis: SplitAxis,
        reply_id: Option<&str>,
    ) -> Result<Value, &'static str> {
        if let Some(previous) = self.manager.pending_chat_split.take()
            && let Some(id) = previous.reply_id
        {
            self.surface_reply(&id, Err("A newer chat split replaced this request."));
        }
        if self.agents.contains_key(agent_id) {
            self.manager_split_chat(agent_id, workspace_id, axis)?;
            return Ok(json!({}));
        }
        self.manager.pending_chat_split = Some(PendingChatSplit {
            agent_id: agent_id.to_owned(),
            workspace_id: workspace_id.map(str::to_owned),
            axis,
            reply_id: reply_id.map(str::to_owned),
            origin: self.manager_split_origin(),
            deadline: Instant::now() + Duration::from_secs(3),
        });
        self.send_cmd(UiCommand::FetchAgent { agent_id: agent_id.to_owned() });
        Ok(Value::Null)
    }

    fn finish_manager_chat_split(&mut self, ctx: &egui::Context) {
        let Some(pending) = &self.manager.pending_chat_split else {
            return;
        };
        let remaining = pending.deadline.saturating_duration_since(Instant::now());
        let error = if self.manager_split_origin() != pending.origin {
            Some("The active pane changed before the chat loaded.")
        } else if remaining.is_zero() {
            Some("Chat is no longer available.")
        } else if !self.agents.contains_key(&pending.agent_id) {
            ctx.request_repaint_after(remaining);
            return;
        } else {
            None
        };
        let pending = self.manager.pending_chat_split.take().unwrap();
        let result = match error {
            Some(error) => Err(error),
            None => self.manager_split_chat(&pending.agent_id, pending.workspace_id.as_deref(), pending.axis),
        };
        if let Some(id) = pending.reply_id {
            self.surface_reply(&id, result.map(|()| json!({})));
        } else if let Err(error) = result {
            self.show_toast(Toast::failed(error));
        }
    }

    fn manager_split_chat(
        &mut self,
        agent_id: &str,
        workspace_id: Option<&str>,
        axis: SplitAxis,
    ) -> Result<(), &'static str> {
        let agent = self.agents.get(agent_id).ok_or("Chat is no longer available.")?;
        if agent.snapshot.archived_at.is_some()
            || workspace_id.is_some_and(|id| agent.snapshot.workspace_id.as_deref() != Some(id))
        {
            return Err("Chat is unavailable in the requested workspace.");
        }
        let content = PaneContent::agent(agent_id);
        if !self.is_split_visible()
            && self.current_view_content().is_some_and(|current| current.same_target(&content))
        {
            return Err("Chat is already open in the active pane.");
        }
        self.open_content_in_split(content, axis);
        Ok(())
    }

    pub(crate) fn apply_manager_action(
        &mut self,
        ctx: &egui::Context,
        action: &ManagerUiAction,
    ) -> bool {
        let payload = &action.payload;
        if action.kind == "surface" {
            return self.apply_surface(ctx, action);
        }
        if payload["dryRun"] == true {
            return false;
        }
        let operation = payload["action"]
            .as_str()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        let guarded = match action.kind.as_str() {
            "detach_subagents" | "archive_agents" | "cancel_agents" => payload["alreadyExecuted"] != true,
            "port_forward" | "close_tab" | "set_plugin_enabled" => true,
            "cua_action" => operation != "open",
            "schedule_action" => matches!(operation.as_str(), "run" | "run_once" | "delete"),
            "inbox_action" => matches!(
                operation.as_str(),
                "archive_finished" | "respond_permission" | "answer_question"
            ),
            "hive_action" => matches!(
                operation.as_str(),
                "start_run" | "launch_run" | "stop_run" | "stop_task" | "cancel_run"
                    | "retry_run" | "retry_task" | "approve_run" | "approve_task" | "reject_run" | "reject_task"
                    | "delete_run" | "delete_task" | "clear_completed"
            ),
            _ => false,
        };
        if guarded && payload["confirm"] != true {
            self.show_toast(Toast::warning("The Manager did not confirm an action, so nothing changed"));
            return false;
        }
        match action.kind.as_str() {
            "open_settings" => {
                let target = payload.get("target").and_then(Value::as_str);
                let label = payload
                    .get("label")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
                let mut opened_by_target = false;
                if let Some(target_id) = target {
                    let prev_level = self.config.settings_level;
                    opened_by_target = crate::ui::settings::open_section_for_target(
                        target_id,
                        &mut self.config.settings_level,
                    );
                    if self.config.settings_level != prev_level {
                        self.config.save();
                    }
                    crate::ui::ping::trigger(ctx, target_id, label);
                }
                if !opened_by_target
                    && let Some(section) = payload.get("section").and_then(Value::as_str)
                {
                    let prev_level = self.config.settings_level;
                    crate::ui::settings::open_section_by_name(
                        section,
                        &mut self.config.settings_level,
                    );
                    if self.config.settings_level != prev_level {
                        self.config.save();
                    }
                }
                self.open_view(ActiveView::Settings);
                true
            }
            "ping_target" => {
                let Some(target) = payload.get("target").and_then(Value::as_str) else {
                    return false;
                };
                let label = payload
                    .get("label")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
                if target.starts_with("settings.") {
                    let prev_level = self.config.settings_level;
                    if crate::ui::settings::open_section_for_target(
                        target,
                        &mut self.config.settings_level,
                    ) {
                        if self.config.settings_level != prev_level {
                            self.config.save();
                        }
                        self.open_view(ActiveView::Settings);
                    }
                }
                crate::ui::ping::trigger(ctx, target, label);
                true
            }
            "open_command_center" => {
                let scope = match payload
                    .get("scope")
                    .and_then(Value::as_str)
                    .unwrap_or("all")
                    .to_ascii_lowercase()
                    .as_str()
                {
                    "workspaces" => CommandScope::Workspaces,
                    "conversations" | "chats" => CommandScope::Conversations,
                    _ => CommandScope::All,
                };
                self.command_center.open_with_scope(scope);
                if let Some(query) = payload.get("query").and_then(Value::as_str) {
                    self.command_center.query = query.trim().to_owned();
                }
                true
            }
            "open_view" => {
                let Some(view_name) = payload.get("view").and_then(Value::as_str) else {
                    return false;
                };
                let lower = view_name.trim().to_ascii_lowercase();
                match lower.as_str() {
                    "storage" | "disk" | "disk_space" => {
                        self.process_page.set_view(ProcessView::Folders);
                        self.open_view(ActiveView::Processes);
                        return true;
                    }
                    "cua" | "computer_use" | "computer-use" => {
                        self.focus_mode = false;
                        self.show_right_explorer = true;
                        self.explorer.active_tab = ExplorerTab::Cua;
                        self.changes.pane(Pane::Explorer);
                        return true;
                    }
                    "board" | "workspace_board" | "workspace-board" => {
                        self.focus_mode = false;
                        self.show_right_explorer = true;
                        self.explorer.active_tab = ExplorerTab::Board;
                        self.changes.pane(Pane::Explorer);
                        return true;
                    }
                    "sortie" => {
                        self.focus_mode = false;
                        self.show_right_explorer = true;
                        self.explorer.active_tab = ExplorerTab::Sortie;
                        self.changes.pane(Pane::Explorer);
                        return true;
                    }
                    "memory" | "memories" => {
                        self.focus_mode = false;
                        self.show_right_explorer = true;
                        self.explorer.active_tab = ExplorerTab::Memory;
                        self.ensure_manager_memories_loaded();
                        self.changes.pane(Pane::Explorer);
                        return true;
                    }
                    "browser" => {
                        self.open_browser_view();
                        return true;
                    }
                    "terminal" => {
                        self.open_terminal_tabs();
                        return true;
                    }
                    _ => {}
                }
                let Some(view) = parse_active_view(view_name) else {
                    return false;
                };
                self.open_view(view);
                true
            }
            "select_workspace" => {
                let Some(ws_id) = self.resolve_workspace_id_from_payload(payload) else {
                    return false;
                };
                self.select_workspace(ws_id.clone());
                if payload.get("ping").and_then(Value::as_bool) == Some(true) {
                    crate::ui::ping::trigger_subtle(ctx, format!("workspace.{ws_id}"), None);
                }
                true
            }
            "select_agent" => {
                let Some(agent_id) = payload.get("agentId").and_then(Value::as_str) else {
                    return false;
                };
                if !self.agents.contains_key(agent_id) {
                    return false;
                }
                self.active_view = ActiveView::Conversation;
                self.select_agent(agent_id.to_owned());
                if payload.get("ping").and_then(Value::as_bool) == Some(true) {
                    let label = payload
                        .get("label")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned);
                    crate::ui::ping::trigger(ctx, format!("agent.{agent_id}"), label);
                }
                true
            }
            "open_explorer_tab" => {
                let Some(tab_name) = payload.get("tab").and_then(Value::as_str) else {
                    return false;
                };
                let Some(tab) = parse_explorer_tab(tab_name) else {
                    return false;
                };
                self.focus_mode = false;
                self.show_right_explorer = true;
                self.explorer.active_tab = tab;
                if tab == ExplorerTab::Memory {
                    self.ensure_manager_memories_loaded();
                }
                self.changes.pane(Pane::Explorer);
                true
            }
            "set_theme" => {
                let Some(theme_name) = payload.get("theme").and_then(Value::as_str) else {
                    return false;
                };
                if let Some(kind) = self.built_in_theme(theme_name) {
                    self.set_theme(ctx, kind);
                    crate::ui::ping::trigger_subtle(ctx, "settings.theme", None);
                    true
                } else {
                    let trimmed = theme_name.trim();
                    let matches_plugin_theme = !trimmed.is_empty()
                        && self.aot_plugins.loaded_outputs().any(|(_, out)| {
                            out.themes.iter().any(|t| {
                                t.id.eq_ignore_ascii_case(trimmed)
                                    || t.name.eq_ignore_ascii_case(trimmed)
                            })
                        });
                    if matches_plugin_theme {
                        let resolved_id = self
                            .aot_plugins
                            .loaded_outputs()
                            .flat_map(|(_, out)| out.themes.iter())
                            .find(|t| {
                                t.id.eq_ignore_ascii_case(trimmed)
                                    || t.name.eq_ignore_ascii_case(trimmed)
                            })
                            .map(|t| t.id.clone())
                            .unwrap_or_else(|| trimmed.to_owned());
                        self.set_plugin_theme(ctx, resolved_id);
                        crate::ui::ping::trigger_subtle(ctx, "settings.theme", None);
                        true
                    } else {
                        false
                    }
                }
            }
            "pin_workspace" => {
                let Some(ws_id) = self.resolve_workspace_id_from_payload(payload) else {
                    return false;
                };
                let already_executed = payload
                    .get("alreadyExecuted")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if !already_executed {
                    let currently_pinned = self.workspace_is_pinned(&ws_id);
                    let desired = payload
                        .get("pinned")
                        .and_then(Value::as_bool)
                        .unwrap_or(!currently_pinned);
                    if desired != currently_pinned {
                        self.toggle_workspace_pin(ws_id.clone());
                        self.sidebar_tree.mark_dirty();
                        self.changes.pane(Pane::Sidebar);
                    }
                }
                crate::ui::ping::trigger_subtle(ctx, format!("workspace.{ws_id}"), None);
                true
            }
            "rename_workspace" => {
                let Some(ws_id) = self.resolve_workspace_id_from_payload(payload) else {
                    return false;
                };
                let Some(name) = payload
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    return false;
                };
                self.rename(RenameTarget::Workspace(ws_id.clone()), name.to_owned());
                crate::ui::ping::trigger_subtle(ctx, format!("workspace.{ws_id}"), None);
                true
            }
            "archive_workspace" => {
                if payload.get("confirm").and_then(Value::as_bool) != Some(true) {
                    self.show_toast(Toast::warning("Workspace not archived").detail(UNCONFIRMED));
                    return false;
                }
                let Some(ws_id) = self.resolve_workspace_id_from_payload(payload) else {
                    return false;
                };
                let hosts_manager = self.manager.workspace_id.as_deref() == Some(ws_id.as_str())
                    || self.agents.iter().any(|(id, entry)| {
                        entry.snapshot.workspace_id.as_deref() == Some(ws_id.as_str())
                            && self.is_manager_agent_id(id)
                    });
                if hosts_manager {
                    self.show_toast(Toast::warning("Workspace not archived").detail("The Manager works in it"));
                    return false;
                }
                let force = payload
                    .get("force")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                self.archive_workspace(ws_id, force);
                true
            }
            "open_new_workspace" => {
                if let Some(ws_id) = payload
                    .get("workspaceId")
                    .and_then(Value::as_str)
                    .filter(|id| self.workspaces.contains_key(*id))
                {
                    self.open_new_agent_in_workspace(Some(ws_id.to_owned()));
                    return true;
                }
                let project_id = payload
                    .get("projectId")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned);
                let directory = payload
                    .get("directory")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned);
                if let Some(dir) = directory {
                    if project_id.is_some() {
                        self.open_new_workspace_for_project(project_id, dir);
                    } else {
                        self.open_new_workspace_in_dir(dir);
                    }
                } else {
                    self.open_new_agent_in_workspace(None);
                }
                true
            }
            "rename_agent" => {
                let Some(agent_id) = payload.get("agentId").and_then(Value::as_str) else {
                    return false;
                };
                let Some(title) = payload
                    .get("title")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    return false;
                };
                if !self.agents.contains_key(agent_id) {
                    return false;
                }
                if self.is_manager_agent_id(agent_id) {
                    self.set_manager_name(title, false);
                    crate::ui::ping::trigger_subtle(ctx, "sidebar.manager", None);
                    return true;
                }
                self.rename(RenameTarget::Agent(agent_id.to_owned()), title.to_owned());
                crate::ui::ping::trigger_subtle(ctx, format!("agent.{agent_id}"), None);
                true
            }
            "detach_subagents" => {
                let already_executed = payload
                    .get("alreadyExecuted")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let ws_id = payload
                    .get("workspaceId")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty());
                let ids: Vec<String> = payload
                    .get("agentIds")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToOwned::to_owned)
                            .collect()
                    })
                    .unwrap_or_default();

                if already_executed {
                    if let Some(summary) = payload
                        .get("summary")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        self.show_toast(Toast::done(summary));
                    }
                    if let Some(ws) = ws_id {
                        crate::ui::ping::trigger_subtle(ctx, format!("workspace.{ws}"), None);
                    } else if let Some(first) = ids.first() {
                        crate::ui::ping::trigger_subtle(ctx, format!("agent.{first}"), None);
                    }
                    return true;
                }

                if !self.features().agent_detach {
                    self.show_toast(Toast::warning("This daemon cannot detach subagents"));
                    return false;
                }

                let mut dispatched = 0usize;
                for id in &ids {
                    if self.is_manager_agent_id(id) {
                        continue;
                    }
                    if self.can_detach_subagent(id) {
                        self.detach_subagent(id.clone());
                        dispatched += 1;
                    }
                }
                if dispatched > 0 {
                    let noun = if dispatched == 1 { "subagent" } else { "subagents" };
                    self.show_toast(Toast::working(format!("Detaching {dispatched} {noun}")));
                    if let Some(ws) = ws_id {
                        crate::ui::ping::trigger_subtle(ctx, format!("workspace.{ws}"), None);
                    } else if let Some(first) = ids.first() {
                        crate::ui::ping::trigger_subtle(ctx, format!("agent.{first}"), None);
                    }
                    true
                } else {
                    false
                }
            }
            "archive_agents" => {
                let already_executed = payload
                    .get("alreadyExecuted")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let ws_id = payload
                    .get("workspaceId")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty());
                let ids: Vec<String> = payload
                    .get("agentIds")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToOwned::to_owned)
                            .collect()
                    })
                    .unwrap_or_default();

                if already_executed {
                    if let Some(summary) = payload
                        .get("summary")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        self.show_toast(Toast::done(summary));
                    }
                    if let Some(ws) = ws_id {
                        crate::ui::ping::trigger_subtle(ctx, format!("workspace.{ws}"), None);
                    } else if let Some(first) = ids.first() {
                        crate::ui::ping::trigger_subtle(ctx, format!("agent.{first}"), None);
                    }
                    return true;
                }

                let include_running = payload
                    .get("includeRunning")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let mut archived = 0usize;
                for id in &ids {
                    if self.is_manager_agent_id(id) || !self.agents.contains_key(id) {
                        continue;
                    }
                    if !include_running && self.agent_is_actively_working(id) {
                        continue;
                    }
                    self.archive_agent(id.clone());
                    archived += 1;
                }
                if archived > 0 {
                    if let Some(ws) = ws_id {
                        crate::ui::ping::trigger_subtle(ctx, format!("workspace.{ws}"), None);
                    } else if let Some(first) = ids.first() {
                        crate::ui::ping::trigger_subtle(ctx, format!("agent.{first}"), None);
                    }
                    true
                } else {
                    false
                }
            }
            "cancel_agents" => {
                let already_executed = payload
                    .get("alreadyExecuted")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let ws_id = payload
                    .get("workspaceId")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty());
                let ids: Vec<String> = payload
                    .get("agentIds")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToOwned::to_owned)
                            .collect()
                    })
                    .unwrap_or_default();

                if already_executed {
                    if let Some(summary) = payload
                        .get("summary")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        self.show_toast(Toast::done(summary));
                    }
                    if let Some(ws) = ws_id {
                        crate::ui::ping::trigger_subtle(ctx, format!("workspace.{ws}"), None);
                    } else if let Some(first) = ids.first() {
                        crate::ui::ping::trigger_subtle(ctx, format!("agent.{first}"), None);
                    }
                    return true;
                }

                let mut cancelled = 0usize;
                for id in &ids {
                    if self.is_manager_agent_id(id) || !self.agents.contains_key(id) {
                        continue;
                    }
                    self.stop_agent(id.clone());
                    cancelled += 1;
                }
                if cancelled > 0 {
                    let noun = if cancelled == 1 { "agent" } else { "agents" };
                    self.show_toast(Toast::working(format!("Stopping {cancelled} {noun}")));
                    if let Some(ws) = ws_id {
                        crate::ui::ping::trigger_subtle(ctx, format!("workspace.{ws}"), None);
                    } else if let Some(first) = ids.first() {
                        crate::ui::ping::trigger_subtle(ctx, format!("agent.{first}"), None);
                    }
                    true
                } else {
                    false
                }
            }
            "set_sidebar_section" => {
                let Some(raw) = payload.get("section").and_then(Value::as_str) else {
                    return false;
                };
                let section = raw.trim().to_ascii_lowercase();
                let desired_expanded = payload
                    .get("expanded")
                    .and_then(Value::as_bool)
                    .or_else(|| payload.get("collapsed").and_then(Value::as_bool).map(|c| !c));
                let target_id = match section.as_str() {
                    "tools" => {
                        self.tools_open = desired_expanded.unwrap_or(!self.tools_open);
                        "sidebar.fold.tools".to_owned()
                    }
                    "inbox" | "finished" => {
                        self.inbox_open = desired_expanded.unwrap_or(!self.inbox_open);
                        "sidebar.fold.inbox".to_owned()
                    }
                    "working" => {
                        self.working_open = desired_expanded.unwrap_or(!self.working_open);
                        "sidebar.fold.working".to_owned()
                    }
                    name => {
                        use crate::config::ToolCategory;
                        let category = match name {
                            "work" | "tasks" | "tasks_and_runs" | "tasks & runs" => ToolCategory::Work,
                            "setup" | "skills" | "skills_and_shortcuts" => ToolCategory::Skills,
                            "monitor" | "monitoring" | "views" => ToolCategory::Views,
                            "system" => ToolCategory::System,
                            "maintenance" | "agent_controls" | "agent controls" | "safety" => ToolCategory::Safety,
                            _ => {
                                let Some(category) = ToolCategory::ALL.into_iter().find(|c| c.title().eq_ignore_ascii_case(name)) else {
                                    return false;
                                };
                                category
                            }
                        };
                        let key = category.fold_key();
                        let was_closed = crate::session::recall::<bool>(key).unwrap_or(false);
                        let closed = desired_expanded.map_or(!was_closed, |exp| !exp);
                        crate::session::remember_flag(key, closed);
                        format!("sidebar.section.{key}")
                    }
                };
                self.changes.pane(Pane::Sidebar);
                crate::ui::ping::trigger_subtle(ctx, target_id, None);
                true
            }
            "toggle_zen_mode" => {
                let next = payload
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(!self.config.zen_mode);
                self.config.zen_mode = next;
                self.config.save();
                self.changes.everything();
                crate::ui::ping::trigger_subtle(ctx, "settings.zen_mode", None);
                true
            }
            "toggle_yolo_mode" => {
                let next = payload
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(!self.yolo_mode);
                if next {
                    let minutes = payload
                        .get("minutes")
                        .and_then(Value::as_u64)
                        .and_then(|m| u32::try_from(m).ok());
                    self.enable_yolo_mode_for(minutes);
                } else {
                    self.disable_yolo_mode();
                }
                true
            }
            "toggle_vibe_mode" => {
                let next = payload
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(!self.vibe.active);
                if next != self.vibe.active {
                    self.toggle_vibe_mode(ctx);
                }
                true
            }
            "set_titlebar_style" => {
                let Some(style_str) = payload.get("style").and_then(Value::as_str) else {
                    return false;
                };
                let Some(style) = TitlebarStyle::from_name(style_str) else {
                    return false;
                };
                self.config.titlebar_style = style;
                self.commit_manager_config_change(ctx);
                crate::ui::ping::trigger_subtle(ctx, "settings.window_titlebar", None);
                true
            }
            "set_terminal_font_size" => {
                let Some(size) = payload.get("size").and_then(Value::as_f64) else {
                    return false;
                };
                self.config.terminal_font_size = size as f32;
                self.commit_manager_config_change(ctx);
                crate::ui::ping::trigger_subtle(ctx, "settings.terminal_font_size", None);
                true
            }
            "set_terminal_font" => {
                let Some(font) = payload.get("font").and_then(Value::as_str) else {
                    return false;
                };
                let trimmed = font.trim();
                if trimmed.is_empty() {
                    return false;
                }
                self.config.mono_font = trimmed.to_owned();
                self.commit_manager_config_change(ctx);
                crate::ui::ping::trigger_subtle(ctx, "settings.mono_font", None);
                true
            }
            "set_setting" => {
                let mut changed_any = false;
                let mut last_ping: Option<&'static str> = None;
                if let Some(settings) = payload.get("settings").and_then(Value::as_object) {
                    for (k, v) in settings {
                        if let Some(ping) = self.apply_manager_setting(ctx, k, v) {
                            changed_any = true;
                            if !ping.is_empty() {
                                last_ping = Some(ping);
                            }
                        }
                    }
                } else if let Some(key) = payload.get("key").and_then(Value::as_str)
                    && let Some(val) = payload.get("value")
                    && let Some(ping) = self.apply_manager_setting(ctx, key, val)
                {
                    changed_any = true;
                    if !ping.is_empty() {
                        last_ping = Some(ping);
                    }
                }
                if changed_any {
                    self.commit_manager_config_change(ctx);
                    if let Some(target) = last_ping {
                        crate::ui::ping::trigger_subtle(ctx, target, None);
                    }
                }
                changed_any
            }
            "toggle_focus_mode" => {
                let next = payload
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(!self.focus_mode);
                self.focus_mode = next;
                self.changes.pane(Pane::Sidebar);
                self.changes.pane(Pane::Explorer);
                true
            }
            "toggle_sidebar" => {
                let next = payload
                    .get("visible")
                    .and_then(Value::as_bool)
                    .unwrap_or(!self.show_left_sidebar);
                self.show_left_sidebar = next;
                self.changes.pane(Pane::Sidebar);
                true
            }
            "toggle_explorer" => {
                let next = payload
                    .get("visible")
                    .and_then(Value::as_bool)
                    .unwrap_or(!self.show_right_explorer);
                self.show_right_explorer = next;
                self.changes.pane(Pane::Explorer);
                true
            }
            "toggle_tabs_position" => {
                let next = payload
                    .get("onLeft")
                    .and_then(Value::as_bool)
                    .unwrap_or(!self.config.tabs_on_left);
                self.config.tabs_on_left = next;
                self.commit_manager_config_change(ctx);
                crate::ui::ping::trigger_subtle(ctx, "settings.sidebar", None);
                true
            }
            "toggle_quick_terminal" => {
                let desired = payload.get("open").and_then(Value::as_bool);
                let is_open = self.quick_terminal.open_id().is_some();
                if desired.is_none_or(|want| want != is_open) {
                    crate::ui::quick_terminal::toggle(ctx, self);
                    self.changes.everything();
                }
                true
            }
            "open_terminal_tab" => {
                if let Some(ws_id) = self.resolve_workspace_id_from_payload(payload) {
                    self.select_workspace(ws_id);
                }
                let create_new = payload
                    .get("createNew")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if create_new {
                    self.create_terminal_tab();
                } else {
                    self.open_terminal_tabs();
                }
                true
            }
            "open_browser_url" => {
                let raw_url = payload
                    .get("url")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let external = payload
                    .get("external")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                match raw_url {
                    Some(url) if external => match crate::browser::open_external_url(url) {
                        Ok(()) => true,
                        Err(err) => {
                            self.show_toast(Toast::failed("Could not open the link").detail(err));
                            false
                        }
                    },
                    Some(url) => match crate::browser::open_link_in_built_in_browser(ctx, url) {
                        Ok(()) => {
                            self.open_browser_view();
                            true
                        }
                        Err(err) => {
                            self.show_toast(Toast::failed("Could not open the link").detail(err));
                            false
                        }
                    },
                    None => {
                        self.open_browser_view();
                        true
                    }
                }
            }
            "split_pane" => {
                let axis = match payload
                    .get("axis")
                    .and_then(Value::as_str)
                    .unwrap_or("horizontal")
                {
                    "vertical" => SplitAxis::Vertical,
                    _ => SplitAxis::Horizontal,
                };
                let kind = payload
                    .get("kind")
                    .and_then(Value::as_str)
                    .map(|s| s.trim().to_ascii_lowercase());
                match kind.as_deref() {
                    Some("terminal") => {
                        let ws_id = self.selected_workspace_id.clone();
                        self.split_active_content(axis, Some(PaneContent::terminal(None, ws_id)));
                    }
                    Some("browser") => {
                        self.split_active_content(axis, Some(PaneContent::browser(None)));
                    }
                    Some("cua") => {
                        let ws_id = self.selected_workspace_id.clone();
                        self.split_active_content(axis, Some(PaneContent::cua(ws_id)));
                    }
                    _ => {
                        if let Some(agent_id) = payload["agentId"].as_str() {
                            if let Err(error) = self.manager_request_chat_split(agent_id, None, axis, None) {
                                self.show_toast(Toast::failed(error));
                                return false;
                            }
                        } else {
                            self.split_active(axis, None);
                        }
                    }
                }
                true
            }
            "close_split" => {
                if let Some(pane_id) = payload.get("paneId").and_then(Value::as_u64) {
                    self.close_split_pane(pane_id);
                } else {
                    self.unsplit_all(self.selected_agent_id.clone());
                }
                true
            }
            "swap_split_panes" => {
                let Some(layout) = &mut self.split_layout else {
                    return false;
                };
                let pane_id = payload
                    .get("paneId")
                    .and_then(Value::as_u64)
                    .unwrap_or(layout.active_pane);
                let ids = layout.pane_ids();
                if let Some(pos) = ids.iter().position(|&id| id == pane_id)
                    && ids.len() > 1
                {
                    let next_id = ids[(pos + 1) % ids.len()];
                    layout.move_pane(pane_id, next_id, crate::tabs_layout::SplitDropZone::Center);
                }
                self.changes.everything();
                true
            }
            "focus_split_pane" => {
                if self.split_layout.is_none() {
                    return false;
                }
                if let Some(pane_id) = payload.get("paneId").and_then(Value::as_u64) {
                    self.focus_split_pane(pane_id);
                } else {
                    let delta = payload
                        .get("delta")
                        .and_then(Value::as_i64)
                        .and_then(|d| isize::try_from(d).ok())
                        .unwrap_or(1);
                    self.focus_next_split_pane(delta);
                }
                true
            }
            "equalize_splits" => {
                if self.split_layout.is_none() {
                    return false;
                }
                self.equalize_splits();
                true
            }
            "close_tab" => {
                let target = payload
                    .get("agentId")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned)
                    .or_else(|| self.selected_agent_id.clone());
                let Some(id) = target else {
                    return false;
                };
                self.close_tab(&id);
                true
            }
            "reopen_tabs" => {
                let ws_id = self
                    .resolve_workspace_id_from_payload(payload)
                    .or_else(|| self.selected_workspace_id.clone());
                let Some(ws_id) = ws_id else {
                    return false;
                };
                self.reopen_tabs(ws_id);
                true
            }
            "port_forward" => {
                let Some(action) = payload.get("action").and_then(Value::as_str) else {
                    return false;
                };
                match action.trim().to_ascii_lowercase().as_str() {
                    "forward" | "start" => {
                        let Some(remote_port) = payload
                            .get("remotePort")
                            .and_then(Value::as_u64)
                            .and_then(|p| u16::try_from(p).ok())
                            .filter(|&p| p > 0)
                        else {
                            return false;
                        };
                        let open_in_browser = payload
                            .get("openInBrowser")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        let label = payload
                            .get("label")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned);
                        self.start_forward_port(ctx, remote_port, open_in_browser, label);
                        true
                    }
                    "reverse" => {
                        let Some(local_port) = payload
                            .get("localPort")
                            .and_then(Value::as_u64)
                            .and_then(|p| u16::try_from(p).ok())
                            .filter(|&p| p > 0)
                        else {
                            return false;
                        };
                        let Some(remote_port) = payload
                            .get("remotePort")
                            .and_then(Value::as_u64)
                            .and_then(|p| u16::try_from(p).ok())
                            .filter(|&p| p > 0)
                        else {
                            return false;
                        };
                        let label = payload
                            .get("label")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned);
                        self.start_reverse_port(ctx, local_port, remote_port, label);
                        true
                    }
                    "stop" => {
                        let Some(id) = payload.get("id").and_then(Value::as_u64) else {
                            return false;
                        };
                        self.stop_port_forward(id);
                        true
                    }
                    _ => false,
                }
            }
            "cua_action" => {
                let Some(action) = payload.get("action").and_then(Value::as_str) else {
                    return false;
                };
                if let Some(ws_id) = self.resolve_workspace_id_from_payload(payload) {
                    self.select_workspace(ws_id);
                }
                match action.trim().to_ascii_lowercase().as_str() {
                    "open" => {
                        self.focus_mode = false;
                        self.show_right_explorer = true;
                        self.explorer.active_tab = ExplorerTab::Cua;
                        self.changes.pane(Pane::Explorer);
                        true
                    }
                    "start" | "stop" | "take_control" | "release_control" | "restart" => {
                        let cmd = self.cua.control(action.trim());
                        self.send_cmd(cmd);
                        self.changes.pane(Pane::Explorer);
                        true
                    }
                    _ => false,
                }
            }
            "schedule_action" => {
                let Some(action) = payload.get("action").and_then(Value::as_str) else {
                    return false;
                };
                match action.trim().to_ascii_lowercase().as_str() {
                    "open" => {
                        self.open_view(ActiveView::Schedules);
                        true
                    }
                    "refresh" => {
                        self.refresh_schedules();
                        true
                    }
                    "pause" => {
                        let Some(id) = payload.get("scheduleId").and_then(Value::as_str) else {
                            return false;
                        };
                        self.pause_schedule(id.to_owned());
                        true
                    }
                    "resume" => {
                        let Some(id) = payload.get("scheduleId").and_then(Value::as_str) else {
                            return false;
                        };
                        self.resume_schedule(id.to_owned());
                        true
                    }
                    "run_once" | "run" => {
                        let Some(id) = payload.get("scheduleId").and_then(Value::as_str) else {
                            return false;
                        };
                        self.run_schedule_once(id.to_owned());
                        true
                    }
                    "delete" => {
                        if payload.get("confirm").and_then(Value::as_bool) != Some(true) {
                            self.show_toast(Toast::warning("Schedule not deleted").detail(UNCONFIRMED));
                            return false;
                        }
                        let Some(id) = payload.get("scheduleId").and_then(Value::as_str) else {
                            return false;
                        };
                        self.delete_schedule(id.to_owned());
                        true
                    }
                    _ => false,
                }
            }
            "inbox_action" => {
                let Some(action) = payload.get("action").and_then(Value::as_str) else {
                    return false;
                };
                let already_executed = payload
                    .get("alreadyExecuted")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                match action.trim().to_ascii_lowercase().as_str() {
                    "open_inbox" | "expand_inbox" => {
                        self.show_left_sidebar = true;
                        self.inbox_open = true;
                        self.changes.pane(Pane::Sidebar);
                        crate::ui::ping::trigger_subtle(ctx, "sidebar.fold.inbox", None);
                        true
                    }
                    "collapse_inbox" => {
                        self.inbox_open = false;
                        self.changes.pane(Pane::Sidebar);
                        crate::ui::ping::trigger_subtle(ctx, "sidebar.fold.inbox", None);
                        true
                    }
                    "expand_working" => {
                        self.show_left_sidebar = true;
                        self.working_open = true;
                        self.changes.pane(Pane::Sidebar);
                        crate::ui::ping::trigger_subtle(ctx, "sidebar.fold.working", None);
                        true
                    }
                    "collapse_working" => {
                        self.working_open = false;
                        self.changes.pane(Pane::Sidebar);
                        crate::ui::ping::trigger_subtle(ctx, "sidebar.fold.working", None);
                        true
                    }
                    "next_attention" => {
                        if payload.get("expandInbox").and_then(Value::as_bool) != Some(false) {
                            self.show_left_sidebar = true;
                            self.inbox_open = true;
                        }
                        let before = self.selected_agent_id.clone();
                        crate::ui::sidebar::next_attention(self);
                        self.changes.pane(Pane::Sidebar);
                        if self.selected_agent_id != before
                            && let Some(id) = self.selected_agent_id.as_deref()
                        {
                            crate::ui::ping::trigger_subtle(ctx, format!("agent.{id}"), None);
                        } else {
                            crate::ui::ping::trigger_subtle(ctx, "sidebar.fold.inbox", None);
                        }
                        true
                    }
                    "open_item" => {
                        let Some(agent_id) = payload.get("agentId").and_then(Value::as_str) else {
                            return false;
                        };
                        if !self.agents.contains_key(agent_id) {
                            return false;
                        }
                        if payload.get("expandInbox").and_then(Value::as_bool) == Some(true) {
                            self.show_left_sidebar = true;
                            self.inbox_open = true;
                        }
                        if payload.get("openBeside").and_then(Value::as_bool) == Some(true)
                            && self.selected_agent_id.is_some()
                        {
                            self.active_view = ActiveView::Conversation;
                            self.split_active(SplitAxis::Horizontal, Some(agent_id.to_owned()));
                        } else {
                            self.active_view = ActiveView::Conversation;
                            self.select_agent(agent_id.to_owned());
                        }
                        self.changes.pane(Pane::Sidebar);
                        crate::ui::ping::trigger_subtle(ctx, format!("agent.{agent_id}"), None);
                        true
                    }
                    "mark_read" => {
                        let ids: Vec<String> = payload
                            .get("agentIds")
                            .and_then(Value::as_array)
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(Value::as_str)
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty())
                                    .map(ToOwned::to_owned)
                                    .collect()
                            })
                            .unwrap_or_default();
                        if already_executed {
                            if let Some(summary) = payload
                                .get("summary")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                            {
                                self.show_toast(Toast::done(summary));
                            }
                            let target = if ids.len() == 1 {
                                format!("agent.{}", ids[0])
                            } else {
                                "sidebar.fold.inbox".to_owned()
                            };
                            crate::ui::ping::trigger_subtle(ctx, target, None);
                            return true;
                        }
                        let mut cleared = 0usize;
                        let mut cleared_workspaces = Vec::new();
                        for id in &ids {
                            if self.is_manager_agent_id(id) || !self.agents.contains_key(id) {
                                continue;
                            }
                            if let Some(entry) = self.agents.get_mut(id) {
                                entry.snapshot.requires_attention = Some(false);
                                entry.snapshot.attention_reason = None;
                                if let Some(ws_id) = entry.snapshot.workspace_id.clone() {
                                    cleared_workspaces.push(ws_id);
                                }
                            }
                            self.send_cmd(UiCommand::ClearAttention {
                                agent_id: id.clone(),
                            });
                            cleared += 1;
                        }
                        if cleared > 0 {
                            self.rebuild_sorted_agents();
                            for ws_id in cleared_workspaces {
                                if self.workspace_status(&ws_id) != AgentStatus::Unread
                                    && let Some(ws) = self.workspaces.get_mut(&ws_id)
                                    && ws.status == "attention"
                                {
                                    ws.status = "done".to_owned();
                                }
                            }
                            self.rebuild_sorted_workspaces();
                            self.sidebar_tree.mark_dirty();
                            self.changes.pane(Pane::Sidebar);
                            let noun = if cleared == 1 { "item" } else { "items" };
                            self.show_toast(Toast::done(format!("Marked {cleared} inbox {noun} as read")));
                            let target = if cleared == 1 && ids.len() == 1 {
                                format!("agent.{}", ids[0])
                            } else {
                                "sidebar.fold.inbox".to_owned()
                            };
                            crate::ui::ping::trigger_subtle(ctx, target, None);
                            true
                        } else {
                            false
                        }
                    }
                    "archive_finished" => {
                        let ws_id = payload
                            .get("workspaceId")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty());
                        let ids: Vec<String> = payload
                            .get("agentIds")
                            .and_then(Value::as_array)
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(Value::as_str)
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty())
                                    .map(ToOwned::to_owned)
                                    .collect()
                            })
                            .unwrap_or_default();
                        if already_executed {
                            if let Some(summary) = payload
                                .get("summary")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                            {
                                self.show_toast(Toast::done(summary));
                            }
                            crate::ui::ping::trigger_subtle(ctx, "sidebar.fold.inbox", None);
                            return true;
                        }
                        let candidates: Vec<String> = if !ids.is_empty() {
                            ids
                        } else {
                            self.agents
                                .iter()
                                .filter(|(id, entry)| {
                                    !self.is_manager_agent_id(id)
                                        && self.agent_status(id) == AgentStatus::Unread
                                        && ws_id.is_none_or(|ws| {
                                            entry.snapshot.workspace_id.as_deref() == Some(ws)
                                        })
                                })
                                .map(|(id, _)| id.clone())
                                .collect()
                        };
                        let mut archived = 0usize;
                        for id in candidates {
                            if self.is_manager_agent_id(&id)
                                || !self.agents.contains_key(&id)
                                || self.agent_is_actively_working(&id)
                            {
                                continue;
                            }
                            self.archive_agent(id);
                            archived += 1;
                        }
                        if archived > 0 {
                            crate::ui::ping::trigger_subtle(ctx, "sidebar.fold.inbox", None);
                            true
                        } else {
                            false
                        }
                    }
                    "respond_permission" | "answer_question" => {
                        let agent_id = payload.get("agentId").and_then(Value::as_str);
                        if already_executed {
                            if let Some(summary) = payload
                                .get("summary")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                            {
                                self.show_toast(Toast::done(summary));
                            }
                            let target = agent_id.map_or_else(
                                || "sidebar.fold.inbox".to_owned(),
                                |id| format!("agent.{id}"),
                            );
                            crate::ui::ping::trigger_subtle(ctx, target, None);
                            return true;
                        }
                        let Some(agent_id) = agent_id else {
                            return false;
                        };
                        let Some(request_id) = payload.get("requestId").and_then(Value::as_str) else {
                            return false;
                        };
                        let Some(behavior) = payload.get("behavior").and_then(Value::as_str) else {
                            return false;
                        };
                        if !self.agents.contains_key(agent_id) {
                            return false;
                        }
                        let action_id = payload
                            .get("selectedActionId")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned);
                        let answer = if behavior == "allow" {
                            crate::protocol::PermissionAnswer::Allow {
                                action_id,
                                updated_input: payload.get("updatedInput").cloned(),
                            }
                        } else if behavior == "deny" {
                            crate::protocol::PermissionAnswer::Deny {
                                action_id,
                                message: payload
                                    .get("message")
                                    .and_then(Value::as_str)
                                    .map(ToOwned::to_owned),
                            }
                        } else {
                            return false;
                        };
                        self.respond_permission(agent_id, request_id, answer);
                        crate::ui::ping::trigger_subtle(ctx, format!("agent.{agent_id}"), None);
                        true
                    }
                    _ => false,
                }
            }
            "hive_action" => self.apply_spydr_action(ctx, payload),
            "open_feature_tour" => {
                crate::ui::setup::open_tour(self);
                true
            }
            "open_setup_wizard" => {
                crate::ui::setup::open(self);
                true
            }
            "set_plugin_enabled" => {
                let Some(plugin_id) = payload.get("pluginId").and_then(Value::as_str) else {
                    return false;
                };
                let Some(enabled) = payload.get("enabled").and_then(Value::as_bool) else {
                    return false;
                };
                if enabled {
                    self.send_cmd(UiCommand::PluginEnable {
                        plugin_id: plugin_id.to_owned(),
                    });
                } else {
                    self.send_cmd(UiCommand::PluginDisable {
                        plugin_id: plugin_id.to_owned(),
                    });
                }
                crate::ui::ping::trigger_subtle(ctx, format!("settings.plugin.{plugin_id}"), None);
                true
            }
            "set_manager_pinned" => {
                let Some(pinned) = payload.get("pinned").and_then(Value::as_bool) else {
                    return false;
                };
                self.set_manager_pinned(pinned);
                if pinned {
                    crate::ui::ping::trigger_subtle(ctx, "sidebar.manager", None);
                }
                true
            }
            "set_manager_name" => {
                let Some(name) = payload.get("name").and_then(Value::as_str) else {
                    return false;
                };
                self.set_manager_name(name, false);
                crate::ui::ping::trigger_subtle(ctx, "sidebar.manager", None);
                true
            }
            "show_toast" => {
                let Some(message) = payload.get("message").and_then(Value::as_str) else {
                    return false;
                };
                if !message.trim().is_empty() {
                    self.manager_manual_toast(message.trim());
                    return true;
                }
                false
            }
            _ => false,
        }
    }

    fn apply_spydr_action(&mut self, ctx: &egui::Context, payload: &Value) -> bool {
        let Some(raw_action) = payload.get("action").and_then(Value::as_str) else {
            return false;
        };
        let action = raw_action.trim().to_ascii_lowercase();

        if !self.config.builtin_plugin_uis.use_spydr() && action != "open_settings" {
            self.show_toast(Toast::warning("Hive is off").detail("Turn it on in Settings → Plugins"));
            return false;
        }

        let requires_lock = matches!(
            action.as_str(),
            "start_run"
                | "launch_run"
                | "pause_run"
                | "pause_task"
                | "resume_run"
                | "resume_task"
                | "stop_run"
                | "cancel_run"
                | "stop_task"
                | "retry_run"
                | "retry_task"
                | "approve_run"
                | "approve_task"
                | "reject_run"
                | "reject_task"
                | "delete_run"
                | "delete_task"
                | "clear_completed"
                | "update_settings"
                | "apply_preset"
        );
        if requires_lock && self.spydr.is_elsewhere() {
            self.show_toast(Toast::warning("Another window runs Hive for this daemon"));
            return false;
        }

        let resolve_task_id = |state: &AppState, payload: &Value| -> Option<SpydrTaskId> {
            payload
                .get("taskId")
                .or_else(|| payload.get("runId"))
                .and_then(Value::as_u64)
                .and_then(|id| SpydrTaskId::try_from(id).ok())
                .filter(|id| state.spydr.tasks().contains_key(id))
        };

        match action.as_str() {
            "open_hive" => {
                let ws_id = self.resolve_workspace_id_from_payload(payload);
                if let Some(ws) = ws_id.as_ref() {
                    self.select_workspace(ws.clone());
                }
                self.open_view(ActiveView::Spydr);
                self.spydr.view.pending_workspace.clone_from(&ws_id);
                if let Some(ws) = ws_id {
                    crate::ui::ping::trigger_subtle(ctx, format!("workspace.{ws}"), None);
                } else {
                    crate::ui::ping::trigger_subtle(ctx, "sidebar.tool.hive", None);
                }
                self.changes.everything();
                true
            }
            "open_settings" => {
                if !self.config.builtin_plugin_uis.use_spydr() {
                    self.show_toast(Toast::warning("Hive is off").detail("Turn it on in Settings → Plugins"));
                    return false;
                }
                self.open_view(ActiveView::Spydr);
                self.spydr.view.open_settings_screen();
                crate::ui::ping::trigger_subtle(ctx, "sidebar.tool.hive", None);
                self.changes.everything();
                true
            }
            "new_run" => {
                let ws_id = self.resolve_workspace_id_from_payload(payload);
                if let Some(ws) = ws_id.as_ref() {
                    self.selected_workspace_id = Some(ws.clone());
                }
                let mut draft = self.spydr.view.draft().cloned().unwrap_or_default();
                draft.workspace = ws_id;
                if let Some(title) = payload.get("title").and_then(Value::as_str) {
                    draft.title = title.trim().to_owned();
                }
                if let Some(desc) = payload
                    .get("description")
                    .or_else(|| payload.get("prompt"))
                    .and_then(Value::as_str)
                {
                    draft.description = desc.trim().to_owned();
                }
                if let Some(depth_val) = payload.get("depth")
                    && let Some(depth) = parse_spydr_depth(depth_val)
                {
                    draft.depth = Some(depth);
                }
                if let Some(force) = payload.get("forceSplit").and_then(Value::as_bool) {
                    draft.force_split = force;
                }
                self.open_view(ActiveView::Spydr);
                self.spydr.view.open_new_screen();
                self.spydr.view.set_draft(draft);
                crate::ui::ping::trigger_subtle(ctx, "sidebar.tool.hive", None);
                self.changes.everything();
                true
            }
            "start_run" | "launch_run" => {
                if !matches!(self.connection, ConnectionState::Connected(_)) {
                    self.show_toast(Toast::warning(NO_RUN).detail(NOT_CONNECTED));
                    return false;
                }
                let prompt = payload
                    .get("prompt")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                let raw_title = payload
                    .get("title")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                let title = if !raw_title.is_empty() {
                    raw_title.to_owned()
                } else if !prompt.is_empty() {
                    let first_line = prompt
                        .lines()
                        .map(str::trim)
                        .find(|l| !l.is_empty())
                        .unwrap_or(prompt);
                    single_line_summary(first_line.trim_start_matches('#').trim(), 120)
                } else {
                    self.show_toast(Toast::warning(NO_RUN).detail("It needs a title or a prompt"));
                    return false;
                };
                let description = payload
                    .get("description")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(prompt)
                    .to_owned();

                let ws_id = self.resolve_workspace_id_from_payload(payload);
                let Some(ws_id) = ws_id else {
                    self.show_toast(Toast::warning(NO_RUN).detail("It needs a workspace"));
                    return false;
                };
                let cwd = self
                    .workspaces
                    .get(&ws_id)
                    .map(|ws| ws.directory().to_owned())
                    .filter(|dir| !dir.is_empty())
                    .or_else(|| {
                        payload
                            .get("cwd")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToOwned::to_owned)
                    });
                let Some(cwd) = cwd else {
                    self.show_toast(Toast::warning(NO_RUN).detail("The workspace has no folder"));
                    return false;
                };

                let mut next_settings = self.spydr.settings().clone();
                if let Some(preset) = payload.get("preset").and_then(Value::as_str)
                    && let Err(err) = crate::ui::spydr::apply_model_preset(self, &mut next_settings, preset)
                {
                    self.show_toast(Toast::failed("Could not apply the Hive preset").detail(err));
                    return false;
                }
                if let Some(settings_obj) = payload.get("settings").and_then(Value::as_object) {
                    apply_spydr_settings_patch(&mut next_settings, settings_obj);
                }
                crate::ui::spydr::ensure_default_provider(&mut next_settings.model, &self.providers);
                next_settings.clamp();
                if !SpydrRole::ALL
                    .iter()
                    .all(|role| next_settings.model_for(*role).is_available(&self.providers))
                {
                    self.show_toast(Toast::warning(NO_RUN).detail("Choose a provider and a model that are available"));
                    return false;
                }
                if next_settings != *self.spydr.settings() {
                    self.spydr.set_settings(next_settings);
                }

                let depth = payload.get("depth").and_then(parse_spydr_depth);
                let force_split = payload
                    .get("forceSplit")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let draft = SpydrDraft {
                    title: title.clone(),
                    description,
                    workspace: Some(ws_id.clone()),
                    depth,
                    force_split,
                };
                let run_id = self.spydr.submit(&draft, SpydrPlace { workspace: ws_id.clone(), cwd });
                self.selected_workspace_id = Some(ws_id);
                self.open_view(ActiveView::Spydr);
                self.spydr.view.open_run_view(Some(run_id));
                self.show_toast(Toast::done(format!("Started the Hive run “{}”", single_line_summary(&title, 60))));
                crate::ui::ping::trigger_subtle(ctx, "sidebar.tool.hive", None);
                self.changes.everything();
                true
            }
            "focus_run" | "select_run" => {
                let Some(id) = resolve_task_id(self, payload) else {
                    return false;
                };
                let root = self.spydr.root_of(id);
                self.open_view(ActiveView::Spydr);
                self.spydr.view.open_run_view(Some(root));
                crate::ui::ping::trigger_subtle(ctx, "sidebar.tool.hive", None);
                self.changes.everything();
                true
            }
            "focus_task" | "select_task" | "inspect_task" => {
                let Some(task_id) = resolve_task_id(self, payload) else {
                    return false;
                };
                let root = self.spydr.root_of(task_id);
                self.open_view(ActiveView::Spydr);
                let tasks = self.spydr.tasks().clone();
                self.spydr.view.focus_task(task_id, root, &tasks);
                crate::ui::ping::trigger_subtle(ctx, format!("hive.task.{task_id}"), None);
                self.changes.everything();
                true
            }
            "pause_run" | "pause_task" => {
                let Some(id) = resolve_task_id(self, payload) else {
                    return false;
                };
                self.spydr.set_paused(id, true);
                self.show_toast(Toast::done(format!("Paused Hive task #{id}")));
                crate::ui::ping::trigger_subtle(ctx, "sidebar.tool.hive", None);
                self.changes.everything();
                true
            }
            "resume_run" | "resume_task" => {
                let Some(id) = resolve_task_id(self, payload) else {
                    return false;
                };
                self.spydr.set_paused(id, false);
                self.show_toast(Toast::done(format!("Resumed Hive task #{id}")));
                crate::ui::ping::trigger_subtle(ctx, "sidebar.tool.hive", None);
                self.changes.everything();
                true
            }
            "stop_run" | "cancel_run" | "stop_task" => {
                let Some(id) = resolve_task_id(self, payload) else {
                    return false;
                };
                let stopped = self.spydr.stop(id);
                let msg = if stopped > 0 {
                    let noun = if stopped == 1 { "agent" } else { "agents" };
                    format!("Stopped {stopped} Hive {noun} and paused task #{id}")
                } else {
                    format!("Paused Hive task #{id}")
                };
                self.show_toast(Toast::done(msg));
                crate::ui::ping::trigger_subtle(ctx, "sidebar.tool.hive", None);
                self.changes.everything();
                true
            }
            "retry_run" | "retry_task" => {
                let Some(id) = resolve_task_id(self, payload) else {
                    return false;
                };
                self.spydr.retry(id);
                self.show_toast(Toast::working(format!("Trying the failed tasks of Hive run #{} again", self.spydr.root_of(id))));
                crate::ui::ping::trigger_subtle(ctx, "sidebar.tool.hive", None);
                self.changes.everything();
                true
            }
            "approve_run" | "approve_task" => {
                let Some(id) = resolve_task_id(self, payload) else {
                    return false;
                };
                if self.spydr.tasks().get(&id).is_none_or(|t| t.status != SpydrStatus::AwaitingApproval) {
                    return false;
                }
                self.spydr.approve(id);
                self.show_toast(Toast::done(format!("Approved Hive run #{id}")));
                crate::ui::ping::trigger_subtle(ctx, "sidebar.tool.hive", None);
                self.changes.everything();
                true
            }
            "reject_run" | "reject_task" => {
                let Some(id) = resolve_task_id(self, payload) else {
                    return false;
                };
                if self.spydr.tasks().get(&id).is_none_or(|t| t.status != SpydrStatus::AwaitingApproval) {
                    return false;
                }
                let notes = payload
                    .get("notes")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                self.spydr.reject(id, notes);
                self.show_toast(Toast::done(format!("Sent Hive run #{id} back for rework")));
                crate::ui::ping::trigger_subtle(ctx, "sidebar.tool.hive", None);
                self.changes.everything();
                true
            }
            "delete_run" | "delete_task" => {
                if payload.get("confirm").and_then(Value::as_bool) != Some(true) {
                    self.show_toast(Toast::warning("Hive run not deleted").detail(UNCONFIRMED));
                    return false;
                }
                let Some(id) = resolve_task_id(self, payload) else {
                    return false;
                };
                self.spydr.delete(id);
                self.show_toast(Toast::done(format!("Deleted Hive task #{id}")));
                crate::ui::ping::trigger_subtle(ctx, "sidebar.tool.hive", None);
                self.changes.everything();
                true
            }
            "clear_completed" => {
                if payload.get("confirm").and_then(Value::as_bool) != Some(true) {
                    self.show_toast(Toast::warning("Finished Hive runs not deleted").detail(UNCONFIRMED));
                    return false;
                }
                let closed_roots: Vec<SpydrTaskId> = self
                    .spydr
                    .roots()
                    .filter(|id| {
                        self.spydr
                            .tasks()
                            .get(id)
                            .is_some_and(|t| t.status == SpydrStatus::Closed)
                    })
                    .collect();
                if closed_roots.is_empty() {
                    return false;
                }
                let count = closed_roots.len();
                for root_id in closed_roots {
                    self.spydr.delete(root_id);
                }
                let noun = if count == 1 { "run" } else { "runs" };
                self.show_toast(Toast::done(format!("Deleted {count} finished Hive {noun}")));
                crate::ui::ping::trigger_subtle(ctx, "sidebar.tool.hive", None);
                self.changes.everything();
                true
            }
            "open_agent" => {
                let role_filter = payload
                    .get("role")
                    .and_then(Value::as_str)
                    .and_then(parse_spydr_role);
                let agent_id = payload
                    .get("agentId")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .or_else(|| {
                        let target = resolve_task_id(self, payload)
                            .or_else(|| self.spydr.view.selected_id())
                            .or_else(|| self.spydr.view.run_id())
                            .or_else(|| self.spydr.roots().last())?;
                        let ids = if payload.get("taskId").is_some() {
                            vec![target]
                        } else {
                            self.spydr.subtree(self.spydr.root_of(target))
                        };
                        for tid in &ids {
                            if let Some(call) = self.spydr.calls(*tid).find(|c| {
                                role_filter.is_none_or(|r| c.role == r)
                                    && self.agents.contains_key(c.agent_id())
                            }) {
                                return Some(call.agent_id().to_owned());
                            }
                        }
                        for tid in &ids {
                            if let Some(chat) = self
                                .spydr
                                .tasks()
                                .get(tid)
                                .and_then(|t| t.failed_chat.as_ref())
                                .filter(|id| self.agents.contains_key(*id))
                            {
                                return Some(chat.clone());
                            }
                        }
                        None
                    });
                let Some(agent_id) = agent_id.filter(|id| self.agents.contains_key(id)) else {
                    self.show_toast(Toast::warning("Hive has no chat to open here"));
                    return false;
                };
                self.active_view = ActiveView::Conversation;
                if payload.get("openBeside").and_then(Value::as_bool) == Some(true)
                    && self.selected_agent_id.is_some()
                {
                    self.split_active(SplitAxis::Horizontal, Some(agent_id.clone()));
                } else {
                    self.select_agent(agent_id.clone());
                }
                crate::ui::ping::trigger_subtle(ctx, format!("agent.{agent_id}"), None);
                self.changes.everything();
                true
            }
            "apply_preset" => {
                let Some(preset) = payload.get("preset").and_then(Value::as_str) else {
                    return false;
                };
                let mut next_settings = self.spydr.settings().clone();
                match crate::ui::spydr::apply_model_preset(self, &mut next_settings, preset) {
                    Ok(label) => {
                        self.spydr.set_settings(next_settings);
                        self.show_toast(Toast::done(format!("Applied the Hive preset {label}")));
                        crate::ui::ping::trigger_subtle(ctx, "sidebar.tool.hive", None);
                        self.changes.everything();
                        true
                    }
                    Err(err) => {
                        self.show_toast(Toast::failed("Could not apply the Hive preset").detail(err));
                        false
                    }
                }
            }
            "update_settings" => {
                let mut next_settings = self.spydr.settings().clone();
                let mut touched = false;
                if let Some(preset) = payload.get("preset").and_then(Value::as_str) {
                    match crate::ui::spydr::apply_model_preset(self, &mut next_settings, preset) {
                        Ok(_) => touched = true,
                        Err(err) => {
                            self.show_toast(Toast::failed("Could not apply the Hive preset").detail(err));
                            return false;
                        }
                    }
                }
                if let Some(settings_obj) = payload.get("settings").and_then(Value::as_object) {
                    touched |= apply_spydr_settings_patch(&mut next_settings, settings_obj);
                } else if let Some(obj) = payload.as_object() {
                    touched |= apply_spydr_settings_patch(&mut next_settings, obj);
                }
                if !touched {
                    return false;
                }
                self.spydr.set_settings(next_settings);
                self.show_toast(Toast::done("Updated Hive settings"));
                crate::ui::ping::trigger_subtle(ctx, "sidebar.tool.hive", None);
                self.changes.everything();
                true
            }
            "set_view_mode" => {
                let mut changed = false;
                if let Some(mode) = payload.get("mode").and_then(Value::as_str) {
                    changed |= crate::ui::spydr::set_view_mode(&mut self.spydr.view, mode);
                }
                if let Some(follow) = payload.get("followAgents").and_then(Value::as_bool) {
                    self.spydr.view.set_follows(follow);
                    changed = true;
                }
                if payload.get("fitView").and_then(Value::as_bool) == Some(true) {
                    self.spydr.view.fit_all();
                    changed = true;
                }
                if let Some(show_activity) = payload.get("showActivity").and_then(Value::as_bool) {
                    crate::ui::spydr::set_activity_open(&mut self.spydr.view, show_activity);
                    changed = true;
                }
                if changed {
                    crate::ui::ping::trigger_subtle(ctx, "sidebar.tool.hive", None);
                    self.changes.everything();
                }
                changed
            }
            _ => false,
        }
    }

    fn is_manager_agent_id(&self, agent_id: &str) -> bool {
        if self.manager.agent_id.as_deref() == Some(agent_id) {
            return true;
        }
        self.agents.get(agent_id).is_some_and(|entry| {
            entry
                .snapshot
                .labels
                .as_ref()
                .and_then(|labels| labels.get("role"))
                .is_some_and(|role| role == PLUGIN)
                || entry
                    .snapshot
                    .metadata
                    .get(PLUGIN)
                    .and_then(|meta| meta.get("role"))
                    .and_then(Value::as_str)
                    == Some("manager")
        })
    }

    fn resolve_workspace_id_from_payload(&self, payload: &Value) -> Option<String> {
        payload
            .get("workspaceId")
            .and_then(Value::as_str)
            .filter(|id| self.workspaces.contains_key(*id))
            .map(ToOwned::to_owned)
            .or_else(|| {
                let query = payload
                    .get("query")
                    .or_else(|| payload.get("workspace"))
                    .and_then(Value::as_str)?
                    .trim()
                    .to_ascii_lowercase();
                if query.is_empty() {
                    return None;
                }
                let exact = self.workspaces.values().find(|ws| {
                    ws.display_name().to_ascii_lowercase() == query
                        || ws.name.to_ascii_lowercase() == query
                        || ws.branch.as_deref().is_some_and(|b| b.to_ascii_lowercase() == query)
                });
                if let Some(ws) = exact {
                    return Some(ws.id.clone());
                }
                let mut matches = self.workspaces.values().filter(|ws| {
                    ws.display_name().to_ascii_lowercase().contains(&query)
                        || ws.effective_project_name().to_ascii_lowercase().contains(&query)
                        || ws.branch.as_deref().is_some_and(|b| b.to_ascii_lowercase().contains(&query))
                });
                let first = matches.next()?;
                if matches.next().is_some() {
                    // Ambiguous match: refuse to guess silently.
                    return None;
                }
                Some(first.id.clone())
            })
    }

    fn commit_manager_config_change(&mut self, ctx: &egui::Context) {
        self.config.clamp();
        self.sync_theme(ctx);
        self.frame_stats.show_hud = self.config.show_fps_hud;
        self.rebuild_sorted_agents();
        self.rebuild_sorted_workspaces();
        self.sidebar_tree.mark_dirty();
        self.config.save();
        self.changes.everything();
    }

    fn apply_manager_setting(
        &mut self,
        ctx: &egui::Context,
        key: &str,
        value: &Value,
    ) -> Option<&'static str> {
        let norm = key.trim().to_ascii_lowercase();
        match norm.as_str() {
            "theme" => {
                let name = value.as_str()?;
                if let Some(kind) = self.built_in_theme(name) {
                    self.set_theme(ctx, kind);
                    return Some("settings.theme");
                }
                let trimmed = name.trim();
                let resolved_id = self
                    .aot_plugins
                    .loaded_outputs()
                    .flat_map(|(_, out)| out.themes.iter())
                    .find(|t| {
                        t.id.eq_ignore_ascii_case(trimmed)
                            || t.name.eq_ignore_ascii_case(trimmed)
                    })
                    .map(|t| t.id.clone())?;
                self.set_plugin_theme(ctx, resolved_id);
                Some("settings.theme")
            }
            "terminaltheme" | "terminal_theme" | "terminalstyle" | "terminal_style" => {
                let theme = parse_terminal_theme(value.as_str()?)?;
                self.config.terminal_theme = theme;
                Some("settings.terminal_style")
            }
            "titlebarstyle" | "titlebar_style" | "windowtitlebar" | "window_titlebar" => {
                let style = TitlebarStyle::from_name(value.as_str()?)?;
                self.config.titlebar_style = style;
                Some("settings.window_titlebar")
            }
            "uifontsize" | "ui_font_size" => {
                self.config.ui_font_size = value.as_f64()? as f32;
                Some("settings.ui_font_size")
            }
            "contentfontsize" | "content_font_size" => {
                self.config.content_font_size = value.as_f64()? as f32;
                Some("settings.content_font_size")
            }
            "codefontsize" | "code_font_size" => {
                self.config.code_font_size = value.as_f64()? as f32;
                Some("settings.code_font_size")
            }
            "terminalfontsize" | "terminal_font_size" => {
                self.config.terminal_font_size = value.as_f64()? as f32;
                Some("settings.terminal_font_size")
            }
            "monofont" | "mono_font" | "terminalfont" | "terminal_font" => {
                let font = value.as_str()?.trim();
                if font.is_empty() {
                    return None;
                }
                self.config.mono_font = font.to_owned();
                Some("settings.mono_font")
            }
            "contentwidth" | "content_width" => {
                self.config.content_width = parse_content_width(value.as_str()?)?;
                Some("settings.content_width")
            }
            "density" => {
                self.config.density = parse_density(value.as_str()?)?;
                Some("settings.density")
            }
            "sidebarsort" | "sidebar_sort" => {
                self.config.sidebar_sort = parse_sidebar_sort(value.as_str()?)?;
                Some("settings.sidebar")
            }
            "workspacenames" | "workspace_names" => {
                self.config.workspace_names = parse_workspace_names(value.as_str()?)?;
                Some("settings.sidebar")
            }
            "sidebartrailing" | "sidebar_trailing" => {
                self.config.sidebar_trailing = parse_sidebar_trailing(value.as_str()?)?;
                Some("settings.sidebar")
            }
            "sidebarshowagents" | "sidebar_show_agents" => {
                self.config.sidebar_show_agents = value.as_bool()?;
                Some("settings.sidebar")
            }
            "listsubagents" | "list_subagents" => {
                self.config.list_subagents = value.as_bool()?;
                Some("settings.sidebar")
            }
            "bundleworkspaces" | "bundle_workspaces" => {
                self.config.bundle_workspaces = value.as_bool()?;
                Some("settings.sidebar")
            }
            "nestedworkspaces" | "nested_workspaces" => {
                self.config.nested_workspaces = value.as_bool()?;
                Some("settings.sidebar")
            }
            "tabsonleft" | "tabs_on_left" => {
                self.config.tabs_on_left = value.as_bool()?;
                Some("settings.sidebar")
            }
            "showoverview" | "show_overview" => {
                self.config.show_overview = value.as_bool()?;
                Some("settings.chat")
            }
            "showfpshud" | "show_fps_hud" => {
                self.config.show_fps_hud = value.as_bool()?;
                Some("settings.fps_hud")
            }
            "animateinterface" | "animate_interface" | "motion" => {
                self.config.animate_interface = value.as_bool()?;
                Some("settings.motion")
            }
            "animatehome" | "animate_home" => {
                self.config.animate_home = value.as_bool()?;
                Some("settings.motion")
            }
            "zenmode" | "zen_mode" => {
                self.config.zen_mode = value.as_bool()?;
                Some("settings.zen_mode")
            }
            "vsync" => {
                self.config.vsync = value.as_bool()?;
                Some("settings.vsync")
            }
            "adaptivesync" | "adaptive_sync" => {
                self.config.adaptive_sync = value.as_bool()?;
                Some("settings.adaptive_sync")
            }
            "maxfps" | "max_fps" => {
                if value.is_null() {
                    self.config.max_fps = None;
                } else {
                    let fps = value.as_u64().and_then(|v| u32::try_from(v).ok())?;
                    self.config.max_fps = if fps == 0 {
                        None
                    } else {
                        Some(clamp_max_fps(fps))
                    };
                }
                Some("settings.max_fps")
            }
            "settingslevel" | "settings_level" => {
                self.config.settings_level = parse_settings_level(value.as_str()?)?;
                Some("")
            }
            "sendshortcut" | "send_shortcut" => {
                self.config.send_shortcut = parse_send_shortcut(value.as_str()?)?;
                Some("settings.send_shortcut")
            }
            "sendbehavior" | "send_behavior" => {
                self.config.send_behavior = parse_send_behavior(value.as_str()?)?;
                Some("settings.chat")
            }
            "linkopentarget" | "link_open_target" => {
                self.config.link_open_target = parse_link_open_target(value.as_str()?)?;
                Some("settings.chat")
            }
            "desktopalerts" | "desktop_alerts" => {
                self.config.desktop_alerts = value.as_bool()?;
                Some("settings.notifications")
            }
            "hidewhitespace" | "hide_whitespace" => {
                self.config.hide_whitespace = value.as_bool()?;
                Some("settings.git")
            }
            "autoexpandreasoning" | "auto_expand_reasoning" => {
                self.config.auto_expand_reasoning = value.as_bool()?;
                Some("settings.chat")
            }
            "managerpinned" | "manager_pinned" => {
                self.set_manager_pinned(value.as_bool()?);
                Some("settings.manager_pinned")
            }
            "managername" | "manager_name" => {
                self.set_manager_name(value.as_str()?, false);
                Some("settings.manager_name")
            }
            _ => None,
        }
    }
}

fn apply_spydr_settings_patch(
    settings: &mut SpydrSettings,
    obj: &serde_json::Map<String, Value>,
) -> bool {
    let mut changed = false;
    if let Some(v) = obj.get("minSubtasks").and_then(Value::as_u64) {
        settings.min_subtasks = v as usize;
        changed = true;
    }
    if let Some(v) = obj.get("maxSubtasks").and_then(Value::as_u64) {
        settings.max_subtasks = v as usize;
        changed = true;
    }
    if let Some(val) = obj.get("maxDepth") {
        if val.is_null() || val.as_str().is_some_and(|s| s.eq_ignore_ascii_case("unlimited")) {
            settings.max_depth = None;
            changed = true;
        } else if let Some(v) = val.as_u64().and_then(|n| u32::try_from(n).ok()) {
            settings.max_depth = Some(v.min(20));
            changed = true;
        }
    }
    if let Some(v) = obj.get("workers").and_then(Value::as_u64) {
        settings.workers = v as usize;
        changed = true;
    }
    if let Some(merge) = obj.get("merge").and_then(Value::as_str).and_then(parse_spydr_merge) {
        settings.merge = merge;
        changed = true;
    }
    if let Some(v) = obj.get("reviewRetries").and_then(Value::as_u64) {
        settings.review_retries = v as u32;
        changed = true;
    }
    if let Some(v) = obj.get("approveRoot").and_then(Value::as_bool) {
        settings.approve_root = v;
        changed = true;
    }
    if let Some(v) = obj.get("concurrency").and_then(Value::as_u64) {
        settings.concurrency = v as usize;
        changed = true;
    }
    if let Some(v) = obj.get("timeoutMinutes").and_then(Value::as_u64) {
        settings.timeout_minutes = v as u32;
        changed = true;
    }
    if let Some(v) = obj.get("agentRetries").and_then(Value::as_u64) {
        settings.agent_retries = v as u32;
        changed = true;
    }
    if let Some(val) = obj.get("maxTasks") {
        if val.is_null() {
            settings.max_tasks = None;
            changed = true;
        } else if let Some(v) = val.as_u64() {
            settings.max_tasks = Some(v as usize);
            changed = true;
        }
    }
    if let Some(v) = obj.get("keepChats").and_then(Value::as_bool) {
        settings.keep_chats = v;
        changed = true;
    }
    if let Some(provider) = obj
        .get("provider")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if settings.model.provider != provider {
            settings.model.provider = provider.to_owned();
            settings.model.model = None;
            settings.model.thinking_option_id = None;
        }
        changed = true;
    }
    if let Some(model_val) = obj.get("model") {
        if model_val.is_null() {
            if settings.model.model.is_some() {
                settings.model.model = None;
                settings.model.thinking_option_id = None;
            }
            changed = true;
        } else if let Some(model) = model_val.as_str().map(str::trim) {
            let next = (!model.is_empty()).then(|| model.to_owned());
            if settings.model.model != next {
                settings.model.model = next;
                settings.model.thinking_option_id = None;
            }
            changed = true;
        }
    }
    if let Some(role_models) = obj.get("roleModels").and_then(Value::as_object) {
        for (role_name, role_val) in role_models {
            if let Some(role) = parse_spydr_role(role_name) {
                if role_val.is_null() {
                    settings.role_models[role as usize] = None;
                    changed = true;
                } else if let Some(choice) = parse_spydr_model_choice(role_val) {
                    settings.role_models[role as usize] = Some(choice);
                    changed = true;
                }
            }
        }
    }
    if changed {
        settings.clamp();
    }
    changed
}

#[cfg(test)]
mod tests {
    mod organization;
    use super::*;
    use crate::client::DaemonClientHandle;
    use crate::plugins::PluginListItem;
    use crate::protocol::AgentSnapshot;

    pub(super) fn connected_state_with_manager() -> (AppState, tokio::sync::mpsc::UnboundedReceiver<UiCommand>) {
        let mut state = AppState::new(
            crate::config::DEFAULT_DAEMON_URL.into(),
            None,
            ThemeKind::PaseoDark,
            fastframe_text::detect(),
            None,
            Default::default(),
        );
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let (_ev_tx, ev_rx) = crossbeam_channel::unbounded();
        state.client = Some(DaemonClientHandle {
            cmd_tx: tx,
            event_rx: ev_rx,
        });
        state.connection = ConnectionState::Connected(Default::default());
        state.plugins.push(PluginListItem {
            id: PLUGIN.into(),
            name: Some("Paseo Manager".into()),
            enabled: true,
            status: "running".into(),
            ..Default::default()
        });
        (state, rx)
    }

    #[test]
    fn manager_live_context_omits_connection_credentials() {
        let (mut state, _) = connected_state_with_manager();
        state.daemon_url = "wss://user:secret@localhost/?token=secret".into();
        state.config.zen_mode = true;
        state.plugins[0].path = "secret".into();
        let ui = live_manager_context(&state, Some(true), true);
        assert!(!ui.to_string().contains("secret"));
        assert_eq!(ui["zenMode"], true);
        assert_eq!(ui["daemon"]["hexuManaged"], true);
        assert_eq!(ui["installedPlugins"][0]["id"], PLUGIN);
        assert_eq!(ui["hive"]["timelineOpen"], false);
    }

    #[test]
    fn manager_dictation_hold_sends_after_transcribing_when_attachments_are_removed() {
        let (mut state, mut rx) = connected_state_with_manager();
        let ctx = egui::Context::default();
        state.manager.agent_id = Some("manager".into());
        state.open_manager_dictation(&ctx);
        let attachments = state.manager.dictation.context.items().map(|(kind, _, _)| kind)
            .collect::<Vec<_>>();
        for attachment in attachments {
            state.manager.dictation.context.remove(attachment);
        }

        let id = state.dictation.stream_id().unwrap().to_owned();
        let _ = state.dictation.on_ack(&id, -1);
        let frame = crate::dictation::analyze_pcm16_frame(&[0; 1280]);
        let actions = state.dictation.ingest_frame(frame, true);
        state.apply_dictation_actions(&ctx, actions);
        state.release_manager_dictation_hold(&ctx, true);
        assert!(state.dictation.is_transcribing());
        assert!(state.manager.dictation.auto_send_on_final);

        let transcript = state.dictation.on_final(&id, "Place this workspace first".into()).unwrap();
        state.apply_dictation_actions(&ctx, vec![transcript]);
        assert!(!state.manager.dictation.open);
        let id = std::iter::from_fn(|| rx.try_recv().ok()).find_map(|command| match command {
            UiCommand::SendMessage { agent_id, text, client_message_id, .. }
                if agent_id == "manager" && text == "Place this workspace first" => Some(client_message_id),
            _ => None,
        }).expect("dictation should send");
        let input = egui::RawInput { focused: true, ..Default::default() };
        ctx.run_ui(input, |ui| {
            use crate::client::{LiveItem, TurnOutcome};
            use crate::protocol::TimelineItem;
            for item in [
                TimelineItem::UserMessage {
                    text: "Place this workspace first".into(),
                    message_id: None,
                    client_message_id: Some(id.clone()),
                    images: Vec::new(),
                },
                TimelineItem::AssistantMessage {
                    text: "I moved it to the front.".into(),
                    message_id: None,
                },
            ] {
                state.observe_manager_timeline("manager", &LiveItem::new(item, String::new(), None));
            }
            state.manager_turn_ended(ui.ctx(), "manager", TurnOutcome::Completed);
            state.finish_manager_message(ui.ctx(), &id, None);
        }).drop_without_applying_deltas();
        assert_eq!(state.toast_text().as_deref(), Some("Manager replied: I moved it to the front"));
    }

    #[test]
    fn manager_dictation_empty_and_failed_transcription_never_send() {
        use crate::client::DaemonEvent;

        for failed in [false, true] {
            let (mut state, mut commands) = connected_state_with_manager();
            let (events, event_rx) = crossbeam_channel::unbounded();
            state.client.as_mut().unwrap().event_rx = event_rx;
            let ctx = egui::Context::default();
            state.manager.agent_id = Some("manager".into());
            state.open_manager_dictation(&ctx);
            state.manager.dictation.text = "Typed draft".into();

            let id = state.dictation.stream_id().unwrap().to_owned();
            let _ = state.dictation.on_ack(&id, -1);
            let frame = crate::dictation::analyze_pcm16_frame(&[0; 1280]);
            let actions = state.dictation.ingest_frame(frame, true);
            state.apply_dictation_actions(&ctx, actions);
            state.release_manager_dictation_hold(&ctx, true);
            assert!(state.manager.dictation.auto_send_on_final);

            let event = if failed {
                state.dictation.on_partial(&id, "Partial transcript".into());
                DaemonEvent::DictationError {
                    dictation_id: id,
                    error: "Transcription unavailable".into(),
                    retryable: false,
                }
            } else {
                DaemonEvent::DictationFinal { dictation_id: id, text: " ".into() }
            };
            events.send(event).unwrap();
            state.drain_daemon_events(&ctx);

            assert!(state.manager.dictation.open);
            assert!(!state.manager.dictation.auto_send_on_final);
            assert_eq!(
                state.manager.dictation.text,
                if failed { "Typed draft Partial transcript" } else { "Typed draft" },
            );
            assert!(std::iter::from_fn(|| commands.try_recv().ok())
                .all(|cmd| !matches!(cmd, UiCommand::SendMessage { .. })));
        }
    }

    #[test]
    fn manager_dictation_send_failure_restores_transcript_and_attachments() {
        use crate::client::DaemonEvent;

        let (mut state, mut commands) = connected_state_with_manager();
        let (events, event_rx) = crossbeam_channel::unbounded();
        state.client.as_mut().unwrap().event_rx = event_rx;
        let ctx = egui::Context::default();
        state.manager.agent_id = Some("manager".into());
        state.manager.dictation.open = true;
        state.manager.dictation.context = DictationContext::capture(&state, Some("Selected passage"));
        state.manager.dictation.auto_send_on_final = true;
        state.handle_manager_dictation_final(&ctx, "Keep these words".into());

        let UiCommand::SendMessage { client_message_id, .. } = commands.try_recv().unwrap() else {
            panic!("expected Manager message");
        };
        assert!(!state.manager.dictation.open);
        events.send(DaemonEvent::MessageAnswered {
            client_message_id,
            queued: false,
            error: Some("Manager unavailable".into()),
        }).unwrap();
        state.drain_daemon_events(&ctx);
        assert!(state.manager.dictation.open);
        assert_eq!(state.manager.dictation.text, "Keep these words");
        assert!(state.manager.dictation.context.items().any(|(kind, _, value)|
            kind == Attachment::Selection && value["text"] == "Selected passage"
        ));

        drop(commands);
        assert!(!state.submit_manager_dictation(&ctx));
        assert!(state.manager.dictation.open);
        assert_eq!(state.manager.dictation.text, "Keep these words");
    }

    #[test]
    fn manager_dictation_waits_for_manager_and_can_cancel_before_dispatch() {
        for cancel in [false, true] {
            let (mut state, mut commands) = connected_state_with_manager();
            let ctx = egui::Context::default();
            state.manager.dictation.open = true;
            state.manager.dictation.auto_send_on_final = true;
            state.handle_manager_dictation_final(&ctx, "Open my workspace".into());

            let UiCommand::PluginCall { method, call, .. } = commands.try_recv().unwrap() else {
                panic!("expected a request to open Manager");
            };
            assert_eq!(method, "manager.ensure_agent");
            assert!(state.manager.dictation.open);
            assert!(state.manager.dictation.waiting_for_manager);
            if cancel {
                state.cancel_manager_dictation(&ctx);
            }
            state.handle_manager_call_answered(
                &ctx,
                &method,
                call,
                Ok(json!({"agentId": "manager"})),
            );
            assert!(!state.manager.dictation.open);
            assert!(state.manager.dictation.text.is_empty());
            assert_eq!(
                std::iter::from_fn(|| commands.try_recv().ok())
                    .filter(|cmd| matches!(cmd, UiCommand::SendMessage { .. }))
                    .count(),
                usize::from(!cancel),
            );
        }
    }

    #[test]
    fn manager_active_ui_reports_live_tab_selection_and_visible_splits() {
        let (mut state, mut rx) = connected_state_with_manager();
        let ctx = egui::Context::default();
        state.workspaces.insert("ws".into(), crate::protocol::WorkspaceDescriptor {
            id: "ws".into(), name: "Feature".into(), project_id: Some("project".into()),
            project_display_name: Some("Project".into()), workspace_directory: Some("/repo/feature".into()),
            ..Default::default()
        });
        state.selected_workspace_id = Some("ws".into());
        for id in ["review", "draft"] {
            let agent = AgentSnapshot { id: id.into(), title: Some(format!("{id} chat")),
                workspace_id: Some("ws".into()), status: "idle".into(), ..Default::default() };
            state.agents.insert(id.into(), crate::state::AgentEntry::from_snapshot(agent, None));
        }
        for i in 0..300 {
            let id = format!("chat-{i}");
            let agent = AgentSnapshot {
                id: id.clone(), workspace_id: Some("ws".into()), ..Default::default()
            };
            state.agents.insert(id, crate::state::AgentEntry::from_snapshot(agent, None));
        }
        state.rebuild_sorted_agents();
        state.closed_tabs.insert("chat-0".into());
        state.selected_agent_id = Some("review".into());
        let group = state.tab_groups.create_group(Some("review".into()), None);
        state.tab_groups.toggle_pin("review");
        state.split_layout = crate::tabs_layout::SplitLayout::from_contents(
            &[PaneContent::agent("review"), PaneContent::browser(Some("docs".into()))],
            SplitAxis::Horizontal,
        );
        state.browser.tabs.push(crate::browser::BrowserTabSummary {
            browser_id: "docs".into(), title: "Documentation".into(), ..Default::default()
        });

        let inspect = request(json!({"domain": "ui", "action": "active"}));
        assert!(state.apply_manager_action(&ctx, &inspect));
        let ui = response(&mut rx)["data"].clone();
        assert_eq!(ui["activeView"], "conversation");
        assert_eq!(ui["selectedWorkspace"], json!({
            "id": "ws", "name": "Feature", "projectId": "project", "projectName": "Project", "cwd": "/repo/feature",
        }));
        assert_eq!(ui["selectedAgent"], json!({
            "id": "review", "title": "review chat", "status": "idle", "workspaceId": "ws",
        }));
        assert_eq!(ui["activeTab"]["id"], "review");
        assert_eq!(ui["activeTab"]["groupId"], group);
        assert_eq!(ui["activeTab"]["pinned"], true);
        assert_eq!(ui["openTabs"][0]["active"], true);
        assert_eq!(ui["openTabs"][1]["id"], "docs");
        assert_eq!(ui["openTabs"][1]["active"], false);
        assert_eq!(ui["openTabs"][1]["splitPane"], 2);
        assert_eq!(ui["openTabsOmitted"], 290);
        assert_eq!(ui["focusedPane"], 1);
        assert_eq!(ui["visibleSplits"].as_array().unwrap().len(), 2);
        assert_eq!(ui["visibleSplits"][1]["content"]["title"], "Documentation");
        assert!(ui.to_string().len() < 3_000);

        let selection = request(json!({"domain": "ui", "action": "agent_selection",
            "agentIds": ["review", "draft", "chat-0"]}));
        assert!(state.apply_manager_action(&ctx, &selection));
        let reply = response(&mut rx);
        assert_eq!(reply["data"], json!({"selectedAgentId": "review", "openTabs": ["review", "draft"]}));

        assert!(state.split_layout.as_mut().unwrap().toggle_maximize(Some(2)));
        assert!(state.apply_manager_action(&ctx, &inspect));
        let ui = response(&mut rx)["data"].clone();
        assert_eq!(ui["focusedPane"], 2);
        assert_eq!(ui["visibleSplits"].as_array().unwrap().len(), 1);
        assert_eq!(ui["activeTab"]["kind"], "browser");
        assert_eq!(ui["activeTab"]["title"], "Documentation");
        assert!(state.apply_manager_action(&ctx, &selection));
        assert_eq!(response(&mut rx)["data"]["selectedAgentId"], Value::Null);

        state.active_view = ActiveView::Settings;
        assert!(state.apply_manager_action(&ctx, &inspect));
        let ui = response(&mut rx)["data"].clone();
        assert_eq!(ui["activeTab"]["title"], "Settings");
        assert_eq!(ui["focusedPane"], Value::Null);
        assert_eq!(ui["visibleSplits"], json!([]));
        assert!(live_manager_context(&state, None, false).get("hive").is_none());
    }

    #[test]
    fn ui_state_digest_changes_only_when_relevant_ui_state_changes() {
        let (mut state, mut rx) = connected_state_with_manager();
        let ctx = egui::Context::default();

        let d0 = ui_state_digest(&state);
        assert_eq!(d0, ui_state_digest(&state));

        state.sync_manager(&ctx);
        let mut cmds = Vec::new();
        while let Ok(cmd) = rx.try_recv() {
            cmds.push(cmd);
        }
        assert!(cmds.iter().any(|c| matches!(c, UiCommand::WatchManager(Some(_)))));
        assert!(cmds.iter().any(|c| matches!(
            c,
            UiCommand::PluginRpc { plugin_id, method, .. }
                if plugin_id == PLUGIN && method == "manager.ui_state.update"
        )));

        // Calling sync_manager again with unchanged state emits zero commands.
        state.sync_manager(&ctx);
        assert!(rx.try_recv().is_err());

        // Mutating explorer tab changes the digest.
        state.explorer.active_tab = ExplorerTab::Sortie;
        state.show_right_explorer = true;
        let d1 = ui_state_digest(&state);
        assert_ne!(d0, d1);

        // Expire debounce and verify a single update RPC is sent.
        state.manager.last_ui_push = Some(Instant::now() - Duration::from_secs(1));
        state.sync_manager(&ctx);
        let sent = rx.try_recv().expect("expected ui_state update after change");
        assert!(matches!(
            sent,
            UiCommand::PluginRpc { plugin_id, method, input }
                if plugin_id == PLUGIN
                    && method == "manager.ui_state.update"
                    && input["explorerTab"] == "sortie"
                    && input["explorerOpen"] == true
        ));
    }

    #[test]
    fn pin_and_unpin_manager_updates_visibility_and_notifies_plugin() {
        let (mut state, mut rx) = connected_state_with_manager();
        assert!(state.manager_row_visible());

        state.set_manager_pinned(false);
        assert!(!state.config.manager_pinned);
        assert!(!state.manager_row_visible());
        let cmd = rx.try_recv().expect("expected set_pinned call");
        assert!(matches!(
            cmd,
            UiCommand::PluginCall { plugin_id, method, input, .. }
                if plugin_id == PLUGIN && method == "manager.set_pinned" && input["pinned"] == false
        ));

        state.set_manager_pinned(true);
        assert!(state.config.manager_pinned);
        assert!(state.manager_row_visible());
    }

    #[test]
    fn open_manager_chat_ensures_and_selects_agent_and_recovers_on_error() {
        let (mut state, mut rx) = connected_state_with_manager();
        state.selected_workspace_id = Some("project".into());
        state.open_manager_chat();
        assert!(state.manager.ensuring);
        let call = state.manager.ensure_call().expect("ensure call tracked");
        let cmd = rx.try_recv().expect("expected ensure_agent call");
        assert!(matches!(
            cmd,
            UiCommand::PluginCall { plugin_id, method, input, .. }
                if plugin_id == PLUGIN && method == "manager.ensure_agent" && input == json!({})
        ));

        // Failure resets ensuring flag and records error cleanly.
        let ctx = egui::Context::default();
        state.handle_manager_call_answered(&ctx, "manager.ensure_agent", call, Err("no provider".into()));
        assert!(!state.manager.ensuring);
        assert!(state.manager.error.as_deref().unwrap_or("").contains("no provider"));

        // Retry and succeed: selects the returned persistent agent.
        let mut snap = AgentSnapshot::default();
        snap.id = "mgr-agent-1".into();
        snap.title = Some("Manager".into());
        state.agents.insert(
            "mgr-agent-1".into(),
            crate::state::AgentEntry::from_snapshot(snap, None),
        );

        state.open_manager_chat();
        let call2 = state.manager.ensure_call().expect("second ensure call");
        state.handle_manager_call_answered(
            &ctx,
            "manager.ensure_agent",
            call2,
            Ok(json!({
                "agentId": "mgr-agent-1",
                "workspaceId": "ws-1",
                "created": true,
                "provider": "claude",
                "pinned": true
            })),
        );
        assert!(!state.manager.ensuring);
        assert_eq!(state.selected_agent_id.as_deref(), Some("mgr-agent-1"));
        assert!(state.is_manager_chat_selected());
    }

    #[test]
    fn apply_manager_actions_dispatches_navigation_theme_toggles_and_plugins() {
        let (mut state, mut rx) = connected_state_with_manager();
        let ctx = egui::Context::default();

        assert!(state.apply_manager_action(
            &ctx,
            &ManagerUiAction {
                id: "1".into(),
                kind: "open_settings".into(),
                payload: json!({ "section": "plugins" }),
            }
        ));
        assert_eq!(state.active_view, ActiveView::Settings);

        assert!(state.apply_manager_action(
            &ctx,
            &ManagerUiAction {
                id: "2".into(),
                kind: "open_explorer_tab".into(),
                payload: json!({ "tab": "sortie" }),
            }
        ));
        assert!(state.show_right_explorer);
        assert_eq!(state.explorer.active_tab, ExplorerTab::Sortie);

        assert!(state.apply_manager_action(
            &ctx,
            &ManagerUiAction {
                id: "3".into(),
                kind: "set_theme".into(),
                payload: json!({ "theme": "afterburner" }),
            }
        ));
        assert_eq!(state.theme, ThemeKind::Afterburner);

        assert!(state.apply_manager_action(
            &ctx,
            &ManagerUiAction {
                id: "4".into(),
                kind: "toggle_focus_mode".into(),
                payload: json!({ "enabled": true }),
            }
        ));
        assert!(state.focus_mode);

        assert!(state.apply_manager_action(
            &ctx,
            &ManagerUiAction {
                id: "5".into(),
                kind: "set_plugin_enabled".into(),
                payload: json!({ "pluginId": "paseo-yolo", "enabled": true, "confirm": true }),
            }
        ));
        assert!(matches!(
            rx.try_recv(),
            Ok(UiCommand::PluginEnable { plugin_id }) if plugin_id == "paseo-yolo"
        ));

        // Unknown actions are safely ignored without panic.
        assert!(!state.apply_manager_action(
            &ctx,
            &ManagerUiAction {
                id: "6".into(),
                kind: "future_unknown_action".into(),
                payload: json!({}),
            }
        ));

        // open_settings with target automatically raises settings level if needed and triggers ping.
        state.config.settings_level = crate::config::SettingsLevel::Simple;
        assert!(state.apply_manager_action(
            &ctx,
            &ManagerUiAction {
                id: "7".into(),
                kind: "open_settings".into(),
                payload: json!({
                    "target": "settings.plugin.sortie",
                    "label": "Sortie plugin"
                }),
            }
        ));
        assert_eq!(state.active_view, ActiveView::Settings);
        assert!(state.config.settings_level >= crate::config::SettingsLevel::Standard);
        assert_eq!(
            crate::ui::ping::active_target(&ctx).as_deref(),
            Some("settings.plugin.sortie")
        );

        // open_command_center sets query and scope.
        assert!(state.apply_manager_action(
            &ctx,
            &ManagerUiAction {
                id: "8".into(),
                kind: "open_command_center".into(),
                payload: json!({ "scope": "conversations", "query": "sortie cargo" }),
            }
        ));
        assert!(state.command_center.open);
        assert_eq!(state.command_center.query, "sortie cargo");

        // open_manager_beside splits the active pane with the Manager agent.
        let mut a1 = AgentSnapshot::default();
        a1.id = "existing-1".into();
        state.agents.insert("existing-1".into(), crate::state::AgentEntry::from_snapshot(a1, None));
        let mut mgr = AgentSnapshot::default();
        mgr.id = "mgr-1".into();
        state.agents.insert("mgr-1".into(), crate::state::AgentEntry::from_snapshot(mgr, None));
        state.selected_agent_id = Some("existing-1".into());
        state.manager.agent_id = Some("mgr-1".into());
        state.open_manager_beside();
        assert!(state.split_layout.is_some());
        assert!(state.split_visible_agents().iter().any(|id| id == "mgr-1"));

        // pin_workspace matches by name query, pins workspace, and triggers subtle viewport ping.
        let mut ws = crate::protocol::WorkspaceDescriptor::default();
        ws.id = "ws-xyz".into();
        ws.name = "xyz-feature".into();
        state.workspaces.insert("ws-xyz".into(), ws);
        assert!(state.apply_manager_action(
            &ctx,
            &ManagerUiAction {
                id: "9".into(),
                kind: "pin_workspace".into(),
                payload: json!({ "query": "xyz", "pinned": true }),
            }
        ));
        assert!(state.workspace_is_pinned("ws-xyz"));
        assert_eq!(
            crate::ui::ping::active_target(&ctx).as_deref(),
            Some("workspace.ws-xyz")
        );

        // set_sidebar_section collapses Monitoring tools and triggers subtle ping on its header.
        assert!(state.apply_manager_action(
            &ctx,
            &ManagerUiAction {
                id: "10".into(),
                kind: "set_sidebar_section".into(),
                payload: json!({ "section": "monitoring", "collapsed": true }),
            }
        ));
        assert!(crate::session::recall::<bool>("tools/monitor/closed").unwrap_or(false));
        assert_eq!(
            crate::ui::ping::active_target(&ctx).as_deref(),
            Some("sidebar.section.tools/monitor/closed")
        );

        // set_terminal_font_size updates clamped config and triggers subtle ping.
        assert!(state.apply_manager_action(
            &ctx,
            &ManagerUiAction {
                id: "11".into(),
                kind: "set_terminal_font_size".into(),
                payload: json!({ "size": 15.0 }),
            }
        ));
        assert_eq!(state.config.terminal_font_size, 15.0);
        assert_eq!(
            crate::ui::ping::active_target(&ctx).as_deref(),
            Some("settings.terminal_font_size")
        );
    }

    #[test]
    fn custom_manager_name_persists_syncs_and_falls_back_to_default() {
        let (mut state, mut rx) = connected_state_with_manager();
        let ctx = egui::Context::default();
        assert_eq!(state.manager_display_name(), "Manager");

        let mut mgr = AgentSnapshot::default();
        mgr.id = "mgr-1".into();
        mgr.title = Some("Manager".into());
        state
            .agents
            .insert("mgr-1".into(), crate::state::AgentEntry::from_snapshot(mgr, None));
        state.manager.agent_id = Some("mgr-1".into());

        // Setting a custom name trims whitespace, updates config + agent title, and notifies plugin.
        state.set_manager_name("  Jarvis  ", true);
        assert_eq!(state.manager_display_name(), "Jarvis");
        assert_eq!(state.config.manager_name, "Jarvis");
        assert_eq!(
            state.agents.get("mgr-1").and_then(|a| a.snapshot.title.as_deref()),
            Some("Jarvis")
        );
        let mut cmds = Vec::new();
        while let Ok(cmd) = rx.try_recv() {
            cmds.push(cmd);
        }
        assert!(cmds.iter().any(|c| matches!(
            c,
            UiCommand::PluginCall { plugin_id, method, input, .. }
                if plugin_id == PLUGIN
                    && method == "manager.set_name"
                    && input.get("name").and_then(Value::as_str) == Some("Jarvis")
        )));

        // Action from plugin ("Call yourself Alfred") syncs locally and emits subtle ping.
        assert!(state.apply_manager_action(
            &ctx,
            &ManagerUiAction {
                id: "rename-1".into(),
                kind: "set_manager_name".into(),
                payload: json!({ "name": "Alfred" }),
            }
        ));
        assert_eq!(state.manager_display_name(), "Alfred");
        assert_eq!(
            crate::ui::ping::active_target(&ctx).as_deref(),
            Some("sidebar.manager")
        );

        // Blank name falls back cleanly to default "Manager".
        state.set_manager_name("   ", false);
        assert_eq!(state.manager_display_name(), "Manager");
        assert!(state.config.manager_name.is_empty());
    }

    #[test]
    fn memory_entry_defaults_missing_timestamps_for_older_daemons() {
        let parsed: ManagerMemoryEntry = serde_json::from_value(json!({
            "key": "legacy",
            "value": "older daemon omits timestamps",
            "category": "note"
        }))
        .expect("deserialize entry without timestamps");
        assert_eq!(parsed.created_at, "");
        assert_eq!(parsed.updated_at, "");

        let with_times: ManagerMemoryEntry = serde_json::from_value(json!({
            "key": "modern",
            "value": "has both timestamps",
            "category": "workflow",
            "createdAt": "2026-12-30T08:15:00Z",
            "updatedAt": "2026-12-31T09:24:00Z"
        }))
        .expect("deserialize entry with timestamps");
        assert_eq!(with_times.created_at, "2026-12-30T08:15:00Z");
        assert_eq!(with_times.updated_at, "2026-12-31T09:24:00Z");
    }

    #[test]
    fn memory_viewer_edit_delete_rollback_and_compress_prompt() {
        let (mut state, mut rx) = connected_state_with_manager();
        let ctx = egui::Context::default();
        let mut mgr = AgentSnapshot::default();
        mgr.id = "mgr-1".into();
        state
            .agents
            .insert("mgr-1".into(), crate::state::AgentEntry::from_snapshot(mgr, None));
        state.manager.agent_id = Some("mgr-1".into());

        // Selecting Manager auto-focuses Explorer Memory tab and triggers memory list fetch.
        state.select_agent("mgr-1".into());
        assert!(state.show_right_explorer);
        assert_eq!(state.explorer.active_tab, ExplorerTab::Memory);
        let list_call = {
            let mut found = None;
            while let Ok(cmd) = rx.try_recv() {
                if let UiCommand::PluginCall { method, call, .. } = cmd
                    && method == "manager.memory.list"
                {
                    found = Some(call);
                }
            }
            found.expect("expected manager.memory.list call")
        };

        // Deliver initial memories.
        state.handle_manager_call_answered(
            &ctx,
            "manager.memory.list",
            list_call,
            Ok(json!({
                "entries": [{
                    "key": "sortie_profile",
                    "value": "Always use the grok shell profile for heavy Rust compilation builds",
                    "category": "sortie",
                    "tags": ["sortie", "rust"],
                    "createdAt": "2026-12-30T00:00:00Z",
                    "updatedAt": "2026-12-30T00:00:00Z"
                }],
                "totalCount": 1
            })),
        );
        assert!(state.manager.memory.loaded);
        assert_eq!(state.manager.memory.entries.len(), 1);
        let (count, words, bytes) = state.manager.memory.stats();
        assert_eq!(count, 1);
        assert!(words >= 10);
        assert!(bytes > 50);

        // Optimistic edit that FAILS on RPC rolls back and restores the user's draft + error.
        let bad_draft = ManagerMemoryDraft {
            key: "sortie_profile".into(),
            value: "Use grok shell for Rust builds".into(),
            category: "sortie".into(),
            tags: "sortie, rust".into(),
        };
        state.save_manager_memory(Some("sortie_profile".into()), bad_draft.clone(), false);
        assert_eq!(state.manager.memory.entries[0].value, "Use grok shell for Rust builds");
        let save_call = match rx.try_recv().unwrap() {
            UiCommand::PluginCall { method, call, .. } => {
                assert_eq!(method, "manager.memory.remember");
                call
            }
            other => panic!("unexpected cmd: {other:?}"),
        };
        state.handle_manager_call_answered(
            &ctx,
            "manager.memory.remember",
            save_call,
            Err("disk full".into()),
        );
        assert_eq!(
            state.manager.memory.entries[0].value,
            "Always use the grok shell profile for heavy Rust compilation builds"
        );
        assert_eq!(
            state.manager.memory.editing_key.as_deref(),
            Some("sortie_profile")
        );
        assert_eq!(state.manager.memory.edit_draft, bad_draft);
        assert!(state.manager.memory.error.as_deref().unwrap_or("").contains("disk full"));

        // A new fact does not replace one that has its name.
        while rx.try_recv().is_ok() {}
        let same_name = ManagerMemoryDraft { key: "Sortie Profile".into(), ..bad_draft };
        state.save_manager_memory(None, same_name, true);
        assert_eq!(state.manager.memory.entries.len(), 1);
        assert!(state.manager.memory.entries[0].value.starts_with("Always"));
        assert!(state.manager.memory.error.as_deref().is_some_and(|e| e.contains("sortie_profile")));
        assert!(rx.try_recv().is_err());

        // Compress button sends a compression prompt straight to the Manager agent.
        state.compress_manager_memories(&ctx);
        let mut sent_prompt = None;
        while let Ok(cmd) = rx.try_recv() {
            if let UiCommand::SendMessage { agent_id, text, .. } = cmd
                && agent_id == "mgr-1"
            {
                sent_prompt = Some(text);
            }
        }
        let prompt = sent_prompt.expect("expected SendMessage to Manager");
        assert!(prompt.contains("manager_memory_list"));
        assert!(prompt.contains("without losing meaning; keep all technical details, keys, categories, and tags"));
        assert!(prompt.contains("manager_memory_remember"));

        // Delete failure rolls back the removed entry cleanly.
        state.delete_manager_memory("sortie_profile".into());
        assert!(state.manager.memory.entries.is_empty());
        let del_call = match rx.try_recv().unwrap() {
            UiCommand::PluginCall { method, call, .. } => {
                assert_eq!(method, "manager.memory.forget");
                call
            }
            other => panic!("unexpected cmd: {other:?}"),
        };
        state.handle_manager_call_answered(
            &ctx,
            "manager.memory.forget",
            del_call,
            Err("permission denied".into()),
        );
        assert_eq!(state.manager.memory.entries.len(), 1);
    }

    #[test]
    fn bulk_subagent_detach_archive_cancel_and_manager_self_protection() {
        let (mut state, mut rx) = connected_state_with_manager();
        let ctx = egui::Context::default();

        // Enable agent_detach feature on the connected daemon.
        if let ConnectionState::Connected(info) = &mut state.connection {
            info.features.agent_detach = true;
        }

        let mut ws = crate::protocol::WorkspaceDescriptor::default();
        ws.id = "ws-xyz".into();
        ws.name = "xyz".into();
        state.workspaces.insert("ws-xyz".into(), ws);

        let mut parent = AgentSnapshot::default();
        parent.id = "parent-1".into();
        parent.workspace_id = Some("ws-xyz".into());
        parent.status = "running".into();
        state
            .agents
            .insert("parent-1".into(), crate::state::AgentEntry::from_snapshot(parent, None));

        let mut child = AgentSnapshot::default();
        child.id = "child-1".into();
        child.workspace_id = Some("ws-xyz".into());
        child.status = "idle".into();
        child.labels = Some(
            [("paseo.parent-agent-id".to_owned(), "parent-1".to_owned())]
                .into_iter()
                .collect(),
        );
        state
            .agents
            .insert("child-1".into(), crate::state::AgentEntry::from_snapshot(child, None));

        let mut mgr = AgentSnapshot::default();
        mgr.id = "mgr-1".into();
        mgr.workspace_id = Some("ws-xyz".into());
        mgr.status = "idle".into();
        mgr.labels = Some(
            [
                ("role".to_owned(), PLUGIN.to_owned()),
                ("paseo.parent-agent-id".to_owned(), "parent-1".to_owned()),
            ]
            .into_iter()
            .collect(),
        );
        state
            .agents
            .insert("mgr-1".into(), crate::state::AgentEntry::from_snapshot(mgr, None));
        state.manager.agent_id = Some("mgr-1".into());
        state.manager.workspace_id = Some("ws-xyz".into());
        state.rebuild_sorted_agents();

        // detach_subagents sends DetachAgent for child-1, skips mgr-1, and pings workspace.ws-xyz.
        assert!(state.apply_manager_action(
            &ctx,
            &ManagerUiAction {
                id: "det-1".into(),
                kind: "detach_subagents".into(),
                payload: json!({
                    "confirm": true,
                    "agentIds": ["child-1", "mgr-1"],
                    "workspaceId": "ws-xyz"
                }),
            }
        ));
        let mut cmds = Vec::new();
        while let Ok(cmd) = rx.try_recv() {
            cmds.push(cmd);
        }
        assert!(cmds.iter().any(|c| matches!(c, UiCommand::DetachAgent(id) if id == "child-1")));
        assert!(!cmds.iter().any(|c| matches!(c, UiCommand::DetachAgent(id) if id == "mgr-1")));
        assert_eq!(
            crate::ui::ping::active_target(&ctx).as_deref(),
            Some("workspace.ws-xyz")
        );

        // alreadyExecuted: true shows feedback and pings without re-sending DetachAgent.
        assert!(state.apply_manager_action(
            &ctx,
            &ManagerUiAction {
                id: "det-2".into(),
                kind: "detach_subagents".into(),
                payload: json!({
                    "agentIds": ["child-1"],
                    "workspaceId": "ws-xyz",
                    "alreadyExecuted": true,
                    "summary": "Detached 1 subagent in xyz"
                }),
            }
        ));
        assert!(rx.try_recv().is_err());

        // archive_agents refuses running parent-1 (when includeRunning is false) and skips mgr-1,
        // archiving only idle child-1.
        assert!(state.apply_manager_action(
            &ctx,
            &ManagerUiAction {
                id: "arch-1".into(),
                kind: "archive_agents".into(),
                payload: json!({
                    "confirm": true,
                    "agentIds": ["parent-1", "child-1", "mgr-1"],
                    "workspaceId": "ws-xyz"
                }),
            }
        ));
        let mut arch_cmds = Vec::new();
        while let Ok(cmd) = rx.try_recv() {
            arch_cmds.push(cmd);
        }
        assert!(arch_cmds.iter().any(|c| matches!(
            c,
            UiCommand::Archive(crate::client::ArchiveTarget::Agent(id)) if id == "child-1"
        )));
        assert!(!arch_cmds.iter().any(|c| matches!(
            c,
            UiCommand::Archive(crate::client::ArchiveTarget::Agent(id))
                if id == "parent-1" || id == "mgr-1"
        )));

        // cancel_agents stops parent-1 and skips mgr-1.
        assert!(state.apply_manager_action(
            &ctx,
            &ManagerUiAction {
                id: "cancel-1".into(),
                kind: "cancel_agents".into(),
                payload: json!({
                    "confirm": true,
                    "agentIds": ["parent-1", "mgr-1"],
                    "workspaceId": "ws-xyz"
                }),
            }
        ));
        let mut cancel_cmds = Vec::new();
        while let Ok(cmd) = rx.try_recv() {
            cancel_cmds.push(cmd);
        }
        assert!(cancel_cmds.iter().any(|c| matches!(
            c,
            UiCommand::CancelAgent { agent_id } if agent_id == "parent-1"
        )));
        assert!(!cancel_cmds.iter().any(|c| matches!(
            c,
            UiCommand::CancelAgent { agent_id } if agent_id == "mgr-1"
        )));

        // archive_workspace refuses without confirm and refuses Manager's own workspace.
        assert!(!state.apply_manager_action(
            &ctx,
            &ManagerUiAction {
                id: "ws-arch-1".into(),
                kind: "archive_workspace".into(),
                payload: json!({ "workspaceId": "ws-xyz" }),
            }
        ));
        assert!(!state.apply_manager_action(
            &ctx,
            &ManagerUiAction {
                id: "ws-arch-2".into(),
                kind: "archive_workspace".into(),
                payload: json!({ "workspaceId": "ws-xyz", "confirm": true }),
            }
        ));
    }

    #[test]
    fn full_ui_actions_cover_views_splits_browser_settings_cua_and_schedules() {
        let (mut state, mut rx) = connected_state_with_manager();
        let ctx = egui::Context::default();

        // Storage, CUA, and Board views route cleanly.
        assert!(state.apply_manager_action(
            &ctx,
            &ManagerUiAction {
                id: "v-storage".into(),
                kind: "open_view".into(),
                payload: json!({ "view": "storage" }),
            }
        ));
        assert_eq!(state.active_view, ActiveView::Processes);
        assert_eq!(state.process_page.view(), ProcessView::Folders);

        assert!(state.apply_manager_action(
            &ctx,
            &ManagerUiAction {
                id: "v-cua".into(),
                kind: "open_view".into(),
                payload: json!({ "view": "computer_use" }),
            }
        ));
        assert!(state.show_right_explorer);
        assert_eq!(state.explorer.active_tab, ExplorerTab::Cua);

        assert!(state.apply_manager_action(
            &ctx,
            &ManagerUiAction {
                id: "v-board".into(),
                kind: "open_view".into(),
                payload: json!({ "view": "workspace_board" }),
            }
        ));
        assert_eq!(state.explorer.active_tab, ExplorerTab::Board);

        // set_setting updates multiple AppConfig fields safely and emits subtle ping.
        assert!(state.apply_manager_action(
            &ctx,
            &ManagerUiAction {
                id: "cfg-1".into(),
                kind: "set_setting".into(),
                payload: json!({
                    "settings": {
                        "terminalTheme": "tokyo-night",
                        "titlebarStyle": "system",
                        "uiFontSize": 16.0,
                        "contentFontSize": 17.0,
                        "codeFontSize": 13.0,
                        "terminalFontSize": 14.0,
                        "motion": false,
                        "sidebarSort": "az",
                        "workspaceNames": "branch",
                        "vsync": false,
                        "adaptiveSync": true,
                        "maxFps": 120,
                        "density": "comfortable",
                        "contentWidth": "wide",
                        "sendBehavior": "queue",
                        "linkOpenTarget": "builtin"
                    }
                }),
            }
        ));
        assert_eq!(state.config.terminal_theme, TerminalTheme::TokyoNight);
        assert_eq!(state.config.titlebar_style, TitlebarStyle::System);
        assert_eq!(state.config.ui_font_size, 16.0);
        assert_eq!(state.config.content_font_size, 17.0);
        assert_eq!(state.config.code_font_size, 13.0);
        assert_eq!(state.config.terminal_font_size, 14.0);
        assert!(!state.config.animate_interface);
        assert_eq!(state.config.sidebar_sort, SidebarSort::AlphabeticalAsc);
        assert_eq!(state.config.workspace_names, WorkspaceNames::Branch);
        assert!(!state.config.vsync);
        assert!(state.config.adaptive_sync);
        assert_eq!(state.config.max_fps, Some(120));
        assert_eq!(state.config.density, DensityPreset::Comfortable);
        assert_eq!(state.config.content_width, ContentWidthPreset::Wide);
        assert_eq!(state.config.send_behavior, SendBehavior::Queue);
        assert_eq!(state.config.link_open_target, LinkOpenTarget::BuiltInBrowser);

        // Built-in browser URL opens scheme-checked https URLs and rejects javascript:.
        assert!(!state.apply_manager_action(
            &ctx,
            &ManagerUiAction {
                id: "url-bad".into(),
                kind: "open_browser_url".into(),
                payload: json!({ "url": "javascript:alert(1)" }),
            }
        ));
        assert_eq!(crate::browser::take_pending_open_in_paseo_browser(&ctx), None);

        assert!(state.apply_manager_action(
            &ctx,
            &ManagerUiAction {
                id: "url-ok".into(),
                kind: "open_browser_url".into(),
                payload: json!({ "url": "https://example.com" }),
            }
        ));
        assert_eq!(state.active_view, ActiveView::Browser);
        assert_eq!(
            crate::browser::take_pending_open_in_paseo_browser(&ctx).as_deref(),
            Some("https://example.com")
        );

        // Split pane, focus, swap, equalize, and close_split.
        let mut a1 = AgentSnapshot::default();
        a1.id = "a-1".into();
        state.agents.insert("a-1".into(), crate::state::AgentEntry::from_snapshot(a1, None));
        let mut a2 = AgentSnapshot::default();
        a2.id = "a-2".into();
        state.agents.insert("a-2".into(), crate::state::AgentEntry::from_snapshot(a2, None));
        state.selected_agent_id = Some("a-1".into());
        assert!(state.apply_manager_action(
            &ctx,
            &ManagerUiAction {
                id: "sp-1".into(),
                kind: "split_pane".into(),
                payload: json!({ "axis": "horizontal", "agentId": "a-2" }),
            }
        ));
        assert!(state.is_split());
        assert!(state.apply_manager_action(
            &ctx,
            &ManagerUiAction {
                id: "sp-focus".into(),
                kind: "focus_split_pane".into(),
                payload: json!({ "delta": 1 }),
            }
        ));
        assert!(state.apply_manager_action(
            &ctx,
            &ManagerUiAction {
                id: "sp-swap".into(),
                kind: "swap_split_panes".into(),
                payload: json!({}),
            }
        ));
        assert!(state.apply_manager_action(
            &ctx,
            &ManagerUiAction {
                id: "sp-eq".into(),
                kind: "equalize_splits".into(),
                payload: json!({}),
            }
        ));

        // toggle_tabs_position toggles tabs_on_left.
        assert!(state.apply_manager_action(
            &ctx,
            &ManagerUiAction {
                id: "tabs-pos".into(),
                kind: "toggle_tabs_position".into(),
                payload: json!({ "onLeft": true }),
            }
        ));
        assert!(state.config.tabs_on_left);

        // schedule_action guards delete with confirm: true and dispatches pause cleanly.
        assert!(!state.apply_manager_action(
            &ctx,
            &ManagerUiAction {
                id: "sched-del-no".into(),
                kind: "schedule_action".into(),
                payload: json!({ "action": "delete", "scheduleId": "s-1" }),
            }
        ));
        assert!(state.apply_manager_action(
            &ctx,
            &ManagerUiAction {
                id: "sched-pause".into(),
                kind: "schedule_action".into(),
                payload: json!({ "action": "pause", "scheduleId": "s-1" }),
            }
        ));
        let mut cmds = Vec::new();
        while let Ok(cmd) = rx.try_recv() {
            cmds.push(cmd);
        }
        assert!(cmds.iter().any(|c| matches!(
            c,
            UiCommand::PauseSchedule { schedule_id } if schedule_id == "s-1"
        )));
    }

    #[test]
    fn inbox_actions_triage_expand_mark_read_archive_finished_and_respond_permissions() {
        let (mut state, mut rx) = connected_state_with_manager();
        let ctx = egui::Context::default();

        let mut ws = crate::protocol::WorkspaceDescriptor::default();
        ws.id = "ws-inbox".into();
        ws.name = "inbox-ws".into();
        state.workspaces.insert("ws-inbox".into(), ws);

        let mut mgr = AgentSnapshot::default();
        mgr.id = "mgr-1".into();
        mgr.workspace_id = Some("ws-inbox".into());
        mgr.status = "idle".into();
        mgr.requires_attention = Some(true);
        mgr.attention_reason = Some("finished".into());
        mgr.labels = Some([("role".to_owned(), PLUGIN.to_owned())].into_iter().collect());
        state
            .agents
            .insert("mgr-1".into(), crate::state::AgentEntry::from_snapshot(mgr, None));
        state.manager.agent_id = Some("mgr-1".into());

        let mut perm_agent = AgentSnapshot::default();
        perm_agent.id = "a-perm".into();
        perm_agent.workspace_id = Some("ws-inbox".into());
        perm_agent.status = "idle".into();
        perm_agent.requires_attention = Some(true);
        perm_agent.attention_reason = Some("permission".into());
        perm_agent.pending_permissions = Some(vec![crate::protocol::AgentPermissionRequest {
            id: "req-1".into(),
            kind: "tool".into(),
            name: "bash".into(),
            title: Some("Run tests".into()),
            ..Default::default()
        }]);
        state
            .agents
            .insert("a-perm".into(), crate::state::AgentEntry::from_snapshot(perm_agent, None));

        let mut done_agent = AgentSnapshot::default();
        done_agent.id = "a-done".into();
        done_agent.workspace_id = Some("ws-inbox".into());
        done_agent.status = "idle".into();
        done_agent.requires_attention = Some(true);
        done_agent.attention_reason = Some("finished".into());
        state
            .agents
            .insert("a-done".into(), crate::state::AgentEntry::from_snapshot(done_agent, None));

        let mut run_agent = AgentSnapshot::default();
        run_agent.id = "a-run".into();
        run_agent.workspace_id = Some("ws-inbox".into());
        run_agent.status = "running".into();
        state
            .agents
            .insert("a-run".into(), crate::state::AgentEntry::from_snapshot(run_agent, None));

        state.rebuild_sorted_agents();

        // Expand/collapse Inbox & Working emit subtle pings on the sidebar fold targets.
        state.inbox_open = false;
        assert!(state.apply_manager_action(
            &ctx,
            &ManagerUiAction {
                id: "inb-1".into(),
                kind: "inbox_action".into(),
                payload: json!({ "action": "open_inbox" }),
            }
        ));
        assert!(state.inbox_open);
        assert_eq!(
            crate::ui::ping::active_target(&ctx).as_deref(),
            Some("sidebar.fold.inbox")
        );

        assert!(state.apply_manager_action(
            &ctx,
            &ManagerUiAction {
                id: "inb-2".into(),
                kind: "inbox_action".into(),
                payload: json!({ "action": "collapse_working" }),
            }
        ));
        assert!(!state.working_open);
        assert_eq!(
            crate::ui::ping::active_target(&ctx).as_deref(),
            Some("sidebar.fold.working")
        );

        // next_attention selects highest-priority item (a-perm) and pings agent.a-perm.
        assert!(state.apply_manager_action(
            &ctx,
            &ManagerUiAction {
                id: "inb-next".into(),
                kind: "inbox_action".into(),
                payload: json!({ "action": "next_attention" }),
            }
        ));
        assert_eq!(state.selected_agent_id.as_deref(), Some("a-perm"));
        assert_eq!(
            crate::ui::ping::active_target(&ctx).as_deref(),
            Some("agent.a-perm")
        );

        // Drain commands from selection.
        while rx.try_recv().is_ok() {}

        // respond_permission dispatches RespondPermission and pings agent.a-perm.
        assert!(state.apply_manager_action(
            &ctx,
            &ManagerUiAction {
                id: "inb-perm".into(),
                kind: "inbox_action".into(),
                payload: json!({
                    "confirm": true,
                    "action": "respond_permission",
                    "agentId": "a-perm",
                    "requestId": "req-1",
                    "behavior": "allow"
                }),
            }
        ));
        let mut perm_cmds = Vec::new();
        while let Ok(cmd) = rx.try_recv() {
            perm_cmds.push(cmd);
        }
        assert!(perm_cmds.iter().any(|c| matches!(
            c,
            UiCommand::RespondPermission { agent_id, request_id, .. }
                if agent_id == "a-perm" && request_id == "req-1"
        )));

        // mark_read clears attention on a-done, skips mgr-1, and sends ClearAttention.
        assert!(state.apply_manager_action(
            &ctx,
            &ManagerUiAction {
                id: "inb-read".into(),
                kind: "inbox_action".into(),
                payload: json!({
                    "action": "mark_read",
                    "agentIds": ["a-done", "mgr-1"]
                }),
            }
        ));
        assert_eq!(
            state
                .agents
                .get("a-done")
                .and_then(|a| a.snapshot.requires_attention),
            Some(false)
        );
        let mut read_cmds = Vec::new();
        while let Ok(cmd) = rx.try_recv() {
            read_cmds.push(cmd);
        }
        assert!(read_cmds.iter().any(|c| matches!(
            c,
            UiCommand::ClearAttention { agent_id } if agent_id == "a-done"
        )));
        assert!(!read_cmds.iter().any(|c| matches!(
            c,
            UiCommand::ClearAttention { agent_id } if agent_id == "mgr-1"
        )));

        // Re-mark a-done unread and verify archive_finished archives a-done only (never mgr-1 or a-run).
        if let Some(entry) = state.agents.get_mut("a-done") {
            entry.snapshot.requires_attention = Some(true);
            entry.snapshot.attention_reason = Some("finished".into());
        }
        state.rebuild_sorted_agents();

        assert!(state.apply_manager_action(
            &ctx,
            &ManagerUiAction {
                id: "inb-arch".into(),
                kind: "inbox_action".into(),
                payload: json!({
                    "confirm": true,
                    "action": "archive_finished",
                    "workspaceId": "ws-inbox"
                }),
            }
        ));
        let mut arch_cmds = Vec::new();
        while let Ok(cmd) = rx.try_recv() {
            arch_cmds.push(cmd);
        }
        assert!(arch_cmds.iter().any(|c| matches!(
            c,
            UiCommand::Archive(crate::client::ArchiveTarget::Agent(id)) if id == "a-done"
        )));
        assert!(!arch_cmds.iter().any(|c| matches!(
            c,
            UiCommand::Archive(crate::client::ArchiveTarget::Agent(id))
                if id == "mgr-1" || id == "a-run"
        )));
    }

    #[test]
    fn spydr_snapshot_counts_calls_beyond_the_task_limit() {
        let (mut state, _rx) = connected_state_with_manager();
        state.spydr.populate_bench(&state.daemon_url);
        let snapshot = build_spydr_snapshot(&state);
        let latest = &snapshot.runs[0];
        assert_eq!(Some(latest.id), snapshot.active_run_id);
        assert_eq!(latest.tasks.len(), MAX_REPORTED_SPYDR_TASKS_PER_RUN);
        assert!(latest.tasks.iter().all(|t| t.active_calls.is_empty()));
        assert_eq!(latest.queued_call_count, 256);
        assert_eq!(latest.counts.waiting, 341);

        for _ in 0..MAX_REPORTED_SPYDR_RUNS {
            state.spydr.submit(&SpydrDraft::default(), SpydrPlace { workspace: "ws".into(), cwd: "/repo".into() });
        }
        let snapshot = build_spydr_snapshot(&state);
        assert_eq!(snapshot.total_run_count, MAX_REPORTED_SPYDR_RUNS + 1);
        assert_eq!(snapshot.runs.len(), MAX_REPORTED_SPYDR_RUNS);
        assert_eq!(snapshot.runs[0].id, state.spydr.roots().next_back().unwrap());
    }

    #[test]
    fn spydr_actions_control_navigation_launch_lifecycle_settings_and_snapshot() {
        let (mut state, mut rx) = connected_state_with_manager();
        let ctx = egui::Context::default();

        state.providers.push(crate::protocol::ProviderSnapshotEntry {
            provider: "codex".into(),
            ..Default::default()
        });
        state.providers.push(crate::protocol::ProviderSnapshotEntry {
            provider: "claude".into(),
            ..Default::default()
        });
        let mut ws = crate::protocol::WorkspaceDescriptor::default();
        ws.id = "ws-hexu".into();
        ws.name = "hexu".into();
        ws.workspace_directory = Some("/repo/hexu".into());
        state.workspaces.insert("ws-hexu".into(), ws);
        state.sorted_workspace_ids.push("ws-hexu".into());

        // Initialize Spydr host binding (mirrors the app's first frame before actions arrive).
        crate::spydr::tick(&mut state, &ctx);

        // Digest starts stable and changes as Spydr runs and settings mutate.
        let d0 = ui_state_digest(&state);

        // open_spydr resolves fuzzy workspace, opens Spydr view, and triggers subtle workspace ping.
        assert!(state.apply_manager_action(
            &ctx,
            &ManagerUiAction {
                id: "spy-open".into(),
                kind: "hive_action".into(),
                payload: json!({ "action": "open_hive", "query": "hexu" }),
            }
        ));
        assert_eq!(state.active_view, ActiveView::Spydr);
        assert_eq!(state.selected_workspace_id.as_deref(), Some("ws-hexu"));
        assert_eq!(
            crate::ui::ping::active_target(&ctx).as_deref(),
            Some("workspace.ws-hexu")
        );

        // new_run opens the New screen with prefilled draft fields.
        assert!(state.apply_manager_action(
            &ctx,
            &ManagerUiAction {
                id: "spy-new".into(),
                kind: "hive_action".into(),
                payload: json!({
                    "action": "new_run",
                    "workspaceId": "ws-hexu",
                    "title": "Audit crates",
                    "description": "Check all Cargo dependencies",
                    "depth": 2,
                    "forceSplit": true
                }),
            }
        ));
        assert_eq!(state.spydr.view.screen_key(), "new");
        let draft = state.spydr.view.draft().expect("draft prefilled");
        assert_eq!(draft.title, "Audit crates");
        assert_eq!(draft.depth, Some(SpydrDepth::Levels(2)));
        assert!(draft.force_split);

        // apply_preset ("auto_mix") configures multi-provider roles and updates digest.
        assert!(state.apply_manager_action(
            &ctx,
            &ManagerUiAction {
                id: "spy-preset".into(),
                kind: "hive_action".into(),
                payload: json!({ "action": "apply_preset", "preset": "auto_mix" }),
            }
        ));
        assert_eq!(state.spydr.settings().model_for(SpydrRole::Worker).provider, "codex");
        assert_eq!(state.spydr.settings().model_for(SpydrRole::Decomposer).provider, "claude");

        // start_run launches a Spydr run with prompt derivation, settings overrides, and opens it.
        assert!(state.apply_manager_action(
            &ctx,
            &ManagerUiAction {
                id: "spy-start".into(),
                kind: "hive_action".into(),
                payload: json!({
                    "confirm": true,
                    "action": "start_run",
                    "workspaceId": "ws-hexu",
                    "prompt": "Build benchmark report\nCompare cold start and p95 frame times.",
                    "depth": 1,
                    "settings": {
                        "workers": 2,
                        "merge": "reconcile",
                        "concurrency": 6
                    }
                }),
            }
        ));
        assert_eq!(state.spydr.settings().workers, 2);
        assert_eq!(state.spydr.settings().merge, SpydrMerge::Reconcile);
        assert_eq!(state.spydr.settings().concurrency, 6);
        let root_id = state.spydr.roots().next().expect("Spydr run created");
        assert_eq!(state.spydr.tasks()[&root_id].title, "Build benchmark report");
        assert_eq!(state.spydr.view.run_id(), Some(root_id));
        assert_eq!(state.spydr.view.screen_key(), "run");
        assert_ne!(ui_state_digest(&state), d0);

        // Snapshot includes Spydr run details, settings, and counts.
        let snap = build_ui_state_snapshot(&state);
        let spydr = snap.spydr.unwrap();
        assert!(spydr.enabled);
        assert_eq!(spydr.total_run_count, 1);
        assert_eq!(spydr.runs.len(), 1);
        assert_eq!(spydr.runs[0].id, root_id);
        assert_eq!(spydr.runs[0].workspace_id.as_deref(), Some("ws-hexu"));
        assert_eq!(spydr.settings.workers, 2);
        assert_eq!(spydr.settings.merge, "reconcile");
        assert!(state.apply_manager_action(
            &ctx,
            &request(json!({"domain":"views","action":"hive_timeline"})),
        ));
        assert_eq!(live_manager_context(&state, None, true)["hive"]["timelineOpen"], true);

        // Grow subtasks and verify focus_task selects the subtask and triggers spydr.task.<id> ping.
        let children = state.spydr.grow(root_id, &["Cold start", "Frame timing"]);
        let child_id = children[1];
        assert!(state.apply_manager_action(
            &ctx,
            &ManagerUiAction {
                id: "spy-focus-task".into(),
                kind: "hive_action".into(),
                payload: json!({ "action": "focus_task", "taskId": child_id }),
            }
        ));
        assert_eq!(state.spydr.view.selected_id(), Some(child_id));
        assert_eq!(
            crate::ui::ping::active_target(&ctx).as_deref(),
            Some(format!("hive.task.{child_id}").as_str())
        );

        // pause_run and resume_run toggle paused state cleanly.
        assert!(state.apply_manager_action(
            &ctx,
            &ManagerUiAction {
                id: "spy-pause".into(),
                kind: "hive_action".into(),
                payload: json!({ "action": "pause_run", "taskId": root_id }),
            }
        ));
        assert!(state.spydr.tasks()[&root_id].paused);
        assert!(state.apply_manager_action(
            &ctx,
            &ManagerUiAction {
                id: "spy-resume".into(),
                kind: "hive_action".into(),
                payload: json!({ "action": "resume_run", "taskId": root_id }),
            }
        ));
        assert!(!state.spydr.tasks()[&root_id].paused);

        // Tick once to queue/create an agent, then stop_run cancels calls and pauses while keeping run.
        state.spydr.on_listed();
        crate::spydr::tick(&mut state, &ctx);
        assert!(!state.spydr.all_calls().is_empty());
        assert!(state.apply_manager_action(
            &ctx,
            &ManagerUiAction {
                id: "spy-stop".into(),
                kind: "hive_action".into(),
                payload: json!({ "action": "stop_run", "confirm": true, "taskId": root_id }),
            }
        ));
        assert!(state.spydr.tasks()[&root_id].paused);
        assert!(state.spydr.all_calls().is_empty());

        // Offer a result, reject with notes, re-offer, and approve to Closed.
        state.spydr.offer(root_id, "Draft report.");
        assert!(state.apply_manager_action(
            &ctx,
            &ManagerUiAction {
                id: "spy-reject".into(),
                kind: "hive_action".into(),
                payload: json!({
                    "confirm": true,
                    "action": "reject_run",
                    "runId": root_id,
                    "notes": "Include p99 numbers."
                }),
            }
        ));
        assert_eq!(
            state.spydr.tasks()[&root_id].verdict.as_ref().map(|v| v.notes.as_str()),
            Some("Include p99 numbers.")
        );

        state.spydr.offer(root_id, "Final report with p99.");
        assert!(state.apply_manager_action(
            &ctx,
            &ManagerUiAction {
                id: "spy-approve".into(),
                kind: "hive_action".into(),
                payload: json!({ "action": "approve_run", "confirm": true, "runId": root_id }),
            }
        ));
        assert_eq!(state.spydr.tasks()[&root_id].status, SpydrStatus::Closed);

        // open_agent opens a task's failed_chat and pings the agent.
        let mut fail_agent = AgentSnapshot::default();
        fail_agent.id = "spydr-agent-1".into();
        state.agents.insert(
            "spydr-agent-1".into(),
            crate::state::AgentEntry::from_snapshot(fail_agent, None),
        );
        assert!(state.apply_manager_action(
            &ctx,
            &ManagerUiAction {
                id: "spy-open-agent".into(),
                kind: "hive_action".into(),
                payload: json!({ "action": "open_agent", "agentId": "spydr-agent-1" }),
            }
        ));
        assert_eq!(state.active_view, ActiveView::Conversation);
        assert_eq!(state.selected_agent_id.as_deref(), Some("spydr-agent-1"));
        assert_eq!(
            crate::ui::ping::active_target(&ctx).as_deref(),
            Some("agent.spydr-agent-1")
        );

        // delete_run and clear_completed refuse without confirm: true, then succeed with confirm: true.
        assert!(!state.apply_manager_action(
            &ctx,
            &ManagerUiAction {
                id: "spy-del-no".into(),
                kind: "hive_action".into(),
                payload: json!({ "action": "delete_run", "taskId": root_id }),
            }
        ));
        assert!(state.spydr.tasks().contains_key(&root_id));

        assert!(!state.apply_manager_action(
            &ctx,
            &ManagerUiAction {
                id: "spy-clear-no".into(),
                kind: "hive_action".into(),
                payload: json!({ "action": "clear_completed" }),
            }
        ));
        assert!(state.apply_manager_action(
            &ctx,
            &ManagerUiAction {
                id: "spy-clear-yes".into(),
                kind: "hive_action".into(),
                payload: json!({ "action": "clear_completed", "confirm": true }),
            }
        ));
        assert!(state.spydr.tasks().is_empty());

        // Disabled Spydr blocks spydr_action cleanly.
        state.config.builtin_plugin_uis.spydr = false;
        assert!(!state.apply_manager_action(
            &ctx,
            &ManagerUiAction {
                id: "spy-disabled".into(),
                kind: "hive_action".into(),
                payload: json!({ "action": "open_hive" }),
            }
        ));
        let _ = rx.try_recv();
    }

    fn request(payload: Value) -> ManagerUiAction {
        ManagerUiAction {
            id: "test-call".into(),
            kind: "surface".into(),
            payload,
        }
    }

    fn response(rx: &mut tokio::sync::mpsc::UnboundedReceiver<UiCommand>) -> Value {
        while let Ok(cmd) = rx.try_recv() {
            if let UiCommand::PluginRpc { method, input, .. } = cmd
                && method == "manager.ui.reply"
            {
                assert_eq!(input["id"], "test-call");
                return input["result"].clone();
            }
        }
        panic!("Missing Manager reply")
    }

    #[test]
    fn manager_settings_surface_reports_and_applies_hexu_ui_preferences() {
        let (mut state, mut rx) = connected_state_with_manager();
        let ctx = egui::Context::default();
        let call = |state: &mut AppState, rx: &mut _, payload| {
            assert!(state.apply_manager_action(&ctx, &request(payload)));
            response(rx)["data"].clone()
        };
        let result = call(&mut state, &mut rx, json!({"domain":"settings","action":"set",
            "key":"splitPaneGap","value":7}));
        assert_eq!(result["oldValue"], crate::config::DEFAULT_SPLIT_PANE_GAP);
        assert_eq!(result["newValue"], 7);
        assert_eq!(state.config.split_pane_gap, 7);

        let result = call(&mut state, &mut rx, json!({"domain":"settings","action":"set",
            "key":"showFpsHud","value":false}));
        assert_eq!(result["newValue"], false);
        assert!(!state.frame_stats.show_hud);

        let result = call(&mut state, &mut rx, json!({"domain":"settings","action":"list",
            "scope":"hexu-ui","query":"split pane gap"}));
        assert_eq!(result["settings"][0]["value"], 7);
        let result = call(&mut state, &mut rx, json!({"domain":"settings","action":"set",
            "key":"max_fps","value":60}));
        assert_eq!(result["key"], "maxFps");
        assert_eq!(state.config.max_fps, Some(60));
        let result = call(&mut state, &mut rx, json!({"domain":"settings","action":"set",
            "scope":"hexu-ui","key":"adaptiveSync","value":true}));
        assert_eq!(result["oldValue"], false);
        assert_eq!(result["newValue"], true);
        assert!(state.config.adaptive_sync);
        let result = call(&mut state, &mut rx, json!({"domain":"settings","action":"set",
            "key":"motion","value":false}));
        assert_eq!(result["key"], "animateInterface");
        assert!(!state.config.animate_interface);
    }

    #[test]
    fn manager_settings_surface_uses_live_git_patch_and_waits_for_save() {
        let (mut state, mut rx) = connected_state_with_manager();
        let ctx = egui::Context::default();
        for value in [false, true] {
            let config = crate::protocol::DaemonConfig {
                git: Some(crate::protocol::GitSettings { use_ugit: Some(!value), ..Default::default() }),
                ..Default::default()
            };
            state.confirmed_daemon_config = Some(config);
            assert!(state.apply_manager_action(&ctx, &request(json!({
                "domain":"settings","action":"set","key":"ugit","value":value,"confirm":true
            }))));
            assert!(matches!(rx.try_recv(), Ok(UiCommand::SetDaemonConfig(patch))
                if patch == crate::ui::settings::use_ugit_patch(value)));
            assert!(rx.try_recv().is_err());
            state.pending_daemon_config_saves -= 1;
            state.confirmed_daemon_config.as_mut().unwrap().git.as_mut().unwrap().use_ugit = Some(value);
            state.finish_manager_settings_save(None);
            let reply = response(&mut rx);
            assert_eq!(reply["data"]["newValue"], value);
            assert_eq!(reply["data"]["effectiveValue"], value);
            assert_eq!(reply["data"]["restartRequired"], false);
        }
    }

    #[test]
    fn manager_surface_rejects_unconfirmed_and_preview_actions() {
        let (mut state, mut rx) = connected_state_with_manager();
        let ctx = egui::Context::default();
        for (domain, action) in [
            ("resources", "clean_scratch"),
            ("resources", "stop_process"),
            ("resources", "compact_database"),
            ("ports", "forward"),
            ("ports", "reverse"),
            ("ports", "stop_forward"),
            ("layout", "close_tab"),
            ("browser", "close"),
            ("subscriptions", "switch"),
            ("views", "archive"),
            ("views", "arena_launch"),
            ("views", "board_post"),
        ] {
            for dry in [false, true] {
                let req = request(json!({"domain":domain,"action":action,"confirm":dry,"dryRun":dry}));
                assert!(!state.apply_manager_action(&ctx, &req));
                assert_eq!(response(&mut rx)["ok"], false);
                assert!(state.manager.pending_surface.is_empty());
            }
        }
        for kind in ["archive_agents", "cancel_agents", "port_forward", "close_tab"] {
            let raw = ManagerUiAction {
                kind: kind.into(),
                ..request(json!({"action":"stop"}))
            };
            assert!(!state.apply_manager_action(&ctx, &raw));
        }
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn manager_microvm_config_is_atomic_and_inspection_reports_smolvm() {
        let (mut state, mut rx) = connected_state_with_manager();
        let ctx = egui::Context::default();
        let configure = |patch| request(json!({"domain":"microvm","action":"configure","settings":patch}));
        let mut patch = json!({"enabled":true, "persistent":true, "image":"guest",
            "network":"offline", "mount":"read-only", "cpus":4, "memoryMiB":4096, "diskGiB":12,
            "guestCommand":["opencode","run","--"]});
        assert!(state.apply_manager_action(&ctx, &configure(patch.clone())));
        patch.as_object_mut().unwrap().remove("guestCommand");
        patch["guestCommandConfigured"] = json!(true);
        assert_eq!(response(&mut rx)["data"]["settings"], patch);
        let saved = state.config.microvm.clone();
        for bad in [
            json!({"enabled":false,"cpus":0}), json!({"memoryMiB":-1}), json!({"diskGiB":129}),
            json!({"mount":"rw"}), json!({"network":"public"}), json!({"image":"--net"}),
            json!({"backend":"custom"}), json!({"backend":"other"}), json!({"harness":"host"}),
            json!({"persistent":42}), json!({"backend":"tart"}), json!({}),
        ] {
            assert!(!state.apply_manager_action(&ctx, &configure(bad)));
            assert_eq!(response(&mut rx)["ok"], false);
            assert_eq!(state.config.microvm, saved);
        }
        let inspect = request(json!({"domain":"microvm","action":"inspect"}));
        assert!(state.apply_manager_action(&ctx, &inspect));
        let pending = state.manager.pending_microvm.as_ref().unwrap();
        pending.wait_for_test();
        state.finish_manager_microvm(&ctx);
        let reply = response(&mut rx);
        assert_eq!(reply["data"]["settings"], patch);
        assert_eq!(reply["data"]["runtimes"].as_array().unwrap().len(), 1);
        assert_eq!(reply["data"]["runtimes"][0]["backend"], "smolVm");
        let checks = reply["data"]["setup"]["checks"].as_array().unwrap();
        assert_eq!(checks.iter().map(|c| c["id"].as_str().unwrap()).collect::<Vec<_>>(),
            ["binary", "runtime", "virtualization", "permission"]);
        assert_eq!(checks[3]["status"], "unknown");
        assert!(reply["data"]["setup"]["install"].is_null());
        state.daemon_url = "wss://remote.test/ws".into();
        assert!(!state.apply_manager_action(&ctx, &configure(json!({"enabled":false}))));
        assert_eq!(response(&mut rx)["ok"], false);
        assert_eq!(state.config.microvm, saved);
    }

    #[test]
    fn manager_lists_saved_host_presence_without_credentials() {
        let (mut state, mut rx) = connected_state_with_manager();
        let ctx = egui::Context::default();
        state.config.hosts = vec![
            crate::config::SavedHost {
                id: "local".into(), label: "Local".into(), ws_url: state.daemon_url.clone(),
                password: Some("hidden".into()), ..Default::default()
            },
            crate::config::SavedHost {
                id: "remote".into(), label: "Remote".into(), ws_url: "wss://remote.test".into(),
                server_id: Some("remote-server".into()), ..Default::default()
            }
        ];
        state.host_presence.insert("remote-server".into(), crate::protocol::HostStatus::Connecting);
        assert!(state.apply_manager_action(&ctx, &request(json!({"domain":"system","action":"hosts"}))));
        let hosts = response(&mut rx);
        assert_eq!(hosts["data"]["hosts"], json!([
            {"id":"local","label":"Local","current":true,"status":"Online"},
            {"id":"remote","label":"Remote","current":false,"status":"Connecting"}
        ]));
        for (confirm, dry_run) in [(false, false), (true, true)] {
            assert!(!state.apply_manager_action(&ctx, &request(json!({
                "domain":"system","action":"switch_host","hostId":"remote","confirm":confirm,"dryRun":dry_run
            }))));
            assert_eq!(response(&mut rx)["ok"], false);
            assert!(rx.try_recv().is_err());
        }
    }

    #[test]
    fn manager_qos_log_filters_before_limiting_and_restore_raises_priority() {
        use crate::processes::qos::{DecisionKind, QosEvent};
        let (mut state, mut rx) = connected_state_with_manager();
        let ctx = egui::Context::default();
        state.connection = ConnectionState::Connected(crate::protocol::ServerInfo {
            hostname: state.processes.hostname().into(), ..Default::default()
        });
        state.agents.insert("a".into(), crate::state::AgentEntry::from_snapshot(
            AgentSnapshot { id: "a".into(), ..Default::default() }, None));
        state.config.experimental_resource_qos = true;
        state.config.auto_optimize = true;
        state.processes.qos.headroom = Some("pressure sample".into());
        state.processes.qos.throttled.insert("a".into());
        for (timestamp, kind) in [
            (3, DecisionKind::Skipped), (2, DecisionKind::Throttled), (1, DecisionKind::Throttled)
        ] {
            state.processes.qos.recent.push_back(QosEvent {
                timestamp, kind, agent: Some("a".into()), trigger: "pressure".into(),
                action: "set priority".into(), measurement: None, detail: None,
            });
        }
        let log = request(json!({"domain":"resources","action":"qos_log","outcome":"throttled","limit":1}));
        assert!(state.apply_manager_action(&ctx, &log));
        let result = response(&mut rx);
        assert_eq!(result["data"]["decisions"].as_array().unwrap().len(), 1);
        assert_eq!(result["data"]["decisions"][0]["timestamp"], 2);
        assert_eq!(result["data"]["pressure"], "pressure sample");
        let restore = request(json!({"domain":"resources","action":"qos_restore","agentId":"a","confirm":true}));
        assert!(state.apply_manager_action(&ctx, &restore));
        assert_eq!(response(&mut rx)["data"]["priority"], "high");
        assert_eq!(state.config.agent_priorities["a"], crate::processes::qos::Priority::High);
    }

    #[test]
    fn manager_resources_watch_replies_with_live_values_and_gates_only_qos() {
        let (mut state, mut rx) = connected_state_with_manager();
        let ctx = egui::Context::default();
        state.connection = ConnectionState::Connected(crate::protocol::ServerInfo {
            hostname: state.processes.hostname().into(), ..Default::default()
        });
        state.agents.insert("a".into(), crate::state::AgentEntry::from_snapshot(
            AgentSnapshot { id: "a".into(), ..Default::default() }, None));
        state.processes.snapshot.cores = 4;
        state.processes.snapshot.space = Some(crate::processes::DiskSpace { total: 100, free: 30 });
        state.manager.watched = true;
        let send = |state: &mut AppState, rx: &mut _, mut p: Value| {
            p["domain"] = json!("resources");
            state.handle_manager_event(state.manager.watch, Ok(json!({"type":"action","action":request(p)})));
            state.sync_manager(&ctx);
            response(rx)
        };
        let summary = send(&mut state, &mut rx, json!({"action":"summary"}));
        assert_eq!(summary["data"]["cores"], 4);
        assert_eq!(summary["data"]["disk"]["used"], 70);
        assert_eq!(summary["data"]["experimentalResourceQos"], false);
        assert_eq!(summary["data"]["agents"][0]["priority"], "normal");
        let change = json!({"action":"set_agent_priority","agentId":"a","priority":"low","confirm":true});
        for input in [change.clone(), json!({"action":"set_auto_optimize","enabled":true,"confirm":true})] {
            let reply = send(&mut state, &mut rx, input);
            assert_eq!(reply["ok"], false);
            assert!(reply["message"].as_str().unwrap().contains("Experimental"));
        }
        assert!(state.config.agent_priorities.is_empty());
        assert_eq!(send(&mut state, &mut rx, json!({"action":"refresh"}))["ok"], true);
        state.config.experimental_resource_qos = true;
        assert_eq!(send(&mut state, &mut rx, change)["ok"], true);
        assert_eq!(send(&mut state, &mut rx, json!({"action":"inspect"}))["data"]["agents"][0]["priority"], "low");
        assert_eq!(send(&mut state, &mut rx, json!({"action":"set_auto_optimize","enabled":true,"confirm":true}))["ok"], true);
        assert!(state.processes.qos_key.is_some());
        assert!(!state.processes.qos_restore_requested());
        state.config.experimental_resource_qos = false;
        state.sync_resource_qos(&ctx);
        assert!(!state.config.auto_optimize);
        assert!(state.processes.qos_key.is_none());
        assert!(state.processes.qos_restore_requested());
        for input in [
            json!({"action":"set_cpu_limit","percent":0,"confirm":true}),
            json!({"action":"set_cpu_limit","percent":null,"confirm":true}),
            json!({"action":"set_disk_limit","diskMode":"bad","confirm":true}),
            json!({"action":"compact_database","mode":"vacuum","confirm":true}),
        ] { assert_eq!(send(&mut state, &mut rx, input)["ok"], false); }
    }

    #[test]
    fn manager_resources_protects_daemon_manager_parents_and_reused_pids() {
        use crate::processes::{Owner, ProcessInfo};
        let (mut state, mut rx) = connected_state_with_manager();
        let ctx = egui::Context::default();
        state.connection = ConnectionState::Connected(crate::protocol::ServerInfo {
            hostname: state.processes.hostname().to_owned(), ..Default::default()
        });
        state.manager.agent_id = Some("mgr".into());
        let owner = |id: &str| Owner::Agent { id: id.into(), cwd: None, workspace: None };
        let process = |pid, parent, owner| ProcessInfo {
            pid, parent, owner, started: 99, started_at: 0, name: "test".into(), args: String::new(),
            live_cwd: None, cpu: 0., memory: 0, disk: Default::default(), net: Default::default(),
            gpu: 0., vram: 0, listening_ports: vec![], active_connections: vec![], open_scratch_paths: vec![],
            threads: 1, open_fds: 0,
        };
        state.processes.snapshot.processes = vec![
            process(11, 1, Owner::Paseo), process(12, 11, owner("a")),
            process(13, 12, owner("mgr")), process(14, 11, owner("a")),
        ];
        for (pid, started) in [(11, "99"), (12, "99"), (13, "99"), (14, "98"), (15, "99")] {
            assert!(!state.apply_manager_action(&ctx, &request(json!({
                "domain":"resources","action":"stop_process","pid":pid,"started":started,"confirm":true
            }))));
            assert_eq!(response(&mut rx)["ok"], false);
            assert!(!state.manager.resources.confirming());
        }
        assert!(state.apply_manager_action(&ctx, &request(json!({
            "domain":"resources","action":"stop_process","pid":14,"started":"99","confirm":true
        }))));
        assert_eq!(response(&mut rx)["data"]["awaitingWindowConfirmation"], true);
        state.manager.disconnect();
        assert!(!state.manager.resources.confirming());
    }

    #[test]
    fn manager_resources_cleanup_only_offers_a_matching_scratch_file() {
        let (mut state, mut rx) = connected_state_with_manager();
        let ctx = egui::Context::default();
        state.connection = ConnectionState::Connected(crate::protocol::ServerInfo {
            hostname: state.processes.hostname().to_owned(), ..Default::default()
        });
        let path = "/repo/.scratch/test.log";
        let mut entry = crate::scratch::unlinked(path, 40, None);
        entry.born = 10;
        state.scratch.set(crate::scratch::Listing { entries: vec![entry], ..Default::default() }, &[]);
        for (target, born, ok) in [("/tmp/other", 10, false), (path, 9, false), (path, 10, true)] {
            let input = request(json!({"domain":"resources","action":"clean_scratch",
                "path":target,"born":born,"confirm":true}));
            assert_eq!(state.apply_manager_action(&ctx, &input), ok);
            assert_eq!(response(&mut rx)["ok"], ok);
            assert_eq!(state.manager.resources.confirming(), ok);
        }
    }

    #[test]
    fn manager_surface_keeps_browser_links_in_app() {
        for url in [
            "javascript:alert(1)",
            "file:///tmp/a",
            "data:,x",
            "https://a:b@example.org",
            "example.org",
            "https://a\nb",
            "mailto:user@example.org",
        ] {
            assert!(surface::web_url(&json!({"url":url})).is_err(), "{url}");
        }
        let ctx = egui::Context::default();
        let url = surface::web_url(&json!({"url":"https://example.org/a"})).unwrap();
        let previous = crate::browser::link_open_target(&ctx);
        surface::open_web(&ctx, &url).unwrap();
        assert_eq!(
            crate::browser::take_pending_open_in_paseo_browser(&ctx),
            Some(url)
        );
        assert_eq!(crate::browser::link_open_target(&ctx), previous);
    }

    #[test]
    fn manager_surface_projects_only_subscription_summary_fields() {
        let summary = surface::account_summary(json!({
            "accounts":[{"id":"work","auth":"secret","api":{"key":"secret"},"email":"secret",
                "usage":{"windows":[{"usedPercent":51.0,"label":"weekly"}],"error":"secret"}}],
            "agents":[{"agentId":"a","accountId":"work","pinned":true,"selectionReason":"secret"}],
            "extraCredentials":"secret","routingStrategy":"balanced"
        }))
        .unwrap();
        assert!(!summary.to_string().contains("secret"));
        assert_eq!(summary["accounts"][0]["windows"][0]["usedPercent"], 51.0);
        assert_eq!(summary["agents"][0]["accountId"], "work");
        assert_eq!(summary["strategy"], "balanced");
    }

    #[test]
    fn manager_surface_targets_workspace_files_and_sweep_without_touching_manager() {
        let (mut state, mut rx) = connected_state_with_manager();
        let ctx = egui::Context::default();
        for id in ["home", "quiet", "later"] {
            state.workspaces.insert(
                id.into(),
                crate::protocol::WorkspaceDescriptor {
                    id: id.into(),
                    name: id.into(),
                    workspace_directory: Some("/repo".into()),
                    ..Default::default()
                },
            );
        }
        state.manager.workspace_id = Some("home".into());
        state.selected_workspace_id = Some("home".into());
        let mut act = |state: &mut AppState, p| {
            state.apply_manager_action(&ctx, &request(p));
            response(&mut rx)
        };
        assert_eq!(
            act(
                &mut state,
                json!({"domain":"views","action":"archive","workspaceId":"home","confirm":true})
            )["ok"],
            false
        );
        assert!(state.loss_question.is_none());
        for (decision, id) in [("keep", "quiet"), ("snooze", "later")] {
            assert_eq!(
                act(
                    &mut state,
                    json!({"domain":"views","action":decision,"workspaceId":id})
                )["ok"],
                true
            );
            assert!(state.sweep_later.contains_key(id));
        }
        assert!(state.sweep_later["quiet"] > state.sweep_later["later"]);
        assert_eq!(
            act(
                &mut state,
                json!({"domain":"views","action":"explorer","tab":"git"})
            )["ok"],
            true
        );
        assert_eq!(state.explorer.active_tab, ExplorerTab::Changes);
        for path in ["/outside", "..\\outside", "../outside", "C:/outside"] {
            assert_eq!(
                act(
                    &mut state,
                    json!({"domain":"views","action":"open_file","path":path})
                )["ok"],
                false
            );
        }
        assert_eq!(
            act(
                &mut state,
                json!({"domain":"views","action":"open_file","path":"src/lib.rs","line":27})
            )["ok"],
            true
        );
        assert_eq!(
            state.explorer.preview_highlight_line,
            Some(("src/lib.rs".into(), 27))
        );
        assert_eq!(state.explorer.active_tab, ExplorerTab::Files);
        assert_eq!(
            crate::ui::ping::active_target(&ctx).as_deref(),
            Some("workspace.home")
        );
    }

    #[test]
    fn open_manager_beside_waits_for_a_new_agent_snapshot() {
        let (mut state, mut rx) = connected_state_with_manager();
        let ctx = egui::Context::default();
        let insert_agent = |state: &mut AppState, id: &str| {
            let agent = AgentSnapshot { id: id.into(), ..Default::default() };
            state.agents.insert(id.into(), crate::state::AgentEntry::from_snapshot(agent, None));
        };
        insert_agent(&mut state, "project-chat");
        state.select_agent("project-chat".into());
        state.open_manager_beside();
        let call = state.manager.ensure_call().unwrap();
        state.handle_manager_call_answered(
            &ctx,
            "manager.ensure_agent",
            call,
            Ok(json!({"agentId": "manager", "created": true})),
        );
        assert!(std::iter::from_fn(|| rx.try_recv().ok()).any(|cmd|
            matches!(cmd, UiCommand::FetchAgent { agent_id } if agent_id == "manager")
        ));
        assert!(state.split_layout.is_none());

        insert_agent(&mut state, "manager");
        state.finish_manager_chat_split(&ctx);
        assert!(state.is_manager_chat_selected());
        assert_eq!(state.split_visible_agents(), ["project-chat", "manager"]);
    }

    #[test]
    fn only_the_row_of_the_manager_is_selected_while_its_chat_is_open() {
        let (mut state, _) = connected_state_with_manager();
        for (id, workspace) in [("manager", "home"), ("project-chat", "project")] {
            let agent = AgentSnapshot {
                id: id.into(),
                workspace_id: Some(workspace.into()),
                ..Default::default()
            };
            state.agents.insert(id.into(), crate::state::AgentEntry::from_snapshot(agent, None));
        }
        state.workspaces.insert("project".into(), crate::protocol::WorkspaceDescriptor {
            id: "project".into(),
            name: "acme-web".into(),
            ..Default::default()
        });
        state.set_manager_agent_id(Some("manager".into()));
        state.rebuild_sorted_workspaces();
        let ctx = egui::Context::default();
        ctx.set_fonts(crate::theme::fonts_of(false));
        ctx.enable_accesskit();
        let mut tree = crate::sidebar_tree::SidebarTree::default();
        let mut selected_rows = |state: &mut AppState| {
            let mut update = None;
            for _ in 0..2 {
                state.changes.everything();
                let input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(300.0, 800.0))),
                    ..Default::default()
                };
                let mut out = ctx.run_ui(input, |ui| crate::ui::sidebar::show_sidebar(ui, state, &mut tree, true));
                out.textures_delta.clear();
                update = out.platform_output.accesskit_update.take();
            }
            let is_on = Some(egui::accesskit::Toggled::True);
            let mut names: Vec<String> = update
                .unwrap()
                .nodes
                .iter()
                .filter(|(_, node)| node.toggled() == is_on || node.is_selected() == Some(true))
                .filter_map(|(_, node)| node.label().map(str::to_owned))
                .filter(|name| name.contains("pinned assistant") || name.contains("acme-web"))
                .collect();
            names.dedup();
            names
        };
        state.select_agent("project-chat".into());
        let rows = selected_rows(&mut state);
        assert!(rows.len() == 1 && rows[0].contains("acme-web"), "{rows:?}");
        state.open_manager_chat();
        assert_eq!(state.selected_workspace_id.as_deref(), Some("project"));
        let rows = selected_rows(&mut state);
        assert!(rows.len() == 1 && rows[0].contains("pinned assistant"), "{rows:?}");
    }

    #[test]
    fn pinned_manager_stays_out_of_project_tabs_and_agent_counts() {
        let (mut state, _) = connected_state_with_manager();
        for (id, workspace) in [("manager", "legacy"), ("legacy-chat", "legacy"), ("project-chat", "project")] {
            let agent = AgentSnapshot {
                id: id.into(),
                workspace_id: Some(workspace.into()),
                ..Default::default()
            };
            state.agents.insert(id.into(), crate::state::AgentEntry::from_snapshot(agent, None));
            state.open_tabs.push(id.into());
        }
        for id in ["legacy", "project"] {
            state.workspaces.insert(id.into(), crate::protocol::WorkspaceDescriptor {
                id: id.into(),
                name: id.into(),
                ..Default::default()
            });
        }
        state.config.sidebar_show_agents = true;
        state.set_manager_agent_id(Some("manager".into()));
        assert_eq!(state.workspace_agents("legacy"), ["legacy-chat"]);
        let mut tree = crate::sidebar_tree::SidebarTree::default();
        tree.ensure_fresh(&state, true);
        use crate::sidebar_tree::SidebarRowKind;
        assert!(tree.rows().iter().any(|row| matches!(&row.kind,
            SidebarRowKind::Workspace { workspace_id, agent_count: 1, .. } if workspace_id == "legacy"
        )));
        assert!(!tree.rows().iter().any(|row| matches!(&row.kind,
            SidebarRowKind::Agent { agent_id, .. } if agent_id == "manager"
        )));
        state.select_agent("project-chat".into());

        state.open_manager_chat();
        assert!(state.is_manager_chat_selected());
        assert_eq!(state.selected_workspace_id.as_deref(), Some("project"));
        assert_eq!(state.visual_workspace_tabs(), ["project-chat"]);

        state.select_agent("legacy-chat".into());
        state.open_manager_beside();
        assert!(state.is_manager_chat_selected());
        assert_eq!(state.split_visible_agents(), ["legacy-chat", "manager"]);
        assert_eq!(state.visual_workspace_tabs(), ["legacy-chat"]);
        assert_eq!(state.agent_for_workspace("legacy").as_deref(), Some("legacy-chat"));

        state.set_manager_pinned(false);
        assert_eq!(state.workspace_agents("legacy").len(), 2);
        assert_eq!(state.visual_workspace_tabs().len(), 2);
    }

    #[test]
    fn manager_split_actions_open_a_closed_chat_beside_manager() {
        let ctx = egui::Context::default();
        for (kind, payload, axis) in [
            ("split_pane", json!({"agentId":"checkout"}), SplitAxis::Horizontal),
            ("surface", json!({"domain":"layout","action":"split_right","agentId":"checkout","workspaceId":"shop"}), SplitAxis::Horizontal),
            ("surface", json!({"domain":"layout","action":"split_down","agentId":"checkout","workspaceId":"shop"}), SplitAxis::Vertical),
        ] {
            let (mut state, _) = connected_state_with_manager();
            for (id, workspace_id) in [("manager", "home"), ("checkout", "shop")] {
                let agent = AgentSnapshot {
                    id: id.into(),
                    status: "idle".into(),
                    workspace_id: Some(workspace_id.into()),
                    ..Default::default()
                };
                state.agents.insert(id.into(), crate::state::AgentEntry::from_snapshot(agent, None));
            }
            state.workspaces.insert("shop".into(), Default::default());
            state.set_manager_agent_id(Some("manager".into()));
            state.selected_workspace_id = Some("shop".into());
            state.open_manager_chat();
            assert_eq!(state.selected_workspace_id.as_deref(), Some("shop"));
            state.closed_tabs.insert("checkout".into());
            let action = ManagerUiAction { id: "split".into(), kind: kind.into(), payload };
            assert!(state.apply_manager_action(&ctx, &action));

            let layout = state.split_layout.as_ref().unwrap();
            assert!(matches!(&layout.root, crate::tabs_layout::SplitNode::Split { axis: actual, .. } if *actual == axis));
            assert_eq!(layout.pane_ids().len(), 2);
            assert!(layout.pane_for_agent("manager").is_some());
            assert!(layout.pane_for_agent("checkout").is_some());
            assert_eq!(state.selected_agent_id.as_deref(), Some("checkout"));
            assert!(!state.closed_tabs.contains("checkout"));
            assert_eq!(state.visual_workspace_tabs(), ["checkout"]);

            assert!(state.apply_manager_action(&ctx, &action));
            assert_eq!(state.split_layout.as_ref().unwrap().pane_ids().len(), 2);
        }
    }

    #[test]
    fn manager_loads_a_chat_missing_from_the_window_before_splitting() {
        let (mut state, mut rx) = connected_state_with_manager();
        let ctx = egui::Context::default();
        state.agents.insert("manager".into(), crate::state::AgentEntry::from_snapshot(
            AgentSnapshot { id: "manager".into(), ..Default::default() }, None,
        ));
        state.select_agent("manager".into());
        let action = request(json!({"domain":"layout","action":"split_right","agentId":"older"}));
        assert!(state.apply_manager_action(&ctx, &action));
        assert!(std::iter::from_fn(|| rx.try_recv().ok()).any(|cmd|
            matches!(cmd, UiCommand::FetchAgent { agent_id } if agent_id == "older")
        ));
        assert!(state.split_layout.is_none());
        state.agents.insert("older".into(), crate::state::AgentEntry::from_snapshot(
            AgentSnapshot { id: "older".into(), ..Default::default() }, None,
        ));
        state.finish_manager_chat_split(&ctx);
        assert_eq!(response(&mut rx)["ok"], true);
        assert_eq!(state.split_visible_agents(), vec!["manager", "older"]);
    }

    #[test]
    fn manager_surface_groups_tabs_maximizes_swaps_and_unsplits() {
        let (mut state, mut rx) = connected_state_with_manager();
        let ctx = egui::Context::default();
        for id in ["a", "b"] {
            let agent = AgentSnapshot {
                id: id.into(),
                status: "idle".into(),
                ..Default::default()
            };
            state
                .agents
                .insert(id.into(), crate::state::AgentEntry::from_snapshot(agent, None));
            state.open_tabs.push(id.into());
        }
        state.selected_agent_id = Some("a".into());
        let mut act = |state: &mut AppState, mut p: Value| {
            p["domain"] = json!("layout");
            state.apply_manager_action(&ctx, &request(p));
            response(&mut rx)
        };
        let group = act(
            &mut state,
            json!({"action":"group","agentIds":["a","b"],"name":"Pair"}),
        );
        let id = group["data"]["groupId"].as_str().unwrap();
        assert_eq!(state.tab_groups.get(id).unwrap().members.len(), 2);
        assert_eq!(
            act(
                &mut state,
                json!({"action":"rename_group","groupId":id,"name":"Pair 2"})
            )["ok"],
            true
        );
        assert_eq!(state.tab_groups.get(id).unwrap().name, "Pair 2");
        assert_eq!(
            act(&mut state, json!({"action":"split_down","agentId":"b"}))["ok"],
            true
        );
        let ids = state.split_layout.as_ref().unwrap().pane_ids();
        assert_eq!(ids.len(), 2);
        assert_eq!(act(&mut state, json!({"action":"maximize"}))["ok"], true);
        assert!(state.is_split_pane_maximized());
        act(&mut state, json!({"action":"maximize"}));
        assert_eq!(
            act(
                &mut state,
                json!({"action":"swap","paneId":ids[0],"targetPaneId":ids[1]})
            )["ok"],
            true
        );
        assert_eq!(act(&mut state, json!({"action":"unsplit"}))["ok"], true);
        assert!(state.split_layout.is_none());
    }

    #[test]
    fn manager_board_post_correlates_reply_and_leaves_drafts_alone() {
        let (mut state, mut rx) = connected_state_with_manager();
        let ctx = egui::Context::default();
        if let ConnectionState::Connected(info) = &mut state.connection {
            info.features.workspace_board = true;
        }
        state.workspaces.insert("ws".into(), Default::default());
        state.board.drafts.entry("ws".into()).or_default().text = "unsent".into();
        let post = request(
            json!({"domain":"views","action":"board_post","workspaceId":"ws","text":"hello","confirm":true}),
        );
        assert!(state.apply_manager_action(&ctx, &post));
        let UiCommand::PluginCall {
            plugin_id,
            method,
            input,
            call,
        } = rx.try_recv().unwrap()
        else {
            panic!()
        };
        assert_eq!(plugin_id, crate::board::PLUGIN);
        assert_eq!(method, "post");
        assert_eq!(input["text"], "hello");
        assert!(rx.try_recv().is_err());
        assert!(state.manager_surface_call(&plugin_id, call));
        state.answer_manager_surface(&ctx, &method, call, Ok(json!({"post":{"id":12},"failed":[]})));
        assert_eq!(response(&mut rx)["data"]["postId"], 12);
        assert!(!state.manager_surface_call(&plugin_id, call));
        assert_eq!(state.board.drafts["ws"].text, "unsent");
    }

    #[test]
    fn manager_system_filters_plugins_and_excludes_secrets() {
        let (mut state, mut rx) = connected_state_with_manager();
        let ctx = egui::Context::default();
        state.plugins.push(crate::plugins::PluginListItem {
            id: "demo".into(),
            name: Some("Demo package".into()),
            status: "running".into(),
            remote: Some("secret".into()),
            error: Some("secret".into()),
            ..Default::default()
        });
        let req = request(json!({"domain":"system","action":"plugins","query":"PACKAGE"}));
        assert!(state.apply_manager_action(&ctx, &req));
        let result = response(&mut rx);
        assert_eq!(result["data"]["plugins"][0]["id"], "demo");
        assert!(!result.to_string().contains("secret"));
        let req = request(json!({"domain":"system","action":"diagnostics"}));
        assert!(state.apply_manager_action(&ctx, &req));
        let result = response(&mut rx);
        assert_eq!(result["data"]["connected"], true);
        assert!(matches!(
            result["data"]["runtime"].as_str(),
            Some("Standard Paseo" | "hexu")
        ));
    }

    #[test]
    fn manager_ports_refuse_unknown_ids_and_invalid_ports() {
        let (mut state, mut rx) = connected_state_with_manager();
        let ctx = egui::Context::default();
        for action in ["open_port", "stop_forward", "forward", "reverse"] {
            let req = request(
                json!({"domain":"ports","action":action,"forwardId":99,"remotePort":65536,"localPort":0,"confirm":true}),
            );
            assert!(!state.apply_manager_action(&ctx, &req));
            assert_eq!(response(&mut rx)["ok"], false);
        }
        let req = request(json!({"domain":"ports","action":"list_ports"}));
        assert!(state.apply_manager_action(&ctx, &req));
        assert_eq!(response(&mut rx)["data"]["ports"], json!([]));
    }

    #[test]
    fn manager_terminal_respects_renderer_and_quick_visibility() {
        let (mut state, mut rx) = connected_state_with_manager();
        let ctx = egui::Context::default();
        state.workspaces.insert(
            "home".into(),
            crate::protocol::WorkspaceDescriptor {
                id: "home".into(),
                workspace_directory: Some("/repo".into()),
                ..Default::default()
            },
        );
        state.selected_workspace_id = Some("home".into());
        for open in [true, true, false] {
            let req = request(json!({"domain":"terminal","action":"quick","open":open}));
            state.apply_manager_action(&ctx, &req);
            assert_eq!(response(&mut rx)["ok"], cfg!(hexu_ui_ghostty));
            assert_eq!(state.quick_terminal.open_id().is_some(), open && cfg!(hexu_ui_ghostty));
        }
    }

    #[test]
    fn manager_subscriptions_preserves_public_errors_and_fallbacks() {
        let (mut state, mut rx) = connected_state_with_manager();
        let ctx = egui::Context::default();
        state.plugins.push(crate::plugins::PluginListItem {
            id: "paseo-subscriptions".into(),
            enabled: true,
            status: "running".into(),
            ..Default::default()
        });
        let switch = json!({"domain":"subscriptions","action":"switch","accountId":"work","confirm":true});
        let list = json!({"domain":"subscriptions","action":"list"});
        let mut answer = |payload, expected_method, result| {
            assert!(state.apply_manager_action(&ctx, &request(payload)));
            let UiCommand::PluginCall { method, call, .. } = rx.try_recv().unwrap() else {
                panic!("Missing subscription plugin call");
            };
            assert_eq!(method, expected_method);
            state.answer_manager_surface(&ctx, &method, call, result);
            let reply = response(&mut rx);
            assert_eq!(reply["ok"], false);
            reply["message"].as_str().unwrap().to_owned()
        };
        for (raw, message) in [
            (
                "opaque-label is disabled. Enable it before making it the default.\n    at setDefault (/opt/paseo/service.ts:7034:17)",
                "The account is disabled. Enable it before making it the default.",
            ),
            (
                "\x1b[31mHTTP 401\x1b[0m\nAuthorization: Bearer opaque-value\nSet-Cookie: sid=private",
                "HTTP 401",
            ),
            ("Provider refused opaque-credential.", "Plugin request failed."),
            ("    \n    at switch (/opt/paseo/service.ts:1:2)", "Plugin request failed."),
        ] {
            assert_eq!(
                answer(switch.clone(), "subscriptions.accounts.default", Err(raw.into())),
                message,
            );
        }
        for (failed, message) in [
            (
                json!([{"error": "Provider refused opaque-credential."},
                       {"error": "Switch cooldown active; retry in 45s."}]),
                "Switch cooldown active; retry in 45s.",
            ),
            (json!([{"error": "   "}]), "Some account changes failed."),
        ] {
            assert_eq!(
                answer(switch.clone(), "subscriptions.accounts.default", Ok(json!({"failed": failed}))),
                message,
            );
        }
        let offline = "Plugin is not available: paseo-subscriptions";
        assert_eq!(
            answer(list, "subscriptions.state", Err(offline.into())),
            offline,
        );
    }
}
