use crate::browser::open_external_file;
use crate::clipboard::write_clipboard_text;
use crate::config::FilesViewMode;
use crate::diff_cache::{FileTreeRow, format_file_size, with_explorer_state};
use crate::flow;
use crate::icons::{FileIcon, Icon};
use crate::state::{
    AppState, normalize_explorer_dir_path, normalize_explorer_entry_path,
};
use crate::theme::{Palette, ui_font, ui_row};
use crate::toast::Toast;
use crate::ui::explorer::{
    FILE_ROW_HEIGHT, MARGIN, TREE_INDENT_STEP, TREE_LEFT_PAD, is_raster_image_path,
    show_error, show_file_preview, show_waiting, sub_bar, sub_bar_height, tab_scroll, view_id,
};
use crate::ui::file_menu::{self, FileAction, FileOffers};
use crate::ui::fit;
use crate::ui::widgets::{
    ButtonKind, IconButton, MenuRow, ScrollKey, TextButton, cached_no_wrap_galley, context_menu,
    empty_state, has_open_menu, menu_row, menu_separator, middle_elided_galley,
    middle_elided_galley_italic, paint_cached_text, paint_file_icon, paint_file_icon_alpha,
    paint_focus_ring, paint_hover, paint_icon, paint_selection, paint_spinner,
    paint_truncated_text, paint_vertical_rule, row_galley_top, scroll_into_view, search_field,
    segmented_control, selected_fill, tooltip,
};
use egui::{
    Align, Align2, Color32, CornerRadius, Id, Key, Layout, Pos2, Rect, Response, Sense, Stroke,
    StrokeKind, Ui, Vec2,
};
use fastframe_fonts::Weight;
use std::path::Path;

const CHEVRON_SLOT: f32 = 14.0;
const ICON_GAP_FROM_CHEVRON: f32 = 17.0;
const NAME_GAP_FROM_ICON: f32 = 14.0;
const IGNORED_BADGE: &str = "ignored";
const IGNORED_TOOLTIP: &str = "Ignored by .gitignore";
const IGNORED_ICON_ALPHA: u8 = 128;
const MIN_NAME_WIDTH_WITH_BADGE: f32 = 84.0;
const MIN_NAME_WIDTH_WITH_SIZE: f32 = 40.0;

fn row_radius_px(p: &Palette, modern: u8) -> u8 {
    if p.macos9 || p.win2k || p.nextstep {
        0
    } else if p.winxp {
        modern.min(2)
    } else {
        modern
    }
}

fn row_radius(p: &Palette, modern: u8) -> CornerRadius {
    CornerRadius::same(row_radius_px(p, modern))
}

fn maybe_paint_file_size(ui: &Ui, p: &Palette, left: f32, right: &mut f32, cy: f32, bytes: u64) {
    let text = format_file_size(bytes);
    let font = ui_font(Weight::Regular, 12.0);
    let galley = cached_no_wrap_galley(ui.painter(), &text, font, p.foreground_extra_muted);
    let size_w = galley.size().x;
    if *right - size_w - 12.0 < left + MIN_NAME_WIDTH_WITH_SIZE {
        return;
    }
    let top = row_galley_top(ui.painter(), cy, &galley);
    ui.painter()
        .galley(Pos2::new(*right - size_w, top), galley, p.foreground_extra_muted);
    *right -= size_w + 12.0;
}

fn maybe_paint_ignored_badge(ui: &Ui, p: &Palette, left: f32, right: &mut f32, cy: f32) {
    let font = ui_font(Weight::Regular, 10.5);
    let galley = cached_no_wrap_galley(ui.painter(), IGNORED_BADGE, font, Color32::PLACEHOLDER);
    let badge_w = galley.size().x;
    if *right - left - badge_w - 8.0 < MIN_NAME_WIDTH_WITH_BADGE {
        return;
    }
    let top = row_galley_top(ui.painter(), cy, &galley);
    let x = (*right - badge_w).round();
    ui.painter()
        .galley(Pos2::new(x, top), galley, p.foreground_extra_muted);
    *right = x - 8.0;
}

fn entry_name_galley(
    painter: &egui::Painter,
    name: &str,
    font: egui::FontId,
    color: Color32,
    avail: f32,
    ignored: bool,
) -> std::sync::Arc<egui::Galley> {
    if ignored {
        middle_elided_galley_italic(painter, name, font, color, avail)
    } else {
        middle_elided_galley(painter, name, font, color, avail)
    }
}

#[cfg(test)]
thread_local! {
    static LAST_PAINTED_TREE_ROWS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn last_painted_tree_rows() -> usize {
    LAST_PAINTED_TREE_ROWS.get()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TreeNavKey {
    Up,
    Down,
    Left,
    Right,
    Enter,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum TreeNavOutcome {
    None,
    Select(String),
    Expand(String),
    Collapse(String),
    ToggleDir(String),
    OpenFile(String),
}

/// Pure keyboard navigation step for the flattened Files tree.
pub(crate) fn step_tree_keyboard_nav(
    rows: &[FileTreeRow],
    selected: Option<&str>,
    key: TreeNavKey,
) -> TreeNavOutcome {
    let cur_idx = selected.and_then(|sel| {
        rows.iter()
            .position(|row| row.selectable_path() == Some(sel))
    });
    match key {
        TreeNavKey::Down => {
            let start = cur_idx.map_or(0, |i| i + 1);
            rows.iter()
                .skip(start)
                .find_map(|r| r.selectable_path().map(|p| TreeNavOutcome::Select(p.to_owned())))
                .unwrap_or(TreeNavOutcome::None)
        }
        TreeNavKey::Up => {
            let end = cur_idx.unwrap_or(rows.len());
            rows[..end]
                .iter()
                .rev()
                .find_map(|r| r.selectable_path().map(|p| TreeNavOutcome::Select(p.to_owned())))
                .unwrap_or(TreeNavOutcome::None)
        }
        TreeNavKey::Right => {
            let Some(i) = cur_idx else {
                return TreeNavOutcome::None;
            };
            match &rows[i] {
                FileTreeRow::Dir {
                    path,
                    expanded: false,
                    ..
                } => TreeNavOutcome::Expand(path.clone()),
                FileTreeRow::Dir {
                    depth,
                    expanded: true,
                    ..
                } => {
                    let child_depth = depth.saturating_add(1);
                    for row in rows.iter().skip(i + 1) {
                        if row.depth() <= *depth {
                            break;
                        }
                        if row.depth() == child_depth
                            && let Some(path) = row.selectable_path()
                        {
                            return TreeNavOutcome::Select(path.to_owned());
                        }
                    }
                    TreeNavOutcome::None
                }
                _ => TreeNavOutcome::None,
            }
        }
        TreeNavKey::Left => {
            let Some(i) = cur_idx else {
                return TreeNavOutcome::None;
            };
            match &rows[i] {
                FileTreeRow::Dir {
                    path,
                    expanded: true,
                    ..
                } => TreeNavOutcome::Collapse(path.clone()),
                FileTreeRow::Dir { parent, .. } | FileTreeRow::File { parent, .. } => {
                    if !parent.is_empty()
                        && rows
                            .iter()
                            .any(|r| matches!(r, FileTreeRow::Dir { path, .. } if path == parent))
                    {
                        TreeNavOutcome::Select(parent.clone())
                    } else {
                        TreeNavOutcome::None
                    }
                }
                _ => TreeNavOutcome::None,
            }
        }
        TreeNavKey::Enter => {
            let Some(i) = cur_idx else {
                return TreeNavOutcome::None;
            };
            match &rows[i] {
                FileTreeRow::Dir { path, .. } => TreeNavOutcome::ToggleDir(path.clone()),
                FileTreeRow::File { path, .. } => TreeNavOutcome::OpenFile(path.clone()),
                _ => TreeNavOutcome::None,
            }
        }
    }
}

enum FilesAction {
    SwitchView {
        mode: FilesViewMode,
        focus_dir: Option<String>,
    },
    OpenFolder(Option<String>),
    ToggleTreeDir(String),
    ExpandTreeDir(String),
    CollapseTreeDir(String),
    CollapseTreeSubtree(String),
    CollapseAllTreeDirs,
    RefreshTreeDir(String),
    Preview(String),
    CopyRelative(String),
    CopyFull(String),
    OpenExternally { path: String, folder: bool },
    File(FileAction),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FileWarmup {
    Directory,
    Text,
    Raster,
}

fn file_warmup(path: &str, size: Option<u64>) -> Option<FileWarmup> {
    let size = size?;
    if is_raster_image_path(path) {
        return (size <= crate::media::MAX_HOVER_IMAGE_BYTES).then_some(FileWarmup::Raster);
    }
    if size > crate::state::MAX_PREFETCH_FILE_BYTES as u64 {
        return None;
    }
    let lang = crate::diff_cache::language_of(path);
    let name = path.rsplit('/').next().unwrap_or(path);
    let plain = matches!(
        lang,
        "txt"
            | "md"
            | "mdx"
            | "rst"
            | "toml"
            | "yaml"
            | "yml"
            | "json"
            | "jsonl"
            | "ini"
            | "cfg"
            | "csv"
            | "log"
            | "svg"
            | "mmd"
            | "mermaid"
            | "lock"
    ) || matches!(name, "README" | "LICENSE" | "Makefile" | "Dockerfile");
    (plain || crate::highlight::has_syntax(lang)).then_some(FileWarmup::Text)
}

struct FilesPrefetch<'a> {
    state: &'a AppState,
    request: Option<(String, bool)>,
    image_bounds: Vec2,
}

impl FilesPrefetch<'_> {
    fn hover(
        &mut self,
        ui: &Ui,
        resp: &egui::Response,
        path: &str,
        directory: bool,
        size: Option<u64>,
    ) {
        let explorer = &self.state.explorer;
        let cwd = &explorer.current_cwd;
        if !resp.hovered() || cwd.is_empty() {
            return;
        }
        let raster = !directory && is_raster_image_path(path);
        let width = raster.then(|| {
            (
                self.image_bounds.x.to_bits(),
                ui.pixels_per_point().to_bits(),
            )
        });
        let key = resp.id.with((
            cwd,
            path,
            explorer.file_listing_revision,
            directory,
            size,
            width,
        ));
        crate::prefetch::on_hover(ui, key, resp.rect, || {
            let work = if directory {
                Some(FileWarmup::Directory)
            } else {
                file_warmup(path, size)
            };
            match work {
                Some(FileWarmup::Raster) => {
                    if !crate::local_diff::is_local_daemon(&self.state.daemon_url) {
                        return true;
                    }
                    let ctx = ui.ctx();
                    crate::media::prefetch_local_thumbnail(
                        ctx,
                        crate::media::explorer_image_uri(path, cwd, explorer.file_listing_revision),
                        self.image_bounds,
                        ui.pixels_per_point(),
                    )
                }
                Some(work) => {
                    if !self.state.can_prefetch_explorer() {
                        return false;
                    }
                    self.request = Some((path.to_owned(), work == FileWarmup::Directory));
                    true
                }
                None => true,
            }
        });
    }
}

pub(crate) fn show_files_tab(ui: &mut Ui, state: &mut AppState) {
    if state.explorer.preview_path.is_some() {
        show_file_preview(ui, state);
        return;
    }
    let p = state.palette;
    if state.selected_workspace_id.is_none() && state.selected_agent_id.is_none() {
        let hint = "Open a workspace to browse its files.";
        empty_state(ui, &p, Icon::Folder, "No workspace open", hint, None);
        return;
    }
    if state.explorer.current_cwd.is_empty() && state.selected_directory().is_some() {
        state.refresh_explorer_for_selected();
    }

    let view_mode = state.config.explorer_files_view;
    let cwd = state.explorer.current_cwd.clone();
    let has_expanded = !state.explorer.file_tree.expanded.is_empty();
    let mut action: Option<FilesAction> = None;
    let mut prefetch = FilesPrefetch {
        state,
        request: None,
        image_bounds: crate::media::explorer_image_bounds(
            ui.available_width() - 2.0 * super::FILE_PREVIEW_MARGIN,
        ),
    };

    with_explorer_state(view_id(), |view| {
        if view.last_file_tree_cwd != cwd {
            view.last_file_tree_cwd = cwd.clone();
            view.selected_file_path = None;
            view.reveal_selected_file = false;
            view.file_filter.clear();
        }

        // Rebuild flattened tree cache before the toolbar so Collapse All visibility knows
        // whether any directories exist.
        if view_mode == FilesViewMode::Tree {
            let fallback_root: &[crate::protocol::FileEntry] =
                if normalize_explorer_dir_path(&state.explorer.current_path).is_empty() {
                    &state.explorer.files
                } else {
                    &[]
                };
            view.file_tree_cache.ensure_fresh(
                &cwd,
                &state.explorer.file_tree,
                &state.explorer.git_ignore,
                fallback_root,
                &view.file_filter,
            );
        }

        let has_any_dirs = view.file_tree_cache.has_any_dirs();

        sub_bar(ui, &p, sub_bar_height(), |ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let modes = [
                    (FilesViewMode::Tree, FilesViewMode::Tree.label()),
                    (FilesViewMode::Folder, FilesViewMode::Folder.label()),
                ];
                if let Some(next_mode) = segmented_control(ui, &p, &modes, view_mode) {
                    let focus_dir = match next_mode {
                        FilesViewMode::Folder => view.selected_file_path.as_deref().and_then(|sel| {
                            view.file_tree_cache.rows().iter().find_map(|r| match r {
                                FileTreeRow::Dir { path, .. } if path == sel => Some(path.clone()),
                                FileTreeRow::File { path, parent, .. } if path == sel => {
                                    (!parent.is_empty()).then(|| parent.clone())
                                }
                                _ => None,
                            })
                        }),
                        FilesViewMode::Tree => {
                            let cur = normalize_explorer_dir_path(&state.explorer.current_path);
                            (!cur.is_empty()).then_some(cur)
                        }
                    };
                    if next_mode == FilesViewMode::Tree {
                        view.selected_file_path = focus_dir.clone();
                        view.reveal_selected_file = focus_dir.is_some();
                    }
                    action = Some(FilesAction::SwitchView {
                        mode: next_mode,
                        focus_dir,
                    });
                }
                if view_mode == FilesViewMode::Tree && (has_expanded || has_any_dirs) {
                    let resp = ui
                        .add_enabled_ui(has_expanded, |ui| {
                            IconButton::new(Icon::ListChevronsDownUp, "Collapse all folders")
                                .show(ui, &p)
                        })
                        .inner;
                    if resp.clicked() && has_expanded {
                        action = Some(FilesAction::CollapseAllTreeDirs);
                    }
                }
                let filter_width = ui.available_width().max(40.0);
                let resp = search_field(
                    ui,
                    &p,
                    "file_filter",
                    &mut view.file_filter,
                    "Filter files",
                    filter_width,
                );
                // Escape has taken the focus from the field.
                if resp.lost_focus()
                    && !view.file_filter.is_empty()
                    && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape))
                {
                    view.file_filter.clear();
                    resp.request_focus();
                }
            });
        });

        match view_mode {
            FilesViewMode::Tree => {
                // Re-sync cache if typing in the search field changed `view.file_filter`.
                let fallback_root: &[crate::protocol::FileEntry] =
                    if normalize_explorer_dir_path(&state.explorer.current_path).is_empty() {
                        &state.explorer.files
                    } else {
                        &[]
                    };
                view.file_tree_cache.ensure_fresh(
                    &cwd,
                    &state.explorer.file_tree,
                    &state.explorer.git_ignore,
                    fallback_root,
                    &view.file_filter,
                );
                if let Some(tree_action) =
                    show_files_tree_body(ui, state, &p, view, has_expanded, &mut prefetch)
                {
                    action = Some(tree_action);
                }
            }
            FilesViewMode::Folder => {
                if let Some(folder_action) =
                    show_files_folder_body(ui, state, &p, view, &mut prefetch)
                {
                    action = Some(folder_action);
                }
            }
        }
    });

    if let Some((path, directory)) = prefetch.request {
        state.prefetch_explorer(path, directory);
    }
    apply_files_action(ui, state, &cwd, action);
}

