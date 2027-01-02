//! The page of spydr: a run as a web of tasks with what happens in it, the details of one task, the
//! form for a new run, and the settings.

use crate::benchmarks;
mod bee;
mod comb;
mod flight;
mod ink;
mod look;
mod outline;
mod replay;
mod role_style;
mod task_menu;
mod timeline;
mod web;

use crate::arena::{ModelChoice, available};
use crate::display::{format_duration_secs, plural, provider_name};
use crate::flow;
use crate::icons::Icon;
use crate::protocol::{AgentStatus, ProviderSnapshotEntry, WorkspaceDescriptor};
use crate::session::{recall, remember};
use crate::spydr::{
    AGENTS, MAX_DESCRIPTION, MAX_TITLE, TIMEOUT_MINUTES, Call, Depth, Draft, Event, Merge, Place, ReplayFrame, ReplayHistory, Role, Settings, Spydr, Status, TASKS, Task, TaskId, WORKERS, What,
};
use crate::state::{ActiveView, AppState, ConnectionState};
use crate::theme::{Palette, ui_font, ui_mono, ui_row};
use crate::toast::Toast;
use crate::ui::model_picker;
use crate::ui::settings::{row_rule, section_gap, section_heading, setting_row};
use crate::ui::widgets::{
    CONTROL_HEIGHT, ButtonKind, FieldStyle, IconButton, MenuRow, SelectStyle, TextButton, Tone, cached_no_wrap_galley, card, checkbox,
    ScrollKey, confirm_removal, copy_button, empty_state, fold_icon, fold_row, growing_field, hairline, lines_tooltip, menu_row,
    muted, notice, page, page_column, page_header, paint_icon, paint_truncated_text,
    segmented_control, select, stepper, stepper_size, text_field, text_tooltip, toggle_switch, truncated_galley, wrapped_galley,
};
use egui::{
    Align, Color32, CornerRadius, Key, Layout, Modifiers, Pos2, Rect, Sense, Stroke, StrokeKind, TextureId, Ui,
    UiBuilder, Vec2, WidgetInfo,
};
use fastframe_fonts::Weight;
use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};
use look::{Look, PILL};
use bee::Mood;
use web::{Card, Mode, Scene, Spider, Stage, plate};

const PAGE_WIDTH: f32 = 740.0;
const DRAFT_KEY: &str = "hive/draft";
const MODE_KEY: &str = "hive/mode";
const ACTIVITY_KEY: &str = "hive/activity";
const MARGIN: f32 = 14.0;
/// A view narrower than this shows a panel in the place of the web.
const SPLIT_WIDTH: f32 = 760.0;
/// The activity is open in a view that is at least this wide, until the user closes it.
const ROOMY_WIDTH: f32 = 1080.0;
const MAP: Vec2 = Vec2::new(176.0, 116.0);
const BANNER_HEIGHT: f32 = 52.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Screen {
    #[default]
    Run,
    New,
    Settings,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum SettingsTab {
    #[default]
    Limits,
    Models,
    Presets,
}

/// Confirmation prompt inside details panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Asking {
    Reject,
    Stop,
    Delete,
}

/// How a task stands, as the chips above the web count it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    NeedsYou,
    AtWork,
    Failed,
    Waiting,
    Done,
}

impl Group {
    const ALL: [Self; 5] = [Self::NeedsYou, Self::AtWork, Self::Failed, Self::Waiting, Self::Done];

    const fn label(self) -> &'static str {
        match self {
            Self::NeedsYou => "needs you",
            Self::AtWork => "at work",
            Self::Failed => "failed",
            Self::Waiting => "waiting",
            Self::Done => "done",
        }
    }

    const fn icon(self) -> Icon {
        match self {
            Self::NeedsYou => Icon::MessageCircleQuestionMark,
            Self::AtWork => Icon::Zap,
            Self::Failed => Icon::CircleX,
            Self::Waiting => Icon::Clock,
            Self::Done => Icon::CircleCheck,
        }
    }

    const fn tint(self, look: &Look) -> Color32 {
        match self {
            Self::NeedsYou => look.asks,
            Self::AtWork => look.role(Role::Worker),
            Self::Failed => look.failed,
            Self::Waiting => look.waiting,
            Self::Done => look.done,
        }
    }
}

#[derive(Default)]
pub struct View {
    screen: Screen,
    settings_tab: SettingsTab,
    return_to: Screen,
    options: bool,
    /// Selected run (defaults to newest).
    run: Option<TaskId>,
    selected: Option<TaskId>,
    timeline: bool,
    replay: Option<replay::Playback>,
    legacy_replay: Option<(TaskId, u64, bool)>,
    timeline_projection: timeline::Projection,
    folded: HashSet<TaskId>,
    stage: Stage,
    outline: outline::Outline,
    asking: Option<Asking>,
    notes: String,
    draft: Option<Draft>,
    pub(crate) pending_workspace: Option<String>,
    in_place: bool,
    creating: Option<String>,
    worktree_error: Option<String>,
}

impl View {
    fn open_settings(&mut self) {
        if self.screen != Screen::Settings {
            self.return_to = self.screen;
        }
        self.screen = Screen::Settings;
    }

    /// Closes what is open on top of the web. Returns whether there was something.
    pub fn step_back(&mut self) -> bool {
        if self.creating.is_some() {
            return true;
        }
        if self.screen == Screen::Settings {
            self.screen = self.return_to;
            return true;
        }
        self.asking.take().is_some()
            || std::mem::take(&mut self.screen) != Screen::Run
            || self.exit_replay()
            || self.selected.take().is_some()
            || std::mem::take(&mut self.timeline)
    }

    fn exit_replay(&mut self) -> bool {
        if self.replay.take().is_none() {
            return false;
        }
        self.select(None);
        self.stage.reset();
        true
    }

    fn select(&mut self, id: Option<TaskId>) {
        if id.is_some() {
            self.timeline = false;
        }
        if self.selected != id {
            self.selected = id;
            self.asking = None;
            self.notes.clear();
        }
    }

    /// Hides the subtasks of a task in the picture, or shows them again.
    fn fold(&mut self, id: TaskId) {
        if !self.folded.remove(&id) {
            self.folded.insert(id);
        }
    }

    /// Selects a task and brings it into view.
    fn go_to(&mut self, id: TaskId, tasks: &BTreeMap<TaskId, Task>) {
        let mut above = tasks.get(&id).and_then(|task| task.parent);
        while let Some(parent) = above {
            self.folded.remove(&parent);
            above = tasks[&parent].parent;
        }
        self.select(Some(id));
        self.stage.go_to(id);
        self.outline.reveal = Some(id);
    }

    fn open_run(&mut self, run: Option<TaskId>) {
        self.exit_replay();
        self.run = run;
        self.select(None);
        self.stage.reset();
        self.screen = Screen::Run;
    }

    pub(crate) fn open_timeline(&mut self, run: TaskId) {
        self.open_run(Some(run));
        self.timeline = true;
    }

    pub(crate) fn timeline_open(&self) -> bool {
        self.screen == Screen::Run && self.timeline
    }

    pub(crate) const fn screen_key(&self) -> &'static str {
        match self.screen {
            Screen::Run => "run",
            Screen::New => "new",
            Screen::Settings => "settings",
        }
    }

    pub(crate) const fn run_id(&self) -> Option<TaskId> {
        self.run
    }

    pub(crate) const fn selected_id(&self) -> Option<TaskId> {
        self.selected
    }

    pub(crate) const fn draft(&self) -> Option<&Draft> {
        self.draft.as_ref()
    }

    pub(crate) fn open_new_screen(&mut self) {
        self.exit_replay();
        self.clear_workspace();
        self.asking = None;
        self.screen = Screen::New;
    }

    pub(crate) fn clear_workspace(&mut self) {
        if self.creating.is_none() {
            if let Some(draft) = &mut self.draft {
                draft.workspace = None;
            }
            self.in_place = false;
            self.worktree_error = None;
        }
    }

    pub(crate) fn open_settings_screen(&mut self) {
        self.asking = None;
        if self.screen != Screen::Settings {
            self.return_to = self.screen;
        }
        self.screen = Screen::Settings;
    }

    pub(crate) fn open_run_view(&mut self, run: Option<TaskId>) {
        self.open_run(run);
    }

    pub(crate) fn focus_task(&mut self, id: TaskId, root: TaskId, tasks: &BTreeMap<TaskId, Task>) {
        if self.run != Some(root) {
            self.open_run(Some(root));
        } else {
            self.screen = Screen::Run;
        }
        self.go_to(id, tasks);
    }

    pub(crate) fn set_draft(&mut self, draft: Draft) {
        self.creating = None;
        self.pending_workspace = None;
        self.in_place = false;
        remember(DRAFT_KEY, &draft);
        self.draft = Some(draft);
    }

    pub(crate) fn set_follows(&mut self, follows: bool) {
        self.stage.follows = follows;
    }

    pub(crate) fn fit_all(&mut self) {
        self.stage.camera = None;
        self.stage.follows = false;
    }
}

pub(crate) fn set_view_mode(view: &mut View, mode_name: &str) -> bool {
    let mode = match mode_name.trim().to_ascii_lowercase().as_str() {
        "hive" => Mode::Web,
        "tree" => Mode::Tree,
        "text" => Mode::Text,
        _ => return false,
    };
    remember(MODE_KEY, mode);
    view.stage.reset();
    true
}

pub(crate) fn set_activity_open(view: &mut View, open: bool) {
    remember(ACTIVITY_KEY, open);
    if open {
        view.timeline = false;
        view.select(None);
    }
}

pub(crate) fn ensure_default_provider(choice: &mut ModelChoice, providers: &[ProviderSnapshotEntry]) {
    model_picker::ensure_default_provider(choice, providers, 0);
}

pub(crate) fn apply_model_preset(
    state: &AppState,
    set: &mut Settings,
    preset: &str,
) -> Result<&'static str, String> {
    let key = preset.trim().to_ascii_lowercase();
    if matches!(key.as_str(), "single_model" | "single" | "clear_overrides") {
        set.role_models = Default::default();
        return Ok("Single model");
    }

    let providers = &state.providers;
    let eligible = model_picker::eligible_providers(providers, &state.subscriptions);
    let eligible = eligible.providers.as_slice();
    if eligible.is_empty() {
        return Err("No providers are available for Hive presets.".into());
    }

    match key.as_str() {
        "quality" | "highest_quality" | "value" | "best_value" => {
            let is_value = matches!(key.as_str(), "value" | "best_value");
            let store = benchmarks::current();
            let pools = model_picker::ranked_pools(&store, eligible);
            let (worker, other) = pools.pick(is_value)?;
            let Some(default) = other.or(worker) else {
                return Err("No matching model was found for that preset.".into());
            };
            let choice = |m: benchmarks::Candidate<'_>| ModelChoice {
                provider: m.provider.into(),
                model: Some(m.id.into()),
                thinking_option_id: None,
            };
            set.model = choice(default);
            set.role_models = Default::default();
            set.role_models[Role::Worker as usize] =
                worker.map(choice).filter(|m| *m != set.model);
            Ok(if is_value { "Best value" } else { "Highest quality" })
        }
        "auto_mix" | "mix" => {
            let Some((worker, roles)) = auto_mix(eligible) else {
                return Err("No eligible providers found for Auto mix.".into());
            };
            set.model = worker;
            set.role_models = roles;
            Ok("Auto mix")
        }
        "independent_review" | "review" => {
            model_picker::ensure_default_provider(&mut set.model, providers, 0);
            if !eligible.iter().any(|entry| entry.provider == set.model.provider)
                || !set.model.is_available(providers)
            {
                return Err("Default provider is unavailable for Independent review.".into());
            }
            let Some(other) = model_picker::alternate_provider(eligible, &set.model.provider, "claude") else {
                return Err("Need a second available provider for Independent review.".into());
            };
            set.role_models = Default::default();
            set.role_models[Role::Reviewer as usize] = Some(ModelChoice {
                provider: other.into(),
                model: None,
                thinking_option_id: None,
            });
            Ok("Independent review")
        }
        _ => Err(format!("Unknown Hive preset \"{preset}\".")),
    }
}

/// What the user asked for in a frame.
enum Action {
    RetrySave,
    Inspect(TaskId, Option<Asking>),
    Stop(TaskId),
    Open(String),
    /// Hides or shows the subtasks of a task in the picture.
    Fold(TaskId),
    Start(Box<Settings>),
    Set(Box<Settings>),
    Pause(TaskId, bool),
    Retry(TaskId),
    Approve(TaskId),
    Reject(TaskId, String),
    Delete(TaskId),
}

const TAB_TITLE: &str = "Hive";
const TAB_ID: &str = "workspace_hive_tab";

fn workspace_tab(state: &AppState) -> super::workspace_tab::Tab<'static> {
    super::workspace_tab::Tab {
        id: TAB_ID,
        title: TAB_TITLE,
        tooltip: TAB_TITLE,
        icon: Icon::Hive,
        selected: state.active_view == ActiveView::Spydr,
        loading: false,
        command_status: Default::default(),
        pinned: true,
        close_label: "Close Hive",
        name: None,
        split_content: None,
        split_pane_id: None,
    }
}

fn apply_tab_action(state: &mut AppState, action: Option<super::workspace_tab::Action>) {
    use super::workspace_tab::Action;
    match action {
        Some(Action::Select) => state.open_view(ActiveView::Spydr),
        Some(Action::Close) => state.close_spydr_tab(),
        _ => {}
    }
}

pub(super) fn rail(ui: &Ui, state: &AppState, available: f32) -> super::workspace_tab::Rail {
    let titles = state.has_spydr_tab().then_some(TAB_TITLE).into_iter();
    super::workspace_tab::Rail::new(ui, titles, true, available, || available)
}

pub(super) fn show_rail(
    ui: &mut Ui,
    state: &mut AppState,
    p: &Palette,
    left: f32,
    rail: &super::workspace_tab::Rail,
    cy: f32,
) {
    if rail.width > 0.0 {
        let tab = workspace_tab(state);
        let action = rail.show(ui, state, p, TAB_ID, (left, cy), std::iter::once(tab));
        apply_tab_action(state, action.map(|(_, action)| action));
    }
}

pub(super) fn show_left_tab(ui: &mut Ui, state: &mut AppState, p: &Palette, width: f32) {
    if state.has_spydr_tab() {
        let action = workspace_tab(state).show(ui, state, p, width, (0, 1));
        apply_tab_action(state, action);
    }
}

pub fn show(ui: &mut Ui, state: &mut AppState) {
    let texture = state.graph.view.texture(ui.ctx());
    let mut view = std::mem::take(&mut state.spydr.view);
    let p = state.palette;
    let action = Page { state, p, look: Look::new(p), texture, view: &mut view }.show(ui);
    let spydr = &mut state.spydr;
    match action {
        None => {}
        Some(Action::Inspect(id, asking)) => {
            view.go_to(id, spydr.tasks());
            view.asking = asking;
            ui.ctx().request_repaint();
        }
        Some(Action::Stop(id)) => {
            spydr.stop(id);
        }
        Some(Action::Fold(id)) => view.fold(id),
        Some(Action::RetrySave) => spydr.retry_save(),
        Some(Action::Set(settings)) => spydr.set_settings(*settings),
        Some(Action::Pause(id, paused)) => spydr.set_paused(id, paused),
        Some(Action::Retry(id)) => spydr.retry(id),
        Some(Action::Approve(id)) => spydr.approve(id),
        Some(Action::Reject(id, notes)) => spydr.reject(id, &notes),
        Some(Action::Delete(id)) => spydr.delete(id),
        Some(Action::Start(settings)) => {
            spydr.set_settings(*settings);
            state.spydr.view = view;
            start_run(state);
            return;
        }
        Some(Action::Open(id)) => {
            spydr.view = view;
            state.select_agent(id);
            return;
        }
    }
    state.spydr.view = view;
}

fn git_workspace(state: &AppState, ws: &WorkspaceDescriptor) -> bool {
    let project = ws.project_id.as_ref().and_then(|id| state.projects.get(id));
    ws.is_worktree() || match ws.project_kind.as_deref() {
        Some(kind) => kind == "git",
        None => project.is_some_and(|project| project.is_git()) || ws.branch.is_some() || ws.git_runtime.is_some(),
    }
}

fn start_run(state: &mut AppState) {
    let view = &state.spydr.view;
    let Some(draft) = &view.draft else { return };
    let Some(ws) = draft.workspace.as_ref().and_then(|id| state.workspaces.get(id)) else { return };
    if !view.in_place && git_workspace(state, ws) {
        let slug = draft.title.split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|word| !word.is_empty()).take(5).collect::<Vec<_>>().join("-").to_ascii_lowercase();
        // Keep the sequence within the daemon's 50-character worktree slug.
        let slug = if slug.is_empty() { "run" } else { slug[..slug.len().min(26)].trim_end_matches('-') };
        let branch = format!("hive/{slug}-{:x}", state.client_msg_seq);
        state.client_msg_seq += 1;
        let cwd = ws.project_root_path.as_deref().filter(|path| !path.is_empty()).unwrap_or_else(|| ws.directory());
        let cmd = crate::client::UiCommand::Ask(crate::ask::Ask::SpydrWorktree {
            cwd: cwd.to_owned(),
            project_id: ws.project_id.clone(),
            branch: branch.clone(),
        });
        if state.client.as_ref().is_some_and(|client| client.cmd_tx.send(cmd).is_ok()) {
            state.spydr.view.creating = Some(branch);
            state.spydr.view.worktree_error = None;
        } else {
            state.spydr.view.worktree_error = Some("Could not request a worktree. Reconnect and try again.".into());
        }
    } else {
        submit_run(&mut state.spydr, Place { workspace: ws.id.clone(), cwd: ws.directory().to_owned() });
    }
}

fn submit_run(spydr: &mut Spydr, place: Place) {
    let Some(draft) = spydr.view.draft.take() else { return };
    let run = spydr.submit(&draft, place);
    spydr.view.set_draft(Draft { depth: draft.depth, force_split: draft.force_split, ..Draft::default() });
    spydr.view.worktree_error = None;
    spydr.view.open_run(Some(run));
}

pub(crate) fn worktree_created(
    state: &mut AppState,
    branch: &str,
    root: &str,
    project: Option<&str>,
    result: Result<WorkspaceDescriptor, String>,
) {
    let view = &mut state.spydr.view;
    if view.creating.as_deref() != Some(branch) {
        return;
    }
    view.creating = None;
    let source = view.draft.as_ref().and_then(|draft| draft.workspace.as_ref());
    let result = result.and_then(|ws| {
        // WorkspaceDescriptor::directory falls back to the project root without a checkout path.
        let cwd = ws.workspace_directory.as_deref().unwrap_or_default();
        let actual_branch = ws.branch.as_deref().or_else(|| ws.git_runtime.as_ref()?["currentBranch"].as_str());
        if !ws.is_worktree() || ws.id.is_empty() || source == Some(&ws.id)
            || cwd.trim().is_empty() || cwd == root
            || ws.project_root_path.as_deref() == Some(cwd)
            || source.and_then(|id| state.workspaces.get(id)).is_some_and(|old| cwd == old.directory())
            || actual_branch.is_some_and(|name| name != branch)
            || project.zip(ws.project_id.as_deref()).is_some_and(|(expected, actual)| expected != actual)
        {
            return Err("The daemon did not return the requested worktree.".to_owned());
        }
        Ok(ws)
    });
    match result {
        Ok(ws) => {
            let place = Place { workspace: ws.id.clone(), cwd: ws.directory().to_owned() };
            state.workspaces.insert(ws.id.clone(), ws);
            state.rebuild_sorted_workspaces();
            state.sidebar_tree.mark_dirty();
            submit_run(&mut state.spydr, place);
        }
        Err(reason) => {
            let error = format!("Could not create the worktree. No run started. {reason}");
            view.worktree_error = Some(error.clone());
            state.show_toast(Toast::failed("Could not create the worktree, so no run started").detail(reason));
        }
    }
}

struct Page<'a> {
    state: &'a AppState,
    p: Palette,
    look: Look,
    texture: Option<TextureId>,
    view: &'a mut View,
}

