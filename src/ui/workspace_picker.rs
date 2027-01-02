//! Workspace destinations for new runs, rounds and scheduled agents.

use super::widgets::{
    ProjectMark, SelectStyle, menu_message, paint_hover, paint_icon, paint_path, paint_selection,
    paint_status_indicator, paint_truncated_text, search_field, select, selected_fill, tooltip,
};
use super::{workspace_project_icon, workspace_project_name, write_workspace_short_label};
use crate::icons::Icon;
use crate::protocol::{AgentStatus, WorkspaceDescriptor};
use crate::sidebar_tree::SidebarTree;
use crate::state::AppState;
use crate::theme::{Palette, ui_font, ui_row};
use egui::{CornerRadius, Key, Modifiers, Role, Sense, Stroke, StrokeKind, Ui, WidgetInfo, pos2, vec2};
use fastframe_fonts::Weight;
use std::collections::HashSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Workspace(Option<&'static str>),
    Directory,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Row {
    Section(&'static str),
    Project(u8),
    Workspace(String),
    Root(String),
    Clear(&'static str),
}

impl Row {
    fn selectable(&self) -> bool {
        !matches!(self, Self::Section(_) | Self::Project(_))
    }

    fn workspace<'a>(&self, state: &'a AppState) -> Option<&'a WorkspaceDescriptor> {
        match self {
            Self::Workspace(id) => state.workspaces.get(id),
            _ => None,
        }
    }

    fn mark<'a>(&self, state: &'a AppState) -> Option<ProjectMark<'a>> {
        match self {
            Self::Root(id) => {
                let project = state.projects.get(id)?;
                Some(ProjectMark {
                    name: project.effective_name(),
                    image: state.project_icon_for_project_id(id),
                })
            }
            _ => {
                let ws = self.workspace(state)?;
                Some(ProjectMark {
                    name: workspace_project_name(state, ws),
                    image: workspace_project_icon(state, ws),
                })
            }
        }
    }

    fn directory<'a>(&self, state: &'a AppState) -> Option<&'a str> {
        match self {
            Self::Root(id) => Some(&state.projects.get(id)?.project_root_path),
            _ => Some(self.workspace(state)?.directory()),
        }
    }

    fn kind(&self, state: &AppState) -> Icon {
        if self.workspace(state).is_some_and(WorkspaceDescriptor::is_worktree) {
            Icon::GitBranch
        } else {
            Icon::Folder
        }
    }
}

fn rows(state: &AppState, mode: Mode, query: &str) -> Vec<Row> {
    let words: Vec<_> = query.split_whitespace().map(str::to_lowercase).collect();
    let matches = |fields: &[&str]| {
        if words.is_empty() {
            return true;
        }
        let text = fields.join("\n").to_lowercase();
        words.iter().all(|word| text.contains(word))
    };
    let eligible = |id: &str| {
        state.workspaces.get(id).is_some_and(|ws| {
            !ws.directory().is_empty()
                && matches(&[
                    workspace_project_name(state, ws),
                    ws.display_name(),
                    &ws.name,
                    ws.branch.as_deref().unwrap_or_default(),
                    ws.directory(),
                ])
        })
    };
    let mut rows = Vec::new();
    if let Mode::Workspace(Some(label)) = mode
        && matches(&[label])
    {
        rows.push(Row::Clear(label));
    }
    let mut pinned = false;
    for id in &state.sorted_workspace_ids {
        if state.workspace_is_pinned(id) && eligible(id) {
            if !pinned {
                rows.push(Row::Section("Pinned"));
                pinned = true;
            }
            rows.push(Row::Workspace(id.clone()));
        }
    }
    let groups = SidebarTree::workspace_projects(state, eligible, false, state.use_builtin_nested_workspaces());
    for (index, depth) in groups.ordered_nodes {
        rows.push(Row::Project(depth));
        rows.extend(
            groups.projects[index]
                .item_ids
                .iter()
                .map(|id| Row::Workspace((*id).clone())),
        );
    }
    if !groups.unowned.is_empty() {
        rows.push(Row::Section("Other workspaces"));
        rows.extend(groups.unowned.into_iter().cloned().map(Row::Workspace));
    }
    // Schedules also accept project roots with no corresponding workspace.
    if mode == Mode::Directory {
        let known: HashSet<_> = state.workspaces.values().map(WorkspaceDescriptor::directory).collect();
        let mut roots: Vec<_> = state
            .projects
            .values()
            .filter(|p| {
                let root = p.project_root_path.as_str();
                !root.is_empty() && !known.contains(root) && matches(&[p.effective_name(), root])
            })
            .collect();
        roots.sort_by_cached_key(|p| p.effective_name().to_lowercase());
        if !roots.is_empty() {
            rows.push(Row::Section("Project folders"));
            rows.extend(roots.into_iter().map(|p| Row::Root(p.project_id.clone())));
        }
    }
    rows
}

