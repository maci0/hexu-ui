//! The questions before an action that stops work or deletes files.

use crate::ask::{Ask, FileChange};
use crate::client::{NOT_CONNECTED, UiCommand};
use crate::display::{home_relative, plural, single_line_summary};
use crate::icons::Icon;
use crate::processes::terminal_is_idle;
use crate::protocol::BackgroundWorkItem;
use crate::state::{AppState, ConnectionState};
use crate::toast::Toast;
use crate::ui::bulk_archive::Preview;
use crossbeam_channel::{Receiver, TryRecvError};
use serde_json::Value;
use std::path::Path;
use crate::time::Instant;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_LOSS_QUESTION_REVISION: AtomicU64 = AtomicU64::new(1);

fn next_revision() -> u64 {
    NEXT_LOSS_QUESTION_REVISION.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Removal {
    Agent(String),
    /// The tab of an agent. The agent stays, and its background work is stopped.
    Tab(String),
    Workspace(String),
    Workspaces(Preview),
    Project(String),
    Terminal(String),
    Terminals(Vec<String>),
    /// A file or a folder, by its path in the workspace folder `cwd`.
    File { cwd: String, path: String },
    /// What is not committed in these files.
    Changes { cwd: String, paths: Vec<String> },
}

impl Removal {
    pub const fn verb(&self) -> &'static str {
        match self {
            Self::Agent(_) | Self::Workspace(_) | Self::Workspaces(_) => "Archive",
            Self::Project(_) => "Remove",
            Self::Tab(_) | Self::Terminal(_) | Self::Terminals(_) => "Close",
            Self::File { .. } => "Delete",
            Self::Changes { .. } => "Discard changes in",
        }
    }
}

/// What a removal takes away.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Loss {
    pub icon: Icon,
    pub text: String,
    /// Affected workspace when the prompt covers several.
    pub workspace: Option<String>,
}

impl Loss {
    const fn new(icon: Icon, text: String) -> Self {
        Self { icon, text, workspace: None }
    }

    const fn work(text: String) -> Self {
        Self::new(Icon::CircleStop, text)
    }

    const fn files(text: String) -> Self {
        Self::new(Icon::Trash, text)
    }

    fn terminal() -> Self {
        Self::work("What runs in this terminal will be stopped".to_owned())
    }

    const fn other(text: String) -> Self {
        Self::new(Icon::TriangleAlert, text)
    }

    fn unchecked(reason: &str) -> Self {
        let reason = reason.trim();
        if reason.is_empty() {
            Self::other("The workspace could not be checked".to_owned())
        } else {
            Self::other(format!("The workspace could not be checked: {reason}"))
        }
    }

    /// Reads a warning of the daemon. Plugins add their own, and so may a newer daemon.
    fn read(warning: &Value) -> Self {
        let text = |at: &str| warning.pointer(at).and_then(Value::as_str);
        let count = |at: &str| warning.pointer(at).and_then(Value::as_u64).map(|n| n as usize);
        let raw_message = text("/message").map(str::trim).filter(|s| !s.is_empty());
        let message = raw_message.unwrap_or("The daemon reported an unspecified warning");
        if let Some(plugin) = text("/plugin/name").map(str::trim).filter(|s| !s.is_empty()) {
            if text("/plugin/id") == Some("previews")
                && let Some((host, _)) = message
                    .strip_prefix("The preview at ")
                    .and_then(|s| s.split_once(" is still up"))
                && !host.trim().is_empty()
            {
                return Self::other(format!("The preview at {} will go offline", host.trim()));
            }
            return Self::other(format!("{plugin}: {message}"));
        }
        match text("/code") {
            Some("agents.running") => {
                let agents = count("/params/count").filter(|&n| n > 0).map(running_agents);
                Self::work(agents.unwrap_or_else(|| message.to_owned()))
            }
            Some("worktree.uncommitted_changes") => {
                let lines = |at| count(at).unwrap_or(0);
                let changed = line_changes(lines("/params/additions"), lines("/params/deletions"));
                let files = count("/params/files")
                    .filter(|&n| n > 0)
                    .map(|n| format!("{} will be deleted{changed}", plural(n, "uncommitted file")));
                Self::files(files.unwrap_or_else(|| {
                    if !changed.is_empty() {
                        format!("Uncommitted changes will be deleted{changed}")
                    } else {
                        message.to_owned()
                    }
                }))
            }
            Some("directory.not_empty") => {
                let entries = count("/params/entries")
                    .filter(|&n| n > 0)
                    .map(|n| format!("{} in its folder will be deleted", plural(n, "item")));
                Self::files(entries.unwrap_or_else(|| message.to_owned()))
            }
            Some("check_failed") => Self::unchecked(raw_message.unwrap_or("")),
            _ => Self::other(message.to_owned()),
        }
    }
}

fn add_workspace_warnings(
    workspaces: &std::collections::HashMap<String, crate::protocol::WorkspaceDescriptor>,
    id: &str,
    losses: &mut Vec<Loss>,
    warnings: Vec<Loss>,
) {
    if warnings.is_empty() {
        return;
    }
    let label = workspaces.get(id).map_or_else(|| id.to_owned(), |ws| {
        let name = single_line_summary(ws.display_name(), 80);
        let dir = ws.directory().trim();
        if dir.is_empty() {
            if name.is_empty() { id.to_owned() } else { name }
        } else {
            let path = home_relative(Path::new(dir));
            if name.is_empty() || name == path {
                path
            } else {
                format!("{name} · {path}")
            }
        }
    });
    losses.extend(warnings.into_iter().map(|mut warning| {
        warning.workspace = Some(label.clone());
        warning
    }));
}

fn running_agents(count: usize) -> String {
    format!("{} will be stopped", plural(count, "running agent"))
}

fn line_changes(additions: usize, deletions: usize) -> String {
    match (additions, deletions) {
        (0, 0) => String::new(),
        (added, 0) => format!(" (+{added})"),
        (0, removed) => format!(" (−{removed})"),
        (added, removed) => format!(" (+{added} −{removed})"),
    }
}

/// What the answer to [`Ask::InspectArchive`] says about `workspace_id`.
fn read_losses(answer: &Value, workspace_id: &str) -> Vec<Loss> {
    let results = answer.get("results").and_then(Value::as_array);
    let is_it = |result: &&Value| result.get("workspaceId").and_then(Value::as_str) == Some(workspace_id);
    let Some(result) = results.and_then(|results| results.iter().find(is_it)) else {
        return vec![Loss::unchecked("the daemon does not know it")];
    };
    let warnings = result.get("warnings").and_then(Value::as_array);
    let mut losses: Vec<_> = warnings.into_iter().flatten().map(Loss::read).collect();
    losses.sort_by_key(|loss| loss.icon != Icon::Trash);
    losses.extend(
        result
            .get("error")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(Loss::unchecked),
    );
    losses
}

/// What closing the tab of an agent with this background work does to it. Empty if nothing runs.
fn background_losses(items: &[BackgroundWorkItem]) -> Vec<Loss> {
    let name = |item: &BackgroundWorkItem| {
        let description = item.description.as_deref().map(str::trim).filter(|text| !text.is_empty());
        let command = item.command.as_deref().map(str::trim).filter(|text| !text.is_empty());
        single_line_summary(description.or(command).unwrap_or("A background task"), 160)
    };
    let (stopped, left): (Vec<_>, Vec<_>) =
        items.iter().filter(|item| item.is_running()).partition(|item| item.is_stoppable());
    let mut losses: Vec<_> =
        stopped.iter().map(|item| Loss::work(format!("“{}” will be stopped", name(item)))).collect();
    if !losses.is_empty() {
        losses.push(Loss::other("Stopping a task can lose unsaved data or leave files half written".to_owned()));
    }
    let goes_on = |item: &&BackgroundWorkItem| {
        Loss::other(format!("“{}” cannot be stopped from here and will go on running", name(item)))
    };
    losses.extend(left.iter().map(goes_on));
    losses
}

