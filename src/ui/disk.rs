//! The explorer's tab with what the selected workspace takes on the disk: the worktrees of its
//! repository, and what its agents left in scratch and cache folders.

use crate::clipboard::write_clipboard_text;
use crate::display::{home_relative, relative_time};
use crate::folder_sizes::FolderSize;
use crate::fs_stats::{WorktreeEntry, WorktreeLink};
use crate::icons::{FileIcon, Icon};
use crate::scratch::{self, Owner, PLACES, Place, Progress, Scratch};
use crate::sidebar_tree::normalize_folder_path;
use crate::state::{AppState, ConnectionState};
use crate::theme::{Palette, ui_font, ui_row};
use crate::toast::Toast;
use crate::ui::explorer::{MARGIN, show_loading, show_waiting, tab_scroll};
use crate::ui::processes::format_memory;
use crate::ui::scratch::{describe as describe_entry, progress_text, time_ago};
use crate::ui::widgets::{
    MenuRow, Tone, context_menu, empty_state, hairline, has_open_menu, lines_tooltip, menu_row,
    middle_elided_galley, paint_cached_text, paint_file_icon, paint_focus_ring, paint_hover,
    paint_icon, paint_meter, paint_selection, paint_spinner, paint_truncated_text, row_galley_top,
    selected_fill, tooltip,
};
use crate::worktrees::Listing;
use egui::emath::GuiRounding as _;
use egui::{Align2, CornerRadius, Pos2, Rect, Response, Sense, Ui, Vec2};
use fastframe_fonts::Weight;
use std::collections::HashSet;
use std::path::Path;

const HEADING_HEIGHT: f32 = 32.0;
const WORKTREE_HEIGHT: f32 = 58.0;
const FILE_HEIGHT: f32 = 28.0;
/// Rows of a section until it is opened.
const LISTED: usize = 5;
const WORKTREES: &str = "Worktrees";

fn row_radius_px(p: &Palette, modern: u8) -> u8 {
    if p.macos9 || p.win2k || p.nextstep {
        0
    } else if p.winxp {
        modern.min(4)
    } else {
        modern
    }
}

fn row_radius(p: &Palette, modern: u8) -> CornerRadius {
    CornerRadius::same(row_radius_px(p, modern))
}

/// The files of the selected workspace, looked up once per listing: there can be thousands.
#[derive(Default)]
pub struct DiskTab {
    built_from: Option<Source>,
    places: Vec<Place>,
    /// The sections that list everything.
    open: HashSet<&'static str>,
    #[cfg(test)]
    rebuilds: usize,
}

#[derive(PartialEq)]
struct Source {
    revision: u64,
    workspace: Option<String>,
    folder: String,
}

impl DiskTab {
    fn ensure_fresh(&mut self, scratch: &Scratch, workspace: Option<&str>, folder: &str) {
        let is_fresh = self.built_from.as_ref().is_some_and(|from| {
            (from.revision, from.workspace.as_deref(), from.folder.as_str())
                == (scratch.revision, workspace, folder)
        });
        if is_fresh {
            return;
        }
        self.built_from = Some(Source {
            revision: scratch.revision,
            workspace: workspace.map(str::to_owned),
            folder: folder.to_owned(),
        });
        self.places = scratch.listing().map_or_else(Vec::new, |listing| places(listing, workspace, folder));
        #[cfg(test)]
        {
            self.rebuilds += 1;
        }
    }
}

/// What agents of `workspace` made, and what is in `folder` or from agents there without a workspace.
fn places(listing: &scratch::Listing, workspace: Option<&str>, folder: &str) -> Vec<Place> {
    let folder = normalize_folder_path(folder);
    let is_own = |owner: &Owner| match owner {
        Owner::Workspace(id) => Some(id.as_str()) == workspace,
        Owner::Folder(at) => *at == folder,
        Owner::Unknown => false,
    };
    let own: Vec<_> = listing.groups.iter().filter(|group| is_own(&group.owner)).collect();
    PLACES.into_iter().filter_map(|name| listing.place(name, &own)).collect()
}

enum Action {
    OpenWorkspace(String),
    OpenAgent(String),
}