impl Page<'_> {
    const fn spydr(&self) -> &Spydr {
        &self.state.spydr
    }

    fn show(mut self, ui: &mut Ui) -> Option<Action> {
        let spydr = &self.state.spydr;
        if let Some(error) = &spydr.open_error {
            let text = format!("Cannot open Hive runs. Retrying in a few seconds. {error}");
            page(ui, "spydr_open_error", PAGE_WIDTH, |ui| {
                notice(ui, &self.p, Icon::CircleAlert, Tone::Danger, &text);
            });
            return None;
        }
        if spydr.opening() {
            empty_state(ui, &self.p, Icon::Clock, "Opening Hive", "Loading runs for this daemon.", None);
            return None;
        }
        if spydr.is_elsewhere() {
            let detail = "It shows here once that window is closed.";
            empty_state(ui, &self.p, Icon::Lock, "Another window runs Hive for this daemon", detail, None);
            return None;
        }
        let tasks = spydr.tasks();
        self.view.selected = self.view.selected.filter(|id| tasks.contains_key(id));
        let before = self.view.run;
        self.view.run = self.view.run.filter(|id| tasks.contains_key(id)).or_else(|| spydr.roots().next_back());
        if before != self.view.run {
            self.view.exit_replay();
        }
        if self.view.screen == Screen::Settings {
            return self.show_settings(ui);
        }
        let run = self.view.run.filter(|_| self.view.screen == Screen::Run);
        match run {
            Some(run) => self.show_run(ui, run),
            None => self.show_form(ui),
        }
    }

    fn show_save_error(&self, ui: &mut Ui, p: &Palette) -> bool {
        if let Some(error) = &self.spydr().save_error {
            let text = format!("Changes could not be saved. Keep this window open. {error}");
            notice(ui, p, Icon::CircleAlert, Tone::Danger, &text);
            let retry = TextButton::new(ButtonKind::Secondary, "Retry save").show(ui, p).clicked();
            ui.add_space(12.0);
            return retry;
        }
        false
    }

    // -- The run ---------------------------------------------------------------------------------

    fn show_run(&mut self, ui: &mut Ui, run: TaskId) -> Option<Action> {
        let view = ui.available_rect_before_wrap();
        ui.set_clip_rect(ui.clip_rect().intersect(view));
        let spydr = &self.state.spydr;
        let is_narrow = view.width() < SPLIT_WIDTH;
        let activity = recall::<bool>(ACTIVITY_KEY).unwrap_or(view.width() >= ROOMY_WIDTH);
        let bar = Rect::from_min_size(view.min + Vec2::splat(MARGIN), Vec2::new((view.width() - 2.0 * MARGIN).max(0.0), ui_row(32.0)));
        let controls = Rect::from_min_size(
            Pos2::new(bar.left(), bar.bottom() + 6.0),
            Vec2::new(bar.width(), ui_row(CONTROL_HEIGHT + 18.0) + 2.0 * replay::PADDING.y),
        );
        let mut header_bottom = bar.bottom();
        if self.view.timeline || self.view.replay.is_some() {
            ui.painter().rect_filled(view, crate::ui::CARD_RADIUS, self.p.surface0);
        }
        if let Some(play) = &mut self.view.replay {
            let visible = ui.is_rect_visible(controls) && !ui.input(|i| i.viewport().minimized.unwrap_or(false));
            let ended = play.tick(ui.ctx().cumulative_frame_nr(), ui.input(|i| i.time), crate::motion::is_on(), visible);
            if ended || play.show(ui, &self.look, controls, visible) {
                self.view.exit_replay();
                if !ended {
                    ui.ctx().request_repaint();
                }
            } else {
                header_bottom = controls.bottom();
            }
        }
        let replay_frame = self.view.replay.as_mut().map(replay::Playback::frame);
        let replay = replay_frame.as_ref().map(|(_, frame)| frame.as_ref());
        let tasks = replay.map_or_else(|| spydr.tasks(), |frame| &frame.tasks);
        let cursor = self.view.replay.as_ref().map(replay::Playback::timestamp);
        self.view.selected = self.view.selected.filter(|id| tasks.contains_key(id));
        if self.view.timeline {
            let icon = self.card_progress(run, &tasks[&run], replay).icon;
            let bounds = view.shrink(MARGIN).with_min_y(header_bottom + 10.0);
            let result = if bounds.is_positive() {
                plate(ui.painter(), &self.p, bounds, self.p.border_accent);
                let content = bounds.shrink(12.0);
                ui.scope_builder(
                    UiBuilder::new()
                        .max_rect(content)
                        .ui_stack_info(super::widgets::painted_fill(self.p.surface1)),
                    |ui| {
                        ui.set_clip_rect(ui.clip_rect().intersect(content));
                        if let (Some(play), Some((at, frame))) = (&mut self.view.replay, &replay_frame) {
                            timeline::show_replay(ui, self.state, &self.look, run, play, *at, frame)
                        } else {
                            timeline::show(ui, self.state, &self.look, run, &mut self.view.timeline_projection)
                        }
                    },
                )
                .inner
            } else {
                (None, None, false)
            };
            self.show_bar(ui, bar, run, icon, false);
            if result.2 {
                self.view.timeline = false;
                ui.ctx().request_repaint();
            } else if let Some(id) = result.0 {
                self.view.go_to(id, tasks);
                ui.ctx().request_repaint();
            }
            return result.1;
        }
        let has_panel = self.view.selected.is_some() || activity;
        let panel = if is_narrow {
            view.shrink(MARGIN).with_min_y(header_bottom + 10.0)
        } else {
            let width = (view.width() * 0.34).clamp(330.0, 460.0).round();
            view.shrink(MARGIN).with_min_x(view.right() - MARGIN - width).with_min_y(header_bottom + 10.0)
        };
        // The web makes room for the panel.
        let right = if has_panel && !is_narrow { panel.left() } else { view.right() };
        let right = if replay.is_some() { right } else { flow::toward(ui.scope_id().with("free"), right, 0.5) };
        let cards = self.cards(run, tasks, replay, cursor);
        let banner = if replay.is_none() { self.banner(run, &cards) } else { None };
        let low = ui_row(74.0) + if banner.is_some() { ui_row(BANNER_HEIGHT) } else { 0.0 };
        let free = Rect::from_min_max(
            Pos2::new(view.left() + 30.0, header_bottom + ui_row(58.0)),
            Pos2::new(right - 30.0, view.bottom() - low),
        );
        let free = Rect::from_min_size(free.min, free.size().max(Vec2::splat(40.0)));
        let mode = recall::<Mode>(MODE_KEY).unwrap_or_default();
        let mut stage = std::mem::take(&mut self.view.stage);
        let look = self.look;
        let scene = Scene {
            tasks,
            root: run,
            cards: &cards,
            selected: self.view.selected,
            mode,
            look: &look,
            texture: self.texture,
            view: if replay.is_some() { view.with_min_y(header_bottom) } else { view },
            free,
            replay_time: self.view.replay.as_ref().map(replay::Playback::animation_time),
        };
        let (clicked, mut action) = if mode == Mode::Text {
            let area = Rect::from_min_max(Pos2::new(view.left() + MARGIN + 4.0, free.top() - 2.0), Pos2::new(right - MARGIN, free.bottom() + 8.0));
            self.view.outline.show(ui, &scene, &self.view.folded, self.state, area)
        } else {
            stage.show(ui, &scene, &self.view.folded, self.state)
        };
        if let Some(clicked) = clicked {
            match clicked.task {
                Some(id) if clicked.is_double && !tasks[&id].children.is_empty() => self.view.fold(id),
                Some(id) if clicked.is_double && replay.is_none() => {
                    self.view.select(Some(id));
                    action = task_menu::open_chat(self.state, id, task_menu::ChatTarget::Task).or(action);
                }
                task => self.view.select(task),
            }
        }
        let controls_w = ui.data(|d| d.get_temp::<f32>(ui.scope_id().with("controls"))).unwrap_or(290.0) + 12.0;
        if mode != Mode::Text
            && !is_narrow
            && free.height() > 2.0 * MAP.y
            && right - view.left() >= controls_w + MAP.x + 3.0 * MARGIN
        {
            let corner = Pos2::new(right - MARGIN, view.bottom() - MARGIN);
            stage.show_map(ui, &scene, Rect::from_min_max(corner - MAP, corner));
        }
        self.view.stage = stage;

        self.show_bar(ui, bar, run, cards[&run].icon, activity);
        if self.view.timeline {
            return None;
        }
        if !(is_narrow && has_panel) {
            self.show_chips(ui, bar.with_max_y(header_bottom), run, &cards, right, replay, cursor);
            action = self.show_controls(ui, view, free, right, mode, replay.is_none()).or(action);
            if let Some(banner) = banner {
                action = self.show_banner(ui, free, &banner).or(action);
            }
        }
        action = self.steer(ui, run, tasks, mode, free, replay.is_none()).or(action);
        if !has_panel {
            return action;
        }
        // Clicks on the panel do not reach the web.
        ui.interact(panel, ui.scope_id().with("panel"), Sense::click_and_drag());
        plate(ui.painter(), &self.p, panel, self.p.border_accent);
        let inner = UiBuilder::new()
            .max_rect(panel.shrink(1.0))
            .ui_stack_info(super::widgets::painted_fill(self.p.surface1));
        ui.scope_builder(inner, |ui| {
            ui.set_clip_rect(ui.clip_rect().intersect(panel.shrink(1.0)));
            match self.view.selected {
                Some(id) => {
                    if let Some(frame) = replay {
                        self.show_replay_details(ui, id, frame, cursor);
                        None
                    } else {
                        self.show_details(ui, id)
                    }
                }
                None => self.show_activity(ui, run, replay),
            }
        })
        .inner
        .or(action)
    }

    /// Run items awaiting user input, most urgent first.
    fn banner(&self, run: TaskId, cards: &BTreeMap<TaskId, Card>) -> Option<Banner> {
        let spydr = self.spydr();
        if spydr.save_error.is_some() {
            return Some(Banner {
                tint: self.look.failed,
                text: "Changes not saved".into(),
                button: "Details",
                goal: Goal::Settings,
            });
        }
        let asks = spydr.subtree(run).into_iter().find_map(|id| {
            let call = spydr.calls(id).find(|call| self.asks(call))?;
            let text = format!("An agent asks you about \"{}\"", spydr.tasks()[&id].title);
            Some(Banner { tint: self.look.asks, text, button: "Answer it", goal: Goal::Chat(call.agent_id().to_owned()) })
        });
        let selected = self.view.selected == Some(run);
        asks.or_else(|| match cards[&run].status {
            Status::AwaitingApproval if !selected => {
                let text = "The result is ready for your approval".to_owned();
                Some(Banner { tint: self.look.done, text, button: "Read it", goal: Goal::Task(run) })
            }
            Status::Closed if !selected => {
                Some(Banner { tint: self.look.done, text: "Run complete".into(), button: "View result", goal: Goal::Task(run) })
            }
            Status::Failed if !selected => {
                let text = "Run failed. Retry keeps completed work.".to_owned();
                Some(Banner { tint: self.look.failed, text, button: "Retry", goal: Goal::Retry(run) })
            }
            _ => None,
        })
    }

    fn show_banner(&mut self, ui: &mut Ui, free: Rect, banner: &Banner) -> Option<Action> {
        let p = self.p;
        let id = ui.scope_id().with("banner");
        let last = ui.data(|d| d.get_temp::<f32>(id)).unwrap_or(420.0);
        let banner_h = ui_row(BANNER_HEIGHT);
        let size = Vec2::new((last + 32.0).min(free.width() + 32.0), banner_h - 8.0);
        let rect = Rect::from_center_size(Pos2::new(free.center().x, free.bottom() + banner_h * 0.5 + 6.0), size);
        ui.interact(rect, id.with("plate"), Sense::click_and_drag());
        plate(ui.painter(), &p, rect, banner.tint.gamma_multiply(0.8));
        let radius = web::plate_radius(&p).saturating_sub(1);
        ui.painter().rect_filled(rect.shrink(1.0), CornerRadius::same(radius), banner.tint.gamma_multiply(0.09));
        let builder = UiBuilder::new()
            .max_rect(rect.shrink2(Vec2::new(16.0, 6.0)))
            .layout(Layout::left_to_right(Align::Center));
        let shown = ui.scope_builder(builder, |ui| {
            ui.set_clip_rect(ui.clip_rect().intersect(rect.shrink(1.0)));
            ui.spacing_mut().item_spacing.x = 14.0;
            let font = ui_font(Weight::Medium, 13.0);
            let room = (free.width() - ui_row(130.0)).max(60.0);
            let full_w = cached_no_wrap_galley(ui.painter(), &banner.text, font.clone(), p.foreground).size().x;
            let galley = truncated_galley(ui.painter(), &banner.text, font, p.foreground, room);
            let (at, resp) = ui.allocate_exact_size(galley.size(), Sense::hover());
            ui.painter().galley(at.min, galley, p.foreground);
            if full_w > room + 1.0 {
                text_tooltip(resp, &p, &banner.text, ui_font(Weight::Regular, 12.0));
            }
            TextButton::new(ButtonKind::Primary, banner.button).show(ui, &p).clicked()
        });
        let width = shown.response.rect.width();
        if (width - last).abs() > 0.5 {
            ui.ctx().request_repaint();
        }
        ui.data_mut(|d| d.insert_temp(id, width));
        if !shown.inner {
            return None;
        }
        match &banner.goal {
            Goal::Settings => {
                self.view.open_settings();
                None
            }
            Goal::Chat(id) => Some(Action::Open(id.clone())),
            Goal::Retry(id) => Some(Action::Retry(*id)),
            Goal::Task(id) => {
                self.view.select(Some(*id));
                None
            }
        }
    }

    /// What the web says about each task in view.
    fn cards(&self, run: TaskId, tasks: &BTreeMap<TaskId, Task>, replay: Option<&ReplayFrame>, cursor: Option<i64>) -> BTreeMap<TaskId, Card> {
        let spydr = self.spydr();
        let mut order = vec![run];
        let mut at = 0;
        while let Some(id) = order.get(at) {
            if !self.view.folded.contains(id) {
                order.extend(&tasks[id].children);
            }
            at += 1;
        }
        let card = |id: TaskId| {
            let task = &tasks[&id];
            let progress = self.card_progress(id, task, replay);
            let spider = |call: &Call| {
                let (role, seat) = call.seat();
                let is_new = call.since().is_some_and(|since| self.state.frame_now_secs - since < 3);
                let chat = call.agent_id();
                // Words and tool calls of the last seconds make a bee hurry.
                let quiet = self.state.agent_quiet_secs(chat, self.state.frame_now_secs);
                let energy = quiet.map_or(0.35, |secs| 1.0 - (secs as f32 / 40.0).min(0.85));
                Spider { role, seat, asks: self.asks(call), is_new, energy, has_chat: self.state.agents.contains_key(chat) }
            };
            let is_closed = |id: &&TaskId| tasks[id].status == Status::Closed;
            let share = || task.children.iter().filter(is_closed).count() as f32 / task.children.len() as f32;
            let mut queued_role = None;
            let spiders: Vec<_> = if let Some(frame) = replay {
                frame.agents.get(&id).into_iter().flatten().map(|agent| Spider {
                    role: agent.role, seat: agent.seat, asks: false, is_new: false, energy: 0.6, has_chat: false,
                }).collect()
            } else {
                spydr.calls(id).filter_map(|call| {
                    if call.is_queued() {
                        queued_role.get_or_insert(call.role);
                        None
                    } else {
                        Some(spider(call))
                    }
                }).collect()
            };
            let is_paused = replay.is_none() && spydr.is_held(id);
            let resident = match task.status {
                Status::AwaitingApproval => Some(Mood::Asks),
                Status::Failed => Some(Mood::Alarmed),
                Status::Closed => (id == run).then_some(Mood::Cheers),
                _ if is_paused && (id == run || task.paused) => Some(Mood::Rests),
                _ => (id == run || queued_role.is_some()).then_some(Mood::Idle),
            };
            Card {
                role: role_style::task_role(task, spiders.first().map(|spider| spider.role).or(queued_role)),
                icon: progress.icon,
                group: progress.group,
                tint: progress.tint,
                text: progress.text,
                time: cursor.map_or_else(|| self.time_of(id, task), |at| {
                    let since = replay.and_then(|frame| frame.agents.get(&id))
                        .and_then(|agents| agents.iter().map(|agent| agent.began).min());
                    let secs = since.map(|since| at - since).or_else(|| Some(task.ended? - task.began?));
                    secs.map(format_duration_secs).unwrap_or_default()
                }),
                status: task.status,
                level: if task.children.is_empty() { self.level(task, spiders.first(), id, replay.is_some()) } else {
                    match task.status {
                        Status::Closed => 1.0,
                        Status::AwaitingApproval => 0.94,
                        Status::Failed => 0.0,
                        // The last of it is the work of putting the results together.
                        _ => 0.88 * share(),
                    }
                },
                hidden: if !self.view.folded.contains(&id) {
                    0
                } else if replay.is_some() {
                    let mut pending = task.children.clone();
                    let mut count = 0;
                    while let Some(child) = pending.pop() {
                        pending.extend(&tasks[&child].children);
                        count += 1;
                    }
                    count
                } else {
                    task.descendants
                },
                is_paused,
                spiders,
                resident,
            }
        };
        order.into_iter().map(|id| (id, card(id))).collect()
    }

    /// How far a task without subtasks is, from 0 to 1: its stage, and for a worker also how much of its
    /// context window is in use.
    fn level(&self, task: &Task, spider: Option<&Spider>, id: TaskId, is_replay: bool) -> f32 {
        match task.status {
            Status::Closed => return 1.0,
            Status::AwaitingApproval => return 0.94,
            Status::Failed => return 0.0,
            Status::Reviewing => return 0.82,
            _ => {}
        }
        match spider.map(|spider| spider.role) {
            // Nobody has started.
            None => 0.0,
            Some(Role::Worker) => {
                let used = |call: &Call| {
                    let usage = self.state.agents.get(call.agent_id())?.snapshot.last_usage.as_ref()?;
                    let most = usage.context_window_max_tokens.filter(|most| *most > 0)?;
                    Some((usage.context_window_used_tokens? as f32 / most as f32).min(1.0))
                };
                let used = if is_replay { None } else { self.spydr().calls(id).filter_map(used).reduce(f32::max) };
                0.25 + 0.45 * used.unwrap_or(0.35)
            }
            Some(Role::Decomposer) => 0.16,
            Some(_) => 0.82,
        }
    }

    /// Elapsed or total agent time on a task.
    fn time_of(&self, id: TaskId, task: &Task) -> String {
        let since = self.spydr().calls(id).filter_map(Call::since).min();
        let now = self.state.frame_now_secs;
        let secs = since.map(|since| now - since).or_else(|| Some(task.ended? - task.began?));
        secs.map(format_duration_secs).unwrap_or_default()
    }

    fn show_bar(&mut self, ui: &mut Ui, bar: Rect, run: TaskId, icon: Icon, activity: bool) {
        let p = self.p;
        let spydr = &self.state.spydr;
        let task = &spydr.tasks()[&run];
        let can_replay = task.created.is_some() || task.began.is_some() || task.ended.is_some() || {
            let revision = spydr.timeline_revision();
            if self.view.legacy_replay.is_none_or(|(id, old, _)| (id, old) != (run, revision)) {
                self.view.legacy_replay = Some((run, revision, spydr.replay_bounds(run).is_some()));
            }
            self.view.legacy_replay.is_some_and(|(_, _, available)| available)
        };
        let is_tight = bar.width() < 520.0;
        let layout = Layout::right_to_left(Align::Center);
        ui.scope_builder(UiBuilder::new().max_rect(bar).layout(layout), |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let new = if is_tight { "New" } else { "New task" };
            if TextButton::new(ButtonKind::Primary, new).icon(Icon::Plus).show(ui, &p).clicked() {
                self.view.open_new_screen();
            }
            if IconButton::new(Icon::Settings, "Hive settings").show(ui, &p).clicked() {
                self.view.open_settings();
            }
            if IconButton::new(Icon::ChartColumn, "Timeline").active(self.view.timeline).show(ui, &p).clicked() {
                self.view.timeline = !self.view.timeline;
                self.view.select(None);
                ui.ctx().request_repaint();
            }
            let is_open = activity && self.view.selected.is_none() && !self.view.timeline;
            if IconButton::new(Icon::ListOrdered, "Activity").active(is_open).show(ui, &p).clicked() {
                remember(ACTIVITY_KEY, !is_open);
                self.view.timeline = false;
                self.view.select(None);
                ui.ctx().request_repaint();
            }
            let replay_btn = TextButton::new(ButtonKind::Secondary, "Replay").enabled(can_replay).show(ui, &p);
            if !can_replay {
                replay_btn.on_disabled_hover_ui(|ui| {
                    super::widgets::tooltip_text(ui, &p, "No recorded events to replay yet", None);
                });
            } else if replay_btn.clicked()
                && let Some(bounds) = spydr.replay_bounds(run)
            {
                let history = ReplayHistory::new(spydr, run, self.state.frame_now_secs, bounds);
                let projection = timeline::Projection::for_run(spydr, run);
                self.view.select(None);
                self.view.stage.reset();
                self.view.replay = Some(replay::Playback::new(history, projection, crate::motion::is_on()));
                ui.ctx().request_repaint();
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                let title = &spydr.tasks()[&run].title;
                let style = SelectStyle {
                    icon: Some(icon),
                    inner_scroll: true,
                    tooltip: "Runs",
                    max_text_width: (ui.available_width() - 60.0).max(20.0),
                    menu_width: 340.0_f32.min(bar.width().max(200.0)),
                    tint: Some(p.foreground),
                    ..Default::default()
                };
                let mut picked = None;
                select(ui, &p, "spydr_run", title, style, |ui| {
                    let roots = spydr.roots();
                    let row = super::widgets::menu_row_height();
                    egui::ScrollArea::vertical().show_rows(ui, row, roots.len(), |ui, shown| {
                        for id in roots.rev().skip(shown.start).take(shown.len()) {
                            let task = &spydr.tasks()[&id];
                            let progress = self.progress(id, task);
                            let row = MenuRow {
                                icon: Some(progress.icon),
                                icon_tint: Some(self.look.text(progress.tint)),
                                label: &task.title,
                                detail: &progress.text,
                                detail_at_edge: true,
                                selected: id == run,
                                ..Default::default()
                            };
                            if menu_row(ui, &p, row).clicked() {
                                picked = Some(id);
                            }
                        }
                    });
                });
                if picked.is_some() {
                    self.view.open_run(picked);
                }
            });
        });
    }

    /// Counts of the tasks of the run. A click on one goes to the next task it counts.
    fn show_chips(&mut self, ui: &mut Ui, bar: Rect, run: TaskId, cards: &BTreeMap<TaskId, Card>, right: f32, replay: Option<&ReplayFrame>, cursor: Option<i64>) {
        let (p, look) = (self.p, self.look);
        let spydr = &self.state.spydr;
        let mut counts = [0_usize; Group::ALL.len()];
        let mut targets = [None; Group::ALL.len()];
        let selected = self.view.selected.unwrap_or_default();
        let mut count = |id: TaskId, group: Group| {
            counts[group as usize] += 1;
            let target = &mut targets[group as usize];
            if target.is_none_or(|old| (id <= selected, id) < (old <= selected, old)) {
                *target = Some(id);
            }
        };
        if let Some(frame) = replay {
            for (&id, task) in &frame.tasks {
                count(id, cards.get(&id).map_or_else(|| self.card_progress(id, task, replay).group, |c| c.group));
            }
        } else if self.view.folded.is_empty() {
            for (&id, card) in cards {
                count(id, card.group);
            }
        } else {
            for id in spydr.subtree(run) {
                count(id, cards.get(&id).map_or_else(|| self.progress(id, &spydr.tasks()[&id]).group, |c| c.group));
            }
        }
        let total = counts.iter().sum::<usize>();
        let mut at = Pos2::new(bar.left() + 2.0, bar.bottom() + 8.0);
        let start = at.x;
        let is_tight = right - start < ui_row(520.0);
        let mut picked = None;
        for (group, count) in Group::ALL.into_iter().zip(counts).filter(|(_, count)| *count > 0) {
            let text = if is_tight { count.to_string() } else { format!("{count} {}", group.label()) };
            let font = ui_font(Weight::Medium, 12.0);
            let galley = cached_no_wrap_galley(ui.painter(), &text, font, p.foreground);
            let size = Vec2::new(galley.size().x + 31.0, ui_row(24.0));
            let rect = Rect::from_min_size(at, size);
            if rect.right() > right - MARGIN {
                break;
            }
            let resp = ui.interact(rect, ui.scope_id().with(("chip", group as usize)), Sense::click());
            crate::render_cache::record_widget(&resp);
            let is_hot = resp.hovered() || resp.has_focus();
            let round = CornerRadius::same(if p.classic_controls() {
                0
            } else if p.winxp {
                4
            } else {
                (size.y * 0.5) as u8
            });
            let tint = group.tint(&look);
            let fill = tint.gamma_multiply(if is_hot { 0.30 } else { 0.14 });
            let edge = Stroke::new(1.0, tint.gamma_multiply(if is_hot { 0.9 } else { 0.4 }));
            ui.painter().rect_filled(rect, round, p.surface1);
            ui.painter().rect(rect, round, fill, edge, StrokeKind::Inside);
            super::widgets::paint_focus_ring(ui, &p, rect, &resp);
            let icon_tint = p.status_text(tint, p.surface1.blend(fill));
            paint_icon(ui, group.icon(), Pos2::new(rect.left() + 12.0, rect.center().y), 12.0, icon_tint);
            ui.painter().galley(Pos2::new(rect.left() + 22.0, rect.center().y - galley.size().y * 0.5), galley, p.foreground);
            resp.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, format!("{count} {}", group.label())));
            let resp = if is_tight {
                let tip = format!("{count} {} · Click to jump", group.label());
                super::widgets::tooltip(resp, &p, &tip, None)
            } else {
                super::widgets::tooltip(resp, &p, "Click to jump to next", None)
            };
            if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                picked = targets[group as usize];
            }
            at.x = rect.right() + 6.0;
        }
        let width = at.x - 6.0 - start;
        let task = &replay.map_or_else(|| spydr.tasks(), |frame| &frame.tasks)[&run];
        if let Some(began) = task.began {
            let time = format_duration_secs(task.ended.unwrap_or_else(|| cursor.unwrap_or(self.state.frame_now_secs)) - began);
            let galley = cached_no_wrap_galley(ui.painter(), &time, ui_mono(12.0), p.foreground_muted);
            if at.x + 6.0 + galley.size().x < right - MARGIN {
                let y = at.y + (ui_row(24.0) - galley.size().y) * 0.5;
                ui.painter().galley(Pos2::new(at.x + 6.0, y), galley, p.foreground_muted);
            }
        }
        // All of the run in one line, in the colours of the chips.
        if width > 0.0 && total > 0 {
            let line = Rect::from_min_size(Pos2::new(start, at.y + ui_row(24.0) + 8.0), Vec2::new(width, 3.0));
            ui.painter().rect_filled(line, 1.5, super::widgets::neutral_fill(&p));
            let mut from = line.left();
            for (group, count) in Group::ALL.into_iter().zip(counts) {
                let share = count as f32 / total as f32;
                let share = if replay.is_some() { share } else { flow::toward(ui.scope_id().with(("share", group as usize)), share, 0.002) };
                let to = (from + width * share).min(line.right());
                ui.painter().rect_filled(Rect::from_x_y_ranges(from..=to, line.y_range()), 1.5, group.tint(&look));
                from = to;
            }
        }
        if let Some(id) = picked {
            self.view.go_to(id, replay.map_or_else(|| spydr.tasks(), |frame| &frame.tasks));
        }
    }

    /// Web display-mode toggles.
    fn show_controls(&mut self, ui: &mut Ui, view: Rect, free: Rect, right: f32, mode: Mode, live: bool) -> Option<Action> {
        let p = self.p;
        let mut concurrency = self.spydr().settings().concurrency;
        let id = ui.scope_id().with("controls");
        let last = ui.data(|d| d.get_temp::<f32>(id)).unwrap_or(290.0);
        let canvas_width = (right - view.left()).max(0.0);
        let max_width = (canvas_width - 2.0 * MARGIN).max(40.0);
        let size = Vec2::new((last + 12.0).min(max_width), ui_row(28.0) + 12.0);
        let rect = Rect::from_min_size(Pos2::new(view.left() + MARGIN, view.bottom() - MARGIN - size.y), size);
        ui.interact(rect, id.with("plate"), Sense::click_and_drag());
        plate(ui.painter(), &p, rect, p.border_accent);
        let builder = UiBuilder::new().max_rect(rect.shrink(6.0)).layout(Layout::left_to_right(Align::Center));
        let used = ui.scope_builder(builder, |ui| {
            ui.set_clip_rect(ui.clip_rect().intersect(rect.shrink(1.0)));
            ui.spacing_mut().item_spacing.x = 4.0;
            if let Some(mode) = segmented_control(ui, &p, &[(Mode::Web, "Hive"), (Mode::Tree, "Tree"), (Mode::Text, "Text")], mode) {
                remember(MODE_KEY, mode);
                self.view.stage.reset();
            }
            // Text has one size and stays where it is scrolled to.
            if mode != Mode::Text {
                ui.add_space(4.0);
                if IconButton::new(Icon::Minus, "Zoom out").shortcut("-").small_icon().show(ui, &p).clicked() {
                    self.view.stage.zoom_by(free, 0.8);
                }
                if IconButton::new(Icon::Plus, "Zoom in").shortcut("+").small_icon().show(ui, &p).clicked() {
                    self.view.stage.zoom_by(free, 1.25);
                }
                if IconButton::new(Icon::Maximize2, "Show all of it").shortcut("F").small_icon().show(ui, &p).clicked() {
                    (self.view.stage.camera, self.view.stage.follows) = (None, false);
                }
                let follows = self.view.stage.follows;
                let follow = IconButton::new(Icon::Route, "Follow the agents").shortcut("A").active(follows);
                if follow.small_icon().show(ui, &p).clicked() {
                    self.view.stage.follows = !follows;
                }
            }
            if live && canvas_width >= ui_row(440.0) {
                ui.add_space(4.0);
                let (rule, _) = ui.allocate_exact_size(Vec2::new(1.0, 16.0), Sense::hover());
                ui.painter().vline(rule.center().x, rule.y_range(), Stroke::new(1.0, p.border));
                ui.add_space(4.0);
                let (icon, resp) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
                paint_icon(ui, Icon::Bot, icon.center(), 14.0, p.foreground_muted);
                text_tooltip(resp, &p, "Agents at once, in all runs together", ui_font(Weight::Regular, 12.0));
                stepper(ui, &p, "Agents at once", &mut concurrency, AGENTS, 1);
            }
        });
        let width = used.response.rect.width();
        if (width - last).abs() > 0.5 {
            ui.ctx().request_repaint();
        }
        ui.data_mut(|d| d.insert_temp(id, width));
        (concurrency != self.spydr().settings().concurrency).then(|| {
            Action::Set(Box::new(Settings { concurrency, ..self.spydr().settings().clone() }))
        })
    }

    /// Keys for the hive: arrows go from task to task, and Enter opens the chat of the one selected.
    fn steer(&mut self, ui: &Ui, run: TaskId, tasks: &BTreeMap<TaskId, Task>, mode: Mode, free: Rect, live: bool) -> Option<Action> {
        if !ui.memory(|m| m.focused().is_none()) || egui::Popup::is_any_open(ui.ctx()) || self.view.asking.is_some() {
            return None;
        }
        let pressed = |key| ui.input_mut(|i| i.consume_key(Modifiers::NONE, key));
        if live && pressed(Key::N) {
            self.view.open_new_screen();
            return None;
        }
        if pressed(Key::Enter) {
            let Some(id) = self.view.selected else {
                self.view.go_to(run, tasks);
                return None;
            };
            return if live { task_menu::open_chat(self.state, id, task_menu::ChatTarget::Task) } else { None };
        }
        if mode != Mode::Text {
            if pressed(Key::F) {
                (self.view.stage.camera, self.view.stage.follows) = (None, false);
            }
            if pressed(Key::A) {
                self.view.stage.follows = !self.view.stage.follows;
            }
            for (key, by) in [(Key::Minus, 0.8), (Key::Plus, 1.25), (Key::Equals, 1.25)] {
                if pressed(key) {
                    self.view.stage.zoom_by(free, by);
                }
            }
        }
        let selected = self.view.selected;
        let beside = |by: isize| {
            let id = selected?;
            let row = &tasks[&tasks[&id].parent?].children;
            let at = row.iter().position(|other| *other == id)?;
            row.get(at.checked_add_signed(by)?).copied()
        };
        // The two that scroll a page were taken before the page is shown.
        let line = ScrollKey::take_line(ui.ctx());
        for (key, is_line) in [
            (Key::ArrowUp, line == Some(-1.0)),
            (Key::ArrowDown, line == Some(1.0)),
            (Key::ArrowLeft, false),
            (Key::ArrowRight, false),
        ] {
            if !(is_line || pressed(key)) {
                continue;
            }
            if mode == Mode::Text && let Some(id) = selected {
                self.step(id, key, run, tasks);
                continue;
            }
            let next = match (selected, key) {
                (None, _) => Some(run),
                (Some(id), Key::ArrowUp) => tasks[&id].parent,
                (Some(id), Key::ArrowDown) => tasks[&id].children.first().copied(),
                (_, Key::ArrowLeft) => beside(-1),
                _ => beside(1),
            };
            if let Some(next) = next {
                self.view.go_to(next, tasks);
            }
        }
        None
    }

    /// Arrows in the outline: up and down go from line to line, left folds or goes to the parent, right
    /// unfolds or goes to the first subtask.
    fn step(&mut self, id: TaskId, key: Key, run: TaskId, tasks: &BTreeMap<TaskId, Task>) {
        let task = &tasks[&id];
        let is_folded = self.view.folded.contains(&id);
        if !task.children.is_empty() && (key == Key::ArrowLeft && !is_folded || key == Key::ArrowRight && is_folded) {
            self.view.fold(id);
            return;
        }
        let order = outline::order(tasks, run, &self.view.folded);
        let at = order.iter().position(|other| *other == id);
        let next = match key {
            Key::ArrowUp => at.and_then(|at| order.get(at.checked_sub(1)?)).copied(),
            Key::ArrowDown => at.and_then(|at| order.get(at + 1)).copied(),
            Key::ArrowLeft => task.parent,
            _ => task.children.first().copied(),
        };
        if let Some(next) = next {
            self.view.go_to(next, tasks);
        }
    }

    /// Agent of a call awaiting user input.
    fn asks(&self, call: &Call) -> bool {
        let agent = self.state.agents.get(call.agent_id());
        agent.is_some_and(|agent| agent.snapshot.agent_status() == AgentStatus::NeedsInput)
    }

    fn progress(&self, id: TaskId, task: &Task) -> Progress {
        let spydr = self.spydr();
        let say = |icon, group: Group, text: &'static str| Progress {
            icon, group, tint: group.tint(&self.look), text: text.into(),
        };
        if spydr.calls(id).any(|call| self.asks(call)) {
            return say(Icon::MessageCircleQuestionMark, Group::NeedsYou, "An agent asks you");
        }
        let at_work = spydr.calls(id).find(|call| !call.is_queued()).map(|call| call.role);
        self.progress_at(task, spydr.tasks(), at_work, || spydr.is_held(id))
    }

    fn card_progress(&self, id: TaskId, task: &Task, replay: Option<&ReplayFrame>) -> Progress {
        let Some(frame) = replay else { return self.progress(id, task) };
        let role = frame.agents.get(&id).and_then(|agents| agents.first()).map(|agent| agent.role);
        if task.status == Status::Reviewing && role.is_none() {
            return Progress {
                icon: Icon::Eye,
                group: Group::Waiting,
                tint: self.look.role(Role::Reviewer),
                text: "Waiting for review".into(),
            };
        }
        self.progress_at(task, &frame.tasks, role, || false)
    }

    fn progress_at(&self, task: &Task, tasks: &BTreeMap<TaskId, Task>, at_work: Option<Role>, paused: impl Fn() -> bool) -> Progress {
        let say = |icon, group: Group, text: &'static str| Progress { icon, group, tint: group.tint(&self.look), text: text.into() };
        match (task.status, at_work) {
            (Status::AwaitingApproval, _) => say(Icon::Star, Group::NeedsYou, "Needs your approval"),
            (Status::Closed, _) => say(Icon::CircleCheck, Group::Done, "Done"),
            (Status::Failed, _) => say(Icon::CircleX, Group::Failed, "Failed"),
            (_, Some(role)) => {
                let (icon, text) = match role {
                    Role::Decomposer => (Icon::GitFork, "Deciding on a split"),
                    Role::Worker => (Icon::Zap, "Working"),
                    Role::Synthesizer => (Icon::GitMerge, "Merging the results"),
                    Role::Reviewer => (Icon::Eye, "In review"),
                    Role::Aggregator => (Icon::ListFilter, "Choosing a result"),
                };
                Progress { tint: self.look.role(role), ..say(icon, Group::AtWork, text) }
            }
            _ if paused() => say(Icon::Pause, Group::Waiting, "Paused"),
            (Status::Blocked, _) => {
                let is_done = |id: &&TaskId| tasks[id].status == Status::Closed;
                let done = task.children.iter().filter(is_done).count();
                Progress {
                    text: format!("{done} of {} done", plural(task.children.len(), "subtask")).into(),
                    ..say(Icon::Hourglass, Group::Waiting, "")
                }
            }
            _ => say(Icon::Clock, Group::Waiting, "Waiting for its turn"),
        }
    }

    // -- Activity --------------------------------------------------------------------------------

    fn show_activity(&mut self, ui: &mut Ui, run: TaskId, replay: Option<&ReplayFrame>) -> Option<Action> {
        let p = self.p;
        let spydr = &self.state.spydr;
        let events = spydr.activity(run);
        let len = replay.map_or(events.len(), |frame| frame.activity.len());
        let mut picked = None;
        let mut action = None;
        egui::Frame::new().inner_margin(egui::Margin { left: 16, right: 6, top: 14, bottom: 6 }).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.set_min_height(ui_row(24.0));
                ui.label(heading_text(&p, "Activity"));
                ui.label(muted(&p, "Newest first"));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add_space(8.0);
                    if IconButton::new(Icon::X, "Close activity").small().show(ui, &p).clicked() {
                        remember(ACTIVITY_KEY, false);
                    }
                });
            });
            ui.add_space(8.0);
            if len == 0 {
                let empty = if replay.is_some() {
                    "No events at this point in the replay."
                } else {
                    "No recent events in this run."
                };
                ui.add(egui::Label::new(muted(&p, empty)).wrap());
                return;
            }
            let tasks = replay.map_or_else(|| spydr.tasks(), |frame| &frame.tasks);
            let row = ui_row(44.0);
            let area = egui::ScrollArea::vertical().id_salt(("spydr_activity", run)).auto_shrink([false, false]);
            ui.spacing_mut().item_spacing.y = 0.0;
            area.show_rows(ui, row, len, |ui, shown| {
                for at in shown {
                    let (index, event) = if let Some(frame) = replay {
                        (at, &frame.activity[at])
                    } else {
                        (events[at], &spydr.log()[events[at]])
                    };
                    let (clicked, menu) = self.show_event(ui, tasks, event, index, row, replay.is_none());
                    action = menu.or(action.take());
                    if clicked {
                        picked = Some(event.task);
                    }
                }
            });
        });
        if let Some(id) = picked {
            self.view.go_to(id, replay.map_or_else(|| spydr.tasks(), |frame| &frame.tasks));
        }
        action
    }

    fn show_event(&self, ui: &mut Ui, tasks: &BTreeMap<TaskId, Task>, event: &Event, index: usize, height: f32, live: bool) -> (bool, Option<Action>) {
        let p = &self.p;
        let title = tasks.get(&event.task).map_or("", |task| task.title.as_str());
        let (icon, tint, text) = tell(&self.look, event);
        let (rect, _) = ui.allocate_exact_size(Vec2::new((ui.available_width() - 8.0).max(1.0), height), Sense::hover());
        let id = ui.scope_id().with(("activity_task", event.task, index));
        let resp = ui.interact(rect, id, Sense::click());
        crate::render_cache::record_widget(&resp);
        crate::render_cache::record_tooltip_rect(rect);
        let row_rect = Rect::from_min_max(Pos2::new(rect.left() - 8.0, rect.top()), Pos2::new(rect.right(), rect.bottom()));
        let is_hot = resp.hovered() || resp.has_focus() || super::widgets::has_open_menu(ui, &resp);
        let row_radius = CornerRadius::same(if p.classic_controls() { 0 } else if p.winxp { 3 } else { 6 });
        super::widgets::paint_hover(ui, p, resp.id, row_rect, row_radius, is_hot);
        super::widgets::paint_focus_ring(ui, p, row_rect, &resp);
        let mark = Pos2::new(rect.left() + 8.0, rect.center().y - ui_row(8.5));
        paint_icon(ui, icon, mark, 14.0, self.look.text(tint));
        let time = clock(event.at);
        let galley = cached_no_wrap_galley(ui.painter(), &time, ui_mono(10.5), p.foreground_muted);
        let right = rect.right() - galley.size().x;
        ui.painter().galley(Pos2::new(right, mark.y - galley.size().y * 0.5), galley, p.foreground_muted);
        let left = rect.left() + 24.0;
        let font = ui_font(Weight::Medium, 13.0);
        paint_truncated_text(ui.painter(), left, mark.y, right - left - 8.0, &text, font, p.foreground);
        let font = ui_font(Weight::Regular, 12.0);
        let y = rect.center().y + ui_row(9.0);
        paint_truncated_text(ui.painter(), left, y, rect.right() - left, title, font, p.foreground_muted);
        resp.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, format!("{title}: {text}, {time}")));
        let resp = if resp.hovered() {
            lines_tooltip(resp, p, &[(title.to_owned(), false), (text, false)])
        } else {
            resp
        };
        let action = if live { task_menu::show(ui, &resp, self.state, event.task, task_menu::ChatTarget::Task, None) } else { None };
        (resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked(), action)
    }

    // -- One task --------------------------------------------------------------------------------

    fn show_replay_details(&mut self, ui: &mut Ui, id: TaskId, frame: &ReplayFrame, cursor: Option<i64>) {
        let p = self.p;
        let task = &frame.tasks[&id];
        let progress = self.card_progress(id, task, Some(frame));
        let mut go_parent = None;
        egui::ScrollArea::vertical().id_salt(("spydr_replay_details", id)).auto_shrink([false, false]).show(ui, |ui| {
            egui::Frame::new().inner_margin(egui::Margin::symmetric(18, 16)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                let width = ui.available_width();
                let title = wrapped_galley(ui, &task.title, ui_font(Weight::SemiBold, 15.0), p.foreground, (width - 36.0).max(40.0));
                let row_h = title.size().y.max(ui_row(24.0));
                let (rect, _) = ui.allocate_exact_size(Vec2::new(width, row_h), Sense::hover());
                let title_y = rect.top() + ((row_h - title.size().y) * 0.5).max(0.0);
                let title_bounds = Rect::from_min_size(Pos2::new(rect.left(), title_y), title.size());
                ui.new_child(UiBuilder::new().max_rect(title_bounds)).add(egui::Label::new(title).selectable(true));
                let corner = Pos2::new(rect.right() - 12.0, rect.top() + ui_row(24.0) * 0.5);
                if IconButton::new(Icon::X, "Close").small().show_at(ui, &p, corner, ui.scope_id().with("replay_close")).clicked() {
                    self.view.select(None);
                }
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    let role = role_style::task_role(task, frame.agents.get(&id).and_then(|agents| agents.first()).map(|agent| agent.role));
                    let style = self.look.task_role(role);
                    let badge_label = if task.parent.is_none() {
                        Cow::Owned(format!("Queen · {}", role.label()))
                    } else {
                        Cow::Borrowed(role.label())
                    };
                    let text = style.badge_text(ui.painter(), &badge_label, 1.0);
                    let (badge, _) = ui.allocate_exact_size(Vec2::new(text.size().x + 28.0, ui_row(20.0)), Sense::hover());
                    style.badge(ui, ui.painter(), p.surface1, badge, text, 1.0);
                    pill(ui, &self.look, progress.tint, &progress.text);
                    let time = cursor.and_then(|at| {
                        let since = frame.agents.get(&id).and_then(|agents| agents.iter().map(|agent| agent.began).min());
                        let secs = since.map(|since| at - since).or_else(|| Some(task.ended? - task.began?));
                        secs.map(format_duration_secs)
                    });
                    if let Some(time) = time.filter(|t| !t.is_empty()) {
                        ui.label(egui::RichText::new(time).font(ui_mono(11.0)).color(p.foreground_muted));
                    }
                });
                if let Some(parent) = task.parent.filter(|parent| frame.tasks.contains_key(parent)) {
                    ui.add_space(4.0);
                    if show_parent_link(ui, &p, &frame.tasks[&parent].title) {
                        go_parent = Some(parent);
                    }
                }
                if !task.error.is_empty() {
                    ui.add_space(12.0);
                    notice(ui, &p, Icon::CircleAlert, Tone::Danger, &task.error);
                }
                if let Some(agents) = frame.agents.get(&id).filter(|agents| !agents.is_empty()) {
                    self.heading(ui, "Agents");
                    for agent in agents {
                        let label = if agent.role == Role::Worker {
                            format!("{} {}", agent.role.label(), agent.seat + 1)
                        } else {
                            agent.role.label().to_owned()
                        };
                        ui.label(muted(&p, &label));
                    }
                }
                if let Some(result) = &task.result {
                    ui.add_space(20.0);
                    ui.horizontal(|ui| {
                        ui.set_min_height(ui_row(24.0));
                        ui.label(heading_text(&p, "Result"));
                        copy_button(ui, &p, "Copy the result", result);
                    });
                    ui.add_space(4.0);
                    self.markdown(ui, "replay_result", result);
                }
                if !task.description.is_empty() {
                    self.heading(ui, "Task");
                    self.markdown(ui, "replay_description", &task.description);
                }
                if !task.reason.is_empty() {
                    self.heading(ui, if task.children.is_empty() { "Why it is not split" } else { "Why it is split" });
                    self.markdown(ui, "replay_reason", &task.reason);
                }
                if let Some(verdict) = task.verdict.as_ref().filter(|verdict| !verdict.notes.trim().is_empty()) {
                    self.heading(ui, if verdict.accepted { "Review" } else { "Last rejection" });
                    self.markdown(ui, "replay_verdict", &verdict.notes);
                }
            });
        });
        if let Some(parent) = go_parent {
            self.view.go_to(parent, &frame.tasks);
        }
    }

    fn show_details(&mut self, ui: &mut Ui, id: TaskId) -> Option<Action> {
        let mut action = None;
        egui::ScrollArea::vertical().id_salt(("spydr_details", id)).auto_shrink([false, false]).show(ui, |ui| {
            egui::Frame::new().inner_margin(egui::Margin::symmetric(18, 16)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                action = self.show_task(ui, id);
            });
        });
        action
    }

    fn show_task(&mut self, ui: &mut Ui, id: TaskId) -> Option<Action> {
        let p = self.p;
        let state = self.state;
        let spydr = &state.spydr;
        let task = &spydr.tasks()[&id];
        let progress = self.progress(id, task);
        let width = ui.available_width();
        let title = wrapped_galley(ui, &task.title, ui_font(Weight::SemiBold, 15.0), p.foreground, (width - 36.0).max(40.0));
        let row_h = title.size().y.max(ui_row(24.0));
        let (rect, _) = ui.allocate_exact_size(Vec2::new(width, row_h), Sense::hover());
        let header = ui.interact(rect.with_max_x(rect.right() - 32.0), ui.scope_id().with("task_title"), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        crate::render_cache::record_widget(&header);
        header.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, format!("Inspect {}", task.title)));
        let header_hot = header.contains_pointer() || header.has_focus();
        let header_radius = CornerRadius::same(if p.classic_controls() { 0 } else if p.winxp { 3 } else { 4 });
        super::widgets::paint_hover(ui, &p, header.id, header.rect, header_radius, header_hot);
        super::widgets::paint_focus_ring(ui, &p, header.rect, &header);
        if header.clicked() {
            self.view.go_to(id, spydr.tasks());
        }
        let title_y = rect.top() + ((row_h - title.size().y) * 0.5).max(0.0);
        let title_bounds = Rect::from_min_size(Pos2::new(rect.left(), title_y), title.size());
        let mut title_ui = ui.new_child(UiBuilder::new().max_rect(title_bounds));
        let title = title_ui.add(egui::Label::new(title).selectable(true));
        let mut action = task_menu::show(ui, &header.union(title), state, id, task_menu::ChatTarget::Task, None);
        let corner = Pos2::new(rect.right() - 12.0, rect.top() + ui_row(24.0) * 0.5);
        let close = IconButton::new(Icon::X, "Close").small();
        if close.show_at(ui, &p, corner, ui.scope_id().with("close")).clicked() {
            self.view.select(None);
        }
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            let role = role_style::task_role(task, spydr.calls(id).min_by_key(|call| call.is_queued()).map(|call| call.role));
            let style = self.look.task_role(role);
            let badge_label = if task.parent.is_none() {
                Cow::Owned(format!("Queen · {}", role.label()))
            } else {
                Cow::Borrowed(role.label())
            };
            let text = style.badge_text(ui.painter(), &badge_label, 1.0);
            let (badge, _) = ui.allocate_exact_size(Vec2::new(text.size().x + 28.0, ui_row(20.0)), Sense::hover());
            style.badge(ui, ui.painter(), p.surface1, badge, text, 1.0);
            pill(ui, &self.look, progress.tint, &progress.text);
            let time = self.time_of(id, task);
            if !time.is_empty() {
                ui.label(egui::RichText::new(time).font(ui_mono(11.0)).color(p.foreground_muted));
            }
        });
        if let Some(parent) = task.parent {
            ui.add_space(4.0);
            if show_parent_link(ui, &p, &spydr.tasks()[&parent].title) {
                self.view.go_to(parent, spydr.tasks());
            }
        }
        ui.add_space(12.0);
        action = self.show_task_buttons(ui, id, task).or(action);

        if !task.error.is_empty() {
            ui.add_space(12.0);
            notice(ui, &p, Icon::CircleAlert, Tone::Danger, &task.error);
        }
        if let Some(chat) = task.failed_chat.as_ref().filter(|chat| state.agents.contains_key(*chat)) {
            ui.add_space(8.0);
            let button = TextButton::new(ButtonKind::Secondary, "Open the chat that failed").icon(Icon::MessageSquare);
            if button.show(ui, &p).clicked() {
                action = Some(Action::Open(chat.clone()));
            }
        }
        if spydr.calls(id).next().is_some() {
            self.heading(ui, "Agents");
            let multi_worker = spydr.calls(id).filter(|call| call.role == Role::Worker).nth(1).is_some();
            for call in spydr.calls(id) {
                action = self.show_call(ui, call, multi_worker).or(action);
            }
        }
        if let Some(result) = &task.result {
            ui.add_space(20.0);
            ui.horizontal(|ui| {
                ui.set_min_height(ui_row(24.0));
                ui.label(heading_text(&p, "Result"));
                copy_button(ui, &p, "Copy the result", result);
            });
            ui.add_space(4.0);
            self.markdown(ui, "result", result);
        }
        if !task.description.is_empty() {
            self.heading(ui, "Task");
            self.markdown(ui, "description", &task.description);
        }
        if !task.reason.is_empty() {
            self.heading(ui, if task.children.is_empty() { "Why it is not split" } else { "Why it is split" });
            self.markdown(ui, "reason", &task.reason);
        }
        if let Some(verdict) = task.verdict.as_ref().filter(|verdict| !verdict.notes.trim().is_empty()) {
            self.heading(ui, if verdict.accepted { "Review" } else { "Last rejection" });
            self.markdown(ui, "verdict", &verdict.notes);
        }
        if task.candidates.len() > 1 {
            self.heading(ui, "Compare worker results");
            for (at, text) in task.candidates.iter().enumerate().filter(|(_, text)| !text.is_empty()) {
                let chosen = task.result.as_deref() == Some(text.as_str());
                let name = if chosen { "Matches result" } else { "Answer" };
                let title = egui::RichText::new(format!("Worker {} · {name}", at + 1))
                    .font(ui_font(Weight::Medium, 13.0)).color(p.foreground);
                egui::CollapsingHeader::new(title)
                    .id_salt(("spydr_candidate", id, at))
                    .icon(fold_icon(&self.p))
                    .show(ui, |ui| {
                        copy_button(ui, &p, "Copy worker answer", text);
                        self.markdown(ui, ("candidate", at), text);
                    });
            }
        }
        if !task.memory.is_empty() {
            self.heading(ui, "What it remembers");
            for (at, entry) in task.memory.iter().enumerate() {
                self.markdown(ui, ("memory", at), entry);
                ui.add_space(6.0);
            }
        }
        action
    }

    fn show_task_buttons(&mut self, ui: &mut Ui, id: TaskId, task: &Task) -> Option<Action> {
        let p = self.p;
        match self.view.asking {
            Some(Asking::Reject) if task.status == Status::AwaitingApproval => {
                ui.add(egui::Label::new(muted(&p, "What should be different?")).wrap());
                ui.add_space(6.0);
                let width = ui.available_width();
                let hint = "The next attempt has to address this.";
                growing_field(ui, &p, "spydr_reject", &mut self.view.notes, hint, width);
                let shortcut = !egui::Popup::is_any_open(ui.ctx())
                    && ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Enter));
                ui.add_space(8.0);
                return ui
                    .horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        let send = shortcut || TextButton::new(ButtonKind::Primary, "Send back").show(ui, &p).clicked();
                        if TextButton::new(ButtonKind::Ghost, "Cancel").show(ui, &p).clicked() {
                            self.view.asking = None;
                        }
                        send.then(|| {
                            self.view.asking = None;
                            Action::Reject(id, std::mem::take(&mut self.view.notes))
                        })
                    })
                    .inner;
            }
            Some(Asking::Stop) if task.status.is_terminal() || task.status == Status::AwaitingApproval => {
                self.view.asking = None;
            }
            Some(Asking::Stop) => {
                ui.add(egui::Label::new(muted(&p, "This cancels agents for this task and its subtasks. You can resume the task later.")).wrap());
                ui.add_space(8.0);
                let answer = ui.horizontal(|ui| confirm_removal(ui, &p, "Stop")).inner?;
                self.view.asking = None;
                return answer.then_some(Action::Stop(id));
            }
            Some(Asking::Delete) => {
                let below = task.descendants;
                let text = match below {
                    0 => "This stops its agents and removes the task.".to_owned(),
                    _ => format!("This stops its agents and removes the task with {} below it.", plural(below, "task")),
                };
                ui.add(egui::Label::new(muted(&p, text)).wrap());
                ui.add_space(8.0);
                let answer = ui.horizontal(|ui| confirm_removal(ui, &p, "Delete")).inner?;
                self.view.asking = None;
                return answer.then_some(Action::Delete(id));
            }
            _ => {}
        }
        let mut action = None;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
            let button = |ui: &mut Ui, kind, icon, label| TextButton::new(kind, label).icon(icon).show(ui, &p).clicked();
            if task.status == Status::AwaitingApproval {
                if button(ui, ButtonKind::Primary, Icon::Check, "Approve") {
                    action = Some(Action::Approve(id));
                }
                if button(ui, ButtonKind::Secondary, Icon::RotateCcw, "Reject") {
                    self.view.asking = Some(Asking::Reject);
                }
            }
            if task.status == Status::Failed && button(ui, ButtonKind::Primary, Icon::RotateCcw, "Retry") {
                action = Some(Action::Retry(id));
            }
            if task.paused {
                if button(ui, ButtonKind::Secondary, Icon::Play, "Resume") {
                    action = Some(Action::Pause(id, false));
                }
            } else if !task.status.is_terminal()
                && task.status != Status::AwaitingApproval
                && button(ui, ButtonKind::Secondary, Icon::Pause, "Pause")
            {
                action = Some(Action::Pause(id, true));
            }
            if !task.children.is_empty() {
                let is_folded = self.view.folded.contains(&id);
                let (icon, label) = if is_folded { (Icon::ChevronDown, "Unfold") } else { (Icon::ChevronUp, "Fold") };
                if button(ui, ButtonKind::Secondary, icon, label) {
                    self.view.fold(id);
                }
            }
            if button(ui, ButtonKind::Danger, Icon::Trash, "Delete") {
                self.view.asking = Some(Asking::Delete);
            }
        });
        action
    }

    fn show_call(&self, ui: &mut Ui, call: &Call, show_seat: bool) -> Option<Action> {
        let p = &self.p;
        let is_known = self.state.agents.contains_key(call.agent_id());
        let mut open = false;
        let asks = self.asks(call);
        let role_label = if show_seat && call.role == Role::Worker {
            Cow::Owned(format!("{} {}", call.role.label(), call.seat().1 + 1))
        } else {
            Cow::Borrowed(call.role.label())
        };
        ui.horizontal_wrapped(|ui| {
            ui.set_min_height(ui_row(CONTROL_HEIGHT));
            ui.label(egui::RichText::new(role_label.as_ref()).font(ui_font(Weight::Medium, 13.0)).color(p.foreground));
            if asks {
                ui.label(egui::RichText::new("Asks you").font(ui_font(Weight::Medium, 12.0)).color(self.look.text(self.look.asks)));
            } else {
                ui.label(muted(p, call.progress()));
            }
            if is_known {
                open = TextButton::new(ButtonKind::Secondary, "Open chat").show(ui, p).clicked();
            }
        });
        ui.add_space(4.0);
        open.then(|| Action::Open(call.agent_id().to_owned()))
    }

    fn heading(&self, ui: &mut Ui, text: &str) {
        ui.add_space(20.0);
        ui.label(heading_text(&self.p, text));
        ui.add_space(4.0);
    }

    fn markdown(&self, ui: &mut Ui, salt: impl std::hash::Hash + std::fmt::Debug, text: &str) {
        let config = &self.state.config;
        let style = crate::markdown::MdStyle {
            font_size: config.content_font_size,
            code_font_size: config.code_font_size,
            muted: false,
        };
        ui.push_id(salt, |ui| super::timeline::show_markdown(ui, &self.p, text, style, None));
    }

    // -- A new run -------------------------------------------------------------------------------

    fn show_form(&mut self, ui: &mut Ui) -> Option<Action> {
        let p = self.p;
        let state = self.state;
        if let Some(branch) = &self.view.creating {
            empty_state(ui, &p, Icon::GitBranch, "Creating worktree", branch, None);
            return None;
        }
        let mut draft = self.view.draft.take().unwrap_or_else(|| Draft {
            workspace: None,
            ..recall(DRAFT_KEY).unwrap_or_default()
        });
        let before = draft.clone();
        if let Some(id) = self.view.pending_workspace.take() {
            draft.workspace = Some(id);
            self.view.in_place = false;
        }
        if draft.workspace.as_ref().is_some_and(|id| !state.workspaces.contains_key(id)) {
            draft.workspace = None;
            self.view.in_place = false;
        }
        let mut settings = state.spydr.settings().clone();
        model_picker::ensure_default_provider(&mut settings.model, &state.providers, 0);

        let view = ui.available_rect_before_wrap();
        ui.set_clip_rect(ui.clip_rect().intersect(view));
        let column = page_column(view.width(), PAGE_WIDTH);
        let hook = Pos2::new(view.center().x + column * 0.5 - 54.0, view.top() + 96.0);
        let is_ready = self.start_error(&draft, &settings).is_none();
        let ready = flow::toward(ui.scope_id().with("ready"), f32::from(u8::from(is_ready)), 0.01);
        web::paint_empty(ui, &self.look, view, self.texture, hook, ready);

        let mut action = None;
        page(ui, "spydr_new", PAGE_WIDTH, |ui| {
            ui.horizontal(|ui| {
                ui.set_min_height(ui_row(28.0));
                if self.view.run.is_some()
                    && TextButton::new(ButtonKind::Ghost, "Back to the hive").icon(Icon::ArrowLeft).show(ui, &p).clicked()
                {
                    self.view.screen = Screen::Run;
                }
                if TextButton::new(ButtonKind::Ghost, "Settings").icon(Icon::Settings).show(ui, &p).clicked() {
                    self.view.open_settings();
                }
            });
            ui.add_space(8.0);
            let size = if column < 480.0 { 21.0 } else { 26.0 };
            let headline = egui::RichText::new("What should be done?").font(ui_font(Weight::SemiBold, size)).color(p.foreground);
            ui.label(headline);
            let text = "The Queen splits your top-level task into cells, sends busy bees to work and review, and combines the results.";
            let right = ui.available_width() - if column < 480.0 { 0.0 } else { 110.0 };
            ui.scope(|ui| {
                ui.set_max_width(right.max(180.0));
                ui.label(egui::RichText::new(text).font(ui_font(Weight::Regular, 14.0)).color(p.foreground_muted));
            });
            ui.add_space(8.0);
            if self.show_save_error(ui, &p) {
                action = Some(Action::RetrySave);
            }
            let radius = web::plate_radius(&p);
            let frame = egui::Frame::new()
                .fill(p.surface1)
                .stroke(Stroke::new(1.0, p.border_accent))
                .corner_radius(CornerRadius::same(radius))
                .inner_margin(egui::Margin::symmetric(if column < 480.0 { 12 } else { 20 }, 12));
            let shown = frame.show(ui, |ui| {
                ui.set_width(ui.available_width());
                action = self.show_fields(ui, &mut draft, &mut settings).or(action.take());
            });
            if let Some(g) = p.glass {
                super::glass::paint_glass_overlay_chrome(ui.painter(), shown.response.rect, f32::from(radius), g, 0.78);
            }
        });
        if draft != before {
            remember(DRAFT_KEY, &draft);
        }
        self.view.draft = Some(draft);
        action.or_else(|| (settings != *state.spydr.settings()).then(|| Action::Set(settings.into())))
    }

    fn show_fields(&mut self, ui: &mut Ui, draft: &mut Draft, settings: &mut Settings) -> Option<Action> {
        let p = self.p;
        let state = self.state;
        let width = ui.available_width();
        let label = |ui: &mut Ui, text: &str| super::settings::field_label(ui, &p, text);
        let divider = |ui: &mut Ui| {
            ui.add_space(6.0);
            hairline(ui, &p);
            ui.add_space(6.0);
        };
        label(ui, "Task");
        text_field(ui, &p, "spydr_title", &mut draft.title, "Write a migration guide", width, FieldStyle::default());
        ui.add_space(8.0);
        label(ui, "Description (optional)");
        growing_field(ui, &p, "spydr_description", &mut draft.description, "Goals, constraints and expected output", width);
        ui.add_space(8.0);
        label(ui, "Workspace");
        if super::workspace_picker::show(ui, state, &p, "spydr_workspace", width, &mut draft.workspace, None) {
            self.view.in_place = false;
            self.view.worktree_error = None;
        }
        if let Some(ws) = draft.workspace.as_ref().and_then(|id| state.workspaces.get(id))
            && git_workspace(state, ws)
        {
            ui.add_space(6.0);
            let was_checked = !self.view.in_place;
            let mut create = was_checked;
            checkbox(ui, &p, &mut create, "Create a new worktree for this run");
            if create != was_checked {
                self.view.worktree_error = None;
                self.view.in_place = !create;
            }
            let detail = if create { "Starts from the default branch." } else { ws.directory() };
            ui.add(egui::Label::new(muted(&p, detail)).wrap());
        }
        if let Some(error) = &self.view.worktree_error {
            ui.add_space(6.0);
            notice(ui, &p, Icon::CircleAlert, Tone::Danger, error);
        }
        ui.add_space(8.0);
        model_picker::show_fields(ui, &p, &state.providers, "spydr_model", &mut settings.model, "Default", &|ui, text| {
            if text == "Model" {
                limit_label(ui, &p, text, "Default model for all runs unless a role has its own model.");
            } else {
                label(ui, text);
            }
        });
        let overrides = settings.role_models.iter().flatten().count();
        if overrides > 0 {
            ui.add_space(4.0);
            let text = format!("{} in Settings", plural(overrides, "role override"));
            if TextButton::new(ButtonKind::Ghost, &text).icon(Icon::Settings).show(ui, &p).clicked() {
                self.view.settings_tab = SettingsTab::Models;
                self.view.open_settings();
            }
        }
        ui.add_space(8.0);
        divider(ui);
        let defaults = Settings::default();
        fold_row(ui, &p, "Run options", &mut self.view.options, |ui| {
            if (draft.depth.is_some() || draft.force_split)
                && TextButton::new(ButtonKind::Ghost, "Reset this run").icon(Icon::RotateCcw).show(ui, &p).clicked()
            {
                draft.depth = None;
                draft.force_split = false;
            }
        });
        if self.view.options {
            ui.add_space(4.0);
            limit_label(ui, &p, "Split depth for this run",
                "One level splits only the original task. Each extra level lets Hive split its subtasks again.");
            let default = format!("Default · {}", depth_label(settings.max_depth));
            let depth = draft.depth.map(levels_of);
            let text = depth.map(depth_label);
            ui.horizontal(|ui| {
                let room = (width - ui_row(24.0) - ui.spacing().item_spacing.x).max(80.0);
                let picked = depth_select(ui, &p, "spydr_draft_depth", room, text.as_deref().unwrap_or(&default), Some(&default), depth);
                if let Some(picked) = picked {
                    draft.depth = picked.map(|levels| levels.map_or(Depth::Unlimited, Depth::Levels));
                }
                reset(ui, &p, "Split depth for this run", &mut draft.depth, None, depth_label(settings.max_depth));
            });
            if draft.depth.map(levels_of).unwrap_or(settings.max_depth) != Some(0) {
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    let name = "Request a split even for a small task";
                    checkbox(ui, &p, &mut draft.force_split, name);
                    reset(ui, &p, name, &mut draft.force_split, false, "Off");
                });
            }
            ui.add_space(8.0);
            ui.label(muted(&p, "Shared limits · Changes apply to all runs on this daemon."));
            ui.add_space(6.0);
            self.show_numbers(ui, width, settings, &defaults);
        } else {
            let depth = draft.depth.map(levels_of).unwrap_or(settings.max_depth);
            let split = if draft.force_split && depth != Some(0) { " · Split requested" } else { "" };
            let budget = settings.max_tasks.map_or_else(|| "No task limit".into(), |n| format!("{n} tasks max"));
            let summary = format!("{}{} · {} · {} at once · {} per task", depth_label(depth), split, budget,
                plural(settings.concurrency, "agent"), plural(settings.workers, "worker"));
            ui.label(muted(&p, summary));
        }
        if settings.workers > 1 {
            ui.add_space(6.0);
            ui.label(muted(&p, "Multiple workers are instructed to return answers without editing files."));
        }
        ui.add_space(6.0);
        divider(ui);
        show_scale_warning(ui, &p, settings, draft.depth.map(levels_of).unwrap_or(settings.max_depth));
        let reason = self.start_error(draft, settings);
        let mut start = false;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(12.0, 6.0);
            let button = TextButton::new(ButtonKind::Primary, "Start").icon(Icon::Zap);
            let btn_resp = ui.add_enabled_ui(reason.is_none(), |ui| button.show(ui, &p)).inner;
            if let Some(reason) = &reason {
                btn_resp.on_disabled_hover_ui(|ui| super::widgets::tooltip_text(ui, &p, reason.as_ref(), None));
            } else {
                start = btn_resp.clicked();
            }
            if let Some(reason) = &reason {
                let text = if draft.title.trim().is_empty() {
                    muted(&p, reason.as_ref())
                } else {
                    muted(&p, reason.as_ref()).color(p.status_text(p.status_warning, p.surface1))
                };
                ui.add(egui::Label::new(text).wrap());
            } else {
                ui.label(muted(&p, if cfg!(target_os = "macos") { "⌘ Enter" } else { "Ctrl + Enter" }));
            }
        });
        start |= reason.is_none() && !egui::Popup::is_any_open(ui.ctx())
            && ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Enter));
        ui.add_space(8.0);
        let text = "Agents use your workspace permissions and plan credits. Keep the app open to launch new agents.";
        ui.label(egui::RichText::new(text).font(ui_font(Weight::Regular, 12.0)).color(p.foreground_muted));
        start.then(|| Action::Start(Box::new(std::mem::take(settings))))
    }

    /// How many agents a run gets.
    fn show_numbers(&self, ui: &mut Ui, width: f32, settings: &mut Settings, defaults: &Settings) {
        fn number(ui: &mut Ui, p: &Palette, narrow: bool, name: &str, help: &str, control: impl FnOnce(&mut Ui)) {
            if narrow {
                ui.horizontal(|ui| {
                    let label = ui.label(muted(p, name));
                    text_tooltip(label, p, help, ui_font(Weight::Regular, 12.0));
                    ui.with_layout(Layout::right_to_left(Align::Center), control);
                });
            } else {
                ui.vertical(|ui| {
                    limit_label(ui, p, name, help);
                    let size = stepper_size(40.0) + Vec2::new(4.0 + 24.0, 0.0);
                    ui.allocate_ui_with_layout(size, Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        control(ui);
                    });
                });
            }
        }
        let p = self.p;
        let narrow = width < ui_row(460.0);
        let mut controls = |ui: &mut Ui| {
            for (name, help, value, default, range) in [
                (
                    "Agents at once",
                    "Maximum number of agents running at the same time across all Hive runs.",
                    &mut settings.concurrency,
                    defaults.concurrency,
                    AGENTS,
                ),
                (
                    "Workers on a task",
                    "Number of agents assigned to each unsplit task. Multiple workers are asked to answer independently without editing files.",
                    &mut settings.workers,
                    defaults.workers,
                    WORKERS,
                ),
            ] {
                number(ui, &p, narrow, name, help, |ui| {
                    reset_number(ui, &p, name, value, default);
                    stepper(ui, &p, name, value, range, 1);
                });
            }
            let name = "Tasks at most";
            let help = "Maximum number of tasks in one run, including the original task and all subtasks.";
            number(ui, &p, narrow, name, help, |ui| {
                reset_tasks(ui, &p, name, settings, defaults);
                if let Some(limit) = &mut settings.max_tasks {
                    stepper(ui, &p, name, limit, TASKS, 5);
                } else {
                    ui.label(muted(&p, "No limit"));
                }
            });
        };
        if narrow {
            ui.scope(controls);
        } else {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 32.0;
                controls(ui);
            });
        }
    }

    fn start_error(&self, draft: &Draft, settings: &Settings) -> Option<Cow<'static, str>> {
        let state = self.state;
        let workspace = draft.workspace.as_ref().and_then(|id| state.workspaces.get(id));
        if !matches!(state.connection, ConnectionState::Connected(_)) {
            return Some("Connect to a daemon to start.".into());
        }
        if draft.title.trim().is_empty() {
            return Some("Name the task to start.".into());
        }
        for (text, limit, field) in [
            (&draft.title, MAX_TITLE, "task name"),
            (&draft.description, MAX_DESCRIPTION, "description"),
        ] {
            if text.len() > limit && text.trim().chars().nth(limit).is_some() {
                return Some(format!("Shorten the {field} to {limit} characters.").into());
            }
        }
        if workspace.is_none_or(|ws| ws.directory().is_empty()) {
            return Some("Choose a workspace to start.".into());
        }
        let split = draft.depth.map(levels_of).unwrap_or(settings.max_depth) != Some(0);
        for role in Role::ALL {
            let needed = match role {
                Role::Worker => true,
                Role::Aggregator => settings.workers > 1,
                _ => split,
            };
            if needed && !settings.model_for(role).is_available(&state.providers) {
                return Some(if settings.role_models[role as usize].is_some() {
                    format!("Change the {} assignment in Settings → Models.", role.label()).into()
                } else {
                    "Choose an available provider and model.".into()
                });
            }
        }
        None
    }

    // -- Settings --------------------------------------------------------------------------------

    fn show_settings(&mut self, ui: &mut Ui) -> Option<Action> {
        let p = self.p;
        let state = self.state;
        let mut settings = state.spydr.settings().clone();
        model_picker::ensure_default_provider(&mut settings.model, &state.providers, 0);
        let mut retry = false;
        page(ui, "spydr_settings", PAGE_WIDTH, |ui| {
            page_header(ui, &p, "Hive settings", "Changes save automatically on this daemon and can affect active runs.", |ui| {
                if TextButton::new(ButtonKind::Secondary, "Done").show(ui, &p).clicked() {
                    self.view.step_back();
                }
            });
            retry = self.show_save_error(ui, &p);
            let set = &mut settings;

            let choices = [
                (SettingsTab::Limits, "Limits"),
                (SettingsTab::Models, "Models"),
                (SettingsTab::Presets, "Presets"),
            ];
            let defaults = Settings::default();
            ui.horizontal_wrapped(|ui| {
                if let Some(tab) = segmented_control(ui, &p, &choices, self.view.settings_tab) {
                    self.view.settings_tab = tab;
                }
                if self.view.settings_tab == SettingsTab::Limits {
                    reset_limits(ui, &p, set, &defaults);
                }
            });
            section_gap(ui);
            if self.view.settings_tab == SettingsTab::Presets {
                section_heading(ui, &p, "Model presets", "Presets apply immediately and replace role assignments. Some also change the default model.");
                model_presets(ui, &p, state, set);
                return;
            }
            if self.view.settings_tab == SettingsTab::Models {
                model_settings(ui, &p, state, set);
                return;
            }
            show_scale_warning(ui, &p, set, set.max_depth);
            section_heading(ui, &p, "Splitting", "One level splits only the original task. Each extra level lets Hive split its subtasks again.");
            card(ui, &p, |ui| {
                setting_row(ui, &p, "Depth", "Default for new runs. Override it in Run options.", |ui| {
                    reset(ui, &p, "Depth", &mut set.max_depth, defaults.max_depth, depth_label(defaults.max_depth));
                    let text = depth_label(set.max_depth);
                    let width = 210.0_f32.min(ui.available_width().max(120.0));
                    let picked = depth_select(ui, &p, "spydr_depth", width, &text, None, Some(set.max_depth));
                    if let Some(Some(levels)) = picked {
                        set.max_depth = levels;
                    }
                });
                row_rule(ui, &p);
                setting_row(ui, &p, "Maximum subtasks", "Per split. Lowering this also lowers the minimum if needed.", |ui| {
                    reset_number(ui, &p, "Maximum subtasks", &mut set.max_subtasks, defaults.max_subtasks);
                    stepper(ui, &p, "Maximum subtasks", &mut set.max_subtasks, 2..=32, 1);
                    set.min_subtasks = set.min_subtasks.min(set.max_subtasks);
                });
                row_rule(ui, &p);
                setting_row(ui, &p, "Minimum subtasks", "Hive keeps a task whole if it finds fewer subtasks.", |ui| {
                    reset_number(ui, &p, "Minimum subtasks", &mut set.min_subtasks, defaults.min_subtasks);
                    stepper(ui, &p, "Minimum subtasks", &mut set.min_subtasks, 2..=set.max_subtasks, 1);
                });
                row_rule(ui, &p);
                let subtitle = "Counts the original task and all subtasks. At the limit, work continues without further splits.";
                setting_row(ui, &p, "Limit tasks in a run", subtitle, |ui| {
                    reset_tasks(ui, &p, "Limit tasks in a run", set, &defaults);
                    let mut is_limited = set.max_tasks.is_some();
                    if toggle_switch(ui, &p, &mut is_limited, "Limit tasks in a run") {
                        set.max_tasks = if is_limited { defaults.max_tasks } else { None };
                    }
                    if let Some(limit) = &mut set.max_tasks {
                        stepper(ui, &p, "Tasks in a run", limit, TASKS, 5);
                    }
                });
            });

            section_gap(ui);
            section_heading(ui, &p, "Work", "The agent limit applies across runs. The worker count applies to each unsplit task.");
            card(ui, &p, |ui| {
                setting_row(ui, &p, "Agents at once", "Includes agents that split, review and combine work.", |ui| {
                    reset_number(ui, &p, "Agents at once", &mut set.concurrency, defaults.concurrency);
                    stepper(ui, &p, "Agents at once", &mut set.concurrency, AGENTS, 1);
                });
                row_rule(ui, &p);
                let subtitle = "Multiple workers are asked to answer independently without editing files.";
                setting_row(ui, &p, "Workers on a task", subtitle, |ui| {
                    reset_number(ui, &p, "Workers on a task", &mut set.workers, defaults.workers);
                    stepper(ui, &p, "Workers on a task", &mut set.workers, WORKERS, 1);
                });
                if set.workers > 1 {
                    row_rule(ui, &p);
                    setting_row(ui, &p, "Worker results", "An aggregator selects one answer or combines them.", |ui| {
                        let choices = [(Merge::Best, "Pick the best"), (Merge::Reconcile, "Merge all")];
                        let label = if defaults.merge == Merge::Best { choices[0].1 } else { choices[1].1 };
                        reset(ui, &p, "Worker results", &mut set.merge, defaults.merge, label);
                        if let Some(merge) = segmented_control(ui, &p, &choices, set.merge) {
                            set.merge = merge;
                        }
                    });
                }
                row_rule(ui, &p);
                setting_row(ui, &p, "Time limit", "Minutes per agent response.", |ui| {
                    reset_number(ui, &p, "Time limit", &mut set.timeout_minutes, defaults.timeout_minutes);
                    let mut minutes = set.timeout_minutes as usize;
                    stepper(ui, &p, "Time limit", &mut minutes, *TIMEOUT_MINUTES.start() as usize..=*TIMEOUT_MINUTES.end() as usize, 1);
                    set.timeout_minutes = minutes as u32;
                });
                row_rule(ui, &p);
                let subtitle = "Extra attempts after a retryable failure or unreadable response. Set to 0 to fail immediately.";
                setting_row(ui, &p, "Agent retries", subtitle, |ui| {
                    reset_number(ui, &p, "Agent retries", &mut set.agent_retries, defaults.agent_retries);
                    let mut retries = set.agent_retries as usize;
                    stepper(ui, &p, "Agent retries", &mut retries, 0..=20, 1);
                    set.agent_retries = retries as u32;
                });
                row_rule(ui, &p);
                let subtitle = "When off, chats are archived as agents finish.";
                setting_row(ui, &p, "Keep chats", subtitle, |ui| {
                    reset(ui, &p, "Keep chats", &mut set.keep_chats, defaults.keep_chats, if defaults.keep_chats { "On" } else { "Off" });
                    toggle_switch(ui, &p, &mut set.keep_chats, "Keep chats");
                });
            });

            section_gap(ui);
            section_heading(ui, &p, "Review", "Agents review subtasks. You decide whether the final result needs your approval.");
            card(ui, &p, |ui| {
                let subtitle = "Retries after you or a reviewer reject a result. At 0, the first rejection fails the task.";
                setting_row(ui, &p, "Review retries", subtitle, |ui| {
                    reset_number(ui, &p, "Review retries", &mut set.review_retries, defaults.review_retries);
                    let mut retries = set.review_retries as usize;
                    stepper(ui, &p, "Review retries", &mut retries, 0..=20, 1);
                    set.review_retries = retries as u32;
                });
                row_rule(ui, &p);
                let subtitle = "Pause for your approval before marking the run complete.";
                setting_row(ui, &p, "Approve results", subtitle, |ui| {
                    reset(ui, &p, "Approve results", &mut set.approve_root, defaults.approve_root, if defaults.approve_root { "On" } else { "Off" });
                    toggle_switch(ui, &p, &mut set.approve_root, "Approve results");
                });
            });
        });
        settings.clamp();
        (settings != *state.spydr.settings()).then(|| Action::Set(settings.into())).or(retry.then_some(Action::RetrySave))
    }
}

