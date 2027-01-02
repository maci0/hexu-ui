use crate::client::UiCommand;
use crate::config::WorkspaceIsolation;
use crate::display::{
    home_relative, is_cloud_provider, provider_label, provider_name, relative_time,
    single_line_summary, unlisted_model_name,
};
use crate::icons::{BrandIcon, Icon};
use crate::plugins::{DaybreakState, SubscriptionAccount, expand_draft_alias};
use crate::protocol::{ProviderSnapshotEntry, WorkspaceDescriptor, WorktreeAction, thinking_label};
use crate::session::{kept_scroll, restore_focus};
use crate::state::{AppState, LastPick, WorkspacePlacement, starting_thinking};
use crate::theme::{Palette, ui_font, ui_mono, ui_row};
use crate::ui::completions::Completions;
use crate::ui::composer::profiles::{self, Pick};
use crate::ui::composer::{
    DISC, Pill, USAGE_PANEL_WIDTH, account_detail, account_tooltip, attach_button,
    composer_column, composer_frame, composer_text_well, daybreak_pill, dictation_disc, fit_pills, model_usage_row_height, account_gauge, send_disc,
    set_cursor_to_end, show_alias_preview, show_attachments, show_dictation_strip,
    show_model_usage_submenu, show_subscription_usage_card, space_below_composer, take_send_key,
    usage_tone,
};
use crate::ui::home::show_home;
use crate::win2k;
use crate::ui::widgets::{
    ButtonKind, CONTROL_HEIGHT, FieldStyle, menu_row_height, MENU_SEPARATOR_HEIGHT, MenuRow, ProjectMark,
    SelectStyle, TextButton, menu_filter,
    menu_message, menu_opened, menu_row, menu_separator, menu_width, message_box_height,
    message_editor_for_chat, model_menu, model_menu_width, neutral_fill, paint_icon, paint_spinner,
    paint_path, paint_truncated_text, search_field,
    segmented_control, select, text_field, tooltip,
};
use egui::{Align, Layout, Pos2, Sense, Ui, Vec2};
use fastframe_fonts::Weight;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

/// Providers offered before the daemon has reported its own.
const FALLBACK_PROVIDERS: [&str; 4] = ["claude", "codex", "opencode", "antigravity"];

/// The page for a new agent or new workspace: an empty conversation whose message box picks the
/// project, worktree/local isolation, branch, provider, model, thinking, and account.
/// Returns the top of the message box.
pub fn show_new_workspace(ui: &mut Ui, state: &mut AppState) -> f32 {
    if let Some(top) = super::microvm::show_panel(ui, state) {
        return top;
    }
    let p = state.palette;
    let mut create = false;
    let composer = egui::Panel::bottom("hexu_new_composer_panel")
        .frame(egui::Frame::new().fill(super::composer::panel_fill(&p)))
        .show_separator_line(false)
        .show(ui, |ui| {
            super::turn_navigation::show_fork_context(ui, state, &p);
            create = show_message_box(ui, state, &p);
        });

    egui::CentralPanel::default()
        .frame(egui::Frame::new().fill(p.surface0))
        .show(ui, |ui| {
            let draft = &state.new_workspace;
            let (title, detail) = if let Some(id) = draft.workspace_id.as_deref() {
                let workspace = state.workspaces.get(id);
                let name = workspace.map(WorkspaceDescriptor::title_across_projects);
                let detail = format!("New agent in {}", name.unwrap_or("this workspace"));
                ("What should this agent do?".to_owned(), detail)
            } else if let Some(name) = project_name(state) {
                (format!("What should we build in {name}?"), String::new())
            } else {
                let detail = if draft.placement == WorkspacePlacement::NoProject {
                    ""
                } else {
                    "Choose a project below, then write the first message."
                };
                ("What should we build?".to_owned(), detail.to_owned())
            };
            let detail = if !state.creating {
                detail
            } else if draft.workspace_id.is_some() {
                "Starting the agent".to_owned()
            } else {
                "Creating the workspace".to_owned()
            };
            let starters = draft.prompt.is_empty() && state.new_workspace_images.is_empty() && !state.creating;
            let animate = state.config.animate_home
                && crate::motion::effect(crate::motion::Effect::AmbientMotion);
            let corner = ui.available_rect_before_wrap().shrink(12.0);
            if let Some(prompt) = show_home(ui, &p, &title, &detail, starters, animate, state.zen_panels.page_is_zen()) {
                prompt.clone_into(&mut state.new_workspace.prompt);
                state.focus_composer = true;
                state.cursor_to_end = true;
            }
            // Not over the greeting in a small window.
            if starters
                && corner.width() >= ui_row(480.0)
                && corner.height() >= ui_row(300.0)
                && state.config.builtin_plugin_uis.use_import_sessions()
            {
                let layout = Layout::right_to_left(Align::Min);
                ui.scope_builder(egui::UiBuilder::new().max_rect(corner).layout(layout), |ui| {
                    crate::ui::session_import::entrance(ui, state, &p);
                });
            }
        });

    if create {
        state.create_new_agent(ui.ctx());
    }
    composer.response.rect.top()
}

/// The name of the project the page is set to, or of its folder.
fn project_name(state: &AppState) -> Option<String> {
    let draft = &state.new_workspace;
    if draft.placement == WorkspacePlacement::NoProject {
        return None;
    }
    let project = state.new_workspace_project().map(|project| project.effective_name());
    let name = project.filter(|name| !name.is_empty()).unwrap_or_else(|| folder_name(&draft.cwd));
    (!name.is_empty()).then(|| name.to_owned())
}

/// A project the daemon knows.
pub struct KnownProject<'a> {
    pub id: Option<&'a str>,
    pub root: &'a str,
    pub name: &'a str,
    pub image: Option<&'a (String, Arc<[u8]>)>,
}

/// The projects with and without workspaces, by name.
pub fn known_projects<'a>(state: &'a AppState) -> Vec<KnownProject<'a>> {
    let mut by_root = BTreeMap::new();
    let mut add = |id: Option<&'a str>, root: &'a str, name: &'a str| {
        let root = root.trim_end_matches('/');
        if !root.is_empty() {
            let name = if name.is_empty() { folder_name(root) } else { name };
            by_root.entry(root).or_insert_with(|| {
                let image = id.and_then(|id| state.project_icon_for_project_id(id));
                let image = image.or_else(|| state.project_icon_for_cwd(root));
                KnownProject { id, root, name, image }
            });
        }
    };
    for project in state.projects.values().chain(&state.empty_projects)
        .filter(|project| !state.is_internal_manager_project(project))
    {
        let id = Some(project.project_id.as_str()).filter(|id| !id.is_empty());
        add(id, &project.project_root_path, project.effective_name());
    }
    for workspace in state.workspaces.values()
        .filter(|ws| !state.is_internal_manager_workspace(&ws.id))
    {
        let root = workspace.project_root_path.as_deref().unwrap_or_default();
        let names = [&workspace.project_custom_name, &workspace.project_display_name];
        let mut names = names.into_iter().flatten().filter(|name| !name.is_empty());
        add(workspace.project_id.as_deref(), root, names.next().map_or("", String::as_str));
    }
    let mut projects: Vec<_> = by_root.into_values().collect();
    projects.sort_by_cached_key(|project| project.name.to_lowercase());
    projects
}

/// The last folder of a path as the user typed it.
fn folder_name(path: &str) -> &str {
    let path = path.trim();
    let name = path.trim_end_matches('/').rsplit('/').next();
    name.filter(|name| !name.is_empty()).unwrap_or(path)
}

/// Drops the first folders of a path longer than `most` characters.
fn short_path(path: &str, most: usize) -> String {
    let Some(last) = path.rfind('/').filter(|_| path.chars().count() > most) else {
        return path.to_owned();
    };
    let mut ends = path.match_indices('/').map(|(at, _)| &path[at..]);
    let end = ends.find(|end| end.chars().count() < most);
    format!("…{}", end.unwrap_or(&path[last..]))
}