pub fn show_disk_tab(ui: &mut Ui, state: &mut AppState) {
    let p = state.palette;
    if state.selected_directory().is_none() {
        let hint = "Open a workspace to see its disk usage.";
        empty_state(ui, &p, Icon::HardDrive, "No workspace open", hint, None);
        return;
    }
    if !state.sees_processes() {
        if matches!(state.connection, ConnectionState::Connected(_)) {
            let hint = "Shown when the daemon runs on this computer.";
            empty_state(ui, &p, Icon::HardDrive, "Not on this computer", hint, None);
        } else {
            show_waiting(ui, &p, &state.connection, "Loading worktrees");
        }
        return;
    }
    let Some(listing) = state.worktrees.listing() else {
        show_loading(ui, &p, "Loading worktrees");
        return;
    };
    let mut tab = std::mem::take(&mut state.disk_tab);
    let folder = state.selected_directory().unwrap_or_default();
    tab.ensure_fresh(&state.scratch, state.selected_workspace_id.as_deref(), folder);
    let files = state.scratch.listing();
    let status = match files {
        None => Some("Looking for scratch files".to_owned()),
        // The headings tell how many are being measured. This would count those of all workspaces.
        Some(scratch::Listing { problem: None, progress: Progress::Measuring(_), .. }) => None,
        Some(files) => files.problem.map(str::to_owned).or_else(|| progress_text(Some(files))),
    };
    if listing.rows.is_empty() && tab.places.is_empty() && status.is_none() {
        let hint = "Worktrees and what agents leave in scratch folders show up here.";
        empty_state(ui, &p, Icon::HardDrive, "Nothing to list", hint, None);
        state.disk_tab = tab;
        return;
    }
    let mut action = None;
    let area = egui::ScrollArea::vertical().auto_shrink([false, false]);
    tab_scroll(ui, &format!("disk/{}", listing.current), area, |ui, area| {
        area.show(ui, |ui| {
            ui.add_space(4.0);
            let mut has_section = false;
            if !listing.rows.is_empty() {
                action = show_worktrees(ui, state, &p, listing, &mut tab.open);
                has_section = true;
            }
            for place in &tab.places {
                let Some(files) = files else { break };
                if has_section {
                    ui.add_space(6.0);
                    hairline(ui, &p);
                    ui.add_space(2.0);
                }
                action = show_files(ui, state, &p, files, place, &mut tab.open).or(action.take());
                has_section = true;
            }
            if let Some(status) = &status {
                if has_section {
                    ui.add_space(6.0);
                    hairline(ui, &p);
                    ui.add_space(2.0);
                }
                let is_problem = files.is_some_and(|f| f.problem.is_some());
                let size = Vec2::new(ui.available_width(), ui_row(HEADING_HEIGHT));
                let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
                let cy = rect.center().y;
                let mark_x = rect.left() + 2.0 * MARGIN + 7.0;
                let warning = p.status_text(Tone::Warning.color(&p), p.surface_sidebar);
                if is_problem {
                    paint_icon(ui, Icon::TriangleAlert, Pos2::new(mark_x, cy), 14.0, warning);
                } else {
                    paint_spinner(ui.painter(), Pos2::new(mark_x, cy), 4.5, p.foreground_muted, ui.input(|i| i.time));
                    if crate::motion::is_on() {
                        ui.ctx().request_repaint();
                    }
                }
                let left = rect.left() + 2.0 * MARGIN + 20.0;
                let font = ui_font(Weight::Regular, 12.0);
                let width = (rect.right() - 2.0 * MARGIN - left).max(0.0);
                let color = if is_problem { warning } else { p.foreground_extra_muted };
                paint_truncated_text(ui.painter(), left, cy, width, status, font, color);
                resp.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::Role::Label, ui.is_enabled(), status)
                });
                tooltip(resp, &p, status, None);
            }
            ui.add_space(6.0);
        })
    });
    state.disk_tab = tab;
    match action {
        Some(Action::OpenWorkspace(id)) => state.select_workspace(id),
        Some(Action::OpenAgent(id)) => state.select_agent(id),
        None => {}
    }
}

struct Heading<'a> {
    title: &'static str,
    count: String,
    /// How many are being measured.
    left: usize,
    bytes: u64,
    tip: &'a str,
}