fn reset<T: Copy + PartialEq>(ui: &mut Ui, p: &Palette, name: &str, value: &mut T, default: T, label: impl std::fmt::Display) {
    let tip = format!("Reset {name} to default ({label})");
    let button = IconButton::new(Icon::RotateCcw, &tip).small();
    let response = ui.add_enabled_ui(*value != default, |ui| button.show(ui, p)).inner;
    if response.on_disabled_hover_ui(|ui| super::widgets::tooltip_text(ui, p, &tip, None)).clicked() {
        *value = default;
    }
}

fn reset_number<T: Copy + PartialEq + std::fmt::Display>(ui: &mut Ui, p: &Palette, name: &str, value: &mut T, default: T) {
    reset(ui, p, name, value, default, default);
}

fn reset_tasks(ui: &mut Ui, p: &Palette, name: &str, set: &mut Settings, defaults: &Settings) {
    let label = defaults.max_tasks.map_or_else(|| "No limit".to_owned(), |n| n.to_string());
    reset(ui, p, name, &mut set.max_tasks, defaults.max_tasks, label);
}

fn reset_limits(ui: &mut Ui, p: &Palette, set: &mut Settings, defaults: &Settings) {
    if set.max_subtasks == defaults.max_subtasks && set.min_subtasks == defaults.min_subtasks
        && set.max_depth == defaults.max_depth && set.max_tasks == defaults.max_tasks
        && set.concurrency == defaults.concurrency && set.workers == defaults.workers && set.merge == defaults.merge
        && set.timeout_minutes == defaults.timeout_minutes && set.agent_retries == defaults.agent_retries
        && set.keep_chats == defaults.keep_chats
    {
        return;
    }
    if !TextButton::new(ButtonKind::Ghost, "Reset splitting and work").icon(Icon::RotateCcw).show(ui, p).clicked() {
        return;
    }
    *set = Settings {
        model: std::mem::take(&mut set.model),
        role_models: std::mem::take(&mut set.role_models),
        review_retries: set.review_retries,
        approve_root: set.approve_root,
        ..Settings::default()
    };
}