#[derive(Clone, Default)]
struct List {
    query: String,
    key: Option<(u64, bool, Mode)>,
    rows: Vec<Row>,
    cursor: usize,
    offset: f32,
    full_count: usize,
}

impl List {
    fn refresh(&mut self, state: &AppState, mode: Mode, current: Option<&Row>, changed: bool) -> bool {
        let key = (state.workspaces_version, state.use_builtin_nested_workspaces(), mode);
        if !changed && self.key == Some(key) {
            return false;
        }
        let previous = self.rows.get(self.cursor).or(current);
        let next = rows(state, mode, &self.query);
        self.cursor = previous
            .filter(|_| !changed)
            .and_then(|row| next.iter().position(|r| r == row))
            .or_else(|| next.iter().position(Row::selectable))
            .unwrap_or_default();
        if self.query.is_empty() {
            self.full_count = next.len();
        }
        self.rows = next;
        self.key = Some(key);
        true
    }

    fn step(&mut self, down: bool) {
        self.step_by(down, 1);
    }

    fn step_by(&mut self, down: bool, count: usize) {
        let mut i = self.cursor;
        let mut remaining = count;
        while remaining > 0 {
            let Some(next) = i.checked_add_signed(if down { 1 } else { -1 }) else {
                break;
            };
            let Some(row) = self.rows.get(next) else { break };
            if row.selectable() {
                self.cursor = next;
                remaining -= 1;
            }
            i = next;
        }
    }
}

/// Returns whether the user picked a destination. An optional first row clears the selection.
pub(super) fn show(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    id: &str,
    width: f32,
    selected: &mut Option<String>,
    empty: Option<&'static str>,
) -> bool {
    let current = selected.clone().map(Row::Workspace).or_else(|| empty.map(Row::Clear));
    match picker(ui, state, p, id, width, Mode::Workspace(empty), current.as_ref()) {
        Some(Row::Workspace(id)) => *selected = Some(id),
        Some(Row::Clear(_)) => *selected = None,
        _ => return false,
    }
    true
}

#[derive(Clone, Default)]
struct DirectorySelection {
    version: Option<u64>,
    path: String,
    row: Option<Row>,
    #[cfg(test)]
    lookups: usize,
}

impl DirectorySelection {
    fn resolve(&mut self, state: &AppState, cwd: &str) -> Option<&Row> {
        if self.version != Some(state.workspaces_version) || self.path != cwd {
            #[cfg(test)]
            {
                self.lookups += 1;
            }
            self.version = Some(state.workspaces_version);
            cwd.clone_into(&mut self.path);
            self.row = state
                .sorted_workspace_ids
                .iter()
                .find(|id| {
                    state
                        .workspaces
                        .get(*id)
                        .is_some_and(|ws| !cwd.is_empty() && ws.directory() == cwd)
                })
                .cloned()
                .map(Row::Workspace)
                .or_else(|| {
                    state
                        .project_by_root
                        .get(cwd.trim_end_matches('/'))
                        .cloned()
                        .map(Row::Root)
                });
        }
        self.row.as_ref()
    }
}