fn show_heading(ui: &mut Ui, p: &Palette, heading: &Heading) {
    let size = Vec2::new(ui.available_width(), ui_row(HEADING_HEIGHT));
    let (slot, resp) = ui.allocate_exact_size(size, Sense::hover());
    let pad = (2.0 * MARGIN).min(slot.width() * 0.5);
    let rect = slot.shrink2(Vec2::new(pad, 0.0));
    let cy = rect.center().y;
    let painter = ui.painter();
    let mut right = rect.right();
    if heading.bytes > 0 && rect.width() > 24.0 {
        let (at, font) = (Pos2::new(right, cy), ui_font(Weight::Medium, 12.0));
        let text = format_memory(heading.bytes);
        right -= paint_cached_text(painter, at, Align2::RIGHT_CENTER, text, font, p.foreground).width() + 12.0;
    }
    let title_w = paint_truncated_text(
        painter,
        rect.left(),
        cy,
        (right - rect.left()).max(0.0),
        heading.title,
        ui_font(Weight::Medium, 12.0),
        p.foreground_muted,
    );
    let (left, font) = (rect.left() + title_w + 6.0, ui_font(Weight::Regular, 12.0));
    let color = p.foreground_extra_muted;
    let measuring = (heading.left > 0).then(|| format!("measuring {}", heading.left));
    let parts = [Some(heading.count.as_str()).filter(|count| !count.is_empty()), measuring.as_deref()];
    let text = parts.into_iter().flatten().collect::<Vec<_>>().join(" \u{b7} ");
    paint_truncated_text(painter, left, cy, (right - left).max(0.0), &text, font, color);
    tooltip(resp, p, heading.tip, None);
}

/// Calls `show` for the rows in view. Lists the first few of many until the section is opened.
fn show_rows(
    ui: &mut Ui,
    p: &Palette,
    section: &'static str,
    open: &mut HashSet<&'static str>,
    height: f32,
    count: usize,
    mut show: impl FnMut(&Ui, usize, Rect),
) {
    // A row that says "1 more" takes the place of that one.
    let is_long = count > LISTED + 1;
    let is_open = open.contains(section);
    let listed = if is_long && !is_open { LISTED } else { count };
    let height = ui_row(height);
    let size = Vec2::new(ui.available_width(), height * listed as f32);
    let (all, _) = ui.allocate_exact_size(size, Sense::hover());
    let view = ui.clip_rect();
    let row_at = |y: f32| ((y - all.top()) / height).max(0.0) as usize;
    if listed > 0 && all.top() <= view.bottom() && all.bottom() >= view.top() && all.width() > 2.0 * MARGIN {
        let first = row_at(view.top()).min(listed);
        let last = (row_at(view.bottom()) + 1).min(listed);
        for at in first..last {
            let min = Pos2::new(all.left(), all.top() + height * at as f32);
            show(
                ui,
                at,
                Rect::from_min_size(min, Vec2::new(all.width(), height))
                    .shrink2(Vec2::new(MARGIN, 0.0)),
            );
        }
    }
    if !is_long {
        return;
    }
    let size = Vec2::new(ui.available_width(), ui_row(FILE_HEIGHT));
    let (slot, resp) = ui.allocate_exact_size(size, Sense::click());
    let rect = slot.shrink2(Vec2::new(MARGIN.min(slot.width() * 0.5), 0.0));
    let hot = resp.hovered() || resp.has_focus();
    paint_hover(ui, p, resp.id, rect, row_radius(p, 6), hot);
    paint_focus_ring(ui, p, rect, &resp);
    let text = if is_open { "Show fewer".to_owned() } else { format!("{} more", count - listed) };
    let color = if hot { p.foreground } else { p.foreground_muted };
    let chevron = if is_open { Icon::ChevronUp } else { Icon::ChevronDown };
    paint_icon(ui, chevron, Pos2::new(rect.left() + 16.0, rect.center().y), 14.0, color);
    let font = ui_font(Weight::Regular, 12.0);
    let label_left = rect.left() + 32.0;
    paint_truncated_text(
        ui.painter(),
        label_left,
        rect.center().y,
        (rect.right() - 8.0 - label_left).max(0.0),
        &text,
        font,
        color,
    );
    resp.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::Role::DisclosureTriangle,
            ui.is_enabled(),
            is_open,
            format!("{section}, {text}"),
        )
    });
    if resp.clicked() && !open.remove(section) {
        open.insert(section);
    }
}

fn copy_path_menu(resp: &Response, p: &Palette, path: &str) {
    context_menu(resp, |ui| {
        let row = MenuRow { icon: Some(Icon::Copy), label: "Copy path", ..Default::default() };
        if menu_row(ui, p, row).clicked() {
            write_clipboard_text(ui.ctx(), path);
            crate::browser::request_toast(ui.ctx(), Toast::done("Copied path"));
        }
    });
}