/// Bound a fully split tree by both limits, even for an unbounded or very deep draft.
fn scale_warning(set: &Settings, depth: Option<u32>) -> Option<String> {
    let cap = set.max_tasks.unwrap_or(usize::MAX);
    let mut tasks = 1_usize;
    for _ in 0..depth.unwrap_or(u32::MAX) {
        tasks = tasks.saturating_mul(set.max_subtasks).saturating_add(1).min(cap);
        if tasks == cap {
            break;
        }
    }
    let fan_out = set.max_subtasks.min(tasks - 1);
    let leaves = tasks - (tasks - 1).div_ceil(set.max_subtasks);
    let retries = set.agent_retries.max(set.review_retries);
    if set.concurrency < 8 && set.workers < 4 && retries < 5 && fan_out < 8
        && tasks < 80 && leaves.saturating_mul(set.workers) < 80
    {
        return None;
    }
    let size = if tasks == usize::MAX {
        "No practical task limit".to_owned()
    } else {
        format!("Up to {}", plural(tasks, "task"))
    };
    Some(format!(
        "High workload. {size} with {} per unsplit task. Up to {} can run at once across runs. \
         Allow for {} and {}. Large runs can consume more credits and memory.",
        plural(set.workers, "worker"), plural(set.concurrency, "agent"),
        plural(set.agent_retries as usize, "agent retry"), plural(set.review_retries as usize, "review retry"),
    ))
}