pub(super) fn directory(ui: &mut Ui, state: &AppState, p: &Palette, id: &str, width: f32, cwd: &mut String) {
    let key = ui.make_persistent_id((id, "directory"));
    let mut selection = ui
        .data_mut(|data| data.remove_temp::<DirectorySelection>(key))
        .unwrap_or_default();
    let current = selection.resolve(state, cwd);
    if let Some(row) = picker(ui, state, p, id, width, Mode::Directory, current)
        && let Some(path) = row.directory(state)
    {
        path.clone_into(cwd);
    }
    ui.data_mut(|data| data.insert_temp(key, selection));
}

fn companion(p: &Palette, mark: ProjectMark<'_>, kind: Icon) -> Option<Icon> {
    // The Windows 2000 project fallback is itself a folder.
    if p.win2k && mark.image.is_none() && matches!(kind, Icon::Folder) {
        None
    } else {
        Some(kind)
    }
}

fn picker(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    id: &str,
    width: f32,
    mode: Mode,
    current: Option<&Row>,
) -> Option<Row> {
    let project = current.and_then(|row| row.mark(state));
    let mut label = String::new();
    if let Some(ws) = current.and_then(|row| row.workspace(state)) {
        write_workspace_short_label(state, ws, &mut label);
    } else if let Some(mark) = project {
        label.push_str(mark.name);
    } else if let Some(Row::Clear(text)) = current {
        label.push_str(text);
    } else {
        label.push_str("Choose a workspace");
    }
    let style = SelectStyle {
        width: Some(width),
        menu_width: ui_row(420.0).min((ui.ctx().viewport_rect().width() - 24.0).max(160.0)),
        inner_scroll: true,
        project,
        companion: current
            .zip(project)
            .and_then(|(row, mark)| companion(p, mark, row.kind(state))),
        icon: project.is_none().then_some(Icon::Folder),
        tooltip: &label,
        ..Default::default()
    };
    let mut picked = None;
    let popup = ui.make_persistent_id(id);
    let opening = !egui::Popup::is_id_open(ui.ctx(), popup);
    let escape_pressed = !opening && ui.input(|i| i.key_pressed(Key::Escape));
    let key = popup.with("workspace-list");
    let response = select(ui, p, id, &label, style, |ui| {
        let p = &p.on_own_surface();
        let mut list = ui
            .data_mut(|d| d.remove_temp::<List>(key))
            .filter(|_| !opening)
            .unwrap_or_default();
        let opened = list.key.is_none();
        let (up, down, page_up, page_down, enter) = if opened {
            (false, false, false, false, false)
        } else {
            ui.input_mut(|i| {
                let mut take = |key| i.consume_key(Modifiers::NONE, key);
                (
                    take(Key::ArrowUp),
                    take(Key::ArrowDown),
                    take(Key::PageUp),
                    take(Key::PageDown),
                    take(Key::Enter),
                )
            })
        };
        let navigated = up || down || page_up || page_down;
        ui.add_space(4.0);
        let field = search_field(
            ui,
            p,
            "search",
            &mut list.query,
            "Search workspaces, projects, branches or paths",
            ui.available_width(),
        );
        if opened || field.changed() || navigated {
            field.request_focus();
        }
        ui.add_space(5.0);
        list.refresh(state, mode, current, field.changed());
        if down || up {
            list.step(down);
        } else if page_down || page_up {
            list.step_by(page_down, 6);
        }
        let height = ui_row(46.0);
        let limit = ui.available_height().max(height);
        // Keep the search field in place when an upward-opening list gets shorter.
        let space = limit.min(list.full_count.max(1) as f32 * height);
        ui.set_min_height(space);
        if list.rows.is_empty() {
            let empty_msg = if list.query.trim().is_empty() {
                "No workspaces yet"
            } else {
                "No matching workspaces"
            };
            menu_message(ui, p, empty_msg);
        } else {
            let mut area = egui::ScrollArea::vertical()
                .max_height(limit)
                .min_scrolled_height(height)
                .auto_shrink([false, true]);
            if opened || field.changed() || navigated {
                let first_selectable = list.rows.iter().position(Row::selectable);
                let top = if first_selectable == Some(list.cursor) {
                    0.0
                } else {
                    list.cursor as f32 * height
                };
                let bottom = (list.cursor + 1) as f32 * height;
                let offset = if opened || field.changed() { 0.0 } else { list.offset };
                let start = (bottom - limit).max(0.0);
                area = area.vertical_scroll_offset(offset.clamp(start, top));
            }
            let shown = area.show_rows(ui, height, list.rows.len(), |ui, visible| {
                for i in visible {
                    #[cfg(test)]
                    tests::VISITS.set(tests::VISITS.get() + 1);
                    let row = &list.rows[i];
                    if row.selectable() {
                        let selected = Some(row) == current;
                        if option(ui, state, p, row, selected, list.cursor == i, height) {
                            picked = Some(row.clone());
                        }
                    } else if let Some(next) = list.rows.get(i + 1) {
                        header(ui, state, p, row, next, height);
                    }
                }
            });
            list.offset = shown.state.clamped_offset().y;
            if enter {
                picked = list.rows.get(list.cursor).filter(|r| r.selectable()).cloned();
            }
        }
        if picked.is_some() {
            ui.close();
        } else {
            ui.data_mut(|d| d.insert_temp(key, list));
        }
    });
    let closed_now = !opening && !egui::Popup::is_id_open(ui.ctx(), popup);
    if closed_now {
        ui.data_mut(|d| d.remove::<List>(key));
    }
    if picked.is_some() || (closed_now && escape_pressed) {
        response.request_focus();
    }
    picked
}