pub fn prompt_id() -> egui::Id {
    egui::Id::unique("new_ws_prompt")
}

/// The workspace setup strip + message box with its toolbar. Returns whether to start.
fn show_message_box(ui: &mut Ui, state: &mut AppState, p: &Palette) -> bool {
    let id = prompt_id();
    // Opening the page starts in the message, but a restart keeps the focus it had.
    let (pass, last) = (ui.ctx().cumulative_pass_nr(), id.with("last_pass"));
    let shown = ui.data_mut(|d| std::mem::replace(d.get_temp_mut_or(last, 0), pass));
    state.focus_composer |= pass > shown + 2;
    let focused = ui.memory(|m| m.has_focus(id));
    let creating = state.creating;
    let lack = state.new_workspace_lacks();
    let use_aliases = state.use_draft_aliases();
    let cwd = Some(state.new_agent_folder().to_owned()).filter(|cwd| !cwd.is_empty());
    let completions = Completions { agent_id: None, cwd: cwd.as_deref() };
    if focused && !creating {
        completions.take_keys(ui, state, id, |s| &mut s.new_workspace.prompt);
    }
    let (aliases, draft) = (&state.aliases.aliases, &state.new_workspace.prompt);
    let alias_preview = use_aliases.then(|| expand_draft_alias(aliases, draft)).flatten();
    let mut create = focused && !creating && take_send_key(ui, state.config.send_shortcut);
    let mut clicked_send = false;

    let column = composer_column(ui, state);
    let layout = Layout::top_down(Align::Min);
    ui.scope_builder(egui::UiBuilder::new().max_rect(column).layout(layout), |ui| {
        ui.set_width(column.width());
        ui.spacing_mut().item_spacing = Vec2::ZERO;

        if state.new_workspace.workspace_id.is_none() {
            ui.add_enabled_ui(!creating, |ui| show_setup(ui, p, state));
            ui.add_space(6.0);
        }
        show_workspace_destination(ui, p, state);
        let slots = crate::plugin_slots::items(&state.config, &state.aot_plugins, crate::plugin_slots::Slot::NewSession);
        if let Some((plugin, event)) = crate::plugin_slots::show(ui, p, &slots) {
            state.dispatch_aot_event(&plugin, &event, ui.ctx());
        }
        if let Some(preview) = alias_preview {
            let row = Vec2::new(ui.available_width(), ui_row(CONTROL_HEIGHT));
            ui.allocate_ui_with_layout(row, Layout::right_to_left(Align::Center), |ui| {
                let expand = preview.is_ok()
                    && !creating
                    && TextButton::new(ButtonKind::Ghost, "Expand alias").show(ui, p).clicked();
                show_alias_preview(ui, p, &preview);
                if expand && let Ok(text) = preview {
                    state.new_workspace.prompt = text;
                    state.focus_composer = true;
                    state.cursor_to_end = true;
                }
            });
        }
        show_dictation_strip(ui, state, p, None, true);
        let frame = composer_frame(p, focused, state.config.density.composer_pad_v());
        let frame = frame.show(ui, |ui| {
            ui.set_width(ui.available_width());
            composer_text_well(ui, p, |ui| {
                ui.add_enabled_ui(!creating, |ui| {
                    show_attachments(ui, &mut state.new_workspace_images, p, id);
                    show_message(ui, state, p, id);
                });
            });
            ui.add_space(8.0);

            let bar = super::composer::toolbar_row(ui);
            let new_agent = state.new_workspace.workspace_id.is_some();
            if !creating {
                attach_button(ui, state, p, bar, id);
            }
            let empty = state.new_workspace.prompt.trim().is_empty() && state.new_workspace_images.is_empty();
            let waiting_for_dictation = state.dictation.is_transcribing()
                && !state.space_dictation_targets_other_composer();
            let send_blocked_empty = waiting_for_dictation && empty;
            let vm = state.runs_in_microvm();
            let vm_blocked = vm.then(|| super::microvm::draft_blocked(ui.ctx(), state)).flatten();
            let lack = lack.or_else(|| vm_blocked.as_ref().map(|blocked| blocked.reason()));
            let label = lack.unwrap_or(if send_blocked_empty {
                "Waiting for transcription"
            } else {
                match (new_agent, empty) {
                    _ if vm => "Run in microVM",
                    (true, true) => "Start agent without a message",
                    (true, false) => "Start agent",
                    (false, true) => "Create workspace without a message",
                    (false, false) => "Create workspace",
                }
            });
            let keys = state.config.send_shortcut.label();
            let disc_at = Pos2::new(bar.right() - DISC * 0.5, bar.center().y);
            if creating {
                busy_disc(ui, p, disc_at, id, new_agent);
            } else if send_disc(ui, p, disc_at, id, label, keys, lack.is_none() && !send_blocked_empty && !(vm && empty)) {
                clicked_send = true;
                create = true;
            }

            let mic_at = Pos2::new(bar.right() - DISC - 4.0 - DISC * 0.5, bar.center().y);
            if !creating && crate::dictation::CAPTURE_AVAILABLE && dictation_disc(ui, state, p, mic_at, id) {
                let ctx = ui.ctx().clone();
                state.toggle_dictation(&ctx);
            }

            let controls_start = bar.right() - if crate::dictation::CAPTURE_AVAILABLE { 2.0 * DISC } else { DISC };
            let mut toolbar = super::composer::settings_toolbar(ui, bar, controls_start);
            toolbar.add_enabled_ui(!creating, |ui| show_pills(ui, p, state));
        });
        let at = frame.response.rect;
        if focused && !creating && completions.show(ui, p, state, id, at, |s| &mut s.new_workspace.prompt) {
            state.focus_composer = true;
        }
    });
    space_below_composer(ui, state);
    let dictation_other = state.space_dictation_targets_other_composer();
    if create && state.dictation.is_recording() {
        state.finish_dictation(ui.ctx());
        return false;
    }
    if create && state.has_space_transcript() && !dictation_other {
        return false;
    }
    if create && state.dictation.is_transcribing() && !dictation_other {
        if clicked_send {
            state.cancel_dictation(ui.ctx());
            return true;
        }
        if lack.is_none() {
            let empty = state.new_workspace.prompt.trim().is_empty()
                && state.new_workspace_images.is_empty();
            let detail = if empty {
                "Press Esc to cancel"
            } else {
                "Press Esc to cancel, or click Send to send now"
            };
            state.show_toast(crate::toast::Toast::note("Waiting for transcription").detail(detail));
        }
        return false;
    }
    create
}

fn show_workspace_destination(ui: &mut Ui, p: &Palette, state: &mut AppState) {
    let folder = state.new_agent_folder();
    let (icon, title, detail, is_path) = if state.new_workspace.placement
        == WorkspacePlacement::NoProject
        && state.new_workspace.workspace_id.is_none()
    {
        (
            Icon::Folder,
            "New standalone folder",
            "Under daemon home / workspaces",
            false,
        )
    } else if folder.is_empty() {
        return;
    } else if state.new_workspace.workspace_id.is_some() {
        (Icon::FolderOpen, "Workspace folder", folder, true)
    } else if state.makes_worktree() {
        match state
            .daemon_config
            .as_ref()
            .and_then(|config| config.worktrees.as_ref())
        {
            Some(settings) if settings.restart_required => (
                Icon::FolderGit2,
                "Separate Git checkout",
                "The saved worktree directory takes effect after restart",
                false,
            ),
            Some(settings) => match settings.root.as_deref() {
                Some(root) => (Icon::FolderGit2, "New checkout under", root, true),
                None => (
                    Icon::FolderGit2,
                    "Separate Git checkout",
                    "Under daemon home / worktrees",
                    false,
                ),
            },
            None => (
                Icon::FolderGit2,
                "Separate Git checkout",
                "The daemon creates its own worktree",
                false,
            ),
        }
    } else {
        (Icon::FolderOpen, "Edit in the project folder", folder, true)
    };

    let shown = if is_path { home_relative(Path::new(detail)) } else { detail.to_owned() };
    let tip = format!("{title}\n{detail}");
    let size = Vec2::new(ui.available_width(), ui_row(22.0));
    let (row, response) = ui.allocate_exact_size(size, Sense::hover());
    let right = row.right() - 9.0;
    // In line with the pills above.
    let (left, cy) = (row.left() + 18.0, row.center().y);
    paint_icon(ui, icon, Pos2::new(left + 7.0, cy), 14.0, p.foreground_muted);
    let left = left + 22.0;
    let room = right - left;
    let font = ui_font(Weight::Regular, 12.0);
    let after = 8.0 + paint_truncated_text(ui.painter(), left, cy, room, title, font.clone(), p.foreground_muted);
    let (left, room) = (left + after, room - after);
    if is_path {
        paint_path(ui.painter(), left, cy, room, &shown, ui_mono(12.0), p.foreground_extra_muted);
    } else {
        paint_truncated_text(ui.painter(), left, cy, room, &shown, font, p.foreground_extra_muted);
    }
    tooltip(response, p, &tip, None);
    ui.add_space(6.0);
}