fn show_scale_warning(ui: &mut Ui, p: &Palette, set: &Settings, depth: Option<u32>) {
    if let Some(message) = scale_warning(set, depth) {
        notice(ui, p, Icon::TriangleAlert, Tone::Warning, &message);
        ui.add_space(10.0);
    }
}

fn model_settings(ui: &mut Ui, p: &Palette, state: &AppState, set: &mut Settings) {
    section_heading(ui, p, "Models", "Enable an override to choose a custom model. Disable it to use the default again.");
    let label = |ui: &mut Ui, text: &str| {
        ui.label(muted(p, text));
        ui.add_space(4.0);
    };
    card(ui, p, |ui| {
        ui.label(heading_text(p, "Default model"));
        if !set.model.is_available(&state.providers) {
            ui.label(
                muted(p, "Unavailable. Choose an available provider and model.")
                    .color(p.status_text(p.status_warning, p.surface1)),
            );
        }
        ui.add_space(6.0);
        model_picker::show_fields(ui, p, &state.providers, "spydr_model", &mut set.model, "Default", &label);
        for role in Role::ALL {
            row_rule(ui, p);
            let choice = &mut set.role_models[role as usize];
            setting_row(ui, p, role.label(), role.purpose(), |ui| {
                let mut has_own = choice.is_some();
                if toggle_switch(ui, p, &mut has_own, &format!("Override default model for {}", role.label())) {
                    *choice = has_own.then(|| set.model.clone());
                }
                ui.label(muted(p, if has_own { "Custom" } else { "Default" }));
            });
            if let Some(choice) = choice {
                if !choice.is_available(&state.providers) {
                    ui.label(
                        muted(p, "Unavailable. Choose another model or turn off this override.")
                            .color(p.status_text(p.status_warning, p.surface1)),
                    );
                }
                ui.add_space(6.0);
                model_picker::show_fields(ui, p, &state.providers, role.label(), choice, role.label(), &label);
            }
        }
    });
}

/// Footer banner for pending user action with jump button.
struct Banner {
    tint: Color32,
    text: String,
    button: &'static str,
    goal: Goal,
}

enum Goal {
    Settings,
    Chat(String),
    Task(TaskId),
    Retry(TaskId),
}

/// Short task status summary.
struct Progress {
    icon: Icon,
    group: Group,
    tint: Color32,
    text: std::borrow::Cow<'static, str>,
}

/// What happened, for the activity.
fn tell(look: &Look, event: &Event) -> (Icon, Color32, String) {
    let text = &event.text;
    match event.what {
        What::Submitted => (Icon::Plus, look.p.foreground_muted, "New task".to_owned()),
        What::Split => (Icon::GitFork, look.role(Role::Decomposer), format!("Split. {text}")),
        What::Answered => (Icon::Zap, look.role(Role::Worker), "Finished, up for review".to_owned()),
        What::Accepted => (Icon::CircleCheck, look.done, "Accepted".to_owned()),
        What::Rejected => (Icon::RotateCcw, look.asks, format!("Sent back. {text}")),
        What::Again => (Icon::RotateCcw, look.asks, format!("New attempt. {text}")),
        What::Offered => (Icon::Star, look.asks, "Needs your approval".to_owned()),
        What::Closed => (Icon::CircleCheck, look.done, "Done".to_owned()),
        What::Failed => (Icon::CircleX, look.failed, format!("Failed · {text}")),
        What::Retried => (Icon::RotateCcw, look.p.foreground_muted, "Tried again".to_owned()),
    }
}

fn clock(secs: i64) -> String {
    let at = jiff::Timestamp::from_second(secs).unwrap_or_default();
    at.to_zoned_datetime(jiff::tz::TimeZone::system()).strftime("%H:%M").to_string()
}

fn heading_text(p: &Palette, text: &str) -> egui::RichText {
    egui::RichText::new(text).font(ui_font(Weight::SemiBold, 13.0)).color(p.foreground)
}

fn show_parent_link(ui: &mut Ui, p: &Palette, parent_title: &str) -> bool {
    let label = format!("Part of {parent_title}");
    let font = ui_font(Weight::Regular, 12.0);
    let max_width = ui.available_width().max(1.0);
    let full_w = cached_no_wrap_galley(ui.painter(), &label, font.clone(), p.foreground_muted).size().x;
    let width = full_w.min(max_width);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, ui_row(20.0)), Sense::hover());
    let resp = ui.interact(rect, ui.scope_id().with("parent_link"), Sense::click());
    crate::render_cache::record_widget(&resp);
    let is_hot = resp.hovered() || resp.has_focus();
    let ink = if is_hot { p.foreground } else { p.foreground_muted };
    paint_truncated_text(ui.painter(), rect.left(), rect.center().y, rect.width(), &label, font, ink);
    super::widgets::paint_focus_ring(ui, p, rect, &resp);
    resp.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, label.clone()));
    let resp = if full_w > max_width + 1.0 {
        text_tooltip(resp, p, &label, ui_font(Weight::Regular, 12.0))
    } else {
        resp
    };
    resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
}

/// A small label in the colour of a status.
fn pill(ui: &mut Ui, look: &Look, tint: Color32, text: &str) {
    let ink = look.text(tint);
    let galley = cached_no_wrap_galley(ui.painter(), text, ui_font(Weight::Medium, 11.0), ink);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(galley.size().x + 14.0, ui_row(20.0)), Sense::hover());
    ui.painter().rect_filled(rect, 6.0, tint.gamma_multiply(PILL));
    ui.painter().galley(rect.center() - galley.size() * 0.5, galley, ink);
}

const fn levels_of(depth: Depth) -> Option<u32> {
    match depth {
        Depth::Levels(levels) => Some(levels),
        Depth::Unlimited => None,
    }
}

fn depth_label(levels: Option<u32>) -> String {
    match levels {
        None => "No limit".to_owned(),
        Some(0) => "Not split".to_owned(),
        Some(levels) => plural(levels as usize, "level"),
    }
}

/// A menu of depths. `Some(None)` is the choice to follow the settings,
/// which `default` names.
fn depth_select(
    ui: &mut Ui,
    p: &Palette,
    id: &str,
    width: f32,
    text: &str,
    default: Option<&str>,
    current: Option<Option<u32>>,
) -> Option<Option<Option<u32>>> {
    let style = SelectStyle { width: Some(width), ..Default::default() };
    let mut picked = None;
    select(ui, p, id, text, style, |ui| {
        if let Some(label) = default
            && menu_row(ui, p, MenuRow { label, selected: current.is_none(), ..Default::default() }).clicked()
        {
            picked = Some(None);
        }
        for levels in (0..=6).map(Some).chain([None]) {
            let label = depth_label(levels);
            let row = MenuRow { label: &label, selected: current == Some(levels), ..Default::default() };
            if menu_row(ui, p, row).clicked() {
                picked = Some(Some(levels));
            }
        }
    });
    picked
}

fn auto_mix(providers: &[&ProviderSnapshotEntry]) -> Option<(ModelChoice, [Option<ModelChoice>; 5])> {
    let worker = model_picker::alternate_provider(providers, "claude", "codex")
        .or_else(|| model_picker::alternate_provider(providers, "", "claude"))?;
    let planner = model_picker::alternate_provider(providers, worker, "claude").unwrap_or(worker);
    let reviewer = providers
        .iter()
        .filter(|entry| available(entry) && entry.provider != worker && entry.provider != planner)
        .map(|entry| entry.provider.as_str())
        .min_by_key(|id| *id != "gemini")
        .unwrap_or(planner);
    let choice = |id: &str| ModelChoice {
        provider: id.into(),
        model: None,
        thinking_option_id: None,
    };
    let roles = Role::ALL.map(|role| {
        let id = match role {
            Role::Worker => worker,
            Role::Decomposer | Role::Synthesizer => planner,
            Role::Reviewer | Role::Aggregator => reviewer,
        };
        (id != worker).then(|| choice(id))
    });
    Some((choice(worker), roles))
}

/// A preset with a rule above it unless it is the first. Returns whether it was picked.
/// `tip` tells more about the preset while the pointer is on its button.
fn preset_row(ui: &mut Ui, p: &Palette, is_first: &mut bool, (title, detail): (&str, &str), (button, tip): (&str, &str)) -> bool {
    if !std::mem::take(is_first) {
        row_rule(ui, p);
    }
    let mut is_picked = false;
    setting_row(ui, p, title, detail, |ui| {
        let resp = TextButton::new(ButtonKind::Secondary, button).show(ui, p);
        is_picked = resp.clicked();
        text_tooltip(resp, p, tip, ui_font(Weight::Regular, 12.0));
    });
    is_picked
}

fn ranked_presets(
    ui: &mut Ui,
    p: &Palette,
    providers: &[ProviderSnapshotEntry],
    eligible: &[&ProviderSnapshotEntry],
    now: i64,
    is_first: &mut bool,
    set: &mut Settings,
) -> bool {
    let store = benchmarks::current();
    let pools = model_picker::ranked_pools(&store, eligible);
    if pools.is_empty() {
        return false;
    }
    for (title, button, value) in [("Highest quality", "Apply quality", false), ("Best value", "Apply value", true)] {
        let (worker, other) = match pools.pick(value) {
            Ok(picks) => picks,
            Err(issue) => {
                if !std::mem::take(is_first) {
                    row_rule(ui, p);
                }
                ui.label(muted(p, issue));
                continue;
            }
        };
        let Some(default) = other.or(worker) else { continue };
        let describe = |m: benchmarks::Candidate<'_>, unit: &str| model_picker::describe_candidate(providers, m, unit);
        let (summary, origin) = match (worker, other) {
            (Some(w), Some(o)) => (
                format!("Worker: {}\nOther roles: {}", describe(w, "%"), describe(o, " Elo")),
                format!("Worker: {}\nOther roles: {}", w.origin(now), o.origin(now)),
            ),
            (Some(w), None) => (format!("All roles: {}, by terminal work only", describe(w, "%")), w.origin(now)),
            _ => (format!("All roles: {}, by GDPval only", describe(default, " Elo")), default.origin(now)),
        };
        if preset_row(ui, p, is_first, (title, &summary), (button, &origin)) {
            let choice = |m: benchmarks::Candidate<'_>| ModelChoice {
                provider: m.provider.into(),
                model: Some(m.id.into()),
                thinking_option_id: None,
            };
            set.model = choice(default);
            set.role_models = Default::default();
            set.role_models[Role::Worker as usize] = worker.map(choice).filter(|m| *m != set.model);
        }
    }
    true
}

fn model_presets(ui: &mut Ui, p: &Palette, state: &AppState, set: &mut Settings) {
    let providers = &state.providers;
    let eligible_set = model_picker::eligible_providers(providers, &state.subscriptions);
    let eligible = eligible_set.providers.as_slice();
    let mut has_scores = false;
    card(ui, p, |ui| {
        let mut is_first = true;
        if eligible.is_empty() {
            is_first = false;
            ui.label(muted(p, "No providers available for presets. Check your accounts and quota."));
        } else {
            has_scores = ranked_presets(ui, p, providers, eligible, state.frame_now_secs, &mut is_first, set);
            provider_presets(ui, p, providers, eligible, &mut is_first, set);
        }
        let single = ("Single model", "Use your default for every role.");
        if set.role_models.iter().any(Option::is_some) && preset_row(ui, p, &mut is_first, single, ("Clear overrides", "")) {
            set.role_models = Default::default();
        }
    });
    if eligible.is_empty() {
        return;
    }
    ui.add_space(12.0);
    let quota = if eligible_set.confirmed_quota {
        "Presets use providers with reported quota remaining."
    } else {
        "The quota is unknown. Presets use available providers and exclude known limits."
    };
    ui.label(muted(p, quota));
    ui.add_space(4.0);
    if has_scores {
        model_picker::show_benchmark_note(ui, p);
    } else {
        ui.label(muted(p, "No selectable model has a benchmark score."));
    }
}

fn provider_presets(
    ui: &mut Ui,
    p: &Palette,
    providers: &[ProviderSnapshotEntry],
    eligible: &[&ProviderSnapshotEntry],
    is_first: &mut bool,
    set: &mut Settings,
) {
    let Some((worker, roles)) = auto_mix(eligible) else { return };
    let name = |choice: &ModelChoice| provider_name(providers, &choice.provider);
    let assigned = |role: Role| name(roles[role as usize].as_ref().unwrap_or(&worker));
    let summary = if roles[Role::Decomposer as usize].is_some() {
        format!(
            "{} works. {} plans and synthesizes. {} reviews and aggregates.",
            name(&worker),
            assigned(Role::Decomposer),
            assigned(Role::Reviewer)
        )
    } else {
        format!("Only {} is available. Use its default model for all roles.", name(&worker))
    };
    if preset_row(ui, p, is_first, ("Auto mix", &summary), ("Apply mix", "")) {
        set.model = worker;
        set.role_models = roles;
    }
    if eligible.iter().any(|entry| entry.provider == set.model.provider)
        && set.model.is_available(providers)
        && let Some(other) = model_picker::alternate_provider(eligible, &set.model.provider, "claude")
    {
        let summary = format!("{} reviews. All other roles use your default.", provider_name(providers, other));
        if preset_row(ui, p, is_first, ("Independent review", &summary), ("Apply review", "")) {
            set.role_models = Default::default();
            set.role_models[Role::Reviewer as usize] = Some(ModelChoice {
                provider: other.into(),
                model: None,
                thinking_option_id: None,
            });
        }
    }
}