fn show_worktrees(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    listing: &Listing,
    open: &mut HashSet<&'static str>,
) -> Option<Action> {
    let bytes = |w: &WorktreeEntry| match state.worktrees.size(&w.path) {
        FolderSize::Known(bytes) if w.exists => bytes,
        _ => 0,
    };
    let largest = listing.rows.iter().map(bytes).max().unwrap_or_default();
    let count = if listing.is_repository { listing.rows.len().to_string() } else { String::new() };
    show_heading(ui, p, &Heading {
        title: if listing.is_repository { WORKTREES } else { "Folder" },
        count,
        left: state.worktrees.left(),
        bytes: listing.rows.iter().map(bytes).sum(),
        tip: "Everything in each folder, without other worktrees in it",
    });
    let mut action = None;
    show_rows(ui, p, WORKTREES, open, WORKTREE_HEIGHT, listing.rows.len(), |ui, at, rect| {
        action = show_worktree(ui, state, p, listing, &listing.rows[at], largest, rect).or(action.take());
    });
    action
}

/// Who works in a worktree or did, when it was last used, and what is unusual about it.
fn describe(state: &AppState, listing: &Listing, worktree: &WorktreeEntry) -> String {
    if !worktree.exists {
        return "Folder is gone".to_owned();
    }
    let mut parts = Vec::new();
    if worktree.path == listing.current {
        parts.push("This workspace".to_owned());
    }
    if worktree.path == listing.main {
        parts.push(if listing.has_main_checkout { "Main checkout" } else { "Git data only" }.to_owned());
    } else if let Some(link) = worktree.link.as_ref().filter(|_| worktree.path != listing.current) {
        let archived = if link.is_active() { "" } else { " (archived)" };
        parts.push(format!("{}{archived}", link.badge_label()));
    }
    if worktree.locked {
        parts.push("Locked".to_owned());
    }
    if worktree.mtime_secs > 0 {
        parts.push(format!("Used {}", time_ago(worktree.mtime_secs, state.frame_now_secs)));
    }
    parts.join(" \u{b7} ")
}

fn show_worktree(
    ui: &Ui,
    state: &AppState,
    p: &Palette,
    listing: &Listing,
    worktree: &WorktreeEntry,
    largest: u64,
    slot: Rect,
) -> Option<Action> {
    let is_current = worktree.path == listing.current;
    let opens = worktree.link.as_ref().filter(|link| link.is_active() && !is_current);
    // Rows change places, so the id is not that of the place.
    let id = ui.scope_id().with((&worktree.path, &worktree.name));
    let resp = ui.interact(slot, id, Sense::click());
    let rect = slot.shrink2(Vec2::new(0.0, 1.0));
    if is_current {
        paint_selection(ui.painter(), p, rect, row_radius_px(p, 6), selected_fill(p));
    }
    let base = p;
    let hot = (opens.is_some() && (resp.hovered() || resp.has_focus()))
        || (!is_current && has_open_menu(ui, &resp));
    paint_hover(ui, base, id, rect, row_radius(base, 6), hot);
    paint_focus_ring(ui, base, rect, &resp);
    let p = &base.when_selected(is_current);

    let name = if worktree.branch.is_empty() { &worktree.name } else { &worktree.branch };
    let (figure, bytes) = match state.worktrees.size(&worktree.path) {
        _ if !worktree.exists => (String::new(), 0),
        FolderSize::Known(bytes) => (format_memory(bytes), bytes),
        FolderSize::Pending => ("Measuring".to_owned(), 0),
        FolderSize::Missing => ("Not found".to_owned(), 0),
    };
    let detail = describe(state, listing, worktree);

    let line = ui_row(18.0);
    let (first, second) = (rect.top() + 6.0 + line * 0.5, rect.top() + 6.0 + line * 1.5);
    let (left, right) = (rect.left() + 32.0, rect.right() - 8.0);
    let is_linked = listing.is_repository && worktree.path != listing.main;
    let icon = if is_linked { Icon::FolderGit2 } else { Icon::Folder };
    paint_icon(ui, icon, Pos2::new(rect.left() + 16.0, first), 16.0, p.foreground_muted);
    let color = if bytes > 0 { p.foreground } else { p.foreground_extra_muted };
    let (at, font) = (Pos2::new(right, first), ui_font(Weight::Medium, 12.0));
    let taken = if figure.is_empty() {
        0.0
    } else {
        paint_cached_text(ui.painter(), at, Align2::RIGHT_CENTER, &figure, font, color).width()
    };
    let color = if worktree.exists { p.foreground } else { p.foreground_muted };
    let font = ui_font(Weight::Medium, 13.0);
    let name_right = if taken > 0.0 { right - taken - 12.0 } else { right };
    paint_truncated_text(ui.painter(), left, first, (name_right - left).max(0.0), name, font, color);
    let color = if worktree.exists {
        p.foreground_muted
    } else {
        p.status_text(Tone::Warning.color(p), p.surface_sidebar)
    };
    let font = ui_font(Weight::Regular, 12.0);
    paint_truncated_text(ui.painter(), left, second, (right - left).max(0.0), &detail, font, color);
    if bytes > 0 {
        let top = (rect.bottom() - 8.0).round_to_pixels(ui.pixels_per_point());
        let bar = Rect::from_min_max(Pos2::new(left, top), Pos2::new(right, top + 3.0));
        paint_meter(ui, p, bar, bytes as f32 / largest as f32, p.meter());
    }

    resp.widget_info(|| {
        let label = [name, figure.as_str(), detail.as_str()]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(", ");
        egui::WidgetInfo::labeled(egui::Role::Button, opens.is_some(), label)
    });
    copy_path_menu(&resp, base, &worktree.path);
    let action = opens.filter(|_| resp.clicked()).map(|link| match link {
        WorktreeLink::Workspace { id, .. } => Action::OpenWorkspace(id.clone()),
        WorktreeLink::Agent { id, .. } | WorktreeLink::Subagent { parent_agent_id: id, .. } => {
            Action::OpenAgent(id.clone())
        }
    });
    if resp.hovered() && !has_open_menu(ui, &resp) {
        let path = home_relative(Path::new(&worktree.path));
        let mut lines = Vec::with_capacity(2);
        if let Some(link) = opens {
            lines.push((format!("Open {}", link.badge_label()), false));
            lines.push((path, true));
        } else {
            lines.push((path, true));
            if !worktree.exists {
                lines.push(("Run git worktree prune to remove this entry".to_owned(), false));
            }
        }
        lines_tooltip(resp, base, &lines);
    }
    action
}