/// Turns where [`send_disc`] was while the daemon makes the agent.
fn busy_disc(ui: &Ui, p: &Palette, center: Pos2, id: egui::Id, new_agent: bool) {
    let rect = egui::Rect::from_center_size(center, Vec2::splat(DISC));
    let resp = ui.interact(rect, id.with("busy"), Sense::hover());
    if p.win2k {
        win2k::paint_bevel(ui.painter(), rect, win2k::FACE, win2k::Edge::Pressed);
    } else {
        ui.painter().circle_filled(center, DISC * 0.5, neutral_fill(p));
    }
    paint_spinner(ui.painter(), center, 7.0, p.foreground_muted, ui.input(|i| i.time));
    ui.ctx().request_repaint();
    let label = if new_agent { "Starting the agent" } else { "Creating the workspace" };
    tooltip(resp, p, label, None);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Setup {
    Project,
    Isolation,
    Branch,
    Title,
}

/// The line above the message box: what the new workspace is for and where it works.
fn show_setup(ui: &mut Ui, p: &Palette, state: &mut AppState) {
    const LONGEST_TEXT: usize = 32;
    let size = Vec2::new(ui.available_width(), ui_row(CONTROL_HEIGHT));
    let (row, _) = ui.allocate_exact_size(size, Sense::hover());
    // In line with the pills below the message.
    let row = row.shrink2(Vec2::new(9.0, 0.0));
    let layout = Layout::left_to_right(Align::Center);
    let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(row).layout(layout));
    ui.spacing_mut().item_spacing.x = 2.0;

    let draft = &state.new_workspace;
    let mut pills = Vec::new();
    let mut add = |part, icon, text: &str, tooltip: String| {
        let text = single_line_summary(text, LONGEST_TEXT).into();
        pills.push((part, Pill { icon, brand: None, text, tooltip, tint: None, gauge: None }));
    };
    if draft.placement == WorkspacePlacement::NoProject {
        let tip = "The workspace gets a folder of its own".to_owned();
        add(Setup::Project, Icon::SquareSlash, "No project", tip);
    } else if let Some(name) = project_name(state) {
        let folder = home_relative(Path::new(draft.cwd.trim()));
        add(Setup::Project, Icon::Folder, &name, format!("Project: {folder}"));
        let (icon, isolation, tip) = if state.makes_worktree() {
            (Icon::FolderGit2, WorkspaceIsolation::NewWorktree, "Works in a git worktree of its own")
        } else {
            (Icon::FolderOpen, WorkspaceIsolation::ProjectFolder, "Works in the project folder")
        };
        add(Setup::Isolation, icon, isolation.label(), tip.to_owned());
    } else {
        add(Setup::Project, Icon::Folder, "Choose a project", "Choose a project".to_owned());
    }
    if state.makes_worktree() {
        let (text, tip) = branch_text(draft);
        add(Setup::Branch, Icon::GitBranch, &text, tip);
    }
    let (title, tip) = match draft.title.trim() {
        "" => ("Title", "Name the workspace".to_owned()),
        title => (title, format!("Title: {title}")),
    };
    add(Setup::Title, Icon::Pencil, title, tip);

    let mark = project_name(state).map(|name| {
        let project = state.new_workspace_project();
        let image = project.and_then(|project| state.project_icon_for_project_id(&project.project_id));
        let image = image.or_else(|| state.project_icon_for_cwd(state.new_workspace.cwd.trim()));
        (image.cloned(), name)
    });

    let (parts, pills): (Vec<_>, Vec<_>) = pills.into_iter().unzip();
    let widths = fit_pills(&ui, &pills);
    for ((part, pill), width) in parts.into_iter().zip(&pills).zip(widths) {
        let style = SelectStyle {
            icon: Some(pill.icon),
            project: mark
                .as_ref()
                .filter(|_| part == Setup::Project)
                .map(|(image, name)| ProjectMark { image: image.as_ref(), name }),
            tooltip: &pill.tooltip,
            max_text_width: width,
            menu_width: ui_row(match part {
                Setup::Project => 380.0,
                Setup::Isolation => 300.0,
                Setup::Branch => 320.0,
                Setup::Title => 280.0,
            }),
            opens_up: true,
            ..Default::default()
        };
        let text = if width > 0.0 { pill.text.as_ref() } else { "" };
        let ui = &mut ui;
        match part {
            Setup::Project => {
                select(ui, p, "new_ws_project", text, style, |ui| project_menu(ui, p, state))
            }
            Setup::Isolation => {
                select(ui, p, "new_ws_isolation", text, style, |ui| isolation_menu(ui, p, state))
            }
            Setup::Branch => {
                select(ui, p, "new_ws_branch", text, style, |ui| branch_menu(ui, p, state))
            }
            Setup::Title => select(ui, p, "new_ws_title", text, style, |ui| {
                let opened = menu_opened(ui);
                let (width, style) = (ui.available_width(), FieldStyle::default());
                let title = &mut state.new_workspace.title;
                let field = text_field(ui, p, "title", title, "Title (optional)", width, style);
                state.focus_composer |= close_on_enter(ui, &field, opened);
            }),
        };
    }
    ask_for_branches(&ui, state);
}

/// Puts the cursor in the field of a menu that has just opened, and closes the menu on Enter.
/// Returns whether it did the latter.
fn close_on_enter(ui: &Ui, field: &egui::Response, opened: bool) -> bool {
    if opened {
        field.request_focus();
        return false;
    }
    let entered = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
    if entered {
        ui.close();
    }
    entered
}

/// Branch pill label and tooltip.
fn branch_text(draft: &crate::state::NewWorkspaceDraft) -> (String, String) {
    let base = draft.ref_name.as_deref();
    let from = base.unwrap_or("the default branch");
    match (draft.worktree_action, draft.branch_name.trim()) {
        (WorktreeAction::Checkout, _) => match base {
            Some(branch) => (branch.to_owned(), format!("Checks out {branch}")),
            None => ("Choose a branch".to_owned(), "Choose the branch to check out".to_owned()),
        },
        (WorktreeAction::BranchOff, "") => {
            let text = base.map_or("From default branch".to_owned(), |base| format!("From {base}"));
            (text, format!("Starts a new branch from {from}"))
        }
        (WorktreeAction::BranchOff, name) => {
            (name.to_owned(), format!("Starts the branch {name} from {from}"))
        }
    }
}

/// Fetches project branches for worktree creation.
fn ask_for_branches(ui: &Ui, state: &mut AppState) {
    if !state.makes_worktree() {
        return;
    }
    let draft = &mut state.new_workspace;
    let cwd = draft.cwd.trim();
    if draft.branches_cwd != cwd {
        cwd.clone_into(&mut draft.branches_cwd);
        draft.branches.clear();
        draft.branches.ask_now();
    }
    if let Some(query) = draft.branches.take_due(ui.ctx()) {
        let cwd = draft.branches_cwd.clone();
        state.send_cmd(UiCommand::BranchSuggestions { cwd, query });
    }
}