fn limit_label(ui: &mut Ui, p: &Palette, name: &str, help: &str) {
    let label = ui.label(egui::RichText::new(name).font(ui_font(Weight::Medium, 13.0)).color(p.foreground));
    text_tooltip(label, p, help, ui_font(Weight::Regular, 12.0));
    ui.add_space(6.0);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ask::Ask;
    use crate::client::{DaemonClientHandle, UiCommand};
    use egui::{Event, PointerButton, Shape, pos2, vec2};
    use std::collections::HashMap;

    type Texts = Vec<(String, Rect)>;

    struct App {
        ctx: egui::Context,
        state: AppState,
        time: f64,
        /// Seconds from one frame to the next.
        step: f64,
        size: Vec2,
        /// What a renderer has to load before it can draw a frame.
        textures: egui::TexturesDelta,
    }

    impl Drop for App {
        /// Textures that nothing draws with have to be given up by name.
        fn drop(&mut self) {
            self.textures.clear();
        }
    }

    impl App {
        fn new(size: Vec2) -> Self {
            let (ctx, mut state) = super::super::tests::test_ctx_and_state();
            state.connection = ConnectionState::Connected(Default::default());
            state.providers.push(ProviderSnapshotEntry { provider: "codex".into(), ..Default::default() });
            let workspace = WorkspaceDescriptor {
                id: "ws".into(),
                workspace_directory: Some("/repo".into()),
                ..Default::default()
            };
            state.workspaces.insert("ws".into(), workspace);
            state.sorted_workspace_ids.push("ws".into());
            state.active_view = ActiveView::Spydr;
            // Beside the sidebar there is no room in a narrow window.
            state.show_left_sidebar = size.x > 600.0;
            let mut app = Self { ctx, state, time: 0.0, step: 0.1, size, textures: Default::default() };
            app.frame(Vec::new());
            app
        }

        /// A run with four subtasks, the last of them split in two.
        fn with_run(size: Vec2) -> (Self, TaskId) {
            let mut app = Self::new(size);
            let place = Place { workspace: "ws".into(), cwd: "/repo".into() };
            let draft = Draft { title: "Write the manual".into(), ..Default::default() };
            let root = app.state.spydr.submit(&draft, place);
            let below = app.state.spydr.grow(root, &["Install", "Configure", "Upgrade", "Reference"]);
            app.state.spydr.grow(below[3], &["Commands", "Files"]);
            (app, root)
        }

        /// An agent of this name with its chat, in this status.
        fn agent(&mut self, id: &str, status: &str) -> &mut crate::state::AgentEntry {
            let snapshot = crate::protocol::AgentSnapshot {
                id: id.into(), workspace_id: Some("ws".into()), status: status.into(), ..Default::default()
            };
            let entry = crate::state::AgentEntry::from_snapshot(snapshot, None);
            self.state.agents.insert(id.into(), entry);
            self.state.agents.get_mut(id).unwrap()
        }

        /// A run with a task in every state, and its tasks by title.
        fn with_busy_run(size: Vec2) -> (Self, HashMap<&'static str, TaskId>) {
            let mut app = Self::new(size);
            let place = Place { workspace: "ws".into(), cwd: "/repo".into() };
            let draft = Draft { title: "Ship offline mode".into(), ..Draft::default() };
            let root = app.state.spydr.submit(&draft, place);
            let mut ids = HashMap::from([("Ship offline mode", root)]);
            let rows: [(&str, &[&'static str]); 4] = [
                ("Ship offline mode", &["Map the sync protocol", "Local write queue", "Resolve conflicts", "Settings and status UI"]),
                ("Local write queue", &["Journal format", "Replay after restart", "Back-pressure", "Queue metrics"]),
                ("Resolve conflicts", &["Three-way merge", "Conflict dialog", "Property tests"]),
                ("Settings and status UI", &["Offline banner", "Storage limits", "Release notes"]),
            ];
            for (parent, titles) in rows {
                let children = app.state.spydr.grow(ids[parent], titles);
                ids.extend(titles.iter().copied().zip(children));
            }
            let now = jiff::Timestamp::now().as_second();
            for (title, role, agent) in [
                ("Replay after restart", Role::Worker, "replay"),
                ("Back-pressure", Role::Worker, "pressure"),
                ("Three-way merge", Role::Worker, "merge"),
                ("Conflict dialog", Role::Reviewer, "dialog"),
                ("Offline banner", Role::Decomposer, "banner"),
            ] {
                app.state.spydr.staff(ids[title], role, 0, agent, Some(now - 95));
                let entry = app.agent(agent, "running");
                entry.updated_secs = Some(now);
                entry.snapshot.last_usage = Some(crate::protocol::AgentUsage {
                    context_window_used_tokens: Some(120_000), context_window_max_tokens: Some(200_000), ..Default::default()
                });
            }
            let request = crate::protocol::AgentPermissionRequest { id: "ask".into(), ..Default::default() };
            app.state.agents.get_mut("pressure").unwrap().snapshot.pending_permissions = Some(vec![request]);
            app.state.spydr.staff(ids["Queue metrics"], Role::Worker, 0, "metrics", None);
            for title in ["Map the sync protocol", "Journal format"] {
                app.state.spydr.offer(ids[title], "done");
                app.state.spydr.approve(ids[title]);
            }
            app.state.spydr.offer(ids["Storage limits"], "done");
            app.state.spydr.fail_test_task(ids["Property tests"]);
            app.state.spydr.set_paused(ids["Release notes"], true);
            app.state.spydr.view.open_run_view(Some(root));
            (app, ids)
        }

        fn render(&mut self, events: Vec<Event>) -> egui::FullOutput {
            self.time += self.step;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
                time: Some(self.time),
                events,
                ..Default::default()
            };
            let state = &mut self.state;
            let mut out = self.ctx.run_ui(input, |ui| crate::ui::render_app(ui, state));
            self.textures.append(std::mem::take(&mut out.textures_delta));
            out
        }

        fn reset_button(&mut self, label: &str, enabled: bool) -> Pos2 {
            self.button_bounds(label, enabled).center()
        }

        fn button_bounds(&mut self, label: &str, enabled: bool) -> Rect {
            self.ctx.enable_accesskit();
            let mut out = self.render(Vec::new());
            let tree = out.platform_output.accesskit_update.take().unwrap();
            let (_, button) = tree.nodes.iter().find(|(_, node)| node.label() == Some(label))
                .unwrap_or_else(|| panic!("Missing {label}"));
            assert_eq!(button.role(), egui::accesskit::Role::Button);
            assert_eq!(!button.is_disabled(), enabled, "{label}");
            let rect = button.bounds().unwrap();
            assert!(rect.x0 >= 0.0 && rect.x1 <= f64::from(self.size.x), "{label} at {rect:?}");
            Rect::from_min_max(pos2(rect.x0 as f32, rect.y0 as f32), pos2(rect.x1 as f32, rect.y1 as f32))
        }

        fn reset(&mut self, label: &str) {
            let button = self.reset_button(label, true);
            self.click_at(button);
            self.reset_button(label, false);
        }

        fn frame(&mut self, events: Vec<Event>) -> Texts {
            let out = self.render(events);
            // Catches points that are not numbers.
            self.ctx.tessellate(out.shapes.clone(), out.pixels_per_point);
            let text = |shape: &egui::epaint::ClippedShape| match &shape.shape {
                Shape::Text(text) => {
                    let rect = Rect::from_min_size(text.pos, text.galley.size());
                    Some((text.galley.text().to_owned(), rect))
                }
                _ => None,
            };
            out.shapes.iter().filter_map(text).collect()
        }

        fn settle(&mut self) -> Texts {
            for _ in 0..40 {
                self.frame(Vec::new());
            }
            self.frame(Vec::new())
        }

        fn click(&mut self, text: &str) -> Texts {
            let rect = find(&self.settle(), text).unwrap_or_else(|| panic!("{text} is not on screen"));
            self.click_at(rect.center())
        }

        fn click_at(&mut self, pos: Pos2) -> Texts {
            self.click_with(pos, PointerButton::Primary)
        }

        fn click_with(&mut self, pos: Pos2, button: PointerButton) -> Texts {
            self.pointer_click(pos, button);
            self.settle()
        }

        fn pointer_click(&mut self, pos: Pos2, button: PointerButton) -> egui::FullOutput {
            let press = |pressed| Event::PointerButton { pos, button, pressed, modifiers: Modifiers::NONE };
            self.frame(vec![Event::PointerMoved(pos)]);
            self.frame(vec![press(true)]);
            self.render(vec![press(false)])
        }

        fn escape(&mut self) {
            self.press(Key::Escape);
        }

        fn press(&mut self, key: Key) {
            let event = Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            };
            self.frame(vec![event]);
            self.frame(Vec::new());
        }
    }

    fn find(texts: &Texts, text: &str) -> Option<Rect> {
        texts.iter().rev().find(|(shown, _)| shown == text).map(|(_, rect)| *rect)
    }

    /// Pictures of the hive to look at, in the folder `HEXU_UI_SHOTS`.
    #[test]
    #[ignore = "saves pictures"]
    fn save_pictures_of_the_hive() {
        use crate::theme::ThemeKind;
        let folder = std::env::var_os("HEXU_UI_SHOTS").expect("HEXU_UI_SHOTS names a folder");
        let only = std::env::var("HEXU_UI_SCENES").unwrap_or_default();
        let Some(render) = crate::ui::shader::offscreen::render_state() else { return };
        let scale = 1.5;
        for theme in [ThemeKind::PaseoDark, ThemeKind::Light, ThemeKind::VistaAero, ThemeKind::LiquidGlass] {
            for scene in ["hive", "hover", "tree", "text", "phone", "far", "near", "form", "large", "done"] {
                let name = format!("{scene}-{theme:?}");
                if !only.is_empty() && !only.split(',').any(|part| name.starts_with(part)) {
                    continue;
                }
                let size = if scene == "phone" { vec2(430.0, 820.0) } else { vec2(1280.0, 820.0) };
                let (mut app, ids) = if scene == "large" { (App::new(size), HashMap::new()) } else { App::with_busy_run(size) };
                let mut fonts = fastframe_fonts::FontSetup::default()
                    .primary(fastframe_fonts::Primary::Inter)
                    .system_fallbacks(false)
                    .definitions();
                crate::mono_font::add_to(&mut fonts, crate::mono_font::INCLUDED);
                fastframe_text::detect().apply_to(&mut fonts);
                app.ctx.set_fonts(fonts);
                app.ctx.set_pixels_per_point(scale);
                app.state.show_left_sidebar = false;
                (app.state.theme, app.state.config.theme) = (theme, theme);
                app.state.sync_theme(&app.ctx);
                let view = &mut app.state.spydr.view;
                set_view_mode(view, match scene { "tree" => "tree", "text" | "phone" => "text", _ => "hive" });
                set_activity_open(view, false);
                let at = Pos2::ZERO;
                match scene {
                    "far" => view.stage.camera = Some(web::Camera { target: at, zoom: 0.33 }),
                    "near" => view.stage.camera = Some(web::Camera { target: pos2(90.0, -60.0), zoom: 1.55 }),
                    "form" => {
                        view.open_new_screen();
                        view.set_draft(Draft { title: "Ship offline mode".into(), ..Draft::default() });
                    }
                    "large" => {
                        let url = app.state.daemon_url.clone();
                        app.state.spydr.populate_bench(&url);
                        set_view_mode(&mut app.state.spydr.view, "hive");
                        set_activity_open(&mut app.state.spydr.view, false);
                    }
                    "done" => {
                        for title in ["Replay after restart", "Conflict dialog", "Offline banner"] {
                            app.state.spydr.offer(ids[title], "done");
                        }
                    }
                    _ => {}
                }
                for i in 0..70 {
                    if scene == "done" && i == 58 {
                        for title in ["Replay after restart", "Conflict dialog", "Offline banner"] {
                            app.state.spydr.approve(ids[title]);
                        }
                    }
                    let events = if i == 50 && scene == "hover" { vec![Event::PointerMoved(pos2(500.0, 560.0))] } else { Vec::new() };
                    app.render(events);
                }
                let mut out = app.render(Vec::new());
                out.textures_delta = std::mem::take(&mut app.textures);
                let size = app.size * scale;
                let pixels = crate::ui::shader::offscreen::pixels(&app.ctx, &render, out, size, eframe::wgpu::Color::BLACK);
                let path = std::path::Path::new(&folder).join(format!("{name}.png"));
                image::save_buffer(path, &pixels, size.x as u32, size.y as u32, image::ColorType::Rgba8).unwrap();
            }
        }
    }

    #[test]
    fn spydr_replay_toolbar_scrubs_and_exits_in_web_tree_and_timeline() {
        let (mut app, root) = App::with_run(vec2(1280.0, 820.0));
        app.state.config.animate_interface = false;
        app.state.spydr.retime_test_run(root);
        let replay = app.button_bounds("Replay", true);
        let texts = app.click_at(replay.center());
        assert!(find(&texts, "Step").is_some());
        assert!(find(&texts, "Install").is_none());

        let texts = app.click("Step");
        assert!(find(&texts, "Install").is_some());
        let texts = app.click("Tree");
        assert!(find(&texts, "Install").is_some());
        assert!(find(&app.click("Replay"), "Install").is_none());
        let timeline = app.button_bounds("Timeline", true);
        let texts = app.click_at(timeline.center());
        assert!(find(&texts, "Execution timeline").is_some());
        assert!(find(&texts, "Install").is_none());

        let mut output = app.render(Vec::new());
        let tree = output.platform_output.accesskit_update.take().unwrap();
        let (_, slider) = tree.nodes.iter().find(|(_, node)| node.label() == Some("Replay position (seconds)")).unwrap();
        assert_eq!(slider.role(), egui::accesskit::Role::Slider);
        let rect = slider.bounds().unwrap();
        app.click_at(pos2((rect.x1 - 9.0) as f32, (rect.y0.midpoint(rect.y1)) as f32));
        app.press(Key::End);
        assert!(find(&app.settle(), "Install").is_some());
        app.press(Key::Home);
        assert!(find(&app.settle(), "Install").is_none());
        let texts = app.click("Live");
        assert!(find(&texts, "Install").is_some());
        assert!(find(&texts, "Step").is_none());
        assert!(app.state.spydr.view.replay.is_none());
    }

    #[test]
    fn spydr_task_menus_inspect_and_confirm_stop_in_web_and_tree() {
        for mode in ["hive", "tree"] {
            let (mut app, root) = App::with_run(vec2(1280.0, 820.0));
            let task = app.state.spydr.tasks()[&root].children[0];
            set_view_mode(&mut app.state.spydr.view, mode);
            let node = find(&app.settle(), "Install").unwrap().center();
            let menu = app.click_with(node, PointerButton::Secondary);
            for item in ["Inspect task", "Stop task", "Copy task title", "Copy task ID"] {
                assert!(find(&menu, item).is_some(), "{mode}: {item}");
            }
            for item in ["Open agent chat", "Approve", "Retry run", "Resume task"] {
                assert!(find(&menu, item).is_none(), "{mode}: {item}");
            }
            let copy = find(&menu, "Copy task ID").unwrap().center();
            let output = app.pointer_click(copy, PointerButton::Primary);
            assert!(output.platform_output.commands.iter().any(|command|
                matches!(command, egui::OutputCommand::CopyText(text) if *text == task.to_string())
            ));
            let menu = app.click_with(node, PointerButton::Secondary);
            app.click_at(find(&menu, "Inspect task").unwrap().center());
            assert_eq!(app.state.spydr.view.selected, Some(task));

            let header = app.button_bounds("Inspect Install", true);
            let title = app.settle().into_iter()
                .find(|(text, rect)| text == "Install" && header.contains(rect.center()))
                .expect("task details title").1.center();
            let menu = app.click_with(title, PointerButton::Secondary);
            app.click_at(find(&menu, "Stop task").unwrap().center());
            assert!(!app.state.spydr.tasks()[&task].paused);
            app.click("Keep");
            assert!(!app.state.spydr.tasks()[&task].paused);

            let menu = app.click_with(title, PointerButton::Secondary);
            app.click_at(find(&menu, "Stop task").unwrap().center());
            app.click("Stop");
            assert!(app.state.spydr.tasks()[&task].paused);
            let menu = app.click_with(title, PointerButton::Secondary);
            app.click_at(find(&menu, "Resume task").unwrap().center());
            assert!(!app.state.spydr.tasks()[&task].paused);
        }
    }

    #[test]
    fn spydr_task_menu_routes_approval_and_review_notes() {
        let (mut app, root) = App::with_run(vec2(1280.0, 820.0));
        let task = app.state.spydr.tasks()[&root].children[0];
        app.state.spydr.offer(task, "Installation instructions");
        let node = find(&app.settle(), "Install").unwrap().center();
        let menu = app.click_with(node, PointerButton::Secondary);
        assert!(find(&menu, "Approve").is_some());
        assert!(find(&menu, "Stop task").is_none());
        app.click_at(find(&menu, "Request changes").unwrap().center());
        assert_eq!(app.state.spydr.view.selected, Some(task));
        app.state.spydr.view.notes = "Include prerequisites.".into();
        app.click("Send back");
        assert_eq!(app.state.spydr.tasks()[&task].verdict.as_ref().unwrap().notes, "Include prerequisites.");

        app.state.spydr.offer(task, "Updated instructions");
        let title = app.reset_button("Inspect Install", true);
        let menu = app.click_with(title, PointerButton::Secondary);
        app.click_at(find(&menu, "Approve").unwrap().center());
        assert_eq!(app.state.spydr.tasks()[&task].status, Status::Closed);
    }

    #[test]
    fn spydr_task_menu_retries_a_failed_run() {
        let (mut app, root) = App::with_run(vec2(1280.0, 820.0));
        let task = app.state.spydr.tasks()[&root].children[0];
        app.state.spydr.fail_test_task(task);
        let node = find(&app.settle(), "Install").unwrap().center();
        let menu = app.click_with(node, PointerButton::Secondary);
        assert!(find(&menu, "Stop task").is_none());
        app.click_at(find(&menu, "Retry run").unwrap().center());
        assert_ne!(app.state.spydr.tasks()[&task].status, Status::Failed);
    }

    #[test]
    fn spydr_timeline_attempt_menu_opens_its_exact_agent() {
        let (mut app, root) = App::with_run(vec2(1280.0, 820.0));
        let task = app.state.spydr.tasks()[&root].children[0];
        let start = app.state.spydr.tasks()[&task].created.unwrap();
        for (agent_id, offset, length) in [("first-attempt", 0, 5), ("second-attempt", 10, 6)] {
            let snapshot = crate::protocol::AgentSnapshot {
                id: agent_id.into(), workspace_id: Some("ws".into()), ..Default::default()
            };
            app.state.agents.insert(agent_id.into(), crate::state::AgentEntry::from_snapshot(snapshot, None));
            app.state.spydr.add_test_attempt(task, crate::spydr::Attempt {
                role: Role::Worker, seat: 0, began: start + offset, ended: start + offset + length,
                outcome: crate::spydr::Outcome::Completed, agent_id: Some(agent_id.into()),
            });
        }
        app.state.spydr.view.open_timeline(root);
        app.settle();
        let timing = super::super::execution_timeline::duration(5_000);
        let y = app.reset_button(&format!("Install, Worker 1, Completed, {timing}"), true).y;
        let palette = app.state.palette;
        let fill = role_style::Style::new(Role::Worker, &palette).ink;
        let output = app.render(Vec::new());
        let bar = output.shapes.iter().find_map(|shape| {
            let bounds = match &shape.shape {
                Shape::Rect(bar) if bar.fill == fill => bar.rect,
                Shape::Path(path) if path.fill == fill => path.visual_bounding_rect(),
                _ => return None,
            };
            ((bounds.center().y - y).abs() < 2.0).then_some(bounds.center())
        }).expect("first recorded attempt bar");
        let menu = app.click_with(bar, PointerButton::Secondary);
        assert!(find(&menu, "Inspect task").is_some());
        app.click_at(find(&menu, "Open agent chat").unwrap().center());
        assert_eq!(app.state.selected_agent_id.as_deref(), Some("first-attempt"));
    }

    #[test]
    fn spydr_timeline_toolbar_toggles_and_bar_opens_task_details() {
        for size in [vec2(540.0, 720.0), vec2(1280.0, 820.0)] {
            let (mut app, root) = App::with_run(size);
            let child = app.state.spydr.tasks()[&root].children[0];
            app.state.spydr.offer(child, "Installation instructions");
            app.state.spydr.approve(child);

            let toggle = app.reset_button("Timeline", true);
            let texts = app.click_at(toggle);
            assert!(app.state.spydr.view.timeline && find(&texts, "Execution timeline").is_some());
            let texts = app.click_at(toggle);
            assert!(!app.state.spydr.view.timeline && find(&texts, "Execution timeline").is_none());

            app.click_at(toggle);
            let task = &app.state.spydr.tasks()[&child];
            let elapsed = (task.ended.unwrap() - task.created.unwrap()).max(0);
            let timing = super::super::execution_timeline::duration(elapsed * 1000);
            let role = role_style::task_role(task, None);
            let bar_y = app.reset_button(&format!("Install, {}, Completed, {timing}", role.label()), true).y;
            let fill = role_style::Style::new(role, &app.state.palette).ink;
            let output = app.render(Vec::new());
            let bar = output.shapes.iter().find_map(|shape| {
                let bounds = match &shape.shape {
                    Shape::Path(path) if path.fill == fill => path.visual_bounding_rect(),
                    Shape::Rect(rect) if rect.fill == fill => rect.rect,
                    _ => return None,
                };
                ((bounds.center().y - bar_y).abs() < 2.0).then_some(bounds.center())
            }).expect("a completed span on the task row");
            app.click_at(bar);
            assert_eq!(app.state.spydr.view.selected, Some(child));
            assert!(!app.state.spydr.view.timeline);
        }
    }

    #[test]
    fn spydr_workspace_tab_appears_in_both_tab_placements() {
        for tabs_on_left in [false, true] {
            let mut app = App::new(vec2(1280.0, 820.0));
            app.state.show_left_sidebar = false;
            app.state.config.tabs_on_left = tabs_on_left;
            app.state.select_workspace("ws".into());
            app.state.open_view(ActiveView::Spydr);
            app.state.open_view(ActiveView::Conversation);

            let tab = find(&app.settle(), TAB_TITLE).expect("Spydr tab");
            let bar_bottom = super::super::titlebar::top_offset(&app.state) + super::super::sidebar::BAR_HEIGHT;
            assert_eq!(tab.center().y > bar_bottom, tabs_on_left);
            app.click_at(tab.center());
            assert_eq!(app.state.active_view, ActiveView::Spydr);
            app.state.select_workspace("other".into());
            assert!(find(&app.settle(), TAB_TITLE).is_none());
        }
    }

    #[test]
    fn spydr_workspace_tab_switches_with_chat_and_arena() {
        let (mut app, root) = App::with_run(vec2(1280.0, 820.0));
        let state = &mut app.state;
        state.agents.get_mut("agent-0").unwrap().snapshot.workspace_id = Some("ws".into());
        state.select_workspace("ws".into());
        state.open_view(ActiveView::Spydr);
        state.spydr.view.open_run(Some(root));
        state.open_view(ActiveView::Arena);
        assert!(state.arena.is_pinned_to("ws"));
        state.select_agent("agent-0".into());
        assert_eq!(state.active_view, ActiveView::Conversation);
        app.state.show_left_sidebar = false;
        app.click(TAB_TITLE);
        assert_eq!(app.state.active_view, ActiveView::Spydr);
        assert_eq!(app.state.spydr.view.run_id(), Some(root));
        app.click("Agent Arena");
        assert_eq!(app.state.active_view, ActiveView::Arena);
        assert!(app.state.has_spydr_tab());
        assert!(app.state.open_tabs.iter().any(|id| id == "agent-0"));
    }

    #[test]
    fn spydr_workspace_tab_closes_and_reopens_without_closing_other_tabs() {
        let (mut app, root) = App::with_run(vec2(1280.0, 820.0));
        let state = &mut app.state;
        state.select_workspace("ws".into());
        state.open_view(ActiveView::Arena);
        state.open_view(ActiveView::Spydr);
        state.spydr.view.open_run(Some(root));
        state.show_left_sidebar = false;
        app.settle();
        let close = app.reset_button("Close Hive", true);
        app.click_at(close);

        let state = &mut app.state;
        assert_eq!(state.active_view, ActiveView::Conversation);
        assert!(!state.has_spydr_tab());
        assert!(state.arena.is_pinned_to("ws"));
        state.open_view(ActiveView::Spydr);
        assert!(state.has_spydr_tab());
        assert_eq!(state.spydr.view.run_id(), Some(root));
    }

    #[test]
    fn opening_spydr_requires_an_explicit_workspace() {
        let mut app = App::new(vec2(1280.0, 820.0));
        let state = &mut app.state;
        state.workspaces.insert("other".into(), WorkspaceDescriptor {
            id: "other".into(),
            workspace_directory: Some("/other".into()),
            branch: Some("wip/unrelated".into()),
            ..Default::default()
        });
        state.sorted_workspace_ids.push("other".into());
        state.spydr.view.draft = Some(Draft {
            title: "Keep this".into(),
            workspace: Some("other".into()),
            ..Default::default()
        });
        state.selected_workspace_id = Some("other".into());
        state.open_view(ActiveView::Spydr);
        assert!(find(&app.settle(), "Choose a workspace").is_some());
        assert_eq!(app.state.spydr.view.draft().unwrap().workspace, None);
        app.click("Start");
        assert!(app.state.spydr.tasks().is_empty());
        app.state.spydr.view.pending_workspace = Some("ws".into());
        app.settle();
        let draft = app.state.spydr.view.draft().unwrap();
        assert_eq!(draft.workspace.as_deref(), Some("ws"));
        assert_eq!(draft.title, "Keep this");
        app.state.spydr.view.open_new_screen();
        app.settle();
        assert_eq!(app.state.spydr.view.draft().unwrap().workspace, None);
    }

    #[test]
    fn git_runs_wait_for_their_own_worktree_and_never_fall_back() {
        let mut app = App::new(vec2(1280.0, 1200.0));
        let (cmd_tx, mut commands) = tokio::sync::mpsc::unbounded_channel();
        let (_events, event_rx) = crossbeam_channel::unbounded();
        app.state.client = Some(DaemonClientHandle { cmd_tx, event_rx });
        let ws = app.state.workspaces.get_mut("ws").unwrap();
        ws.project_kind = Some("git".into());
        ws.project_root_path = Some("/project".into());
        ws.branch = Some("wip/other".into());
        app.state.spydr.view.pending_workspace = Some("ws".into());
        let title = "Write a guide for administrators and maintainers";
        app.state.spydr.view.draft.as_mut().unwrap().title = title.into();
        let mut start = |app: &mut App| {
            assert!(find(&app.click("Start"), "Creating worktree").is_some());
            assert!(app.state.spydr.tasks().is_empty());
            std::iter::from_fn(|| commands.try_recv().ok()).find_map(|cmd| match cmd {
                UiCommand::Ask(ask @ Ask::SpydrWorktree { .. }) => Some(ask),
                _ => None,
            }).unwrap()
        };
        let first = start(&mut app);
        let message: serde_json::Value = serde_json::from_str(&first.message("test")).unwrap();
        let source = &message["message"]["source"];
        assert_eq!(source["action"], "branch-off");
        assert_eq!(source["cwd"], "/project");
        assert!(source.get("refName").is_none());
        let branch = source["branchName"].as_str().unwrap();
        assert!(branch.starts_with("hive/write-a-guide-") && branch.len() <= 50 && !branch.contains("--"));
        app.state.take_answer(first.clone(), Err("permission denied".into()));
        assert!(app.settle().iter().any(|(text, _)| text.contains("permission denied")));
        assert_eq!(app.state.spydr.view.draft().unwrap().title, title);
        let second = start(&mut app);
        assert_ne!(app.state.spydr.view.creating.as_deref(), Some(branch));
        let response = |dir| serde_json::json!({"workspace": {
            "id": "fresh", "workspaceKind": "worktree", "workspaceDirectory": dir,
        }});
        app.state.take_answer(second, Ok(response("/repo")));
        assert!(app.state.spydr.tasks().is_empty());
        let third = start(&mut app);
        app.state.take_answer(first, Ok(response("/stale")));
        assert!(app.state.spydr.tasks().is_empty());
        let mut wrong = response("/different");
        wrong["workspace"]["gitRuntime"] = serde_json::json!({"currentBranch": "wip/unrelated"});
        app.state.take_answer(third, Ok(wrong));
        assert!(app.state.spydr.tasks().is_empty());
        let last = start(&mut app);
        let mut fresh = response("/fresh");
        fresh["workspace"]["gitRuntime"] = serde_json::json!({"currentBranch": app.state.spydr.view.creating});
        app.state.take_answer(last, Ok(fresh));
        assert_eq!(app.state.spydr.tasks().len(), 1);
        let task = app.state.spydr.tasks().values().next().unwrap();
        assert_eq!(task.place().unwrap(), &Place { workspace: "fresh".into(), cwd: "/fresh".into() });
        assert!(app.state.spydr.view.draft().unwrap().workspace.is_none());
    }

    #[test]
    fn a_closed_worktree_channel_leaves_the_draft_ready_for_retry() {
        let mut app = App::new(vec2(1280.0, 1100.0));
        app.state.workspaces.get_mut("ws").unwrap().project_kind = Some("git".into());
        app.state.spydr.view.pending_workspace = Some("ws".into());
        app.state.spydr.view.draft.as_mut().unwrap().title = "Keep me".into();
        app.click("Start");
        let view = &app.state.spydr.view;
        assert!(view.creating.is_none() && view.worktree_error.is_some());
        assert_eq!(view.draft().unwrap().title, "Keep me");
        assert!(app.state.spydr.tasks().is_empty());
    }

    #[test]
    fn git_workspaces_allow_explicit_in_place_runs() {
        let mut app = App::new(vec2(1280.0, 1100.0));
        app.state.workspaces.get_mut("ws").unwrap().project_kind = Some("git".into());
        app.state.spydr.view.pending_workspace = Some("ws".into());
        app.state.spydr.view.draft.as_mut().unwrap().title = "Read the manual".into();
        app.click("Create a new worktree for this run");
        app.click("Start");
        let task = app.state.spydr.tasks().values().next().unwrap();
        assert_eq!(task.place().unwrap().cwd, "/repo");
    }

    fn changed_limits(app: &mut App) -> Settings {
        let unchanged = Settings {
            model: app.state.spydr.settings().model.clone(),
            role_models: std::array::from_fn(|_| Some(ModelChoice::default())),
            approve_root: false,
            review_retries: 7,
            ..Settings::default()
        };
        app.state.spydr.set_settings(Settings {
            max_subtasks: 9, min_subtasks: 8, max_depth: None, max_tasks: None,
            concurrency: 5, workers: 2, merge: Merge::Reconcile, timeout_minutes: 30,
            agent_retries: 3, keep_chats: true, ..unchanged.clone()
        });
        unchanged
    }

    #[test]
    fn limits_reset_individually_and_together_without_changing_review_or_models() {
        let mut app = App::new(vec2(1280.0, 2400.0));
        app.state.spydr.view.screen = Screen::Settings;
        let expected = changed_limits(&mut app);
        app.settle();
        app.reset("Reset Maximum subtasks to default (4)");
        let set = app.state.spydr.settings();
        assert_eq!(set.min_subtasks, set.max_subtasks);
        assert_eq!(set.max_subtasks, Settings::default().max_subtasks);
        for label in [
            "Minimum subtasks to default (2)", "Depth to default (3 levels)",
            "Limit tasks in a run to default (40)", "Agents at once to default (4)",
            "Worker results to default (Pick the best)", "Workers on a task to default (1)",
            "Time limit to default (60)", "Agent retries to default (2)", "Keep chats to default (Off)",
        ] {
            app.reset(&format!("Reset {label}"));
        }
        assert_eq!(app.state.spydr.settings(), &expected);
        assert!(find(&app.settle(), "Reset splitting and work").is_none());
        changed_limits(&mut app);
        app.click("Reset splitting and work");
        assert_eq!(app.state.spydr.settings(), &expected);
        app.reset("Reset Review retries to default (2)");
        app.reset("Reset Approve results to default (On)");
        let settings = app.state.spydr.settings();
        assert_eq!((settings.review_retries, settings.approve_root), (2, true));
    }

    #[test]
    fn run_options_reset_at_both_widths_without_losing_the_task() {
        for width in [420.0, 1280.0] {
            let mut app = App::new(vec2(width, 1800.0));
            let expected = changed_limits(&mut app);
            let draft = Draft { title: "Keep this".into(), workspace: Some("ws".into()), ..Draft::default() };
            let changed = Draft { depth: Some(Depth::Levels(1)), force_split: true, ..draft.clone() };
            app.state.spydr.view.set_draft(changed.clone());
            app.click("Run options");
            app.reset("Reset Split depth for this run to default (No limit)");
            app.reset("Reset Request a split even for a small task to default (Off)");
            app.reset("Reset Agents at once to default (4)");
            app.reset("Reset Workers on a task to default (1)");
            app.reset("Reset Tasks at most to default (40)");
            assert_eq!(app.state.spydr.view.draft(), Some(&draft));
            assert_eq!(app.state.spydr.settings().max_tasks, expected.max_tasks);
            app.click("Run options");
            app.state.spydr.view.set_draft(changed);
            let shared = app.state.spydr.settings().clone();
            app.click("Reset this run");
            assert_eq!(app.state.spydr.settings(), &shared);
            assert_eq!(app.state.spydr.view.draft(), Some(&draft));
            assert!(find(&app.settle(), "Reset this run").is_none());
        }
    }

    #[test]
    fn scale_warning_respects_depth_caps_and_retry_limits() {
        let mut set = Settings::default();
        assert!(scale_warning(&set, set.max_depth).is_none());
        set.max_tasks = None;
        assert!(scale_warning(&set, None).unwrap().contains("No practical task limit"));
        assert!(scale_warning(&set, Some(0)).is_none());
        set.max_tasks = Some(40);
        set.workers = 3;
        assert!(scale_warning(&set, Some(3)).unwrap().contains("40 tasks"));
        assert!(scale_warning(&set, Some(1)).is_none());
        set.workers = 4;
        assert!(scale_warning(&set, Some(0)).unwrap().contains("4 workers"));
        set.workers = 1;
        set.max_subtasks = 8;
        assert!(scale_warning(&set, Some(1)).unwrap().contains("9 tasks"));
        set.max_tasks = Some(5);
        assert!(scale_warning(&set, Some(1)).is_none());
        set.agent_retries = 5;
        assert!(scale_warning(&set, Some(1)).is_some());
    }

    #[test]
    fn spydr_expanded_launch_form_fits_without_scrolling() {
        let mut app = App::new(vec2(1920.0, 1080.0));
        app.state.workspaces.get_mut("ws").unwrap().project_kind = Some("git".into());
        let mut settings = app.state.spydr.settings().clone();
        settings.concurrency = 8;
        settings.workers = 4;
        app.state.spydr.set_settings(settings);
        app.state.spydr.view.set_draft(Draft {
            title: "Write the manual".into(),
            description: "Explain setup.\nWalk through a migration.\nInclude rollback steps.".into(),
            workspace: Some("ws".into()),
            ..Default::default()
        });
        let texts = app.click("Run options");
        for label in [
            "Split depth for this run",
            "Request a split even for a small task",
            "Agents at once",
            "Workers on a task",
            "Tasks at most",
            "Start",
        ] {
            assert!(find(&texts, label).is_some(), "{label}");
        }
        assert!(texts.iter().any(|(text, _)| text.starts_with("High workload.")));

        let footer = "Agents use your workspace permissions and plan credits. Keep the app open to launch new agents.";
        let rect = find(&texts, footer).unwrap_or_else(|| panic!("Missing launch form footer below Start at {:?}", find(&texts, "Start")));
        let settings = find(&texts, "Settings").unwrap();
        assert!(rect.bottom() - settings.top() <= 920.0, "{settings:?} to {rect:?}");
        assert!(rect.bottom() < app.size.y - 20.0);
        app.frame(vec![
            Event::PointerMoved(pos2(rect.center().x, settings.center().y)),
            Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(0.0, -500.0),
                source: egui::MouseWheelSource::Wheel,
                phase: egui::TouchPhase::Move,
                modifiers: Modifiers::NONE,
            },
        ]);
        assert_eq!(find(&app.settle(), footer), Some(rect));
    }

    #[test]
    fn high_concurrency_warns_on_launch_and_in_limits() {
        let mut app = App::new(vec2(420.0, 1150.0));
        let warns = |texts: &Texts| texts.iter().any(|(text, rect)| {
            text.starts_with("High workload.") && text.contains("8 agents") && rect.right() <= 420.0
        });
        let mut settings = app.state.spydr.settings().clone();
        settings.concurrency = 7;
        app.state.spydr.set_settings(settings.clone());
        assert!(!app.settle().iter().any(|(text, _)| text.starts_with("High workload.")));
        settings.concurrency = 8;
        app.state.spydr.set_settings(settings);
        let launch = app.settle();
        let provider = find(&launch, "Provider").unwrap();
        let model = find(&launch, "Model").unwrap();
        assert!(model.top() > provider.bottom() && model.right() <= app.size.x);
        assert!(warns(&launch));
        assert!(warns(&app.click("Settings")));
    }

    #[test]
    fn sidebar_badge_counts_runs_without_counting_subtasks() {
        let (mut app, root) = App::with_run(vec2(1280.0, 920.0));
        app.state.active_view = ActiveView::Conversation;
        if find(&app.settle(), "Agent Arena").is_none() {
            app.click("Tools");
        }
        let badge = |app: &mut App| {
            let texts = app.settle();
            let row = find(&texts, "Hive").expect("sidebar row");
            texts.into_iter().find_map(|(text, rect)| {
                (rect.left() > row.right() && rect.left() < app.state.left_sidebar_width
                    && (rect.center().y - row.center().y).abs() < 4.0)
                    .then(|| text.parse::<usize>().ok()).flatten()
            })
        };
        assert_eq!(badge(&mut app), Some(1));
        let place = Place { workspace: "ws".into(), cwd: "/repo".into() };
        let second = app.state.spydr.submit(&Draft::default(), place);
        assert_eq!(badge(&mut app), Some(2));
        app.state.spydr.set_paused(second, true);
        assert_eq!(badge(&mut app), Some(1));
        app.state.spydr.offer(root, "Ready");
        assert_eq!(badge(&mut app), Some(1));
        app.state.spydr.approve(root);
        assert_eq!(badge(&mut app), None);
        app.state.spydr.set_paused(second, false);
        assert_eq!(badge(&mut app), Some(1));
        app.state.spydr.delete(second);
        assert_eq!(badge(&mut app), None);
    }

    #[test]
    fn settings_return_to_the_draft_without_rounding_short_timeouts() {
        let (mut app, _) = App::with_run(vec2(1280.0, 920.0));
        app.state.spydr.set_settings(Settings { timeout_minutes: 1, ..Settings::default() });
        app.state.spydr.view.screen = Screen::New;
        app.state.spydr.view.draft = Some(Draft { title: "Keep me".into(), ..Draft::default() });
        assert!(find(&app.settle(), "Agents at once").is_none());
        app.click("Settings");
        app.click("Done");
        assert_eq!(app.state.spydr.settings().timeout_minutes, 1);
        assert_eq!(app.state.spydr.view.screen, Screen::New);
        app.click("Settings");
        app.escape();
        assert_eq!(app.state.spydr.view.screen, Screen::New);
        assert_eq!(app.state.spydr.view.draft.as_ref().unwrap().title, "Keep me");
    }

    #[test]
    fn launch_checks_only_reachable_roles_and_never_truncates_the_draft() {
        let mut app = App::new(vec2(420.0, 1040.0));
        let mut settings = app.state.spydr.settings().clone();
        settings.role_models[Role::Reviewer as usize] = Some(ModelChoice::default());
        app.state.spydr.set_settings(settings);
        app.state.spydr.view.draft = Some(Draft {
            title: "é".repeat(MAX_TITLE + 1), workspace: Some("ws".into()), ..Draft::default()
        });
        let texts = app.click("Start");
        assert!(find(&texts, "Shorten the task name to 200 characters.").is_some());
        assert!(app.state.spydr.tasks().is_empty());
        app.state.spydr.view.draft.as_mut().unwrap().title.pop();
        let texts = app.click("Start");
        assert!(find(&texts, "Change the Reviewer assignment in Settings → Models.").is_some());
        assert!(app.state.spydr.tasks().is_empty());
        app.state.spydr.view.draft.as_mut().unwrap().depth = Some(Depth::Levels(0));
        app.click("Start");
        assert_eq!(app.state.spydr.tasks().len(), 1);
    }

    #[test]
    fn the_sidebar_has_a_row_for_it_until_the_plugin_is_turned_off() {
        let mut app = App::new(vec2(1280.0, 820.0));
        app.state.active_view = ActiveView::Conversation;
        if find(&app.settle(), "Agent Arena").is_none() {
            app.click("Tools");
        }
        app.click("Hive");
        assert_eq!(app.state.active_view, ActiveView::Spydr);

        app.state.config.builtin_plugin_uis.set_builtin_for(crate::spydr::PLUGIN_ID, false);
        app.state.enforce_active_view_enabled();
        let texts = app.settle();
        assert_ne!(app.state.active_view, ActiveView::Spydr, "its page closes with it");
        assert!(find(&texts, "Agent Arena").is_some() && find(&texts, "Hive").is_none(), "{texts:?}");
    }

    #[test]
    fn spydr_timeline_renders_in_every_theme() {
        use crate::theme::ThemeKind;

        let (mut app, root) = App::with_run(vec2(1280.0, 820.0));
        let child = app.state.spydr.tasks()[&root].children[0];
        app.state.spydr.offer(child, "Installation instructions");
        app.state.spydr.approve(child);
        let started = app.state.spydr.tasks()[&root].created.unwrap();
        for (index, role) in Role::ALL.into_iter().enumerate() {
            let began = started + index as i64 * 10;
            app.state.spydr.add_test_attempt(child, crate::spydr::Attempt {
                role, seat: 0, began, ended: began + 5, outcome: crate::spydr::Outcome::Completed, agent_id: None,
            });
        }
        app.state.spydr.view.timeline = true;
        for kind in ThemeKind::ALL {
            app.state.theme = kind;
            app.state.sync_theme(&app.ctx);
            app.state.apply_next_look(&app.ctx);
            let texts = app.settle();
            assert!(find(&texts, "Execution timeline").is_some(), "{kind:?}");
            assert!(find(&texts, "Install").is_some(), "{kind:?}");
            assert!(find(&texts, "Completed").is_some(), "{kind:?}");
            for role in Role::ALL {
                let label = if role == Role::Worker { "Worker 1" } else { role.label() };
                assert!(find(&texts, label).is_some(), "{kind:?} {label}");
            }
        }
    }

    #[test]
    fn the_page_is_drawn_in_the_colours_of_every_theme() {
        let (mut app, root) = App::with_run(vec2(1280.0, 820.0));
        app.state.spydr.on_listed();
        for kind in crate::theme::ThemeKind::ALL {
            app.state.theme = kind;
            app.state.sync_theme(&app.ctx);
            app.state.apply_next_look(&app.ctx);
            let p = app.state.palette;
            for (screen, selected) in [(Screen::Run, None), (Screen::Run, Some(root)), (Screen::New, None)] {
                (app.state.spydr.view.screen, app.state.spydr.view.selected) = (screen, selected);
                app.settle();
                let input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, app.size)),
                    time: Some(app.time + 0.1),
                    ..Default::default()
                };
                let state = &mut app.state;
                let mut out = app.ctx.run_ui(input, |ui| crate::ui::render_app(ui, state));
                out.textures_delta.clear();
                let p = p.on_face();
                let painted = out.shapes.iter().filter_map(|shape| match &shape.shape {
                    Shape::Rect(rect) => Some((rect.rect, rect.fill)),
                    // A bevel mesh starts with the solid fill, followed by its narrow edges.
                    Shape::Mesh(mesh) if (p.win2k || p.nextstep) && mesh.texture_id == egui::TextureId::default() => {
                        let quad = mesh.vertices.get(..4)?;
                        let fill = quad[0].color;
                        (quad.iter().all(|v| v.color == fill)
                            && mesh.indices.get(..6) == Some(&[0, 1, 2, 2, 1, 3]))
                            .then(|| (Rect::from_two_pos(quad[0].pos, quad[3].pos), fill))
                    }
                    _ => None,
                });
                // Exclude the sidebar and narrow decorations that carry no text.
                let page: Vec<_> = painted
                    .filter(|(rect, _)| rect.left() > 270.0 && rect.width() > 100.0 && rect.height() > 16.0)
                    .collect();
                assert!(page.iter().any(|(rect, fill)| *fill == p.surface0 && rect.height() > 600.0),
                    "{kind:?} {screen:?}");
                for (rect, fill) in page.iter().filter(|(_, fill)| fill.a() > 200) {
                    let ratio = crate::theme::contrast(p.foreground, p.surface0.blend(*fill));
                    let is_button = *fill == p.accent || *fill == p.accent_hover;
                    assert!(is_button || ratio >= 4.5, "{kind:?} {screen:?} {rect:?} {fill:?}: {ratio}");
                }
            }
        }
    }

    #[test]
    fn the_form_says_what_is_missing_and_starts_a_run() {
        let mut app = App::new(vec2(1280.0, 1000.0));
        assert!(find(&app.settle(), "Name the task to start.").is_some());
        app.click("Start");
        assert!(app.state.spydr.tasks().is_empty());

        let draft = Draft { title: "Write the manual".into(), workspace: Some("ws".into()), ..Default::default() };
        app.state.spydr.view.draft = Some(draft);
        let texts = app.click("Start");
        assert_eq!(app.state.spydr.tasks().len(), 1);
        assert!(find(&texts, "1 waiting").is_some(), "{texts:?}");
        assert_eq!(app.state.spydr.settings().model.provider, "codex");
    }

    /// What the button with this label covers, if it is there.
    fn button(app: &mut App, label: &str) -> Option<Rect> {
        app.ctx.enable_accesskit();
        let tree = app.render(Vec::new()).platform_output.accesskit_update.take().unwrap();
        let (_, node) = tree.nodes.iter().find(|(_, node)| node.label() == Some(label))?;
        let rect = node.bounds()?;
        Some(Rect::from_min_max(pos2(rect.x0 as f32, rect.y0 as f32), pos2(rect.x1 as f32, rect.y1 as f32)))
    }

    #[test]
    fn a_double_click_opens_the_chat_of_a_task_and_folds_one_with_subtasks() {
        for mode in ["hive", "tree", "text"] {
            let (mut app, ids) = App::with_busy_run(vec2(1280.0, 820.0));
            app.state.config.animate_interface = false;
            set_view_mode(&mut app.state.spydr.view, mode);
            app.state.show_left_sidebar = false;
            set_activity_open(&mut app.state.spydr.view, false);
            let twice = |app: &mut App, title: &str| {
                // The details of a task come after the picture.
                let texts = app.settle();
                let at = texts.iter().find(|(text, _)| text == title).unwrap_or_else(|| panic!("{mode}: {title}")).1.center();
                app.step = 0.03;
                app.pointer_click(at, PointerButton::Primary);
                app.pointer_click(at, PointerButton::Primary);
                app.step = 0.1;
                app.settle()
            };
            let texts = twice(&mut app, "Resolve conflicts");
            assert!(app.state.spydr.view.folded.contains(&ids["Resolve conflicts"]), "{mode}");
            assert!(find(&texts, "Three-way merge").is_none(), "{mode}");
            let texts = twice(&mut app, "Resolve conflicts");
            assert!(find(&texts, "Three-way merge").is_some(), "{mode}");

            // Nobody has worked on this one yet, so there is no chat.
            twice(&mut app, "Release notes");
            assert_eq!(app.state.active_view, ActiveView::Spydr);
            twice(&mut app, "Three-way merge");
            assert_eq!(app.state.selected_agent_id.as_deref(), Some("merge"), "{mode}");
        }
    }

    #[test]
    fn a_click_on_a_bee_opens_the_chat_of_its_agent() {
        let (mut app, _) = App::with_busy_run(vec2(1280.0, 820.0));
        app.state.config.animate_interface = false;
        app.settle();
        assert!(button(&mut app, "Open the chat of the Worker on Queue metrics").is_none());
        let bee = button(&mut app, "Open the chat of the Worker on Back-pressure").expect("the bee that asks");
        assert!(bee.width() > 14.0 && bee.height() > 12.0, "{bee:?}");
        app.click_at(bee.center());
        assert_eq!(app.state.selected_agent_id.as_deref(), Some("pressure"));
    }

    #[test]
    fn the_text_view_has_a_line_for_every_task_with_what_its_agent_does() {
        for size in [vec2(1280.0, 820.0), vec2(430.0, 1100.0)] {
            let (mut app, ids) = App::with_busy_run(size);
            app.state.config.animate_interface = false;
            set_view_mode(&mut app.state.spydr.view, "text");
            set_activity_open(&mut app.state.spydr.view, false);
            app.state.agents.get_mut("pressure").unwrap().snapshot.pending_permissions.as_mut().unwrap()[0].title = Some("Run the load test".into());
            let texts = app.settle();
            let mut last = 0.0;
            for title in ["Map the sync protocol", "Local write queue", "Journal format", "Back-pressure", "Resolve conflicts", "Property tests", "Release notes"] {
                let top = texts.iter().find(|(text, _)| text == title).unwrap_or_else(|| panic!("{title}: {texts:?}")).1.top();
                assert!(top > last, "{title}");
                last = top;
            }
            for text in ["An agent asks you", "Run the load test", "Attempt failed", "Thinking"] {
                assert!(find(&texts, text).is_some(), "{text}: {texts:?}");
            }
            // The lines fold where they stand.
            let fold = button(&mut app, "Hide the subtasks of Local write queue").unwrap();
            let texts = app.click_at(fold.center());
            assert!(find(&texts, "Journal format").is_none() && find(&texts, "+4").is_some());
            assert_eq!(app.state.spydr.view.selected, None);
            app.click("Conflict dialog");
            assert_eq!(app.state.spydr.view.selected, Some(ids["Conflict dialog"]));
        }
    }

    #[test]
    fn arrows_go_through_the_text_view_line_by_line() {
        let (mut app, ids) = App::with_busy_run(vec2(1280.0, 820.0));
        app.state.config.animate_interface = false;
        set_view_mode(&mut app.state.spydr.view, "text");
        app.settle();
        let mut go = |key: Key| {
            app.press(key);
            app.state.spydr.view.selected
        };
        assert_eq!(go(Key::ArrowDown), Some(ids["Ship offline mode"]));
        assert_eq!(go(Key::ArrowDown), Some(ids["Map the sync protocol"]));
        assert_eq!(go(Key::ArrowDown), Some(ids["Local write queue"]));
        assert_eq!(go(Key::ArrowDown), Some(ids["Journal format"]));
        assert_eq!(go(Key::ArrowUp), Some(ids["Local write queue"]));
        // The first press folds it, and the next goes to its parent.
        assert_eq!(go(Key::ArrowLeft), Some(ids["Local write queue"]));
        assert_eq!(go(Key::ArrowDown), Some(ids["Resolve conflicts"]));
        assert_eq!(go(Key::ArrowUp), Some(ids["Local write queue"]));
        assert_eq!(go(Key::ArrowLeft), Some(ids["Ship offline mode"]));
        app.state.spydr.view.select(Some(ids["Three-way merge"]));
        app.press(Key::Enter);
        assert_eq!(app.state.selected_agent_id.as_deref(), Some("merge"));
    }

    #[test]
    fn enter_opens_the_chat_of_the_selected_task() {
        let (mut app, ids) = App::with_busy_run(vec2(1280.0, 820.0));
        app.state.config.animate_interface = false;
        app.settle();
        app.press(Key::Enter);
        assert_eq!(app.state.spydr.view.selected, Some(ids["Ship offline mode"]));
        app.state.spydr.view.select(Some(ids["Conflict dialog"]));
        app.press(Key::Enter);
        assert_eq!(app.state.selected_agent_id.as_deref(), Some("dialog"));
    }

    #[test]
    fn the_menu_of_a_task_hides_and_shows_its_subtasks() {
        let (mut app, ids) = App::with_busy_run(vec2(1280.0, 820.0));
        app.state.config.animate_interface = false;
        let parent = ids["Local write queue"];
        for (item, is_folded) in [("Hide subtasks", true), ("Show subtasks", false)] {
            let at = find(&app.settle(), "Local write queue").unwrap().center();
            let menu = app.click_with(at, PointerButton::Secondary);
            app.click_at(find(&menu, item).unwrap_or_else(|| panic!("{item}")).center());
            assert_eq!(app.state.spydr.view.folded.contains(&parent), is_folded);
        }
        let leaf = find(&app.settle(), "Release notes").unwrap().center();
        let menu = app.click_with(leaf, PointerButton::Secondary);
        assert!(find(&menu, "Copy task ID").is_some() && find(&menu, "Hide subtasks").is_none());
    }

    #[test]
    fn a_cell_says_less_from_further_away() {
        let (mut app, _) = App::with_busy_run(vec2(1280.0, 820.0));
        app.state.config.animate_interface = false;
        app.state.show_left_sidebar = false;
        set_activity_open(&mut app.state.spydr.view, false);
        for (zoom, has_title, has_state) in [(1.0, true, true), (0.6, true, false), (0.3, false, false)] {
            app.state.spydr.view.stage.camera = Some(web::Camera { target: Pos2::ZERO, zoom });
            let texts = app.settle();
            assert_eq!(find(&texts, "Local write queue").is_some(), has_title, "{zoom}");
            assert_eq!(find(&texts, "An agent asks you").is_some() || find(&texts, "1 of 4 subtasks done").is_some(), has_state, "{zoom}");
        }
    }

    #[test]
    fn a_picture_that_is_let_go_glides_on_and_then_stands_still() {
        let (mut app, _) = App::with_run(vec2(1280.0, 820.0));
        app.settle();
        // The pointer has a speed only when it moves several times in a tenth of a second.
        app.step = 0.016;
        let from = pos2(330.0, 700.0);
        let press = |pos, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        app.frame(vec![Event::PointerMoved(from)]);
        app.frame(vec![press(from, true)]);
        for i in 1..=6 {
            app.frame(vec![Event::PointerMoved(from + vec2(40.0 * i as f32, 0.0))]);
        }
        app.frame(vec![press(from + vec2(240.0, 0.0), false)]);
        app.step = 0.1;
        let target = |app: &App| app.state.spydr.view.stage.camera.unwrap().target;
        let released = target(&app);
        for _ in 0..4 {
            app.settle();
        }
        let rest = target(&app);
        assert!(rest.x < released.x - 15.0, "{released:?} {rest:?}");
        app.settle();
        assert_eq!(target(&app), rest);
    }

    #[test]
    fn honey_rises_with_the_work_that_is_done() {
        let (mut app, ids) = App::with_busy_run(vec2(1280.0, 820.0));
        let level = |app: &mut App, title: &str| {
            let root = ids["Ship offline mode"];
            let mut view = std::mem::take(&mut app.state.spydr.view);
            let p = app.state.palette;
            let page = Page { state: &app.state, p, look: Look::new(p), texture: None, view: &mut view };
            let level = page.cards(root, app.state.spydr.tasks(), None, None)[&ids[title]].level;
            app.state.spydr.view = view;
            assert!((0.0..=1.0).contains(&level));
            level
        };
        assert_eq!((level(&mut app, "Journal format"), level(&mut app, "Property tests")), (1.0, 0.0));
        let before = level(&mut app, "Three-way merge");
        app.state.agents.get_mut("merge").unwrap().snapshot.last_usage.as_mut().unwrap().context_window_used_tokens = Some(190_000);
        assert!(level(&mut app, "Three-way merge") > before + 0.1);
        assert!(level(&mut app, "Conflict dialog") > before);
        let parent = level(&mut app, "Settings and status UI");
        app.state.spydr.approve(ids["Storage limits"]);
        assert!(parent == 0.0 && level(&mut app, "Settings and status UI") > 0.25);
    }

    #[test]
    fn cells_that_hold_still_are_drawn_again_only_after_a_change() {
        let (mut app, ids) = App::with_busy_run(vec2(1280.0, 820.0));
        for _ in 0..4 {
            app.settle();
        }
        let mut before = app.state.spydr.view.stage.comb_draws();
        app.settle();
        assert_eq!(app.state.spydr.view.stage.comb_draws(), before, "bees and honey in motion leave the other cells alone");
        for y in 30..70 {
            app.frame(vec![Event::PointerMoved(pos2(500.0, y as f32 * 9.0))]);
        }
        app.render(vec![Event::PointerGone]);
        assert_eq!(app.state.spydr.view.stage.comb_draws(), before, "nor does the pointer touch them");

        type Change = fn(&mut App, &HashMap<&'static str, TaskId>);
        let changes: [(&str, Change); 6] = [
            ("camera", |app, _| app.state.spydr.view.stage.camera = Some(web::Camera { target: pos2(40.0, 10.0), zoom: 0.9 })),
            ("theme", |app, _| {
                let light = crate::theme::ThemeKind::Light;
                (app.state.theme, app.state.config.theme) = (light, light);
                app.state.sync_theme(&app.ctx);
            }),
            ("pixels", |app, _| app.ctx.set_pixels_per_point(1.5)),
            ("status", |app, ids| app.state.spydr.approve(ids["Storage limits"])),
            ("mode", |app, _| { set_view_mode(&mut app.state.spydr.view, "tree"); }),
            ("size", |app, _| app.size.x -= 200.0),
        ];
        for (what, change) in changes {
            change(&mut app, &ids);
            app.settle();
            app.settle();
            let after = app.state.spydr.view.stage.comb_draws();
            assert_ne!(after, before, "{what}");
            app.settle();
            before = app.state.spydr.view.stage.comb_draws();
            app.settle();
            assert_eq!(app.state.spydr.view.stage.comb_draws(), before, "{what} is over");
        }
    }

    #[test]
    fn a_hive_without_work_asks_for_no_frames() {
        // The tab of a run has a spinner of its own, so this asks the picture.
        for (mut app, is_busy) in [
            (App::with_run(vec2(1280.0, 820.0)).0, false),
            (App::with_busy_run(vec2(1280.0, 820.0)).0, true),
        ] {
            for _ in 0..3 {
                app.settle();
            }
            assert_eq!(app.state.spydr.view.stage.wants_frames, is_busy);
        }
    }

    #[test]
    fn a_click_on_a_task_tells_about_it_and_escape_goes_back() {
        for size in [vec2(1280.0, 820.0), vec2(420.0, 820.0)] {
            let (mut app, _) = App::with_run(size);
            let texts = app.settle();
            assert!(find(&texts, "0 of 4 subtasks done").is_some() || size.x < 500.0, "{texts:?}");
            app.state.spydr.view.selected = app.state.spydr.tasks().keys().nth(1).copied();
            let texts = app.settle();
            for text in ["Part of Write the manual", "Pause", "Delete"] {
                let rect = find(&texts, text).unwrap_or_else(|| panic!("{text} at {size}: {texts:?}"));
                assert!(rect.right() <= size.x, "{text} at {size}");
            }
            let texts = app.click("Delete");
            assert!(find(&texts, "Keep").is_some());
            app.escape();
            assert!(app.state.spydr.view.asking.is_none() && app.state.spydr.view.selected.is_some());
            app.escape();
            assert!(app.state.spydr.view.selected.is_none());
            assert_eq!(app.state.active_view, ActiveView::Spydr);
            app.escape();
            assert_eq!(app.state.active_view, ActiveView::Conversation);
        }
    }

    #[test]
    fn spiders_come_down_and_go_around_their_task_until_it_is_gone() {
        let (mut app, root) = App::with_run(vec2(1280.0, 820.0));
        app.state.spydr.on_listed();
        // A thread draws the lights, which takes over 10 s in a debug build that has the processor alone.
        let give_up = crate::time::Instant::now() + std::time::Duration::from_secs(120);
        while app.state.graph.view.texture(&app.ctx).is_none() {
            assert!(crate::time::Instant::now() < give_up, "the lights are never drawn");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        for mode in [Mode::Web, Mode::Tree] {
            remember(MODE_KEY, mode);
            // Longer than the first steps of a spider.
            for _ in 0..12 {
                app.settle();
            }
        }
        assert_eq!(app.state.spydr.tasks().keys().filter(|id| app.state.spydr.calls(**id).next().is_some()).count(), 5);
        assert!(find(&app.settle(), "4 at work").is_some());
        app.state.spydr.delete(root);
        assert!(find(&app.settle(), "What should be done?").is_some());
    }

    #[test]
    fn arrows_and_chips_go_from_task_to_task() {
        let (mut app, root) = App::with_run(vec2(1280.0, 820.0));
        let below = app.state.spydr.tasks()[&root].children.clone();
        app.settle();
        for (key, goal) in [
            (Key::ArrowDown, root),
            (Key::ArrowDown, below[0]),
            (Key::ArrowRight, below[1]),
            (Key::ArrowLeft, below[0]),
            (Key::ArrowLeft, below[0]),
            (Key::ArrowUp, root),
        ] {
            app.press(key);
            assert_eq!(app.state.spydr.view.selected, Some(goal), "{key:?}");
        }
        app.state.spydr.offer(below[2], "Done.");
        app.click("1 needs you");
        assert_eq!(app.state.spydr.view.selected, Some(below[2]));
    }

    #[test]
    fn keyboard_opens_the_result_and_starts_another_draft() {
        let (mut app, root) = App::with_run(vec2(420.0, 820.0));
        app.state.spydr.offer(root, "Release notes");
        app.state.spydr.approve(root);
        let texts = app.settle();
        let button = find(&texts, "View result").expect("completed run action");
        assert!(button.right() <= app.size.x);
        app.press(Key::Enter);
        assert_eq!(app.state.spydr.view.selected, Some(root));
        app.escape();
        app.press(Key::N);
        assert_eq!(app.state.spydr.view.screen, Screen::New);
        assert!(app.state.spydr.roots().eq([root]));
    }

    #[test]
    fn a_result_is_approved_or_sent_back_from_its_details() {
        let (mut app, root) = App::with_run(vec2(1280.0, 820.0));
        app.state.spydr.offer(root, "The **manual**.");
        app.click("Read it");
        assert_eq!(app.state.spydr.view.selected, Some(root));
        app.click("Reject");
        app.state.spydr.view.notes = "Shorter.".into();
        app.click("Send back");
        assert_eq!(app.state.spydr.tasks()[&root].verdict.as_ref().unwrap().notes, "Shorter.");

        app.state.spydr.offer(root, "The manual.");
        app.click("Approve");
        assert_eq!(app.state.spydr.tasks()[&root].status, Status::Closed);
    }

    #[test]
    fn the_number_of_agents_is_set_in_the_form_and_beside_the_web() {
        let mut app = App::new(vec2(1280.0, 1000.0));
        app.click("Run options");
        let label = find(&app.settle(), "Agents at once").unwrap();
        // Buttons flank the number below the label.
        const STEPPER: f32 = 96.0;
        let row = label.bottom() + 16.0;
        app.click_at(pos2(label.left() + STEPPER - 12.0, row));
        assert_eq!(app.state.spydr.settings().concurrency, 5);
        app.click_at(pos2(label.left() + STEPPER * 0.5, row));
        app.frame(vec![Event::Text("12".into())]);
        app.press(Key::Enter);
        app.settle();
        assert_eq!(app.state.spydr.settings().concurrency, 12);
        assert!(app.state.spydr.tasks().is_empty(), "Enter in the field starts nothing");

        let (mut app, _) = App::with_run(vec2(1280.0, 820.0));
        let texts = app.settle();
        let number = texts.iter().rev().find(|(text, rect)| text == "4" && rect.top() > 700.0).unwrap().1;
        app.click_at(number.center() - vec2(34.0, 0.0));
        assert_eq!(app.state.spydr.settings().concurrency, 3);
    }

    #[test]
    fn the_buttons_of_the_bar_work_beside_every_panel() {
        for size in [vec2(420.0, 820.0), vec2(1280.0, 820.0), vec2(1440.0, 900.0)] {
            let (mut app, root) = App::with_run(size);
            for selected in [None, Some(root)] {
                app.state.spydr.view.screen = Screen::Run;
                app.state.spydr.view.selected = selected;
                // The activity has a line with the same words. The gear is left of the button.
                let name = if size.x < 500.0 { "New" } else { "New task" };
                let texts = app.settle();
                let top = crate::ui::titlebar::top_offset(&app.state);
                let new = texts
                    .iter()
                    .find(|(text, rect)| text == name && rect.top() >= top && rect.top() < top + 90.0)
                    .unwrap()
                    .1;
                app.click_at(new.left_center() - vec2(52.0, 0.0));
                assert_eq!(app.state.spydr.view.screen, Screen::Settings, "{size} {selected:?}");
                app.state.spydr.view.screen = Screen::Run;
                app.click_at(new.center());
                assert_eq!(app.state.spydr.view.screen, Screen::New, "{size} {selected:?}");
            }
        }
    }

    #[test]
    fn auto_mix_tracks_available_providers() {
        let mut providers = ["claude", "other", "codex", "gemini"].map(|provider| ProviderSnapshotEntry {
            provider: provider.into(),
            ..Default::default()
        });
        let mix = |providers: &[ProviderSnapshotEntry]| {
            let (worker, roles) = auto_mix(&providers.iter().filter(|entry| available(entry)).collect::<Vec<_>>()).unwrap();
            assert!(roles[Role::Worker as usize].is_none());
            roles.map(|choice| choice.unwrap_or_else(|| worker.clone()).provider)
        };
        assert_eq!(mix(&providers), ["claude", "codex", "claude", "gemini", "gemini"]);
        providers[3].enabled = Some(false);
        providers[2].error = Some("Offline".into());
        assert_eq!(mix(&providers), ["claude", "other", "claude", "claude", "claude"]);
        providers[1].enabled = Some(false);
        assert_eq!(mix(&providers), ["claude"; 5]);
        providers[0].enabled = Some(false);
        assert!(auto_mix(&providers.each_ref()).is_none());
    }

    #[test]
    fn ranked_presets_use_selectable_models_for_each_job() {
        use crate::protocol::AgentModelDefinition;
        let mut app = App::new(vec2(1280.0, 3600.0));
        let model = |id: &str, selectable| AgentModelDefinition {
            id: id.into(),
            is_selectable: Some(selectable),
            ..Default::default()
        };
        app.state.providers = vec![ProviderSnapshotEntry {
            provider: "test".into(),
            models: Some(vec![
                model("claude-opus-5-6", true),
                model("claude-opus-5-5", true),
                model("gpt-6.3-astra", true),
                model("kimi-k3.1-pro", false),
            ]),
            ..Default::default()
        }];
        app.state.spydr.view.screen = Screen::Settings;
        app.click("Presets");
        app.click("Apply quality");
        let settings = app.state.spydr.settings();
        assert_eq!(settings.model_for(Role::Worker).model.as_deref(), Some("claude-opus-5-6"));
        assert_eq!(settings.model_for(Role::Reviewer).model.as_deref(), Some("claude-opus-5-5"));
        app.click("Apply value");
        let settings = app.state.spydr.settings();
        assert_eq!(settings.model_for(Role::Worker).model.as_deref(), Some("gpt-6.3-astra"));
        assert_eq!(settings.model_for(Role::Synthesizer).model.as_deref(), Some("claude-opus-5-6"));
    }

    #[test]
    fn presets_replace_overrides_and_allow_returning_to_one_model() {
        let mut app = App::new(vec2(1280.0, 3200.0));
        app.state.providers.push(ProviderSnapshotEntry { provider: "claude".into(), ..Default::default() });
        app.state.spydr.view.screen = Screen::Settings;
        app.click("Presets");
        app.click("Apply mix");
        assert_eq!(app.state.spydr.settings().model_for(Role::Decomposer).provider, "claude");
        app.click("Apply review");
        let settings = app.state.spydr.settings();
        assert_eq!(settings.model_for(Role::Decomposer).provider, "codex");
        assert_eq!(settings.model_for(Role::Reviewer).provider, "claude");
        app.click("Clear overrides");
        assert!(app.state.spydr.settings().role_models.iter().all(Option::is_none));
    }

    #[test]
    fn the_provider_menu_lists_cloud_providers_last_without_a_heading() {
        let (ctx, state) = super::super::tests::test_ctx_and_state();
        let entry = |(id, label): (&str, &str)| ProviderSnapshotEntry {
            provider: id.into(),
            label: Some(label.into()),
            ..Default::default()
        };
        let providers =
            [("a-cloud", "Alpha"), ("b", "Beta"), ("c-cloud", "Gamma"), ("d", "Delta")].map(entry);
        let mut choice = ModelChoice::default();
        let mut time = 0.0;
        let mut frame = |events: Vec<Event>| -> Texts {
            time += 0.1;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(900.0, 700.0))),
                time: Some(time),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                model_picker::show_fields(
                    ui,
                    &state.palette,
                    &providers,
                    "test",
                    &mut choice,
                    "Default",
                    &|ui, text| drop(ui.label(text)),
                );
            });
            out.textures_delta.clear();
            let text = |shape: &egui::epaint::ClippedShape| match &shape.shape {
                Shape::Text(text) => {
                    Some((text.galley.text().to_owned(), Rect::from_min_size(text.pos, text.galley.size())))
                }
                _ => None,
            };
            out.shapes.iter().filter_map(text).collect()
        };
        frame(Vec::new());
        let closed = frame(Vec::new());
        let pos = find(&closed, "Choose provider").expect("the select").center();
        let button = |pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        frame(vec![Event::PointerMoved(pos)]);
        frame(vec![button(true)]);
        frame(vec![button(false)]);
        for _ in 0..10 {
            frame(Vec::new());
        }
        // What the open menu added, from top to bottom.
        let mut rows = frame(Vec::new());
        rows.retain(|(text, _)| find(&closed, text).is_none());
        rows.sort_by(|a, b| a.1.top().total_cmp(&b.1.top()));
        let rows: Vec<_> = rows.iter().map(|(text, _)| text.as_str()).collect();
        assert_eq!(rows, ["Beta", "Delta", "Alpha", "Gamma"]);
    }

    #[test]
    fn settings_are_kept_in_range_at_every_width() {
        for width in [420.0, 1280.0] {
            let mut app = App::new(vec2(width, 2400.0));
            app.state.spydr.view.screen = Screen::Settings;
            let texts = app.settle();
            for text in ["Maximum subtasks", "Agents at once", "Approve results"] {
                assert!(find(&texts, text).is_some_and(|rect| rect.right() <= width), "{text} at {width}");
            }
            let models = app.click("Models");
            assert_eq!(models.iter().filter(|(text, _)| text == "Default").count(), Role::ALL.len());
            assert!(find(&models, "Aggregator").is_some_and(|rect| rect.right() <= width));
        }
    }

    #[test]
    fn spydr_new_form_shows_thinking_selector_and_persists_selection() {
        use crate::protocol::{AgentModelDefinition, ThinkingOption};
        let mut app = App::new(vec2(1280.0, 1200.0));
        app.state.providers = vec![ProviderSnapshotEntry {
            provider: "claude".into(),
            label: Some("Claude".into()),
            models: Some(vec![AgentModelDefinition {
                id: "claude-opus-5-6".into(),
                label: "Opus 5.6".into(),
                provider: "claude".into(),
                is_default: Some(true),
                is_selectable: Some(true),
                thinking_options: Some(vec![
                    ThinkingOption { id: "low".into(), label: "Low".into() },
                    ThinkingOption { id: "high".into(), label: "High".into() },
                ]),
                ..Default::default()
            }]),
            ..Default::default()
        }];
        let mut settings = app.state.spydr.settings().clone();
        settings.model = ModelChoice {
            provider: "claude".into(),
            model: Some("claude-opus-5-6".into()),
            thinking_option_id: None,
        };
        app.state.spydr.set_settings(settings);
        app.ctx.enable_accesskit();
        let mut out = app.render(Vec::new());
        let tree = out.platform_output.accesskit_update.take().unwrap();
        let (_, combo) = tree
            .nodes
            .iter()
            .find(|(_, node)| node.label() == Some("Default thinking: Default"))
            .expect("Default thinking combo box");
        assert_eq!(combo.role(), egui::accesskit::Role::ComboBox);
        let rect = combo.bounds().unwrap();
        app.click_at(pos2(
            ((rect.x0 + rect.x1) * 0.5) as f32,
            ((rect.y0 + rect.y1) * 0.5) as f32,
        ));
        app.click("High");
        assert_eq!(
            app.state.spydr.settings().model.thinking_option_id.as_deref(),
            Some("high")
        );
    }

    #[test]
    fn hive_root_task_presents_as_queen_in_cards_and_accessibility() {
        let (mut app, root) = App::with_run(vec2(1280.0, 820.0));
        app.state.config.animate_interface = false;
        let texts = app.settle();
        assert!(
            texts.iter().any(|(text, _)| text.starts_with("Queen · ")),
            "root task card should show Queen badge: {texts:?}"
        );
        app.ctx.enable_accesskit();
        let mut out = app.render(Vec::new());
        let tree = out.platform_output.accesskit_update.take().unwrap();
        let root_title = &app.state.spydr.tasks()[&root].title;
        let child_id = app.state.spydr.tasks()[&root].children[0];
        let child_title = &app.state.spydr.tasks()[&child_id].title;
        assert!(
            tree.nodes.iter().any(|(_, node)| {
                node.label().is_some_and(|l| l.starts_with(&format!("Queen, {root_title},")))
            }),
            "root task should include Queen in widget_info"
        );
        assert!(
            tree.nodes.iter().any(|(_, node)| {
                node.label().is_some_and(|l| l.starts_with(&format!("{child_title},")) && !l.starts_with("Queen"))
            }),
            "child task should not be labeled Queen"
        );
    }

    #[test]
    fn spydr_timeline_replay_keeps_replay_toolbar_above_background_and_closes_from_header() {
        let (mut app, root) = App::with_run(vec2(1280.0, 820.0));
        app.state.config.animate_interface = false;
        app.state.spydr.retime_test_run(root);
        let replay = app.button_bounds("Replay", true);
        app.click_at(replay.center());
        let timeline = app.button_bounds("Timeline", true);
        app.click_at(timeline.center());
        app.settle();

        let out = app.render(Vec::new());
        let live_idx = out
            .shapes
            .iter()
            .position(|shape| matches!(&shape.shape, Shape::Text(text) if text.galley.text() == "Live"))
            .expect("replay Live button text");
        let live_rect = match &out.shapes[live_idx].shape {
            Shape::Text(text) => Rect::from_min_size(text.pos, text.galley.size()),
            _ => unreachable!(),
        };
        let bg = app.state.palette.surface0;
        let occluded = out.shapes[live_idx + 1..].iter().any(|shape| match &shape.shape {
            Shape::Rect(rect) => rect.fill == bg && rect.rect.intersects(live_rect),
            _ => false,
        });
        assert!(!occluded, "background surface0 must not paint over the replay toolbar in timeline view");

        let close = app.button_bounds("Close timeline", true);
        app.click_at(close.center());
        assert!(!app.state.spydr.view.timeline);
    }

    #[test]
    fn spydr_controls_and_chips_stay_clear_of_panels_and_popups_block_wheel_zoom() {
        // Narrow viewport with full-width details panel: chips must not be drawn underneath it.
        let (mut narrow, root) = App::with_run(vec2(420.0, 820.0));
        narrow.state.spydr.view.selected = Some(root);
        let texts = narrow.settle();
        assert!(find(&texts, "5 waiting").is_none() && find(&texts, "waiting").is_none());

        // Split viewport with side panel: controls plate must stay to the left of the panel.
        let (mut split, root) = App::with_run(vec2(780.0, 820.0));
        split.state.show_left_sidebar = false;
        split.state.spydr.view.selected = Some(root);
        split.settle();
        let panel_left = 780.0 - MARGIN - (780.0_f32 * 0.34).clamp(330.0, 460.0).round();
        let out = split.render(Vec::new());
        let text_mode = out
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                Shape::Text(text) if text.galley.text() == "Text" => {
                    Some(Rect::from_min_size(text.pos, text.galley.size()))
                }
                _ => None,
            })
            .expect("Text mode control");
        assert!(text_mode.right() <= panel_left, "{text_mode:?} vs panel_left={panel_left}");
        assert!(
            !out.shapes.iter().any(|shape| match &shape.shape {
                Shape::Text(text) => text.galley.text() == "4" && text.pos.y > 700.0 && text.pos.x > panel_left - 20.0,
                _ => false,
            }),
            "concurrency stepper must not overlap side panel"
        );

        // Scrolling inside an open Runs popup must not zoom the Hive canvas behind it.
        let (mut app, _) = App::with_run(vec2(1280.0, 820.0));
        app.state.show_left_sidebar = false;
        app.settle();
        let before = app.state.spydr.view.stage.camera;
        let run_select = find(&app.settle(), "Write the manual").expect("run selector");
        app.click_at(run_select.center());
        assert!(egui::Popup::is_any_open(&app.ctx));
        app.frame(vec![
            Event::PointerMoved(pos2(400.0, 300.0)),
            Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(0.0, 180.0),
                source: egui::MouseWheelSource::Wheel,
                phase: egui::TouchPhase::Move,
                modifiers: Modifiers::NONE,
            },
        ]);
        assert_eq!(app.state.spydr.view.stage.camera, before);
    }
}
