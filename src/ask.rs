//! Requests whose answers go back as the daemon sent them, together with what was asked.

use crate::loss::Removal;
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Serialize)]
#[serde(untagged, rename_all_fields = "camelCase")]
pub enum CommandTarget {
    Agent(String),
    Draft {
        provider: String,
        cwd: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        mode_id: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        thinking_option_id: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum RenameTarget {
    Agent(String),
    Workspace(String),
    /// Gives a terminal a name that its programs cannot change.
    Terminal(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DatabaseCompactMode {
    Checkpoint,
    Vacuum,
}

impl DatabaseCompactMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Checkpoint => "checkpoint",
            Self::Vacuum => "vacuum",
        }
    }
}

/// A change of files in a workspace. The paths are relative to its folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileChange {
    Create { parent: String, name: String, folder: bool },
    Rename { path: String, name: String },
    Duplicate { path: String },
    Delete { path: String },
    /// Takes back what is not committed.
    Discard { paths: Vec<String> },
}

impl FileChange {
    /// What to say when it did not work.
    pub const fn failure(&self) -> &'static str {
        match self {
            Self::Create { .. } => "Not created",
            Self::Rename { .. } => "Not renamed",
            Self::Duplicate { .. } => "Not duplicated",
            Self::Delete { .. } => "Not deleted",
            Self::Discard { .. } => "Changes not discarded",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ask {
    PairingOffer(u64),
    ListRemoteDevices(u64),
    RevokeRemoteDevice { generation: u64, credential_id: String },
    PluginRegistry,
    CheckPluginUpdates,
    UpdatePlugin { id: String, proposal: Value },
    InstallPlugin(String),
    /// A registry plugin from a link, at the commit the reader confirmed.
    InstallPinnedPlugin { id: String, source: String, commit: String },
    EnablePluginsForRepo(String),
    EnablePluginsForManager(String),
    InstallManager(String),
    /// Keep a typed command locally until the plugin answers.
    Daybreak { plugin_id: String, agent_id: String, value: bool, command: Option<String>, seq: u64 },
    /// The messages waiting for an agent, and every change of them from now on.
    Queue { agent_id: String },
    /// Takes a waiting message back, into the message box if it is to be edited.
    WithdrawQueued { agent_id: String, message_id: String, edit: bool, fallback_text: Option<String> },
    /// Sends a waiting message now.
    PromoteQueued { agent_id: String, message_id: String, interrupt: bool },
    ForkTurn { agent_id: String, message_id: String },
    Commands(CommandTarget),
    /// Files and folders in `cwd` that match `query`.
    Files { cwd: String, query: String },
    /// Where the history of an agent has `query`, from `cursor` on.
    FindInHistory { agent_id: String, query: String, cursor: Option<u64> },
    SearchTranscripts { query: String, generation: u64, limit: usize },
    /// What an archive of the workspaces would stop or delete, for a removal that waits for it.
    InspectArchive { removal: Removal, workspace_ids: Vec<String> },
    /// Archives a workspace. The warnings of the daemon stop it unless it is forced.
    ArchiveWorkspace { workspace_id: String, force: bool },
    UndoArchive { workspace_id: String },
    /// Takes a project off the list and archives its workspaces. Lost work stops it unless it is forced.
    RemoveProject { project_id: String, force: bool },
    ListQuestions { agent_id: String, generation: u64 },
    AnswerQuestion { agent_id: String, question_id: String, answer: String },
    /// The shells and watches an agent left running.
    BackgroundWork { agent_id: String },
    StopBackgroundWork { agent_id: String, item_id: String, stop_token: String },
    TerminalHandoff {
        terminal_id: String,
        owner: Option<crate::protocol::TerminalControlOwner>,
    },
    Rename { target: RenameTarget, name: String },
    /// Restarts the process of an agent and reads its transcript again.
    ReloadAgent { agent_id: String },
    /// Marks every agent of a workspace as read.
    MarkWorkspaceRead { workspace_id: String },
    MarkWorkspaceUnread { workspace_id: String },
    ChangeFile { cwd: String, change: FileChange },
    /// Sessions of a provider that the server does not list, for the search that `generation` counts.
    ImportableSessions { provider: String, cwd: Option<String>, query: String, limit: u32, generation: u64 },
    DiscoverLiveSessions { generation: u64 },
    HandoffLiveSession { token: String, stop_external: bool },
    /// Makes an agent of a session, in the workspace of its folder unless one is given. `key` is how
    /// the page knows it.
    ImportSession { key: String, provider: String, handle: String, cwd: String, workspace_id: Option<String> },
    /// Runs safe SQLite maintenance on the daemon's `paseo.db`.
    CompactDaemonDatabase { mode: DatabaseCompactMode },
    SpydrWorktree { cwd: String, project_id: Option<String>, branch: String },
    /// Adds or looks up the directory project used to group Bug Reports workspaces.
    BugTriageAddProject { cwd: String },
    /// Sets the custom name of the Bug Reports project (e.g. `"hexu Bug Triage"`).
    BugTriageRenameProject { project_id: String, name: String },
    /// Creates a dedicated workspace for a single bug case inside the Bug Reports project.
    BugTriageCreateWorkspace { case_id: String, project_id: String, path: String, title: String },
    /// Updates the title of an existing Bug Reports workspace when triage or issue filing refines it.
    BugTriageRenameWorkspace { workspace_id: String, title: String },
    /// Requests a short-lived ticket to open a multiplexed TCP network tunnel to the daemon.
    NetworkTunnelTicket,
}