fn header(ui: &mut Ui, state: &AppState, p: &Palette, row: &Row, first: &Row, height: f32) {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    let cy = rect.center().y;
    let mut x = rect.left() + 19.0;
    let title = match row {
        Row::Section(title) => {
            let icon = if *title == "Pinned" { Icon::Pin } else { Icon::Folder };
            paint_icon(ui, icon, pos2(x, cy), 15.0, p.foreground_muted);
            *title
        }
        Row::Project(depth) => {
            let Some(project) = first.mark(state) else { return };
            x += f32::from((*depth).min(5)) * 12.0;
            project.paint(ui, pos2(x, cy));
            if let Some(icon) = companion(p, project, Icon::Folder) {
                x += 22.0;
                paint_icon(ui, icon, pos2(x, cy), 14.0, p.foreground_muted);
            }
            project.name
        }
        _ => return,
    };
    let left = x + 16.0;
    let used = paint_truncated_text(
        ui.painter(),
        left,
        cy,
        (rect.right() - left - 12.0).max(0.0),
        title,
        ui_font(Weight::SemiBold, 13.0),
        p.foreground,
    );
    let end = rect.right() - 12.0;
    if left + used + 20.0 < end {
        ui.painter()
            .hline(left + used + 12.0..=end, cy, Stroke::new(1.0, p.border));
    }
    response.widget_info(|| WidgetInfo::labeled(Role::Label, ui.is_enabled(), title));
}