/// Menu height for `rows`, capped to leave `below` free.
fn list_height(ui: &Ui, rows: f32, below: f32) -> f32 {
    let row = menu_row_height();
    (row * rows).min(ui.available_height() - below).max(row * 2.0)
}

fn project_menu(ui: &mut Ui, p: &Palette, state: &mut AppState) {
    /// More projects than this get a filter.
    const PLAIN: usize = 8;
    enum Pick {
        Project(Option<String>, String),
        NoProject,
        Add,
    }
    let mut projects = known_projects(state);
    let draft = &state.new_workspace;
    let no_project = draft.placement == WorkspacePlacement::NoProject;
    let current = draft.cwd.trim().trim_end_matches('/');
    // The folder the app was started in may not be a project yet.
    if !current.is_empty() && projects.iter().all(|project| project.root != current) {
        let name = folder_name(current);
        projects.insert(0, KnownProject { id: None, root: current, name, image: None });
    }
    let mut pick = None;
    let filter = (projects.len() > PLAIN).then(|| menu_filter(ui, p, "Filter projects"));
    let is_shown = |project: &&KnownProject<'_>| {
        filter.as_ref().is_none_or(|filter| filter.matches(&format!("{} {}", project.name, project.root)))
    };
    let shown: Vec<_> = projects.iter().filter(is_shown).collect();
    let picked = |project: &KnownProject<'_>| {
        Pick::Project(project.id.map(ToOwned::to_owned), project.root.to_owned())
    };
    if filter.as_ref().is_some_and(|filter| filter.entered) {
        pick = shown.first().map(|project| picked(project));
        ui.close();
    }
    if shown.is_empty() && filter.is_some() {
        menu_message(ui, p, "No project matches");
    }
    let row_h = menu_row_height();
    let height = list_height(ui, 8.5, MENU_SEPARATOR_HEIGHT + row_h * 2.0);
    let list = egui::ScrollArea::vertical().id_salt("projects").max_height(height);
    list.show_rows(ui, row_h, shown.len(), |ui, visible| {
        for project in &shown[visible] {
            let parent = Path::new(project.root).parent().map(home_relative).unwrap_or_default();
            let row = MenuRow {
                project: Some(ProjectMark { image: project.image, name: project.name }),
                label: project.name,
                detail: &short_path(&parent, 24),
                selected: !no_project && current == project.root,
                ..Default::default()
            };
            if menu_row(ui, p, row).clicked() {
                pick = Some(picked(project));
            }
        }
    });
    if !projects.is_empty() {
        menu_separator(ui, p);
    }
    let row = MenuRow {
        icon: Some(Icon::SquareSlash),
        label: "No project",
        selected: no_project,
        ..Default::default()
    };
    if menu_row(ui, p, row).clicked() {
        pick = Some(Pick::NoProject);
    }
    let row = MenuRow {
        icon: Some(Icon::FolderPlus),
        label: "Add project",
        ..Default::default()
    };
    if menu_row(ui, p, row).clicked() {
        pick = Some(Pick::Add);
    }
    let Some(pick) = pick else {
        return;
    };
    state.focus_composer = true;
    match pick {
        Pick::Project(id, root) => state.open_new_workspace_for_project(id, root),
        Pick::NoProject => state.new_workspace.placement = WorkspacePlacement::NoProject,
        Pick::Add => {
            state.focus_composer = false;
            state.open_add_project();
        }
    }
}

fn isolation_menu(ui: &mut Ui, p: &Palette, state: &mut AppState) {
    use WorkspaceIsolation::{NewWorktree, ProjectFolder};
    let is_git = state.new_workspace_project().is_none_or(|project| project.is_git());
    let worktree = state.makes_worktree();
    let no_worktree = if is_git { "Separate checkout" } else { "Requires a Git project" };
    for (icon, isolation, detail, usable) in [
        (Icon::FolderOpen, ProjectFolder, "Edits files in place", true),
        (Icon::FolderGit2, NewWorktree, no_worktree, is_git),
    ] {
        let row = MenuRow {
            icon: Some(icon),
            label: isolation.label(),
            detail,
            selected: (isolation == NewWorktree) == worktree,
            ..Default::default()
        };
        if ui.add_enabled_ui(usable, |ui| menu_row(ui, p, row).clicked()).inner {
            state.config.new_workspace_isolation = isolation;
            state.config.save();
            state.focus_composer = true;
        }
    }
}

fn branch_menu(ui: &mut Ui, p: &Palette, state: &mut AppState) {
    /// Rows in view. The menu keeps its height, so nothing moves while the list changes.
    const ROWS: f32 = 7.0;
    let opened = menu_opened(ui);
    let (width, now) = (ui.available_width(), state.frame_now_secs);
    let time = ui.input(|i| i.time);
    let draft = &mut state.new_workspace;
    let actions = [WorktreeAction::BranchOff, WorktreeAction::Checkout].map(|a| (a, a.label()));
    let switched = segmented_control(ui, p, &actions, draft.worktree_action);
    if let Some(action) = switched {
        draft.worktree_action = action;
        if action == WorktreeAction::Checkout
            && draft.ref_name.as_deref().and_then(super::worktree_commit_picker::commit_sha).is_some()
        {
            draft.ref_name = None;
        }
    }
    ui.add_space(6.0);
    if opened && !draft.branches.query.is_empty() {
        draft.branches.query.clear();
        draft.branches.ask_now();
    }
    let branches_off = draft.worktree_action == WorktreeAction::BranchOff;
    let search = &mut draft.branches;
    let hint = if branches_off { "Search branches or paste commit SHA" } else { "Search branches" };
    let field = search_field(ui, p, "branches", &mut search.query, hint, width);
    if field.changed() {
        search.typed(time);
    }
    let entered = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
    if opened || switched.is_some() {
        field.request_focus();
    }
    ui.add_space(4.0);

    let commit = branches_off.then(|| super::worktree_commit_picker::commit_sha(&search.query)).flatten();
    let mut picked = None;
    // Filter cached branches while awaiting daemon reply.
    let query = search.query.trim().to_lowercase();
    let mut shown = search.found.iter().filter(|b| b.name.to_lowercase().contains(&query)).peekable();
    if entered {
        if let Some(first) = shown.peek() {
            picked = Some(Some(first.name.clone()));
            ui.close();
        } else if let Some(sha) = commit {
            picked = Some(Some(sha.to_owned()));
            ui.close();
        } else {
            field.request_focus();
        }
    }
    let is_empty = shown.peek().is_none();
    let list = egui::ScrollArea::vertical()
        .id_salt("branch_list")
        .auto_shrink(false)
        .max_height(list_height(ui, ROWS, MENU_SEPARATOR_HEIGHT + menu_row_height()));
    list.show(ui, |ui| {
        if branches_off && search.query.is_empty() {
            let row = MenuRow {
                label: "Default branch",
                selected: draft.ref_name.is_none(),
                ..Default::default()
            };
            if menu_row(ui, p, row).clicked() {
                picked = Some(None);
            }
        }
        if let Some(sha) = commit
            && super::worktree_commit_picker::show_candidate(ui, p, sha, draft.ref_name.as_deref())
        {
            picked = Some(Some(sha.to_owned()));
        }
        for branch in shown {
            let row = MenuRow {
                icon: None,
                label: &branch.name,
                detail: &relative_time(branch.committer_date, now),
                selected: draft.ref_name.as_ref() == Some(&branch.name),
                ..Default::default()
            };
            if menu_row(ui, p, row).clicked() {
                picked = Some(Some(branch.name.clone()));
            }
        }
        if let Some(error) = &search.error {
            menu_message(ui, p, error);
        } else if is_empty && commit.is_none() {
            let text = if search.is_pending() { "Searching" } else { "No branch matches" };
            menu_message(ui, p, text);
        }
    });
    menu_separator(ui, p);
    if branches_off {
        let hint = "Name of the new branch (optional)";
        let (name, style) = (&mut draft.branch_name, FieldStyle::default());
        let field = text_field(ui, p, "branch_name", name, hint, width, style);
        state.focus_composer |= close_on_enter(ui, &field, false);
    } else {
        menu_message(ui, p, "Works on the branch itself");
    }
    if let Some(branch) = picked {
        draft.ref_name = branch;
        state.focus_composer = true;
    }
}