/// A question that waits for the user, or for a check of whether it has to be asked.
pub struct LossQuestion {
    pub removal: Removal,
    pub name: String,
    pub losses: Vec<Loss>,
    /// What the user may fear to lose, but keeps.
    pub kept: Option<&'static str>,
    /// When the check of what would be lost began, until it ends.
    pub checking: Option<Instant>,
    /// Gets whether nothing runs in the terminal in question.
    idle: Option<Receiver<bool>>,
    /// Monotonic revision bumped whenever this question's loss list is created or updated.
    revision: u64,
}

/// Looks on a thread for processes in a terminal of this computer. Sends whether there are none.
fn check_terminal(terminal_id: String, ctx: egui::Context) -> Option<Receiver<bool>> {
    let (tx, idle) = crossbeam_channel::bounded(1);
    let spawned = std::thread::Builder::new().name("hexu-terminal-check".into()).spawn(move || {
        let _ = tx.send(terminal_is_idle(Path::new("/proc"), &terminal_id));
        ctx.request_repaint();
    });
    match spawned {
        Ok(_) => Some(idle),
        Err(error) => {
            log::warn!("cannot check the terminal: {error}");
            None
        }
    }
}

impl LossQuestion {
    fn new(
        removal: Removal,
        name: String,
        losses: Vec<Loss>,
        kept: Option<&'static str>,
        checking: Option<Instant>,
        idle: Option<Receiver<bool>>,
    ) -> Self {
        Self { removal, name, losses, kept, checking, idle, revision: next_revision() }
    }

    fn touch(&mut self) {
        self.revision = next_revision();
    }

    pub(crate) const fn revision(&self) -> u64 {
        self.revision
    }

    /// Dialog title for this prompt. Count summaries omit quotes and empty names fall back to a
    /// natural noun for the removal target.
    pub fn title(&self) -> String {
        let verb = self.removal.verb();
        match &self.removal {
            Removal::Workspaces(_) | Removal::Terminals(_) => {
                let summary = single_line_summary(&self.name, 80);
                if summary.is_empty() {
                    match &self.removal {
                        Removal::Workspaces(_) => "Archive these workspaces?".to_owned(),
                        Removal::Terminals(_) => "Close these terminals?".to_owned(),
                        _ => unreachable!(),
                    }
                } else {
                    format!("{verb} {summary}?")
                }
            }
            other => {
                let name = single_line_summary(&self.name, 80);
                if name.is_empty() {
                    match other {
                        Removal::Agent(_) => "Archive this agent?",
                        Removal::Tab(_) => "Close this tab?",
                        Removal::Workspace(_) => "Archive this workspace?",
                        Removal::Project(_) => "Remove this project?",
                        Removal::Terminal(_) => "Close this terminal?",
                        Removal::File { .. } => "Delete this item?",
                        Removal::Changes { .. } => "Discard these changes?",
                        Removal::Workspaces(_) | Removal::Terminals(_) => unreachable!(),
                    }
                    .to_owned()
                } else {
                    format!("{verb} “{name}”?")
                }
            }
        }
    }

    pub fn confirm_label(&self) -> &'static str {
        let deletes_files = self.losses.iter().any(|loss| loss.icon == Icon::Trash);
        match self.removal {
            Removal::Agent(_) | Removal::Workspace(_) | Removal::Workspaces(_) if deletes_files => {
                "Archive and delete files"
            }
            Removal::Project(_) if deletes_files => "Remove and delete files",
            Removal::Tab(_) if self.losses.iter().any(|loss| loss.icon == Icon::CircleStop) => {
                "Stop and close"
            }
            Removal::Changes { .. } => "Discard changes",
            _ => self.removal.verb(),
        }
    }
}

impl AppState {
    /// Archives an agent, after a question if that stops work.
    pub fn ask_to_archive_agent(&mut self, agent_id: String) {
        let losses = self.work_lost_with(&agent_id);
        if losses.is_empty() {
            self.archive_agent(agent_id);
            return;
        }
        let name = self.agents.get(&agent_id).map(|a| a.snapshot.display_title().to_owned());
        self.loss_question = Some(LossQuestion::new(
            Removal::Agent(agent_id),
            name.unwrap_or_default(),
            losses,
            None,
            None,
            None,
        ));
    }

    /// Closes the tab of an agent. Foreground, subagent, or background work would go on unseen, so
    /// it is stopped first, after a question.
    pub fn ask_to_close_tab(&mut self, agent_id: &str) {
        if self.closing_tabs.contains_key(agent_id) {
            return;
        }
        let Some(agent) = self.agents.get(agent_id).map(|agent| &agent.snapshot) else {
            self.close_tab(agent_id);
            return;
        };
        let mut losses = self.tab_work_losses(agent_id);
        let bg_count = agent.background_tasks();
        if losses.is_empty() && bg_count == 0 {
            self.close_tab(agent_id);
            return;
        }
        let name = agent.display_title().to_owned();
        let features = self.features();
        let stops = bg_count > 0 && features.agent_background_work && features.agent_background_work_stop;
        if bg_count > 0 && !stops {
            let running = plural(bg_count, "background task");
            losses.push(Loss::other(format!("{running} cannot be stopped from here and will go on running")));
        }
        let checking = stops.then(Instant::now);
        let removal = Removal::Tab(agent_id.to_owned());
        self.loss_question = Some(LossQuestion::new(removal, name, losses, None, checking, None));
        if stops {
            self.list_background_work(agent_id);
        }
    }

    /// Keeps what an agent runs in the background, and what the question about its tab says of it.
    pub(crate) fn take_background_work(&mut self, agent_id: String, items: Vec<BackgroundWorkItem>) {
        let is_it = |question: &&mut LossQuestion| matches!(&question.removal, Removal::Tab(id) if *id == agent_id);
        if self.loss_question.as_ref().is_some_and(|q| matches!(&q.removal, Removal::Tab(id) if *id == agent_id)) {
            let mut losses = self.tab_work_losses(&agent_id);
            losses.extend(background_losses(&items));
            if let Some(question) = self.loss_question.as_mut().filter(is_it) {
                question.checking = None;
                question.losses = losses;
                question.touch();
                if question.losses.is_empty() {
                    self.loss_question = None;
                    self.close_tab(&agent_id);
                }
            }
        }
        self.background_work.insert(agent_id, items);
    }

    /// Leaves a tab open whose background work could not be listed, as it could not be stopped.
    pub(crate) fn keep_unchecked_tab(&mut self, agent_id: &str, reason: &str) {
        let waits = |question: &mut LossQuestion| {
            question.checking.is_some() && matches!(&question.removal, Removal::Tab(id) if id == agent_id)
        };
        if self.loss_question.take_if(waits).is_some() {
            self.show_toast(Toast::failed("Tab not closed, its background tasks are unknown").detail(reason));
        }
    }

    /// Stops the active work of an agent. Its tab closes once any stoppable background tasks end.
    fn stop_work_and_close_tab(&mut self, agent_id: String) {
        let active_self = self.agents.get(&agent_id).is_some_and(|a| {
            a.snapshot.is_running()
                || a.snapshot.has_pending_permissions()
                || self.active_provider_subagents(&agent_id) > 0
        });
        let children = self.subagents.descendants(&agent_id).filter(|id| {
            self.agents.get(*id).is_some_and(|a| a.snapshot.is_running() || a.snapshot.has_pending_permissions())
        });
        let mut cancelled = 0;
        for id in active_self.then_some(agent_id.as_str()).into_iter().chain(children) {
            self.send_cmd(UiCommand::CancelAgent { agent_id: id.to_owned() });
            cancelled += 1;
        }
        if cancelled > 0 {
            self.cancelling_closed_tabs.insert(agent_id.clone());
        }
        let items = self.background_work.get(&agent_id).into_iter().flatten();
        let stopped: Vec<_> = items.filter(|item| item.is_running() && item.is_stoppable()).cloned().collect();
        if stopped.is_empty() {
            if cancelled > 0 {
                self.show_toast(Toast::working(format!("Stopping {}", plural(cancelled, "agent"))));
            }
            self.close_tab(&agent_id);
            return;
        }
        self.show_toast(Toast::working(format!("Stopping {}", plural(stopped.len(), "background task"))));
        for item in &stopped {
            // The daemon refuses a second request to stop the same work.
            if !self.stopping_work.contains(&item.id) {
                self.stop_background_work(&agent_id, item);
            }
        }
        self.closing_tabs.insert(agent_id, stopped.into_iter().map(|item| item.id).collect());
    }