fn option(
    ui: &mut Ui,
    state: &AppState,
    palette: &Palette,
    row: &Row,
    selected: bool,
    cursor: bool,
    height: f32,
) -> bool {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click());
    crate::render_cache::record_widget(&resp);
    let rect = rect.shrink(1.0);
    let radius = if palette.macos9 || palette.win2k || palette.nextstep {
        CornerRadius::ZERO
    } else if palette.winxp {
        CornerRadius::same(3)
    } else {
        CornerRadius::same(5)
    };
    let classic_hot = palette.classic_controls() && resp.hovered();
    if selected {
        paint_selection(ui.painter(), palette, rect, radius.nw, selected_fill(palette));
    } else if classic_hot {
        ui.painter().rect_filled(rect, radius, selected_fill(palette));
    }
    if !classic_hot {
        paint_hover(ui, palette, resp.id, rect, radius, resp.hovered());
    }
    let p = &if selected || classic_hot { palette.on_selection() } else { *palette };
    if cursor || resp.has_focus() {
        ui.painter()
            .rect_stroke(rect, radius, Stroke::new(1.0, p.border_focus), StrokeKind::Inside);
    }
    let cy = rect.center().y;
    let left = rect.left() + 12.0;
    let mut right = rect.right() - 12.0;
    if selected {
        paint_icon(ui, Icon::Check, pos2(right - 8.0, cy), 16.0, p.foreground);
        right -= 24.0;
    }
    let ws = row.workspace(state);
    let pinned = ws.is_some_and(|ws| state.workspace_is_pinned(&ws.id));
    let running = ws.is_some_and(|ws| state.workspace_status(&ws.id) == AgentStatus::Running);
    let active = ws.is_some_and(|ws| state.selected_workspace_id.as_ref() == Some(&ws.id));
    if pinned {
        paint_icon(ui, Icon::Pin, pos2(right - 7.0, cy), 13.0, p.foreground_muted);
        right -= 21.0;
    }
    if running && (p.has_shaped_states() || p.high_contrast) {
        paint_status_indicator(ui.painter(), pos2(right - 6.0, cy), AgentStatus::Running, p, state.anim_time());
        right -= 18.0;
    } else if running || active {
        ui.painter().circle_filled(
            pos2(right - 4.0, cy),
            3.5,
            if running { p.dot_running } else { p.foreground },
        );
        right -= 16.0;
    }
    let project = row.mark(state);
    let name = match row {
        Row::Clear(label) => *label,
        _ => ws
            .map(|ws| ws.sidebar_name(state.config.workspace_names))
            .or_else(|| project.map(|mark| mark.name))
            .unwrap_or_default(),
    };
    let path = row.directory(state).unwrap_or_default();
    let mut x = left;
    if let Some(mark) = project {
        mark.paint(ui, pos2(left + 8.0, cy));
        x += 26.0;
        if let Some(icon) = companion(p, mark, row.kind(state)) {
            paint_icon(ui, icon, pos2(left + 30.0, cy), 15.0, p.foreground_muted);
            x += 22.0;
        }
        let branch = ws
            .and_then(|ws| ws.branch.as_deref())
            .filter(|b| !b.is_empty() && !b.eq_ignore_ascii_case(name));
        let y = cy + height * 0.205;
        let font = ui_font(Weight::Regular, 12.0);
        let text_room = (right - x).max(0.0);
        if let Some(detail) = pinned.then_some(mark.name).or(branch) {
            paint_truncated_text(ui.painter(), x, y, text_room, detail, font, p.foreground_muted);
        } else {
            paint_path(ui.painter(), x, y, text_room, path, font, p.foreground_muted);
        }
    }
    let y = if project.is_some() { cy - height * 0.19 } else { cy };
    paint_truncated_text(
        ui.painter(),
        x,
        y,
        (right - x).max(0.0),
        name,
        ui_font(Weight::Medium, 14.0),
        p.foreground,
    );
    resp.widget_info(|| {
        let mut spoken = name.to_owned();
        if let Some(mark) = project {
            spoken.push_str(", ");
            spoken.push_str(mark.name);
            spoken.push_str(if ws.is_some_and(WorkspaceDescriptor::is_worktree) {
                ", worktree"
            } else {
                ", folder"
            });
        }
        if pinned {
            spoken.push_str(", pinned");
        }
        if running {
            spoken.push_str(", running");
        }
        if active {
            spoken.push_str(", active workspace");
        }
        WidgetInfo::selected(Role::Button, ui.is_enabled(), selected, spoken)
    });
    tooltip(resp, palette, path, None).clicked()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{SidebarSort, WorkspaceNames};
    use crate::protocol::ProjectDescriptor;
    use crate::ui::tests::{key_press, test_ctx_and_state};
    use egui::{Event, Popup, RawInput, Rect};
    use std::cell::Cell;

    thread_local! {
        pub(super) static VISITS: Cell<usize> = const { Cell::new(0) };
    }

    const MODE: Mode = Mode::Workspace(None);
    #[test]
    fn missing_icon_uses_the_nearest_parent_project_with_an_image() {
        let mut state = sample();
        for (root, id) in [("/app", "app"), ("/app/ui", "ui"), ("/app/ui/tree", "tree")] {
            state.project_by_root.insert(root.into(), id.into());
            if id != "tree" {
                state.project_icons.insert(id.into(), (id.into(), Default::default()));
            }
        }
        let image = |path: &str| state.project_icon_for_cwd(path).map(|(uri, _)| uri.as_str());
        assert_eq!(image("/app/ui/"), Some("ui"));
        assert_eq!(image("/app/ui/tree/sub"), Some("ui"));
        assert_eq!(image("/app/ui-2"), Some("app"));
        assert_eq!(image("/apple"), None);
    }

    fn add(state: &mut AppState, id: &str, project: &str, title: &str, branch: &str) {
        let ws = WorkspaceDescriptor {
            id: id.into(),
            project_id: Some(project.into()),
            project_display_name: Some(project.into()),
            name: title.into(),
            branch: Some(branch.into()),
            workspace_directory: Some(format!("/src/{id}")),
            ..Default::default()
        };
        state.workspaces.insert(id.into(), ws);
    }

    fn sample() -> AppState {
        let (_, mut state) = test_ctx_and_state();
        state.config.sidebar_sort = SidebarSort::AlphabeticalAsc;
        state.config.workspace_names = WorkspaceNames::Title;
        add(&mut state, "p", "Zulu", "Notes", "doc");
        add(&mut state, "one", "Atlas", "Settings", "alpha");
        add(&mut state, "two", "Atlas", "Reports", "zebra");
        add(&mut state, "three", "Zulu", "About", "beta");
        state.pinned_ids.insert("p".into());
        state.rebuild_sorted_workspaces();
        state
    }

    fn ws(id: &str) -> Row {
        Row::Workspace(id.into())
    }

    #[test]
    fn pins_once_then_sidebar_projects_and_workspace_order() {
        let mut state = sample();
        assert_eq!(
            rows(&state, MODE, ""),
            [
                Row::Section("Pinned"),
                ws("p"),
                Row::Project(0),
                ws("two"),
                ws("one"),
                Row::Project(0),
                ws("three")
            ]
        );
        state.config.workspace_names = WorkspaceNames::Branch;
        state.rebuild_sorted_workspaces();
        assert_eq!(&rows(&state, MODE, "")[3..5], [ws("one"), ws("two")]);
        state.config.sidebar_sort = SidebarSort::AlphabeticalDesc;
        state.rebuild_sorted_workspaces();
        assert_eq!(&rows(&state, MODE, "")[3..5], [ws("two"), ws("one")]);
    }

    #[test]
    fn search_combines_project_title_branch_and_path_without_orphan_headers() {
        let mut state = sample();
        state.projects.insert(
            "Atlas".into(),
            ProjectDescriptor {
                project_id: "Atlas".into(),
                project_custom_name: Some("Équipe".into()),
                ..Default::default()
            },
        );
        assert_eq!(
            rows(&state, MODE, "ÉQUIP rep zeb /SRC/TW"),
            [Row::Project(0), ws("two")]
        );
        assert!(rows(&state, MODE, "unknown").is_empty());
        state.workspaces.get_mut("p").unwrap().workspace_directory = None;
        assert!(rows(&state, MODE, "Notes").is_empty());
        assert_eq!(rows(&state, Mode::Workspace(Some("None")), "")[0], Row::Clear("None"));
    }

    #[test]
    fn schedules_keep_project_roots_without_duplicating_checkouts() {
        let mut state = sample();
        for (id, path) in [("Atlas", "/src/one"), ("Solo", "/src/solo")] {
            state.projects.insert(
                id.into(),
                ProjectDescriptor {
                    project_id: id.into(),
                    project_root_path: path.into(),
                    project_display_name: id.into(),
                    ..Default::default()
                },
            );
        }
        let options = rows(&state, Mode::Directory, "");
        assert_eq!(
            options
                .iter()
                .filter(|r| r.directory(&state) == Some("/src/one"))
                .count(),
            1
        );
        assert_eq!(options.last(), Some(&Row::Root("Solo".into())));
        assert_eq!(options.last().unwrap().directory(&state), Some("/src/solo"));
        assert!(rows(&state, MODE, "Solo").is_empty());
    }

    #[test]
    fn schedule_trigger_tracks_the_folder_and_workspace_revision() {
        let mut state = sample();
        let mut trigger = DirectorySelection::default();
        assert_eq!(trigger.resolve(&state, "/src/one"), Some(&ws("one")));
        assert_eq!(trigger.resolve(&state, "/src/one"), Some(&ws("one")));
        assert_eq!(trigger.lookups, 1);
        assert_eq!(trigger.resolve(&state, "/src/two"), Some(&ws("two")));
        state.workspaces.remove("two");
        state.rebuild_sorted_workspaces();
        assert_eq!(trigger.resolve(&state, "/src/two"), None);
    }

    #[test]
    fn list_reuses_order_until_inputs_change() {
        let mut state = sample();
        let mut list = List::default();
        assert!(list.refresh(&state, MODE, Some(&ws("one")), false));
        assert!(!list.refresh(&state, MODE, None, false));
        state.config.sidebar_sort = SidebarSort::AlphabeticalDesc;
        state.rebuild_sorted_workspaces();
        assert!(list.refresh(&state, MODE, None, false));
        assert_eq!(list.rows, rows(&state, MODE, ""));
        assert_eq!(list.rows[list.cursor], ws("one"));
        let mode = Mode::Workspace(Some("All workspaces"));
        assert!(list.refresh(&state, mode, None, false));
        assert_eq!(list.rows, rows(&state, mode, ""));
        state.config.builtin_plugin_uis.enabled = true;
        state.config.builtin_plugin_uis.nested_workspaces = true;
        state.config.nested_workspaces = !state.use_builtin_nested_workspaces();
        assert!(list.refresh(&state, mode, None, false));
        assert_eq!(list.rows, rows(&state, mode, ""));
        list.query = "notes".into();
        assert!(list.refresh(&state, mode, None, true));
        assert_eq!(list.rows, rows(&state, mode, "notes"));
    }

    fn frame(
        ctx: &egui::Context,
        state: &AppState,
        selected: &mut Option<String>,
        open: bool,
        events: Vec<Event>,
    ) {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(640.0, 520.0))),
            events,
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| {
            if open {
                Popup::open_id(ctx, ui.make_persistent_id("picker"));
            }
            show(ui, state, &state.palette, "picker", 260.0, selected, None);
        });
        output.textures_delta.clear();
    }

    #[test]
    fn arrows_skip_headers_enter_commits_and_escape_cancels() {
        let ctx = egui::Context::default();
        let state = sample();
        let mut selected = Some("p".into());
        frame(&ctx, &state, &mut selected, true, vec![]);
        frame(&ctx, &state, &mut selected, false, key_press(Key::ArrowDown));
        frame(&ctx, &state, &mut selected, false, key_press(Key::Enter));
        assert_eq!(selected.as_deref(), Some("two"));
        assert!(!Popup::is_any_open(&ctx));
        frame(&ctx, &state, &mut selected, true, vec![]);
        frame(&ctx, &state, &mut selected, false, key_press(Key::ArrowUp));
        frame(&ctx, &state, &mut selected, false, key_press(Key::Escape));
        assert!(!Popup::is_any_open(&ctx));
        assert_eq!(selected.as_deref(), Some("two"));
        frame(&ctx, &state, &mut selected, true, vec![]);
        frame(&ctx, &state, &mut selected, false, vec![Event::Text("beta".into())]);
        frame(&ctx, &state, &mut selected, false, key_press(Key::Enter));
        assert_eq!(selected.as_deref(), Some("three"));
    }

    #[test]
    fn only_visible_rows_are_laid_out_in_a_large_picker() {
        let ctx = egui::Context::default();
        let mut state = sample();
        for i in 0..150 {
            let id = format!("item{i:03}");
            add(&mut state, &id, "Atlas", &id, "main");
        }
        state.rebuild_sorted_workspaces();
        let mut selected = Some("item145".into());
        frame(&ctx, &state, &mut selected, true, vec![]);
        VISITS.set(0);
        frame(&ctx, &state, &mut selected, false, key_press(Key::ArrowUp));
        let count = VISITS.get();
        assert!((1..=11).contains(&count), "visited {count} rows");
        frame(&ctx, &state, &mut selected, false, key_press(Key::Enter));
        assert_eq!(selected.as_deref(), Some("item144"));
    }
}