fn show_files(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    files: &scratch::Listing,
    place: &Place,
    open: &mut HashSet<&'static str>,
) -> Option<Action> {
    show_heading(ui, p, &Heading {
        title: place.name,
        count: place.entries.len().to_string(),
        left: place.left,
        bytes: place.bytes,
        tip: "What agents of this workspace left here",
    });
    let mut action = None;
    show_rows(ui, p, place.name, open, FILE_HEIGHT, place.entries.len(), |ui, at, rect| {
        let entry = &files.entries[place.entries[at]];
        action = show_file(ui, state, p, files, entry, place.name, rect).or(action.take());
    });
    action
}

fn show_file(
    ui: &Ui,
    state: &AppState,
    p: &Palette,
    files: &scratch::Listing,
    entry: &scratch::Entry,
    place: &str,
    rect: Rect,
) -> Option<Action> {
    let agent = entry.link.as_ref().map(|link| &link.agent).filter(|id| state.agents.contains_key(*id));
    let id = ui.scope_id().with(&entry.path);
    let resp = ui.interact(rect, id, Sense::click());
    let hot = (agent.is_some() && (resp.hovered() || resp.has_focus())) || has_open_menu(ui, &resp);
    paint_hover(ui, p, id, rect, row_radius(p, 6), hot);
    paint_focus_ring(ui, p, rect, &resp);
    let cy = rect.center().y;
    let name = entry
        .shown
        .strip_prefix(place)
        .unwrap_or(&entry.shown)
        .trim_start_matches('/');
    let icon_at = Pos2::new(rect.left() + 16.0, cy);
    if entry.is_dir {
        paint_icon(ui, Icon::Folder, icon_at, 16.0, p.foreground_muted);
    } else {
        paint_file_icon(ui, FileIcon::for_name(name), icon_at, 16.0);
    }
    let figure = entry.bytes.map_or_else(String::new, format_memory);
    let age = relative_time(entry.born, state.frame_now_secs);
    let left = rect.left() + 32.0;
    let mut right = rect.right() - 8.0;
    for (text, color, width) in [(&figure, p.foreground, 58.0), (&age, p.foreground_extra_muted, 34.0)] {
        let col_w = ui_row(width);
        if right - left < col_w + 40.0 {
            break;
        }
        let font = ui_font(Weight::Regular, 12.0);
        let painted = paint_cached_text(ui.painter(), Pos2::new(right, cy), Align2::RIGHT_CENTER, text, font, color).width();
        right -= (painted + 8.0).max(col_w);
    }
    let font = ui_font(Weight::Regular, 13.0);
    let galley = middle_elided_galley(ui.painter(), name, font, p.foreground, (right - left).max(0.0));
    let at = Pos2::new(left, row_galley_top(ui.painter(), cy, &galley));
    ui.painter().galley(at, galley, p.foreground);
    resp.widget_info(|| {
        let label = if figure.is_empty() {
            entry.shown.clone()
        } else {
            format!("{}, {figure}", entry.shown)
        };
        egui::WidgetInfo::labeled(egui::Role::Button, agent.is_some(), label)
    });
    copy_path_menu(&resp, p, &entry.on_disk());
    let action = agent.filter(|_| resp.clicked()).map(|id| Action::OpenAgent(id.clone()));
    if resp.hovered() && !has_open_menu(ui, &resp) {
        lines_tooltip(resp, p, &describe_entry(files, entry, state.frame_now_secs));
    }
    action
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scratch::{AgentName, WorkspaceName, linked, unlinked};
    use crate::state::ExplorerTab;
    use serde_json::json;

    fn worktree(path: &str, branch: &str, link: Option<WorktreeLink>) -> WorktreeEntry {
        WorktreeEntry {
            name: path.rsplit('/').next().unwrap_or_default().to_owned(),
            path: path.to_owned(),
            branch: branch.to_owned(),
            origin: "other".into(),
            exists: true,
            locked: false,
            files: 1,
            index_bytes: 1,
            mtime_secs: 0,
            link,
        }
    }

    fn workspace(id: &str, title: &str, active: bool) -> Option<WorktreeLink> {
        Some(WorktreeLink::Workspace { id: id.into(), title: title.into(), active, reason: String::new() })
    }

    /// To this computer unless there is another `host`.
    fn connect(state: &mut AppState, host: Option<&str>) {
        let hostname = host.unwrap_or(state.processes.hostname());
        let info = json!({ "serverId": "test", "hostname": hostname });
        state.connection = ConnectionState::Connected(serde_json::from_value(info).unwrap());
    }

    /// Two workspaces of one repository, on this computer, with the first one open.
    fn state() -> AppState {
        let mut state = AppState::new(
            String::new(),
            None,
            crate::theme::ThemeKind::Light,
            fastframe_text::detect(),
            None,
            crate::config::AppConfig::default(),
        );
        for (id, folder) in [("one", "/w/one"), ("two", "/w/two")] {
            let workspace = json!({ "id": id, "name": id, "workspaceDirectory": folder });
            state.workspaces.insert(id.into(), serde_json::from_value(workspace).unwrap());
        }
        state.selected_workspace_id = Some("one".into());
        connect(&mut state, None);
        state.show_right_explorer = true;
        state.explorer.active_tab = ExplorerTab::Disk;
        state
    }

    /// The texts of a frame with where they are.
    fn frame(ctx: &egui::Context, state: &mut AppState, events: Vec<egui::Event>) -> Vec<(String, Pos2)> {
        let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(360.0, 600.0)));
        let input = egui::RawInput { screen_rect, events, ..Default::default() };
        let mut out = ctx.run_ui(input, |ui| crate::ui::explorer::show_right_explorer(ui, state));
        out.textures_delta.clear();
        let texts = out.shapes.into_iter().filter_map(|clipped| match clipped.shape {
            egui::Shape::Text(text) => {
                Some((text.galley.text().to_owned(), text.visual_bounding_rect().center()))
            }
            _ => None,
        });
        texts.collect()
    }

    #[test]
    fn the_tab_lists_sizes_and_opens_the_workspace_of_a_worktree() {
        let mut state = state();
        let mut gone = worktree("/w/gone", "old", None);
        gone.exists = false;
        let rows = vec![
            worktree("/w/two", "feature", workspace("two", "Second", true)),
            worktree("/w/one", "main", workspace("one", "First", true)),
            worktree("/w/three", "", workspace("three", "Third", false)),
            gone,
        ];
        let listing = Listing {
            rows,
            main: "/w/one".into(),
            has_main_checkout: true,
            is_repository: true,
            current: "/w/one".into(),
        };
        const GB: u64 = 1 << 30;
        state.worktrees.set("/w/one", listing, &[("/w/two", 3 * GB), ("/w/one", GB)]);

        let ctx = egui::Context::default();
        frame(&ctx, &mut state, Vec::new());
        let shown = frame(&ctx, &mut state, Vec::new());
        let find = |text: &str| shown.iter().find(|(t, _)| t == text).map(|(_, at)| *at);
        for text in [
            "Worktrees",
            "4",
            "4.0 GB",
            "feature",
            "3.0 GB",
            "Second",
            "main",
            "1.0 GB",
            "This workspace \u{b7} Main checkout",
            // The folder's name stands in for a branch.
            "three",
            "Not found",
            "Third (archived)",
            "old",
            "Folder is gone",
        ] {
            assert!(find(text).is_some(), "{text} in {shown:?}");
        }

        let click = |state: &mut AppState, at: Pos2| {
            let button = |pressed| egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            frame(&ctx, state, vec![egui::Event::PointerMoved(at)]);
            frame(&ctx, state, vec![button(true)]);
            frame(&ctx, state, vec![button(false)]);
        };
        // The workspace is archived.
        click(&mut state, find("three").unwrap());
        assert_eq!(state.selected_workspace_id.as_deref(), Some("one"));
        click(&mut state, find("feature").unwrap());
        assert_eq!(state.selected_workspace_id.as_deref(), Some("two"));
    }

    #[test]
    fn files_of_the_workspace_are_listed_by_where_they_are() {
        let mut state = state();
        let agent = |workspace: &str| AgentName { workspace: Some(workspace.into()), ..AgentName::default() };
        let mine = |path: &str, bytes: u64| linked(path, bytes, "mine", "make it");
        let mut entries: Vec<_> = (0..9).map(|n| mine(&format!("/tmp/t{n}"), n << 20)).collect();
        entries.push(scratch::Entry { bytes: None, ..mine("/tmp/t9", 0) });
        entries.push(linked("/tmp/not-mine", 99 << 20, "other", "make it"));
        entries.push(scratch::Entry { bytes: None, ..linked("/tmp/not-mine-either", 0, "other", "make it") });
        entries.push(unlinked("/tmp/nobody", 99 << 20, None));
        entries.push(mine("~/.cache/build", 7 << 20));
        let here = unlinked("/w/one/.scratch/notes", 3 << 20, Some("/w/one"));
        entries.push(scratch::Entry { shown: ".scratch/notes".into(), ..here });
        let log = mine("/w/one/.scratch/log", 5 << 20);
        entries.push(scratch::Entry { shown: ".scratch/log".into(), folder: Some("/w/one".into()), ..log });
        let files = scratch::Listing {
            entries,
            agents: [("mine", "one"), ("other", "two")].map(|(id, w)| (id.to_owned(), agent(w))).into(),
            workspaces: ["one", "two"].map(|id| (id.to_owned(), WorkspaceName::default())).into(),
            progress: Progress::Measuring(2),
            ..scratch::Listing::default()
        };
        state.scratch.set(files, &[]);
        state.worktrees.set("/w/one", Listing::default(), &[]);
        let ctx = egui::Context::default();
        let texts = |state: &mut AppState, events| {
            frame(&ctx, state, events).into_iter().filter(|(text, _)| !text.is_empty()).collect::<Vec<_>>()
        };
        texts(&mut state, Vec::new());
        let shown = texts(&mut state, Vec::new());
        let names = |shown: &[(String, Pos2)]| {
            let is_name = |text: &&str| text.starts_with(['t', '/', '.', '~']) || ["build", "log", "notes"].contains(text);
            shown.iter().map(|(text, _)| text.as_str()).filter(is_name).map(str::to_owned).collect::<Vec<_>>()
        };
        let expected = ["/tmp", "t8", "t7", "t6", "t5", "t4", ".scratch", "log", "notes", "~/.cache", "build"];
        assert_eq!(names(&shown), expected);
        for total in ["36 MB", "8 MB"] {
            assert!(shown.iter().any(|(text, _)| text == total), "{total} in {shown:?}");
        }
        // The other folder that is being measured is not of this workspace.
        assert!(shown.iter().any(|(text, _)| text == "10 \u{b7} measuring 1"), "{shown:?}");
        assert!(!shown.iter().any(|(text, _)| text.starts_with("Measuring")), "{shown:?}");

        let (_, at) = shown.iter().find(|(text, _)| text == "5 more").unwrap();
        let button = |pressed| egui::Event::PointerButton {
            pos: *at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        texts(&mut state, vec![egui::Event::PointerMoved(*at)]);
        texts(&mut state, vec![button(true)]);
        texts(&mut state, vec![button(false)]);
        let all = texts(&mut state, Vec::new());
        assert_eq!(names(&all).iter().filter(|name| name.starts_with('t')).count(), 10);

        // Another workspace has other files.
        state.selected_workspace_id = Some("two".into());
        state.worktrees.set("/w/two", Listing::default(), &[]);
        let other = texts(&mut state, Vec::new());
        assert!(other.iter().any(|(text, _)| text == "not-mine") && !other.iter().any(|(text, _)| text == "t8"));
    }

    #[test]
    fn the_tab_says_why_it_lists_nothing() {
        let ctx = egui::Context::default();
        let mut state = state();
        let shows = |state: &mut AppState, text: &str| {
            frame(&ctx, state, Vec::new()).iter().any(|(shown, _)| shown == text)
        };
        assert!(shows(&mut state, "Loading worktrees"));
        state.worktrees.set("/w/one", Listing::default(), &[]);
        assert!(shows(&mut state, "Looking for scratch files"));
        state.scratch.set(scratch::Listing::default(), &[]);
        assert!(shows(&mut state, "Nothing to list"));
        connect(&mut state, Some("elsewhere"));
        assert!(shows(&mut state, "Not on this computer"));
        state.connection = ConnectionState::Disconnected("Connection refused".into());
        assert!(shows(&mut state, "Not connected") && shows(&mut state, "Connection refused"));
        state.selected_workspace_id = None;
        assert!(shows(&mut state, "No workspace open"));
    }

    #[test]
    fn worktrees_are_only_read_while_the_tab_is_in_view() {
        let ctx = egui::Context::default();
        let mut state = state();
        for hide in [
            |state: &mut AppState| state.show_right_explorer = false,
            |state: &mut AppState| state.focus_mode = true,
            |state: &mut AppState| state.explorer.active_tab = ExplorerTab::Files,
        ] {
            state.show_right_explorer = true;
            state.focus_mode = false;
            state.explorer.active_tab = ExplorerTab::Disk;
            state.poll_worktrees(&ctx);
            assert!(state.worktrees.is_reading());
            hide(&mut state);
            state.poll_worktrees(&ctx);
            assert!(!state.worktrees.is_reading());
        }
    }

    #[test]
    fn disk_tab_cache_hits_on_steady_inputs_and_rebuilds_on_change() {
        let mut state = state();
        let agent = AgentName { workspace: Some("one".into()), ..AgentName::default() };
        let files = scratch::Listing {
            entries: vec![linked("/tmp/build-cache", 4 << 20, "mine", "build")],
            agents: [("mine".to_owned(), agent)].into(),
            workspaces: [("one".to_owned(), WorkspaceName::default())].into(),
            ..scratch::Listing::default()
        };
        state.scratch.set(files.clone(), &[]);

        let mut tab = DiskTab::default();
        tab.ensure_fresh(&state.scratch, Some("one"), "/w/one");
        assert_eq!(tab.rebuilds, 1);
        assert_eq!(tab.places.len(), 1);

        // Steady state: repeated calls reuse cached places with zero rebuilds.
        for _ in 0..5 {
            tab.ensure_fresh(&state.scratch, Some("one"), "/w/one");
        }
        assert_eq!(tab.rebuilds, 1);

        // Changing workspace, folder, or scratch revision triggers a rebuild.
        tab.ensure_fresh(&state.scratch, Some("two"), "/w/one");
        assert_eq!(tab.rebuilds, 2);
        tab.ensure_fresh(&state.scratch, Some("two"), "/w/two");
        assert_eq!(tab.rebuilds, 3);
        state.scratch.set(files, &[]);
        tab.ensure_fresh(&state.scratch, Some("two"), "/w/two");
        assert_eq!(tab.rebuilds, 4);
    }

    #[test]
    fn show_rows_skips_offscreen_sections_and_virtualizes_large_lists() {
        let ctx = egui::Context::default();
        let p = Palette::for_theme(crate::theme::ThemeKind::Light);
        let mut open = HashSet::from(["first", "second"]);
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(360.0, 200.0));
        let mut first_painted = 0usize;
        let mut second_painted = 0usize;
        let input = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE)
                .show(ui, |ui| {
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        show_rows(ui, &p, "first", &mut open, FILE_HEIGHT, 500, |_, _, _| {
                            first_painted += 1;
                        });
                        show_rows(ui, &p, "second", &mut open, FILE_HEIGHT, 500, |_, _, _| {
                            second_painted += 1;
                        });
                    });
                });
        });
        out.textures_delta.clear();
        assert!(
            first_painted > 0 && first_painted <= 12,
            "expected O(visible) rows painted in first section, got {first_painted}"
        );
        assert_eq!(
            second_painted, 0,
            "section completely below viewport must paint zero rows"
        );
    }
}