    /// Takes the answer to a request to stop background work. A tab that waits for it closes with the
    /// last of it, and stays open if some goes on.
    pub(crate) fn take_stop(&mut self, agent_id: &str, item_id: &str, refused: Option<String>) {
        let Some(waits) = self.closing_tabs.get_mut(agent_id) else {
            if let Some(reason) = refused {
                self.show_toast(Toast::failed("Background task not stopped").detail(reason));
            }
            return;
        };
        // Work that ends by itself before the request arrives is refused too.
        let runs = self.background_work.get(agent_id).is_some_and(|items| items.iter().any(|item| item.id == item_id));
        if let Some(reason) = refused.filter(|_| runs) {
            self.closing_tabs.remove(agent_id);
            self.show_toast(Toast::failed("Tab not closed, a background task still runs").detail(reason));
            return;
        }
        waits.remove(item_id);
        if waits.is_empty() {
            self.close_tab(agent_id);
        }
    }

    /// Whether a new build starts now. In a pause it starts by itself, but not before a question is
    /// answered and a tab that waits for its background work has closed: both would be forgotten.
    pub(crate) fn takes_restart(&mut self, paused: bool) -> bool {
        let is_settled = self.loss_question.is_none() && self.closing_tabs.is_empty();
        std::mem::take(&mut self.restart_requested) || paused && self.restarts_by_itself() && is_settled
    }

    pub(crate) fn ask_to_archive_batch(&mut self, preview: Preview) {
        if self.loss_question.is_some() || self.sweep.bulk.busy() || preview.ids.is_empty()
            || !matches!(self.connection, ConnectionState::Connected(_))
        {
            return;
        }
        self.sweep.bulk.force.clear();
        let name = preview.summary();
        let mut losses = Vec::new();
        let checks = self.features().workspace_archive_warnings;
        if !checks {
            let mut working = std::collections::HashMap::new();
            for agent in self.agents.values().filter(|agent| !agent.snapshot.is_finished()) {
                if let Some(id) = agent.snapshot.workspace_id.as_deref() {
                    *working.entry(id).or_insert(0) += 1;
                }
            }
            for id in &preview.ids {
                let warnings = self.seen_losses_with(id, working.get(id.as_str()).copied().unwrap_or(0));
                if !warnings.is_empty() {
                    self.sweep.bulk.force.insert(id.clone());
                    add_workspace_warnings(&self.workspaces, id, &mut losses, warnings);
                }
            }
        }
        let workspace_ids = preview.ids.clone();
        let removal = Removal::Workspaces(preview);
        self.loss_question = Some(LossQuestion::new(
            removal.clone(),
            name,
            losses,
            None,
            checks.then(Instant::now),
            None,
        ));
        if checks && !self.try_send_cmd(UiCommand::Ask(Ask::InspectArchive { removal, workspace_ids })) {
            self.loss_question = None;
            self.show_toast(Toast::warning("Not archived").detail(NOT_CONNECTED));
        }
    }

    /// Archives a workspace, after a question if that stops work or deletes files.
    pub fn ask_to_archive_workspace(&mut self, workspace_id: String) {
        if !matches!(self.connection, ConnectionState::Connected(_)) {
            self.show_toast(Toast::warning("Workspace not archived").detail(NOT_CONNECTED));
            return;
        }
        if self.sweep.bulk.contains(&workspace_id) {
            return;
        }
        let Some(workspace) = self.workspaces.get(&workspace_id) else {
            return;
        };
        let name = workspace.title_across_projects().to_owned();
        let removal = Removal::Workspace(workspace_id.clone());
        if self.features().workspace_archive_warnings {
            let checking = Some(Instant::now());
            let ask = Ask::InspectArchive { removal: removal.clone(), workspace_ids: vec![workspace_id] };
            self.loss_question = Some(LossQuestion::new(removal, name, Vec::new(), None, checking, None));
            self.ask(ask);
            return;
        }
        let losses = self.seen_losses(&workspace_id);
        if losses.is_empty() && self.sweep.confirming.as_ref() != Some(&workspace_id) {
            self.archive_workspace(workspace_id, false);
        } else {
            self.loss_question = Some(LossQuestion::new(removal, name, losses, None, None, None));
        }
    }

    /// Takes a project off the list after a question, as its workspaces go with it.
    pub fn ask_to_remove_project(&mut self, project_id: String, name: String) {
        if !matches!(self.connection, ConnectionState::Connected(_)) {
            self.show_toast(Toast::warning("Project not removed").detail(NOT_CONNECTED));
            return;
        }
        let of_project = self.workspaces.values().filter(|w| w.project_id.as_deref() == Some(&project_id));
        let mut workspace_ids: Vec<_> = of_project.map(|w| w.id.clone()).collect();
        workspace_ids.sort_unstable();
        let mut losses = Vec::new();
        if !workspace_ids.is_empty() {
            let text = format!("{} will be archived", plural(workspace_ids.len(), "workspace"));
            losses.push(Loss::new(Icon::Archive, text));
        }
        let checks = self.features().workspace_archive_warnings && !workspace_ids.is_empty();
        if !checks {
            let working = workspace_ids.iter().map(|id| self.unfinished_in(id)).sum();
            losses.extend((working > 0).then(|| Loss::work(running_agents(working))));
        }
        let removal = Removal::Project(project_id);
        self.loss_question = Some(LossQuestion::new(
            removal.clone(),
            name,
            losses,
            Some("The project folder stays on disk."),
            checks.then(Instant::now),
            None,
        ));
        if checks {
            self.ask(Ask::InspectArchive { removal, workspace_ids });
        }
    }

    /// Closes a terminal, after a question unless nothing runs in it. The daemon does not say, so
    /// this is known only for terminals on this computer, and only on Linux.
    pub fn ask_to_close_terminal(&mut self, terminal_id: String, name: String, ctx: &egui::Context) {
        let here = cfg!(target_os = "linux") && self.sees_processes();
        let idle = here.then(|| check_terminal(terminal_id.clone(), ctx.clone())).flatten();
        self.loss_question = Some(LossQuestion::new(
            Removal::Terminal(terminal_id),
            name,
            if idle.is_some() { Vec::new() } else { vec![Loss::terminal()] },
            None,
            idle.is_some().then(Instant::now),
            idle,
        ));
    }

    /// Closes several terminals after one question, as they are not checked.
    pub(crate) fn ask_to_close_terminals(&mut self, terminal_ids: Vec<String>) {
        if terminal_ids.is_empty() {
            return;
        }
        let loss = if terminal_ids.len() == 1 {
            Loss::terminal()
        } else {
            Loss::work("What runs in these terminals will be stopped".to_owned())
        };
        self.loss_question = Some(LossQuestion::new(
            Removal::Terminals(terminal_ids.clone()),
            plural(terminal_ids.len(), "terminal"),
            vec![loss],
            None,
            None,
            None,
        ));
    }

