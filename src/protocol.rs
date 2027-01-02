#![allow(dead_code)]

#[path = "line_diff.rs"]
pub(crate) mod line_diff;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// What a workspace goes by in the sidebar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkspaceNames {
    #[default]
    Title,
    /// The title where there is no branch.
    Branch,
}

#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerFeatures {
    #[serde(default)]
    pub mcp_lifecycle: bool,
    #[serde(default)]
    pub plugin_registry: bool,
    #[serde(default)]
    pub workspace_board: bool,
    #[serde(default)]
    pub workspace_board_pins: bool,
    #[serde(default)]
    pub workspace_board_threads: bool,
    #[serde(default)]
    pub plugin_source_installation: bool,
    #[serde(default)]
    pub plugin_source_updates: bool,
    #[serde(default)]
    pub plugin_subscriptions: bool,
    #[serde(default)]
    pub provider_switching: bool,
    #[serde(default)]
    pub imperative_provider_switch: bool,
    #[serde(default)]
    pub agent_message_queue: bool,
    #[serde(default)]
    pub steer_queue_crud: bool,
    #[serde(default)]
    pub agent_history_search: bool,
    #[serde(default)]
    pub search: SearchFeatures,
    #[serde(default)]
    pub agent_fork_context: bool,
    #[serde(default)]
    pub agent_detach: bool,
    #[serde(default)]
    pub agent_background_work: bool,
    #[serde(default)]
    pub agent_background_work_stop: bool,
    #[serde(default)]
    pub workspace_archive_undo: bool,
    #[serde(default)]
    pub workspace_archive_warnings: bool,
    #[serde(default)]
    pub skill_management: bool,
    #[serde(default)]
    pub terminal_create_with_id: bool,
    #[serde(default)]
    pub terminal_handoff: bool,
    #[serde(default, rename = "terminal-palette-ownership")]
    pub terminal_palette_ownership: bool,
    #[serde(default)]
    pub terminal_stream_resume: bool,
    #[serde(default)]
    pub speech_settings: bool,
    #[serde(default)]
    pub usage_setting: bool,
    #[serde(default)]
    pub metadata_generation_instructions: bool,
    #[serde(default)]
    pub lan_pairing: bool,
    #[serde(default)]
    pub connected_hosts: bool,
    #[serde(default)]
    pub relay_controls: bool,
    #[serde(default)]
    pub daemon_status_rpc: bool,
    #[serde(default)]
    pub daemon_accounts: bool,
    #[serde(default)]
    pub terminals_survive_restart: bool,
    #[serde(default)]
    pub agents_survive_restart: bool,
    #[serde(default)]
    pub import_session_search: bool,
    #[serde(default)]
    pub live_cli_sessions: bool,
    /// Options of a provider reach it as they are, and what would ask can be refused.
    #[serde(default)]
    pub tool_policy_evaluation: bool,
    /// Daemon supports `daemon.database.compact.request` maintenance RPC.
    #[serde(default)]
    pub database_compaction: bool,
    /// Daemon exposes `controls` + `options` and `provider.controls.list.request`.
    #[serde(default)]
    pub provider_option_controls: bool,
    #[serde(default)]
    pub async_questions: bool,
    /// Daemon supports `agent.config.apply.request`.
    #[serde(default)]
    pub agent_config_apply: bool,
    #[serde(default)]
    pub agent_profiles: bool,
    /// Daemon supports `network.tunnel.create_ticket.request` and binary TCP tunneling.
    #[serde(default)]
    pub network_tunnel: bool,
    /// Daemon supports reverse loopback listeners (`ReverseListen`) over network tunnels.
    #[serde(default)]
    pub reverse_network_tunnel: bool,
    /// Daemon supports `file.upload.request` + binary file transfer frames.
    #[serde(default)]
    pub uploaded_image_attachments: bool,
    /// Daemon supports opt-in cross-host clipboard sync (`clipboard.sync.publish` / `clipboard.sync.update`).
    #[serde(default)]
    pub clipboard_sync: bool,
    /// Daemon supports `fs.entry.create.request`, `fs.entry.rename.request` and `fs.entry.delete.request`.
    #[serde(default)]
    pub fs_entry_ops: bool,
    /// Daemon supports `fs.entry.duplicate.request`.
    #[serde(default)]
    pub fs_entry_duplicate: bool,
    /// Daemon supports `checkout.discard_changes.request`.
    #[serde(default)]
    pub checkout_discard_changes: bool,
    /// Daemon supports `workspace.mark_unread.request`.
    #[serde(default)]
    pub workspace_mark_unread: bool,
    #[serde(default, deserialize_with = "read_turbopaseo_version")]
    pub turbopaseo: u8,
}

#[derive(Clone, Copy, Debug, Default, Deserialize)]
pub struct SearchFeatures {
    #[serde(default)]
    pub transcripts: bool,
}

fn read_turbopaseo_version<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<u8, D::Error> {
    let version = Value::deserialize(deserializer)?;
    Ok(version.as_u64().and_then(|v| u8::try_from(v).ok()).unwrap_or_default())
}

fn read_server_features<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<ServerFeatures, D::Error> {
    Ok(Option::deserialize(deserializer)?.unwrap_or_default())
}

fn deserialize_present_option<'de, D>(deserializer: D) -> Result<Option<Option<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<String>::deserialize(deserializer).map(Some)
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AgentProfile {
    pub id: String,
    pub name: String,
    pub provider: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thinking_option_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system_prompt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub options: Option<serde_json::Map<String, Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub feature_values: Option<serde_json::Map<String, Value>>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl AgentProfile {
    pub fn options(&self) -> Option<&serde_json::Map<String, Value>> {
        self.options.as_ref().or(self.feature_values.as_ref())
    }
}

pub const LAUNCH_PROFILE_KEY: &str = "hexu-ui.launchProfile";
pub const CUA_PROFILE_KEY: &str = "cua-driver.enabled";

/// Daemon settings shown here. Absent fields are omitted.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct DaemonConfig {
    pub agent_profiles: Vec<AgentProfile>,
    pub git: Option<GitSettings>,
    pub usage: Option<UsageSettings>,
    pub enable_terminal_agent_hooks: Option<bool>,
    pub metadata_generation: Option<MetadataSettings>,
    pub worktrees: Option<WorktreeSettings>,
    pub tools: Option<ToolSettings>,
    /// Legacy browser tools setting (`daemon.browserTools.enabled`) kept for older configs/daemons.
    pub browser_tools: Option<BrowserToolsSettings>,
    pub auto_archive_after_merge: Option<bool>,
    pub idle_runtime_cleanup: Option<bool>,
    pub resume_on_startup: Option<bool>,
    pub resume_prompt: Option<String>,
    pub default_system_prompt: Option<bool>,
    pub append_system_prompt: Option<String>,
    /// Configured shell (`SHELL`) for launched agents: `None` if unsupported by daemon,
    /// `Some(None)` for the default, `Some(Some(path))` for an explicit shell.
    #[serde(deserialize_with = "deserialize_present_option")]
    pub agent_shell: Option<Option<String>>,
    /// Shell of agents while `agent_shell` is unset.
    pub default_agent_shell: Option<String>,
    /// Executable shells discovered on the daemon host.
    pub available_agent_shells: Option<Vec<String>>,
    pub features: Option<SpeechFeatures>,
    pub workspace_sandbox: Option<WorkspaceSandboxSettings>,
    #[serde(default)]
    pub env_overrides: BTreeMap<String, String>,
    /// What the host sets for each provider, passed on as it is written there.
    pub providers: Value,
}

/// The change that gives agents the browser tools, or takes them away. `has_legacy` is whether the
/// daemon has `browserTools`.
pub fn browser_tools_patch(on: bool, has_legacy: bool) -> Value {
    let mut patch = json!({ "tools": { "groups": { "browser": on } } });
    if has_legacy {
        patch["browserTools"] = json!({ "enabled": on });
    }
    patch
}