fn show_files_tree_body(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    view: &mut crate::diff_cache::ExplorerViewState,
    has_expanded: bool,
    prefetch: &mut FilesPrefetch<'_>,
) -> Option<FilesAction> {
    let root_cached = state.explorer.file_tree.get_dir("");
    let root_error = root_cached
        .and_then(|d| d.error.as_deref())
        .or(state.explorer.file_error.as_deref());
    let has_root_entries = root_cached.is_some_and(|d| !d.entries.is_empty())
        || (normalize_explorer_dir_path(&state.explorer.current_path).is_empty()
            && !state.explorer.files.is_empty());

    if let Some(error) = root_error
        && !has_root_entries
    {
        show_error(ui, p, error);
        return None;
    }

    let root_loading = (root_cached.is_none() && !state.explorer.files_loaded && !has_root_entries)
        || (state.explorer.file_tree.is_loading("") && !has_root_entries);
    if root_loading {
        show_waiting(ui, p, &state.connection, "Loading files");
        return None;
    }

    let rows = view.file_tree_cache.rows();
    let offers = FileOffers::of(state);
    if rows.is_empty() {
        let filtering = !view.file_filter.trim().is_empty();
        if !filtering
            && let Some(picked) = empty_area_menu(ui, p, offers, ui.cursor().top(), "")
        {
            return Some(picked);
        }
        if filtering {
            let clear = TextButton::new(ButtonKind::Secondary, "Clear filter");
            if empty_state(
                ui,
                p,
                Icon::Search,
                "No matching files",
                "Try a different name or path fragment.",
                Some(clear),
            ) {
                view.file_filter.clear();
                ui.ctx().request_repaint();
            }
        } else {
            empty_state(ui, p, Icon::Folder, "This workspace is empty", "", None);
        }
        return None;
    }

    let mut action: Option<FilesAction> = None;
    let tree_focus_id = ui.make_persistent_id("explorer_files_tree_focus");
    let list_rect = ui.available_rect_before_wrap();
    let typing = ui.ctx().text_edit_focused();
    let focused = ui.memory(|m| m.focused());
    let tree_focused = focused == Some(tree_focus_id);
    if tree_focused {
        ui.memory_mut(|m| {
            m.set_focus_lock_filter(
                tree_focus_id,
                egui::EventFilter {
                    vertical_arrows: true,
                    horizontal_arrows: true,
                    tab: false,
                    escape: false,
                },
            );
        });
    }

    let can_capture_nav =
        !typing && (tree_focused || (focused.is_none() && ui.rect_contains_pointer(list_rect)));
    if can_capture_nav {
        let nav_key = if let Some(delta) = ScrollKey::take_line(ui.ctx()) {
            if delta < 0.0 {
                Some(TreeNavKey::Up)
            } else if delta > 0.0 {
                Some(TreeNavKey::Down)
            } else {
                None
            }
        } else {
            ui.input_mut(|i| {
                if i.consume_key(egui::Modifiers::NONE, Key::ArrowDown) {
                    Some(TreeNavKey::Down)
                } else if i.consume_key(egui::Modifiers::NONE, Key::ArrowUp) {
                    Some(TreeNavKey::Up)
                } else if i.consume_key(egui::Modifiers::NONE, Key::ArrowRight) {
                    Some(TreeNavKey::Right)
                } else if i.consume_key(egui::Modifiers::NONE, Key::ArrowLeft) {
                    Some(TreeNavKey::Left)
                } else if i.consume_key(egui::Modifiers::NONE, Key::Enter) {
                    Some(TreeNavKey::Enter)
                } else {
                    None
                }
            })
        };
        if let Some(key) = nav_key {
            ui.memory_mut(|m| m.request_focus(tree_focus_id));
            match step_tree_keyboard_nav(rows, view.selected_file_path.as_deref(), key) {
                TreeNavOutcome::None => {}
                TreeNavOutcome::Select(path) => {
                    view.selected_file_path = Some(path);
                    view.reveal_selected_file = true;
                    ui.ctx().request_repaint();
                }
                TreeNavOutcome::Expand(path) => {
                    action = Some(FilesAction::ExpandTreeDir(path));
                }
                TreeNavOutcome::Collapse(path) => {
                    action = Some(FilesAction::CollapseTreeDir(path));
                }
                TreeNavOutcome::ToggleDir(path) => {
                    action = Some(FilesAction::ToggleTreeDir(path));
                }
                TreeNavOutcome::OpenFile(path) => {
                    action = Some(FilesAction::Preview(path));
                }
            }
        }
    }

    let reveal_idx = if std::mem::take(&mut view.reveal_selected_file) {
        view.selected_file_path.as_deref().and_then(|sel| {
            rows.iter()
                .position(|row| row.selectable_path() == Some(sel))
        })
    } else {
        None
    };

    ui.add_space(4.0);
    let row_h = ui_row(FILE_ROW_HEIGHT).round();
    let total_height = (rows.len() as f32 * row_h).round();
    let area = egui::ScrollArea::vertical().auto_shrink([false, false]);
    let mut clicked_select: Option<String> = None;
    let is_local = state.is_local_host();

    tab_scroll(ui, "files/tree", area, |ui, area| {
        area.show_viewport(ui, |ui, viewport| {
            let width = ui.available_width().floor();
            let origin = ui.max_rect().min;
            ui.set_height(total_height);

            if let Some(idx) = reveal_idx {
                let y = origin.y + (idx as f32 * row_h).round();
                scroll_into_view(ui, Rect::from_min_size(Pos2::new(origin.x, y), Vec2::new(1.0, row_h)));
            }

            let first = ((viewport.top() / row_h).floor().max(0.0) as usize).min(rows.len());
            let last = ((viewport.bottom() / row_h).ceil().max(0.0) as usize).min(rows.len());
            #[cfg(test)]
            LAST_PAINTED_TREE_ROWS.set(last.saturating_sub(first));

            let selected_path = view.selected_file_path.as_deref();
            for i in first..last {
                let row = &rows[i];
                let y = (origin.y + i as f32 * row_h).floor();
                let slot = Rect::from_min_size(Pos2::new(origin.x.floor(), y), Vec2::new(width, row_h));
                let lines = if p.win2k {
                    crate::win2k::lines_below(row.depth(), rows[i + 1..].iter().map(FileTreeRow::depth))
                } else {
                    0
                };
                let is_selected = row.selectable_path().is_some_and(|path| selected_path == Some(path));
                let is_focused = is_selected && tree_focused;
                if let Some(picked) = paint_file_tree_row(
                    ui,
                    p,
                    row,
                    slot,
                    lines,
                    is_selected,
                    is_focused,
                    has_expanded,
                    is_local,
                    tree_focus_id,
                    &mut clicked_select,
                    prefetch,
                    offers,
                ) {
                    action = Some(picked);
                }
            }
            let top = origin.y + total_height;
            if let Some(picked) = empty_area_menu(ui, p, offers, top, "") {
                action = Some(picked);
            }
        })
    });

    if let Some(path) = clicked_select {
        view.selected_file_path = Some(path);
    }

    action
}