fn show_message(ui: &mut Ui, state: &mut AppState, p: &Palette, id: egui::Id) {
    let font = egui::FontId::proportional(state.config.content_font_size);
    let max_height = message_box_height(ui, font.size);
    let margin = egui::Margin::symmetric(6, 0);
    egui::Frame::new().inner_margin(margin).show(ui, |ui| {
        restore_focus(ui.ctx(), id);
        let area = egui::ScrollArea::vertical().max_height(max_height);
        kept_scroll(ui, "new_agent_composer", area, |ui, area| {
            area.show(ui, |ui| {
                let next_image_id = state.next_pasted_image_id;
                let hint = super::composer::message_hint(
                    state, "Message the agent".into(), !state.new_workspace_images.is_empty(),
                );
                let text = &mut state.new_workspace.prompt;
                let to_end = std::mem::take(&mut state.cursor_to_end);
                if to_end {
                    set_cursor_to_end(ui.ctx(), id, text);
                }
                let (field, images) = message_editor_for_chat(
                    ui,
                    p,
                    text,
                    id,
                    font,
                    &hint,
                    2,
                    next_image_id,
                );
                if !images.is_empty() {
                    state.paste_images(images);
                }
                if to_end {
                    field.scroll_to_me(Some(Align::BOTTOM));
                }
                // After the field, which drops the focus on the click that opened the page.
                if std::mem::take(&mut state.focus_composer) {
                    field.request_focus();
                }
            })
        });
    });
}

/// Toolbar label for the agent's provider and model.
pub(super) fn agent_pills(providers: &[ProviderSnapshotEntry], provider: &str, model: Option<&str>) -> [Pill<'static>; 2] {
    let entry = providers.iter().find(|e| e.provider == provider);
    let models = entry.and_then(|e| e.models.as_deref()).unwrap_or(&[]);
    let known = match model {
        Some(id) => models.iter().find(|m| m.id == id),
        None => models.iter().find(|m| m.is_default == Some(true)),
    };
    let name = match (known, model) {
        (Some(known), _) => known.name().into(),
        (None, Some(id)) => unlisted_model_name(id),
        (None, None) => std::borrow::Cow::Borrowed("Provider default"),
    };
    let brand = known
        .and_then(|m| BrandIcon::for_model(&m.id, m.name(), provider))
        .or_else(|| model.and_then(|id| BrandIcon::for_model(id, &name, provider)))
        // The provider's pill beside it has the provider's mark, as in the composer.
        .filter(|brand| Some(*brand) != BrandIcon::for_provider(provider));
    let label = provider_name(providers, provider);
    let pill = |icon, brand, text: String, tooltip: String| Pill {
        icon,
        brand,
        text: text.into(),
        tooltip,
        tint: None,
        gauge: None,
    };
    let model_tip = if model.is_none() && known.is_some() {
        format!("Model: {name} · Provider default")
    } else {
        format!("Model: {name} · {label}")
    };
    [
        pill(Icon::for_provider(provider), BrandIcon::for_provider(provider), label.clone(), format!("Provider: {label}")),
        pill(Icon::Sparkles, brand, name.into_owned(), model_tip),
    ]
}

/// Renders `entries` with normal providers first and cloud providers below a separator.
pub(super) fn show_cloud_separated<T>(
    ui: &mut Ui,
    p: &Palette,
    entries: impl IntoIterator<Item = T>,
    is_cloud: impl Fn(&T) -> bool,
    mut show: impl FnMut(&mut Ui, T),
) -> usize {
    let (cloud, local): (Vec<_>, Vec<_>) = entries.into_iter().partition(is_cloud);
    let count = local.len() + cloud.len();
    let separated = !cloud.is_empty() && !local.is_empty();
    for entry in local {
        show(ui, entry);
    }
    if separated {
        menu_separator(ui, p);
    }
    for entry in cloud {
        show(ui, entry);
    }
    count
}

/// The rows of a provider select. Returns the provider that was picked in place of `selected`.
pub(super) fn provider_menu(ui: &mut Ui, p: &Palette, providers: &[ProviderSnapshotEntry], selected: &str) -> Option<String> {
    let mut picked = None;
    let mut provider_row = |ui: &mut Ui, id: &str, label: &str, usable: bool| {
        let brand = BrandIcon::for_provider(id);
        let row = MenuRow {
            icon: brand.is_none().then(|| Icon::for_provider(id)),
            brand,
            label,
            detail: if usable { "" } else { "Unavailable" },
            selected: selected == id,
            ..Default::default()
        };
        let clicked = ui.add_enabled_ui(usable, |ui| menu_row(ui, p, row).clicked()).inner;
        if clicked && selected != id {
            picked = Some(id.to_owned());
        }
    };
    if providers.is_empty() {
        for id in FALLBACK_PROVIDERS {
            provider_row(ui, id, &provider_label(id), true);
        }
        return picked;
    }
    let count = show_cloud_separated(
        ui,
        p,
        providers.iter().filter(|entry| entry.enabled != Some(false)),
        |entry| is_cloud_provider(&entry.provider),
        |ui, entry| {
            provider_row(ui, &entry.provider, &provider_name(providers, &entry.provider), entry.error.is_none());
        },
    );
    if count == 0 {
        menu_message(ui, p, "No enabled providers");
    }
    picked
}