impl DaemonConfig {
    /// Folds legacy `browserTools.enabled` into `tools.groups.browser` when the newer field is absent.
    pub fn normalize(mut self) -> Self {
        if let Some(legacy_enabled) = self.browser_tools.and_then(|b| b.enabled) {
            let tools = self.tools.get_or_insert_with(ToolSettings::default);
            if tools.groups.browser.is_none() {
                tools.groups.browser = Some(legacy_enabled);
            }
        }
        self
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct BrowserToolsSettings {
    pub enabled: Option<bool>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct MetadataSettings {
    pub instructions: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct UsageSettings {
    pub enabled: Option<bool>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct GitSettings {
    pub max_processes_per_second: Option<u64>,
    pub max_process_concurrency: Option<u64>,
    pub use_ugit: Option<bool>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct WorktreeSettings {
    pub root: Option<String>,
    pub restart_required: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct WorkspaceSandboxSettings {
    pub mode: String,
    pub active_backend: Option<String>,
    pub enforces_resource_limits: Option<bool>,
    pub memory: Option<String>,
    pub swap: Option<String>,
    pub cpu: Option<String>,
    pub tasks: Option<u32>,
}

/// The tools that Paseo and its plugins give to agents.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ToolSettings {
    pub enabled: Option<bool>,
    pub groups: ToolGroups,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ToolGroups {
    pub orchestration: Option<bool>,
    pub schedules: Option<bool>,
    pub change_requests: Option<bool>,
    pub browser: Option<bool>,
}

/// Daemon speech and voice settings from `config.features`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SpeechFeatures {
    pub dictation: DictationFeatureSettings,
    pub voice_mode: VoiceModeFeatureSettings,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct DictationFeatureSettings {
    pub enabled: bool,
    pub stt: SpeechSttSettings,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct VoiceModeFeatureSettings {
    pub enabled: bool,
    pub stt: SpeechSttSettings,
    pub tts: SpeechTtsSettings,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SpeechSttSettings {
    pub provider: String,
    pub model: Option<String>,
    pub language: Option<String>,
    pub device: Option<String>,
    pub has_api_key: bool,
    pub base_url: Option<String>,
    pub has_custom_base_url: Option<bool>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SpeechTtsSettings {
    pub provider: String,
    pub model: Option<String>,
    pub has_api_key: bool,
    pub base_url: Option<String>,
    pub has_custom_base_url: Option<bool>,
    pub voice: Option<String>,
}

/// A local sherpa-onnx speech model advertised by `speech.local_models.list.response`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LocalSpeechModel {
    pub id: String,
    /// `"stt"` or `"tts"`.
    pub kind: String,
    /// `"sherpa-onnx"` or `"transcribe-cpp"`.
    pub runtime: Option<String>,
    pub label: String,
    pub description: String,
    pub languages: Vec<String>,
    pub download_size_bytes: u64,
    pub is_default: bool,
    pub in_use: bool,
    /// `"installed" | "not_installed" | "downloading" | "extracting" | "failed"`.
    pub status: String,
    pub received_bytes: Option<u64>,
    pub total_bytes: Option<u64>,
    pub error: Option<String>,
}

impl LocalSpeechModel {
    pub fn is_busy(&self) -> bool {
        self.status == "downloading" || self.status == "extracting"
    }
}

/// Server info delivered upon successful `hello` handshake.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerInfo {
    #[serde(default)]
    pub server_id: String,
    #[serde(default)]
    pub hostname: String,
    #[serde(default)]
    pub version: String,
    #[serde(default, alias = "releaseTag", alias = "buildTag")]
    pub hexu_tag: Option<String>,
    #[serde(default)]
    pub machine_kind: Option<String>,
    #[serde(default)]
    pub desktop_managed: bool,
    #[serde(default)]
    pub password_configured: bool,
    #[serde(default, deserialize_with = "read_server_features")]
    pub features: ServerFeatures,
    #[serde(default)]
    pub tp3_shm: Option<Tp3ShmHint>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tp3ShmHint {
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub fd_pass: bool,
}

impl ServerInfo {
    pub fn wire_protocol_version(&self) -> u8 {
        crate::turbopaseo::negotiate_protocol_version(self.features.turbopaseo)
    }

    /// Non-empty hexu release or build tag reported by the daemon, if any.
    pub fn hexu_tag(&self) -> Option<&str> {
        self.hexu_tag
            .as_deref()
            .map(str::trim)
            .filter(|tag| !tag.is_empty())
    }

    /// Whether `server_info` identifies a hexu daemon build rather than stock Paseo.
    pub fn is_hexu_daemon(&self) -> bool {
        self.wire_protocol_version() > 0 || self.hexu_tag().is_some()
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectDescriptor {
    #[serde(default)]
    pub project_id: String,
    #[serde(default)]
    pub project_display_name: String,
    #[serde(default)]
    pub project_custom_name: Option<String>,
    #[serde(default)]
    pub project_icon_revision: Option<String>,
    #[serde(default)]
    pub project_custom_icon_revision: Option<String>,
    #[serde(default)]
    pub project_root_path: String,
    #[serde(default)]
    pub project_kind: Option<String>,
}

impl ProjectDescriptor {
    /// Whether worktrees can be made of it, as far as the daemon says.
    pub fn is_git(&self) -> bool {
        self.project_kind
            .as_deref()
            .is_none_or(|kind| kind == "git")
    }

    pub fn effective_name(&self) -> &str {
        self.project_custom_name
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&self.project_display_name)
    }

    pub fn icon_revision_key(&self) -> Option<String> {
        if let Some(rev) = self
            .project_icon_revision
            .as_deref()
            .filter(|r| !r.is_empty())
        {
            if rev == "none"
                || rev.starts_with("automatic:none:")
                || rev.starts_with("custom:none:")
            {
                return None;
            }
            return Some(rev.to_owned());
        }
        self.project_custom_icon_revision
            .as_deref()
            .filter(|r| !r.is_empty())
            .map(|r| format!("custom:{r}"))
    }

    pub fn has_icon(&self) -> bool {
        self.icon_revision_key().is_some()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectPlacement {
    #[serde(default)]
    pub project_key: Option<String>,
    #[serde(default)]
    pub project_name: Option<String>,
    #[serde(default)]
    pub workspace_name: Option<String>,
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub checkout: Option<Checkout>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceDiffStat {
    #[serde(default)]
    pub additions: usize,
    #[serde(default)]
    pub deletions: usize,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceDescriptor {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub project_display_name: Option<String>,
    #[serde(default)]
    pub project_custom_name: Option<String>,
    #[serde(default)]
    pub project_root_path: Option<String>,
    #[serde(default)]
    pub workspace_directory: Option<String>,
    #[serde(default)]
    pub worktree_slug: Option<String>,
    #[serde(default)]
    pub project_kind: Option<String>,
    #[serde(default)]
    pub workspace_kind: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub pinned_at: Option<String>,
    #[serde(default)]
    pub background: Option<bool>,
    #[serde(default)]
    pub archiving_at: Option<String>,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub activity_at: Option<String>,
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default)]
    pub updated_at: Option<String>,
    #[serde(default)]
    pub last_user_message_at: Option<String>,
    #[serde(default)]
    pub diff_stat: Option<WorkspaceDiffStat>,
    #[serde(default)]
    pub project: Option<ProjectPlacement>,
    /// Passed on to plugins as it came.
    #[serde(default)]
    pub git_runtime: Option<Value>,
    /// The forge that has the pull request. Daemons that leave it out only know GitHub.
    #[serde(default)]
    pub forge: Option<String>,
    /// What any forge reports about the branch, in spite of its name.
    #[serde(default)]
    pub github_runtime: Option<ForgeRuntime>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForgeRuntime {
    #[serde(default)]
    pub pull_request: Option<Box<PullRequest>>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequest {
    #[serde(default)]
    pub number: Option<u64>,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub base_ref_name: String,
    #[serde(default)]
    pub head_ref_name: String,
    #[serde(default)]
    pub is_merged: bool,
    #[serde(default)]
    pub is_draft: Option<bool>,
    #[serde(default)]
    pub mergeable: Option<String>,
    #[serde(default)]
    pub checks: Option<Vec<PullRequestCheck>>,
    /// All checks in one word, the only report of forges that do not list them.
    #[serde(default)]
    pub checks_status: Option<String>,
    #[serde(default)]
    pub review_decision: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestCheck {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub duration: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PullRequestState {
    Draft,
    Open,
    Merged,
    Closed,
}

impl PullRequestState {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Draft => "Draft",
            Self::Open => "Open",
            Self::Merged => "Merged",
            Self::Closed => "Closed",
        }
    }

    pub const fn is_unfinished(self) -> bool {
        matches!(self, Self::Draft | Self::Open)
    }
}

/// Completed and running PR checks, excluding skipped and cancelled checks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CheckTally {
    pub passed: usize,
    pub failed: usize,
    pub running: usize,
}

impl PullRequest {
    pub fn state(&self) -> PullRequestState {
        match self.state.to_ascii_lowercase().as_str() {
            _ if self.is_merged => PullRequestState::Merged,
            "merged" => PullRequestState::Merged,
            "open" | "opened" if self.is_draft == Some(true) => PullRequestState::Draft,
            "open" | "opened" => PullRequestState::Open,
            _ => PullRequestState::Closed,
        }
    }

    fn is_merge_request(&self) -> bool {
        self.url.contains("/merge_requests/")
    }

    pub fn noun(&self) -> &'static str {
        if self.is_merge_request() {
            "Merge request"
        } else {
            "Pull request"
        }
    }

    /// The number the forge gave it, which older daemons only have in the link.
    fn number(&self) -> Option<u64> {
        let from_link = || {
            let (_, rest) = ["/pull/", "/pulls/", "/merge_requests/"]
                .iter()
                .find_map(|s| self.url.split_once(s))?;
            rest.split(|c: char| !c.is_ascii_digit())
                .next()?
                .parse()
                .ok()
        };
        self.number.or_else(from_link)
    }

    /// `#12`, or `!12` on GitLab.
    pub fn name(&self) -> String {
        let sign = if self.is_merge_request() { '!' } else { '#' };
        self.number().map_or_else(
            || self.noun().to_owned(),
            |number| format!("{sign}{number}"),
        )
    }

    pub fn tally(&self) -> CheckTally {
        let mut tally = CheckTally::default();
        let single = self.checks_status.as_deref().unwrap_or_default();
        let listed = self.checks.as_deref().unwrap_or_default();
        let each = listed.iter().map(|check| check.status.as_str());
        let one = std::iter::once(single).filter(|_| listed.is_empty());
        for status in each.chain(one) {
            match status {
                "success" => tally.passed += 1,
                "failure" => tally.failed += 1,
                "skipped" | "cancelled" | "none" | "" => {}
                _ => tally.running += 1,
            }
        }
        tally
    }

    /// The checks, with what needs a look first.
    pub fn sorted_checks(&self) -> Vec<&PullRequestCheck> {
        let mut checks: Vec<_> = self.checks.iter().flatten().collect();
        checks.sort_by_key(|check| match check.status.as_str() {
            "failure" => 0,
            "success" => 2,
            "skipped" | "cancelled" => 3,
            _ => 1,
        });
        checks
    }
}

impl WorkspaceDescriptor {
    pub fn pull_request(&self) -> Option<&PullRequest> {
        self.github_runtime
            .as_ref()?
            .pull_request
            .as_deref()
            .filter(|pull| !pull.url.is_empty())
    }

    pub fn forge_name(&self) -> &str {
        match self.forge.as_deref().filter(|forge| !forge.is_empty()) {
            None | Some("github") => "GitHub",
            Some("gitlab") => "GitLab",
            Some("gitea") => "Gitea",
            Some("forgejo") => "Forgejo",
            Some("codeberg") => "Codeberg",
            Some(_) => "the web",
        }
    }

    pub fn directory(&self) -> &str {
        self.workspace_directory
            .as_deref()
            .filter(|s| !s.is_empty())
            .or_else(|| self.project_root_path.as_deref().filter(|s| !s.is_empty()))
            .unwrap_or("")
    }

    pub fn display_name(&self) -> &str {
        if let Some(t) = self
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != self.id)
        {
            return t;
        }
        let name = self.name.trim();
        if !name.is_empty() && name != self.id {
            return name;
        }
        if let Some(b) = self
            .branch
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != self.id)
        {
            return b;
        }
        self.directory()
            .rsplit(['/', '\\'])
            .find(|s| !s.is_empty())
            .filter(|s| *s != self.id)
            .unwrap_or_else(|| self.effective_project_name())
    }

    /// What the sidebar calls this workspace.
    pub fn sidebar_name(&self, names: WorkspaceNames) -> &str {
        let branch = self
            .branch
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        match names {
            WorkspaceNames::Branch => branch.unwrap_or_else(|| self.display_name()),
            WorkspaceNames::Title => self.display_name(),
        }
    }

    /// Whether this is the project's own checkout, which every project has under the same name.
    pub fn is_main(&self) -> bool {
        is_main_name(self.display_name())
    }

    /// Cross-project title, using the project name for its main workspace.
    pub fn title_across_projects(&self) -> &str {
        if self.is_main() {
            self.effective_project_name()
        } else {
            self.display_name()
        }
    }

    /// What a second line says below [`Self::title_across_projects`]: the name or the project.
    pub fn name_beside_title(&self) -> &str {
        if self.is_main() {
            self.display_name()
        } else {
            self.effective_project_name()
        }
    }

    /// Whether each word of a filter in lower case is in the name, the project or the branch.
    pub fn matches(&self, query: &str) -> bool {
        let texts = [
            self.display_name().to_ascii_lowercase(),
            self.effective_project_name().to_ascii_lowercase(),
            self.branch.as_deref().unwrap_or_default().to_ascii_lowercase(),
        ];
        query.split_whitespace().all(|word| texts.iter().any(|text| text.contains(word)))
    }

    /// The branch, when it adds something to the name.
    pub fn telling_branch(&self) -> Option<&str> {
        let branch = self.branch.as_deref().map(str::trim)?;
        let told = branch.is_empty() || branch == self.display_name() || is_main_name(branch);
        (!told).then_some(branch)
    }

    pub fn effective_project_name(&self) -> &str {
        self.project_custom_name
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                self.project_display_name
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
            })
            .or_else(|| {
                self.project
                    .as_ref()
                    .and_then(ProjectPlacement::effective_name)
            })
            .or_else(|| {
                self.project_root_path
                    .as_deref()
                    .or(self.workspace_directory.as_deref())
                    .and_then(|p| p.rsplit('/').find(|s| !s.is_empty()))
            })
            .unwrap_or("Workspace")
    }

    pub fn workspace_status(&self) -> AgentStatus {
        match self.status.as_str() {
            "needs_input" => AgentStatus::NeedsInput,
            "failed" => AgentStatus::Failed,
            "running" | "waiting" => AgentStatus::Running,
            "attention" => AgentStatus::Unread,
            _ => AgentStatus::Idle,
        }
    }

    pub fn is_pinned(&self) -> bool {
        self.pinned_at.as_deref().is_some_and(|s| !s.is_empty())
    }

    pub fn is_worktree(&self) -> bool {
        self.workspace_kind == "worktree"
    }
}

pub fn is_main_name(name: &str) -> bool {
    ["main", "master"]
        .iter()
        .any(|main| name.eq_ignore_ascii_case(main))
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Checkout {
    /// Main repository folder for secondary worktrees.
    #[serde(default)]
    pub main_repo_root: Option<String>,
}

impl ProjectPlacement {
    pub fn effective_name(&self) -> Option<&str> {
        self.project_name
            .as_deref()
            .or(self.name.as_deref())
            .filter(|s| !s.trim().is_empty())
    }
}

/// Daemon-reported mode or thinking level.
#[derive(Deserialize)]
struct RawChoice {
    #[serde(default)]
    id: String,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    icon: Option<String>,
    #[serde(default, rename = "colorTier")]
    color_tier: Option<String>,
    #[serde(default, rename = "permissionTier")]
    permission_tier: Option<String>,
    #[serde(default, rename = "isUnattended")]
    is_unattended: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(from = "RawChoice")]
pub struct AgentMode {
    pub id: String,
    pub label: String,
    pub description: Option<String>,
    pub icon: Option<String>,
    pub color_tier: Option<String>,
    pub permission_tier: Option<String>,
    /// Whether the agent does everything without asking.
    pub is_unattended: bool,
}

impl AgentMode {
    pub fn from_raw(id: String, label: Option<String>, description: Option<String>) -> Self {
        let label = match label.as_deref() {
            Some(label) => sentence_label(label, false),
            None => sentence_label(&id, true),
        };
        Self {
            id,
            label,
            description,
            icon: None,
            color_tier: None,
            permission_tier: None,
            is_unattended: false,
        }
    }
}

impl From<RawChoice> for AgentMode {
    fn from(raw: RawChoice) -> Self {
        Self {
            icon: raw.icon.filter(|s| !s.trim().is_empty()),
            color_tier: raw.color_tier.filter(|s| !s.trim().is_empty()),
            permission_tier: raw.permission_tier.filter(|s| !s.trim().is_empty()),
            is_unattended: raw.is_unattended,
            ..Self::from_raw(raw.id, raw.label, raw.description)
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(from = "RawChoice")]
pub struct ThinkingOption {
    pub id: String,
    pub label: String,
}

impl From<RawChoice> for ThinkingOption {
    fn from(raw: RawChoice) -> Self {
        let label = thinking_label(raw.label.as_deref().unwrap_or(&raw.id));
        Self { id: raw.id, label }
    }
}

/// A thinking level's label or id as a name. Providers send `xhigh`, `high` and `Extra High`.
/// Port of `formatThinkingOptionLabel` in `src/agent-controls/labels.ts`.
pub fn thinking_label(raw: &str) -> String {
    let compact: String = raw
        .chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '_' | '-'))
        .collect();
    if compact.eq_ignore_ascii_case("xhigh") || compact.eq_ignore_ascii_case("extrahigh") {
        return "Extra high".to_owned();
    }
    sentence_label(raw, true)
}

/// Converts snake, camel or kebab case to sentence case.
fn sentence_label(raw: &str, split_hyphen: bool) -> String {
    let mut words = String::with_capacity(raw.len() + 4);
    let mut after_lower = false;
    for c in raw.trim().chars() {
        let space = c.is_whitespace() || c == '_' || (split_hyphen && c == '-');
        if (space || (after_lower && c.is_uppercase())) && !words.ends_with(' ') {
            words.push(' ');
        }
        if !space {
            if words.is_empty() {
                words.extend(c.to_uppercase());
            } else {
                words.extend(c.to_lowercase());
            }
        }
        after_lower = c.is_lowercase();
    }
    words
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentModelDefinition {
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub is_default: Option<bool>,
    #[serde(default)]
    pub is_selectable: Option<bool>,
    #[serde(default)]
    pub thinking_options: Option<Vec<ThinkingOption>>,
    #[serde(default)]
    pub default_thinking_option_id: Option<String>,
}

impl AgentModelDefinition {
    pub fn name(&self) -> &str {
        if self.label.is_empty() {
            &self.id
        } else {
            &self.label
        }
    }

    /// What tells models with the same name apart: the service in front of the id, or all of it.
    pub fn source(&self) -> &str {
        self.id
            .split_once('/')
            .map_or(&self.id, |(service, _)| service)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderInstanceSettings {
    #[serde(default)]
    pub fields: Vec<ProviderConfigField>,
    #[serde(default)]
    pub values: serde_json::Map<String, Value>,
    /// Which secrets have a value. The values are never sent.
    #[serde(default)]
    pub secret_status: BTreeMap<String, bool>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderConfigVisibility {
    pub key: String,
    pub equals: Value,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderConfigOption {
    pub value: String,
    pub label: String,
    #[serde(default)]
    pub description: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum ProviderConfigField {
    #[serde(rename_all = "camelCase")]
    Select {
        key: String,
        label: String,
        #[serde(default)]
        description: Option<String>,
        #[serde(default)]
        default: Option<String>,
        #[serde(default)]
        options: Vec<ProviderConfigOption>,
        #[serde(default)]
        visible_when: Option<ProviderConfigVisibility>,
    },
    #[serde(rename_all = "camelCase")]
    Toggle {
        key: String,
        label: String,
        #[serde(default)]
        description: Option<String>,
        #[serde(default)]
        default: Option<bool>,
        #[serde(default)]
        visible_when: Option<ProviderConfigVisibility>,
    },
    #[serde(rename_all = "camelCase")]
    Secret {
        key: String,
        label: String,
        #[serde(default)]
        visible_when: Option<ProviderConfigVisibility>,
    },
    #[serde(other)]
    Unknown,
}

impl ProviderInstanceSettings {
    pub fn effective_value(&self, key: &str) -> Option<Value> {
        if let Some(value) = self.values.get(key) {
            return Some(value.clone());
        }
        self.fields.iter().find_map(|field| match field {
            ProviderConfigField::Select { key: k, default, .. } if k == key => {
                default.as_ref().map(|v| Value::String(v.clone()))
            }
            ProviderConfigField::Toggle { key: k, default, .. } if k == key => {
                default.map(Value::Bool)
            }
            _ => None,
        })
    }

    pub fn is_visible(&self, condition: Option<&ProviderConfigVisibility>) -> bool {
        let Some(condition) = condition else {
            return true;
        };
        let Some(actual) = self.effective_value(&condition.key) else {
            return false;
        };
        match &condition.equals {
            Value::Array(items) => items.iter().any(|item| item == &actual),
            other => other == &actual,
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderSnapshotEntry {
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub default_mode_id: Option<String>,
    #[serde(default)]
    pub models: Option<Vec<AgentModelDefinition>>,
    #[serde(default)]
    pub modes: Option<Vec<AgentMode>>,
    #[serde(default)]
    pub instance_settings: Option<ProviderInstanceSettings>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionAction {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub behavior: String, // "allow" | "deny"
    #[serde(default)]
    pub variant: Option<String>, // "primary" | "secondary" | "danger"
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentPermissionRequest {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub input: Option<Value>,
    #[serde(default)]
    pub detail: Option<ToolCallDetail>,
    #[serde(default)]
    pub actions: Option<Vec<PermissionAction>>,
    #[serde(default)]
    pub metadata: Option<Value>,
}

impl AgentPermissionRequest {
    /// Pending tool call ID, if the provider supplies it.
    pub fn call_id(&self) -> Option<&str> {
        let metadata = self.metadata.as_ref()?;
        ["toolUseId", "itemId", "callID"]
            .iter()
            .find_map(|key| metadata.get(key)?.as_str())
    }

    /// The plan that a request asks to approve, as markdown.
    pub fn plan(&self) -> Option<&str> {
        let kept = self
            .metadata
            .as_ref()
            .and_then(|metadata| metadata.get("planText")?.as_str());
        let given = || self.input.as_ref()?.get("plan")?.as_str();
        kept.or_else(given)
            .filter(|plan| self.kind == "plan" && !plan.trim().is_empty())
    }

    /// The questions of a request that asks some. `None` for other requests, and for a list this
    /// version cannot read.
    pub fn questions(&self) -> Option<Vec<Question>> {
        let list = self
            .input
            .as_ref()?
            .get("questions")
            .filter(|_| self.kind == "question")?;
        let questions = Vec::<Question>::deserialize(list).ok()?;
        (!questions.is_empty()).then_some(questions)
    }

    /// What the button that sends [`Self::auto_approve_answer`] says. A plain allow is for this
    /// request only; an offered action says itself how far it goes.
    pub fn allow_label(&self) -> &str {
        let Some(PermissionAnswer::Allow { action_id: Some(id), .. }) = self.auto_approve_answer() else {
            return "Allow once";
        };
        let action = self.actions.iter().flatten().find(|action| action.id == id);
        action.map(|action| action.label.trim()).filter(|label| !label.is_empty()).unwrap_or("Allow once")
    }

    /// The approval answer for YOLO mode, or `None` for requests that ask a question or offer no
    /// allow action.
    pub fn auto_approve_answer(&self) -> Option<PermissionAnswer> {
        if self.kind == "question" {
            return None;
        }
        match self
            .actions
            .as_deref()
            .filter(|actions| !actions.is_empty())
        {
            Some(actions) => {
                let allow = actions
                    .iter()
                    .find(|a| a.behavior == "allow" && a.variant.as_deref() == Some("primary"))
                    .or_else(|| actions.iter().find(|a| a.behavior == "allow"))?;
                Some(PermissionAnswer::Allow {
                    action_id: Some(allow.id.clone()),
                    updated_input: None,
                })
            }
            None => Some(PermissionAnswer::Allow {
                action_id: None,
                updated_input: None,
            }),
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Question {
    pub question: String,
    pub header: String,
    pub options: Vec<QuestionOption>,
    #[serde(default)]
    pub multi_select: bool,
    /// Allows a free-text answer alongside the options.
    #[serde(default, alias = "isOther")]
    pub allow_other: bool,
    #[serde(default)]
    pub allow_empty: bool,
    #[serde(default)]
    pub placeholder: Option<String>,
    #[serde(default)]
    pub dismiss_label: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct QuestionOption {
    pub label: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub preview: Option<String>,
}

/// The user's answer to a permission request.
#[derive(Clone, Debug)]
pub enum PermissionAnswer {
    Allow {
        action_id: Option<String>,
        /// Replaces the request input with the question answers.
        updated_input: Option<Value>,
    },
    Deny {
        action_id: Option<String>,
        message: Option<String>,
    },
}

impl PermissionAnswer {
    /// The answer of a plain button. Everything but "allow" denies.
    pub fn from_behavior(behavior: &str, action_id: Option<String>) -> Self {
        if behavior == "allow" {
            Self::Allow {
                action_id,
                updated_input: None,
            }
        } else {
            Self::Deny {
                action_id,
                message: None,
            }
        }
    }

    pub fn to_json(&self) -> Value {
        let (behavior, action_id) = match self {
            Self::Allow { action_id, .. } => ("allow", action_id),
            Self::Deny { action_id, .. } => ("deny", action_id),
        };
        let mut response = json!({ "behavior": behavior });
        if let Some(action_id) = action_id {
            response["selectedActionId"] = json!(action_id);
        }
        match self {
            Self::Allow {
                updated_input: Some(input),
                ..
            } => response["updatedInput"] = input.clone(),
            Self::Deny {
                message: Some(message),
                ..
            } => response["message"] = json!(message),
            _ => {}
        }
        response
    }
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentUsage {
    #[serde(default)]
    pub input_tokens: Option<u64>,
    #[serde(default)]
    pub output_tokens: Option<u64>,
    #[serde(default, alias = "cachedInputTokens")]
    pub cache_read_input_tokens: Option<u64>,
    #[serde(default)]
    pub total_cost_usd: Option<f64>,
    #[serde(default)]
    pub context_window_used_tokens: Option<u64>,
    #[serde(default)]
    pub context_window_max_tokens: Option<u64>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct AgentMetric {
    pub label: String,
    pub value: String,
    #[serde(default)]
    pub tone: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentOptionChoice {
    #[serde(default)]
    pub value: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub description: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DesktopTrigger {
    Icon,
    Label,
    #[serde(other)]
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum AgentOptionControl {
    #[serde(rename_all = "camelCase")]
    Toggle {
        #[serde(default)]
        key: String,
        #[serde(default)]
        label: String,
        #[serde(default)]
        description: Option<String>,
        #[serde(default)]
        tooltip: Option<String>,
        #[serde(default)]
        icon: Option<String>,
        #[serde(default)]
        default_value: Option<bool>,
    },
    #[serde(rename_all = "camelCase")]
    Select {
        #[serde(default)]
        key: String,
        #[serde(default)]
        label: String,
        #[serde(default)]
        description: Option<String>,
        #[serde(default)]
        tooltip: Option<String>,
        #[serde(default)]
        icon: Option<String>,
        #[serde(default)]
        desktop_trigger: Option<DesktopTrigger>,
        #[serde(default)]
        default_value: Option<String>,
        #[serde(default)]
        choices: Vec<AgentOptionChoice>,
    },
    #[serde(other)]
    Unknown,
}

impl AgentOptionControl {
    pub fn key(&self) -> Option<&str> {
        match self {
            Self::Toggle { key, .. } | Self::Select { key, .. } if !key.is_empty() => Some(key),
            _ => None,
        }
    }

    pub fn label(&self) -> &str {
        match self {
            Self::Toggle { label, key, .. } | Self::Select { label, key, .. } => {
                if label.is_empty() { key } else { label }
            }
            Self::Unknown => "",
        }
    }

    pub fn description(&self) -> Option<&str> {
        match self {
            Self::Toggle { description, .. } | Self::Select { description, .. } => {
                description.as_deref().filter(|s| !s.trim().is_empty())
            }
            Self::Unknown => None,
        }
    }

    pub fn tooltip(&self) -> &str {
        match self {
            Self::Toggle { tooltip, .. } | Self::Select { tooltip, .. } => tooltip
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| self.label()),
            Self::Unknown => "",
        }
    }

    pub fn icon(&self) -> Option<&str> {
        match self {
            Self::Toggle { icon, .. } | Self::Select { icon, .. } => {
                icon.as_deref().filter(|s| !s.trim().is_empty())
            }
            Self::Unknown => None,
        }
    }

    pub fn read_toggle(&self, options: &serde_json::Map<String, Value>) -> bool {
        let Self::Toggle { key, default_value, .. } = self else {
            return false;
        };
        options
            .get(key)
            .and_then(Value::as_bool)
            .unwrap_or_else(|| default_value.unwrap_or(false))
    }

    pub fn read_select<'a>(&'a self, options: &'a serde_json::Map<String, Value>) -> Option<&'a str> {
        let Self::Select { key, default_value, choices, .. } = self else {
            return None;
        };
        if let Some(value) = options.get(key).and_then(Value::as_str)
            && choices.iter().any(|choice| choice.value == value)
        {
            return Some(value);
        }
        default_value.as_deref()
    }

    pub fn is_active(&self, options: &serde_json::Map<String, Value>) -> bool {
        match self {
            Self::Toggle { .. } => self.read_toggle(options),
            Self::Select { default_value, .. } => {
                let Some(value) = self.read_select(options) else {
                    return false;
                };
                if let Some(def) = default_value.as_deref() {
                    return value != def;
                }
                !is_inactive_select_value(value)
            }
            Self::Unknown => false,
        }
    }
}

fn is_inactive_select_value(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "" | "default" | "standard" | "normal" | "off" | "false" | "disabled" | "none"
    )
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LegacyAgentSelectOption {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub is_default: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum AgentFeature {
    #[serde(rename_all = "camelCase")]
    Toggle {
        #[serde(default)]
        id: String,
        #[serde(default)]
        label: String,
        #[serde(default)]
        description: Option<String>,
        #[serde(default)]
        tooltip: Option<String>,
        #[serde(default)]
        icon: Option<String>,
        #[serde(default)]
        value: bool,
    },
    #[serde(rename_all = "camelCase")]
    Select {
        #[serde(default)]
        id: String,
        #[serde(default)]
        label: String,
        #[serde(default)]
        description: Option<String>,
        #[serde(default)]
        tooltip: Option<String>,
        #[serde(default)]
        icon: Option<String>,
        #[serde(default)]
        desktop_trigger: Option<DesktopTrigger>,
        #[serde(default)]
        value: Option<String>,
        #[serde(default)]
        options: Vec<LegacyAgentSelectOption>,
    },
    #[serde(other)]
    Unknown,
}

/// Converts legacy `features` descriptors into `controls`, matching `paseo/packages/protocol/src/option-controls.ts`.
pub fn controls_from_features(features: &[AgentFeature]) -> Vec<AgentOptionControl> {
    features
        .iter()
        .filter_map(|feature| match feature {
            AgentFeature::Toggle { id, label, description, tooltip, icon, .. } => {
                Some(AgentOptionControl::Toggle {
                    key: id.clone(),
                    label: label.clone(),
                    description: description.clone(),
                    tooltip: tooltip.clone(),
                    icon: icon.clone(),
                    default_value: None,
                })
            }
            AgentFeature::Select {
                id,
                label,
                description,
                tooltip,
                icon,
                desktop_trigger,
                options,
                ..
            } => {
                let default_value = options
                    .iter()
                    .find(|option| option.is_default == Some(true))
                    .map(|option| option.id.clone());
                Some(AgentOptionControl::Select {
                    key: id.clone(),
                    label: label.clone(),
                    description: description.clone(),
                    tooltip: tooltip.clone(),
                    icon: icon.clone(),
                    desktop_trigger: *desktop_trigger,
                    default_value,
                    choices: options
                        .iter()
                        .map(|option| AgentOptionChoice {
                            value: option.id.clone(),
                            label: option.label.clone(),
                            description: option.description.clone(),
                        })
                        .collect(),
                })
            }
            AgentFeature::Unknown => None,
        })
        .collect()
}

/// Extracts an options map from legacy `features`, matching `paseo/packages/protocol/src/option-controls.ts`.
pub fn options_from_features(features: &[AgentFeature]) -> serde_json::Map<String, Value> {
    let mut map = serde_json::Map::new();
    for feature in features {
        match feature {
            AgentFeature::Toggle { id, value, .. } => {
                map.insert(id.clone(), Value::Bool(*value));
            }
            AgentFeature::Select { id, value, .. } => {
                map.insert(
                    id.clone(),
                    value.as_ref().map_or(Value::Null, |v| Value::String(v.clone())),
                );
            }
            AgentFeature::Unknown => {}
        }
    }
    map
}

/// Reconciles selected draft/staged provider options against newly available controls so options
/// that are no longer offered or choices unavailable on the new model reset cleanly.
pub fn reconcile_provider_options(
    previous_controls: &[AgentOptionControl],
    controls: &[AgentOptionControl],
    options: &mut serde_json::Map<String, Value>,
) {
    let has_control = |key: &str| controls.iter().any(|c| c.key() == Some(key));
    for prev in previous_controls {
        if let Some(key) = prev.key()
            && !has_control(key)
        {
            options.remove(key);
        }
    }
    for builtin_key in [
        "service_tier",
        "serviceTier",
        "fast_mode",
        "fast-mode",
        "fastMode",
        "fast",
        "speed",
        "tier",
        "ultrafast",
        "ultracode",
        "plan_mode",
        "auto_accept",
        "agent",
    ] {
        if !has_control(builtin_key) {
            options.remove(builtin_key);
        }
    }
    for control in controls {
        match control {
            AgentOptionControl::Select { key, choices, .. } => {
                if let Some(val) = options.get(key) {
                    let valid = val
                        .as_str()
                        .is_some_and(|s| choices.iter().any(|c| c.value == s));
                    if !valid {
                        options.remove(key);
                    }
                }
            }
            AgentOptionControl::Toggle { key, .. } => {
                if let Some(val) = options.get(key)
                    && !val.is_boolean()
                {
                    options.remove(key);
                }
            }
            AgentOptionControl::Unknown => {}
        }
    }
}

/// Cache key for `provider.controls.list.request` / `list_provider_features_request`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct ProviderControlsKey {
    pub provider: String,
    pub cwd: String,
    pub model: Option<String>,
    pub mode_id: Option<String>,
    pub thinking_option_id: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSnapshot {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub cwd: String,
    #[serde(default)]
    pub workspace_id: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub controls: Option<Vec<AgentOptionControl>>,
    #[serde(default)]
    pub options: Option<serde_json::Map<String, Value>>,
    #[serde(default)]
    pub features: Option<Vec<AgentFeature>>,
    #[serde(default)]
    pub thinking_option_id: Option<String>,
    #[serde(default)]
    pub effective_thinking_option_id: Option<String>,
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default)]
    pub updated_at: Option<String>,
    #[serde(default)]
    pub last_user_message_at: Option<String>,
    #[serde(default)]
    pub status: String, // "initializing" | "idle" | "running" | "error" | "closed"
    #[serde(default)]
    pub background_work: Option<BackgroundWorkSummary>,
    /// Background tasks and awaited agents (absent on older daemons).
    #[serde(default)]
    pub waiting_on: Option<usize>,
    #[serde(default)]
    pub current_mode_id: Option<String>,
    #[serde(default)]
    pub available_modes: Option<Vec<AgentMode>>,
    #[serde(default)]
    pub pending_permissions: Option<Vec<AgentPermissionRequest>>,
    #[serde(default)]
    pub persistence: Option<Value>,
    #[serde(default)]
    pub runtime_info: Option<AgentRuntimeInfo>,
    #[serde(default)]
    pub last_usage: Option<AgentUsage>,
    #[serde(default)]
    pub session_metrics: Vec<AgentMetric>,
    #[serde(default)]
    pub last_error: Option<String>,
    #[serde(skip)]
    pub rate_limit_notice_at: Option<jiff::Timestamp>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub labels: Option<BTreeMap<String, String>>,
    #[serde(default)]
    pub requires_attention: Option<bool>,
    #[serde(default)]
    pub attention_reason: Option<String>,
    #[serde(default)]
    pub archived_at: Option<String>,
    #[serde(default)]
    pub background: Option<bool>,
    #[serde(default)]
    pub metadata: BTreeMap<String, Value>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentRuntimeInfo {
    pub session_id: Option<String>,
}

/// The shells, watches and heartbeats an agent started that go on without it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundWorkSummary {
    pub count: usize,
    /// Absent when all of them run.
    #[serde(default)]
    pub running_count: Option<usize>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundWorkItem {
    pub id: String,
    /// `shell`, `monitor` or something newer.
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub started_at: String,
    #[serde(default)]
    pub can_stop: bool,
    #[serde(default)]
    pub stop_token: Option<String>,
}

impl BackgroundWorkItem {
    /// Whether it counts in [`AgentSnapshot::background_tasks`]. A heartbeat only waits for its time.
    pub fn is_running(&self) -> bool {
        self.kind != "heartbeat"
    }

    pub const fn is_stoppable(&self) -> bool {
        self.can_stop && self.stop_token.is_some()
    }
}

/// Something a plugin tells the user.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginNotification {
    pub plugin_id: String,
    pub notification_id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub open: Option<PluginNotificationTarget>,
    /// The daemon picked this window to show it on the desktop.
    #[serde(default)]
    pub should_notify: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum PluginNotificationTarget {
    Agent {
        agent_id: String,
    },
    Workspace {
        workspace_id: String,
    },
    #[serde(other)]
    Other,
}

/// Why an agent wants the user.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AttentionReason {
    Finished,
    Error,
    Permission,
}

/// Metadata key storing an agent's self-reported work progress (`percent`, optional `status`,
/// optional `updatedAt`).
pub const AGENT_PROGRESS_METADATA_KEY: &str = "paseo.progress";

/// Completion percentage and short status label reported by an agent for its current work.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentProgress {
    /// Whole-number completion percentage in `0..=100`.
    pub percent: u8,
    /// Optional short status label for current work.
    pub status: Option<String>,
    /// Optional ISO-8601 timestamp when progress was last updated.
    pub updated_at: Option<String>,
}

impl AgentSnapshot {
    /// Populates `controls` and `options` from legacy `features` when the daemon predates `controls`.
    pub fn normalize_option_controls(&mut self) {
        if let Some(features) = &self.features {
            if self.controls.is_none() {
                self.controls = Some(controls_from_features(features));
            }
            if self.options.is_none() {
                self.options = Some(options_from_features(features));
            }
        }
    }

    /// Preserves previously fetched `controls` and `options` across TP binary updates that omit
    /// those fields, as long as provider and model remain unchanged.
    pub fn preserve_option_controls_from(&mut self, previous: &Self) {
        self.normalize_option_controls();
        let same_runtime = self.provider == previous.provider && self.model == previous.model;
        if self.controls.is_none() && self.options.is_none() && same_runtime {
            self.controls = previous.controls.clone();
            self.options = previous.options.clone();
        }
    }

    pub fn effective_controls(&self) -> std::borrow::Cow<'_, [AgentOptionControl]> {
        if let Some(controls) = &self.controls {
            std::borrow::Cow::Borrowed(controls.as_slice())
        } else if let Some(features) = &self.features {
            std::borrow::Cow::Owned(controls_from_features(features))
        } else {
            std::borrow::Cow::Borrowed(&[])
        }
    }

    pub fn effective_options(&self) -> std::borrow::Cow<'_, serde_json::Map<String, Value>> {
        if let Some(options) = &self.options {
            std::borrow::Cow::Borrowed(options)
        } else if let Some(features) = &self.features {
            std::borrow::Cow::Owned(options_from_features(features))
        } else {
            std::borrow::Cow::Owned(serde_json::Map::new())
        }
    }

    /// Parses `metadata["paseo.progress"]` if the agent reported progress.
    pub fn progress(&self) -> Option<AgentProgress> {
        let obj = self.metadata.get(AGENT_PROGRESS_METADATA_KEY)?.as_object()?;
        let percent = obj
            .get("percent")
            .and_then(Value::as_f64)
            .filter(|n| n.is_finite())?
            .clamp(0.0, 100.0)
            .round() as u8;
        let status = obj
            .get("status")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let updated_at = obj
            .get("updatedAt")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        Some(AgentProgress { percent, status, updated_at })
    }

    /// How many background tasks run.
    pub fn background_tasks(&self) -> usize {
        self.background_work
            .map_or(0, |work| work.running_count.unwrap_or(work.count))
    }

    /// How much its workspace waits for because of it. A background agent only reports to its
    /// creator, and an older daemon only knows of background tasks.
    pub fn workspace_waits_for(&self) -> usize {
        if self.background == Some(true) {
            return 0;
        }
        self.waiting_on.unwrap_or_else(|| self.background_tasks())
    }

    pub fn display_title(&self) -> &str {
        if let Some(ref t) = self.title {
            let trimmed = t.trim();
            if !trimmed.is_empty() {
                return trimmed;
            }
        }
        self.cwd
            .rsplit('/')
            .find(|s| !s.is_empty())
            .unwrap_or(&self.id)
    }

    pub fn project_name(&self) -> &str {
        self.cwd
            .rsplit('/')
            .find(|s| !s.is_empty())
            .unwrap_or("Workspace")
    }

    pub fn is_running(&self) -> bool {
        matches!(self.status.as_str(), "running" | "initializing")
    }

    pub fn has_pending_permissions(&self) -> bool {
        self.pending_permissions
            .as_ref()
            .is_some_and(|p| !p.is_empty())
    }

    /// True if the agent stopped with no background work or pending waits.
    pub fn is_finished(&self) -> bool {
        matches!(self.status.as_str(), "idle" | "error" | "closed")
            && !self.has_pending_permissions()
            && self.background_work.is_none_or(|work| work.count == 0)
            && self.waiting_on.unwrap_or(0) == 0
    }

    pub fn agent_status(&self) -> AgentStatus {
        if self.has_pending_permissions() {
            AgentStatus::NeedsInput
        } else if self.is_running() {
            AgentStatus::Running
        } else if self.last_error.as_deref().is_some_and(is_rate_limit_error)
            || self.rate_limit_notice_at.is_some_and(|notice| {
                self.last_user_message_at
                    .as_deref()
                    .and_then(|at| at.parse::<jiff::Timestamp>().ok())
                    .is_none_or(|sent| sent < notice)
            })
        {
            AgentStatus::RateLimited
        } else if self.status == "error"
            || (self.requires_attention.unwrap_or(false)
                && self.attention_reason.as_deref() == Some("error"))
        {
            AgentStatus::Failed
        } else if self.requires_attention.unwrap_or(false) {
            AgentStatus::Unread
        } else {
            AgentStatus::Idle
        }
    }
}

pub(crate) fn is_rate_limit_error(error: &str) -> bool {
    let error = error.trim_start().to_lowercase().replace('’', "'");
    is_quota_reset_notice(&error) || has_http_rate_limit_status(&error) || [
        "rate limit", "rate_limit", "usage_limit_reached", "usage limit has been reached",
        "hit your usage limit", "hit your limit", "reached your usage limit", "quota exceeded",
        "quota exhausted", "quota reached", "exhausted your quota", "too many requests",
        "resource_exhausted", "usage limit reached", "insufficient_quota", "quota_exceeded",
        "exceeded your current quota", "quota has been exceeded", "rate-limit",
        "ratelimiterror", "rateexceeded", "too_many_requests", "toomanyrequestsexception",
        "ratelimitexceeded", "rate_limit_exceeded", "usage limit exceeded", "usage_limit_exceeded",
        "quotaexceeded", "quota limit exceeded", "quota has been exhausted",
        "exhausted your capacity on this model", "request limit exceeded",
    ]
    .iter()
    .any(|phrase| error.contains(phrase))
}

fn has_http_rate_limit_status(error: &str) -> bool {
    let mut words = error
        .split(|ch: char| !ch.is_ascii_alphanumeric() && !matches!(ch, '_' | '/' | '.'))
        .map(|word| word.trim_matches('.'))
        .filter(|word| !word.is_empty());
    let mut previous = words.next().unwrap_or_default();
    if previous == "429" {
        return true;
    }
    for word in words {
        if word == "429"
            && matches!(previous, "http" | "http/1.0" | "http/1.1" | "http/2" | "http/3"
                | "code" | "status" | "error" | "statuscode" | "status_code")
        {
            return true;
        }
        previous = word;
    }
    false
}

pub(crate) fn is_rate_limit_notice(text: &str) -> bool {
    let text = text.trim_start();
    if let Some(error) = text.strip_prefix("[System Error]").or_else(|| text.strip_prefix("[Error]")) {
        return is_rate_limit_error(error);
    }
    text.get(..3).is_some_and(|prefix| prefix.eq_ignore_ascii_case("you"))
        && is_quota_reset_notice(&text.to_lowercase().replace('’', "'"))
}

fn is_quota_reset_notice(message: &str) -> bool {
    (message.starts_with("you've hit your ") || message.starts_with("you've reached your "))
        && message.contains("limit")
        && message.contains("reset")
}

/// What the mark of an agent shows, in the order lists sort by.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum AgentStatus {
    /// Waits for an answer to a permission request.
    NeedsInput,
    Running,
    Failed,
    RateLimited,
    /// Finished, and nobody has looked at it since.
    Unread,
    Idle,
}

impl AgentStatus {
    pub fn from_wire(status: &str) -> Self {
        match status {
            "running" | "initializing" => Self::Running,
            "error" => Self::Failed,
            _ => Self::Idle,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCallDetail {
    #[serde(rename = "type", default)]
    pub kind: String,
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default, deserialize_with = "readable_text")]
    pub output: Option<String>,
    #[serde(default)]
    pub exit_code: Option<i64>,
    #[serde(default)]
    pub file_path: Option<String>,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub old_string: Option<String>,
    #[serde(default)]
    pub new_string: Option<String>,
    #[serde(default)]
    pub unified_diff: Option<String>,
    #[serde(default)]
    pub content: Option<String>,
    #[serde(default)]
    pub result: Option<String>,
    #[serde(default)]
    pub query: Option<String>,
    #[serde(default)]
    pub pattern: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub sub_agent_type: Option<String>,
    #[serde(default)]
    pub child_session_id: Option<String>,
    #[serde(default)]
    pub branch_name: Option<String>,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub input: Option<ToolInput>,
}

/// What a tool of no known kind was called with.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(from = "Value")]
pub struct ToolInput {
    pub text: String,
    /// Distinguishing argument between calls to the same tool.
    pub brief: String,
}

impl From<Value> for ToolInput {
    fn from(value: Value) -> Self {
        Self {
            brief: brief_input(&value),
            text: readable(&value),
        }
    }
}

fn brief_input(input: &Value) -> String {
    const TELLING: [&str; 21] = [
        "title",
        "name",
        "summary",
        "description",
        "caption",
        "query",
        "prompt",
        "initialPrompt",
        "message",
        "url",
        "scriptName",
        "keys",
        "text",
        "command",
        "file_path",
        "filename",
        "path",
        "code",
        "function",
        "agentId",
        "workspaceId",
    ];
    let Value::Object(fields) = input else {
        return input.as_str().unwrap_or_default().to_owned();
    };
    let text = |value: &Value| {
        let text = value.as_str().unwrap_or_default().trim();
        (!text.is_empty()).then(|| text.to_owned())
    };
    if let Some(percent) = fields.get("percent") {
        if percent.is_null() {
            return "Cleared".to_owned();
        }
        if let Some(n) = percent.as_f64().filter(|n| n.is_finite()) {
            let pct = n.clamp(0.0, 100.0).round() as u8;
            return match fields.get("status").and_then(text) {
                Some(status) => format!("{pct}% · {status}"),
                None => format!("{pct}%"),
            };
        }
    }
    if let Some(text) = TELLING.iter().find_map(|key| text(fields.get(*key)?)) {
        return text;
    }
    let mut shown: Vec<_> = fields
        .iter()
        .filter_map(|(key, value)| Some((key, text(value)?)))
        .collect();
    if shown.is_empty() {
        let plain = fields
            .iter()
            .filter(|(_, value)| value.is_number() || value.is_boolean());
        shown = plain.map(|(key, value)| (key, value.to_string())).collect();
    } else if let [(_, only)] = shown.as_slice() {
        return only.clone();
    }
    let pairs: Vec<_> = shown
        .iter()
        .map(|(key, text)| format!("{key}: {text}"))
        .collect();
    pairs.join(", ")
}

/// Tool input or output as text: a line for each field, strings without quotes and escapes, and
/// JSON inside a string laid out.
pub fn format_readable_value(value: &Value) -> String {
    readable(value)
}

fn readable(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => match serde_json::from_str(text) {
            Ok(inner @ (Value::Object(_) | Value::Array(_))) => readable(&inner),
            _ => text.clone(),
        },
        Value::Object(fields) => {
            // What MCP servers wrap their answers in.
            if let [(key, inner)] = fields.iter().collect::<Vec<_>>()[..]
                && key == "output"
            {
                return readable(inner);
            }
            if let Some(Value::Array(blocks)) = fields.get("content") {
                let texts: Option<Vec<_>> = blocks
                    .iter()
                    .map(|block| block.get("text").map(readable))
                    .collect();
                if let Some(texts) = texts.filter(|texts| !texts.is_empty()) {
                    return texts.join("\n");
                }
            }
            let line = |(key, value): (&String, &Value)| {
                let text = match value {
                    Value::String(text) => text.clone(),
                    other => format!("{other:#}"),
                };
                let gap = if text.contains('\n') && value.is_string() {
                    '\n'
                } else {
                    ' '
                };
                format!("{key}:{gap}{text}")
            };
            fields.iter().map(line).collect::<Vec<_>>().join("\n")
        }
        other => format!("{other:#}"),
    }
}

fn readable_text<'de, D: serde::Deserializer<'de>>(value: D) -> Result<Option<String>, D::Error> {
    Ok(match Value::deserialize(value)? {
        Value::Null => None,
        // What a command printed stays as it was.
        Value::String(text) => Some(text),
        other => Some(readable(&other)),
    })
}

impl ToolCallDetail {
    /// The markdown of a plan the agent proposed.
    pub fn plan(&self) -> Option<&str> {
        self.text.as_deref().filter(|_| self.kind == "plan")
    }

    pub fn primary_summary(&self) -> Option<&str> {
        self.command
            .as_deref()
            .or(self.file_path.as_deref())
            .or(self.path.as_deref())
            .or(self.pattern.as_deref())
            .or(self.query.as_deref())
            .or(self.url.as_deref())
            .or(self.summary.as_deref())
            .or(self.label.as_deref())
            .or(self.description.as_deref())
            .or(self.branch_name.as_deref())
            .or(self.input.as_ref().map(|input| input.brief.as_str()))
    }

    /// Lines this edit adds and removes.
    pub fn diff_stats(&self) -> (usize, usize) {
        if let Some(diff) = self.unified_diff.as_deref().filter(|d| !d.is_empty()) {
            let mut in_hunk = false;
            let (mut added, mut removed) = (0, 0);
            for line in diff.lines() {
                if line.starts_with("diff --git ") {
                    in_hunk = false;
                    continue;
                }
                if line.starts_with("@@") {
                    in_hunk = true;
                    continue;
                }
                if !in_hunk && (line.starts_with("+++") || line.starts_with("---")) {
                    continue;
                }
                match line.as_bytes().first() {
                    Some(b'+') => added += 1,
                    Some(b'-') => removed += 1,
                    _ => {}
                }
            }
            return (added, removed);
        }
        match (self.old_string.as_deref(), self.new_string.as_deref()) {
            (Some(old), Some(new)) if !old.is_empty() && !new.is_empty() => {
                line_diff::unified_diff_stats(old, new)
            }
            (old, new) => {
                let count = |text: Option<&str>| text.map_or(0, |t| t.lines().count());
                (count(new), count(old))
            }
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UploadedImage {
    #[serde(default)]
    pub id: String,
    #[serde(rename = "fileName", default)]
    pub file_name: String,
    #[serde(rename = "mimeType", default)]
    pub mime_type: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub path: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TimelineItem {
    UserMessage {
        #[serde(default)]
        text: String,
        #[serde(rename = "messageId", default)]
        message_id: Option<String>,
        #[serde(rename = "clientMessageId", default)]
        client_message_id: Option<String>,
        #[serde(default)]
        images: Vec<UploadedImage>,
    },
    AssistantMessage {
        #[serde(default)]
        text: String,
        #[serde(rename = "messageId", default)]
        message_id: Option<String>,
    },
    Reasoning {
        #[serde(default)]
        text: String,
    },
    ToolCall {
        #[serde(rename = "callId", default)]
        call_id: String,
        #[serde(default)]
        name: String,
        #[serde(default)]
        mcp: Option<McpTool>,
        #[serde(default)]
        status: String,
        #[serde(default)]
        error: Option<Value>,
        #[serde(default)]
        detail: Option<ToolCallDetail>,
        #[serde(default)]
        metadata: Option<Value>,
    },
    Todo {
        #[serde(default)]
        items: Vec<TodoItem>,
    },
    Error {
        #[serde(default)]
        message: String,
    },
    Notification {
        #[serde(default)]
        level: String,
        #[serde(default)]
        message: String,
    },
    Compaction {
        #[serde(default)]
        status: String,
        /// `auto` or `manual`. Not every provider says.
        #[serde(default)]
        trigger: Option<String>,
        /// Tokens in the context before it. Not every provider says.
        #[serde(rename = "preTokens", default)]
        pre_tokens: Option<u64>,
    },
    ProviderSwitch {
        #[serde(rename = "fromProvider", default)]
        from_provider: String,
        #[serde(rename = "toProvider", default)]
        to_provider: String,
    },
    Plugin {
        #[serde(default)]
        id: String,
        #[serde(rename = "pluginId", default)]
        plugin_id: String,
        #[serde(default)]
        kind: String,
        #[serde(default)]
        data: Value,
    },
    #[serde(other)]
    Other,
}

#[derive(Clone, Debug, Deserialize)]
pub struct McpTool {
    pub server: String,
    pub tool: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TodoItem {
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub completed: bool,
    #[serde(default)]
    pub status: Option<String>,
}

impl TodoItem {
    pub fn is_done(&self) -> bool {
        self.completed || self.status.as_deref() == Some("completed")
    }

    pub fn is_active(&self) -> bool {
        !self.is_done() && self.status.as_deref() == Some("in_progress")
    }
}

/// A place in an agent's history. Numbers of different epochs do not compare.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimelineCursor {
    pub epoch: String,
    pub seq: u64,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ProviderSubagentDescriptor {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub parent_agent_id: String,
    #[serde(default)]
    pub parent_subagent_id: Option<String>,
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub tool_call_id: Option<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub subtitle: Option<String>,
    #[serde(default)]
    pub archived_at: Option<String>,
    #[serde(skip)]
    pub rate_limited: bool,
}

impl ProviderSubagentDescriptor {
    pub fn display_title(&self) -> &str {
        if let Some(title) = self
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return title;
        }
        if let Some(desc) = self
            .description
            .as_deref()
            .and_then(|d| d.lines().find(|l| !l.trim().is_empty()))
            .map(str::trim)
        {
            return desc;
        }
        &self.id
    }

    pub fn agent_status(&self) -> AgentStatus {
        match self.status.as_str() {
            "running" => AgentStatus::Running,
            "failed" if self.rate_limited => AgentStatus::RateLimited,
            "failed" => AgentStatus::Failed,
            _ => AgentStatus::Idle,
        }
    }

    pub fn is_finished(&self) -> bool {
        matches!(self.status.as_str(), "completed" | "failed" | "canceled")
    }

    pub fn is_archived(&self) -> bool {
        self.archived_at.as_deref().is_some_and(|s| !s.is_empty())
    }

    /// Parses a structured swarm subtitle (`"Swarm[: <title>] · <state>[ · <model>]"`).
    fn swarm_parts(&self) -> Option<(Option<&str>, Option<&str>, Option<&str>)> {
        let raw = self.subtitle.as_deref()?.trim();
        let mut parts = raw.split(" · ").map(str::trim).filter(|s| !s.is_empty());
        let first = parts.next()?;
        let swarm_title = if first == "Swarm" {
            None
        } else if let Some(rest) = first.strip_prefix("Swarm:") {
            let clean = rest.trim();
            (!clean.is_empty()).then_some(clean)
        } else {
            return None;
        };
        let second = parts.next();
        let third = parts.next();
        let is_state = |s: &str| matches!(s, "working" | "waiting" | "stopped" | "killed");
        match (second, third) {
            (Some(s), model) if is_state(s) => Some((swarm_title, Some(s), model)),
            (model, None) => Some((swarm_title, None, model)),
            (Some(s), Some(m)) => Some((swarm_title, Some(s), Some(m))),
            (None, Some(m)) => Some((swarm_title, None, Some(m))),
        }
    }

    pub fn is_swarm(&self) -> bool {
        self.swarm_parts().is_some()
    }

    pub fn swarm_title(&self) -> Option<&str> {
        self.swarm_parts()?.0
    }

    pub fn swarm_state(&self) -> Option<&'static str> {
        let (_, parsed_state, _) = self.swarm_parts()?;
        if self.status == "running" {
            return Some("working");
        }
        match parsed_state {
            Some("killed") => Some("killed"),
            Some("stopped") => Some("stopped"),
            Some("waiting") => Some("waiting"),
            Some("working") => match self.status.as_str() {
                "canceled" => Some("killed"),
                "failed" => Some("stopped"),
                _ => Some("waiting"),
            },
            _ => match self.status.as_str() {
                "canceled" => Some("killed"),
                "failed" => Some("stopped"),
                _ => Some("waiting"),
            },
        }
    }

    pub fn swarm_model(&self) -> Option<&str> {
        self.swarm_parts()?.2
    }

    pub fn state_label(&self) -> &'static str {
        if let Some(swarm_state) = self.swarm_state() {
            if self.status == "failed" {
                return if self.rate_limited { "rate limited" } else { "failed" };
            }
            return swarm_state;
        }
        match self.status.as_str() {
            "running" => "running",
            "failed" if self.rate_limited => "rate limited",
            "failed" => "failed",
            "canceled" => "canceled",
            _ => "done",
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimelineEntryPayload {
    #[serde(default)]
    pub provider: String,
    pub item: TimelineItem,
    #[serde(default)]
    pub turn_id: Option<String>,
    #[serde(default)]
    pub timestamp: String,
    #[serde(default)]
    pub seq_start: u64,
    #[serde(default)]
    pub seq_end: u64,
    #[serde(default)]
    pub turn_metrics: Vec<AgentMetric>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileEntry {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub kind: String, // "file" | "directory"
    #[serde(default)]
    pub size: Option<u64>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffLine {
    #[serde(rename = "type", default)]
    pub kind: std::borrow::Cow<'static, str>, // "add" | "remove" | "context" | "normal"
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub old_line_number: Option<u32>,
    #[serde(default)]
    pub new_line_number: Option<u32>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffHunk {
    #[serde(default)]
    pub header: Option<String>,
    #[serde(default)]
    pub old_start: Option<u32>,
    #[serde(default)]
    pub new_start: Option<u32>,
    #[serde(default)]
    pub lines: Vec<DiffLine>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParsedDiffFile {
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub old_path: Option<String>,
    /// `binary` and `too_large` files have no lines, and those of a `LOADING` one are on their way.
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub is_new: bool,
    #[serde(default)]
    pub is_deleted: bool,
    #[serde(default)]
    pub additions: u32,
    #[serde(default)]
    pub deletions: u32,
    #[serde(default)]
    pub is_binary: bool,
    #[serde(default)]
    pub hunks: Vec<DiffHunk>,
}

impl ParsedDiffFile {
    pub const LOADING: &str = "loading";

    pub fn is_loading(&self) -> bool {
        self.status.as_deref() == Some(Self::LOADING)
    }
}

/// Which git changes the workspace Changes panel shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DiffScope {
    /// Uncommitted working tree edits against `HEAD`.
    Uncommitted,
    /// Committed branch changes against the merge-base (`merge-base..HEAD`).
    Committed,
    /// Committed branch changes plus uncommitted working tree edits against the merge-base.
    #[default]
    #[serde(other)]
    All,
}

impl DiffScope {
    pub const ALL: [Self; 3] = [Self::All, Self::Uncommitted, Self::Committed];

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All changes",
            Self::Uncommitted => "Uncommitted",
            Self::Committed => "Committed",
        }
    }
}

/// Concrete endpoints sent to `diff.subscribe.request` and the local git worker.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct DiffCompare {
    pub base_rev: String,
    /// `None` compares against the working tree; `Some(rev)` compares against that revision.
    pub head_rev: Option<String>,
    pub merge_base: bool,
}

impl DiffCompare {
    pub fn uncommitted() -> Self {
        Self {
            base_rev: "HEAD".to_owned(),
            head_rev: None,
            merge_base: false,
        }
    }

    pub fn all(base_rev: String) -> Self {
        Self {
            base_rev,
            head_rev: None,
            merge_base: true,
        }
    }

    pub fn committed(base_rev: String) -> Self {
        Self {
            base_rev,
            head_rev: Some("HEAD".to_owned()),
            merge_base: true,
        }
    }

    /// Resolves `scope` against `comparison_base_ref`, falling back to uncommitted in `All` mode when no base ref exists.
    pub fn for_scope(scope: DiffScope, comparison_base_ref: Option<&str>) -> Option<Self> {
        let base = comparison_base_ref.map(str::trim).filter(|s| !s.is_empty());
        match scope {
            DiffScope::Uncommitted => Some(Self::uncommitted()),
            DiffScope::All => Some(match base {
                Some(rev) => Self::all(rev.to_owned()),
                None => Self::uncommitted(),
            }),
            DiffScope::Committed => base.map(|rev| Self::committed(rev.to_owned())),
        }
    }
}

/// Git status facts for a checkout, parsed from `checkout_status_response` / `checkout_status_update`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CheckoutStatus {
    pub cwd: String,
    pub is_git: bool,
    pub current_branch: Option<String>,
    pub is_dirty: Option<bool>,
    pub base_ref: Option<String>,
    /// Daemon-resolved comparison base ref (matches `workspace.diffStat`).
    pub comparison_base_ref: Option<String>,
    pub ahead: Option<u32>,
    pub behind: Option<u32>,
}

impl CheckoutStatus {
    pub fn from_payload(payload: &Value) -> Option<Self> {
        let cwd = payload.get("cwd").and_then(Value::as_str)?.trim();
        if cwd.is_empty() {
            return None;
        }
        let non_empty = |key: &str| {
            payload
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
        };
        let is_git = payload.get("isGit").and_then(Value::as_bool).unwrap_or(false);
        let current_branch = non_empty("currentBranch");
        let is_dirty = payload.get("isDirty").and_then(Value::as_bool);
        let base_ref = non_empty("baseRef");
        // Respect explicit `comparisonBaseRef: null` on modern daemons; fall back to `baseRef` only when absent.
        let comparison_base_ref = if payload.get("comparisonBaseRef").is_some() {
            non_empty("comparisonBaseRef")
        } else {
            base_ref.clone()
        };
        let ahead_behind = payload.get("aheadBehind");
        let ahead = ahead_behind
            .and_then(|v| v.get("ahead"))
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok());
        let behind = ahead_behind
            .and_then(|v| v.get("behind"))
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok());
        Some(Self {
            cwd: cwd.to_owned(),
            is_git,
            current_branch,
            is_dirty,
            base_ref,
            comparison_base_ref,
            ahead,
            behind,
        })
    }

    /// Short human-readable base ref name (e.g. `main` from `refs/remotes/origin/main`).
    pub fn base_ref_label(&self) -> Option<&str> {
        let raw = self.comparison_base_ref.as_deref().or(self.base_ref.as_deref())?.trim();
        if raw.is_empty() {
            return None;
        }
        let stripped = raw
            .strip_prefix("refs/heads/")
            .or_else(|| raw.strip_prefix("refs/remotes/"))
            .unwrap_or(raw);
        Some(stripped.strip_prefix("origin/").unwrap_or(stripped))
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalInfo {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub cwd: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub is_script: Option<bool>,
    #[serde(default)]
    pub handoff: Option<TerminalHandoffInfo>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalControlOwner {
    Agent,
    User,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalHandoffInfo {
    pub owner: TerminalControlOwner,
    pub can_promote: bool,
    pub promoted: bool,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DaemonProviderStatus {
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub available: bool,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct DaemonRelayStatus {
    pub enabled: bool,
    pub endpoint: Option<String>,
    pub public_endpoint: Option<String>,
    pub use_tls: Option<bool>,
    pub public_use_tls: Option<bool>,
    pub state: Option<String>,
    pub last_error: Option<String>,
    pub locked_by: Option<String>,
    pub locked_by_source: Option<String>,
    /// Whether turning the relay off ends the connection that asked.
    pub disconnects_current_connection: Option<bool>,
    pub connected_client_count: Option<u32>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HostStatus {
    Offline,
    Connecting,
    Online,
    #[default]
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostPresence {
    pub server_id: Option<String>,
    #[serde(default)]
    pub status: HostStatus,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LanDiscoveredPeer {
    pub discovery_id: String,
    pub label: String,
    pub machine_kind: Option<String>,
    pub version: Option<String>,
    pub key_fingerprint: String,
    pub address: String,
    pub pairing_port: u16,
    pub relay_enabled: bool,
    pub last_seen_at: String,
    pub paired_host_id: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LanPairingIncoming {
    pub pairing_id: String,
    pub requester_label: String,
    pub requester_address: String,
    pub requester_fingerprint: String,
    pub pin: String,
    pub expires_at: String,
    pub include_relay: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LanPairingStarted {
    pub pairing_id: String,
    pub peer_label: String,
    pub peer_address: String,
    pub peer_fingerprint: String,
    pub expires_at: String,
    pub relay_available: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LanPairingResult {
    pub server_id: String,
    pub label: String,
    pub key_fingerprint: String,
    pub direct_url: String,
    pub relay_url: Option<String>,
    pub relay_error: Option<String>,
    pub registration_id: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DaemonStatus {
    #[serde(default)]
    pub server_id: String,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub pid: Option<u64>,
    #[serde(default)]
    pub listen: Option<String>,
    #[serde(default)]
    pub relay: Option<DaemonRelayStatus>,
    #[serde(default)]
    pub password_configured: bool,
    #[serde(default)]
    pub providers: Vec<DaemonProviderStatus>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum ScheduleCadence {
    Every {
        #[serde(rename = "everyMs")]
        every_ms: u64,
    },
    Cron {
        expression: String,
        #[serde(default)]
        timezone: Option<String>,
    },
    /// A kind that only newer daemons know.
    #[serde(other)]
    Other,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleNewAgentConfig {
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub cwd: String,
    #[serde(default)]
    pub workspace_id: Option<String>,
    #[serde(default)]
    pub mode_id: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub thinking_option_id: Option<String>,
    #[serde(default)]
    pub archive_on_finish: Option<bool>,
    #[serde(default)]
    pub isolation: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum ScheduleTarget {
    Agent {
        #[serde(rename = "agentId")]
        agent_id: String,
    },
    NewAgent {
        config: ScheduleNewAgentConfig,
    },
    /// A kind that only newer daemons know.
    #[serde(other)]
    Other,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleRun {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub scheduled_for: String,
    #[serde(default)]
    pub started_at: String,
    #[serde(default)]
    pub ended_at: Option<String>,
    #[serde(default)]
    pub status: String, // "running" | "succeeded" | "failed"
    #[serde(default)]
    pub agent_id: Option<String>,
    #[serde(default)]
    pub workspace_id: Option<String>,
    #[serde(default)]
    pub output: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleSummary {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub prompt: String,
    pub cadence: ScheduleCadence,
    pub target: ScheduleTarget,
    #[serde(default)]
    pub workspace_id: Option<String>,
    #[serde(default)]
    pub status: String, // "active" | "paused" | "completed"
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub next_run_at: Option<String>,
    #[serde(default)]
    pub last_run_at: Option<String>,
    #[serde(default)]
    pub paused_at: Option<String>,
    #[serde(default)]
    pub expires_at: Option<String>,
    #[serde(default)]
    pub max_runs: Option<u64>,
}

impl ScheduleSummary {
    pub const fn is_heartbeat(&self) -> bool {
        matches!(self.target, ScheduleTarget::Agent { .. })
    }

    pub fn display_title(&self) -> String {
        if let Some(name) = self
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return name.to_owned();
        }
        if let ScheduleTarget::NewAgent { config } = &self.target
            && let Some(title) = config
                .title
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            return title.to_owned();
        }
        if let Some(first_line) = self
            .prompt
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
        {
            // A title has no period, but may end in an ellipsis.
            return first_line.strip_suffix('.').filter(|title| !title.ends_with('.')).unwrap_or(first_line).to_owned();
        }
        if self.is_heartbeat() {
            "Untitled heartbeat".to_owned()
        } else {
            "Untitled schedule".to_owned()
        }
    }
}

/// All Paseo browser automation commands advertised by the embedded hexu-ui browser host.
pub const BROWSER_AUTOMATION_COMMANDS: &[&str] = &[
    "list_tabs",
    "new_tab",
    "snapshot",
    "click",
    "fill",
    "wait",
    "type",
    "keypress",
    "navigate",
    "back",
    "forward",
    "reload",
    "screenshot",
    "upload",
    "select",
    "hover",
    "drag",
    "logs",
    "evaluate",
    "scroll",
    "resize",
    "close_tab",
];

/// Outbound JSON message builders.
const DAEMON_PASSWORD_REQUIRED: &str = "The daemon requires a password. Enter it in the connection settings.";
const DAEMON_INCORRECT_PASSWORD: &str = "The daemon rejected the password. Check it in the connection settings.";
const DAEMON_INCOMPATIBLE_PROTOCOL: &str = "The app and daemon could not agree on a connection protocol. Check for updates on both devices.";

pub fn hello_rejection_message(reply: &Value) -> String {
    let reason = reply["reason"].as_str().unwrap_or_default();
    let detail = reply["message"].as_str().filter(|text| !text.trim().is_empty());
    let password_accepted = reply["accepts"].as_array().is_some_and(|accepts| {
        accepts.iter().any(|method| method == "password")
    });
    match reason {
        "password_required" => DAEMON_PASSWORD_REQUIRED.into(),
        "incorrect_password" => DAEMON_INCORRECT_PASSWORD.into(),
        "incompatible_protocol" => DAEMON_INCOMPATIBLE_PROTOCOL.into(),
        "auth_required" | "invalid_credential" => {
            let detail = detail.unwrap_or("The daemon did not accept this device's credentials.");
            let action = if password_accepted {
                "Enter the daemon password or ask the host owner for a new pairing link."
            } else {
                "Ask the host owner to authorize this device or provide a new pairing link."
            };
            format!("{}. {action}", detail.trim_end_matches('.'))
        }
        "credential_revoked" | "account_revoked" => "The daemon revoked access. Ask the host owner to restore access.".into(),
        "invalid_invite" | "invite_used" | "invite_expired" => "The daemon refused the invite. Ask the host owner for a new pairing link.".into(),
        _ => detail.or_else(|| (!reason.is_empty()).then_some(reason))
            .map_or_else(|| "The daemon refused the connection. Check the connection settings and the daemon logs.".into(),
                |detail| format!("The daemon refused the connection: {detail}")),
    }
}

pub fn hello_close_message(code: u16, reason: &str) -> Option<&'static str> {
    Some(match (code, reason) {
        (_, "Password required") => DAEMON_PASSWORD_REQUIRED,
        (_, "Incorrect password") => DAEMON_INCORRECT_PASSWORD,
        (4003, _) => DAEMON_INCOMPATIBLE_PROTOCOL,
        (4002, _) => "The daemon rejected the connection handshake. Check that the address is a hexu or Paseo daemon and update both the app and daemon.",
        (4001, _) => "The daemon timed out during sign-in. Check that the host is online and retry.",
        _ => return None,
    })
}

pub fn build_hello(
    client_id: &str,
    password: Option<&str>,
    browser_host: Option<(&str, &str)>,
) -> String {
    build_hello_with_resume(client_id, password, browser_host, None)
}

pub fn build_hello_with_resume(
    client_id: &str,
    password: Option<&str>,
    browser_host: Option<(&str, &str)>,
    resume: Option<(&str, u64)>,
) -> String {
    build_hello_with_options(client_id, password, browser_host, resume, false)
}

pub fn build_hello_with_options(
    client_id: &str,
    password: Option<&str>,
    browser_host: Option<(&str, &str)>,
    resume: Option<(&str, u64)>,
    tp3_shm: bool,
) -> String {
    build_hello_with_device(client_id, password, browser_host, resume, tp3_shm, None)
}

pub fn build_hello_with_device(
    client_id: &str,
    password: Option<&str>,
    browser_host: Option<(&str, &str)>,
    resume: Option<(&str, u64)>,
    tp3_shm: bool,
    device: Option<(&str, &str)>,
) -> String {
    let mut capabilities = json!({
        "hello_rejection": true,
        "evolvable_hello_rejection": true,
        "explicit_event_subscriptions": true,
        "selective_agent_timeline": true,
        "agent_active_turn_behaviors": true,
        "provider_subagents": true,
        "projected_subagent_timeline": true,
        "project_updates": true,
        "plugin_timeline_items": true,
        "plugin_binary_payloads": true,
        "owned_subscriptions": true,
        "all_providers": true,
        "projectless_workspaces": true,
        "workspace_waiting_status": true,
        "background_agents": true,
        "workspace_archive_warnings": true,
        "timeline_notifications": true,
        "timeline_replacement_invalidation": true,
        "timeline_rewind_operations": true,
        "timeline_provider_switches": true,
        "custom_mode_icons": true,
        "terminal_chunked_replay": true,
        // Advertise v1 in `turbopaseo` so older TP1 daemons negotiate v1 instead of downgrading,
        // while TP3 daemons read `turbopaseo_version` and upgrade to v3.
        "turbopaseo": crate::turbopaseo::TURBOPASEO_PROTOCOL_VERSION_V1,
        "turbopaseo_version": crate::turbopaseo::TURBOPASEO_PROTOCOL_VERSION
    });
    if tp3_shm {
        capabilities["tp3_shm"] = json!(true);
        #[cfg(unix)]
        {
            capabilities["tp3_shm_fd"] = json!(true);
        }
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        capabilities["tp3_zstd"] = json!(true);
    }
    if let Some((label, instance_id)) = browser_host {
        capabilities["browser_host"] = json!({
            "hostKind": "desktop app",
            "label": label,
            "instanceId": instance_id,
            "supportedCommands": BROWSER_AUTOMATION_COMMANDS,
        });
    }
    let mut msg = json!({
        "type": "hello",
        "clientId": client_id,
        "clientType": if cfg!(any(target_os = "ios", target_os = "android")) { "mobile" } else { "cli" },
        "protocolVersion": 1,
        "appVersion": env!("CARGO_PKG_VERSION"),
        "clientInfo": {
            "name": "hexu-ui",
            "platform": if cfg!(target_os = "ios") {
                "ios"
            } else if cfg!(target_os = "android") {
                "android"
            } else if cfg!(target_os = "macos") {
                "macos"
            } else if cfg!(windows) {
                "windows"
            } else {
                "linux"
            }
        },
        "capabilities": capabilities
    });
    if let Some((epoch, seq)) = resume {
        msg["resume"] = json!({
            "epoch": epoch,
            "seq": seq
        });
    }
    if let Some((public_key_b64, label)) = device {
        msg["capabilities"]["device_auth"] = json!(true);
        msg["device"] = json!({
            "alg": "ed25519",
            "publicKeyB64": public_key_b64,
            "label": label,
        });
    }
    if let Some(pw) = password
        && !pw.is_empty()
    {
        msg["auth"] = json!({ "kind": "password", "password": pw });
    }
    msg.to_string()
}

/// Registers this window as a Paseo browser automation host on daemons with `owned_subscriptions`.
pub fn build_browser_host_register(request_id: &str, label: &str, instance_id: &str) -> String {
    wrap_session(json!({
        "type": "browser.host.register.request",
        "requestId": request_id,
        "hostKind": "desktop app",
        "label": label,
        "instanceId": instance_id,
        "supportedCommands": BROWSER_AUTOMATION_COMMANDS,
    }))
}

/// Sends a browser automation command response back to the daemon.
pub fn build_browser_automation_response(payload: Value) -> String {
    wrap_session(json!({
        "type": "browser.automation.execute.response",
        "payload": payload,
    }))
}

pub fn wrap_session(message: Value) -> String {
    json!({
        "type": "session",
        "message": message,
    })
    .to_string()
}

/// `alerts` says whether this window can tell the user what an agent wants. The daemon tells their
/// phone otherwise.
pub fn build_set_event_subscriptions(request_id: &str, alerts: bool) -> String {
    build_set_event_subscriptions_with_clipboard(request_id, alerts, false)
}

/// Builds a `session.events.set_subscription.request`, opting into `"clipboard.sync.update"` only
/// when the daemon advertises `features.clipboardSync` and the user enabled clipboard sync.
pub fn build_set_event_subscriptions_with_clipboard(
    request_id: &str,
    alerts: bool,
    clipboard_sync: bool,
) -> String {
    let mut events = vec![
        "project.update",
        "providers_snapshot_update",
        "agent_attention_required",
        "agent_permission_request",
        "agent_permission_resolved",
        "checkout_status_update",
        "agent.provider_subagents.update",
        "agent.background_work.update",
        "status.server_info",
        "status.daemon_config_changed",
        "status.plugin_catalog_changed",
        "status.plugin_settings_changed",
        "plugin.notification",
    ];
    if clipboard_sync {
        events.push("clipboard.sync.update");
    }
    wrap_session(json!({
        "type": "session.events.set_subscription.request",
        "requestId": request_id,
        "notifications": alerts,
        "events": events,
    }))
}

/// A file uploaded to the daemon's staging directory via `file.upload.request`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct UploadedFileAttachment {
    pub id: String,
    pub file_name: String,
    pub mime_type: String,
    pub size: u64,
    pub path: String,
}

/// Binary opcodes matching `@getpaseo/protocol/binary-frames/file-transfer-wire.ts`.
pub const FILE_TRANSFER_OPCODE_BEGIN: u8 = 0x10;
pub const FILE_TRANSFER_OPCODE_CHUNK: u8 = 0x11;
pub const FILE_TRANSFER_OPCODE_END: u8 = 0x12;

pub fn build_file_upload_request(
    request_id: &str,
    file_name: &str,
    mime_type: &str,
    size: u64,
    modified_at: &str,
) -> String {
    wrap_session(json!({
        "type": "file.upload.request",
        "fileName": file_name,
        "mimeType": mime_type,
        "size": size,
        "modifiedAt": modified_at,
        "requestId": request_id,
    }))
}

pub fn encode_file_transfer_begin(
    request_id: &str,
    file_name: &str,
    mime_type: &str,
    size: u64,
    modified_at: &str,
) -> Result<Vec<u8>, String> {
    let req_bytes = request_id.as_bytes();
    if req_bytes.is_empty() || req_bytes.len() > u8::MAX as usize {
        return Err("File transfer requestId length out of bounds".into());
    }
    let metadata = serde_json::to_vec(&json!({
        "mime": mime_type,
        "size": size,
        "encoding": "binary",
        "modifiedAt": modified_at,
        "fileName": file_name,
    }))
    .map_err(|e| e.to_string())?;
    if metadata.len() > u16::MAX as usize {
        return Err("File transfer metadata is too long".into());
    }
    let mut out = Vec::with_capacity(2 + req_bytes.len() + 2 + metadata.len());
    out.push(FILE_TRANSFER_OPCODE_BEGIN);
    out.push(req_bytes.len() as u8);
    out.extend_from_slice(req_bytes);
    out.extend_from_slice(&(metadata.len() as u16).to_be_bytes());
    out.extend_from_slice(&metadata);
    Ok(out)
}

pub fn encode_file_transfer_chunk(request_id: &str, chunk: &[u8]) -> Result<Vec<u8>, String> {
    let req_bytes = request_id.as_bytes();
    if req_bytes.is_empty() || req_bytes.len() > u8::MAX as usize {
        return Err("File transfer requestId length out of bounds".into());
    }
    let mut out = Vec::with_capacity(2 + req_bytes.len() + chunk.len());
    out.push(FILE_TRANSFER_OPCODE_CHUNK);
    out.push(req_bytes.len() as u8);
    out.extend_from_slice(req_bytes);
    out.extend_from_slice(chunk);
    Ok(out)
}

pub fn encode_file_transfer_end(request_id: &str) -> Result<Vec<u8>, String> {
    let req_bytes = request_id.as_bytes();
    if req_bytes.is_empty() || req_bytes.len() > u8::MAX as usize {
        return Err("File transfer requestId length out of bounds".into());
    }
    let mut out = Vec::with_capacity(2 + req_bytes.len());
    out.push(FILE_TRANSFER_OPCODE_END);
    out.push(req_bytes.len() as u8);
    out.extend_from_slice(req_bytes);
    Ok(out)
}

pub fn build_clipboard_sync_publish(
    origin_id: &str,
    origin_label: Option<&str>,
    content_hash: &str,
    text: &str,
    sent_at_ms: u64,
) -> String {
    let mut msg = json!({
        "type": "clipboard.sync.publish",
        "originId": origin_id,
        "contentHash": content_hash,
        "text": text,
        "byteLength": text.len(),
        "sentAtMs": sent_at_ms,
    });
    if let Some(label) = origin_label.filter(|s| !s.is_empty()) {
        msg["originLabel"] = json!(label);
    }
    wrap_session(msg)
}

/// Tells the daemon what the user looks at and when they were last there, from which it works out
/// where to report that an agent wants something.
pub fn build_heartbeat(agent_id: Option<&str>, focused: bool, active_at: &str) -> String {
    build_terminal_heartbeat(agent_id, None, focused, active_at)
}

/// A heartbeat that names the terminal on screen too.
pub fn build_terminal_heartbeat(
    agent_id: Option<&str>,
    terminal_id: Option<&str>,
    focused: bool,
    active_at: &str,
) -> String {
    wrap_session(json!({
        "type": "client_heartbeat",
        "deviceType": "web",
        "focusedAgentId": agent_id,
        "focusedTerminalId": terminal_id,
        "lastActivityAt": active_at,
        "appVisible": focused,
    }))
}

pub fn build_plugin_list(request_id: &str) -> String {
    wrap_session(json!({
        "type": "plugin.list.request",
        "requestId": request_id
    }))
}

pub fn build_plugin_enable(request_id: &str, plugin_id: &str) -> String {
    wrap_session(json!({
        "type": "plugin.enable.request",
        "requestId": request_id,
        "pluginId": plugin_id
    }))
}

pub fn build_plugin_disable(request_id: &str, plugin_id: &str) -> String {
    wrap_session(json!({
        "type": "plugin.disable.request",
        "requestId": request_id,
        "pluginId": plugin_id
    }))
}

pub fn build_plugin_reload(request_id: &str, plugin_id: &str) -> String {
    wrap_session(json!({
        "type": "plugin.reload.request",
        "requestId": request_id,
        "pluginId": plugin_id
    }))
}

pub fn build_plugin_remove(request_id: &str, plugin_id: &str) -> String {
    wrap_session(json!({
        "type": "plugin.remove.request",
        "requestId": request_id,
        "pluginId": plugin_id
    }))
}

pub fn build_plugin_logs_get(request_id: &str, plugin_id: &str) -> String {
    wrap_session(json!({
        "type": "plugin.logs.get.request",
        "requestId": request_id,
        "pluginId": plugin_id
    }))
}

pub fn build_plugin_catalog_get(request_id: &str) -> String {
    wrap_session(json!({
        "type": "plugin.catalog.get.request",
        "requestId": request_id
    }))
}

pub fn build_plugin_rpc_subscribe(
    request_id: &str,
    plugin_id: &str,
    method: &str,
    input: Value,
) -> String {
    wrap_session(json!({
        "type": "plugin.rpc.subscribe.request",
        "requestId": request_id,
        "pluginId": plugin_id,
        "method": method,
        "input": input
    }))
}

pub fn build_project_list(request_id: &str) -> String {
    wrap_session(json!({
        "type": "project.list.request",
        "requestId": request_id
    }))
}

pub fn build_project_icon_get(request_id: &str, project_id: &str) -> String {
    wrap_session(json!({
        "type": "project.icon.get.request",
        "requestId": request_id,
        "projectId": project_id
    }))
}

pub fn build_plugin_rpc_invoke(
    request_id: &str,
    plugin_id: &str,
    method: &str,
    input: Value,
) -> String {
    wrap_session(json!({
        "type": "plugin.rpc.invoke.request",
        "requestId": request_id,
        "pluginId": plugin_id,
        "method": method,
        "input": input
    }))
}

pub fn build_fetch_agents(request_id: &str) -> String {
    wrap_session(json!({
        "type": "fetch_agents_request",
        "requestId": request_id,
        "scope": "active",
        "includeBackground": false,
        "page": { "limit": 200 },
        "subscribe": {}
    }))
}

pub fn build_fetch_workspaces(request_id: &str) -> String {
    wrap_session(json!({
        "type": "fetch_workspaces_request",
        "requestId": request_id,
        "includeBackground": false,
        "page": { "limit": 200 },
        "subscribe": {}
    }))
}

pub fn build_archive_workspace(request_id: &str, workspace_id: &str) -> String {
    wrap_session(json!({
        "type": "archive_workspace_request",
        "requestId": request_id,
        "workspaceId": workspace_id
    }))
}

pub fn build_set_workspace_pin(request_id: &str, workspace_id: &str, pinned: bool) -> String {
    wrap_session(json!({
        "type": "workspace.pin.set.request",
        "requestId": request_id,
        "workspaceId": workspace_id,
        "pinned": pinned
    }))
}

pub fn build_get_providers_snapshot(request_id: &str) -> String {
    wrap_session(json!({
        "type": "get_providers_snapshot_request",
        "requestId": request_id
    }))
}

pub fn build_daemon_get_status(request_id: &str) -> String {
    wrap_session(json!({
        "type": "daemon.get_status.request",
        "requestId": request_id,
        "includeProviders": true
    }))
}

pub fn build_hello_proof(signature_b64: &str) -> String {
    json!({
        "type": "hello.proof",
        "alg": "ed25519",
        "signatureB64": signature_b64,
    })
    .to_string()
}

pub fn build_lan_discovery_list(request_id: &str, observe: bool, probe: bool) -> String {
    wrap_session(json!({
        "type": "lan.discovery.list.request",
        "requestId": request_id,
        "observe": observe,
        "probe": probe
    }))
}

pub fn build_lan_pairing_pending_list(request_id: &str, observe: bool) -> String {
    wrap_session(json!({
        "type": "lan.pairing.pending.list.request",
        "requestId": request_id,
        "observe": observe
    }))
}

pub fn build_lan_pairing_start(
    request_id: &str,
    discovery_id: &str,
    include_relay: bool,
) -> String {
    wrap_session(json!({
        "type": "lan.pairing.start.request",
        "requestId": request_id,
        "discoveryId": discovery_id,
        "includeRelay": include_relay
    }))
}

pub fn build_lan_pairing_submit_pin(
    request_id: &str,
    pairing_id: &str,
    pin: &str,
    include_relay: bool,
    client_device_public_key_b64: Option<&str>,
    client_label: Option<&str>,
) -> String {
    let mut msg = json!({
        "type": "lan.pairing.submit_pin.request",
        "requestId": request_id,
        "pairingId": pairing_id,
        "pin": pin,
        "includeRelay": include_relay
    });
    if let Some(key) = client_device_public_key_b64 {
        msg["clientDevicePublicKeyB64"] = json!(key);
    }
    if let Some(label) = client_label {
        msg["clientLabel"] = json!(label);
    }
    wrap_session(msg)
}

pub fn build_lan_pairing_cancel(request_id: &str, pairing_id: &str) -> String {
    wrap_session(json!({
        "type": "lan.pairing.cancel.request",
        "requestId": request_id,
        "pairingId": pairing_id
    }))
}

pub fn build_daemon_relay_set(request_id: &str, enabled: bool) -> String {
    wrap_session(json!({
        "type": "daemon.relay.set.request",
        "requestId": request_id,
        "enabled": enabled,
        "confirmed": true
    }))
}

pub fn build_daemon_get_pairing_offer(request_id: &str) -> String {
    wrap_session(json!({
        "type": "daemon.get_pairing_offer.request",
        "requestId": request_id
    }))
}

pub fn build_access_policy_set_relay_auth(request_id: &str) -> String {
    wrap_session(json!({
        "type": "access.policy.set.request",
        "requestId": request_id,
        "relayRequiresAuth": true
    }))
}

/// Asks for the last entries, or the last ones before `before`. The daemon adds entries until the
/// first turn is whole.
pub fn build_fetch_timeline(
    request_id: &str,
    agent_id: &str,
    before: Option<&TimelineCursor>,
    limit: u32,
) -> String {
    let mut msg = json!({
        "type": "fetch_agent_timeline_request",
        "requestId": request_id,
        "agentId": agent_id,
        "direction": "tail",
        "limit": limit,
        "projection": "projected",
        "wholeTurns": true
    });
    if let Some(before) = before {
        msg["direction"] = json!("before");
        msg["cursor"] = json!(before);
    }
    wrap_session(msg)
}

/// Asks for the last `limit` entries, or the first ones behind `after`, without completing turns.
pub fn build_read_history(
    request_id: &str,
    agent_id: &str,
    after: Option<&TimelineCursor>,
    limit: u32,
) -> String {
    let mut msg = json!({
        "type": "fetch_agent_timeline_request",
        "requestId": request_id,
        "agentId": agent_id,
        "direction": "tail",
        "limit": limit,
        "projection": "projected"
    });
    if let Some(after) = after {
        msg["direction"] = json!("after");
        msg["cursor"] = json!(after);
    }
    wrap_session(msg)
}

/// Asks for a page of the archived agents, those last active first.
pub fn build_fetch_archived_agents(request_id: &str, cursor: Option<&str>) -> String {
    let mut page = json!({ "limit": 200 });
    if let Some(cursor) = cursor {
        page["cursor"] = json!(cursor);
    }
    wrap_session(json!({
        "type": "fetch_agent_history_request",
        "requestId": request_id,
        "filter": { "includeArchived": true, "archivedOnly": true },
        "sort": [{ "key": "updated_at", "direction": "desc" }],
        "page": page
    }))
}

pub fn build_release_subscription(request_id: &str, subscription_id: &str) -> String {
    wrap_session(json!({
        "type": "subscription.release.request",
        "requestId": request_id,
        "subscriptionId": subscription_id
    }))
}

pub fn build_subscribe_timeline(request_id: &str, agent_ids: &[String]) -> String {
    wrap_session(json!({
        "type": "agent.timeline.set_subscription.request",
        "requestId": request_id,
        "agentIds": agent_ids
    }))
}

pub fn build_list_provider_subagents(request_id: &str, parent_agent_id: &str) -> String {
    wrap_session(json!({
        "type": "agent.provider_subagents.list.request",
        "requestId": request_id,
        "parentAgentId": parent_agent_id,
        "includeArchived": false
    }))
}

pub fn build_fetch_provider_subagent_timeline(
    request_id: &str,
    parent_agent_id: &str,
    subagent_id: &str,
    before: Option<&TimelineCursor>,
    limit: u32,
) -> String {
    let mut message = json!({
        "type": "agent.provider_subagents.timeline.get.request",
        "requestId": request_id,
        "parentAgentId": parent_agent_id,
        "subagentId": subagent_id,
        "direction": if before.is_some() { "before" } else { "tail" },
        "limit": limit
    });
    if let Some(cursor) = before {
        message["cursor"] = json!(cursor);
    }
    wrap_session(message)
}

pub fn build_archive_provider_subagents(
    request_id: &str,
    parent_agent_id: &str,
    subagent_ids: &[String],
) -> String {
    wrap_session(json!({
        "type": "agent.provider_subagents.archive.request",
        "requestId": request_id,
        "parentAgentId": parent_agent_id,
        "subagentIds": subagent_ids
    }))
}

pub fn build_send_message(
    request_id: &str,
    agent_id: &str,
    text: &str,
    client_message_id: &str,
    active_turn_behavior: &str,
    images: &[(String, String)], // (base64_data, mime_type)
) -> String {
    let mut msg = json!({
        "type": "send_agent_message_request",
        "requestId": request_id,
        "agentId": agent_id,
        "text": text,
        "messageId": client_message_id,
        "activeTurnBehavior": active_turn_behavior
    });
    add_images(&mut msg, images);
    wrap_session(msg)
}

fn add_images(msg: &mut Value, images: &[(String, String)]) {
    if !images.is_empty() {
        let arr: Vec<Value> = images
            .iter()
            .map(|(data, mime)| json!({ "data": data, "mimeType": mime }))
            .collect();
        msg["images"] = Value::Array(arr);
    }
}

#[derive(Clone, Debug)]
pub struct SwitchProviderParams {
    pub agent_id: String,
    pub provider: String,
    pub model: Option<String>,
    pub mode_id: Option<String>,
    pub thinking_option_id: Option<String>,
    pub provider_options: serde_json::Map<String, Value>,
    /// `None` switches immediately without sending a prompt (requires `imperativeProviderSwitch`).
    pub text: Option<String>,
    pub client_message_id: String,
    pub images: Vec<(String, String)>,
    pub queue_if_running: bool,
}

pub fn build_switch_provider(request_id: &str, params: &SwitchProviderParams) -> String {
    let mut msg = json!({
        "type": "agent.provider.switch.request",
        "requestId": request_id,
        "agentId": params.agent_id,
        "provider": params.provider,
    });
    if let Some(ref text) = params.text {
        msg["text"] = json!(text);
        msg["messageId"] = json!(params.client_message_id);
    }
    if let Some(ref model) = params.model {
        msg["model"] = json!(model);
    }
    if let Some(ref mode_id) = params.mode_id {
        msg["modeId"] = json!(mode_id);
    }
    if let Some(ref thinking) = params.thinking_option_id {
        msg["thinkingOptionId"] = json!(thinking);
    }
    if !params.provider_options.is_empty() {
        msg["providerOptions"] = Value::Object(params.provider_options.clone());
    }
    add_images(&mut msg, &params.images);
    if params.queue_if_running {
        msg["activeTurnBehavior"] = json!("queue");
    }
    wrap_session(msg)
}

pub fn build_clear_attention(agent_id: &str) -> String {
    wrap_session(json!({
        "type": "clear_agent_attention",
        "agentId": agent_id
    }))
}

pub fn build_get_daemon_config(request_id: &str) -> String {
    wrap_session(json!({
        "type": "get_daemon_config_request",
        "requestId": request_id
    }))
}

pub fn build_resources_snapshot_request(request_id: &str, include_fs: bool) -> String {
    wrap_session(json!({
        "type": "resources.snapshot.request",
        "requestId": request_id,
        "includeFs": include_fs
    }))
}

/// Applies `patch` to the daemon settings.
pub fn build_set_daemon_config(request_id: &str, patch: &Value) -> String {
    wrap_session(json!({
        "type": "set_daemon_config_request",
        "requestId": request_id,
        "config": patch,
    }))
}

pub fn build_speech_local_models_list(request_id: &str) -> String {
    wrap_session(json!({
        "type": "speech.local_models.list.request",
        "requestId": request_id,
    }))
}

pub fn build_speech_local_models_download(request_id: &str, model_id: &str) -> String {
    wrap_session(json!({
        "type": "speech.local_models.download.request",
        "requestId": request_id,
        "modelId": model_id,
    }))
}

pub fn build_speech_local_models_delete(request_id: &str, model_id: &str) -> String {
    wrap_session(json!({
        "type": "speech.local_models.delete.request",
        "requestId": request_id,
        "modelId": model_id,
    }))
}

pub fn build_cancel_agent(request_id: &str, agent_id: &str) -> String {
    wrap_session(json!({
        "type": "cancel_agent_request",
        "requestId": request_id,
        "agentId": agent_id
    }))
}

/// Restarts the agent process and rereads its transcript.
pub fn build_reload_agent(request_id: &str, agent_id: &str) -> String {
    wrap_session(json!({
        "type": "refresh_agent_request",
        "requestId": request_id,
        "agentId": agent_id
    }))
}

pub fn build_archive_agent(request_id: &str, agent_id: &str) -> String {
    wrap_session(json!({
        "type": "archive_agent_request",
        "requestId": request_id,
        "agentId": agent_id
    }))
}

pub fn build_delete_agent(request_id: &str, agent_id: &str) -> String {
    wrap_session(json!({
        "type": "delete_agent_request",
        "requestId": request_id,
        "agentId": agent_id
    }))
}

#[derive(Clone, Debug, Serialize)]
pub struct CreateAgentParams {
    pub system_prompt: Option<String>,
    pub profile_name: Option<LaunchProfileMetadata>,
    pub provider: String,
    pub cwd: String,
    pub workspace_id: Option<String>,
    pub model: Option<String>,
    pub mode_id: Option<String>,
    pub thinking_option_id: Option<String>,
    #[serde(default)]
    pub provider_options: serde_json::Map<String, Value>,
    pub subscription_account_id: Option<String>,
    /// Whether a new Codex chat uses Daybreak. Without it, `paseo-daybreak` decides.
    pub daybreak: Option<bool>,
    pub initial_prompt: Option<String>,
    /// The id the first message gets in the history. The daemon picks one otherwise.
    pub client_message_id: Option<String>,
    pub images: Vec<(String, String)>,
    /// The id the agent gets. The daemon picks one otherwise.
    pub agent_id: Option<String>,
    /// The daemon derives a title from the prompt otherwise.
    pub title: Option<String>,
    pub sandbox: Option<Sandbox>,
}

/// What an agent is started with so that it stays in a sandbox.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Sandbox {
    /// Fields for the config of the agent, over those that it has.
    pub config: serde_json::Map<String, Value>,
    pub env: BTreeMap<String, String>,
}

/// Where `paseo-daybreak` keeps in an agent whether it uses Daybreak.
pub const DAYBREAK_KEY: &str = "paseo-daybreak.enabled";

#[derive(Clone, Debug, Serialize)]
pub struct LaunchProfileMetadata {
    pub name: String,
    pub cua_enabled: bool,
}

impl CreateAgentParams {
    /// What plugins on the daemon read when the agent starts.
    fn metadata(&self) -> Option<Value> {
        let mut metadata = serde_json::Map::new();
        if let Some(account) = self.subscription_account_id.as_ref().filter(|id| !id.trim().is_empty()) {
            metadata.insert("subscriptions.account".into(), json!(account));
        }
        if let Some(profile) = &self.profile_name {
            metadata.insert(LAUNCH_PROFILE_KEY.into(), json!(profile.name));
            if !profile.cua_enabled {
                metadata.insert(CUA_PROFILE_KEY.into(), json!(false));
            }
        }
        if let Some(on) = self.daybreak {
            metadata.insert(DAYBREAK_KEY.into(), json!(on));
        }
        (!metadata.is_empty()).then_some(Value::Object(metadata))
    }
}

pub fn build_create_agent(request_id: &str, params: &CreateAgentParams) -> String {
    build_create_agent_with_key(request_id, params, None)
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ForkContext {
    #[serde(rename = "type")]
    kind: String,
    mime_type: String,
    title: Option<String>,
    text: String,
}

impl ForkContext {
    pub(crate) fn from_response(value: &Value) -> Option<Self> {
        let attachment = Self::deserialize(value.get("attachment")?).ok()?;
        (attachment.kind == "text"
            && attachment.mime_type == "text/plain"
            && !attachment.text.trim().is_empty())
            .then_some(attachment)
    }
}

pub(crate) fn build_create_fork(
    request_id: &str,
    params: &CreateAgentParams,
    context: &ForkContext,
) -> String {
    build_agent_creation(request_id, params, None, Some(context))
}

pub fn build_create_agent_with_key(
    request_id: &str,
    params: &CreateAgentParams,
    idempotency_key: Option<&str>,
) -> String {
    build_agent_creation(request_id, params, idempotency_key, None)
}

fn build_agent_creation(
    request_id: &str,
    params: &CreateAgentParams,
    idempotency_key: Option<&str>,
    context: Option<&ForkContext>,
) -> String {
    let mut config = json!({
        "provider": params.provider,
        "cwd": params.cwd,
    });
    if let Some(prompt) = &params.system_prompt {
        config["systemPrompt"] = json!(prompt);
    }
    if let Some(ref m) = params.model {
        config["model"] = json!(m);
    }
    if let Some(ref mode) = params.mode_id {
        config["modeId"] = json!(mode);
    }
    if let Some(ref thinking) = params.thinking_option_id {
        config["thinkingOptionId"] = json!(thinking);
    }
    if !params.provider_options.is_empty() {
        config["providerOptions"] = Value::Object(params.provider_options.clone());
    }
    if let Some(ref title) = params.title {
        config["title"] = json!(title);
    }
    for (name, value) in params.sandbox.iter().flat_map(|sandbox| &sandbox.config) {
        config[name] = value.clone();
    }
    let mut msg = json!({
        "type": "agent.create.request",
        "requestId": request_id,
        "config": config,
        "subscribe": true
    });
    if let Some(key) = idempotency_key.filter(|k| !k.trim().is_empty()) {
        msg["idempotencyKey"] = json!(key);
    }
    if let Some(ref agent_id) = params.agent_id {
        msg["agentId"] = json!(agent_id);
    }
    if let Some(ref ws_id) = params.workspace_id
        && !ws_id.trim().is_empty()
    {
        msg["workspaceId"] = json!(ws_id);
    }
    if let Some(metadata) = params.metadata() {
        msg["metadata"] = metadata;
    }
    if let Some(ref prompt) = params.initial_prompt
        && !prompt.trim().is_empty()
    {
        msg["initialPrompt"] = json!(prompt);
    }
    if let Some(ref id) = params.client_message_id {
        msg["clientMessageId"] = json!(id);
    }
    if let Some(sandbox) = params.sandbox.as_ref().filter(|sandbox| !sandbox.env.is_empty()) {
        msg["env"] = json!(sandbox.env);
    }
    if let Some(context) = context {
        let mut attachment = json!(context);
        attachment["contextKind"] = json!("chat_history");
        msg["attachments"] = json!([attachment]);
    }
    add_images(&mut msg, &params.images);
    wrap_session(msg)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorktreeAction {
    #[default]
    BranchOff,
    Checkout,
}

impl WorktreeAction {
    pub const fn as_wire(self) -> &'static str {
        match self {
            Self::BranchOff => "branch-off",
            Self::Checkout => "checkout",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::BranchOff => "Branch off",
            Self::Checkout => "Check out",
        }
    }
}

#[derive(Clone, Debug)]
pub enum WorkspaceSource {
    Directory {
        path: String,
        project_id: Option<String>,
    },
    Worktree {
        cwd: String,
        project_id: Option<String>,
        action: WorktreeAction,
        ref_name: Option<String>,
        branch_name: Option<String>,
    },
    ManagedDirectory,
}

#[derive(Clone, Debug)]
pub struct CreateWorkspaceParams {
    pub source: WorkspaceSource,
    pub title: Option<String>,
    pub agent: Option<CreateAgentParams>,
    pub idempotency_key: Option<String>,
}

/// A branch a new worktree can start from.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BranchItem {
    pub name: String,
    /// Seconds since 1970.
    #[serde(default)]
    pub committer_date: i64,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GithubRepoItem {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub name_with_owner: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub visibility: String,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub clone_url: String,
}

pub fn build_workspace_create(request_id: &str, params: &CreateWorkspaceParams) -> String {
    build_workspace_create_with_key(request_id, params, params.idempotency_key.as_deref())
}

pub fn build_workspace_create_with_key(
    request_id: &str,
    params: &CreateWorkspaceParams,
    idempotency_key: Option<&str>,
) -> String {
    let source = match &params.source {
        WorkspaceSource::Directory { path, project_id } => {
            let mut s = json!({
                "kind": "directory",
                "path": path,
            });
            if let Some(pid) = project_id.as_deref().filter(|s| !s.is_empty()) {
                s["projectId"] = json!(pid);
            }
            s
        }
        WorkspaceSource::Worktree {
            cwd,
            project_id,
            action,
            ref_name,
            branch_name,
        } => {
            let mut s = json!({
                "kind": "worktree",
                "action": action.as_wire(),
            });
            if !cwd.is_empty() {
                s["cwd"] = json!(cwd);
            }
            if let Some(pid) = project_id.as_deref().filter(|s| !s.is_empty()) {
                s["projectId"] = json!(pid);
            }
            if let Some(r) = ref_name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                s["refName"] = json!(r);
            }
            if *action == WorktreeAction::BranchOff
                && let Some(b) = branch_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            {
                s["branchName"] = json!(b);
            }
            s
        }
        WorkspaceSource::ManagedDirectory => json!({ "kind": "managed_directory" }),
    };

    let mut msg = json!({
        "type": "workspace.create.request",
        "requestId": request_id,
        "subscribe": true,
        "source": source,
    });
    if let Some(key) = idempotency_key.filter(|k| !k.trim().is_empty()) {
        msg["idempotencyKey"] = json!(key);
    }
    if let Some(title) = params
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        msg["title"] = json!(title);
    }
    if let Some(ref ag) = params.agent {
        let mut config = json!({
            "provider": ag.provider,
            "cwd": ag.cwd,
        });
        if let Some(prompt) = &ag.system_prompt {
            config["systemPrompt"] = json!(prompt);
        }
        if let Some(ref m) = ag.model {
            config["model"] = json!(m);
        }
        if let Some(ref mode) = ag.mode_id {
            config["modeId"] = json!(mode);
        }
        if let Some(ref thinking) = ag.thinking_option_id {
            config["thinkingOptionId"] = json!(thinking);
        }
        if !ag.provider_options.is_empty() {
            config["providerOptions"] = Value::Object(ag.provider_options.clone());
        }
        let mut agent_obj = json!({ "config": config });
        if let Some(metadata) = ag.metadata() {
            agent_obj["metadata"] = metadata;
        }
        if let Some(ref prompt) = ag.initial_prompt
            && !prompt.trim().is_empty()
        {
            agent_obj["initialPrompt"] = json!(prompt);
            msg["firstAgentContext"] = json!({ "prompt": prompt });
        }
        if let Some(ref id) = ag.client_message_id {
            agent_obj["clientMessageId"] = json!(id);
        }
        add_images(&mut agent_obj, &ag.images);
        msg["agent"] = agent_obj;
    }
    wrap_session(msg)
}

pub fn build_project_add(request_id: &str, cwd: &str) -> String {
    wrap_session(json!({
        "type": "project.add.request",
        "requestId": request_id,
        "cwd": cwd,
    }))
}

pub fn build_project_create_directory(request_id: &str, parent_path: &str, name: &str) -> String {
    wrap_session(json!({
        "type": "project.create_directory.request",
        "requestId": request_id,
        "parentPath": parent_path,
        "name": name,
    }))
}

pub fn build_project_github_clone(
    request_id: &str,
    repo: &str,
    clone_protocol: Option<&str>,
    target_directory: &str,
) -> String {
    let mut msg = json!({
        "type": "project.github.clone.request",
        "requestId": request_id,
        "repo": repo,
        "targetDirectory": target_directory,
    });
    if let Some(proto) = clone_protocol {
        msg["cloneProtocol"] = json!(proto);
    }
    wrap_session(msg)
}

pub fn build_github_search_repositories(request_id: &str, query: &str, limit: u32) -> String {
    wrap_session(json!({
        "type": "workspace.github.search_repositories.request",
        "requestId": request_id,
        "query": query,
        "limit": limit,
    }))
}

/// Without a `cwd`, the daemon searches the home folder and answers with absolute paths.
pub fn build_directory_suggestions(request_id: &str, query: &str) -> String {
    wrap_session(json!({
        "type": "directory_suggestions_request",
        "requestId": request_id,
        "query": query,
        "includeFiles": false,
        "includeDirectories": true,
        "limit": 30,
    }))
}

pub fn build_branch_suggestions(request_id: &str, cwd: &str, query: &str) -> String {
    let mut msg = json!({
        "type": "branch_suggestions_request",
        "requestId": request_id,
        "cwd": cwd,
        "limit": 50,
    });
    if !query.is_empty() {
        msg["query"] = json!(query);
    }
    wrap_session(msg)
}

pub const DICTATION_AUDIO_FORMAT: &str = "audio/pcm;rate=16000;bits=16";

pub fn build_dictation_stream_start(
    dictation_id: &str,
    format: &str,
    context_terms: &[String],
) -> String {
    let mut msg = json!({
        "type": "dictation_stream_start",
        "dictationId": dictation_id,
        "format": format,
    });
    if !context_terms.is_empty() {
        msg["contextTerms"] = json!(context_terms);
    }
    wrap_session(msg)
}

pub fn build_dictation_stream_chunk(
    dictation_id: &str,
    seq: u32,
    audio_base64: &str,
    format: &str,
) -> String {
    wrap_session(json!({
        "type": "dictation_stream_chunk",
        "dictationId": dictation_id,
        "seq": seq,
        "audio": audio_base64,
        "format": format,
    }))
}

pub fn build_dictation_stream_finish(dictation_id: &str, final_seq: u32) -> String {
    wrap_session(json!({
        "type": "dictation_stream_finish",
        "dictationId": dictation_id,
        "finalSeq": final_seq,
    }))
}

pub fn build_dictation_stream_cancel(dictation_id: &str) -> String {
    wrap_session(json!({
        "type": "dictation_stream_cancel",
        "dictationId": dictation_id,
    }))
}

pub fn build_set_model(request_id: &str, agent_id: &str, model_id: Option<&str>) -> String {
    build_set_model_for_provider(request_id, agent_id, model_id, None)
}

pub fn build_set_model_for_provider(
    request_id: &str,
    agent_id: &str,
    model_id: Option<&str>,
    expected_provider: Option<&str>,
) -> String {
    let mut msg = json!({
        "type": "set_agent_model_request",
        "requestId": request_id,
        "agentId": agent_id,
        "modelId": model_id
    });
    if let Some(provider) = expected_provider.filter(|p| !p.is_empty()) {
        msg["expectedProvider"] = json!(provider);
    }
    wrap_session(msg)
}

pub fn build_set_mode(request_id: &str, agent_id: &str, mode_id: &str) -> String {
    build_set_mode_for_provider(request_id, agent_id, mode_id, None)
}

pub fn build_set_mode_for_provider(
    request_id: &str,
    agent_id: &str,
    mode_id: &str,
    expected_provider: Option<&str>,
) -> String {
    let mut msg = json!({
        "type": "set_agent_mode_request",
        "requestId": request_id,
        "agentId": agent_id,
        "modeId": mode_id
    });
    if let Some(provider) = expected_provider.filter(|p| !p.is_empty()) {
        msg["expectedProvider"] = json!(provider);
    }
    wrap_session(msg)
}

pub fn build_set_thinking(
    request_id: &str,
    agent_id: &str,
    thinking_option_id: Option<&str>,
) -> String {
    build_set_thinking_for_provider(request_id, agent_id, thinking_option_id, None)
}

pub fn build_set_thinking_for_provider(
    request_id: &str,
    agent_id: &str,
    thinking_option_id: Option<&str>,
    expected_provider: Option<&str>,
) -> String {
    let mut msg = json!({
        "type": "set_agent_thinking_request",
        "requestId": request_id,
        "agentId": agent_id,
        "thinkingOptionId": thinking_option_id
    });
    if let Some(provider) = expected_provider.filter(|p| !p.is_empty()) {
        msg["expectedProvider"] = json!(provider);
    }
    wrap_session(msg)
}

pub fn build_fetch_agent(request_id: &str, agent_id: &str) -> String {
    wrap_session(json!({
        "type": "fetch_agent_request",
        "requestId": request_id,
        "agentId": agent_id
    }))
}

pub fn build_provider_controls_list(
    request_id: &str,
    key: &ProviderControlsKey,
    provider_options: &serde_json::Map<String, Value>,
    legacy: bool,
) -> String {
    let mut draft = json!({
        "provider": key.provider,
        "cwd": key.cwd,
    });
    if let Some(ref mode_id) = key.mode_id {
        draft["modeId"] = json!(mode_id);
    }
    if let Some(ref model) = key.model {
        draft["model"] = json!(model);
    }
    if let Some(ref thinking) = key.thinking_option_id {
        draft["thinkingOptionId"] = json!(thinking);
    }
    if !provider_options.is_empty() {
        let field = if legacy { "featureValues" } else { "providerOptions" };
        draft[field] = Value::Object(provider_options.clone());
    }
    let msg_type = if legacy {
        "list_provider_features_request"
    } else {
        "provider.controls.list.request"
    };
    wrap_session(json!({
        "type": msg_type,
        "requestId": request_id,
        "draftConfig": draft
    }))
}

pub fn build_set_agent_feature_for_provider(
    request_id: &str,
    agent_id: &str,
    feature_id: &str,
    value: &Value,
    expected_provider: Option<&str>,
) -> String {
    let mut msg = json!({
        "type": "set_agent_feature_request",
        "requestId": request_id,
        "agentId": agent_id,
        "featureId": feature_id,
        "value": value
    });
    if let Some(provider) = expected_provider.filter(|p| !p.is_empty()) {
        msg["expectedProvider"] = json!(provider);
    }
    wrap_session(msg)
}

pub fn build_apply_agent_options_for_provider(
    request_id: &str,
    agent_id: &str,
    key: &str,
    value: &Value,
    expected_provider: Option<&str>,
) -> String {
    let mut options = serde_json::Map::new();
    options.insert(key.to_owned(), value.clone());
    build_apply_agent_config(request_id, agent_id, &json!({ "options": options }), expected_provider)
}

pub fn build_apply_agent_config(
    request_id: &str,
    agent_id: &str,
    config: &Value,
    expected_provider: Option<&str>,
) -> String {
    let mut msg = json!({
        "type": "agent.config.apply.request",
        "requestId": request_id,
        "agentId": agent_id,
        "config": config
    });
    if let Some(provider) = expected_provider.filter(|p| !p.is_empty()) {
        msg["expectedProvider"] = json!(provider);
    }
    wrap_session(msg)
}

pub fn build_permission_response(
    agent_id: &str,
    request_id: &str,
    answer: &PermissionAnswer,
) -> String {
    wrap_session(json!({
        "type": "agent_permission_response",
        "agentId": agent_id,
        "requestId": request_id,
        "response": answer.to_json()
    }))
}

pub fn build_file_explorer_list(request_id: &str, cwd: &str, path: Option<&str>) -> String {
    let mut msg = json!({
        "type": "file_explorer_request",
        "requestId": request_id,
        "cwd": cwd,
        "mode": "list"
    });
    if let Some(p) = path
        && !p.is_empty()
    {
        msg["path"] = json!(p);
    }
    wrap_session(msg)
}

pub fn build_file_explorer_read(request_id: &str, cwd: &str, path: &str) -> String {
    wrap_session(json!({
        "type": "file_explorer_request",
        "requestId": request_id,
        "cwd": cwd,
        "path": path,
        "mode": "file",
        "maxBytes": 262144
    }))
}

pub fn build_file_explorer_read_image(request_id: &str, cwd: &str, path: &str) -> String {
    wrap_session(json!({
        "type": "file_explorer_request",
        "requestId": request_id,
        "cwd": cwd,
        "path": path,
        "mode": "file",
        "maxBytes": 16_777_216
    }))
}

pub fn build_checkout_status(request_id: &str, cwd: &str) -> String {
    wrap_session(json!({
        "type": "checkout_status_request",
        "requestId": request_id,
        "cwd": cwd
    }))
}

/// Subscribes to `cwd` diffs for [`crate::diff_stream`] (`highlight: false` skips server highlighting).
pub fn build_subscribe_diff(
    request_id: &str,
    cwd: &str,
    compare: &DiffCompare,
    ignore_whitespace: bool,
) -> String {
    let head = match &compare.head_rev {
        Some(rev) => json!({ "kind": "rev", "rev": rev }),
        None => json!({ "kind": "worktree" }),
    };
    let mut msg = json!({
        "type": "diff.subscribe.request",
        "requestId": request_id,
        "cwd": cwd,
        "base": { "kind": "rev", "rev": compare.base_rev },
        "head": head,
        "ignoreWhitespace": ignore_whitespace,
        "highlight": false
    });
    if compare.merge_base {
        msg["mergeBase"] = json!(true);
    }
    wrap_session(msg)
}

pub fn build_list_terminals(request_id: &str, cwd: Option<&str>) -> String {
    let mut msg = json!({
        "type": "list_terminals_request",
        "requestId": request_id
    });
    if let Some(c) = cwd {
        msg["cwd"] = json!(c);
    }
    wrap_session(msg)
}

/// The name that the daemon gets for a quick terminal.
pub const QUICK_TERMINAL_NAME: &str = "Quick Terminal";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuickTerminalTarget {
    pub workspace: String,
    pub id: String,
}

/// The colours that the daemon reports to a program that asks for them, each as `0xRRGGBB`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TerminalColors {
    pub foreground: u32,
    pub background: u32,
}

impl TerminalColors {
    fn to_json(self) -> Value {
        let [text, back] = [self.foreground, self.background].map(|rgb| format!("#{rgb:06x}"));
        json!({ "foreground": text, "background": back, "cursor": text })
    }
}

/// Without a workspace the daemon picks one by the folder.
pub fn build_create_terminal(
    request_id: &str,
    cwd: &str,
    workspace: Option<&str>,
    (rows, cols): (u16, u16),
    colors: TerminalColors,
    quick: Option<&QuickTerminalTarget>,
    install: Option<(&str, &[String])>,
) -> String {
    let mut message = json!({
        "type": "create_terminal_request",
        "requestId": request_id,
        "cwd": cwd,
        "defaultColors": colors.to_json(),
        "size": { "rows": rows, "cols": cols }
    });
    if let Some(workspace) = workspace {
        message["workspaceId"] = json!(workspace);
    }
    if let Some(quick) = quick {
        if !quick.id.is_empty() {
            message["terminalId"] = json!(quick.id);
        }
        message["name"] = json!(QUICK_TERMINAL_NAME);
    }
    if let Some((program, args)) = install {
        message["name"] = json!("Install smolvm");
        message["command"] = json!(program);
        message["args"] = json!(args);
    }
    wrap_session(message)
}

/// Asks for the terminals of a workspace now and after each change.
pub fn build_watch_terminals(request_id: &str, cwd: &str, workspace: Option<&str>) -> String {
    let mut message = json!({
        "type": "subscribe_terminals_request",
        "requestId": request_id,
        "cwd": cwd
    });
    if let Some(workspace) = workspace {
        message["workspaceId"] = json!(workspace);
    }
    wrap_session(message)
}

/// Ends the watch of a daemon that gave it no ID.
pub fn build_unwatch_terminals(cwd: &str, workspace: Option<&str>) -> String {
    let mut message = json!({ "type": "unsubscribe_terminals_request", "cwd": cwd });
    if let Some(workspace) = workspace {
        message["workspaceId"] = json!(workspace);
    }
    wrap_session(message)
}

pub fn build_terminal_colors(terminal_id: &str, colors: TerminalColors, claim: bool) -> String {
    wrap_session(json!({
        "type": "terminal_input",
        "terminalId": terminal_id,
        "message": {
            "type": "palette",
            "defaultColors": colors.to_json(),
            "intent": if claim { "claim" } else { "update" }
        }
    }))
}

pub fn build_subscribe_terminal(request_id: &str, terminal_id: &str, rows: u16, cols: u16) -> String {
    build_subscribe_terminal_with_resume(request_id, terminal_id, rows, cols, None)
}

pub fn build_subscribe_terminal_with_resume(
    request_id: &str,
    terminal_id: &str,
    rows: u16,
    cols: u16,
    resume: Option<(&str, u64)>,
) -> String {
    let mut message = json!({
        "type": "subscribe_terminal_request",
        "requestId": request_id,
        "terminalId": terminal_id,
        "restore": { "mode": "full-snapshot", "size": { "rows": rows, "cols": cols } }
    });
    if let Some((stream_epoch, offset)) = resume {
        message["resume"] = json!({
            "streamEpoch": stream_epoch,
            "offset": offset,
        });
    }
    wrap_session(message)
}

pub fn build_unsubscribe_terminal(terminal_id: &str) -> String {
    wrap_session(json!({ "type": "unsubscribe_terminal_request", "terminalId": terminal_id }))
}

pub fn build_terminal_resize(terminal_id: &str, rows: u16, cols: u16, claim: bool) -> String {
    wrap_session(json!({
        "type": "terminal_input",
        "terminalId": terminal_id,
        "message": {
            "type": "resize", "rows": rows, "cols": cols,
            "intent": if claim { "claim" } else { "update" }
        }
    }))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TerminalFrame {
    Output(Vec<u8>),
    Restore(Vec<u8>),
    ReplayBegin {
        rows: u16,
        cols: u16,
        stream_epoch: Option<String>,
        stream_offset: Option<u64>,
        preamble_bytes: u64,
    },
    ReplayData(Vec<u8>),
    ReplayEnd,
}

pub fn decode_terminal_frame(frame: &[u8]) -> Option<(u8, TerminalFrame)> {
    let (&opcode, frame) = frame.split_first()?;
    let (&slot, payload) = frame.split_first()?;
    let frame = match opcode {
        0x01 => TerminalFrame::Output(payload.to_vec()),
        0x05 => TerminalFrame::Restore(payload.to_vec()),
        0x06 => {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct Geometry {
                rows: u16,
                cols: u16,
                #[serde(default)]
                stream_epoch: Option<String>,
                #[serde(default)]
                stream_offset: Option<u64>,
                #[serde(default)]
                preamble_bytes: u64,
            }
            let Geometry {
                rows,
                cols,
                stream_epoch,
                stream_offset,
                preamble_bytes,
            } = serde_json::from_slice(payload).ok()?;
            if rows == 0 || cols == 0 || usize::from(rows) * usize::from(cols) > 512 * 256 {
                return None;
            }
            let stream_epoch = stream_epoch.filter(|s| !s.is_empty());
            TerminalFrame::ReplayBegin {
                rows,
                cols,
                stream_epoch,
                stream_offset,
                preamble_bytes,
            }
        }
        0x07 => TerminalFrame::ReplayData(payload.to_vec()),
        0x08 if payload.is_empty() => TerminalFrame::ReplayEnd,
        _ => return None,
    };
    Some((slot, frame))
}

pub fn build_terminal_input(terminal_id: &str, data: &str) -> String {
    wrap_session(json!({
        "type": "terminal_input",
        "terminalId": terminal_id,
        "message": {
            "type": "input",
            "data": data
        }
    }))
}

pub fn build_session_ping(request_id: &str, client_sent_at: u64) -> String {
    wrap_session(json!({
        "type": "ping",
        "requestId": request_id,
        "clientSentAt": client_sent_at
    }))
}

pub fn build_schedule_list(request_id: &str) -> String {
    wrap_session(json!({
        "type": "schedule/list",
        "requestId": request_id
    }))
}

pub fn build_schedule_logs(request_id: &str, schedule_id: &str) -> String {
    wrap_session(json!({
        "type": "schedule/logs",
        "requestId": request_id,
        "scheduleId": schedule_id
    }))
}

pub fn build_schedule_pause(request_id: &str, schedule_id: &str) -> String {
    wrap_session(json!({
        "type": "schedule/pause",
        "requestId": request_id,
        "scheduleId": schedule_id
    }))
}

pub fn build_schedule_resume(request_id: &str, schedule_id: &str) -> String {
    wrap_session(json!({
        "type": "schedule/resume",
        "requestId": request_id,
        "scheduleId": schedule_id
    }))
}

pub fn build_schedule_run_once(request_id: &str, schedule_id: &str) -> String {
    wrap_session(json!({
        "type": "schedule/run-once",
        "requestId": request_id,
        "scheduleId": schedule_id
    }))
}

/// Creates a schedule, or with a `scheduleId` in `fields`, changes that one.
pub fn build_schedule_save(request_id: &str, mut fields: Value) -> String {
    let kind = if fields.get("scheduleId").is_some() { "schedule/update" } else { "schedule/create" };
    fields["type"] = json!(kind);
    fields["requestId"] = json!(request_id);
    wrap_session(fields)
}

pub fn build_schedule_delete(request_id: &str, schedule_id: &str) -> String {
    wrap_session(json!({
        "type": "schedule/delete",
        "requestId": request_id,
        "scheduleId": schedule_id
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_and_future_feature_advertisements_keep_server_info_readable() {
        for features in [Value::Null, json!({}), json!({"turbopaseo": null}), json!({"turbopaseo": 256})] {
            let received: ServerInfo = serde_json::from_value(json!({
                "serverId": "remote", "features": features,
            })).unwrap();
            assert_eq!(received.server_id, "remote");
            assert_eq!(received.features.turbopaseo, 0);
        }
        let current: ServerInfo = serde_json::from_value(json!({
            "serverId": "remote", "features": {"turbopaseo": 3, "futureFeature": true},
        })).unwrap();
        assert_eq!(current.features.turbopaseo, 3);
    }

    #[test]
    fn hello_rejections_explain_the_supported_sign_in_methods() {
        let rejection = |methods| hello_rejection_message(&json!({
            "reason": "auth_required", "accepts": methods,
        }));
        assert!(rejection(json!(["device_auth"])).contains("authorize this device"));
        assert!(rejection(json!(["device_auth", "password"])).contains("Enter the daemon password"));
        assert!(hello_rejection_message(&json!({
            "reason": "future_reason", "message": "This device is blocked",
        })).contains("This device is blocked"));
        assert!(hello_close_message(4002, "Invalid hello").unwrap().contains("update both"));
    }

    #[test]
    fn quota_stops_take_precedence_over_unread_and_clear_for_new_work() {
        let mut agent: AgentSnapshot = serde_json::from_value(json!({
            "status": "idle", "requiresAttention": true, "lastError": "You’ve hit your usage limit"
        }))
        .unwrap();
        assert_eq!(agent.agent_status(), AgentStatus::RateLimited);
        agent.last_error = None;
        agent.rate_limit_notice_at = Some("2026-12-28T00:01:00Z".parse().unwrap());
        assert_eq!(agent.agent_status(), AgentStatus::RateLimited);
        agent.status = "running".into();
        assert_eq!(agent.agent_status(), AgentStatus::Running);
        agent.status = "idle".into();
        agent.last_user_message_at = Some("2026-12-28T00:02:00Z".into());
        assert_eq!(agent.agent_status(), AgentStatus::Unread);
        agent.status = "error".into();
        agent.last_error = Some("Connection closed".into());
        assert_eq!(agent.agent_status(), AgentStatus::Failed);

        // Hibernated ("closed") agents preserve rate-limit and error attention status.
        let closed_rate_limited: AgentSnapshot = serde_json::from_value(json!({
            "status": "closed",
            "requiresAttention": true,
            "attentionReason": "error",
            "lastError": "You've hit your 5-hour limit · resets 1am (Asia/Singapore)"
        }))
        .unwrap();
        assert_eq!(closed_rate_limited.agent_status(), AgentStatus::RateLimited);

        let closed_read_rate_limited: AgentSnapshot = serde_json::from_value(json!({
            "status": "closed",
            "requiresAttention": false,
            "lastError": "You've hit your 5-hour limit · resets 1am (Asia/Singapore)"
        }))
        .unwrap();
        assert_eq!(closed_read_rate_limited.agent_status(), AgentStatus::RateLimited);

        let closed_error: AgentSnapshot = serde_json::from_value(json!({
            "status": "closed",
            "requiresAttention": true,
            "attentionReason": "error",
            "lastError": "Internal error"
        }))
        .unwrap();
        assert_eq!(closed_error.agent_status(), AgentStatus::Failed);
    }

    #[test]
    fn modes_and_thinking_levels_read_as_names() {
        let mode = |value: Value| serde_json::from_value::<AgentMode>(value).unwrap().label;
        assert_eq!(
            mode(json!({"id": "auto", "label": "Default Permissions"})),
            "Default permissions"
        );
        assert_eq!(
            mode(json!({"id": "auto-review", "label": "Auto-review"})),
            "Auto-review"
        );
        assert_eq!(mode(json!({"id": "full-access"})), "Full access");
        assert_eq!(
            mode(json!({"id": "bypassPermissions"})),
            "Bypass permissions"
        );
        let rich: AgentMode = serde_json::from_value(json!({
            "id": "auto",
            "label": "Auto",
            "description": "Writes outside workspace",
            "icon": "ShieldAlert",
            "colorTier": "moderate",
            "permissionTier": "dangerous",
            "isUnattended": false
        }))
        .unwrap();
        assert_eq!(rich.icon.as_deref(), Some("ShieldAlert"));
        assert_eq!(rich.color_tier.as_deref(), Some("moderate"));
        assert_eq!(rich.permission_tier.as_deref(), Some("dangerous"));
        assert!(!rich.is_unattended);
        let legacy: AgentMode = serde_json::from_value(json!({"id": "default", "icon": "  "})).unwrap();
        assert_eq!(legacy.icon, None);
        assert_eq!(legacy.color_tier, None);
        assert_eq!(legacy.permission_tier, None);
        let level = |value: Value| {
            serde_json::from_value::<ThinkingOption>(value)
                .unwrap()
                .label
        };
        assert_eq!(level(json!({"id": "high", "label": "high"})), "High");
        assert_eq!(
            level(json!({"id": "xhigh", "label": "xhigh"})),
            "Extra high"
        );
        assert_eq!(
            level(json!({"id": "xhigh", "label": "Extra High"})),
            "Extra high"
        );
        assert_eq!(level(json!({"id": "very_high"})), "Very high");
        assert_eq!(level(json!({"id": ""})), "");
    }

    #[test]
    fn tool_input_has_a_brief_and_reads_as_text() {
        let input = |value: Value| ToolInput::from(value);
        let sent = input(json!({"agentId": "a1", "prompt": "Fix it.\nThen test."}));
        assert_eq!(sent.brief, "Fix it.\nThen test.");
        assert_eq!(sent.text, "agentId: a1\nprompt:\nFix it.\nThen test.");
        assert_eq!(input(json!({"agentId": "a1", "limit": 100})).brief, "a1");
        assert_eq!(input(json!({"task_id": "b7"})).brief, "b7");
        assert_eq!(
            input(json!({"scale": "css", "wait": 2, "list": [1]})).brief,
            "css"
        );
        assert_eq!(
            input(json!({"scale": "css", "type": "png"})).brief,
            "scale: css, type: png"
        );
        assert_eq!(input(json!({"limit": 5})).brief, "limit: 5");
        assert_eq!(input(json!({})), ToolInput::default());
    }

    #[test]
    fn tool_output_is_shown_without_its_wrapping() {
        let output = |value: Value| {
            let detail = json!({"type": "unknown", "output": value});
            let detail: ToolCallDetail = serde_json::from_value(detail).unwrap();
            detail.output
        };
        assert_eq!(output(json!("{\"a\":1}")).as_deref(), Some("{\"a\":1}"));
        assert_eq!(
            output(json!({"output": "{\"a\": 1}"})).as_deref(),
            Some("a: 1")
        );
        let blocks = json!({"content": [{"type": "text", "text": "done"}], "_meta": {}});
        assert_eq!(output(blocks).as_deref(), Some("done"));
        assert_eq!(
            output(json!({"content": [{"type": "image"}]})).as_deref(),
            Some("content: [\n  {\n    \"type\": \"image\"\n  }\n]")
        );
        assert_eq!(output(Value::Null), None);
    }

    #[test]
    fn workspace_status_maps_all_daemon_state_buckets() {
        let status_for = |raw: &str| {
            WorkspaceDescriptor {
                status: raw.to_owned(),
                ..Default::default()
            }
            .workspace_status()
        };
        assert_eq!(status_for("needs_input"), AgentStatus::NeedsInput);
        assert_eq!(status_for("failed"), AgentStatus::Failed);
        assert_eq!(status_for("running"), AgentStatus::Running);
        assert_eq!(status_for("waiting"), AgentStatus::Running);
        assert_eq!(status_for("attention"), AgentStatus::Unread);
        assert_eq!(status_for("done"), AgentStatus::Idle);
        assert_eq!(status_for(""), AgentStatus::Idle);
    }

    #[test]
    fn workspace_display_name_falls_back_when_metadata_contains_only_an_id() {
        let mut ws = WorkspaceDescriptor {
            id: "wks_123".into(),
            name: "wks_123".into(),
            title: Some("wks_123".into()),
            workspace_directory: Some(r"C:\projects\gauntlet".into()),
            ..Default::default()
        };
        assert_eq!(ws.display_name(), "gauntlet");
        ws.title = Some("Review changes".into());
        assert_eq!(ws.display_name(), "Review changes");
        ws.title = None;
        ws.workspace_directory = None;
        assert_eq!(ws.display_name(), "Workspace");
    }

    #[test]
    fn a_main_workspace_goes_by_its_project_among_others() {
        let named = |name: &str, branch: &str| WorkspaceDescriptor {
            name: name.into(),
            branch: Some(branch.into()),
            project_display_name: Some("App".into()),
            ..Default::default()
        };
        let texts = |ws: &WorkspaceDescriptor| {
            let branch = ws.telling_branch().map(ToOwned::to_owned);
            (
                ws.title_across_projects().to_owned(),
                ws.name_beside_title().to_owned(),
                branch,
            )
        };
        let told = |title: &str, beside: &str, branch: Option<&str>| {
            (
                title.to_owned(),
                beside.to_owned(),
                branch.map(ToOwned::to_owned),
            )
        };
        assert_eq!(texts(&named("Main", "main")), told("App", "Main", None));
        assert_eq!(
            texts(&named("master", "dev")),
            told("App", "master", Some("dev"))
        );
        assert_eq!(
            texts(&named("Fix login", "main")),
            told("Fix login", "App", None)
        );
        assert_eq!(
            texts(&named("Fix login", "fix")),
            told("Fix login", "App", Some("fix"))
        );
        assert_eq!(texts(&named("fix", "fix")), told("fix", "App", None));
    }

    #[test]
    fn schedules_and_heartbeats_deserialize_from_daemon_wire_format() {
        let heartbeat: ScheduleSummary = serde_json::from_value(json!({
            "id": "sched-hb",
            "name": "PR check",
            "prompt": "Check CI status",
            "cadence": { "type": "every", "everyMs": 300000 },
            "target": { "type": "agent", "agentId": "agent-1" },
            "status": "active",
            "createdAt": "2026-12-28T00:00:00Z",
            "updatedAt": "2026-12-28T00:00:00Z",
            "nextRunAt": "2026-12-28T00:05:00Z",
            "lastRunAt": null,
            "pausedAt": null,
            "expiresAt": null,
            "maxRuns": 10
        }))
        .unwrap();
        assert!(heartbeat.is_heartbeat());
        assert_eq!(heartbeat.display_title(), "PR check");
        assert_eq!(
            heartbeat.cadence,
            ScheduleCadence::Every { every_ms: 300_000 }
        );
        assert_eq!(heartbeat.max_runs, Some(10));

        let cron: ScheduleSummary = serde_json::from_value(json!({
            "id": "sched-cron",
            "name": null,
            "prompt": "Run nightly sweep\nCheck dependencies",
            "cadence": { "type": "cron", "expression": "0 9 * * 1-5", "timezone": "UTC" },
            "target": {
                "type": "new-agent",
                "config": {
                    "provider": "claude",
                    "cwd": "/repo/app",
                    "model": "sonnet",
                    "isolation": "worktree",
                    "archiveOnFinish": true
                }
            },
            "status": "paused",
            "createdAt": "2026-12-27T00:00:00Z",
            "updatedAt": "2026-12-28T00:00:00Z",
            "nextRunAt": null,
            "lastRunAt": "2026-12-27T09:00:00Z",
            "pausedAt": "2026-12-28T00:00:00Z",
            "expiresAt": null,
            "maxRuns": null
        }))
        .unwrap();
        assert!(!cron.is_heartbeat());
        assert_eq!(cron.display_title(), "Run nightly sweep");
        for (prompt, title) in [("Check the build.", "Check the build"), ("Wait...", "Wait...")] {
            let unnamed = ScheduleSummary { prompt: prompt.into(), ..cron.clone() };
            assert_eq!(unnamed.display_title(), title);
        }
        assert!(
            matches!(cron.target, ScheduleTarget::NewAgent { ref config } if config.cwd == "/repo/app")
        );

        let newer: ScheduleSummary = serde_json::from_value(json!({
            "id": "sched-newer",
            "prompt": "Read the mail",
            "cadence": { "type": "on-event", "event": "mail" },
            "target": { "type": "workflow", "workflowId": "w1" },
        }))
        .unwrap();
        assert_eq!((newer.cadence, newer.target), (ScheduleCadence::Other, ScheduleTarget::Other));
    }

    #[test]
    fn profiles_preserve_extensions_and_read_legacy_options() {
        let old: DaemonConfig = serde_json::from_value(json!({})).unwrap();
        assert!(old.agent_profiles.is_empty());
        let features: ServerFeatures = serde_json::from_value(json!({})).unwrap();
        assert!(!features.agent_profiles);
        let features: ServerFeatures = serde_json::from_value(json!({"agentProfiles":true})).unwrap();
        assert!(features.agent_profiles);
        let profiles = json!([
            {"id":"p","provider":"local","name":"Review","featureValues":{"flag":true},"future":{"a":1}},
            {"id":"q","provider":"local","name":"Write","featureValues":{"flag":true},"options":{}}
        ]);
        let config: DaemonConfig = serde_json::from_value(json!({"agentProfiles":profiles})).unwrap();
        assert_eq!(config.agent_profiles[0].options().unwrap()["flag"], true);
        assert!(config.agent_profiles[1].options().unwrap().is_empty());
        assert_eq!(json!(config.agent_profiles), profiles);
    }

    #[test]
    fn parses_server_features_and_builds_provider_switch_request() {
        let info: ServerInfo = serde_json::from_value(json!({
            "serverId": "srv-1",
            "hostname": "devbox",
            "version": "0.24.0",
            "features": {
                "providerSwitching": true,
                "imperativeProviderSwitch": true,
                "agentMessageQueue": true,
                "databaseCompaction": true
            }
        }))
        .unwrap();
        assert!(info.features.provider_switching);
        assert!(info.features.imperative_provider_switch);
        assert!(info.features.agent_message_queue);
        assert!(info.features.database_compaction);

        let legacy: ServerInfo = serde_json::from_value(json!({
            "serverId": "srv-old",
            "hostname": "old",
            "version": "0.17.0"
        }))
        .unwrap();
        assert!(!legacy.features.provider_switching);
        assert!(!legacy.features.imperative_provider_switch);
        assert!(!legacy.features.agent_message_queue);
        assert!(!legacy.features.database_compaction);

        let mut provider_options = serde_json::Map::new();
        provider_options.insert("account".into(), json!("acct-work"));
        let raw = build_switch_provider(
            "sw-1",
            &SwitchProviderParams {
                agent_id: "a1".into(),
                provider: "codex".into(),
                model: Some("gpt-5.4".into()),
                mode_id: Some("auto".into()),
                thinking_option_id: Some("high".into()),
                provider_options,
                text: Some("Continue here".into()),
                client_message_id: "ui-msg-1".into(),
                images: vec![("YWJj".into(), "image/png".into())],
                queue_if_running: true,
            },
        );
        let parsed: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(parsed["type"], "session");
        let msg = &parsed["message"];
        assert_eq!(msg["type"], "agent.provider.switch.request");
        assert_eq!(msg["requestId"], "sw-1");
        assert_eq!(msg["agentId"], "a1");
        assert_eq!(msg["provider"], "codex");
        assert_eq!(msg["model"], "gpt-5.4");
        assert_eq!(msg["modeId"], "auto");
        assert_eq!(msg["thinkingOptionId"], "high");
        assert_eq!(msg["providerOptions"]["account"], "acct-work");
        assert_eq!(msg["text"], "Continue here");
        assert_eq!(msg["messageId"], "ui-msg-1");
        assert_eq!(msg["activeTurnBehavior"], "queue");
        assert_eq!(msg["images"][0]["mimeType"], "image/png");

        let minimal: Value = serde_json::from_str(&build_switch_provider(
            "sw-2",
            &SwitchProviderParams {
                agent_id: "a1".into(),
                provider: "claude".into(),
                model: None,
                mode_id: None,
                thinking_option_id: None,
                provider_options: serde_json::Map::new(),
                text: None,
                client_message_id: "ui-msg-2".into(),
                images: Vec::new(),
                queue_if_running: false,
            },
        ))
        .unwrap();
        assert!(minimal["message"].get("model").is_none());
        assert!(minimal["message"].get("modeId").is_none());
        assert!(minimal["message"].get("thinkingOptionId").is_none());
        assert!(minimal["message"].get("providerOptions").is_none());
        assert!(minimal["message"].get("text").is_none());
        assert!(minimal["message"].get("messageId").is_none());
        assert!(minimal["message"].get("images").is_none());
        assert!(minimal["message"].get("activeTurnBehavior").is_none());
    }

    #[test]
    fn build_create_agent_includes_thinking_and_subscription_account() {
        let raw = build_create_agent(
            "create-1",
            &CreateAgentParams {
                system_prompt: None,
                profile_name: None,
                provider: "claude".into(),
                cwd: "/repo".into(),
                workspace_id: None,
                model: Some("claude-opus-4".into()),
                mode_id: None,
                thinking_option_id: Some("high".into()),
                provider_options: serde_json::Map::new(),
                subscription_account_id: Some("work".into()),
                daybreak: Some(false),
                initial_prompt: Some("Hi".into()),
                client_message_id: Some("m1".into()),
                images: vec![("YWJj".into(), "image/png".into())],
                agent_id: Some("id".into()),
                title: Some("Greeting".into()),
                sandbox: Some(Sandbox {
                    config: json!({ "toolPolicy": { "unmatched": "deny" }, "title": "Kept in" }).as_object().unwrap().clone(),
                    env: BTreeMap::from([("A".into(), "b".into())]),
                }),
            },
        );
        let parsed: Value = serde_json::from_str(&raw).unwrap();
        let msg = &parsed["message"];
        assert_eq!(msg["agentId"], "id");
        assert_eq!(msg["clientMessageId"], "m1");
        assert_eq!(msg["config"]["title"], "Kept in", "the options of the sandbox count");
        assert_eq!(msg["config"]["toolPolicy"], json!({ "unmatched": "deny" }));
        assert_eq!(msg["env"], json!({ "A": "b" }));
        assert_eq!(msg["config"]["thinkingOptionId"], "high");
        assert_eq!(msg["metadata"], json!({ "subscriptions.account": "work", "paseo-daybreak.enabled": false }));
        assert_eq!(msg["images"], json!([{ "data": "YWJj", "mimeType": "image/png" }]));

        let bare: Value = serde_json::from_str(&build_create_agent(
            "create-2",
            &CreateAgentParams {
                system_prompt: None,
                profile_name: None,
                provider: "claude".into(),
                cwd: "/repo".into(),
                workspace_id: None,
                model: None,
                mode_id: None,
                thinking_option_id: None,
                provider_options: serde_json::Map::new(),
                subscription_account_id: None,
                daybreak: None,
                initial_prompt: None,
                client_message_id: None,
                images: Vec::new(),
                agent_id: None,
                title: None,
                sandbox: None,
            },
        ))
        .unwrap();
        assert!(bare["message"].get("agentId").is_none());
        assert!(bare["message"].get("clientMessageId").is_none());
        assert!(bare["message"]["config"].get("title").is_none());
        assert!(bare["message"]["config"].get("thinkingOptionId").is_none());
        assert!(bare["message"].get("metadata").is_none());
        assert!(bare["message"].get("env").is_none());
        assert!(bare["message"].get("images").is_none());
    }

    #[test]
    fn yolo_auto_approve_approves_permissions_and_skips_questions() {
        let bare: AgentPermissionRequest = serde_json::from_value(json!({
            "id": "p1",
            "kind": "tool",
            "name": "Bash",
        }))
        .unwrap();
        assert_eq!(
            bare.auto_approve_answer().unwrap().to_json(),
            json!({ "behavior": "allow" })
        );

        let opencode: AgentPermissionRequest = serde_json::from_value(json!({
            "id": "p2",
            "kind": "tool",
            "actions": [
                { "id": "deny", "label": "Deny", "behavior": "deny", "variant": "danger" },
                { "id": "allow_always", "label": "Allow always", "behavior": "allow", "variant": "secondary" },
                { "id": "allow_once", "label": "Allow once", "behavior": "allow", "variant": "primary" },
            ],
        }))
        .unwrap();
        assert_eq!(
            opencode.auto_approve_answer().unwrap().to_json(),
            json!({ "behavior": "allow", "selectedActionId": "allow_once" })
        );

        let plan: AgentPermissionRequest = serde_json::from_value(json!({
            "id": "p3",
            "kind": "plan",
            "actions": [
                { "id": "dismiss", "label": "Dismiss", "behavior": "deny", "variant": "danger" },
                { "id": "implement", "label": "Implement", "behavior": "allow", "variant": "primary" },
            ],
        }))
        .unwrap();
        assert_eq!(
            plan.auto_approve_answer().unwrap().to_json(),
            json!({ "behavior": "allow", "selectedActionId": "implement" })
        );

        let fallback_allow: AgentPermissionRequest = serde_json::from_value(json!({
            "id": "p4",
            "kind": "other",
            "actions": [
                { "id": "deny", "label": "Deny", "behavior": "deny" },
                { "id": "ok", "label": "Allow", "behavior": "allow" },
            ],
        }))
        .unwrap();
        assert_eq!(
            fallback_allow.auto_approve_answer().unwrap().to_json(),
            json!({ "behavior": "allow", "selectedActionId": "ok" })
        );
        assert_eq!([bare.allow_label(), opencode.allow_label(), plan.allow_label()], ["Allow once", "Allow once", "Implement"]);

        let deny_only: AgentPermissionRequest = serde_json::from_value(json!({
            "id": "p5",
            "kind": "other",
            "actions": [{ "id": "reject", "label": "Reject", "behavior": "deny" }],
        }))
        .unwrap();
        assert!(deny_only.auto_approve_answer().is_none());

        let question: AgentPermissionRequest = serde_json::from_value(json!({
            "id": "q1",
            "kind": "question",
            "input": { "questions": [{ "question": "Which env?", "header": "Env", "options": [{ "label": "staging" }] }] },
        }))
        .unwrap();
        assert!(question.auto_approve_answer().is_none());
    }

    #[test]
    fn agent_snapshot_parses_progress_metadata_and_clamps_bounds() {
        let mut snap = AgentSnapshot::default();
        assert_eq!(snap.progress(), None);

        snap.metadata.insert(
            AGENT_PROGRESS_METADATA_KEY.into(),
            json!({
                "percent": 64.6,
                "status": "  Running benchmarks  ",
                "updatedAt": "2026-12-29T03:50:00.000Z"
            }),
        );
        assert_eq!(
            snap.progress(),
            Some(AgentProgress {
                percent: 65,
                status: Some("Running benchmarks".into()),
                updated_at: Some("2026-12-29T03:50:00.000Z".into()),
            })
        );

        snap.metadata.insert(AGENT_PROGRESS_METADATA_KEY.into(), json!({ "percent": 150 }));
        assert_eq!(
            snap.progress(),
            Some(AgentProgress { percent: 100, status: None, updated_at: None })
        );

        snap.metadata.insert(AGENT_PROGRESS_METADATA_KEY.into(), json!({ "percent": "bad" }));
        assert_eq!(snap.progress(), None);
    }

    #[test]
    fn brief_input_formats_progress_calls() {
        assert_eq!(
            ToolInput::from(json!({ "percent": 42, "status": "Migrating" })).brief,
            "42% · Migrating"
        );
        assert_eq!(ToolInput::from(json!({ "percent": 100 })).brief, "100%");
        assert_eq!(ToolInput::from(json!({ "percent": null })).brief, "Cleared");
    }

    #[test]
    fn checkout_status_parses_comparison_base_ref_and_legacy_fallback() {
        let modern = CheckoutStatus::from_payload(&json!({
            "cwd": "/repo",
            "isGit": true,
            "currentBranch": "wip/fix",
            "isDirty": false,
            "baseRef": "main",
            "comparisonBaseRef": "refs/remotes/origin/main",
            "aheadBehind": { "ahead": 4, "behind": 1 }
        }))
        .unwrap();
        assert_eq!(modern.comparison_base_ref.as_deref(), Some("refs/remotes/origin/main"));
        assert_eq!(modern.base_ref_label(), Some("main"));
        assert_eq!((modern.ahead, modern.behind), (Some(4), Some(1)));

        // Explicit null on modern daemon does not fall back to unresolvable baseRef.
        let explicit_null = CheckoutStatus::from_payload(&json!({
            "cwd": "/repo",
            "isGit": true,
            "baseRef": "deleted-branch",
            "comparisonBaseRef": null
        }))
        .unwrap();
        assert_eq!(explicit_null.comparison_base_ref, None);

        // Older daemon omits comparisonBaseRef and falls back to baseRef.
        let legacy = CheckoutStatus::from_payload(&json!({
            "cwd": "/repo",
            "isGit": true,
            "baseRef": "main"
        }))
        .unwrap();
        assert_eq!(legacy.comparison_base_ref.as_deref(), Some("main"));
        assert_eq!(legacy.base_ref_label(), Some("main"));
    }

    #[test]
    fn build_subscribe_diff_encodes_all_uncommitted_and_committed_scopes() {
        let all: Value = serde_json::from_str(&build_subscribe_diff(
            "r1",
            "/repo",
            &DiffCompare::all("refs/remotes/origin/main".into()),
            false,
        ))
        .unwrap();
        assert_eq!(all["message"]["base"], json!({ "kind": "rev", "rev": "refs/remotes/origin/main" }));
        assert_eq!(all["message"]["head"], json!({ "kind": "worktree" }));
        assert_eq!(all["message"]["mergeBase"], json!(true));

        let committed: Value = serde_json::from_str(&build_subscribe_diff(
            "r2",
            "/repo",
            &DiffCompare::committed("refs/remotes/origin/main".into()),
            true,
        ))
        .unwrap();
        assert_eq!(committed["message"]["head"], json!({ "kind": "rev", "rev": "HEAD" }));
        assert_eq!(committed["message"]["mergeBase"], json!(true));
        assert_eq!(committed["message"]["ignoreWhitespace"], json!(true));

        let uncommitted: Value = serde_json::from_str(&build_subscribe_diff(
            "r3",
            "/repo",
            &DiffCompare::uncommitted(),
            false,
        ))
        .unwrap();
        assert_eq!(uncommitted["message"]["base"], json!({ "kind": "rev", "rev": "HEAD" }));
        assert_eq!(uncommitted["message"]["head"], json!({ "kind": "worktree" }));
        assert!(uncommitted["message"].get("mergeBase").is_none());
    }

    #[test]
    fn project_icon_revision_key_distinguishes_icons_and_none_sentinels() {
        let custom = ProjectDescriptor {
            project_icon_revision: Some("custom:deadbeef".into()),
            project_custom_icon_revision: Some("uuid-1".into()),
            ..Default::default()
        };
        assert_eq!(custom.icon_revision_key().as_deref(), Some("custom:deadbeef"));
        assert!(custom.has_icon());

        let auto_none = ProjectDescriptor {
            project_icon_revision: Some("automatic:none:v1".into()),
            ..Default::default()
        };
        assert_eq!(auto_none.icon_revision_key(), None);
        assert!(!auto_none.has_icon());

        let custom_none = ProjectDescriptor {
            project_icon_revision: Some("custom:none:uuid-2".into()),
            project_custom_icon_revision: Some("uuid-2".into()),
            ..Default::default()
        };
        assert_eq!(custom_none.icon_revision_key(), None);
        assert!(!custom_none.has_icon());

        let legacy_custom = ProjectDescriptor {
            project_icon_revision: None,
            project_custom_icon_revision: Some("uuid-legacy".into()),
            ..Default::default()
        };
        assert_eq!(legacy_custom.icon_revision_key().as_deref(), Some("custom:uuid-legacy"));
        assert!(legacy_custom.has_icon());

        let subs: Value = serde_json::from_str(&build_set_event_subscriptions("sub-1", true)).unwrap();
        let events = subs["message"]["events"].as_array().unwrap();
        assert!(events.iter().any(|v| v.as_str() == Some("project.update")));
        assert!(!events.iter().any(|v| v.as_str() == Some("clipboard.sync.update")));

        let subs_cb: Value = serde_json::from_str(
            &build_set_event_subscriptions_with_clipboard("sub-2", true, true),
        )
        .unwrap();
        let cb_events = subs_cb["message"]["events"].as_array().unwrap();
        assert!(cb_events.iter().any(|v| v.as_str() == Some("clipboard.sync.update")));
    }

    #[test]
    fn encodes_file_transfer_frames_and_clipboard_publish_wire_format() {
        let req: Value = serde_json::from_str(&build_file_upload_request(
            "up-1",
            "photo.png",
            "image/png",
            42,
            "2026-12-30T00:00:00Z",
        ))
        .unwrap();
        assert_eq!(req["message"]["type"], "file.upload.request");
        assert_eq!(req["message"]["fileName"], "photo.png");
        assert_eq!(req["message"]["size"], 42);

        let begin = encode_file_transfer_begin(
            "up-1",
            "photo.png",
            "image/png",
            42,
            "2026-12-30T00:00:00Z",
        )
        .unwrap();
        assert_eq!(begin[0], FILE_TRANSFER_OPCODE_BEGIN);
        assert_eq!(begin[1], 4);
        assert_eq!(&begin[2..6], b"up-1");
        let meta_len = u16::from_be_bytes([begin[6], begin[7]]) as usize;
        let meta: Value = serde_json::from_slice(&begin[8..8 + meta_len]).unwrap();
        assert_eq!(meta["mime"], "image/png");
        assert_eq!(meta["encoding"], "binary");
        assert_eq!(meta["fileName"], "photo.png");

        let chunk = encode_file_transfer_chunk("up-1", b"abc").unwrap();
        assert_eq!(chunk, [FILE_TRANSFER_OPCODE_CHUNK, 4, b'u', b'p', b'-', b'1', b'a', b'b', b'c']);

        let end = encode_file_transfer_end("up-1").unwrap();
        assert_eq!(end, [FILE_TRANSFER_OPCODE_END, 4, b'u', b'p', b'-', b'1']);

        let pub_msg: Value = serde_json::from_str(&build_clipboard_sync_publish(
            "orig-1",
            Some("studio"),
            "deadbeef",
            "hello",
            1234,
        ))
        .unwrap();
        assert_eq!(pub_msg["message"]["type"], "clipboard.sync.publish");
        assert_eq!(pub_msg["message"]["originId"], "orig-1");
        assert_eq!(pub_msg["message"]["originLabel"], "studio");
        assert_eq!(pub_msg["message"]["byteLength"], 5);
    }

    #[test]
    fn terminal_stream_resume_protocol_backwards_compatible() {
        // Older daemon omits terminalStreamResume -> defaults to false.
        let legacy: ServerFeatures = serde_json::from_value(json!({})).unwrap();
        assert!(!legacy.terminal_stream_resume);
        let modern: ServerFeatures =
            serde_json::from_value(json!({ "terminalStreamResume": true })).unwrap();
        assert!(modern.terminal_stream_resume);

        // Request without resume omits the field; request with resume includes epoch and offset.
        let plain: Value =
            serde_json::from_str(&build_subscribe_terminal("r1", "t1", 24, 80)).unwrap();
        assert!(plain["message"].get("resume").is_none());

        let resumed: Value = serde_json::from_str(&build_subscribe_terminal_with_resume(
            "r2",
            "t1",
            24,
            80,
            Some(("ep-1", 4096)),
        ))
        .unwrap();
        assert_eq!(
            resumed["message"]["resume"],
            json!({ "streamEpoch": "ep-1", "offset": 4096 })
        );

        // ReplayBegin frame decodes both legacy (no stream metadata) and modern payloads.
        let mut legacy_frame = vec![0x06, 3];
        legacy_frame.extend_from_slice(br#"{"rows":24,"cols":80,"retainedHistoryLines":10}"#);
        let (slot, frame) = decode_terminal_frame(&legacy_frame).unwrap();
        assert_eq!(slot, 3);
        assert_eq!(
            frame,
            TerminalFrame::ReplayBegin {
                rows: 24,
                cols: 80,
                stream_epoch: None,
                stream_offset: None,
                preamble_bytes: 0,
            }
        );

        let mut modern_frame = vec![0x06, 4];
        modern_frame.extend_from_slice(
            br#"{"rows":30,"cols":120,"retainedHistoryLines":50,"streamEpoch":"abc","streamOffset":999,"preambleBytes":8}"#,
        );
        let (slot, frame) = decode_terminal_frame(&modern_frame).unwrap();
        assert_eq!(slot, 4);
        assert_eq!(
            frame,
            TerminalFrame::ReplayBegin {
                rows: 30,
                cols: 120,
                stream_epoch: Some("abc".into()),
                stream_offset: Some(999),
                preamble_bytes: 8,
            }
        );
    }

    #[test]
    fn deserializes_agent_controls_options_and_legacy_features_fallback() {
        let modern_json = json!({
            "id": "a-modern",
            "provider": "codex",
            "cwd": "/repo",
            "model": "gpt-6.2-sol",
            "status": "idle",
            "controls": [
                {
                    "type": "select",
                    "key": "service_tier",
                    "label": "Speed",
                    "icon": "zap",
                    "desktopTrigger": "icon",
                    "defaultValue": "default",
                    "choices": [
                        { "value": "default", "label": "Standard" },
                        { "value": "flex", "label": "Flex", "description": "Slower processing, reduced usage" },
                        { "value": "fast", "label": "Fast" },
                        { "value": "ultrafast", "label": "Ultrafast" }
                    ]
                },
                {
                    "type": "toggle",
                    "key": "plan_mode",
                    "label": "Plan",
                    "icon": "list-todo",
                    "defaultValue": false
                },
                {
                    "type": "future_widget",
                    "key": "ignored"
                }
            ],
            "options": {
                "service_tier": "ultrafast",
                "plan_mode": true
            }
        });
        let modern: AgentSnapshot = serde_json::from_value(modern_json).unwrap();
        let controls = modern.effective_controls();
        let options = modern.effective_options();
        assert_eq!(controls.len(), 3);
        assert_eq!(controls[0].key(), Some("service_tier"));
        assert_eq!(controls[0].read_select(&options), Some("ultrafast"));
        assert!(controls[0].is_active(&options));
        assert_eq!(controls[1].key(), Some("plan_mode"));
        assert!(controls[1].read_toggle(&options));
        assert!(controls[1].is_active(&options));
        assert!(matches!(controls[2], AgentOptionControl::Unknown));

        // Legacy daemon sending only `features` without `controls` or `options`.
        let legacy_json = json!({
            "id": "a-legacy",
            "provider": "codex",
            "cwd": "/repo",
            "model": "gpt-6.2-sol",
            "status": "idle",
            "features": [
                {
                    "type": "select",
                    "id": "service_tier",
                    "label": "Speed",
                    "icon": "zap",
                    "value": "fast",
                    "options": [
                        { "id": "default", "label": "Standard", "isDefault": true },
                        { "id": "flex", "label": "Flex" },
                        { "id": "fast", "label": "Fast" },
                        { "id": "ultrafast", "label": "Ultrafast" }
                    ]
                },
                {
                    "type": "toggle",
                    "id": "fast_mode",
                    "label": "Fast",
                    "icon": "zap",
                    "value": true
                }
            ]
        });
        let mut legacy: AgentSnapshot = serde_json::from_value(legacy_json).unwrap();
        assert!(legacy.controls.is_none());
        assert!(legacy.options.is_none());
        assert_eq!(legacy.effective_controls().len(), 2);
        assert_eq!(
            legacy.effective_controls()[0].read_select(&legacy.effective_options()),
            Some("fast")
        );
        legacy.normalize_option_controls();
        let controls = legacy.controls.as_ref().unwrap();
        let options = legacy.options.as_ref().unwrap();
        assert_eq!(controls[0].read_select(options), Some("fast"));
        assert!(controls[1].read_toggle(options));
    }

    #[test]
    fn reconcile_provider_options_resets_unavailable_tiers_and_keeps_account() {
        let sol_controls = vec![AgentOptionControl::Select {
            key: "service_tier".into(),
            label: "Speed".into(),
            description: None,
            tooltip: None,
            icon: Some("zap".into()),
            desktop_trigger: Some(DesktopTrigger::Icon),
            default_value: Some("default".into()),
            choices: vec![
                AgentOptionChoice { value: "default".into(), label: "Standard".into(), description: None },
                AgentOptionChoice { value: "fast".into(), label: "Fast".into(), description: None },
                AgentOptionChoice { value: "ultrafast".into(), label: "Ultrafast".into(), description: None },
            ],
        }];
        let astra_controls = vec![AgentOptionControl::Select {
            key: "service_tier".into(),
            label: "Speed".into(),
            description: None,
            tooltip: None,
            icon: Some("zap".into()),
            desktop_trigger: Some(DesktopTrigger::Icon),
            default_value: Some("default".into()),
            choices: vec![
                AgentOptionChoice { value: "default".into(), label: "Standard".into(), description: None },
                AgentOptionChoice { value: "fast".into(), label: "Fast".into(), description: None },
            ],
        }];

        let mut opts = serde_json::Map::new();
        opts.insert("service_tier".into(), json!("ultrafast"));
        opts.insert("account".into(), json!("acct-1"));
        reconcile_provider_options(&sol_controls, &astra_controls, &mut opts);
        assert!(opts.get("service_tier").is_none(), "ultrafast must reset on model without it");
        assert_eq!(opts.get("account"), Some(&json!("acct-1")));

        // Switching to a model with no speed control clears service_tier too.
        opts.insert("service_tier".into(), json!("fast"));
        reconcile_provider_options(&astra_controls, &[], &mut opts);
        assert!(opts.get("service_tier").is_none());
        assert_eq!(opts.get("account"), Some(&json!("acct-1")));
    }

    #[test]
    fn build_option_rpcs_and_create_agent_provider_options() {
        let mut provider_options = serde_json::Map::new();
        provider_options.insert("service_tier".into(), json!("ultrafast"));
        let create_raw = build_create_agent(
            "c1",
            &CreateAgentParams {
                system_prompt: None,
                profile_name: None,
                provider: "codex".into(),
                cwd: "/repo".into(),
                workspace_id: Some("ws-1".into()),
                model: Some("gpt-6.2-sol".into()),
                mode_id: None,
                thinking_option_id: None,
                provider_options: provider_options.clone(),
                subscription_account_id: None,
                daybreak: None,
                initial_prompt: Some("Hello".into()),
                client_message_id: None,
                images: Vec::new(),
                agent_id: None,
                title: None,
                sandbox: None,
            },
        );
        let create: Value = serde_json::from_str(&create_raw).unwrap();
        assert_eq!(
            create["message"]["config"]["providerOptions"],
            json!({ "service_tier": "ultrafast" })
        );

        let key = ProviderControlsKey {
            provider: "codex".into(),
            cwd: "/repo".into(),
            model: Some("gpt-6.2-sol".into()),
            mode_id: None,
            thinking_option_id: Some("high".into()),
        };
        let list_modern: Value = serde_json::from_str(&build_provider_controls_list(
            "ctrls-1",
            &key,
            &provider_options,
            false,
        ))
        .unwrap();
        assert_eq!(list_modern["message"]["type"], "provider.controls.list.request");
        assert_eq!(list_modern["message"]["draftConfig"]["provider"], "codex");
        assert_eq!(list_modern["message"]["draftConfig"]["model"], "gpt-6.2-sol");
        assert_eq!(
            list_modern["message"]["draftConfig"]["providerOptions"],
            json!({ "service_tier": "ultrafast" })
        );

        let list_legacy: Value = serde_json::from_str(&build_provider_controls_list(
            "ctrls-2",
            &key,
            &provider_options,
            true,
        ))
        .unwrap();
        assert_eq!(list_legacy["message"]["type"], "list_provider_features_request");
        assert_eq!(
            list_legacy["message"]["draftConfig"]["featureValues"],
            json!({ "service_tier": "ultrafast" })
        );

        let apply: Value = serde_json::from_str(&build_apply_agent_options_for_provider(
            "opt-1",
            "a1",
            "service_tier",
            &json!("fast"),
            Some("codex"),
        ))
        .unwrap();
        assert_eq!(apply["message"]["type"], "agent.config.apply.request");
        assert_eq!(apply["message"]["config"]["options"]["service_tier"], "fast");
        assert_eq!(apply["message"]["expectedProvider"], "codex");

        let feat: Value = serde_json::from_str(&build_set_agent_feature_for_provider(
            "opt-2",
            "a1",
            "service_tier",
            &json!("fast"),
            Some("codex"),
        ))
        .unwrap();
        assert_eq!(feat["message"]["type"], "set_agent_feature_request");
        assert_eq!(feat["message"]["featureId"], "service_tier");
        assert_eq!(feat["message"]["value"], "fast");
    }
}