#[allow(clippy::too_many_arguments)]
fn paint_file_tree_row(
    ui: &mut Ui,
    p: &Palette,
    row: &FileTreeRow,
    slot: Rect,
    lines: u32,
    is_selected: bool,
    is_focused: bool,
    has_expanded: bool,
    is_local: bool,
    tree_focus_id: Id,
    clicked_select: &mut Option<String>,
    prefetch: &mut FilesPrefetch<'_>,
    offers: FileOffers,
) -> Option<FilesAction> {
    let mut action = None;
    let cy = slot.center().y.round();
    // A menu or a tooltip of the row keeps the colours of its own surface.
    let base = p;
    let p = &base.in_row(is_selected);

    match row {
        FileTreeRow::Dir {
            path,
            name,
            depth,
            expanded,
            loading,
            ignored,
            ..
        } => {
            let id = ui.scope_id().with(("file_tree_dir", path));
            let resp = ui.interact(slot, id, Sense::click());
            if !*expanded && !*loading {
                prefetch.hover(ui, &resp, path, true, None);
            }
            let hot = resp.hovered() || resp.has_focus() || has_open_menu(ui, &resp);
            let chevron_x = chevron_x(slot, *depth);
            let icon_x = chevron_x + ICON_GAP_FROM_CHEVRON;
            paint_tree_row_chrome(ui, p, id, slot, icon_x, is_selected, hot, is_focused || resp.has_focus());
            paint_file_tree_indent_guides(ui, slot, *depth, lines, base);

            let icon_center = Pos2::new(icon_x, cy);
            let icon_color = if *ignored {
                p.foreground_extra_muted
            } else {
                p.foreground_muted
            };
            let name_color = if *ignored {
                p.foreground_extra_muted
            } else {
                p.foreground
            };

            if p.win2k {
                let at = Pos2::new(chevron_x + 0.5, cy);
                crate::win2k::paint_tree_box(ui.painter(), at, !*expanded);
                paint_icon(
                    ui,
                    if *expanded { Icon::FolderOpen } else { Icon::Folder },
                    icon_center,
                    16.0,
                    if *ignored { p.foreground_muted } else { p.foreground },
                );
            } else {
                let chevron = if *expanded {
                    Icon::ChevronDown
                } else {
                    Icon::ChevronRight
                };
                paint_icon(ui, chevron, Pos2::new(chevron_x, cy), 14.0, icon_color);
                let folder_icon = if *expanded {
                    Icon::FolderOpen
                } else {
                    Icon::Folder
                };
                paint_icon(ui, folder_icon, icon_center, 16.0, icon_color);
            }

            let left = (icon_x + NAME_GAP_FROM_ICON).round();
            let mut right = (row_rect(slot).right() - 8.0).floor();
            if *loading {
                let spinner_center = Pos2::new(right - 6.0, cy);
                paint_spinner(
                    ui.painter(),
                    spinner_center,
                    5.0,
                    p.foreground_muted,
                    ui.input(|i| i.time),
                );
                if crate::motion::is_on() {
                    ui.ctx().request_repaint();
                }
                right -= 18.0;
            }
            if *ignored {
                maybe_paint_ignored_badge(ui, p, left, &mut right, cy);
            }

            let font = ui_font(Weight::Regular, 13.0);
            let avail = (right - left).max(0.0);
            fit::lacks(ui.painter(), |width| width(name, &font) - avail);
            let galley = entry_name_galley(ui.painter(), name, font, name_color, avail, *ignored);
            let top = row_galley_top(ui.painter(), cy, &galley);
            ui.painter().galley(Pos2::new(left, top), galley, name_color);

            let state_label = if *loading {
                "loading"
            } else if *expanded {
                "expanded"
            } else {
                "collapsed"
            };
            let spoken = if *ignored {
                format!("{name}, {state_label}, ignored")
            } else {
                format!("{name}, {state_label}")
            };
            resp.widget_info(|| {
                egui::WidgetInfo::selected(
                    egui::Role::DisclosureTriangle,
                    ui.is_enabled(),
                    *expanded,
                    spoken.clone(),
                )
            });

            context_menu(&resp, |ui| {
                if menu_row(
                    ui,
                    base,
                    MenuRow {
                        icon: Some(if *expanded {
                            Icon::ChevronRight
                        } else {
                            Icon::ChevronDown
                        }),
                        label: if *expanded {
                            "Collapse folder"
                        } else {
                            "Expand folder"
                        },
                        ..Default::default()
                    },
                )
                .clicked()
                {
                    action = Some(FilesAction::ToggleTreeDir(path.clone()));
                }
                if menu_row(
                    ui,
                    base,
                    MenuRow {
                        icon: Some(Icon::FolderOpen),
                        label: "Open folder view here",
                        ..Default::default()
                    },
                )
                .clicked()
                {
                    action = Some(FilesAction::SwitchView {
                        mode: FilesViewMode::Folder,
                        focus_dir: Some(path.clone()),
                    });
                }
                if menu_row(
                    ui,
                    base,
                    MenuRow {
                        icon: Some(Icon::RefreshCw),
                        label: "Refresh folder",
                        ..Default::default()
                    },
                )
                .clicked()
                {
                    action = Some(FilesAction::RefreshTreeDir(path.clone()));
                }
                if *expanded
                    && menu_row(
                        ui,
                        base,
                        MenuRow {
                            icon: Some(Icon::ListChevronsDownUp),
                            label: "Collapse subtree",
                            ..Default::default()
                        },
                    )
                    .clicked()
                {
                    action = Some(FilesAction::CollapseTreeSubtree(path.clone()));
                }
                if has_expanded
                    && menu_row(
                        ui,
                        base,
                        MenuRow {
                            icon: Some(Icon::ListCollapse),
                            label: "Collapse all",
                            ..Default::default()
                        },
                    )
                    .clicked()
                {
                    action = Some(FilesAction::CollapseAllTreeDirs);
                }
                menu_separator(ui, base);
                if menu_row(
                    ui,
                    base,
                    MenuRow {
                        icon: Some(Icon::Copy),
                        label: "Copy relative path",
                        ..Default::default()
                    },
                )
                .clicked()
                {
                    action = Some(FilesAction::CopyRelative(path.clone()));
                }
                if menu_row(
                    ui,
                    base,
                    MenuRow {
                        icon: Some(Icon::Copy),
                        label: "Copy full path",
                        ..Default::default()
                    },
                )
                .clicked()
                {
                    action = Some(FilesAction::CopyFull(path.clone()));
                }
                if is_local
                    && menu_row(
                        ui,
                        base,
                        MenuRow {
                            icon: Some(Icon::ExternalLink),
                            label: "Open externally",
                            ..Default::default()
                        },
                    )
                    .clicked()
                {
                    action = Some(FilesAction::OpenExternally {
                        path: path.clone(),
                        folder: true,
                    });
                }
                entry_rows(ui, base, offers, path, true, &mut action);
            });

            flow::opens(&resp);
            if resp.clicked() {
                ui.memory_mut(|m| m.request_focus(tree_focus_id));
                *clicked_select = Some(path.clone());
                action = Some(FilesAction::ToggleTreeDir(path.clone()));
            }
            if !has_open_menu(ui, &resp) {
                if *ignored {
                    tooltip(resp, base, &format!("{path}\n{IGNORED_TOOLTIP}"), None);
                } else {
                    tooltip(resp, base, path, None);
                }
            }
        }
        FileTreeRow::File {
            path,
            name,
            depth,
            size,
            ignored,
            ..
        } => {
            let id = ui.scope_id().with(("file_tree_file", path));
            let resp = ui.interact(slot, id, Sense::click());
            prefetch.hover(ui, &resp, path, false, *size);
            let hot = resp.hovered() || resp.has_focus() || has_open_menu(ui, &resp);
            let chevron_x = chevron_x(slot, *depth);
            let icon_x = chevron_x + ICON_GAP_FROM_CHEVRON;
            paint_tree_row_chrome(ui, p, id, slot, icon_x, is_selected, hot, is_focused || resp.has_focus());
            paint_file_tree_indent_guides(ui, slot, *depth, lines, base);

            if *ignored {
                paint_file_icon_alpha(
                    ui,
                    FileIcon::for_name(name),
                    Pos2::new(icon_x, cy),
                    16.0,
                    IGNORED_ICON_ALPHA,
                );
            } else {
                paint_file_icon(ui, FileIcon::for_name(name), Pos2::new(icon_x, cy), 16.0);
            }

            let left = (icon_x + NAME_GAP_FROM_ICON).round();
            let mut right = (row_rect(slot).right() - 8.0).floor();
            if let Some(bytes) = *size {
                maybe_paint_file_size(ui, p, left, &mut right, cy, bytes);
            }
            if *ignored {
                maybe_paint_ignored_badge(ui, p, left, &mut right, cy);
            }

            let name_color = if *ignored {
                p.foreground_extra_muted
            } else {
                p.foreground
            };
            let font = ui_font(Weight::Regular, 13.0);
            let avail = (right - left).max(0.0);
            fit::lacks(ui.painter(), |width| width(name, &font) - avail);
            let galley = entry_name_galley(ui.painter(), name, font, name_color, avail, *ignored);
            let top = row_galley_top(ui.painter(), cy, &galley);
            ui.painter().galley(Pos2::new(left, top), galley, name_color);

            let spoken = if *ignored {
                format!("{name}, ignored")
            } else {
                name.clone()
            };
            resp.widget_info(|| {
                egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), is_selected, spoken.clone())
            });

            context_menu(&resp, |ui| {
                if menu_row(
                    ui,
                    base,
                    MenuRow {
                        icon: Some(Icon::Eye),
                        label: "Preview file",
                        ..Default::default()
                    },
                )
                .clicked()
                {
                    action = Some(FilesAction::Preview(path.clone()));
                }
                menu_separator(ui, base);
                if menu_row(
                    ui,
                    base,
                    MenuRow {
                        icon: Some(Icon::Copy),
                        label: "Copy relative path",
                        ..Default::default()
                    },
                )
                .clicked()
                {
                    action = Some(FilesAction::CopyRelative(path.clone()));
                }
                if menu_row(
                    ui,
                    base,
                    MenuRow {
                        icon: Some(Icon::Copy),
                        label: "Copy full path",
                        ..Default::default()
                    },
                )
                .clicked()
                {
                    action = Some(FilesAction::CopyFull(path.clone()));
                }
                if is_local
                    && menu_row(
                        ui,
                        base,
                        MenuRow {
                            icon: Some(Icon::ExternalLink),
                            label: "Open externally",
                            ..Default::default()
                        },
                    )
                    .clicked()
                {
                    action = Some(FilesAction::OpenExternally {
                        path: path.clone(),
                        folder: false,
                    });
                }
                entry_rows(ui, base, offers, path, false, &mut action);
            });

            if resp.clicked() {
                ui.memory_mut(|m| m.request_focus(tree_focus_id));
                *clicked_select = Some(path.clone());
                action = Some(FilesAction::Preview(path.clone()));
            }
            if !has_open_menu(ui, &resp) {
                if *ignored {
                    tooltip(resp, base, &format!("{path}\n{IGNORED_TOOLTIP}"), None);
                } else {
                    tooltip(resp, base, path, None);
                }
            }
        }
        FileTreeRow::Loading { depth, .. } => {
            paint_file_tree_indent_guides(ui, slot, *depth, lines, p);
            let left = chevron_x(slot, *depth) + ICON_GAP_FROM_CHEVRON;
            paint_spinner(
                ui.painter(),
                Pos2::new(left, cy),
                4.5,
                p.foreground_muted,
                ui.input(|i| i.time),
            );
            if crate::motion::is_on() {
                ui.ctx().request_repaint();
            }
            let text_left = left + 12.0;
            let text_w = (row_rect(slot).right() - 8.0 - text_left).max(0.0);
            paint_truncated_text(
                ui.painter(),
                text_left,
                cy,
                text_w,
                "Loading",
                ui_font(Weight::Regular, 12.0),
                p.foreground_extra_muted,
            );
        }
        FileTreeRow::Error {
            dir_path,
            message,
            depth,
        } => {
            let id = ui.scope_id().with(("file_tree_err", dir_path));
            let resp = ui.interact(slot, id, Sense::click());
            let err_rect = row_rect(slot);
            paint_hover(ui, p, id, err_rect, row_radius(p, 6), resp.hovered() || resp.has_focus());
            if resp.has_focus() {
                paint_row_focus(ui, p, err_rect);
            }
            paint_file_tree_indent_guides(ui, slot, *depth, lines, p);
            let danger = p.status_text(p.status_danger, p.surface_sidebar);
            let icon_x = chevron_x(slot, *depth) + ICON_GAP_FROM_CHEVRON;
            paint_icon(ui, Icon::CircleAlert, Pos2::new(icon_x, cy), 14.0, danger);
            let left = (icon_x + NAME_GAP_FROM_ICON).round();
            let right = (err_rect.right() - 8.0).floor();
            let font = ui_font(Weight::Regular, 12.0);
            let galley = middle_elided_galley(
                ui.painter(),
                message,
                font,
                danger,
                (right - left).max(0.0),
            );
            let top = row_galley_top(ui.painter(), cy, &galley);
            ui.painter().galley(Pos2::new(left, top), galley, danger);
            resp.widget_info(|| {
                egui::WidgetInfo::labeled(
                    egui::Role::Button,
                    ui.is_enabled(),
                    format!("{dir_path} could not load: {message}. Retry loading folder."),
                )
            });
            if resp.clicked() {
                action = Some(FilesAction::RefreshTreeDir(dir_path.clone()));
            }
            let tip = if message.is_empty() {
                "Retry loading folder".to_owned()
            } else {
                format!("{message}\nClick to retry")
            };
            tooltip(resp, base, &tip, None);
        }
    }

    action
}