fn show_pills(ui: &mut Ui, p: &Palette, state: &mut AppState) {
    let use_subscriptions = state.use_builtin_subscriptions();
    let refreshing_usage = state.subscriptions_refreshing;
    let show_all_limits = state.config.show_all_usage_limits;
    // The daemon decides whether the login may use it once the chat has started.
    let request = |requested| DaybreakState { requested, blocked: None, pending: false, error: None };
    let daybreak = state.offers_daybreak_for_draft().then(|| state.new_workspace.daybreak.unwrap_or(true));
    let controls_key = state.new_workspace_controls_key();
    let draft_options_snapshot = state.new_workspace.provider_options.clone();
    let cached_controls = state.ensure_provider_controls_loaded(controls_key, &draft_options_snapshot);
    let (option_controls, effective_options) = match cached_controls {
        Some(c) if c.error.is_none() => {
            let mut merged = c.default_options;
            for (k, v) in &state.new_workspace.provider_options {
                if v.is_null() {
                    merged.remove(k);
                } else {
                    merged.insert(k.clone(), v.clone());
                }
            }
            (c.controls, merged)
        }
        _ => (Vec::new(), state.new_workspace.provider_options.clone()),
    };
    let profile_pill = profiles::draft_pill(state, p);
    let microvm = super::composer::draft_microvm(ui, state);
    let model_slot = crate::plugin_slots::items(&state.config, &state.aot_plugins, crate::plugin_slots::Slot::ModelSelector);
    let mut model_slot_event = None;
    let AppState { config, providers, new_workspace: draft, subscriptions, .. } = state;
    let entry = providers.iter().find(|e| e.provider == draft.provider);
    let models = entry.and_then(|e| e.models.as_deref()).unwrap_or(&[]);
    let selected_model = match draft.model.as_deref() {
        Some(id) => models.iter().find(|m| m.id == id),
        None => models.iter().find(|m| m.is_default == Some(true)),
    };
    let thinking_options = selected_model
        .and_then(|m| m.thinking_options.as_deref())
        .unwrap_or(&[]);
    let route_family = (use_subscriptions && subscriptions.show_composer_pill)
        .then(|| subscriptions.providers.get(&draft.provider))
        .flatten();
    let accounts: Vec<&SubscriptionAccount> = route_family
        .map(|family| {
            subscriptions
                .accounts
                .iter()
                .filter(|a| a.family == *family && a.selectable(subscriptions.auto_switch))
                .collect()
        })
        .unwrap_or_default();
    let pill = |icon, brand, text: String, tooltip: String| Pill {
        icon,
        brand,
        text: text.into(),
        tooltip,
        tint: None,
        gauge: None,
    };
    let mut pills = Vec::from(agent_pills(providers, &draft.provider, draft.model.as_deref()));
    let thinking_at = (!thinking_options.is_empty()).then(|| {
        let text = match draft.thinking_option_id.as_deref() {
            Some(id) => thinking_options
                .iter()
                .find(|o| o.id == id)
                .map_or_else(|| thinking_label(id), |o| o.label.clone()),
            None => "Default".to_owned(),
        };
        pills.push(pill(Icon::Brain, None, text.clone(), format!("Thinking: {text}")));
        pills.len() - 1
    });
    let modes = entry.and_then(|e| e.modes.as_deref()).unwrap_or(&[]);
    let selected_mode_id = draft
        .mode_id
        .as_deref()
        .or_else(|| entry.and_then(|e| e.default_mode_id.as_deref()))
        .map(str::to_owned);
    let mode_at = (!modes.is_empty()).then(|| {
        let pill = super::composer::permission_mode_pill(p, modes, selected_mode_id.as_deref());
        pills.push(Pill {
            text: std::borrow::Cow::Owned(pill.text.into_owned()),
            ..pill
        });
        pills.len() - 1
    });
    let resolved_model_id = selected_model
        .map(|m| m.id.as_str())
        .or(draft.model.as_deref())
        .unwrap_or("");
    let options_at = super::composer::options_menu_pill(
        p,
        &draft.provider,
        resolved_model_id,
        &option_controls,
        &effective_options,
    )
    .map(|pill| {
        pills.push(pill);
        pills.len() - 1
    });
    let chosen_account = match draft.subscription_account_id.as_deref() {
        Some(id) => accounts.iter().find(|a| a.id == id),
        None => route_family
            .and_then(|family| subscriptions.next_account.get(family).or_else(|| subscriptions.paced_next.get(family)))
            .and_then(|id| accounts.iter().find(|a| a.id == *id))
            .or_else(|| accounts.iter().find(|a| a.next_agent_until.is_some()))
            .or_else(|| accounts.iter().find(|a| a.is_default)),
    }
    .copied();
    let active_sub = chosen_account.filter(|a| !a.is_api());
    let used = active_sub.and_then(super::composer::current_usage);
    let account_at = (!accounts.is_empty()).then(|| {
        let base = chosen_account.map_or("Account", |a| a.label.as_str());
        let text = match used {
            Some(pct) => format!("{base} · {pct:.0}% used"),
            None => base.to_owned(),
        };
        let tooltip = match chosen_account {
            Some(acc) => format!("Account: {base}\n{}", account_tooltip(acc)),
            None => format!("Account: {base}"),
        };
        pills.push(Pill {
            icon: if chosen_account.is_some_and(SubscriptionAccount::is_api) { Icon::KeyRound } else { Icon::CircleUserRound },
            brand: None,
            text: text.into(),
            tooltip,
            tint: used.and_then(usage_tone).map(|tone| tone.color(p)),
            gauge: active_sub.and_then(|account| account_gauge(p, account)),
        });
        pills.len() - 1
    });
    let daybreak_at = daybreak.map(|is_on| {
        let text = if is_on { "Daybreak if allowed" } else { "Daybreak off" };
        let tip = if is_on {
            "The new Codex chat uses Daybreak if its login allows it (click to turn off)"
        } else {
            "The new Codex chat does not use Daybreak (click to turn on)"
        };
        let mut switch = pill(Icon::Sunrise, None, text.to_owned(), tip.to_owned());
        switch.tint = Some(if is_on { p.dot_running } else { p.status_danger });
        pills.push(switch);
        pills.len() - 1
    });
    let microvm_at = microvm.as_ref().map(|toggle| {
        pills.push(toggle.pill());
        pills.len() - 1
    });
    let profile_at = profile_pill.map(|pill| {
        pills.push(pill);
        pills.len() - 1
    });
    let limits_of = active_sub.filter(|_| show_all_limits);
    let (widths, account_colors) = super::composer::fit_account_pill(ui, p, &mut pills, account_at, limits_of);
    let style = |i: usize, menu_width: f32| SelectStyle {
        icon: Some(pills[i].icon),
        brand: pills[i].brand,
        gauge: pills[i].gauge,
        tooltip: &pills[i].tooltip,
        max_text_width: widths[i],
        menu_width,
        tint: pills[i].tint,
        ..Default::default()
    };
    let text = |i: usize| if widths[i] > 0.0 { pills[i].text.as_ref() } else { "" };

    let mut picked_model = None;
    let model_style = style(1, model_menu_width(ui, &draft.provider, models, true));
    let mut picked_provider = None;
    let mut picked_thinking: Option<Option<String>> = None;
    let mut picked_mode: Option<String> = None;
    let mut picked_option: Option<(String, String, serde_json::Value)> = None;
    let mut picked_account: Option<Option<String>> = None;
    let mut refresh_usage = false;
    let may_open_menu = ui.input(|i| {
        i.pointer.any_released()
            || i.key_pressed(egui::Key::Enter)
            || i.key_pressed(egui::Key::Space)
    });
    select(ui, p, "new_ws_provider", text(0), style(0, 260.0), |ui| {
        picked_provider = provider_menu(ui, p, providers, &draft.provider);
    });
    select(ui, p, "new_ws_model", text(1), model_style, |ui| {
        model_slot_event = crate::plugin_slots::show(ui, p, &model_slot);
        let below = if active_sub.is_some() { model_usage_row_height() } else { 0.0 };
        picked_model = model_menu(ui, p, &draft.provider, models, draft.model.as_deref(), true, below);
        if let Some(active) = active_sub {
            refresh_usage |=
                show_model_usage_submenu(ui, p, "new_ws_model_usage", active, refreshing_usage);
        }
    });
    if let Some(i) = thinking_at {
        let thinking_style = style(i, super::widgets::thinking_menu_width());
        select(ui, p, "new_ws_thinking", text(i), thinking_style, |ui| {
            let row = MenuRow {
                icon: Some(Icon::Undo2),
                label: "Default",
                selected: draft.thinking_option_id.is_none(),
                ..Default::default()
            };
            if menu_row(ui, p, row).clicked() {
                picked_thinking = Some(None);
            }
            let id = selected_model.map_or("", |m| m.id.as_str());
            let selected = draft.thinking_option_id.as_deref();
            if let Some(choice) = super::widgets::thinking_menu(ui, p, thinking_options, selected, &draft.provider, id) {
                picked_thinking = Some(Some(choice));
            }
        });
    }
    if let Some(i) = mode_at {
        let mut mode_style = style(i, 220.0);
        let mode_popup_id = ui.make_persistent_id("new_ws_mode");
        if egui::Popup::is_id_open(ui.ctx(), mode_popup_id) || may_open_menu {
            mode_style.menu_width = super::composer::permission_mode_menu_width(
                ui,
                &draft.provider,
                resolved_model_id,
                modes,
                220.0,
            );
        }
        select(ui, p, "new_ws_mode", text(i), mode_style, |ui| {
            if let Some(choice) = super::composer::permission_mode_menu_rows(
                ui,
                p,
                &draft.provider,
                resolved_model_id,
                modes,
                selected_mode_id.as_deref(),
            ) {
                picked_mode = Some(choice);
            }
        });
    }
    if let Some(i) = options_at
        && let Some(change) = super::composer::show_options_menu(
            ui,
            p,
            "new_ws_options",
            &draft.provider,
            resolved_model_id,
            &option_controls,
            &effective_options,
            &pills[i],
            widths[i],
            may_open_menu,
        )
    {
        picked_option = Some(change);
    }
    if let Some(i) = account_at {
        let details: Vec<_> = accounts.iter().map(|a| account_detail(a)).collect();
        let rows = accounts.iter().zip(&details);
        let mut width = menu_width(ui, rows.clone().map(|(a, d)| (&*a.label, &**d))) + 22.0;
        if active_sub.is_some() {
            width = width.max(USAGE_PANEL_WIDTH + 16.0);
        }
        let account_style = SelectStyle { colors: &account_colors, ..style(i, width) };
        select(ui, p, "new_ws_account", text(i), account_style, |ui| {
            if let Some(active) = active_sub {
                refresh_usage |=
                    show_subscription_usage_card(ui, p, active, refreshing_usage);
                menu_separator(ui, p);
            }
            let follows_default = draft.subscription_account_id.is_none();
            let row = MenuRow {
                icon: Some(Icon::Undo2),
                label: "Automatic",
                selected: follows_default,
                ..Default::default()
            };
            if menu_row(ui, p, row).clicked() {
                picked_account = Some(None);
            }
            menu_separator(ui, p);
            for (account, detail) in rows {
                let gauge = (!account.is_api()).then(|| account_gauge(p, account)).flatten();
                let summary = super::composer::picker_summary(account);
                let row = MenuRow {
                    icon: gauge.is_none().then_some(if account.is_api() { Icon::KeyRound } else { Icon::CircleUserRound }),
                    gauge,
                    label: &account.label,
                    detail: summary.as_deref().unwrap_or(detail),
                    usage_note: if summary.is_some() { detail } else { "" },
                    selected: draft.subscription_account_id.as_deref() == Some(account.id.as_str()),
                    ..Default::default()
                };
                if menu_row(ui, p, row).clicked() {
                    picked_account = Some(Some(account.id.clone()));
                }
            }
        });
    }
    if let (Some(i), Some(is_on)) = (daybreak_at, daybreak)
        && daybreak_pill(ui, p, &pills[i], widths[i], request(is_on)).clicked()
    {
        draft.daybreak = Some(!is_on);
    }
    let mut microvm_clicked = false;
    if let (Some(i), Some(toggle)) = (microvm_at, &microvm) {
        microvm_clicked = toggle.show(ui, p, &pills[i], widths[i]).clicked();
    }
    let mut controls_input_changed = false;
    // A profile's own choices come back without it.
    let in_draft = draft.profile.is_none();
    let mut last_pick = None;
    if let Some(model) = picked_model {
        draft.model = model.clone();
        draft.model_picked |= in_draft;
        last_pick = Some(LastPick::Model(model));
        draft.thinking_option_id = starting_thinking(config, providers, &draft.provider, draft.model.as_deref());
        draft.thinking_picked = false;
        controls_input_changed = true;
    }
    if let Some(thinking) = picked_thinking {
        draft.thinking_option_id = thinking.clone();
        draft.thinking_picked |= in_draft;
        last_pick = Some(LastPick::Thinking(thinking));
        controls_input_changed = true;
    }
    if let Some(mode_id) = picked_mode {
        draft.mode_id = Some(mode_id.clone());
        draft.mode_picked |= in_draft;
        last_pick = Some(LastPick::Mode(mode_id));
        controls_input_changed = true;
    }
    if let Some((key, _, value)) = picked_option {
        if value.is_null() {
            draft.provider_options.remove(&key);
        } else {
            draft.provider_options.insert(key.clone(), value.clone());
        }
        draft.options_picked |= in_draft;
        last_pick = Some(LastPick::Option(key, value));
    }
    if let Some(account) = picked_account {
        draft.subscription_account_id = account;
    }
    if let Some(provider) = picked_provider {
        draft.use_provider(provider);
        state.restore_last_picks();
        controls_input_changed = true;
    } else if let Some(pick) = last_pick {
        let provider = draft.provider.clone();
        state.remember_pick(&provider, pick);
    }
    if let Some(i) = profile_at {
        let mut picked = None;
        let style = SelectStyle { inner_scroll: true, ..style(i, 380.0) };
        select(ui, p, "new_agent_profile", text(i), style, |ui| {
            picked = profiles::profile_menu(ui, state, p, None);
        });
        match picked {
            Some(Pick::Profile(id)) => { state.select_profile(&id); }
            Some(Pick::Clear) => {
                state.new_workspace.clear_profile();
                state.restore_last_picks();
            }
            Some(Pick::Manage) => profiles::manage(state),
            None => {}
        }
    }
    if microvm_clicked && let Some(toggle) = microvm {
        toggle.click(state);
    }
    if controls_input_changed {
        state.reconcile_draft_options_if_cached(&option_controls);
        let next_key = state.new_workspace_controls_key();
        let next_opts = state.new_workspace.provider_options.clone();
        state.ensure_provider_controls_loaded(next_key, &next_opts);
    }
    if let Some((plugin, event)) = model_slot_event {
        state.dispatch_aot_event(&plugin, &event, ui.ctx());
    }
    if refresh_usage {
        state.refresh_subscriptions_usage();
        ui.ctx().request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::{folder_name, provider_menu, short_path};
    use crate::protocol::ProviderSnapshotEntry;

    #[test]
    fn provider_menu_puts_cloud_providers_last_below_a_line() {
        // Menu texts top-to-bottom ("-" = divider).
        let rows = |ids: &[&str]| {
            let (ctx, state) = crate::ui::tests::test_ctx_and_state();
            let entry = |id: &&str| ProviderSnapshotEntry {
                provider: (*id).into(),
                label: Some((*id).into()),
                ..Default::default()
            };
            let providers: Vec<_> = ids.iter().map(entry).collect();
            let mut output = ctx.run_ui(Default::default(), |ui| {
                provider_menu(ui, &state.palette, &providers, "");
            });
            output.textures_delta.clear();
            let mut rows: Vec<_> = output
                .shapes
                .iter()
                .filter_map(|item| match &item.shape {
                    egui::Shape::Text(text) => Some((text.pos.y, text.galley.text().to_owned())),
                    egui::Shape::LineSegment { points, .. } => Some((points[0].y, "-".to_owned())),
                    _ => None,
                })
                .collect();
            rows.sort_by(|a, b| a.0.total_cmp(&b.0));
            rows.into_iter().map(|(_, text)| text).collect::<Vec<_>>()
        };
        assert_eq!(rows(&["a-cloud", "b", "c-cloud", "d"]), ["b", "d", "-", "a-cloud", "c-cloud"]);
        assert_eq!(rows(&["b", "d"]), ["b", "d"]);
        assert_eq!(rows(&["a-cloud"]), ["a-cloud"]);
    }

    #[test]
    fn folder_name_is_the_last_part_of_the_path() {
        assert_eq!(folder_name("/home/u/acme-web"), "acme-web");
        assert_eq!(folder_name(" ~/acme-web/ "), "acme-web");
        assert_eq!(folder_name("/"), "/");
        assert_eq!(folder_name(" "), "");
    }

    #[test]
    fn short_path_keeps_the_last_folders() {
        assert_eq!(short_path("~/work/acme-web", 15), "~/work/acme-web");
        assert_eq!(short_path("~/work/acme-web/services", 20), "…/acme-web/services");
        assert_eq!(short_path("~/work/acme-web", 5), "…/acme-web");
        assert_eq!(short_path("acme-web", 5), "acme-web");
    }

    #[test]
    fn new_workspace_renders_mode_selector_and_updates_draft_mode_id() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        let modes: Vec<crate::protocol::AgentMode> = serde_json::from_value(serde_json::json!([
            { "id": "default", "label": "Default", "description": "Ask first", "icon": "Shield", "permissionTier": "safe" },
            { "id": "plan", "label": "Plan", "description": "Plan before acting", "icon": "ShieldEllipsis", "permissionTier": "safe" },
            { "id": "full-access", "label": "Full access", "description": "No prompts", "icon": "ShieldOff", "permissionTier": "dangerous", "colorTier": "dangerous", "isUnattended": true }
        ]))
        .unwrap();
        state.providers = vec![ProviderSnapshotEntry {
            provider: "antigravity".into(),
            label: Some("Antigravity".into()),
            enabled: Some(true),
            default_mode_id: Some("full-access".into()),
            modes: Some(modes),
            ..Default::default()
        }];
        state.new_workspace.provider = "antigravity".into();
        state.new_workspace.mode_id = None;

        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::new(960.0, 400.0));
        let run = |ctx: &egui::Context, state: &mut crate::state::AppState, events: Vec<egui::Event>| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ui| {
                    super::show_pills(ui, &state.palette.clone(), state);
                },
            );
            out.textures_delta.clear();
            out
        };
        let _ = run(&ctx, &mut state, Vec::new());
        let out = run(&ctx, &mut state, Vec::new());
        let pill_pos = out
            .shapes
            .iter()
            .find_map(|item| match &item.shape {
                egui::Shape::Text(text) if text.galley.text() == "Full access" => {
                    Some(text.pos + text.galley.size() * 0.5)
                }
                _ => None,
            })
            .expect("NewWorkspace should render default mode pill");

        let click = |ctx: &egui::Context, state: &mut crate::state::AppState, pos: egui::Pos2| {
            let _ = run(
                ctx,
                state,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
            run(
                ctx,
                state,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: false,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            )
        };

        let _ = click(&ctx, &mut state, pill_pos);
        let menu = run(&ctx, &mut state, Vec::new());
        let plan_pos = menu
            .shapes
            .iter()
            .find_map(|item| match &item.shape {
                egui::Shape::Text(text) if text.galley.text() == "Plan" => {
                    Some(text.pos + text.galley.size() * 0.5)
                }
                _ => None,
            })
            .expect("NewWorkspace mode menu should list Plan");
        let _ = click(&ctx, &mut state, plan_pos);
        assert_eq!(state.new_workspace.mode_id.as_deref(), Some("plan"));
    }

    #[test]
    fn new_workspace_folds_provider_options_into_single_menu_and_updates_draft() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let (event_tx, event_rx) = crossbeam_channel::unbounded();
        state.client = Some(crate::client::DaemonClientHandle { cmd_tx, event_rx });
        let mut info = crate::protocol::ServerInfo::default();
        info.features.provider_option_controls = true;
        state.connection = crate::state::ConnectionState::Connected(info);
        state.providers = vec![
            ProviderSnapshotEntry {
                provider: "claude".into(),
                label: Some("Claude".into()),
                enabled: Some(true),
                models: Some(vec![serde_json::from_value(serde_json::json!({
                    "provider": "claude",
                    "id": "claude-opus-5-5",
                    "label": "Claude Opus 5.5"
                }))
                .unwrap()]),
                ..Default::default()
            },
            ProviderSnapshotEntry {
                provider: "pi".into(),
                label: Some("Pi".into()),
                enabled: Some(true),
                ..Default::default()
            },
        ];
        state.new_workspace.provider = "claude".into();
        state.new_workspace.model = Some("claude-opus-5-5".into());
        let controls: Vec<crate::protocol::AgentOptionControl> = serde_json::from_value(serde_json::json!([
            { "type": "toggle", "key": "fast_mode", "label": "Fast", "icon": "zap" },
            { "type": "toggle", "key": "ultracode", "label": "Ultracode", "description": "Plan workflows", "icon": "Workflow" }
        ]))
        .unwrap();
        let key = state.new_workspace_controls_key();
        event_tx
            .send(crate::client::DaemonEvent::ProviderControlsLoaded {
                key,
                controls,
                options: serde_json::json!({ "fast_mode": false, "ultracode": false })
                    .as_object()
                    .unwrap()
                    .clone(),
                error: None,
            })
            .unwrap();
        state.drain_daemon_events(&ctx);

        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::new(960.0, 400.0));
        let run = |ctx: &egui::Context, state: &mut crate::state::AppState, events: Vec<egui::Event>| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ui| {
                    super::show_pills(ui, &state.palette.clone(), state);
                },
            );
            out.textures_delta.clear();
            out
        };
        let click = |ctx: &egui::Context, state: &mut crate::state::AppState, pos: egui::Pos2| {
            let _ = run(
                ctx,
                state,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
            run(
                ctx,
                state,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: false,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            )
        };
        let find_text = |out: &egui::FullOutput, label: &str| {
            out.shapes.iter().find_map(|item| match &item.shape {
                egui::Shape::Text(text) if text.galley.text() == label => {
                    Some(text.pos + text.galley.size() * 0.5)
                }
                _ => None,
            })
        };

        let _ = run(&ctx, &mut state, Vec::new());
        let out = run(&ctx, &mut state, Vec::new());
        let options_pos = find_text(&out, "Options").expect("NewWorkspace should show Options pill");
        assert!(find_text(&out, "Fast").is_none());
        assert!(find_text(&out, "Ultracode").is_none());

        // Open Options menu and toggle Ultracode then Fast without closing between toggles.
        let _ = click(&ctx, &mut state, options_pos);
        let menu = run(&ctx, &mut state, Vec::new());
        let ultra_pos = find_text(&menu, "Ultracode").expect("Ultracode toggle row");
        let _ = click(&ctx, &mut state, ultra_pos);
        assert_eq!(state.new_workspace.provider_options.get("ultracode"), Some(&serde_json::json!(true)));
        let menu2 = run(&ctx, &mut state, Vec::new());
        assert!(find_text(&menu2, "Options · 1").is_some());
        let fast_pos = find_text(&menu2, "Fast").expect("Fast toggle row stays visible");
        let _ = click(&ctx, &mut state, fast_pos);
        assert_eq!(state.new_workspace.provider_options.get("fast_mode"), Some(&serde_json::json!(true)));
        let menu3 = run(&ctx, &mut state, Vec::new());
        assert!(find_text(&menu3, "Options · 2").is_some());

        // Switching to a provider with no controls hides the Options pill.
        state.new_workspace.provider = "pi".into();
        state.new_workspace.model = None;
        state.new_workspace.provider_options.clear();
        let pi_key = state.new_workspace_controls_key();
        event_tx
            .send(crate::client::DaemonEvent::ProviderControlsLoaded {
                key: pi_key,
                controls: Vec::new(),
                options: serde_json::Map::new(),
                error: None,
            })
            .unwrap();
        state.drain_daemon_events(&ctx);
        let pi_out = run(&ctx, &mut state, Vec::new());
        assert!(
            pi_out.shapes.iter().all(|item| match &item.shape {
                egui::Shape::Text(t) => !t.galley.text().starts_with("Options"),
                _ => true,
            }),
            "NewWorkspace must hide Options pill when provider has no extra options"
        );
    }

    #[test]
    fn new_workspace_account_pill_lists_all_limits_when_asked_to() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        ctx.enable_accesskit();
        state.providers = vec![ProviderSnapshotEntry { provider: "codex".into(), enabled: Some(true), ..Default::default() }];
        state.new_workspace.provider = "codex".into();
        state.subscriptions = serde_json::from_value(serde_json::json!({
            "providers": {"codex": "codex"},
            "accounts": [{
                "id": "a", "family": "codex", "label": "Work", "status": "ready", "isDefault": true,
                "usage": {"windows": [{"id": "five_hour", "usedPercent": 12}, {"id": "seven_day", "usedPercent": 40}]}
            }]
        })).unwrap();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::new(960.0, 400.0));
        for (on, expected) in [(false, "Work · 40% used"), (true, "Work 5h 12% | 7d 40%")] {
            state.config.show_all_usage_limits = on;
            let input = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| super::show_pills(ui, &state.palette.clone(), &mut state));
            out.textures_delta.clear();
            let texts: Vec<_> = out.shapes.iter().filter_map(|item| match &item.shape {
                egui::Shape::Text(text) => Some(text.galley.text()),
                _ => None,
            }).collect();
            assert!(texts.contains(&expected), "{expected}: {texts:?}");
            let tree = out.platform_output.accesskit_update.expect("accesskit");
            let has_all = tree.nodes.iter().any(|(_, n)| n.label().is_some_and(|l| l.contains("Used: 5h 12% | 7d 40%")));
            assert_eq!(has_all, on, "the spoken name says what the figures mean");
        }
    }
}