    pub(crate) fn ask_to_delete_file(&mut self, cwd: String, path: String, folder: bool) {
        let name = crate::state::files::file_name(&path).to_owned();
        let text = if folder { "The folder and everything in it will be deleted" } else { "The file will be deleted" };
        self.loss_question = Some(LossQuestion::new(
            Removal::File { cwd, path },
            name,
            vec![Loss::files(text.to_owned())],
            None,
            None,
            None,
        ));
    }

    /// Asks before the changes of `count` files are discarded, of which `added` are new.
    pub(crate) fn ask_to_discard(&mut self, cwd: String, paths: Vec<String>, name: String, count: usize, added: usize) {
        let mut losses = Vec::new();
        if count > added {
            losses.push(Loss::files(format!("Uncommitted changes in {} will be lost", plural(count - added, "file"))));
        }
        if added > 0 {
            losses.push(Loss::files(format!("{} will be deleted", plural(added, "new file"))));
        }
        let removal = Removal::Changes { cwd, paths };
        self.loss_question = Some(LossQuestion::new(removal, name, losses, None, None, None));
    }

    /// Takes the result of the check of a terminal, and closes the terminal if nothing runs in it.
    pub fn poll_terminal_check(&mut self) {
        let Some(question) = &mut self.loss_question else {
            return;
        };
        let idle = match question.idle.as_ref().map(Receiver::try_recv) {
            None | Some(Err(TryRecvError::Empty)) => return,
            Some(Ok(idle)) => idle,
            Some(Err(TryRecvError::Disconnected)) => false,
        };
        question.idle = None;
        question.checking = None;
        if idle {
            self.answer_loss_question(true);
        } else {
            question.losses.push(Loss::terminal());
            question.touch();
        }
    }

    pub(crate) fn take_inspection(
        &mut self,
        removal: &Removal,
        workspace_ids: &[String],
        output: Result<Value, String>,
    ) {
        let waits = |question: &&mut LossQuestion| question.checking.is_some() && question.removal == *removal;
        let Some(question) = self.loss_question.as_mut().filter(waits) else {
            return;
        };
        question.checking = None;
        match output {
            Ok(answer) => {
                for id in workspace_ids {
                    let mut losses = read_losses(&answer, id);
                    if matches!(removal, Removal::Workspaces(_)) {
                        // Only a warning from a completed, successful check authorizes force.
                        let hazard = losses.iter().any(|loss| matches!(loss.icon, Icon::Trash | Icon::CircleStop));
                        if hazard {
                            self.sweep.bulk.force.insert(id.clone());
                        }
                        add_workspace_warnings(&self.workspaces, id, &mut question.losses, losses);
                        continue;
                    }
                    if let (Removal::Project(_), Some(workspace)) = (removal, self.workspaces.get(id)) {
                        let name = single_line_summary(workspace.display_name(), 80);
                        let label = if !name.is_empty() {
                            name
                        } else {
                            let dir = workspace.directory().trim();
                            if dir.is_empty() {
                                id.clone()
                            } else {
                                home_relative(Path::new(dir))
                            }
                        };
                        for loss in &mut losses {
                            loss.workspace = Some(label.clone());
                        }
                    }
                    question.losses.append(&mut losses);
                }
            }
            Err(reason) => question.losses.push(Loss::unchecked(&reason)),
        }
        question.touch();
        if let Removal::Workspace(workspace_id) = removal
            && question.losses.is_empty()
            && self.sweep.confirming.as_ref() != Some(workspace_id)
        {
            self.loss_question = None;
            self.archive_workspace(workspace_id.clone(), false);
        }
    }

    pub fn answer_loss_question(&mut self, yes: bool) {
        // Until the daemon has said what would be lost, there is nothing to agree to.
        let undecided = |question: &mut LossQuestion| !yes || question.checking.is_none();
        let Some(question) = self.loss_question.take_if(undecided) else {
            return;
        };
        if let Removal::Workspace(id) = &question.removal {
            self.sweep.answer_archive(id, yes);
        }
        if !yes {
            return;
        }
        match question.removal {
            Removal::Agent(agent_id) => self.archive_agent(agent_id),
            Removal::Tab(agent_id) => self.stop_work_and_close_tab(agent_id),
            Removal::Workspace(workspace_id) => self.archive_workspace(workspace_id, !question.losses.is_empty()),
            Removal::Workspaces(preview) => {
                let current = preview.recheck(self);
                if current == preview {
                    self.send_bulk_archive(current.ids, false);
                } else if current.ids.is_empty() {
                    self.show_toast(Toast::warning("No matching workspaces left"));
                } else {
                    self.ask_to_archive_batch(current);
                }
            }
            Removal::Project(project_id) => {
                if !self.pending_project_removals.insert(project_id.clone()) {
                    return;
                }
                let label = single_line_summary(&question.name, 80);
                let removing = if label.is_empty() {
                    "Removing project".to_owned()
                } else {
                    format!("Removing {label}")
                };
                self.show_toast(Toast::working(removing));
                self.ask(Ask::RemoveProject { project_id, force: true });
            }
            Removal::Terminal(terminal_id) => self.send_cmd(UiCommand::CloseTerminal { terminal_id }),
            Removal::Terminals(terminal_ids) => {
                for terminal_id in terminal_ids {
                    self.send_cmd(UiCommand::CloseTerminal { terminal_id });
                }
            }
            Removal::File { cwd, path } => {
                self.change_file(cwd, FileChange::Delete { path });
            }
            Removal::Changes { cwd, paths } => {
                self.change_file(cwd, FileChange::Discard { paths });
            }
        }
        self.sidebar_tree.mark_dirty();
    }

    /// Foreground and subagent work stopped by closing the tab of `agent_id`.
    fn tab_work_losses(&self, agent_id: &str) -> Vec<Loss> {
        let Some(agent) = self.agents.get(agent_id).map(|a| &a.snapshot) else {
            return Vec::new();
        };
        let what = if self.subagents.owner(agent_id).is_some() { "subagent" } else { "agent" };
        let mut losses = Vec::new();
        if agent.has_pending_permissions() {
            losses.push(Loss::work(format!("The {what} waits for your answer and will be stopped")));
        } else if agent.is_running() {
            losses.push(Loss::work(format!("The {what} still works and will be stopped")));
        }
        match self.unfinished_descendants(agent_id).count() + self.active_provider_subagents(agent_id) {
            0 => {}
            1 => losses.push(Loss::work("Its working subagent will be stopped".to_owned())),
            below => losses.push(Loss::work(format!("Its {below} working subagents will be stopped"))),
        }
        losses
    }

    /// Work stopped by archiving agent and its subagents.
    fn work_lost_with(&self, agent_id: &str) -> Vec<Loss> {
        let Some(agent) = self.agents.get(agent_id).map(|a| &a.snapshot) else {
            return Vec::new();
        };
        let what = if self.subagents.owner(agent_id).is_some() { "subagent" } else { "agent" };
        let mut losses = Vec::new();
        if agent.has_pending_permissions() {
            losses.push(Loss::work(format!("The {what} waits for your answer and will be stopped")));
        } else if agent.is_running() {
            losses.push(Loss::work(format!("The {what} still works and will be stopped")));
        }
        let background = agent.background_work.map_or(0, |work| work.count);
        if background > 0 {
            losses.push(Loss::work(format!("{} will be stopped", plural(background, "background task"))));
        }
        match self.unfinished_descendants(agent_id).count() + self.active_provider_subagents(agent_id) {
            0 => {}
            1 => losses.push(Loss::work("Its working subagent will be stopped".to_owned())),
            below => losses.push(Loss::work(format!("Its {below} working subagents will be stopped"))),
        }
        losses
    }