/// The middle of the arrow of a row of the tree.
fn chevron_x(slot: Rect, depth: u16) -> f32 {
    (slot.left() + TREE_LEFT_PAD + f32::from(depth) * TREE_INDENT_STEP + CHEVRON_SLOT * 0.5).round()
}

/// The part of a row that lights up, the same as in the folder view.
fn row_rect(slot: Rect) -> Rect {
    slot.shrink2(Vec2::new(MARGIN, 0.0))
}

fn paint_tree_row_chrome(
    ui: &Ui,
    p: &Palette,
    id: Id,
    slot: Rect,
    icon_x: f32,
    selected: bool,
    hot: bool,
    focused: bool,
) {
    const RADIUS: u8 = 6;
    let mut rect = row_rect(slot);
    if p.win2k {
        // The lines of the tree stay outside.
        rect.min.x = icon_x - 11.0;
    }
    let radius = row_radius_px(p, RADIUS);
    if selected && (p.win2k || p.macos9 || p.nextstep) {
        ui.painter().rect_filled(rect, 0.0, selected_fill(p));
    } else if selected {
        paint_selection(ui.painter(), p, rect, radius, selected_fill(p));
    } else {
        paint_hover(ui, p, id, rect, CornerRadius::same(radius), hot);
    }
    if focused {
        paint_row_focus(ui, p, rect);
    }
}

/// The frame of the row that the keyboard is on.
fn paint_row_focus(ui: &Ui, p: &Palette, rect: Rect) {
    if p.win2k {
        crate::win2k::paint_focus(ui.painter(), rect.shrink(1.0), p.foreground);
    } else {
        ui.painter()
            .rect_stroke(rect, row_radius(p, 6), Stroke::new(1.0, p.border_focus), StrokeKind::Inside);
    }
}

fn paint_file_tree_indent_guides(ui: &Ui, slot: Rect, depth: u16, lines: u32, p: &Palette) {
    if p.win2k {
        let icon_x = chevron_x(slot, depth) + ICON_GAP_FROM_CHEVRON;
        let icon = Rect::from_center_size(Pos2::new(icon_x, slot.center().y), Vec2::splat(16.0));
        return crate::win2k::paint_tree_lines(
            ui.painter(),
            icon,
            Some(icon.left()),
            slot.y_range(),
            TREE_INDENT_STEP,
            depth,
            lines,
        );
    }
    for level in 0..depth {
        let x = (slot.left()
            + TREE_LEFT_PAD
            + f32::from(level) * TREE_INDENT_STEP
            + CHEVRON_SLOT * 0.5)
            .floor();
        paint_vertical_rule(ui, x, slot.y_range(), p.tree_guide);
    }
}

fn show_files_folder_body(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    view: &mut crate::diff_cache::ExplorerViewState,
    prefetch: &mut FilesPrefetch<'_>,
) -> Option<FilesAction> {
    let mut action = None;
    if !normalize_explorer_dir_path(&state.explorer.current_path).is_empty() {
        action = show_breadcrumbs(ui, state, p);
    }
    if let Some(error) = &state.explorer.file_error {
        show_error(ui, p, error);
        return action;
    }
    if !state.explorer.files_loaded && state.explorer.files.is_empty() {
        show_waiting(ui, p, &state.connection, "Loading files");
        return action;
    }
    view.file_filter_cache.ensure_fresh(
        &state.explorer.current_cwd,
        &state.explorer.current_path,
        &state.explorer.files,
        &view.file_filter,
    );
    let indices = view.file_filter_cache.indices();
    let offers = FileOffers::of(state);
    let current_dir = normalize_explorer_dir_path(&state.explorer.current_path);
    if indices.is_empty() {
        let filtering = !state.explorer.files.is_empty() && !view.file_filter.trim().is_empty();
        if !filtering
            && let Some(picked) = empty_area_menu(ui, p, offers, ui.cursor().top(), &current_dir)
        {
            action = Some(picked);
        }
        if filtering {
            let clear = TextButton::new(ButtonKind::Secondary, "Clear filter");
            if empty_state(
                ui,
                p,
                Icon::Search,
                "No matching files",
                "Try a different name or path fragment.",
                Some(clear),
            ) {
                view.file_filter.clear();
                ui.ctx().request_repaint();
            }
        } else {
            let (icon, title) = if state.explorer.files.is_empty() {
                (Icon::Folder, "This folder is empty")
            } else {
                (Icon::Search, "No matching files")
            };
            empty_state(ui, p, icon, title, "", None);
        }
        return action;
    }
    ui.add_space(4.0);
    let parent_ignored = state.explorer.git_ignore.is_ancestor_ignored(&current_dir);
    let key = format!("files/{}", state.explorer.current_path);
    let area = egui::ScrollArea::vertical().auto_shrink([false, false]);
    let row_h = ui_row(FILE_ROW_HEIGHT).round();
    let is_local = state.is_local_host();
    tab_scroll(ui, &key, area, |ui, area| {
        area.show_rows(ui, row_h, indices.len(), |ui, range| {
            let at_end = range.end == indices.len();
            for &index in &indices[range] {
                let entry = &state.explorer.files[index];
                let rel_path = normalize_explorer_entry_path(&current_dir, &entry.path, &entry.name);
                let ignored = parent_ignored
                    || state.explorer.git_ignore.is_direct_ignored(&current_dir, &rel_path);
                if let Some(picked) = folder_file_row(ui, p, entry, row_h, ignored, is_local, prefetch, offers) {
                    action = Some(picked);
                }
            }
            if at_end && let Some(picked) = empty_area_menu(ui, p, offers, ui.cursor().top(), &current_dir) {
                action = Some(picked);
            }
        })
    });
    action
}

fn show_breadcrumbs(ui: &mut Ui, state: &AppState, p: &Palette) -> Option<FilesAction> {
    let root = state
        .explorer
        .current_cwd
        .rsplit(['/', '\\'])
        .find(|s| !s.is_empty())
        .unwrap_or("/");
    let path = state.explorer.current_path.trim_matches('/');
    let mut crumbs = vec![(root, None)];
    let ends = path.match_indices('/').map(|(at, _)| at);
    // The daemon calls the workspace's own folder ".".
    let whole = (path != ".").then_some(path.len());
    for end in ends.chain(whole) {
        let name = path[..end].rsplit('/').next().unwrap_or_default();
        crumbs.push((name, Some(path[..end].to_owned())));
    }
    let mut action = None;
    egui::Frame::new()
        .inner_margin(egui::Margin {
            left: 12,
            right: 12,
            top: 8,
            bottom: 2,
        })
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                let last = crumbs.len() - 1;
                let row_h = ui_row(20.0).round();
                for (i, (name, target)) in crumbs.into_iter().enumerate() {
                    if i > 0 {
                        let (slot, _) =
                            ui.allocate_exact_size(Vec2::new(14.0, row_h), Sense::hover());
                        let tint = p.foreground_extra_muted;
                        paint_icon(ui, Icon::ChevronRight, slot.center(), 12.0, tint);
                    }
                    if crumb(ui, p, name, i == last).clicked() {
                        action = Some(FilesAction::OpenFolder(target));
                    }
                }
            });
        });
    action
}

fn crumb(ui: &mut Ui, p: &Palette, name: &str, current: bool) -> Response {
    let font = ui_font(if current { Weight::Medium } else { Weight::Regular }, 12.0);
    let max_w = (ui.available_width() - 8.0).max(24.0);
    let full = cached_no_wrap_galley(ui.painter(), name, font.clone(), Color32::PLACEHOLDER);
    let elided = full.size().x > max_w;
    let galley = if elided {
        middle_elided_galley(ui.painter(), name, font, Color32::PLACEHOLDER, max_w)
    } else {
        full
    };
    let size = Vec2::new((galley.size().x + 8.0).ceil(), ui_row(20.0).round());
    let sense = if current {
        Sense::hover()
    } else {
        Sense::click()
    };
    let (rect, resp) = ui.allocate_exact_size(size, sense);
    let hovered = !current && (resp.hovered() || resp.has_focus());
    paint_hover(ui, p, resp.id, rect, row_radius(p, 4), hovered);
    if !current {
        paint_focus_ring(ui, p, rect, &resp);
    }
    let color = if current || hovered {
        p.foreground
    } else {
        p.foreground_muted
    };
    let at = Pos2::new(
        (rect.center().x - galley.size().x * 0.5).round(),
        row_galley_top(ui.painter(), rect.center().y, &galley),
    );
    ui.painter()
        .galley_with_override_text_color(at, galley, color);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, !current, name));
    let resp = if elided {
        tooltip(resp, p, name, None)
    } else {
        resp
    };
    if current {
        resp
    } else {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    }
}

#[allow(clippy::too_many_arguments)]
fn folder_file_row(
    ui: &mut Ui,
    p: &Palette,
    entry: &crate::protocol::FileEntry,
    row_h: f32,
    ignored: bool,
    is_local: bool,
    prefetch: &mut FilesPrefetch<'_>,
    offers: FileOffers,
) -> Option<FilesAction> {
    let is_dir = entry.kind == "directory";
    let size = Vec2::new(ui.available_width(), row_h);
    let (slot, resp) = ui.allocate_exact_size(size, Sense::click());
    let spoken = if ignored {
        format!("{}, ignored", entry.name)
    } else {
        entry.name.clone()
    };
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), spoken.clone()));
    let rect = row_rect(slot);
    let hot = resp.hovered() || resp.has_focus() || has_open_menu(ui, &resp);
    paint_hover(ui, p, resp.id, rect, row_radius(p, 6), hot);
    if resp.has_focus() {
        paint_row_focus(ui, p, rect);
    }
    let cy = rect.center().y.round();
    let icon_at = Pos2::new((rect.left() + 16.0).round(), cy);
    if is_dir {
        let icon = if hot { Icon::FolderOpen } else { Icon::Folder };
        let icon_color = if ignored {
            p.foreground_extra_muted
        } else {
            p.foreground_muted
        };
        paint_icon(ui, icon, icon_at, 16.0, icon_color);
    } else if ignored {
        paint_file_icon_alpha(ui, FileIcon::for_name(&entry.name), icon_at, 16.0, IGNORED_ICON_ALPHA);
    } else {
        paint_file_icon(ui, FileIcon::for_name(&entry.name), icon_at, 16.0);
    }
    let left = (rect.left() + 32.0).round();
    let mut right = (rect.right() - 8.0).floor();
    if let Some(bytes) = entry.size.filter(|_| !is_dir) {
        maybe_paint_file_size(ui, p, left, &mut right, cy, bytes);
    }
    if ignored {
        maybe_paint_ignored_badge(ui, p, left, &mut right, cy);
    }
    let name_color = if ignored {
        p.foreground_extra_muted
    } else {
        p.foreground
    };
    let font = ui_font(Weight::Regular, 13.0);
    let avail = (right - left).max(0.0);
    fit::lacks(ui.painter(), |width| width(&entry.name, &font) - avail);
    let name = entry_name_galley(ui.painter(), &entry.name, font, name_color, avail, ignored);
    let top = row_galley_top(ui.painter(), cy, &name);
    ui.painter().galley(Pos2::new(left, top), name, name_color);

    let mut action = None;
    let rel_path = normalize_explorer_dir_path(&entry.path);
    let path_for_menu = if rel_path.is_empty() {
        entry.name.clone()
    } else {
        rel_path
    };
    prefetch.hover(ui, &resp, &path_for_menu, is_dir, entry.size);
    context_menu(&resp, |ui| {
        if is_dir {
            if menu_row(
                ui,
                p,
                MenuRow {
                    icon: Some(Icon::FolderOpen),
                    label: "Open folder",
                    ..Default::default()
                },
            )
            .clicked()
            {
                action = Some(FilesAction::OpenFolder(Some(path_for_menu.clone())));
            }
            if menu_row(
                ui,
                p,
                MenuRow {
                    icon: Some(Icon::ListOrdered),
                    label: "Reveal in tree view",
                    ..Default::default()
                },
            )
            .clicked()
            {
                action = Some(FilesAction::SwitchView {
                    mode: FilesViewMode::Tree,
                    focus_dir: Some(path_for_menu.clone()),
                });
            }
            if menu_row(
                ui,
                p,
                MenuRow {
                    icon: Some(Icon::RefreshCw),
                    label: "Refresh folder",
                    ..Default::default()
                },
            )
            .clicked()
            {
                action = Some(FilesAction::RefreshTreeDir(path_for_menu.clone()));
            }
        } else {
            if menu_row(
                ui,
                p,
                MenuRow {
                    icon: Some(Icon::Eye),
                    label: "Preview file",
                    ..Default::default()
                },
            )
            .clicked()
            {
                action = Some(FilesAction::Preview(path_for_menu.clone()));
            }
        }
        menu_separator(ui, p);
        if menu_row(
            ui,
            p,
            MenuRow {
                icon: Some(Icon::Copy),
                label: "Copy relative path",
                ..Default::default()
            },
        )
        .clicked()
        {
            action = Some(FilesAction::CopyRelative(path_for_menu.clone()));
        }
        if menu_row(
            ui,
            p,
            MenuRow {
                icon: Some(Icon::Copy),
                label: "Copy full path",
                ..Default::default()
            },
        )
        .clicked()
        {
            action = Some(FilesAction::CopyFull(path_for_menu.clone()));
        }
        if is_local
            && menu_row(
                ui,
                p,
                MenuRow {
                    icon: Some(Icon::ExternalLink),
                    label: "Open externally",
                    ..Default::default()
                },
            )
            .clicked()
        {
            action = Some(FilesAction::OpenExternally {
                path: path_for_menu.clone(),
                folder: is_dir,
            });
        }
        entry_rows(ui, p, offers, &path_for_menu, is_dir, &mut action);
    });

    if resp.clicked() {
        action = Some(if is_dir {
            FilesAction::OpenFolder(Some(path_for_menu.clone()))
        } else {
            FilesAction::Preview(path_for_menu.clone())
        });
    }
    if !has_open_menu(ui, &resp) {
        if ignored {
            tooltip(resp, p, &format!("{path_for_menu}\n{IGNORED_TOOLTIP}"), None);
        } else {
            tooltip(resp, p, &path_for_menu, None);
        }
    }
    action
}

/// The rows at the end of the menu of a file or folder, in the tree and in the folder view.
fn entry_rows(
    ui: &mut Ui,
    p: &Palette,
    offers: FileOffers,
    path: &str,
    folder: bool,
    action: &mut Option<FilesAction>,
) {
    let mut take = |picked: Option<FileAction>| {
        if let Some(picked) = picked {
            *action = Some(FilesAction::File(picked));
        }
    };
    // "Open externally" does this for a folder.
    if !folder {
        take(file_menu::show_row(ui, p, offers, path, folder));
    }
    take(file_menu::use_rows(ui, p, path, folder));
    if offers.can_change() {
        menu_separator(ui, p);
    }
    if folder {
        take(file_menu::create_rows(ui, p, offers, path));
    }
    take(file_menu::change_rows(ui, p, offers, path, folder));
}

/// The menu of the free room from `top` down to the end of the panel, for the folder `parent`.
fn empty_area_menu(ui: &mut Ui, p: &Palette, offers: FileOffers, top: f32, parent: &str) -> Option<FilesAction> {
    let rect = Rect::from_x_y_ranges(ui.max_rect().x_range(), top..=ui.clip_rect().bottom());
    if !offers.can_create() || rect.height() < 1.0 {
        return None;
    }
    let resp = ui.interact(rect, ui.scope_id().with("empty_area"), Sense::click());
    let mut action = None;
    context_menu(&resp, |ui| {
        action = file_menu::create_rows(ui, p, offers, parent).map(FilesAction::File);
        menu_separator(ui, p);
        let refresh = MenuRow { icon: Some(Icon::RefreshCw), label: "Refresh folder", ..Default::default() };
        if menu_row(ui, p, refresh).clicked() {
            action = Some(FilesAction::RefreshTreeDir(parent.to_owned()));
        }
    });
    action
}