    pub(crate) fn unfinished_descendants<'a>(&'a self, agent_id: &str) -> impl Iterator<Item = &'a str> + use<'a> {
        self.subagents.descendants(agent_id).filter(|id| {
            #[cfg(test)]
            tests::CHECKED.set(tests::CHECKED.get() + 1);
            self.agents.get(*id).is_some_and(|a| !a.snapshot.is_finished())
        })
    }

    fn unfinished_in(&self, workspace_id: &str) -> usize {
        let here = self.agents.values().filter(|a| a.snapshot.workspace_id.as_deref() == Some(workspace_id));
        here.filter(|a| !a.snapshot.is_finished()).count()
    }

    /// What this window knows would be lost with a workspace. An older daemon does not say.
    fn seen_losses(&self, workspace_id: &str) -> Vec<Loss> {
        self.seen_losses_with(workspace_id, self.unfinished_in(workspace_id))
    }

    fn seen_losses_with(&self, workspace_id: &str, working: usize) -> Vec<Loss> {
        let mut losses = Vec::new();
        let workspace = self.workspaces.get(workspace_id);
        let changes = workspace
            .filter(|workspace| workspace.workspace_kind == "worktree")
            .and_then(|workspace| workspace.diff_stat.as_ref())
            .map(|stat| line_changes(stat.additions, stat.deletions))
            .filter(|changes| !changes.is_empty());
        if let Some(changes) = changes {
            losses.push(Loss::files(format!("Changes that are not committed will be deleted{changes}")));
        }
        if working > 0 {
            losses.push(Loss::work(running_agents(working)));
        }
        losses
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::{ArchiveTarget, DaemonClientHandle};
    use crate::protocol::{ServerFeatures, ServerInfo};
    use crate::state::AgentEntry;
    use serde_json::json;
    use tokio::sync::mpsc::UnboundedReceiver;

    fn state(warns: bool) -> (AppState, UnboundedReceiver<UiCommand>) {
        let (cmd_tx, sent) = tokio::sync::mpsc::unbounded_channel();
        let (_events, event_rx) = crossbeam_channel::unbounded();
        let mut state = AppState::new(
            "ws://127.0.0.1:6767/ws".into(),
            None,
            crate::theme::ThemeKind::PaseoDark,
            fastframe_text::detect(),
            Some(DaemonClientHandle { cmd_tx, event_rx }),
            crate::config::AppConfig::default(),
        );
        let features = ServerFeatures { workspace_archive_warnings: warns, ..Default::default() };
        state.connection = ConnectionState::Connected(ServerInfo { features, ..Default::default() });
        let workspace = json!({
            "id": "ws", "name": "tokens", "projectId": "p", "workspaceKind": "worktree",
            "diffStat": { "additions": 12, "deletions": 0 },
        });
        state.workspaces.insert("ws".into(), serde_json::from_value(workspace).expect("workspace"));
        for (id, status) in [("busy", "running"), ("idle", "idle")] {
            let agent = json!({ "id": id, "title": id, "status": status, "workspaceId": "ws", "cwd": "/repo" });
            state.agents.insert(id.into(), AgentEntry::from_snapshot(serde_json::from_value(agent).expect("agent"), None));
        }
        (state, sent)
    }

    fn all(sent: &mut UnboundedReceiver<UiCommand>) -> Vec<UiCommand> {
        std::iter::from_fn(|| sent.try_recv().ok()).collect()
    }

    #[test]
    fn several_terminals_close_after_one_question() {
        let (mut state, mut sent) = state(false);
        state.ask_to_close_terminals(Vec::new());
        assert!(state.loss_question.is_none());
        let ids = ["t1", "t2"].map(str::to_owned).to_vec();
        state.ask_to_close_terminals(ids.clone());
        let question = state.loss_question.as_ref().expect("a question");
        assert_eq!((question.name.as_str(), question.confirm_label()), ("2 terminals", "Close"));
        assert!(all(&mut sent).is_empty());
        state.answer_loss_question(true);
        let closed: Vec<_> = all(&mut sent)
            .into_iter()
            .filter_map(|cmd| match cmd {
                UiCommand::CloseTerminal { terminal_id } => Some(terminal_id),
                _ => None,
            })
            .collect();
        assert_eq!(closed, ids);
    }

    fn texts(state: &AppState) -> Vec<&str> {
        let question = state.loss_question.as_ref().expect("a question");
        question.losses.iter().map(|loss| loss.text.as_str()).collect()
    }

    fn inspect_ws() -> Ask {
        Ask::InspectArchive { removal: Removal::Workspace("ws".into()), workspace_ids: vec!["ws".into()] }
    }

    fn inspected(warnings: Value) -> Result<Value, String> {
        Ok(json!({ "results": [{ "workspaceId": "ws", "warnings": warnings, "error": null }], "error": null }))
    }

    #[test]
    fn only_an_agent_that_works_is_asked_about() {
        let (mut state, mut sent) = state(true);
        state.ask_to_archive_agent("idle".into());
        assert!(state.loss_question.is_none());
        assert!(matches!(sent.try_recv(), Ok(UiCommand::Archive(ArchiveTarget::Agent(id))) if id == "idle"));

        state.ask_to_archive_agent("busy".into());
        assert_eq!(texts(&state), ["The agent still works and will be stopped"]);
        assert_eq!(state.loss_question.as_ref().unwrap().confirm_label(), "Archive");
        state.answer_loss_question(false);
        assert!(state.loss_question.is_none() && sent.try_recv().is_err());

        state.ask_to_archive_agent("busy".into());
        state.answer_loss_question(true);
        assert!(matches!(sent.try_recv(), Ok(UiCommand::Archive(ArchiveTarget::Agent(id))) if id == "busy"));
    }

    /// Gives "idle" a tab and the background work `items`, of which `running` count as running.
    fn with_background(items: Value, running: usize) -> (AppState, UnboundedReceiver<UiCommand>) {
        let (mut state, mut sent) = state(true);
        let features = ServerFeatures {
            agent_background_work: true,
            agent_background_work_stop: true,
            ..Default::default()
        };
        state.connection = ConnectionState::Connected(ServerInfo { features, ..Default::default() });
        let count = items.as_array().expect("a list").len();
        let work = json!({ "count": count, "runningCount": running });
        let agent = state.agents.get_mut("idle").expect("the agent");
        agent.snapshot.background_work = Some(serde_json::from_value(work).expect("a summary"));
        state.open_tabs = vec!["idle".into(), "busy".into()];
        state.ask_to_close_tab("idle");
        let asked = Ask::BackgroundWork { agent_id: "idle".into() };
        assert!(all(&mut sent).iter().any(|command| matches!(command, UiCommand::Ask(ask) if *ask == asked)));
        state.answer_loss_question(true);
        assert!(state.loss_question.is_some() && is_open(&state), "nothing is known yet");
        state.take_answer(asked, Ok(json!({ "items": items, "error": null })));
        (state, sent)
    }

    fn is_open(state: &AppState) -> bool {
        state.open_tabs.iter().any(|id| id == "idle") && !state.closed_tabs.contains("idle")
    }

    fn shell(id: &str) -> Value {
        json!({ "id": id, "kind": "shell", "description": null, "command": format!("run {id}"), "canStop": true, "stopToken": id })
    }

    fn stop(id: &str) -> Ask {
        Ask::StopBackgroundWork { agent_id: "idle".into(), item_id: id.into(), stop_token: id.into() }
    }

    fn stops(sent: &mut UnboundedReceiver<UiCommand>) -> Vec<Ask> {
        let stop = |command| match command {
            UiCommand::Ask(ask @ Ask::StopBackgroundWork { .. }) => Some(ask),
            _ => None,
        };
        all(sent).into_iter().filter_map(stop).collect()
    }

    const DATA_LOSS: &str = "Stopping a task can lose unsaved data or leave files half written";

    #[test]
    fn a_tab_without_background_work_closes_at_once() {
        let (mut state, _sent) = state(true);
        state.open_tabs = vec!["idle".into(), "busy".into()];
        state.ask_to_close_tab("idle");
        assert!(state.loss_question.is_none() && !is_open(&state));
    }

    #[test]
    fn a_running_tab_asks_and_cancels_the_agent_before_closing() {
        let (mut state, mut sent) = state(true);
        state.open_tabs = vec!["idle".into(), "busy".into()];
        state.ask_to_close_tab("busy");
        assert_eq!(texts(&state), ["The agent still works and will be stopped"]);
        assert_eq!(state.loss_question.as_ref().map(LossQuestion::confirm_label), Some("Stop and close"));
        assert!(!state.closed_tabs.contains("busy"));

        state.answer_loss_question(false);
        assert!(state.loss_question.is_none() && !state.closed_tabs.contains("busy") && all(&mut sent).is_empty());

        state.ask_to_close_tab("busy");
        state.answer_loss_question(true);
        assert!(state.closed_tabs.contains("busy"));
        assert!(state.cancelling_closed_tabs.contains("busy"));
        assert!(all(&mut sent).iter().any(|cmd| matches!(cmd, UiCommand::CancelAgent { agent_id } if agent_id == "busy")));

        // An in-flight running update before the cancel settles must not reopen the tab.
        assert!(!state.sync_closed_tab_activity("busy"));
        assert!(state.closed_tabs.contains("busy"));

        // Once the agent settles, the cancel guard clears; if it later resumes, the tab reopens.
        state.agents.get_mut("busy").unwrap().snapshot.status = "idle".into();
        assert!(!state.sync_closed_tab_activity("busy"));
        assert!(!state.cancelling_closed_tabs.contains("busy"));
        assert!(state.closed_tabs.contains("busy"));

        state.agents.get_mut("busy").unwrap().snapshot.status = "running".into();
        assert!(state.sync_closed_tab_activity("busy"));
        assert!(!state.closed_tabs.contains("busy"));
        assert!(state.open_tabs.iter().any(|id| id == "busy"));
    }

    #[test]
    fn a_running_tab_with_background_work_stays_open_if_only_background_ends() {
        let (mut state, _sent) = with_background(json!([shell("a")]), 1);
        state.agents.get_mut("idle").unwrap().snapshot.status = "running".into();
        state.take_background_work("idle".into(), Vec::new());
        assert!(state.loss_question.is_some() && is_open(&state));
        assert_eq!(texts(&state), ["The agent still works and will be stopped"]);
    }

    #[test]
    fn a_tab_with_working_provider_subagent_asks_and_cancels() {
        let (mut state, mut sent) = state(true);
        state.open_tabs = vec!["idle".into()];
        let sub = serde_json::from_value(json!({
            "id": "worker-1",
            "parentAgentId": "idle",
            "status": "running",
            "title": "swarm worker"
        }))
        .expect("provider subagent");
        state.provider_subagents.insert("idle".into(), vec![sub]);

        state.ask_to_close_tab("idle");
        assert_eq!(texts(&state), ["Its working subagent will be stopped"]);
        assert_eq!(state.loss_question.as_ref().map(LossQuestion::confirm_label), Some("Stop and close"));
        assert!(is_open(&state));

        state.answer_loss_question(true);
        assert!(!is_open(&state));
        assert!(all(&mut sent).iter().any(|cmd| matches!(cmd, UiCommand::CancelAgent { agent_id } if agent_id == "idle")));
    }

    #[test]
    fn a_tab_with_working_child_subagent_asks_and_cancels_child() {
        let (mut state, mut sent) = state(true);
        let child = json!({
            "id": "child",
            "title": "child",
            "status": "running",
            "workspaceId": "ws",
            "cwd": "/repo",
            "labels": { "paseo.parent-agent-id": "idle" }
        });
        state.agents.insert(
            "child".into(),
            AgentEntry::from_snapshot(serde_json::from_value(child).expect("child"), None),
        );
        state.rebuild_sorted_agents();
        state.open_tabs = vec!["idle".into()];

        state.ask_to_close_tab("idle");
        assert_eq!(texts(&state), ["Its working subagent will be stopped"]);
        assert!(is_open(&state));

        state.answer_loss_question(true);
        assert!(!is_open(&state));
        assert!(all(&mut sent).iter().any(|cmd| matches!(cmd, UiCommand::CancelAgent { agent_id } if agent_id == "child")));
    }

    thread_local! {
        pub(super) static CHECKED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    #[test]
    fn tab_checks_stop_at_first_work_but_confirmation_counts_all_and_cancels_in_order() {
        let (mut state, mut sent) = state(true);
        for (id, parent, status) in [
            ("a", "idle", "running"),
            ("b", "idle", "running"),
            ("c", "a", "idle"),
            ("d", "c", "running"),
            ("e", "a", "idle"),
        ] {
            let mut child = state.agents["idle"].clone();
            child.snapshot.id = id.into();
            child.snapshot.status = status.into();
            child.snapshot.labels = Some([(crate::subagents::PARENT_LABEL.to_owned(), parent.into())].into());
            child.snapshot.waiting_on = (id == "e").then_some(1);
            state.agents.insert(id.into(), child);
        }
        state.rebuild_sorted_agents();
        state.open_tabs = vec!["idle".into()];
        CHECKED.set(0);
        assert!(state.tab_has_active_work("idle"));
        assert_eq!(CHECKED.get(), 1);
        state.ask_to_close_tab("idle");
        assert_eq!(texts(&state), ["Its 4 working subagents will be stopped"]);
        state.answer_loss_question(true);
        let cancelled: Vec<_> = all(&mut sent).into_iter().filter_map(|cmd| match cmd {
            UiCommand::CancelAgent { agent_id } => Some(agent_id),
            _ => None,
        }).collect();
        assert_eq!(cancelled, ["a", "d", "b"]);
    }

    #[test]
    fn a_tab_closes_only_after_its_background_work_was_stopped() {
        let heartbeat = json!({ "id": "heartbeat:h", "kind": "heartbeat", "description": "check", "canStop": true, "stopToken": "h" });
        let watch = json!({ "id": "w", "kind": "monitor", "description": " watch the log " });
        let (mut state, mut sent) = with_background(json!([shell("a"), heartbeat, watch, shell("b")]), 3);
        let expected = [
            "“run a” will be stopped",
            "“run b” will be stopped",
            DATA_LOSS,
            "“watch the log” cannot be stopped from here and will go on running",
        ];
        assert_eq!(texts(&state), expected);
        assert_eq!(state.loss_question.as_ref().map(LossQuestion::confirm_label), Some("Stop and close"));

        state.answer_loss_question(true);
        assert_eq!(stops(&mut sent), [stop("a"), stop("b")]);
        state.ask_to_close_tab("idle");
        assert!(state.loss_question.is_none(), "it closes already");
        state.take_answer(stop("a"), Ok(json!({})));
        assert!(is_open(&state), "one still runs");
        state.take_answer(stop("b"), Ok(json!({})));
        assert!(!is_open(&state) && state.closing_tabs.is_empty());
    }

    #[test]
    fn a_no_leaves_the_tab_and_its_background_work() {
        let (mut state, mut sent) = with_background(json!([shell("a")]), 1);
        state.answer_loss_question(false);
        assert!(state.loss_question.is_none() && is_open(&state) && stops(&mut sent).is_empty());
    }

    #[test]
    fn a_tab_stays_if_its_background_work_goes_on() {
        let (mut state, _sent) = with_background(json!([shell("a"), shell("b")]), 2);
        state.answer_loss_question(true);
        state.take_answer(stop("a"), Err("timeout".into()));
        assert_eq!(
            state.toast_text().as_deref(),
            Some("Tab not closed, a background task still runs: Timeout")
        );
        state.take_answer(stop("b"), Ok(json!({})));
        assert!(is_open(&state));
    }

    #[test]
    fn a_tab_that_waits_to_close_is_forgotten_with_its_host() {
        let forget: [fn(&mut AppState); 2] = [AppState::clear_host_state, AppState::forget_requests];
        for forget in forget {
            let (mut state, _sent) = with_background(json!([shell("a")]), 1);
            state.answer_loss_question(true);
            assert!(state.closing_tabs.contains_key("idle"));
            forget(&mut state);
            assert!(state.closing_tabs.is_empty(), "its close button would do nothing");
        }
    }

    #[test]
    fn a_new_build_waits_for_a_tab_that_is_about_to_close() {
        let (mut state, _sent) = with_background(json!([shell("a")]), 1);
        assert!(!state.takes_restart(true), "the question is open");
        state.answer_loss_question(true);
        assert!(!state.takes_restart(true), "the work still ends");
        state.restart_requested = true;
        assert!(state.takes_restart(false) && !state.restart_requested, "the user may restart anyway");
        state.take_answer(stop("a"), Ok(json!({})));
        assert!(!is_open(&state) && state.takes_restart(true) && !state.takes_restart(false));
        state.config.restart_on_update = false;
        assert!(!state.takes_restart(true));
    }

    #[test]
    fn background_work_that_ends_by_itself_does_not_keep_the_tab() {
        let (mut state, _sent) = with_background(json!([shell("a")]), 1);
        state.answer_loss_question(true);
        state.take_background_work("idle".into(), Vec::new());
        state.take_answer(stop("a"), Err("Background work is no longer available to stop".into()));
        assert!(!is_open(&state));

        // It can also end before the user has answered.
        let (mut state, _sent) = with_background(json!([shell("a")]), 1);
        state.take_background_work("idle".into(), Vec::new());
        assert!(state.loss_question.is_none() && !is_open(&state));
    }

    #[test]
    fn the_question_about_a_tab_follows_its_background_work() {
        let (mut state, mut sent) = with_background(json!([shell("a")]), 1);
        let items = json!([shell("a"), shell("b")]);
        state.take_background_work("busy".into(), Vec::new());
        assert_eq!(texts(&state), ["“run a” will be stopped", DATA_LOSS], "that was another agent");
        state.take_background_work("idle".into(), serde_json::from_value(items).expect("items"));
        assert_eq!(texts(&state), ["“run a” will be stopped", "“run b” will be stopped", DATA_LOSS]);
        state.stop_background_work("idle", &serde_json::from_value(shell("a")).expect("an item"));
        state.answer_loss_question(true);
        assert_eq!(stops(&mut sent), [stop("a"), stop("b")], "none is asked to stop twice");
    }

    #[test]
    fn a_tab_stays_if_its_background_work_is_unknown() {
        let (mut state, _sent) = with_background(json!([shell("a")]), 1);
        state.answer_loss_question(false);
        state.ask_to_close_tab("idle");
        state.take_answer(Ask::BackgroundWork { agent_id: "idle".into() }, Err("no session".into()));
        assert!(state.loss_question.is_none() && is_open(&state));
    }

    #[test]
    fn a_daemon_that_cannot_stop_background_work_is_told_of() {
        let (mut state, mut sent) = with_background(json!([shell("a")]), 1);
        state.answer_loss_question(false);
        state.background_work.clear();
        state.connection = ConnectionState::Connected(ServerInfo::default());
        state.ask_to_close_tab("idle");
        assert_eq!(texts(&state), ["1 background task cannot be stopped from here and will go on running"]);
        assert_eq!(state.loss_question.as_ref().map(LossQuestion::confirm_label), Some("Close"));
        state.answer_loss_question(true);
        assert!(!is_open(&state) && stops(&mut sent).is_empty());
    }

    #[test]
    fn a_workspace_stays_until_what_it_loses_is_agreed_to() {
        let (mut state, mut sent) = state(true);
        state.ask_to_archive_workspace("ws".into());
        let ask = inspect_ws();
        assert!(matches!(sent.try_recv(), Ok(UiCommand::Ask(sent)) if sent == ask));
        state.answer_loss_question(true);
        assert!(state.loss_question.is_some(), "nothing is known yet");

        let warnings = json!([
            { "code": "agents.running", "message": "x", "params": { "count": 1 } },
            { "code": "worktree.uncommitted_changes", "message": "x", "params": { "files": 3, "additions": 12, "deletions": 4 } },
            { "code": "directory.not_empty", "message": "x", "params": { "entries": 2 } },
            { "code": "newer", "message": "Something else" },
            { "message": "still builds", "plugin": { "id": "ci", "name": "CI" } },
        ]);
        state.take_answer(ask, inspected(warnings));
        let expected = [
            "3 uncommitted files will be deleted (+12 −4)",
            "2 items in its folder will be deleted",
            "1 running agent will be stopped",
            "Something else",
            "CI: still builds",
        ];
        assert_eq!(texts(&state), expected);
        assert_eq!(state.loss_question.as_ref().unwrap().confirm_label(), "Archive and delete files");
        assert!(state.workspaces.contains_key("ws") && sent.try_recv().is_err());

        state.answer_loss_question(true);
        assert!(!state.workspaces.contains_key("ws"));
        let forced = Ask::ArchiveWorkspace { workspace_id: "ws".into(), force: true };
        assert!(all(&mut sent).iter().any(|command| matches!(command, UiCommand::Ask(ask) if *ask == forced)));
    }

    #[test]
    fn a_workspace_that_loses_nothing_goes_at_once() {
        let (mut state, _sent) = state(true);
        state.ask_to_archive_workspace("ws".into());
        state.take_answer(inspect_ws(), inspected(json!([])));
        assert!(state.loss_question.is_none() && !state.workspaces.contains_key("ws"));
    }

    #[test]
    fn a_project_goes_after_a_yes_with_what_its_workspaces_lose() {
        let (mut state, mut sent) = state(true);
        state.ask_to_remove_project("p".into(), "acme".into());
        let ask = Ask::InspectArchive { removal: Removal::Project("p".into()), workspace_ids: vec!["ws".into()] };
        assert!(matches!(&all(&mut sent)[..], [UiCommand::Ask(sent)] if *sent == ask));
        let warnings = json!([{ "code": "agents.running", "message": "x", "params": { "count": 1 } }]);
        state.take_answer(ask, inspected(warnings));
        assert_eq!(texts(&state), ["1 workspace will be archived", "1 running agent will be stopped"]);
        let losses = &state.loss_question.as_ref().expect("a question").losses;
        let workspaces: Vec<_> = losses.iter().map(|loss| loss.workspace.as_deref()).collect();
        assert_eq!(workspaces, [None, Some("tokens")]);
        state.answer_loss_question(true);
        let remove = Ask::RemoveProject { project_id: "p".into(), force: true };
        assert!(matches!(&all(&mut sent)[..], [UiCommand::Ask(sent)] if *sent == remove));
    }

    #[test]
    fn a_project_is_asked_about_even_if_nothing_is_lost() {
        let (mut state, mut sent) = state(true);
        state.workspaces.clear();
        state.ask_to_remove_project("p".into(), "acme".into());
        assert!(texts(&state).is_empty() && all(&mut sent).is_empty());
        assert!(state.loss_question.as_ref().is_some_and(|q| q.checking.is_none() && q.kept.is_some()));
    }

    #[test]
    fn a_terminal_closes_after_a_yes() {
        let (mut state, mut sent) = state(true);
        for (yes, closed) in [(false, 0), (true, 1)] {
            state.ask_to_close_terminal("t1".into(), "zsh".into(), &egui::Context::default());
            assert_eq!(texts(&state), ["What runs in this terminal will be stopped"], "on another computer");
            state.answer_loss_question(yes);
            assert_eq!(all(&mut sent).len(), closed);
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_terminal_on_this_computer_is_asked_about_only_if_something_runs_in_it() {
        use std::io::Write;
        use std::time::Duration;
        fn wait_for(mut done: impl FnMut() -> bool) {
            let deadline = Instant::now() + Duration::from_secs(20);
            while !done() {
                assert!(Instant::now() < deadline, "it takes too long");
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        let (mut state, mut sent) = state(true);
        let hostname = std::fs::read_to_string("/proc/sys/kernel/hostname").expect("a name");
        let info = ServerInfo { hostname: hostname.trim().to_owned(), ..Default::default() };
        state.connection = ConnectionState::Connected(info);
        let id = format!("hexu-ui-test-{}", std::process::id());
        let mut shell = std::process::Command::new("sh")
            .env("PASEO_TERMINAL_ID", &id)
            .stdin(std::process::Stdio::piped())
            .spawn()
            .expect("sh starts");
        let check = |state: &mut AppState| {
            state.ask_to_close_terminal(id.clone(), "sh".into(), &egui::Context::default());
            assert!(texts(state).is_empty(), "nothing is known yet");
            state.answer_loss_question(true);
            wait_for(|| {
                state.poll_terminal_check();
                state.loss_question.as_ref().is_none_or(|question| question.checking.is_none())
            });
        };
        let proc = Path::new("/proc");
        // The child is a copy of this test until it has become the shell.
        wait_for(|| terminal_is_idle(proc, &id));
        check(&mut state);
        assert!(state.loss_question.is_none());
        assert!(matches!(&all(&mut sent)[..], [UiCommand::CloseTerminal { terminal_id }] if *terminal_id == id));

        let mut input = shell.stdin.take().expect("its input");
        // `read` ends with the input, and `sleep` with it.
        input.write_all(b"sleep 60 & read _; kill $!\n").expect("a command");
        wait_for(|| !terminal_is_idle(proc, &id));
        check(&mut state);
        assert_eq!(texts(&state), ["What runs in this terminal will be stopped"]);
        assert!(all(&mut sent).is_empty());
        drop(input);
        shell.wait().expect("the shell ends");
    }

    #[test]
    fn an_answer_after_a_no_archives_nothing() {
        let (mut state, _sent) = state(true);
        state.ask_to_archive_workspace("ws".into());
        state.answer_loss_question(false);
        state.take_answer(inspect_ws(), inspected(json!([])));
        assert!(state.workspaces.contains_key("ws"));
    }

    #[test]
    fn a_workspace_that_cannot_be_checked_is_asked_about() {
        let (mut state, _sent) = state(true);
        state.ask_to_archive_workspace("ws".into());
        state.take_answer(inspect_ws(), Err("git is missing".into()));
        assert_eq!(texts(&state), ["The workspace could not be checked: git is missing"]);
    }

    #[test]
    fn an_older_daemon_leaves_the_check_to_the_window() {
        let (mut state, _sent) = state(false);
        state.ask_to_archive_workspace("ws".into());
        let expected = ["Changes that are not committed will be deleted (+12)", "1 running agent will be stopped"];
        assert_eq!(texts(&state), expected);
    }

    #[test]
    fn a_refused_archive_brings_the_workspace_back() {
        let (mut state, mut sent) = state(true);
        state.archive_workspace("ws".into(), false);
        all(&mut sent);
        let ask = Ask::ArchiveWorkspace { workspace_id: "ws".into(), force: false };
        state.take_answer(ask, Err("a plugin says no".into()));
        assert!(matches!(all(&mut sent)[..], [UiCommand::RefreshAll]));
        assert_eq!(state.toast_text().as_deref(), Some("Workspace not archived: A plugin says no"));
    }

    #[test]
    fn titles_omit_quotes_for_counts_and_handle_empty_names() {
        let (mut state, _sent) = state(false);
        state.ask_to_close_terminals(vec!["t1".into(), "t2".into()]);
        assert_eq!(state.loss_question.as_ref().unwrap().title(), "Close 2 terminals?");

        state.ask_to_close_terminal("t1".into(), String::new(), &egui::Context::default());
        assert_eq!(state.loss_question.as_ref().unwrap().title(), "Close this terminal?");

        state.ask_to_close_terminal("t1".into(), "zsh".into(), &egui::Context::default());
        assert_eq!(state.loss_question.as_ref().unwrap().title(), "Close “zsh”?");

        let preview = Preview::new(&state, vec!["ws".into()]);
        state.loss_question = None;
        state.ask_to_archive_batch(preview);
        assert_eq!(
            state.loss_question.as_ref().unwrap().title(),
            "Archive 1 workspace and 2 agents?"
        );
    }

    #[test]
    fn project_removal_confirm_label_reflects_file_deletion_warnings() {
        let (mut state, _sent) = state(true);
        state.ask_to_remove_project("p".into(), "acme".into());
        let ask = Ask::InspectArchive { removal: Removal::Project("p".into()), workspace_ids: vec!["ws".into()] };
        let warnings = json!([
            { "code": "worktree.uncommitted_changes", "message": "x", "params": { "files": 2, "additions": 4, "deletions": 1 } }
        ]);
        state.take_answer(ask, inspected(warnings));
        assert_eq!(
            state.loss_question.as_ref().unwrap().confirm_label(),
            "Remove and delete files"
        );
    }

    #[test]
    fn loss_read_and_background_losses_handle_empty_or_zero_fields() {
        assert_eq!(
            Loss::read(&json!({ "code": "worktree.uncommitted_changes", "message": "dirty", "params": { "files": 0, "additions": 3, "deletions": 0 } })).text,
            "Uncommitted changes will be deleted (+3)"
        );
        assert_eq!(
            Loss::read(&json!({ "code": "directory.not_empty", "message": "folder has files", "params": { "entries": 0 } })).text,
            "folder has files"
        );
        assert_eq!(
            Loss::read(&json!({ "message": "   " })).text,
            "The daemon reported an unspecified warning"
        );
        assert_eq!(Loss::unchecked("   ").text, "The workspace could not be checked");

        let blank_cmd: BackgroundWorkItem = serde_json::from_value(json!({
            "id": "bg-1", "kind": "shell", "description": "  ", "command": "   ", "canStop": true, "stopToken": "tok"
        })).unwrap();
        let losses = background_losses(&[blank_cmd]);
        assert_eq!(losses[0].text, "“A background task” will be stopped");

        assert_eq!(
            Loss::read(&json!({ "code": "check_failed", "message": "   " })).text,
            "The workspace could not be checked"
        );
        assert_eq!(
            Loss::read(&json!({
                "message": "The preview at   is still up",
                "plugin": { "id": "previews", "name": "Previews" }
            })).text,
            "Previews: The preview at   is still up"
        );
        let empty_err = json!({
            "results": [{ "workspaceId": "ws", "warnings": [], "error": "   " }]
        });
        assert!(read_losses(&empty_err, "ws").is_empty());
    }

    #[test]
    fn single_terminal_batch_uses_singular_warning() {
        let (mut state, _sent) = state(false);
        state.ask_to_close_terminals(vec!["t1".into()]);
        let question = state.loss_question.as_ref().expect("a question");
        assert_eq!(question.title(), "Close 1 terminal?");
        assert_eq!(texts(&state), ["What runs in this terminal will be stopped"]);
    }

    #[test]
    fn project_removal_handles_blank_project_and_workspace_names() {
        let (mut state, _sent) = state(true);
        state.workspaces.get_mut("ws").unwrap().name = "   ".into();
        state.ask_to_remove_project("p".into(), "   ".into());
        let ask = Ask::InspectArchive {
            removal: Removal::Project("p".into()),
            workspace_ids: vec!["ws".into()],
        };
        let warnings = json!([{ "code": "agents.running", "message": "x", "params": { "count": 1 } }]);
        state.take_answer(ask, inspected(warnings));
        let losses = &state.loss_question.as_ref().unwrap().losses;
        assert_eq!(losses[1].workspace.as_deref(), Some("ws"));
        state.answer_loss_question(true);
        assert_eq!(state.toast_text().as_deref(), Some("Removing project"));
    }
}