fn apply_files_action(
    ui: &Ui,
    state: &mut AppState,
    cwd: &str,
    action: Option<FilesAction>,
) {
    match action {
        Some(FilesAction::SwitchView { mode, focus_dir }) => {
            if mode == FilesViewMode::Folder {
                with_explorer_state(view_id(), |view| view.file_filter.clear());
            } else if let Some(ref dir) = focus_dir {
                with_explorer_state(view_id(), |view| {
                    view.selected_file_path = Some(dir.clone());
                    view.reveal_selected_file = true;
                });
            }
            state.set_explorer_files_view(mode, focus_dir);
            ui.ctx().request_repaint();
        }
        Some(FilesAction::OpenFolder(path)) => {
            with_explorer_state(view_id(), |view| view.file_filter.clear());
            state.open_explorer_folder(path);
            if state.explorer.files_loaded {
                ui.ctx().request_discard("opening the cached directory");
            }
            ui.ctx().request_repaint();
        }
        Some(FilesAction::ToggleTreeDir(path)) => {
            let opened = state.toggle_explorer_tree_dir(&path);
            if opened && state.explorer.file_tree.get_dir(&path).is_some() {
                ui.ctx().request_discard("opening the cached directory");
            }
            ui.ctx().request_repaint();
        }
        Some(FilesAction::ExpandTreeDir(path)) => {
            state.expand_explorer_tree_dir(&path);
            ui.ctx().request_repaint();
        }
        Some(FilesAction::CollapseTreeDir(path)) => {
            state.collapse_explorer_tree_dir(&path);
            ui.ctx().request_repaint();
        }
        Some(FilesAction::CollapseTreeSubtree(path)) => {
            state.collapse_explorer_tree_subtree(&path);
            ui.ctx().request_repaint();
        }
        Some(FilesAction::CollapseAllTreeDirs) => {
            state.collapse_all_explorer_tree_dirs();
            ui.ctx().request_repaint();
        }
        Some(FilesAction::RefreshTreeDir(path)) => {
            state.refresh_explorer_tree_dir(&path);
            ui.ctx().request_repaint();
        }
        Some(FilesAction::Preview(path)) if is_raster_image_path(&path) => {
            state.explorer.preview_request = None;
            state.explorer.preview_path = Some(path);
            state.explorer.preview_error = None;
            state.explorer.preview_content.clear();
            state.changes.pane(crate::pane::Pane::Explorer);
            ui.ctx().request_discard("opening the image preview");
        }
        Some(FilesAction::Preview(path)) if state.explorer.open_prefetched_file(&path) => {
            state.changes.pane(crate::pane::Pane::Explorer);
            ui.ctx().request_discard("showing the prefetched file");
        }
        Some(FilesAction::Preview(path)) => {
            state.explorer.preview_error = None;
            state.request_explorer_preview(cwd.to_owned(), path);
        }
        Some(FilesAction::CopyRelative(path)) => {
            write_clipboard_text(ui.ctx(), &path);
            state.show_toast(Toast::done("Copied relative path"));
        }
        Some(FilesAction::CopyFull(path)) => {
            let full = Path::new(cwd).join(&path);
            write_clipboard_text(ui.ctx(), &full.to_string_lossy());
            state.show_toast(Toast::done("Copied path"));
        }
        Some(FilesAction::OpenExternally { path, folder }) => {
            let full = Path::new(cwd).join(&path);
            if let Err(err) = open_external_file(&full) {
                let title = if folder {
                    "Could not open the folder"
                } else {
                    "Could not open the file"
                };
                state.show_toast(Toast::failed(title).detail(err));
            }
        }
        Some(FilesAction::File(action)) => file_menu::apply(state, cwd, action),
        None => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff_cache::FileTreeCache;
    use crate::protocol::FileEntry;
    use crate::state::{
        ExplorerTab, FileTreeStore, GitIgnoreCache, MAX_EXPLORER_CACHED_DIRS,
        MAX_GITIGNORE_CACHED_DIRS, normalize_explorer_dir_path,
    };
    use crate::ui::explorer::show_right_explorer;

    fn dir_entry(path: &str) -> FileEntry {
        let name = path.rsplit('/').next().unwrap_or(path).to_owned();
        FileEntry {
            name,
            path: path.to_owned(),
            kind: "directory".into(),
            size: None,
        }
    }

    fn file_entry(path: &str, size: u64) -> FileEntry {
        let name = path.rsplit('/').next().unwrap_or(path).to_owned();
        FileEntry {
            name,
            path: path.to_owned(),
            kind: "file".into(),
            size: Some(size),
        }
    }

    fn sample_store() -> FileTreeStore {
        let mut store = FileTreeStore::default();
        store.apply_loaded(
            ".",
            vec![
                file_entry("README.md", 1200),
                dir_entry("src"),
                dir_entry("docs"),
                file_entry("Cargo.toml", 512),
            ],
            None,
        );
        store.apply_loaded(
            "src",
            vec![
                file_entry("src/main.rs", 2048),
                dir_entry("src/ui"),
                file_entry("src/lib.rs", 1024),
            ],
            None,
        );
        store.apply_loaded(
            "src/ui",
            vec![
                file_entry("src/ui/explorer.rs", 4096),
                file_entry("src/ui/widgets.rs", 8192),
            ],
            None,
        );
        store.apply_loaded(
            "docs",
            vec![file_entry("docs/guide.md", 300)],
            None,
        );
        store
    }

    #[test]
    fn normalize_paths_handles_root_dots_and_slashes() {
        assert_eq!(normalize_explorer_dir_path(""), "");
        assert_eq!(normalize_explorer_dir_path("."), "");
        assert_eq!(normalize_explorer_dir_path("./"), "");
        assert_eq!(normalize_explorer_dir_path("/"), "");
        assert_eq!(normalize_explorer_dir_path("./src/ui/"), "src/ui");
        assert_eq!(normalize_explorer_dir_path("/src/ui"), "src/ui");
    }

    #[test]
    fn tree_flattening_orders_dirs_first_and_respects_expand_collapse() {
        let mut store = sample_store();
        let mut cache = FileTreeCache::default();

        // Collapsed root: dirs sorted case-insensitively, then files.
        cache.ensure_fresh("/repo", &store, &GitIgnoreCache::default(), &[], "");
        let names: Vec<(&str, u16)> = cache
            .rows()
            .iter()
            .map(|r| match r {
                FileTreeRow::Dir { name, depth, .. } | FileTreeRow::File { name, depth, .. } => {
                    (name.as_str(), *depth)
                }
                _ => ("?", 0),
            })
            .collect();
        assert_eq!(
            names,
            vec![
                ("docs", 0),
                ("src", 0),
                ("Cargo.toml", 0),
                ("README.md", 0),
            ]
        );

        // Expand src and src/ui.
        assert!(!store.expand("src"), "src is already cached");
        assert!(!store.expand("src/ui"), "src/ui is already cached");
        cache.ensure_fresh("/repo", &store, &GitIgnoreCache::default(), &[], "");
        let paths: Vec<(&str, u16)> = cache
            .rows()
            .iter()
            .filter_map(|r| match r {
                FileTreeRow::Dir { path, depth, .. } | FileTreeRow::File { path, depth, .. } => {
                    Some((path.as_str(), *depth))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            paths,
            vec![
                ("docs", 0),
                ("src", 0),
                ("src/ui", 1),
                ("src/ui/explorer.rs", 2),
                ("src/ui/widgets.rs", 2),
                ("src/lib.rs", 1),
                ("src/main.rs", 1),
                ("Cargo.toml", 0),
                ("README.md", 0),
            ]
        );

        // Collapsing subtree "src" collapses both "src" and "src/ui".
        assert!(store.collapse_subtree("src"));
        assert!(store.expanded.is_empty());
        cache.ensure_fresh("/repo", &store, &GitIgnoreCache::default(), &[], "");
        assert_eq!(cache.rows().len(), 4);
    }

    #[test]
    fn lazy_load_deduplicates_requests_and_shows_loading_and_error_rows() {
        let mut store = FileTreeStore::default();
        store.apply_loaded("", vec![dir_entry("lazy"), dir_entry("broken")], None);

        // First expand triggers fetch; repeated expand or begin_loading while in-flight deduplicates.
        assert!(store.expand("lazy"));
        assert!(!store.expand("lazy"));
        assert!(!store.begin_loading("lazy"));
        assert!(store.is_loading("lazy"));

        // Collapsing and re-expanding while still in-flight must not request twice.
        assert!(store.collapse("lazy"));
        assert!(!store.expand("lazy"));
        assert!(store.is_loading("lazy"));

        let mut cache = FileTreeCache::default();
        cache.ensure_fresh("/repo", &store, &GitIgnoreCache::default(), &[], "");
        // Root entries sort alphabetically: "broken" [0], "lazy" [1], loading row [2].
        assert!(matches!(
            &cache.rows()[0],
            FileTreeRow::Dir { path, expanded: false, .. } if path == "broken"
        ));
        assert!(matches!(
            &cache.rows()[1],
            FileTreeRow::Dir { path, expanded: true, loading: true, .. } if path == "lazy"
        ));
        assert!(matches!(
            &cache.rows()[2],
            FileTreeRow::Loading { dir_path, depth: 1 } if dir_path == "lazy"
        ));

        // Once loaded, loading placeholder is replaced by real children and subsequent expand needs no fetch.
        store.apply_loaded("lazy", vec![file_entry("lazy/child.rs", 99)], None);
        assert!(!store.is_loading("lazy"));
        cache.ensure_fresh("/repo", &store, &GitIgnoreCache::default(), &[], "");
        assert!(matches!(
            &cache.rows()[2],
            FileTreeRow::File { path, depth: 1, .. } if path == "lazy/child.rs"
        ));
        store.collapse("lazy");
        assert!(!store.expand("lazy"), "cached dir must not re-fetch");

        // Error on a subdirectory renders inline Error row without hiding root siblings.
        assert!(store.expand("broken"));
        store.apply_loaded("broken", Vec::new(), Some("Permission denied".into()));
        cache.ensure_fresh("/repo", &store, &GitIgnoreCache::default(), &[], "");
        assert!(cache.rows().iter().any(|r| matches!(
            r,
            FileTreeRow::Error { dir_path, message, depth: 1 }
                if dir_path == "broken" && message == "Permission denied"
        )));
    }

    #[test]
    fn directory_cache_eviction_is_bounded_and_preserves_root() {
        let mut store = FileTreeStore::default();
        store.apply_loaded("", vec![dir_entry("dir_0")], None);
        for i in 0..(MAX_EXPLORER_CACHED_DIRS + 25) {
            let dir = format!("dir_{i}");
            store.apply_loaded(&dir, vec![file_entry(&format!("{dir}/a.txt"), 1)], None);
        }
        assert!(store.dirs.len() <= MAX_EXPLORER_CACHED_DIRS);
        assert!(store.dirs.contains_key(""), "workspace root must stay cached");
    }

    #[test]
    fn filter_auto_expands_matching_branches_and_restores_expanded_state_on_clear() {
        let mut store = sample_store();
        // Start with only "docs" expanded; "src" and "src/ui" are collapsed.
        store.expand("docs");
        let mut cache = FileTreeCache::default();

        // Filter for "explorer" should auto-expand "src" -> "src/ui" -> "src/ui/explorer.rs"
        // and omit "docs" and root files.
        cache.ensure_fresh("/repo", &store, &GitIgnoreCache::default(), &[], "explorer");
        let rows = cache.rows();
        assert_eq!(rows.len(), 3);
        assert!(matches!(&rows[0], FileTreeRow::Dir { path, expanded: true, depth: 0, .. } if path == "src"));
        assert!(matches!(&rows[1], FileTreeRow::Dir { path, expanded: true, depth: 1, .. } if path == "src/ui"));
        assert!(matches!(&rows[2], FileTreeRow::File { path, depth: 2, .. } if path == "src/ui/explorer.rs"));

        // Clearing filter restores the exact pre-filter expanded set (only "docs" expanded).
        cache.ensure_fresh("/repo", &store, &GitIgnoreCache::default(), &[], "");
        let restored: Vec<&str> = cache
            .rows()
            .iter()
            .filter_map(FileTreeRow::selectable_path)
            .collect();
        assert_eq!(
            restored,
            vec!["docs", "docs/guide.md", "src", "Cargo.toml", "README.md"]
        );
    }

    #[test]
    fn keyboard_navigation_handles_arrows_enter_and_parent_child_jumps() {
        let mut store = sample_store();
        store.expand("src");
        let mut cache = FileTreeCache::default();
        cache.ensure_fresh("/repo", &store, &GitIgnoreCache::default(), &[], "");
        let rows = cache.rows();
        // Order: docs (0, collapsed), src (0, expanded), src/ui (1, collapsed), src/lib.rs (1), src/main.rs (1), Cargo.toml (0), README.md (0)

        // Down from none selects first row.
        assert_eq!(
            step_tree_keyboard_nav(rows, None, TreeNavKey::Down),
            TreeNavOutcome::Select("docs".into())
        );
        // Up from none selects last row.
        assert_eq!(
            step_tree_keyboard_nav(rows, None, TreeNavKey::Up),
            TreeNavOutcome::Select("README.md".into())
        );
        // Right on collapsed dir expands it.
        assert_eq!(
            step_tree_keyboard_nav(rows, Some("docs"), TreeNavKey::Right),
            TreeNavOutcome::Expand("docs".into())
        );
        // Down from docs moves to src.
        assert_eq!(
            step_tree_keyboard_nav(rows, Some("docs"), TreeNavKey::Down),
            TreeNavOutcome::Select("src".into())
        );
        // Right on expanded dir moves to first child ("src/ui").
        assert_eq!(
            step_tree_keyboard_nav(rows, Some("src"), TreeNavKey::Right),
            TreeNavOutcome::Select("src/ui".into())
        );
        // Left on collapsed child dir moves to parent ("src").
        assert_eq!(
            step_tree_keyboard_nav(rows, Some("src/ui"), TreeNavKey::Left),
            TreeNavOutcome::Select("src".into())
        );
        // Left on nested file moves to parent ("src").
        assert_eq!(
            step_tree_keyboard_nav(rows, Some("src/lib.rs"), TreeNavKey::Left),
            TreeNavOutcome::Select("src".into())
        );
        // Left on expanded dir collapses it.
        assert_eq!(
            step_tree_keyboard_nav(rows, Some("src"), TreeNavKey::Left),
            TreeNavOutcome::Collapse("src".into())
        );
        // Enter on dir toggles it; Enter on file opens it.
        assert_eq!(
            step_tree_keyboard_nav(rows, Some("src"), TreeNavKey::Enter),
            TreeNavOutcome::ToggleDir("src".into())
        );
        assert_eq!(
            step_tree_keyboard_nav(rows, Some("src/lib.rs"), TreeNavKey::Enter),
            TreeNavOutcome::OpenFile("src/lib.rs".into())
        );
    }

    #[test]
    fn cache_hits_on_steady_inputs_and_matches_fresh_build_when_any_key_changes() {
        let mut store = sample_store();
        let mut ignored = GitIgnoreCache::default();
        let mut cache = FileTreeCache::default();

        cache.ensure_fresh("/repo-a", &store, &ignored, &[], "");
        assert_eq!(cache.rebuild_count(), 1);

        // Steady state: zero rebuilds.
        for _ in 0..5 {
            cache.ensure_fresh("/repo-a", &store, &ignored, &[], "");
        }
        assert_eq!(cache.rebuild_count(), 1);

        // Change 1: cwd changes.
        cache.ensure_fresh("/repo-b", &store, &ignored, &[], "");
        assert_eq!(cache.rebuild_count(), 2);
        let mut fresh = FileTreeCache::default();
        fresh.ensure_fresh("/repo-b", &store, &ignored, &[], "");
        assert_eq!(cache.rows(), fresh.rows());

        // Change 2: store.version changes (expand).
        store.expand("src");
        cache.ensure_fresh("/repo-b", &store, &ignored, &[], "");
        assert_eq!(cache.rebuild_count(), 3);
        let mut fresh = FileTreeCache::default();
        fresh.ensure_fresh("/repo-b", &store, &ignored, &[], "");
        assert_eq!(cache.rows(), fresh.rows());

        // Change 3: query changes.
        cache.ensure_fresh("/repo-b", &store, &ignored, &[], "main");
        assert_eq!(cache.rebuild_count(), 4);
        let mut fresh = FileTreeCache::default();
        fresh.ensure_fresh("/repo-b", &store, &ignored, &[], "main");
        assert_eq!(cache.rows(), fresh.rows());

        // Change 4: ignored.version changes.
        assert!(ignored.apply_dir("", 1, std::collections::HashSet::from(["docs".to_owned()])));
        cache.ensure_fresh("/repo-b", &store, &ignored, &[], "main");
        assert_eq!(cache.rebuild_count(), 5);
        let mut fresh = FileTreeCache::default();
        fresh.ensure_fresh("/repo-b", &store, &ignored, &[], "main");
        assert_eq!(cache.rows(), fresh.rows());
    }

    #[test]
    fn switching_workspaces_and_views_preserves_cache_and_isolates_workspaces() {
        let mut state = AppState::new(
            "ws://127.0.0.1:6767/ws".into(),
            None,
            crate::theme::ThemeKind::Light,
            fastframe_text::detect(),
            None,
            crate::config::AppConfig::default(),
        );
        let ws1 = serde_json::json!({ "id": "ws-1", "workspaceDirectory": "/repo-one" });
        let ws2 = serde_json::json!({ "id": "ws-2", "workspaceDirectory": "/repo-two" });
        state
            .workspaces
            .insert("ws-1".into(), serde_json::from_value(ws1).unwrap());
        state
            .workspaces
            .insert("ws-2".into(), serde_json::from_value(ws2).unwrap());
        state.selected_workspace_id = Some("ws-1".into());
        state.explorer.active_tab = ExplorerTab::Files;
        state.explorer.current_cwd = "/repo-one".into();
        state.explorer.file_tree = sample_store();
        state.explorer.file_tree.expand("src");

        // Switch from Tree to Folder focused at "src": reuses cached entries without reloading.
        state.set_explorer_files_view(FilesViewMode::Folder, Some("src".into()));
        assert_eq!(state.config.explorer_files_view, FilesViewMode::Folder);
        assert_eq!(state.explorer.current_path, "src");
        assert!(state.explorer.files_loaded);
        assert!(state.explorer.files.iter().any(|f| f.path == "src/main.rs"));

        // Switch back to Tree: cached directories are still intact.
        state.set_explorer_files_view(FilesViewMode::Tree, None);
        assert_eq!(state.config.explorer_files_view, FilesViewMode::Tree);
        assert!(state.explorer.file_tree.dirs.contains_key("src/ui"));
        assert!(state.explorer.file_tree.is_expanded("src"));

        // Switch to ws-2: ws-1 directories must NOT leak into ws-2.
        state.selected_workspace_id = Some("ws-2".into());
        state.sync_explorer_for_selected();
        assert_eq!(state.explorer.current_cwd, "/repo-two");
        assert!(!state.explorer.file_tree.dirs.contains_key("src"));
        assert!(state.explorer.file_tree.expanded.is_empty());

        // Switch back to ws-1: ws-1 cached directories and expanded state are restored from LRU.
        state.selected_workspace_id = Some("ws-1".into());
        state.sync_explorer_for_selected();
        assert_eq!(state.explorer.current_cwd, "/repo-one");
        assert!(state.explorer.file_tree.dirs.contains_key("src/ui"));
        assert!(state.explorer.file_tree.is_expanded("src"));

        // Manual refresh clears cached dirs while preserving expanded paths and re-marking them loading.
        state.refresh_explorer_for_selected();
        assert!(state.explorer.file_tree.dirs.is_empty());
        assert!(state.explorer.file_tree.is_expanded("src"));
        assert!(state.explorer.file_tree.is_loading(""));
        assert!(state.explorer.file_tree.is_loading("src"));
    }

    #[test]
    fn files_tree_virtualizes_5000_rows_to_visible_viewport_only() {
        let ctx = egui::Context::default();
        let mut state = AppState::new(
            "ws://127.0.0.1:6767/ws".into(),
            None,
            crate::theme::ThemeKind::Light,
            fastframe_text::detect(),
            None,
            crate::config::AppConfig::default(),
        );
        let ws = serde_json::json!({ "id": "ws-big", "workspaceDirectory": "/repo-big" });
        state
            .workspaces
            .insert("ws-big".into(), serde_json::from_value(ws).unwrap());
        state.selected_workspace_id = Some("ws-big".into());
        state.show_right_explorer = true;
        state.right_explorer_width = 360.0;
        state.explorer.active_tab = ExplorerTab::Files;
        state.explorer.current_cwd = "/repo-big".into();
        state.explorer.files_loaded = true;

        let mut root_entries = Vec::with_capacity(50);
        for d in 0..50 {
            let dir_path = format!("pkg_{d:02}");
            root_entries.push(dir_entry(&dir_path));
            let children: Vec<FileEntry> = (0..100)
                .map(|f| file_entry(&format!("{dir_path}/file_{f:03}.rs"), 256))
                .collect();
            state.explorer.file_tree.apply_loaded(&dir_path, children, None);
            state.explorer.file_tree.expand(&dir_path);
        }
        state.explorer.file_tree.apply_loaded("", root_entries, None);

        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(420.0, 420.0));
        let render = |state: &mut AppState| {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| show_right_explorer(ui, state));
            out.textures_delta.clear();
            out.shapes
        };

        let _ = render(&mut state);
        let (total_rows, rebuilds_after_first) = with_explorer_state(view_id(), |view| {
            (
                view.file_tree_cache.rows().len(),
                view.file_tree_cache.rebuild_count(),
            )
        });
        assert_eq!(total_rows, 50 + 50 * 100, "5050 flattened rows expected");
        let painted = last_painted_tree_rows();
        assert!(
            painted > 0 && painted <= 25,
            "expected O(visible rows) painted in 420px viewport, got {painted} of {total_rows}"
        );

        // Second idle frame must hit the flattened row cache with zero rebuilds.
        let _ = render(&mut state);
        let rebuilds_after_second =
            with_explorer_state(view_id(), |view| view.file_tree_cache.rebuild_count());
        assert_eq!(
            rebuilds_after_second, rebuilds_after_first,
            "steady frame must not rebuild flattened tree cache"
        );
    }

    #[test]
    fn files_tab_renders_both_tree_and_folder_views_with_breadcrumbs() {
        let ctx = egui::Context::default();
        let mut state = AppState::new(
            "ws://127.0.0.1:6767/ws".into(),
            None,
            crate::theme::ThemeKind::Light,
            fastframe_text::detect(),
            None,
            crate::config::AppConfig::default(),
        );
        let ws = serde_json::json!({ "id": "ws-ui", "workspaceDirectory": "/repo-ui" });
        state
            .workspaces
            .insert("ws-ui".into(), serde_json::from_value(ws).unwrap());
        state.selected_workspace_id = Some("ws-ui".into());
        state.show_right_explorer = true;
        state.right_explorer_width = 380.0;
        state.explorer.active_tab = ExplorerTab::Files;
        state.explorer.current_cwd = "/repo-ui".into();
        state.explorer.files_loaded = true;
        state.explorer.file_tree = sample_store();
        state.explorer.file_tree.expand("src");
        state.explorer.file_tree.expand("src/ui");

        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(420.0, 500.0));
        let render_texts = |state: &mut AppState| -> Vec<String> {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| show_right_explorer(ui, state));
            out.textures_delta.clear();
            out.shapes
                .into_iter()
                .filter_map(|s| match s.shape {
                    egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
                    _ => None,
                })
                .collect()
        };

        // Tree view renders toggle labels, expanded nested files, and formatted sizes.
        let texts = render_texts(&mut state);
        for expected in ["Tree", "Folder", "src", "ui", "explorer.rs", "4.0 KB", "README.md"] {
            assert!(
                texts.iter().any(|t| t == expected),
                "missing {expected:?} in tree view: {texts:?}"
            );
        }

        // Switch to Folder view at "src/ui": shows breadcrumbs and cached children immediately.
        state.set_explorer_files_view(FilesViewMode::Folder, Some("src/ui".into()));
        let texts = render_texts(&mut state);
        for expected in ["repo-ui", "src", "ui", "explorer.rs", "widgets.rs"] {
            assert!(
                texts.iter().any(|t| t == expected),
                "missing {expected:?} in folder view: {texts:?}"
            );
        }
        assert!(
            !texts.iter().any(|t| t == "README.md"),
            "root files must not appear in src/ui folder view: {texts:?}"
        );
    }

    #[test]
    fn files_tree_ui_keyboard_navigation_expands_selects_and_collapses() {
        let ctx = egui::Context::default();
        let mut state = AppState::new(
            "ws://127.0.0.1:6767/ws".into(),
            None,
            crate::theme::ThemeKind::Light,
            fastframe_text::detect(),
            None,
            crate::config::AppConfig::default(),
        );
        let ws = serde_json::json!({ "id": "ws-kb", "workspaceDirectory": "/repo-kb" });
        state
            .workspaces
            .insert("ws-kb".into(), serde_json::from_value(ws).unwrap());
        state.selected_workspace_id = Some("ws-kb".into());
        state.show_right_explorer = true;
        state.right_explorer_width = 380.0;
        state.explorer.active_tab = ExplorerTab::Files;
        state.explorer.current_cwd = "/repo-kb".into();
        state.explorer.files_loaded = true;
        state.explorer.file_tree = sample_store();

        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(420.0, 500.0));
        let hover_pos = Pos2::new(200.0, 200.0);
        let key_event = |key: Key| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let run = |state: &mut AppState, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| show_right_explorer(ui, state));
            out.textures_delta.clear();
        };

        // Initial hover over tree list area.
        run(&mut state, vec![egui::Event::PointerMoved(hover_pos)]);
        // ArrowDown selects first entry ("docs").
        run(&mut state, vec![key_event(Key::ArrowDown)]);
        assert_eq!(
            with_explorer_state(view_id(), |v| v.selected_file_path.clone()),
            Some("docs".into())
        );
        // ArrowDown moves to "src".
        run(&mut state, vec![key_event(Key::ArrowDown)]);
        assert_eq!(
            with_explorer_state(view_id(), |v| v.selected_file_path.clone()),
            Some("src".into())
        );
        // ArrowRight expands "src".
        run(&mut state, vec![key_event(Key::ArrowRight)]);
        assert!(state.explorer.file_tree.is_expanded("src"));
        // Render once so flattened cache includes children of "src", then ArrowRight enters first child ("src/ui").
        run(&mut state, Vec::new());
        run(&mut state, vec![key_event(Key::ArrowRight)]);
        assert_eq!(
            with_explorer_state(view_id(), |v| v.selected_file_path.clone()),
            Some("src/ui".into())
        );
        // ArrowLeft moves back to parent ("src").
        run(&mut state, vec![key_event(Key::ArrowLeft)]);
        assert_eq!(
            with_explorer_state(view_id(), |v| v.selected_file_path.clone()),
            Some("src".into())
        );
        // ArrowLeft on expanded "src" collapses it.
        run(&mut state, vec![key_event(Key::ArrowLeft)]);
        assert!(!state.explorer.file_tree.is_expanded("src"));
    }

    struct TempDirGuard(std::path::PathBuf);

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn make_temp_dir(label: &str) -> TempDirGuard {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "hexu-ui-gitignore-{label}-{}-{n}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create temp dir");
        TempDirGuard(path)
    }

    fn run_git(dir: &Path, args: &[&str]) {
        let status = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .status()
            .expect("spawn git");
        assert!(status.success(), "git {args:?} failed with {status}");
    }

    #[test]
    fn gitignore_resolves_root_dirs_nested_negated_tracked_and_non_git() {
        let repo = make_temp_dir("repo");
        let root = &repo.0;
        run_git(root, &["init", "-q"]);
        std::fs::write(
            root.join(".gitignore"),
            "builds/\ndist\n*.log\n!keep.log\nsub/*\n!sub/keep.txt\n",
        )
        .unwrap();
        std::fs::write(root.join(".git/info/exclude"), "local-scratch/\n").unwrap();
        for rel in ["builds", "dist", "local-scratch", "sub", "nested", "src"] {
            std::fs::create_dir_all(root.join(rel)).unwrap();
        }
        std::fs::write(root.join("nested/.gitignore"), "secret.dat\n").unwrap();
        for rel in [
            "builds/out.o",
            "dist/bundle.js",
            "local-scratch/tmp.txt",
            "app.log",
            "keep.log",
            "tracked.log",
            "sub/drop.txt",
            "sub/keep.txt",
            "nested/secret.dat",
            "nested/ok.rs",
            "src/main.rs",
            "README.md",
        ] {
            std::fs::write(root.join(rel), "x").unwrap();
        }
        run_git(root, &["add", "-f", "tracked.log"]);

        let cwd = root.to_str().unwrap();
        let root_paths: Vec<String> = [
            "builds",
            "dist",
            "local-scratch",
            "sub",
            "nested",
            "src",
            "app.log",
            "keep.log",
            "tracked.log",
            "README.md",
        ]
        .into_iter()
        .map(ToOwned::to_owned)
        .collect();
        let root_ignored = crate::local_diff::check_git_ignored(cwd, &root_paths);
        for expected in ["builds", "dist", "local-scratch", "app.log"] {
            assert!(
                root_ignored.contains(expected),
                "expected {expected:?} to be ignored, got {root_ignored:?}"
            );
        }
        for not_ignored in ["sub", "nested", "src", "keep.log", "tracked.log", "README.md"] {
            assert!(
                !root_ignored.contains(not_ignored),
                "expected {not_ignored:?} NOT to be ignored, got {root_ignored:?}"
            );
        }

        let sub_ignored = crate::local_diff::check_git_ignored(
            cwd,
            &["sub/drop.txt".to_owned(), "sub/keep.txt".to_owned()],
        );
        assert!(sub_ignored.contains("sub/drop.txt"));
        assert!(!sub_ignored.contains("sub/keep.txt"));

        let nested_ignored = crate::local_diff::check_git_ignored(
            cwd,
            &["nested/secret.dat".to_owned(), "nested/ok.rs".to_owned()],
        );
        assert!(nested_ignored.contains("nested/secret.dat"));
        assert!(!nested_ignored.contains("nested/ok.rs"));

        // Non-git directory gracefully returns empty set with no errors.
        let non_git = make_temp_dir("non-git");
        std::fs::write(non_git.0.join(".gitignore"), "builds/\n").unwrap();
        std::fs::create_dir_all(non_git.0.join("builds")).unwrap();
        let non_git_ignored = crate::local_diff::check_git_ignored(
            non_git.0.to_str().unwrap(),
            &["builds".to_owned()],
        );
        assert!(non_git_ignored.is_empty());
    }

    #[test]
    fn gitignore_cache_eviction_propagation_and_invalidation() {
        let mut cache = GitIgnoreCache::default();
        assert!(cache.apply_dir("", 1, std::collections::HashSet::from(["builds".to_owned()])));
        let v1 = cache.version;

        // Propagates from ignored parent to arbitrarily nested children.
        assert!(cache.is_entry_ignored("", "builds"));
        assert!(cache.is_ancestor_ignored("builds"));
        assert!(cache.is_ancestor_ignored("builds/sub"));
        assert!(cache.is_entry_ignored("builds/sub", "builds/sub/out.o"));
        assert!(!cache.is_entry_ignored("", "src"));
        assert!(!cache.is_ancestor_ignored("src"));

        // Repeating the identical result does not bump version.
        assert!(!cache.apply_dir("", 1, std::collections::HashSet::from(["builds".to_owned()])));
        assert_eq!(cache.version, v1);

        // Eviction keeps cache bounded and preserves root "".
        for i in 0..(MAX_GITIGNORE_CACHED_DIRS + 20) {
            cache.apply_dir(
                &format!("dir_{i}"),
                i as u64,
                std::collections::HashSet::from([format!("dir_{i}/tmp")]),
            );
        }
        assert!(cache.dirs.len() <= MAX_GITIGNORE_CACHED_DIRS);
        assert!(cache.dirs.contains_key(""));

        // Single-dir invalidation removes that dir and bumps version.
        let before = cache.version;
        cache.invalidate_dir("");
        assert!(!cache.dirs.contains_key(""));
        assert_ne!(cache.version, before);

        // Full invalidation clears all dirs and advances epoch.
        let prev_epoch = cache.epoch;
        cache.invalidate_all();
        assert!(cache.dirs.is_empty());
        assert_ne!(cache.epoch, prev_epoch);
    }

    #[test]
    fn gitignore_worker_resolves_local_and_skips_remote_daemon() {
        let repo = make_temp_dir("worker");
        let root = &repo.0;
        run_git(root, &["init", "-q"]);
        std::fs::write(root.join(".gitignore"), "builds/\n").unwrap();
        std::fs::create_dir_all(root.join("builds")).unwrap();
        std::fs::create_dir_all(root.join("src")).unwrap();
        let cwd = root.to_str().unwrap().to_owned();

        // Remote daemon URL must not spawn or populate git_ignore worker.
        let mut remote = AppState::new(
            "wss://relay.example.com/ws".into(),
            None,
            crate::theme::ThemeKind::Light,
            fastframe_text::detect(),
            None,
            crate::config::AppConfig::default(),
        );
        remote.explorer.active_tab = ExplorerTab::Files;
        remote.explorer.current_cwd = cwd.clone();
        remote.explorer.file_tree.apply_loaded(
            "",
            vec![dir_entry("builds"), dir_entry("src")],
            None,
        );
        remote.request_git_ignore_for_dir("");
        assert!(!remote.has_git_ignore_worker());

        // Local daemon resolves asynchronously via worker thread and applies on poll.
        let ctx = egui::Context::default();
        let mut local = AppState::new(
            "ws://127.0.0.1:6767/ws".into(),
            None,
            crate::theme::ThemeKind::Light,
            fastframe_text::detect(),
            None,
            crate::config::AppConfig::default(),
        );
        local.explorer.active_tab = ExplorerTab::Files;
        local.explorer.current_cwd = cwd;
        local.explorer.file_tree.apply_loaded(
            "",
            vec![dir_entry("builds"), dir_entry("src")],
            None,
        );
        local.request_git_ignore_for_dir("");
        assert!(local.has_git_ignore_worker());

        let deadline = crate::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut resolved = false;
        while crate::time::Instant::now() < deadline {
            if local.poll_git_ignore_events(&ctx) {
                resolved = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(resolved, "expected background git_ignore worker to resolve");
        assert!(local.explorer.git_ignore.is_direct_ignored("", "builds"));
        assert!(!local.explorer.git_ignore.is_direct_ignored("", "src"));
    }

    #[test]
    fn files_tree_and_folder_views_render_ignored_rows_distinctly_with_cues() {
        for theme in [crate::theme::ThemeKind::Light, crate::theme::ThemeKind::PaseoDark] {
            let ctx = egui::Context::default();
            let mut state = AppState::new(
                "ws://127.0.0.1:6767/ws".into(),
                None,
                theme,
                fastframe_text::detect(),
                None,
                crate::config::AppConfig::default(),
            );
            let p = state.palette;
            let ws = serde_json::json!({ "id": "ws-ig", "workspaceDirectory": "/repo-ig" });
            state
                .workspaces
                .insert("ws-ig".into(), serde_json::from_value(ws).unwrap());
            state.selected_workspace_id = Some("ws-ig".into());
            state.show_right_explorer = true;
            state.right_explorer_width = 380.0;
            state.explorer.active_tab = ExplorerTab::Files;
            state.explorer.current_cwd = "/repo-ig".into();
            state.explorer.files_loaded = true;
            state.explorer.file_tree.apply_loaded(
                "",
                vec![
                    dir_entry("builds"),
                    dir_entry("src"),
                    file_entry("debug.log", 256),
                    file_entry("README.md", 128),
                ],
                None,
            );
            state
                .explorer
                .file_tree
                .apply_loaded("builds", vec![file_entry("builds/out.o", 512)], None);
            state
                .explorer
                .file_tree
                .apply_loaded("src", vec![file_entry("src/main.rs", 64)], None);
            state.explorer.file_tree.expand("builds");
            state.explorer.file_tree.expand("src");
            state.explorer.git_ignore.apply_dir(
                "",
                1,
                std::collections::HashSet::from(["builds".to_owned(), "debug.log".to_owned()]),
            );

            let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(420.0, 520.0));
            let render = |state: &mut AppState, events: Vec<egui::Event>, time: f64| -> egui::FullOutput {
                let input = egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    time: Some(time),
                    ..Default::default()
                };
                let mut out = ctx.run_ui(input, |ui| show_right_explorer(ui, state));
                out.textures_delta.clear();
                out
            };
            let text_style = |out: &egui::FullOutput, label: &str| -> Option<(Color32, bool, Rect)> {
                out.shapes.iter().find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == label => {
                        let italics = t
                            .galley
                            .job
                            .sections
                            .first()
                            .is_some_and(|sec| sec.format.italics);
                        let rect = Rect::from_min_size(t.pos, t.galley.size());
                        Some((t.fallback_color, italics, rect))
                    }
                    _ => None,
                })
            };
            let has_text_containing = |out: &egui::FullOutput, needle: &str| -> bool {
                out.shapes
                    .iter()
                    .any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text().contains(needle)))
            };
            let a11y_labels = |out: &egui::FullOutput| -> Vec<String> {
                out.platform_output
                    .accesskit_update
                    .as_ref()
                    .map(|u| {
                        u.nodes
                            .iter()
                            .filter_map(|(_, n)| n.label().map(ToOwned::to_owned))
                            .collect()
                    })
                    .unwrap_or_default()
            };

            // Tree view: ignored dir, its descendant, and ignored file are muted + italic + badged.
            ctx.enable_accesskit();
            let out = render(&mut state, Vec::new(), 0.0);
            let ignored_badge_count = out
                .shapes
                .iter()
                .filter(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == IGNORED_BADGE))
                .count();
            assert_eq!(ignored_badge_count, 3, "tree view {theme:?}: builds, out.o, debug.log");

            for ignored_label in ["builds", "out.o", "debug.log"] {
                let (color, italics, _) = text_style(&out, ignored_label)
                    .unwrap_or_else(|| panic!("missing {ignored_label} in tree ({theme:?})"));
                assert_eq!(color, p.foreground_extra_muted, "{ignored_label} color ({theme:?})");
                assert!(italics, "{ignored_label} must be italic ({theme:?})");
            }
            for tracked_label in ["src", "main.rs", "README.md"] {
                let (color, italics, _) = text_style(&out, tracked_label)
                    .unwrap_or_else(|| panic!("missing {tracked_label} in tree ({theme:?})"));
                assert_eq!(color, p.foreground, "{tracked_label} color ({theme:?})");
                assert!(!italics, "{tracked_label} must not be italic ({theme:?})");
            }
            let labels = a11y_labels(&out);
            assert!(labels.iter().any(|l| l.contains("builds") && l.contains("ignored")), "{labels:?}");
            assert!(labels.iter().any(|l| l.contains("out.o") && l.contains("ignored")), "{labels:?}");
            assert!(labels.iter().any(|l| l.contains("debug.log") && l.contains("ignored")), "{labels:?}");
            assert!(!labels.iter().any(|l| l.contains("README.md") && l.contains("ignored")), "{labels:?}");

            // Hovering an ignored tree file shows the .gitignore tooltip.
            let debug_rect = text_style(&out, "debug.log").unwrap().2;
            let _ = render(&mut state, vec![egui::Event::PointerMoved(debug_rect.center())], 0.1);
            let _ = render(&mut state, Vec::new(), 2.0);
            let hover_out = render(&mut state, Vec::new(), 2.1);
            assert!(
                has_text_containing(&hover_out, IGNORED_TOOLTIP),
                "expected tooltip {IGNORED_TOOLTIP:?} on hovered ignored tree file ({theme:?})"
            );

            // Folder view at root.
            state.set_explorer_files_view(FilesViewMode::Folder, None);
            let out = render(&mut state, vec![egui::Event::PointerGone], 2.2);
            for ignored_label in ["builds", "debug.log"] {
                let (color, italics, _) = text_style(&out, ignored_label)
                    .unwrap_or_else(|| panic!("missing {ignored_label} in folder ({theme:?})"));
                assert_eq!(color, p.foreground_extra_muted, "folder {ignored_label} ({theme:?})");
                assert!(italics, "folder {ignored_label} must be italic ({theme:?})");
            }
            for tracked_label in ["src", "README.md"] {
                let (color, italics, _) = text_style(&out, tracked_label)
                    .unwrap_or_else(|| panic!("missing {tracked_label} in folder ({theme:?})"));
                assert_eq!(color, p.foreground, "folder {tracked_label} ({theme:?})");
                assert!(!italics, "folder {tracked_label} must not be italic ({theme:?})");
            }
            let labels = a11y_labels(&out);
            assert!(labels.iter().any(|l| l == "builds, ignored"), "{labels:?}");
            assert!(labels.iter().any(|l| l == "debug.log, ignored"), "{labels:?}");
            assert!(labels.iter().any(|l| l == "README.md"), "{labels:?}");

            // Hovering an ignored folder row shows the .gitignore tooltip.
            let builds_rect = text_style(&out, "builds").unwrap().2;
            let _ = render(&mut state, vec![egui::Event::PointerMoved(builds_rect.center())], 2.3);
            let _ = render(&mut state, Vec::new(), 4.2);
            let hover_out = render(&mut state, Vec::new(), 4.3);
            assert!(
                has_text_containing(&hover_out, IGNORED_TOOLTIP),
                "expected tooltip {IGNORED_TOOLTIP:?} on hovered ignored folder row ({theme:?})"
            );

            // Folder view inside ignored directory "builds" propagates ignored styling to child "out.o".
            state.open_explorer_folder(Some("builds".into()));
            let out = render(&mut state, vec![egui::Event::PointerGone], 4.4);
            let (color, italics, _) = text_style(&out, "out.o").expect("out.o in builds folder");
            assert_eq!(color, p.foreground_extra_muted, "child out.o color ({theme:?})");
            assert!(italics, "child out.o must be italic ({theme:?})");
            let labels = a11y_labels(&out);
            assert!(labels.iter().any(|l| l == "out.o, ignored"), "{labels:?}");
        }
    }

    #[test]
    fn files_tree_hides_ignored_badge_when_narrow() {
        let ctx = egui::Context::default();
        let mut state = AppState::new(
            "ws://127.0.0.1:6767/ws".into(),
            None,
            crate::theme::ThemeKind::Light,
            fastframe_text::detect(),
            None,
            crate::config::AppConfig::default(),
        );
        let ws = serde_json::json!({ "id": "ws-narrow", "workspaceDirectory": "/repo-narrow" });
        state
            .workspaces
            .insert("ws-narrow".into(), serde_json::from_value(ws).unwrap());
        state.selected_workspace_id = Some("ws-narrow".into());
        state.show_right_explorer = true;
        state.right_explorer_width = 160.0;
        state.explorer.active_tab = ExplorerTab::Files;
        state.explorer.current_cwd = "/repo-narrow".into();
        state.explorer.files_loaded = true;
        state
            .explorer
            .file_tree
            .apply_loaded("", vec![dir_entry("builds")], None);
        state
            .explorer
            .git_ignore
            .apply_dir("", 1, std::collections::HashSet::from(["builds".to_owned()]));

        ctx.enable_accesskit();
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(160.0, 320.0))),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| show_right_explorer(ui, &mut state));
        out.textures_delta.clear();
        let has_badge = out
            .shapes
            .iter()
            .any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == IGNORED_BADGE));
        assert!(!has_badge, "narrow pane should omit compact ignored badge");
        let builds_style = out.shapes.iter().find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == "builds" => Some((
                t.fallback_color,
                t.galley
                    .job
                    .sections
                    .first()
                    .is_some_and(|sec| sec.format.italics),
            )),
            _ => None,
        });
        assert_eq!(builds_style, Some((state.palette.foreground_extra_muted, true)));
    }
}

#[cfg(test)]
#[test]
fn explorer_prefetch_skips_non_previewable_and_oversized_files() {
    use crate::state::MAX_PREFETCH_FILE_BYTES;
    assert!(matches!(
        file_warmup("src/lib.rs", Some(14)),
        Some(FileWarmup::Text)
    ));
    assert!(matches!(
        file_warmup("preview.png", Some(14)),
        Some(FileWarmup::Raster)
    ));
    assert!(file_warmup("src/lib.rs", Some(MAX_PREFETCH_FILE_BYTES as u64 + 1)).is_none());
    assert!(file_warmup("preview.png", Some(crate::media::MAX_HOVER_IMAGE_BYTES + 1)).is_none());
    assert!(file_warmup("archive.zip", Some(14)).is_none());
    assert!(file_warmup("unknown.txt", None).is_none());
}
